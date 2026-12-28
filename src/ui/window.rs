//! The main window: the title bar over the rail, and the rail's section beside
//! it. Every section is the shell's list and detail pair: Repos, the written
//! Summaries, the Merge page while an operation is stopped, the Pomodoro
//! timer, Tools and Settings. Notes and warp-agent are their own apps, so the
//! title bar launches them.

use crate::store::{Pane, Store};
use crate::theme;
use crate::ui::A11y;
use crate::ui::azure_tab::RunVerb;
use crate::ui::changes::{BranchVerb, ChangesTarget, ChangesVerb};
use crate::ui::icon;
use crate::ui::overview::{self, RepoVerb};
use crate::ui::plugins::{self, NativePluginPage, PluginPage};
use crate::ui::pr_issues::ActivityVerb;
use crate::ui::resize;
use crate::ui::status_spinner;
use crate::ui::summary::SummaryPage;
use crate::ui::worktrees::WorktreeVerb;
use gpui::prelude::*;
use gpui::{
    App, ClipboardItem, Context, Entity, Focusable as _, FontWeight, MouseButton, Render,
    SharedString, Window, WindowControlArea, div, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use warp_station_core::activity::{ActivityItem, ActivityRun};
use warp_station_core::model::WorktreeRow;
use warp_station_core::plugin::{PluginRuntimeKind, PluginSurface};
use warpui_kit_core::actions::{ActionSpec, Reversibility, Tone};
use warpui_kit_core::text_menu::{self, TextMenuAnchor};
use warpui_kit_core::{about, motion, shell};

/// The rail's sections.
#[derive(Clone, Copy, PartialEq)]
enum Section {
    Repos,
    Summary,
    Pomodoro,
    Plugin,
    Tools,
    About,
    Settings,
}

/// First-party Tools order; other tool plugins follow by package id.
const TOOL_PLUGIN_ORDER: &[&str] = &[
    "formatters",
    "clipboard-password",
    "nuget-local",
    "snapit",
    "keep-awake",
];

/// One cached page for a `surface: "tools"` plugin inside the Tools section.
enum ToolPageEntity {
    Native(Entity<NativePluginPage>),
    Process(Entity<PluginPage>),
}

/// How wide the title bar's search field is.
const SEARCH_W: f32 = 460.;

/// One row the search popup drew, so the keyboard can open the row the cursor
/// is on without re-deriving the group order (repositories, notes, then the
/// code sweep). The popup's render fills it and the keys read it.
#[derive(Clone, Debug)]
enum SearchRow {
    Hit(crate::store::GlobalSearchHit),
    Code(warp_station_core::code_search::CodeHit),
}

/// One command the palette can run. The list is static and the label is the
/// only thing filtered; the enum keeps a row from naming an action no store or
/// view method backs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaletteAction {
    FocusRepoSearch,
    RefreshPanel,
    ToggleRepoList,
    ToggleFavorite,
    ToggleArchived,
    ShowChanges,
    ShowHistory,
    ShowOverview,
    ShowPullRequests,
    ShowIssues,
    ShowPipelines,
    ShowWorktrees,
    GitFetch,
    GitPull,
    GitPush,
    GitSync,
    GitStash,
    OpenMergeEditor,
    CompleteMerge,
    NextTab,
    PreviousTab,
    NewRepoTab,
    CloseTab,
    ShowArchived,
    NeedsAttention,
    ClearFilters,
    OpenNotes,
}

/// One of the window's own palette rows: what it says, the group heading it
/// sits under, the action it runs, and the id the recent list remembers. The
/// id is separate from the action because two rows may run one action (a tab
/// row and a window row), while the history has to name the row a person
/// picked. Object verbs are not here: they come from the loaded store state
/// through [`palette_object_commands`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StaticCommand {
    label: &'static str,
    group: &'static str,
    id: &'static str,
    action: PaletteAction,
}

/// One row the palette draws: the text and group a search reads, the id the
/// history remembers, and what running it does.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PaletteCommand {
    label: String,
    group: &'static str,
    id: String,
    /// The chord the verb answers to when its table names one, printed at the
    /// row's right edge like a menu row's keycap.
    keys: Option<SharedString>,
    run: PaletteRun,
}

/// What running a palette row does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PaletteRun {
    Command(PaletteAction),
    Object(Box<PaletteObject>),
}

/// One object verb the palette can run, taken from the table the object's own
/// row menu reads. Every arm only touches the store, so a palette row never
/// needs a view that is not open.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PaletteObject {
    Repo {
        verb: RepoVerb,
        folder: String,
    },
    Branch {
        verb: BranchVerb,
        name: String,
    },
    Worktree {
        verb: WorktreeVerb,
        row: WorktreeRow,
    },
    Activity {
        verb: ActivityVerb,
        item: ActivityItem,
    },
    Run {
        verb: RunVerb,
        run: ActivityRun,
    },
    Change {
        verb: ChangesVerb,
        path: String,
        staged: bool,
    },
}

impl PaletteObject {
    /// Runs the object's verb the same way its row menu does.
    fn run(&self, store: &Entity<Store>, cx: &mut gpui::App) {
        match self {
            Self::Repo { verb, folder } => verb.run(store, folder, cx),
            Self::Branch { verb, name } => verb.run(store, name, cx),
            Self::Worktree { verb, row } => verb.run(store, &row.path, cx),
            Self::Activity { verb, item } => verb.run(store, item, cx),
            Self::Run { verb, run } => verb.run(store, run, cx),
            Self::Change { verb, path, staged } => verb.run_file(store, path, *staged, cx),
        }
    }
}

/// Every command the palette offers, in group order. A row appears only when
/// the store state allows it, so this is the whole vocabulary rather than the
/// screen's: [`palette_commands`] narrows it.
const PALETTE_COMMANDS: &[StaticCommand] = &[
    StaticCommand {
        label: "Focus the search field",
        group: "Window",
        id: "focus_the_search_field",
        action: PaletteAction::FocusRepoSearch,
    },
    StaticCommand {
        label: "Toggle the repository list",
        group: "Window",
        id: "toggle_the_repository_list",
        action: PaletteAction::ToggleRepoList,
    },
    StaticCommand {
        label: "Refresh the selected repository",
        group: "Window",
        id: "refresh_the_selected_repository",
        action: PaletteAction::RefreshPanel,
    },
    StaticCommand {
        label: "Open Notes",
        group: "Window",
        id: "open_notes",
        action: PaletteAction::OpenNotes,
    },
    StaticCommand {
        label: "Open the selected repository in a tab",
        group: "Repository tabs",
        id: "open_the_selected_repository_in_a_tab",
        action: PaletteAction::NewRepoTab,
    },
    StaticCommand {
        label: "Close the active tab",
        group: "Repository tabs",
        id: "close_the_active_tab",
        action: PaletteAction::CloseTab,
    },
    StaticCommand {
        label: "Next tab",
        group: "Repository tabs",
        id: "next_tab",
        action: PaletteAction::NextTab,
    },
    StaticCommand {
        label: "Previous tab",
        group: "Repository tabs",
        id: "previous_tab",
        action: PaletteAction::PreviousTab,
    },
    StaticCommand {
        label: "Show the Overview tab",
        group: "Detail",
        id: "show_the_overview_tab",
        action: PaletteAction::ShowOverview,
    },
    StaticCommand {
        label: "Show the Changes tab",
        group: "Detail",
        id: "show_the_changes_tab",
        action: PaletteAction::ShowChanges,
    },
    StaticCommand {
        label: "Show the History tab",
        group: "Detail",
        id: "show_the_history_tab",
        action: PaletteAction::ShowHistory,
    },
    StaticCommand {
        label: "Show the Worktrees tab",
        group: "Detail",
        id: "show_the_worktrees_tab",
        action: PaletteAction::ShowWorktrees,
    },
    StaticCommand {
        label: "Show the Pull requests tab",
        group: "Detail",
        id: "show_the_pull_requests_tab",
        action: PaletteAction::ShowPullRequests,
    },
    StaticCommand {
        label: "Show the Issues tab",
        group: "Detail",
        id: "show_the_issues_tab",
        action: PaletteAction::ShowIssues,
    },
    StaticCommand {
        label: "Show the Pipelines tab",
        group: "Detail",
        id: "show_the_pipelines_tab",
        action: PaletteAction::ShowPipelines,
    },
    StaticCommand {
        label: "Fetch from the remote",
        group: "Git",
        id: "fetch_from_the_remote",
        action: PaletteAction::GitFetch,
    },
    StaticCommand {
        label: "Pull the remote changes",
        group: "Git",
        id: "pull_the_remote_changes",
        action: PaletteAction::GitPull,
    },
    StaticCommand {
        label: "Push the local commits",
        group: "Git",
        id: "push_the_local_commits",
        action: PaletteAction::GitPush,
    },
    StaticCommand {
        label: "Sync with the remote",
        group: "Git",
        id: "sync_with_the_remote",
        action: PaletteAction::GitSync,
    },
    StaticCommand {
        label: "Open stashes",
        group: "Git",
        id: "stash_the_working_changes",
        action: PaletteAction::GitStash,
    },
    StaticCommand {
        label: "Open the merge editor",
        group: "Merge",
        id: "open_the_merge_editor",
        action: PaletteAction::OpenMergeEditor,
    },
    StaticCommand {
        label: "Complete the stopped operation",
        group: "Merge",
        id: "complete_the_stopped_operation",
        action: PaletteAction::CompleteMerge,
    },
    StaticCommand {
        label: "Favorite or unfavorite the selected repository",
        group: "Repositories",
        id: "favorite_or_unfavorite_the_selected_repository",
        action: PaletteAction::ToggleFavorite,
    },
    StaticCommand {
        label: "Archive or restore the selected repository",
        group: "Repositories",
        id: "archive_or_restore_the_selected_repository",
        action: PaletteAction::ToggleArchived,
    },
    StaticCommand {
        label: "Show or hide the archived repositories",
        group: "Repositories",
        id: "show_or_hide_the_archived_repositories",
        action: PaletteAction::ShowArchived,
    },
    StaticCommand {
        label: "Only the repositories that need attention",
        group: "Repositories",
        id: "only_the_repositories_that_need_attention",
        action: PaletteAction::NeedsAttention,
    },
    StaticCommand {
        label: "Clear the filters",
        group: "Repositories",
        id: "clear_the_filters",
        action: PaletteAction::ClearFilters,
    },
];

/// Whether a command has something to act on right now. A row that cannot run
/// is not drawn: a greyed row would still be a promise the palette keeps by
/// doing nothing.
fn palette_command_enabled(action: PaletteAction, store: &Store) -> bool {
    let Some(entry) = store.selected_entry() else {
        return matches!(
            action,
            PaletteAction::FocusRepoSearch
                | PaletteAction::OpenNotes
                | PaletteAction::ShowArchived
                | PaletteAction::NeedsAttention
                | PaletteAction::ClearFilters
        );
    };
    // the rail's own flag, not the loaded session: the row must be there
    // before the Merge page has read anything
    let merged = store
        .selected_repo
        .as_ref()
        .is_some_and(|folder| store.merge_ops.contains_key(folder));
    let conflicted = store
        .selected_repo
        .as_ref()
        .is_some_and(|folder| store.resolver_present(folder));
    // a tab row offers a move, so the tab it names must be one this repository
    // has and is not the one already on screen
    if let Some(tab) = palette_action_tab(action) {
        return store.detail_tabs().contains(&tab) && store.active_detail_tab() != tab;
    }
    match action {
        PaletteAction::FocusRepoSearch
        | PaletteAction::OpenNotes
        | PaletteAction::ShowArchived
        | PaletteAction::NeedsAttention
        | PaletteAction::ToggleRepoList => true,
        PaletteAction::RefreshPanel => !store.panel_refreshing(),
        PaletteAction::NewRepoTab => true,
        // one tab is no strip to walk: the keys still answer, but a palette
        // row would only say "nothing moves"
        PaletteAction::NextTab | PaletteAction::PreviousTab => !store.repo_tabs.is_empty(),
        PaletteAction::CloseTab => store.active_repo_tab.is_some(),
        // the Changes toolbar's own gates: no remote offers no fetch, nothing
        // behind offers no pull, nothing ahead offers no push
        PaletteAction::GitFetch => entry.git_has_remote && !store.git_busy(),
        PaletteAction::GitPull => {
            entry.git_has_remote && entry.git_to_pull_count > 0 && !store.git_busy()
        }
        PaletteAction::GitPush => {
            entry.git_has_remote
                && entry.git_branch_published
                && entry.git_to_push_count > 0
                && !store.git_busy()
        }
        PaletteAction::GitSync => {
            entry.git_has_remote
                && (entry.git_to_pull_count > 0 || entry.git_to_push_count > 0)
                && !store.git_busy()
        }
        PaletteAction::GitStash => true,
        PaletteAction::OpenMergeEditor => conflicted,
        PaletteAction::CompleteMerge => merged,
        PaletteAction::ToggleFavorite | PaletteAction::ToggleArchived => true,
        PaletteAction::ClearFilters => {
            !store.tag_filters.is_empty()
                || store.group_filter.is_some()
                || store.attention_only
                || store.show_archived
        }
        // the tab rows left above; a tab action reaching here has no tab
        PaletteAction::ShowOverview
        | PaletteAction::ShowChanges
        | PaletteAction::ShowHistory
        | PaletteAction::ShowWorktrees
        | PaletteAction::ShowPullRequests
        | PaletteAction::ShowIssues
        | PaletteAction::ShowPipelines => false,
    }
}

/// The detail tab a row would open, for the rows that open one.
fn palette_action_tab(action: PaletteAction) -> Option<crate::store::WorkspaceTab> {
    use crate::store::WorkspaceTab;
    match action {
        PaletteAction::ShowOverview => Some(WorkspaceTab::Overview),
        PaletteAction::ShowChanges => Some(WorkspaceTab::Changes),
        PaletteAction::ShowHistory => Some(WorkspaceTab::History),
        PaletteAction::ShowWorktrees => Some(WorkspaceTab::Worktrees),
        PaletteAction::ShowPullRequests => Some(WorkspaceTab::PullRequests),
        PaletteAction::ShowIssues => Some(WorkspaceTab::Issues),
        PaletteAction::ShowPipelines => Some(WorkspaceTab::Pipelines),
        _ => None,
    }
}

/// The rows the palette shows right now: the static list narrowed by the
/// context and by the field's term. Case-insensitive substring, because the
/// labels are short and the list is small enough to read.
///
/// With no term the history leads: the commands a person actually runs are the
/// ones they reach for first, and a list ordered by the source file makes them
/// hunt every time. A term re-orders nothing — a search result list that moved
/// under the cursor as it was typed would be worse than a fixed one.
fn palette_commands(store: &Store, term: &str, recent: &[String]) -> Vec<PaletteCommand> {
    let needle = term.trim().to_lowercase();
    let mut rows: Vec<PaletteCommand> = PALETTE_COMMANDS
        .iter()
        .copied()
        .filter(|command| palette_command_enabled(command.action, store))
        .map(|command| PaletteCommand {
            label: command.label.to_string(),
            group: command.group,
            id: command.id.to_string(),
            keys: None,
            run: PaletteRun::Command(command.action),
        })
        .filter(|command| palette_matches(&command.label, &needle))
        .collect();
    rows.extend(palette_object_commands(store, &needle));
    if needle.is_empty() {
        // the history's order is the newest use first; a row the context has
        // since ruled out is simply not in `rows` and keeps its place for when
        // it comes back
        rows.sort_by_key(|command| {
            recent
                .iter()
                .position(|id| id == &command.id)
                .unwrap_or(usize::MAX)
        });
    }
    rows
}

