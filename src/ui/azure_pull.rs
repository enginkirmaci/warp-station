//! An Azure DevOps pull request in the Pipelines tab's detail column: the same
//! pane shape as the GitHub pull request, with a second data source behind it.
//! The head carries the state, the review verb and the one filled primary; a
//! status strip holds the approvals and the age; then Overview (policies,
//! description, threads), Files (the changed-file rail and the file's diff) and
//! Commits.
//!
//! Azure hands out no patch with its change list, so a file's diff is a second
//! call per file: the pane says so rather than pretending it has one.

use crate::store::{Pane, Store};
use crate::theme;
use crate::ui::diff_controls;
use crate::ui::diff_features;
use crate::ui::file_tree;
use crate::ui::markdown as md;
use crate::ui::pull_request::{
    Shape, avatar, comment_card, menu_divider, menu_item, menu_shell, plain_button,
    plain_button_in, plural, source_tag, split_button, state_glyph,
};
use crate::ui::{A11y, icon, resize, status_spinner};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, MouseButton, Rgba, ScrollHandle,
    SharedString, Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputState, TextareaState};
use std::cell::Cell;
use std::rc::Rc;
use warp_station_core::azure::{
    AzureFile, AzurePolicy, AzurePull, AzurePullAction, AzureThread, AzureUser,
};
use warp_station_core::settings::DiffViewMode;
use warpui_kit_core::{field, list_nav, pane_nav, shell};
use warpui_kit_diff::{DiffScrollHandles, render_diff_with_scroll};

const STRIP_HEIGHT: f32 = 44.;
const RAIL_BAND: f32 = 180.;
const STACKED_COLUMN: f32 = 900.;
const READING: f32 = 760.;

/// The Azure pull request's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AzureTab {
    #[default]
    Overview,
    Files,
    Commits,
}

type GateNeighbors = (Option<(usize, String)>, Option<(usize, String)>);

impl AzureTab {
    pub const ALL: [AzureTab; 3] = [AzureTab::Overview, AzureTab::Files, AzureTab::Commits];

    pub fn label(self) -> &'static str {
        match self {
            AzureTab::Overview => "Overview",
            AzureTab::Files => "Files",
            AzureTab::Commits => "Commits",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            AzureTab::Overview => "overview",
            AzureTab::Files => "files",
            AzureTab::Commits => "commits",
        }
    }
}

pub struct AzurePullView {
    store: Entity<Store>,
    tab: AzureTab,
    file_ix: usize,
    diff_view: DiffViewMode,
    diff_wrap: bool,
    /// The selected diff fills the active tab: the files rail hides while the
    /// same diff state stays alive.
    diff_expanded: bool,
    /// The diff header's expand/restore focus, retained across the layout swap.
    diff_expand_focus: FocusHandle,
    /// The detail tab last observed: leaving the tab collapses a focused diff.
    last_detail_tab: Option<crate::store::WorkspaceTab>,
    diff_scroll: DiffScrollHandles,
    /// The scroll gate for the Files diff body and the focus that lets
    /// `n`/`p` walk the same order the bar names.
    diff_gate: std::cell::RefCell<diff_controls::DiffGate>,
    /// Where the file picked by a gate step starts: the top when moving to
    /// the next file, the end when moving back to the previous one.
    scroll_landing: diff_controls::ScrollLanding,
    diff_focus: FocusHandle,
    /// The Files diff head's find session.
    diff_find: diff_features::DiffFind,
    review_menu: bool,
    primary_menu: bool,
    /// The two triggers' window bounds, from prepaint: each menu hangs off the
    /// button that opened it.
    primary_trigger: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    review_trigger: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// The reviewer picker is open under the Reviewers card.
    reviewer_menu: bool,
    /// The "Add a comment" composer.
    comment: Entity<TextareaState>,
    /// The pull request the view's own state belongs to: the repository and
    /// number, so the same number in another repository is a different pull
    /// request and starts on a clean tab, file cursor, folds and composer.
    showing: Option<(String, u64)>,
    /// The view is the whole detail pane: the workbench's list is not beside it.
    pub stacked: bool,
    /// The detail column's width: the Files rail reads it.
    pub column_width: f32,
    /// The Files rail's keyboard focus and offset, and the paths it steps.
    files_focus: FocusHandle,
    files_scroll: ScrollHandle,
    file_paths: Vec<String>,
    /// Whether the rail draws its tree; read from the app-wide switch.
    tree_view: bool,
    /// The Files rail's tree state: folded folders and the cursor. The
    /// selection stays `file_ix`.
    files_folded: std::collections::HashSet<String>,
    files_cursor: Option<file_tree::Cursor>,
    /// The panes on screen this frame: the Files rail registers itself while
    /// its tab is drawn.
    pane_nav: Rc<pane_nav::PaneNav>,
}

