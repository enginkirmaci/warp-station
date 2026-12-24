//! A pull request in the Pull requests tab: the workbench's detail column.
//! The head carries the state, the one review verb and the one filled primary;
//! a status strip under it holds the facts the head has no room for; then the
//! pull request's own three tabs — Overview (policies, description, comments,
//! reviewers), Files (the changed-file rail and the diff) and Commits (the day
//! grouped commits and one commit's diff).
//!
//! Everything it draws comes from `gh pr view` plus two lazy calls; every verb
//! is one `gh pr` subcommand, so the view never guesses what the platform will
//! allow — the policy card says what it knows and the merge says the rest.

use crate::store::{OpenPull, Pane, PullPatchFiles, Store};
use crate::theme;
use crate::ui::diff_controls;
use crate::ui::diff_features;
use crate::ui::file_tree;
use crate::ui::markdown as md;
use crate::ui::{A11y, icon, resize, status_spinner};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Entity, FocusHandle, FontWeight, MouseButton, Rgba, ScrollHandle,
    SharedString, Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputState, TextareaState};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use warp_station_core::github::{
    CheckState, GitHubCheck, GitHubCommit, GitHubFilePatch, GitHubPull, PullAction,
};
use warp_station_core::settings::DiffViewMode;
use warpui_kit_core::{field, list_nav, pane_nav, shell};
use warpui_kit_diff::{DiffScrollHandles, render_diff_with_scroll};

/// The status strip's height, as the design's 44.
const STRIP_HEIGHT: f32 = 44.;
/// The band the rail becomes when its column is narrow, and the column width
/// under which the design stacks it above the diff.
const RAIL_BAND: f32 = 180.;
const STACKED_COLUMN: f32 = 900.;
/// The reading column the description and the comments keep inside the tab.
const READING: f32 = 760.;
/// The one state glyph that turns. A running check and a running policy draw
/// it through [`state_glyph`], which swaps it for the capped status spinner
/// instead of painting the path, so a caller never has to know how the turn is
/// built.
const RUNNING_GLYPH: &str = "icons/icon-spinner.svg";

/// Whether a caller asked for the running state. One literal, so the check
/// cannot drift from the animation it names.
fn is_running_glyph(path: &str) -> bool {
    path == RUNNING_GLYPH
}

/// The pull request's own tabs, under its status strip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PullTab {
    #[default]
    Overview,
    Files,
    Commits,
}

impl PullTab {
    pub const ALL: [PullTab; 3] = [PullTab::Overview, PullTab::Files, PullTab::Commits];

    pub fn label(self) -> &'static str {
        match self {
            PullTab::Overview => "Overview",
            PullTab::Files => "Files",
            PullTab::Commits => "Commits",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            PullTab::Overview => "overview",
            PullTab::Files => "files",
            PullTab::Commits => "commits",
        }
    }
}

/// Which diff body of the pull request the scroll gate belongs to: the Files
/// tab's changed files or the Commits tab's selected-commit files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffHost {
    Files,
    Commits,
}

type GateNeighbors = (Option<(usize, String)>, Option<(usize, String)>);

pub struct PullRequestView {
    store: Entity<Store>,
    tab: PullTab,
    /// The file the Files tab shows.
    file_ix: usize,
    /// The commit the Commits tab shows, and the file inside it.
    commit_ix: usize,
    commit_file_ix: usize,
    /// The policy card's expanded check list.
    checks_open: bool,
    diff_view: DiffViewMode,
    diff_wrap: bool,
    /// The selected diff fills the active tab: sibling rails/lists and the
    /// commit head hide while the same diff state stays alive.
    diff_expanded: bool,
    /// The diff header's expand/restore focus, retained across the layout swap.
    diff_expand_focus: FocusHandle,
    /// The detail tab last observed: leaving the tab collapses a focused diff.
    last_detail_tab: Option<crate::store::WorkspaceTab>,
    diff_scroll: DiffScrollHandles,
    commit_scroll: DiffScrollHandles,
    /// The scroll gate for the Files and Commits diff bodies, and the focus
    /// that lets `n`/`p` walk the same order the bar names.
    diff_gate: std::cell::RefCell<diff_controls::DiffGate>,
    /// Where the file picked by a gate step starts: the top when moving to
    /// the next file, the end when moving back to the previous one.
    scroll_landing: diff_controls::ScrollLanding,
    diff_focus: FocusHandle,
    /// The Files/Commits diff head's find session.
    diff_find: diff_features::DiffFind,
    /// The head's two menus.
    primary_menu: bool,
    /// The two triggers' window bounds, written from prepaint: the menu hangs
    /// off the button that opened it, not off the row or the pane.
    primary_trigger: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    review_trigger: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    review_menu: bool,
    /// The "Add a comment" composer.
    comment: Entity<TextareaState>,
    /// The pull request the view's state belongs to, by (folder, number): a
    /// new selection starts back on Overview with its own composer. The folder
    /// is half the key — two repositories' PR #7 are different requests.
    showing: Option<(String, u64)>,
    /// The view is the whole detail pane: the workbench's list is not beside it.
    pub stacked: bool,
    /// The detail column's own width, set by the workbench. The Files and
    /// Commits rails stack above the diff under 900 px of it.
    pub column_width: f32,
    /// The Files rail's keyboard focus and offset.
    files_focus: FocusHandle,
    files_scroll: ScrollHandle,
    /// The Commits rail's keyboard focus and offset.
    commits_focus: FocusHandle,
    commits_scroll: ScrollHandle,
    /// The selected commit's files rail: its own keyboard focus and offset.
    commit_files_focus: FocusHandle,
    commit_files_scroll: ScrollHandle,
    /// Whether the rail draws its tree; read from the app-wide switch.
    tree_view: bool,
    /// The Files rail's tree state: the folded folders, the cursor and the
    /// paths the cursor steps. The selection stays `file_ix`.
    files_folded: std::collections::HashSet<String>,
    files_cursor: Option<file_tree::Cursor>,
    file_paths: Vec<String>,
    /// The selected commit's file paths in rail order, for the gate.
    commit_file_paths: Vec<String>,
    /// The last rendered commit-rail length, for the cursor steps.
    commit_count: usize,
    /// The selected commit's file count, for its rail's cursor steps.
    commit_file_count: usize,
    /// The panes on screen this frame: the rail registers itself while its
    /// inner tab is the one drawn.
    pane_nav: Rc<pane_nav::PaneNav>,
    /// The description body's `SharedString`, reused while the pull still
    /// carries the same text: markdown gets a refcount instead of a fresh copy
    /// of the body every frame. No snapshot reference is kept: any strong or
    /// weak `Arc<OpenPull>` here would make the store's `Arc::make_mut` copy
    /// the whole pull, files included, on every merge-state flip.
    description: Option<SharedString>,
    /// The patch allocations the last render drew from, for the probes. They
    /// are replaced whole in the store (never `Arc::make_mut`), so holding
    /// them does not defeat copy-on-write.
    rendered_diff: Option<Arc<PullPatchFiles>>,
    rendered_commit_files: Option<Arc<PullPatchFiles>>,
}