/// Whether a row's label answers the typed term: every whitespace-separated
/// token appears in the label, in any order, so `stage src/ui/session.rs`
/// finds "src/ui/session.rs · Stage file".
fn palette_matches(label: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let label = label.to_lowercase();
    needle.split_whitespace().all(|token| label.contains(token))
}

/// One object row, when its table entry says the palette may run it: enabled,
/// and neither destructive nor irreversible — the palette has no way to arm a
/// verb, so a verb that asks twice stays on its own surface.
fn palette_object_row(
    object: PaletteObject,
    spec: &ActionSpec,
    label: String,
    group: &'static str,
    id: String,
    needle: &str,
) -> Option<PaletteCommand> {
    if !spec.enabled
        || spec.tone == Tone::Destructive
        || spec.reversibility == Reversibility::Irreversible
        || !palette_matches(&label, needle)
    {
        return None;
    }
    Some(PaletteCommand {
        label,
        group,
        id,
        keys: spec.keys.clone(),
        run: PaletteRun::Object(Box::new(object)),
    })
}

/// The object verbs the loaded store state offers, narrowed by the term:
/// repositories, the selected repo's branches, its settled worktree listing,
/// its loaded pulls/issues/runs and its changed files. Only state already in
/// the store is read — opening the palette never asks the net for anything.
fn palette_object_commands(store: &Store, needle: &str) -> Vec<PaletteCommand> {
    let mut rows = Vec::new();
    for repo in store.repos.iter().filter(|repo| !repo.is_archived()) {
        let folder = repo.folder_path.to_string_lossy().to_string();
        let mut verbs = vec![
            RepoVerb::OpenInTab,
            RepoVerb::OpenChanges,
            RepoVerb::Favorite(repo.is_favorite()),
            RepoVerb::Archive(false),
            RepoVerb::Refresh,
            RepoVerb::CopyFolderPath,
        ];
        if overview::repo_web_url(store, repo).is_some() {
            verbs.push(RepoVerb::CopyGitHubUrl);
            verbs.push(RepoVerb::OpenGitHub);
        }
        for verb in verbs {
            let spec = verb.spec();
            let label = format!("{} · {}", repo.name, spec.label);
            let id = format!("{}|{}", verb.id(), folder);
            let object = PaletteObject::Repo {
                verb,
                folder: folder.clone(),
            };
            if let Some(row) = palette_object_row(object, &spec, label, "Repositories", id, needle)
            {
                rows.push(row);
            }
        }
    }
    let Some(folder) = store.selected_repo.clone() else {
        return rows;
    };
    let current_branch = store
        .selected_entry()
        .and_then(|entry| entry.git_branch_name.clone())
        .unwrap_or_default();
    let busy = store.git_busy();
    for branch in &store.branches {
        let is_remote = branch.kind == warp_station_core::model::GitBranchKind::Remote;
        for verb in BranchVerb::ALL {
            let spec = verb.spec(&branch.name, &current_branch, is_remote, busy);
            let label = format!("{} · {}", branch.name, spec.label);
            let id = format!("{}|{}", spec.id, branch.name);
            let object = PaletteObject::Branch {
                verb,
                name: branch.name.clone(),
            };
            if let Some(row) = palette_object_row(object, &spec, label, "Branches", id, needle) {
                rows.push(row);
            }
        }
    }
    if let Some(load) = store.worktree_load(&folder) {
        for worktree in &load.rows {
            for verb in WorktreeVerb::ALL {
                let spec = verb.spec(worktree);
                let label = format!("{} · {}", worktree.branch, spec.label);
                let id = format!("{}|{}", spec.id, worktree.path);
                let object = PaletteObject::Worktree {
                    verb,
                    row: worktree.clone(),
                };
                if let Some(row) = palette_object_row(object, &spec, label, "Worktrees", id, needle)
                {
                    rows.push(row);
                }
            }
        }
    }
    if let Some(snapshot) = store.github_by_folder.get(&folder) {
        for item in &snapshot.pulls {
            push_activity_rows(
                &mut rows,
                ActivityItem::of_github(item),
                "Pull requests",
                "gh",
                "pr",
                needle,
            );
        }
        for item in &snapshot.issues {
            push_activity_rows(
                &mut rows,
                ActivityItem::of_github(item),
                "Issues",
                "gh",
                "issue",
                needle,
            );
        }
        for run in &snapshot.runs {
            push_run_rows(&mut rows, ActivityRun::of_github(run), "gh", needle);
        }
    }
    if let Some(snapshot) = store.azure_by_folder.get(&folder) {
        for item in &snapshot.pulls {
            push_activity_rows(
                &mut rows,
                ActivityItem::of_azure(
                    item,
                    warp_station_core::activity::ActivityKind::PullRequest,
                ),
                "Pull requests",
                "az",
                "pr",
                needle,
            );
        }
        for item in &snapshot.work_items {
            push_activity_rows(
                &mut rows,
                ActivityItem::of_azure(item, warp_station_core::activity::ActivityKind::Issue),
                "Issues",
                "az",
                "issue",
                needle,
            );
        }
        for run in &snapshot.pipelines {
            push_run_rows(&mut rows, ActivityRun::of_azure(run), "az", needle);
        }
    }
    if let Some(snapshot) = store.changes() {
        for (files, staged) in [
            (&snapshot.unstaged_files, false),
            (&snapshot.staged_files, true),
        ] {
            for file in files {
                let verb = ChangesVerb::ToggleStage;
                let spec = verb.spec(&ChangesTarget::file(&file.path, staged));
                let label = format!("{} · {}", file.path, spec.label);
                let id = format!(
                    "{}|{}|{}",
                    spec.id,
                    if staged { "s" } else { "u" },
                    file.path
                );
                let object = PaletteObject::Change {
                    verb,
                    path: file.path.clone(),
                    staged,
                };
                if let Some(row) =
                    palette_object_row(object, &spec, label, "Changed files", id, needle)
                {
                    rows.push(row);
                }
            }
        }
    }
    rows
}

fn push_activity_rows(
    rows: &mut Vec<PaletteCommand>,
    item: ActivityItem,
    group: &'static str,
    source: &'static str,
    kind: &'static str,
    needle: &str,
) {
    for verb in ActivityVerb::verbs(&item) {
        let spec = verb.spec(&item);
        let label = format!("{} {} · {}", item.reference(), item.title, spec.label);
        let id = format!("{}|{}|{}|{}", spec.id, source, kind, item.number);
        let object = PaletteObject::Activity {
            verb,
            item: item.clone(),
        };
        if let Some(row) = palette_object_row(object, &spec, label, group, id, needle) {
            rows.push(row);
        }
    }
}

fn push_run_rows(
    rows: &mut Vec<PaletteCommand>,
    run: ActivityRun,
    source: &'static str,
    needle: &str,
) {
    for verb in RunVerb::verbs(&run) {
        let spec = verb.spec(&run);
        let label = format!("{} {} · {}", run.name, run.label, spec.label);
        let id = format!("{}|{}|{}", spec.id, source, run.id);
        let object = PaletteObject::Run {
            verb,
            run: run.clone(),
        };
        if let Some(row) = palette_object_row(object, &spec, label, "Pipelines", id, needle) {
            rows.push(row);
        }
    }
}

/// The About screen's Legal card reads this out in the app: the license text
/// ships with the binary, not only with the repository.
const ABOUT_LICENSE: &str = include_str!("../../LICENSE");

pub struct MainWindow {
    pub store: Entity<Store>,
    section: Section,
    /// The tool plugin selected in the Tools list, remembered across section
    /// switches; `None` means the first active tool (or no tools at all).
    tool_selected: Option<String>,
    /// One page per active tool plugin while its page has been opened; the
    /// cache keeps each page's unsaved field text and scroll position across
    /// switches. Pages for plugins that stop being active are dropped.
    tool_pages: std::collections::HashMap<String, ToolPageEntity>,
    /// The tool whose native `ui` was requested last while Tools is on screen,
    /// so selecting a tool asks for a fresh screen once, not every frame.
    tool_ui_requested: Option<String>,
    /// About: which installed member the detail shows. The app you are in
    /// until the user picks another.
    about_selected: warpui_kit_core::about::AppId,
    /// The installed members the About list renders. Seeded with the running
    /// app at construction, so the screen is whole on its first frame, then
    /// replaced by the background scan's answer.
    about_members: Vec<warpui_kit_core::about::Member>,
    /// The background scan is in flight: a slow sibling's `--version` must not
    /// buy a second probe when About is opened again meanwhile.
    about_scanning: bool,
    /// One scan landed already. The first About frame starts the first scan,
    /// which covers a launch that opens the screen from the environment hook
    /// instead of a rail click.
    about_scanned: bool,
    /// The license card is up over the About screen.
    about_license_open: bool,
    /// The license document, built the first time the card opens: a read-only
    /// markdown editor, so the GPL reads as prose and its text is selectable.
    about_license: Option<Entity<warpui_kit_markdown::LiveEditorState>>,
    repos_page: Entity<crate::ui::repos::ReposPage>,
    settings_page: Entity<crate::ui::settings::SettingsPage>,
    summary_page: Entity<SummaryPage>,
    /// The bare plugin id whose embedded page is selected; `None` until a
    /// plugin rail entry is picked.
    active_plugin: Option<String>,
    /// The selected process plugin's embedded page, built lazily on first
    /// selection.
    plugin_page: Option<Entity<PluginPage>>,
    /// The selected native plugin's screen page (first-party Pomodoro or any
    /// other active native library), built lazily on first selection.
    native_page: Option<Entity<NativePluginPage>>,
    /// The window's focus and visibility as its own observers last reported
    /// them, so a page built later starts with the same polling gate.
    window_active: bool,
    window_visible: bool,
    global_search: Entity<InputState>,
    /// The search popup's keyboard cursor: the row `Enter` opens, counted in
    /// draw order across the popup's groups. A new term resets it to the
    /// first row, and every render clamps it to the rows actually drawn.
    search_cursor: usize,
    /// The rows the last frame drew, in the same order, so the keyboard opens
    /// exactly the row the cursor sits on. Rebuilt by every render; the popup
    /// is one screenful at most.
    search_openable: Vec<SearchRow>,
    /// A left press landed on the titlebar background; the first move turns
    /// it into a window drag (Linux/macOS — Windows uses the HTCAPTION path).
    titlebar_should_move: bool,
    /// The title-bar queue panel is open: the ordered list of wand requests
    /// waiting for the one slot.
    wand_queue_open: bool,
    /// Per-field inputs for a form a live wand run is blocked on, keyed by
    /// approval/field id so they survive repaints.
    wand_form_inputs: std::collections::HashMap<String, Entity<InputState>>,
    /// The title-bar running panel is open: every live job, in start order.
    running_open: bool,
    /// Window-level focus for the app shortcuts. The window body is not made
    /// of text fields, so without this root handle Escape/Ctrl+K only fire
    /// after an input has been clicked.
    focus_handle: gpui::FocusHandle,
    /// This window, for the single-instance door's activation request:
    /// `App::activate` is a no-op on Linux, `Window::activate_window` is not.
    window_handle: gpui::AnyWindowHandle,
    /// The OS title the last frame set, so an unchanged activity string does
    /// not churn the window manager every repaint.
    window_title: String,
    /// A retry frame has been asked for while the answer is unknown, so a
    /// burst of draws does not schedule a burst of frames.
    zoom_retry: bool,
    /// The read-only text menu's action anchor; rendered once at the root.
    text_menu: Entity<TextMenuAnchor>,
    /// The keyboard sheet is up over everything.
    shortcuts_open: bool,
    /// The sheet's focus, tracked by the card so the list underneath stops
    /// taking keys while it is open.
    shortcuts_focus: gpui::FocusHandle,
    /// The command palette is up over everything.
    palette_open: bool,
    /// The palette's filter field: it owns the keys while the card is up, and
    /// the card's keys arrive through its capture phase.
    palette_input: Entity<InputState>,
    /// The palette's keyboard cursor, counted in the rows the last frame drew.
    palette_cursor: usize,
    /// The ids of the rows the last frame drew, in draw order. The card is the
    /// only reader besides the probes: a row's order is what the history
    /// decides, and nothing else can name it without the list.
    pub palette_row_ids: Vec<String>,
    /// The rows the last frame drew, in draw order, so `Enter` runs exactly the
    /// row the cursor sits on.
    palette_rows: Vec<PaletteCommand>,
    /// The rows' scroll position, so a cursor that walks past the card's
    /// height keeps its row on screen.
    palette_scroll: gpui::ScrollHandle,
    /// The palette's focus handle: the window root gets it back on close, so a
    /// focused field that leaves the tree does not leave the keys dead.
    palette_focus: gpui::FocusHandle,
}