impl AzurePullView {
    pub fn new(
        store: Entity<Store>,
        pane_nav: Rc<pane_nav::PaneNav>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&store, |this, store, cx| {
            let tab = store.read(cx).active_detail_tab();
            if this.last_detail_tab != Some(tab) {
                this.last_detail_tab = Some(tab);
                this.diff_expanded = false;
            }
            cx.notify();
        })
        .detach();
        let comment = cx.new(|cx| TextareaState::new(window, cx).placeholder("Write a comment…"));
        let diff_find_field = cx.new(|cx| InputState::new(window, cx).placeholder("Find in diff"));
        cx.observe(&diff_find_field, |_, _, cx| cx.notify())
            .detach();
        let diff_find = diff_features::DiffFind::new(diff_find_field);
        // the composer's button follows what is typed in it
        cx.observe(&comment, |_, _, cx| cx.notify()).detach();
        let tree_view = store.read(cx).tree_view();
        let diff_view = store.read(cx).diff_view();
        let diff_wrap = store.read(cx).diff_wrap();
        let last_detail_tab = Some(store.read(cx).active_detail_tab());
        Self {
            store,
            tab: AzureTab::Overview,
            file_ix: 0,
            diff_view,
            diff_wrap,
            diff_expanded: false,
            diff_expand_focus: cx.focus_handle(),
            last_detail_tab,
            diff_scroll: DiffScrollHandles::default(),
            diff_gate: std::cell::RefCell::new(diff_controls::DiffGate::default()),
            scroll_landing: diff_controls::ScrollLanding::default(),
            diff_focus: cx.focus_handle(),
            diff_find,
            review_menu: false,
            primary_menu: false,
            primary_trigger: Rc::new(Cell::new(None)),
            review_trigger: Rc::new(Cell::new(None)),
            reviewer_menu: false,
            comment,
            showing: None,
            stacked: false,
            column_width: f32::MAX,
            files_focus: cx.focus_handle(),
            files_scroll: ScrollHandle::default(),
            file_paths: Vec::new(),
            tree_view,
            files_folded: std::collections::HashSet::new(),
            files_cursor: None,
            pane_nav,
        }
    }

    /// Escape: the head's menus first. The workbench closes the pull request.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.diff_expanded {
            self.diff_expanded = false;
            cx.notify();
            return true;
        }
        self.close_menus(cx)
    }

    fn open_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_find.open(window, cx);
        cx.notify();
    }

    fn close_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_find.close(window, cx);
        window.focus(&self.diff_focus, cx);
        cx.notify();
    }

    fn step_diff_find(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.diff_find.step(delta);
        cx.notify();
    }

    /// An outside press closes the head's menus; nothing else on the page.
    pub fn close_menus(&mut self, cx: &mut Context<Self>) -> bool {
        if self.review_menu || self.primary_menu {
            self.review_menu = false;
            self.primary_menu = false;
            cx.notify();
            return true;
        }
        false
    }

    /// The Files rail's keys: a pane move first, then the row cursor. Azure
    /// hands out no patch with the change list, so each step also asks for the
    /// new file's diff.
    /// The Files rail's keys: a folder row keeps `Left`/`Right`/`Enter` for
    /// folding, a file row leaves the arrows to the pane move, and every step
    /// walks the visible rows.
    fn handle_files_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Tab and Shift+Tab are pane moves before any modifier guard: Shift
        // is the whole of the backward move, so a `modified()` check first
        // would swallow it.
        if event.keystroke.key == "tab"
            && let Some(dir) = pane_nav::direction(event)
        {
            return self.pane_nav.move_from(&self.files_focus, dir, window, cx);
        }
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let rows = self.files_rows();
        if let Some(key) = list_nav::list_key(event) {
            match key {
                list_nav::ListKey::Left => {
                    if self.files_collapse_or_parent(&rows) {
                        cx.notify();
                        return true;
                    }
                }
                list_nav::ListKey::Right => {
                    if self.files_expand_or_child(&rows, cx) {
                        cx.notify();
                        return true;
                    }
                }
                list_nav::ListKey::Enter => {
                    if self.files_toggle_cursor(&rows) {
                        cx.notify();
                        return true;
                    }
                    return false;
                }
                list_nav::ListKey::Up
                | list_nav::ListKey::Down
                | list_nav::ListKey::Home
                | list_nav::ListKey::End
                | list_nav::ListKey::PageUp
                | list_nav::ListKey::PageDown => {
                    // a fresh rail has no cursor yet: the selection is the
                    // stop the first step counts from
                    let current = self.files_cursor_index(&rows).or_else(|| {
                        rows.iter()
                            .position(|row| row.file_index() == Some(self.file_ix))
                    });
                    let Some(next) =
                        list_nav::step(current, rows.len(), key, list_nav::DEFAULT_PAGE)
                    else {
                        return false;
                    };
                    let row = rows[next].clone();
                    self.files_cursor = Some(row.cursor());
                    if let Some(index) = row.file_index() {
                        self.select_azure_file(index, cx);
                    }
                    self.files_scroll.scroll_to_item(next);
                    cx.notify();
                    return true;
                }
                _ => {}
            }
        }
        if let Some(dir) = pane_nav::direction(event) {
            return self.pane_nav.move_from(&self.files_focus, dir, window, cx);
        }
        false
    }

    /// `Left` on a folder row: fold it, or step to its parent when folded.
    fn files_collapse_or_parent(&mut self, rows: &[file_tree::Row]) -> bool {
        let Some(ix) = self.files_cursor_index(rows) else {
            return false;
        };
        let Some(path) = rows[ix].folder_path().map(str::to_string) else {
            return false;
        };
        if !self.files_folded.contains(&path) {
            self.files_folded.insert(path);
            self.files_scroll_to_cursor(rows);
            return true;
        }
        let depth = rows[ix].depth();
        if let Some(parent) = rows[..ix].iter().rev().find(|row| row.depth() < depth) {
            self.files_cursor = Some(parent.cursor());
            self.files_scroll_to_cursor(rows);
        }
        true
    }

    /// `Right` on a folder row: unfold it, or step to its first child.
    fn files_expand_or_child(&mut self, rows: &[file_tree::Row], cx: &mut Context<Self>) -> bool {
        let Some(ix) = self.files_cursor_index(rows) else {
            return false;
        };
        let Some(path) = rows[ix].folder_path().map(str::to_string) else {
            return false;
        };
        if self.files_folded.remove(&path) {
            self.files_scroll_to_cursor(rows);
            return true;
        }
        let depth = rows[ix].depth();
        if let Some(child) = rows.get(ix + 1).filter(|row| row.depth() > depth) {
            self.files_cursor = Some(child.cursor());
            if let Some(index) = child.file_index() {
                self.select_azure_file(index, cx);
            }
            self.files_scroll_to_cursor(rows);
        }
        true
    }

    /// `Enter` on a folder row of the rail folds or unfolds it.
    fn files_toggle_cursor(&mut self, rows: &[file_tree::Row]) -> bool {
        let Some(ix) = self.files_cursor_index(rows) else {
            return false;
        };
        let Some(path) = rows[ix].folder_path().map(str::to_string) else {
            return false;
        };
        self.toggle_files_folder(&path);
        self.files_scroll_to_cursor(rows);
        true
    }

    /// Lands the selection on one file: the diff is a second call per file.
    fn select_azure_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.file_ix = index;
        if let Some(path) = self.file_paths.get(index).cloned() {
            self.store
                .update(cx, |store, cx| store.load_azure_pull_diff(&path, cx));
        }
    }

    /// The Files rail's visible file indices in draw order, with the full
    /// list as the fallback when the selected file is inside a folded folder.
    fn files_gate_order(&self) -> Vec<usize> {
        if !self.tree_view {
            return (0..self.file_paths.len()).collect();
        }
        let rows = self.files_rows();
        let mut order: Vec<usize> = rows.iter().filter_map(|row| row.file_index()).collect();
        if !order.contains(&self.file_ix) {
            order = (0..self.file_paths.len()).collect();
        }
        order
    }

    /// The previous and next file in rail order, as `(index, path)` pairs.
    fn gate_neighbors(&self) -> GateNeighbors {
        let order = self.files_gate_order();
        let Some(current_pos) = order.iter().position(|index| *index == self.file_ix) else {
            return (None, None);
        };
        let target = |pos: usize| {
            order.get(pos).and_then(|index| {
                self.file_paths
                    .get(*index)
                    .map(|path| (*index, path.clone()))
            })
        };
        (
            current_pos.checked_sub(1).and_then(target),
            target(current_pos + 1),
        )
    }

    /// One wheel event over the Files diff body: fill or turn over.
    fn gate_scroll(
        &mut self,
        event: &gpui::ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = diff_controls::scroll_delta_y(event, window);
        let line_height = f32::from(window.line_height());
        let (prev, next) = self.gate_neighbors();
        let step = self.diff_gate.borrow_mut().on_scroll(
            &self.diff_scroll,
            self.diff_wrap,
            delta,
            line_height,
            prev.is_some(),
            next.is_some(),
        );
        match step {
            diff_controls::GateStep::Idle => {}
            diff_controls::GateStep::Arming => {
                let generation = self.diff_gate.borrow().arm_generation();
                diff_controls::arm_gate_rest(cx, move |this: &mut Self| {
                    this.diff_gate.borrow_mut().expire_arm(generation)
                });
            }
            diff_controls::GateStep::Filling(..) => {
                cx.notify();
            }
            diff_controls::GateStep::Completed(direction) => {
                self.gate_complete(direction, cx);
            }
        }
    }

    /// Selects the neighbour the gate names, keeps its rail row in view, and
    /// plans to open its diff at the top (next file) or the end (previous).
    fn gate_complete(
        &mut self,
        direction: diff_controls::GateDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        let (prev, next) = self.gate_neighbors();
        let target = match direction {
            diff_controls::GateDirection::Next => next,
            diff_controls::GateDirection::Prev => prev,
        };
        let Some((index, path)) = target else {
            self.diff_gate.borrow_mut().reset();
            cx.notify();
            return false;
        };
        self.select_azure_file(index, cx);
        self.files_cursor = Some(file_tree::Cursor::File(index));
        let rows = self.files_rows();
        if let Some(row_ix) = rows.iter().position(|row| row.file_index() == Some(index)) {
            self.files_scroll.scroll_to_item(row_ix);
        }
        self.diff_gate.borrow_mut().reset();
        self.scroll_landing.plan(direction, path);
        cx.notify();
        true
    }

    /// `n`/`p` on the focused Files diff body.
    fn gate_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let direction = match key {
            "n" => diff_controls::GateDirection::Next,
            "p" => diff_controls::GateDirection::Prev,
            _ => return false,
        };
        self.gate_complete(direction, cx)
    }

    fn reset_for(
        &mut self,
        folder: &str,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .showing
            .as_ref()
            .is_some_and(|(showing, showing_number)| showing == folder && *showing_number == number)
        {
            return;
        }
        self.showing = Some((folder.to_string(), number));
        self.tab = AzureTab::Overview;
        self.diff_expanded = false;
        self.diff_find.close(window, cx);
        self.file_ix = 0;
        self.files_folded.clear();
        self.files_cursor = None;
        self.review_menu = false;
        self.primary_menu = false;
        self.reviewer_menu = false;
        self.comment
            .update(cx, |state, cx| state.set_value("", window, cx));
    }
}