impl PullRequestView {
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
        // the composer's button follows what is typed in it, and the field is
        // not the view's own state
        cx.observe(&comment, |_, _, cx| cx.notify()).detach();
        let tree_view = store.read(cx).tree_view();
        let diff_view = store.read(cx).diff_view();
        let diff_wrap = store.read(cx).diff_wrap();
        let last_detail_tab = Some(store.read(cx).active_detail_tab());
        Self {
            store,
            tab: PullTab::Overview,
            file_ix: 0,
            commit_ix: 0,
            commit_file_ix: 0,
            checks_open: false,
            diff_view,
            diff_wrap,
            diff_expanded: false,
            diff_expand_focus: cx.focus_handle(),
            last_detail_tab,
            diff_scroll: DiffScrollHandles::default(),
            commit_scroll: DiffScrollHandles::default(),
            diff_gate: std::cell::RefCell::new(diff_controls::DiffGate::default()),
            scroll_landing: diff_controls::ScrollLanding::default(),
            diff_focus: cx.focus_handle(),
            diff_find,
            primary_menu: false,
            primary_trigger: Rc::new(Cell::new(None)),
            review_trigger: Rc::new(Cell::new(None)),
            review_menu: false,
            comment,
            showing: None,
            stacked: false,
            column_width: f32::MAX,
            files_focus: cx.focus_handle(),
            files_scroll: ScrollHandle::default(),
            tree_view,
            files_folded: std::collections::HashSet::new(),
            files_cursor: None,
            file_paths: Vec::new(),
            commit_file_paths: Vec::new(),
            commits_focus: cx.focus_handle(),
            commits_scroll: ScrollHandle::default(),
            commit_files_focus: cx.focus_handle(),
            commit_files_scroll: ScrollHandle::default(),
            commit_count: 0,
            commit_file_count: 0,
            pane_nav,
            description: None,
            rendered_diff: None,
            rendered_commit_files: None,
        }
    }

    /// Escape: the head's menus first. Back (below 900 px) is the page's.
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
        if self.primary_menu || self.review_menu {
            self.primary_menu = false;
            self.review_menu = false;
            cx.notify();
            return true;
        }
        false
    }

    fn select_tab(&mut self, tab: PullTab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.diff_expanded = false;
        self.primary_menu = false;
        self.review_menu = false;
        cx.notify();
    }

    /// The Files rail's keys: a pane move first, then the row cursor.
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
                    if self.files_expand_or_child(&rows) {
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
                        self.file_ix = index;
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

    /// `Left` on a folder row: fold it, or step to its parent when it is
    /// already folded.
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
    fn files_expand_or_child(&mut self, rows: &[file_tree::Row]) -> bool {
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
                self.file_ix = index;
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

    fn files_scroll_to_cursor(&self, rows: &[file_tree::Row]) {
        if let Some(ix) = self.files_cursor_index(rows) {
            self.files_scroll.scroll_to_item(ix);
        }
    }

    /// The Commits rail's keys: a pane move first, then the row cursor.
    fn handle_commits_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(dir) = pane_nav::direction(event) {
            return self
                .pane_nav
                .move_from(&self.commits_focus, dir, window, cx);
        }
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let Some(key) = list_nav::list_key(event) else {
            return false;
        };
        if !key.moves() {
            return false;
        }
        let Some(next) = list_nav::step(
            Some(self.commit_ix),
            self.commit_count,
            key,
            list_nav::DEFAULT_PAGE,
        ) else {
            return false;
        };
        self.commit_ix = next;
        self.commit_file_ix = 0;
        self.commits_scroll.scroll_to_item(next);
        cx.notify();
        true
    }

    /// The selected commit's files rail: a pane move first, then the file
    /// cursor. The rail is flat (the commit's own list, not the tree the Files
    /// tab draws), so every arrow that moves the cursor steps it.
    fn handle_commit_files_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(dir) = pane_nav::direction(event) {
            return self
                .pane_nav
                .move_from(&self.commit_files_focus, dir, window, cx);
        }
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let Some(key) = list_nav::list_key(event) else {
            return false;
        };
        if !key.moves() {
            return false;
        }
        let Some(next) = list_nav::step(
            Some(self.commit_file_ix),
            self.commit_file_count,
            key,
            list_nav::DEFAULT_PAGE,
        ) else {
            return false;
        };
        self.commit_file_ix = next;
        self.commit_files_scroll.scroll_to_item(next);
        cx.notify();
        true
    }

    /// A new pull request starts on Overview, with its own composer and no
    /// menu left over from the one before it.
    fn reset_for(
        &mut self,
        folder: &str,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (folder.to_string(), number);
        if self.showing.as_ref() == Some(&key) {
            return;
        }
        self.showing = Some(key);
        self.tab = PullTab::Overview;
        self.diff_expanded = false;
        self.diff_find.close(window, cx);
        self.file_ix = 0;
        self.files_folded.clear();
        self.files_cursor = None;
        self.file_paths.clear();
        self.commit_ix = 0;
        self.commit_file_ix = 0;
        self.checks_open = false;
        self.primary_menu = false;
        self.review_menu = false;
        self.description = None;
    }

    /// The description markdown gets the cached `SharedString` while the pull
    /// body is unchanged; a changed body re-reads once.
    fn description_text(&mut self, open: &OpenPull) -> SharedString {
        let body = open
            .pull
            .as_ref()
            .map(|pull| pull.body.as_str())
            .unwrap_or_default();
        if let Some(cached) = &self.description
            && cached.as_ref() == body
        {
            return cached.clone();
        }
        let text = SharedString::from(body);
        self.description = Some(text.clone());
        text
    }

    /// The patch cache allocation the last render shared, for the probes.
    pub fn rendered_diff(&self) -> Option<Arc<PullPatchFiles>> {
        self.rendered_diff.clone()
    }

    /// The commit-file cache allocation the last render shared, for the probes.
    pub fn rendered_commit_files(&self) -> Option<Arc<PullPatchFiles>> {
        self.rendered_commit_files.clone()
    }
}

impl Render for PullRequestView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let this = cx.entity();
        self.tree_view = self.store.read(cx).tree_view();
        let Some(open) = self.store.read(cx).open_pull.clone() else {
            self.description = None;
            self.rendered_diff = None;
            self.rendered_commit_files = None;
            return div().into_any_element();
        };
        let number = open.item.number;
        self.reset_for(&open.folder, number, window, cx);
        // a comment that landed empties the composer it was written in
        if self
            .store
            .update(cx, |store, _| std::mem::take(&mut store.pull_comment_sent))
        {
            self.comment
                .update(cx, |input, cx| input.set_value("", window, cx));
        }

        // the two lazy calls, asked for as the tab that needs them draws
        let commit_sha = if self.tab == PullTab::Commits {
            selected_commit(&open, self.commit_ix).map(|commit| commit.oid.clone())
        } else {
            None
        };
        if self.tab == PullTab::Files {
            self.store.update(cx, |store, _| store.load_pull_diff());
        }
        if let Some(sha) = commit_sha.as_deref() {
            self.store
                .update(cx, |store, _| store.load_pull_commit_files(sha));
        }

        let store = self.store.read(cx);
        // both caches are keyed by (folder, number)/(folder, sha): the rows
        // this view draws belong to the repository of the open pull request,
        // never to another repository's request with the same number
        let diff = store.pull_diff.get(&(open.folder.clone(), number)).cloned();
        let commit_files = commit_sha.as_ref().and_then(|sha| {
            store
                .pull_commit_files
                .get(&(open.folder.clone(), sha.clone()))
                .cloned()
        });
        self.rendered_diff = diff.clone();
        self.rendered_commit_files = commit_files.clone();
        let diff_files = diff.as_deref().and_then(|files| files.as_deref());
        let commit_files = commit_files.as_deref().and_then(|files| files.as_deref());
        let acting = store.pull_acting;
        let show_tooltips = store.settings_with(|settings| settings.general.show_tooltips);
        let repo_name = store
            .selected_entry()
            .map(|repo| repo.name.clone())
            .unwrap_or_default();

        let pull = open.pull.as_ref();
        let merging = open.merging;
        let merge_armed = open.merge_armed;
        let description = self.description_text(&open);
        let body = match self.tab {
            PullTab::Overview => self.overview(pull, &open, description, window, cx, &this),
            PullTab::Files => self.files_tab(pull, diff_files, window, cx, &this, show_tooltips),
            PullTab::Commits => {
                self.commits_tab(pull, commit_files, &open, window, cx, &this, show_tooltips)
            }
        };

        let pane = div()
            .debug_selector(|| "pull-request".into())
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(self.head(&open, pull, repo_name, acting, merging, merge_armed, &this))
            .child(status_strip(pull, &open))
            .child(self.tab_strip(pull, &this))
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
            self.primary_menu
                .then(|| self.primary_menu_card(pull, &this)),
        )
        .children(self.review_menu.then(|| self.review_menu_card(pull, &this)))
        .into_any_element()
    }
}

