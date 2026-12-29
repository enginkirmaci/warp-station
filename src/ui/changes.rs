//! The Changes and History tabs: the selected repo's commit workspace. Changes
//! is the file list and commit box on the left and the selected file's diff on
//! the right; the branch selector and git verbs live in the detail head above,
//! and this view hands that head their elements. The Stash sheet sits above
//! that body: a rail of parked entries, the selected entry's files and diff,
//! and the New stash composer. History is the
//! day-grouped commits on the left and the selected commit's head band over a
//! file rail and that file's diff on the right. The heavy data lives on the
//! store; this view owns only ephemeral state (the selected file, fetched
//! patches, dropdown state, the commit draft, the open sheet and its folds).

use crate::net::{GitAction, NetCommand};
use crate::store::{Pane, PullShortcut, Store};
use crate::theme;
use crate::ui::diff_controls;
use crate::ui::file_tree;
use crate::ui::markdown;
use crate::ui::{A11y, icon, resize, status_spinner};
use gpui::prelude::*;
use gpui::{
    AnimationExt as _, Context, Entity, FocusHandle, Focusable as _, FontWeight, ListAlignment,
    ListState, MouseButton, ScrollHandle, ScrollStrategy, SharedString, UniformListScrollHandle,
    Window, div, list, px, relative, uniform_list,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use warp_station_core::model::{GitChangeSnapshot, GitChangedFile, GitStashDetails, StashEntry};
use warp_station_core::settings::DiffViewMode;
use warpui_kit_core::actions::{ActionSpec, Reversibility};
use warpui_kit_core::controls::icon_button;
use warpui_kit_core::{list_nav, pane_nav};
use warpui_kit_diff::{DiffScrollHandles, render_diff_with_scroll};
use warpui_kit_picker::{
    FilteredPicker, OverlayAnchor, PanelChrome, PickerBody, PickerData, PickerIcons, PickerItem,
    PickerRow, PickerSpec, PickerTarget, Selection, TriggerScale,
};

/// The subject, author and relative age an embedded commit detail shows for a
/// commit the History list has not loaded (the New pull request preview).
#[derive(Clone, Debug)]
pub struct CommitMeta {
    pub subject: String,
    pub author: String,
    pub rel: String,
}

/// One history row's display strings, precomputed when the history (or the
/// day) changes so a render never re-derives them per row.
#[derive(Clone)]
struct HistoryRow {
    /// Some(..) on the first commit of a day: the group header label.
    day_label: Option<String>,
    initials: String,
    author: String,
    rel: String,
    short_hash: String,
    subject: String,
    hash: String,
}

/// A History list item: a day's header row or a commit row. The list is
/// height-measured (`gpui::list`), so a 26 px day header never squeezes the
/// commit under it.
#[derive(Clone)]
enum HistoryItem {
    Day(String),
    Commit(usize),
}

/// The staged/unstaged split produced by `GitChangeSnapshot::change_groups`.
type GroupedFiles = (Vec<GitChangedFile>, Vec<GitChangedFile>);

/// One snapshot's grouped split plus the flat unstaged path list the header's
/// discard-all hands to git. Both are built once per generation: a 10k-file
/// tree must not recollect its paths on every repaint.
struct FileGroups {
    groups: GroupedFiles,
    unstaged_paths: Rc<Vec<String>>,
    /// The section trees, built with the groups so a render never walks paths.
    staged_tree: file_tree::Tree,
    unstaged_tree: file_tree::Tree,
}

/// Which file list the shared diff pane belongs to: the working tree's
/// Changes list, the drilled commit's rail, or the stash sheet's file band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffHost {
    Changes,
    Commit,
    Stash,
}

/// One changed file the scroll gate can land on: the path the diff head
/// names, its index in its host's file list, and (for Changes) whether it is
/// the staged side.
#[derive(Clone, Debug)]
struct GateTarget {
    path: String,
    index: usize,
    staged: bool,
}

/// Which of the file list's two sections a header folds.
#[derive(Clone, Copy)]
enum FileSection {
    Staged,
    Unstaged,
}

/// One fixed-height item of the virtualized file list: a section header, a
/// folder, or a row on one of the two sides.
#[derive(Clone)]
enum ChangeListItem {
    StagedHeader,
    StagedFolder(FolderItem),
    StagedFile { index: usize, depth: usize },
    UnstagedHeader,
    UnstagedFolder(FolderItem),
    UnstagedFile { index: usize, depth: usize },
}

/// A folder row's display data, precomputed with the tree so a render clones
/// two refcounted strings and two numbers per visible folder.
#[derive(Clone)]
struct FolderItem {
    /// The deepest folder of the row's chain: the fold key.
    path: Rc<str>,
    /// The compacted label (`src/ui`).
    label: Rc<str>,
    /// Changed files at or below the folder.
    count: usize,
    depth: usize,
}

/// Which row the list's cursor is on. The cursor is not the selection: a
/// folder row can own it while the diff keeps the last file.
#[derive(Clone, Eq, PartialEq, Hash)]
struct RowKey {
    path: String,
    staged: bool,
    folder: bool,
}

/// One row the cursor can land on, with its index in the built item list.
struct CursorRow {
    item_ix: usize,
    key: RowKey,
    depth: usize,
}

/// The row a Changes-list verb acts on: one changed file, or one folder's
/// subtree in its section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangesTarget {
    /// The file's path, or the folder's deepest path (the row's fold key).
    path: String,
    /// The compact folder label (`src/ui`); empty for a file row.
    label: String,
    /// Changed files at or below the row; 1 for a file row.
    count: usize,
    staged: bool,
    folder: bool,
}

impl ChangesTarget {
    pub(crate) fn file(path: &str, staged: bool) -> Self {
        Self {
            path: path.to_string(),
            label: String::new(),
            count: 1,
            staged,
            folder: false,
        }
    }

    fn folder(folder: &FolderItem, staged: bool) -> Self {
        Self {
            path: folder.path.to_string(),
            label: folder.label.to_string(),
            count: folder.count,
            staged,
            folder: true,
        }
    }

    /// The row's verbs, in menu order: staging first, then the editor for a
    /// file, then the destructive discard. A staged folder offers no discard,
    /// matching the folder's own verbs.
    fn verbs(&self) -> Vec<ChangesVerb> {
        if self.folder {
            if self.staged {
                vec![ChangesVerb::ToggleStage]
            } else {
                vec![ChangesVerb::ToggleStage, ChangesVerb::Discard]
            }
        } else {
            vec![
                ChangesVerb::ToggleStage,
                ChangesVerb::OpenInEditor,
                ChangesVerb::Discard,
            ]
        }
    }

    /// The count in an effect sentence: "1 file", "3 files".
    fn files_word(&self) -> String {
        format!(
            "{} {}",
            self.count,
            if self.count == 1 { "file" } else { "files" }
        )
    }
}

/// The Changes list's row verbs, described once: the hover gutter, the
/// section headers, the row's right-click menu and the shortcut sheet read
/// the same specs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChangesVerb {
    ToggleStage,
    OpenInEditor,
    Discard,
}

impl ChangesVerb {
    /// The verb's row in the shared action table. The label is short; the
    /// effect is the sentence a tooltip prints, with this row's path and live
    /// count.
    pub(crate) fn spec(self, target: &ChangesTarget) -> ActionSpec {
        let path = target.path.as_str();
        match self {
            Self::ToggleStage => {
                let folder = target.folder;
                let staged = target.staged;
                let label = match (staged, folder) {
                    (true, true) => "Unstage all",
                    (true, false) => "Unstage file",
                    (false, true) => "Stage all",
                    (false, false) => "Stage file",
                };
                let effect = match (staged, folder) {
                    (true, true) => format!("Unstage all {} in {path}/", target.files_word()),
                    (true, false) => format!("Unstage {path}"),
                    (false, true) => format!("Stage all {} in {path}/", target.files_word()),
                    (false, false) => format!("Stage {path}"),
                };
                ActionSpec::new(
                    if staged {
                        "changes-menu-unstage"
                    } else {
                        "changes-menu-stage"
                    },
                    label,
                )
                .effect(effect)
                .icon(if staged {
                    "icons/icon-minus.svg"
                } else {
                    "icons/icon-plus.svg"
                })
                .keys("Space")
            }
            Self::OpenInEditor => ActionSpec::new("changes-menu-editor", "Open in editor")
                .effect(format!("Open {path} in your configured editor"))
                .icon("icons/icon-vscode.svg")
                .keys("O"),
            Self::Discard => {
                let (label, effect) = if target.folder {
                    (
                        "Discard all changes",
                        format!("Discard all {} in {path}/", target.files_word()),
                    )
                } else if target.staged {
                    (
                        "Discard staged changes",
                        format!("Discard the staged changes in {path}; the file returns to HEAD"),
                    )
                } else {
                    (
                        "Discard changes",
                        format!("Discard the uncommitted changes in {path}"),
                    )
                };
                ActionSpec::new("changes-menu-discard", label)
                    .effect(effect)
                    .icon("icons/icon-undo.svg")
                    .destructive()
                    .reversibility(Reversibility::Undoable)
            }
        }
    }

    /// Runs a single file's verb without a view in hand: the palette's
    /// changed-file rows only touch the store. Folder and editor verbs are a
    /// view's job and do nothing here.
    pub(crate) fn run_file(
        self,
        store: &Entity<Store>,
        path: &str,
        staged: bool,
        cx: &mut gpui::App,
    ) {
        let action = match self {
            Self::ToggleStage => {
                if staged {
                    GitAction::Unstage(path.to_string())
                } else {
                    GitAction::Stage(path.to_string())
                }
            }
            Self::Discard => GitAction::DiscardFile {
                path: path.to_string(),
                is_staged: staged,
            },
            Self::OpenInEditor => return,
        };
        store.update(cx, |store, cx| store.run_git(action, cx));
    }

    /// Runs the verb on its row; the store owns every side effect and the
    /// folder paths come from the view's settled tree.
    fn run(
        self,
        store: &Entity<Store>,
        view: &Entity<ChangesView>,
        target: &ChangesTarget,
        cx: &mut gpui::App,
    ) {
        let path = target.path.clone();
        match self {
            Self::ToggleStage => {
                let action = if target.folder {
                    let paths = view.read(cx).folder_paths(&target.path, target.staged);
                    if paths.is_empty() {
                        return;
                    }
                    if target.staged {
                        GitAction::UnstagePaths(paths)
                    } else {
                        GitAction::StagePaths(paths)
                    }
                } else if target.staged {
                    GitAction::Unstage(path)
                } else {
                    GitAction::Stage(path)
                };
                store.update(cx, |store, cx| store.run_git(action, cx));
            }
            Self::OpenInEditor => {
                view.update(cx, |view, cx| {
                    view.open_file_in_editor(&path, cx);
                });
            }
            Self::Discard => {
                if target.folder {
                    let paths = view.read(cx).folder_paths(&target.path, false);
                    if !paths.is_empty() {
                        store.update(cx, |store, cx| {
                            store.run_git(GitAction::DiscardUnstaged(paths), cx)
                        });
                    }
                } else {
                    store.update(cx, |store, cx| {
                        store.run_git(
                            GitAction::DiscardFile {
                                path: path.clone(),
                                is_staged: target.staged,
                            },
                            cx,
                        )
                    });
                }
            }
        }
    }
}

/// One row's pointer card in the Changes list.
#[derive(Clone)]
struct FileMenu {
    target: ChangesTarget,
    at: gpui::Point<gpui::Pixels>,
}

/// One row of the History commit rail: the tree's folders and files, or the
/// flat list when the app-wide switch is off.
#[derive(Clone)]
enum RailItem {
    Folder(FolderItem),
    File { index: usize, depth: usize },
}

/// The History rail's cursor. It is not the selection: a folder row can own it
/// while the diff keeps the selected file.
#[derive(Clone, Eq, PartialEq)]
struct RailKey {
    path: String,
    folder: bool,
}

/// One cursor stop of the rail, with the item it points at.
struct RailRow {
    item_ix: usize,
    key: RailKey,
    depth: usize,
    /// The file index, when the row is a file.
    index: Option<usize>,
}

impl FileSection {
    fn label(self) -> &'static str {
        match self {
            Self::Staged => "Staged Changes",
            Self::Unstaged => "Unstaged Changes",
        }
    }

    fn selector(self) -> &'static str {
        match self {
            Self::Staged => "changes-section-staged",
            Self::Unstaged => "changes-section-unstaged",
        }
    }
}

/// One history row: a commit, with its day header on the row above the first
/// of each day. Fixed so `uniform_list` can size the whole list.
const HISTORY_ROW_HEIGHT: f32 = 58.;
/// A day header's own row; the commit list is height-measured, so this stays
/// out of the commit row's 58 px.
const HISTORY_DAY_HEIGHT: f32 = 26.;
/// The trailing zone a row keeps for its counts and, on hover, its verbs: the
/// 24 discard, the 2 gap and the 20 stage toggle. The text always stops before
/// it, so neither the numbers nor the path run under an icon.
/// The hover verbs' zone: the 24 px discard, the 2 px gap and the 24 px
/// stage toggle.
const ROW_ACTIONS_W: f32 = 50.;

/// The file list's row height. Section headers match it, so `uniform_list`
/// can size the whole tree from one measured item.
const FILE_ROW_H: f32 = 34.;
const COMMIT_RAIL_ROW_H: f32 = 34.;
/// The file and commit lists' head height: the same band the work list uses.
const LIST_HEAD_H: f32 = 34.;
/// The branch selector's width in the detail head.
const BRANCH_W: f32 = 260.;
/// The selector's width when the pane is stacked beside the list: the shelf
/// keeps its labels.
const BRANCH_W_COMPACT: f32 = 160.;
/// Below this pane width the branch selector narrows to `BRANCH_W_COMPACT`.
const BRANCH_COMPACT_BELOW: f32 = 900.;
/// Below this pane width the git verbs drop their words, keeping the icon, the
/// count, the tooltip and the accessible name.
const VERB_COMPACT_BELOW: f32 = 760.;
/// The head picker's popup top, from the picker's own top edge: the trigger is
/// 34 high, so the panel keeps a small gap under it as the old toolbar did.
const HEAD_PICKER_POPUP_TOP: f32 = 40.;
/// How far the shared picker's rail popup insets itself inside the slot the
/// host mounts it in; the head's picker slot pays those pixels back so the
/// panel spans the branch selector exactly.
const PICKER_PANEL_INSET: f32 = 8.;
/// The commit box's height: the message over its row of verbs. It carries the
/// primary commit verb (Commit & Push while there is something to push), its
/// outlined fallback, the overflow and the generation chips, so the row is
/// wider than it used to be and the well above it keeps its room.
const COMMIT_BOX_H: f32 = 210.;
/// The Merge Changes rail's cap: five rows plus its head, so a long conflict
/// list scrolls instead of eating the Files list.
const MERGE_RAIL_MAX_H: f32 = 214.;
/// The Stash sheet's left rail: the prototype's 244 px column, one 80 px row
/// per parked entry (message, branch/time, then summary and ref).
const STASH_RAIL_W: f32 = 244.;
const STASH_RAIL_ROW_H: f32 = 80.;
/// The sheet's Files band: a 32 px head over at most 146 px of rows, so a
/// many-file stash scrolls its band instead of eating the diff.
const STASH_FILES_HEAD_H: f32 = 32.;
const STASH_FILES_MAX_H: f32 = 178.;

/// One row of the Changes tab's Merge Changes rail: a path still in the
/// stopped operation. The conflict text stays on the store; the row only says
/// what is left in it.
struct MergeRow {
    path: String,
    /// "3 unresolved", "resolved", or the whole-file reason.
    detail: String,
    /// Still needs a decision: the detail carries the warning ink.
    attention: bool,
}

/// The Stash sheet's open state. The selection is always a stash commit id,
/// never a reflog index; the live `stash@{n}` is resolved when a verb runs.
struct StashSheet {
    /// The selected stash commit id, or `None` when the list is empty.
    selected: Option<String>,
    /// Its row in the rail; kept so a reload that removes it can land on the
    /// same position (or the last row when the list shrank).
    selected_index: usize,
    /// The selected file's index in the detail's file list.
    file: usize,
    /// Folded folders of the stash file tree; cleared when the stash changes.
    folded: std::collections::HashSet<String>,
    /// The stash whose Drop took its first press; the second press drops it.
    drop_armed: Option<String>,
    /// Whether the inline New stash composer sits above the rail/detail.
    composer_open: bool,
    /// Whether the composer's Include untracked switch is on; opens on, the
    /// prototype's default, and is only drawn for All changes when untracked
    /// files exist.
    include_untracked: bool,
    /// Whether the composer parks only the index instead of every change;
    /// opens on All changes and resets for each attempt.
    staged_only: bool,
}

/// The three stash verbs the detail head offers.
#[derive(Clone, Copy)]
enum StashVerb {
    Restore,
    Apply,
    Drop,
}

pub struct ChangesView {
    pub store: Entity<Store>,
    /// The (path, staged) row the diff shows; its patch loads on selection.
    selected_file: Option<(String, bool)>,
    /// The persisted diff layout; global, not per repository.
    diff_view: DiffViewMode,
    /// Whether long diff rows wrap; persisted with the layout.
    diff_wrap: bool,
    /// The selected diff fills the active tab: sibling lists, rails and the
    /// commit/stash head hide while the same diff state stays alive.
    diff_expanded: bool,
    /// The diff header's expand/restore focus, retained across the layout swap.
    diff_expand_focus: FocusHandle,
    /// The detail tab last observed by this view: leaving the tab collapses a
    /// focused diff instead of carrying it into the next visit.
    last_detail_tab: Option<crate::store::WorkspaceTab>,
    /// Whether the file list draws its tree; persisted app-wide.
    tree_view: bool,
    /// The file-list header verb whose label is open under the pointer. One
    /// at a time: leaving one button clears only its own state.
    hovered_file_verb: Option<&'static str>,
    /// The diff's horizontal scroll handles, kept so the pinned bars work.
    diff_scroll: DiffScrollHandles,
    /// The scroll gate: pushing past the bottom or top of the diff fills a
    /// bar that turns over to the next or previous changed file.
    diff_gate: RefCell<diff_controls::DiffGate>,
    /// Where the file picked by a gate step starts: the top when moving to
    /// the next file, the end when moving back to the previous one.
    scroll_landing: diff_controls::ScrollLanding,
    /// The diff body's keyboard focus: clicking the body arms `n`/`p`, while
    /// the file list and the find field keep their own keys.
    diff_focus: FocusHandle,
    /// The diff head's find field: a view over the body's rows, never a
    /// filter, so the patch keeps every row it drew.
    diff_find: Entity<InputState>,
    /// Whether the find field is up. Closed, it is not drawn at all, so it
    /// can never take a key from the file list.
    diff_find_open: bool,
    /// The term the field holds. Lowercased at the comparison, not here, so
    /// the box keeps the text the person typed.
    diff_find_query: String,
    /// The row indices the term matched in the pane's last draw. The counter
    /// and the two step buttons read this one answer, so they can never name
    /// a row the body did not paint. `None` means no live term.
    diff_find_matches: RefCell<Option<Rc<Vec<usize>>>>,
    /// The find rows and matches of the last searched document, keyed by
    /// document identity, layout and query so an idle repaint rebuilds neither.
    diff_find_cache: RefCell<Option<DiffFindCache>>,
    /// Which match is current, zero-based. It is interior-mutable because the
    /// counter and the step are both read from `render_diff_pane`, which sees
    /// the view by shared reference. Clamped against the match count wherever
    /// it is read, so a shorter patch never strands it.
    diff_find_cursor: std::cell::Cell<usize>,
    /// A typing or a step asks for the current match to be brought into
    /// view; the body's offset is only ever moved here, so a wheel that the
    /// person turned is never undone on the next draw.
    diff_find_reveal: std::cell::Cell<bool>,
    file_by_repo: std::collections::HashMap<String, (String, bool)>,
    /// The commit box's text per repository, so looking at another repo does
    /// not throw the message away. Filled when the selection leaves a repo
    /// and drained back when it returns; a settled commit removes the entry,
    /// because that message is now in git.
    commit_drafts: std::collections::HashMap<String, String>,
    /// The Amend arm has been pressed once: the next press rewrites the tip.
    amend_armed: bool,
    /// The file list's two sections fold independently; their headers and
    /// whole-tree verbs stay visible while the rows hide.
    staged_collapsed: bool,
    unstaged_collapsed: bool,
    patches: std::collections::HashMap<(String, bool), StoredPatch>,
    /// The branch selector: the shared FilteredPicker in branch mode.
    branch_picker: Entity<FilteredPicker>,
    /// The branch picker's ephemeral state (the open form and the row menu);
    /// shared with the picker's closures.
    branch_ui: Rc<RefCell<BranchUi>>,
    /// The branch row menu's keyboard owner; focused while the menu is up so
    /// Escape takes it down.
    menu_focus: FocusHandle,
    /// The Stash sheet over the Changes body; `None` while it is closed.
    stash_sheet: Option<StashSheet>,
    /// The sheet's keyboard owner; focused while it is up so its Escape and
    /// layer keys never fall through to the lists underneath.
    stash_focus: FocusHandle,
    /// The sheet rail's and file band's scroll handles.
    stash_rail_scroll: UniformListScrollHandle,
    stash_file_scroll: UniformListScrollHandle,
    /// Stash detail patches keyed `hash|path`, and the keys on the wire.
    stash_patches: std::collections::HashMap<String, StoredPatch>,
    stash_requests: std::collections::HashSet<String>,
    /// The OID whose detail is already requested, so a repaint does not resend.
    stash_detail_requested: Option<String>,
    /// The list generation whose rail summaries were requested.
    stash_summaries_for: Option<u64>,
    /// The last list generation this view reconciled its stash state against.
    stash_seen_generation: u64,
    /// The selected stash's file tree, built once per OID.
    stash_tree: Option<(String, Arc<file_tree::Tree>)>,
    /// Visible file rows of the selected stash, keyed by OID, switch and fold
    /// revision so a repaint does not rebuild the tree.
    stash_items_cache: Option<(String, bool, u64, Rc<Vec<RailItem>>)>,
    stash_file_revision: u64,
    /// The sheet's shared diff pane has to drop the working tree's find/scroll
    /// state on the next draw (a stash or file selection, or opening/closing).
    stash_diff_reset: bool,
    /// The new-stash composer's message box.
    stash_message: Entity<InputState>,
    /// A settled push asks the next draw to empty the message box.
    stash_message_clear: bool,
    /// A closed composer asks the next draw to give the keys back to the
    /// sheet (a window operation, so it cannot run in the input's Enter
    /// subscription).
    stash_restore_sheet_focus: bool,
    /// After a submitted push, the first reload that changes the newest hash
    /// selects that new entry. The hash before the push guards against a
    /// failure letting an unrelated refresh steal the selection.
    stash_select_newest: bool,
    stash_newest_before_push: Option<String>,
    /// The history row's pointer card: Copy SHA and Copy subject.
    commit_menu: Option<CommitMenu>,
    /// The file list's pointer card: the row it acts on and where it opened.
    file_menu: Option<FileMenu>,
    /// The commit card's overflow card, anchored at the button that opened it.
    commit_options: Option<gpui::Point<gpui::Pixels>>,
    commit_message: Entity<TextareaState>,
    history_open: bool,
    /// Hash of the drilled-in commit (None = the list view).
    drilled_commit: Option<String>,
    /// Whether the drilled commit was chosen by the user rather than the
    /// newest commit standing in for the History list. The repo-level web
    /// links keep pointing at the branch's history until a commit is picked.
    history_explicit: bool,
    /// The commit an embedded detail last asked for, so a repaint while the
    /// answer is in flight does not ask again.
    standalone_detail_requested: Option<String>,
    /// Armed destructive drill-down action ("checkout"/"revert") — the second
    /// click confirms the arm.
    detail_armed: Option<&'static str>,
    detail_patches: std::collections::HashMap<String, StoredPatch>,
    /// Keys (`hash|path`) whose patch is already on the wire or landed; stops
    /// a rail selection from re-asking on every render.
    detail_requests: std::collections::HashSet<String>,
    /// The file the drilled commit's rail shows; reset when the drill moves.
    commit_file: usize,
    /// The rail's folded folders and cursor; the selection stays `commit_file`.
    commit_folded: std::collections::HashSet<String>,
    /// Whether the commit message's body under the detail head is folded.
    /// Expanded by default so a description is seen without an extra press.
    commit_description_collapsed: bool,
    commit_cursor: Option<RailKey>,
    /// The rail's tree, built once per commit hash.
    commit_tree: Option<(String, std::sync::Arc<file_tree::Tree>)>,
    /// The rail's built items for (hash, tree view, rail revision).
    commit_items_cache: Option<(String, bool, u64, Rc<Vec<RailItem>>)>,
    commit_rail_revision: u64,
    /// The repo the view's local state belongs to; a mismatch resets it all.
    loaded_for: Option<String>,
    /// Staged/unstaged groups, rebuilt only when the store's change snapshot
    /// generation moves (any store notify otherwise re-cloned everything).
    groups_cache: Option<(u64, Rc<FileGroups>)>,
    /// Folded folder paths, shared by both sections; a repo change clears it.
    folded: std::collections::HashSet<String>,
    /// The row the list's cursor sits on, separate from the diff selection.
    file_cursor: Option<RowKey>,
    /// The cursor row's bounds from the last prepaint, so the keyboard-opened
    /// row card hangs off its row instead of a pointer that is not there.
    file_row_bounds: Rc<RefCell<std::collections::HashMap<RowKey, gpui::Bounds<gpui::Pixels>>>>,
    /// Bumped when the visible rows change (a fold, a section toggle), so the
    /// built item list knows to rebuild.
    list_revision: u64,
    /// The built item list for (snapshot generation, list revision): a render
    /// walks this, never the paths.
    items_cache: Option<(u64, u64, Rc<Vec<ChangeListItem>>)>,
    /// Precomputed history row labels, keyed by history generation + today.
    history_rows: Vec<HistoryRow>,
    history_cache_key: (u64, chrono::NaiveDate),
    /// The term `history_rows` was built for: the day headers follow the
    /// surviving set, so a new term rebuilds even on the same generation.
    history_query_key: String,
    /// The History list's Filter commits box: the one field the drills read
    /// from, so a term never has to be extracted from the render.
    history_filter: Entity<InputState>,
    /// The filter's lowercased term, kept beside the field so a render filters
    /// without reading the input's text.
    history_query: String,
    /// Enter in the filter asks for the list back, and the field needs the
    /// window to be left, so the ask waits for the next draw.
    history_return_focus: bool,
    /// The filter needs the window to be cleared, so a clear that happens
    /// outside a render (a reset, the box's x) waits for the next draw.
    history_filter_clear: bool,
    /// The Merge Changes rail's keyboard focus and offset, above the Files
    /// list. The selection stays `selected_file`.
    merge_focus: FocusHandle,
    merge_scroll: ScrollHandle,
    merge_cursor: usize,
    /// The file list's keyboard focus.
    file_focus: FocusHandle,
    /// Keeps the keyboard-selected file row in view.
    file_scroll: UniformListScrollHandle,
    /// The history commit list's keyboard focus.
    history_focus: FocusHandle,
    /// The commit rail's own focus and scroll, for its tree's keys.
    commit_rail_focus: FocusHandle,
    commit_rail_scroll: UniformListScrollHandle,
    /// The height-measured commit list: day headers and commits as separate
    /// items, so the header never takes room from the commit below it.
    history_items: Vec<HistoryItem>,
    history_list: ListState,
    history_list_key: (u64, usize),
    /// The panes on screen this frame, shared with the page and the list
    /// views; this view registers whichever of its two lists it draws.
    pane_nav: Rc<pane_nav::PaneNav>,
    /// The parsed document of the patch the diff pane is drawing, keyed by the
    /// row it was parsed for and the layout the parse was made at. The pane
    /// needs three answers off one patch (the find's rows, the head's counts,
    /// the body's rows); parsing per answer cost two `DiffDocument::parse`s and
    /// a third inside the kit's `cached_document` on every repaint of an idle
    /// pane. One `Rc` shared by all three is the whole fix. Interior-mutable
    /// because the pane reads it from `render`, which sees the view by shared
    /// reference.
    diff_document: RefCell<Option<DiffDocumentCache>>,
}

std::thread_local! {
    /// How many patches this thread's diff pane has parsed. Only the probe
    /// reads it: it is the observable proof that an idle repaint parses
    /// nothing (the pane used to parse two documents per frame and let the kit
    /// parse a third behind them). Thread-local because a probe binary runs
    /// its tests in parallel threads and a global counter would be noisy.
    static DIFF_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times this thread's diff pane rebuilt find rows or matches:
    /// the proof that an unchanged (document, layout, query) rebuilds neither.
    static DIFF_FIND_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many patch fingerprints this thread has hashed. A patch is
    /// fingerprinted when it enters the view's cache, never per repaint.
    static PATCH_FINGERPRINTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many measured history lists this thread has built. A filter or day
    /// layout change must rebuild the list even when the item count is the
    /// same, because the old measured heights belong to different row kinds.
    static HISTORY_LIST_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The parse count on this thread, for the diff-pane probe.
pub fn diff_parses() -> usize {
    DIFF_PARSES.with(std::cell::Cell::get)
}

/// The find-row/match rebuild count on this thread, for the diff-pane probe.
pub fn diff_find_builds() -> usize {
    DIFF_FIND_BUILDS.with(std::cell::Cell::get)
}

/// The patch fingerprint count on this thread, for the diff-pane probe.
pub fn patch_fingerprints() -> usize {
    PATCH_FINGERPRINTS.with(std::cell::Cell::get)
}

/// The measured-history-list build count on this thread, for the filter probe.
pub fn history_list_builds() -> usize {
    HISTORY_LIST_BUILDS.with(std::cell::Cell::get)
}

/// The diff pane's parse, held across frames so an unchanged patch is never
/// parsed twice: `ChangesView::diff_document` hands the same `Rc` to the find
/// counter, the head's counts and the body.
/// A patch's identity for the diff pane's cache: its length plus a 64-bit hash
/// of its bytes, taken when the patch enters the view so a repaint compares
/// two words instead of hashing the whole patch again.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PatchFingerprint {
    len: usize,
    hash: u64,
}

impl PatchFingerprint {
    fn of(patch: &str) -> Self {
        PATCH_FINGERPRINTS.with(|count| count.set(count.get() + 1));
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        patch.hash(&mut hasher);
        Self {
            len: patch.len(),
            hash: hasher.finish(),
        }
    }
}

/// A patch held by the view with the fingerprint taken when it was stored, so
/// the app's diff-document cache never hashes the whole patch again.
struct StoredPatch {
    text: String,
    fingerprint: PatchFingerprint,
}

impl StoredPatch {
    fn new(text: String) -> Self {
        let fingerprint = PatchFingerprint::of(&text);
        Self { text, fingerprint }
    }
}

/// The rows and matches the find last derived for one document instance, layout
/// and query. The rows are reused when only the query moves; the whole entry is
/// dropped when the parsed document or layout changes.
struct DiffFindCache {
    document: Option<Rc<warpui_kit_diff::DiffDocument>>,
    split: bool,
    rows: Rc<Vec<String>>,
    query: String,
    matches: Rc<Vec<usize>>,
}

fn same_document(
    left: Option<&Rc<warpui_kit_diff::DiffDocument>>,
    right: Option<&Rc<warpui_kit_diff::DiffDocument>>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => Rc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}

struct DiffDocumentCache {
    /// The row the document describes: (path, staged). A different selection
    /// parses again.
    key: (String, bool),
    /// A fingerprint of the patch the document was parsed from, so a
    /// re-fetched patch at the same row is still parsed (a snapshot reload can
    /// change the text under an unchanged selection). The fingerprint is the
    /// copy taken when `StoredPatch` entered the cache; comparing it costs two
    /// words instead of hashing the patch on every repaint.
    patch: PatchFingerprint,
    split: bool,
    document: Rc<warpui_kit_diff::DiffDocument>,
}

/// What the diff head states about the patch beside its path: the hunk count
/// and the line counts, all from one `DiffDocument`. `None` in the pane when
/// there is nothing to state (a patchless file, or a truncated one whose tail
/// was never parsed, so any number would be a lie).
struct Counts {
    added: u32,
    removed: u32,
    hunks: usize,
}