impl Render for AzurePullView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let this = cx.entity();
        self.tree_view = self.store.read(cx).tree_view();
        let Some(open) = self.store.read(cx).open_azure_pull.clone() else {
            return div().into_any_element();
        };
        self.reset_for(&open.folder, open.item.number, window, cx);
        // a comment that landed empties the composer it was written in
        if self
            .store
            .update(cx, |store, _| std::mem::take(&mut store.azure_comment_sent))
        {
            self.comment
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        // the tabs' data, asked for as the tab that needs them draws
        if self.tab == AzureTab::Files {
            self.store
                .update(cx, |store, cx| store.load_azure_pull_files(cx));
        }
        if self.tab == AzureTab::Commits {
            self.store
                .update(cx, |store, cx| store.load_azure_pull_commits(cx));
        }
        let file_path = (self.tab == AzureTab::Files)
            .then(|| {
                let files = open.files.clone().unwrap_or_default();
                files
                    .get(self.file_ix.min(files.len().saturating_sub(1)))
                    .map(|file| file.path.clone())
            })
            .flatten();
        if let Some(path) = file_path.as_deref() {
            self.store
                .update(cx, |store, cx| store.load_azure_pull_diff(path, cx));
        }

        let store = self.store.read(cx);
        let show_tooltips = store.settings_with(|settings| settings.general.show_tooltips);
        let repo_name = store
            .selected_entry()
            .map(|repo| repo.name.clone())
            .unwrap_or_default();
        let detail = open.detail.as_ref();
        let pull = detail.map(|detail| &detail.pull);
        let policies: &[AzurePolicy] = detail.map(|d| d.policies.as_slice()).unwrap_or(&[]);
        let threads: &[AzureThread] = detail.map(|d| d.threads.as_slice()).unwrap_or(&[]);
        let acting = open.acting;

        let body = match self.tab {
            AzureTab::Overview => self.overview(pull, policies, threads, &open, window, cx),
            AzureTab::Files => self.files_tab(&open, window, cx, &this, show_tooltips),
            AzureTab::Commits => self.commits_tab(&open, cx),
        };

        let pane = div()
            .debug_selector(|| "azure-pull".into())
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(self.head(&open, pull, policies, acting, &repo_name, &this))
            .child(status_strip(pull, threads, &open))
            .child(self.tab_strip(pull, &open, &this))
            .child(body)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.diff_find.is_focused(window, cx) {
                    this.close_diff_find(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.diff_expanded {
                    this.diff_expanded = false;
                    cx.notify();
                    cx.stop_propagation();
                }
            }));
        pane.children(
            self.primary_menu.then(|| {
                self.primary_menu_card(pull, policies, acting, open.armed_complete, &this)
            }),
        )
        .children(
            self.review_menu
                .then(|| self.review_menu_card(pull, acting, &this)),
        )
        .into_any_element()
    }
}

impl AzurePullView {
    // ---- head -------------------------------------------------------------

    fn head(
        &self,
        open: &crate::store::OpenAzurePull,
        pull: Option<&AzurePull>,
        policies: &[AzurePolicy],
        acting: bool,
        repo_name: &str,
        this: &Entity<Self>,
    ) -> AnyElement {
        let item = &open.item;
        let title = pull.map_or(item.title.as_str(), |pull| pull.title.as_str());
        let url = pull
            .and_then(|pull| pull.url.clone())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| item.url.clone());
        let active = pull.is_some_and(AzurePull::is_active);
        let draft = pull.is_some_and(|pull| pull.is_draft);

        let mut title_row = div().flex().flex_row().flex_wrap().items_center().gap_2();
        if self.stacked {
            let store = self.store.clone();
            title_row = title_row.child(
                div()
                    .id("azure-pull-back")
                    .debug_selector(|| "azure-pull-back".into())
                    .a11y_button("Back to the runs")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(shell::CONTROL_HEIGHT))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(theme::raised()))
                    .on_click(move |_, _, cx| {
                        store.update(cx, |store, cx| {
                            store.close_azure_pull(cx);
                        });
                    })
                    .child(icon(
                        "icons/icon-arrow-left.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            );
        }
        title_row = title_row
            .child(
                div()
                    .min_w(px(220.))
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(theme::font_screen_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title.to_string()),
            )
            .child(state_pill(pull));

        if let Some(pull) = pull {
            let mut actions = div().flex().flex_row().items_center().gap_2();
            // the review verb: a vote, so Approve is a split with Decline in
            // its menu
            if active && !draft {
                let this_click = this.clone();
                let store_click = self.store.clone();
                let reviewer = pull.my_vote_target();
                let approve = plain_button_in(
                    "azure-approve",
                    "Approve",
                    "icons/icon-check.svg",
                    !acting && reviewer.is_some(),
                    Shape::Left,
                    move |_, _, cx| {
                        if let Some(reviewer) = reviewer.clone() {
                            store_click.update(cx, |store, cx| {
                                store.act_on_azure_pull(
                                    AzurePullAction::Vote { reviewer, vote: 10 },
                                    cx,
                                );
                            });
                        }
                        this_click.update(cx, |view, cx| {
                            view.review_menu = false;
                            cx.notify();
                        });
                    },
                );
                let this_menu = this.clone();
                let capture = self.review_trigger.clone();
                actions = actions.child(
                    div()
                        .flex_shrink_0()
                        .on_prepaint(move |bounds, _, _| capture.set(Some(bounds)))
                        .child(split_button(
                            "azure-approve",
                            approve,
                            false,
                            move |_, _, cx| {
                                this_menu.update(cx, |view, cx| {
                                    view.review_menu = !view.review_menu;
                                    view.primary_menu = false;
                                    cx.notify();
                                });
                            },
                        )),
                );
            }

            let primary: AnyElement = if pull.is_abandoned() {
                let store_click = self.store.clone();
                plain_button(
                    "azure-reopen",
                    "Reopen",
                    "icons/icon-undo.svg",
                    !acting,
                    move |_, _, cx| {
                        store_click.update(cx, |store, cx| {
                            store.act_on_azure_pull(AzurePullAction::Reopen, cx);
                        });
                    },
                )
            } else if pull.is_completed() {
                div().into_any_element()
            } else if pull.auto_complete {
                let store_click = self.store.clone();
                plain_button(
                    "azure-autocomplete",
                    "Auto-complete set",
                    "icons/icon-clock.svg",
                    !acting,
                    move |_, _, cx| {
                        store_click.update(cx, |store, cx| {
                            store.act_on_azure_pull(AzurePullAction::CancelAutoComplete, cx);
                        });
                    },
                )
            } else if pull.ready_to_complete(policies) && pull.me.is_none() {
                // Azure did not name the signed-in user, so auto-complete has
                // no identity to arm with; a ready pull request keeps Complete
                // as its one verb.
                let store_click = self.store.clone();
                let armed = open.armed_complete;
                let label = if acting {
                    "Completing…"
                } else if armed {
                    "Confirm complete"
                } else {
                    "Complete"
                };
                div()
                    .id("azure-complete")
                    .debug_selector(|| "azure-complete".into())
                    .a11y_button(label)
                    .tooltip(crate::ui::tooltip_text(label))
                    .flex_shrink_0()
                    .h(px(shell::CONTROL_HEIGHT))
                    .px_3()
                    .rounded_l(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if armed {
                        theme::DANGER
                    } else {
                        theme::accent()
                    })
                    .text_color(if armed {
                        theme::ON_DANGER
                    } else {
                        theme::on_accent()
                    })
                    .when(!acting, |d| {
                        d.cursor_pointer().on_click(move |_, _, cx| {
                            store_click.update(cx, |store, cx| {
                                store.act_on_azure_pull(AzurePullAction::Complete, cx);
                            });
                        })
                    })
                    .when(acting, |d| {
                        d.child(status_spinner(
                            "azure-complete-spinner",
                            "icons/icon-spinner.svg",
                            px(theme::icon_small()),
                            theme::on_accent(),
                        ))
                    })
                    .child(label)
                    .into_any_element()
            } else {
                // The default verb is auto-complete, not Complete: the merge
                // arms itself when the policies clear, and Complete stays in
                // the split's menu.
                let store_click = self.store.clone();
                let reviewer = pull.me.clone();
                crate::ui::primary_button_split(
                    "azure-autocomplete",
                    "Set auto-complete",
                    !acting && reviewer.is_some(),
                    move |_, _, cx| {
                        if let Some(reviewer) = reviewer.clone() {
                            store_click.update(cx, |store, cx| {
                                store.act_on_azure_pull(
                                    AzurePullAction::SetAutoComplete { reviewer },
                                    cx,
                                );
                            });
                        }
                    },
                )
            };
            if pull.is_abandoned() || pull.is_completed() {
                actions = actions.child(primary);
            } else {
                let this_menu = this.clone();
                let capture = self.primary_trigger.clone();
                actions = actions.child(
                    div()
                        .flex_shrink_0()
                        .on_prepaint(move |bounds, _, _| capture.set(Some(bounds)))
                        .child(split_button(
                            "azure-primary",
                            primary,
                            true,
                            move |_, _, cx| {
                                this_menu.update(cx, |view, cx| {
                                    view.primary_menu = !view.primary_menu;
                                    view.review_menu = false;
                                    cx.notify();
                                });
                            },
                        )),
                );
            }
            // a completed pull request steps on to the build its merge target
            // started; Azure keeps the pull request and the runs in one column,
            // so this replaces the detail with the run list
            if pull.is_completed() {
                let store_click = self.store.clone();
                let target = pull.target_branch();
                let branch = if target.trim().is_empty() {
                    open.item
                        .target_ref_name
                        .as_deref()
                        .map(|target| target.trim_start_matches("refs/heads/").to_string())
                        .unwrap_or_default()
                } else {
                    target
                };
                if !branch.trim().is_empty() {
                    let since = pull.closed.as_deref().and_then(|text| {
                        chrono::DateTime::parse_from_rfc3339(text)
                            .ok()
                            .map(|at| at.with_timezone(&chrono::Local))
                    });
                    actions = actions.child(plain_button(
                        "azure-pipelines",
                        "Pipelines",
                        "icons/icon-play.svg",
                        !acting,
                        move |_, _, cx| {
                            store_click.update(cx, |store, cx| {
                                store.watch_pipelines_for(branch.clone(), since, false, cx)
                            });
                        },
                    ));
                }
            }
            title_row = title_row.child(actions);
        }

        title_row = title_row.child(
            div()
                .id("azure-open")
                .debug_selector(|| "azure-open".into())
                .a11y_button("Open on Azure DevOps")
                .cursor_pointer()
                .flex_shrink_0()
                .size(px(shell::CONTROL_HEIGHT))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(theme::raised()))
                .when(!url.is_empty(), |d| {
                    d.on_click(move |_, _, _| {
                        let _ = warp_station_core::terminal::open_url(&url);
                    })
                })
                .child(icon(
                    "icons/icon-azure-devops.svg",
                    px(theme::icon_small()),
                    theme::text_dim(),
                )),
        );