impl PullRequestView {
    // ---- head -------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn head(
        &self,
        open: &OpenPull,
        pull: Option<&GitHubPull>,
        repo_name: String,
        acting: bool,
        merging: bool,
        merge_armed: bool,
        this: &Entity<Self>,
    ) -> AnyElement {
        let item = &open.item;
        let title = pull.map_or(item.title.as_str(), |p| p.title.as_str());
        let url = pull
            .map(|p| p.url.clone())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| item.url.clone());
        let closed = pull.is_some_and(|p| !p.is_open());

        let mut title_row = div().flex().flex_row().flex_wrap().items_center().gap_2();
        if self.stacked {
            let store = self.store.clone();
            title_row = title_row.child(
                div()
                    .id("pull-back")
                    .debug_selector(|| "pull-back".into())
                    .a11y_button("Back to pull requests")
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
                            store.close_pull_request(cx);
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
                    // a floor, so the actions wrap under a long title instead
                    // of squeezing it to a stub
                    .min_w(px(220.))
                    .flex_1()
                    .text_size(px(theme::font_screen_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(title.to_string()),
            )
            .child(state_pill(pull))
            .child(head_actions(
                &self.store,
                pull,
                acting,
                merging,
                merge_armed,
                closed,
                url,
                this,
                &self.review_trigger,
                &self.primary_trigger,
            ));

        div()
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .pt_4()
            .pb(px(14.))
            .flex()
            .flex_col()
            .child(title_row)
            .child(subtitle(open, pull, &repo_name))
            .into_any_element()
    }

    // ---- tabs -------------------------------------------------------------

    fn tab_strip(&self, pull: Option<&GitHubPull>, this: &Entity<Self>) -> AnyElement {
        let files = pull.map_or(0, |p| p.files.len());
        let commits = pull.map_or(0, |p| p.commits.len());
        let mut strip = div()
            .debug_selector(|| "pull-tabs".into())
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .flex()
            .flex_row()
            .border_b_1()
            .border_color(theme::hairline());
        for tab in PullTab::ALL {
            let count = match tab {
                PullTab::Files => files,
                PullTab::Commits => commits,
                PullTab::Overview => 0,
            };
            let selector = format!("pull-tab-{}", tab.key());
            let this = this.clone();
            strip = strip.child(
                shell::detail_tab(selector.clone(), tab.label(), self.tab == tab)
                    .debug_selector(move || selector.clone())
                    .on_click(move |_, _, cx| {
                        this.update(cx, |view, cx| view.select_tab(tab, cx));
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
        strip.into_any_element()
    }

    // ---- Overview ---------------------------------------------------------

    fn overview(
        &self,
        pull: Option<&GitHubPull>,
        open: &OpenPull,
        description: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        this: &Entity<Self>,
    ) -> AnyElement {
        let body = div()
            .id("pull-overview")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(shell::DETAIL_PADDING));
        let Some(pull) = pull else {
            return body
                .child(diff_controls::state(if open.failed {
                    "GitHub did not answer."
                } else {
                    "Loading the pull request…"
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
            .child(self.policy_card(pull, this))
            .child(description_card(pull, description))
            .child(self.comments_section(pull, window, cx));
        let side = div()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(px(0.))
            .min_w(px(240.))
            .flex()
            .flex_col()
            .gap_4()
            .child(reviewer_card(pull));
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

    fn policy_card(&self, pull: &GitHubPull, this: &Entity<Self>) -> AnyElement {
        let failed = pull.count_checks(CheckState::Failed);
        let running = pull.count_checks(CheckState::Running);
        let passed = pull.count_checks(CheckState::Passed);
        let skipped = pull.count_checks(CheckState::Skipped);
        let review_required = pull.review_decision.as_deref() == Some("REVIEW_REQUIRED");
        let blocked = failed > 0
            || pull.changes_requested() > 0
            || pull.has_conflicts()
            || review_required
            || (pull.checks.is_empty() && !pull.ready_to_merge() && !pull.is_draft);

        let mut rows = div().flex().flex_col();

        // the checks
        if pull.checks.is_empty() {
            rows = rows.child(policy_row(
                "icons/icon-clock.svg",
                theme::text_muted(),
                "No checks reported yet".to_string(),
                "Checks will appear here when the pipeline runs.".into(),
            ));
        } else if failed > 0 {
            rows = rows.child(policy_row(
                "icons/icon-close.svg",
                theme::DANGER,
                format!("{failed} required check{} failed", plural(failed)),
                "A required check must pass before completion.".into(),
            ));
        } else if running > 0 {
            rows = rows.child(policy_row(
                RUNNING_GLYPH,
                theme::BEHIND,
                format!("{running} required check{} running", plural(running)),
                "A required check is still running.".into(),
            ));
        } else {
            let detail = match (passed, skipped) {
                (0, 0) => String::new(),
                (n, 0) => format!("{n} check{} passed", plural(n)),
                (n, s) => format!("{n} passed · {s} skipped"),
            };
            rows = rows.child(policy_row(
                "icons/icon-check.svg",
                theme::SUCCESS_BRIGHT,
                "All required checks passed".to_string(),
                detail,
            ));
        }
        if !pull.checks.is_empty() {
            let checks_open = self.checks_open;
            let label = if checks_open {
                "Hide checks".to_string()
            } else {
                format!(
                    "View {} check{}",
                    pull.checks.len(),
                    plural(pull.checks.len())
                )
            };
            let this = this.clone();
            rows = rows.child(
                div()
                    .id("pull-checks-toggle")
                    .debug_selector(|| "pull-checks-toggle".into())
                    .a11y_button(label.clone())
                    .cursor_pointer()
                    .px(px(16.))
                    .pb(px(10.))
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::accent_ink())
                    .hover(|s| s.text_color(theme::text()))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| {
                            this.checks_open = !this.checks_open;
                            cx.notify();
                        });
                    })
                    .child(label),
            );
            if checks_open {
                let mut list = div()
                    .debug_selector(|| "pull-checks".into())
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(theme::row_line());
                for (ix, check) in pull.checks.iter().enumerate() {
                    list = list.child(check_row(ix, check));
                }
                rows = rows.child(list);
            }
        }

        // the review
        let changes = pull.changes_requested();
        let awaiting = pull.requested_reviewers.len();
        if changes > 0 {
            rows = rows.child(policy_row(
                "icons/icon-close.svg",
                theme::DANGER,
                format!("{changes} reviewer{} asked for changes", plural(changes)),
                "A change request blocks completion until it is dismissed.".into(),
            ));
        } else if review_required {
            rows = rows.child(policy_row(
                "icons/icon-clock.svg",
                theme::BEHIND,
                "Review required before merging".to_string(),
                "The repository wants an approving review first.".into(),
            ));
        } else if awaiting > 0 {
            rows = rows.child(policy_row(
                "icons/icon-clock.svg",
                theme::BEHIND,
                format!("{awaiting} reviewer{} must approve", plural(awaiting)),
                "The required reviewer policy blocks completion.".into(),
            ));
        } else if pull.approvals() > 0 {
            rows = rows.child(policy_row(
                "icons/icon-check.svg",
                theme::SUCCESS_BRIGHT,
                "All required reviewers approved".to_string(),
                String::new(),
            ));
        } else {
            rows = rows.child(policy_row(
                "icons/icon-clock.svg",
                theme::text_muted(),
                "No required reviewers".to_string(),
                "Optional reviewers can review this pull request.".into(),
            ));
        }

        // the merge state
        let checked = pull
            .updated_at
            .as_deref()
            .and_then(warp_station_core::rel_time::format_rfc3339)
            .map(|when| format!("Last checked {when}"))
            .unwrap_or_default();
        rows = rows.child(if pull.has_conflicts() {
            policy_row(
                "icons/icon-close.svg",
                theme::DANGER,
                "Merge conflicts must be resolved".to_string(),
                checked,
            )
        } else {
            policy_row(
                "icons/icon-check.svg",
                theme::SUCCESS_BRIGHT,
                "No merge conflicts".to_string(),
                checked,
            )
        });

        // auto-complete, when the platform says it is armed
        if pull.auto_merge {
            rows = rows.child(policy_row(
                "icons/icon-clock.svg",
                theme::BEHIND,
                "Auto-complete set".to_string(),
                "The pull request completes when the blocking policies clear.".into(),
            ));
        }

        let word = if pull.is_draft {
            "Draft"
        } else if blocked {
            "Blocked"
        } else {
            "Ready"
        };
        card("pull-policies", "Policies", word, rows.into_any_element())
    }

    fn comments_section(
        &self,
        pull: &GitHubPull,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = pull.comments.len();
        let mut thread = div().flex().flex_col().gap_4();
        for (ix, note) in pull.comments.iter().enumerate() {
            let when = note
                .created_at
                .as_deref()
                .and_then(warp_station_core::rel_time::format_rfc3339)
                .map_or_else(
                    || "commented".to_string(),
                    |when| format!("commented {when}"),
                );
            thread = thread.child(comment_card(
                ix,
                &note.author,
                when,
                &note.body,
                warpui_kit_core::text_menu::focus(cx),
            ));
        }
        if count == 0 {
            thread = thread.child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child("No comments yet"),
            );
        }

        let store = self.store.clone();
        let body = self.comment.read(cx).value().trim().to_string();
        let sendable = !body.is_empty();
        // the design's one card, its head the kit's 44-high card_head
        let composer = shell::card()
            .overflow_hidden()
            .child(
                shell::card_head("Add a comment").child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child("Plain text"),
                ),
            )
            .child(
                div()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field::area("pull-comment-field", &self.comment, window, cx))
                    .child(div().flex().justify_end().child(crate::ui::primary_button(
                        "pull-comment",
                        "Comment",
                        sendable,
                        move |_, _, cx| {
                            let body = body.clone();
                            store.update(cx, |store, cx| {
                                store.act_on_pull(PullAction::Comment(body), cx);
                            });
                        },
                    ))),
            );

        div()
            .id("pull-comments")
            .debug_selector(|| "pull-comments".into())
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
                            .child(format!("{count} comment{}", plural(count))),
                    ),
            )
            .child(thread)
            .child(composer)
            .into_any_element()
    }

    // ---- Files ------------------------------------------------------------

    /// One file row of the Files rail: the app-wide switch decides whether the
    /// dim directory rides beside the name or the tree's row carries it.
    fn file_row(
        &self,
        this: &Entity<Self>,
        index: usize,
        entry: &GitHubFilePatch,
        depth: usize,
        selected: bool,
    ) -> AnyElement {
        let this = this.clone();
        let selector = format!("pull-file-{index}");
        let (dir, name) = split_path(&entry.path);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_button(entry.path.clone())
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
                this.update(cx, |this, cx| {
                    this.file_ix = index;
                    this.files_cursor = Some(file_tree::Cursor::File(index));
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
                    .text_color(diff_controls::status_color(&entry.status))
                    .child(entry.status.clone()),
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
                                .flex_shrink(1.0)
                                .min_w(px(0.))
                                .text_color(theme::text_muted())
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(dir),
                        )
                        .child(div().flex_shrink_0().child(name))
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .gap_1p5()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_micro()))
                    .child(
                        div()
                            .text_color(theme::SUCCESS_BRIGHT)
                            .child(format!("+{}", entry.additions)),
                    )
                    .child(
                        div()
                            .text_color(theme::DANGER)
                            .child(format!("−{}", entry.deletions)),
                    ),
            )
            .into_any_element()
    }

    /// A folder row of the Files rail: the Changes band's shape, no verbs.
    fn folder_row(
        &self,
        this: &Entity<Self>,
        path: &str,
        label: &str,
        count: usize,
        depth: usize,
        folded: bool,
    ) -> AnyElement {
        let cursor =
            self.files_cursor.as_ref() == Some(&file_tree::Cursor::Folder(path.to_string()));
        let selector = format!("pull-folder-{path}");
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
                this.update(cx, |this, cx| {
                    this.files_cursor = Some(file_tree::Cursor::Folder(path.clone()));
                    this.toggle_files_folder(&path);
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

    /// The previous and next file of the gate's host tab, as `(index, path)`
    /// pairs in the order the rail draws them.
    fn gate_neighbors(&self, host: DiffHost) -> GateNeighbors {
        let (order, current_pos) = match host {
            DiffHost::Files => {
                let order = self.files_gate_order();
                let current = order.iter().position(|index| *index == self.file_ix);
                (order, current)
            }
            DiffHost::Commits => {
                let order: Vec<usize> = (0..self.commit_file_paths.len()).collect();
                let current = (self.commit_file_ix < order.len()).then_some(self.commit_file_ix);
                (order, current)
            }
        };
        let Some(current_pos) = current_pos else {
            return (None, None);
        };
        let paths = match host {
            DiffHost::Files => &self.file_paths,
            DiffHost::Commits => &self.commit_file_paths,
        };
        let target = |pos: usize| {
            order
                .get(pos)
                .and_then(|index| paths.get(*index).map(|path| (*index, path.clone())))
        };
        (
            current_pos.checked_sub(1).and_then(target),
            target(current_pos + 1),
        )
    }

    /// One wheel event over a pull request diff body: fill or turn over.
    fn gate_scroll(
        &mut self,
        host: DiffHost,
        event: &gpui::ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = diff_controls::scroll_delta_y(event, window);
        let line_height = f32::from(window.line_height());
        let (prev, next) = self.gate_neighbors(host);
        let handles = match host {
            DiffHost::Files => &self.diff_scroll,
            DiffHost::Commits => &self.commit_scroll,
        };
        let step = self.diff_gate.borrow_mut().on_scroll(
            handles,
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
                self.gate_complete(host, direction, cx);
            }
        }
    }

    /// Selects the neighbour the gate names, keeps its rail row in view, and
    /// plans to open its diff at the top (next file) or the end (previous).
    fn gate_complete(
        &mut self,
        host: DiffHost,
        direction: diff_controls::GateDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        let (prev, next) = self.gate_neighbors(host);
        let target = match direction {
            diff_controls::GateDirection::Next => next,
            diff_controls::GateDirection::Prev => prev,
        };
        let Some((index, path)) = target else {
            self.diff_gate.borrow_mut().reset();
            cx.notify();
            return false;
        };
        match host {
            DiffHost::Files => {
                self.file_ix = index;
                self.files_cursor = Some(file_tree::Cursor::File(index));
                let rows = self.files_rows();
                if let Some(row_ix) = rows.iter().position(|row| row.file_index() == Some(index)) {
                    self.files_scroll.scroll_to_item(row_ix);
                }
            }
            DiffHost::Commits => {
                self.commit_file_ix = index;
                self.commit_files_scroll.scroll_to_item(index);
            }
        }
        self.diff_gate.borrow_mut().reset();
        self.scroll_landing
            .plan(direction, format!("{host:?}|{path}"));
        cx.notify();
        true
    }

    /// `n`/`p` on the focused pull request diff body.
    fn gate_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let direction = match key {
            "n" => diff_controls::GateDirection::Next,
            "p" => diff_controls::GateDirection::Prev,
            _ => return false,
        };
        let host = match self.tab {
            PullTab::Files => DiffHost::Files,
            PullTab::Commits => DiffHost::Commits,
            PullTab::Overview => return false,
        };
        self.gate_complete(host, direction, cx)
    }

    fn files_tab(
        &mut self,
        pull: Option<&GitHubPull>,
        diff: Option<&[GitHubFilePatch]>,
        window: &mut Window,
        cx: &mut Context<Self>,
        this: &Entity<Self>,
        show_tooltips: bool,
    ) -> AnyElement {
        let files: Vec<&GitHubFilePatch> = match (diff, pull) {
            (Some(diff), _) => diff.iter().collect(),
            (None, Some(pull)) => pull.files.iter().collect(),
            (None, None) => Vec::new(),
        };
        if files.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(diff_controls::state(if diff.is_none() {
                    "Loading the patch…"
                } else {
                    "No files changed"
                }))
                .into_any_element();
        }
        let ix = self.file_ix.min(files.len().saturating_sub(1));
        let file = files[ix];

        let focused = self.files_focus.is_focused(window);
        if !self.diff_expanded {
            self.pane_nav.register(&self.files_focus);
        }
        let rail_width = self.store.read(cx).pane_width(Pane::FilesRail);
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
            .id("pull-files")
            .debug_selector(|| "pull-files".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .track_scroll(&self.files_scroll)
            .py_1();
        // the rail follows the app-wide switch: a tree of the changed files,
        // or the flat list as it was
        self.file_paths = files.iter().map(|entry| entry.path.clone()).collect();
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
                        self.file_row(this, index, files[index], depth, index == ix)
                    }
                });
            }
        } else {
            for (index, entry) in files.iter().enumerate() {
                rows = rows.child(self.file_row(this, index, entry, 0, index == ix));
            }
        }
        rail = rail.child(rows);
        // the design stacks the rail above the diff when its column is narrow,
        // because 240 px beside a 400 px diff leaves neither readable
        let narrow = self.column_width < STACKED_COLUMN;
        let rail = if narrow {
            div()
                .debug_selector(|| "pull-files-band".into())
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

        let patch = file.patch.as_str();
        let has_patch = patch.contains("\n@@");
        let split = self.diff_view == DiffViewMode::Split;
        let find_key = format!("pull|{}", file.path);
        let find_render = self.diff_find.prepare(
            cx,
            diff_features::FindInput {
                key: &find_key,
                patch: (!patch.is_empty()).then_some(patch),
                split,
                wrap: self.diff_wrap,
                handles: &self.diff_scroll,
            },
        );
        let counts = diff_features::DiffCounts::from_document(find_render.document.as_deref());
        let mut wrapper = div()
            .id("pull-diff-scroll")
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
            let content_key = format!("pull|{}", file.path);
            self.diff_gate.borrow_mut().sync(
                &self.diff_scroll,
                self.diff_wrap,
                &content_key,
                f32::from(window.line_height()),
            );
            let (gate_prev, gate_next) = self.gate_neighbors(DiffHost::Files);
            let gate = diff_controls::gate_overlay(
                &mut self.diff_gate.borrow_mut(),
                gate_prev.as_ref().map(|(_, path)| path.as_str()),
                gate_next.as_ref().map(|(_, path)| path.as_str()),
            );
            wrapper = wrapper
                .on_scroll(
                    cx.listener(move |this, event: &gpui::ScrollEvent, window, cx| {
                        this.gate_scroll(DiffHost::Files, event, window, cx);
                    }),
                )
                .child(diff_controls::attach_filling(
                    gpui::ElementId::Name("pull-diff-menu".into()),
                    render_diff_with_scroll(
                        patch,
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
            let landing_key = format!("{:?}|{}", DiffHost::Files, file.path);
            if let Some(direction) = self.scroll_landing.take_for(&landing_key) {
                diff_controls::land_scroll(&self.diff_scroll, direction);
            }
            wrapper.into_any_element()
        } else {
            self.diff_gate.borrow_mut().reset();
            wrapper
                .child(diff_controls::state(if patch.is_empty() {
                    "Loading the patch…"
                } else {
                    "No textual changes"
                }))
                .into_any_element()
        };

        let this_wrap = this.clone();
        let this_view = this.clone();
        let this_expand = this.clone();
        let store = self.store.clone();
        let controls = diff_controls::wrap_toggle(
            "pull",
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
            "pull",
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
            "pull",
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
                        move || format!("pull-diff-{path}")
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
                    .then(|| diff_controls::scrollbars("pull", &self.diff_scroll)),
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

    #[allow(clippy::too_many_arguments)]
    fn commits_tab(
        &mut self,
        pull: Option<&GitHubPull>,
        files: Option<&[GitHubFilePatch]>,
        open: &OpenPull,
        window: &mut Window,
        cx: &mut Context<Self>,
        this: &Entity<Self>,
        show_tooltips: bool,
    ) -> AnyElement {
        let Some(pull) = pull else {
            return diff_controls::state(if open.failed {
                "GitHub did not answer."
            } else {
                "Loading the pull request…"
            });
        };
        if pull.commits.is_empty() {
            return diff_controls::state("No commits yet");
        }
        self.commit_count = pull.commits.len();
        let ix = self.commit_ix.min(pull.commits.len() - 1);
        let commit = &pull.commits[ix];

        let focused = self.commits_focus.is_focused(window);
        if !self.diff_expanded {
            self.pane_nav.register(&self.commits_focus);
        }
        let list_width = self.store.read(cx).pane_width(Pane::CommitsList);
        let mut list = div()
            .id("pull-commits")
            .debug_selector(|| "pull-commits".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .track_focus(&self.commits_focus)
            .track_scroll(&self.commits_scroll)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.handle_commits_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.commits_focus.is_focused(window) {
                        window.focus(&this.commits_focus, cx);
                    }
                }),
            )
            .py_1();
        // the list's own column: the width and the edge belong to the column,
        // because a scroller child would carry the drag bar with its content
        let mut list_column = div()
            .relative()
            .flex_shrink_0()
            .w(px(list_width))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(if focused {
                gpui::Hsla::from(theme::accent())
            } else {
                gpui::Hsla::from(theme::hairline())
            })
            .bg(theme::surface());
        let mut day = String::new();
        for (index, entry) in pull.commits.iter().enumerate() {
            let label = entry
                .committed_at
                .as_deref()
                .and_then(warp_station_core::rel_time::day_label)
                .unwrap_or_else(|| "Earlier".to_string());
            if label != day {
                list = list.child(
                    div()
                        .px_4()
                        .h(px(26.))
                        .flex()
                        .items_end()
                        .pb_0p5()
                        .text_size(px(theme::font_sub()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_dim())
                        .child(label.clone()),
                );
                day = label;
            }
            let selected = index == ix;
            let this = this.clone();
            let selector = format!("pull-commit-{index}");
            let age = entry
                .committed_at
                .as_deref()
                .and_then(warp_station_core::rel_time::format_rfc3339)
                .unwrap_or_default();
            let who = entry.author.clone().unwrap_or_else(|| "Unknown".into());
            let short = short_sha(&entry.oid);
            list = list.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_button(entry.headline.clone())
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px(px(13.))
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
                        this.update(cx, |this, cx| {
                            this.commit_ix = index;
                            this.commit_file_ix = 0;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(entry.headline.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_muted())
                            .child(avatar(&who, 20.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(format!("{who} · {age}")),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(theme::code_font())
                                    .text_color(theme::text_muted())
                                    .child(short),
                            ),
                    ),
            );
        }
        list_column = list_column
            .child(list)
            .child(resize::handle(Pane::CommitsList));

        let file_list: Vec<&GitHubFilePatch> = files
            .map(|files| files.iter().collect())
            .unwrap_or_default();
        self.commit_file_paths = file_list.iter().map(|file| file.path.clone()).collect();
        let fi = self.commit_file_ix.min(file_list.len().saturating_sub(1));
        let selected_file = file_list.get(fi).copied();
        let adds: u64 = file_list.iter().map(|f| f.additions).sum();
        let dels: u64 = file_list.iter().map(|f| f.deletions).sum();
        let when = commit
            .committed_at
            .as_deref()
            .and_then(warp_station_core::rel_time::format_rfc3339)
            .unwrap_or_default();
        let who = commit.author.clone().unwrap_or_else(|| "Unknown".into());

        let mut detail = div().flex_1().min_w_0().min_h_0().flex().flex_col().child(
            div()
                .debug_selector(move || format!("pull-commit-head-{ix}"))
                .flex_shrink_0()
                .px(px(shell::DETAIL_PADDING))
                .py_3()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(theme::hairline())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(theme::font_heading()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(commit.headline.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text_muted())
                                .child(who)
                                .when(!when.is_empty(), |d| d.child("·").child(when))
                                .child("·")
                                .child(
                                    div()
                                        .font_family(theme::code_font())
                                        .text_size(px(theme::font_mono_meta()))
                                        .child(short_sha(&commit.oid)),
                                )
                                .child("·")
                                .child(format!(
                                    "{} file{}",
                                    file_list.len(),
                                    plural(file_list.len())
                                ))
                                .when(!file_list.is_empty(), |d| {
                                    d.child("·")
                                        .child(
                                            div()
                                                .font_family(theme::code_font())
                                                .text_color(theme::SUCCESS_BRIGHT)
                                                .child(format!("+{adds}")),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme::code_font())
                                                .text_color(theme::DANGER)
                                                .child(format!("−{dels}")),
                                        )
                                }),
                        ),
                )
                .child(plain_button(
                    "pull-copy-sha",
                    "Copy SHA",
                    "icons/icon-copy.svg",
                    true,
                    {
                        let sha = commit.oid.clone();
                        move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(sha.clone()));
                        }
                    },
                )),
        );

        if file_list.is_empty() {
            self.diff_gate.borrow_mut().reset();
            detail = detail.child(diff_controls::state(if files.is_none() {
                "Loading the commit…"
            } else {
                "No files in this commit"
            }));
            return resize::row(
                &self.store,
                Pane::CommitsList,
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(list_column)
                    .child(detail),
            )
            .into_any_element();
        }

        // the commit's files are a list of their own: the keys belong to the
        // focused rail, so the commit list's cursor and this one never move
        // together
        let files_focused = self.commit_files_focus.is_focused(window);
        if !self.diff_expanded {
            self.pane_nav.register(&self.commit_files_focus);
        }
        self.commit_file_count = file_list.len();
        let files_rail = self.store.read(cx).pane_width(Pane::CommitFiles);
        let mut rail = div()
            .flex()
            .flex_col()
            .h_full()
            .min_h_0()
            .track_focus(&self.commit_files_focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.handle_commit_files_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.commit_files_focus.is_focused(window) {
                        window.focus(&this.commit_files_focus, cx);
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(34.))
                    .px_4()
                    .border_b_1()
                    .border_color(if files_focused {
                        gpui::Hsla::from(theme::accent())
                    } else {
                        gpui::Hsla::from(theme::hairline())
                    })
                    .text_size(px(theme::font_meta()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if files_focused {
                        theme::text()
                    } else {
                        theme::text_dim()
                    })
                    .child("Files")
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_muted())
                            .child(format!("{}", file_list.len())),
                    ),
            );
        let mut rows = div()
            .id("pull-commit-files")
            .debug_selector(|| "pull-commit-files".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .track_scroll(&self.commit_files_scroll)
            .py_1();
        for (index, entry) in file_list.iter().enumerate() {
            let selected = index == fi;
            let this = this.clone();
            let selector = format!("pull-commit-file-{index}");
            let (dir, name) = split_path(&entry.path);
            rows = rows.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_button(entry.path.clone())
                    .cursor_pointer()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .h(px(34.))
                    .pl(px(13.))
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
                        this.update(cx, |this, cx| {
                            this.commit_file_ix = index;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(diff_controls::status_color(&entry.status))
                            .child(entry.status.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text())
                            .child(if dir.is_empty() {
                                name
                            } else {
                                format!("{dir}{name}")
                            }),
                    ),
            );
        }
        rail = rail.child(rows);

        let split = self.diff_view == DiffViewMode::Split;
        let patch = selected_file.map(|f| f.patch.as_str()).unwrap_or_default();
        let has_patch = patch.contains("\n@@");
        let find_key = format!(
            "pull-commit|{}|{}",
            commit.oid,
            selected_file
                .map(|file| file.path.as_str())
                .unwrap_or_default()
        );
        let find_render = self.diff_find.prepare(
            cx,
            diff_features::FindInput {
                key: &find_key,
                patch: (!patch.is_empty()).then_some(patch),
                split,
                wrap: self.diff_wrap,
                handles: &self.commit_scroll,
            },
        );
        let counts = diff_features::DiffCounts::from_document(find_render.document.as_deref());
        let mut wrapper = div()
            .id("pull-commit-diff-scroll")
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
            let content_key = format!(
                "pull-commit|{}|{}",
                commit.oid,
                selected_file.map(|f| f.path.as_str()).unwrap_or_default()
            );
            self.diff_gate.borrow_mut().sync(
                &self.commit_scroll,
                self.diff_wrap,
                &content_key,
                f32::from(window.line_height()),
            );
            let (gate_prev, gate_next) = self.gate_neighbors(DiffHost::Commits);
            let gate = diff_controls::gate_overlay(
                &mut self.diff_gate.borrow_mut(),
                gate_prev.as_ref().map(|(_, path)| path.as_str()),
                gate_next.as_ref().map(|(_, path)| path.as_str()),
            );
            wrapper = wrapper
                .on_scroll(
                    cx.listener(move |this, event: &gpui::ScrollEvent, window, cx| {
                        this.gate_scroll(DiffHost::Commits, event, window, cx);
                    }),
                )
                .child(diff_controls::attach_filling(
                    gpui::ElementId::Name("pull-commit-diff-menu".into()),
                    render_diff_with_scroll(
                        patch,
                        selected_file.map(|f| f.path.as_str()),
                        warpui_kit_diff::DiffOptions {
                            mode: diff_controls::kit_mode(self.diff_view),
                            wrap: self.diff_wrap,
                            search: (!find_render.query.is_empty())
                                .then(|| find_render.query.clone().into()),
                        },
                        &self.commit_scroll,
                        theme::font_mono_meta(),
                        window,
                        cx,
                    ),
                    warpui_kit_core::text_menu::focus(cx),
                ))
                .children(gate);
            let landing_path = selected_file
                .map(|file| file.path.as_str())
                .unwrap_or_default();
            let landing_key = format!("{:?}|{landing_path}", DiffHost::Commits);
            if let Some(direction) = self.scroll_landing.take_for(&landing_key) {
                diff_controls::land_scroll(&self.commit_scroll, direction);
            }
            wrapper.into_any_element()
        } else {
            self.diff_gate.borrow_mut().reset();
            wrapper
                .child(diff_controls::state("No textual changes"))
                .into_any_element()
        };
        let path = selected_file.map(|f| f.path.clone()).unwrap_or_default();
        let this_wrap = this.clone();
        let this_view = this.clone();
        let this_expand = this.clone();
        let store = self.store.clone();
        let controls = diff_controls::wrap_toggle(
            "pull-commit",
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
            "pull-commit",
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
            "pull-commit",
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
        let copy_path = diff_features::copy_path_button(&path, self.store.clone());
        let open_editor = self
            .store
            .read(cx)
            .selected_repo
            .as_deref()
            .and_then(|folder| diff_features::editor_target(folder, &path))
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
                        let path = path.clone();
                        move || format!("pull-commit-diff-{path}")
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
                            .child(path),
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
                    .then(|| diff_controls::scrollbars("pull-commit", &self.commit_scroll)),
            );

        if self.diff_expanded {
            return diff_column.into_any_element();
        }

        let narrow = self.column_width < STACKED_COLUMN;
        let rail = if narrow {
            div()
                .debug_selector(|| "pull-commit-files-band".into())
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
                .w(px(files_rail))
                .h_full()
                .flex()
                .flex_col()
                .border_r_1()
                .border_color(theme::hairline())
                .bg(theme::surface())
                .child(rail)
                .child(resize::handle(Pane::CommitFiles))
        };
        let inner = if narrow {
            div().flex_1().min_h_0().flex().flex_col()
        } else {
            resize::row(
                &self.store,
                Pane::CommitFiles,
                div().flex_1().min_h_0().flex().flex_row(),
            )
        };
        detail = detail.child(inner.child(rail).child(diff_column));
        resize::row(
            &self.store,
            Pane::CommitsList,
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(list_column)
                .child(detail),
        )
        .into_any_element()
    }

    // ---- menus ------------------------------------------------------------

    fn primary_menu_card(&self, pull: Option<&GitHubPull>, this: &Entity<Self>) -> AnyElement {
        let mut menu = menu_shell("pull-primary-card");
        if let Some(pull) = pull {
            let store = self.store.clone();
            let this_click = this.clone();
            menu = menu.child(menu_item(
                "pull-menu-merge",
                "icons/icon-git-pull-request.svg",
                "Merge pull request",
                pull.ready_to_merge(),
                move |_, _, cx| {
                    store.update(cx, |s, cx| s.press_merge(cx));
                    this_click.update(cx, |this, cx| {
                        this.primary_menu = false;
                        cx.notify();
                    });
                },
            ));
            let store = self.store.clone();
            let this_click = this.clone();
            if pull.is_draft {
                menu = menu.child(menu_item(
                    "pull-menu-ready",
                    "icons/icon-check.svg",
                    "Ready for review",
                    true,
                    move |_, _, cx| {
                        store.update(cx, |s, cx| {
                            s.act_on_pull(PullAction::Ready, cx);
                        });
                        this_click.update(cx, |this, cx| {
                            this.primary_menu = false;
                            cx.notify();
                        });
                    },
                ));
            } else {
                menu = menu.child(menu_item(
                    "pull-menu-draft",
                    "icons/file-text.svg",
                    "Mark as draft",
                    true,
                    move |_, _, cx| {
                        store.update(cx, |s, cx| {
                            s.act_on_pull(PullAction::Draft, cx);
                        });
                        this_click.update(cx, |this, cx| {
                            this.primary_menu = false;
                            cx.notify();
                        });
                    },
                ));
            }
            let store = self.store.clone();
            let this_click = this.clone();
            menu = menu.child(menu_divider()).child(menu_item(
                "pull-menu-abandon",
                "icons/icon-trash.svg",
                "Abandon",
                true,
                move |_, _, cx| {
                    store.update(cx, |s, cx| s.ask_abandon(cx));
                    this_click.update(cx, |this, cx| {
                        this.primary_menu = false;
                        cx.notify();
                    });
                },
            ));
        }
        menu_layer(
            "pull-primary-catcher",
            menu,
            &self.primary_trigger,
            Self::close_menus_listener(this),
        )
    }

    fn review_menu_card(&self, pull: Option<&GitHubPull>, this: &Entity<Self>) -> AnyElement {
        let mut menu = menu_shell("pull-review-card");
        if pull.is_some() {
            let store = self.store.clone();
            let this_click = this.clone();
            menu = menu.child(menu_item(
                "pull-menu-approve",
                "icons/icon-check.svg",
                "Approve",
                true,
                move |_, _, cx| {
                    store.update(cx, |s, cx| {
                        s.act_on_pull(PullAction::Approve, cx);
                    });
                    this_click.update(cx, |this, cx| {
                        this.review_menu = false;
                        cx.notify();
                    });
                },
            ));
            let store = self.store.clone();
            let this_click = this.clone();
            menu = menu.child(menu_item(
                "pull-menu-changes",
                "icons/icon-close.svg",
                "Request changes",
                true,
                move |_, _, cx| {
                    store.update(cx, |s, cx| {
                        s.act_on_pull(PullAction::RequestChanges("Requested changes.".into()), cx);
                    });
                    this_click.update(cx, |this, cx| {
                        this.review_menu = false;
                        cx.notify();
                    });
                },
            ));
        }
        menu_layer(
            "pull-review-catcher",
            menu,
            &self.review_trigger,
            Self::close_menus_listener(this),
        )
    }

    /// The listener both catchers share: any press outside an item takes both
    /// head menus down.
    fn close_menus_listener(
        this: &Entity<Self>,
    ) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static {
        let this = this.clone();
        move |_, _, cx| {
            this.update(cx, |view, cx| {
                view.close_menus(cx);
            });
        }
    }
}