impl MainWindow {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let window_handle = window.window_handle();
        let repos_page = cx.new(|cx| crate::ui::repos::ReposPage::new(store.clone(), window, cx));
        let settings_page =
            cx.new(|cx| crate::ui::settings::SettingsPage::new(store.clone(), window, cx));
        let summary_page = cx.new(|cx| SummaryPage::new(store.clone(), cx));
        let global_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search repos, notes, code…"));
        let search_store = store.clone();
        cx.subscribe(
            &global_search,
            move |this, field, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let term = field.read(cx).value().to_string();
                    // a new term is a new list: the cursor starts at its first row
                    // instead of pointing at whatever index it held before
                    this.search_cursor = 0;
                    search_store.update(cx, |store, cx| store.run_global_search(&term, cx));
                }
            },
        )
        .detach();
        cx.observe(&store, |this, _, cx| {
            // a second launch asked the single-instance door to bring this
            // window forward; App::activate is a Linux no-op, so reach the
            // window itself (the compositor still decides whether to grant it)
            if this.store.update(cx, |s, _| s.take_focus_request()) {
                // defer: this observer already holds MainWindow's lease, and
                // update_window re-enters the same root view. The effect runs
                // after the current update, where activating is safe.
                let handle = this.window_handle;
                cx.defer(move |cx| {
                    if let Err(err) = cx.update_window(handle, |_, window, _| {
                        window.activate_window();
                    }) {
                        tracing::warn!("focus request could not activate the window: {err}");
                    }
                });
            }
            cx.notify();
        })
        .detach();
        let focus_handle = cx.focus_handle();
        // E2E hook: WARP_STATION_TOOLS_OPEN=formatters|nuget|clipboard|snapit|
        // keep-awake opens that tool plugin on launch. The old names map to the
        // tool plugin ids (`nuget` -> `nuget-local`, `clipboard` ->
        // `clipboard-password`).
        let tool_open: Option<&'static str> =
            match std::env::var("WARP_STATION_TOOLS_OPEN").as_deref() {
                Ok("formatters") => Some("formatters"),
                Ok("nuget") => Some("nuget-local"),
                Ok("clipboard") => Some("clipboard-password"),
                Ok("snapit") => Some("snapit"),
                Ok("keep-awake") => Some("keep-awake"),
                _ => None,
            };
        let text_menu = text_menu::install(cx);
        let this = Self {
            store,
            // E2E hook: WARP_STATION_PAGE=settings|summary opens that section
            section: match std::env::var("WARP_STATION_PAGE").as_deref() {
                _ if tool_open.is_some() => Section::Tools,
                Ok("settings") => Section::Settings,
                Ok("summary") => Section::Summary,
                Ok("pomodoro") => Section::Pomodoro,
                Ok("tools") => Section::Tools,
                Ok("about") => Section::About,
                _ => Section::Repos,
            },
            tool_selected: tool_open.map(str::to_string),
            tool_pages: std::collections::HashMap::new(),
            tool_ui_requested: None,
            about_selected: about::AppId::Station,
            // the running app is known without asking any process, so About
            // never draws an empty list while the scan runs
            about_members: vec![warpui_kit_core::about::current_member(
                about::AppId::Station,
                &warpui_kit_core::build_info!(),
            )],
            about_scanning: false,
            about_scanned: false,
            // E2E hook: WARP_STATION_LICENSE=1 opens About with the license
            // card up (a hidden window takes no pointer, so a capture needs
            // the card to open itself).
            about_license_open: matches!(std::env::var("WARP_STATION_LICENSE").as_deref(), Ok("1")),
            about_license: None,
            repos_page,
            settings_page,
            summary_page,
            active_plugin: None,
            plugin_page: None,
            native_page: None,
            window_active: window.is_window_active(),
            window_visible: window.is_visible(),
            global_search,
            search_cursor: 0,
            search_openable: Vec::new(),
            titlebar_should_move: false,
            wand_queue_open: false,
            wand_form_inputs: std::collections::HashMap::new(),
            running_open: false,
            focus_handle,
            window_handle,
            window_title: String::new(),
            zoom_retry: false,
            text_menu,
            // E2E hook: WARP_STATION_SHORTCUTS=1 opens the sheet on launch
            // (a hidden window takes no pointer, so a capture needs the card
            // to open itself).
            shortcuts_open: matches!(std::env::var("WARP_STATION_SHORTCUTS").as_deref(), Ok("1")),
            shortcuts_focus: cx.focus_handle(),
            palette_open: false,
            palette_input: cx.new(|cx| InputState::new(window, cx).placeholder("Run a command")),
            palette_cursor: 0,
            palette_row_ids: Vec::new(),
            palette_rows: Vec::new(),
            palette_scroll: gpui::ScrollHandle::new(),
            palette_focus: cx.focus_handle(),
        };
        // keep the root focus handle live so Escape / Ctrl+K work before the
        // first input click; inputs take focus back when the user clicks them
        window.focus(&this.focus_handle, cx);
        if this.shortcuts_open {
            window.focus(&this.shortcuts_focus, cx);
        }
        // a new term is a new list: the cursor starts at its first row instead
        // of pointing at whatever index it held before
        cx.subscribe(&this.palette_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.palette_cursor = 0;
                cx.notify();
            }
        })
        .detach();
        // a focused field can leave the tree with its popup or page, and the
        // window's keys would die with it until the next root click
        cx.on_focus_lost(window, |this, window, cx| {
            window.focus(&this.focus_handle, cx);
        })
        .detach();
        // a minimized or unfocused window parks a plugin page's poll; the
        // activation and visibility observers resume it on the way back
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            let visible = window.is_visible();
            this.window_active = active;
            this.window_visible = visible;
            if let Some(page) = &this.plugin_page {
                page.update(cx, |page, cx| page.set_window_state(active, visible, cx));
            }
            if let Some(page) = &this.native_page {
                page.update(cx, |page, cx| page.set_window_state(active, visible, cx));
            }
        })
        .detach();
        cx.observe_window_visibility(window, |this, _, window, cx| {
            let active = window.is_window_active();
            let visible = window.is_visible();
            this.window_active = active;
            this.window_visible = visible;
            if let Some(page) = &this.plugin_page {
                page.update(cx, |page, cx| page.set_window_state(active, visible, cx));
            }
            if let Some(page) = &this.native_page {
                page.update(cx, |page, cx| page.set_window_state(active, visible, cx));
            }
        })
        .detach();
        let mut this = this;
        // E2E hook: WARP_STATION_PAGE=pomodoro opens the first-party native
        // page when the plugin is active, and falls back to Repositories when
        // it is inactive or missing (open_plugin applies that fallback).
        if this.section == Section::Pomodoro {
            this.open_plugin(crate::store::plugins::POMODORO_PLUGIN_ID, cx);
        }
        this
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        // The Tools pages' local poll only runs while Tools is on screen: park
        // every cached tool page the moment another section draws. (The Store's
        // native actors keep ticking regardless; this only stops repaint polls.)
        if self.section != Section::Tools {
            for page in self.tool_pages.values() {
                match page {
                    ToolPageEntity::Native(page) => {
                        page.update(cx, |page, cx| page.set_section_active(false, cx));
                    }
                    ToolPageEntity::Process(page) => {
                        page.update(cx, |page, cx| page.set_section_active(false, cx));
                    }
                }
            }
            self.tool_ui_requested = None;
        }
        // the OS title carries the same activity as the titlebar chip; the
        // store's string changes on the same transition the chip redraws for
        let title = warpui_kit_core::activity::activity_title(
            "Warp Station",
            self.store.read(cx).activity().as_deref(),
        );
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        if self.store.read(cx).notes_requested {
            self.store.update(cx, |s, _| s.notes_requested = false);
            self.launch_notes(None, cx);
        }
        if let Some(note) = self.store.read(cx).notes_open.clone() {
            self.store.update(cx, |s, _| s.notes_open = None);
            self.launch_notes(Some(note), cx);
        }
        let mut root = div()
            .id("app-root")
            .role(gpui::Role::Application)
            .aria_label("Warp Station")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::background())
            .text_color(theme::text())
            .font_family(theme::ui_font())
            .track_focus(&self.focus_handle)
            // any press outside the page's menus dismisses them; the menus
            // themselves and their triggers keep the press from reaching this
            // handler
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    gpui_kit::base::GlobalState::suppress_text_selection(cx);
                    this.repos_page.update(cx, |page, cx| page.close_popups(cx));
                    if this.running_open {
                        this.running_open = false;
                        cx.notify();
                    }
                    if this.wand_queue_open {
                        this.wand_queue_open = false;
                        cx.notify();
                    }
                }),
            )
            // Ctrl+K and Ctrl+F focus the global-search field; Ctrl+Shift+V
            // copies the stored Clipboard Password (fallback for when the
            // system-wide grab in net.rs did not land); Escape dismisses the
            // topmost layer (page menu or dialog, then the section, then search
            // text). Plain letters belong to the repo list's keymap.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                let key = event.keystroke.key.as_str();
                // `?` and Ctrl+/ are the keyboard sheet; neither fires while a
                // field owns the keys, so typing a question mark stays typing.
                let in_field = window
                    .context_stack()
                    .iter()
                    .any(|context| context.contains("Input"));
                let help_key = !modifiers.alt
                    && !modifiers.platform
                    && (event.keystroke.key_char.as_deref() == Some("?")
                        || key == "?"
                        || (key == "/" && (modifiers.shift || modifiers.control)));
                if help_key && !in_field {
                    if this.shortcuts_open {
                        this.close_shortcuts(window, cx);
                    } else {
                        this.open_shortcuts(window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                // The card owns the keyboard while it is up: no search focus,
                // no tab keys and no clipboard action behind it. Escape is the
                // one key it answers besides `?`.
                if this.shortcuts_open {
                    if key == "escape" {
                        this.close_shortcuts(window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                // The palette's field owns the card's typing, and it has
                // already seen the key by the time this handler runs. Escape
                // is the card's one key here, and a chord is stopped so a
                // Ctrl+K behind it cannot move the focus off the card.
                if this.palette_open {
                    if key == "escape" {
                        this.close_palette(window, cx);
                        cx.stop_propagation();
                    } else if modifiers.control || modifiers.alt {
                        cx.stop_propagation();
                    }
                    return;
                }
                // Ctrl+P is the palette. It stays out of the field's own
                // chords: Ctrl+K/Ctrl+F remain the search, and the palette
                // reaches the search as one of its rows.
                if modifiers.control && !modifiers.shift && !modifiers.alt && key == "p" {
                    this.open_palette(window, cx);
                    cx.stop_propagation();
                    return;
                }
                // Copy for the read-only text: the README card and the summary
                // render through the markdown engine, which takes no focus so
                // a click never steals the keyboard from a field — but that
                // also means their Copy action never dispatches. Hand the
                // selection (the document's, or a selectable text's) to the
                // clipboard here; a focused field keeps its own Copy.
                if modifiers.control
                    && !modifiers.shift
                    && key == "c"
                    && !window
                        .context_stack()
                        .iter()
                        .any(|context| context.contains("Input"))
                {
                    let selected = {
                        let text = gpui_kit::base::TextSelection::selected_text(window, cx);
                        (!text.is_empty())
                            .then_some(text)
                            .or_else(|| warpui_kit_markdown::read_only_selection_text(cx))
                    };
                    if let Some(text) = selected.filter(|text| !text.is_empty()) {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        cx.stop_propagation();
                        return;
                    }
                }
                if modifiers.control && modifiers.shift && key == "v" {
                    // In-window fallback for sessions where the system-wide
                    // grab did not land: the armed plugin action runs the same
                    // way a global trigger would (the plugin copies the secret).
                    this.store
                        .update(cx, |store, cx| store.trigger_native_hotkey(cx));
                    cx.stop_propagation();
                    return;
                }
                if modifiers.control && !modifiers.shift && matches!(key, "f" | "k") {
                    this.global_search.update(cx, |state, cx| {
                        state.focus(window, cx);
                        // typing after the shortcut replaces the previous term
                        state.select_all(window, cx);
                    });
                    cx.stop_propagation();
                    return;
                }
                if modifiers.control
                    && this.section == Section::Repos
                    && this.tab_key(key, modifiers.shift, window, cx)
                {
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" {
                    if this.about_license_open {
                        this.about_license_open = false;
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if this.running_open {
                        this.running_open = false;
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if this.wand_queue_open {
                        this.wand_queue_open = false;
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if this.section == Section::Repos
                        && this
                            .repos_page
                            .update(cx, |page, cx| page.dismiss_overlay(cx))
                    {
                        cx.stop_propagation();
                        return;
                    }
                    if this.section != Section::Repos {
                        this.section = Section::Repos;
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if !this.global_search.read(cx).value().trim().is_empty() {
                        this.global_search
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        this.store.update(cx, |s, cx| s.run_global_search("", cx));
                        cx.stop_propagation();
                    }
                }

                // The list's row keymap lives on the list pane; the window
                // delegates only while it owns the focus itself, so a click
                // into the detail or the strip takes the row keys away instead
                // of moving the rail under it.
                if this.section == Section::Repos && this.focus_handle.is_focused(window) {
                    let handled = this
                        .repos_page
                        .update(cx, |page, cx| page.handle_repo_key(event, window, cx));
                    if handled {
                        cx.stop_propagation();
                    }
                }
            }))
            // mounts the window's selection machinery: without this layer the
            // kit's global mouse handlers never register and selectable
            // TextViews (README, notes preview) ignore drags entirely
            .child(gpui_kit::base::TextSelectionLayer)
            .child(self.text_menu.clone())
            .child(self.render_titlebar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_rail(cx))
                    .child(self.render_body(window, cx)),
            )
            .relative();
        if let Some(popup) = self.render_search_popup(window, cx) {
            root = root.child(popup);
        }
        if let Some(panel) = self.render_running_panel(cx) {
            root = root.child(panel);
        }
        if let Some(panel) = self.render_wand_queue(cx) {
            root = root.child(panel);
        }
        if let Some(approval) = self.render_wand_approval(window, cx) {
            root = root.child(approval);
        }
        if let Some(toasts) = self.render_toasts(cx) {
            root = root.child(toasts);
        }
        if self.about_license_open {
            let editor = self.about_license.get_or_insert_with(|| {
                crate::ui::markdown::attach(ABOUT_LICENSE.into(), window, cx)
            });
            let body = crate::ui::markdown::render_read_only_card(editor, cx);
            root = root.child(warpui_kit_core::about::license_dialog(
                "about-license",
                "GNU General Public License v3.0",
                body,
                cx.listener(|this, _, _, cx| {
                    this.about_license_open = false;
                    cx.notify();
                }),
            ));
        }
        if self.shortcuts_open {
            let groups = {
                let store = self.store.read(cx);
                crate::shortcuts::groups(&store.settings(), store.selected_entry())
            };
            let owner = cx.entity();
            root = root.child(warpui_kit_core::shortcuts::dialog(
                "shortcut-sheet",
                "Keyboard shortcuts",
                &groups,
                &self.shortcuts_focus,
                move |_, window, cx| {
                    owner.update(cx, |this, cx| this.close_shortcuts(window, cx));
                },
            ));
        }
        if self.palette_open {
            root = root.child(self.render_palette(window, cx));
        }
        root
    }
}

impl MainWindow {
    /// The running-jobs panel, hanging under the title bar's activity chip:
    /// every live job, in the order it started, with its repo or folder.
    /// Closed by a press outside, Escape, or the last job finishing.
    fn render_running_panel(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.running_open {
            return None;
        }
        let jobs = self.store.read(cx).running_jobs();
        if jobs.is_empty() {
            // the last job left while the panel was open: close instead of
            // flashing an empty card
            self.running_open = false;
            return None;
        }
        let count = jobs.len();
        let mut panel = div()
            .id("running-panel")
            .debug_selector(|| "running-panel".into())
            .absolute()
            .top(px(theme::titlebar_h()))
            .right(px(12.))
            .w(px(380.))
            .occlude()
            .rounded_lg()
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::popup())
            .shadow_lg()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(320.))
            .overflow_y_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Running"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_faint())
                            .child(if count == 1 {
                                "1 job".to_string()
                            } else {
                                format!("{count} jobs")
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_faint())
                    .child("In the order they started."),
            );
        for (ix, job) in jobs.into_iter().enumerate() {
            let key = job.key.clone();
            panel = panel.child(
                div()
                    .id(("running-row", ix))
                    .debug_selector(move || format!("running-row-{key}"))
                    .role(gpui::Role::Status)
                    .aria_label(job.title.clone())
                    .tooltip(crate::ui::tooltip_text(job.title.clone()))
                    .flex()
                    .items_start()
                    .gap_2()
                    .rounded(px(4.))
                    .px_1()
                    .py_1()
                    .child(status_spinner(
                        SharedString::from(format!("running-row-spin-{ix}")),
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::BEHIND,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(theme::font_meta()))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(job.title),
                            )
                            .when_some(job.detail, |col, detail| {
                                col.child(
                                    div()
                                        .text_size(px(theme::font_meta()))
                                        .text_color(theme::text_faint())
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(detail),
                                )
                            }),
                    ),
            );
        }
        Some(panel.into_any_element())
    }

    /// The wand queue panel, hanging under the title bar's activity chip: the
    /// requests waiting for the one slot, in the order they will run, each
    /// with its own remove control. Closed by a press outside, Escape, or the
    /// queue emptying.
    fn render_wand_queue(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.wand_queue_open {
            return None;
        }
        let queue = self.store.read(cx).wand_queue.clone();
        if queue.is_empty() {
            // the last request left while the panel was open: close instead
            // of flashing an empty card
            self.wand_queue_open = false;
            return None;
        }
        let mut panel = div()
            .id("wand-queue-panel")
            .debug_selector(|| "wand-queue-panel".into())
            .absolute()
            .top(px(theme::titlebar_h()))
            .right(px(12.))
            .w(px(360.))
            .occlude()
            .rounded_lg()
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::popup())
            .shadow_lg()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Generation queue"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_faint())
                            .child(format!("{} waiting", queue.len())),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_faint())
                    .child("Runs one at a time, in this order."),
            );
        for (ix, request) in queue.iter().enumerate() {
            let store = self.store.clone();
            let name = self.store.read(cx).repo_name(&request.folder);
            let kind = request.kind;
            let auto_commit = request.auto_commit;
            let folder = request.folder.clone();
            let what = match kind {
                crate::net::WandKind::Commit => "commit message",
                crate::net::WandKind::Readme => "README",
                crate::net::WandKind::PullDescription => "pull request description",
            };
            panel = panel.child(
                div()
                    .id(("wand-queue-row", ix))
                    .debug_selector(move || format!("wand-queue-row-{ix}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(4.))
                    .px_1()
                    .py_1()
                    .hover(|s| s.bg(theme::hover_bg()))
                    .child(
                        div()
                            .w(px(16.))
                            .flex_shrink_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_faint())
                            .child(format!("{}", ix + 1)),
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
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(theme::font_body()))
                                    .text_color(theme::text())
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(theme::font_meta()))
                                    .text_color(theme::text_faint())
                                    .child(if auto_commit {
                                        format!("{what} · then commit")
                                    } else {
                                        what.to_string()
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id(("wand-queue-cancel", ix))
                            .debug_selector(move || format!("wand-queue-cancel-{ix}"))
                            .a11y_button("Remove from the generation queue")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .p_1()
                            .hover(|s| s.bg(theme::raised()))
                            .on_click(move |_, _, cx| {
                                store.update(cx, |s, cx| s.dequeue_wand(kind, &folder, cx))
                            })
                            .child(icon(
                                "icons/icon-close.svg",
                                px(theme::active_tokens().icon_nano),
                                theme::text_faint(),
                            )),
                    ),
            );
        }
        Some(panel.into_any_element())
    }

    /// The blocking permission card for a Station-started wand run. It rides
    /// above the pages like the toasts and answers through the door.
    /// The multi-field question card: a live v2 form blocks the run until the
    /// inputs are answered. Field inputs are kept by approval/field id so a
    /// repaint does not clear typing.
    fn render_wand_form(
        &mut self,
        approval: crate::store::WandApproval,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let data = approval.request.get("data").cloned().unwrap_or_default();
        let title = data
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Question");
        let fields: Vec<(String, String, String, bool)> = data
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .map(|fields| {
                fields
                    .iter()
                    .filter_map(|field| {
                        Some((
                            field.get("id")?.as_str()?.to_string(),
                            field
                                .get("title")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("Answer")
                                .to_string(),
                            field
                                .get("kind")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("text")
                                .to_string(),
                            field
                                .get("required")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut rows = div().flex().flex_col().gap_2();
        let mut inputs = Vec::new();
        for (id, label, kind, required) in fields {
            let key = format!("{}-{id}", approval.wand_id);
            let input = self.wand_form_inputs.entry(key).or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx).placeholder(if kind == "multiselect" {
                        "comma-separated values"
                    } else {
                        ""
                    })
                })
            });
            inputs.push((id.clone(), kind.clone(), input.clone()));
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_dim())
                            .child(if required {
                                format!("{label} *")
                            } else {
                                label.clone()
                            }),
                    )
                    .child(warpui_kit_core::field::custom(
                        "wand-form-field",
                        input,
                        window,
                        cx,
                        move |input| input.aria_label(label.clone()),
                    )),
            );
        }
        let store = self.store.clone();
        let dismiss = self.store.clone();
        let submit = div()
            .id("wand-form-submit")
            .debug_selector(|| "wand-form-submit".into())
            .a11y_button("Submit the form answer")
            .cursor_pointer()
            .h(warpui_kit_core::shell::control_height())
            .rounded(px(6.))
            .px_3()
            .flex()
            .items_center()
            .bg(theme::accent())
            .text_size(px(theme::font_control()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::on_accent())
            .hover(|s| s.opacity(0.9))
            .on_click(move |_, _, cx| {
                let values = inputs
                    .iter()
                    .map(|(id, kind, input)| {
                        let raw = input.read(cx).value().trim().to_string();
                        let value = match kind.as_str() {
                            "multiselect" => serde_json::Value::Array(
                                raw.split(',')
                                    .map(str::trim)
                                    .filter(|value| !value.is_empty())
                                    .map(|value| serde_json::Value::String(value.to_string()))
                                    .collect(),
                            ),
                            "boolean" => serde_json::Value::Bool(matches!(
                                raw.as_str(),
                                "true" | "yes" | "1"
                            )),
                            "number" | "integer" => raw
                                .parse::<i64>()
                                .map(serde_json::Value::from)
                                .unwrap_or_else(|_| serde_json::Value::String(raw.clone())),
                            _ => serde_json::Value::String(raw),
                        };
                        (id.clone(), value)
                    })
                    .collect::<serde_json::Map<_, _>>();
                store.update(cx, |store, cx| store.respond_wand_form(values, cx));
            })
            .child("Submit");
        let dismiss = div()
            .id("wand-form-dismiss")
            .debug_selector(|| "wand-form-dismiss".into())
            .a11y_button("Dismiss the wand form")
            .cursor_pointer()
            .px_2()
            .py_1()
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted())
            .hover(|s| s.bg(theme::hover_bg()))
            .on_click(move |_, _, cx| {
                dismiss.update(cx, |store, cx| store.dismiss_wand_approval(cx));
            })
            .child("Dismiss");
        div()
            .id("wand-form")
            .debug_selector(|| "wand-form".into())
            .absolute()
            .bottom(px(72.))
            .right_3()
            .occlude()
            .max_w(px(460.))
            .flex()
            .flex_col()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(theme::accent())
            .bg(theme::popup())
            .shadow_lg()
            .p_3()
            .child(
                div()
                    .text_size(px(theme::font_body()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(format!("Warp Agent asks: {title}")),
            )
            .child(rows)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(submit)
                    .child(dismiss),
            )
            .into_any_element()
    }

    fn render_wand_approval(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let approval = self.store.read(cx).wand_approval.clone()?;
        if approval
            .request
            .get("type")
            .and_then(serde_json::Value::as_str)
            == Some("question-asked")
        {
            return Some(self.render_wand_form(approval, window, cx));
        }
        let data = approval.request.get("data").cloned().unwrap_or_default();
        let action = data
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("permission");
        let message = data
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let resources = data
            .get("resources")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let store = self.store.clone();
        let dismiss = self.store.clone();
        let mut buttons = div().flex().flex_row().items_center().gap_2();
        for (label, decision) in [
            ("Allow once", "once"),
            ("Always", "always"),
            ("Reject", "reject"),
        ] {
            let store = store.clone();
            buttons = buttons.child(
                div()
                    .id(format!("wand-approval-{decision}"))
                    .debug_selector(move || format!("wand-approval-{decision}"))
                    .a11y_button(format!("{label} for the wand run"))
                    .cursor_pointer()
                    .h(warpui_kit_core::shell::control_height())
                    .rounded(px(6.))
                    .border_1()
                    .px_3()
                    .flex()
                    .items_center()
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .when(decision == "once", |button| {
                        button
                            .border_color(theme::accent())
                            .bg(theme::accent())
                            .text_color(theme::on_accent())
                            .hover(|s| s.opacity(0.9))
                    })
                    .when(decision != "once", |button| {
                        button
                            .border_color(theme::line_strong())
                            .bg(theme::panel())
                            .text_color(theme::text())
                            .hover(|s| s.bg(theme::raised()))
                    })
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| s.respond_wand_approval(decision, cx));
                    })
                    .child(label),
            );
        }
        buttons = buttons.child(
            div()
                .id("wand-approval-dismiss")
                .debug_selector(|| "wand-approval-dismiss".into())
                .a11y_button("Dismiss the wand permission")
                .cursor_pointer()
                .px_2()
                .py_1()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .hover(|s| s.bg(theme::hover_bg()))
                .on_click(move |_, _, cx| {
                    dismiss.update(cx, |s, cx| s.dismiss_wand_approval(cx));
                })
                .child("Dismiss"),
        );
        Some(
            div()
                .id("wand-approval")
                .debug_selector(|| "wand-approval".into())
                .absolute()
                .bottom(px(72.))
                .right_3()
                .occlude()
                .max_w(px(460.))
                .flex()
                .flex_col()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(theme::tint(theme::DANGER))
                .bg(theme::popup())
                .shadow_lg()
                .p_3()
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(format!("Warp Agent needs permission: {action}")),
                )
                .when(!message.is_empty(), |card| {
                    card.child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_dim())
                            .child(message.to_string()),
                    )
                })
                .when(!resources.is_empty(), |card| {
                    card.child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_faint())
                            .child(resources),
                    )
                })
                .child(buttons)
                .into_any_element(),
        )
    }

    /// The toast stack, bottom-right: severity glyph + full text + a close
    /// button. Painted last so it rides above pages and menus; each card
    /// occludes so a click dismisses instead of falling through to whatever
    /// sits underneath. The per-second tick expires them (errors live
    /// longer than confirmations).
    fn render_toasts(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let notices = self.store.read(cx).notices.list().to_vec();
        if notices.is_empty() {
            return None;
        }
        let mut stack = div()
            .id("toast-stack")
            .debug_selector(|| "toast-stack".into())
            .absolute()
            .bottom_3()
            .right_3()
            .flex()
            .flex_col()
            .items_end()
            .gap_2();
        for notice in notices {
            let (glyph, color) = match notice.kind {
                crate::store::NoticeKind::Success => {
                    ("icons/icon-check.svg", theme::SUCCESS_BRIGHT)
                }
                crate::store::NoticeKind::Info => ("icons/icon-info.svg", theme::accent_ink()),
                crate::store::NoticeKind::Error => ("icons/icon-alert.svg", theme::DANGER),
            };
            let id = notice.id;
            let store = self.store.clone();
            let mut card = div()
                .id(("toast", id))
                .debug_selector(move || format!("toast-{id}"))
                .role(gpui::Role::Alert)
                .aria_label(notice.text.clone())
                .test_support()
                .occlude()
                .max_w(px(420.))
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(if notice.kind == crate::store::NoticeKind::Error {
                    theme::tint(theme::DANGER)
                } else {
                    gpui::Hsla::from(theme::hairline())
                })
                .bg(theme::popup())
                .shadow_lg()
                .p_2p5()
                .child(icon(glyph, px(theme::icon_small()), color))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(theme::font_body()))
                        .text_color(if notice.kind == crate::store::NoticeKind::Error {
                            theme::text()
                        } else {
                            theme::text_dim()
                        })
                        .child(notice.text.clone()),
                );
            if let Some(action) = notice.action.clone() {
                let action_store = self.store.clone();
                let (action_id, action_selector, action_label) = match &action {
                    crate::notices::NoticeAction::OpenRun { .. } => {
                        ("toast-open", format!("toast-open-{id}"), "Open run")
                    }
                    crate::notices::NoticeAction::UndoDiscard { .. } => {
                        ("toast-undo", format!("toast-undo-{id}"), "Undo")
                    }
                    crate::notices::NoticeAction::OpenConflicts { .. } => (
                        "toast-conflicts",
                        format!("toast-conflicts-{id}"),
                        "Open conflicts",
                    ),
                };
                card = card.child(
                    div()
                        .id((action_id, id))
                        .debug_selector(move || action_selector.clone())
                        .a11y_button(action_label)
                        .cursor_pointer()
                        .flex_shrink_0()
                        .rounded_md()
                        .px_1p5()
                        .py_0p5()
                        .text_size(px(theme::font_meta()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::accent_ink())
                        .hover(|s| s.bg(theme::hover_bg()))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            action_store.update(cx, |s, cx| {
                                s.open_notice_action(action.clone(), cx);
                                s.dismiss_notice(id, cx);
                            });
                        })
                        .child(action_label),
                );
            }
            card = card.child(
                div()
                    .id(("toast-close", id))
                    .debug_selector(move || format!("toast-close-{id}"))
                    .a11y_button("Dismiss notification")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .rounded_md()
                    .p_0p5()
                    .hover(|s| s.bg(theme::hover_bg()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store.update(cx, |s, cx| s.dismiss_notice(id, cx));
                    })
                    .child(icon(
                        "icons/icon-close.svg",
                        px(theme::active_tokens().icon_nano),
                        theme::text_faint(),
                    )),
            );
            stack = stack.child(motion::enter(("toast-enter", id), card));
        }
        Some(stack.into_any_element())
    }
}

