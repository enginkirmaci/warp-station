//! The detail pane's Pull requests and Issues tabs. Both open on a toolbar with
//! Open and Closed and the New verb, and both are the design's workbench: a 320
//! work list beside the selected item, or — below 900 px of pane — one at a
//! time with Back. The detail column is the pull request (or the form being
//! written) on one tab and the issue on the other; Issues keeps its filter and
//! Sort over the list.

use crate::store::{Pane, Store};
use crate::theme;
use crate::ui::A11y;
use crate::ui::icon;
use crate::ui::issue_detail::IssueDetailView;
use crate::ui::new_pull::NewPullView;
use crate::ui::pull_request::{PullRequestView, menu_layer};
use crate::ui::repos::{segment, segment_row};
use crate::ui::resize;
use gpui::prelude::*;
use gpui::{
    Bounds, Context, Entity, FocusHandle, FontWeight, MouseButton, Pixels, Point, ScrollStrategy,
    SharedString, UniformListScrollHandle, Window, div, px, uniform_list,
};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use warp_station_core::activity::{ActivityItem, ActivityKind, ActivitySource, IssueSort};
use warp_station_core::azure::AzureSnapshot;
use warp_station_core::github::GitHubSnapshot;
use warpui_kit_core::actions::ActionSpec;
use warpui_kit_core::shell;
use warpui_kit_core::{list_nav, pane_nav};

/// The pane width under which the list column and the pull request stop
/// sharing the pane.
const STACKED_PANE: f32 = 900.;
/// The work list row pitch: the 58-high row plus the hairline between rows.
const WORK_ROW_H: f32 = 59.;

std::thread_local! {
    /// How many times this thread's work list converted source rows into
    /// `ActivityItem`s. Only probes read it: an idle repaint shares the cached
    /// list instead of rebuilding it.
    static ACTIVITY_ITEM_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times this thread's work list rebuilt the filtered/sorted
    /// visible vector from the cached source rows.
    static VISIBLE_ITEM_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many rows the virtualized work list built. Only the viewport's rows
    /// are built each frame.
    static ACTIVITY_ROW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The source `ActivityItem` conversion count on this thread, for probes.
pub fn activity_item_builds() -> usize {
    ACTIVITY_ITEM_BUILDS.with(std::cell::Cell::get)
}

/// The filtered/sorted visible vector rebuild count on this thread, for probes.
pub fn visible_item_builds() -> usize {
    VISIBLE_ITEM_BUILDS.with(std::cell::Cell::get)
}

/// The work-list row build count on this thread, for probes.
pub fn activity_row_builds() -> usize {
    ACTIVITY_ROW_BUILDS.with(std::cell::Cell::get)
}

/// The identity of one item vector: its heap address and length. The cache
/// stores this instead of an `Arc<Snapshot>` (or even a `Weak`): `Arc::make_mut`
/// copies whenever any strong *or* weak reference exists, so a runs-only
/// update would clone the whole snapshot — pulls, issues and work items
/// included — if the view kept the snapshot alive. The item vectors themselves
/// change allocation only when a pass replaces the list; a runs-only update
/// leaves these pointers intact, so the conversion stays cached.
type RowsIdentity = (usize, usize);

fn rows_identity<T>(rows: &[T]) -> RowsIdentity {
    (rows.as_ptr() as usize, rows.len())
}

/// The item vectors and list mode one raw item list was converted from.
struct ItemListSource {
    folder: Option<String>,
    pull_requests: bool,
    closed: bool,
    github_on: bool,
    azure_on: bool,
    github_rows: Option<RowsIdentity>,
    azure_rows: Option<RowsIdentity>,
    /// Closed rows per source (GitHub, then Azure) when `closed` is set.
    closed_rows: [Option<RowsIdentity>; 2],
}

impl ItemListSource {
    fn matches(&self, other: &Self) -> bool {
        self.folder == other.folder
            && self.pull_requests == other.pull_requests
            && self.closed == other.closed
            && self.github_on == other.github_on
            && self.azure_on == other.azure_on
            && self.github_rows == other.github_rows
            && self.azure_rows == other.azure_rows
            && self.closed_rows == other.closed_rows
    }
}

/// The work list's conversion and filter/sort cache: the source identity that
/// produced `raw`, the query and sort `visible` was built with, and the shared
/// vectors the renderer and keyboard cursor read.
struct ItemListCache {
    source: ItemListSource,
    raw: Rc<Vec<ActivityItem>>,
    query: String,
    sort: IssueSort,
    visible: Rc<Vec<ActivityItem>>,
}

fn build_source_items(
    source: &ItemListSource,
    github: Option<&GitHubSnapshot>,
    azure: Option<&AzureSnapshot>,
    closed_rows: &[Option<Arc<Vec<ActivityItem>>>; 2],
) -> Vec<ActivityItem> {
    if source.closed {
        let capacity = closed_rows.iter().flatten().map(|rows| rows.len()).sum();
        let mut rows = Vec::with_capacity(capacity);
        for source_rows in closed_rows.iter().flatten() {
            rows.extend(source_rows.iter().cloned());
        }
        return rows;
    }
    let mut rows = Vec::new();
    if source.github_on
        && let Some(snapshot) = github
    {
        let items = if source.pull_requests {
            &snapshot.pulls
        } else {
            &snapshot.issues
        };
        rows.reserve(items.len());
        rows.extend(items.iter().map(ActivityItem::of_github));
    }
    if source.azure_on
        && let Some(snapshot) = azure
    {
        let kind = if source.pull_requests {
            ActivityKind::PullRequest
        } else {
            ActivityKind::Issue
        };
        let items = if source.pull_requests {
            &snapshot.pulls
        } else {
            &snapshot.work_items
        };
        rows.reserve(items.len());
        rows.extend(items.iter().map(|item| ActivityItem::of_azure(item, kind)));
    }
    rows
}

/// The visible rows for `(source, query, sort)`, converting the source rows
/// only when the source identity changed and filtering/sorting only when the
/// source, filter or sort changed. The returned `Rc` is shared with the view's
/// cursor so neither the renderer nor the keyboard clones the list.
#[expect(
    clippy::too_many_arguments,
    reason = "the cache key and each source row are read separately by the two call sites"
)]
fn visible_items(
    cache: &mut Option<ItemListCache>,
    pull_requests: bool,
    source: ItemListSource,
    github: Option<&GitHubSnapshot>,
    azure: Option<&AzureSnapshot>,
    closed_rows: &[Option<Arc<Vec<ActivityItem>>>; 2],
    query: &str,
    sort: IssueSort,
) -> Rc<Vec<ActivityItem>> {
    let filter = !pull_requests;
    // Pull requests carry no filter or sort control; keying them as empty keeps
    // unrelated Issues state from rebuilding the pull request list.
    let query_key = if filter { query } else { "" };
    let sort_key = if filter { sort } else { IssueSort::default() };
    let source_same = cache
        .as_ref()
        .is_some_and(|cached| cached.source.matches(&source));
    let raw = if source_same {
        cache
            .as_ref()
            .expect("source_same implies a cached list")
            .raw
            .clone()
    } else {
        ACTIVITY_ITEM_BUILDS.with(|count| count.set(count.get() + 1));
        Rc::new(build_source_items(&source, github, azure, closed_rows))
    };
    if source_same
        && cache
            .as_ref()
            .is_some_and(|cached| cached.query == query_key && cached.sort == sort_key)
    {
        return cache
            .as_ref()
            .expect("source_same implies a cached list")
            .visible
            .clone();
    }
    let visible = if !filter {
        raw.clone()
    } else {
        VISIBLE_ITEM_BUILDS.with(|count| count.set(count.get() + 1));
        let mut rows = (*raw).clone();
        sort_key.sort(&mut rows);
        rows.retain(|item| item.matches(query_key));
        Rc::new(rows)
    };
    *cache = Some(ItemListCache {
        source,
        raw,
        query: query_key.to_string(),
        sort: sort_key,
        visible: visible.clone(),
    });
    visible
}

