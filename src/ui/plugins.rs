//! Active plugin rail entries and the embedded declarative plugin pages.
//!
//! Only installed packages that Station has activated get a rail entry. A
//! process plugin's page is scoped to one plugin id: selecting it lazily
//! creates the page, which asks the plugin for its `ui` view on open and once a
//! second while its section is selected and the window is active and visible.
//! Actions and list rows that carry an action id send `invoke` and apply the
//! returned view; the controls are disabled while that request is in flight. A
//! manifest `window: true` adds the header's "Open window" action on the same
//! single process. Any failure parks polling and shows the error with an
//! explicit Retry, which re-acquires the Store's one session; nothing restarts
//! automatically.
//!
//! Native library plugins, including the first-party Pomodoro plugin, render
//! through [`NativePluginPage`]: the Store owns the loaded library, its
//! background tick and effects, and this page only renders the validated
//! declarative screen and forwards interactions to `invoke`. Its local poll
//! loop watches the Store's generation/status/busy while the page is visible.

use crate::store::Store;
pub use crate::store::plugins::InstalledPlugin;
use crate::store::plugins::{NativePluginStatus, plugin_runtime};
use crate::theme;
use crate::ui::{A11y as _, neutral_button, primary_button, status_spinner};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, Entity, FontWeight, ScrollHandle, SharedString, Window, div, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use std::collections::HashMap;
use std::time::Duration;
use warp_station_core::plugin::{
    NativeActionValue, NativeBlock, NativeField, NativeMetric, NativeScreen, NativeSwitch,
    PluginAction, PluginActionKind, PluginBlock, PluginError, PluginListItem, PluginSession,
    PluginTone, PluginView,
};
use warpui_kit_core::{field, settings as kit_settings, shell};

/// The standard icon for a third-party plugin's rail entry.
pub const PLUGIN_ICON: &str = "icons/icon-plugin.svg";

/// The first-party plugin ids that own a dedicated rail entry instead of a
/// generic plugin entry: Pomodoro keeps its location between Summary and Tools
/// and its timer icon, while its page is the generic native screen page.
const BUILT_IN_PLUGIN_IDS: &[&str] = &[crate::store::plugins::POMODORO_PLUGIN_ID];

/// How often the live view is refreshed while the page is on screen.
const POLL: Duration = Duration::from_secs(1);

/// The active plugins that own a generic rail entry and embedded page.
pub fn rail_plugins(store: &Store) -> Vec<InstalledPlugin> {
    store
        .active_plugins()
        .into_iter()
        .filter(|plugin| !BUILT_IN_PLUGIN_IDS.contains(&plugin.id()))
        .cloned()
        .collect()
}

/// What the page has to show: the first request has not answered, a plugin's
/// blocks, an empty view, or the error the last request produced.
enum PageState {
    Loading,
    Ready(PluginView),
    Empty,
    Error(String),
}

/// What a plugin screen page does when a button or list row is pressed. Both
/// the process page and the native page share the block renderers, so the
/// renderer only needs the page's action dispatch.
trait ScreenHost: Sized + 'static {
    fn invoke_screen_action(&mut self, action: &str, cx: &mut Context<Self>);
}

/// What one poll-loop lap should do.
enum PollStep {
    Stop,
    Wait,
    Request { session: PluginSession, epoch: u64 },
}

/// What to do with a poll answer that arrived at `generation`/`epoch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PollAnswer {
    Apply,
    /// A newer action, error or retry superseded this lapped poll; drop the
    /// answer but keep the loop alive for the next lap.
    Discard,
    /// The loop was parked, replaced or retired; stop it.
    Stop,
}

fn poll_answer(
    active: bool,
    generation: u64,
    current_generation: u64,
    epoch: u64,
    current_epoch: u64,
) -> PollAnswer {
    if !active || generation != current_generation {
        return PollAnswer::Stop;
    }
    if epoch != current_epoch {
        return PollAnswer::Discard;
    }
    PollAnswer::Apply
}

pub struct PluginPage {
    store: Entity<Store>,
    plugin_id: String,
    state: PageState,
    /// The plugin's section is the one on screen.
    section_active: bool,
    /// The window is focused by the OS, from the window's activation observer.
    window_active: bool,
    /// The platform is presenting the window, from the window's visibility
    /// observer (false while minimized or hidden).
    window_visible: bool,
    /// The poll loop runs: the section is selected and the window is both
    /// active and visible.
    active: bool,
    /// Bumped whenever the loop is parked, so an in-flight lap stops instead of
    /// overwriting a newer one.
    generation: u64,
    /// Bumped whenever a newer request owns the page's answer: an action, an
    /// error or Retry. A poll response from an older epoch is discarded, so a
    /// delayed poll cannot overwrite an action's newer view or error.
    request_epoch: u64,
    /// An action invoke is in flight: its controls are busy and ignore presses.
    busy: bool,
    scroll: ScrollHandle,
}