/// A head menu over a pane-sized catcher: the card hangs off the trigger's own
/// bounds (captured at prepaint), and a press anywhere else takes it down. The
/// catcher is the pane's last child, so it paints over the page; its presses
/// never reach the control underneath, which is why the trigger closes the
/// menu instead of toggling it back open.
pub(crate) fn menu_layer(
    id: &'static str,
    menu: gpui::Stateful<gpui::Div>,
    trigger: &Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    close: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let at = trigger
        .get()
        .map(|bounds| {
            gpui::point(
                bounds.origin.x + bounds.size.width,
                bounds.origin.y + bounds.size.height,
            )
        })
        .unwrap_or_default();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .absolute()
        .inset_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, close)
        .child(
            gpui::anchored()
                .anchor(gpui::Anchor::TopRight)
                .position(at)
                .offset(gpui::point(px(0.), px(6.)))
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
        .into_any_element()
}

// ---- free pieces -----------------------------------------------------------

/// The status strip: why the pull request can't merge, what people said, and
/// who is on it, on the design's 44 px `base` band.
fn status_strip(pull: Option<&GitHubPull>, open: &OpenPull) -> AnyElement {
    let strip = div()
        .debug_selector(|| "pull-status".into())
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
                "GitHub did not answer."
            } else {
                "Loading the pull request…"
            })
            .into_any_element();
    };

    let mut facts = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(18.));
    if pull.changes_requested() > 0 {
        facts = facts.child(labelled(
            "icons/icon-close.svg",
            theme::DANGER,
            "Changes requested",
        ));
    } else if pull.has_conflicts() {
        facts = facts.child(labelled(
            "icons/icon-close.svg",
            theme::DANGER,
            "Merge conflict",
        ));
    }
    facts = facts.child(match pull.approvals() {
        0 => "No approvals".to_string(),
        1 => "1 approval".to_string(),
        n => format!("{n} approvals"),
    });
    let comments = pull.comments.len();
    facts = facts.child(format!("{comments} comment{}", plural(comments)));
    facts = facts.children(
        pull.updated_at
            .as_deref()
            .and_then(warp_station_core::rel_time::format_rfc3339)
            .map(|when| format!("Updated {when}")),
    );

    let mut right = div().flex().flex_row().items_center().gap_3();
    if pull.auto_merge {
        right = right.child(labelled(
            "icons/icon-clock.svg",
            theme::BEHIND,
            "Auto-complete set",
        ));
    }
    let people: Vec<&str> = pull
        .reviews
        .iter()
        .map(|review| review.author.as_str())
        .chain(pull.requested_reviewers.iter().map(String::as_str))
        .collect();
    if !people.is_empty() {
        let mut stack = div()
            .debug_selector(|| "pull-reviewers".into())
            .flex()
            .flex_row()
            .items_center();
        for (ix, who) in people.iter().take(3).enumerate() {
            let mut chip = div().flex_shrink_0();
            if ix > 0 {
                chip = chip.ml(px(-6.));
            }
            stack = stack.child(chip.child(ringed_avatar(who, 22.)));
        }
        if people.len() > 3 {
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
                    .child(format!("+{}", people.len() - 3)),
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

fn subtitle(open: &OpenPull, pull: Option<&GitHubPull>, repo_name: &str) -> AnyElement {
    let item = &open.item;
    let author = pull
        .and_then(|p| p.author.clone())
        .or_else(|| item.author.clone())
        .unwrap_or_else(|| "ghost".into());
    let head_ref = pull
        .map(|p| p.head_ref_name.clone())
        .or_else(|| item.head_ref_name.clone())
        .unwrap_or_default();
    let base_ref = pull
        .map(|p| p.base_ref_name.clone())
        .or_else(|| item.base_ref_name.clone())
        .unwrap_or_default();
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
        .child(format!("{repo_name} #{}", item.number));
    if !head_ref.is_empty() {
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
                        .child(format!("{head_ref} → {base_ref}")),
                ),
        );
    }
    row = row
        .children(pull.and_then(check_summary))
        .children(pull.map(|p| {
            let (adds, dels) = p.line_counts();
            div()
                .flex()
                .gap_1p5()
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .child(div().text_color(theme::ADD).child(format!("+{adds}")))
                .child(div().text_color(theme::DEL).child(format!("−{dels}")))
        }))
        .child(source_tag("GitHub"));
    row.into_any_element()
}

