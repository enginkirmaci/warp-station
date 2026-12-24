//! The Repos section: the strip of repo tabs over the list and detail panes.
//! The list pane's head holds the totals, the list's actions, its scope, tags
//! and sort. A repo tab hides the list so the detail takes the full width.
//! Everything reads the store at render time, so filter, sort and status
//! changes land with the next frame.

use crate::store::{Pane, Store};
use crate::theme;
use crate::ui::A11y;
use crate::ui::detail::{DetailProps, DetailViews, HeadControls};
use crate::ui::dialogs::{AddRepoDialog, CloneDialog, Dialog};
use crate::ui::icon;
use crate::ui::overview::HeadTriggers;
use crate::ui::overview::RepoMenu;
use crate::ui::resize;
use crate::ui::status_progress_line;
use crate::ui::status_spinner;
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FocusHandle, FontWeight, MouseButton, Pixels, Point, ScrollHandle,
    SharedString, Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use std::cell::Cell;
use std::rc::Rc;
use warp_station_core::settings::{RepoListState, RepoSortMode};
use warpui_kit_core::{list_nav, motion, pane_nav, shell};

/// The pane head's running totals over the live (non-archived) list.
#[derive(Default)]
struct ListStats {
    total: usize,
    /// Repos with uncommitted work, an open issue, or commits to push.
    attention: usize,
    favorites: usize,
    changes: u32,
    issues: u32,
}

pub struct ReposPage {
    pub store: Entity<Store>,
    pub dialog: Option<Dialog>,
    /// The tabs' views.
    pub views: DetailViews,
    /// The Status card's inline tag editor: the flag is set by the Add tag
    /// link and the input is created on the next frame, where the window is
    /// in hand.
    tag_editing: bool,
    tag_draft: Option<Entity<InputState>>,
    /// The detail head's "⋯" menu while it is open.
    repo_menu: Option<RepoMenu>,
    /// The split button's launcher menu.
    launch_menu_open: bool,
    /// The list head's sort menu.
    sort_menu_open: bool,
    /// The list head's tag menu, and what it lists: the tags with a live repo.
    tag_menu_open: bool,
    tag_counts: Vec<(String, usize)>,
    /// The tag and sort buttons' bounds, captured at prepaint so each menu
    /// drops from the button that opened it.
    tag_trigger: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    sort_trigger: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    /// The detail head's trigger pair, shared with the views it draws.
    head_triggers: HeadTriggers,
    /// The Repositories tab's list toggle. `Auto` keeps the default (open,
    /// except a wide detail tab on a compact window closes it on its own);
    /// `Shown`/`Hidden` are the user's own choice and override that default.
    /// Seeded from the settings and written back on every toggle.
    home_list: RepoListState,
    /// Ctrl+\\ inside a repo tab: the list is back.
    list_in_tab: bool,
    /// Keeps the active tab in view when the strip overflows.
    strip_scroll: ScrollHandle,
    strip_active: Option<usize>,
    /// The store's list version the page last ran `ensure_row_selected` for.
    list_version: u64,
    /// The list's keyboard focus: the row keys move the selection only while
    /// this pane owns the keys.
    repo_focus: FocusHandle,
    /// Keeps the keyboard-selected row in view.
    repo_scroll: ScrollHandle,
    /// The panes on screen this frame, in left-to-right order: the page
    /// registers the list and each view registers its own lists during its
    /// render, so `←`/`→` can only land on a pane that is actually drawn.
    pane_nav: Rc<pane_nav::PaneNav>,
    /// The page's pointer card: a repo tab's Close/Close others/Close right,
    /// or a list row's repository verbs. One card at a time, over a scrim.
    page_menu: Option<PageMenu>,
    /// The pointer card's keyboard owner; focused while it is up so Escape
    /// takes it down.
    menu_focus: FocusHandle,
}

/// A page-level card opened by a right press, anchored where the pointer was.
#[derive(Clone)]
enum PageMenu {
    /// One opened repository's tab in the strip.
    RepoTab { folder: String, at: Point<Pixels> },
    /// One repository's row in the list.
    RepoRow {
        folder: String,
        at: Point<Pixels>,
        remove_armed: bool,
    },
}

/// Whether the card's tab or row is still on screen: a list that changed
/// under it takes the card down with it.
fn page_menu_still_there(store: &Store, menu: &PageMenu) -> bool {
    match menu {
        PageMenu::RepoTab { folder, .. } => store.repo_tabs.iter().any(|tab| &tab.folder == folder),
        PageMenu::RepoRow { folder, .. } => store
            .repos
            .iter()
            .any(|repo| repo.folder_path.to_string_lossy() == folder.as_str()),
    }
}

impl ReposPage {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pane_nav = Rc::new(pane_nav::PaneNav::new());
        let views = DetailViews::new(&store, pane_nav.clone(), window, cx);
        let list_version = store.read(cx).list_version;
        let repo_focus = cx.focus_handle();
        let menu_focus = cx.focus_handle();
        cx.observe(&store, |this, store, cx| {
            // only a list change needs the O(n) ensure pass; a toast or a
            // status probe must not rescan every repo's tabs and paths (C5)
            let version = store.read(cx).list_version;
            if this.list_version != version {
                this.list_version = version;
                store.update(cx, |s, cx| s.ensure_row_selected(cx));
            }
            // the menu belongs to the repo it opened on
            let selected = store.read(cx).selected_repo.clone();
            if this
                .repo_menu
                .as_ref()
                .is_some_and(|menu| Some(&menu.folder) != selected.as_ref())
            {
                this.close_repo_menu(cx);
            }
            // a card belongs to the tab or row that opened it; losing that
            // tab/row takes the card down with it
            if this
                .page_menu
                .as_ref()
                .is_some_and(|menu| !page_menu_still_there(store.read(cx), menu))
            {
                this.page_menu = None;
            }
            cx.notify();
        })
        .detach();
        store.update(cx, |s, cx| s.ensure_row_selected(cx));
        // the toggle's last choice outlives the window; a fresh settings file
        // reads as `Auto` and the repo-tab list as closed
        let (home_list, list_in_tab) = store
            .read(cx)
            .settings_with(|settings| (settings.repos.home_list, settings.repos.list_in_tab));
        Self {
            store,
            dialog: None,
            views,
            tag_editing: false,
            tag_draft: None,
            repo_menu: None,
            launch_menu_open: false,
            sort_menu_open: false,
            tag_menu_open: false,
            tag_counts: Vec::new(),
            tag_trigger: Rc::new(Cell::new(None)),
            sort_trigger: Rc::new(Cell::new(None)),
            head_triggers: HeadTriggers::default(),
            home_list,
            strip_scroll: ScrollHandle::new(),
            strip_active: None,
            list_in_tab,
            list_version,
            repo_focus,
            repo_scroll: ScrollHandle::new(),
            pane_nav,
            page_menu: None,
            menu_focus,
        }
    }
}