impl MainWindow {
    /// The repo tabs' keys, Ctrl held: T or ↵ opens the selected repo in a tab
    /// (fields keep ↵), W closes the active tab, \ toggles the list, Tab steps
    /// along the strip and the digits jump to a place on it. Returns whether
    /// the key was one of those.
    fn tab_key(&mut self, key: &str, shift: bool, window: &Window, cx: &mut Context<Self>) -> bool {
        let in_field = window
            .context_stack()
            .iter()
            .any(|context| context.contains("Input"));
        match key {
            "\\" => {
                self.repos_page
                    .update(cx, |page, cx| page.toggle_list(window, cx));
                true
            }
            "t" => self.open_selected_in_tab(cx),
            "enter" if !in_field => self.open_selected_in_tab(cx),
            "w" => {
                let active = self.store.read(cx).active_repo_tab.clone();
                if let Some(folder) = active {
                    self.store.update(cx, |s, cx| s.close_repo_tab(&folder, cx));
                }
                true
            }
            "tab" => {
                let delta = if shift { -1 } else { 1 };
                self.store.update(cx, |s, cx| s.cycle_repo_tab(delta, cx));
                true
            }
            _ => match key.parse::<usize>() {
                Ok(digit @ 1..=9) => {
                    self.store
                        .update(cx, |s, cx| s.show_repo_tab_at(digit - 1, cx));
                    true
                }
                _ => false,
            },
        }
    }

    fn open_selected_in_tab(&mut self, cx: &mut Context<Self>) -> bool {
        let selected = self.store.read(cx).selected_repo.clone();
        if let Some(folder) = selected {
            self.store.update(cx, |s, cx| s.open_repo_tab(&folder, cx));
        }
        true
    }

