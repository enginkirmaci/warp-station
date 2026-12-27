//! Active plugin rail entries and the embedded declarative plugin page.
//!
//! Only installed packages that Station has activated get a rail entry. The
//! page is scoped to one plugin id: selecting it lazily creates the page, which
//! asks the plugin for its `ui` view on open and once a second while its section
//! is selected and the window is active and visible. Actions and list rows that
//! carry an action id send `invoke` and apply the returned view; the controls
//! are disabled while that request is in flight. A manifest `window: true`
//! adds the header's "Open window" action on the same single process. Any
//! failure parks polling and shows the error with an explicit Retry, which
//! re-acquires the Store's one session; nothing restarts automatically.

use crate::store::Store;
pub use crate::store::plugins::InstalledPlugin;
use crate::store::plugins::plugin_runtime;
use crate::theme;
use crate::ui::{A11y as _, neutral_button, primary_button, status_spinner};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, Entity, FontWeight, ScrollHandle, SharedString, Window, div, px,
};
use gpui_kit::TestSupportExt as _;
use std::time::Duration;
use warp_station_core::plugin::{
    PluginAction, PluginActionKind, PluginBlock, PluginError, PluginListItem, PluginSession,
    PluginTone, PluginView,
};
use warpui_kit_core::shell;

/// The standard icon for a third-party plugin's rail entry.
pub const PLUGIN_ICON: &str = "icons/icon-plugin.svg";

/// The first-party plugin ids that own Station's built-in rich rail entry and
/// page instead of a generic plugin entry: Pomodoro keeps its own location
/// between Summary and Tools and its own `PomodoroPage`.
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
        let element = match block {
            PluginBlock::Markdown { text } => render_markdown(block_index, text),
            PluginBlock::List { items } => render_list(block_index, items, busy, cx),
            PluginBlock::Status { label, tone } => render_status(block_index, label, *tone),
            PluginBlock::Actions { items } => render_actions(block_index, items, busy, cx),
        };
        column = column.child(element);
    }
    column.into_any_element()
}

fn render_markdown(block_index: usize, text: &str) -> AnyElement {
    let selector = format!("plugin-block-markdown-{block_index}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .child(crate::ui::markdown::text_view_markdown(
            ElementId::Name(format!("plugin-markdown-{block_index}").into()),
            SharedString::from(text.to_string()),
        ))
        .into_any_element()
}

fn render_list(
    block_index: usize,
    items: &[PluginListItem],
    busy: bool,
    cx: &mut Context<PluginPage>,
) -> AnyElement {
    let selector = format!("plugin-block-list-{block_index}");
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
        card = card.child(render_list_item(block_index, item_index, item, busy, cx));
    }
    card.into_any_element()
}

fn render_list_item(
    block_index: usize,
    item_index: usize,
    item: &PluginListItem,
    busy: bool,
    cx: &mut Context<PluginPage>,
) -> AnyElement {
    let action = item
        .action
        .clone()
        .filter(|action| !action.trim().is_empty());
    let clickable = action.is_some() && !busy;
    let row_selector = format!("plugin-list-row-{block_index}-{item_index}");
    let title_selector = format!("plugin-list-title-{block_index}-{item_index}");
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
                    move |page: &mut PluginPage, _: &gpui::ClickEvent, _: &mut Window, cx| {
                        page.invoke_action(&action_id, cx);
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

fn render_status(block_index: usize, label: &str, tone: PluginTone) -> AnyElement {
    let tone = tone_color(tone);
    let selector = format!("plugin-status-{block_index}");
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

fn render_actions(
    block_index: usize,
    items: &[PluginAction],
    busy: bool,
    cx: &mut Context<PluginPage>,
) -> AnyElement {
    let selector = format!("plugin-block-actions-{block_index}");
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
        let id = SharedString::from(format!("plugin-action-{block_index}-{}", action.id));
        let action_id = action.id.clone();
        let on_click = cx.listener(
            move |page: &mut PluginPage, _: &gpui::ClickEvent, _: &mut Window, cx| {
                page.invoke_action(&action_id, cx);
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

#[cfg(test)]
mod tests {
    use super::{PollAnswer, poll_answer};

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
}