impl ReposPage {
    /// The list's row keys, dispatched only while the list owns the focus (or
    /// the window does and delegates here). Returns whether the key belonged
    /// to the list, so the caller stops it before it reaches the app.
    pub fn handle_repo_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.layer_open(cx) {
            return false;
        }
        if window
            .context_stack()
            .iter()
            .any(|context| context.contains("Input"))
        {
            return false;
        }
        // Pane moves belong to the focused list. The window also delegates
        // this handler while it owns the focus, and a `→` from there must not
        // send the keyboard into the detail.
        if self.repo_focus.is_focused(window)
            && let Some(dir) = pane_nav::direction(event)
        {
            return self.pane_nav.move_from(&self.repo_focus, dir, window, cx);
        }
        let modifiers = event.keystroke.modifiers;
        // Shift+letter opens a launcher and Alt+letter acts on the repository.
        // Both are modified chords, so they sit before the guard below that
        // hands every other modified key back to the app.
        if !event.is_held
            && modifiers.shift
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
        {
            return crate::ui::launchers::run_letter(event.keystroke.key.as_str(), &self.store, cx);
        }
        if !event.is_held
            && modifiers.alt
            && !modifiers.control
            && !modifiers.shift
            && !modifiers.platform
        {
            return self.run_alt_key(event.keystroke.key.as_str(), cx);
        }
        if modifiers.modified() {
            return false;
        }
        if let Some(key) = list_nav::list_key(event) {
            match key {
                list_nav::ListKey::Up
                | list_nav::ListKey::Down
                | list_nav::ListKey::Home
                | list_nav::ListKey::End
                | list_nav::ListKey::PageUp
                | list_nav::ListKey::PageDown => {
                    self.move_selection(key, cx);
                    return true;
                }
                list_nav::ListKey::Enter => {
                    let Some(folder) = self.store.read(cx).selected_repo.clone() else {
                        return false;
                    };
                    self.store
                        .update(cx, |store, cx| store.open_repo_tab(&folder, cx));
                    return true;
                }
                list_nav::ListKey::Left | list_nav::ListKey::Right | list_nav::ListKey::Menu => {
                    return false;
                }
            }
        }
        false
    }

    /// The `Alt`-chord repository verbs. `F` favorite, `A` archive/restore and
    /// `C` the Changes tab; an unknown chord stays unbound.
    fn run_alt_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(folder) = self.store.read(cx).selected_repo.clone() else {
            return false;
        };
        match key {
            "f" | "F" => {
                self.store
                    .update(cx, |store, cx| store.toggle_favorite(&folder, cx));
                true
            }
            "a" | "A" => {
                self.store
                    .update(cx, |store, cx| store.toggle_repo_archived(&folder, cx));
                true
            }
            "c" | "C" => {
                self.store.update(cx, |store, cx| {
                    store.open_detail_tab(crate::store::WorkspaceTab::Changes, cx);
                });
                true
            }
            _ => false,
        }
    }

    /// Steps the selection through the visible rows. The selection is this
    /// list's cursor: the detail pane previews the row under it, as it has
    /// since the split screen's ↑↓ keymap, and the child index the scroll
    /// handle needs counts the cloning rows before the projection.
    fn move_selection(&mut self, key: list_nav::ListKey, cx: &mut Context<Self>) {
        let (rows, current) = {
            let store = self.store.read(cx);
            let mut rows: Vec<(String, usize)> = Vec::new();
            for (pos, row) in store.projected.iter().enumerate() {
                let Some(ix) = row.repo_index() else {
                    continue;
                };
                let Some(repo) = store.repos.get(ix) else {
                    continue;
                };
                rows.push((
                    repo.folder_path.to_string_lossy().to_string(),
                    store.cloning.len() + pos,
                ));
            }
            let current = store
                .selected_repo
                .as_deref()
                .and_then(|folder| rows.iter().position(|(name, _)| name == folder));
            (rows, current)
        };
        let Some(next) = list_nav::step(current, rows.len(), key, list_nav::DEFAULT_PAGE) else {
            return;
        };
        let (folder, child) = rows[next].clone();
        self.repo_scroll.scroll_to_item(child);
        self.store
            .update(cx, |store, cx| store.select_repo(&folder, cx));
    }

    /// The head's "⋯" menu.
    pub fn toggle_repo_menu(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.repo_menu = match self.repo_menu {
            Some(_) => None,
            None => Some(RepoMenu {
                folder: folder.to_string(),
                remove_armed: false,
            }),
        };
        cx.notify();
    }

    pub fn toggle_launch_menu(&mut self, cx: &mut Context<Self>) {
        self.launch_menu_open = !self.launch_menu_open;
        cx.notify();
    }

    /// Ctrl+\\ and the title bar's toggle: the list follows the view it is on.
    pub fn toggle_list(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.store.read(cx).active_repo_tab.is_some() {
            self.list_in_tab = !self.list_in_tab;
            let open = self.list_in_tab;
            self.store.update(cx, |store, _| {
                store.update_settings(|settings| settings.repos.list_in_tab = open);
            });
        } else {
            // flip what is on screen, so the toggle can reopen the list the
            // compact default closed
            self.home_list = if self.list_visible(window, cx) {
                RepoListState::Hidden
            } else {
                RepoListState::Shown
            };
            let state = self.home_list;
            self.store.update(cx, |store, _| {
                store.update_settings(|settings| settings.repos.home_list = state);
            });
        }
        cx.notify();
    }

    /// Whether the list pane draws. A repo tab hides it unless asked back,
    /// and an asked-for list stays open at every width and on every detail
    /// tab: the toggle is the only way it opens there, so the compact window's
    /// default cannot take it away. On the Repositories tab the list is open
    /// unless the user closed it; a wide tab on a compact window closes it
    /// only while the choice is still the default. The title bar's toggle
    /// reads it to pick its glyph and its verb.
    pub fn list_visible(&self, window: &Window, cx: &App) -> bool {
        let store = self.store.read(cx);
        if store.active_repo_tab.is_some() {
            return self.list_in_tab;
        }
        match self.home_list {
            RepoListState::Shown => true,
            RepoListState::Hidden => false,
            RepoListState::Auto => {
                let wide_tab = matches!(
                    store.active_detail_tab(),
                    crate::store::WorkspaceTab::Changes | crate::store::WorkspaceTab::History
                );
                let compact =
                    window.viewport_size().width < px(shell::scaled(shell::COMPACT_WINDOW_WIDTH));
                !(wide_tab && compact)
            }
        }
    }

    pub fn close_repo_menu(&mut self, cx: &mut Context<Self>) {
        if self.repo_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Opens the page's pointer card at `at`, taking down any other page menu
    /// first: the strip and the list never stack two cards.
    fn open_page_menu(&mut self, menu: PageMenu, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popups(cx);
        self.page_menu = Some(menu);
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// A right press on a list row: the row becomes the selection and its card
    /// opens at the pointer.
    pub fn open_row_menu(
        &mut self,
        folder: &str,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_page_menu(
            PageMenu::RepoRow {
                folder: folder.to_string(),
                at,
                remove_armed: false,
            },
            window,
            cx,
        );
    }

    /// The first press on the row card's Remove; the second one removes.
    fn arm_repo_row_remove(&mut self, cx: &mut Context<Self>) {
        if let Some(PageMenu::RepoRow { remove_armed, .. }) = &mut self.page_menu {
            *remove_armed = true;
            cx.notify();
        }
    }

    fn close_page_menu(&mut self, cx: &mut Context<Self>) {
        if self.page_menu.take().is_some() {
            cx.notify();
        }
    }

    /// The first click on the menu's Remove row; the second one removes.
    pub fn arm_repo_remove(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.repo_menu {
            menu.remove_armed = true;
            cx.notify();
        }
    }

    fn toggle_sort_menu(&mut self, cx: &mut Context<Self>) {
        self.sort_menu_open = !self.sort_menu_open;
        self.tag_menu_open = false;
        cx.notify();
    }

    /// An outside press closes whichever of the page's menus is open.
    pub fn close_popups(&mut self, cx: &mut Context<Self>) {
        self.close_repo_menu(cx);
        self.views.close_menus(cx);
        if self.page_menu.is_some()
            || self.sort_menu_open
            || self.tag_menu_open
            || self.launch_menu_open
        {
            self.page_menu = None;
            self.sort_menu_open = false;
            self.tag_menu_open = false;
            self.launch_menu_open = false;
            cx.notify();
        }
        self.views
            .changes
            .update(cx, crate::ui::changes::ChangesView::dismiss_menus);
        self.views
            .worktrees
            .update(cx, |view, cx| view.dismiss_row_menu(cx));
        self.views
            .pipelines
            .update(cx, |view, cx| view.dismiss_row_menu(cx));
        self.views
            .changes
            .update(cx, |view, cx| view.close_stash_sheet(cx));
    }

    /// Whether something sits on top of the list right now, so the window's
    /// row keymap stays out of it.
    pub fn layer_open(&self, cx: &gpui::App) -> bool {
        self.dialog.is_some()
            || self.repo_menu.is_some()
            || self.page_menu.is_some()
            || self.sort_menu_open
            || self.tag_menu_open
            || self.launch_menu_open
            || self.views.worktrees.read(cx).menu_open()
            || self.views.pulls.read(cx).row_menu_open()
            || self.views.issues.read(cx).row_menu_open()
            || self.views.pipelines.read(cx).row_menu_open()
            || self.views.changes.read(cx).overlay_open()
    }

    /// The Add tag link asks for the inline editor; the input itself is
    /// created on the next frame, where the window is available.
    pub fn begin_tag_edit(&mut self, cx: &mut Context<Self>) {
        self.tag_editing = true;
        cx.notify();
    }

    pub fn cancel_tag_edit(&mut self, cx: &mut Context<Self>) {
        self.tag_editing = false;
        self.tag_draft = None;
        cx.notify();
    }

    /// Creates the tag input the frame the chip asked for it.
    fn ensure_tag_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tag_editing || self.tag_draft.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("tag name"));
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.subscribe(&input, |this: &mut ReposPage, _, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::PressEnter { .. }) {
                return;
            }
            let value = this
                .tag_draft
                .as_ref()
                .map(|input| input.read(cx).value().trim().to_string())
                .unwrap_or_default();
            let folder = this.store.read(cx).selected_repo.clone();
            if let (Some(folder), false) = (folder, value.is_empty()) {
                this.store
                    .update(cx, |s, cx| s.add_repo_tag(&folder, &value, cx));
            }
            this.tag_editing = false;
            this.tag_draft = None;
            cx.notify();
        })
        .detach();
        self.tag_draft = Some(input);
    }

    /// Escape closes the topmost page overlay. Returns whether one was
    /// actually open, so the window can fall through to its own layers.
    pub fn dismiss_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dialog.is_some() {
            self.dialog = None;
            cx.notify();
            return true;
        }
        if self.store.update(cx, |store, cx| {
            let open = store.confirm_abandon.is_some();
            store.cancel_abandon(cx);
            open
        }) {
            return true;
        }
        if self.store.update(cx, |store, cx| {
            let open = store.confirm_azure_abandon.is_some();
            store.cancel_abandon_azure(cx);
            open
        }) {
            return true;
        }
        // the Changes sheet sits above that tab's lists; Escape closes it
        // before the page's own menus get a chance to consume the key
        if self
            .views
            .changes
            .update(cx, |view, cx| view.dismiss_stash_overlay(cx))
        {
            return true;
        }
        // a worktree row's verb card sits under the sheet but above the page
        if self
            .views
            .worktrees
            .update(cx, |view, cx| view.dismiss_row_menu(cx))
        {
            return true;
        }
        // the inline editor closes on Escape before anything else
        if self.tag_editing || self.tag_draft.is_some() {
            self.tag_editing = false;
            self.tag_draft = None;
            cx.notify();
            return true;
        }
        if self.page_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.repo_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.sort_menu_open || self.tag_menu_open || self.launch_menu_open {
            self.sort_menu_open = false;
            self.tag_menu_open = false;
            self.launch_menu_open = false;
            cx.notify();
            return true;
        }
        // the Pull requests tab closes its own pull request when the workbench
        // is stacked; every other tab has only a menu or a filter to close
        let tab = self.store.read(cx).active_detail_tab();
        if self.views.dismiss_list(tab, cx) {
            return true;
        }
        self.views
            .changes
            .update(cx, crate::ui::changes::ChangesView::dismiss_escape)
    }

    /// Opens the selected repository's Stash sheet from the palette. The
    /// Changes tab is selected first so the sheet has its toolbar and body
    /// under it when the next frame draws.
    pub fn open_stash_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.select_detail_tab(crate::store::WorkspaceTab::Changes, cx);
        });
        self.views
            .changes
            .update(cx, |view, cx| view.open_stash_sheet(window, cx));
        cx.notify();
    }

    /// Leaves the Changes tab (or the repo): an open sheet must not reappear
    /// when the tab comes back.
    pub fn close_stash_sheet(&mut self, cx: &mut Context<Self>) {
        self.views
            .changes
            .update(cx, |view, cx| view.close_stash_sheet(cx));
    }

    /// Lands the native folder picker's answer on the Add-Repositories dialog.
    ///
    /// A picked folder is the whole answer: it fills the field and starts the
    /// scan without a second press. A scan already running keeps its word; the
    /// new folder's scan starts when that one settles.
    pub(crate) fn finish_folder_pick(
        &mut self,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut scan_now = false;
        if let Some(Dialog::AddRepo(dialog)) = &mut self.dialog {
            // an answer of any kind frees Browse: a cancelled or failed picker
            // must not leave the button waiting forever
            dialog.picking = false;
            if let Some(path) = path {
                dialog
                    .root
                    .update(cx, |field, cx| field.set_value(&path, window, cx));
                if dialog.scanning {
                    dialog.pending_scan = true;
                } else {
                    scan_now = true;
                }
            }
        }
        if scan_now {
            self.kick_deep_scan(cx);
        }
        cx.notify();
    }

    /// Sends the Add-Repositories dialog's deep scan.
    pub fn kick_deep_scan(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::AddRepo(dialog)) = &mut self.dialog else {
            return;
        };
        // Enter and the Rescan button both route here; a scan already in
        // flight must not be re-sent (two settles would flash two result sets)
        if dialog.scanning {
            return;
        }
        let root = dialog.root.read(cx).value().to_string();
        if root.trim().is_empty() {
            return;
        }
        let depth = dialog.depth;
        dialog.scanning = true;
        dialog.scanned = false;
        dialog.found.clear();
        let repos_settings = self
            .store
            .read(cx)
            .settings_with(|settings| settings.repos.clone());
        let _ = self
            .store
            .read(cx)
            .net
            .send_blocking(crate::net::NetCommand::DeepScan {
                root: root.trim().to_string(),
                depth,
                settings: repos_settings,
            });
        cx.notify();
    }

    /// Adds every checked entry from the Add-Repositories dialog.
    pub fn commit_add_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::AddRepo(dialog)) = &mut self.dialog else {
            return;
        };
        let selected: Vec<warp_station_core::scan::ScannedRepo> = dialog
            .found
            .iter()
            .filter(|(_, checked, tracked)| *checked && !*tracked)
            .map(|(repo, _, _)| repo.clone())
            .collect();
        if selected.is_empty() {
            self.dialog = None;
            cx.notify();
            return;
        }
        self.store
            .update(cx, |store, cx| store.register_repos(&selected, cx));
        self.dialog = None;
        cx.notify();
    }

    /// Sends the Clone dialog's clone (with inline validation).
    pub fn commit_clone(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Clone(dialog)) = &mut self.dialog else {
            return;
        };
        // Enter in the URL field lands here too; a clone already running must
        // not send a second one into the same folder
        if dialog.busy {
            return;
        }
        let mut validation_error: Option<String> = None;
        {
            let url = dialog.url.read(cx).value().to_string();
            let name = dialog.folder_name(cx);
            let destination = dialog.destination.read(cx).value().to_string();
            if url.trim().is_empty() || (!url.contains('/') && !url.contains(':')) {
                validation_error = Some("Enter a repository URL".into());
            } else if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains('/')
                || name.contains('\\')
            {
                validation_error = Some("Enter a usable repository name".into());
            } else if destination.trim().is_empty() || !std::path::Path::new(&destination).is_dir()
            {
                validation_error = Some("Destination folder does not exist".into());
            } else if std::path::Path::new(&destination).join(&name).exists() {
                validation_error = Some("Target folder already exists".into());
            }
        }
        if let Some(error) = validation_error {
            dialog.busy = false;
            dialog.error = Some(error);
            cx.notify();
            return;
        }
        let url = dialog.url.read(cx).value().to_string();
        let name = dialog.folder_name(cx);
        let destination = dialog.destination.read(cx).value().to_string();
        let cancel = warp_station_core::process::CancelFlag::new();
        dialog.busy = true;
        dialog.cancelling = false;
        dialog.cancel = Some(cancel.clone());
        dialog.error = None;
        self.store.update(cx, |s, cx| {
            s.begin_clone(name.clone());
            cx.notify();
        });
        let _ = self
            .store
            .read(cx)
            .net
            .send_blocking(crate::net::NetCommand::Clone {
                url: url.trim().to_string(),
                parent_dir: destination,
                name,
                cancel: Some(cancel),
            });
        cx.notify();
    }
}