/// Approve with its review menu, the one filled primary with its menu, and the
/// quiet open-in-browser icon.
#[allow(clippy::too_many_arguments)]
fn head_actions(
    store: &Entity<Store>,
    pull: Option<&GitHubPull>,
    acting: bool,
    merging: bool,
    merge_armed: bool,
    closed: bool,
    url: String,
    this: &Entity<PullRequestView>,
    review_trigger: &Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    primary_trigger: &Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_shrink_0();
    let busy = acting || merging;

    if let Some(pull) = pull {
        if !closed && !pull.is_draft {
            let this_click = this.clone();
            let store_click = store.clone();
            // left-shaped: the chevron beside it is the control's other half,
            // so this one keeps its right corners square
            let approve = plain_button_in(
                "pull-approve",
                "Approve",
                "icons/icon-check.svg",
                !busy,
                Shape::Left,
                move |_, _, cx| {
                    store_click.update(cx, |store, cx| {
                        store.act_on_pull(PullAction::Approve, cx);
                    });
                    this_click.update(cx, |this, cx| {
                        this.review_menu = false;
                        cx.notify();
                    });
                },
            );
            let this_menu = this.clone();
            let capture = review_trigger.clone();
            row = row.child(
                div()
                    .flex_shrink_0()
                    .on_prepaint(move |bounds, _, _| capture.set(Some(bounds)))
                    .child(split_button(
                        "pull-approve",
                        approve,
                        false,
                        move |_, _, cx| {
                            this_menu.update(cx, |this, cx| {
                                this.review_menu = !this.review_menu;
                                this.primary_menu = false;
                                cx.notify();
                            });
                        },
                    )),
            );
        }

        let primary: AnyElement = if closed {
            if pull.is_closed() {
                let this_click = this.clone();
                let store_click = store.clone();
                plain_button(
                    "pull-reopen",
                    "Reopen",
                    "icons/icon-undo.svg",
                    !busy,
                    move |_, _, cx| {
                        store_click.update(cx, |store, cx| {
                            store.act_on_pull(PullAction::Reopen, cx);
                        });
                        this_click.update(cx, |_, cx| cx.notify());
                    },
                )
            } else {
                div().into_any_element()
            }
        } else if pull.is_draft {
            let this_click = this.clone();
            let store_click = store.clone();
            // the chevron beside it is the control's other half, so this one
            // keeps its right corners square
            crate::ui::primary_button_split(
                "pull-ready",
                "Ready for review",
                !busy,
                move |_, _, cx| {
                    store_click.update(cx, |store, cx| {
                        store.act_on_pull(PullAction::Ready, cx);
                    });
                    this_click.update(cx, |_, cx| cx.notify());
                },
            )
        } else {
            let store_click = store.clone();
            let armed = merge_armed;
            let ready = pull.ready_to_merge() && !busy;
            let label = if merging {
                "Merging…"
            } else if armed {
                "Confirm merge"
            } else {
                "Merge pull request"
            };
            div()
                .id("pull-merge")
                .debug_selector(|| "pull-merge".into())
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
                .when(ready, |d| {
                    d.cursor_pointer()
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
                        .hover(|s| s.opacity(0.92))
                        .on_click(move |_, _, cx| store_click.update(cx, |s, cx| s.press_merge(cx)))
                })
                .when(!ready, |d| {
                    d.bg(theme::raised()).text_color(theme::text_muted())
                })
                .when(merging, |d| {
                    d.child(status_spinner(
                        "pull-merge-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_small()),
                        theme::text_muted(),
                    ))
                })
                .child(label)
                .into_any_element()
        };

        if closed {
            row = row.child(primary);
        } else {
            let this_menu = this.clone();
            let capture = primary_trigger.clone();
            row = row.child(
                div()
                    .flex_shrink_0()
                    .on_prepaint(move |bounds, _, _| capture.set(Some(bounds)))
                    .child(split_button(
                        "pull-primary",
                        primary,
                        true,
                        move |_, _, cx| {
                            this_menu.update(cx, |this, cx| {
                                this.primary_menu = !this.primary_menu;
                                this.review_menu = false;
                                cx.notify();
                            });
                        },
                    )),
            );
        }
        // a merged pull request's next step is the pipeline the merge
        // started: one press lands on its branch, already followed
        if closed && pull.is_merged() {
            let store = store.clone();
            let branch = if pull.base_ref_name.trim().is_empty() {
                pull.head_ref_name.clone()
            } else {
                pull.base_ref_name.clone()
            };
            if !branch.trim().is_empty() {
                let since = pull.merged_at.as_deref().and_then(|text| {
                    chrono::DateTime::parse_from_rfc3339(text)
                        .ok()
                        .map(|at| at.with_timezone(&chrono::Local))
                });
                row = row.child(plain_button(
                    "pull-pipelines",
                    "Pipelines",
                    "icons/icon-play.svg",
                    true,
                    move |_, _, cx| {
                        store.update(cx, |store, cx| {
                            store.watch_pipelines_for(branch.clone(), since, false, cx)
                        });
                    },
                ));
            }
        }
    }

    row.child(
        div()
            .id("pull-github")
            .debug_selector(|| "pull-github".into())
            .a11y_button("Open on GitHub")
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
                "icons/icon-github.svg",
                px(theme::icon_small()),
                theme::text_dim(),
            )),
    )
    .into_any_element()
}