/// The row's identity in the list: the platform and the item's number. The
/// kind is implied by the tab the view belongs to.
type ActivityRowKey = (u8, u64);

fn activity_key(item: &ActivityItem) -> ActivityRowKey {
    (
        match item.source {
            ActivitySource::GitHub => 0,
            ActivitySource::Azure => 1,
        },
        item.number,
    )
}

/// One row's right-click card while it is open.
#[derive(Clone)]
struct ActivityRowMenu {
    item: ActivityItem,
    at: Point<Pixels>,
}

/// One work-list row's verbs, described once: the row, its right-click menu
/// and the shortcut sheet read the same specs. Only verbs the app already
/// answers are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivityVerb {
    Open,
    OpenExternal,
    CopyLink,
}

impl ActivityVerb {
    /// The verbs this row offers, in card order. An Azure work item has no
    /// pane of its own, so its Open is the browser open; a row without a URL
    /// offers no link verbs.
    pub(crate) fn verbs(item: &ActivityItem) -> Vec<Self> {
        let work_item = item.source == ActivitySource::Azure && item.kind == ActivityKind::Issue;
        let mut verbs = vec![Self::Open];
        if !work_item {
            verbs.push(Self::OpenExternal);
        }
        if !item.url.is_empty() {
            verbs.push(Self::CopyLink);
        }
        verbs
    }

    pub(crate) fn spec(self, item: &ActivityItem) -> ActionSpec {
        let reference = item.reference();
        let platform = match item.source {
            ActivitySource::GitHub => "GitHub",
            ActivitySource::Azure => "Azure DevOps",
        };
        match self {
            Self::Open => {
                let work_item =
                    item.source == ActivitySource::Azure && item.kind == ActivityKind::Issue;
                let (icon, effect) = if work_item {
                    (
                        "icons/icon-azure-devops.svg",
                        format!("Open {reference} on {platform} in the browser"),
                    )
                } else {
                    (
                        match item.kind {
                            ActivityKind::PullRequest => "icons/icon-git-pull-request.svg",
                            ActivityKind::Issue => "icons/icon-issue.svg",
                        },
                        format!("Open {reference}: {}", item.title),
                    )
                };
                ActionSpec::new("activity-menu-open", "Open")
                    .effect(effect)
                    .icon(icon)
            }
            Self::OpenExternal => {
                ActionSpec::new("activity-menu-open-external", format!("Open on {platform}"))
                    .effect(format!("Open {reference} on {platform} in the browser"))
                    .icon(match item.source {
                        ActivitySource::GitHub => "icons/icon-github.svg",
                        ActivitySource::Azure => "icons/icon-azure-devops.svg",
                    })
            }
            Self::CopyLink => ActionSpec::new("activity-menu-copy-link", "Copy link")
                .effect(format!("Copy the link to {reference}"))
                .icon("icons/icon-copy.svg"),
        }
    }

    /// Runs the verb on its row; the store owns every side effect.
    pub(crate) fn run(self, store: &Entity<Store>, item: &ActivityItem, cx: &mut gpui::App) {
        match self {
            Self::Open => store.update(cx, |store, cx| store.open_activity_row(item.clone(), cx)),
            Self::OpenExternal => {
                if item.url.is_empty() {
                    return;
                }
                if let Err(err) = warp_station_core::terminal::open_url(&item.url) {
                    store.update(cx, |store, cx| {
                        store.notify_error(format!("open failed: {err}"));
                        cx.notify();
                    });
                }
            }
            Self::CopyLink => {
                crate::ui::overview::copy_with_toast(item.url.clone(), "Link copied", store, cx);
            }
        }
    }
}

pub struct ItemListView {
    store: Entity<Store>,
    pull_requests: bool,
    /// The pull request the workbench shows beside the list.
    pull: Entity<PullRequestView>,
    /// The Azure pull request's pane: the merged list's Azure rows open it.
    azure_pull: Entity<crate::ui::azure_pull::AzurePullView>,
    /// The form that replaces it while a pull request is being written.
    new_pull: Entity<NewPullView>,
    /// The issue the Issues tab's workbench shows beside the list.
    issue_detail: Entity<IssueDetailView>,
    filter: Entity<InputState>,
    query: String,
    /// The filter resets when the view changes.
    folder: Option<String>,
    closed: bool,
    sort_open: bool,
    /// The Sort trigger's bounds, captured at prepaint so the menu drops from
    /// the button that opened it.
    sort_trigger: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Setting the field needs the window, so this waits for the next render.
    clear_filter: bool,
    /// The list's keyboard focus and its offset.
    list_focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    /// The rows the last render laid out, in the order the cursor steps.
    visible: Rc<Vec<ActivityItem>>,
    /// The converted source rows and the filtered/sorted visible vector, kept
    /// across frames until a snapshot, mode, query or sort moves.
    list_cache: Option<ItemListCache>,
    /// The panes on screen this frame: the list column registers itself, and
    /// the detail's rails register from their own views.
    pane_nav: Rc<pane_nav::PaneNav>,
    /// The row whose right-click card is up, and where the pointer opened it.
    activity_menu: Option<ActivityRowMenu>,
    /// Each drawn row's bounds from the last prepaint, keyed by platform and
    /// number, so a key-opened card hangs off its row, not the pointer.
    activity_row_bounds: Rc<RefCell<HashMap<ActivityRowKey, Bounds<Pixels>>>>,
}