impl ChangesView {
    /// A view with its own (empty) pane order: the standalone probes and a
    /// surface drawn outside the Repositories page use this.
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_pane_nav(store, Rc::new(pane_nav::PaneNav::new()), window, cx)
    }

    /// The page's view, sharing the pane order so `←`/`→` can cross from the
    /// repository list into this view's lists.
    pub fn with_pane_nav(
        store: Entity<Store>,
        pane_nav: Rc<pane_nav::PaneNav>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let new_branch_name = cx.new(|cx| InputState::new(window, cx).placeholder("branch name"));
        let branch_ui: Rc<RefCell<BranchUi>> = Rc::new(RefCell::new(BranchUi::default()));
        let menu_focus = cx.focus_handle();
        let branch_picker = build_branch_picker(
            &store,
            branch_ui.clone(),
            new_branch_name.clone(),
            &menu_focus,
            window,
            cx,
        );
        // the picker's open popup is appended by the detail head, so
        // picker-internal changes (filter typing, arming, dismissal) must
        // repaint this view too
        cx.observe(&branch_picker, |_, _, cx| cx.notify()).detach();
        let commit_message =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("Describe your changes…"));
        // the term narrows the loaded list on the same draw it is typed, so the
        // subscriber only has to keep the query and repaint
        let history_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter commits"));
        // the diff's find field: opened from the head's magnifier, it takes the
        // keys while it holds them and counts rows without hiding any
        let diff_find = cx.new(|cx| InputState::new(window, cx).placeholder("Find in diff"));
        let stash_message =
            cx.new(|cx| InputState::new(window, cx).placeholder("Message (optional)"));
        // only a term change matters here; Enter and Escape are taken on the
        // wrappers above the field, so this subscription has one event to read
        cx.subscribe(&diff_find, |this, field, event: &InputEvent, cx| {
            let InputEvent::Change = event else {
                return;
            };
            let next = field.read(cx).value().to_string();
            // a caret move reports a change too, so only a different term
            // restarts the search: a step must not undo itself by looking like
            // a new term
            if next == this.diff_find_query {
                return;
            }
            this.diff_find_query = next;
            // a new term starts at its first match, the way a find that has not
            // stepped anywhere yet reads
            this.diff_find_cursor.set(0);
            this.diff_find_reveal.set(true);
            cx.notify();
        })
        .detach();
        cx.subscribe(&history_filter, |this, field, event: &InputEvent, cx| {
            match event {
                InputEvent::Change => {
                    this.history_query = field.read(cx).value().trim().to_lowercase();
                    // the day grouping depends on the surviving set, not only
                    // on the generation, so the cache key has to move with it
                    this.history_cache_key = (0, chrono::NaiveDate::MIN);
                    cx.notify();
                }
                // Enter puts the keys back on the list without clearing the
                // term: a person picks the row they just narrowed down to
                InputEvent::PressEnter { .. } => {
                    this.history_return_focus = true;
                    cx.notify();
                }
                _ => {}
            }
        })
        .detach();
        // Enter sends the composer from the field; the window-only clear and
        // focus restoration are drained on the next draw.
        cx.subscribe(&stash_message, |this, _field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_stash_composer(cx);
            }
        })
        .detach();
        cx.observe(&store, |this, store, cx| {
            let tab = store.read(cx).active_detail_tab();
            if this.last_detail_tab != Some(tab) {
                this.last_detail_tab = Some(tab);
                this.diff_expanded = false;
            }
            cx.notify();
        })
        .detach();
        let diff_view = store.read(cx).diff_view();
        let diff_wrap = store.read(cx).diff_wrap();
        let tree_view = store.read(cx).tree_view();
        let last_detail_tab = Some(store.read(cx).active_detail_tab());
        Self {
            store,
            selected_file: None,
            diff_view,
            diff_wrap,
            diff_expanded: false,
            diff_expand_focus: cx.focus_handle(),
            last_detail_tab,
            tree_view,
            hovered_file_verb: None,
            diff_scroll: DiffScrollHandles::default(),
            diff_gate: RefCell::new(diff_controls::DiffGate::default()),
            scroll_landing: diff_controls::ScrollLanding::default(),
            diff_focus: cx.focus_handle(),
            diff_find,
            diff_find_open: false,
            diff_find_query: String::new(),
            diff_find_matches: RefCell::new(None),
            diff_find_cache: RefCell::new(None),
            diff_find_cursor: std::cell::Cell::new(0),
            diff_find_reveal: std::cell::Cell::new(false),
            file_by_repo: std::collections::HashMap::new(),
            commit_drafts: std::collections::HashMap::new(),
            amend_armed: false,
            staged_collapsed: false,
            unstaged_collapsed: false,
            patches: std::collections::HashMap::new(),
            branch_picker,
            branch_ui,
            menu_focus,
            stash_sheet: None,
            stash_focus: cx.focus_handle(),
            stash_rail_scroll: UniformListScrollHandle::default(),
            stash_file_scroll: UniformListScrollHandle::default(),
            stash_patches: std::collections::HashMap::new(),
            stash_requests: std::collections::HashSet::new(),
            stash_detail_requested: None,
            stash_summaries_for: None,
            stash_seen_generation: 0,
            stash_tree: None,
            stash_items_cache: None,
            stash_file_revision: 0,
            stash_diff_reset: false,
            stash_message,
            stash_message_clear: false,
            stash_restore_sheet_focus: false,
            stash_select_newest: false,
            stash_newest_before_push: None,
            commit_menu: None,
            file_menu: None,
            commit_options: None,
            commit_message,
            history_open: false,
            drilled_commit: None,
            history_explicit: false,
            standalone_detail_requested: None,
            detail_armed: None,
            detail_patches: std::collections::HashMap::new(),
            detail_requests: std::collections::HashSet::new(),
            commit_file: 0,
            commit_folded: std::collections::HashSet::new(),
            commit_description_collapsed: false,
            commit_cursor: None,
            commit_tree: None,
            commit_items_cache: None,
            commit_rail_revision: 0,
            loaded_for: None,
            groups_cache: None,
            folded: std::collections::HashSet::new(),
            file_cursor: None,
            file_row_bounds: Rc::new(RefCell::new(std::collections::HashMap::new())),
            list_revision: 0,
            items_cache: None,
            history_rows: Vec::new(),
            history_cache_key: (0, chrono::NaiveDate::MIN),
            history_query_key: String::new(),
            history_filter,
            history_query: String::new(),
            history_return_focus: false,
            history_filter_clear: false,
            merge_focus: cx.focus_handle(),
            merge_scroll: ScrollHandle::default(),
            merge_cursor: 0,
            file_focus: cx.focus_handle(),
            file_scroll: UniformListScrollHandle::default(),
            history_focus: cx.focus_handle(),
            commit_rail_focus: cx.focus_handle(),
            commit_rail_scroll: UniformListScrollHandle::default(),
            history_items: Vec::new(),
            history_list: ListState::new(0, ListAlignment::Top, px(400.)),
            history_list_key: (0, 0),
            pane_nav,
            diff_document: RefCell::new(None),
        }
    }

    /// One-time reset when the selected repo changed: the tab must never show
    /// the previous repo's draft, selection, menu or drill-down state.
    fn sync_repo_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.store.read(cx).selected_repo.clone();
        if self.loaded_for == repo {
            return;
        }
        // Park the message the box is holding under the repo it was written
        // for, then hand the new repo its own draft back. Moving between
        // repositories is a look, not a decision to discard work.
        let previous = self.loaded_for.take();
        let draft = self.commit_message.read(cx).value().to_string();
        if let Some(folder) = previous {
            if draft.trim().is_empty() {
                self.commit_drafts.remove(&folder);
            } else {
                self.commit_drafts.insert(folder, draft);
            }
        }
        self.loaded_for = repo;
        self.selected_file = None;
        self.diff_expanded = false;
        self.amend_armed = false;
        self.staged_collapsed = false;
        self.unstaged_collapsed = false;
        self.patches.clear();
        self.merge_cursor = 0;
        self.branch_picker.update(cx, FilteredPicker::dismiss);
        {
            // the branch popup must never show the previous repo's list,
            // filter or form
            let mut ui = self.branch_ui.borrow_mut();
            ui.menu = None;
            ui.new_branch_open = false;
        }
        self.branch_picker
            .update(cx, |picker, cx| picker.clear_filter(window, cx));
        let restored = self
            .loaded_for
            .as_ref()
            .and_then(|folder| self.commit_drafts.get(folder))
            .cloned()
            .unwrap_or_default();
        self.commit_message
            .update(cx, |f, cx| f.set_value(restored.as_str(), window, cx));
        // the term belongs to the repository it was typed in: another repo's
        // commits must not open behind it, and the empty text has to drop the
        // rows the old term left built (the box itself clears next draw)
        self.history_filter_clear = true;
        self.history_query.clear();
        self.history_query_key.clear();
        self.history_cache_key = (0, chrono::NaiveDate::MIN);
        self.history_rows.clear();
        self.history_items.clear();
        self.history_list_key = (0, 0);
        self.history_return_focus = false;
        self.history_open = false;
        self.drilled_commit = None;
        self.history_explicit = false;
        self.standalone_detail_requested = None;
        self.commit_menu = None;
        self.file_menu = None;
        self.commit_options = None;
        self.detail_armed = None;
        self.detail_patches.clear();
        self.detail_requests.clear();
        self.commit_file = 0;
        self.reset_commit_rail();
        self.folded.clear();
        self.file_cursor = None;
        self.file_row_bounds.borrow_mut().clear();
        self.list_revision = self.list_revision.wrapping_add(1);
        self.items_cache = None;
        // the find term described the previous repository's diff: the new one
        // must not open with a counter over rows nobody has searched
        self.diff_find_open = false;
        self.diff_find_query.clear();
        *self.diff_find_matches.borrow_mut() = None;
        *self.diff_find_cache.borrow_mut() = None;
        self.diff_find_cursor.set(0);
        self.diff_find_reveal.set(false);
        self.diff_find
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.stash_sheet = None;
        self.stash_patches.clear();
        self.stash_requests.clear();
        self.stash_detail_requested = None;
        self.stash_summaries_for = None;
        self.stash_tree = None;
        self.stash_items_cache = None;
        self.stash_file_revision = self.stash_file_revision.wrapping_add(1);
        self.stash_seen_generation = 0;
        self.stash_diff_reset = false;
        self.stash_message_clear = false;
        self.stash_restore_sheet_focus = false;
        self.stash_select_newest = false;
        self.stash_newest_before_push = None;
    }

    /// Opens the Stash sheet over the Changes body. The head's Stash verb and
    /// the palette command both land here; opening is read-only, so it is
    /// allowed while a git job is running.
    pub fn open_stash_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // the view may not have drawn for this repository yet (the press came
        // from another tab): settle its per-repo state first, so the next
        // draw does not reset the sheet away with the old repository
        self.sync_repo_reset(window, cx);
        // already up: the command only hands the keys back, never resets the
        // person's selection or composer
        if self.stash_sheet.is_some() {
            window.focus(&self.stash_focus, cx);
            cx.notify();
            return;
        }
        // the sheet is the top layer: no picker or row menu stays open under it
        self.diff_expanded = false;
        self.dismiss_menus(cx);
        {
            let mut ui = self.branch_ui.borrow_mut();
            ui.menu = None;
            ui.new_branch_open = false;
        }
        self.close_diff_find(window, cx);
        self.amend_armed = false;
        let first = self
            .store
            .read(cx)
            .stashes
            .first()
            .map(|entry| entry.hash.clone());
        self.stash_sheet = Some(StashSheet {
            selected: first,
            selected_index: 0,
            file: 0,
            folded: std::collections::HashSet::new(),
            drop_armed: None,
            composer_open: false,
            include_untracked: true,
            staged_only: false,
        });
        // a fresh open re-asks the rail summaries and the selected detail
        self.stash_detail_requested = None;
        self.stash_summaries_for = None;
        self.stash_diff_reset = true;
        self.stash_select_newest = false;
        self.stash_newest_before_push = None;
        self.stash_message_clear = false;
        self.stash_restore_sheet_focus = false;
        window.focus(&self.stash_focus, cx);
        cx.notify();
    }

    /// Closes the sheet without touching the working tree.
    pub fn close_stash_sheet(&mut self, cx: &mut Context<Self>) {
        if self.stash_sheet.take().is_some() {
            self.diff_expanded = false;
            self.stash_diff_reset = true;
            self.stash_select_newest = false;
            self.stash_newest_before_push = None;
            self.stash_restore_sheet_focus = false;
            cx.notify();
        }
    }

    /// Escape's entry into the sheet. Returns whether the sheet owned the
    /// key, so the page can stop propagating.
    pub fn dismiss_stash_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        if self.stash_sheet.is_none() {
            return false;
        }
        let composer_closed = if let Some(sheet) = self.stash_sheet.as_mut()
            && sheet.composer_open
        {
            sheet.composer_open = false;
            true
        } else {
            false
        };
        if composer_closed {
            self.stash_restore_sheet_focus = true;
            cx.notify();
            return true;
        }
        if let Some(sheet) = self.stash_sheet.as_mut()
            && sheet.drop_armed.take().is_some()
        {
            cx.notify();
            return true;
        }
        if self.diff_expanded {
            self.diff_expanded = false;
            cx.notify();
            return true;
        }
        self.close_stash_sheet(cx);
        true
    }

    /// Whether an overlay owned by this view currently sits over the page.
    pub fn overlay_open(&self) -> bool {
        self.stash_sheet.is_some()
    }

    /// Reconciles the open sheet (or just its caches, while closed) with a new
    /// stash list. Selection survives by OID; an entry that left the list
    /// lands on the same index, clamped, or on the first entry.
    fn sync_stash_sheet(&mut self, cx: &mut Context<Self>) {
        let (generation, stashes) = {
            let store = self.store.read(cx);
            (store.stashes_generation, store.stashes.clone())
        };
        if generation == self.stash_seen_generation {
            return;
        }
        self.stash_seen_generation = generation;
        let present: std::collections::HashSet<String> =
            stashes.iter().map(|entry| entry.hash.clone()).collect();
        self.stash_patches.retain(|key, _| {
            key.split_once('|')
                .is_some_and(|(hash, _)| present.contains(hash))
        });
        self.stash_requests.retain(|key| {
            key.split_once('|')
                .is_some_and(|(hash, _)| present.contains(hash))
        });
        if self
            .stash_detail_requested
            .as_ref()
            .is_some_and(|hash| !present.contains(hash))
        {
            self.stash_detail_requested = None;
        }
        if self
            .stash_tree
            .as_ref()
            .is_some_and(|(hash, _)| !present.contains(hash))
        {
            self.stash_tree = None;
            self.stash_items_cache = None;
            self.stash_file_revision = self.stash_file_revision.wrapping_add(1);
        }
        let prefer_newest = self.stash_select_newest
            && stashes.first().map(|entry| entry.hash.as_str())
                != self.stash_newest_before_push.as_deref();
        if self.stash_select_newest {
            self.stash_select_newest = false;
            self.stash_newest_before_push = None;
        }
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        let previous_index = sheet.selected_index;
        let (next_hash, next_index) = if prefer_newest {
            match stashes.first() {
                Some(entry) => (Some(entry.hash.clone()), 0),
                None => (None, 0),
            }
        } else {
            match sheet
                .selected
                .as_ref()
                .and_then(|hash| stashes.iter().position(|entry| &entry.hash == hash))
            {
                Some(index) => (Some(stashes[index].hash.clone()), index),
                None => match stashes.len() {
                    0 => (None, 0),
                    len => {
                        let index = previous_index.min(len - 1);
                        (Some(stashes[index].hash.clone()), index)
                    }
                },
            }
        };
        let selection_changed = sheet.selected != next_hash;
        sheet.selected = next_hash;
        sheet.selected_index = next_index;
        sheet.drop_armed = None;
        if selection_changed {
            sheet.file = 0;
            sheet.folded.clear();
        }
        if selection_changed {
            self.stash_diff_reset = true;
            self.stash_detail_requested = None;
            self.stash_tree = None;
            self.stash_items_cache = None;
            self.stash_file_revision = self.stash_file_revision.wrapping_add(1);
        }
        // a changed list means a fresh summary pass for the new entries
        self.stash_summaries_for = None;
    }

    /// The user picked another stash row: the file selection and tree folds
    /// belong to the old entry, so they reset with it.
    fn select_stash(&mut self, hash: String, index: usize, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        if sheet.selected.as_deref() == Some(hash.as_str()) {
            return;
        }
        sheet.selected = Some(hash);
        sheet.selected_index = index;
        sheet.file = 0;
        sheet.folded.clear();
        sheet.drop_armed = None;
        self.stash_diff_reset = true;
        self.stash_detail_requested = None;
        self.stash_tree = None;
        self.stash_items_cache = None;
        self.stash_file_revision = self.stash_file_revision.wrapping_add(1);
        cx.notify();
    }

    /// The user picked another file of the selected stash; the shared diff
    /// pane drops the old find term and scroll before it draws the new patch.
    fn select_stash_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scroll_landing.clear();
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        if sheet.file == index {
            return;
        }
        sheet.file = index;
        self.stash_diff_reset = true;
        cx.notify();
    }

    fn request_stash_details(&mut self, hash: &str, cx: &mut Context<Self>) {
        if self.stash_detail_requested.as_deref() == Some(hash) {
            return;
        }
        let Some(folder) = self.store.read(cx).selected_repo.clone() else {
            return;
        };
        self.stash_detail_requested = Some(hash.to_string());
        let _ = self
            .store
            .read(cx)
            .net
            .send_blocking(NetCommand::GetStashDetails {
                folder: std::path::PathBuf::from(folder),
                hash: hash.to_string(),
            });
    }

    /// Sends the rail summaries, the selected detail and its selected file's
    /// patch exactly once per list/file, and never from a render loop.
    fn ensure_stash_requests(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.store.read(cx).selected_repo.clone() else {
            return;
        };
        let (generation, missing_summaries, selected, file_index) = {
            let store = self.store.read(cx);
            let Some(sheet) = self.stash_sheet.as_ref() else {
                return;
            };
            let missing: Vec<String> = if self.stash_summaries_for == Some(store.stashes_generation)
            {
                Vec::new()
            } else {
                store
                    .stashes
                    .iter()
                    .filter(|entry| !store.stash_summaries.contains_key(&entry.hash))
                    .map(|entry| entry.hash.clone())
                    .collect()
            };
            (
                store.stashes_generation,
                missing,
                sheet.selected.clone(),
                sheet.file,
            )
        };
        if self.stash_summaries_for != Some(generation) {
            self.stash_summaries_for = Some(generation);
            if !missing_summaries.is_empty() {
                let _ = self
                    .store
                    .read(cx)
                    .net
                    .send_blocking(NetCommand::GetStashSummaries {
                        folder: std::path::PathBuf::from(&folder),
                        hashes: missing_summaries,
                    });
            }
        }
        let Some(selected) = selected else {
            return;
        };
        let details_ready =
            self.store.read(cx).stash_details_for.as_deref() == Some(selected.as_str());
        if !details_ready {
            self.request_stash_details(&selected, cx);
            return;
        }
        let (hash, path) = {
            let store = self.store.read(cx);
            let Some(details) = store.stash_details.as_ref() else {
                return;
            };
            if details.hash != selected || details.files.is_empty() {
                return;
            }
            let index = file_index.min(details.files.len() - 1);
            (details.hash.clone(), details.files[index].path.clone())
        };
        let key = format!("{hash}|{path}");
        if self.stash_patches.contains_key(&key) || !self.stash_requests.insert(key) {
            return;
        }
        let _ = self
            .store
            .read(cx)
            .net
            .send_blocking(NetCommand::GetStashFilePatch {
                folder: std::path::PathBuf::from(folder),
                hash,
                path,
            });
    }

    /// Drains the patches the net thread finished; the request key retires
    /// with the answer so a failed/empty patch still becomes "No textual
    /// changes" instead of spinning forever.
    fn drain_stash_patches(&mut self, cx: &mut Context<Self>) {
        let patches = self
            .store
            .update(cx, |store, _| std::mem::take(&mut store.stash_file_patches));
        for (key, patch) in patches {
            self.stash_requests.remove(&key);
            self.stash_patches
                .insert(key, StoredPatch::new(patch.replace('\r', "")));
        }
    }

    /// Drops the working tree's find term and both diff scroll offsets before
    /// the sheet's pane draws a different stash or file in its place.
    fn reset_stash_diff_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_find_open = false;
        self.diff_find_query.clear();
        *self.diff_find_matches.borrow_mut() = None;
        *self.diff_find_cache.borrow_mut() = None;
        self.diff_find_cursor.set(0);
        self.diff_find_reveal.set(false);
        self.diff_find
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.reset_diff_scroll();
        self.diff_gate.borrow_mut().reset();
    }

    /// The selected stash's file tree, built once per OID.
    fn stash_file_tree(
        &mut self,
        details: &warp_station_core::model::GitStashDetails,
    ) -> Arc<file_tree::Tree> {
        if let Some((hash, tree)) = &self.stash_tree
            && *hash == details.hash
        {
            return tree.clone();
        }
        let tree = Arc::new(file_tree::Tree::build(
            details.files.iter().map(|file| file.path.as_str()),
        ));
        self.stash_tree = Some((details.hash.clone(), tree.clone()));
        if let Some(sheet) = self.stash_sheet.as_mut() {
            sheet.folded.clear();
        }
        self.stash_items_cache = None;
        self.stash_file_revision = self.stash_file_revision.wrapping_add(1);
        tree
    }

    /// The selected stash's visible file rows: its tree with the sheet's folds
    /// when `files.tree_view` is on, or the flat list when it is off.
    fn stash_file_items(
        &mut self,
        details: &warp_station_core::model::GitStashDetails,
    ) -> Rc<Vec<RailItem>> {
        if let Some((hash, tree_view, revision, items)) = &self.stash_items_cache
            && *hash == details.hash
            && *tree_view == self.tree_view
            && *revision == self.stash_file_revision
        {
            return items.clone();
        }
        let tree = self.stash_file_tree(details);
        let folded = self
            .stash_sheet
            .as_ref()
            .map(|sheet| sheet.folded.clone())
            .unwrap_or_default();
        let mut items = Vec::with_capacity(details.files.len() + 8);
        if self.tree_view {
            for row in tree.rows(&folded) {
                items.push(match row {
                    file_tree::Row::Folder {
                        path,
                        label,
                        count,
                        depth,
                        ..
                    } => RailItem::Folder(FolderItem {
                        path: path.into(),
                        label: label.into(),
                        count,
                        depth,
                    }),
                    file_tree::Row::File { index, depth, .. } => RailItem::File { index, depth },
                });
            }
        } else {
            items.extend((0..details.files.len()).map(|index| RailItem::File { index, depth: 0 }));
        }
        let items = Rc::new(items);
        self.stash_items_cache = Some((
            details.hash.clone(),
            self.tree_view,
            self.stash_file_revision,
            items.clone(),
        ));
        items
    }

    fn toggle_stash_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        if !sheet.folded.remove(path) {
            sheet.folded.insert(path.to_string());
        }
        self.stash_file_revision = self.stash_file_revision.wrapping_add(1);
        cx.notify();
    }

    /// Opens the inline composer above the rail/detail. The message box is
    /// emptied for the new attempt and takes the keyboard; the untracked
    /// switch starts on, the prototype's default.
    fn open_stash_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        sheet.composer_open = true;
        sheet.include_untracked = true;
        sheet.staged_only = false;
        sheet.drop_armed = None;
        self.stash_message
            .update(cx, |field, cx| field.set_value("", window, cx));
        let focus = self.stash_message.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_stash_composer(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        if !sheet.composer_open {
            return;
        }
        sheet.composer_open = false;
        self.stash_restore_sheet_focus = true;
        cx.notify();
    }

    fn toggle_stash_untracked(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        if !sheet.composer_open {
            return;
        }
        sheet.include_untracked = !sheet.include_untracked;
        cx.notify();
    }

    /// Switches the composer between every tracked change and the index only.
    fn set_stash_staged_only(&mut self, staged_only: bool, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        if !sheet.composer_open || sheet.staged_only == staged_only {
            return;
        }
        sheet.staged_only = staged_only;
        cx.notify();
    }

    /// Enter from the field and the composer's primary button both land here.
    /// Nothing is sent for a clean tree or while a git job holds the repo;
    /// otherwise the push is dispatched and the next reload picks the newest
    /// entry. The window-only field/focus cleanup waits for the next draw.
    fn submit_stash_composer(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_ref() else {
            return;
        };
        if !sheet.composer_open {
            return;
        }
        let staged_only = sheet.staged_only;
        let include_untracked = sheet.include_untracked && !staged_only;
        let (included, busy, newest_before) = {
            let store = self.store.read(cx);
            let (total, untracked, staged) = stash_change_counts(store.changes());
            let included = if staged_only {
                staged
            } else if include_untracked {
                total
            } else {
                total.saturating_sub(untracked)
            };
            (
                included,
                store.git_busy(),
                store.stashes.first().map(|entry| entry.hash.clone()),
            )
        };
        if included == 0 || busy {
            return;
        }
        let message = self.stash_message.read(cx).value().trim().to_string();
        if let Some(sheet) = self.stash_sheet.as_mut() {
            sheet.composer_open = false;
            sheet.drop_armed = None;
        }
        self.stash_message_clear = true;
        self.stash_restore_sheet_focus = true;
        self.stash_select_newest = true;
        self.stash_newest_before_push = newest_before;
        self.store.update(cx, |store, cx| {
            store.run_git(
                GitAction::StashPush {
                    message,
                    include_untracked,
                    staged_only,
                },
                cx,
            )
        });
        cx.notify();
    }

    fn arm_stash_drop(&mut self, hash: &str, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        sheet.drop_armed = Some(hash.to_string());
        cx.notify();
    }

    fn clear_stash_drop_armed(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.stash_sheet.as_mut() else {
            return;
        };
        if sheet.drop_armed.take().is_some() {
            cx.notify();
        }
    }

    /// Drop's first press arms it; the second press sends the verb. The arm
    /// belongs to one stash id and goes away with the sheet, a selection or a
    /// list reload.
    fn handle_stash_drop(&mut self, hash: String, cx: &mut Context<Self>) {
        let armed = self
            .stash_sheet
            .as_ref()
            .and_then(|sheet| sheet.drop_armed.as_deref())
            == Some(hash.as_str());
        if !armed {
            self.arm_stash_drop(&hash, cx);
            return;
        }
        self.clear_stash_drop_armed(cx);
        self.run_stash_verb(hash, StashVerb::Drop, cx);
    }

    /// Resolve the live `stash@{n}` from the OID at the click, not at the draw
    /// that rendered the button: a terminal or another verb may have shifted
    /// the reflog since. An id that left the list sends no verb; it reports the
    /// stale row and asks for a fresh list.
    fn run_stash_verb(&mut self, hash: String, verb: StashVerb, cx: &mut Context<Self>) {
        let reference = self
            .store
            .read(cx)
            .stashes
            .iter()
            .find(|entry| entry.hash == hash)
            .map(|entry| entry.reference.clone());
        let Some(reference) = reference else {
            let folder = self.store.read(cx).selected_repo.clone();
            self.store.update(cx, |store, cx| {
                store.notify_error("That stash is no longer on the list.");
                if let Some(folder) = folder {
                    let _ = store.net.send_blocking(NetCommand::LoadChanges {
                        folder: std::path::PathBuf::from(folder),
                    });
                }
                cx.notify();
            });
            return;
        };
        let action = match verb {
            StashVerb::Restore => GitAction::StashPop { hash, reference },
            StashVerb::Apply => GitAction::StashApply { hash, reference },
            StashVerb::Drop => GitAction::StashDrop { hash, reference },
        };
        self.clear_stash_drop_armed(cx);
        self.store.update(cx, |store, cx| store.run_git(action, cx));
    }

    /// Closes the branch picker from an outside click or Escape. Returns
    /// whether it was actually open so the window can stop propagating.
    pub fn dismiss_branch_menu(&mut self, cx: &mut Context<Self>) -> bool {
        self.branch_picker.update(cx, FilteredPicker::dismiss)
    }

    /// Closes the view's pointer and picker menus; an outside press, Escape
    /// and the window's own dismissal all land here.
    pub fn dismiss_menus(&mut self, cx: &mut Context<Self>) -> bool {
        let mut open = self.dismiss_branch_menu(cx);
        if self.commit_menu.take().is_some() {
            open = true;
            cx.notify();
        }
        if self.file_menu.take().is_some() {
            open = true;
            cx.notify();
        }
        if self.commit_options.take().is_some() {
            self.amend_armed = false;
            open = true;
            cx.notify();
        }
        open
    }

    /// Escape: the view's menus first, then an expanded diff restores. An
    /// outside press uses `dismiss_menus` alone, so clicking inside the
    /// expanded diff must never collapse it.
    pub fn dismiss_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dismiss_menus(cx) {
            return true;
        }
        if self.diff_expanded {
            self.diff_expanded = false;
            cx.notify();
            return true;
        }
        false
    }

    fn close_commit_menu(&mut self, cx: &mut Context<Self>) {
        if self.commit_menu.take().is_some() {
            cx.notify();
        }
    }

    fn close_file_menu(&mut self, cx: &mut Context<Self>) {
        if self.file_menu.take().is_some() {
            cx.notify();
        }
    }

    /// A right press on a Changes row, or the Menu key on the cursor row: a
    /// file row becomes the selection (the diff follows, as a left press
    /// does), a folder row takes the cursor without folding, and then the
    /// row's verb card opens at `at`. The other pointer cards close so only
    /// one can be up.
    fn open_file_menu(
        &mut self,
        target: ChangesTarget,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target.folder {
            self.file_cursor = Some(RowKey {
                path: target.path.clone(),
                staged: target.staged,
                folder: true,
            });
            cx.notify();
        } else {
            self.select_file(&target.path, target.staged, cx);
        }
        self.dismiss_branch_menu(cx);
        self.commit_menu = None;
        self.commit_options = None;
        self.amend_armed = false;
        self.file_menu = Some(FileMenu { target, at });
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// The Changes row's verb card over the list: a header names the row,
    /// then the table's verbs in order. A verb the table marks irreversible
    /// arms on the first press and runs on the second (its row then reads
    /// "Confirm discard"); anything else runs at once. Running a row, a press
    /// outside or Escape closes the card and gives the keys back to the list.
    fn render_file_menu(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.file_menu.clone()?;
        let target = menu.target.clone();
        // the row must still exist in its section: a snapshot that moved or
        // removed it closes the card instead of acting on a row nobody sees
        let still_there = match self.groups_cache.as_ref() {
            None => false,
            Some((_, files)) => {
                if target.folder {
                    self.items_cache.as_ref().is_some_and(|(_, _, items)| {
                        items.iter().any(|item| match (target.staged, item) {
                            (true, ChangeListItem::StagedFolder(folder)) => {
                                folder.path.as_ref() == target.path.as_str()
                            }
                            (false, ChangeListItem::UnstagedFolder(folder)) => {
                                folder.path.as_ref() == target.path.as_str()
                            }
                            _ => false,
                        })
                    })
                } else if target.staged {
                    files.groups.0.iter().any(|file| file.path == target.path)
                } else {
                    files.groups.1.iter().any(|file| file.path == target.path)
                }
            }
        };
        if !still_there {
            self.file_menu = None;
            return None;
        }

        let at = menu.at;
        let header = if target.folder {
            format!("{} ({})", target.label, target.files_word())
        } else {
            target.path.clone()
        };
        let mut card = crate::ui::pull_request::menu_shell("file-row-menu");
        card = card.child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(header),
        );
        for verb in target.verbs() {
            if verb == ChangesVerb::Discard {
                card = card.child(crate::ui::pull_request::menu_divider());
            }
            let spec = verb.spec(&target);
            let store = self.store.clone();
            let view = cx.entity();
            let target = target.clone();
            let row = spec.id;
            card = card.child(
                spec.menu_row(row, theme::font_control(), move |_, window, cx| {
                    verb.run(&store, &view, &target, cx);
                    view.update(cx, |this, cx| {
                        this.close_file_menu(cx);
                        window.focus(&this.file_focus, cx);
                    });
                }),
            );
        }
        let close = {
            let view = cx.entity();
            move |_: &gpui::MouseDownEvent, window: &mut Window, cx: &mut gpui::App| {
                view.update(cx, |this, cx| {
                    this.close_file_menu(cx);
                    window.focus(&this.file_focus, cx);
                });
            }
        };
        let catcher = div()
            .id("file-row-menu-catcher")
            .debug_selector(|| "file-row-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_file_menu(cx);
                    window.focus(&this.file_focus, cx);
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
        // deferred, after the list and the diff it hangs over
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }

    /// The Menu key / `Shift+F10` on the file list: the cursor row's card
    /// opens at the row (not at a pointer that is not there).
    fn open_cursor_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let rows = self.cursor_rows(cx);
        let Some(ix) = self.cursor_row_index(&rows) else {
            return false;
        };
        let row = rows[ix].key.clone();
        let Some(at) = self
            .file_row_bounds
            .borrow()
            .get(&row)
            .map(|bounds| bounds.origin)
        else {
            return false;
        };
        let target = if row.folder {
            let Some(folder) = self.folder_item(&row.path, row.staged) else {
                return false;
            };
            ChangesTarget::folder(&folder, row.staged)
        } else {
            ChangesTarget::file(&row.path, row.staged)
        };
        self.open_file_menu(target, at, window, cx);
        true
    }

    /// The folder row's display data from the built item list, when it is
    /// visible in its section.
    fn folder_item(&self, path: &str, staged: bool) -> Option<FolderItem> {
        let (_, _, items) = self.items_cache.as_ref()?;
        items.iter().find_map(|item| match (staged, item) {
            (true, ChangeListItem::StagedFolder(folder)) if folder.path.as_ref() == path => {
                Some(folder.clone())
            }
            (false, ChangeListItem::UnstagedFolder(folder)) if folder.path.as_ref() == path => {
                Some(folder.clone())
            }
            _ => None,
        })
    }

    fn close_commit_options(&mut self, cx: &mut Context<Self>) {
        let had_menu = self.commit_options.take().is_some();
        let was_armed = std::mem::take(&mut self.amend_armed);
        if had_menu || was_armed {
            cx.notify();
        }
    }

    fn open_commit_options(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_branch_menu(cx);
        self.commit_menu = None;
        self.amend_armed = false;
        self.commit_options = Some(at);
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// A right press on a history row: the row becomes the list's selection
    /// (the drill-down the left click runs) and its card opens at the pointer.
    fn open_commit_menu(
        &mut self,
        hash: &str,
        short: &str,
        subject: &str,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drill_commit(hash, cx);
        self.dismiss_branch_menu(cx);
        self.commit_menu = Some(CommitMenu {
            hash: hash.to_string(),
            short: short.to_string(),
            subject: subject.to_string(),
            at,
        });
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// The history row's card over a scrim: a press anywhere else or Escape
    /// takes it down, a row runs its action and closes it. Checkout and Revert
    /// stay in the detail's two-click verbs: a dismiss-on-click card cannot
    /// carry an armed action.
    fn render_commit_menu(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.commit_menu.clone()?;
        // the row left the list under it (a reload, a repo switch): take the
        // card down instead of acting on a commit that is gone
        if !self
            .store
            .read(cx)
            .history()
            .iter()
            .any(|commit| commit.hash == menu.hash)
        {
            self.commit_menu = None;
            return None;
        }
        let mut card = crate::ui::pull_request::menu_shell("commit-row-menu");
        card = card.child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(format!("{} · {}", menu.short, menu.subject)),
        );

        let sha_hash = menu.hash.clone();
        let sha_short = menu.short.clone();
        let sha_store = self.store.clone();
        let sha_view = cx.entity();
        card = card.child(crate::ui::pull_request::menu_item(
            "commit-row-menu-copy-sha",
            "icons/icon-copy.svg",
            "Copy SHA",
            true,
            move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(sha_hash.clone()));
                sha_store.update(cx, |store, cx| {
                    store.notify_success(format!("Copied {sha_short} to clipboard"));
                    cx.notify();
                });
                sha_view.update(cx, |view, cx| view.close_commit_menu(cx));
            },
        ));

        let subject = menu.subject.clone();
        let subject_store = self.store.clone();
        let subject_view = cx.entity();
        card = card.child(crate::ui::pull_request::menu_item(
            "commit-row-menu-copy-subject",
            "icons/icon-copy.svg",
            "Copy subject",
            true,
            move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(subject.clone()));
                subject_store.update(cx, |store, cx| {
                    store.notify_success("Subject copied");
                    cx.notify();
                });
                subject_view.update(cx, |view, cx| view.close_commit_menu(cx));
            },
        ));

        let close = {
            let this = cx.entity();
            move |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |view, cx| view.close_commit_menu(cx));
            }
        };
        let catcher = div()
            .id("commit-row-menu-catcher")
            .debug_selector(|| "commit-row-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_commit_menu(cx);
                    cx.stop_propagation();
                }
            }))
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
        // deferred, after the list and the drill-down it hangs over
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }

    /// The commit card's overflow card: the destructive tip rewrite lives
    /// behind the kebab instead of competing with Commit for the primary row.
    /// The first press arms the amend, the second confirms it with the box's
    /// text; the card stays up for the two-step confirmation.
    fn render_commit_options(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let at = self.commit_options?;
        let Some(head) = self.store.read(cx).head_commit_message() else {
            self.commit_options = None;
            self.amend_armed = false;
            return None;
        };
        let subject = head.lines().next().unwrap_or("").to_string();
        let armed = self.amend_armed;
        let mut card = crate::ui::pull_request::menu_shell("commit-options-menu");
        card = card.child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(if armed {
                    format!("Rewrites: {subject}")
                } else {
                    "Commit options".to_string()
                }),
        );
        let store = self.store.clone();
        let message = self.commit_message.clone();
        let view = cx.entity();
        card = card.child(crate::ui::pull_request::menu_item(
            "commit-options-amend",
            "icons/icon-undo.svg",
            if armed {
                "Confirm amend"
            } else {
                "Amend last commit"
            },
            true,
            move |_, _, cx| {
                if armed {
                    let text = message.read(cx).value().to_string();
                    if !text.trim().is_empty() {
                        store.update(cx, |s, cx| s.run_git(GitAction::Amend(text.clone()), cx));
                    }
                    view.update(cx, |this, cx| {
                        this.amend_armed = false;
                        this.close_commit_options(cx);
                    });
                } else {
                    view.update(cx, |this, cx| {
                        this.amend_armed = true;
                        cx.notify();
                    });
                }
            },
        ));
        let close = {
            let this = cx.entity();
            move |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |view, cx| view.close_commit_options(cx));
            }
        };
        let catcher = div()
            .id("commit-options-catcher")
            .debug_selector(|| "commit-options-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_commit_options(cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, close.clone())
            .on_mouse_down(MouseButton::Right, close)
            .child(
                gpui::anchored()
                    .anchor(gpui::Anchor::BottomRight)
                    .position(at)
                    .offset(gpui::point(px(0.), px(-6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }

    /// Folds or unfolds one of the file list's sections.
    fn toggle_section(&mut self, section: FileSection, cx: &mut Context<Self>) {
        match section {
            FileSection::Staged => self.staged_collapsed = !self.staged_collapsed,
            FileSection::Unstaged => self.unstaged_collapsed = !self.unstaged_collapsed,
        }
        // a folded section has no rows: the built item list must move with it
        self.list_revision = self.list_revision.wrapping_add(1);
        cx.notify();
    }

    /// Opens the history list, loading it once per selection.
    pub fn open_history(&mut self, cx: &mut Context<Self>) {
        let needs_load = self.store.read(cx).history().is_empty();
        self.history_open = true;
        self.diff_expanded = false;
        self.drilled_commit = None;
        self.history_explicit = false;
        self.standalone_detail_requested = None;
        self.commit_file = 0;
        self.reset_commit_rail();
        if needs_load && let Some(folder) = self.store.read(cx).selected_repo.clone() {
            self.store.update(cx, |store, cx| {
                store.start_history_pass();
                cx.notify();
            });
            let _ = self
                .store
                .read(cx)
                .net
                .send_blocking(NetCommand::LoadHistory {
                    folder: std::path::PathBuf::from(folder),
                });
        }
        cx.notify();
    }

    /// Drills into one commit's detail.
    pub fn drill_commit(&mut self, hash: &str, cx: &mut Context<Self>) {
        self.set_drilled_commit(hash, true, cx);
    }

    /// The newest commit stands in for the History list until the user picks
    /// a commit; it is shown but not treated as the user's selection.
    fn auto_drill_commit(&mut self, hash: &str, cx: &mut Context<Self>) {
        self.set_drilled_commit(hash, false, cx);
    }

    fn set_drilled_commit(&mut self, hash: &str, explicit: bool, cx: &mut Context<Self>) {
        self.history_explicit = explicit;
        self.drilled_commit = Some(hash.to_string());
        self.commit_file = 0;
        // the destructive verbs are armed for one commit; a different commit
        // must never inherit the confirmation
        self.detail_armed = None;
        self.reset_commit_rail();
        if let Some(folder) = self.store.read(cx).selected_repo.clone() {
            let _ = self
                .store
                .read(cx)
                .net
                .send_blocking(NetCommand::GetCommitDetails {
                    folder: std::path::PathBuf::from(folder),
                    hash: hash.to_string(),
                });
        }
        cx.notify();
    }

    /// Renders the History tab's commit detail outside the full tab: the New
    /// pull request form embeds it for its preview commits, so one reads
    /// exactly like History's drill-down. `meta` supplies the subject, author
    /// and age when the History list has not loaded this commit.
    pub fn render_standalone_commit_detail(
        &mut self,
        hash: &str,
        meta: Option<CommitMeta>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        for (key, patch) in self.store.update(cx, |store, _| {
            std::mem::take(&mut store.embedded_commit_patches)
        }) {
            self.detail_requests.remove(&key);
            self.detail_patches
                .insert(key, StoredPatch::new(patch.replace('\r', "")));
        }
        let details = self.store.read(cx).commit_details.clone();
        let matches = details
            .as_ref()
            .is_some_and(|details| details.hash.starts_with(&hash[..hash.len().min(7)]));
        if matches {
            self.standalone_detail_requested = None;
        }
        if self.drilled_commit.as_deref() != Some(hash)
            || (!matches && self.standalone_detail_requested.as_deref() != Some(hash))
        {
            self.standalone_detail_requested = Some(hash.to_string());
            self.drill_commit(hash, cx);
        }
        self.ensure_commit_file_selected(cx);
        let details = self.store.read(cx).commit_details.clone();
        self.render_commit_detail(hash.to_string(), meta, details, window, cx)
    }

    /// Whether the diff is currently filling the active tab. An embedded
    /// detail uses this to hide the host's own lists while it is expanded.
    pub fn is_diff_expanded(&self) -> bool {
        self.diff_expanded
    }

    /// Restores the normal layout, returning whether it was expanded.
    pub fn collapse_diff(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.diff_expanded {
            return false;
        }
        self.diff_expanded = false;
        cx.notify();
        true
    }

    /// Asks for one commit file's patch, once per key.
    fn request_commit_patch(&mut self, hash: &str, path: &str, cx: &mut Context<Self>) {
        let key = format!("{hash}|{path}");
        if self.detail_patches.contains_key(&key) {
            return;
        }
        let Some(folder) = self.store.read(cx).selected_repo.clone() else {
            return;
        };
        if !self.detail_requests.insert(key) {
            return;
        }
        let _ = self
            .store
            .read(cx)
            .net
            .send_blocking(NetCommand::GetCommitFilePatch {
                folder: std::path::PathBuf::from(folder),
                hash: hash.to_string(),
                path: path.to_string(),
            });
    }

    /// Selects one file on the drilled commit's rail and loads its diff.
    fn select_commit_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scroll_landing.clear();
        self.commit_file = index;
        let path = self
            .store
            .read(cx)
            .commit_details
            .as_ref()
            .and_then(|details| details.files.get(index))
            .map(|file| file.path.clone());
        if let Some(path) = path {
            self.commit_cursor = Some(RailKey {
                path,
                folder: false,
            });
        }
        self.ensure_commit_file_selected(cx);
        cx.notify();
    }

    /// Drops the rail's per-commit state: its cursor, its folds and its tree.
    fn reset_commit_rail(&mut self) {
        self.commit_cursor = None;
        self.commit_folded.clear();
        self.commit_tree = None;
        self.commit_items_cache = None;
        self.commit_rail_revision = self.commit_rail_revision.wrapping_add(1);
    }

    /// Keeps the drilled commit's rail selection on a live file: the first
    /// one stands in until the user picks another, and the patch it needs is
    /// put on the wire here (renders stay idempotent).
    fn ensure_commit_file_selected(&mut self, cx: &mut Context<Self>) {
        let Some(hash) = self.drilled_commit.clone() else {
            return;
        };
        let (detail_hash, path) = {
            let store = self.store.read(cx);
            let Some(details) = store.commit_details.as_ref() else {
                return;
            };
            if !details.hash.starts_with(&hash[..hash.len().min(7)]) {
                return;
            }
            if details.files.is_empty() {
                self.commit_file = 0;
                return;
            }
            if self.commit_file >= details.files.len() {
                self.commit_file = 0;
            }
            (
                details.hash.clone(),
                details.files[self.commit_file].path.clone(),
            )
        };
        self.request_commit_patch(&detail_hash, &path, cx);
    }

    /// The rail's tree for one commit, built once per commit hash.
    fn commit_rail_tree(
        &mut self,
        details: &warp_station_core::model::GitCommitDetails,
    ) -> std::sync::Arc<file_tree::Tree> {
        if let Some((hash, tree)) = &self.commit_tree
            && *hash == details.hash
        {
            return tree.clone();
        }
        let tree = std::sync::Arc::new(file_tree::Tree::build(
            details.files.iter().map(|file| file.path.as_str()),
        ));
        self.commit_tree = Some((details.hash.clone(), tree.clone()));
        self.commit_cursor = None;
        self.commit_folded.clear();
        self.commit_items_cache = None;
        self.commit_rail_revision = self.commit_rail_revision.wrapping_add(1);
        tree
    }

    /// The rail's visible items: the commit's tree, or the flat list when the
    /// app-wide switch is off.
    fn commit_rail_items(
        &mut self,
        details: &warp_station_core::model::GitCommitDetails,
    ) -> Rc<Vec<RailItem>> {
        let tree = self.commit_rail_tree(details);
        if let Some((hash, tree_view, revision, items)) = &self.commit_items_cache
            && *hash == details.hash
            && *tree_view == self.tree_view
            && *revision == self.commit_rail_revision
        {
            return items.clone();
        }
        let mut items = Vec::with_capacity(details.files.len() + 8);
        if self.tree_view {
            for row in tree.rows(&self.commit_folded) {
                items.push(match row {
                    file_tree::Row::Folder {
                        path,
                        label,
                        count,
                        depth,
                        ..
                    } => RailItem::Folder(FolderItem {
                        path: path.into(),
                        label: label.into(),
                        count,
                        depth,
                    }),
                    file_tree::Row::File { index, depth, .. } => RailItem::File { index, depth },
                });
            }
        } else {
            items.extend((0..details.files.len()).map(|index| RailItem::File { index, depth: 0 }));
        }
        let items = Rc::new(items);
        self.commit_items_cache = Some((
            details.hash.clone(),
            self.tree_view,
            self.commit_rail_revision,
            items.clone(),
        ));
        items
    }

    /// Every row the rail's cursor can land on, in item order.
    fn commit_rail_rows(&mut self, cx: &mut Context<Self>) -> Vec<RailRow> {
        let Some(details) = self.store.read(cx).commit_details.clone() else {
            return Vec::new();
        };
        let items = self.commit_rail_items(&details);
        let mut rows = Vec::with_capacity(items.len());
        for (item_ix, item) in items.iter().enumerate() {
            match item {
                RailItem::Folder(folder) => rows.push(RailRow {
                    item_ix,
                    depth: folder.depth,
                    key: RailKey {
                        path: folder.path.to_string(),
                        folder: true,
                    },
                    index: None,
                }),
                RailItem::File { index, depth } => {
                    let Some(file) = details.files.get(*index) else {
                        continue;
                    };
                    rows.push(RailRow {
                        item_ix,
                        depth: *depth,
                        key: RailKey {
                            path: file.path.clone(),
                            folder: false,
                        },
                        index: Some(*index),
                    });
                }
            }
        }
        rows
    }

    fn commit_cursor_index(&self, rows: &[RailRow]) -> Option<usize> {
        let cursor = self.commit_cursor.as_ref()?;
        rows.iter().position(|row| &row.key == cursor)
    }

    /// Steps the rail's cursor: a file row selects its diff, a folder row only
    /// moves the cursor.
    fn move_commit_cursor(&mut self, key: list_nav::ListKey, cx: &mut Context<Self>) {
        let rows = self.commit_rail_rows(cx);
        if rows.is_empty() {
            return;
        }
        let current = self.commit_cursor_index(&rows);
        let Some(next) = list_nav::step(current, rows.len(), key, list_nav::DEFAULT_PAGE) else {
            return;
        };
        let item_ix = rows[next].item_ix;
        let cursor = rows[next].key.clone();
        let index = rows[next].index;
        self.commit_cursor = Some(cursor);
        if let Some(index) = index {
            self.select_commit_file(index, cx);
        } else {
            cx.notify();
        }
        self.commit_rail_scroll
            .scroll_to_item(item_ix, ScrollStrategy::Nearest);
    }

    /// `Left` on a folder row of the rail: fold it, or step to its parent.
    fn collapse_commit_or_parent(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.commit_rail_rows(cx);
        let Some(ix) = self.commit_cursor_index(&rows) else {
            return false;
        };
        let depth = rows[ix].depth;
        let row = &rows[ix];
        if !row.key.folder {
            return false;
        }
        if !self.commit_folded.contains(&row.key.path) {
            self.commit_folded.insert(row.key.path.clone());
            self.commit_rail_revision = self.commit_rail_revision.wrapping_add(1);
            cx.notify();
            return true;
        }
        if let Some(parent) = rows[..ix]
            .iter()
            .rev()
            .find(|candidate| candidate.depth < depth)
        {
            self.commit_cursor = Some(parent.key.clone());
            self.commit_rail_scroll
                .scroll_to_item(parent.item_ix, ScrollStrategy::Nearest);
            cx.notify();
        }
        true
    }

    /// `Right` on a folder row of the rail: unfold it, or step to its first
    /// child.
    fn expand_commit_or_child(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.commit_rail_rows(cx);
        let Some(ix) = self.commit_cursor_index(&rows) else {
            return false;
        };
        let depth = rows[ix].depth;
        let row = &rows[ix];
        if !row.key.folder {
            return false;
        }
        if self.commit_folded.remove(&row.key.path) {
            self.commit_rail_revision = self.commit_rail_revision.wrapping_add(1);
            cx.notify();
            return true;
        }
        if let Some(child) = rows.get(ix + 1).filter(|candidate| candidate.depth > depth) {
            self.commit_cursor = Some(child.key.clone());
            self.commit_rail_scroll
                .scroll_to_item(child.item_ix, ScrollStrategy::Nearest);
            cx.notify();
        }
        true
    }

    /// `Enter` on a folder row of the rail folds or unfolds it; a file row
    /// stays unhandled.
    fn toggle_commit_folder_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.commit_rail_rows(cx);
        let Some(ix) = self.commit_cursor_index(&rows) else {
            return false;
        };
        if !rows[ix].key.folder {
            return false;
        }
        let path = rows[ix].key.path.clone();
        self.toggle_commit_folder(&path, cx);
        true
    }

    fn toggle_commit_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.commit_folded.remove(path) {
            self.commit_folded.insert(path.to_string());
        }
        self.commit_rail_revision = self.commit_rail_revision.wrapping_add(1);
        cx.notify();
    }

    /// The rail's keys: a folder row owns `Left`/`Right`/`Enter`; the arrow
    /// walk crosses every visible row, and a file row leaves `Left`/`Right` to
    /// the pane move.
    fn handle_commit_rail_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.modifiers.modified() {
            // `Shift+Tab` is the left pane move, not a row key: let it through
            // while shifted arrows still belong to the list.
            if let Some(dir) = pane_nav::direction(event) {
                return self
                    .pane_nav
                    .move_from(&self.commit_rail_focus, dir, window, cx);
            }
            return false;
        }
        if let Some(key) = list_nav::list_key(event) {
            match key {
                list_nav::ListKey::Left => {
                    if self.collapse_commit_or_parent(cx) {
                        return true;
                    }
                }
                list_nav::ListKey::Right => {
                    if self.expand_commit_or_child(cx) {
                        return true;
                    }
                }
                list_nav::ListKey::Enter => return self.toggle_commit_folder_cursor(cx),
                list_nav::ListKey::Up
                | list_nav::ListKey::Down
                | list_nav::ListKey::Home
                | list_nav::ListKey::End
                | list_nav::ListKey::PageUp
                | list_nav::ListKey::PageDown => {
                    self.move_commit_cursor(key, cx);
                    return true;
                }
                _ => {}
            }
        }
        if let Some(dir) = pane_nav::direction(event) {
            return self
                .pane_nav
                .move_from(&self.commit_rail_focus, dir, window, cx);
        }
        false
    }

    /// Shows a file's diff, loading its patch the first time. A press selects
    /// the row.
    fn click_file(
        &mut self,
        path: &str,
        staged: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_file(path, staged, cx);
    }

    fn select_file(&mut self, path: &str, staged: bool, cx: &mut Context<Self>) {
        self.scroll_landing.clear();
        let key = (path.to_string(), staged);
        self.selected_file = Some(key.clone());
        self.file_cursor = Some(RowKey {
            path: path.to_string(),
            staged,
            folder: false,
        });
        if let Some(folder) = self.store.read(cx).selected_repo.clone() {
            self.file_by_repo.insert(folder, key);
        }
        self.request_change_patch(path, staged, cx);
        cx.notify();
    }

    /// Asks for one file's patch, once per file: a snapshot change re-asks
    /// after the patch cache is cleared, a re-selection asks nothing.
    fn request_change_patch(&mut self, path: &str, staged: bool, cx: &mut Context<Self>) {
        let key = (path.to_string(), staged);
        if self.patches.contains_key(&key) {
            return;
        }
        let Some(folder) = self.store.read(cx).selected_repo.clone() else {
            return;
        };
        let _ = self
            .store
            .read(cx)
            .net
            .send_blocking(NetCommand::GetChangePatch {
                folder: std::path::PathBuf::from(folder),
                path: path.to_string(),
                staged,
            });
    }

    /// Keeps the cursor on its row across a snapshot: a staged file moves to
    /// the staged tree, a folder that emptied falls away, and a row that left
    /// both lists leaves the cursor unset.
    fn reconcile_cursor(&mut self) {
        let Some(files) = self.groups_cache.as_ref().map(|(_, files)| files.clone()) else {
            return;
        };
        let Some(key) = self.file_cursor.clone() else {
            return;
        };
        let (here, there, here_tree, there_tree) = if key.staged {
            (
                &files.groups.0,
                &files.groups.1,
                &files.staged_tree,
                &files.unstaged_tree,
            )
        } else {
            (
                &files.groups.1,
                &files.groups.0,
                &files.unstaged_tree,
                &files.staged_tree,
            )
        };
        let present = if key.folder {
            here_tree.contains_folder(&key.path)
        } else {
            here.iter().any(|file| file.path == key.path)
        };
        if present {
            return;
        }
        let moved = if key.folder {
            there_tree.contains_folder(&key.path)
        } else {
            there.iter().any(|file| file.path == key.path)
        };
        self.file_cursor = moved.then_some(RowKey {
            staged: !key.staged,
            ..key
        });
    }

    /// Follows the selected file into the other section when a snapshot moved
    /// it, so staging (or unstaging) a file keeps the diff on that path instead
    /// of jumping to the section's first file.
    fn follow_selected_file(&mut self, files: &FileGroups, cx: &mut Context<Self>) {
        let Some((path, staged)) = self.selected_file.clone() else {
            return;
        };
        let exists = |side: bool| {
            let side = if side {
                &files.groups.0
            } else {
                &files.groups.1
            };
            side.iter().any(|file| file.path == path)
        };
        if exists(staged) || !exists(!staged) {
            return;
        }
        let moved = (path, !staged);
        self.selected_file = Some(moved.clone());
        // the repository remembers the row it was left on
        if let Some(folder) = self.store.read(cx).selected_repo.clone() {
            self.file_by_repo.insert(folder, moved);
        }
    }

    /// Reports the selection this view is showing to the store, so the
    /// repo-level web links resolve against the same file and drilled commit
    /// at click time. The visible list is the source of truth: a retained
    /// selection that has left the list is not reported.
    fn sync_web_context(&self, cx: &mut Context<Self>) {
        let changes_file = self
            .selected_file
            .as_ref()
            .filter(|(path, staged)| {
                self.groups_cache.as_ref().is_some_and(|(_, files)| {
                    let side = if *staged {
                        &files.groups.0
                    } else {
                        &files.groups.1
                    };
                    side.iter().any(|file| &file.path == path)
                })
            })
            .map(|(path, _)| path.clone());
        let history_commit = self
            .history_explicit
            .then(|| self.drilled_commit.clone())
            .flatten();
        let history_file = history_commit.as_ref().and_then(|hash| {
            let store = self.store.read(cx);
            let details = store.commit_details.as_ref()?;
            if !details.hash.starts_with(&hash[..hash.len().min(7)]) {
                return None;
            }
            details
                .files
                .get(self.commit_file)
                .map(|file| file.path.clone())
        });
        self.store.update(cx, |store, _| {
            store.set_web_selection(changes_file, history_commit, history_file);
        });
    }

    /// Keeps a live row selected: the first file stands in until the user picks
    /// another, and again when the selected one leaves the lists.
    fn ensure_file_selected(&mut self, groups: &GroupedFiles, cx: &mut Context<Self>) {
        let (staged, unstaged) = groups;
        let live = self
            .selected_file
            .as_ref()
            .is_some_and(|(path, is_staged)| {
                let side = if *is_staged { staged } else { unstaged };
                side.iter().any(|file| &file.path == path)
            });
        if live {
            return;
        }
        self.selected_file = None;
        // each repository keeps the file it was left on
        let kept = self
            .store
            .read(cx)
            .selected_repo
            .as_ref()
            .and_then(|folder| self.file_by_repo.get(folder))
            .filter(|(path, is_staged)| {
                let side = if *is_staged { staged } else { unstaged };
                side.iter().any(|file| &file.path == path)
            })
            .cloned();
        let first = kept
            .or_else(|| unstaged.first().map(|file| (file.path.clone(), false)))
            .or_else(|| staged.first().map(|file| (file.path.clone(), true)));
        if let Some((path, is_staged)) = first {
            self.select_file(&path, is_staged, cx);
        }
    }
}