        div()
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .pt_4()
            .pb(px(14.))
            .flex()
            .flex_col()
            .child(title_row)
            .child(subtitle(open, pull, repo_name))
            .into_any_element()
    }

    // ---- tabs -------------------------------------------------------------

    fn tab_strip(
        &self,
        pull: Option<&AzurePull>,
        open: &crate::store::OpenAzurePull,
        this: &Entity<Self>,
    ) -> AnyElement {
        let files = open.files.as_ref().map_or(0, |files| files.len());
        let commits = open.commits.as_ref().map_or(0, |commits| commits.len());
        let mut strip = div()
            .debug_selector(|| "azure-pull-tabs".into())
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .flex()
            .flex_row()
            .border_b_1()
            .border_color(theme::hairline());
        for tab in AzureTab::ALL {
            let count = match tab {
                AzureTab::Files => files,
                AzureTab::Commits => commits,
                AzureTab::Overview => 0,
            };
            let selector = format!("azure-pull-tab-{}", tab.key());
            let this = this.clone();
            strip = strip.child(
                shell::detail_tab(selector.clone(), tab.label(), self.tab == tab)
                    .debug_selector(move || selector.clone())
                    .on_click(move |_, _, cx| {
                        this.update(cx, |view, cx| {
                            view.tab = tab;
                            view.diff_expanded = false;
                            view.primary_menu = false;
                            view.review_menu = false;
                            cx.notify();
                        });
                    })
                    .children((count > 0).then(|| {
                        div()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_muted())
                            .child(format!("{count}"))
                    })),
            );
        }
        let _ = pull;
        strip.into_any_element()
    }

    // ---- Overview ---------------------------------------------------------

    fn overview(
        &self,
        pull: Option<&AzurePull>,
        policies: &[AzurePolicy],
        threads: &[AzureThread],
        open: &crate::store::OpenAzurePull,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = div()
            .id("azure-pull-overview")
            .debug_selector(|| "azure-pull-overview".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(shell::DETAIL_PADDING));
        let Some(pull) = pull else {
            return body
                .child(diff_controls::state(if open.failed {
                    "Azure DevOps did not answer."
                } else {
                    "Reading the pull request…"
                }))
                .into_any_element();
        };
        let main = div()
            .flex_grow(2.)
            .flex_shrink(1.)
            .flex_basis(px(0.))
            .min_w(px(320.))
            .max_w(px(READING))
            .flex()
            .flex_col()
            .gap_4()
            .child(policies_card(pull, policies))
            .child(description_card(pull))
            .child(self.comment_card(open, window, cx))
            .child(threads_card(threads, cx));
        let side = div()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(px(0.))
            .min_w(px(240.))
            .flex()
            .flex_col()
            .gap_4()
            .child(self.reviewers_card(pull, open, cx));
        body.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_4()
                .child(main)
                .child(side),
        )
        .into_any_element()
    }

    /// The Reviewers side card, with the Add control and its inline people
    /// picker. The list comes from the organization's Graph users.
    fn reviewers_card(
        &self,
        pull: &AzurePull,
        open: &crate::store::OpenAzurePull,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folder = open.folder.clone();
        let acting = open.acting;
        let (users, loading, failed) = {
            let store = self.store.read(cx);
            (
                store.azure_users.get(&folder).cloned().unwrap_or_default(),
                store.azure_users_loading.contains(&folder),
                store.azure_users_failed.contains(&folder),
            )
        };
        let this = cx.entity();

        let mut body = div().px_4().py_2().flex().flex_col();
        if pull.reviewers.is_empty() && !self.reviewer_menu {
            body = body.child(note_line("No reviewers yet"));
        }
        let required: Vec<_> = pull.reviewers.iter().filter(|r| r.required).collect();
        let optional: Vec<_> = pull.reviewers.iter().filter(|r| !r.required).collect();
        for (label, rows) in [("Required", required), ("Optional", optional)] {
            if rows.is_empty() {
                continue;
            }
            let mut group = div()
                .py_1()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(theme::row_line())
                .child(
                    div()
                        .py(px(2.))
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(label),
                );
            for reviewer in rows {
                let color = if reviewer.is_rejected() {
                    theme::DANGER
                } else if reviewer.is_approved() {
                    theme::SUCCESS_BRIGHT
                } else {
                    theme::text_muted()
                };
                let path = if reviewer.is_rejected() {
                    "icons/icon-close.svg"
                } else if reviewer.is_approved() {
                    "icons/icon-check.svg"
                } else {
                    "icons/icon-clock.svg"
                };
                group = group.child(
                    div()
                        .h(px(44.))
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(avatar(&reviewer.name, 24.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(theme::font_body()))
                                        .text_color(theme::text())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(reviewer.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(theme::font_meta()))
                                        .text_color(theme::text_muted())
                                        .child(reviewer.vote_word()),
                                ),
                        )
                        .child(icon(path, px(theme::icon_small()), color)),
                );
            }
            body = body.child(group);
        }

        if self.reviewer_menu {
            let mut picker = div()
                .pt_2()
                .mt_1()
                .border_t_1()
                .border_color(theme::row_line())
                .flex()
                .flex_col()
                .gap_1()
                .child(note_line("Add reviewer"));
            if loading {
                picker = picker.child(note_line("Loading people…"));
            } else if failed {
                let store_click = self.store.clone();
                picker = picker.child(note_line("Could not load people.")).child(
                    div()
                        .id("azure-reviewer-retry")
                        .debug_selector(|| "azure-reviewer-retry".into())
                        .a11y_button("Retry")
                        .cursor_pointer()
                        .h(px(28.))
                        .px_2()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .flex()
                        .items_center()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text())
                        .hover(|d| d.bg(theme::raised()))
                        .on_click(move |_, _, cx| {
                            store_click.update(cx, |store, cx| store.retry_azure_users(cx));
                        })
                        .child("Retry"),
                );
            } else {
                let existing: Vec<String> = pull
                    .reviewers
                    .iter()
                    .map(|reviewer| reviewer.name.to_lowercase())
                    .collect();
                let candidates: Vec<AzureUser> = users
                    .into_iter()
                    .filter(|user| !existing.contains(&user.display_name.to_lowercase()))
                    .collect();
                if candidates.is_empty() {
                    picker = picker.child(note_line("Everyone is already a reviewer."));
                }
                for (ix, user) in candidates.into_iter().enumerate() {
                    let store_click = self.store.clone();
                    let this_click = this.clone();
                    let descriptor = user.descriptor.clone();
                    let display = user.display_name.clone();
                    let unique = user.unique_name.clone();
                    let row = div()
                        .id(SharedString::from(format!("azure-reviewer-{ix}")))
                        .debug_selector(move || format!("azure-reviewer-row-{ix}"))
                        .a11y_button(display.clone())
                        .h(px(40.))
                        .px_2()
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .hover(|d| d.bg(theme::raised()))
                        .when(!acting, |d| d.cursor_pointer())
                        .on_click(move |_, _, cx| {
                            if acting {
                                return;
                            }
                            store_click.update(cx, |store, cx| {
                                store.act_on_azure_pull(
                                    AzurePullAction::AddReviewer {
                                        descriptor: descriptor.clone(),
                                    },
                                    cx,
                                );
                            });
                            this_click.update(cx, |view, cx| {
                                view.reviewer_menu = false;
                                cx.notify();
                            });
                        })
                        .child(avatar(&display, 24.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(theme::font_body()))
                                        .text_color(theme::text())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(display),
                                )
                                .when(!unique.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_size(px(theme::font_meta()))
                                            .text_color(theme::text_muted())
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(unique),
                                    )
                                }),
                        );
                    picker = picker.child(row);
                }
            }
            body = body.child(picker);
        }

        let mut add = None;
        if pull.is_active() {
            let store_click = self.store.clone();
            let this_click = this.clone();
            let open_now = self.reviewer_menu;
            add = Some(
                div()
                    .id("azure-add-reviewer")
                    .debug_selector(|| "azure-add-reviewer".into())
                    .a11y_button("Add reviewer")
                    .cursor_pointer()
                    .h(px(24.))
                    .px_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme::line_strong())
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .hover(|d| d.bg(theme::raised()))
                    .on_click(move |_, _, cx| {
                        if !open_now {
                            store_click.update(cx, |store, cx| store.load_azure_users(cx));
                        }
                        this_click.update(cx, |view, cx| {
                            view.reviewer_menu = !open_now;
                            cx.notify();
                        });
                    })
                    .child(icon(
                        if open_now {
                            "icons/icon-close.svg"
                        } else {
                            "icons/icon-plus.svg"
                        },
                        px(theme::icon_small()),
                        theme::text_muted(),
                    ))
                    .child(if open_now { "Close" } else { "Add" }),
            );
        }

        // the design's one card, at the kit's 44-high head
        shell::card()
            .debug_selector(|| "azure-pull-reviewers-card".into())
            .overflow_hidden()
            .child(
                shell::card_head("Reviewers")
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_muted())
                            .child(format!(
                                "{} required",
                                pull.reviewers.iter().filter(|r| r.required).count()
                            )),
                    )
                    .children(add),
            )
            .child(body)
            .into_any_element()
    }

    // ---- Files ------------------------------------------------------------

    fn files_tab(
        &mut self,
        open: &crate::store::OpenAzurePull,
        window: &mut Window,
        cx: &mut Context<Self>,
        this: &Entity<Self>,
        show_tooltips: bool,
    ) -> AnyElement {
        let files = open.files.clone().unwrap_or_default();
        self.file_paths = files.iter().map(|file| file.path.clone()).collect();
        if files.is_empty() {
            self.diff_gate.borrow_mut().reset();
            return diff_controls::state(if open.files.is_none() {
                "Reading the changed files…"
            } else {
                "No files changed"
            });
        }
        let ix = self.file_ix.min(files.len() - 1);
        let file = &files[ix];

        let focused = self.files_focus.is_focused(window);
        if !self.diff_expanded {
            self.pane_nav.register(&self.files_focus);
        }
        // the rail's own head carries the tree/flat switch: the control sits
        // with the list it changes, not in the diff header
        let tree_toggle = diff_features::tree_toggle(
            self.tree_view,
            self.store.clone(),
            {
                let this = this.clone();
                move |next, cx| {
                    this.update(cx, |view, cx| {
                        view.tree_view = next;
                        cx.notify();
                    });
                }
            },
            show_tooltips,
        );
        let mut rail = div()
            .flex()
            .flex_col()
            .h_full()
            .min_h_0()
            .track_focus(&self.files_focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.handle_files_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.files_focus.is_focused(window) {
                        window.focus(&this.files_focus, cx);
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(34.))
                    .pl(px(16.))
                    .pr_2()
                    .border_b_1()
                    .border_color(if focused {
                        gpui::Hsla::from(theme::accent())
                    } else {
                        gpui::Hsla::from(theme::hairline())
                    })
                    .text_size(px(theme::font_meta()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if focused {
                        theme::text()
                    } else {
                        theme::text_dim()
                    })
                    .child("Files")
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_muted())
                            .child(format!("{}", files.len())),
                    )
                    .child(div().ml_auto().child(tree_toggle)),
            );
        let mut rows = div()
            .id("azure-pull-files")
            .debug_selector(|| "azure-pull-files".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .track_scroll(&self.files_scroll)
            .py_1();
        if self.tree_view {
            let tree = file_tree::Tree::build(self.file_paths.iter().map(|path| path.as_str()));
            for row in tree.rows(&self.files_folded) {
                rows = rows.child(match row {
                    file_tree::Row::Folder {
                        path,
                        label,
                        count,
                        depth,
                        folded,
                    } => self.folder_row(this, &path, &label, count, depth, folded),
                    file_tree::Row::File { index, depth, .. } => {
                        self.file_row(this, index, &files[index], depth, index == ix)
                    }
                });
            }
        } else {
            for (index, entry) in files.iter().enumerate() {
                rows = rows.child(self.file_row(this, index, entry, 0, index == ix));
            }
        }
        rail = rail.child(rows);
        let narrow = self.column_width < STACKED_COLUMN;
        let rail_width = self.store.read(cx).pane_width(Pane::FilesRail);
        let rail = if narrow {
            div()
                .debug_selector(|| "azure-pull-files-band".into())
                .flex_shrink_0()
                .w_full()
                .h(px(RAIL_BAND))
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(theme::hairline())
                .bg(theme::surface())
                .child(rail)
        } else {
            div()
                .relative()
                .flex_shrink_0()
                .w(px(rail_width))
                .h_full()
                .flex()
                .flex_col()
                .border_r_1()
                .border_color(theme::hairline())
                .bg(theme::surface())
                .child(rail)
                .child(resize::handle(Pane::FilesRail))
        };

        let loaded = open.diff.as_ref().filter(|(path, _)| path == &file.path);
        let patch = loaded
            .and_then(|(_, patch)| patch.clone())
            .unwrap_or_default();
        let has_patch = patch.contains("\n@@");
        let split = self.diff_view == DiffViewMode::Split;
        let find_key = format!("azure-pull|{}", file.path);
        let find_render = self.diff_find.prepare(
            cx,
            diff_features::FindInput {
                key: &find_key,
                patch: (!patch.is_empty()).then_some(patch.as_str()),
                split,
                wrap: self.diff_wrap,
                handles: &self.diff_scroll,
            },
        );
        let counts = diff_features::DiffCounts::from_document(find_render.document.as_deref());
        let mut wrapper = div()
            .id("azure-pull-diff-scroll")
            .debug_selector(|| "azure-pull-diff-scroll".into())
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .track_focus(&self.diff_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.diff_focus, cx);
                }),
            );
        let body = if has_patch {
            let content_key = format!("azure-pull|{}", file.path);
            self.diff_gate.borrow_mut().sync(
                &self.diff_scroll,
                self.diff_wrap,
                &content_key,
                f32::from(window.line_height()),
            );
            let (gate_prev, gate_next) = self.gate_neighbors();
            let gate = diff_controls::gate_overlay(
                &mut self.diff_gate.borrow_mut(),
                gate_prev.as_ref().map(|(_, path)| path.as_str()),
                gate_next.as_ref().map(|(_, path)| path.as_str()),
            );
            wrapper = wrapper
                .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, window, cx| {
                    this.gate_scroll(event, window, cx);
                }))
                .child(diff_controls::attach_filling(
                    gpui::ElementId::Name("azure-pull-diff-menu".into()),
                    render_diff_with_scroll(
                        &patch,
                        Some(&file.path),
                        warpui_kit_diff::DiffOptions {
                            mode: diff_controls::kit_mode(self.diff_view),
                            wrap: self.diff_wrap,
                            search: (!find_render.query.is_empty())
                                .then(|| find_render.query.clone().into()),
                        },
                        &self.diff_scroll,
                        theme::font_mono_meta(),
                        window,
                        cx,
                    ),
                    warpui_kit_core::text_menu::focus(cx),
                ))
                .children(gate);
            if let Some(direction) = self.scroll_landing.take_for(&file.path) {
                diff_controls::land_scroll(&self.diff_scroll, direction);
            }
            wrapper.into_any_element()
        } else {
            self.diff_gate.borrow_mut().reset();
            wrapper
                .child(diff_controls::state(match loaded {
                    None => "Reading the file…",
                    Some((_, None)) => "Could not read the file.",
                    Some((_, Some(_))) => "No textual changes",
                }))
                .into_any_element()
        };

        let this_wrap = this.clone();
        let this_view = this.clone();
        let this_expand = this.clone();
        let store = self.store.clone();
        let controls = diff_controls::wrap_toggle(
            "azure-pull",
            self.diff_wrap,
            store.clone(),
            move |next, cx| {
                this_wrap.update(cx, |this, cx| {
                    this.diff_wrap = next;
                    cx.notify();
                });
            },
            show_tooltips,
        );
        let view_toggle = diff_controls::view_toggle(
            "azure-pull",
            split,
            store,
            move |next, cx| {
                this_view.update(cx, |this, cx| {
                    this.diff_view = next;
                    cx.notify();
                });
            },
            show_tooltips,
        );
        let expand_toggle = diff_controls::expand_toggle(
            "azure-pull",
            self.diff_expanded,
            self.diff_expand_focus.clone(),
            move |next, cx| {
                this_expand.update(cx, |this, cx| {
                    this.diff_expanded = next;
                    cx.notify();
                });
            },
            show_tooltips,
        );
        let copy_path = diff_features::copy_path_button(&file.path, self.store.clone());
        let open_editor = self
            .store
            .read(cx)
            .selected_repo
            .as_deref()
            .and_then(|folder| diff_features::editor_target(folder, &file.path))
            .map(|file| diff_features::open_editor_button(file, self.store.clone(), show_tooltips));
        let find_button = {
            let this = this.clone();
            diff_features::find_button(
                move |_, window, cx| {
                    this.update(cx, |view, cx| view.open_diff_find(window, cx));
                },
                show_tooltips,
            )
        };
        let find_bar = self.diff_find.is_open().then(|| {
            let close_view = this.clone();
            let step_view = this.clone();
            let enter_view = this.clone();
            diff_features::find_band(
                diff_features::FindBand {
                    find: &self.diff_find,
                    render: &find_render,
                    window,
                    cx,
                    show_tooltips,
                },
                diff_features::FindCallbacks {
                    on_clear: Box::new(move |_, window, cx| {
                        close_view.update(cx, |view, cx| view.close_diff_find(window, cx));
                    }),
                    on_step: Box::new(move |delta, _, _, cx| {
                        step_view.update(cx, |view, cx| view.step_diff_find(delta, cx));
                    }),
                    on_enter: Box::new(move |back, _, cx| {
                        enter_view.update(cx, |view, cx| {
                            view.step_diff_find(if back { -1 } else { 1 }, cx);
                        });
                    }),
                },
            )
        });
        let diff_column = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::well())
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.modified()
                    && this.diff_focus.is_focused(window)
                    && this.gate_key(event.keystroke.key.as_str(), cx)
                {
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(44.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .bg(theme::panel())
                    .border_b_1()
                    .border_color(theme::hairline())
                    .debug_selector({
                        let path = file.path.clone();
                        move || format!("azure-pull-diff-{path}")
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text())
                            .child(file.path.clone()),
                    )
                    .child(diff_features::counts_element(counts))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(copy_path)
                            .children(open_editor)
                            .child(find_button)
                            .child(controls)
                            .child(view_toggle)
                            .child(expand_toggle),
                    ),
            )
            .children(find_bar)
            .child(body)
            .children(
                (has_patch && !self.diff_wrap)
                    .then(|| diff_controls::scrollbars("azure-pull", &self.diff_scroll)),
            );
        if self.diff_expanded {
            return diff_column.into_any_element();
        }
        let layout = if narrow {
            div().flex_1().min_h_0().min_w_0().flex().flex_col()
        } else {
            resize::row(
                &self.store,
                Pane::FilesRail,
                div().flex_1().min_h_0().min_w_0().flex().flex_row(),
            )
        };
        layout.child(rail).child(diff_column).into_any_element()
    }

    // ---- Commits ----------------------------------------------------------

    fn commits_tab(
        &self,
        open: &crate::store::OpenAzurePull,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(commits) = open.commits.as_ref() else {
            return diff_controls::state("Reading the commits…");
        };
        if commits.is_empty() {
            return diff_controls::state("No commits yet");
        }
        let mut list = div()
            .id("azure-pull-commits")
            .debug_selector(|| "azure-pull-commits".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(shell::DETAIL_PADDING))
            .py(px(18.));
        for commit in commits {
            let age = commit
                .when
                .as_deref()
                .and_then(warp_station_core::rel_time::format_rfc3339)
                .unwrap_or_default();
            let who = commit.author.clone().unwrap_or_else(|| "Unknown".into());
            list = list.child(
                div()
                    .debug_selector(|| "azure-pull-commit".into())
                    .flex()
                    .items_start()
                    .gap_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::row_line())
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child(commit.short_id()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(theme::font_body()))
                                    .text_color(theme::text())
                                    .child(commit.message.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(theme::font_meta()))
                                    .text_color(theme::text_muted())
                                    .child(if age.is_empty() {
                                        who
                                    } else {
                                        format!("{who} · {age}")
                                    }),
                            ),
                    ),
            );
        }
        list.into_any_element()
    }

    // ---- menus ------------------------------------------------------------

    fn primary_menu_card(
        &self,
        pull: Option<&AzurePull>,
        policies: &[AzurePolicy],
        acting: bool,
        armed: bool,
        this: &Entity<Self>,
    ) -> AnyElement {
        let mut menu = menu_shell("azure-primary-card");
        if let Some(pull) = pull {
            let active = pull.is_active();
            // The primary owns auto-complete in every live state, so the menu
            // is the deliberate verbs: Complete (when the policies clear) and
            // Abandon. Complete arms first, as the primary did: the card stays
            // up and its row turns into the confirmation.
            if active
                && pull.me.is_some()
                && pull.ready_to_complete(policies)
                && !pull.auto_complete
            {
                let this_click = this.clone();
                let store_click = self.store.clone();
                menu = menu.child(menu_item(
                    "azure-menu-complete",
                    "icons/icon-check.svg",
                    if armed {
                        "Confirm complete"
                    } else {
                        "Complete"
                    },
                    !acting,
                    move |_, _, cx| {
                        store_click.update(cx, |store, cx| {
                            store.act_on_azure_pull(AzurePullAction::Complete, cx);
                        });
                        this_click.update(cx, |view, cx| {
                            if armed {
                                view.primary_menu = false;
                            }
                            cx.notify();
                        });
                    },
                ));
            }
            if active {
                let this_click = this.clone();
                let store_click = self.store.clone();
                menu = menu.child(menu_divider()).child(menu_item(
                    "azure-menu-abandon",
                    "icons/icon-trash.svg",
                    "Abandon",
                    !acting,
                    move |_, _, cx| {
                        store_click.update(cx, |store, cx| store.ask_abandon_azure(cx));
                        this_click.update(cx, |view, cx| {
                            view.primary_menu = false;
                            cx.notify();
                        });
                    },
                ));
            }
        }
        crate::ui::pull_request::menu_layer(
            "azure-primary-catcher",
            menu,
            &self.primary_trigger,
            Self::close_menus_listener(this),
        )
    }

    fn review_menu_card(
        &self,
        pull: Option<&AzurePull>,
        acting: bool,
        this: &Entity<Self>,
    ) -> AnyElement {
        let mut menu = menu_shell("azure-review-card");
        if let Some(pull) = pull {
            let reviewer = pull.my_vote_target();
            let vote = |vote: i64| {
                let this = this.clone();
                let store = self.store.clone();
                let reviewer = reviewer.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                    if let Some(reviewer) = reviewer.clone() {
                        store.update(cx, |store, cx| {
                            store.act_on_azure_pull(AzurePullAction::Vote { reviewer, vote }, cx);
                        });
                    }
                    this.update(cx, |view, cx| {
                        view.review_menu = false;
                        cx.notify();
                    });
                }
            };
            menu = menu
                .child(menu_item(
                    "azure-menu-approve",
                    "icons/icon-check.svg",
                    "Approve",
                    !acting && reviewer.is_some(),
                    vote(10),
                ))
                .child(menu_item(
                    "azure-menu-decline",
                    "icons/icon-close.svg",
                    "Decline",
                    !acting && reviewer.is_some(),
                    vote(-10),
                ));
        }
        crate::ui::pull_request::menu_layer(
            "azure-review-catcher",
            menu,
            &self.review_trigger,
            Self::close_menus_listener(this),
        )
    }

    /// The listener both catchers share: any press outside an item takes both
    /// head menus down.
    fn close_menus_listener(
        this: &Entity<Self>,
    ) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
        let this = this.clone();
        move |_, _, cx| {
            this.update(cx, |view, cx| {
                view.close_menus(cx);
            });
        }
    }
}