    /// Opens the keyboard sheet and gives it the keys, so no list moves under
    /// the card.
    fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_open {
            return;
        }
        self.shortcuts_open = true;
        window.focus(&self.shortcuts_focus, cx);
        cx.notify();
    }

    /// Closes the sheet and hands the keyboard back to the window root; a
    /// focused element that leaves the tree would otherwise leave the keys
    /// dead until the next click.
    fn close_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shortcuts_open {
            return;
        }
        self.shortcuts_open = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Ctrl+P: the card opens on an empty term, so its rows are the whole
    /// vocabulary it can offer in this state, and the field has the keys.
    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // a second Ctrl P while the card is up re-takes the field rather than
        // closing it, so a click that moved the keys elsewhere cannot leave a
        // card on screen that answers nothing
        let was_open = self.palette_open;
        self.palette_open = true;
        self.palette_cursor = 0;
        self.palette_input.update(cx, |field, cx| {
            // the field is focused after the reset: a `set_value` can leave the
            // caret anywhere, and the open card must take the keys first
            if !was_open {
                field.set_value("", window, cx);
            }
            field.focus(window, cx);
        });
        cx.notify();
    }

    /// Closes the card and hands the keyboard back to the window root.
    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette_open {
            return;
        }
        self.palette_open = false;
        self.palette_input
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.palette_rows.clear();
        self.palette_cursor = 0;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// The card's row keys. The cursor walks the drawn rows and clamps at the
    /// ends instead of wrapping, like every other list here.
    fn move_palette_cursor(
        &mut self,
        key: warpui_kit_core::list_nav::ListKey,
        cx: &mut Context<Self>,
    ) {
        let Some(next) = warpui_kit_core::list_nav::step(
            Some(self.palette_cursor),
            self.palette_rows.len(),
            key,
            warpui_kit_core::list_nav::DEFAULT_PAGE,
        ) else {
            return;
        };
        if next == self.palette_cursor {
            return;
        }
        self.palette_cursor = next;
        // the cursor scrolls into view on every move, like every other list
        self.palette_scroll.scroll_to_item(next);
        cx.notify();
    }

    /// The palette card: the family's scrim and chrome, one filter field, the
    /// grouped rows and a footer. The card is the palette's own rather than
    /// the shortcut sheet's, because that dialog draws a fixed `&[Group]` and
    /// the list here is what the term narrows.
    fn render_palette(&mut self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let term = self.palette_input.read(cx).value().to_string();
        let recent = self
            .store
            .read(cx)
            .settings_with(|settings| settings.palette.recent.clone());
        let rows = palette_commands(self.store.read(cx), &term, &recent);
        // a shorter list pulls the cursor back with it; an empty one parks it
        // at zero so the next term starts at the top again
        let cursor = self.palette_cursor.min(rows.len().saturating_sub(1));
        self.palette_cursor = cursor;
        self.palette_row_ids = rows.iter().map(|command| command.id.clone()).collect();
        self.palette_rows = rows.clone();
        // the cursor scrolls into view on every move, including one a new term
        // pulled back: a row the card cannot show is a row Enter cannot name
        if !rows.is_empty() {
            self.palette_scroll.scroll_to_item(cursor);
        }

        let mut list = div()
            .id("palette-list")
            .debug_selector(|| "palette-list".into())
            .flex()
            .flex_col()
            .gap_0p5()
            .max_h(px(360.))
            .track_scroll(&self.palette_scroll)
            .overflow_y_scroll();
        let mut group = "";
        for (index, command) in rows.iter().enumerate() {
            if command.group != group {
                group = command.group;
                list = list.child(
                    div()
                        .px_2()
                        .pt_2()
                        .pb_1()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_dim())
                        .child(command.group),
                );
            }
            list = list.child(self.palette_row(command, index, index == cursor, window, cx));
        }
        if rows.is_empty() {
            list = list.child(
                div()
                    .id("palette-empty")
                    .debug_selector(|| "palette-empty".into())
                    .px_2()
                    .py_3()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text_faint())
                    .child("No command here answers that."),
            );
        }

        let card = div()
            .id("palette-card")
            // the panel's own selector: a probe asks for the card, not the
            // scrim behind it
            .debug_selector(|| "palette".into())
            .role(gpui::Role::Dialog)
            .aria_label("Command palette")
            .occlude()
            .track_focus(&self.palette_focus)
            .w(px(560.))
            .max_w(gpui::relative(1.))
            .max_h(gpui::relative(0.9))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::popup())
            .shadow_lg()
            .p_3()
            .gap_2()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    // The field's own bindings own the arrows and `Enter`, and
                    // its handlers run before any listener above it, so the
                    // capture phase is the one place these keys reach the
                    // rows. Stopping there also keeps the caret still.
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveUp, _, cx| {
                            this.move_palette_cursor(warpui_kit_core::list_nav::ListKey::Up, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveDown, _, cx| {
                            this.move_palette_cursor(warpui_kit_core::list_nav::ListKey::Down, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MovePageUp, _, cx| {
                            this.move_palette_cursor(
                                warpui_kit_core::list_nav::ListKey::PageUp,
                                cx,
                            );
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MovePageDown, _, cx| {
                            this.move_palette_cursor(
                                warpui_kit_core::list_nav::ListKey::PageDown,
                                cx,
                            );
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveHome, _, cx| {
                            this.move_palette_cursor(warpui_kit_core::list_nav::ListKey::Home, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveEnd, _, cx| {
                            this.move_palette_cursor(warpui_kit_core::list_nav::ListKey::End, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::Enter, window, cx| {
                            this.run_palette_selected(window, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .child(warpui_kit_core::field::text(
                        "palette-input",
                        &self.palette_input,
                        window,
                        cx,
                    )),
            )
            .child(list)
            .child(
                div()
                    .debug_selector(|| "palette-keys".into())
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::hairline())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_faint())
                    .child("↑↓ move")
                    .child("↵ run")
                    .child("Esc close"),
            );
        div()
            .id("palette-scrim")
            .debug_selector(|| "palette-scrim".into())
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::SCRIM)
            .flex()
            .items_start()
            .justify_center()
            .pt(px(96.))
            .px_4()
            .pb_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_palette(window, cx);
                }),
            )
            .child(card)
            .into_any_element()
    }

    /// One palette row: its label, its group's heading already drawn above,
    /// and the highlight the cursor carries.
    fn palette_row(
        &self,
        command: &PaletteCommand,
        index: usize,
        active: bool,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let run = command.run.clone();
        div()
            .id(("palette-row", index as u64))
            // the cursor's own selector rides the active row, so a probe can
            // read where the keyboard is without a pixel comparison
            .debug_selector(move || {
                if active {
                    format!("palette-row-cursor-{index}")
                } else {
                    format!("palette-row-{index}")
                }
            })
            .a11y_option(command.label.clone(), active)
            .cursor_pointer()
            .rounded(px(6.))
            .px_2()
            .py_1()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .text_size(px(theme::font_body()))
            .text_color(theme::text())
            .when(active, |row| row.bg(theme::raised()))
            .hover(|row| row.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, window, cx| {
                // a press is the same move Enter makes, in the same order
                this.palette_cursor = index;
                this.close_palette(window, cx);
                this.run_palette_run(run.clone(), window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(command.label.clone()),
            )
            .children(command.keys.clone().map(|keys| {
                div()
                    .flex_shrink_0()
                    .child(warpui_kit_core::field::kbd(keys))
            }))
            .into_any_element()
    }

    /// Runs the row the cursor sits on and closes the card. Every arm names an
    /// existing store or page method; the palette invents no behaviour.
    fn run_palette_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(command) = self.palette_rows.get(self.palette_cursor).cloned() else {
            return;
        };
        // the card leaves first: a row that wants the keyboard itself (the
        // search field) must not be handed it and then lose it to the close
        self.close_palette(window, cx);
        tracing::info!("PALETTE RUN id={}", command.id);
        // the history is written before the verb runs, so a command that
        // opens another surface is still the first row next time
        self.store
            .update(cx, |store, cx| store.note_palette_command(&command.id, cx));
        self.run_palette_run(command.run, window, cx);
    }

    /// Runs one palette row: a window command keeps its old path, an object
    /// verb runs through the table its row menu reads.
    fn run_palette_run(&mut self, run: PaletteRun, window: &mut Window, cx: &mut Context<Self>) {
        match run {
            PaletteRun::Command(action) => self.run_palette_command(action, window, cx),
            PaletteRun::Object(object) => object.run(&self.store, cx),
        }
    }

    fn run_palette_command(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // a tab row opens the tab its label names and reloads it like a
        // click on the tab strip: a hidden tab is stale by definition
        if let Some(tab) = palette_action_tab(action) {
            self.store.update(cx, |s, cx| s.select_detail_tab(tab, cx));
            if tab != crate::store::WorkspaceTab::Changes {
                self.repos_page
                    .update(cx, |page, cx| page.close_stash_sheet(cx));
            }
            return;
        }
        match action {
            PaletteAction::FocusRepoSearch => {
                self.global_search.update(cx, |state, cx| {
                    state.focus(window, cx);
                    state.select_all(window, cx);
                });
            }
            PaletteAction::RefreshPanel => {
                self.store.update(cx, |s, cx| s.refresh_panel(cx));
            }
            PaletteAction::ToggleRepoList => {
                self.repos_page
                    .update(cx, |page, cx| page.toggle_list(window, cx));
            }
            PaletteAction::OpenNotes => self.launch_notes(None, cx),
            PaletteAction::NewRepoTab => {
                self.open_selected_in_tab(cx);
            }
            PaletteAction::CloseTab => {
                let active = self.store.read(cx).active_repo_tab.clone();
                if let Some(folder) = active {
                    self.store.update(cx, |s, cx| s.close_repo_tab(&folder, cx));
                }
            }
            PaletteAction::NextTab => {
                self.store.update(cx, |s, cx| s.cycle_repo_tab(1, cx));
            }
            PaletteAction::PreviousTab => {
                self.store.update(cx, |s, cx| s.cycle_repo_tab(-1, cx));
            }
            PaletteAction::GitFetch => {
                self.store
                    .update(cx, |s, cx| s.run_git(crate::net::GitAction::Fetch, cx));
            }
            PaletteAction::GitPull => {
                self.store
                    .update(cx, |s, cx| s.run_git(crate::net::GitAction::Pull, cx));
            }
            PaletteAction::GitPush => {
                self.store
                    .update(cx, |s, cx| s.run_git(crate::net::GitAction::Push, cx));
            }
            PaletteAction::GitSync => {
                self.store
                    .update(cx, |s, cx| s.run_git(crate::net::GitAction::Sync, cx));
            }
            PaletteAction::GitStash => {
                // opening the sheet is read-only: it stays available while a
                // git job is running and does not push anything by itself
                self.repos_page
                    .update(cx, |page, cx| page.open_stash_sheet(window, cx));
            }
            PaletteAction::OpenMergeEditor => {
                self.store.update(cx, |s, cx| s.open_merge_editor(cx));
            }
            PaletteAction::CompleteMerge => {
                if let Some(folder) = self.store.read(cx).merge_target() {
                    self.store.update(cx, |s, cx| s.continue_merge(folder, cx));
                }
            }
            PaletteAction::ToggleFavorite => {
                let folder = self.store.read(cx).selected_repo.clone();
                if let Some(folder) = folder {
                    self.store
                        .update(cx, |s, cx| s.toggle_favorite(&folder, cx));
                }
            }
            PaletteAction::ToggleArchived => {
                let folder = self.store.read(cx).selected_repo.clone();
                if let Some(folder) = folder {
                    self.store
                        .update(cx, |s, cx| s.toggle_repo_archived(&folder, cx));
                }
            }
            PaletteAction::ShowArchived => {
                self.store.update(cx, |s, cx| s.toggle_show_archived(cx));
            }
            PaletteAction::NeedsAttention => {
                let on = !self.store.read(cx).attention_only;
                self.store.update(cx, |s, cx| s.set_attention_only(on, cx));
            }
            PaletteAction::ClearFilters => {
                self.store.update(cx, |s, cx| s.clear_filters(cx));
            }
            PaletteAction::ShowOverview
            | PaletteAction::ShowChanges
            | PaletteAction::ShowHistory
            | PaletteAction::ShowWorktrees
            | PaletteAction::ShowPullRequests
            | PaletteAction::ShowIssues
            | PaletteAction::ShowPipelines => {}
        }
    }

    /// The global-search results popup under the titlebar field.
    fn render_search_popup(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let term = self.global_search.read(cx).value().to_string();
        if term.trim().is_empty() {
            return None;
        }
        // the popup hangs from the centered search field's left edge
        let left = ((window.viewport_size().width.as_f32() - SEARCH_W) / 2.).max(0.);
        let (hits, pending, code_hits, code_searching) = {
            let store = self.store.read(cx);
            (
                store.global_search.clone(),
                store.global_search_pending,
                store.code_search_hits.clone(),
                store.code_searching,
            )
        };
        if hits.is_empty() && code_hits.is_empty() {
            // an empty popup has no row to open, so the cursor goes with it
            self.search_openable.clear();
            self.search_cursor = 0;
            // the popup shows a footer while focused; a hint beats a stale
            // "No matches" during the debounced background search — either
            // half of it (repo/note or the ripgrep sweep)
            return Some(
                div()
                    .id("search-popup")
                    .debug_selector(|| "search-popup".into())
                    .absolute()
                    .top(px(theme::titlebar_h()))
                    .left(px(left))
                    .w(px(SEARCH_W))
                    .occlude()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::popup())
                    .shadow_lg()
                    .p_2()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text_faint())
                    .child(if pending || code_searching {
                        "Searching…"
                    } else {
                        "No matches"
                    })
                    .into_any_element(),
            );
        }
        // One flat row budget shared by every kind, in the design's group
        // order: repositories, then notes, then the code sweep. Each group
        // names itself, so a row no longer carries its kind.
        const POPUP_ROWS: usize = 12;
        let query = self.global_search.read(cx).value().trim().to_string();
        let mut rows = div().flex().flex_col().gap_0p5();
        let mut shown = 0usize;
        // The rows this frame draws, in draw order: the keyboard's cursor
        // indexes this list, so the highlight and `Enter` can never disagree
        // about which row is current.
        let mut openable: Vec<SearchRow> = Vec::new();
        // the cursor starts where the previous frame's list put it: a term
        // that narrowed the rows pulls it back into range
        let cursor = self
            .search_cursor
            .min(self.search_openable.len().saturating_sub(1));

        let repos: Vec<&crate::store::GlobalSearchHit> = hits
            .iter()
            .filter(|hit| matches!(hit, crate::store::GlobalSearchHit::Repo { .. }))
            .collect();
        if !repos.is_empty() {
            rows = rows.child(search_group("Repositories"));
            for (index, hit) in repos.into_iter().enumerate() {
                if shown >= POPUP_ROWS {
                    break;
                }
                shown += 1;
                let crate::store::GlobalSearchHit::Repo { name, folder } = hit else {
                    continue;
                };
                let hit_for_click = hit.clone();
                let row_ix = openable.len();
                openable.push(SearchRow::Hit(hit.clone()));
                rows = rows.child(
                    search_row_shell(row_ix, row_ix == cursor).child(
                        search_hit_row(
                            index,
                            "search-hit",
                            "icons/icon-folder.svg",
                            marked_text(name, &query, theme::text_dim(), false),
                            marked_text(folder, &query, theme::text_faint(), true),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.activate_search_hit(&hit_for_click, window, cx);
                            },
                        )),
                    ),
                );
            }
        }

        let notes: Vec<&crate::store::GlobalSearchHit> = hits
            .iter()
            .filter(|hit| matches!(hit, crate::store::GlobalSearchHit::Note { .. }))
            .collect();
        if !notes.is_empty() {
            rows = rows.child(search_group("Notes"));
            for (index, hit) in notes.into_iter().enumerate() {
                if shown >= POPUP_ROWS {
                    break;
                }
                shown += 1;
                let crate::store::GlobalSearchHit::Note { title, excerpt, .. } = hit else {
                    continue;
                };
                let hit_for_click = hit.clone();
                let row_ix = openable.len();
                openable.push(SearchRow::Hit(hit.clone()));
                rows = rows.child(
                    search_row_shell(row_ix, row_ix == cursor).child(
                        search_hit_row(
                            index,
                            "search-note",
                            "icons/icon-note.svg",
                            marked_text(title, &query, theme::text_dim(), false),
                            marked_text(excerpt, &query, theme::text_faint(), false),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.activate_search_hit(&hit_for_click, window, cx);
                            },
                        )),
                    ),
                );
            }
        }

        if !code_hits.is_empty() && shown < POPUP_ROWS {
            rows = rows.child(search_group("Code"));
        }
        for (index, hit) in code_hits.iter().enumerate() {
            if shown >= POPUP_ROWS {
                break;
            }
            shown += 1;
            let hit_for_click = hit.clone();
            let row_ix = openable.len();
            openable.push(SearchRow::Code(hit.clone()));
            let file_name = hit
                .abs_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| hit.rel_path.clone());
            let dir = std::path::Path::new(&hit.rel_path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            // the excerpt splits around the match so the hit itself rides the
            // accent; the offsets are byte offsets into the excerpt
            let safe_end = hit.match_end.min(hit.excerpt.len());
            let safe_start = hit.match_start.min(safe_end);
            let (before, matched, after) = (
                hit.excerpt[..safe_start].to_string(),
                hit.excerpt[safe_start..safe_end].to_string(),
                hit.excerpt[safe_end..].to_string(),
            );
            rows = rows.child(
                search_row_shell(row_ix, row_ix == cursor).child(
                    div()
                        .id(("search-code-hit", index as u64))
                        .debug_selector(move || format!("search-code-hit-{index}"))
                        .a11y_button(format!("{}:{} — {}", file_name, hit.line, hit.rel_path))
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .overflow_hidden()
                        .hover(|s| s.bg(theme::hover_bg()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.activate_code_hit(hit_for_click.clone(), window, cx);
                        }))
                        .child(icon(
                            "icons/icon-code.svg",
                            px(theme::icon_small()),
                            theme::text_muted(),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(
                                            div()
                                                .text_size(px(theme::font_body()))
                                                .text_color(theme::text_dim())
                                                .child(file_name),
                                        )
                                        .when(!dir.is_empty(), |title| {
                                            title.child(
                                                div()
                                                    .text_size(px(theme::font_control()))
                                                    .text_color(theme::text_faint())
                                                    .child(dir),
                                            )
                                        }),
                                )
                                // inline styling = one row of separately styled
                                // text segments; nowrap keeps the three pieces on
                                // the excerpt's single line
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(theme::font_control()))
                                        .child(div().text_color(theme::text_faint()).child(before))
                                        .child(
                                            div()
                                                .rounded(px(2.))
                                                .bg(theme::accent_soft())
                                                .text_color(theme::accent_ink())
                                                .child(matched),
                                        )
                                        .child(div().text_color(theme::text_faint()).child(after)),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .ml_auto()
                                .text_size(px(theme::font_control()))
                                .text_color(theme::text_faint())
                                .child(format!(":{}", hit.line)),
                        ),
                ),
            );
        }
        // the keyboard walks this frame's rows: a shorter list (a sweep that
        // settled, a term that narrowed) pulls the cursor back with it
        self.search_cursor = cursor.min(openable.len().saturating_sub(1));
        self.search_openable = openable;
        let mut popup = div()
            .id("search-popup")
            .debug_selector(|| "search-popup".into())
            .absolute()
            .top(px(theme::titlebar_h()))
            .left(px(left))
            .w(px(SEARCH_W))
            .occlude()
            .rounded_lg()
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::popup())
            .shadow_lg()
            .p_1()
            .child(rows);
        if code_searching {
            // the sweep trails the repo/note half; one quiet line, no spinner
            popup = popup.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(theme::font_control()))
                    .text_color(theme::text_faint())
                    .child("searching code…"),
            );
        }
        // The rows answer the keyboard now, so the popup says so: a hint line
        // is cheaper than a user discovering it by pressing Enter.
        popup = popup.child(
            div()
                .debug_selector(|| "search-popup-keys".into())
                .mt_1()
                .pt_1()
                .px_2()
                .border_t_1()
                .border_color(theme::hairline())
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_faint())
                .child("↑↓ move")
                .child("↵ open")
                .child("Ctrl ↵ open in tab"),
        );
        Some(popup.into_any_element())
    }

    fn activate_search_hit(
        &mut self,
        hit: &crate::store::GlobalSearchHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_search_hit_in(hit, false, window, cx);
    }

    /// The row under the keyboard cursor, or `None` while the popup is closed.
    /// The cursor addresses the frame's own row list, so it always names a row
    /// that is actually on screen.
    fn selected_search_row(&self) -> Option<SearchRow> {
        self.search_openable.get(self.search_cursor).cloned()
    }

    /// Opens the row the keyboard cursor sits on. `new_tab` is the
    /// `Ctrl`+`Enter` variant: a repository hit opens as its own tab instead of
    /// a preview, the explorer's double click; every other kind has one place
    /// to open and ignores it.
    fn open_selected_search_row(
        &mut self,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.selected_search_row() else {
            return;
        };
        match row {
            SearchRow::Hit(hit) => self.activate_search_hit_in(&hit, new_tab, window, cx),
            SearchRow::Code(hit) => self.activate_code_hit(hit, window, cx),
        }
    }

    /// The popup's row keys. The cursor steps through the drawn rows and
    /// stops at the ends instead of wrapping, like every other list here.
    fn move_search_cursor(
        &mut self,
        key: warpui_kit_core::list_nav::ListKey,
        cx: &mut Context<Self>,
    ) {
        let len = self.search_openable.len();
        if len == 0 {
            return;
        }
        let Some(next) = warpui_kit_core::list_nav::step(
            Some(self.search_cursor),
            len,
            key,
            warpui_kit_core::list_nav::DEFAULT_PAGE,
        ) else {
            return;
        };
        self.search_cursor = next;
        cx.notify();
    }

    /// Whether the search field owns the keyboard and its popup has rows: the
    /// one state where `↑`/`↓`/`Enter` belong to the results instead of the
    /// app.
    fn search_popup_has_the_keys(&self, window: &Window, cx: &App) -> bool {
        !self.search_openable.is_empty()
            && self
                .global_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    fn activate_search_hit_in(
        &mut self,
        hit: &crate::store::GlobalSearchHit,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match hit {
            crate::store::GlobalSearchHit::Repo { folder, .. } => {
                self.section = Section::Repos;
                if new_tab {
                    self.store.update(cx, |s, cx| s.open_repo_tab(folder, cx));
                } else {
                    self.store.update(cx, |s, cx| s.pick_repo(folder, cx));
                }
            }
            crate::store::GlobalSearchHit::Note { path, .. } => {
                self.launch_notes(Some(path.clone()), cx);
            }
        }
        self.global_search
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.store.update(cx, |s, cx| s.run_global_search("", cx));
        self.search_openable.clear();
        self.search_cursor = 0;
        cx.notify();
    }

    /// A code hit opens the file at its line in VS Code (the configured
    /// profile; fallback: the system default editor), then the popup clears
    /// like every other activation. The launch is fire-and-forget — spawn
    /// only, so a slow editor never holds the click.
    fn activate_code_hit(
        &mut self,
        hit: warp_station_core::code_search::CodeHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plan = self.store.read(cx).settings_with(|settings| {
            warp_station_core::terminal::plan_code_open(
                &hit.abs_path.to_string_lossy(),
                hit.line,
                &settings.repos.vscode_executable,
                &settings.repos.vscode_profile,
            )
        });
        if let Err(err) = warp_station_core::terminal::open_code_plan(&plan) {
            self.store
                .update(cx, |s, _| s.notify_error(format!("open failed: {err}")));
        }
        self.global_search
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.store.update(cx, |s, cx| s.run_global_search("", cx));
        self.search_openable.clear();
        self.search_cursor = 0;
        cx.notify();
    }

    /// Launches the external warp-notes app on the shared store: the notes
    /// toggle, the summary's "Open in Notes" and the global-search note hits
    /// (with one) all land here. They ask for the whole store, so the titlebar
    /// always opens the notes root whatever repo is selected; only the repo
    /// launchers pin a folder. Fire-and-forget — the window outlives Station.
    fn launch_notes(&mut self, note: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        let (enabled, notes_store_path) = self.store.read(cx).settings_with(|settings| {
            (
                settings.warp_notes.enable_warp_notes,
                settings.general.notes_store_path.clone(),
            )
        });
        if !enabled {
            return;
        }
        let store_root = warp_station_core::notes::resolve_store_root(&notes_store_path);
        if let Err(err) = warp_station_core::warp_notes::launch(
            &store_root,
            warp_station_core::warp_notes::NotesScope::WholeStore,
            note.as_deref(),
        ) {
            self.store.update(cx, |s, _| s.notify_error(err));
        }
        cx.notify();
    }
}