impl Render for ChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        self.sync_repo_reset(window, cx);
        self.sync_stash_sheet(cx);
        // the shared diff's find/scroll belongs to one pane: a sheet selection
        // and its close both ask for this reset, even while the sheet is gone
        if std::mem::take(&mut self.stash_diff_reset) {
            self.reset_stash_diff_state(window, cx);
        }
        // the stopped operation's session feeds both the conflict banner and
        // the merge editor; loading it here keeps them on one answer
        self.store
            .update(cx, |store, cx| store.ensure_merge_loaded(cx));
        // the switch is app-wide: a change from the head must reach the rows on
        // this same draw
        let tree_view = self.store.read(cx).tree_view();
        if tree_view != self.tree_view {
            self.tree_view = tree_view;
            self.list_revision = self.list_revision.wrapping_add(1);
        }
        // the History tab and the Changes tab are this one view
        let want_history =
            self.store.read(cx).active_detail_tab() == crate::store::WorkspaceTab::History;
        if want_history && self.stash_sheet.is_some() {
            self.stash_sheet = None;
        }
        if want_history != self.history_open {
            // the commit card (and its overflow) belongs to the Changes body
            self.commit_options = None;
            self.file_menu = None;
            self.amend_armed = false;
            if want_history {
                self.open_history(cx);
            } else {
                self.history_open = false;
                self.drilled_commit = None;
                self.history_explicit = false;
                self.standalone_detail_requested = None;
                self.commit_menu = None;
                // an armed verb belonged to the commit that is leaving the pane
                self.detail_armed = None;
            }
        }
        // the filter's own window operations are drained here, where the
        // window is: a reset or a clear only asks, the draw runs it
        if std::mem::take(&mut self.history_filter_clear) {
            self.history_filter
                .update(cx, |field, cx| field.set_value("", window, cx));
            self.history_query.clear();
            self.history_query_key.clear();
            self.history_cache_key = (0, chrono::NaiveDate::MIN);
            self.history_rows.clear();
            self.history_items.clear();
            self.history_list_key = (0, 0);
        }
        if std::mem::take(&mut self.history_return_focus) {
            window.focus(&self.history_focus, cx);
        }
        // drain freshly loaded patches + the commit wand's draft; patches are
        // \r-stripped once here so the diff renderer never rewrites the text
        // per render
        if let Some((path, staged, patch)) = self
            .store
            .update(cx, |store, _| store.change_patch_result.take())
        {
            self.patches
                .insert((path, staged), StoredPatch::new(patch.replace('\r', "")));
        }
        // a settled commit empties the message box (before the draft drain so
        // a wand draft landing in the same pass survives)
        if self.store.update(cx, |store, _| {
            std::mem::take(&mut store.commit_message_clear)
        }) {
            // the message is in git now: the repo's parked draft goes with it
            if let Some(folder) = self.loaded_for.clone() {
                self.commit_drafts.remove(&folder);
            }
            self.commit_message
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        if let Some(draft) = self
            .store
            .update(cx, |store, _| store.commit_message_draft.take())
        {
            let draft = draft.trim().to_string();
            self.commit_message
                .update(cx, |state, cx| state.set_value(draft.as_str(), window, cx));
        }
        for (key, patch) in self.store.update(cx, |store, _| {
            std::mem::take(&mut store.commit_file_patches)
        }) {
            self.detail_requests.remove(&key);
            self.detail_patches
                .insert(key, StoredPatch::new(patch.replace('\r', "")));
        }

        let (generation, busy) = {
            let store = self.store.read(cx);
            (store.changes_generation(), store.git_busy())
        };
        if self
            .groups_cache
            .as_ref()
            .is_none_or(|(g, _)| *g != generation)
        {
            // the snapshot is cloned into the groups anyway; cloning it once
            // more first would copy a ten-thousand-file tree for nothing
            let groups = {
                let store = self.store.read(cx);
                store
                    .changes()
                    .map(|snapshot| snapshot.change_groups())
                    .unwrap_or_default()
            };
            let unstaged_paths = Rc::new(
                groups
                    .1
                    .iter()
                    .map(|file| file.path.clone())
                    .collect::<Vec<_>>(),
            );
            let staged_tree =
                file_tree::Tree::build(groups.0.iter().map(|file| file.path.as_str()));
            let unstaged_tree =
                file_tree::Tree::build(groups.1.iter().map(|file| file.path.as_str()));
            self.groups_cache = Some((
                generation,
                Rc::new(FileGroups {
                    groups,
                    unstaged_paths,
                    staged_tree,
                    unstaged_tree,
                }),
            ));
            let snapshot = self.groups_cache.as_ref().map(|(_, files)| files.clone());
            if let Some(files) = &snapshot {
                self.follow_selected_file(files, cx);
            }
            self.items_cache = None;
            self.reconcile_cursor();
            // a new snapshot can add or drop files under an armed discard-all,
            // so the arming never outlives the tree it was given for
            self.amend_armed = false;
            // a new snapshot means the fetched patches may be stale
            self.patches.clear();
            if let Some((path, staged)) = self.selected_file.clone() {
                self.request_change_patch(&path, staged, cx);
            }
        }
        // the drilled commit's selected file and patch load independent of the
        // working-tree groups; the History return below must happen after this
        // so its rail still selects/loads the file it shows
        self.ensure_commit_file_selected(cx);
        self.sync_web_context(cx);
        if self.history_open {
            if !self.diff_expanded {
                self.pane_nav.register(&self.history_focus);
            }
            return div()
                .size_full()
                .flex()
                .flex_col()
                .min_h_0()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(self.render_history(window, cx)),
                )
                // the row card paints over the list and the drill-down
                .children(self.render_commit_menu(cx))
                .into_any_element();
        }

        // the branch above caches the groups every frame; a missing cache can
        // only mean there is nothing to list, which is the clean state's job.
        let Some(file_groups) = self.groups_cache.as_ref().map(|(_, files)| files.clone()) else {
            return div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .min_h_0()
                .child(clean_state(&self.store, cx))
                .children(self.render_stash_sheet(window, cx))
                .into_any_element();
        };
        let groups = &file_groups.groups;
        self.ensure_file_selected(groups, cx);
        self.sync_web_context(cx);
        // A clean tree is not a file table with nothing in it: it is one
        // statement, so it takes the body and the commit box steps aside
        // until there is something to commit (the design's empty state). A
        // stopped operation is the exception: a merge resolved to "ours"
        // stages nothing at all, and the rail is the only way back to the
        // editor that finishes it.
        let clean = groups.0.is_empty()
            && groups.1.is_empty()
            && self.store.read(cx).changes_loaded_for.is_some()
            && !self.merge_stopped(cx);
        // only a staged file can be committed: an unstaged-only tree keeps the
        // file list but grows no commit box (a commit here could only fail)
        let committing = self.store.read(cx).running_job() == Some("commit");
        let body = if clean {
            clean_state(&self.store, cx)
        } else {
            // the stopped operation's rail draws above the Files list; both
            // are `←`/`→` stops, top to bottom
            let merge_rows = self.merge_rows(cx);
            let merge_stopped = self.merge_stopped(cx);
            // the sheet is the only surface owning the keyboard while it is up:
            // the lists underneath are covered and must not become pane stops
            if self.stash_sheet.is_none() && !self.diff_expanded {
                if merge_stopped {
                    self.pane_nav.register(&self.merge_focus);
                }
                self.pane_nav.register(&self.file_focus);
            }
            let file_list = self.render_file_list(&file_groups, cx);
            // The list owns the row keys only while its handle holds the
            // focus; its head says so with the label's ink and its rule.
            let file_focused = self.file_focus.is_focused(window);
            let file_count = groups.0.len() + groups.1.len();
            let file_column = self.store.read(cx).pane_width(Pane::ChangesFiles);
            let show_tooltips = self
                .store
                .read(cx)
                .settings_with(|settings| settings.general.show_tooltips);
            let merge_section =
                merge_stopped.then(|| self.render_merge_changes(&merge_rows, window, cx));
            let mut files = div()
                .relative()
                .w(px(file_column))
                .flex_shrink_0()
                .h_full()
                .min_h_0()
                .flex()
                .flex_col()
                .bg(theme::surface())
                .border_r_1()
                .border_color(theme::hairline())
                .children(merge_section)
                .child(
                    // the rows take the keys only while this column owns the
                    // focus; the commit card below is an input and keeps its
                    // own
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .track_focus(&self.file_focus)
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            if this.handle_file_key(event, window, cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                if !this.file_focus.is_focused(window) {
                                    window.focus(&this.file_focus, cx);
                                }
                            }),
                        )
                        .child(Self::list_head(
                            "Files",
                            file_count,
                            file_focused,
                            "files-head-focused",
                            "files-head-idle",
                            Some(self.render_tree_toggle(show_tooltips, cx)),
                        ))
                        .child(file_list),
                );
            files = if groups.0.is_empty() && !committing {
                files.child(stage_hint(self.store.clone(), groups.1.len()))
            } else {
                files.child(self.render_commit_card(busy, window, cx))
            };
            let diff = self.render_diff(window, cx);
            if self.diff_expanded {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(diff)
                    .into_any_element()
            } else {
                resize::row(
                    &self.store,
                    Pane::ChangesFiles,
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .child(files.child(resize::handle(Pane::ChangesFiles)))
                        .child(diff),
                )
                .into_any_element()
            }
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(body)
            // the row menus paint last: they are the tab's topmost layer
            // while they are up
            .children(self.render_file_menu(cx))
            .children(self.render_commit_options(cx))
            // the sheet is above every row menu and owns the scrim
            .children(self.render_stash_sheet(window, cx))
            .into_any_element()
    }
}