impl ItemListView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Entity<Store>,
        pull: Entity<PullRequestView>,
        azure_pull: Entity<crate::ui::azure_pull::AzurePullView>,
        new_pull: Entity<NewPullView>,
        issue_detail: Entity<IssueDetailView>,
        pull_requests: bool,
        pane_nav: Rc<pane_nav::PaneNav>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter issues"));
        cx.subscribe(&filter, |this, filter, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = filter.read(cx).value().trim().to_lowercase();
                cx.notify();
            }
        })
        .detach();
        Self {
            store,
            pull_requests,
            pull,
            azure_pull,
            new_pull,
            issue_detail,
            filter,
            query: String::new(),
            folder: None,
            closed: false,
            sort_open: false,
            sort_trigger: Rc::new(Cell::new(None)),
            clear_filter: false,
            list_focus: cx.focus_handle(),
            list_scroll: UniformListScrollHandle::default(),
            visible: Rc::new(Vec::new()),
            list_cache: None,
            pane_nav,
            activity_menu: None,
            activity_row_bounds: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    /// The open pull request's head menus and the row card, for an outside
    /// press: only those, never the page or the filter behind them.
    pub fn close_menus(&mut self, cx: &mut Context<Self>) {
        self.pull.update(cx, |view, cx| {
            view.close_menus(cx);
        });
        self.azure_pull.update(cx, |view, cx| {
            view.close_menus(cx);
        });
        if self.activity_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Whether a row's verb card is up, so the page's row keymap stays out.
    pub fn row_menu_open(&self) -> bool {
        self.activity_menu.is_some()
    }

    /// Closes the row's card; returns whether one was up.
    pub fn dismiss_row_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.activity_menu.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// A right press on a row: where the row can become the selection and
    /// both columns show, it does (the detail follows, as a left press does);
    /// a stacked pane stays on the list so the card it opens stays on screen,
    /// and an Azure work item has no pane to select.
    fn open_activity_menu(
        &mut self,
        item: ActivityItem,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stacked = self.store.read(cx).pane_width < STACKED_PANE;
        let work_item = item.source == ActivitySource::Azure && item.kind == ActivityKind::Issue;
        if !stacked && !work_item {
            self.store
                .update(cx, |store, cx| store.open_activity_row(item.clone(), cx));
        }
        self.activity_menu = Some(ActivityRowMenu { item, at });
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// `Shift+F10` / the Menu key on the focused list: the selected row's
    /// card opens at its own bounds.
    fn open_cursor_activity_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(selected) = self.store.read(cx).open_activity(self.pull_requests) else {
            return false;
        };
        let Some(item) = self
            .visible
            .iter()
            .find(|row| {
                row.source == selected.source
                    && row.kind == selected.kind
                    && row.number == selected.number
            })
            .cloned()
        else {
            return false;
        };
        let Some(at) = self
            .activity_row_bounds
            .borrow()
            .get(&activity_key(&item))
            .map(|bounds| bounds.origin)
        else {
            return false;
        };
        self.open_activity_menu(item, at, window, cx);
        true
    }

    /// The row's verb card over the list: a header names the row, then its
    /// table's verbs. Only verbs the row's platform and kind really answer
    /// are listed. Running a row, a press outside or Escape closes it.
    fn render_activity_menu(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.activity_menu.clone()?;
        let item = menu.item.clone();
        let still_there = self.visible.iter().any(|row| {
            row.source == item.source && row.kind == item.kind && row.number == item.number
        });
        if !still_there {
            self.activity_menu = None;
            return None;
        }

        let mut card = crate::ui::pull_request::menu_shell("activity-row-menu");
        card = card.child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(format!("{} · {}", item.reference(), item.title)),
        );
        for verb in ActivityVerb::verbs(&item) {
            let spec = verb.spec(&item);
            let store = self.store.clone();
            let view = cx.entity();
            let item = item.clone();
            let id = spec.id;
            card = card.child(spec.menu_row(id, theme::font_control(), move |_, _, cx| {
                verb.run(&store, &item, cx);
                view.update(cx, |this, cx| {
                    this.dismiss_row_menu(cx);
                });
            }));
        }
        let close = {
            let view = cx.entity();
            move |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                view.update(cx, |this, cx| {
                    this.dismiss_row_menu(cx);
                });
            }
        };
        let catcher = div()
            .id("activity-row-menu-catcher")
            .debug_selector(|| "activity-row-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, close.clone())
            .on_mouse_down(MouseButton::Right, close)
            .child(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(menu.at)
                    .offset(gpui::point(px(6.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }

    /// Escape: the workbench's form or pull request first, then the Sort menu,
    /// then the filter. Returns whether it took the key.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.activity_menu.take().is_some() {
            cx.notify();
            return true;
        }
        // the workbench's pull request is the innermost surface on the tab
        if self.pull_requests {
            if self.new_pull.update(cx, |view, cx| view.dismiss(cx)) {
                return true;
            }
            if self.pull.update(cx, |view, cx| view.dismiss(cx)) {
                return true;
            }
            if self.store.read(cx).new_pull.is_some() {
                // below 900 px the form is the whole pane, so Escape is Back
                if self.new_pull.read(cx).stacked {
                    self.store.update(cx, |store, cx| store.close_new_pull(cx));
                    return true;
                }
            } else if self.pull.read(cx).stacked && self.store.read(cx).open_pull.is_some() {
                self.store
                    .update(cx, |store, cx| store.close_pull_request(cx));
                return true;
            }
        } else if self.issue_detail.read(cx).stacked && self.store.read(cx).open_issue.is_some() {
            self.store.update(cx, |store, cx| store.close_issue(cx));
            return true;
        }
        if self.sort_open {
            self.sort_open = false;
            cx.notify();
            return true;
        }
        if !self.query.is_empty() {
            self.clear_filter = true;
            cx.notify();
            return true;
        }
        false
    }

    fn set_closed(&mut self, closed: bool, cx: &mut Context<Self>) {
        self.closed = closed;
        self.sort_open = false;
        // the filter belongs to the view it was typed in, not to the tab
        self.clear_filter = !self.query.is_empty();
        // the selected item belongs to the list it came from
        if self.pull_requests {
            self.store.update(cx, |store, cx| {
                store.close_new_pull(cx);
                store.close_pull_request(cx);
            });
        } else {
            self.store.update(cx, |store, cx| store.close_issue(cx));
        }
        if closed {
            let pull_requests = self.pull_requests;
            self.store.update(cx, |s, _| s.load_closed(pull_requests));
        }
        cx.notify();
    }

    // the filter field needs the window to draw its focus edge
    #[allow(clippy::too_many_arguments)]
    fn render_toolbar(
        &self,
        open_count: usize,
        closed_count: Option<usize>,
        new_target: Option<NewTarget>,
        show_controls: bool,
        sort: IssueSort,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity();
        let closed_view = this.clone();
        let sort_trigger = self.sort_trigger.clone();
        let label = new_verb(
            self.pull_requests,
            new_target.as_ref().map(|target| target.source),
        );
        let (open_id, closed_id) = if self.pull_requests {
            ("pr-state-open", "pr-state-closed")
        } else {
            ("issue-state-open", "issue-state-closed")
        };
        div()
            .flex_shrink_0()
            .h(px(52.))
            .px(px(shell::DETAIL_PADDING))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                segment_row()
                    .child(segment(
                        open_id,
                        "Open",
                        Some(open_count),
                        !self.closed,
                        move |_, _, cx| this.update(cx, |this, cx| this.set_closed(false, cx)),
                    ))
                    .child(segment(
                        closed_id,
                        "Closed",
                        closed_count,
                        self.closed,
                        move |_, _, cx| {
                            closed_view.update(cx, |this, cx| this.set_closed(true, cx))
                        },
                    )),
            )
            .when(show_controls, |bar| {
                bar.child(
                    div()
                        .w(px(240.))
                        .debug_selector(|| "issue-filter".into())
                        .child(warpui_kit_core::field::text(
                            "issue-filter-field",
                            &self.filter,
                            window,
                            cx,
                        )),
                )
                .child(
                    div()
                        .on_prepaint(move |bounds, _, _| sort_trigger.set(Some(bounds)))
                        .child(
                            div()
                                .id("issue-sort")
                                .debug_selector(|| "issue-sort".into())
                                .a11y_button(format!("Sort: {}", sort.label()))
                                .cursor_pointer()
                                .h(px(shell::CONTROL_HEIGHT))
                                .px_2()
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(theme::font_control()))
                                .text_color(theme::text_muted())
                                .hover(|s| s.bg(theme::raised()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sort_open = !this.sort_open;
                                    cx.notify();
                                }))
                                .child("Sort:")
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::text())
                                        .child(sort.label()),
                                )
                                .child(icon(
                                    "icons/icon-chevron-down.svg",
                                    px(theme::icon_tiny()),
                                    theme::text_muted(),
                                )),
                        ),
                )
            })
            .child(div().flex_1())
            .when_some(new_target, |bar, target| {
                // the workbench's detail owns the one filled primary, so the
                // list's New stays a plain button — and a pull request is
                // written in the pane on either platform
                let store = self.store.clone();
                let pull_requests = self.pull_requests;
                let url = target.url.clone();
                bar.child(
                    div()
                        .id("list-new")
                        .debug_selector(|| "list-new".into())
                        .a11y_button(label)
                        .cursor_pointer()
                        .h(px(shell::CONTROL_HEIGHT))
                        .px_3()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .bg(theme::panel())
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .hover(|s| s.bg(theme::raised()))
                        .on_click(move |_, _, cx| {
                            if pull_requests {
                                store.update(cx, |store, cx| store.start_new_pull(cx));
                            } else if let Some(url) = url.as_ref() {
                                let _ = warp_station_core::terminal::open_url(url);
                            }
                        })
                        .child(icon(
                            "icons/icon-plus.svg",
                            px(theme::icon_small()),
                            theme::text_dim(),
                        ))
                        .child(label),
                )
            })
    }

    fn render_sort_menu(&self, current: IssueSort, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut menu = div()
            .id("issue-sort-menu")
            .debug_selector(|| "issue-sort-menu".into())
            .w(px(200.))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::popup())
            .shadow_lg()
            .occlude()
            .flex()
            .flex_col()
            .gap(px(2.));
        for sort in IssueSort::ALL {
            let selector = format!("issue-sort-{}", sort.key());
            menu = menu.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_toggle(sort.label(), sort == current)
                    .cursor_pointer()
                    .rounded(px(6.))
                    .h(px(32.))
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(theme::font_control()))
                    .text_color(theme::text())
                    .hover(|d| d.bg(theme::HOVER))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| s.set_issue_sort(sort, cx));
                        this.sort_open = false;
                        cx.notify();
                    }))
                    .child(sort.label())
                    .when(sort == current, |d| {
                        d.child(icon(
                            "icons/icon-check.svg",
                            px(theme::icon_small()),
                            theme::accent_ink(),
                        ))
                    }),
            );
        }
        let trigger = self.sort_trigger.clone();
        let close = cx.entity();
        let outside = cx.entity();
        menu = menu.on_mouse_down_out(move |_, _, cx| {
            outside.update(cx, |this, cx| {
                this.sort_open = false;
                cx.notify();
            });
        });
        menu_layer("issue-sort-layer", menu, &trigger, move |_, _, cx| {
            close.update(cx, |this, cx| {
                this.sort_open = false;
                cx.notify();
            });
        })
    }
}