/// One quiet line in a side card.
fn note_line(text: &str) -> AnyElement {
    div()
        .py_1()
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_muted())
        .child(text.to_string())
        .into_any_element()
}

/// The state pill: Active, Draft, Completed or Abandoned.
fn state_pill(pull: Option<&AzurePull>) -> AnyElement {
    let (label, color) = match pull {
        Some(pull) if pull.is_completed() => ("Completed", theme::PR),
        Some(pull) if pull.is_abandoned() => ("Abandoned", theme::text_muted()),
        Some(pull) if pull.is_draft => ("Draft", theme::text_muted()),
        _ => ("Active", theme::PR),
    };
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .h(px(24.))
        .px_2()
        .rounded_full()
        .bg(theme::tint(color))
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(icon(
            if matches!(label, "Completed") {
                "icons/icon-check.svg"
            } else if matches!(label, "Abandoned") {
                "icons/icon-close.svg"
            } else {
                "icons/icon-git-pull-request.svg"
            },
            px(theme::icon_tiny()),
            color,
        ))
        .child(label)
        .into_any_element()
}

fn subtitle(
    open: &crate::store::OpenAzurePull,
    pull: Option<&AzurePull>,
    repo_name: &str,
) -> AnyElement {
    let item = &open.item;
    let author = pull
        .and_then(|pull| pull.author.clone())
        .or_else(|| item.author.clone())
        .unwrap_or_else(|| "Unknown".into());
    let source = pull.map(AzurePull::source_branch).unwrap_or_default();
    let target = pull.map(AzurePull::target_branch).unwrap_or_default();
    let mut row = div()
        .mt_2()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(14.))
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_dim())
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(avatar(&author, 22.))
                .child(author.clone()),
        )
        .child(format!("{repo_name} !{}", item.number));
    if !source.is_empty() {
        row = row.child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(icon(
                    "icons/icon-source-branch.svg",
                    px(theme::icon_tiny()),
                    theme::BRANCH,
                ))
                .child(
                    div()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text_dim())
                        .child(format!("{source} → {target}")),
                ),
        );
    }
    row.children(
        pull.and_then(|pull| pull.merge_status.as_deref())
            .and_then(|status| {
                (status == "conflicts").then(|| {
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_color(theme::DANGER)
                        .child(icon(
                            "icons/icon-close.svg",
                            px(theme::icon_tiny()),
                            theme::DANGER,
                        ))
                        .child("Merge conflicts")
                        .into_any_element()
                })
            }),
    )
    .child(source_tag("Azure"))
    .into_any_element()
}