impl ChangesView {
    /// The selected file's diff.
    fn render_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        // the sheet owns the shared diff pane while it is open; the working
        // tree's body is under the scrim and must not parse or claim find state
        if self.stash_sheet.is_some() {
            return div()
                .id("changes-diff")
                .debug_selector(|| "changes-diff".into())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .bg(theme::well())
                .into_any_element();
        }
        let Some(key) = self.selected_file.clone() else {
            return div()
                .id("changes-diff")
                .debug_selector(|| "changes-diff".into())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .bg(theme::well())
                .into_any_element();
        };
        let editor_path = self
            .store
            .read(cx)
            .selected_repo
            .as_deref()
            .map(|folder| diff_editor_target(folder, &key.0));
        let (gate_prev, gate_next) = self.gate_neighbors(DiffHost::Changes, cx);
        let patch = self.patches.get(&key);
        self.render_diff_pane(
            "changes-diff",
            DiffHost::Changes,
            &key.0,
            patch,
            Some(&key),
            editor_path,
            true,
            gate_prev.map(|target| target.path),
            gate_next.map(|target| target.path),
            window,
            cx,
        )
    }

    /// The rows and matches of `query` over `document`, rebuilt only when the
    /// document instance, layout or query changes. The rows survive a query
    /// change at the same document, so typing only lowercases the rows for the
    /// new term; an idle repaint reuses both `Rc`s and touches no row.
    fn diff_find_matches_for(
        &self,
        document: Option<&Rc<warpui_kit_diff::DiffDocument>>,
        split: bool,
        query: &str,
    ) -> Rc<Vec<usize>> {
        let mut cache = self.diff_find_cache.borrow_mut();
        if let Some(cached) = cache.as_mut()
            && cached.split == split
            && same_document(cached.document.as_ref(), document)
        {
            if cached.query == query {
                return cached.matches.clone();
            }
            let rows = cached.rows.clone();
            DIFF_FIND_BUILDS.with(|count| count.set(count.get() + 1));
            let matches = Rc::new(diff_controls::find_matches(&rows, query));
            cached.query = query.to_string();
            cached.matches = matches.clone();
            return matches;
        }
        DIFF_FIND_BUILDS.with(|count| count.set(count.get() + 1));
        let rows = Rc::new(
            document
                .map(|document| diff_controls::find_rows(document, split))
                .unwrap_or_default(),
        );
        DIFF_FIND_BUILDS.with(|count| count.set(count.get() + 1));
        let matches = Rc::new(diff_controls::find_matches(&rows, query));
        *cache = Some(DiffFindCache {
            document: document.cloned(),
            split,
            rows,
            query: query.to_string(),
            matches: matches.clone(),
        });
        matches
    }

    /// The parse of the patch the pane is drawing, shared across the find's
    /// rows, the head's counts and the body's render.
    ///
    /// A patch is parsed at most once per (row, layout, stored patch): the same
    /// `Rc` answers all three questions this frame and every frame until the
    /// selection or the patch moves. The stored fingerprint is compared
    /// instead of hashing the patch again on every repaint. `DiffDocument::parse`
    /// is the expensive half of a diff repaint (it includes the intra-line word
    /// diff), so an idle 64 KiB pane used to spend tens of milliseconds parsing
    /// the same bytes three times.
    fn diff_document(
        &self,
        key: Option<&(String, bool)>,
        patch: Option<&StoredPatch>,
        split: bool,
    ) -> Option<Rc<warpui_kit_diff::DiffDocument>> {
        let patch = patch.filter(|patch| !patch.text.is_empty())?;
        let key = key?;
        let fingerprint = patch.fingerprint;
        let mut cache = self.diff_document.borrow_mut();
        let reusable = cache.as_ref().is_some_and(|cache| {
            cache.key == *key && cache.patch == fingerprint && cache.split == split
        });
        if !reusable {
            DIFF_PARSES.with(|parses| parses.set(parses.get() + 1));
            *cache = Some(DiffDocumentCache {
                key: key.clone(),
                patch: fingerprint,
                split,
                document: Rc::new(warpui_kit_diff::DiffDocument::parse(&patch.text)),
            });
        }
        cache.as_ref().map(|cache| cache.document.clone())
    }

    /// Clears the shared diff body's offsets so a gate jump or a file
    /// selection starts the new patch at its top left. The wrapped body's
    /// list owns its offset privately, so its door is `scroll_wrapped_to`.
    fn reset_diff_scroll(&mut self) {
        diff_controls::land_scroll(&self.diff_scroll, diff_controls::GateDirection::Next);
    }

    /// The file list the diff pane is drawing right now.
    fn active_diff_host(&self) -> DiffHost {
        if self.stash_sheet.is_some() {
            DiffHost::Stash
        } else if self.history_open && self.drilled_commit.is_some() {
            DiffHost::Commit
        } else {
            DiffHost::Changes
        }
    }

    /// The previous and next changed file around the selected one, in the
    /// order the rail draws: visible tree rows first (folded folders left
    /// out), with the full snapshot order as the fallback when the selected
    /// file is hidden or the list is flat. The gate names the neighbour and
    /// the jump uses the same order, so the bar never promises another file
    /// than the one the press lands on.
    fn gate_neighbors(
        &mut self,
        host: DiffHost,
        cx: &mut Context<Self>,
    ) -> (Option<GateTarget>, Option<GateTarget>) {
        let (order, current) = match host {
            DiffHost::Changes => {
                let order = self.change_file_order(cx);
                let current = self.selected_file.as_ref().and_then(|(path, staged)| {
                    order
                        .iter()
                        .position(|target| &target.path == path && target.staged == *staged)
                });
                (order, current)
            }
            DiffHost::Commit => {
                let order = self.commit_file_order(cx);
                let current = order
                    .iter()
                    .position(|target| target.index == self.commit_file);
                (order, current)
            }
            DiffHost::Stash => {
                let order = self.stash_file_order(cx);
                let selected = self.stash_sheet.as_ref().map(|sheet| sheet.file);
                let current = order
                    .iter()
                    .position(|target| Some(target.index) == selected);
                (order, current)
            }
        };
        let Some(current) = current else {
            return (None, None);
        };
        (
            current
                .checked_sub(1)
                .and_then(|index| order.get(index).cloned()),
            order.get(current + 1).cloned(),
        )
    }

    /// The Changes rail's file rows in draw order. The built item list is the
    /// same one the rail draws, so a folded folder's files are absent; when
    /// the selected file is one of those (or the tree is off), the full
    /// staged-then-unstaged order is used so the gate still has a neighbour.
    fn change_file_order(&mut self, cx: &mut Context<Self>) -> Vec<GateTarget> {
        let Some(files) = self.groups_cache.as_ref().map(|(_, files)| files.clone()) else {
            return Vec::new();
        };
        let generation = self.store.read(cx).changes_generation();
        let items = self.list_items(&files, generation);
        let mut order: Vec<GateTarget> = Vec::new();
        for item in items.iter() {
            match item {
                ChangeListItem::StagedFile { index, .. } => {
                    if let Some(file) = files.groups.0.get(*index) {
                        order.push(GateTarget {
                            path: file.path.clone(),
                            index: *index,
                            staged: true,
                        });
                    }
                }
                ChangeListItem::UnstagedFile { index, .. } => {
                    if let Some(file) = files.groups.1.get(*index) {
                        order.push(GateTarget {
                            path: file.path.clone(),
                            index: *index,
                            staged: false,
                        });
                    }
                }
                _ => {}
            }
        }
        let visible = self.selected_file.as_ref().is_some_and(|(path, staged)| {
            order
                .iter()
                .any(|target| &target.path == path && target.staged == *staged)
        });
        if !visible {
            order.clear();
            order.extend(
                files
                    .groups
                    .0
                    .iter()
                    .enumerate()
                    .map(|(index, file)| GateTarget {
                        path: file.path.clone(),
                        index,
                        staged: true,
                    }),
            );
            order.extend(
                files
                    .groups
                    .1
                    .iter()
                    .enumerate()
                    .map(|(index, file)| GateTarget {
                        path: file.path.clone(),
                        index,
                        staged: false,
                    }),
            );
        }
        order
    }

    /// The drilled commit's file rows in rail order, with the full file list
    /// as the fallback when the selected file is inside a folded folder.
    fn commit_file_order(&mut self, cx: &mut Context<Self>) -> Vec<GateTarget> {
        let Some(details) = self.store.read(cx).commit_details.clone() else {
            return Vec::new();
        };
        let items = self.commit_rail_items(&details);
        let mut order: Vec<GateTarget> = Vec::new();
        for item in items.iter() {
            if let RailItem::File { index, .. } = item
                && let Some(file) = details.files.get(*index)
            {
                order.push(GateTarget {
                    path: file.path.clone(),
                    index: *index,
                    staged: false,
                });
            }
        }
        if !order.iter().any(|target| target.index == self.commit_file) {
            order.clear();
            order.extend(
                details
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| GateTarget {
                        path: file.path.clone(),
                        index,
                        staged: false,
                    }),
            );
        }
        order
    }

    /// The selected stash's file rows in rail order, with the full file list
    /// as the fallback when the selected file is inside a folded folder.
    fn stash_file_order(&mut self, cx: &mut Context<Self>) -> Vec<GateTarget> {
        let details = {
            let store = self.store.read(cx);
            let Some(hash) = self
                .stash_sheet
                .as_ref()
                .and_then(|sheet| sheet.selected.as_deref())
            else {
                return Vec::new();
            };
            store
                .stash_details
                .clone()
                .filter(|details| details.hash == hash)
        };
        let Some(details) = details else {
            return Vec::new();
        };
        let items = self.stash_file_items(&details);
        let selected = self
            .stash_sheet
            .as_ref()
            .map_or(usize::MAX, |sheet| sheet.file);
        let mut order: Vec<GateTarget> = Vec::new();
        for item in items.iter() {
            if let RailItem::File { index, .. } = item
                && let Some(file) = details.files.get(*index)
            {
                order.push(GateTarget {
                    path: file.path.clone(),
                    index: *index,
                    staged: false,
                });
            }
        }
        if !order.iter().any(|target| target.index == selected) {
            order.clear();
            order.extend(
                details
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| GateTarget {
                        path: file.path.clone(),
                        index,
                        staged: false,
                    }),
            );
        }
        order
    }

    /// One wheel event over the diff body: the gate either fills or turns
    /// over. The listener sits on the body's wrapper in bubble phase, after
    /// the body's own scroll handler, so the overflow is what the body could
    /// not consume.
    fn gate_scroll(
        &mut self,
        host: DiffHost,
        event: &gpui::ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = diff_controls::scroll_delta_y(event, window);
        let line_height = f32::from(window.line_height());
        let (prev, next) = self.gate_neighbors(host, cx);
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
                self.gate_complete(host, direction, cx);
            }
        }
    }

    /// Moves to the neighbour the gate names. The new file is selected the
    /// same way the rail selects it, its rail row is brought into view, and
    /// the diff body starts at the top left of the new patch.
    fn gate_complete(
        &mut self,
        host: DiffHost,
        direction: diff_controls::GateDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        let (prev, next) = self.gate_neighbors(host, cx);
        let target = match direction {
            diff_controls::GateDirection::Next => next,
            diff_controls::GateDirection::Prev => prev,
        };
        let Some(target) = target else {
            self.diff_gate.borrow_mut().reset();
            cx.notify();
            return false;
        };
        match host {
            DiffHost::Changes => {
                self.select_file(&target.path, target.staged, cx);
                self.scroll_change_rail_to(target.index, target.staged, cx);
            }
            DiffHost::Commit => {
                self.select_commit_file(target.index, cx);
                self.scroll_commit_rail_to(target.index, cx);
            }
            DiffHost::Stash => {
                self.select_stash_file(target.index, cx);
                self.scroll_stash_rail_to(target.index, cx);
            }
        }
        self.diff_gate.borrow_mut().reset();
        self.scroll_landing
            .plan(direction, format!("{host:?}|{}", target.path));
        cx.notify();
        true
    }

    /// Keeps the selected Changes row in view after a gate jump.
    fn scroll_change_rail_to(&mut self, index: usize, staged: bool, cx: &mut Context<Self>) {
        let Some(files) = self.groups_cache.as_ref().map(|(_, files)| files.clone()) else {
            return;
        };
        let generation = self.store.read(cx).changes_generation();
        let items = self.list_items(&files, generation);
        let item_ix = items.iter().position(|item| match item {
            ChangeListItem::StagedFile { index: i, .. } => staged && *i == index,
            ChangeListItem::UnstagedFile { index: i, .. } => !staged && *i == index,
            _ => false,
        });
        if let Some(item_ix) = item_ix {
            self.file_scroll
                .scroll_to_item(item_ix, ScrollStrategy::Nearest);
        }
    }

    /// Keeps the selected commit rail row in view after a gate jump.
    fn scroll_commit_rail_to(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(details) = self.store.read(cx).commit_details.clone() else {
            return;
        };
        let items = self.commit_rail_items(&details);
        if let Some(item_ix) = items
            .iter()
            .position(|item| matches!(item, RailItem::File { index: i, .. } if *i == index))
        {
            self.commit_rail_scroll
                .scroll_to_item(item_ix, ScrollStrategy::Nearest);
        }
    }

    /// Keeps the selected stash file row in view after a gate jump.
    fn scroll_stash_rail_to(&mut self, index: usize, cx: &mut Context<Self>) {
        let details = {
            let store = self.store.read(cx);
            let Some(hash) = self
                .stash_sheet
                .as_ref()
                .and_then(|sheet| sheet.selected.as_deref())
            else {
                return;
            };
            store
                .stash_details
                .clone()
                .filter(|details| details.hash == hash)
        };
        let Some(details) = details else {
            return;
        };
        let items = self.stash_file_items(&details);
        if let Some(item_ix) = items
            .iter()
            .position(|item| matches!(item, RailItem::File { index: i, .. } if *i == index))
        {
            self.stash_file_scroll
                .scroll_to_item(item_ix, ScrollStrategy::Nearest);
        }
    }

    /// `n`/`p` on the focused diff body: the same neighbour the gate would
    /// turn over to, without having to scroll. The find field and the rail
    /// keep their own keys because the diff focus is only theirs.
    fn gate_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let direction = match key {
            "n" => diff_controls::GateDirection::Next,
            "p" => diff_controls::GateDirection::Prev,
            _ => return false,
        };
        let host = self.active_diff_host();
        self.gate_complete(host, direction, cx)
    }

    /// The Changes and History tabs' shared diff pane: the 44-high path bar
    /// with the persisted wrap/layout toggles over the selectable diff body.
    /// `None` is a patch still on the wire, an empty stored patch a settled
    /// answer with nothing textual to draw (binary or mode-only).
    #[expect(
        clippy::too_many_arguments,
        reason = "the two call sites pass the path, patch, row and editor state explicitly"
    )]
    fn render_diff_pane(
        &self,
        pane_selector: &'static str,
        host: DiffHost,
        path: &str,
        patch: Option<&StoredPatch>,
        row: Option<&(String, bool)>,
        editor_path: Option<String>,
        merge_allowed: bool,
        gate_prev: Option<String>,
        gate_next: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let split_requested = self.diff_view == DiffViewMode::Split;
        let show_tooltips = self
            .store
            .read(cx)
            .settings_with(|settings| settings.general.show_tooltips);
        // a conflicted path has no index-vs-worktree patch, so the frame's
        // "No textual changes" would be a dead end: offer the editor instead
        let merge_file = merge_allowed
            .then(|| self.store.read(cx).merge_file_for(path).cloned())
            .flatten();
        // an empty patch is a state, not a one-row diff: a binary file or a
        // mode-only change has nothing textual to draw
        let has_patch =
            merge_file.is_none() && matches!(patch, Some(patch) if !patch.text.is_empty());
        // One parse for the whole frame: the find's rows, the head's counts and
        // the body all read this document, and none of them re-parses.
        let document = if merge_file.is_none() {
            self.diff_document(row, patch, split_requested)
        } else {
            None
        };
        // The request can fall back to the unified body for a one-sided,
        // truncated or multi-file patch; the find rows follow the layout the
        // body actually draws.
        let split = split_requested
            && document
                .as_deref()
                .is_some_and(|document| document.split_file().is_some());
        // the find's rows are the body's rows, parsed through the kit's own
        // document: a counter over the raw patch would name hunk headers the
        // body never draws and would read a split pair as two rows. An empty
        // term walks nothing, so a closed or unused find costs no walk.
        let find_matches = if self.diff_find_query.is_empty() {
            None
        } else {
            Some(self.diff_find_matches_for(document.as_ref(), split, &self.diff_find_query))
        };
        *self.diff_find_matches.borrow_mut() = find_matches.clone();
        let find_count = find_matches.as_ref().map_or(0, |matches| matches.len());
        let find_cursor = if find_count == 0 {
            0
        } else {
            self.diff_find_cursor.get().min(find_count - 1)
        };
        self.diff_find_cursor.set(find_cursor);
        // both bodies scroll, through two different handles: the unwrapped one
        // is the kit's vertical `ScrollHandle`, the wrapped one is the list the
        // kit keeps behind `scroll_wrapped_to`
        if self.diff_find_reveal.replace(false)
            && let Some(row) = find_matches
                .as_ref()
                .and_then(|matches| matches.get(find_cursor))
        {
            diff_controls::reveal_row(
                &self.diff_scroll,
                self.diff_wrap,
                *row,
                px(theme::font_mono_meta() * diff_controls::ROW_SCALE),
            );
        }
        // The head's numbers come from the same document the body draws, so
        // they can never describe a different patch than the rows below them.
        let counts = document
            .as_deref()
            .filter(|document| !document.truncated)
            .map(|document| {
                let hunks = document
                    .files
                    .iter()
                    .map(|file| file.hunks.len())
                    .sum::<usize>();
                let (added, removed) = document
                    .files
                    .iter()
                    .fold((0u32, 0u32), |(added, removed), file| {
                        (added + file.added, removed + file.removed)
                    });
                Counts {
                    added,
                    removed,
                    hunks,
                }
            });
        let inner: gpui::AnyElement = match merge_file.as_ref() {
            Some(file) => merge_conflict_state(file, self.store.clone()),
            None => match patch.map(|patch| patch.text.as_str()) {
                Some(patch) if !patch.is_empty() => div()
                    .id(SharedString::from(format!("{pane_selector}-scroll")))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(diff_controls::attach_filling(
                        gpui::ElementId::Name(format!("{pane_selector}-menu").into()),
                        // the kit's own entry: its 8-entry cache is keyed by
                        // (text hash, length), so this handoff still hashes the
                        // text inside the kit and finds the document the pane
                        // just parsed — it does not parse again. Handing it the
                        // already parsed `Rc` directly needs a kit API (see the
                        // note on `diff_document`).
                        render_diff_with_scroll(
                            patch,
                            None,
                            warpui_kit_diff::DiffOptions {
                                mode: diff_controls::kit_mode(self.diff_view),
                                wrap: self.diff_wrap,
                                // every hit is marked, not only the current
                                // one: the counter names where the keyboard
                                // is, and the wash lets the eye scan the rest
                                search: (!self.diff_find_query.is_empty())
                                    .then(|| self.diff_find_query.clone().into()),
                            },
                            &self.diff_scroll,
                            theme::font_mono_meta(),
                            window,
                            cx,
                        ),
                        warpui_kit_core::text_menu::focus(cx),
                    ))
                    .into_any_element(),
                Some(_) => diff_controls::state("No textual changes"),
                None => diff_controls::state("Loading patch…"),
            },
        };
        // The gate belongs to the body on screen: a new row, a new patch or
        // a state with no body resets it, and the edge flags are refreshed
        // before any wheel event can be read against them.
        let content_key = row.map(|(key, staged)| format!("{pane_selector}|{key}|{staged}"));
        if let (Some(key), true) = (content_key.as_deref(), has_patch) {
            self.diff_gate.borrow_mut().sync(
                &self.diff_scroll,
                self.diff_wrap,
                key,
                f32::from(window.line_height()),
            );
        } else {
            self.diff_gate.borrow_mut().reset();
        }
        let gate = if has_patch {
            diff_controls::gate_overlay(
                &mut self.diff_gate.borrow_mut(),
                gate_prev.as_deref(),
                gate_next.as_deref(),
            )
        } else {
            None
        };
        let body: gpui::AnyElement = if merge_file.is_none() {
            // The body wrapper is drawn in every state (patch, loading,
            // nothing textual) so the diff focus survives a file switch; the
            // wheel listener is only there when there is a body to scroll.
            let mut wrapper = div()
                .id(SharedString::from(format!("{pane_selector}-body")))
                .debug_selector(move || format!("{pane_selector}-body"))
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
                )
                .child(inner);
            if has_patch {
                wrapper = wrapper.on_scroll(cx.listener(
                    move |this, event: &gpui::ScrollEvent, window, cx| {
                        this.gate_scroll(host, event, window, cx);
                    },
                ));
            }
            wrapper.children(gate).into_any_element()
        } else {
            inner
        };
        if has_patch {
            let landing_key = format!("{host:?}|{path}");
            if let Some(direction) = self.scroll_landing.take_for(&landing_key) {
                diff_controls::land_scroll(&self.diff_scroll, direction);
            }
        }
        let wrap_view = cx.entity();
        let layout_view = wrap_view.clone();
        let expand_view = wrap_view.clone();
        let find_view = wrap_view.clone();
        let find_clear_view = wrap_view.clone();
        let find_step_view = wrap_view.clone();
        let find_enter_view = wrap_view.clone();
        div()
            .id(pane_selector)
            .debug_selector(move || pane_selector.to_string())
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::well())
            // the field holds the keys while it is focused, so Escape has to
            // be taken on the way past: the pane clears the term and hands
            // them back to the list rather than leaving the tab. Once the
            // find band is not the focus, Escape restores an expanded diff.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.modified()
                    && this.diff_focus.is_focused(window)
                    && this.gate_key(event.keystroke.key.as_str(), cx)
                {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.diff_find_open
                    && this.diff_find.read(cx).focus_handle(cx).is_focused(window)
                {
                    this.close_diff_find(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.diff_expanded {
                    this.diff_expanded = false;
                    cx.notify();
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
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text())
                    .child(
                        div()
                            .id(SharedString::from(format!("{pane_selector}-path")))
                            .debug_selector(move || format!("{pane_selector}-path"))
                            .role(gpui::Role::Label)
                            .aria_label(path.to_string())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(path.to_string()),
                    )
                    .children(counts.map(|counts| {
                        // The counts sit beside the path, never in place of it:
                        // a `+12 −3` alone leaves the reader guessing which
                        // file it describes.
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(theme::text_muted())
                            .children((counts.hunks > 0).then(|| {
                                div().debug_selector(|| "diff-hunks".to_string()).child(
                                    if counts.hunks == 1 {
                                        "1 hunk".to_string()
                                    } else {
                                        format!("{} hunks", counts.hunks)
                                    },
                                )
                            }))
                            .children((counts.added > 0).then(|| {
                                div()
                                    .debug_selector(|| "diff-added".to_string())
                                    .text_color(theme::SUCCESS_BRIGHT)
                                    .child(format!("+{}", counts.added))
                            }))
                            .children((counts.removed > 0).then(|| {
                                div()
                                    .debug_selector(|| "diff-removed".to_string())
                                    .text_color(theme::DANGER)
                                    .child(format!("−{}", counts.removed))
                            }))
                    }))
                    .child(
                        // The path is the one thing a person copies out of this
                        // pane, and selecting it by drag is fiddly beside the
                        // body's own drag selection.
                        div()
                            .id("diff-copy-path")
                            .debug_selector(|| "diff-copy-path".into())
                            .a11y_button("Copy file path")
                            .cursor_pointer()
                            .rounded_md()
                            .p(px(5.))
                            .flex()
                            .items_center()
                            .hover(|d| d.bg(theme::raised()))
                            .on_click({
                                let path = path.to_string();
                                let store = self.store.clone();
                                move |_, _, cx: &mut gpui::App| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        path.clone(),
                                    ));
                                    store.update(cx, |store, cx| {
                                        store.notify_success("Path copied");
                                        cx.notify();
                                    });
                                }
                            })
                            .child(icon(
                                "icons/icon-copy.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            )),
                    )
                    // The diff head's way into the editor: a person reading a
                    // patch is one press from fixing it, and the code-search
                    // hit already opens files by the same rule (the configured
                    // VS Code profile, else the system default). The target is
                    // the absolute worktree path, never the repo-relative one;
                    // a historical commit's file has no such target and keeps
                    // no button.
                    .children(editor_path.map(|file| {
                        let store = self.store.clone();
                        let button = div()
                            .id("diff-open-editor")
                            .debug_selector(|| "diff-open-editor".into())
                            .a11y_button("Open in editor")
                            .cursor_pointer()
                            .rounded_md()
                            .p(px(5.))
                            .flex()
                            .items_center()
                            .hover(|d| d.bg(theme::raised()))
                            .on_click(move |_, _, cx: &mut gpui::App| {
                                let plan = store.read(cx).settings_with(|settings| {
                                    warp_station_core::terminal::plan_code_open(
                                        &file,
                                        1,
                                        &settings.repos.vscode_executable,
                                        &settings.repos.vscode_profile,
                                    )
                                });
                                if let Err(err) = warp_station_core::terminal::open_code_plan(&plan)
                                {
                                    store.update(cx, |store, cx| {
                                        store.notify_error(format!("open failed: {err}"));
                                        cx.notify();
                                    });
                                }
                            })
                            .child(icon(
                                "icons/icon-code.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            ));
                        crate::ui::with_tooltip(button, show_tooltips, "Open in editor")
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            // the way into the find field: pointer-only, so no
                            // list key is taken by a control the person has
                            // not asked for
                            .child({
                                let button = div()
                                    .id("diff-find")
                                    .debug_selector(|| "diff-find".into())
                                    .a11y_button("Find in diff")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .size(px(26.))
                                    .rounded_md()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(theme::raised()))
                                    .on_click(move |_, window, cx| {
                                        find_view.update(cx, |this, cx| {
                                            this.open_diff_find(window, cx);
                                        });
                                    })
                                    .child(icon(
                                        "icons/icon-search.svg",
                                        px(theme::icon_small()),
                                        theme::text_muted(),
                                    ));
                                crate::ui::with_tooltip(button, show_tooltips, "Find in diff")
                            })
                            .child(diff_controls::wrap_toggle(
                                "diff",
                                self.diff_wrap,
                                self.store.clone(),
                                move |next, cx| {
                                    wrap_view.update(cx, |this, cx| {
                                        this.diff_wrap = next;
                                        cx.notify();
                                    });
                                },
                                show_tooltips,
                            ))
                            .child(diff_controls::view_toggle(
                                "diff",
                                split_requested,
                                self.store.clone(),
                                move |next, cx| {
                                    layout_view.update(cx, |this, cx| {
                                        this.diff_view = next;
                                        cx.notify();
                                    });
                                },
                                show_tooltips,
                            ))
                            .child(diff_controls::expand_toggle(
                                "diff",
                                self.diff_expanded,
                                self.diff_expand_focus.clone(),
                                move |next, cx| {
                                    expand_view.update(cx, |this, cx| {
                                        this.diff_expanded = next;
                                        cx.notify();
                                    });
                                },
                                show_tooltips,
                            )),
                    ),
            )
            // the find band is its own row under the head: the path and the
            // counts stay up while the pane is searched, so the reader never
            // loses which file the counter describes
            .children(self.diff_find_open.then(|| {
                div()
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .bg(theme::panel())
                    .border_b_1()
                    .border_color(theme::hairline())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text())
                    .child(diff_controls::find_bar(
                        &self.diff_find,
                        diff_controls::FindState {
                            query: &self.diff_find_query,
                            count: find_count,
                            cursor: find_cursor,
                        },
                        window,
                        cx,
                        show_tooltips,
                        move |_, window, cx| {
                            find_clear_view.update(cx, |this, cx| {
                                this.close_diff_find(window, cx);
                            });
                        },
                        move |delta, _, _, cx| {
                            find_step_view.update(cx, |this, cx| {
                                this.step_diff_find(delta);
                                cx.notify();
                            });
                        },
                        move |back, _, cx| {
                            find_enter_view.update(cx, |this, cx| {
                                this.step_diff_find(if back { -1 } else { 1 });
                                cx.notify();
                            });
                        },
                    ))
            }))
            .child(body)
            .children(
                (has_patch && !self.diff_wrap)
                    .then(|| diff_controls::scrollbars("diff", &self.diff_scroll)),
            )
            .into_any_element()
    }

    /// The Files header's tree/flat switch: one app-wide setting, so every
    /// file list follows the same choice. The control sits with the list it
    /// changes, never in a diff header.
    fn render_tree_toggle(&self, show_tooltips: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tree = self.tree_view;
        let button = div()
            .id("files-tree-toggle")
            .debug_selector(|| "files-tree-toggle".into())
            .a11y_toggle("Tree view", tree)
            .cursor_pointer()
            .rounded_md()
            .p(px(5.))
            .flex()
            .items_center()
            .when(tree, |d| d.bg(theme::raised()))
            .hover(|d| d.bg(theme::raised()))
            .on_click(cx.listener(|this, _, _window, cx| this.toggle_tree_view(cx)))
            .child(icon(
                if tree {
                    "icons/icon-folder.svg"
                } else {
                    "icons/icon-list-bullet.svg"
                },
                px(theme::icon_small()),
                if tree {
                    theme::text()
                } else {
                    theme::text_muted()
                },
            ));
        crate::ui::with_tooltip(button, show_tooltips, "Tree view").into_any_element()
    }

    /// Flips the app-wide file-list switch and persists it for every list.
    fn toggle_tree_view(&mut self, cx: &mut Context<Self>) {
        let next = !self.tree_view;
        self.tree_view = next;
        self.list_revision = self.list_revision.wrapping_add(1);
        self.store.update(cx, |store, _| store.set_tree_view(next));
        cx.notify();
    }

    /// Moves the current match by `delta`, wrapping at either end. Wrapping is
    /// what a find field does everywhere else: a person stepping past the last
    /// match means the first one, not a dead button.
    fn step_diff_find(&self, delta: i32) {
        let count = self
            .diff_find_matches
            .borrow()
            .as_ref()
            .map_or(0, |matches| matches.len());
        if count == 0 {
            return;
        }
        let current = self.diff_find_cursor.get().min(count - 1) as i32;
        let next = (current + delta).rem_euclid(count as i32) as usize;
        self.diff_find_cursor.set(next);
        self.diff_find_reveal.set(true);
    }

    /// Opens the find bar and puts the caret in it. The button is the only
    /// way in, so no list key is taken until the person asks for the field.
    fn open_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_find_open = true;
        self.diff_find
            .update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }

    /// Takes the find bar and its term away and hands the keys back to the
    /// list. Escape and the field's own x share this one path, so the counter
    /// and the field can never disagree about whether a term is live.
    fn close_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_find_open = false;
        self.diff_find_query.clear();
        *self.diff_find_matches.borrow_mut() = None;
        *self.diff_find_cache.borrow_mut() = None;
        self.diff_find_cursor.set(0);
        self.diff_find_reveal.set(false);
        self.diff_find
            .update(cx, |field, cx| field.set_value("", window, cx));
        // the keys go back to the list the pane belongs to, which is where
        // they were before the magnifier took them
        if self.history_open {
            window.focus(&self.commit_rail_focus, cx);
        } else {
            window.focus(&self.file_focus, cx);
        }
        cx.notify();
    }

    /// The file list flattened to its fixed-height items, in render order.
    /// The renderer and the keyboard cursor both read this one order, so a
    /// collapsed section or a new snapshot moves them together.
    fn file_items(&self, files: &FileGroups) -> Vec<ChangeListItem> {
        if !self.tree_view {
            return self.flat_items(files);
        }
        let mut items: Vec<ChangeListItem> =
            Vec::with_capacity(files.groups.0.len() + files.groups.1.len() + 4);
        self.section_items(true, &files.staged_tree, files.groups.0.len(), &mut items);
        self.section_items(
            false,
            &files.unstaged_tree,
            files.groups.1.len(),
            &mut items,
        );
        items
    }

    /// One section's header and visible tree rows.
    fn section_items(
        &self,
        staged: bool,
        tree: &file_tree::Tree,
        count: usize,
        items: &mut Vec<ChangeListItem>,
    ) {
        if count == 0 {
            return;
        }
        items.push(if staged {
            ChangeListItem::StagedHeader
        } else {
            ChangeListItem::UnstagedHeader
        });
        let collapsed = if staged {
            self.staged_collapsed
        } else {
            self.unstaged_collapsed
        };
        if collapsed {
            return;
        }
        for row in tree.rows(&self.folded) {
            items.push(match row {
                file_tree::Row::Folder {
                    path,
                    label,
                    count,
                    depth,
                    ..
                } => {
                    let folder = FolderItem {
                        path: path.into(),
                        label: label.into(),
                        count,
                        depth,
                    };
                    if staged {
                        ChangeListItem::StagedFolder(folder)
                    } else {
                        ChangeListItem::UnstagedFolder(folder)
                    }
                }
                file_tree::Row::File { index, depth, .. } => {
                    if staged {
                        ChangeListItem::StagedFile { index, depth }
                    } else {
                        ChangeListItem::UnstagedFile { index, depth }
                    }
                }
            });
        }
    }

    /// The flat list: today's rows, in snapshot order, with no folder rows.
    fn flat_items(&self, files: &FileGroups) -> Vec<ChangeListItem> {
        let mut items: Vec<ChangeListItem> =
            Vec::with_capacity(files.groups.0.len() + files.groups.1.len() + 2);
        for (staged, count, collapsed) in [
            (true, files.groups.0.len(), self.staged_collapsed),
            (false, files.groups.1.len(), self.unstaged_collapsed),
        ] {
            if count == 0 {
                continue;
            }
            items.push(if staged {
                ChangeListItem::StagedHeader
            } else {
                ChangeListItem::UnstagedHeader
            });
            if collapsed {
                continue;
            }
            items.extend((0..count).map(|index| {
                if staged {
                    ChangeListItem::StagedFile { index, depth: 0 }
                } else {
                    ChangeListItem::UnstagedFile { index, depth: 0 }
                }
            }));
        }
        items
    }

    /// The built item list, rebuilt only when the snapshot or the fold set
    /// moves: a ten-thousand-file tree is never re-walked per frame.
    fn list_items(&mut self, files: &FileGroups, generation: u64) -> Rc<Vec<ChangeListItem>> {
        if let Some((cached_generation, cached_revision, items)) = &self.items_cache
            && *cached_generation == generation
            && *cached_revision == self.list_revision
        {
            return items.clone();
        }
        let items = Rc::new(self.file_items(files));
        self.items_cache = Some((generation, self.list_revision, items.clone()));
        items
    }

    /// Every row the cursor can land on, in item order.
    fn cursor_rows(&mut self, cx: &mut Context<Self>) -> Vec<CursorRow> {
        let Some(files) = self.groups_cache.as_ref().map(|(_, files)| files.clone()) else {
            return Vec::new();
        };
        let generation = self.store.read(cx).changes_generation();
        let items = self.list_items(&files, generation);
        let mut rows = Vec::with_capacity(items.len());
        for (item_ix, item) in items.iter().enumerate() {
            match item {
                ChangeListItem::StagedHeader | ChangeListItem::UnstagedHeader => {}
                ChangeListItem::StagedFolder(folder) => {
                    rows.push(CursorRow {
                        item_ix,
                        depth: folder.depth,
                        key: RowKey {
                            path: folder.path.to_string(),
                            staged: true,
                            folder: true,
                        },
                    });
                }
                ChangeListItem::UnstagedFolder(folder) => {
                    rows.push(CursorRow {
                        item_ix,
                        depth: folder.depth,
                        key: RowKey {
                            path: folder.path.to_string(),
                            staged: false,
                            folder: true,
                        },
                    });
                }
                ChangeListItem::StagedFile { index, depth } => rows.push(CursorRow {
                    item_ix,
                    depth: *depth,
                    key: RowKey {
                        path: files.groups.0[*index].path.clone(),
                        staged: true,
                        folder: false,
                    },
                }),
                ChangeListItem::UnstagedFile { index, depth } => rows.push(CursorRow {
                    item_ix,
                    depth: *depth,
                    key: RowKey {
                        path: files.groups.1[*index].path.clone(),
                        staged: false,
                        folder: false,
                    },
                }),
            }
        }
        rows
    }

    fn cursor_row_index(&self, rows: &[CursorRow]) -> Option<usize> {
        let cursor = self.file_cursor.as_ref()?;
        rows.iter().position(|row| &row.key == cursor)
    }

    /// `Left` on a folder row: fold it, or step to its parent when it is
    /// already folded. A file row leaves `Left` to the pane move.
    fn collapse_or_parent(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.cursor_rows(cx);
        let Some(ix) = self.cursor_row_index(&rows) else {
            return false;
        };
        let depth = rows[ix].depth;
        let row = &rows[ix];
        if !row.key.folder {
            return false;
        }
        if !self.folded.contains(&row.key.path) {
            self.folded.insert(row.key.path.clone());
            self.list_revision = self.list_revision.wrapping_add(1);
            cx.notify();
            return true;
        }
        if let Some(parent) = rows[..ix]
            .iter()
            .rev()
            .find(|candidate| candidate.depth < depth)
        {
            self.file_cursor = Some(parent.key.clone());
            self.file_scroll
                .scroll_to_item(parent.item_ix, ScrollStrategy::Nearest);
            cx.notify();
        }
        true
    }

    /// `Right` on a folder row: unfold it, or step to its first child when it
    /// is already open. A file row leaves `Right` to the pane move.
    fn expand_or_child(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.cursor_rows(cx);
        let Some(ix) = self.cursor_row_index(&rows) else {
            return false;
        };
        let depth = rows[ix].depth;
        let row = &rows[ix];
        if !row.key.folder {
            return false;
        }
        if self.folded.remove(&row.key.path) {
            self.list_revision = self.list_revision.wrapping_add(1);
            cx.notify();
            return true;
        }
        if let Some(child) = rows.get(ix + 1).filter(|candidate| candidate.depth > depth) {
            self.file_cursor = Some(child.key.clone());
            self.file_scroll
                .scroll_to_item(child.item_ix, ScrollStrategy::Nearest);
            cx.notify();
        }
        true
    }

    /// `Enter` on a folder row folds or unfolds it; on a file row it stays
    /// unhandled, as before.
    fn toggle_cursor_folder(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.cursor_rows(cx);
        let Some(ix) = self.cursor_row_index(&rows) else {
            return false;
        };
        if !rows[ix].key.folder {
            return false;
        }
        let path = rows[ix].key.path.clone();
        self.toggle_folder(&path, cx);
        true
    }

    /// Folds or unfolds one folder, keeping the built item list in step.
    fn toggle_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.folded.remove(path) {
            self.folded.insert(path.to_string());
        }
        self.list_revision = self.list_revision.wrapping_add(1);
        cx.notify();
    }

    /// A folder row's press: put the cursor on the row and fold it, never
    /// touching the diff.
    fn click_folder(&mut self, folder: &FolderItem, staged: bool, cx: &mut Context<Self>) {
        self.file_cursor = Some(RowKey {
            path: folder.path.to_string(),
            staged,
            folder: true,
        });
        self.toggle_folder(&folder.path, cx);
    }

    /// The paths a folder row's verbs act on: its subtree in its own section.
    fn folder_paths(&self, path: &str, staged: bool) -> Vec<String> {
        let Some(files) = self.groups_cache.as_ref().map(|(_, files)| files.clone()) else {
            return Vec::new();
        };
        let (tree, side) = if staged {
            (&files.staged_tree, &files.groups.0)
        } else {
            (&files.unstaged_tree, &files.groups.1)
        };
        tree.files_under(path)
            .into_iter()
            .filter_map(|index| side.get(index).map(|file| file.path.clone()))
            .collect()
    }

    /// Steps the cursor through the visible rows: headers are skipped, and a
    /// folder row takes the cursor without touching the diff.
    fn move_file_selection(&mut self, key: list_nav::ListKey, cx: &mut Context<Self>) {
        let rows = self.cursor_rows(cx);
        if rows.is_empty() {
            return;
        }
        let current = self.cursor_row_index(&rows);
        let Some(next) = list_nav::step(current, rows.len(), key, list_nav::DEFAULT_PAGE) else {
            return;
        };
        let (item_ix, key_row) = (rows[next].item_ix, rows[next].key.clone());
        self.file_cursor = Some(key_row.clone());
        if key_row.folder {
            cx.notify();
        } else {
            self.select_file(&key_row.path, key_row.staged, cx);
        }
        self.file_scroll
            .scroll_to_item(item_ix, ScrollStrategy::Nearest);
    }

    /// The file list's keys, dispatched by the focused list only.
    /// The file list's keys, dispatched by the focused list only. A folder row
    /// owns `Left`/`Right`/`Enter`; a file row leaves `Left`/`Right` to the
    /// pane move, so the workbench's lists still walk with the arrows.
    fn handle_file_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.stash_sheet.is_some() {
            return false;
        }
        if self.history_open {
            return false;
        }
        // the context-menu key (`Shift+F10`, or the Menu key) opens the
        // cursor row's card; Shift is a modified key here, so this has to be
        // answered before the pane-move early return
        if list_nav::list_key(event) == Some(list_nav::ListKey::Menu)
            && self.open_cursor_row_menu(window, cx)
        {
            cx.stop_propagation();
            return true;
        }
        if event.keystroke.modifiers.modified() {
            // `Shift+Tab` is the left pane move, not a row key: let it through
            // while shifted arrows still belong to the list.
            if let Some(dir) = pane_nav::direction(event) {
                return self.pane_nav.move_from(&self.file_focus, dir, window, cx);
            }
            return false;
        }
        if let Some(key) = list_nav::list_key(event) {
            match key {
                list_nav::ListKey::Left => {
                    if self.collapse_or_parent(cx) {
                        return true;
                    }
                }
                list_nav::ListKey::Right => {
                    if self.expand_or_child(cx) {
                        return true;
                    }
                }
                list_nav::ListKey::Enter => return self.toggle_cursor_folder(cx),
                list_nav::ListKey::Up
                | list_nav::ListKey::Down
                | list_nav::ListKey::Home
                | list_nav::ListKey::End
                | list_nav::ListKey::PageUp
                | list_nav::ListKey::PageDown => {
                    self.move_file_selection(key, cx);
                    return true;
                }
                _ => {}
            }
        }
        if let Some(dir) = pane_nav::direction(event) {
            return self.pane_nav.move_from(&self.file_focus, dir, window, cx);
        }
        // The row verbs, reachable without hunting for the hover gutter: a
        // list whose staging and discarding live only in a 24 px icon that
        // appears under the pointer is a pointer-only list.
        match event.keystroke.key.as_str() {
            "space" => self.toggle_cursor_file_staging(cx),
            "o" => self.open_cursor_file_in_editor(cx),
            _ => false,
        }
    }

    /// The next visible file row after the toggled row. A folder's own
    /// subtree moves with it, so a folder toggle steps past that subtree and
    /// lands on the first file outside it.
    fn next_file_after_toggle(
        &self,
        rows: &[CursorRow],
        ix: usize,
        folder: bool,
    ) -> Option<(usize, RowKey)> {
        let depth = rows.get(ix)?.depth;
        let mut from = ix + 1;
        if folder {
            while rows.get(from).is_some_and(|row| row.depth > depth) {
                from += 1;
            }
        }
        rows[from..]
            .iter()
            .find(|row| !row.key.folder)
            .map(|row| (row.item_ix, row.key.clone()))
    }

    /// `Space` on a file row stages or unstages it; on a folder row it does
    /// the whole subtree, which is what the folder's own button does. It
    /// then steps to the next visible file row and shows that file, so a
    /// pass through the list toggles each file without pressing Down in
    /// between. The toggled row moves to the other section while the
    /// snapshot leaves the cursor on the next file; at the end of the list
    /// the cursor keeps following the toggled row through
    /// [`Self::reconcile_cursor`].
    fn toggle_cursor_file_staging(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.cursor_rows(cx);
        let Some(ix) = self.cursor_row_index(&rows) else {
            return false;
        };
        let row = rows[ix].key.clone();
        let next = self.next_file_after_toggle(&rows, ix, row.folder);
        if row.folder {
            let paths = self.folder_paths(&row.path, row.staged);
            if paths.is_empty() {
                return true;
            }
            let action = if row.staged {
                GitAction::UnstagePaths(paths)
            } else {
                GitAction::StagePaths(paths)
            };
            self.store.update(cx, |s, cx| s.run_git(action, cx));
        } else {
            let action = if row.staged {
                GitAction::Unstage(row.path.clone())
            } else {
                GitAction::Stage(row.path.clone())
            };
            self.store.update(cx, |s, cx| s.run_git(action, cx));
        }
        if let Some((item_ix, next)) = next {
            self.select_file(&next.path, next.staged, cx);
            self.file_scroll
                .scroll_to_item(item_ix, ScrollStrategy::Nearest);
        }
        true
    }

    /// `o` on the selected file opens it in the configured editor, at the
    /// file's path — the same plan a code-search hit uses, so the profile and
    /// the `code`/system-default fallback are one rule. The commit rail and
    /// the History list are read-only views of another commit, so only the
    /// Changes list answers it.
    fn open_cursor_file_in_editor(&mut self, cx: &mut Context<Self>) -> bool {
        if self.history_open {
            return false;
        }
        let Some(key) = self.selected_file.clone() else {
            return false;
        };
        self.open_file_in_editor(&key.0, cx)
    }

    /// Opens one changed file in the configured editor, at the file's path —
    /// the same plan a code-search hit uses, so the profile and the
    /// `code`/system-default fallback are one rule. Only the working tree has
    /// a path on disk: the commit rail and History are views of another
    /// commit, so their rows never offer it.
    fn open_file_in_editor(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        let Some(folder) = self.store.read(cx).selected_repo.clone() else {
            return false;
        };
        let file = diff_editor_target(&folder, path);
        let plan = self.store.read(cx).settings_with(|settings| {
            warp_station_core::terminal::plan_code_open(
                &file,
                1,
                &settings.repos.vscode_executable,
                &settings.repos.vscode_profile,
            )
        });
        match warp_station_core::terminal::open_code_plan(&plan) {
            Ok(()) => true,
            Err(err) => {
                self.store
                    .update(cx, |s, _| s.notify_error(format!("open failed: {err}")));
                true
            }
        }
    }

    /// The history list's keys, dispatched by the focused list only.
    fn handle_history_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.stash_sheet.is_some() {
            return false;
        }
        // the filter owns the keys while it holds them: Escape takes the term
        // away and hands them back, Enter only hands them back (the term is
        // the one the person just narrowed the list with)
        let filter_focused = self
            .history_filter
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if filter_focused {
            if event.keystroke.modifiers.modified() {
                return false;
            }
            match event.keystroke.key.as_str() {
                "escape" => {
                    self.clear_history_filter(cx);
                    window.focus(&self.history_focus, cx);
                    return true;
                }
                "enter" => {
                    window.focus(&self.history_focus, cx);
                    return true;
                }
                _ => return false,
            }
        }
        if let Some(dir) = pane_nav::direction(event) {
            return self
                .pane_nav
                .move_from(&self.history_focus, dir, window, cx);
        }
        if event.keystroke.modifiers.modified() || !self.history_open {
            return false;
        }
        // `/` is the way into the filter: it is not a titlebar chord (that is
        // Ctrl+K / Ctrl+F), and no list key here claims it
        if event.keystroke.key == "/" {
            self.history_filter
                .update(cx, |field, cx| field.focus(window, cx));
            return true;
        }
        let Some(key) = list_nav::list_key(event) else {
            return false;
        };
        match key {
            list_nav::ListKey::Enter => false,
            list_nav::ListKey::Up
            | list_nav::ListKey::Down
            | list_nav::ListKey::Home
            | list_nav::ListKey::End
            | list_nav::ListKey::PageUp
            | list_nav::ListKey::PageDown => {
                self.move_history_selection(key, cx);
                true
            }
            _ => false,
        }
    }

    /// Drills the next commit: the drilled row is this list's cursor, and the
    /// store loads its files and head band as it moves.
    fn move_history_selection(&mut self, key: list_nav::ListKey, cx: &mut Context<Self>) {
        let current = self
            .drilled_commit
            .as_ref()
            .and_then(|hash| self.history_rows.iter().position(|row| &row.hash == hash));
        let Some(next) = list_nav::step(
            current,
            self.history_rows.len(),
            key,
            list_nav::DEFAULT_PAGE,
        ) else {
            return;
        };
        let hash = self.history_rows[next].hash.clone();
        self.drill_commit(&hash, cx);
        if let Some(item) = self
            .history_items
            .iter()
            .position(|item| matches!(item, HistoryItem::Commit(index) if *index == next))
        {
            self.history_list.scroll_to_reveal_item(item);
        }
    }

    /// A list column's head: its name and row count, dim until the list owns
    /// the keys. The bottom rule is one pixel in both states and only changes
    /// color, so focusing the list never shifts a row.
    fn list_head(
        label: &'static str,
        count: usize,
        focused: bool,
        focused_selector: &'static str,
        idle_selector: &'static str,
        trailing: Option<gpui::AnyElement>,
    ) -> impl IntoElement {
        let label_id = SharedString::from(format!(
            "{}-label",
            if focused {
                focused_selector
            } else {
                idle_selector
            }
        ));
        div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(LIST_HEAD_H))
            // the row verbs sit 8 px off the column edge; the head's trailing
            // switch (and the History rail's) lines up with them
            .pl_4()
            .pr_2()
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
            .debug_selector(move || {
                if focused {
                    focused_selector.to_string()
                } else {
                    idle_selector.to_string()
                }
            })
            .child(
                div()
                    .id(label_id)
                    .debug_selector(move || {
                        format!(
                            "{}-label",
                            if focused {
                                focused_selector
                            } else {
                                idle_selector
                            }
                        )
                    })
                    .role(gpui::Role::Label)
                    .aria_label(label)
                    .test_support()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_muted())
                    .child(count.to_string()),
            )
            .children(trailing.map(|trailing| div().ml_auto().child(trailing)))
    }

    // ---- Merge Changes ---------------------------------------------------

    /// Whether the selected repository is stopped in an operation, staged or
    /// not: the rail draws for a stopped operation even when every path is
    /// already staged, because Complete and Abort live behind it.
    fn merge_stopped(&self, cx: &gpui::App) -> bool {
        self.store.read(cx).merge_session().is_some()
    }

    /// The Merge Changes rail's rows: the selected repository's stopped
    /// operation, in the session's path order. The conflict text stays on the
    /// store; the rail only needs what each row says. An operation with
    /// nothing left to resolve returns no rows — the rail draws its
    /// "everything is staged" line instead.
    fn merge_rows(&self, cx: &gpui::App) -> Vec<MergeRow> {
        use warp_station_core::git::merge::MergeFile;

        let Some(session) = self.store.read(cx).merge_session() else {
            return Vec::new();
        };
        session
            .files
            .iter()
            .map(|file| match file {
                MergeFile::Text(text) => MergeRow {
                    path: text.path.clone(),
                    detail: if text.blocks.is_empty() {
                        "resolved".to_string()
                    } else {
                        format!("{} unresolved", text.blocks.len())
                    },
                    attention: !text.blocks.is_empty(),
                },
                MergeFile::WholeFile(whole) => MergeRow {
                    path: whole.path.clone(),
                    detail: whole.reason.label().to_string(),
                    attention: true,
                },
            })
            .collect()
    }

    /// The Merge Changes rail's keys: a pane move first, then the file cursor.
    /// A step selects the path, so the diff swaps to that conflict the same
    /// way a press does.
    fn handle_merge_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(dir) = pane_nav::direction(event) {
            return self.pane_nav.move_from(&self.merge_focus, dir, window, cx);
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
        let rows = self.merge_rows(cx);
        let Some(next) = list_nav::step(
            Some(self.merge_cursor),
            rows.len(),
            key,
            list_nav::DEFAULT_PAGE,
        ) else {
            return false;
        };
        let path = rows[next].path.clone();
        self.merge_cursor = next;
        self.merge_scroll.scroll_to_item(next);
        self.select_file(&path, false, cx);
        true
    }

    /// The stopped operation's files, above the ordinary Files list: a merge
    /// conflict is a different job from a working-tree change, so it gets its
    /// own head and its own cursor.
    fn render_merge_changes(
        &mut self,
        rows: &[MergeRow],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let focused = self.merge_focus.is_focused(window);
        let selected = self.selected_file.as_ref().map(|(path, _)| path.as_str());
        let mut list = div()
            .id("changes-merge-list")
            .debug_selector(|| "changes-merge-list".into())
            .flex_shrink_0()
            .max_h(px(MERGE_RAIL_MAX_H - LIST_HEAD_H))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .track_scroll(&self.merge_scroll);
        for (index, row) in rows.iter().enumerate() {
            let chosen = selected == Some(row.path.as_str());
            let path = row.path.clone();
            let (dir, name) = match path.rsplit_once('/') {
                Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                None => (String::new(), path.clone()),
            };
            let detail = row.detail.clone();
            let attention = row.attention;
            let selector = format!("changes-merge-{index}");
            let row_selector = selector.clone();
            list = list.child(
                div()
                    .id(SharedString::from(selector))
                    .debug_selector(move || row_selector.clone())
                    .a11y_button(format!("{path}, {detail}"))
                    .cursor_pointer()
                    .w_full()
                    .min_w_0()
                    .h(px(FILE_ROW_H))
                    .pl(px(13.))
                    .pr_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .border_l_3()
                    .border_color(if chosen {
                        theme::accent()
                    } else {
                        theme::surface()
                    })
                    .when(chosen, |d| d.bg(theme::raised()))
                    .when(!chosen, |d| d.hover(|s| s.bg(theme::panel())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.merge_focus, cx);
                        this.click_file(&path, false, window, cx);
                    }))
                    .child(
                        div()
                            .w(px(14.))
                            .flex_shrink_0()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::WARN)
                            .child("U"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text())
                            .child(if dir.is_empty() {
                                name
                            } else {
                                format!("{dir}{name}")
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_micro()))
                            .when(attention, |d| d.text_color(theme::WARN))
                            .when(!attention, |d| d.text_color(theme::text_muted()))
                            .child(detail),
                    ),
            );
        }
        // every path is staged: the rows are gone but the operation is not,
        // so the rail keeps its head and swaps the list for the one line that
        // says why the merge editor still matters
        let list = if rows.is_empty() {
            div()
                .debug_selector(|| "changes-merge-staged".into())
                .px(px(13.))
                .py_2()
                .text_size(px(theme::font_micro()))
                .text_color(theme::SUCCESS_BRIGHT)
                .child("Every path is staged — finish it in the merge editor")
                .into_any_element()
        } else {
            list.into_any_element()
        };
        div()
            .debug_selector(|| "changes-merge".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(theme::hairline())
            .track_focus(&self.merge_focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.handle_merge_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.merge_focus.is_focused(window) {
                        window.focus(&this.merge_focus, cx);
                    }
                }),
            )
            .child(Self::list_head(
                "Conflicts",
                rows.len(),
                focused,
                "merge-head-focused",
                "merge-head-idle",
                None,
            ))
            .child(list)
            .into_any_element()
    }

    fn render_file_list(
        &mut self,
        files: &Rc<FileGroups>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (staged, unstaged) = (&files.groups.0, &files.groups.1);

        if staged.is_empty() && unstaged.is_empty() {
            let loaded = self.store.read(cx).changes_loaded_for.is_some();
            return div()
                .id("changes-list")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .py_1()
                .child(if loaded {
                    clean_state(&self.store, cx)
                } else {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_size(px(theme::font_body()))
                        .text_color(theme::text_dim())
                        .child(
                            div()
                                .id("changes-loading-status")
                                .role(gpui::Role::Status)
                                .aria_label("Loading changes")
                                .tooltip(crate::ui::tooltip_text("Loading changes"))
                                .flex()
                                .items_center()
                                .child(status_spinner(
                                    "changes-loading",
                                    "icons/icon-spinner.svg",
                                    px(theme::icon_tiny()),
                                    theme::text_dim(),
                                )),
                        )
                        .child("Loading…")
                        .into_any_element()
                })
                .into_any_element();
        }

        // Headers and rows flatten into one fixed-height item list, and
        // `uniform_list` builds only the items in the viewport: a 10k-file
        // tree costs the same per repaint as a 30-file one. The old loop laid
        // out every row — its status letter, its dir/name split, its two
        // hover actions and their listeners — on every frame.
        let generation = self.store.read(cx).changes_generation();
        let items = self.list_items(files, generation);
        let files = files.clone();
        let show_tooltips = self
            .store
            .read(cx)
            .settings_with(|settings| settings.general.show_tooltips);
        uniform_list(
            SharedString::from("changes-list"),
            items.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let entity = cx.entity();
                let (staged, unstaged) = (&files.groups.0, &files.groups.1);
                let hovered_verb = this.hovered_file_verb;
                range
                    .map(|ix| match items[ix].clone() {
                        ChangeListItem::StagedHeader => section_header(
                            FileSection::Staged,
                            staged.len(),
                            this.staged_collapsed,
                            entity.clone(),
                            vec![staging_icon(
                                "stage-all-clear",
                                "icons/icon-minus.svg",
                                "Unstage all",
                                GitAction::UnstageAll,
                                this.store.clone(),
                                show_tooltips,
                                hovered_verb == Some("stage-all-clear"),
                                entity.clone(),
                                window,
                            )],
                        )
                        .into_any_element(),
                        ChangeListItem::StagedFolder(folder) => {
                            this.render_folder_row(&folder, true, show_tooltips, cx)
                        }
                        ChangeListItem::StagedFile { index, depth } => {
                            this.render_row(&staged[index], true, depth, show_tooltips, cx)
                        }
                        ChangeListItem::UnstagedHeader => section_header(
                            FileSection::Unstaged,
                            unstaged.len(),
                            this.unstaged_collapsed,
                            entity.clone(),
                            vec![
                                discard_all_button(
                                    files.unstaged_paths.clone(),
                                    this.store.clone(),
                                    show_tooltips,
                                    hovered_verb == Some("discard-all-u"),
                                    entity.clone(),
                                    window,
                                ),
                                staging_icon(
                                    "stage-all",
                                    "icons/icon-plus.svg",
                                    "Stage all",
                                    GitAction::StageAll,
                                    this.store.clone(),
                                    show_tooltips,
                                    hovered_verb == Some("stage-all"),
                                    entity.clone(),
                                    window,
                                ),
                            ],
                        )
                        .into_any_element(),
                        ChangeListItem::UnstagedFolder(folder) => {
                            this.render_folder_row(&folder, false, show_tooltips, cx)
                        }
                        ChangeListItem::UnstagedFile { index, depth } => {
                            this.render_row(&unstaged[index], false, depth, show_tooltips, cx)
                        }
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0()
        .py_1()
        .track_scroll(&self.file_scroll)
        .debug_selector(|| "changes-list".into())
        .into_any_element()
    }

    /// A folder row: chevron, compact name, file count. A press folds it and
    /// puts the cursor on it; the diff keeps its file.
    fn render_folder_row(
        &mut self,
        folder: &FolderItem,
        staged: bool,
        show_tooltips: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let folded = self.folded.contains(folder.path.as_ref());
        let cursor = self.file_cursor.as_ref()
            == Some(&RowKey {
                path: folder.path.to_string(),
                staged,
                folder: true,
            });
        let row_id: SharedString =
            format!("{}-folder-{}", if staged { "s" } else { "u" }, folder.path).into();
        let row_selector = row_id.clone();
        let label: SharedString = format!(
            "{} ({} {})",
            folder.label,
            folder.count,
            if folder.count == 1 { "file" } else { "files" }
        )
        .into();
        let target = ChangesTarget::folder(folder, staged);
        let entity = cx.entity();
        let staging =
            folder_staging_button(&target, entity.clone(), self.store.clone(), show_tooltips);
        let discard = (!staged)
            .then(|| folder_discard_button(&target, entity, self.store.clone(), show_tooltips));
        let click_folder = folder.clone();
        let menu_target = target.clone();
        let row_key = RowKey {
            path: folder.path.to_string(),
            staged,
            folder: true,
        };
        let row_bounds = self.file_row_bounds.clone();
        div()
            .id(row_id)
            .debug_selector(move || row_selector.to_string())
            .a11y_tree_item(label, Some(!folded))
            .group("file-row")
            .cursor_pointer()
            .w_full()
            .h(px(FILE_ROW_H))
            .pl(px(13. + folder.depth as f32 * 14.))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_l_3()
            .border_color(theme::surface())
            .when(cursor, |d| d.bg(theme::raised()))
            .hover(|s| s.bg(theme::panel()))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.click_folder(&click_folder, staged, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_file_menu(menu_target.clone(), event.position, window, cx);
                }),
            )
            .on_prepaint(move |bounds: gpui::Bounds<gpui::Pixels>, _, _| {
                row_bounds.borrow_mut().insert(row_key.clone(), bounds);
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
                    .text_size(px(theme::font_row_meta()))
                    .text_color(theme::text())
                    .child(folder.label.to_string()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .min_w(px(ROW_ACTIONS_W))
                    .flex()
                    .justify_end()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .group_hover("file-row", |s| s.invisible())
                    .child(folder.count.to_string()),
            )
            .child(
                div()
                    .absolute()
                    .top(px(5.))
                    .right(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .invisible()
                    .group_hover("file-row", |s| s.visible())
                    .children(discard)
                    .child(staging),
            )
            .into_any_element()
    }

    fn render_row(
        &mut self,
        file: &GitChangedFile,
        staged: bool,
        depth: usize,
        show_tooltips: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let key = (file.path.clone(), staged);
        let selected = self.selected_file.as_ref() == Some(&key);
        let target = ChangesTarget::file(&file.path, staged);
        let status_color = diff_controls::status_color(file.status_code.as_str());
        let row_id: SharedString =
            format!("{}-{}", if staged { "s" } else { "u" }, file.path).into();
        let row_selector = row_id.clone();
        // the tree's folder rows carry the directory; the flat list shows it
        // beside the name, as it always has
        let (dir, name) = if self.tree_view {
            let name = file
                .path
                .rsplit('/')
                .next()
                .unwrap_or(file.path.as_str())
                .to_string();
            (String::new(), name)
        } else {
            match file.path.rsplit_once('/') {
                Some((dir, name)) => (dir.to_string(), name.to_string()),
                None => (String::new(), file.path.clone()),
            }
        };
        let discard_spec = ChangesVerb::Discard.spec(&target);
        let discard_hint = discard_spec.hint();
        let discard = {
            let store = self.store.clone();
            let this = cx.entity();
            let target = target.clone();
            let selector = format!("discard-{staged}-{}", file.path);
            let button = div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .a11y_button(discard_hint.clone())
                .cursor_pointer()
                .rounded(px(6.))
                .h(px(24.))
                .min_w(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(theme::tint(theme::DANGER)))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    ChangesVerb::Discard.run(&store, &this, &target, cx);
                })
                .child(icon(
                    "icons/icon-undo.svg",
                    px(theme::icon_tiny()),
                    theme::text_dim(),
                ));
            crate::ui::with_tooltip(button, show_tooltips, discard_hint.clone())
        };
        let menu_target = target.clone();
        let row_key = RowKey {
            path: file.path.clone(),
            staged,
            folder: false,
        };
        let row_bounds = self.file_row_bounds.clone();
        div()
            .id(row_id)
            .debug_selector(move || row_selector.to_string())
            .a11y_button(file.path.clone())
            .aria_selected(selected)
            .cursor_pointer()
            .group("file-row")
            .relative()
            .flex_shrink_0()
            // the list lays each item out as a root: without `w_full` a row
            // shrinks to its content and its hover/selected fill stops short
            // of the pane
            .w_full()
            .h(px(FILE_ROW_H))
            .pl(px(13. + depth as f32 * 14.))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_l_3()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::surface()
            })
            .when(selected, |d| d.bg(theme::raised()))
            .when(!selected, |d| d.hover(|s| s.bg(theme::panel())))
            .on_click({
                let path = file.path.clone();
                cx.listener(move |this, _, window, cx| this.click_file(&path, staged, window, cx))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_file_menu(menu_target.clone(), event.position, window, cx);
                }),
            )
            .on_prepaint(move |bounds: gpui::Bounds<gpui::Pixels>, _, _| {
                row_bounds.borrow_mut().insert(row_key.clone(), bounds);
            })
            .child(
                div()
                    .w(px(14.))
                    .flex_shrink_0()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(status_color)
                    .child(file.display_status_code().to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap_1p5()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(theme::font_row_meta()))
                    .child(
                        div()
                            .when(self.tree_view, |d| {
                                d.min_w_0().overflow_hidden().text_ellipsis()
                            })
                            .when(!self.tree_view, |d| d.flex_shrink_0())
                            .text_color(theme::text())
                            .child(name),
                    )
                    .when(!dir.is_empty(), |row| {
                        row.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(theme::text_muted())
                                .child(dir),
                        )
                    }),
            )
            .when(file.additions.is_some(), |row| {
                row.child(
                    div()
                        .id(SharedString::from(format!(
                            "counts-{}-{}",
                            if staged { "s" } else { "u" },
                            file.path
                        )))
                        .debug_selector({
                            let path = file.path.clone();
                            move || format!("counts-{}-{path}", if staged { "s" } else { "u" })
                        })
                        .flex_shrink_0()
                        .min_w(px(ROW_ACTIONS_W))
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_1p5()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_micro()))
                        .group_hover("file-row", |s| s.invisible())
                        .when_some(file.additions, |row, added| {
                            row.child(
                                div()
                                    .text_color(theme::SUCCESS_BRIGHT)
                                    .child(format!("+{added}")),
                            )
                        })
                        .when_some(file.deletions, |row, deleted| {
                            row.child(div().text_color(theme::DANGER).child(format!("−{deleted}")))
                        }),
                )
            })
            // the hover verbs land on the counts' zone, which is kept at least
            // their width: the text stops before it, so an icon never sits on
            // the path, and no empty gutter is paid for when nothing hovers
            .child(
                div()
                    .absolute()
                    .top(px(5.))
                    .right(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .invisible()
                    .group_hover("file-row", |s| s.visible())
                    .child(discard)
                    .child(row_action_button(
                        file,
                        staged,
                        self.store.clone(),
                        cx.entity(),
                        show_tooltips,
                    )),
            )
            .into_any_element()
    }

    /// The History tab: the commits on the left and the selected one on the
    /// right. The newest stands in until the user picks another.
    fn render_history(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let list = self.render_history_list(cx);
        // The commits own the row keys only while their handle holds the
        // focus; the column head says so with its ink and rule.
        let history_focused = self.history_focus.is_focused(window);
        if self.drilled_commit.is_none()
            && let Some(first) = self.history_rows.first().map(|row| row.hash.clone())
        {
            self.auto_drill_commit(&first, cx);
        }
        let detail = match self.drilled_commit.clone() {
            Some(hash) => {
                let details = self.store.read(cx).commit_details.clone();
                self.render_commit_detail(hash, None, details, window, cx)
            }
            None => div().into_any_element(),
        };
        if self.diff_expanded {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .min_h_0()
                .child(detail)
                .into_any_element();
        }
        let history_column = self.store.read(cx).pane_width(Pane::HistoryList);
        // built before the row borrows the view: an empty history has nothing
        // to filter, so the box appears with the first loaded commit or the
        // first term
        let filter_band = (!self.history_rows.is_empty() || !self.history_query.is_empty())
            .then(|| self.render_history_filter(window, cx));
        resize::row(
            &self.store,
            Pane::HistoryList,
            div()
                .size_full()
                .flex()
                .flex_row()
                .min_h_0()
                .child(
                    div()
                        .relative()
                        .w(px(history_column))
                        .flex_shrink_0()
                        .h_full()
                        .min_h_0()
                        .bg(theme::surface())
                        .border_r_1()
                        .border_color(theme::hairline())
                        // the commits take the keys only while this column owns
                        // the focus; the detail beside it is prose and controls
                        .track_focus(&self.history_focus)
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            if this.handle_history_key(event, window, cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                // the filter is its own field: a press in it
                                // must keep the keys with the box, not hand
                                // them back to the list under it
                                let field = this.history_filter.read(cx).focus_handle(cx);
                                if field.is_focused(window) {
                                    return;
                                }
                                if !this.history_focus.is_focused(window) {
                                    window.focus(&this.history_focus, cx);
                                }
                            }),
                        )
                        .child(Self::list_head(
                            "Commits",
                            self.history_rows.len(),
                            history_focused,
                            "history-head-focused",
                            "history-head-idle",
                            None,
                        ))
                        // the field sits under the head, over the rows it
                        // narrows
                        .children(filter_band)
                        .child(list)
                        .child(resize::handle(Pane::HistoryList)),
                )
                .child(
                    div()
                        .debug_selector(|| "history-detail".into())
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .min_h_0()
                        .child(detail),
                ),
        )
        .into_any_element()
    }

    /// The History list's Filter commits box, over the rows it narrows. It is
    /// a field, so it keeps the keys while it holds the focus and the list's
    /// own keys stay out of the way; a term is cleared from its own x.
    fn render_history_filter(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let typed = !self.history_query.is_empty();
        let this = cx.entity();
        // the box is narrow, so the clear sits inside it rather than beside
        let clear = typed.then(|| {
            div()
                .id("history-filter-clear")
                .debug_selector(|| "history-filter-clear".into())
                .a11y_button("Clear filter")
                .cursor_pointer()
                .flex_shrink_0()
                .rounded_md()
                .p_0p5()
                .hover(|s| s.bg(theme::raised()))
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.clear_history_filter(cx));
                })
                .child(icon(
                    "icons/icon-close.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ))
        });
        div()
            .flex_shrink_0()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .w_full()
                    .debug_selector(|| "history-filter".into())
                    // the family's one box, with the clear as its trailing
                    // slot the way the search field seats its kbd chip
                    .child(
                        warpui_kit_core::field::custom(
                            "history-filter-field",
                            &self.history_filter,
                            window,
                            cx,
                            |input| input,
                        )
                        .children(clear),
                    ),
            )
            .into_any_element()
    }

    /// Empties the filter box and the list it built. The field's text is a
    /// window operation, so this waits for the next draw to rewrite the rows;
    /// Escape and the box's own x share this one path.
    fn clear_history_filter(&mut self, cx: &mut Context<Self>) {
        self.history_filter_clear = true;
        cx.notify();
    }

    /// Day-grouped commits with unpushed markers. Row labels are precomputed
    /// (see [`HistoryRow`]); only the element tree is rebuilt per render.
    fn render_history_list(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (unpushed, generation) = {
            let store = self.store.read(cx);
            (store.unpushed.clone(), store.history_generation())
        };
        let today = chrono::Local::now().date_naive();
        // the term is part of the key: the same commits under a new term are a
        // different list, with different day headers
        let mut rebuilt = false;
        if self.history_cache_key != (generation, today)
            || self.history_query_key != self.history_query
        {
            rebuilt = true;
            let yesterday = today - chrono::Duration::days(1);
            let mut current_day: Option<chrono::NaiveDate> = None;
            let query = self.history_query.as_str();
            self.history_rows = self
                .store
                .read(cx)
                .history()
                .iter()
                // the filter narrows what is loaded, subject, author and short
                // hash, all lowercase: the store's 200-commit cap stands
                .filter(|commit| {
                    query.is_empty()
                        || commit.subject.to_lowercase().contains(query)
                        || commit
                            .author
                            .as_deref()
                            .is_some_and(|author| author.to_lowercase().contains(query))
                        || commit.short_hash().to_lowercase().contains(query)
                })
                .map(|commit| {
                    let day = commit.date.date_naive();
                    let day_label = if current_day != Some(day) {
                        current_day = Some(day);
                        Some(if day == today {
                            "Today".to_string()
                        } else if day == yesterday {
                            "Yesterday".to_string()
                        } else {
                            day.format("%b %e").to_string()
                        })
                    } else {
                        None
                    };
                    HistoryRow {
                        day_label,
                        initials: commit.initials(),
                        author: commit.author.clone().unwrap_or_else(|| "Unknown".into()),
                        rel: warp_station_core::rel_time::format(commit.date),
                        short_hash: commit.short_hash().to_string(),
                        subject: commit.subject.clone(),
                        hash: commit.hash.clone(),
                    }
                })
                .collect();
            self.history_items.clear();
            for (index, row) in self.history_rows.iter().enumerate() {
                if let Some(day) = &row.day_label {
                    self.history_items.push(HistoryItem::Day(day.clone()));
                }
                self.history_items.push(HistoryItem::Commit(index));
            }
            self.history_cache_key = (generation, today);
            self.history_query_key = self.history_query.clone();
        }
        if self.history_rows.is_empty() {
            // A term that matched nothing is not an empty repository: the
            // commits are loaded, the filter just excluded them all.
            if !self.history_query.is_empty() {
                if !self.store.read(cx).history_loaded() {
                    return history_loading_state();
                }
                return history_no_match_state(&self.history_query, cx);
            }
            // An empty answer and a pending pass are different states: the
            // store settles the pass, so only a live one says "Loading".
            if !self.store.read(cx).history_loaded() {
                return history_loading_state();
            }
            return div()
                .id("history-list")
                .debug_selector(|| "history-empty".into())
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1p5()
                .p_6()
                .child(
                    div()
                        .text_size(px(theme::font_heading()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .text_align(gpui::TextAlign::Center)
                        .child("No commits yet"),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_dim())
                        .text_align(gpui::TextAlign::Center)
                        .child("Commits on this branch will show here."),
                )
                .into_any_element();
        }

        // A day header and a commit have different heights, so the history is
        // a height-measured list, not a uniform one: a 26 px header row sits
        // between commit rows and never eats into the commit below it. It
        // still builds only the items in the viewport.
        let key = (generation, self.history_items.len());
        // a rebuilt layout has different row kinds at the same positions when
        // only the filter changed, so the cached measured heights cannot be
        // reused even though the item count is unchanged
        if rebuilt || self.history_list_key != key {
            self.history_list_key = key;
            self.history_list =
                ListState::new(self.history_items.len(), ListAlignment::Top, px(400.));
            HISTORY_LIST_BUILDS.with(|count| count.set(count.get() + 1));
        }
        let items = Rc::new(self.history_items.clone());
        let rows = Rc::new(self.history_rows.clone());
        let unpushed = Rc::new(unpushed);
        let selected = self.drilled_commit.clone();
        let entity = cx.entity();
        let store = self.store.clone();
        let list = list(
            self.history_list.clone(),
            move |ix, _window, _cx| match &items[ix] {
                HistoryItem::Day(label) => history_day_row(label),
                HistoryItem::Commit(row_index) => {
                    let row = &rows[*row_index];
                    let selected = selected.as_deref() == Some(row.hash.as_str());
                    let unpushed = matches!(&*unpushed, Some(set) if set.contains(&row.hash));
                    history_row_element(row, unpushed, selected, entity.clone(), store.clone())
                }
            },
        );
        div()
            .id("history-list")
            .debug_selector(|| "history-list".into())
            .size_full()
            .min_h_0()
            .child(list.size_full())
            .into_any_element()
    }

    /// The drilled commit: the design's head band (subject, meta, actions)
    /// over its two-level split — the file rail and the selected file's diff.
    fn render_commit_detail(
        &mut self,
        hash: String,
        meta: Option<CommitMeta>,
        details: Option<std::sync::Arc<warp_station_core::model::GitCommitDetails>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(details) = details.filter(|d| d.hash.starts_with(&hash[..hash.len().min(7)]))
        else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(theme::font_body()))
                .text_color(theme::text_dim())
                .child("Loading commit…")
                .into_any_element();
        };

        // author + time from the loaded history rows (the detail model
        // doesn't carry them)
        let history_meta = meta
            .map(|meta| (meta.subject, meta.author, meta.rel))
            .or_else(|| {
                self.store
                    .read(cx)
                    .history()
                    .iter()
                    .find(|c| {
                        c.hash == details.hash
                            || c.hash
                                .starts_with(&details.hash[..details.hash.len().min(7)])
                    })
                    .map(|c| {
                        (
                            c.subject.clone(),
                            c.author.clone().unwrap_or_else(|| "Unknown".into()),
                            warp_station_core::rel_time::format(c.date),
                        )
                    })
            });

        // the line-stat cap leaves later rows without counts; the totals are
        // then an undercount, so the header omits them instead of lying
        let line_counts = details.line_counts();
        let file_count = details.files.len();
        let short_hash = details.hash[..7.min(details.hash.len())].to_string();

        // two-click armed destructive actions
        let armed = self.detail_armed;
        let action_button = |id: &'static str, label: &'static str, armed_now: bool| {
            let text = if armed_now { "Confirm" } else { label };
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .a11y_button(text)
                .cursor_pointer()
                .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(if armed_now {
                    theme::DANGER
                } else {
                    theme::line_strong()
                })
                .text_size(px(theme::font_control()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if armed_now {
                    theme::DANGER
                } else {
                    theme::text()
                })
                .hover(|s| s.bg(theme::raised()))
                .child(text.to_string())
        };

        // the design's commit-acts row: 8 gap, 10 under the meta line
        let mut actions_row = div()
            .mt(px(10.))
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .flex_shrink_0();
        actions_row = actions_row.child({
            let store = self.store.clone();
            let full_hash = details.hash.clone();
            div()
                .id("detail-copy-sha")
                .debug_selector(|| "detail-copy-sha".into())
                .a11y_button("Copy SHA")
                .cursor_pointer()
                .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(theme::line_strong())
                .text_size(px(theme::font_control()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .hover(|s| s.bg(theme::raised()))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(full_hash.clone()));
                    store.update(cx, |s, cx| {
                        s.notify_success(format!(
                            "Copied {} to clipboard",
                            &full_hash[..7.min(full_hash.len())]
                        ));
                        cx.notify();
                    });
                })
                .child("Copy SHA")
        });
        actions_row = actions_row.child({
            let store = self.store.clone();
            let full_hash = details.hash.clone();
            let this = cx.entity();
            action_button("detail-revert", "Revert", armed == Some("revert")).on_click(
                move |_, _, cx| {
                    if armed == Some("revert") {
                        this.update(cx, |this, _| this.detail_armed = None);
                        store.update(cx, |s, cx| {
                            s.run_git(GitAction::Revert(full_hash.clone()), cx)
                        });
                    } else {
                        this.update(cx, |this, cx| {
                            this.detail_armed = Some("revert");
                            cx.notify();
                        });
                    }
                },
            )
        });
        actions_row = actions_row.child({
            let store = self.store.clone();
            let full_hash = details.hash.clone();
            let this = cx.entity();
            action_button("detail-checkout", "Checkout", armed == Some("checkout")).on_click(
                move |_, _, cx| {
                    if armed == Some("checkout") {
                        this.update(cx, |this, _| this.detail_armed = None);
                        store.update(cx, |s, cx| {
                            s.run_git(GitAction::Checkout(full_hash.clone()), cx)
                        });
                    } else {
                        this.update(cx, |this, cx| {
                            this.detail_armed = Some("checkout");
                            cx.notify();
                        });
                    }
                },
            )
        });
        // Undo lives on the tip commit only: `reset --soft HEAD~1` rewrites
        // the branch, and offering it on an older commit would do something
        // other than what the row says. It is armed like the verbs beside it,
        // and the tooltip names what comes back (the changes, staged).
        if self
            .store
            .read(cx)
            .head_commit_message()
            .is_some_and(|_| self.store.read(cx).is_head_commit(&details.hash))
        {
            let store = self.store.clone();
            let this = cx.entity();
            let armed_now = armed == Some("undo");
            actions_row = actions_row.child(
                action_button("detail-undo", "Undo commit", armed_now).on_click(move |_, _, cx| {
                    if armed_now {
                        this.update(cx, |this, _| this.detail_armed = None);
                        store.update(cx, |s, cx| s.run_git(GitAction::UndoCommit, cx));
                    } else {
                        this.update(cx, |this, cx| {
                            this.detail_armed = Some("undo");
                            cx.notify();
                        });
                    }
                }),
            );
        }

        // the head band: subject, then author · age · SHA · N files · +a −d,
        // then the verbs, on the panel surface
        let (author, rel) = history_meta
            .as_ref()
            .map(|(_, author, rel)| (author.clone(), rel.clone()))
            .unwrap_or_else(|| ("Unknown".into(), String::new()));
        let separator = || div().text_color(theme::text_faint()).child("·");
        let meta = div()
            .mt_0p5()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_dim())
            .child(format!("{author} · {rel}"))
            .child(separator())
            .child(
                div()
                    .font_family(gpui::SharedString::from(theme::code_font()))
                    .text_color(theme::text_faint())
                    .child(short_hash.clone()),
            )
            .child(separator())
            .child(format!(
                "{file_count} {}",
                if file_count == 1 { "file" } else { "files" }
            ))
            .when_some(line_counts, |row, (additions, deletions)| {
                row.child(separator()).child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .font_family(gpui::SharedString::from(theme::code_font()))
                        .child(
                            div()
                                .text_color(theme::SUCCESS_BRIGHT)
                                .child(format!("+{additions}")),
                        )
                        .child(
                            div()
                                .text_color(theme::DANGER)
                                .child(format!("−{deletions}")),
                        ),
                )
            });
        let description_section = details
            .body
            .as_deref()
            .map(str::trim)
            .filter(|body| !body.is_empty())
            .map(|body| {
                let collapsed = self.commit_description_collapsed;
                let view = cx.entity();
                let mut section = div()
                    .mt(px(12.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(theme::hairline())
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("commit-description-toggle")
                            .debug_selector(|| "commit-description-toggle".into())
                            .a11y_button("Description")
                            .aria_expanded(!collapsed)
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.commit_description_collapsed =
                                        !this.commit_description_collapsed;
                                    cx.notify();
                                });
                            })
                            .child(icon(
                                if collapsed {
                                    "icons/icon-chevron-right.svg"
                                } else {
                                    "icons/icon-chevron-down.svg"
                                },
                                px(theme::icon_tiny()),
                                theme::text_muted(),
                            ))
                            .child(
                                div()
                                    .text_size(px(theme::font_body()))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text_dim())
                                    .child("Description"),
                            ),
                    );
                if !collapsed {
                    section = section.child(
                        div()
                            .id("commit-description-scroll")
                            .debug_selector(|| "commit-description-body".into())
                            .mt(px(8.))
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .text_size(px(theme::font_body()))
                            .text_color(theme::text())
                            .child(warpui_kit_core::text_menu::attach(
                                "commit-description-menu",
                                markdown::text_view_markdown(
                                    gpui::ElementId::Name("commit-description-text".into()),
                                    markdown::plain_text_markdown(body),
                                ),
                                warpui_kit_core::text_menu::focus(cx),
                                Some("Ctrl C".into()),
                            )),
                    );
                }
                section.into_any_element()
            });
        let head = div()
            .flex_shrink_0()
            .px_4()
            .py(px(14.))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::hairline())
            .flex()
            .flex_col()
            .child(
                div()
                    .debug_selector(|| "commit-subject".into())
                    .text_size(px(theme::font_heading()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(
                        history_meta
                            .as_ref()
                            .map(|(subject, ..)| subject.clone())
                            .unwrap_or_else(|| short_hash.clone()),
                    ),
            )
            .child(meta)
            .child(actions_row)
            .children(description_section);

        // the files rail: a 240 column's group header over one 34-high row
        // per changed file, selected file on the raised surface
        let selected_file = details
            .files
            .len()
            .checked_sub(1)
            .map(|last| self.commit_file.min(last))
            .unwrap_or(0);
        // the rail is virtualized too: a ten-thousand-file commit builds only
        // the rows on screen, and the details are an Arc so this pane does not
        // clone the whole file list on every repaint. The tree's folders fold;
        // the selection stays the file whose diff is shown.
        if !self.diff_expanded {
            self.pane_nav.register(&self.commit_rail_focus);
        }
        let rail_focused = self.commit_rail_focus.is_focused(window);
        let show_tooltips = self
            .store
            .read(cx)
            .settings_with(|settings| settings.general.show_tooltips);
        let rail_items = self.commit_rail_items(&details);
        let rail_files = details.clone();
        let rows = uniform_list(
            SharedString::from("commit-files"),
            rail_items.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|ix| match rail_items[ix].clone() {
                        RailItem::Folder(folder) => this.render_commit_folder_row(&folder, cx),
                        RailItem::File { index, depth } => this.render_commit_file_row(
                            &rail_files,
                            index,
                            selected_file,
                            depth,
                            cx,
                        ),
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0()
        .py_1()
        .track_scroll(&self.commit_rail_scroll)
        .debug_selector(|| "commit-files".into())
        .into_any_element();
        let rail_width = self.store.read(cx).pane_width(Pane::CommitRail);
        let rail = div()
            .relative()
            .w(px(rail_width))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::surface())
            .border_r_1()
            .border_color(theme::hairline())
            .track_focus(&self.commit_rail_focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.handle_commit_rail_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.commit_rail_focus.is_focused(window) {
                        window.focus(&this.commit_rail_focus, cx);
                    }
                }),
            )
            .child(Self::list_head(
                "Files",
                file_count,
                rail_focused,
                "commit-files-head-focused",
                "commit-files-head-idle",
                Some(self.render_tree_toggle(show_tooltips, cx)),
            ))
            .child(rows)
            .child(resize::handle(Pane::CommitRail));

        // the selected file's diff, through the Changes tab's own pane
        let diff = match details.files.get(selected_file) {
            Some(file) => {
                let patch_key = format!("{}|{}", details.hash, file.path);
                let row_key = (format!("commit|{patch_key}"), false);
                let (gate_prev, gate_next) = self.gate_neighbors(DiffHost::Commit, cx);
                let patch = self.detail_patches.get(&patch_key);
                self.render_diff_pane(
                    "commit-diff",
                    DiffHost::Commit,
                    &file.path,
                    patch,
                    Some(&row_key),
                    None,
                    true,
                    gate_prev.map(|target| target.path),
                    gate_next.map(|target| target.path),
                    window,
                    cx,
                )
            }
            None => div()
                .id("commit-diff")
                .debug_selector(|| "commit-diff".into())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .bg(theme::well())
                .child(diff_controls::state("No files in this commit"))
                .into_any_element(),
        };

        if self.diff_expanded {
            return diff;
        }
        resize::row(
            &self.store,
            Pane::CommitRail,
            div()
                .size_full()
                .flex()
                .flex_col()
                .min_h_0()
                .child(head)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .child(rail)
                        .child(diff),
                ),
        )
        .into_any_element()
    }

    /// One fixed-height row of the virtualized commit rail: the status
    /// letter, the dir/name split and the line counts, on the raised surface
    /// when it is the selected file.
    /// A folder row of the commit rail: the Changes list's band without the
    /// verbs — this rail is read-only.
    fn render_commit_folder_row(
        &mut self,
        folder: &FolderItem,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let folded = self.commit_folded.contains(folder.path.as_ref());
        let cursor = self.commit_cursor.as_ref()
            == Some(&RailKey {
                path: folder.path.to_string(),
                folder: true,
            });
        let selector = format!("commit-folder-{}", folder.path);
        let row_selector = selector.clone();
        let label: SharedString = format!(
            "{} ({} {})",
            folder.label,
            folder.count,
            if folder.count == 1 { "file" } else { "files" }
        )
        .into();
        let click_folder = folder.clone();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || row_selector.clone())
            .a11y_tree_item(label, Some(!folded))
            .cursor_pointer()
            .w_full()
            .h(px(COMMIT_RAIL_ROW_H))
            .pl(px(13. + folder.depth as f32 * 14.))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .when(cursor, |d| d.bg(theme::raised()))
            .hover(|s| s.bg(theme::panel()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.commit_cursor = Some(RailKey {
                    path: click_folder.path.to_string(),
                    folder: true,
                });
                this.toggle_commit_folder(&click_folder.path, cx);
                window.focus(&this.commit_rail_focus, cx);
            }))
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
                    .child(folder.label.to_string()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(folder.count.to_string()),
            )
            .into_any_element()
    }

    fn render_commit_file_row(
        &mut self,
        details: &std::sync::Arc<warp_station_core::model::GitCommitDetails>,
        index: usize,
        selected_file: usize,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let file = &details.files[index];
        let selected = index == selected_file;
        let (dir, name) = if self.tree_view {
            let name = file
                .path
                .rsplit('/')
                .next()
                .unwrap_or(file.path.as_str())
                .to_string();
            (String::new(), name)
        } else {
            match file.path.rsplit_once('/') {
                Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                None => (String::new(), file.path.clone()),
            }
        };
        let status = file.display_status_code().to_string();
        let mut counts = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .font_family(gpui::SharedString::from(theme::code_font()))
            .text_size(px(theme::font_micro()));
        if let Some(added) = file.additions.filter(|added| *added > 0) {
            counts = counts.child(
                div()
                    .text_color(theme::SUCCESS_BRIGHT)
                    .child(format!("+{added}")),
            );
        }
        if let Some(deleted) = file.deletions.filter(|deleted| *deleted > 0) {
            counts = counts.child(div().text_color(theme::DANGER).child(format!("−{deleted}")));
        }
        div()
            .id(SharedString::from(format!("commit-file-{index}")))
            .debug_selector(move || format!("commit-file-{index}"))
            .a11y_button(file.path.clone())
            .aria_selected(selected)
            .cursor_pointer()
            .flex_shrink_0()
            .w_full()
            .h(px(COMMIT_RAIL_ROW_H))
            .pl(px(13. + depth as f32 * 14.))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_l_3()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::surface()
            })
            .when(selected, |d| d.bg(theme::raised()))
            .when(!selected, |d| d.hover(|s| s.bg(theme::panel())))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_commit_file(index, cx);
                window.focus(&this.commit_rail_focus, cx);
            }))
            .child(
                div()
                    .w(px(14.))
                    .flex_shrink_0()
                    .font_family(gpui::SharedString::from(theme::code_font()))
                    .text_size(px(theme::font_mono_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(diff_controls::status_color(&status))
                    .child(status),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap_1p5()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(theme::font_meta()))
                    .child(
                        div()
                            .when(self.tree_view, |d| {
                                d.min_w_0().overflow_hidden().text_ellipsis()
                            })
                            .when(!self.tree_view, |d| d.flex_shrink_0())
                            .text_color(theme::text())
                            .child(name),
                    )
                    .when(!dir.is_empty(), |line| {
                        line.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(theme::text_muted())
                                .child(dir),
                        )
                    }),
            )
            .child(counts)
            .into_any_element()
    }

    /// The middle card: "Commit message" title, the message textarea with
    /// the wand in its corner, and the outlined commit button. An empty box
    /// turns the button into "Generate & Commit": the wand drafts the
    /// message first, then the commit fires itself.
    fn render_commit_card(
        &mut self,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (wand_active, wand_queued_here, wand_live) = {
            let state = self.store.read(cx);
            let here = state.selected_repo.as_deref();
            let active = state.wand_busy == Some(crate::net::WandKind::Commit)
                && state.wand_repo.as_deref() == here;
            let queued =
                here.is_some_and(|folder| state.wand_queued(crate::net::WandKind::Commit, folder));
            (active, queued, state.wand_busy.is_some())
        };
        let wand_on = self.store.read(cx).wand_available();
        let message_empty = self.commit_message.read(cx).value().trim().is_empty();
        // one run owns the slot at a time; a request made while it is busy
        // queues for this repo and starts when the live run ends
        let can_generate = wand_on && !wand_active && !wand_queued_here;
        let generate_now = message_empty && can_generate && !wand_live;
        let queue_generation = message_empty && can_generate && wand_live;
        let generate_and_commit = generate_now;
        let ahead = self
            .store
            .read(cx)
            .selected_entry()
            .map_or(0, |entry| entry.git_to_push_count);
        let staged = self
            .store
            .read(cx)
            .changes()
            .is_some_and(|snapshot| !snapshot.staged_files.is_empty());
        let published = self
            .store
            .read(cx)
            .selected_entry()
            .is_some_and(|entry| entry.git_branch_published);
        // Commit & Push is the default action while the commit gives the push
        // something to move: commits already ahead or staged changes the new
        // commit will add. It takes the filled primary slot and plain Commit
        // steps back to an outlined secondary. A branch without a published
        // upstream is not offered a push that would only fail; Publish owns
        // that move. With nothing to push, Commit keeps the primary slot.
        let show_commit_and_push =
            published && (ahead > 0 || staged) && !wand_active && !wand_queued_here;

        let mut card = div()
            .w_full()
            .flex_shrink_0()
            .h(px(COMMIT_BOX_H))
            .p_3()
            .border_t_1()
            .border_color(theme::hairline())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_key_down({
                        let store = self.store.clone();
                        let message = self.commit_message.clone();
                        move |event, _, cx| {
                            if event.keystroke.key == "enter"
                                && event.keystroke.modifiers.control
                                && !message.read(cx).value().trim().is_empty()
                            {
                                let text = message.read(cx).value().to_string();
                                let action = if show_commit_and_push {
                                    GitAction::CommitAndPush(text)
                                } else {
                                    GitAction::Commit(text)
                                };
                                store.update(cx, |s, cx| s.run_git(action, cx));
                            }
                        }
                    })
                    .child(
                        // the design's `textarea.area`: the recessed well with
                        // the default line, the body step on 9/10 padding
                        warpui_kit_core::field::area(
                            "commit-message",
                            &self.commit_message,
                            window,
                            cx,
                        )
                        .h_full()
                        // the well is one flex slot, not a content-sized box:
                        // without the zero floor a long draft grows the box
                        // past the card's row and paints under the button;
                        // the editor scrolls inside the fixed well instead
                        .min_h(px(0.))
                        // the card carries one accent — the commit button
                        // under the box — so the box keeps its resting edge
                        // while the draft has focus instead of turning accent
                        // and reading as a second, competing action
                        .focus(|s| s.border_color(theme::hairline())),
                    )
                    // the corner wand: overlay inside the message box
                    .when(can_generate, |box_area| {
                        let store = self.store.clone();
                        box_area.child(
                            div()
                                .id("wand-corner")
                                .a11y_button("Generate commit message")
                                .absolute()
                                .bottom_1()
                                .right_2()
                                .cursor_pointer()
                                .rounded_md()
                                .p_1()
                                .flex()
                                .hover(|s| s.bg(theme::hover_bg()))
                                .on_click(move |_, _, cx| {
                                    store.update(cx, |s, cx| {
                                        s.run_wand(crate::net::WandKind::Commit, false, cx)
                                    });
                                })
                                .child(icon(
                                    "icons/icon-wand.svg",
                                    px(theme::icon_small()),
                                    theme::text_dim(),
                                )),
                        )
                    }),
            );

        // The row can wrap on a narrow file column: without it the active
        // generation chip ("working… Cancel") painted past the card edge and
        // the Cancel control was unreachable.
        let mut button_row = div().flex().flex_row().flex_wrap().items_center().gap_2();
        // A repository with no commits has nothing to amend, so the overflow
        // that carries the rewrite is hidden then rather than failing on use.
        let has_head = self.store.read(cx).head_commit_message().is_some();

        // Commit & Push: the two steps a person takes after every real change,
        // behind one press. It draws while the branch has a published upstream
        // and the commit gives the push something to move — commits already
        // ahead or staged changes. It shares the commit button's gate — no
        // message, no commit, no push. While it draws it is the row's one
        // filled primary and sits before Commit.
        if show_commit_and_push {
            let store = self.store.clone();
            let message = self.commit_message.clone();
            let can_send = !busy && !message_empty;
            let pushing = ahead + u32::from(staged);
            let color = if can_send {
                theme::on_accent()
            } else {
                theme::text_muted()
            };
            button_row = button_row.child(
                div()
                    .id("commit-and-push")
                    .debug_selector(|| "commit-and-push".into())
                    .a11y_button("Commit and push")
                    .tooltip(crate::ui::tooltip_text(format!(
                        "Commit, then push {pushing} commit(s)"
                    )))
                    .flex_1()
                    .min_w_0()
                    .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .text_color(color)
                    .when(can_send, |d| {
                        d.cursor_pointer()
                            .bg(theme::accent())
                            .hover(|s| s.bg(theme::accent_hover()))
                            .on_click(move |_, _, cx| {
                                let text = message.read(cx).value().to_string();
                                if text.trim().is_empty() {
                                    return;
                                }
                                store.update(cx, |s, cx| {
                                    s.run_git(GitAction::CommitAndPush(text.clone()), cx)
                                });
                            })
                    })
                    .when(!can_send, |d| d.bg(theme::raised()))
                    .child(icon(
                        "icons/icon-arrow-up.svg",
                        px(theme::icon_small()),
                        color,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(theme::font_control()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child("Commit & Push"),
                    ),
            );
        }

        button_row = button_row.child({
            let store = self.store.clone();
            let message = self.commit_message.clone();
            let (generating, committing) = (
                wand_active,
                self.store.read(cx).running_job() == Some("commit"),
            );
            let working = generating || committing;
            let label = if generating {
                "Generating…"
            } else if committing {
                "Committing…"
            } else if message_empty && wand_queued_here {
                "Queued…"
            } else if generate_and_commit {
                "Generate & Commit"
            } else if queue_generation {
                "Queue & Commit"
            } else {
                "Commit"
            };
            let can_commit = !busy && (!message_empty || can_generate);
            let commit_is_primary = !show_commit_and_push;
            let color = if commit_is_primary {
                if can_commit {
                    theme::on_accent()
                } else {
                    theme::text_muted()
                }
            } else if can_commit {
                theme::text()
            } else {
                theme::text_muted()
            };
            let icon_color = if commit_is_primary {
                color
            } else {
                theme::text_dim()
            };
            div()
                .id("commit-button")
                .debug_selector(|| "commit-button".into())
                .a11y_button(label)
                .tooltip(crate::ui::tooltip_text(label))
                .cursor_pointer()
                .when(commit_is_primary, |b| b.flex_1().min_w_0())
                .when(!commit_is_primary, |b| {
                    b.flex_shrink_0()
                        .px_3()
                        .border_1()
                        .border_color(theme::line_strong())
                        .bg(theme::panel())
                })
                .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .gap_1p5()
                .text_color(color)
                .when(commit_is_primary && can_commit, |b| {
                    b.bg(theme::accent()).hover(|s| s.bg(theme::accent_hover()))
                })
                .when(commit_is_primary && !can_commit, |b| b.bg(theme::raised()))
                .when(!commit_is_primary && can_commit, |b| {
                    b.hover(|s| s.bg(theme::raised()))
                })
                .when(!commit_is_primary && !can_commit, |b| b.opacity(0.45))
                .on_click(move |_, _, cx| {
                    if busy {
                        return;
                    }
                    // the box only exists with staged files, but the state may
                    // have changed since this frame was built
                    let staged = store
                        .read(cx)
                        .changes()
                        .is_some_and(|snapshot| !snapshot.staged_files.is_empty());
                    if !staged {
                        return;
                    }
                    let text = message.read(cx).value().to_string();
                    if text.trim().is_empty() {
                        // no wand, or this repo's request is already live or
                        // queued: there is nothing this click could start
                        if !can_generate {
                            return;
                        }
                        // empty box: generate, then commit in this repo once
                        // the run lands — even if another repo is on screen
                        // by then; the store owns that follow-up
                        store.update(cx, |s, cx| {
                            s.run_wand(crate::net::WandKind::Commit, true, cx)
                        });
                        return;
                    }
                    store.update(cx, |s, cx| s.run_git(GitAction::Commit(text.clone()), cx));
                })
                .when(working, |b| {
                    b.child(status_spinner(
                        "commit-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_small()),
                        color,
                    ))
                })
                .when(!working, |b| {
                    b.child(icon(
                        if generate_and_commit
                            || queue_generation
                            || (message_empty && wand_queued_here)
                        {
                            "icons/icon-wand.svg"
                        } else {
                            "icons/icon-check.svg"
                        },
                        px(theme::icon_small()),
                        icon_color,
                    ))
                })
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color)
                        .child(label),
                )
        });
        if wand_active {
            let store = self.store.clone();
            button_row = button_row.child(
                div()
                    .id("wand-cancel")
                    .debug_selector(|| "wand-cancel".into())
                    .a11y_button("Cancel generation")
                    .tooltip(crate::ui::tooltip_text("Cancel generation".to_string()))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                    .px_2p5()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::line_strong())
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_dim())
                    .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                    .on_click(move |_, _, cx| store.update(cx, |s, cx| s.cancel_wand(cx)))
                    .child(icon(
                        "icons/icon-close.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    ))
                    .child("Cancel"),
            );
        }
        if wand_queued_here {
            let store = self.store.clone();
            let folder = self
                .store
                .read(cx)
                .selected_repo
                .clone()
                .unwrap_or_default();
            button_row = button_row.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text_dim())
                    .child(icon(
                        "icons/icon-wand.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    ))
                    .child("queued…")
                    // the request waits for the slot: pulling it back must
                    // not stop the run that is live now
                    .child(
                        div()
                            .id("wand-dequeue")
                            .debug_selector(|| "wand-dequeue".into())
                            .a11y_button("Cancel queued generation")
                            .cursor_pointer()
                            .ml_2()
                            .px_1p5()
                            .rounded(px(4.))
                            .text_color(theme::text_dim())
                            .hover(|s| s.bg(theme::hover_bg()).text_color(theme::text()))
                            .on_click(move |_, _, cx| {
                                store.update(cx, |s, cx| {
                                    s.dequeue_wand(crate::net::WandKind::Commit, &folder, cx)
                                })
                            })
                            .child("Cancel"),
                    ),
            );
        }
        if has_head {
            let view = cx.entity();
            button_row = button_row.child(
                div()
                    .id("commit-options")
                    .debug_selector(|| "commit-options".into())
                    .a11y_button("More commit actions")
                    .tooltip(crate::ui::tooltip_text("More commit actions".to_string()))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                    .w(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme::text_dim())
                    .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                    .on_click(move |event, window, cx| {
                        let at = event.position();
                        view.update(cx, |this, cx| {
                            this.open_commit_options(at, window, cx);
                        });
                    })
                    .child(icon(
                        "icons/icon-ellipsis-vertical.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            );
        }
        card = card.child(button_row);
        card.into_any_element()
    }

    /// The detail head's branch selector: the shared picker, sized to the pane,
    /// with its popup mounted under it. The head owns the row around it.
    pub(crate) fn branch_picker_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let compact = self.store.read(cx).pane_width < BRANCH_COMPACT_BELOW;
        let width = if compact { BRANCH_W_COMPACT } else { BRANCH_W };
        let popup = self
            .branch_picker
            .update(cx, |picker, cx| picker.overlay_popup(window, cx));
        div()
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .child(self.branch_picker.clone())
            .children(popup.map(|popup| {
                gpui::deferred(
                    div()
                        .absolute()
                        .top(px(HEAD_PICKER_POPUP_TOP))
                        .left(px(-PICKER_PANEL_INSET))
                        // the panel keeps the form's full width when the
                        // selector itself narrows on a stacked pane
                        .w(px(BRANCH_W + 2. * PICKER_PANEL_INSET))
                        .child(popup),
                )
            }))
            .into_any_element()
    }

    /// The detail head's git verbs in the shelf's order: only what can act now
    /// is drawn; the running and just-landed verb stay so their state is never
    /// yanked away. Stash is an entry point and always present; the pushed
    /// branch's PR shortcut follows it when the branch has one.
    pub(crate) fn git_verbs_element(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (
            branch,
            has_remote,
            published,
            to_push,
            to_pull,
            job,
            finished,
            stash_count,
            pull_shortcut,
            pane_width,
            show_tooltips,
        ) = {
            let store = self.store.read(cx);
            let entry = store.selected_entry();
            (
                entry.and_then(|e| e.git_branch_name.clone()),
                entry.is_some_and(|e| e.git_has_remote),
                entry.is_some_and(|e| e.git_branch_published),
                entry.map_or(0, |e| e.git_to_push_count),
                entry.map_or(0, |e| e.git_to_pull_count),
                store.running_job(),
                store.finished_job(),
                store.stashes.len(),
                store.pull_shortcut(),
                store.pane_width,
                store.settings_with(|settings| settings.general.show_tooltips),
            )
        };
        let busy = self.store.read(cx).git_busy();
        let show_words = pane_width >= VERB_COMPACT_BELOW;
        let this = cx.entity();
        let store = self.store.clone();

        let action = |icon_path: &'static str,
                      label: &'static str,
                      enabled: bool,
                      badge: Option<(u32, gpui::Rgba)>,
                      git: GitAction| {
            let store = store.clone();
            let running = job == Some(git.label());
            let landed = finished == Some(git.label());
            let word = if running {
                crate::net::git_working_word(git.label())
            } else if landed {
                crate::net::git_done_word(git.label())
            } else {
                label
            };
            head_verb_button(
                icon_path,
                label,
                word,
                word,
                enabled,
                badge,
                running,
                landed,
                show_words,
                move |_, _, cx| {
                    cx.stop_propagation();
                    store.update(cx, |s, cx| s.run_git(git.clone(), cx));
                },
            )
        };

        // Only the verbs that can do something right now: a pull with nothing
        // behind, a push with nothing ahead, or a fetch with no remote is not
        // offered at all. The running/just-landed button stays visible so its
        // progress and past-tense confirmation are not yanked away.
        let on_branch = branch.as_deref().is_some_and(|name| name != "(detached)");
        let visible =
            |label: &str, relevant: bool| relevant || job == Some(label) || finished == Some(label);
        let mut bar = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.));
        if visible("fetch", has_remote) {
            bar = bar.child(action(
                "icons/icon-cloud-download.svg",
                "Fetch",
                !busy,
                None,
                GitAction::Fetch,
            ));
        }
        if visible("pull", has_remote && on_branch && to_pull > 0) {
            bar = bar.child(action(
                "icons/icon-arrow-down.svg",
                "Pull",
                !busy,
                (to_pull > 0).then_some((to_pull, theme::BEHIND)),
                GitAction::Pull,
            ));
        }
        match branch.clone() {
            // a branch the remote does not have yet: publishing is the move
            Some(name)
                if has_remote
                    && on_branch
                    && (!published || job == Some("publish") || finished == Some("publish")) =>
            {
                bar = bar.child(action(
                    "icons/icon-arrow-up.svg",
                    "Publish",
                    !busy,
                    None,
                    GitAction::Publish { branch: name },
                ));
            }
            Some(_)
                if has_remote
                    && on_branch
                    && (to_push > 0 || job == Some("push") || finished == Some("push")) =>
            {
                bar = bar.child(action(
                    "icons/icon-arrow-up.svg",
                    "Push",
                    !busy,
                    (to_push > 0).then_some((to_push, theme::AHEAD)),
                    GitAction::Push,
                ));
            }
            _ => {}
        }
        if visible(
            "sync",
            has_remote && on_branch && (to_pull > 0 || to_push > 0),
        ) {
            bar = bar.child(action(
                "icons/icon-refresh.svg",
                "Sync",
                !busy,
                None,
                GitAction::Sync,
            ));
        }
        // Stash is an entry point, not a verb: it is always present and opens
        // the sheet. The count is the same parked-changes colour the Changes
        // head uses; zero parks nothing to show.
        let stash_aria = if stash_count == 0 {
            "Stash — no parked changes. View and create stashes.".to_string()
        } else {
            format!("Stash — {stash_count} parked. View and create stashes.")
        };
        bar = bar.child(head_verb_button(
            "icons/icon-package.svg",
            "Stash",
            "Stash",
            stash_aria,
            true,
            (stash_count > 0).then_some((stash_count as u32, theme::CHANGES)),
            false,
            false,
            show_words,
            move |_, window, cx| {
                cx.stop_propagation();
                // the sheet is a mode of the Changes body: selecting that tab
                // first, as the palette's Stash entry does, gives it a body to
                // sit over whatever tab the press came from
                store.update(cx, |s, cx| {
                    if s.active_detail_tab() != crate::store::WorkspaceTab::Changes {
                        s.select_detail_tab(crate::store::WorkspaceTab::Changes, cx);
                    }
                });
                this.update(cx, |view, cx| view.open_stash_sheet(window, cx));
            },
        ));
        // the pushed branch's next step: the form, or the pull request that
        // already has this head. It is state, so it survives a restart and a
        // repo switch; the Workflow setting only decides whether it also opens
        // by itself.
        if let Some(shortcut) = pull_shortcut {
            // the shelf is tight on a stacked pane: the verb keeps its icon
            // and shortens its word, the full sentence stays the tooltip
            let compact = pane_width < 900.;
            bar = bar.child(pull_shortcut_button(
                shortcut,
                self.store.clone(),
                compact,
                show_tooltips,
            ));
        }
        bar.into_any_element()
    }

    /// The Stash sheet: a scrim over the Changes body and a right-anchored
    /// panel with the parked entries' rail and the selected entry's detail.
    /// The panel is always 90% of the pane's width, whatever the window size.
    fn render_stash_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        self.stash_sheet.as_ref()?;
        if std::mem::take(&mut self.stash_message_clear) {
            self.stash_message
                .update(cx, |field, cx| field.set_value("", window, cx));
        }
        if std::mem::take(&mut self.stash_restore_sheet_focus) {
            window.focus(&self.stash_focus, cx);
        }
        self.drain_stash_patches(cx);
        self.ensure_stash_requests(cx);
        let (count, repo_name, stashes) = {
            let store = self.store.read(cx);
            (
                store.stashes.len(),
                store
                    .selected_entry()
                    .map(|entry| entry.name.clone())
                    .unwrap_or_default(),
                store.stashes.clone(),
            )
        };
        let parked = if count == 1 {
            "1 parked change".to_string()
        } else {
            format!("{count} parked changes")
        };
        let subtitle = if repo_name.is_empty() {
            parked
        } else {
            format!("{parked} in {repo_name}")
        };
        let scrim = div()
            .id("stash-scrim")
            .debug_selector(|| "stash-scrim".to_string())
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::SCRIM)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_stash_sheet(cx);
                    cx.stop_propagation();
                }),
            );
        let selected = self
            .stash_sheet
            .as_ref()
            .and_then(|sheet| sheet.selected.clone());
        let selected_file = self.stash_sheet.as_ref().map_or(0, |sheet| sheet.file);
        let selected_entry = selected
            .as_ref()
            .and_then(|hash| stashes.iter().find(|entry| &entry.hash == hash).cloned());
        let this = cx.entity();
        let rail = self.render_stash_rail(&stashes, selected.as_deref(), cx);
        let detail = match selected_entry {
            Some(entry) => self.render_stash_detail(&entry, selected_file, window, cx),
            None => stash_empty_state(
                "No stashes",
                "Changes you park with New stash will appear here.",
            ),
        };
        let mut body = div().flex_1().min_h_0().flex().flex_row();
        if !self.diff_expanded {
            body = body.child(rail);
        }
        let body = body.child(detail);
        let composer = self
            .stash_sheet
            .as_ref()
            .is_some_and(|sheet| sheet.composer_open)
            .then(|| self.render_stash_composer(window, cx));
        let sheet = div()
            .id("stash-sheet")
            .debug_selector(|| "stash-sheet".to_string())
            .role(gpui::Role::Dialog)
            .aria_label("Stashes")
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(relative(0.9))
            .occlude()
            .track_focus(&self.stash_focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.dismiss_stash_overlay(cx);
                    if this.stash_sheet.is_some() {
                        window.focus(&this.stash_focus, cx);
                    } else {
                        window.focus(&this.file_focus, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .bg(theme::surface())
            .border_l_1()
            .border_color(theme::line_strong())
            .shadow_lg()
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(54.))
                    .px_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(icon(
                        "icons/icon-package.svg",
                        px(theme::icon_small()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Stashes"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_faint())
                            .child(subtitle),
                    )
                    .child(div().flex_1())
                    .child(crate::ui::neutral_button("stash-new", "New stash", true, {
                        let this = this.clone();
                        move |_, window, cx| {
                            this.update(cx, |view, cx| view.open_stash_composer(window, cx));
                        }
                    }))
                    .child(
                        icon_button("stash-close", "Close stashes")
                            .debug_selector(|| "stash-close".to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_stash_sheet(cx);
                            }))
                            .child(icon(
                                "icons/icon-close.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            )),
                    ),
            )
            .children(composer)
            .child(body);
        Some(
            div()
                .id("stash-layer")
                .absolute()
                .inset_0()
                .child(scrim)
                .child(sheet)
                .into_any_element(),
        )
    }

    /// The New stash composer above the rail/detail: an optional message, the
    /// all-vs-staged scope, the untracked switch when All changes has untracked
    /// files, and the unique-file count that drives the primary verb's label
    /// and enabled state.
    fn render_stash_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (include_untracked, staged_only, composer_open) = self
            .stash_sheet
            .as_ref()
            .map(|sheet| {
                (
                    sheet.include_untracked,
                    sheet.staged_only,
                    sheet.composer_open,
                )
            })
            .unwrap_or((true, false, false));
        if !composer_open {
            return div().into_any_element();
        }
        let include_untracked = include_untracked && !staged_only;
        let (loaded, changes, busy, branch) = {
            let store = self.store.read(cx);
            (
                store.changes_loaded_for.is_some(),
                store.changes().cloned(),
                store.git_busy(),
                store
                    .selected_entry()
                    .and_then(|entry| entry.git_branch_name.clone())
                    .unwrap_or_else(|| "(detached)".into()),
            )
        };
        let (total, untracked, staged) = stash_change_counts(changes.as_ref());
        let tracked = total.saturating_sub(untracked);
        let has_unstaged_tracked = changes.as_ref().is_some_and(|snapshot| {
            snapshot
                .unstaged_files
                .iter()
                .any(|file| file.status_code != "?")
        });
        let included = if staged_only {
            staged
        } else if include_untracked {
            total
        } else {
            tracked
        };
        let hint = if !loaded {
            "Waiting for the working tree…".to_string()
        } else if total == 0 {
            "Working tree is clean — nothing to stash.".to_string()
        } else if staged_only {
            if staged == 0 {
                "No staged changes — stage files before stashing them.".to_string()
            } else {
                let mut hint = if staged == 1 {
                    "1 staged file will be stashed".to_string()
                } else {
                    format!("{staged} staged files will be stashed")
                };
                if has_unstaged_tracked || untracked > 0 {
                    let leftovers = if has_unstaged_tracked && untracked > 0 {
                        "unstaged and untracked"
                    } else if has_unstaged_tracked {
                        "unstaged"
                    } else {
                        "untracked"
                    };
                    hint.push_str(&format!(" · {leftovers} changes stay in the working tree"));
                }
                hint
            }
        } else if included == 0 {
            "Only untracked files — include them to stash.".to_string()
        } else if !include_untracked && untracked > 0 {
            format!(
                "{included} of {total} changed files will be stashed · {untracked} untracked will stay in the working tree"
            )
        } else {
            let mut hint = format!(
                "{} on {} · {} modified",
                if total == 1 {
                    "1 changed file".to_string()
                } else {
                    format!("{total} changed files")
                },
                branch,
                tracked
            );
            if untracked > 0 {
                hint.push_str(&format!(", {untracked} untracked"));
            }
            hint
        };
        let this = cx.entity();
        let message_field = warpui_kit_core::field::custom(
            "stash-message-field",
            &self.stash_message,
            window,
            cx,
            |input| input,
        );
        let toggle = (untracked > 0 && !staged_only).then(|| {
            let this = this.clone();
            let label = format!("Include untracked ({untracked})");
            div()
                .id("stash-untracked")
                .debug_selector(|| "stash-untracked".to_string())
                .a11y_toggle(label.clone(), include_untracked)
                .test_support()
                .cursor_pointer()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                .px_2()
                .rounded(px(6.))
                .border_1()
                .border_color(theme::line_strong())
                .bg(theme::surface())
                .hover(|s| s.bg(theme::raised()))
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| view.toggle_stash_untracked(cx));
                })
                .child(
                    div()
                        .w(px(36.))
                        .h(px(20.))
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .px(px(2.))
                        .rounded_full()
                        .bg(if include_untracked {
                            theme::accent()
                        } else {
                            theme::border_light()
                        })
                        .when(include_untracked, |track| track.justify_end())
                        .when(!include_untracked, |track| track.justify_start())
                        .child(div().size(px(16.)).rounded_full().bg(theme::surface())),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(label),
                )
        });
        let scope_view = this.clone();
        let scope = warpui_kit_core::settings::segmented(
            "stash-scope",
            vec![
                warpui_kit_core::settings::Choice::new("all", "All changes", !staged_only),
                warpui_kit_core::settings::Choice::new("staged", "Staged only", staged_only),
            ],
            move |key, _, cx| {
                let staged_only = key.as_ref() == "staged";
                scope_view.update(cx, |view, cx| view.set_stash_staged_only(staged_only, cx));
            },
        );
        let submit_label = if included == 0 {
            "Nothing to stash".to_string()
        } else if staged_only {
            if included == 1 {
                "Stash 1 staged change".to_string()
            } else {
                format!("Stash {included} staged changes")
            }
        } else if included == 1 {
            "Stash 1 change".to_string()
        } else {
            format!("Stash {included} changes")
        };
        let can_submit = included > 0 && !busy;
        div()
            .flex_shrink_0()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_1p5()
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.))
                            .max_w(px(420.))
                            .child(message_field),
                    )
                    .child(scope)
                    .children(toggle)
                    .child(div().flex_1())
                    .child(crate::ui::neutral_button("stash-cancel", "Cancel", true, {
                        let this = this.clone();
                        move |_, window, cx| {
                            this.update(cx, |view, cx| {
                                view.close_stash_composer(cx);
                                window.focus(&view.stash_focus, cx);
                            });
                        }
                    }))
                    .child(crate::ui::primary_button(
                        "stash-submit",
                        submit_label,
                        can_submit,
                        {
                            let this = this.clone();
                            move |_, _, cx| {
                                this.update(cx, |view, cx| view.submit_stash_composer(cx));
                            }
                        },
                    )),
            )
            .child(
                div()
                    .id("stash-composer-hint")
                    .debug_selector(|| "stash-composer-hint".to_string())
                    .role(gpui::Role::Label)
                    .aria_label(hint.clone())
                    .test_support()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_faint())
                    .child(hint),
            )
            .into_any_element()
    }

    /// The sheet's left rail: a compact head and one fixed-height row per
    /// stash, newest first. Rows read their summary from the store, so a
    /// summary landing repaints the row without rebuilding the list.
    fn render_stash_rail(
        &mut self,
        stashes: &[StashEntry],
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let rail_head = div()
            .flex_shrink_0()
            .h(px(34.))
            .px(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme::hairline())
            .text_size(px(theme::font_micro()))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_faint())
            .child("Newest first")
            .child(div().flex_1())
            .child(format!("{} parked", stashes.len()));
        let body: gpui::AnyElement = if stashes.is_empty() {
            stash_empty_state(
                "No stashes",
                "Changes you park with New stash will appear here.",
            )
        } else {
            let entries = stashes.to_vec();
            let selected = selected.map(|hash| hash.to_string());
            uniform_list(
                SharedString::from("stash-rail"),
                entries.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    range
                        .map(|index| {
                            let entry = &entries[index];
                            let selected = selected.as_deref() == Some(entry.hash.as_str());
                            this.render_stash_rail_row(entry, index, selected, cx)
                        })
                        .collect()
                }),
            )
            .flex_1()
            .min_h_0()
            .track_scroll(&self.stash_rail_scroll)
            .debug_selector(|| "stash-rail".to_string())
            .into_any_element()
        };
        div()
            .w(px(STASH_RAIL_W))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::surface())
            .border_r_1()
            .border_color(theme::hairline())
            .child(rail_head)
            .child(body)
            .into_any_element()
    }

    /// One rail row: message, branch and age, then summary and the reflog
    /// name. The OID, not the visible reference, is what the click selects.
    fn render_stash_rail_row(
        &mut self,
        entry: &StashEntry,
        list_index: usize,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let summary = self
            .store
            .read(cx)
            .stash_summaries
            .get(&entry.hash)
            .cloned();
        let branch = entry.branch.clone().unwrap_or_else(|| "(detached)".into());
        let when = warp_station_core::rel_time::format(entry.when);
        let selector = format!("stash-row-{}", entry.hash);
        let click_hash = entry.hash.clone();
        let mut stats = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .text_size(px(theme::font_micro()))
            .text_color(theme::text_faint());
        if let Some(summary) = summary {
            stats = stats.child(format!(
                "{} {}",
                summary.files,
                if summary.files == 1 { "file" } else { "files" }
            ));
            if let Some((additions, deletions)) = summary.line_counts() {
                stats = stats
                    .child(
                        div()
                            .text_color(theme::SUCCESS_BRIGHT)
                            .child(format!("+{additions}")),
                    )
                    .child(
                        div()
                            .text_color(theme::DANGER)
                            .child(format!("−{deletions}")),
                    );
            }
        }
        stats = stats.child(
            div()
                .ml_auto()
                .font_family(SharedString::from(theme::code_font()))
                .child(entry.reference.clone()),
        );
        div()
            .id(SharedString::from(format!("stash-row-id-{list_index}")))
            .debug_selector(move || selector.clone())
            .a11y_button(format!("Select stash: {}", entry.message))
            .aria_selected(selected)
            .cursor_pointer()
            .w_full()
            .h(px(STASH_RAIL_ROW_H))
            .flex()
            .flex_row()
            .when(selected, |row| row.bg(theme::raised()))
            .when(!selected, |row| row.hover(|s| s.bg(theme::panel())))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_stash(click_hash.clone(), list_index, cx);
                window.focus(&this.stash_focus, cx);
            }))
            .child(
                div()
                    .w(px(3.))
                    .h_full()
                    .flex_shrink_0()
                    .when(selected, |bar| bar.bg(theme::accent()))
                    .when(!selected, |bar| bar.bg(theme::surface())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(px(10.))
                    .pr(px(9.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(entry.message.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_faint())
                            .child(icon(
                                "icons/icon-source-branch.svg",
                                px(theme::icon_tiny()),
                                theme::text_faint(),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family(SharedString::from(theme::code_font()))
                                    .child(branch),
                            )
                            .child(div().flex_shrink_0().child("·"))
                            .child(div().flex_shrink_0().child(when)),
                    )
                    .child(stats),
            )
            .into_any_element()
    }

    /// The selected stash's right side: its head over the file band and the
    /// selected file's diff. The detail is keyed by the stash OID; a response
    /// for another id is ignored through the store's `stash_details_for`.
    fn render_stash_detail(
        &mut self,
        entry: &StashEntry,
        file_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let hash = entry.hash.clone();
        let this = cx.entity();
        let drop_armed = self
            .stash_sheet
            .as_ref()
            .and_then(|sheet| sheet.drop_armed.as_deref())
            == Some(hash.as_str());
        let composer_open = self
            .stash_sheet
            .as_ref()
            .is_some_and(|sheet| sheet.composer_open);
        let (details_ready, details, summary, busy) = {
            let store = self.store.read(cx);
            (
                store.stash_details_for.as_deref() == Some(hash.as_str()),
                store
                    .stash_details
                    .clone()
                    .filter(|details| details.hash == hash),
                store.stash_summaries.get(&hash).cloned(),
                store.git_busy(),
            )
        };
        let (file_count, line_counts) = match details.as_ref() {
            Some(details) => (Some(details.files.len()), details.line_counts()),
            None => (
                summary.as_ref().map(|summary| summary.files),
                summary.as_ref().and_then(|summary| summary.line_counts()),
            ),
        };
        let branch = entry.branch.clone().unwrap_or_else(|| "(detached)".into());
        let when = warp_station_core::rel_time::format(entry.when);
        let separator = || div().text_color(theme::text_faint()).child("·");
        let mut facts = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted())
            .child(icon(
                "icons/icon-source-branch.svg",
                px(theme::icon_tiny()),
                theme::text_faint(),
            ))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(SharedString::from(theme::code_font()))
                    .child(branch),
            )
            .child(separator())
            .child(div().flex_shrink_0().child(when));
        if let Some(file_count) = file_count {
            facts = facts.child(separator()).child(format!(
                "{} {}",
                file_count,
                if file_count == 1 { "file" } else { "files" }
            ));
        }
        if let Some((additions, deletions)) = line_counts {
            facts = facts.child(separator()).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .font_family(SharedString::from(theme::code_font()))
                    .child(
                        div()
                            .text_color(theme::SUCCESS_BRIGHT)
                            .child(format!("+{additions}")),
                    )
                    .child(
                        div()
                            .text_color(theme::DANGER)
                            .child(format!("−{deletions}")),
                    ),
            );
        }
        let enabled = !busy;
        let restore_click = {
            let this = this.clone();
            let hash = hash.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |view, cx| {
                    view.run_stash_verb(hash.clone(), StashVerb::Restore, cx)
                });
            }
        };
        let restore = if composer_open {
            crate::ui::neutral_button_named(
                "stash-restore",
                "Restore",
                "Restore stash (apply and remove)",
                enabled,
                restore_click,
            )
        } else {
            crate::ui::primary_button("stash-restore", "Restore", enabled, restore_click)
        };
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(restore)
            .child(crate::ui::neutral_button_named(
                "stash-apply",
                "Apply",
                "Apply stash and keep it",
                enabled,
                {
                    let this = this.clone();
                    let hash = hash.clone();
                    move |_, _, cx| {
                        this.update(cx, |view, cx| {
                            view.run_stash_verb(hash.clone(), StashVerb::Apply, cx)
                        });
                    }
                },
            ))
            .child(stash_drop_button(drop_armed, enabled, {
                let this = this.clone();
                let hash = hash.clone();
                move |_, _, cx| {
                    this.update(cx, |view, cx| view.handle_stash_drop(hash.clone(), cx));
                }
            }));
        let head = div()
            .flex_shrink_0()
            .px_4()
            .py(px(14.))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::hairline())
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(entry.message.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(SharedString::from(theme::code_font()))
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_faint())
                            .child(entry.reference.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(facts)
                    .child(div().flex_1())
                    .child(actions),
            );
        if !details_ready {
            let mut pane = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .bg(theme::panel());
            if !self.diff_expanded {
                pane = pane.child(head);
            }
            return pane
                .child(diff_controls::state("Loading stash…"))
                .into_any_element();
        }
        let Some(details) = details else {
            let mut pane = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .bg(theme::panel());
            if !self.diff_expanded {
                pane = pane.child(head);
            }
            return pane
                .child(diff_controls::state("Couldn't read this stash."))
                .into_any_element();
        };
        let selected_file = details
            .files
            .len()
            .checked_sub(1)
            .map(|last| file_index.min(last))
            .unwrap_or(0);
        let items = self.stash_file_items(&details);
        let items_len = items.len();
        let files_band = if items_len == 0 {
            None
        } else {
            let items_for_rows = items.clone();
            let details_for_rows = details.clone();
            let file_rows = uniform_list(
                SharedString::from("stash-files"),
                items_for_rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    range
                        .map(|index| match items_for_rows[index].clone() {
                            RailItem::Folder(folder) => this.render_stash_folder_row(&folder, cx),
                            RailItem::File { index, depth } => this.render_stash_file_row(
                                &details_for_rows,
                                index,
                                selected_file,
                                depth,
                                cx,
                            ),
                        })
                        .collect()
                }),
            )
            .flex_1()
            .min_h_0()
            .track_scroll(&self.stash_file_scroll)
            .debug_selector(|| "stash-files".to_string())
            .into_any_element();
            let band_h =
                (STASH_FILES_HEAD_H + items_len as f32 * COMMIT_RAIL_ROW_H).min(STASH_FILES_MAX_H);
            let show_tooltips = self
                .store
                .read(cx)
                .settings_with(|settings| settings.general.show_tooltips);
            let tree_toggle = self.render_tree_toggle(show_tooltips, cx);
            let files_head = div()
                .flex_shrink_0()
                .h(px(STASH_FILES_HEAD_H))
                .pl(px(14.))
                .pr_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(theme::hairline())
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_faint())
                .child("Files")
                .child(details.files.len().to_string())
                .child(div().flex_1())
                .child(tree_toggle);
            Some(
                div()
                    .flex_shrink_0()
                    .h(px(band_h))
                    .flex()
                    .flex_col()
                    .bg(theme::surface())
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(files_head)
                    .child(file_rows)
                    .into_any_element(),
            )
        };
        let diff = match details.files.get(selected_file) {
            Some(file) => {
                let patch_key = format!("{}|{}", details.hash, file.path);
                let row_key = (format!("stash|{patch_key}"), false);
                let (gate_prev, gate_next) = self.gate_neighbors(DiffHost::Stash, cx);
                let patch = self.stash_patches.get(&patch_key);
                self.render_diff_pane(
                    "stash-diff",
                    DiffHost::Stash,
                    &file.path,
                    patch,
                    Some(&row_key),
                    None,
                    false,
                    gate_prev.map(|target| target.path),
                    gate_next.map(|target| target.path),
                    window,
                    cx,
                )
            }
            None => div()
                .id("stash-diff")
                .debug_selector(|| "stash-diff".into())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .bg(theme::well())
                .child(diff_controls::state("No files in this stash"))
                .into_any_element(),
        };
        let mut pane = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::panel());
        if !self.diff_expanded {
            pane = pane.child(head).children(files_band);
        }
        pane.child(diff).into_any_element()
    }

    /// One folder row of the stash file band: the same tree affordances as the
    /// commit rail, folded against the sheet's own session state.
    fn render_stash_folder_row(
        &mut self,
        folder: &FolderItem,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let folded = self
            .stash_sheet
            .as_ref()
            .is_some_and(|sheet| sheet.folded.contains(folder.path.as_ref()));
        let selector = format!("stash-folder-{}", folder.path);
        let row_selector = selector.clone();
        let label: SharedString = format!(
            "{} ({} {})",
            folder.label,
            folder.count,
            if folder.count == 1 { "file" } else { "files" }
        )
        .into();
        let click_folder = folder.clone();
        div()
            .id(SharedString::from(selector))
            .debug_selector(move || row_selector.clone())
            .a11y_tree_item(label, Some(!folded))
            .cursor_pointer()
            .w_full()
            .h(px(COMMIT_RAIL_ROW_H))
            .pl(px(13. + folder.depth as f32 * 14.))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .hover(|s| s.bg(theme::panel()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_stash_folder(click_folder.path.as_ref(), cx);
                window.focus(&this.stash_focus, cx);
            }))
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
                    .child(folder.label.to_string()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(folder.count.to_string()),
            )
            .into_any_element()
    }

    /// One file row of the stash file band: status letter, name (and path when
    /// the tree switch is off) and the line counts.
    fn render_stash_file_row(
        &mut self,
        details: &GitStashDetails,
        index: usize,
        selected_file: usize,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let file = &details.files[index];
        let selected = index == selected_file;
        let (dir, name) = if self.tree_view {
            let name = file
                .path
                .rsplit('/')
                .next()
                .unwrap_or(file.path.as_str())
                .to_string();
            (String::new(), name)
        } else {
            match file.path.rsplit_once('/') {
                Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                None => (String::new(), file.path.clone()),
            }
        };
        let status = file.display_status_code().to_string();
        let mut counts = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .font_family(SharedString::from(theme::code_font()))
            .text_size(px(theme::font_micro()));
        if let Some(added) = file.additions.filter(|added| *added > 0) {
            counts = counts.child(
                div()
                    .text_color(theme::SUCCESS_BRIGHT)
                    .child(format!("+{added}")),
            );
        }
        if let Some(deleted) = file.deletions.filter(|deleted| *deleted > 0) {
            counts = counts.child(div().text_color(theme::DANGER).child(format!("−{deleted}")));
        }
        div()
            .id(SharedString::from(format!("stash-file-{index}")))
            .debug_selector(move || format!("stash-file-{index}"))
            .a11y_button(file.path.clone())
            .aria_selected(selected)
            .cursor_pointer()
            .flex_shrink_0()
            .w_full()
            .h(px(COMMIT_RAIL_ROW_H))
            .pl(px(13. + depth as f32 * 14.))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_l_3()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::surface()
            })
            .when(selected, |d| d.bg(theme::raised()))
            .when(!selected, |d| d.hover(|s| s.bg(theme::panel())))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_stash_file(index, cx);
                window.focus(&this.stash_focus, cx);
            }))
            .child(
                div()
                    .w(px(14.))
                    .flex_shrink_0()
                    .font_family(SharedString::from(theme::code_font()))
                    .text_size(px(theme::font_mono_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(diff_controls::status_color(&status))
                    .child(status),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap_1p5()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(theme::font_meta()))
                    .child(
                        div()
                            .when(self.tree_view, |d| {
                                d.min_w_0().overflow_hidden().text_ellipsis()
                            })
                            .when(!self.tree_view, |d| d.flex_shrink_0())
                            .text_color(theme::text())
                            .child(name),
                    )
                    .when(!dir.is_empty(), |line| {
                        line.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(theme::text_muted())
                                .child(dir),
                        )
                    }),
            )
            .child(counts)
            .into_any_element()
    }

    /// The branch row's context menu: check the row out, copy its name, delete
    /// it. It opens at the pointer, closes on any press outside, on Escape, and
    /// after an action. The detail head mounts it at the pane root so it can
    /// open over the branch selector from any tab.
    pub(crate) fn render_branch_menu(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.branch_ui.borrow().menu.clone()?;
        let (current, busy) = {
            let store = self.store.read(cx);
            (
                store
                    .selected_entry()
                    .and_then(|entry| entry.git_branch_name.clone())
                    .unwrap_or_default(),
                store.git_busy(),
            )
        };
        let branch = menu.branch.clone();
        let mut card = crate::ui::pull_request::menu_shell("branch-row-menu");
        card = card.child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(branch.clone()),
        );

        let store = self.store.clone();
        let this = cx.entity();
        let delete_armed = menu.delete_armed;
        for verb in BranchVerb::ALL {
            let mut spec = verb.spec(&branch, &current, menu.is_remote, busy);
            if verb == BranchVerb::Delete && delete_armed {
                spec.label = SharedString::from("Confirm delete");
            }
            if verb == BranchVerb::Delete {
                card = card.child(crate::ui::pull_request::menu_divider());
            }
            let target = store.clone();
            let name = branch.clone();
            let view = this.clone();
            let row = spec.id;
            card = card.child(spec.menu_row(row, theme::font_control(), move |_, _, cx| {
                if verb == BranchVerb::Delete && !delete_armed {
                    // the table marks this verb irreversible: the first press
                    // arms it, the row then reads "Confirm delete"
                    view.update(cx, |view, cx| {
                        if let Some(menu) = view.branch_ui.borrow_mut().menu.as_mut() {
                            menu.delete_armed = true;
                        }
                        cx.notify();
                    });
                } else {
                    verb.run(&target, &name, cx);
                    view.update(cx, |view, cx| view.close_branch_menu(cx));
                }
            }));
        }

        let catcher = div()
            .id("branch-menu-catcher")
            .debug_selector(|| "branch-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_branch_menu(cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_branch_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_branch_menu(cx)),
            )
            .child(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(menu.at)
                    .offset(gpui::point(px(6.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        // deferred with the picker's popup, and after it in tree order: the
        // row menu paints over a dropdown that stayed open under it
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }

    fn close_branch_menu(&mut self, cx: &mut Context<Self>) {
        if self.branch_ui.borrow_mut().menu.take().is_some() {
            // the picker stayed up under the menu; closing the menu closes
            // the dropdown with it
            self.branch_picker.update(cx, FilteredPicker::dismiss);
            cx.notify();
        }
    }
}

/// The History list while the store's pass is still out: an empty list and a
/// pending answer are different states, and only a live pass says Loading.
fn history_loading_state() -> gpui::AnyElement {
    div()
        .id("history-list")
        .debug_selector(|| "history-loading".into())
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .text_size(px(theme::font_body()))
        .text_color(theme::text_dim())
        .child(
            div()
                .id("history-loading-status")
                .role(gpui::Role::Status)
                .aria_label("Loading history")
                .tooltip(crate::ui::tooltip_text("Loading history"))
                .flex()
                .items_center()
                .child(status_spinner(
                    "history-loading",
                    "icons/icon-spinner.svg",
                    px(theme::icon_tiny()),
                    theme::text_dim(),
                )),
        )
        .child("Loading history…")
        .into_any_element()
}

/// A filter that matched nothing says so, and its own x takes the term back.
/// The commits are loaded: only the term excluded them all.
fn history_no_match_state(query: &str, cx: &mut Context<ChangesView>) -> gpui::AnyElement {
    div()
        .id("history-list")
        .debug_selector(|| "history-no-match".into())
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .px_4()
        .text_size(px(theme::font_body()))
        .text_color(theme::text_dim())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child("No commits match"),
        )
        .child(
            div()
                .id("history-no-match-query")
                .flex_shrink_0()
                .font_family(theme::code_font())
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(query.to_string()),
        )
        .child(
            div()
                .id("history-clear-filter")
                .debug_selector(|| "history-clear-filter".into())
                .a11y_button("Clear filter")
                .cursor_pointer()
                .flex_shrink_0()
                .text_size(px(theme::font_meta()))
                .text_color(theme::accent_ink())
                .on_click(cx.listener(|this, _, _, cx| this.clear_history_filter(cx)))
                .child("Clear filter"),
        )
        .into_any_element()
}

/// A day header's own measured row: its own 26 px, so the commit below keeps
/// its full height.
fn history_day_row(label: &str) -> gpui::AnyElement {
    div()
        .id(SharedString::from(format!("history-day-{label}")))
        .debug_selector(move || format!("history-day-{label}"))
        .w_full()
        .h(px(HISTORY_DAY_HEIGHT))
        .flex_shrink_0()
        .px_4()
        .flex()
        .items_end()
        .pb_0p5()
        .text_size(px(theme::font_sub()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_dim())
        .child(label.to_string())
        .into_any_element()
}

/// One commit row: 58 px, the subject over the author/meta line. The day
/// header is a separate item, so this row is never squeezed.
fn history_row_element(
    row: &HistoryRow,
    unpushed_mark: bool,
    selected: bool,
    entity: Entity<ChangesView>,
    store: Entity<Store>,
) -> gpui::AnyElement {
    div()
        .id(SharedString::from(format!("commit-{}", row.short_hash)))
        .debug_selector({
            let short = row.short_hash.clone();
            move || format!("commit-{short}")
        })
        .a11y_button(format!("{} — {}, {}", row.subject, row.author, row.rel))
        .cursor_pointer()
        .flex_shrink_0()
        .w_full()
        .h(px(HISTORY_ROW_HEIGHT))
        .flex()
        .flex_col()
        .justify_center()
        .child(
            div()
                .id(SharedString::from(format!(
                    "commit-body-{}",
                    row.short_hash
                )))
                .debug_selector({
                    let short = row.short_hash.clone();
                    move || format!("commit-body-{short}")
                })
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap_0p5()
                .pl(px(13.))
                .pr_3()
                .border_l_3()
                .border_color(if selected {
                    theme::accent()
                } else {
                    theme::surface()
                })
                .when(selected, |d| d.bg(theme::raised()))
                .when(!selected, |d| d.hover(|s| s.bg(theme::panel())))
                .on_click({
                    let hash = row.hash.clone();
                    let entity = entity.clone();
                    move |_, _, cx| {
                        entity.update(cx, |this, cx| this.drill_commit(&hash, cx));
                    }
                })
                // a right press selects the row and opens its card; it never
                // runs the row's own drill-down click
                .on_mouse_down(MouseButton::Right, {
                    let hash = row.hash.clone();
                    let short = row.short_hash.clone();
                    let subject = row.subject.clone();
                    move |event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        entity.update(cx, |this, cx| {
                            this.open_commit_menu(
                                &hash,
                                &short,
                                &subject,
                                event.position,
                                window,
                                cx,
                            );
                        });
                    }
                })
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(row.subject.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .rounded_full()
                                .bg(theme::chip())
                                .w(px(20.))
                                .h(px(20.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(theme::font_micro()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_muted())
                                .child(row.initials.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text_dim())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(format!("{} · {}", row.author, row.rel)),
                        )
                        .when(unpushed_mark, |meta| {
                            meta.child(
                                div()
                                    .id(SharedString::from(format!("unpushed-{}", row.short_hash)))
                                    .role(gpui::Role::Status)
                                    .aria_label("unpushed")
                                    .flex_shrink_0()
                                    .text_size(px(theme::font_meta()))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::AHEAD)
                                    .tooltip(crate::ui::tooltip_text("Not pushed yet"))
                                    .child("\u{2191}"),
                            )
                        })
                        .child(
                            div()
                                .id(SharedString::from(format!("copy-sha-{}", row.short_hash)))
                                .a11y_button(format!("Copy SHA {}", row.short_hash))
                                .cursor_pointer()
                                .flex_shrink_0()
                                .rounded_md()
                                .px_1()
                                .text_size(px(theme::font_meta()))
                                .font_family(gpui::SharedString::from(theme::code_font()))
                                .text_color(theme::text_faint())
                                .hover(|s| s.text_color(theme::accent_ink()))
                                .on_click({
                                    let full = row.hash.clone();
                                    let short = row.short_hash.clone();
                                    move |_, _, cx| {
                                        cx.stop_propagation();
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            full.clone(),
                                        ));
                                        store.update(cx, |s, cx| {
                                            s.notify_success(format!(
                                                "Copied {short} to clipboard"
                                            ));
                                            cx.notify();
                                        });
                                    }
                                })
                                .child(row.short_hash.clone()),
                        ),
                ),
        )
        .into_any_element()
}