/// A split button: the action, then the chevron that opens its menu. The two
/// halves share one fill and one edge, so they read as the one control the
/// design draws.
///
/// `action` must already be square on the right — pass
/// `Shape::Left` to `plain_button_in`, or [`crate::ui::primary_button_split`]
/// for a filled verb. The chevron then only continues that half: a filled
/// action's left border is the divider, and a quiet action's own right border
/// is, so no edge is drawn twice.
pub(crate) fn split_button(
    prefix: &'static str,
    action: AnyElement,
    filled: bool,
    on_menu: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let chevron = format!("{prefix}-menu");
    let ink = if filled {
        theme::on_accent()
    } else {
        theme::text_dim()
    };
    div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .child(div().flex_shrink_0().flex().child(action))
        .child(
            div()
                .id(chevron.clone())
                .debug_selector(move || chevron.clone())
                .a11y_button("More actions")
                .cursor_pointer()
                .flex_shrink_0()
                .w(px(28.))
                // no height: the row stretches this half to the action's, so
                // the pair shares one height at every text size
                .flex()
                .items_center()
                .justify_center()
                .rounded_r(px(6.))
                .when(filled, |d| {
                    d.bg(theme::accent())
                        // the fill is shared, so the divider is the one edge
                        // this half draws
                        .border_l_1()
                        .border_color(theme::accent_hover())
                        .hover(|s| s.bg(theme::accent_hover()))
                })
                .when(!filled, |d| {
                    d.bg(theme::panel())
                        // the action carries the shared left edge; this half
                        // continues the outline around its own corners
                        .border_t_1()
                        .border_r_1()
                        .border_b_1()
                        .border_color(theme::line_strong())
                        .hover(|s| s.bg(theme::raised()))
                })
                // the window root closes popups on any press; this trigger
                // owns its own, or the press would close the menu and the
                // click would immediately reopen it
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(on_menu)
                .child(icon(
                    "icons/icon-chevron-down.svg",
                    px(theme::icon_tiny()),
                    ink,
                )),
        )
        .into_any_element()
}