impl Render for ReposPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        // The pane order is rebuilt every frame: a list that is not drawn this
        // time stops being a `←`/`→` stop.
        self.pane_nav.begin_frame();
        // drain dialog-bound results the moment we are about to draw
        let drained_deep_scan = self
            .store
            .update(cx, |store, _| store.deep_scan_result.take());
        let mut rescan = false;
        if let Some(found) = drained_deep_scan
            && let Some(Dialog::AddRepo(dialog)) = &mut self.dialog
        {
            dialog.scanning = false;
            dialog.scanned = true;
            dialog.found = found
                .into_iter()
                .map(|repo| {
                    let tracked = self
                        .store
                        .read(cx)
                        .repos
                        .iter()
                        .any(|r| r.folder_path == repo.folder_path);
                    (repo, !tracked, tracked)
                })
                .collect();
            // a folder picked mid-scan is the newer question: answer it now
            rescan = std::mem::take(&mut dialog.pending_scan);
        }
        if rescan {
            self.kick_deep_scan(cx);
        }
        let drained_clone = self.store.update(cx, |store, _| store.clone_result.take());
        if let Some((parent_dir, name, result)) = drained_clone {
            if result.success {
                self.store
                    .update(cx, |store, cx| store.adopt_clone(&parent_dir, &name, cx));
                self.dialog = None;
            } else if result.cancelled {
                // either footer Cancel (dialog open) or the X (closed): the
                // partial folder is already gone, so a retry starts clean
                self.dialog = None;
                self.store.update(cx, |store, cx| {
                    store.notify_info(format!("Clone of \"{name}\" cancelled"));
                    cx.notify();
                });
            } else if let Some(Dialog::Clone(dialog)) = &mut self.dialog {
                dialog.busy = false;
                dialog.cancelling = false;
                dialog.cancel = None;
                dialog.error = result.error.or_else(|| Some("clone failed".into()));
            }
        }
        self.ensure_tag_editor(window, cx);
        let list_width = self.store.read(cx).list_width();
        let list_visible = self.list_visible(window, cx);
        if list_visible {
            self.pane_nav.register(&self.repo_focus);
        }
        // the detail pane's width this frame: the workbench splits or stacks on
        // it, and no view can measure its own column
        let pane_width = f32::from(window.viewport_size().width)
            - warpui_kit_core::shell::RAIL_WIDTH
            - if list_visible { list_width } else { 0. };
        self.store.update(cx, |store, _| {
            store.pane_width = pane_width;
        });
        let strip = self.render_strip(list_visible, list_width, cx);
        let page = cx.entity();
        let list_rows = {
            let store = self.store.read(cx);
            crate::ui::repos_list::render(store, &self.store, &self.repo_scroll, &page)
        };
        let list = list_visible.then(|| {
            let head = self.render_list_head(window, cx);
            let sort_menu = self.render_sort_menu(cx);
            let tag_menu = self.render_tag_menu(cx);
            shell::list_pane(list_width)
                .relative()
                .debug_selector(|| "repos-list-pane".into())
                .child(head)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        // the rows' keys belong to this pane; the window only
                        // delegates here while it owns the focus itself
                        .track_focus(&self.repo_focus)
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            if this.handle_repo_key(event, window, cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                if !this.repo_focus.is_focused(window) {
                                    window.focus(&this.repo_focus, cx);
                                }
                            }),
                        )
                        .child(list_rows),
                )
                .child(resize::handle(Pane::PageList))
                // last, so each rides its pane-sized catcher over the rows it
                // hangs above
                .children(sort_menu)
                .children(tag_menu)
        });
        // the head's branch shelf draws the picker, the git verbs and the
        // branch row menu from the Changes view, whose state they use; build
        // them here, before the store read below, because the picker's popup
        // and the row menu need the view updated
        let head = self.views.changes.update(cx, |view, cx| HeadControls {
            branch_picker: view.branch_picker_element(window, cx),
            git_verbs: view.git_verbs_element(cx),
            branch_menu: view.render_branch_menu(cx),
        });
        let detail_body = {
            let store = self.store.read(cx);
            crate::ui::detail::render(
                store,
                &self.store,
                &page,
                &self.views,
                DetailProps {
                    tag_draft: self.tag_draft.as_ref(),
                    repo_menu: self.repo_menu.as_ref(),
                    launch_menu_open: self.launch_menu_open,
                    triggers: &self.head_triggers,
                    head,
                },
                window,
                cx,
            )
        };
        let mut stage = shell::stage().relative().child(strip).child(resize::row(
            &self.store,
            Pane::PageList,
            shell::panes().children(list).child(detail_body),
        ));
        // the page's pointer card: over the strip and the panes, under the
        // dialogs a blocking action opens
        if let Some(menu) = self.render_page_menu(cx) {
            stage = stage.child(menu);
        }
        // a dialog is a layer over the page
        if let Some(dialog) = &mut self.dialog {
            stage = stage.child(dialog.render(window, cx));
        }
        // Abandon's confirmation lives on the store, so the menu that asks for
        // it and the card that answers it never disagree
        if let Some((number, title)) = self.store.read(cx).confirm_abandon.clone() {
            stage = stage.child(crate::ui::dialogs::abandon_pull(
                &self.store,
                number,
                &title,
                cx,
            ));
        }
        if let Some((number, title)) = self.store.read(cx).confirm_azure_abandon.clone() {
            stage = stage.child(crate::ui::dialogs::abandon_azure_pull(
                &self.store,
                number,
                &title,
                cx,
            ));
        }
        stage
    }
}