/// One head verb's chrome: icon, word and optional count badge, with the
/// running/landed states. The quiet form keeps the row calm: no border or
/// fill until hover, and the word drops on a stacked pane while the count,
/// tooltip and accessible name stay. The caller supplies the click, so the
/// Stash entry (which opens a sheet, not a git verb) looks like the sync verbs
/// around it.
#[expect(
    clippy::too_many_arguments,
    reason = "the head verbs' shared chrome passes its icon, label, word, tooltip, badge, motion state, compact word and click explicitly"
)]
fn head_verb_button(
    icon_path: &'static str,
    label: &'static str,
    word: &'static str,
    aria: impl Into<SharedString> + 'static,
    enabled: bool,
    badge: Option<(u32, gpui::Rgba)>,
    running: bool,
    landed: bool,
    show_word: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    let aria = aria.into();
    let tooltip = aria.clone();
    div()
        .id(SharedString::from(format!("rail-{label}")))
        .debug_selector(move || format!("rail-{label}"))
        .a11y_button(aria)
        .test_support()
        .tooltip(crate::ui::tooltip_text(tooltip))
        .flex_shrink_0()
        .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
        .px(px(10.))
        .rounded(px(6.))
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .when(enabled, |d| {
            d.cursor_pointer()
                .text_color(theme::text())
                .hover(|s| s.bg(theme::raised()))
                .on_click(on_click)
        })
        // the running button stays at full strength
        .when(!enabled && !running, |d| {
            d.opacity(0.45).text_color(theme::text_dim())
        })
        .when(running, |d| d.text_color(theme::text()))
        .when(landed, |d| d.text_color(theme::SUCCESS_BRIGHT))
        .child(if running {
            status_spinner(
                SharedString::from(format!("rail-spinner-{label}")),
                "icons/icon-spinner.svg",
                px(theme::icon_small()),
                theme::text_dim(),
            )
        } else if landed {
            icon(
                "icons/icon-check.svg",
                px(theme::icon_small()),
                theme::SUCCESS_BRIGHT,
            )
            .into_any_element()
        } else {
            icon(icon_path, px(theme::icon_small()), theme::text_dim()).into_any_element()
        })
        .when(show_word, |row| row.child(word))
        .when_some(badge.filter(|_| enabled), |row, (count, color)| {
            let selector = format!("rail-badge-{label}");
            row.child(
                div()
                    .debug_selector(move || selector.clone())
                    .text_color(color)
                    .child(format!("{count}")),
            )
        })
        .into_any_element()
}