impl Render for ItemListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let (folder, github, azure, sort, azure_enabled, azure_token) = {
            let store = self.store.read(cx);
            let folder = store.selected_repo.clone();
            let github = folder
                .as_ref()
                .and_then(|f| store.github_by_folder.get(f).cloned());
            let azure = folder
                .as_ref()
                .and_then(|f| store.azure_by_folder.get(f).cloned());
            let (azure_enabled, token) = store.settings_with(|settings| {
                (
                    settings.repos.enable_azure_devops,
                    warp_station_core::azure::resolve_pat(&settings.repos.azure_devops_pat)
                        .is_some(),
                )
            });
            (
                folder,
                github,
                azure,
                store.issue_sort(),
                azure_enabled,
                token,
            )
        };
        if self.folder != folder {
            self.folder = folder.clone();
            self.closed = false;
            self.sort_open = false;
            self.clear_filter = !self.query.is_empty();
        }
        // a pull request that was just created lands in the Open list
        if self
            .store
            .update(cx, |store, _| std::mem::take(&mut store.pull_created))
        {
            self.closed = false;
        }
        if std::mem::take(&mut self.clear_filter) {
            self.filter
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.query.clear();
        }
        let title = if self.pull_requests {
            "pull requests"
        } else {
            "issues"
        };
        // both platforms answer the same tab; each contributes whatever it
        // resolved, and one that resolved nothing is simply not there
        let folder_text = folder.clone().unwrap_or_default();
        let shown = |source: ActivitySource| self.store.read(cx).source_shown(&folder_text, source);
        let github_on = shown(ActivitySource::GitHub);
        let azure_on = shown(ActivitySource::Azure);
        let connected = github_on || azure_on;
        // An empty tab names the platform that is switched on, not the one that
        // happened to answer: an Azure-only setup has to point at Azure, and at
        // the token Settings holds when that is what it is waiting for.
        let azure_named = azure_enabled && !github_on;
        let azure_token_missing = azure_named && !azure_token;

        // the tab's count is the open rows even while the closed view is up;
        // it needs only the snapshot lengths, never a converted list
        let open_total = {
            let github_rows = if github_on {
                github.as_ref().map_or(0, |snapshot| {
                    if self.pull_requests {
                        snapshot.pulls.len()
                    } else {
                        snapshot.issues.len()
                    }
                })
            } else {
                0
            };
            let azure_rows = if azure_on {
                azure.as_ref().map_or(0, |snapshot| {
                    if self.pull_requests {
                        snapshot.pulls.len()
                    } else {
                        snapshot.work_items.len()
                    }
                })
            } else {
                0
            };
            github_rows + azure_rows
        };

        // the closed list is per source: one may answer while the other is
        // still out, and one may fail without hiding the other's rows
        let (closed_rows, closed_loading, failed_sources) = if self.closed {
            let store = self.store.read(cx);
            let mut rows: [Option<Arc<Vec<ActivityItem>>>; 2] = [None, None];
            let mut loading = false;
            let mut failed: Vec<ActivitySource> = Vec::new();
            for (index, source) in [ActivitySource::GitHub, ActivitySource::Azure]
                .into_iter()
                .enumerate()
            {
                if !store.source_shown(&folder_text, source) {
                    continue;
                }
                let key = (folder_text.clone(), self.pull_requests, source);
                match store.closed.get(&key) {
                    Some(answered) => rows[index] = Some(answered.clone()),
                    None if store.closed_failed.contains(&key) => failed.push(source),
                    None => loading = true,
                }
            }
            (rows, loading, failed)
        } else {
            ([None, None], false, Vec::new())
        };
        let closed_failed = !failed_sources.is_empty();
        // The store dedupes (in-flight, cached, or failed-waiting-for-Retry),
        // so asking here is safe: Refresh clears the guard and the next draw
        // re-asks instead of leaving a stale or endless "Loading…".
        if self.closed && connected {
            let pull_requests = self.pull_requests;
            self.store.update(cx, |s, _| s.load_closed(pull_requests));
        }
        // the design gives Pull requests no filter, but Issues keeps its
        // Filter issues field and Sort whether or not the list has rows
        let controls = !self.pull_requests;
        let github_rows = github.as_ref().map(|snapshot| {
            if self.pull_requests {
                rows_identity(&snapshot.pulls)
            } else {
                rows_identity(&snapshot.issues)
            }
        });
        let azure_rows = azure.as_ref().map(|snapshot| {
            if self.pull_requests {
                rows_identity(&snapshot.pulls)
            } else {
                rows_identity(&snapshot.work_items)
            }
        });
        let closed_ids = [
            closed_rows[0]
                .as_ref()
                .map(|rows| rows_identity(rows.as_slice())),
            closed_rows[1]
                .as_ref()
                .map(|rows| rows_identity(rows.as_slice())),
        ];
        let source = if self.closed {
            ItemListSource {
                folder: folder.clone(),
                pull_requests: self.pull_requests,
                closed: true,
                github_on,
                azure_on,
                github_rows: None,
                azure_rows: None,
                closed_rows: closed_ids,
            }
        } else {
            ItemListSource {
                folder: folder.clone(),
                pull_requests: self.pull_requests,
                closed: false,
                github_on,
                azure_on,
                github_rows,
                azure_rows,
                closed_rows: [None, None],
            }
        };
        let items = visible_items(
            &mut self.list_cache,
            self.pull_requests,
            source,
            github.as_deref(),
            azure.as_deref(),
            &closed_rows,
            &self.query,
            sort,
        );
        // the count is the list's own, before the filter: an empty tab and a
        // filter that matched nothing are different states
        let total = self.list_cache.as_ref().map_or(0, |cache| cache.raw.len());

        // the New verb follows the platform the rows do: a pull request is
        // written in the in-pane form, so it needs no snapshot URL; GitHub
        // issues and Azure work items open their platform's create page.
        let new_target = if self.pull_requests && github_on {
            Some(NewTarget {
                source: ActivitySource::GitHub,
                url: None,
            })
        } else if github_on {
            github.as_ref().and_then(|snapshot| {
                snapshot.url.as_ref().map(|url| NewTarget {
                    source: ActivitySource::GitHub,
                    url: Some(format!("{url}/issues/new")),
                })
            })
        } else {
            azure.as_ref().and_then(|snapshot| {
                let url = if self.pull_requests {
                    snapshot.new_pull_request_url()
                } else {
                    snapshot.new_work_item_url()
                };
                url.map(|url| NewTarget {
                    source: ActivitySource::Azure,
                    url: Some(url),
                })
            })
        };
        let toolbar = self.render_toolbar(
            open_total,
            None,
            new_target.clone(),
            controls,
            sort,
            window,
            cx,
        );
        let menu = (self.sort_open && controls).then(|| self.render_sort_menu(sort, cx));

        let state = if self.closed { "closed" } else { "open" };
        let repo_name = self
            .store
            .read(cx)
            .selected_entry()
            .map(|repo| repo.name.clone())
            .unwrap_or_default();
        // E2E hook: WARP_STATION_NEW_PULL=1 opens the form once, before the body
        // picks the empty state — a repository with no rows must still show it
        if self
            .store
            .update(cx, |store, _| std::mem::take(&mut store.new_pull_requested))
        {
            self.store.update(cx, |store, cx| store.open_new_pull(cx));
        }
        let writing = self.pull_requests && self.store.read(cx).new_pull.is_some();
        let body = if writing {
            // the form is the detail column even when no row sits beside it:
            // a repository's first pull request starts here
            self.render_workbench(&items, window, cx)
        } else if self.closed && closed_failed && total == 0 {
            let message = format!("Could not load closed {title}.");
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_dim())
                        .child(message),
                )
                .child(retry_button(
                    "closed-retry",
                    self.pull_requests,
                    self.store.clone(),
                ))
                .into_any_element()
        } else if closed_loading {
            empty_state(format!("Loading closed {title}…"))
        } else if !connected {
            empty_note(
                format!("No {state} {title}"),
                missing_target_note(self.pull_requests, azure_named, azure_token_missing),
            )
        } else if total == 0 {
            let detail = if self.closed {
                if repo_name.is_empty() {
                    "Nothing has been closed here yet.".to_string()
                } else {
                    format!("{repo_name} has nothing closed here.")
                }
            } else {
                match new_target.as_ref() {
                    // the toolbar already carries the verb; the empty state
                    // names it so the way forward is not a hunt
                    Some(target) => format!(
                        "Use {} to {} the first one.",
                        new_verb(self.pull_requests, Some(target.source)),
                        if self.pull_requests { "open" } else { "file" },
                    ),
                    None => {
                        missing_target_note(self.pull_requests, azure_named, azure_token_missing)
                    }
                }
            };
            empty_note(format!("No {state} {title}"), detail)
        } else if items.is_empty() {
            let query = self.filter.read(cx).value().trim().to_string();
            no_match(&query, cx)
        } else {
            let workbench = self.render_workbench(&items, window, cx);
            if closed_failed {
                // one source failed while the other answered: its rows stay,
                // with the way to ask again above them
                let message = format!(
                    "Could not load closed {title} from {}.",
                    failed_sources
                        .iter()
                        .map(|source| source.platform())
                        .collect::<Vec<_>>()
                        .join(" or ")
                );
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(note_line(
                        message,
                        retry_button("closed-retry-note", self.pull_requests, self.store.clone()),
                    ))
                    .child(workbench)
                    .into_any_element()
            } else {
                workbench
            }
        };

        div()
            .relative()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(body)
            .children(menu)
            .into_any_element()
    }
}