/// A group heading inside the search results.
fn search_group(title: &'static str) -> gpui::AnyElement {
    div()
        .px_2()
        .pt_2()
        .pb_1()
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_dim())
        .child(title)
        .into_any_element()
}

/// One search hit's shell: the kind's glyph over a title and a detail line.
/// The wrapper the keyboard cursor highlights. It carries the row's selector
/// too, so a press-through target and the keyboard's target stay one element
/// whatever the row's own internals are.
fn search_row_shell(row_ix: usize, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("search-row", row_ix as u64))
        // the cursor's own selector rides the highlighted row, so a probe can
        // read where the keyboard is without a pixel comparison
        .debug_selector(move || {
            if active {
                format!("search-cursor-{row_ix}")
            } else {
                format!("search-row-{row_ix}")
            }
        })
        .relative()
        .rounded_md()
        .when(active, |d| d.bg(theme::raised()))
}

fn search_hit_row(
    index: usize,
    id: &'static str,
    icon_path: &'static str,
    title: gpui::AnyElement,
    detail: gpui::AnyElement,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id((id, index as u64))
        .debug_selector(move || format!("{id}-{index}"))
        .cursor_pointer()
        .rounded_md()
        .px_2()
        .py_1()
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .overflow_hidden()
        .hover(|s| s.bg(theme::hover_bg()))
        .child(icon(
            icon_path,
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(title)
                .child(detail),
        )
}

/// `text` with the query's match on the accent-soft fill the design gives a
/// search hit. Case folding can change byte lengths, so a length mismatch
/// (or a non-boundary) leaves the text whole rather than slicing mid-glyph.
fn marked_text(text: &str, query: &str, ink: gpui::Rgba, mono: bool) -> gpui::AnyElement {
    let size = if mono {
        px(theme::font_mono_meta())
    } else {
        px(theme::font_body())
    };
    let family = if mono {
        theme::code_font()
    } else {
        theme::ui_font()
    };
    let folded = text.to_lowercase();
    let needle = query.trim().to_lowercase();
    let hit = (!needle.is_empty() && folded.len() == text.len())
        .then(|| folded.find(&needle))
        .flatten()
        .filter(|at| {
            let end = at + needle.len();
            end <= text.len() && text.is_char_boundary(*at) && text.is_char_boundary(end)
        });
    let mut row = div()
        .flex()
        .flex_row()
        .overflow_hidden()
        .whitespace_nowrap()
        .font_family(family)
        .text_size(size);
    match hit {
        Some(at) => {
            row = row
                .child(div().text_color(ink).child(text[..at].to_string()))
                .child(
                    div()
                        .rounded(px(2.))
                        .bg(theme::accent_soft())
                        .text_color(theme::accent_ink())
                        .child(text[at..at + needle.len()].to_string()),
                )
                .child(
                    div()
                        .text_color(ink)
                        .child(text[at + needle.len()..].to_string()),
                );
        }
        None => {
            row = row.child(div().text_color(ink).child(text.to_string()));
        }
    }
    row.into_any_element()
}

impl MainWindow {
    fn render_titlebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        // the platform's flag is not enough on Wayland — see the kit helper
        let maximized = shell::is_window_maximized(window, cx);
        // a floating Wayland surface has no maximize state, so the control is
        // not drawn where it could not act — see the kit helper
        let zoom_available = shell::zoom_control_in_render(window, &mut self.zoom_retry);
        let (show_tooltips, warp_agent_enabled, warp_notes_enabled) =
            self.store.read(cx).settings_with(|settings| {
                (
                    settings.general.show_tooltips,
                    settings.warp_agent.enable_warp_agent,
                    settings.warp_notes.enable_warp_notes,
                )
            });
        // the toggle's glyph and verb follow the pane: an open list offers
        // "hide" (chevron left), a hidden one "show" (chevron right)
        let list_open = self.repos_page.read(cx).list_visible(window, cx);
        // the wand's Cancel rides the title bar: a run keeps going when the
        // repo it was kicked for leaves the screen, so its stop control must
        // be reachable from every repo and every section
        let queue_open = self.wand_queue_open;
        let (activity, wand_live, queued) = {
            let store = self.store.read(cx);
            (
                store.activity(),
                store.wand_busy.is_some(),
                store.wand_queue.len(),
            )
        };

        let right = div()
            .debug_selector(|| "titlebar-right".into())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .when_some(activity, |row, label| {
                row.child(
                    div()
                        .id("activity-chip")
                        .debug_selector(|| "activity-chip".into())
                        .a11y_button(format!("{label} — show every running job"))
                        .cursor_pointer()
                        .min_w_0()
                        .h(px(28.))
                        .px_2p5()
                        .rounded_full()
                        .bg(theme::panel())
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .text_size(px(theme::font_meta()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::BEHIND)
                        .whitespace_nowrap()
                        .hover(|s| s.bg(theme::raised()))
                        .tooltip(crate::ui::tooltip_text("Show every running job"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.running_open = !this.running_open;
                            this.wand_queue_open = false;
                            cx.notify();
                        }))
                        .child(status_spinner(
                            "activity-spinner",
                            "icons/icon-spinner.svg",
                            px(theme::icon_tiny()),
                            theme::BEHIND,
                        ))
                        .child(label)
                        .when(queued > 0, |chip| {
                            chip.child(
                                div()
                                    .id("wand-queue-toggle")
                                    .debug_selector(|| "wand-queue-toggle".into())
                                    .a11y_button("Show the generation queue")
                                    .cursor_pointer()
                                    .occlude()
                                    .flex_shrink_0()
                                    .ml_1p5()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .text_color(if queue_open {
                                        theme::text()
                                    } else {
                                        theme::text_dim()
                                    })
                                    .hover(|s| s.bg(theme::hover_bg()).text_color(theme::text()))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.wand_queue_open = !this.wand_queue_open;
                                        this.running_open = false;
                                        cx.notify();
                                        cx.stop_propagation();
                                    }))
                                    .child(format!("{queued} queued")),
                            )
                        })
                        .when(wand_live, |chip| {
                            chip.child(
                                div()
                                    .id("activity-cancel")
                                    .debug_selector(|| "activity-cancel".into())
                                    .a11y_button("Stop generation and clear the queue")
                                    .cursor_pointer()
                                    .occlude()
                                    .flex_shrink_0()
                                    .ml_1p5()
                                    .pl_2()
                                    .border_l_1()
                                    .border_color(theme::hairline())
                                    .text_color(theme::text_dim())
                                    .hover(|s| s.text_color(theme::text()).bg(theme::hover_bg()))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.store.update(cx, |s, cx| s.cancel_all_wands(cx));
                                        cx.stop_propagation();
                                    }))
                                    .child("Cancel"),
                            )
                        }),
                )
            })
            .when(self.section == Section::Repos, |row| {
                // The toggle is an icon, so the rule after it has one on its
                // left. It lives inside this branch so a section without a
                // toggle leaves no rule hanging after the flexible spacer.
                row.child(shell::window_button(
                    "list-toggle",
                    if list_open { "Hide list" } else { "Show list" },
                    show_tooltips,
                    icon(
                        if list_open {
                            "icons/icon-panel-left-on.svg"
                        } else {
                            "icons/icon-panel-left-off.svg"
                        },
                        px(theme::icon_medium()),
                        theme::text_muted(),
                    )
                    .into_any_element(),
                    cx.listener(|this, _, window, cx| {
                        this.repos_page
                            .update(cx, |page, cx| page.toggle_list(window, cx));
                    }),
                ))
                .child(shell::bar_separator())
            })
            // The keyboard-shortcuts control is not on the bar: `?` and
            // `Ctrl+/` open the sheet, and the right side is for what the
            // window does — the same rule every suite bar follows.
            .child(
                shell::window_cluster()
                    .when(shell::minimize_control_visible(), |row| {
                        row.child(shell::window_button(
                            "minimize-window",
                            "Minimize",
                            show_tooltips,
                            icon(
                                "icons/icon-window-minimize.svg",
                                px(theme::icon_medium()),
                                theme::text_muted(),
                            )
                            .into_any_element(),
                            |_, window, _| window.minimize_window(),
                        ))
                    })
                    .when(zoom_available, |bar| {
                        bar.child(shell::window_control(
                            "zoom",
                            shell::zoom_label(maximized),
                            theme::hover_bg().into(),
                            show_tooltips,
                            shell::zoom_glyph(maximized, theme::text_muted()),
                            cx.listener(|_, _, window, cx| {
                                window.zoom_window();
                                // the compositor toggles asynchronously —
                                // nudge a re-render so the maximize/restore
                                // glyph keeps up
                                cx.notify();
                            }),
                        ))
                    })
                    .child(shell::window_close_button(
                        "close-window",
                        show_tooltips,
                        icon(
                            "icons/icon-window-close.svg",
                            px(theme::icon_medium()),
                            theme::text_muted(),
                        )
                        .into_any_element(),
                        |_, window, _| window.remove_window(),
                    )),
            );
        // The kit's bar carries the height, the chrome fill and the hairline;
        // the app keeps its own background token so Station's palette still
        // applies. The bar has no horizontal padding — the left inset is on
        // `title_bar_left` below, which is what lets the window cluster run
        // flush to the right edge without moving the centred search field.
        shell::title_bar()
            .bg(theme::topbar_bg())
            .debug_selector(|| "titlebar-drag".into())
            // the whole bar drags, not just the strips beside the search:
            // Windows turns this hitbox into HTCAPTION, and the buttons and
            // search field above it occlude/stop the press so they stay
            // clickable. Linux/macOS start the move on the first motion so a
            // plain click (and the headless probes) never enters a drag.
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    gpui_kit::base::GlobalState::suppress_text_selection(cx);
                    this.titlebar_should_move = true;
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.titlebar_should_move = false;
                }),
            )
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, _| {
                    if this.titlebar_should_move {
                        this.titlebar_should_move = false;
                        // a missed mouse-up (the OS move loop swallowed it)
                        // must not turn a later hover into a drag
                        if event.pressed_button == Some(MouseButton::Left) {
                            window.start_window_move();
                        }
                    }
                }),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, _| {
                this.titlebar_should_move = false;
            }))
            // the left column: the app's own mark and name, then the family's
            // links. It is ONE flexible column so the search field between it
            // and the right cluster lands on the window's centre — the links
            // used to be a fixed-width sibling outside it, which pushed the
            // field ~46px right of centre. It also carries the bar's left
            // inset, so the right side can run flush to the window edge.
            .child(
                shell::title_bar_left()
                    .debug_selector(|| "titlebar-left".into())
                    .child(
                        div()
                            .debug_selector(|| "titlebar-brand".into())
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(about::glyph(
                                about::AppId::Station,
                                px(theme::icon_large()),
                                theme::accent_ink(),
                            ))
                            // Below the wide threshold the family row and the
                            // centred search need the width more than the
                            // wordmark; the bare mark keeps the bar's identity.
                            .when(window.bounds().size.width.as_f32() >= 1080., |row| {
                                row.child(shell::wordmark(about::AppId::Station))
                            }),
                    )
                    .child(shell::bar_separator())
                    // the family: the shared titlebar row, with Station's own
                    // gates and launch paths for Agent and Notes.
                    .child({
                        let this = cx.entity();
                        let store = self.store.clone();
                        shell::family_links_with(
                            about::AppId::Station,
                            show_tooltips,
                            move |id| match id {
                                about::AppId::Agent => warp_agent_enabled,
                                about::AppId::Notes => warp_notes_enabled,
                                _ => true,
                            },
                            move |id, _, _, cx| match id {
                                about::AppId::Agent => {
                                    store.update(cx, |s, cx| s.open_warp_agent_window(cx));
                                }
                                about::AppId::Notes => {
                                    this.update(cx, |this, cx| this.launch_notes(None, cx));
                                }
                                _ => {
                                    let binary = about::app(id).binary;
                                    if let Err(error) = warpui_kit_platform::sibling::open(binary) {
                                        tracing::warn!("could not launch {binary}: {error}");
                                    }
                                }
                            },
                        )
                    }),
            )
            .child(
                div()
                    // the input is a control island inside the drag region:
                    // occlude it for the Windows hit test and keep its press
                    // from starting a window move on Linux
                    .occlude()
                    .w(px(SEARCH_W))
                    .min_w(px(160.))
                    .flex_shrink_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // The results' keys. A single-line input binds `↑`/`↓`
                    // and `Enter` to its own caret actions unconditionally, and
                    // those handlers run before any key listener above it, so
                    // the capture phase is the one place that sees the key
                    // first — the same seam warp-notes' palette uses for Home
                    // and End. A closed popup has no rows and leaves every key
                    // to the field.
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveUp, window, cx| {
                            if !this.search_popup_has_the_keys(window, cx) {
                                return;
                            }
                            this.move_search_cursor(warpui_kit_core::list_nav::ListKey::Up, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveDown, window, cx| {
                            if !this.search_popup_has_the_keys(window, cx) {
                                return;
                            }
                            this.move_search_cursor(warpui_kit_core::list_nav::ListKey::Down, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MovePageUp, window, cx| {
                            if !this.search_popup_has_the_keys(window, cx) {
                                return;
                            }
                            this.move_search_cursor(warpui_kit_core::list_nav::ListKey::PageUp, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MovePageDown, window, cx| {
                            if !this.search_popup_has_the_keys(window, cx) {
                                return;
                            }
                            this.move_search_cursor(
                                warpui_kit_core::list_nav::ListKey::PageDown,
                                cx,
                            );
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveHome, window, cx| {
                            if !this.search_popup_has_the_keys(window, cx) {
                                return;
                            }
                            this.move_search_cursor(warpui_kit_core::list_nav::ListKey::Home, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::component::input::MoveEnd, window, cx| {
                            if !this.search_popup_has_the_keys(window, cx) {
                                return;
                            }
                            this.move_search_cursor(warpui_kit_core::list_nav::ListKey::End, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, action: &gpui_kit::component::input::Enter, window, cx| {
                            if !this.search_popup_has_the_keys(window, cx) {
                                return;
                            }
                            // Ctrl+Enter is the "open in a second place" chord
                            // every list here answers; for a repository row it
                            // opens a tab of its own. The input's own binding
                            // spells it `secondary`, so read that instead of
                            // the live modifier state.
                            let new_tab = action.secondary;
                            this.open_selected_search_row(new_tab, window, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .child(
                        warpui_kit_core::field::boxed(
                            "global-search-field",
                            &self.global_search.read(cx).focus_handle(cx),
                            window,
                            warpui_kit_core::field::title_height(),
                        )
                        .child(icon(
                            "icons/icon-search.svg",
                            px(theme::icon_small()),
                            theme::text_muted(),
                        ))
                        .child(warpui_kit_core::field::input(&self.global_search).cleanable(true))
                        .child(warpui_kit_core::field::kbd("Ctrl K")),
                    ),
            )
            .child(right)
            .into_any_element()
    }

    /// One section of the rail.
    fn rail_item(
        &self,
        section: Section,
        id: &'static str,
        icon_path: &str,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        shell::rail_item(id, icon_path, label, self.section == section)
            // a rail label is one line: "Pomodoro" must not wrap under its
            // icon in the 60px inner width (the overflow lands in the rail's
            // own padding, not on the border)
            .whitespace_nowrap()
            .debug_selector(move || id.into())
            .on_click(cx.listener(move |this, _, _, cx| {
                if section == Section::Pomodoro {
                    // The first-party Pomodoro entry opens the generic native
                    // screen page; the Store loads the library for the active
                    // plugin, and an inactive/missing plugin falls back.
                    this.open_plugin(crate::store::plugins::POMODORO_PLUGIN_ID, cx);
                    return;
                }
                // re-entering About refreshes the installed members once the
                // probe can see a sibling that was installed meanwhile; a
                // press while already on About must not start another probe
                if section == Section::About && this.section != Section::About {
                    this.refresh_about(cx);
                }
                // Opening Settings re-reads the package registry at once, so
                // Installer install/uninstall shows up before the next beat.
                if section == Section::Settings && this.section != Section::Settings {
                    this.store.update(cx, |store, cx| store.check_plugins(cx));
                }
                this.section = section;
                cx.notify();
            }))
    }

    /// Select one plugin's embedded page. The page is built the first time the
    /// plugin is picked. A process plugin keeps its reusable session and starts
    /// its process on the visible page's first `ui`; a native library plugin
    /// gets the generic native screen page and asks the Store for a fresh `ui`.
    fn open_plugin(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        let installed = self.store.read(cx).installed_plugin(plugin_id).cloned();
        let Some(plugin) = installed.filter(|plugin| plugin.is_active()) else {
            self.section = Section::Repos;
            cx.notify();
            return;
        };
        let runtime = plugin.package.runtime;
        let is_pomodoro = plugin_id == crate::store::plugins::POMODORO_PLUGIN_ID;
        self.section = if is_pomodoro {
            Section::Pomodoro
        } else {
            Section::Plugin
        };
        let same_plugin = self.active_plugin.as_deref() == Some(plugin_id);
        let page_matches = match runtime {
            PluginRuntimeKind::NativeLibrary => self
                .native_page
                .as_ref()
                .is_some_and(|page| page.read(cx).plugin_id() == plugin_id),
            _ => self
                .plugin_page
                .as_ref()
                .is_some_and(|page| page.read(cx).plugin_id() == plugin_id),
        };
        if !same_plugin || !page_matches {
            if let Some(page) = &self.plugin_page {
                page.update(cx, |page, cx| page.set_section_active(false, cx));
            }
            if let Some(page) = &self.native_page {
                page.update(cx, |page, cx| page.set_section_active(false, cx));
            }
            self.plugin_page = None;
            self.native_page = None;
            self.active_plugin = Some(plugin_id.to_string());
            let store = self.store.clone();
            let id = plugin_id.to_string();
            let active = self.window_active;
            let visible = self.window_visible;
            if runtime == PluginRuntimeKind::NativeLibrary {
                let page = cx.new(|cx| NativePluginPage::new(store, id, cx));
                page.update(cx, |page, cx| page.set_window_state(active, visible, cx));
                self.native_page = Some(page);
            } else {
                let page = cx.new(|cx| PluginPage::new(store, id, cx));
                page.update(cx, |page, cx| page.set_window_state(active, visible, cx));
                self.plugin_page = Some(page);
            }
        }
        if runtime == PluginRuntimeKind::NativeLibrary {
            self.store.update(cx, |store, _| {
                let _ = store.request_native_plugin_ui(plugin_id);
            });
        }
        cx.notify();
    }

    /// One active third-party plugin in the rail: the standard plugin icon, a
    /// single-line manifest name, and the selected state only while its page
    /// is the visible section.
    fn plugin_rail_item(
        &self,
        plugin: &plugins::InstalledPlugin,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let plugin_id = plugin.id().to_string();
        let label = plugin.name().to_string();
        let selector = format!("rail-plugin-{plugin_id}");
        let selected = self.section == Section::Plugin
            && self.active_plugin.as_deref() == Some(plugin_id.as_str());
        let item_id = SharedString::from(selector.clone());
        let click_id = plugin_id.clone();
        shell::rail_item(item_id, plugins::PLUGIN_ICON, label, selected)
            .whitespace_nowrap()
            .debug_selector(move || selector.clone())
            .on_click(cx.listener(move |this, _, _, cx| this.open_plugin(&click_id, cx)))
            .test_support()
            .into_any_element()
    }

    fn render_rail(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let attention = self
            .store
            .read(cx)
            .repos
            .iter()
            .filter(|repo| !repo.is_archived() && crate::store::projection::needs_attention(repo))
            .count();
        // The Pomodoro rail item follows the installed first-party native
        // plugin's activation; a missing package or a saved off hides the
        // section without touching anything else.
        let pomodoro_enabled = self.store.read(cx).pomodoro_active();
        let active_plugins = plugins::rail_plugins(self.store.read(cx));
        let mut rail = shell::rail()
            .debug_selector(|| "app-rail".into())
            .child(
                self.rail_item(
                    Section::Repos,
                    "rail-repos",
                    "icons/icon-folder.svg",
                    "Repos",
                    cx,
                )
                .relative()
                .when(attention > 0, |item| {
                    item.child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .right(px(10.))
                            .min_w(px(16.))
                            .h(px(16.))
                            .px_1()
                            .rounded(px(8.))
                            .bg(theme::accent())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(theme::font_micro()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::on_accent())
                            .child(format!("{attention}")),
                    )
                }),
            )
            .child(self.rail_item(
                Section::Summary,
                "rail-summary",
                "icons/icon-agent-sparkle.svg",
                "Summary",
                cx,
            ));
        if pomodoro_enabled {
            rail = rail.child(self.rail_item(
                Section::Pomodoro,
                "rail-pomodoro",
                "icons/icon-timer.svg",
                "Pomodoro",
                cx,
            ));
        }
        for plugin in &active_plugins {
            rail = rail.child(self.plugin_rail_item(plugin, cx));
        }
        rail.child(self.rail_item(
            Section::Tools,
            "rail-tools",
            "icons/icon-tools.svg",
            "Tools",
            cx,
        ))
        .child(div().flex_1())
        .child(self.rail_item(
            Section::About,
            "rail-about",
            "icons/icon-about.svg",
            "About",
            cx,
        ))
        .child(self.rail_item(
            Section::Settings,
            "rail-settings",
            "icons/icon-cog.svg",
            "Settings",
            cx,
        ))
        .into_any_element()
    }

    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        // An inactive first-party Pomodoro (disabled, package missing or
        // blocked) falls back to Repos; the page parks its poll whenever it
        // leaves screen.
        if self.section == Section::Pomodoro && !self.store.read(cx).pomodoro_active() {
            self.section = Section::Repos;
            self.active_plugin = None;
            if let Some(page) = self.native_page.take() {
                page.update(cx, |page, cx| page.set_section_active(false, cx));
            }
        }
        // A selected native section whose page is gone falls back rather than
        // drawing an empty frame.
        if self.section == Section::Pomodoro
            && !self.native_page.as_ref().is_some_and(|page| {
                page.read(cx).plugin_id() == crate::store::plugins::POMODORO_PLUGIN_ID
            })
        {
            self.section = Section::Repos;
        }
        // A plugin that was disabled, removed or lost a required package takes
        // its rail entry away and drops the selected page back to Repos.
        if self.section == Section::Plugin {
            let selected_active = match self.active_plugin.as_deref() {
                Some(id) => self
                    .store
                    .read(cx)
                    .installed_plugin(id)
                    .is_some_and(|plugin| plugin.is_active()),
                None => false,
            };
            if !selected_active {
                self.section = Section::Repos;
                self.active_plugin = None;
                if let Some(page) = self.plugin_page.take() {
                    page.update(cx, |page, cx| page.set_section_active(false, cx));
                }
                if let Some(page) = self.native_page.take() {
                    page.update(cx, |page, cx| page.set_section_active(false, cx));
                }
            }
        }
        let active_plugin = self.active_plugin.clone();
        let plugin_active = self.section == Section::Plugin;
        let pomodoro_active = self.section == Section::Pomodoro;
        if let Some(page) = &self.plugin_page {
            let selected =
                plugin_active && active_plugin.as_deref() == Some(page.read(cx).plugin_id());
            page.update(cx, |page, cx| page.set_section_active(selected, cx));
        }
        if let Some(page) = &self.native_page {
            let id = page.read(cx).plugin_id().to_string();
            let selected = (plugin_active && active_plugin.as_deref() == Some(id.as_str()))
                || (pomodoro_active && id == crate::store::plugins::POMODORO_PLUGIN_ID);
            page.update(cx, |page, cx| page.set_section_active(selected, cx));
        }

        let body = div().flex().flex_1().min_w_0().min_h_0();
        match self.section {
            Section::Repos => body.child(self.repos_page.clone()).into_any_element(),
            Section::Summary => body.child(self.summary_page.clone()).into_any_element(),
            Section::Pomodoro => {
                let page = self.native_page.as_ref().filter(|page| {
                    page.read(cx).plugin_id() == crate::store::plugins::POMODORO_PLUGIN_ID
                });
                match page {
                    Some(page) => body.child(page.clone()).into_any_element(),
                    None => body.child(self.repos_page.clone()).into_any_element(),
                }
            }
            Section::Plugin => {
                let active = self.active_plugin.as_deref();
                if let Some(page) = self
                    .plugin_page
                    .as_ref()
                    .filter(|page| active == Some(page.read(cx).plugin_id()))
                {
                    body.child(page.clone()).into_any_element()
                } else if let Some(page) = self
                    .native_page
                    .as_ref()
                    .filter(|page| active == Some(page.read(cx).plugin_id()))
                {
                    body.child(page.clone()).into_any_element()
                } else {
                    body.child(self.repos_page.clone()).into_any_element()
                }
            }
            Section::Tools => body.child(self.render_tools(window, cx)).into_any_element(),
            Section::About => body.child(self.render_about(cx)).into_any_element(),
            Section::Settings => body.child(self.settings_page.clone()).into_any_element(),
        }
    }

    /// The Tools section: the active `surface: "tools"` plugins in their list,
    /// the selected plugin's page beside it. Pages are built on first selection
    /// and cached per plugin; leaving Tools parks their polls while the Store's
    /// native actors keep running.
    fn render_tools(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut tool_plugins: Vec<plugins::InstalledPlugin> = self
            .store
            .read(cx)
            .active_plugins()
            .into_iter()
            .filter(|plugin| plugin.package.surface == PluginSurface::Tools)
            .cloned()
            .collect();
        tool_plugins.sort_by_key(|plugin| {
            (
                TOOL_PLUGIN_ORDER
                    .iter()
                    .position(|id| *id == plugin.id())
                    .unwrap_or(TOOL_PLUGIN_ORDER.len()),
                plugin.id().to_string(),
            )
        });
        self.tool_pages
            .retain(|id, _| tool_plugins.iter().any(|plugin| plugin.id() == id));
        let selected = self
            .tool_selected
            .clone()
            .filter(|id| tool_plugins.iter().any(|plugin| plugin.id() == id))
            .or_else(|| tool_plugins.first().map(|plugin| plugin.id().to_string()));
        self.tool_selected = selected.clone();

        let mut rows = div().flex().flex_col().pt_1();
        if tool_plugins.is_empty() {
            rows = rows.child(
                div()
                    .id("tools-empty")
                    .debug_selector(|| "tools-empty".into())
                    .role(gpui::Role::Status)
                    .aria_label("No tools enabled")
                    .test_support()
                    .px_4()
                    .py_2p5()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child("No tools enabled"),
            );
        }
        for plugin in &tool_plugins {
            let id = plugin.id().to_string();
            let selector = format!("tool-{id}");
            let label = plugin.name().to_string();
            let hint = plugin.description().to_string();
            let is_selected = selected.as_deref() == Some(id.as_str());
            let click_id = id.clone();
            rows = rows.child(
                shell::list_row(SharedString::from(selector.clone()), is_selected)
                    .debug_selector({
                        let selector = selector.clone();
                        move || selector.clone()
                    })
                    .a11y_tab(label.clone(), is_selected)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.tool_selected.as_deref() != Some(click_id.as_str()) {
                            this.tool_selected = Some(click_id.clone());
                            this.tool_ui_requested = None;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(theme::font_name()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(label),
                    )
                    .child(
                        div()
                            .mt_0p5()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_dim())
                            .child(hint),
                    ),
            );
        }
        let list = shell::list_pane(self.store.read(cx).list_width())
            .relative()
            .child(
                div()
                    .flex_shrink_0()
                    .px_4()
                    .pt_3p5()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme::hairline())
                    .text_size(px(theme::font_list_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(SharedString::from("Tools")),
            )
            .child(rows)
            .child(resize::handle(Pane::PageList));

        let detail: gpui::AnyElement = match selected {
            Some(id) => {
                let plugin = tool_plugins
                    .iter()
                    .find(|plugin| plugin.id() == id)
                    .cloned();
                let Some(plugin) = plugin else {
                    return div().into_any_element();
                };
                let window_active = self.window_active;
                let window_visible = self.window_visible;
                // Only the selected tool's page polls while Tools is on screen.
                for (page_id, page) in &mut self.tool_pages {
                    if page_id == &id {
                        continue;
                    }
                    match page {
                        ToolPageEntity::Native(page) => {
                            page.update(cx, |page, cx| page.set_section_active(false, cx));
                        }
                        ToolPageEntity::Process(page) => {
                            page.update(cx, |page, cx| page.set_section_active(false, cx));
                        }
                    }
                }
                if !self.tool_pages.contains_key(&id) {
                    let store = self.store.clone();
                    let page = if plugin.package.runtime == PluginRuntimeKind::NativeLibrary {
                        let page = cx.new(|cx| NativePluginPage::new(store, id.clone(), cx));
                        page.update(cx, |page, cx| {
                            page.set_window_state(window_active, window_visible, cx)
                        });
                        ToolPageEntity::Native(page)
                    } else {
                        let page = cx.new(|cx| PluginPage::new(store, id.clone(), cx));
                        page.update(cx, |page, cx| {
                            page.set_window_state(window_active, window_visible, cx)
                        });
                        ToolPageEntity::Process(page)
                    };
                    self.tool_pages.insert(id.clone(), page);
                }
                let native = matches!(
                    self.tool_pages.get(&id),
                    Some(ToolPageEntity::Native(_))
                );
                let page_element: gpui::AnyElement = match self.tool_pages.get(&id) {
                    Some(ToolPageEntity::Native(page)) => {
                        page.update(cx, |page, cx| {
                            page.set_window_state(window_active, window_visible, cx);
                            page.set_section_active(true, cx);
                        });
                        page.clone().into_any_element()
                    }
                    Some(ToolPageEntity::Process(page)) => {
                        page.update(cx, |page, cx| {
                            page.set_window_state(window_active, window_visible, cx);
                            page.set_section_active(true, cx);
                        });
                        page.clone().into_any_element()
                    }
                    None => div().into_any_element(),
                };
                if native && self.tool_ui_requested.as_deref() != Some(id.as_str()) {
                    let requested = self.store.update(cx, |store, _| {
                        store.request_native_plugin_ui(&id).is_ok()
                    });
                    if requested {
                        self.tool_ui_requested = Some(id.clone());
                    }
                }
                shell::detail_pane()
                    .debug_selector(|| "tool-page".into())
                    .child(page_element)
                    .into_any_element()
            }
            None => shell::detail_pane()
                .debug_selector(|| "tool-page".into())
                .child(
                    div()
                        .id("tool-page-empty")
                        .debug_selector(|| "tool-page-empty".into())
                        .role(gpui::Role::Status)
                        .aria_label(
                            "No tools enabled — install or enable tool plugins in Settings → Plugins.",
                        )
                        .test_support()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p_6()
                        .text_size(px(theme::font_body()))
                        .text_color(theme::text_dim())
                        .child(
                            "No tools enabled — install or enable tool plugins in Settings → Plugins.",
                        ),
                )
                .into_any_element(),
        };
        resize::row(
            &self.store,
            Pane::PageList,
            shell::panes().child(list).child(detail),
        )
        .into_any_element()
    }

    // ---- about ---------------------------------------------------------------

    /// The rail's About section: the installed family in the list, the
    /// selected member's identity, Build and Legal cards in the detail. The
    /// screen is the kit's; this holds the one piece of state it needs and the
    /// effects behind its verbs. It opens on Station, the app you are in.
    fn render_about(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        use warpui_kit_core::about::{self, AppId};

        let width = self.store.read(cx).list_width();
        let selected = self.about_selected;
        let current = AppId::Station;
        // a launch that opens About from the environment hook has no rail
        // press to start the scan
        if !self.about_scanning && !self.about_scanned {
            self.refresh_about(cx);
        }

        let entity = cx.entity();
        let pick = entity.clone();
        let on_pick = move |id: AppId, _: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            pick.update(cx, |this, cx| {
                this.about_selected = id;
                cx.notify();
            });
        };
        let act = entity.clone();
        let on_action =
            move |action: about::Action, _: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                act.update(cx, |this, cx| this.apply_about_action(action, cx));
            };
        let open = entity;
        let on_link =
            move |link: about::Link, _: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                open.update(cx, |this, cx| this.open_about_link(link, cx));
            };

        resize::row(
            &self.store,
            Pane::PageList,
            shell::panes()
                .min_w_0()
                .debug_selector(|| "about-page".into())
                .child(
                    about::list(width, selected, current, &self.about_members, on_pick)
                        .relative()
                        .child(resize::handle(Pane::PageList)),
                )
                .child(about::detail(
                    selected,
                    current,
                    &self.about_members,
                    "Open controls",
                    on_action,
                    on_link,
                )),
        )
    }

    /// Re-reads the installed family off the UI thread: `detect_installed`
    /// spawns `<sibling> --version` for every installed app and waits on its
    /// process, so it must never run inside a frame. The seeded row stays on
    /// screen until the answer lands, and a scan already in flight owns the
    /// members it will replace.
    fn refresh_about(&mut self, cx: &mut Context<Self>) {
        if self.about_scanning {
            return;
        }
        self.about_scanning = true;
        cx.spawn(async move |this, cx| {
            let build = warpui_kit_core::build_info!();
            let members = cx
                .background_executor()
                .spawn(async move {
                    warpui_kit_core::about::detect_installed(about::AppId::Station, &build)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.about_scanning = false;
                this.about_scanned = true;
                if !members.is_empty() {
                    this.about_members = members;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What the About detail's buttons do. The kit decides which one is
    /// showing; the app owns the effect.
    fn apply_about_action(
        &mut self,
        action: warpui_kit_core::about::Action,
        cx: &mut Context<Self>,
    ) {
        use warpui_kit_core::about;

        match action {
            about::Action::ReleaseNotes => {
                let url = format!("{}/releases", about::repository());
                if let Err(err) = warp_station_core::terminal::open_url(&url) {
                    self.store.update(cx, |store, cx| {
                        store.notify_error(format!("release notes: {err}"));
                        cx.notify();
                    });
                }
            }
            about::Action::OpenApp(id) => {
                let member = about::app(id);
                if let Err(err) = warpui_kit_platform::sibling::open(member.binary) {
                    self.store.update(cx, |store, cx| {
                        store.notify_error(err);
                        cx.notify();
                    });
                }
            }
            // Station is the one app whose About can reach the SnapIt page:
            // SnapIt has no window, so "Open controls" lands here.
            about::Action::SnapIt => {
                self.section = Section::Tools;
                self.tool_selected = Some("snapit".to_string());
                self.tool_ui_requested = None;
                cx.notify();
            }
            about::Action::CopyVersion => {
                let Some(member) = about::selected_member(
                    &self.about_members,
                    self.about_selected,
                    about::AppId::Station,
                ) else {
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(member.version_line()));
            }
        }
    }

    /// The three external links open the browser; the license stays in the app,
    /// where the text ships with the binary.
    fn open_about_link(&mut self, link: warpui_kit_core::about::Link, cx: &mut Context<Self>) {
        use warpui_kit_core::about;

        if link == about::Link::License {
            self.about_license_open = true;
            cx.notify();
            return;
        }
        let url = link.url(about::app(self.about_selected));
        if let Err(err) = warp_station_core::terminal::open_url(&url) {
            self.store.update(cx, |store, cx| {
                store.notify_error(format!("link: {err}"));
                cx.notify();
            });
        }
    }
}