/// The Stash sheet's quiet empty state: the package mark, a title and the one
/// sentence that says how entries get here.
fn stash_empty_state(title: &'static str, hint: &'static str) -> gpui::AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1p5()
        .p(px(24.))
        .child(icon(
            "icons/icon-package.svg",
            px(theme::icon_large()),
            theme::text_faint(),
        ))
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(hint),
        )
        .into_any_element()
}

/// The composer's change counts: the snapshot's unique changed paths,
/// untracked (`?`) files, and staged paths. A file staged and then edited
/// again is one path in the total, the way `git stash` sees it, and one in the
/// staged side when its index entry is staged.
fn stash_change_counts(snapshot: Option<&GitChangeSnapshot>) -> (usize, usize, usize) {
    snapshot.map_or((0, 0, 0), |snapshot| {
        let untracked = snapshot
            .status_files
            .iter()
            .filter(|file| file.status_code == "?")
            .count();
        (
            snapshot.status_files.len(),
            untracked,
            snapshot.staged_files.len(),
        )
    })
}

/// The sheet's Drop: an outlined danger button until its first press, then a
/// filled "Confirm drop". While a git job runs it keeps its shape and dims.
fn stash_drop_button(
    armed: bool,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    let label = if armed { "Confirm drop" } else { "Drop" };
    div()
        .id("stash-drop")
        .debug_selector(|| "stash-drop".to_string())
        .a11y_button(label)
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|s| {
                    if armed {
                        s.opacity(0.9)
                    } else {
                        s.bg(theme::raised())
                    }
                })
                .on_click(on_click)
        })
        .flex_shrink_0()
        .flex()
        .items_center()
        .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
        .px_3()
        .rounded(px(6.))
        .border_1()
        .border_color(if armed {
            theme::DANGER
        } else {
            theme::line_strong()
        })
        .bg(if armed { theme::DANGER } else { theme::panel() })
        .text_color(if armed {
            theme::ON_DANGER
        } else {
            theme::DANGER
        })
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .when(!enabled, |d| d.opacity(0.45))
        .child(label)
        .into_any_element()
}