impl ItemListView {
    /// The design's workbench: the 320 work list, a hairline, and the selected
    /// item's detail. Below 900 px of pane the two take turns and Back returns
    /// to the list. The detail column is the pull request (or the form being
    /// written) on the Pull requests tab and the issue on the Issues tab.
    fn render_workbench(
        &mut self,
        items: &Rc<Vec<ActivityItem>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // the cursor steps the same rows this frame draws
        self.visible = items.clone();
        // The list owns the row keys only while its handle holds the focus;
        // the head says so with the label's ink and its bottom rule.
        let focused = self.list_focus.is_focused(window);
        let (head_focused, head_idle) = if self.pull_requests {
            ("pr-head-focused", "pr-head-idle")
        } else {
            ("issues-head-focused", "issues-head-idle")
        };
        let pane_width = self.store.read(cx).pane_width;
        let stacked = pane_width < STACKED_PANE;
        // the work list's own width, dragged on its right edge
        let work_list = self.store.read(cx).pane_width(Pane::WorkList);
        // the detail column's own width: the rail-stacking rules read it
        let column_width = if stacked {
            pane_width
        } else {
            pane_width - work_list
        };
        let writing = self.store.read(cx).new_pull.is_some();
        let selected = self
            .store
            .read(cx)
            .open_activity(self.pull_requests)
            // GitHub #12 and Azure #12 are different rows: the selection is
            // the platform's reference, not the number alone
            .map(|open| (open.source, open.number));
        let azure_open = self.pull_requests && self.store.read(cx).open_azure_pull.is_some();
        // the first visible row is the selection where both columns show, but
        // never over the form that is already being written, and never a row
        // whose press leaves the app: a work item opens its web page, and a
        // paint that asked for it would open one on every frame.
        if selected.is_none()
            && let Some(first) = auto_select_row(items.as_slice(), stacked, writing).cloned()
        {
            self.store
                .update(cx, |store, cx| store.open_activity_row(first, cx));
        }
        self.pull.update(cx, |view, _| {
            view.stacked = stacked;
            view.column_width = column_width;
        });
        self.new_pull.update(cx, |view, _| view.stacked = stacked);
        self.azure_pull.update(cx, |view, _| {
            view.stacked = stacked;
            view.column_width = column_width;
        });
        self.issue_detail
            .update(cx, |view, _| view.stacked = stacked);

        let label = if self.closed { "Closed" } else { "Open" };
        let list_selector = if self.pull_requests {
            "pr-list"
        } else {
            "issue-list"
        };
        let column_selector = if self.pull_requests {
            "pr-list-column"
        } else {
            "issue-list-column"
        };
        // only the viewport's rows are built: the list's own uniform-height
        // virtualization draws the visible subset from the cached vector, so
        // a 200-row list costs the same as a 20-row one per frame.
        let rows_handle = items.clone();
        let list_rows = uniform_list(
            SharedString::from(list_selector),
            items.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|index| {
                        let item = &rows_handle[index];
                        this.render_activity_row(
                            item,
                            selected == Some((item.source, item.number)),
                            cx,
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0()
        .track_scroll(&self.list_scroll)
        .debug_selector(move || list_selector.into());
        // the list column is a `←`/`→` stop only while it is on screen; a
        // stacked pane showing the open item hides it behind the detail
        if !stacked || (!writing && selected.is_none()) {
            self.pane_nav.register(&self.list_focus);
        }
        let list = div()
            .id(column_selector)
            .debug_selector(move || column_selector.into())
            .relative()
            .w(px(work_list))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::hairline())
            .bg(theme::surface())
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.handle_list_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.list_focus.is_focused(window) {
                        window.focus(&this.list_focus, cx);
                    }
                }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(40.))
                    .px_4()
                    .debug_selector(move || {
                        if focused {
                            head_focused.to_string()
                        } else {
                            head_idle.to_string()
                        }
                    })
                    .border_b_1()
                    .border_color(if focused {
                        theme::accent()
                    } else {
                        theme::hairline()
                    })
                    .text_size(px(theme::font_meta()))
                    .text_color(if focused {
                        theme::text()
                    } else {
                        theme::text_dim()
                    })
                    .child(format!("{label} {}", items.len()))
                    .child(div().flex_1())
                    // a list one platform answered says so once, in its head;
                    // a merged one leaves each row's tag to speak for itself
                    .children(single_source_of(items).map(source_tag)),
            )
            .child(list_rows)
            // the row card paints over the list it was opened on
            .children(self.render_activity_menu(cx))
            // the work list's edge: only where both columns show, because a
            // stacked pane has one column and nothing to drag against
            .children((!stacked).then(|| resize::handle(Pane::WorkList)));