impl ReposPage {
    /// The stage's top bar: the list column's own heading with Add repo and
    /// Clone over the list, then the strip of opened repositories directly
    /// above the repository view. A hidden list takes its heading with it.
    fn render_strip(
        &mut self,
        list_visible: bool,
        list_width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let store = self.store.read(cx);
        let active = store.active_repo_tab.clone();
        // the strip's children are the opened repo tabs only
        let active_ix = active
            .as_ref()
            .and_then(|folder| store.repo_tabs.iter().position(|tab| &tab.folder == folder));
        if std::mem::replace(&mut self.strip_active, active_ix) != active_ix {
            self.strip_scroll.scroll_to_item(active_ix.unwrap_or(0));
        }
        let mut strip = shell::tab_strip()
            .id("repo-tab-strip")
            .debug_selector(|| "repo-tab-strip".into())
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.strip_scroll);
        for (ix, tab) in store.repo_tabs.iter().enumerate() {
            let selected = active.as_deref() == Some(tab.folder.as_str());
            let repo = store
                .repos
                .iter()
                .find(|repo| repo.folder_path.to_string_lossy() == tab.folder.as_str());
            let name = repo.map_or_else(|| tab.folder.clone(), |repo| repo.name.clone());
            let changes = repo.map_or(0, |repo| repo.git_modified_count);
            let job = store.git_jobs.get(&tab.folder).copied();
            let show_target = self.store.clone();
            let close_target = self.store.clone();
            let middle_target = self.store.clone();
            let menu_folder = tab.folder.clone();
            let show_folder = tab.folder.clone();
            let close_folder = tab.folder.clone();
            let middle_folder = tab.folder.clone();
            let group = SharedString::from(format!("strip-tab-{ix}"));
            strip = strip.child(motion::enter(
                SharedString::from(format!("repo-tab-enter-{}", tab.folder)),
                shell::strip_tab(
                    SharedString::from(format!("repo-tab-{ix}-id")),
                    name.clone(),
                    selected,
                    theme::panel(),
                )
                .debug_selector(move || format!("repo-strip-tab-{ix}"))
                .group(group.clone())
                .on_click(move |_, _, cx| {
                    show_target.update(cx, |s, cx| s.show_repo_tab(Some(show_folder.clone()), cx));
                })
                .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                    cx.stop_propagation();
                    middle_target.update(cx, |s, cx| s.close_repo_tab(&middle_folder, cx));
                })
                // a right press opens the tab's card; it never activates the
                // tab (that is the left click's job)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener({
                        let folder = menu_folder.clone();
                        move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_page_menu(
                                PageMenu::RepoTab {
                                    folder: folder.clone(),
                                    at: event.position,
                                },
                                window,
                                cx,
                            );
                        }
                    }),
                )
                .when_some(job, |tab, job| {
                    let selector = format!("repo-strip-job-{ix}");
                    tab.debug_selector(move || selector.clone())
                        .tooltip(crate::ui::tooltip_text(crate::net::git_working_word(job)))
                        .child(status_spinner(
                            SharedString::from(format!("repo-strip-spinner-{ix}")),
                            "icons/icon-spinner.svg",
                            px(theme::icon_tiny()),
                            theme::text_dim(),
                        ))
                })
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name.clone()),
                )
                .when(changes > 0, |tab| {
                    tab.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::CHANGES)
                            .child(icon(
                                "icons/icon-file-diff.svg",
                                px(theme::icon_tiny()),
                                theme::CHANGES,
                            ))
                            .child(format!("{changes}")),
                    )
                })
                .child(
                    div()
                        .id(SharedString::from(format!("repo-tab-close-{ix}")))
                        .debug_selector(move || format!("repo-strip-close-{ix}"))
                        .a11y_button(format!("Close {name}"))
                        .cursor_pointer()
                        .flex_shrink_0()
                        .ml_auto()
                        .size(px(22.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!selected, |x| {
                            x.invisible().group_hover(group, |s| s.visible())
                        })
                        .hover(|s| s.bg(theme::raised()))
                        // the close button is not the tab: a right press on it
                        // opens no card
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            close_target.update(cx, |s, cx| s.close_repo_tab(&close_folder, cx));
                        })
                        .child(icon(
                            "icons/icon-close.svg",
                            px(theme::icon_tiny()),
                            theme::text_muted(),
                        )),
                ),
            ));
        }
        let mut bar = div().flex().flex_row().flex_none().items_center();
        if list_visible {
            let home_target = self.store.clone();
            let heading = div()
                .id("repo-tab-home")
                .debug_selector(|| "repo-tab-home".into())
                .a11y_button("All repositories")
                .tooltip(crate::ui::tooltip_text("All repositories"))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .h(px(30.))
                .px(px(4.))
                .rounded(px(6.))
                .hover(|d| d.bg(theme::panel()))
                .on_click(move |_, _, cx| {
                    home_target.update(cx, |s, cx| s.show_repo_tab(None, cx));
                })
                .child(icon(
                    "icons/icon-folder.svg",
                    px(theme::icon_medium()),
                    theme::text_dim(),
                ))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(theme::font_list_title()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child("Repositories"),
                );
            let add = icon_action(
                "add-repo-button",
                "Add repo",
                "Add repo",
                "icons/icon-plus.svg",
                "icons/icon-plus.svg",
                false,
                cx.listener(|this, _, window, cx| {
                    let depth = this
                        .store
                        .read(cx)
                        .settings_with(|settings| settings.repos.max_scan_depth);
                    this.dialog = Some(Dialog::AddRepo(AddRepoDialog::new(window, depth, cx)));
                    cx.notify();
                }),
            );
            let cloning = !self.store.read(cx).cloning.is_empty();
            let clone = icon_action(
                "clone-button",
                "Clone",
                "Cloning",
                "icons/icon-cloud-download.svg",
                "icons/icon-cloud-download.svg",
                cloning,
                cx.listener(|this, _, window, cx| {
                    let store = this.store.clone();
                    this.dialog = Some(Dialog::Clone(CloneDialog::new(&store, window, cx)));
                    cx.notify();
                }),
            );
            let lead_height =
                warpui_kit_core::shell::scaled(warpui_kit_core::shell::TAB_STRIP_HEIGHT);
            bar = bar.child(
                div()
                    .debug_selector(|| "repo-tab-lead".into())
                    .w(px(list_width))
                    .flex_none()
                    .min_w_0()
                    .h(px(lead_height))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .bg(theme::surface())
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(heading)
                    .child(div().flex_1().min_w_0())
                    .child(add)
                    .child(clone),
            );
        }
        bar.child(strip).into_any_element()
    }

    /// The page's pointer card over a scrim: a press anywhere else or Escape
    /// takes it down; a row runs its action and closes it.
    fn render_page_menu(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.page_menu.clone()?;
        let at = match &menu {
            PageMenu::RepoTab { at, .. } | PageMenu::RepoRow { at, .. } => *at,
        };
        let card = match menu {
            PageMenu::RepoTab { folder, .. } => self.render_tab_menu(&folder, cx)?,
            PageMenu::RepoRow {
                folder,
                remove_armed,
                ..
            } => self.render_repo_row_menu(&folder, remove_armed, cx)?,
        };
        let close = {
            let this = cx.entity();
            move |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |page, cx| page.close_page_menu(cx));
            }
        };
        let catcher = div()
            .id("repo-page-menu-catcher")
            .debug_selector(|| "repo-page-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_page_menu(cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, close.clone())
            .on_mouse_down(MouseButton::Right, close)
            .child(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(at)
                    .offset(gpui::point(px(6.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        // deferred, after the strip and the panes it hangs over
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }

    /// One opened tab's card: Close (Ctrl W), Close other tabs and Close tabs
    /// to the right. Closing runs the store, so the strip, the active tab and
    /// the persisted arrangement all follow the ordinary close.
    fn render_tab_menu(
        &mut self,
        folder: &str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (ix, count) = {
            let store = self.store.read(cx);
            let Some(ix) = store.repo_tabs.iter().position(|tab| tab.folder == folder) else {
                self.page_menu = None;
                return None;
            };
            (ix, store.repo_tabs.len())
        };
        let mut card = crate::ui::pull_request::menu_shell("repo-tab-menu");

        let close_folder = folder.to_string();
        let close_store = self.store.clone();
        let close_page = cx.entity();
        card = card.child(crate::ui::pull_request::menu_item_keyed(
            "repo-tab-menu-close",
            "icons/icon-close.svg",
            "Close",
            Some("Ctrl W"),
            true,
            move |_, _, cx| {
                close_store.update(cx, |store, cx| store.close_repo_tab(&close_folder, cx));
                close_page.update(cx, |page, cx| page.close_page_menu(cx));
            },
        ));

        // every tab but this one: the card's own tab stays, so it takes the
        // strip's one remaining place
        let keep_folder = folder.to_string();
        let others_store = self.store.clone();
        let others_page = cx.entity();
        card = card.child(crate::ui::pull_request::menu_item_keyed(
            "repo-tab-menu-close-others",
            "icons/icon-tab.svg",
            "Close other tabs",
            None,
            count > 1,
            move |_, _, cx| {
                let others: Vec<String> = {
                    let store = others_store.read(cx);
                    store
                        .repo_tabs
                        .iter()
                        .filter(|tab| tab.folder != keep_folder)
                        .map(|tab| tab.folder.clone())
                        .collect()
                };
                others_store.update(cx, |store, cx| {
                    for folder in others {
                        store.close_repo_tab(&folder, cx);
                    }
                });
                others_page.update(cx, |page, cx| page.close_page_menu(cx));
            },
        ));

        // highest index first, so each close leaves the remaining indices
        // valid
        let right_folder = folder.to_string();
        let right_store = self.store.clone();
        let right_page = cx.entity();
        card = card.child(crate::ui::pull_request::menu_item_keyed(
            "repo-tab-menu-close-right",
            "icons/icon-chevron-right.svg",
            "Close tabs to the right",
            None,
            count > ix + 1,
            move |_, _, cx| {
                let folders: Vec<String> = {
                    let store = right_store.read(cx);
                    match store
                        .repo_tabs
                        .iter()
                        .position(|tab| tab.folder == right_folder)
                    {
                        Some(ix) => store
                            .repo_tabs
                            .iter()
                            .skip(ix + 1)
                            .rev()
                            .map(|tab| tab.folder.clone())
                            .collect(),
                        None => Vec::new(),
                    }
                };
                right_store.update(cx, |store, cx| {
                    for folder in folders {
                        store.close_repo_tab(&folder, cx);
                    }
                });
                right_page.update(cx, |page, cx| page.close_page_menu(cx));
            },
        ));
        Some(card.into_any_element())
    }

    /// One list row's card: the row's verbs, mirroring the header's menu for
    /// that repository. The row is selected before the card opens, so the
    /// header's "selected repository" rule holds here too.
    fn render_repo_row_menu(
        &mut self,
        folder: &str,
        remove_armed: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (favorite, archived, github_url, azure_url) = {
            let store = self.store.read(cx);
            let Some(repo) = store
                .repos
                .iter()
                .find(|repo| repo.folder_path.to_string_lossy() == folder)
            else {
                self.page_menu = None;
                return None;
            };
            let (enable_github, enable_azure) = store.settings_with(|settings| {
                (
                    settings.repos.enable_github,
                    settings.repos.enable_azure_devops,
                )
            });
            (
                repo.is_favorite(),
                repo.is_archived(),
                enable_github
                    .then(|| crate::ui::overview::repo_web_url(store, repo))
                    .flatten(),
                enable_azure
                    .then(|| crate::ui::overview::repo_azure_url(store, repo))
                    .flatten(),
            )
        };
        let mut card = crate::ui::pull_request::menu_shell("repo-row-menu");
        for verb in [
            crate::ui::overview::RepoVerb::OpenInTab,
            crate::ui::overview::RepoVerb::OpenChanges,
            crate::ui::overview::RepoVerb::Favorite(favorite),
            crate::ui::overview::RepoVerb::Archive(archived),
        ] {
            let page = cx.entity();
            card = card.child(crate::ui::overview::verb_row(
                verb,
                &self.store,
                &page,
                folder,
                ReposPage::close_page_menu,
            ));
        }
        card = card.child(crate::ui::pull_request::menu_divider());
        let page = cx.entity();
        card = card.child(crate::ui::overview::verb_row(
            crate::ui::overview::RepoVerb::CopyFolderPath,
            &self.store,
            &page,
            folder,
            ReposPage::close_page_menu,
        ));
        if github_url.is_some() {
            let page = cx.entity();
            card = card.child(crate::ui::overview::verb_row(
                crate::ui::overview::RepoVerb::OpenGitHub,
                &self.store,
                &page,
                folder,
                ReposPage::close_page_menu,
            ));
        }
        if azure_url.is_some() {
            let page = cx.entity();
            card = card.child(crate::ui::overview::verb_row(
                crate::ui::overview::RepoVerb::OpenAzure,
                &self.store,
                &page,
                folder,
                ReposPage::close_page_menu,
            ));
        }
        card = card.child(crate::ui::pull_request::menu_divider());
        let arm_page = cx.entity();
        let close_page = cx.entity();
        card = card.child(crate::ui::overview::remove_row_with(
            remove_armed,
            &self.store,
            move |cx| arm_page.update(cx, |page, cx| page.arm_repo_row_remove(cx)),
            move |cx| close_page.update(cx, |page, cx| page.close_page_menu(cx)),
        ));
        Some(card.into_any_element())
    }

    /// The list pane's head: totals and the list's actions, the scope, then
    /// tags and sort. The tab strip already names the list, so it has no title.
    fn render_list_head(&mut self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        // The list owns the row keys only while its handle holds the focus;
        // the head says so with the label's ink and its bottom rule.
        let focused = self.repo_focus.is_focused(window);
        let (tags, active_tags, scanning) = {
            let store = self.store.read(cx);
            (store.all_tags(), store.tag_filters.clone(), store.scanning)
        };

        let (archived_count, show_archived) = {
            let store = self.store.read(cx);
            (
                store.repos.iter().filter(|r| r.is_archived()).count(),
                store.show_archived,
            )
        };

        let stats = {
            let store = self.store.read(cx);
            // totals describe the live list: archived repos leave every sum
            let mut stats = ListStats::default();
            for repo in store.repos.iter().filter(|r| !r.is_archived()) {
                stats.total += 1;
                stats.changes += repo.git_modified_count;
                stats.issues += repo.github_issue_count;
                if repo.is_favorite() {
                    stats.favorites += 1;
                }
                if crate::store::projection::needs_attention(repo) {
                    stats.attention += 1;
                }
            }
            stats
        };
        let attention_only = self.store.read(cx).attention_only;
        let filters_active =
            !active_tags.is_empty() || self.store.read(cx).group_filter.is_some() || attention_only;

        // Tag filters read as chips: raised when active, quiet otherwise (OR
        // semantics across the checked set); each carries its live count. User
        // tags only: the derived flags have their own scope segments, and a
        // zero-count chip is noise.
        let tag_counts: Vec<(String, usize)> = {
            let store = self.store.read(cx);
            tags.iter()
                .filter(|tag| {
                    !tag.eq_ignore_ascii_case(warp_station_core::repo_store::FAVORITES_TAG)
                        && !tag.eq_ignore_ascii_case(warp_station_core::repo_store::ARCHIVED_TAG)
                })
                .map(|tag| {
                    let count = store
                        .repos
                        .iter()
                        .filter(|repo| !repo.is_archived())
                        .filter(|repo| repo.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
                        .count();
                    (tag.clone(), count)
                })
                .filter(|(_, count)| *count > 0)
                .collect()
        };
        let tag_label = match active_tags.as_slice() {
            [] => "Any".to_string(),
            [tag] => tag.clone(),
            tags => format!("{} tags", tags.len()),
        };
        let capture = self.tag_trigger.clone();
        let tag_button = div()
            .flex_shrink_0()
            // the trigger's own bounds, so the menu drops from this button
            .on_prepaint(move |bounds, _, _| capture.set(Some(bounds)))
            .child(
                div()
                    .id("tag-button")
                    .debug_selector(|| "tag-button".into())
                    .a11y_button(format!("Tag: {tag_label}"))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(30.))
                    .px_2p5()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .hover(|s| s.bg(theme::raised()))
                    // as the Sort button: a press toggles instead of close-then-reopen
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tag_menu_open = !this.tag_menu_open;
                        this.sort_menu_open = false;
                        cx.notify();
                    }))
                    .child("Tag:")
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(tag_label),
                    )
                    .child(icon(
                        "icons/icon-chevron-down.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    )),
            );
        self.tag_counts = tag_counts;

        let store_refresh = self.store.clone();
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(icon_action(
                "refresh-button",
                if scanning { "Refreshing" } else { "Refresh" },
                "Refreshing",
                "icons/icon-refresh.svg",
                // the titlebar's Refreshing chip turns the same plain arc: the
                // refresh glyph's arrowheads belong to the idle button only
                "icons/icon-spinner.svg",
                scanning,
                move |_, _, cx| {
                    store_refresh.update(cx, |s, cx| {
                        s.refresh(cx);
                        s.refresh_panel(cx);
                    });
                },
            ));

        // The summary line: what needs a hand first, then the two totals that
        // make a repo look busy. The phrase stays at zero so the line always
        // answers the same question; only its weight goes quiet.
        let attention_label = div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if stats.attention > 0 {
                theme::CHANGES
            } else {
                theme::text_dim()
            })
            .child(format!(
                "{} of {} need attention",
                stats.attention, stats.total
            ));
        let summary = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(theme::font_sub()))
            .text_color(if focused {
                theme::text()
            } else {
                theme::text_dim()
            })
            .child(attention_label)
            .child(format!(
                "· {} changes · {} issues",
                stats.changes, stats.issues
            ));

        // Scope segmented control: one row of filters, counts included.
        let scope = segment_row()
            .child(segment(
                "scope-all",
                "All",
                Some(stats.total),
                !attention_only && active_tags.is_empty() && !show_archived,
                cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.clear_filters(cx);
                        if s.show_archived {
                            s.toggle_show_archived(cx);
                        }
                    });
                }),
            ))
            .child(segment(
                "scope-attention",
                "Needs attention",
                Some(stats.attention),
                attention_only,
                cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.set_attention_only(true, cx);
                        if s.tag_filters.iter().any(|t| {
                            t.eq_ignore_ascii_case(warp_station_core::repo_store::FAVORITES_TAG)
                        }) {
                            s.toggle_tag_filter(warp_station_core::repo_store::FAVORITES_TAG, cx);
                        }
                        if s.show_archived {
                            s.toggle_show_archived(cx);
                        }
                    });
                }),
            ))
            .child(segment(
                "scope-favorites",
                "Favorites",
                Some(stats.favorites),
                active_tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(warp_station_core::repo_store::FAVORITES_TAG)),
                cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.toggle_tag_filter(warp_station_core::repo_store::FAVORITES_TAG, cx);
                        // the segments are single-select: switching Favorites
                        // on turns the attention scope off
                        if s.tag_filters.iter().any(|t| {
                            t.eq_ignore_ascii_case(warp_station_core::repo_store::FAVORITES_TAG)
                        }) {
                            s.set_attention_only(false, cx);
                        }
                        if s.show_archived {
                            s.toggle_show_archived(cx);
                        }
                    });
                }),
            ))
            .child(segment(
                "archive-chip",
                "Archive",
                Some(archived_count),
                show_archived,
                cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        // one segment at a time: entering the Archive view
                        // drops the other segment filters
                        if !s.show_archived {
                            s.set_attention_only(false, cx);
                            if s.tag_filters.iter().any(|t| {
                                t.eq_ignore_ascii_case(warp_station_core::repo_store::FAVORITES_TAG)
                            }) {
                                s.toggle_tag_filter(
                                    warp_station_core::repo_store::FAVORITES_TAG,
                                    cx,
                                );
                            }
                        }
                        s.toggle_show_archived(cx);
                    });
                }),
            ));

        let sort_mode = self.store.read(cx).sort_mode;
        let capture = self.sort_trigger.clone();
        let sort_button = div()
            .flex_shrink_0()
            // the trigger's own bounds, so the menu drops from this button
            .on_prepaint(move |bounds, _, _| capture.set(Some(bounds)))
            .child(
                div()
                    .id("sort-button")
                    .debug_selector(|| "sort-button".into())
                    .a11y_button(format!("Sort: {}", sort_label(sort_mode)))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(30.))
                    .px_2p5()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .hover(|s| s.bg(theme::raised()))
                    // keep the window's outside-click dismissal from seeing this
                    // press: it must toggle, not close-then-reopen
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sort_menu(cx)))
                    .child("Sort:")
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(sort_label(sort_mode)),
                    )
                    .child(icon(
                        "icons/icon-chevron-down.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    )),
            );

        let store_clear = self.store.clone();
        let tools = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .min_h(px(26.))
            .child(tag_button)
            .child(div().flex_1())
            .when(filters_active, |row| {
                row.child(
                    div()
                        .id("clear-button")
                        .debug_selector(|| "clear-button".into())
                        .a11y_button("Clear filters")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .text_size(px(theme::font_meta()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::accent_ink())
                        .hover(|s| s.text_color(theme::accent_hover()))
                        .on_click(move |_, _, cx| {
                            store_clear.update(cx, |s, cx| s.clear_filters(cx));
                        })
                        .child("Clear filters"),
                )
            })
            .child(sort_button);

        div()
            .relative()
            .debug_selector(move || {
                if focused {
                    "repos-head-focused".to_string()
                } else {
                    "repos-head-idle".to_string()
                }
            })
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2p5()
            // the right gutter matches the lead bar above, so the Refresh
            // action lines up under the lead's buttons
            .pl_4()
            .pr_2()
            .pt_3p5()
            .pb_2()
            .border_b_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::hairline()
            })
            .when(scanning, |head| {
                head.child(status_progress_line("list-progress", theme::accent()))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .min_h(px(30.))
                    .child(summary)
                    .child(actions),
            )
            .child(scope)
            .child(tools)
            .into_any_element()
    }

    /// The list head's sort menu, hanging under its button at the list's top
    /// right. Picking the active mode flips its direction.
    /// Any, then every tag with a live repo. A pick stays open: tags add up.
    fn render_tag_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.tag_menu_open {
            return None;
        }
        let active = self.store.read(cx).tag_filters.clone();
        let row = |id: SharedString, label: String, on: bool| {
            let selector = id.clone();
            div()
                .id(id)
                .debug_selector(move || selector.to_string())
                .a11y_toggle(label.clone(), on)
                .cursor_pointer()
                .flex_shrink_0()
                .rounded(px(6.))
                .h(px(32.))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(theme::font_control()))
                .text_color(theme::text())
                .hover(|d| d.bg(theme::HOVER))
                .child(div().flex_1().min_w_0().child(label))
                .when(on, |d| {
                    d.child(icon(
                        "icons/icon-check.svg",
                        px(theme::icon_small()),
                        theme::accent_ink(),
                    ))
                })
        };
        let mut menu = div()
            .id("tag-menu")
            .debug_selector(|| "tag-menu".into())
            .w(px(220.))
            .max_h(px(320.))
            .overflow_y_scroll()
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
        // A store with no tags has nothing to pick: a lone "Any" row would be
        // a menu that only says "no". `Any` stays only when a filter is still
        // on, because then it is the way to let go of it.
        if self.tag_counts.is_empty() && active.is_empty() {
            return Some(crate::ui::pull_request::menu_layer(
                "tag-menu-catcher",
                menu.child(no_tags_row()),
                &self.tag_trigger,
                {
                    let page = cx.entity();
                    move |_, _, cx| page.update(cx, |this, cx| this.close_popups(cx))
                },
            ));
        }
        menu = menu.child(
            row("tag-any".into(), "Any".to_string(), active.is_empty()).on_click(cx.listener(
                |this, _, _, cx| {
                    this.store.update(cx, |s, cx| s.clear_tag_filters(cx));
                    this.tag_menu_open = false;
                    cx.notify();
                },
            )),
        );
        for (tag, count) in &self.tag_counts {
            let on = active.iter().any(|t| t.eq_ignore_ascii_case(tag));
            let target = tag.clone();
            menu = menu.child(
                row(
                    SharedString::from(format!("tag-pick-{tag}")),
                    format!("{tag}  {count}"),
                    on,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store
                        .update(cx, |s, cx| s.toggle_tag_filter(&target, cx));
                })),
            );
        }
        let page = cx.entity();
        Some(crate::ui::pull_request::menu_layer(
            "tag-menu-catcher",
            menu,
            &self.tag_trigger,
            move |_, _, cx| page.update(cx, |this, cx| this.close_popups(cx)),
        ))
    }

    fn render_sort_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.sort_menu_open {
            return None;
        }
        let (current, ascending, github) = {
            let store = self.store.read(cx);
            (
                store.sort_mode,
                store.sort_ascending,
                store.settings_with(|settings| settings.repos.enable_github),
            )
        };
        let mut menu = div()
            .id("sort-menu")
            .debug_selector(|| "sort-menu".into())
            .w(px(200.))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::popup())
            .shadow_lg()
            // presses inside must not reach the rows under it, or the
            // window's outside-click dismissal before the row's click lands
            .occlude()
            .flex()
            .flex_col()
            .gap(px(2.));
        let mut rule_drawn = false;
        for (mode, label, group) in SORT_MODES {
            if mode == RepoSortMode::GitHub && !github {
                continue;
            }
            if group == SortGroup::App && !rule_drawn {
                rule_drawn = true;
                menu = menu.child(div().h(px(1.)).mx(px(4.)).my(px(2.)).bg(theme::hairline()));
            }
            let active = mode == current;
            let selector = format!("sort-mode-{label}");
            menu = menu.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_toggle(label, active)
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
                        this.store.update(cx, |s, cx| {
                            let ascending = if s.sort_mode == mode {
                                !s.sort_ascending
                            } else {
                                mode.default_ascending()
                            };
                            s.set_sort_direction(mode, ascending, cx);
                        });
                        this.sort_menu_open = false;
                        cx.notify();
                    }))
                    .child(label)
                    .when(active, |row| row.child(sort_arrow(ascending))),
            );
        }
        let page = cx.entity();
        Some(crate::ui::pull_request::menu_layer(
            "sort-menu-catcher",
            menu,
            &self.sort_trigger,
            move |_, _, cx| page.update(cx, |this, cx| this.close_popups(cx)),
        ))
    }
}