impl PluginPage {
    pub fn new(store: Entity<Store>, plugin_id: impl Into<String>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            plugin_id: plugin_id.into(),
            state: PageState::Loading,
            section_active: false,
            // wired to the real window state when the window builds the page;
            // a page that is never wired keeps the old select-means-poll rule
            window_active: true,
            window_visible: true,
            active: false,
            generation: 0,
            request_epoch: 0,
            busy: false,
            scroll: ScrollHandle::default(),
        }
    }

    /// The bare plugin id this page is scoped to.
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// The window tells the page when its section is on screen: the poll loop
    /// starts on the rising edge and parks on the falling one. Called from the
    /// window's render, so it is a no-op unless the state actually changed.
    pub fn set_section_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.section_active = active;
        self.refresh_active(cx);
    }

    /// The window reports its focus and visibility from the compositor's
    /// activation/visibility observers, not a per-frame poll: a minimized or
    /// unfocused window parks the loop, and regaining focus resumes it at once.
    pub fn set_window_state(&mut self, active: bool, visible: bool, cx: &mut Context<Self>) {
        self.window_active = active;
        self.window_visible = visible;
        self.refresh_active(cx);
    }

    fn refresh_active(&mut self, cx: &mut Context<Self>) {
        let active = self.section_active && self.window_active && self.window_visible;
        if self.active == active {
            return;
        }
        self.active = active;
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
        if !active {
            return;
        }
        if matches!(self.state, PageState::Error(_)) {
            // An error parks the loop even when the section or window comes
            // back; only the explicit Retry starts the plugin again.
            return;
        }
        self.start_poll(cx);
    }

    /// Run the one-second poll loop for the current generation. The loop stops
    /// on an error, a section/window park, or a newer generation.
    fn start_poll(&mut self, cx: &mut Context<Self>) {
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            loop {
                let step = this.update(cx, |page, cx| page.poll_step(generation, cx));
                let Ok(step) = step else {
                    break;
                };
                match step {
                    PollStep::Stop => break,
                    PollStep::Wait => {}
                    PollStep::Request { session, epoch } => {
                        // The request runs off the UI thread; the session is
                        // re-acquired from the Store on every lap so a retired
                        // session is never held across a package change.
                        let outcome = cx
                            .background_executor()
                            .spawn(async move { plugin_runtime().block_on(session.ui()) })
                            .await;
                        let keep_going = this
                            .update(cx, |page, cx| {
                                page.apply_ui_response(generation, epoch, outcome, cx)
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                }
                cx.background_executor().timer(POLL).await;
            }
        })
        .detach();
    }

    /// The explicit Retry action: clear the error, then re-acquire the Store's
    /// session through the normal poll and start at most one process. Does
    /// nothing unless the page is showing an error.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.state, PageState::Error(_)) {
            return;
        }
        self.state = PageState::Loading;
        self.generation = self.generation.wrapping_add(1);
        self.request_epoch = self.request_epoch.wrapping_add(1);
        cx.notify();
        if self.active {
            self.start_poll(cx);
        }
    }

    fn poll_step(&mut self, generation: u64, cx: &mut Context<Self>) -> PollStep {
        if !self.active || self.generation != generation {
            return PollStep::Stop;
        }
        if matches!(self.state, PageState::Error(_)) {
            // An error page stays parked until the user presses Retry; there
            // is no automatic restart loop.
            return PollStep::Stop;
        }
        if self.busy {
            // The action owns the session until its answer lands.
            return PollStep::Wait;
        }
        let session = self.store.read(cx).plugin_session(&self.plugin_id);
        match session {
            Some(session) => {
                self.request_epoch = self.request_epoch.wrapping_add(1);
                PollStep::Request {
                    session,
                    epoch: self.request_epoch,
                }
            }
            None => {
                self.fail(format!("plugin '{}' is not active", self.plugin_id), cx);
                PollStep::Stop
            }
        }
    }

    fn apply_ui_response(
        &mut self,
        generation: u64,
        epoch: u64,
        outcome: Result<serde_json::Value, PluginError>,
        cx: &mut Context<Self>,
    ) -> bool {
        match poll_answer(
            self.active,
            generation,
            self.generation,
            epoch,
            self.request_epoch,
        ) {
            PollAnswer::Stop => return false,
            PollAnswer::Discard => return true,
            PollAnswer::Apply => {}
        }
        match parse_outcome(outcome) {
            Ok(view) => {
                self.apply_view(view, cx);
                true
            }
            Err(message) => {
                self.fail(message, cx);
                false
            }
        }
    }

    fn apply_view(&mut self, view: PluginView, cx: &mut Context<Self>) {
        self.state = if view.blocks.is_empty() {
            PageState::Empty
        } else {
            PageState::Ready(view)
        };
        cx.notify();
    }

    fn fail(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.state = PageState::Error(message.into());
        // An error stops the current poll loop and drops any in-flight answer
        // from an older generation; Retry bumps the generation again.
        self.generation = self.generation.wrapping_add(1);
        self.request_epoch = self.request_epoch.wrapping_add(1);
        cx.notify();
    }

    /// Send an `invoke` for an action button or list row, apply its returned
    /// view, and keep every control busy until the answer lands.
    fn invoke_action(&mut self, action: &str, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(session) = self.store.read(cx).plugin_session(&self.plugin_id) else {
            self.fail(format!("plugin '{}' is not active", self.plugin_id), cx);
            return;
        };
        self.busy = true;
        self.request_epoch = self.request_epoch.wrapping_add(1);
        let epoch = self.request_epoch;
        cx.notify();
        let action = action.to_string();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { plugin_runtime().block_on(session.invoke(&action)) })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.busy = false;
                if page.active && page.generation == generation && page.request_epoch == epoch {
                    match parse_outcome(outcome) {
                        Ok(view) => page.apply_view(view, cx),
                        Err(message) => page.fail(message, cx),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask the plugin to show or raise its own window on the one Store-owned
    /// process. Only rendered when the manifest declares `window: true`. The
    /// request runs off the UI thread; an error replaces the page with its
    /// error state (and Retry), never with a second process.
    fn open_window(&mut self, cx: &mut Context<Self>) {
        if self.busy || matches!(self.state, PageState::Error(_)) {
            return;
        }
        let can_open = self
            .store
            .read(cx)
            .installed_plugin(&self.plugin_id)
            .is_some_and(|plugin| plugin.package.window && plugin.is_active());
        if !can_open {
            return;
        }
        let Some(session) = self.store.read(cx).plugin_session(&self.plugin_id) else {
            self.fail(format!("plugin '{}' is not active", self.plugin_id), cx);
            return;
        };
        self.busy = true;
        self.request_epoch = self.request_epoch.wrapping_add(1);
        let epoch = self.request_epoch;
        let generation = self.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { plugin_runtime().block_on(session.open_window()) })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.busy = false;
                if page.active && page.generation == generation && page.request_epoch == epoch {
                    match outcome {
                        Ok(_) => {}
                        Err(error) => {
                            page.fail(
                                format!("The plugin window could not be opened: {error}"),
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl ScreenHost for PluginPage {
    fn invoke_screen_action(&mut self, action: &str, cx: &mut Context<Self>) {
        self.invoke_action(action, cx);
    }
}

fn parse_outcome(outcome: Result<serde_json::Value, PluginError>) -> Result<PluginView, String> {
    match outcome {
        Ok(value) => PluginView::parse(&value.to_string()).map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

impl Render for PluginPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plugin = self
            .store
            .read(cx)
            .installed_plugin(&self.plugin_id)
            .cloned();
        let name = plugin
            .as_ref()
            .map(|plugin| plugin.name().to_string())
            .unwrap_or_else(|| self.plugin_id.clone());
        let description = plugin
            .as_ref()
            .map(|plugin| plugin.description().to_string())
            .unwrap_or_default();
        let window_capable = plugin.as_ref().is_some_and(|plugin| plugin.package.window);
        let busy = self.busy;
        let erroring = matches!(self.state, PageState::Error(_));
        let content: AnyElement = match &self.state {
            PageState::Loading => loading_state(),
            PageState::Empty => empty_state(),
            PageState::Error(message) => error_state(message, cx),
            PageState::Ready(view) => render_view(view, busy, cx),
        };
        let title_selector = format!("plugin-title-{}", self.plugin_id);
        let title_text = name.clone();
        let mut title_row = div().flex().flex_row().items_center().gap_3().child(
            div()
                .id(SharedString::from(title_selector.clone()))
                .debug_selector(move || title_selector.clone())
                .role(gpui::Role::Label)
                .aria_label(title_text)
                .test_support()
                .text_size(px(theme::font_screen_title()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(name),
        );
        if busy {
            title_row = title_row.child(
                div()
                    .id("plugin-busy")
                    .debug_selector(|| "plugin-busy".into())
                    .role(gpui::Role::Status)
                    .aria_label("Working")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(status_spinner(
                        "plugin-busy-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::text_dim(),
                    ))
                    .child("Working…"),
            );
        }
        if window_capable {
            // The header action belongs to the manifest capability. It stays
            // disabled while a request is in flight or the page is in its
            // error state, so only Retry can start a fresh process.
            title_row = title_row.child(neutral_button(
                "plugin-open-window",
                "Open window",
                !busy && !erroring,
                cx.listener(|page: &mut PluginPage, _, _, cx| page.open_window(cx)),
            ));
        }
        let mut head = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(title_row);
        if !description.is_empty() {
            let description_selector = format!("plugin-description-{}", self.plugin_id);
            head = head.child(
                div()
                    .id(SharedString::from(description_selector.clone()))
                    .debug_selector(move || description_selector.clone())
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(description),
            );
        }
        div()
            .id("plugin-page")
            .debug_selector(|| "plugin-page".into())
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_4()
            .p(px(shell::DETAIL_PADDING))
            .child(head)
            .child(
                div()
                    .id("plugin-page-body")
                    .debug_selector(|| "plugin-page-body".into())
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
    }
}

fn loading_state() -> AnyElement {
    div()
        .id("plugin-loading")
        .debug_selector(|| "plugin-loading".into())
        .role(gpui::Role::Status)
        .aria_label("Loading plugin")
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(theme::font_body()))
        .text_color(theme::text_dim())
        .child(status_spinner(
            "plugin-loading-spinner",
            "icons/icon-spinner.svg",
            px(theme::icon_small()),
            theme::text_dim(),
        ))
        .child("Loading plugin…")
        .test_support()
        .into_any_element()
}

fn empty_state() -> AnyElement {
    div()
        .id("plugin-empty")
        .debug_selector(|| "plugin-empty".into())
        .role(gpui::Role::Status)
        .aria_label("No plugin content")
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(theme::font_body()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child("Nothing to show yet"),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child("This plugin has not reported any content."),
        )
        .test_support()
        .into_any_element()
}

fn error_state(message: &str, cx: &mut Context<PluginPage>) -> AnyElement {
    shell::card()
        .id("plugin-error")
        .debug_selector(|| "plugin-error".into())
        .role(gpui::Role::Alert)
        .aria_label(format!("Plugin error: {message}"))
        .gap_1()
        .p_4()
        .child(
            div()
                .text_size(px(theme::font_body()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::DANGER)
                .child("The plugin could not be shown"),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(message.to_string()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_1()
                .child(neutral_button(
                    "plugin-retry",
                    "Retry",
                    true,
                    cx.listener(|page: &mut PluginPage, _, _, cx| page.retry(cx)),
                )),
        )
        .test_support()
        .into_any_element()
}

fn render_view(view: &PluginView, busy: bool, cx: &mut Context<PluginPage>) -> AnyElement {
    let mut column = div().flex().flex_col().gap_4().w_full();
    for (block_index, block) in view.blocks.iter().enumerate() {
        let block_key = block_index.to_string();
        let element = match block {
            PluginBlock::Markdown { text } => render_markdown("plugin", &block_key, text),
            PluginBlock::List { items } => render_list("plugin", &block_key, items, busy, cx),
            PluginBlock::Status { label, tone } => {
                render_status("plugin", &block_key, label, *tone)
            }
            PluginBlock::Actions { items } => render_actions("plugin", &block_key, items, busy, cx),
        };
        column = column.child(element);
    }
    column.into_any_element()
}

fn render_markdown(prefix: &str, block_key: &str, text: &str) -> AnyElement {
    let selector = format!("{prefix}-block-markdown-{block_key}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .child(crate::ui::markdown::text_view_markdown(
            ElementId::Name(format!("{prefix}-markdown-{block_key}").into()),
            SharedString::from(text.to_string()),
        ))
        .into_any_element()
}

fn render_list<T: ScreenHost>(
    prefix: &str,
    block_key: &str,
    items: &[PluginListItem],
    busy: bool,
    cx: &mut Context<T>,
) -> AnyElement {
    let selector = format!("{prefix}-block-list-{block_key}");
    let mut card = shell::card()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .w_full()
        .py_1();
    if items.is_empty() {
        card = card.child(
            div()
                .px_4()
                .py_2p5()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child("No items"),
        );
    }
    for (item_index, item) in items.iter().enumerate() {
        card = card.child(render_list_item(
            prefix, block_key, item_index, item, busy, cx,
        ));
    }
    card.into_any_element()
}

fn render_list_item<T: ScreenHost>(
    prefix: &str,
    block_key: &str,
    item_index: usize,
    item: &PluginListItem,
    busy: bool,
    cx: &mut Context<T>,
) -> AnyElement {
    let action = item
        .action
        .clone()
        .filter(|action| !action.trim().is_empty());
    let clickable = action.is_some() && !busy;
    let row_selector = format!("{prefix}-list-row-{block_key}-{item_index}");
    let title_selector = format!("{prefix}-list-title-{block_key}-{item_index}");
    let mut row = div()
        .id(SharedString::from(row_selector.clone()))
        .debug_selector(move || row_selector.clone())
        .w_full()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py_2p5()
        .when(item_index > 0, |row| {
            row.border_t_1().border_color(theme::border_light())
        })
        .when(action.is_some() && !busy, |row| {
            row.cursor_pointer()
                .hover(|style| style.bg(theme::raised()))
        })
        .when(action.is_some() && busy, |row| row.opacity(0.45));
    let mut text = div().flex().flex_col().gap_0p5().flex_1().min_w_0().child(
        div()
            .debug_selector(move || title_selector.clone())
            .text_size(px(theme::font_body()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text())
            .child(item.title.clone()),
    );
    if let Some(subtitle) = item.subtitle.as_ref().filter(|text| !text.is_empty()) {
        text = text.child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(subtitle.clone()),
        );
    }
    row = row.child(text);
    if let Some(badge) = item.badge.as_ref().filter(|text| !text.is_empty()) {
        let tone = tone_color(item.tone);
        row = row.child(
            div()
                .flex_shrink_0()
                .px_2()
                .py_0p5()
                .rounded(px(6.))
                .bg(theme::tint(tone))
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tone)
                .child(badge.clone()),
        );
    }
    if let Some(action) = action {
        if clickable {
            let action_id = action;
            return row
                .a11y_button(item.title.clone())
                .on_click(cx.listener(
                    move |page: &mut T, _: &gpui::ClickEvent, _: &mut Window, cx| {
                        page.invoke_screen_action(&action_id, cx);
                    },
                ))
                .test_support()
                .into_any_element();
        }
        // While a request is in flight the row is shown dimmed and as plain
        // content, not as an enabled button that would ignore presses.
        return row
            .role(gpui::Role::Label)
            .aria_label(item.title.clone())
            .test_support()
            .into_any_element();
    }
    row.role(gpui::Role::Label)
        .aria_label(item.title.clone())
        .test_support()
        .into_any_element()
}

fn render_status(prefix: &str, block_key: &str, label: &str, tone: PluginTone) -> AnyElement {
    let tone = tone_color(tone);
    let selector = format!("{prefix}-status-{block_key}");
    let aria = label.to_string();
    let spoken = aria.clone();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .role(gpui::Role::Status)
        .aria_label(spoken)
        .self_start()
        .flex()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1()
        .rounded_full()
        .bg(theme::tint(tone))
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(tone)
        .child(div().size_2().rounded_full().bg(tone))
        .child(aria)
        .test_support()
        .into_any_element()
}

fn render_actions<T: ScreenHost>(
    prefix: &str,
    block_key: &str,
    items: &[PluginAction],
    busy: bool,
    cx: &mut Context<T>,
) -> AnyElement {
    let selector = format!("{prefix}-block-actions-{block_key}");
    let mut row = div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap_2();
    for action in items {
        let enabled = !busy && !action.disabled;
        // Native action ids share one screen-wide namespace (validated by the
        // core), so the control can be named by its id alone; the process
        // protocol keeps its block-indexed selector.
        let id = if prefix == "native" {
            SharedString::from(format!("native-action-{}", action.id))
        } else {
            SharedString::from(format!("{prefix}-action-{block_key}-{}", action.id))
        };
        let action_id = action.id.clone();
        let on_click = cx.listener(
            move |page: &mut T, _: &gpui::ClickEvent, _: &mut Window, cx| {
                page.invoke_screen_action(&action_id, cx);
            },
        );
        let button = match action.kind {
            PluginActionKind::Primary => {
                primary_button(id, action.label.clone(), enabled, on_click)
            }
            PluginActionKind::Secondary => {
                neutral_button(id, action.label.clone(), enabled, on_click)
            }
        };
        row = row.child(button);
    }
    row.into_any_element()
}

fn tone_color(tone: PluginTone) -> gpui::Rgba {
    match tone {
        PluginTone::Neutral => theme::text_dim(),
        PluginTone::Accent => theme::accent_ink(),
        PluginTone::Warning => theme::WARN,
        PluginTone::Danger => theme::DANGER,
        PluginTone::Success => theme::SUCCESS_BRIGHT,
    }
}

/// One numeric field's editable state. The plugin owns the value; this only
/// keeps the text the user is editing from being overwritten by a background
/// tick until the field commits (Enter or blur) or an invalid value reverts.
struct NativeFieldState {
    input: Entity<InputState>,
    /// The last plugin value formatted for the field.
    plugin_text: String,
    /// The last plugin value as sent in the screen.
    plugin_value: f64,
    min: f64,
    max: f64,
    /// The user changed the text and has not committed it.
    dirty: bool,
    /// The input currently holds focus.
    focused: bool,
    /// A valid commit was sent; its answer (or busy clearing) may replace the
    /// text with the plugin's accepted value.
    pending_commit: bool,
    /// Revert or normalize the text on the next render (invalid input, or a
    /// committed value that needs the plugin's formatting).
    revert_requested: bool,
}

/// The generic native screen page: one active native plugin's validated
/// declarative screen rendered with Station's own controls. The Store owns the
/// loaded library, the background tick and the effects; this page only renders
/// the latest view and forwards interactions to `invoke`. A one-second local
/// poll watches the Store's generation/status/busy while the page is visible
/// and repaints on change; the Store actor keeps ticking while it is hidden.
pub struct NativePluginPage {
    store: Entity<Store>,
    plugin_id: String,
    section_active: bool,
    window_active: bool,
    window_visible: bool,
    active: bool,
    /// Bumped whenever the local poll loop is parked or replaced.
    generation: u64,
    /// The Store's state at the last paint, so the poll only repaints on a
    /// change it has not drawn yet.
    seen_status: Option<NativePluginStatus>,
    seen_generation: u64,
    seen_busy: bool,
    fields: HashMap<String, NativeFieldState>,
    scroll: ScrollHandle,
}

impl NativePluginPage {
    pub fn new(store: Entity<Store>, plugin_id: impl Into<String>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let plugin_id = plugin_id.into();
        let (seen_status, seen_generation, seen_busy) = {
            let store = store.read(cx);
            (
                store.native_plugin_status(&plugin_id),
                store.native_plugin_generation(&plugin_id),
                store.native_plugin_busy(&plugin_id),
            )
        };
        Self {
            store,
            plugin_id,
            section_active: false,
            window_active: true,
            window_visible: true,
            active: false,
            generation: 0,
            seen_status,
            seen_generation,
            seen_busy,
            fields: HashMap::new(),
            scroll: ScrollHandle::default(),
        }
    }

    /// The bare plugin id this page is scoped to.
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// The window tells the page when its section is on screen: the poll loop
    /// starts on the rising edge and parks on the falling one.
    pub fn set_section_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.section_active = active;
        self.refresh_active(cx);
    }

    /// The window reports its focus and visibility from the compositor's own
    /// activation/visibility observers.
    pub fn set_window_state(&mut self, active: bool, visible: bool, cx: &mut Context<Self>) {
        self.window_active = active;
        self.window_visible = visible;
        self.refresh_active(cx);
    }

    fn refresh_active(&mut self, cx: &mut Context<Self>) {
        let active = self.section_active && self.window_active && self.window_visible;
        if self.active == active {
            return;
        }
        self.active = active;
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
        if !active {
            return;
        }
        if matches!(
            self.store.read(cx).native_plugin_status(&self.plugin_id),
            Some(NativePluginStatus::Error { .. })
        ) {
            // An error parks the loop even when the section or window comes
            // back; only the explicit Retry starts a fresh session.
            return;
        }
        self.start_poll(cx);
    }

    /// Watch the Store's generation/status/busy once a second while visible.
    /// The Store actor owns the native worker; this loop only decides when the
    /// page needs a repaint.
    fn start_poll(&mut self, cx: &mut Context<Self>) {
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            loop {
                let keep_going = this
                    .update(cx, |page, cx| page.poll_step(generation, cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        })
        .detach();
    }

    fn poll_step(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if !self.active || self.generation != generation {
            return false;
        }
        let (status, store_generation, busy) = {
            let store = self.store.read(cx);
            (
                store.native_plugin_status(&self.plugin_id),
                store.native_plugin_generation(&self.plugin_id),
                store.native_plugin_busy(&self.plugin_id),
            )
        };
        if matches!(status, Some(NativePluginStatus::Error { .. })) {
            self.seen_status = status;
            self.seen_generation = store_generation;
            self.seen_busy = busy;
            cx.notify();
            return false;
        }
        if self.seen_status != status
            || self.seen_generation != store_generation
            || self.seen_busy != busy
        {
            self.seen_status = status;
            self.seen_generation = store_generation;
            self.seen_busy = busy;
            cx.notify();
        }
        true
    }

    fn busy(&self, cx: &Context<Self>) -> bool {
        self.store.read(cx).native_plugin_busy(&self.plugin_id)
    }

    /// Send one button, list-row, field or switch action to the Store's native
    /// session. The Store ignores a repeat while a request is in flight and
    /// every control is disabled for that same interval.
    fn invoke_action(&mut self, action: &str, value: NativeActionValue, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        let plugin_id = self.plugin_id.clone();
        let action = action.to_string();
        self.store.update(cx, |store, cx| {
            let _ = store.invoke_native_plugin(&plugin_id, &action, value);
            cx.notify();
        });
        cx.notify();
    }

    fn field_event(&mut self, id: &str, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Focus => {
                if let Some(state) = self.fields.get_mut(id) {
                    state.focused = true;
                }
            }
            InputEvent::Change => {
                if let Some(state) = self.fields.get_mut(id) {
                    state.dirty = true;
                    state.revert_requested = false;
                }
            }
            InputEvent::Blur => {
                if let Some(state) = self.fields.get_mut(id) {
                    state.focused = false;
                }
                self.finish_field_edit(id, cx);
            }
            InputEvent::PressEnter { .. } => {
                self.finish_field_edit(id, cx);
            }
        }
    }

    /// Enter or blur ends the edit: a changed field commits; an untouched one
    /// only re-syncs to the plugin's current value.
    fn finish_field_edit(&mut self, id: &str, cx: &mut Context<Self>) {
        let dirty = self.fields.get(id).is_some_and(|state| state.dirty);
        if dirty {
            self.commit_field(id, cx);
        } else if let Some(state) = self.fields.get_mut(id) {
            state.revert_requested = true;
            cx.notify();
        }
    }

    /// Commit one numeric field: a non-numeric/empty/non-finite value reverts
    /// to the plugin's value; a finite value is clamped into the field's
    /// `min..=max` and sent as `NativeActionValue::Number`. An unchanged value
    /// only normalizes the text. The plugin's answer replaces the text.
    fn commit_field(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        let store = self.store.clone();
        let plugin_id = self.plugin_id.clone();
        let Some(state) = self.fields.get_mut(id) else {
            return;
        };
        if state.pending_commit {
            return;
        }
        let text = state.input.read(cx).value().to_string();
        let Some(value) = parse_native_field(&text, state.min, state.max) else {
            state.dirty = false;
            state.revert_requested = true;
            cx.notify();
            return;
        };
        let changed = (value - state.plugin_value).abs() > f64::EPSILON;
        state.dirty = false;
        if !changed {
            state.revert_requested = true;
            cx.notify();
            return;
        }
        state.pending_commit = true;
        let result = store.update(cx, |store, _| {
            store.invoke_native_plugin(&plugin_id, id, NativeActionValue::Number(value))
        });
        if result.is_err()
            && let Some(state) = self.fields.get_mut(id)
        {
            state.pending_commit = false;
            state.revert_requested = true;
        }
        cx.notify();
    }

    /// The explicit Retry: recreate the Store's native session and ask it for
    /// a fresh screen. It runs only from the error card; polling stays parked
    /// until it succeeds.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        let plugin_id = self.plugin_id.clone();
        let result = self.store.update(cx, |store, cx| {
            let result = store.retry_native_plugin(&plugin_id);
            if result.is_ok() {
                let _ = store.request_native_plugin_ui(&plugin_id);
            }
            cx.notify();
            result
        });
        if let Err(message) = result {
            tracing::warn!("native plugin '{plugin_id}' retry failed: {message}");
        }
        for state in self.fields.values_mut() {
            state.focused = false;
            state.dirty = false;
            state.pending_commit = false;
            state.revert_requested = true;
        }
        self.generation = self.generation.wrapping_add(1);
        if self.active {
            self.start_poll(cx);
        }
        cx.notify();
    }

    /// Bring every field's text in line with the plugin's latest screen,
    /// unless the user is editing it. A focused field with a pending commit is
    /// allowed to take the answer; any other focused or dirty field is left
    /// alone until it commits.
    fn sync_fields(
        &mut self,
        screen: &NativeScreen,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut fields = Vec::new();
        collect_native_fields(&screen.blocks, &mut fields);
        for field in fields {
            self.sync_field(field, busy, window, cx);
        }
    }

    fn sync_field(
        &mut self,
        field: &NativeField,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = format_native_number(field.value);
        if !self.fields.contains_key(&field.id) {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(text.clone()));
            let sub_id = field.id.clone();
            cx.subscribe(
                &input,
                move |page: &mut NativePluginPage,
                      _field: Entity<InputState>,
                      event: &InputEvent,
                      cx: &mut Context<NativePluginPage>| {
                    page.field_event(&sub_id, event, cx);
                },
            )
            .detach();
            self.fields.insert(
                field.id.clone(),
                NativeFieldState {
                    input,
                    plugin_text: text.clone(),
                    plugin_value: field.value,
                    min: field.min,
                    max: field.max,
                    dirty: false,
                    focused: false,
                    pending_commit: false,
                    revert_requested: false,
                },
            );
        }
        let Some(state) = self.fields.get_mut(&field.id) else {
            return;
        };
        state.min = field.min;
        state.max = field.max;
        state.plugin_value = field.value;
        if state.plugin_text != text {
            state.plugin_text = text;
        }
        let current = state.input.read(cx).value().to_string();
        let protected = state.dirty || (state.focused && !state.pending_commit);
        if (state.revert_requested || (!busy && !protected)) && current != state.plugin_text {
            let next = state.plugin_text.clone();
            state
                .input
                .update(cx, |input, cx| input.set_value(next, window, cx));
            state.dirty = false;
            state.revert_requested = false;
        } else if state.revert_requested && current == state.plugin_text {
            state.revert_requested = false;
        }
        if state.pending_commit && !busy {
            state.pending_commit = false;
        }
    }

    fn render_native_screen(
        &mut self,
        screen: &NativeScreen,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut column = div().flex().flex_col().gap_4().w_full();
        for (index, block) in screen.blocks.iter().enumerate() {
            let block_key = index.to_string();
            column = column.child(self.render_native_block(&block_key, block, busy, window, cx));
        }
        column.into_any_element()
    }

    fn render_native_block(
        &mut self,
        block_key: &str,
        block: &NativeBlock,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match block {
            NativeBlock::Markdown { text } => render_markdown("native", block_key, text),
            NativeBlock::List { items } => render_list("native", block_key, items, busy, cx),
            NativeBlock::Status { label, tone } => render_status("native", block_key, label, *tone),
            NativeBlock::Actions { items } => render_actions("native", block_key, items, busy, cx),
            NativeBlock::Display { value, label } => {
                render_native_display(block_key, label.as_deref(), value)
            }
            NativeBlock::Metrics { items } => render_native_metrics(block_key, items),
            NativeBlock::Fields { items } => {
                self.render_native_fields(block_key, items, busy, window, cx)
            }
            NativeBlock::Switches { items } => render_native_switches(block_key, items, busy, cx),
            NativeBlock::Section { .. } => {
                self.render_native_section(block_key, block, busy, window, cx)
            }
        }
    }

    fn render_native_section(
        &mut self,
        block_key: &str,
        block: &NativeBlock,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let NativeBlock::Section {
            title,
            description,
            blocks,
        } = block
        else {
            return div().into_any_element();
        };
        let selector = format!("native-section-{block_key}");
        let title_selector = format!("native-section-title-{block_key}");
        let mut header = div().flex().flex_col().gap_1().w_full().child(
            div()
                .debug_selector(move || title_selector.clone())
                .text_size(px(theme::font_name()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title.to_string()),
        );
        if let Some(description) = description.as_deref().filter(|text| !text.is_empty()) {
            let description_selector = format!("native-section-description-{block_key}");
            header = header.child(
                div()
                    .debug_selector(move || description_selector.clone())
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(description.to_string()),
            );
        }
        let mut column = div().flex().flex_col().gap_4().w_full();
        for (index, block) in blocks.iter().enumerate() {
            let child_key = format!("{block_key}-{index}");
            column = column.child(self.render_native_block(&child_key, block, busy, window, cx));
        }
        shell::card()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .w_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(header)
            .child(column)
            .into_any_element()
    }

    fn render_native_fields(
        &mut self,
        block_key: &str,
        items: &[NativeField],
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let block_selector = format!("native-block-fields-{block_key}");
        let mut column = div()
            .debug_selector(move || block_selector.clone())
            .w_full()
            .flex()
            .flex_col();
        for (index, field) in items.iter().enumerate() {
            let Some(state) = self.fields.get(&field.id) else {
                continue;
            };
            let input = state.input.clone();
            let id = field.id.clone();
            let label = field.label.clone();
            let aria_label = label.clone();
            let suffix = field.suffix.clone();
            let field_selector = format!("native-field-{id}");
            let input_id = ElementId::Name(SharedString::from(format!("native-field-input-{id}")));
            let row_selector = format!("native-field-row-{id}");
            let input_box = div()
                .debug_selector(move || field_selector.clone())
                .w(px(160.))
                .min_w_0()
                .child(field::custom(input_id, &input, window, cx, move |input| {
                    let input = input
                        .aria_label(aria_label.clone())
                        .font_family(SharedString::from(theme::code_font()))
                        .text_size(px(theme::font_mono_meta()));
                    if busy { input.disabled(true) } else { input }
                }));
            let mut control = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(input_box);
            if let Some(suffix) = suffix.filter(|suffix| !suffix.is_empty()) {
                let suffix_selector = format!("native-field-suffix-{id}");
                control = control.child(
                    div()
                        .debug_selector(move || suffix_selector.clone())
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_dim())
                        .child(suffix),
                );
            }
            column = column.child(kit_settings::row(row_selector, label, control, index == 0));
        }
        column.into_any_element()
    }
}

impl ScreenHost for NativePluginPage {
    fn invoke_screen_action(&mut self, action: &str, cx: &mut Context<Self>) {
        self.invoke_action(action, NativeActionValue::Null, cx);
    }
}

impl Render for NativePluginPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plugin = self
            .store
            .read(cx)
            .installed_plugin(&self.plugin_id)
            .cloned();
        let name = plugin
            .as_ref()
            .map(|plugin| plugin.name().to_string())
            .unwrap_or_else(|| self.plugin_id.clone());
        let description = plugin
            .as_ref()
            .map(|plugin| plugin.description().to_string())
            .unwrap_or_default();
        let (status, store_generation, busy, update) = {
            let store = self.store.read(cx);
            (
                store.native_plugin_status(&self.plugin_id),
                store.native_plugin_generation(&self.plugin_id),
                store.native_plugin_busy(&self.plugin_id),
                store.native_plugin_update(&self.plugin_id),
            )
        };
        self.seen_status = status.clone();
        self.seen_generation = store_generation;
        self.seen_busy = busy;
        if matches!(status, Some(NativePluginStatus::Ready))
            && let Some(update) = &update
        {
            self.sync_fields(&update.screen, busy, window, cx);
        }
        let content: AnyElement = match &status {
            Some(NativePluginStatus::Error { message }) => native_error_state(message, !busy, cx),
            Some(NativePluginStatus::Ready) => match &update {
                Some(update) if update.screen.blocks.is_empty() => native_empty_state(),
                Some(update) => self.render_native_screen(&update.screen, busy, window, cx),
                None => native_loading_state(),
            },
            Some(NativePluginStatus::Starting) | None => native_loading_state(),
        };
        let title_selector = format!("native-title-{}", self.plugin_id);
        let title_text = name.clone();
        let mut title_row = div().flex().flex_row().items_center().gap_3().child(
            div()
                .id(SharedString::from(title_selector.clone()))
                .debug_selector(move || title_selector.clone())
                .role(gpui::Role::Label)
                .aria_label(title_text)
                .test_support()
                .text_size(px(theme::font_screen_title()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(name),
        );
        if busy {
            title_row = title_row.child(
                div()
                    .id("native-busy")
                    .debug_selector(|| "native-busy".into())
                    .role(gpui::Role::Status)
                    .aria_label("Working")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(status_spinner(
                        "native-busy-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::text_dim(),
                    ))
                    .child("Working…"),
            );
        }
        let mut head = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(title_row);
        if !description.is_empty() {
            let description_selector = format!("native-description-{}", self.plugin_id);
            head = head.child(
                div()
                    .id(SharedString::from(description_selector.clone()))
                    .debug_selector(move || description_selector.clone())
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(description),
            );
        }
        div()
            .id("native-page")
            .debug_selector(|| "native-page".into())
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_4()
            .p(px(shell::DETAIL_PADDING))
            .child(head)
            .child(
                div()
                    .id("native-page-body")
                    .debug_selector(|| "native-page-body".into())
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
    }
}

fn collect_native_fields<'a>(blocks: &'a [NativeBlock], out: &mut Vec<&'a NativeField>) {
    for block in blocks {
        match block {
            NativeBlock::Fields { items } => out.extend(items.iter()),
            NativeBlock::Section { blocks, .. } => collect_native_fields(blocks, out),
            _ => {}
        }
    }
}

fn format_native_number(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else if value.fract() == 0.0 && value.abs() < 9.0e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// Parse one numeric field edit: a finite number is clamped into the field's
/// declared `min..=max`; an empty, non-numeric or non-finite value is invalid
/// and reverts to the plugin's value.
fn parse_native_field(text: &str, min: f64, max: f64) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(min, max))
}

fn render_native_display(block_key: &str, label: Option<&str>, value: &str) -> AnyElement {
    let block_selector = format!("native-block-display-{block_key}");
    let value_selector = format!("native-display-value-{block_key}");
    let value_text = value.to_string();
    let mut column = div()
        .debug_selector(move || block_selector.clone())
        .flex()
        .flex_col()
        .gap_1()
        .w_full();
    if let Some(label) = label.filter(|label| !label.is_empty()) {
        let label_selector = format!("native-display-label-{block_key}");
        column = column.child(
            div()
                .debug_selector(move || label_selector.clone())
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(label.to_string()),
        );
    }
    column
        .child(
            div()
                .id(SharedString::from(value_selector.clone()))
                .debug_selector(move || value_selector.clone())
                .role(gpui::Role::Label)
                .aria_label(value_text)
                .font_family(theme::code_font())
                .text_size(px(theme::font_screen_title()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(value.to_string()),
        )
        .into_any_element()
}

fn render_native_metrics(block_key: &str, items: &[NativeMetric]) -> AnyElement {
    let block_selector = format!("native-block-metrics-{block_key}");
    let mut row = div()
        .debug_selector(move || block_selector.clone())
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_6()
        .w_full();
    for (index, item) in items.iter().enumerate() {
        let item_selector = format!("native-metric-{block_key}-{index}");
        let value_selector = format!("native-metric-value-{block_key}-{index}");
        let label = item.label.clone();
        let value = item.value.clone();
        let spoken = format!("{}: {}", item.label, item.value);
        row = row.child(
            div()
                .id(SharedString::from(item_selector.clone()))
                .debug_selector(move || item_selector.clone())
                .role(gpui::Role::Label)
                .aria_label(spoken)
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(label),
                )
                .child(
                    div()
                        .debug_selector(move || value_selector.clone())
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(value),
                ),
        );
    }
    row.into_any_element()
}

fn render_native_switches(
    block_key: &str,
    items: &[NativeSwitch],
    busy: bool,
    cx: &mut Context<NativePluginPage>,
) -> AnyElement {
    let block_selector = format!("native-block-switches-{block_key}");
    let mut column = div()
        .debug_selector(move || block_selector.clone())
        .w_full()
        .flex()
        .flex_col();
    for (index, item) in items.iter().enumerate() {
        let id = item.id.clone();
        let label = item.label.clone();
        let switch_id = id.clone();
        let box_selector = format!("native-switch-{id}");
        let row_selector = format!("native-switch-row-{id}");
        let switch = Switch::new(SharedString::from(format!("native-switch-toggle-{id}")))
            .checked(item.value)
            .disabled(busy)
            .accessibility_label(label.clone())
            .on_click(cx.listener(
                move |page: &mut NativePluginPage,
                      value: &bool,
                      _window: &mut Window,
                      cx: &mut Context<NativePluginPage>| {
                    page.invoke_action(&switch_id, NativeActionValue::Bool(*value), cx);
                },
            ));
        let control = div()
            .debug_selector(move || box_selector.clone())
            .flex_shrink_0()
            .child(switch);
        column = column.child(kit_settings::row(row_selector, label, control, index == 0));
    }
    column.into_any_element()
}

fn native_loading_state() -> AnyElement {
    div()
        .id("native-loading")
        .debug_selector(|| "native-loading".into())
        .role(gpui::Role::Status)
        .aria_label("Loading plugin")
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(theme::font_body()))
        .text_color(theme::text_dim())
        .child(status_spinner(
            "native-loading-spinner",
            "icons/icon-spinner.svg",
            px(theme::icon_small()),
            theme::text_dim(),
        ))
        .child("Loading plugin…")
        .test_support()
        .into_any_element()
}

fn native_empty_state() -> AnyElement {
    div()
        .id("native-empty")
        .debug_selector(|| "native-empty".into())
        .role(gpui::Role::Status)
        .aria_label("No plugin content")
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(theme::font_body()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child("Nothing to show yet"),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child("This plugin has not reported any content."),
        )
        .test_support()
        .into_any_element()
}

fn native_error_state(
    message: &str,
    retry_enabled: bool,
    cx: &mut Context<NativePluginPage>,
) -> AnyElement {
    shell::card()
        .id("native-error")
        .debug_selector(|| "native-error".into())
        .role(gpui::Role::Alert)
        .aria_label(format!("Plugin error: {message}"))
        .gap_1()
        .p_4()
        .child(
            div()
                .text_size(px(theme::font_body()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::DANGER)
                .child("The plugin could not be shown"),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(message.to_string()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_1()
                .child(neutral_button(
                    "native-retry",
                    "Retry",
                    retry_enabled,
                    cx.listener(|page: &mut NativePluginPage, _, _, cx| page.retry(cx)),
                )),
        )
        .test_support()
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{PollAnswer, format_native_number, parse_native_field, poll_answer};

    #[test]
    fn a_delayed_poll_answer_is_discarded_after_an_action_supersedes_it() {
        // The poll started at epoch 7; an invoke then bumped the page to epoch
        // 8. Whether the action's view already landed or is still in flight,
        // the delayed poll answer must not overwrite it and the loop lives on.
        assert_eq!(poll_answer(true, 3, 3, 7, 8), PollAnswer::Discard);
    }

    #[test]
    fn a_poll_answer_from_a_parked_or_replaced_loop_stops() {
        assert_eq!(poll_answer(false, 3, 3, 7, 7), PollAnswer::Stop);
        assert_eq!(poll_answer(true, 2, 3, 7, 7), PollAnswer::Stop);
    }

    #[test]
    fn the_current_poll_answer_applies() {
        assert_eq!(poll_answer(true, 3, 3, 7, 7), PollAnswer::Apply);
    }

    #[test]
    fn native_field_values_format_integrals_and_decimals() {
        assert_eq!(format_native_number(0.0), "0");
        assert_eq!(format_native_number(-0.0), "0");
        assert_eq!(format_native_number(25.0), "25");
        assert_eq!(format_native_number(25.5), "25.5");
        assert_eq!(format_native_number(-3.0), "-3");
    }

    #[test]
    fn native_field_input_clamps_and_rejects_non_numbers() {
        assert_eq!(parse_native_field(" 30 ", 1.0, 1440.0), Some(30.0));
        assert_eq!(parse_native_field("0", 1.0, 1440.0), Some(1.0));
        assert_eq!(parse_native_field("99999", 1.0, 1440.0), Some(1440.0));
        assert_eq!(parse_native_field("2.5", 1.0, 12.0), Some(2.5));
        assert_eq!(parse_native_field("", 1.0, 12.0), None);
        assert_eq!(parse_native_field("abc", 1.0, 12.0), None);
        assert_eq!(parse_native_field("NaN", 1.0, 12.0), None);
        assert_eq!(parse_native_field("inf", 1.0, 12.0), None);
    }

    #[test]
    fn native_field_parsing_handles_negative_and_fixed_bounds() {
        assert_eq!(parse_native_field("-5", 1.0, 12.0), Some(1.0));
        assert_eq!(parse_native_field("1.5", 1.5, 1.5), Some(1.5));
        assert_eq!(parse_native_field("  ", 1.0, 12.0), None);
    }
}