        let detail =
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(if !self.pull_requests {
                    self.issue_detail.clone().into_any_element()
                } else if writing {
                    self.new_pull.clone().into_any_element()
                } else if azure_open {
                    self.azure_pull.clone().into_any_element()
                } else {
                    self.pull.clone().into_any_element()
                });
        if stacked {
            if writing || selected.is_some() {
                div()
                    .size_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(detail)
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(list)
                    .into_any_element()
            }
        } else {
            resize::row(
                &self.store,
                Pane::WorkList,
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(list)
                    .child(detail),
            )
            .into_any_element()
        }
    }

    /// The list's row keys, dispatched by the focused list only.
    fn handle_list_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.activity_menu.is_some() {
            if event.keystroke.key == "escape" {
                self.dismiss_row_menu(cx);
                cx.stop_propagation();
                return true;
            }
            return false;
        }
        // the ctx-menu key opens the selected row's card; Shift is a modified
        // key here, so it is answered before the pane-move early return
        if list_nav::list_key(event) == Some(list_nav::ListKey::Menu)
            && self.open_cursor_activity_menu(window, cx)
        {
            cx.stop_propagation();
            return true;
        }
        if let Some(dir) = pane_nav::direction(event) {
            return self.pane_nav.move_from(&self.list_focus, dir, window, cx);
        }
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let Some(key) = list_nav::list_key(event) else {
            return false;
        };
        let current = {
            let open = self.store.read(cx).open_activity(self.pull_requests);
            open.and_then(|open| {
                self.visible
                    .iter()
                    .position(|item| (item.source, item.number) == (open.source, open.number))
            })
        };
        let Some(next) = list_nav::step(current, self.visible.len(), key, list_nav::DEFAULT_PAGE)
        else {
            return false;
        };
        let item = self.visible[next].clone();
        self.store
            .update(cx, |store, cx| store.open_activity_row(item, cx));
        self.list_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        true
    }

    /// A row of either list, whichever platform it came from: 58 high, the
    /// platform's reference and the title, then the second line that fits the
    /// kind, the source tag and the age. The selected row takes `raised` and
    /// the 3 px accent edge.
    ///
    /// The press routes by platform and kind: a GitHub pull request or issue
    /// opens its own pane, an Azure pull request opens the Azure pane, and a
    /// work item — which has no pane of its own — opens on Azure.
    fn render_activity_row(
        &self,
        item: &ActivityItem,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        ACTIVITY_ROW_BUILDS.with(|count| count.set(count.get() + 1));
        let closed = self.closed;
        let target = item.clone();
        let store = self.store.clone();
        let menu_item = item.clone();
        let row_key = activity_key(item);
        let menu_bounds = self.activity_row_bounds.clone();
        let age = item
            .updated_at
            .as_deref()
            .and_then(warp_station_core::rel_time::format_rfc3339);
        let selector = format!(
            "{}-{}-{}",
            match item.kind {
                ActivityKind::PullRequest => "PR",
                ActivityKind::Issue => "Issue",
            },
            match item.source {
                ActivitySource::GitHub => "gh",
                ActivitySource::Azure => "az",
            },
            item.number
        );
        let (glyph, ink) = match (item.kind, closed) {
            (ActivityKind::PullRequest, false) => ("icons/icon-git-pull-request.svg", theme::PR),
            (ActivityKind::PullRequest, true) => {
                ("icons/icon-git-pull-request.svg", theme::text_muted())
            }
            (ActivityKind::Issue, false) => ("icons/icon-issue.svg", theme::ISSUE),
            (ActivityKind::Issue, true) => ("icons/icon-issue.svg", theme::text_muted()),
        };

        // the second line says what the kind is about: a branch pair for a
        // pull request, the labels (or type, state and assignee) for an issue
        let mut meta = div()
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted());
        match item.kind {
            ActivityKind::PullRequest => {
                let head = item.head_ref.clone().unwrap_or_default();
                let base = item.base_ref.clone().unwrap_or_default();
                if !head.is_empty() {
                    meta = meta
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .font_family(SharedString::from(theme::code_font()))
                                .text_size(px(theme::font_mono_meta()))
                                .child(format!("{head} → {base}")),
                        )
                        .child("·");
                } else if let Some(branch) = item.base_ref.clone().filter(|b| !b.is_empty()) {
                    meta = meta
                        .child(
                            div()
                                .font_family(SharedString::from(theme::code_font()))
                                .text_size(px(theme::font_mono_meta()))
                                .child(branch),
                        )
                        .child("·");
                }
                meta = meta
                    .child(item.state_word())
                    .child("·")
                    .child(source_tag(item.source));
            }
            ActivityKind::Issue => {
                let mut bits: Vec<String> = item.labels.clone();
                if bits.is_empty() {
                    if let Some(work_item_type) = item.work_item_type.clone() {
                        bits.push(work_item_type);
                    }
                    bits.push(item.state_word());
                    if let Some(assignee) = item.assigned_to.clone() {
                        bits.push(assignee);
                    }
                }
                if !bits.is_empty() {
                    meta = meta
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(bits.join(" · ")),
                        )
                        .child("·");
                }
                meta = meta
                    .child(format!(
                        "{} comment{}",
                        item.comments,
                        if item.comments == 1 { "" } else { "s" }
                    ))
                    .child("·")
                    .child(source_tag(item.source));
            }
        }

        div()
            // a virtualized row is laid out as its own root: without
            // `w_full` it shrinks to its content and the selected/hover fill
            // and the press target stop short of the list column
            .w_full()
            .h(px(WORK_ROW_H))
            .border_t_1()
            .border_color(theme::row_line())
            .child(
                div()
                    .w_full()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_button(format!("{} {}", item.reference(), item.title))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .h(px(WORK_ROW_H - 1.))
                    .pl(px(13.))
                    .pr_2p5()
                    .py_2()
                    .border_l(px(3.))
                    .border_color(if selected {
                        gpui::Hsla::from(theme::accent())
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |d| d.bg(theme::raised()))
                    .hover(|d| d.bg(theme::panel()))
                    .on_click(move |_, _, cx| {
                        let item = target.clone();
                        store.update(cx, |store, cx| match (item.source, item.kind) {
                            (ActivitySource::GitHub, ActivityKind::PullRequest) => {
                                store.open_pull_request(item.to_github_item(), cx)
                            }
                            (ActivitySource::GitHub, ActivityKind::Issue) => {
                                store.open_issue(item.to_github_item(), cx)
                            }
                            (ActivitySource::Azure, ActivityKind::PullRequest) => {
                                store.open_azure_pull(item.to_azure_item(), cx)
                            }
                            // a work item has no pane of its own yet
                            (ActivitySource::Azure, ActivityKind::Issue) => {
                                if !item.url.is_empty() {
                                    let _ = warp_station_core::terminal::open_url(&item.url);
                                }
                            }
                        });
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_activity_menu(menu_item.clone(), event.position, window, cx);
                        }),
                    )
                    .on_prepaint(move |bounds: Bounds<Pixels>, _, _| {
                        menu_bounds.borrow_mut().insert(row_key, bounds);
                    })
                    .child(icon(glyph, px(theme::icon_medium()), ink))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(theme::font_name()))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if closed {
                                        theme::text_dim()
                                    } else {
                                        theme::text()
                                    })
                                    .child(format!("{} {}", item.reference(), item.title)),
                            )
                            .child(meta),
                    )
                    .children(age.map(|age| {
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_muted())
                            .child(age)
                    })),
            )
            .into_any_element()
    }
}