/// The sort menu's modes, in the two groups the menu draws. The first three
/// are the design's list; the second three rank by data the design's list does
/// not show (the change count, the GitHub column, the branch), so they are the
/// app's own and sit under a rule rather than in the design's run. A separator
/// keeps the design's three readable as that group without hiding the rest.
const SORT_MODES: [(RepoSortMode, &str, SortGroup); 6] = [
    (
        RepoSortMode::LastActivity,
        "Last activity",
        SortGroup::Design,
    ),
    (RepoSortMode::Name, "Name", SortGroup::Design),
    (
        RepoSortMode::Attention,
        "Attention first",
        SortGroup::Design,
    ),
    (RepoSortMode::Changes, "Changes", SortGroup::App),
    (RepoSortMode::GitHub, "GitHub", SortGroup::App),
    (RepoSortMode::Branch, "Branch", SortGroup::App),
];

/// Which run of the menu a mode belongs to; the first `App` row opens a rule.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortGroup {
    Design,
    App,
}

fn sort_label(mode: RepoSortMode) -> &'static str {
    SORT_MODES
        .iter()
        .find(|(candidate, _, _)| *candidate == mode)
        .map_or("Name", |(_, label, _)| label)
}

fn sort_arrow(ascending: bool) -> &'static str {
    if ascending { "↑" } else { "↓" }
}