/// The head shelf's PR verb. Create opens the writing form (GitHub) or the
/// platform's create page (Azure); View opens the pull request the branch
/// already has.
fn pull_shortcut_button(
    shortcut: PullShortcut,
    store: Entity<Store>,
    compact: bool,
    show_tooltips: bool,
) -> gpui::AnyElement {
    use warp_station_core::activity::ActivitySource;
    let reference = match shortcut {
        PullShortcut::Create { .. } => None,
        PullShortcut::Open { source, number } => Some(if source == ActivitySource::Azure {
            format!("!{number}")
        } else {
            format!("#{number}")
        }),
    };
    let label = reference.as_deref().map_or_else(
        || {
            if compact {
                "PR".to_string()
            } else {
                "Create PR".to_string()
            }
        },
        |reference| {
            if compact {
                reference.to_string()
            } else {
                format!("View PR {reference}")
            }
        },
    );
    let azure_create = matches!(
        shortcut,
        PullShortcut::Create {
            source: ActivitySource::Azure
        }
    );
    let a11y = reference.as_deref().map_or_else(
        || {
            if azure_create {
                "Create pull request on Azure DevOps".to_string()
            } else {
                "Create pull request".to_string()
            }
        },
        |reference| format!("View pull request {reference}"),
    );
    let tooltip = a11y.clone();
    let selector = if reference.is_some() {
        "rail-view-pr"
    } else {
        "rail-create-pr"
    };
    let button = div()
        .id(selector)
        .debug_selector(move || selector.to_string())
        .a11y_button(a11y)
        .flex_shrink_0()
        .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
        .px_3()
        .rounded(px(6.))
        .border_1()
        .border_color(theme::line_strong())
        .bg(theme::panel())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .hover(|style| style.bg(theme::raised()))
        .on_click(move |_, _, cx| {
            store.update(cx, |store, cx| match shortcut {
                PullShortcut::Create { .. } => store.start_new_pull(cx),
                PullShortcut::Open { source, number } => {
                    store.open_pull_shortcut(source, number, cx)
                }
            });
        })
        .child(icon(
            "icons/icon-git-pull-request.svg",
            px(theme::icon_small()),
            theme::text_dim(),
        ))
        .child(label);
    crate::ui::with_tooltip(button, show_tooltips, tooltip).into_any_element()
}