/// The closed list's way to ask again.
fn retry_button(
    id: &'static str,
    pull_requests: bool,
    store: Entity<Store>,
) -> impl IntoElement + use<> {
    div()
        .id(id)
        .debug_selector({
            let id = id.to_string();
            move || id.clone()
        })
        .a11y_button("Retry loading the closed list")
        .cursor_pointer()
        .h(shell::control_height())
        .px_3()
        .rounded(px(6.))
        .border_1()
        .border_color(theme::line_strong())
        .flex()
        .items_center()
        .bg(theme::panel())
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .hover(|s| s.bg(theme::raised()))
        .on_click(move |_, _, cx| {
            store.update(cx, |s, cx| {
                s.retry_closed(pull_requests);
                cx.notify();
            });
        })
        .child("Retry")
}

/// A quiet line above rows that answered, saying one platform did not.
fn note_line<A: IntoElement>(message: String, action: A) -> impl IntoElement + use<A> {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .h(px(36.))
        .border_b_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_muted())
        .child(message)
        .child(div().flex_1())
        .child(action)
}

/// The platform a work list's rows all came from, when they share one.
fn single_source_of(items: &[ActivityItem]) -> Option<ActivitySource> {
    let first = items.first()?.source;
    items
        .iter()
        .all(|item| item.source == first)
        .then_some(first)
}