fn description_card(pull: &GitHubPull, description: SharedString) -> AnyElement {
    let body = if pull.body.trim().is_empty() {
        div()
            .p_4()
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted())
            .child("No description")
            .into_any_element()
    } else {
        div()
            .p_4()
            .text_size(px(theme::font_body()))
            .text_color(theme::text())
            .child(md::text_view_markdown(
                gpui::ElementId::Name("pull-description".into()),
                description,
            ))
            .into_any_element()
    };
    // the design's one card, at the kit's 44-high head
    shell::card()
        .debug_selector(|| "pull-description".into())
        .overflow_hidden()
        .child(shell::card_head("Description"))
        .child(body)
        .into_any_element()
}

/// The reviewers' card: who is still owed a review, and what the reviews said.
fn reviewer_card(pull: &GitHubPull) -> AnyElement {
    let mut body = div().px_4().py_2().flex().flex_col();
    if pull.requested_reviewers.is_empty() && pull.reviews.is_empty() {
        body = body.child(
            div()
                .py_2()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child("No reviewers yet"),
        );
    }
    if !pull.requested_reviewers.is_empty() {
        body = body.child(reviewer_group(
            "Required",
            pull.requested_reviewers.iter().map(|who| {
                (
                    who.as_str(),
                    "Awaiting review",
                    theme::text_muted(),
                    "icons/icon-clock.svg",
                )
            }),
        ));
    }
    if !pull.reviews.is_empty() {
        body = body.child(reviewer_group(
            "Reviews",
            pull.reviews.iter().map(|review| {
                let (label, color, path) = match review.state.as_str() {
                    "APPROVED" => ("Approved", theme::SUCCESS_BRIGHT, "icons/icon-check.svg"),
                    "CHANGES_REQUESTED" => {
                        ("Changes requested", theme::DANGER, "icons/icon-close.svg")
                    }
                    "DISMISSED" => ("Dismissed", theme::text_muted(), "icons/icon-clock.svg"),
                    _ => ("Commented", theme::text_muted(), "icons/icon-quote.svg"),
                };
                (review.author.as_str(), label, color, path)
            }),
        ));
    }
    // the design's one card, at the kit's 44-high head
    shell::card()
        .debug_selector(|| "pull-reviewers-card".into())
        .overflow_hidden()
        .child(
            shell::card_head("Reviewers").child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(format!("{} required", pull.requested_reviewers.len())),
            ),
        )
        .child(body)
        .into_any_element()
}

fn reviewer_group<'a>(
    label: &'a str,
    rows: impl Iterator<Item = (&'a str, &'a str, Rgba, &'a str)>,
) -> AnyElement {
    let mut group = div()
        .py_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .border_t_1()
        .border_color(theme::row_line())
        .child(
            div()
                .py(px(2.))
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(label.to_string()),
        );
    for (who, state, color, path) in rows {
        group = group.child(
            div()
                .h(px(44.))
                .flex()
                .items_center()
                .gap_2p5()
                .child(avatar(who, 24.))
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
                                .child(who.to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text_muted())
                                .child(state.to_string()),
                        ),
                )
                .child(icon(path, px(theme::icon_small()), color)),
        );
    }
    group.into_any_element()
}