fn section_header(
    section: FileSection,
    count: usize,
    collapsed: bool,
    this: Entity<ChangesView>,
    trailing: Vec<gpui::AnyElement>,
) -> impl IntoElement + use<> {
    let label = section.label();
    let selector = section.selector();
    let title = div()
        .id(SharedString::from(selector))
        .debug_selector(move || selector.to_string())
        .a11y_button(format!("{label} ({count})"))
        .aria_expanded(!collapsed)
        .cursor_pointer()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .on_click(move |_, _, cx| {
            this.update(cx, |view, cx| view.toggle_section(section, cx));
        })
        .child(icon(
            if collapsed {
                "icons/icon-chevron-right.svg"
            } else {
                "icons/icon-chevron-down.svg"
            },
            px(theme::icon_tiny()),
            theme::text_muted(),
        ))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(theme::font_body()))
                .text_color(theme::text_faint())
                .child(format!("({count})")),
        );

    // the header's verbs stay up: they are the section's whole-tree actions
    // and the only place the person can see what applies to every row, so the
    // header no longer hides them until the pointer crosses it
    let mut actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .flex_shrink_0();
    for element in trailing {
        actions = actions.child(element);
    }

    div()
        .group(selector)
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .w_full()
        .h(px(FILE_ROW_H))
        .pl(px(16.))
        .pr_2()
        .rounded(px(6.))
        .hover(|s| s.bg(theme::panel()))
        .child(title.flex_1())
        .child(actions)
}

/// The label room one header verb opens on hover: the shaped text plus the
/// gap between the icon and the label, at the live text scale.
fn header_verb_label_width(label: &str, window: &Window) -> gpui::Pixels {
    let run = gpui::TextRun {
        len: label.len(),
        font: gpui::font(theme::ui_font()),
        color: gpui::Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let text = window
        .text_system()
        .layout_line(label, px(theme::font_meta()), &[run], None)
        .width;
    text + window.rem_size() * 0.375
}

/// Critically damped near the family's `FAST` hover step: the label is mostly
/// open in ~120 ms, settles with no overshoot, and retargets cleanly when the
/// pointer moves from one verb to the next.
const HEADER_VERB_SPRING: gpui::SpringConfig = gpui::SpringConfig::new(3600., 120., 1.);

/// A section header's whole-tree verb: the icon alone at rest, opening
/// sideways with its label while the pointer rests on it. The spring retargets
/// on hover-out and reduced motion jumps straight to the target.
#[expect(
    clippy::too_many_arguments,
    reason = "the verb carries its icon, label, hover state, owner and action"
)]
fn header_verb_button(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    hint: &'static str,
    hover_bg: gpui::Hsla,
    hovered: bool,
    entity: Entity<ChangesView>,
    show_tooltips: bool,
    window: &Window,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    let selector = id.to_string();
    let label_selector = format!("{id}-label");
    let label_width = header_verb_label_width(label, window);
    let label_body = div()
        .debug_selector(move || label_selector.clone())
        .flex_none()
        .overflow_hidden()
        .flex()
        .items_center()
        .child(
            div()
                .flex_none()
                .pl_1p5()
                .whitespace_nowrap()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(label),
        );
    let label_el = if warpui_kit_core::motion::reduced() {
        let open = if hovered { 1.0 } else { 0.0 };
        label_body
            .w(label_width * open)
            .opacity(open)
            .into_any_element()
    } else {
        label_body
            .with_spring(
                format!("{id}-label-open"),
                gpui::SpringAnimation::new(HEADER_VERB_SPRING).to(hovered),
                move |el: gpui::Div, phase: gpui::AnimationPhase| {
                    let open = phase.0.clamp(0., 1.);
                    el.w(label_width * open).opacity(open)
                },
            )
            .into_any_element()
    };
    let hover_view = entity;
    let button = div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .a11y_button(hint)
        .cursor_pointer()
        .rounded_md()
        .p_1()
        .flex()
        .items_center()
        .hover(move |s| s.bg(hover_bg))
        .on_hover(move |is_hovered, _, cx| {
            let hovered = *is_hovered;
            let verb = id;
            hover_view.update(cx, |view, cx| {
                let changed = if hovered {
                    view.hovered_file_verb != Some(verb)
                } else {
                    view.hovered_file_verb == Some(verb)
                };
                if changed {
                    view.hovered_file_verb = hovered.then_some(verb);
                    cx.notify();
                }
            });
        })
        .on_click(on_click)
        .child(icon(
            icon_path,
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .child(label_el);
    crate::ui::with_tooltip(button, show_tooltips, hint).into_any_element()
}

/// The unstaged header's discard-all: one press throws every unstaged change
/// away, and the success toast's Undo puts the captured files back.
fn discard_all_button(
    files: Rc<Vec<String>>,
    store: Entity<Store>,
    show_tooltips: bool,
    hovered: bool,
    entity: Entity<ChangesView>,
    window: &Window,
) -> gpui::AnyElement {
    header_verb_button(
        "discard-all-u",
        "icons/icon-undo.svg",
        "Discard all",
        "Discard all unstaged changes",
        theme::tint(theme::DANGER),
        hovered,
        entity,
        show_tooltips,
        window,
        move |_, _, cx| {
            store.update(cx, |s, cx| {
                s.run_git(GitAction::DiscardUnstaged((*files).clone()), cx)
            });
        },
    )
}

/// A whole-list staging verb as an icon button — the compact form both
/// section headers use, with the verb in the tooltip and the a11y name. The
/// stage footer keeps the primary button.
#[expect(
    clippy::too_many_arguments,
    reason = "the verb carries its icon, label, action, hover state, owner and window"
)]
fn staging_icon(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    action: GitAction,
    store: Entity<Store>,
    show_tooltips: bool,
    hovered: bool,
    entity: Entity<ChangesView>,
    window: &Window,
) -> gpui::AnyElement {
    header_verb_button(
        id,
        icon_path,
        label,
        label,
        theme::raised().into(),
        hovered,
        entity,
        show_tooltips,
        window,
        move |_, _, cx| {
            store.update(cx, |s, cx| s.run_git(action.clone(), cx));
        },
    )
}

/// The no-staged-files footer: the commit box only exists when a commit can
/// succeed, so this says why it is missing instead of leaving the column
/// blank. The stage-all verb stands where the commit button would be and wears
/// the same primary fill, so the column's one action reads the same either way.
fn stage_hint(store: Entity<Store>, unstaged: usize) -> gpui::AnyElement {
    let mut footer = div()
        .debug_selector(|| "changes-stage-hint".into())
        .flex_shrink_0()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(theme::hairline())
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .child(
            // wraps rather than truncating: at the column's narrowest the
            // sentence the footer exists for must stay readable
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child("Stage changes to commit"),
        );
    if unstaged > 0 {
        let action_store = store.clone();
        footer = footer.child(crate::ui::primary_button(
            "stage-all-footer",
            "Stage all",
            true,
            move |_, _, cx| {
                action_store.update(cx, |s, cx| s.run_git(GitAction::StageAll, cx));
            },
        ));
    }
    footer.into_any_element()
}

/// The clean working tree: what is true, plus the last commit so the tab still
/// says where the branch stands.
fn clean_state(store: &Entity<Store>, cx: &mut gpui::App) -> gpui::AnyElement {
    let last = store
        .read(cx)
        .recent_commits
        .first()
        .map(|commit| {
            format!(
                "Last commit {}: {}",
                warp_station_core::rel_time::format(commit.date),
                commit.subject
            )
        })
        .or_else(|| {
            store
                .read(cx)
                .selected_entry()
                .and_then(|repo| repo.git_last_commit_at)
                .map(|at| format!("Last commit {}", warp_station_core::rel_time::format(at)))
        });
    div()
        .debug_selector(|| "changes-clean".into())
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .p(px(warpui_kit_core::shell::DETAIL_PADDING))
        .child(crate::ui::icon(
            "icons/icon-check.svg",
            px(theme::icon_large()),
            theme::SUCCESS_BRIGHT,
        ))
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("Working tree clean"),
        )
        .children(last.map(|last| {
            div()
                .max_w(px(warpui_kit_core::shell::READING_WIDTH))
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(last)
        }))
        .into_any_element()
}

/// The +/− stage-toggle button per row: unstaged rows stage, staged rows
/// unstage.
fn row_action_button(
    file: &GitChangedFile,
    staged: bool,
    store: Entity<Store>,
    view: Entity<ChangesView>,
    show_tooltips: bool,
) -> gpui::AnyElement {
    let target = ChangesTarget::file(&file.path, staged);
    let spec = ChangesVerb::ToggleStage.spec(&target);
    let hint = spec.hint();
    let glyph = if staged {
        "icons/icon-minus.svg"
    } else {
        "icons/icon-plus.svg"
    };
    let selector = format!("toggle-{staged}-{}", file.path);
    let button = div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .a11y_button(hint.clone())
        .cursor_pointer()
        .rounded_md()
        // the same 24 px as the discard verb beside it: a 20 px toggle read
        // as a smaller control in the row's hover gutter
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme::accent_ink())
        .hover(|s| s.bg(theme::tint(theme::accent())))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            ChangesVerb::ToggleStage.run(&store, &view, &target, cx);
        })
        .child(icon(glyph, px(theme::icon_tiny()), theme::accent_ink()));
    crate::ui::with_tooltip(button, show_tooltips, hint).into_any_element()
}

/// A folder row's stage or unstage verb: one git process for the whole
/// subtree, so a twenty-file folder costs one `git add`, not twenty.
fn folder_staging_button(
    target: &ChangesTarget,
    this: Entity<ChangesView>,
    store: Entity<Store>,
    show_tooltips: bool,
) -> gpui::AnyElement {
    let spec = ChangesVerb::ToggleStage.spec(target);
    let hint = spec.hint();
    let selector = format!(
        "{}-folder-{}",
        if target.staged { "unstage" } else { "stage" },
        target.path
    );
    let target_click = target.clone();
    let button = div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .a11y_button(hint.clone())
        .cursor_pointer()
        .rounded_md()
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme::accent_ink())
        .hover(|s| s.bg(theme::tint(theme::accent())))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            ChangesVerb::ToggleStage.run(&store, &this, &target_click, cx);
        })
        .child(icon(
            if target.staged {
                "icons/icon-minus.svg"
            } else {
                "icons/icon-plus.svg"
            },
            px(theme::icon_tiny()),
            theme::accent_ink(),
        ));
    crate::ui::with_tooltip(button, show_tooltips, hint).into_any_element()
}

/// A folder row's discard verb: one `git restore` for the subtree. The
/// success toast carries the Undo, captured before the discard ran — no
/// second press lives on this button.
fn folder_discard_button(
    target: &ChangesTarget,
    this: Entity<ChangesView>,
    store: Entity<Store>,
    show_tooltips: bool,
) -> gpui::AnyElement {
    let spec = ChangesVerb::Discard.spec(target);
    let hint = spec.hint();
    let selector = format!("discard-folder-{}", target.path);
    let target_click = target.clone();
    let button = div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .a11y_button(hint.clone())
        .cursor_pointer()
        .rounded_md()
        .h(px(24.))
        .min_w(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .hover(|s| s.bg(theme::tint(theme::DANGER)))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            ChangesVerb::Discard.run(&store, &this, &target_click, cx);
        })
        .child(icon(
            "icons/icon-undo.svg",
            px(theme::icon_tiny()),
            theme::text_dim(),
        ));
    crate::ui::with_tooltip(button, show_tooltips, hint).into_any_element()
}

// ---- the branch picker ------------------------------------------------------

/// The app's icon paths for the shared picker shell.
const PICKER_ICONS: PickerIcons = PickerIcons {
    check: "icons/icon-check.svg",
    chevron_down: "icons/icon-chevron-down.svg",
    trash: "icons/icon-trash.svg",
    refresh: "icons/icon-refresh.svg",
};

/// One branch row's verbs, described once: the picker row's menu, the
/// palette and the shortcut sheet read the same table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BranchVerb {
    Checkout,
    MergeIntoCurrent,
    CopyName,
    Delete,
}

impl BranchVerb {
    pub(crate) const ALL: [Self; 4] = [
        Self::Checkout,
        Self::MergeIntoCurrent,
        Self::CopyName,
        Self::Delete,
    ];

    /// The verb's row in the shared action table for `branch` on a
    /// repository whose checked-out branch is `current`.
    pub(crate) fn spec(
        self,
        branch: &str,
        current: &str,
        is_remote: bool,
        busy: bool,
    ) -> ActionSpec {
        let is_current = !current.is_empty() && branch == current;
        match self {
            Self::Checkout => ActionSpec::new("branch-menu-checkout", "Checkout")
                .effect(format!("Check out {branch}"))
                .icon("icons/icon-circle-dot.svg")
                .enabled(!is_current && !busy),
            Self::MergeIntoCurrent => ActionSpec::new("branch-menu-merge", "Merge into current")
                .effect(format!("Merge {branch} into the current branch"))
                .icon("icons/icon-merge.svg")
                .enabled(!is_current && !busy),
            Self::CopyName => ActionSpec::new("branch-menu-copy", "Copy branch name")
                .effect(format!("Copy {branch} to the clipboard"))
                .icon("icons/icon-copy.svg"),
            Self::Delete => ActionSpec::new("branch-menu-delete", "Delete branch")
                .effect(format!("Delete the local branch {branch}"))
                .icon("icons/icon-trash.svg")
                .destructive()
                .reversibility(Reversibility::Irreversible)
                .enabled(!is_remote && !is_current && !busy),
        }
    }

    /// Runs the verb on the named branch; the store owns every side effect.
    pub(crate) fn run(self, store: &Entity<Store>, branch: &str, cx: &mut gpui::App) {
        let branch = branch.to_string();
        match self {
            Self::Checkout => store.update(cx, |store, cx| {
                store.run_git(GitAction::Checkout(branch), cx)
            }),
            Self::MergeIntoCurrent => {
                store.update(cx, |store, cx| store.run_git(GitAction::Merge(branch), cx))
            }
            Self::CopyName => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(branch));
            }
            Self::Delete => store.update(cx, |store, cx| {
                store.run_git(GitAction::DeleteBranch(branch), cx)
            }),
        }
    }
}

/// The branch picker's ephemeral state: whether the new-branch form replaced
/// the list, and the row's right-click menu (the branch list's other verbs).
#[derive(Default)]
struct BranchUi {
    new_branch_open: bool,
    menu: Option<BranchMenu>,
}

/// The right-click menu on one branch row: the row's value, whether it is a
/// remote-tracking branch, the pointer it opened at, and the delete's
/// two-press arm.
#[derive(Clone)]
struct BranchMenu {
    branch: String,
    is_remote: bool,
    at: gpui::Point<gpui::Pixels>,
    delete_armed: bool,
}

/// The history row's right-click card: the row's full hash and subject (the
/// card names what it copies), and the pointer it opened at.
#[derive(Clone)]
struct CommitMenu {
    hash: String,
    short: String,
    subject: String,
    at: gpui::Point<gpui::Pixels>,
}

/// The branch selector: a pick checks the branch out, a right-click opens the
/// row's menu, and the popup carries the new-branch form.
fn build_branch_picker(
    store: &Entity<Store>,
    branch_ui: Rc<RefCell<BranchUi>>,
    new_branch_name: Entity<InputState>,
    menu_focus: &FocusHandle,
    window: &mut Window,
    cx: &mut Context<ChangesView>,
) -> Entity<FilteredPicker> {
    let spec = PickerSpec {
        key: "Branch",
        trigger_label: "Branch",
        filter_placeholder: "Filter branches",
        icons: PICKER_ICONS,
        trigger_icon: Some("icons/icon-source-branch.svg"),
        provider_badge: false,
        refresh: false,
        refresh_label: "",
        stop_trigger_mousedown: true,
        visible_rows: 8,
        selected_accent: true,
        overlay: true,
        anchor: OverlayAnchor::Rail,
        trigger_scale: TriggerScale::Compact,
        trigger_rounded_lg: false,
        trigger_min_h: None,
        panel_chrome: PanelChrome::Menus,
        trigger_id: Some("branch-button"),
        panel_id: Some("branch-menu"),
        filter_selector: Some("branch-filter"),
        list_id: Some("branch-list"),
    };
    let pick_store = store.clone();
    let branch_picker = cx.new(|cx| {
        let data_store = store.clone();
        let data_ui = branch_ui.clone();
        let data_name = new_branch_name.clone();
        // The real source is built here, against this picker's own reserved
        // handle, so there is no window between construction and wiring in
        // which a placeholder could be asked for rows. `weak_entity` is a
        // clone of the reserved slot: it upgrades once `cx.new` has inserted
        // the entity, which every render pass is after.
        let data_picker = cx.weak_entity();
        FilteredPicker::new(
            spec,
            PickerTarget::Callback(Box::new(move |value, _window, cx| {
                pick_store.update(cx, |s, cx| {
                    s.run_git(GitAction::Checkout(value.to_string()), cx)
                });
            })),
            Box::new(move |filter: &str, window: &Window, cx: &gpui::App| {
                // the picker hands itself in for the form's repaints;
                // a dying entity renders an empty list
                match data_picker.upgrade() {
                    Some(picker) => branch_data(
                        &data_store,
                        &data_ui,
                        &data_name,
                        &picker,
                        filter,
                        window,
                        cx,
                    ),
                    None => PickerData {
                        body: PickerBody::Rows(Vec::new()),
                        selected: Selection::default(),
                        footer: None,
                        fonts: theme::active_tokens(),
                        accent: theme::accent_ink(),
                        show_tooltips: false,
                        refreshing: false,
                    },
                }
            }),
            window,
            cx,
        )
    });
    // dismissal (outside click, Escape, a pick) clears the ephemeral state;
    // the row menu is not part of it — it opens over the still-open picker,
    // and closing the menu dismisses the picker
    branch_picker.update(cx, |picker, cx| {
        picker.set_on_dismiss({
            let ui = branch_ui.clone();
            Box::new(move |_cx| {
                ui.borrow_mut().new_branch_open = false;
            })
        });
        picker.set_on_secondary({
            let ui = branch_ui.clone();
            let store = store.clone();
            let focus = menu_focus.clone();
            Rc::new(
                move |name: &str,
                      at: gpui::Point<gpui::Pixels>,
                      window: &mut Window,
                      cx: &mut gpui::App| {
                    let is_remote = store.read(cx).branches.iter().any(|branch| {
                        branch.name == name
                            && branch.kind == warp_station_core::model::GitBranchKind::Remote
                    });
                    ui.borrow_mut().menu = Some(BranchMenu {
                        branch: name.to_string(),
                        is_remote,
                        at,
                        delete_armed: false,
                    });
                    // the catcher answers Escape only while it owns the
                    // keyboard; the focus request lands with this render
                    window.focus(&focus, cx);
                },
            )
        });
        picker.observe_entity(store, cx);
    });
    branch_picker
}

/// One render's worth of the branch list: locals, the inert "Remote" group
/// label, and — when the form is open — the form as the whole panel body.
fn branch_data(
    store: &Entity<Store>,
    branch_ui: &Rc<RefCell<BranchUi>>,
    new_branch_name: &Entity<InputState>,
    picker: &Entity<FilteredPicker>,
    filter: &str,
    window: &Window,
    cx: &gpui::App,
) -> PickerData {
    let store_read = store.read(cx);
    let current = store_read
        .selected_entry()
        .and_then(|e| e.git_branch_name.clone())
        .unwrap_or_default();
    let show_tooltips = store_read.settings_with(|settings| settings.general.show_tooltips);
    let form_open = branch_ui.borrow().new_branch_open;

    if form_open {
        return PickerData {
            body: PickerBody::Replace(new_branch_form(
                store,
                branch_ui,
                new_branch_name,
                picker,
                window,
                cx,
            )),
            selected: Selection {
                value: current.clone(),
                label: "—".to_string(),
                badge: None,
            },
            footer: None,
            fonts: theme::active_tokens(),
            accent: theme::accent_ink(),
            show_tooltips,
            refreshing: false,
        };
    }

    let filter = filter.to_lowercase();
    let mut rows = Vec::new();
    let mut remotes_labeled = false;
    for branch in &store_read.branches {
        if !filter.is_empty() && !branch.name.to_lowercase().contains(&filter) {
            continue;
        }
        let is_remote = branch.kind == warp_station_core::model::GitBranchKind::Remote;
        // locals first, then the inert "Remote" group label (re-emerges
        // before the first matching remote while filtering)
        if is_remote && !remotes_labeled {
            remotes_labeled = true;
            rows.push(PickerRow::Group {
                id: "branch-group-remote".into(),
                label: "Remote".into(),
                selector: Some("branch-group-remote".into()),
            });
        }
        rows.push(PickerRow::Item(PickerItem {
            id: format!("branch-row-{}", branch.name),
            selector: format!("branch-row-{}", branch.name),
            value: branch.name.clone(),
            // the full name stays the pick payload; the display label sheds
            // its head only when it would overflow the row's own room
            label: crate::ui::branch_label(
                &branch.name,
                crate::ui::branch_row_label_width(BRANCH_W),
                window,
            ),
            selected: branch.name == current,
            muted: is_remote,
            // the row's verbs (checkout, copy, delete) live in the
            // right-click menu; the trailing slot stays free
            trailing_delete: None,
        }));
    }

    PickerData {
        body: PickerBody::Rows(rows),
        selected: Selection {
            label: if current.is_empty() {
                "—".to_string()
            } else {
                crate::ui::branch_label(
                    &current,
                    crate::ui::branch_trigger_label_width(BRANCH_W),
                    window,
                )
            },
            badge: None,
            value: current,
        },
        footer: Some(new_branch_footer(
            store,
            branch_ui,
            new_branch_name,
            picker,
            cx,
        )),
        fonts: theme::active_tokens(),
        accent: theme::accent_ink(),
        show_tooltips,
        refreshing: false,
    }
}

/// The panel footer: "+ New branch…" opens the form seeded with the repo's
/// branch-name prefix and focused, ready to type.
fn new_branch_footer(
    store: &Entity<Store>,
    branch_ui: &Rc<RefCell<BranchUi>>,
    new_branch_name: &Entity<InputState>,
    picker: &Entity<FilteredPicker>,
    cx: &gpui::App,
) -> gpui::AnyElement {
    let prefix = store
        .read(cx)
        .settings_with(|settings| settings.repos.branch_name_prefix.clone());
    let seed = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };
    let ui = branch_ui.clone();
    let name = new_branch_name.clone();
    let picker = picker.downgrade();
    div()
        .id("new-branch-row")
        .debug_selector(|| "new-branch-row".into())
        .a11y_button("New branch…")
        .cursor_pointer()
        .rounded_md()
        .px_2()
        .py_1()
        .text_size(px(theme::font_body()))
        .text_color(theme::accent_ink())
        .hover(|s| s.bg(theme::hover_bg()))
        .on_click(move |_, window, cx| {
            // the form always opens seeded with the repo's prefix and
            // focused, ready to type the branch name
            name.update(cx, |state, cx| {
                state.set_value(seed.as_str(), window, cx);
                state.focus(window, cx);
            });
            ui.borrow_mut().new_branch_open = true;
            let _ = picker.update(cx, |_, cx| cx.notify());
        })
        .child("+ New branch…")
        .into_any_element()
}

/// The open new-branch form: the name input over Cancel/Create, replacing the
/// whole panel body.
fn new_branch_form(
    store: &Entity<Store>,
    branch_ui: &Rc<RefCell<BranchUi>>,
    new_branch_name: &Entity<InputState>,
    picker: &Entity<FilteredPicker>,
    window: &Window,
    cx: &gpui::App,
) -> gpui::AnyElement {
    let cancel_ui = branch_ui.clone();
    let create_ui = branch_ui.clone();
    let create_store = store.clone();
    let create_name = new_branch_name.clone();
    let cancel_picker = picker.downgrade();
    let create_picker = picker.downgrade();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().debug_selector(|| "new-branch-name".into()).child(
            warpui_kit_core::field::mono("new-branch-name-field", new_branch_name, window, cx),
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    div()
                        .id("new-branch-cancel")
                        .debug_selector(|| "new-branch-cancel".into())
                        .a11y_button("Cancel new branch")
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .text_size(px(theme::font_body()))
                        .text_color(theme::text_dim())
                        .border_1()
                        .border_color(theme::hairline())
                        .hover(|s| s.bg(theme::hover_bg()))
                        .on_click(move |_, _, cx| {
                            cancel_ui.borrow_mut().new_branch_open = false;
                            let _ = cancel_picker.update(cx, |_, cx| cx.notify());
                        })
                        .child("Cancel"),
                )
                .child(
                    div()
                        .id("new-branch-create")
                        .debug_selector(|| "new-branch-create".into())
                        .a11y_button("Create branch")
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(theme::accent())
                        .text_color(theme::on_accent())
                        .hover(|s| s.opacity(0.9))
                        .on_click(move |_, window, cx| {
                            let name = create_name.read(cx).value().trim().to_string();
                            if name.is_empty() {
                                return;
                            }
                            create_store.update(cx, |s, cx| {
                                s.run_git(
                                    GitAction::CreateBranch {
                                        name,
                                        start: None,
                                        checkout: true,
                                    },
                                    cx,
                                )
                            });
                            // a created branch is a selection: the popup
                            // closes and the form resets
                            create_ui.borrow_mut().new_branch_open = false;
                            create_name.update(cx, |f, cx| f.set_value("", window, cx));
                            let _ = create_picker.update(cx, |p, cx| {
                                p.dismiss(cx);
                            });
                        })
                        .child("Create"),
                ),
        )
        .into_any_element()
}

/// A conflicted path in place of an empty diff: the merge editor is the only
/// way to see and resolve it, so the frame offers that door directly.
fn merge_conflict_state(
    file: &warp_station_core::git::merge::MergeFile,
    store: Entity<Store>,
) -> gpui::AnyElement {
    use warp_station_core::git::merge::MergeFile;
    let detail = match file {
        MergeFile::Text(text) => format!("{} conflict block(s)", text.blocks.len()),
        MergeFile::WholeFile(whole) => whole.reason.label().to_string(),
    };
    let path = file.path().to_string();
    div()
        .debug_selector(move || format!("changes-merge-state-{path}"))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("Unresolved conflict"),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(format!("{} — {detail}", file.path())),
        )
        .child(crate::ui::primary_button(
            "changes-open-merge",
            "Resolve conflicts",
            true,
            move |_, _, cx| {
                store.update(cx, |store, cx| store.open_merge_editor(cx));
            },
        ))
        .into_any_element()
}

/// The absolute worktree path the diff head's "Open in editor" launches. The
/// patch path is repository-relative, and the editor inherits the app's own
/// working directory, so it has to be joined with the selected repository.
fn diff_editor_target(folder: &str, path: &str) -> String {
    std::path::Path::new(folder)
        .join(path)
        .to_string_lossy()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::diff_editor_target;

    #[test]
    fn the_diff_editor_target_is_the_repository_file() {
        assert_eq!(
            std::path::PathBuf::from(diff_editor_target("/probe/alpha", "src/x.rs")),
            std::path::Path::new("/probe/alpha").join("src/x.rs")
        );
    }
}