/// The quiet source tag the merged lists carry: it says where the row will
/// open, on the raised surface and in the muted ink, never the entity hue.
fn source_tag(source: ActivitySource) -> impl IntoElement + use<> {
    div()
        .flex_shrink_0()
        .rounded(px(4.))
        .bg(theme::raised())
        .px_1p5()
        .py_0p5()
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_muted())
        .child(source.label())
}

/// A filter that matched nothing says so and offers the way back.
fn no_match(query: &str, cx: &mut Context<ItemListView>) -> gpui::AnyElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1p5()
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("No issues match."),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(format!("Nothing matches “{query}”.")),
        )
        .child(
            div()
                .id("issue-clear-filter")
                .debug_selector(|| "issue-clear-filter".into())
                .a11y_button("Clear filter")
                .cursor_pointer()
                .mt_1()
                .text_size(px(theme::font_control()))
                .text_color(theme::accent_ink())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.clear_filter = true;
                    cx.notify();
                }))
                .child("Clear filter"),
        )
        .into_any_element()
}

/// The New verb's label for this list and platform.
fn new_verb(pull_requests: bool, source: Option<ActivitySource>) -> &'static str {
    match (pull_requests, source) {
        (true, _) => "New pull request",
        (false, Some(ActivitySource::Azure)) => "New work item",
        (false, _) => "New issue",
    }
}

/// The row the workbench picks for its detail when nothing is selected yet:
/// the first visible row, but only one whose press stays in the app. A work
/// item opens its platform's web page, which only a press may ask for — a
/// paint that opened it would launch a browser on every frame.
fn auto_select_row(items: &[ActivityItem], stacked: bool, writing: bool) -> Option<&ActivityItem> {
    if stacked || writing {
        return None;
    }
    items.first().filter(|item| item.opens_in_app())
}

/// The New verb's destination: a GitHub pull request is written in the pane,
/// so it has no URL; the other verbs open the platform's create page.
#[derive(Clone, Debug)]
struct NewTarget {
    source: ActivitySource,
    url: Option<String>,
}

/// What an empty list asks for when it has no known create target: name the
/// integration whose remote or credentials are missing, and the one setting it
/// cannot guess.
fn missing_target_note(pull_requests: bool, azure: bool, azure_token_missing: bool) -> String {
    let action = match (pull_requests, azure) {
        (true, _) => "open a pull request",
        (false, true) => "file a work item",
        (false, false) => "file an issue",
    };
    if azure_token_missing {
        return format!("Add an Azure DevOps token in Settings → Integrations to {action}.");
    }
    let integration = if azure { "Azure DevOps" } else { "GitHub" };
    format!("Connect {integration} to {action}.")
}

fn empty_state(text: String) -> gpui::AnyElement {
    empty_note(text, String::new())
}

/// An empty list says what is true and, when it can, which repository it is
/// true of — never just "nothing here".
fn empty_note(title: String, detail: String) -> gpui::AnyElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1p5()
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
        .when(!detail.is_empty(), |column| {
            column.child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(detail),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{auto_select_row, missing_target_note};
    use warp_station_core::activity::{ActivityItem, ActivityKind, ActivitySource};

    fn row(source: ActivitySource, kind: ActivityKind) -> ActivityItem {
        ActivityItem {
            source,
            kind,
            ..Default::default()
        }
    }

    /// An Azure-only tab names Azure — the switch that is on — and, when no
    /// token resolves, the one setting that stands in the way. It used to say
    /// "Connect GitHub" for a repository GitHub has never seen.
    #[test]
    fn an_empty_tab_names_the_platform_that_is_switched_on() {
        assert_eq!(
            missing_target_note(true, true, true),
            "Add an Azure DevOps token in Settings → Integrations to open a pull request."
        );
        assert_eq!(
            missing_target_note(true, true, false),
            "Connect Azure DevOps to open a pull request."
        );
        assert_eq!(
            missing_target_note(false, true, true),
            "Add an Azure DevOps token in Settings → Integrations to file a work item."
        );
        assert_eq!(
            missing_target_note(false, false, false),
            "Connect GitHub to file an issue."
        );
    }

    /// The workbench opens its first row by itself, but only a row that lands
    /// in a pane. A work item opens on Azure, and asking for that from paint
    /// was the browser storm: every frame launched the first issue.
    #[test]
    fn the_automatic_selection_never_leaves_the_app() {
        assert!(
            auto_select_row(
                &[row(ActivitySource::Azure, ActivityKind::Issue)],
                false,
                false
            )
            .is_none(),
            "a work item opens on the web, so paint must not pick it"
        );
        for (source, kind) in [
            (ActivitySource::GitHub, ActivityKind::Issue),
            (ActivitySource::GitHub, ActivityKind::PullRequest),
            (ActivitySource::Azure, ActivityKind::PullRequest),
        ] {
            assert!(
                auto_select_row(&[row(source, kind)], false, false).is_some(),
                "{source:?} {kind:?} has a pane of its own"
            );
        }
        let items = [row(ActivitySource::Azure, ActivityKind::PullRequest)];
        assert!(
            auto_select_row(&items, true, false).is_none(),
            "a stacked pane shows one column and its list is the page"
        );
        assert!(
            auto_select_row(&items, false, true).is_none(),
            "the form being written is the detail"
        );
        assert!(auto_select_row(&[], false, false).is_none());
    }
}