/// A list action: a quiet square with its name in the accessibility tree. Busy,
/// its icon turns and its word joins it.
fn icon_action(
    id: &'static str,
    label: &'static str,
    busy_label: &'static str,
    icon_path: &'static str,
    busy_icon: &'static str,
    busy: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .id(id)
        .a11y_button(if busy { busy_label } else { label })
        .tooltip(crate::ui::tooltip_text(if busy {
            busy_label
        } else {
            label
        }))
        .debug_selector(move || id.into())
        .cursor_pointer()
        .flex_shrink_0()
        .when(!busy, |d| d.size(px(30.)))
        .when(busy, |d| d.h(px(30.)).w_auto().px_2())
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .hover(|d| d.bg(theme::raised()))
        .on_click(on_click)
        .child(if busy {
            div()
                .debug_selector(move || format!("{id}-busy"))
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(status_spinner(
                    SharedString::from(format!("{id}-spin")),
                    busy_icon,
                    px(theme::icon_medium()),
                    theme::BEHIND,
                ))
                .child(busy_label)
                .into_any_element()
        } else {
            icon(icon_path, px(theme::icon_medium()), theme::text_dim()).into_any_element()
        })
        .into_any_element()
}

/// The tag menu's body when the store carries no user tags: a menu that
/// explains the empty state instead of offering a single inert "Any" row.
fn no_tags_row() -> gpui::Div {
    div()
        .debug_selector(|| "tag-empty".into())
        .w_full()
        .px_2()
        .py_1p5()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(theme::font_control()))
                .text_color(theme::text_dim())
                .child("No tags yet"),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child("A repository's tags show up here."),
        )
}