/// The 44 status strip: approvals, the open threads and the age.
fn status_strip(
    pull: Option<&AzurePull>,
    threads: &[AzureThread],
    open: &crate::store::OpenAzurePull,
) -> AnyElement {
    let strip = div()
        .debug_selector(|| "azure-pull-status".into())
        .flex_shrink_0()
        .min_h(px(STRIP_HEIGHT))
        .py(px(6.))
        .px(px(shell::DETAIL_PADDING))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(16.))
        .bg(theme::surface())
        .border_b_1()
        .border_color(theme::hairline())
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_dim());
    let Some(pull) = pull else {
        return strip
            .child(if open.failed {
                "Azure DevOps did not answer."
            } else {
                "Reading the pull request…"
            })
            .into_any_element();
    };
    let open_threads = threads.iter().filter(|thread| thread.is_open()).count();
    let mut facts = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(18.));
    if pull.rejected() > 0 {
        facts = facts.child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_color(theme::DANGER)
                .child(icon(
                    "icons/icon-close.svg",
                    px(theme::icon_tiny()),
                    theme::DANGER,
                ))
                .child("Rejected"),
        );
    }
    facts = facts.child(match pull.approved() {
        0 => "No approvals".to_string(),
        1 => "1 approval".to_string(),
        n => format!("{n} approvals"),
    });
    facts = facts.child(format!(
        "{open_threads} open thread{}",
        plural(open_threads)
    ));
    facts = facts.children(
        pull.closed
            .as_deref()
            .or(pull.created.as_deref())
            .and_then(warp_station_core::rel_time::format_rfc3339)
            .map(|when| {
                if pull.closed.is_some() {
                    format!("Closed {when}")
                } else {
                    format!("Created {when}")
                }
            }),
    );

    let mut right = div().flex().flex_row().items_center().gap_3();
    if pull.auto_complete {
        right = right.child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_color(theme::BEHIND)
                .child(icon(
                    "icons/icon-clock.svg",
                    px(theme::icon_tiny()),
                    theme::BEHIND,
                ))
                .child("Auto-complete set"),
        );
    }
    if !pull.reviewers.is_empty() {
        let mut stack = div()
            .debug_selector(|| "azure-pull-reviewers".into())
            .flex()
            .flex_row()
            .items_center();
        for (ix, reviewer) in pull.reviewers.iter().take(3).enumerate() {
            let mut chip = div().flex_shrink_0();
            if ix > 0 {
                chip = chip.ml(px(-6.));
            }
            stack = stack.child(chip.child(ringed_avatar(&reviewer.name, 22.)));
        }
        if pull.reviewers.len() > 3 {
            stack = stack.child(
                div()
                    .ml(px(-6.))
                    .flex_shrink_0()
                    .h(px(22.))
                    .px(px(6.))
                    .rounded_full()
                    .bg(theme::raised())
                    .flex()
                    .items_center()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_dim())
                    .child(format!("+{}", pull.reviewers.len() - 3)),
            );
        }
        right = right.child(stack);
    }
    strip
        .child(facts)
        .child(div().flex_1())
        .child(right)
        .into_any_element()
}