fn check_summary(pull: &GitHubPull) -> Option<AnyElement> {
    if pull.checks.is_empty() {
        return None;
    }
    let failed = pull.count_checks(CheckState::Failed);
    let running = pull.count_checks(CheckState::Running);
    let (path, color, word) = if failed > 0 {
        (
            "icons/icon-close.svg",
            theme::DANGER,
            format!("{failed} check{} failing", plural(failed)),
        )
    } else if running > 0 {
        (
            RUNNING_GLYPH,
            theme::BEHIND,
            format!("{running} check{} running", plural(running)),
        )
    } else {
        (
            "icons/icon-check.svg",
            theme::SUCCESS_BRIGHT,
            "All checks passing".to_string(),
        )
    };
    Some(labelled(path, color, word))
}

fn state_pill(pull: Option<&GitHubPull>) -> AnyElement {
    let (label, color) = match pull {
        Some(p) if p.is_merged() => ("Merged", theme::PR),
        Some(p) if p.is_closed() => ("Closed", theme::text_muted()),
        Some(p) if p.is_draft => ("Draft", theme::text_muted()),
        _ => ("Open", theme::PR),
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
            if label == "Closed" {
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

pub(crate) fn source_tag(label: &'static str) -> AnyElement {
    div()
        .flex_shrink_0()
        .rounded(px(4.))
        .bg(theme::raised())
        .px_1p5()
        .py_0p5()
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_muted())
        .child(label)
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

fn check_row(ix: usize, check: &GitHubCheck) -> AnyElement {
    let glyph = match check.state {
        CheckState::Passed => icon(
            "icons/icon-check.svg",
            px(theme::icon_small()),
            theme::SUCCESS_BRIGHT,
        )
        .into_any_element(),
        CheckState::Failed => icon(
            "icons/icon-close.svg",
            px(theme::icon_small()),
            theme::DANGER,
        )
        .into_any_element(),
        CheckState::Running => status_spinner(
            SharedString::from(format!("pull-check-spinner-{ix}")),
            "icons/icon-spinner.svg",
            px(theme::icon_small()),
            theme::BEHIND,
        )
        .into_any_element(),
        CheckState::Skipped => icon(
            "icons/icon-clock.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        )
        .into_any_element(),
    };
    let url = check.url.clone();
    let selector = format!("pull-check-{ix}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .a11y_button(check.name.clone())
        .when(check.state == CheckState::Running, |d| {
            d.tooltip(crate::ui::tooltip_text(format!("Running {}", check.name)))
        })
        .min_h(px(38.))
        .px_4()
        .flex()
        .items_center()
        .gap_2p5()
        .text_size(px(theme::font_body()))
        .text_color(theme::text())
        .when(check.state == CheckState::Failed, |d| {
            d.bg(theme::DIFF_DEL_BG)
        })
        .when_some(url, |d, url| {
            d.cursor_pointer()
                .hover(|s| s.bg(theme::raised()))
                .on_click(move |_, _, _| {
                    let _ = warp_station_core::terminal::open_url(&url);
                })
        })
        .child(glyph)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(check.name.clone()),
        )
        .into_any_element()
}

pub(crate) fn comment_card(
    ix: usize,
    author: &str,
    verb: String,
    text: &str,
    focus: Option<gpui::FocusHandle>,
) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .gap_3()
        .child(avatar(author, 32.))
        .child(
            div().flex_1().min_w_0().child(
                // the design's one card: the author on the kit's 44-high head,
                // the comment's words in its body
                shell::card()
                    .overflow_hidden()
                    .child(
                        shell::card_head(author.to_string()).child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text_muted())
                                .child(verb),
                        ),
                    )
                    .child(warpui_kit_core::text_menu::attach(
                        gpui::ElementId::Name(format!("pull-comment-menu-{ix}").into()),
                        div().p_4().child(md::text_view_markdown(
                            gpui::ElementId::Name(format!("pull-comment-{ix}").into()),
                            SharedString::from(text.to_string()),
                        )),
                        focus,
                        Some("Ctrl C".into()),
                    )),
            ),
        )
        .into_any_element()
}

fn labelled(path: &'static str, color: Rgba, word: impl Into<SharedString>) -> AnyElement {
    let word = word.into();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .text_color(color)
        .child(state_glyph(
            "labelled",
            &word,
            path,
            color,
            px(theme::icon_tiny()),
        ))
        .child(word)
        .into_any_element()
}

/// A state glyph at the given size, with one rule: a *running* state turns,
/// it never shows a clock. `CheckState::Running` and a running policy were
/// drawn as `icons/icon-clock.svg` here while the per-check rows beside them
/// spun `icons/icon-spinner.svg` — one state, two glyphs, in the same card.
/// The clock also means queued/skipped elsewhere, so it can only carry one of
/// those. The spinner keeps the word the caller already prints and names
/// itself for assistive tech, the same way `azure_tab`'s `run_glyph_element`
/// does.
pub(crate) fn state_glyph(
    id: &str,
    name: &str,
    path: &'static str,
    color: Rgba,
    size: gpui::Pixels,
) -> AnyElement {
    if is_running_glyph(path) {
        return div()
            .id(SharedString::from(format!("{id}-{name}-status")))
            .debug_selector({
                let selector = format!("{id}-{name}-status");
                move || selector.clone()
            })
            .role(gpui::Role::Status)
            .aria_label(format!("Running {name}"))
            .tooltip(crate::ui::tooltip_text(format!("Running {name}")))
            .flex()
            .items_center()
            .child(status_spinner(
                SharedString::from(format!("{id}-{name}-spinner")),
                "icons/icon-spinner.svg",
                size,
                color,
            ))
            .into_any_element();
    }
    icon(path, size, color).into_any_element()
}

/// How a button's corners sit: on its own, or as the left half of a split
/// whose chevron carries the right half.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Whole,
    Left,
}

/// A neutral action at the control height: `panel` fill, `line-strong` edge.
pub(crate) fn plain_button(
    id: &'static str,
    label: &'static str,
    icon_path: &'static str,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    plain_button_in(id, label, icon_path, enabled, Shape::Whole, on_click)
}

pub(crate) fn plain_button_in(
    id: &'static str,
    label: &'static str,
    icon_path: &'static str,
    enabled: bool,
    shape: Shape,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut button = div()
        .id(id)
        .debug_selector(move || id.into())
        .a11y_button(label)
        .flex_shrink_0()
        .h(px(shell::CONTROL_HEIGHT))
        .px_3()
        .border_1()
        .border_color(theme::line_strong())
        .bg(theme::panel())
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text());
    button = match shape {
        Shape::Whole => button.rounded(px(6.)),
        // square on the right: the chevron beside it is the other half
        Shape::Left => button.rounded_l(px(6.)),
    };
    button
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(theme::raised()))
                .on_click(on_click)
        })
        .when(!enabled, |d| d.opacity(0.45))
        .child(icon(icon_path, px(theme::icon_small()), theme::text_dim()))
        .child(label)
        .into_any_element()
}

pub(crate) fn menu_shell(selector: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .w(px(240.))
        .p(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::line_strong())
        .bg(theme::popup())
        .shadow_lg()
        .occlude()
        .flex()
        .flex_col()
        .gap(px(2.))
}

pub(crate) fn menu_item(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    menu_item_keyed(id, icon_path, label, None, enabled, on_click)
}

/// [`menu_item`] with the shortcut the app answers for the row printed at its
/// right edge as a keycap. `keys` is what the window's handler and the
/// shortcut sheet say; a row with no binding passes `None` and prints none.
pub(crate) fn menu_item_keyed(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    keys: Option<&'static str>,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .a11y_button(label)
        .h(px(32.))
        .px_2()
        .rounded(px(6.))
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(theme::font_control()))
        .text_color(theme::text())
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(theme::HOVER))
                .on_click(on_click)
        })
        .when(!enabled, |d| d.opacity(0.45))
        .child(icon(icon_path, px(theme::icon_small()), theme::text_dim()))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .children(keys.map(|keys| {
            let selector = format!("menu-key-{keys}");
            div()
                .flex_shrink_0()
                .debug_selector(move || selector.clone())
                .child(warpui_kit_core::field::kbd(keys))
                .into_any_element()
        }))
        .into_any_element()
}

pub(crate) fn menu_divider() -> AnyElement {
    div()
        .my_1()
        .h(px(1.))
        .bg(theme::hairline())
        .into_any_element()
}

pub(crate) fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

pub(crate) fn short_sha(oid: &str) -> String {
    oid.chars().take(7).collect()
}

fn split_path(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name.to_string()),
        None => (String::new(), path.to_string()),
    }
}

fn selected_commit(open: &OpenPull, index: usize) -> Option<&GitHubCommit> {
    let pull = open.pull.as_ref()?;
    let index = index.min(pull.commits.len().saturating_sub(1));
    pull.commits.get(index)
}

/// Initials on a circle: gh hands out no picture the window could draw offline.
pub(crate) fn avatar(name: &str, size: f32) -> AnyElement {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded_full()
        .bg(theme::raised())
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(theme::font_micro()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_dim())
        .child(initials(name))
        .into_any_element()
}

/// The status strip's overlapping stack: each face carries a ring in the
/// strip's own surface so two avatars never blur into one.
fn ringed_avatar(name: &str, size: f32) -> AnyElement {
    div()
        .flex_shrink_0()
        .rounded_full()
        .border_2()
        .border_color(theme::surface())
        .child(avatar(name, size))
        .into_any_element()
}

pub(crate) fn initials(name: &str) -> String {
    name.split(['-', '_', ' '])
        .filter_map(|part| part.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}