/// The segmented control's trough.
pub(crate) fn segment_row() -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_0p5()
        .h(px(36.))
        .p(px(3.))
        .rounded(px(8.))
        .bg(theme::seg_bg())
}

/// One segment: label, count when it has one, and the raised fill when it is
/// the active choice.
pub(crate) fn segment(
    id: &'static str,
    label: &'static str,
    count: Option<usize>,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .id(id)
        .a11y_toggle(
            match count {
                Some(count) => format!("{label} ({count})"),
                None => label.to_string(),
            },
            active,
        )
        .debug_selector(move || id.into())
        .cursor_pointer()
        .rounded(px(6.))
        .h(px(30.))
        .px(px(7.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.))
        .text_size(px(theme::font_row_meta()))
        .font_weight(FontWeight::MEDIUM)
        .when(active, |d| {
            d.bg(theme::seg_active())
                .text_color(theme::seg_active_fg())
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!active, |d| {
            d.text_color(theme::text_dim())
                .hover(|s| s.text_color(theme::text()))
        })
        .on_click(on_click)
        .child(label)
        .children(count.map(|count| {
            div()
                .text_color(if active {
                    theme::accent_ink()
                } else {
                    theme::text_muted()
                })
                .child(format!("{count}"))
        }))
        .into_any_element()
}