/// The policies Azure evaluates: a required reviewer, a build, the merge
/// itself. A rejected or running policy is what stands in the way.
fn policies_card(pull: &AzurePull, policies: &[AzurePolicy]) -> AnyElement {
    let blocked = policies.iter().any(AzurePolicy::is_blocking) || pull.has_conflicts();
    let mut rows = div().flex().flex_col();
    if policies.is_empty() {
        rows = rows.child(policy_row(
            "icons/icon-clock.svg",
            theme::text_muted(),
            "No policies required".to_string(),
            "The repository does not gate this pull request.".into(),
        ));
    }
    for policy in policies {
        let (path, color) = if policy.status == "rejected" {
            ("icons/icon-close.svg", theme::DANGER)
        } else if policy.is_running() {
            ("icons/icon-spinner.svg", theme::BEHIND)
        } else if policy.status == "approved" {
            ("icons/icon-check.svg", theme::SUCCESS_BRIGHT)
        } else {
            ("icons/icon-clock.svg", theme::text_muted())
        };
        rows = rows.child(policy_row(
            path,
            color,
            policy.name.clone(),
            format!("{} · {}", policy.kind, policy.word()),
        ));
    }
    rows = rows.child(if pull.has_conflicts() {
        policy_row(
            "icons/icon-close.svg",
            theme::DANGER,
            "Merge conflicts must be resolved".to_string(),
            "The target branch moved into this one.".into(),
        )
    } else {
        policy_row(
            "icons/icon-check.svg",
            theme::SUCCESS_BRIGHT,
            "No merge conflicts".to_string(),
            String::new(),
        )
    });
    card(
        "azure-pull-policies",
        "Policies",
        if pull.is_completed() {
            "Completed"
        } else if pull.is_abandoned() {
            "Abandoned"
        } else if blocked || pull.is_draft {
            "Blocked"
        } else {
            "Ready"
        },
        rows.into_any_element(),
    )
}

/// The pull request's own words, as markdown.
fn description_card(pull: &AzurePull) -> AnyElement {
    let body = match pull.description.as_deref() {
        Some(text) if !text.trim().is_empty() => div()
            .p_4()
            .text_size(px(theme::font_body()))
            .text_color(theme::text())
            .child(md::text_view_markdown(
                gpui::ElementId::Name("azure-pull-description-body".into()),
                SharedString::from(text.to_string()),
            ))
            .into_any_element(),
        _ => div()
            .p_4()
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted())
            .child("No description")
            .into_any_element(),
    };
    card("azure-pull-description", "Description", "", body)
}

impl AzurePullView {
    /// The "Add a comment" box: a new thread whose first comment has no parent.
    fn comment_card(
        &self,
        open: &crate::store::OpenAzurePull,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = self.comment.read(cx).value().trim().to_string();
        let sendable = !body.is_empty() && !open.acting;
        let store = self.store.clone();
        card(
            "azure-pull-comment",
            "Add a comment",
            "Plain text",
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(field::area(
                    "azure-comment-field",
                    &self.comment,
                    window,
                    cx,
                ))
                .child(div().flex().justify_end().child(crate::ui::primary_button(
                    "azure-comment-post",
                    "Comment",
                    sendable,
                    move |_, _, cx| {
                        let text = body.clone();
                        store.update(cx, |store, cx| {
                            store.act_on_azure_pull(AzurePullAction::Comment { text }, cx);
                        });
                    },
                )))
                .into_any_element(),
        )
    }
}

/// The comment threads, with Azure's resolution state on each.
fn threads_card(threads: &[AzureThread], cx: &mut Context<AzurePullView>) -> AnyElement {
    let mut body = div().flex().flex_col().gap_3();
    if threads.is_empty() {
        body = body.child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child("No comments yet"),
        );
    }
    for (ix, thread) in threads.iter().enumerate() {
        for (comment_ix, comment) in thread.comments.iter().enumerate() {
            let when = comment
                .when
                .as_deref()
                .and_then(warp_station_core::rel_time::format_rfc3339)
                .map(|when| format!("commented {when}"))
                .unwrap_or_else(|| "commented".to_string());
            let verb = if comment_ix == 0 && !thread.is_open() {
                format!("{when} · thread {}", thread.status)
            } else {
                when
            };
            body = body.child(comment_card(
                ix * 10 + comment_ix,
                &comment.author,
                verb,
                &comment.text,
                warpui_kit_core::text_menu::focus(cx),
            ));
        }
    }
    div()
        .debug_selector(|| "azure-pull-threads".into())
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(theme::font_heading()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child("Comments"),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(format!(
                            "{}",
                            threads
                                .iter()
                                .map(|thread| thread.comments.len())
                                .sum::<usize>()
                        )),
                ),
        )
        .child(body)
        .into_any_element()
}

/// The design's one card: the kit's `shell::card` behind the probe selector,
/// its head the kit's 44-high `card_head`. The caller's `trailing` word rides
/// the head at the meta step, dimmed.
fn card(
    selector: &'static str,
    title: &'static str,
    trailing: &'static str,
    body: AnyElement,
) -> AnyElement {
    shell::card()
        .debug_selector(move || selector.to_string())
        .overflow_hidden()
        .child(
            shell::card_head(title).child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(trailing),
            ),
        )
        .child(body)
        .into_any_element()
}

fn policy_row(path: &'static str, color: Rgba, title: String, detail: String) -> AnyElement {
    div()
        .px_4()
        .py_3()
        .flex()
        .items_start()
        .gap_3()
        .border_t_1()
        .border_color(theme::row_line())
        .child(state_glyph(
            "policy",
            &title,
            path,
            color,
            px(theme::icon_small()),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(title),
                )
                .when(!detail.is_empty(), |d| {
                    d.child(
                        div()
                            .mt_0p5()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_muted())
                            .child(detail),
                    )
                }),
        )
        .into_any_element()
}

/// One row of the changed-file rail.
impl AzurePullView {
    /// One file row of the Files rail: the app-wide switch decides whether the
    /// dim directory rides beside the name or the tree's row carries it.
    fn file_row(
        &self,
        this: &Entity<AzurePullView>,
        index: usize,
        file: &AzureFile,
        depth: usize,
        selected: bool,
    ) -> AnyElement {
        let this = this.clone();
        let path = file.path.clone();
        let selector = format!("azure-pull-file-{index}");
        let (dir, name) = split_path(&path);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_button(path.clone())
            .cursor_pointer()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .h(px(34.))
            .pl(px(13. + depth as f32 * 14.))
            .pr_2()
            .border_l(px(3.))
            .border_color(if selected {
                gpui::Hsla::from(theme::accent())
            } else {
                gpui::transparent_black()
            })
            .when(selected, |d| d.bg(theme::raised()))
            .hover(|d| d.bg(theme::panel()))
            .on_click(move |_, _, cx| {
                let path = path.clone();
                this.update(cx, |view, cx| {
                    view.file_ix = index;
                    view.files_cursor = Some(file_tree::Cursor::File(index));
                    view.store
                        .update(cx, |store, cx| store.load_azure_pull_diff(&path, cx));
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(14.))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(diff_controls::status_color(file.letter()))
                    .child(file.letter()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text())
                    .when(self.tree_view, |d| {
                        d.child(
                            div()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(name.clone()),
                        )
                    })
                    .when(!self.tree_view, |d| {
                        d.child(
                            div()
                                .flex_shrink(1.)
                                .min_w(px(0.))
                                .text_color(theme::text_muted())
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(dir),
                        )
                        .child(div().flex_shrink_0().child(name))
                    }),
            )
            .into_any_element()
    }

    /// A folder row of the Files rail: the Changes band's shape, no verbs.
    fn folder_row(
        &self,
        this: &Entity<AzurePullView>,
        path: &str,
        label: &str,
        count: usize,
        depth: usize,
        folded: bool,
    ) -> AnyElement {
        let cursor =
            self.files_cursor.as_ref() == Some(&file_tree::Cursor::Folder(path.to_string()));
        let selector = format!("azure-pull-folder-{path}");
        let row_selector = selector.clone();
        let a11y: SharedString = format!(
            "{label} ({count} {})",
            if count == 1 { "file" } else { "files" }
        )
        .into();
        let this = this.clone();
        let path = path.to_string();
        let label = label.to_string();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || row_selector.clone())
            .a11y_tree_item(a11y, Some(!folded))
            .cursor_pointer()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .h(px(34.))
            .pl(px(13. + depth as f32 * 14.))
            .pr_2()
            .when(cursor, |d| d.bg(theme::raised()))
            .hover(|d| d.bg(theme::panel()))
            .on_click(move |_, _, cx| {
                this.update(cx, |view, cx| {
                    view.files_cursor = Some(file_tree::Cursor::Folder(path.clone()));
                    view.toggle_files_folder(&path);
                    cx.notify();
                });
            })
            .child(icon(
                if folded {
                    "icons/icon-chevron-right.svg"
                } else {
                    "icons/icon-chevron-down.svg"
                },
                px(theme::icon_tiny()),
                theme::text_faint(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text())
                    .child(label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn toggle_files_folder(&mut self, path: &str) {
        if !self.files_folded.remove(path) {
            self.files_folded.insert(path.to_string());
        }
    }

    /// The rail's visible rows for the keys: the tree, or every file flat.
    fn files_rows(&self) -> Vec<file_tree::Row> {
        if !self.tree_view {
            return (0..self.file_paths.len())
                .map(|index| file_tree::Row::File {
                    index,
                    name: String::new(),
                    depth: 0,
                })
                .collect();
        }
        let tree = file_tree::Tree::build(self.file_paths.iter().map(|path| path.as_str()));
        tree.rows(&self.files_folded)
    }

    fn files_cursor_index(&self, rows: &[file_tree::Row]) -> Option<usize> {
        let cursor = self.files_cursor.as_ref()?;
        rows.iter().position(|row| &row.cursor() == cursor)
    }

    fn files_scroll_to_cursor(&self, rows: &[file_tree::Row]) {
        if let Some(ix) = self.files_cursor_index(rows) {
            self.files_scroll.scroll_to_item(ix);
        }
    }
}

fn split_path(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name.to_string()),
        None => (String::new(), path.to_string()),
    }
}

fn ringed_avatar(name: &str, size: f32) -> AnyElement {
    div()
        .flex_shrink_0()
        .rounded_full()
        .border_2()
        .border_color(theme::surface())
        .child(avatar(name, size))
        .into_any_element()
}
