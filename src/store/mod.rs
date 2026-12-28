//! The app store: one entity owning all app state; views hold only ephemeral
//! UI state, snapshot `store.read(cx)` at render top and end mutations with
//! `cx.notify()`. The store never holds UI handles.

pub mod panes;
pub mod plugins;
pub mod projection;

pub use panes::Pane;

use crate::net::{
    GitAction, MergeActionKind, NetCommand, TagMode, TemplateOp, UiEvent, UiEventGroup, WandKind,
    WarpWorkspaceStatus,
};
use crate::notices::{self, NoticeAction, Notices};
use gpui::{App, Context};
use std::sync::Arc;
use warp_station_core::flow::{FlowGate, FlowPull, FlowPullState, FlowRecord, FlowRun};
use warp_station_core::git::merge::{MergeOperation, MergeSession, MergeSide};
use warp_station_core::repo_store::{self, RepoEntry};
use warp_station_core::settings::{AppSettings, DiffViewMode, RepoSortMode, SettingsService};

// the toasts' types live beside the notification service; the store re-exports
// them so every existing `crate::store::NoticeKind` call site stays put
pub use crate::notices::{Notice, NoticeKind};

/// The stash verb an in-session conflict came from: the resolver's source
/// label and the entry git kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashConflict {
    /// "Stash apply" or "Stash pop".
    pub label: &'static str,
    /// The live reference the verb ran against, e.g. `stash@{0}`.
    pub reference: String,
}

/// How long a button holds its past tense.
const FINISHED_HOLD: std::time::Duration = std::time::Duration::from_millis(1200);

/// The dedicated GitHub/Azure activity cadence: the full-list pass that keeps
/// the rail's PR/issue counts fresh without waiting for a user refresh (the
/// per-refresh passes cover only the eager set below).
const ACTIVITY_REFRESH_SECS: u64 = 15 * 60;
/// A hidden Worktrees tab reuses its cheap listing for this long; opening the
/// tab always asks for the full per-checkout probes.
const WORKTREE_LIST_TTL: std::time::Duration = std::time::Duration::from_secs(30);
/// How long a repo's GitHub/Azure snapshot stays trusted: opening the repo
/// or a refresh's eager set re-asks once the snapshot is older.
const ACTIVITY_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// The Pipelines follow loop: how long after one poll the open run's detail is
/// read again. The request counts are measured, not guessed: `gh run view
/// --json` costs 3 core REST calls (gh resolves the repository, the run and
/// its jobs) and `gh run list` 2; Azure's build record and timeline are one
/// call each. At 13 s / 20 s with a list read every 90 s, watching one run
/// costs about 150 GitHub or 67 Azure DevOps requests per ten minutes — some
/// 18 % of GitHub's 5 000 an hour and 17 % of Azure's 200 TSTUs per five
/// minutes, which still leaves the activity pass and the user's own opens
/// room. The cadence is the baseline, not the whole rule: both platforms send
/// `X-RateLimit-*` (and `Retry-After` on a 429), and an answer that reports the
/// window down to [RATE_RESERVE] parks the next poll until it refills.
const FOLLOW_DETAIL_GITHUB: std::time::Duration = std::time::Duration::from_secs(13);
const FOLLOW_DETAIL_AZURE: std::time::Duration = std::time::Duration::from_secs(20);
/// The run list behind the open detail, and behind a Pipelines tab whose
/// latest run is going: one call every 90 s, which keeps the row's word and
/// the Latest-run chip from waiting out the 15-minute pass.
const FOLLOW_LIST: std::time::Duration = std::time::Duration::from_secs(90);
/// A failed poll doubles the wait, up to this, so a rate-limited or broken
/// source is not hammered.
const FOLLOW_BACKOFF_MAX: std::time::Duration = std::time::Duration::from_secs(120);
/// An answer that never comes must not wedge the loop: a poll still out after
/// this counts as failed and the next one is let through.
const FOLLOW_ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);
/// A run that never reports a finish is followed at most this long.
const FOLLOW_MAX: std::time::Duration = std::time::Duration::from_secs(60 * 60);
/// A merge-triggered run takes a moment to leave the queue: while the
/// Pipelines focus has no match, the lightweight runs list is read this often,
/// for at most [PIPELINE_WATCH_MAX]. Only the tab's own focus (or the
/// `workflow.watch_in_background` switch) drives it, so this never becomes a
/// second always-on cadence.
const PIPELINE_WATCH: std::time::Duration = std::time::Duration::from_secs(15);
const PIPELINE_WATCH_MAX: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// The watch-all gate keeps reading the runs list until every run on the
/// branch is quiet; cap it so a stuck pipeline cannot watch forever.
const PIPELINE_GATE_MAX: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// The slice of a platform's window the follow loop leaves untouched: 20 of
/// Azure's 200 TSTUs per five minutes, and a rounding error of GitHub's 5 000
/// requests an hour. When the answers say only this much is left, the cadence
/// parks until the window refills instead of spending the app's last calls.
const RATE_RESERVE: u32 = 20;
/// How many wand requests may wait behind the one live run.
const WAND_QUEUE_CAP: usize = 8;

/// A wand draft that finished while its repo was off screen; the next
/// selection of that repo drains it into the live draft slot.
#[derive(Clone, Debug)]
pub struct WandDraft {
    pub kind: WandKind,
    pub text: String,
}

/// One queued wand request. The folder is captured at the click, so a
/// selection change while it waits never redirects it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WandRequest {
    pub kind: WandKind,
    pub folder: String,
    /// A Generate & Commit request: the run's message is committed when it
    /// lands, even if another repo is on screen by then.
    pub auto_commit: bool,
    /// The branch pair a pull-request description run reads; absent for the
    /// other kinds.
    pub pull_range: Option<(String, String)>,
}

/// One row of the Settings "Tag all repositories" approval table: the tags a
/// repository has now, the tags derived from its location and language, and
/// the AI tags from the run that just answered.
#[derive(Clone, Debug)]
pub struct BulkTagItem {
    /// Short id the batch prompt uses and the answer echoes ("r01").
    pub id: String,
    pub folder: String,
    pub name: String,
    /// The repository's current tags, without the system markers.
    pub current: Vec<String>,
    pub derived: Vec<String>,
    pub ai: Vec<String>,
    pub error: Option<String>,
    pub done: bool,
}

impl BulkTagItem {
    /// The row's proposed tags: the derived tags with the AI tags merged in,
    /// deduplicated case-insensitively.
    pub fn proposed(&self) -> Vec<String> {
        let mut tags = self.derived.clone();
        warp_station_core::tags::merge_tags(&mut tags, &self.ai);
        tags
    }
}

/// One in-flight or finished "Tag all repositories" proposal. `pending` counts
/// the repositories whose README run has not answered yet.
#[derive(Clone, Debug)]
pub struct BulkTagRun {
    pub id: u64,
    pub items: Vec<BulkTagItem>,
    pub pending: usize,
    /// The shared vocabulary the batch answer settled on, shown above the
    /// table; empty while the run is in flight or when it failed.
    pub vocabulary: Vec<String>,
}

impl BulkTagRun {
    pub fn is_running(&self) -> bool {
        self.pending > 0
    }
}

/// One wand's user-facing subject, for the queue and ready notices.
fn wand_noun(kind: WandKind) -> &'static str {
    match kind {
        WandKind::Commit => "Commit message",
        WandKind::Readme => "README",
        WandKind::PullDescription => "Pull request description",
    }
}

/// One permission a Station-started wand run is blocked on. The request is the
/// door's `harness-event` frame verbatim; the card reads its `data`.
#[derive(Clone, Debug)]
pub struct WandApproval {
    pub wand_id: String,
    pub harness: String,
    pub session: String,
    pub request: serde_json::Value,
}

/// One file of a patch: what the Files and Commits tabs draw per row.
pub type PullPatchFiles = Option<Vec<warp_station_core::github::GitHubFilePatch>>;

/// A pull request's patch cache key. The number alone is not a key: PR #7 in
/// repo A and PR #7 in repo B are different patches, and keying by number let
/// one repository's rows render under the other's header.
pub type PullDiffKey = (String, u64);

/// A commit's file-list cache key. A SHA collides the same way a number does
/// when two repositories share a branch's history.
pub type PullCommitKey = (String, String);

/// An Arc-backed cache keyed like a `HashMap`: lookups hand out the shared
/// pointer so a view clones the allocation's handle, not its payload, while
/// writers still pass the owned value.
#[derive(Clone, Debug)]
pub struct SharedCache<K, V> {
    inner: std::collections::HashMap<K, Arc<V>>,
}

impl<K, V> Default for SharedCache<K, V> {
    fn default() -> Self {
        Self {
            inner: std::collections::HashMap::new(),
        }
    }
}

impl<K: Eq + std::hash::Hash, V> SharedCache<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<Arc<V>> {
        self.inner.insert(key, Arc::new(value))
    }

    pub fn get(&self, key: &K) -> Option<&Arc<V>> {
        self.inner.get(key)
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.inner.contains_key(key)
    }

    pub fn remove(&mut self, key: &K) -> Option<Arc<V>> {
        self.inner.remove(key)
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }
}

pub struct Store {
    pub net: async_channel::Sender<NetCommand>,
    settings: Arc<SettingsService>,
    plugins: plugins::PluginState,
    /// Which plugin owns the system-wide Ctrl+Shift+V: its bare id and the
    /// action id the trigger invokes. Cleared and disarmed when its session
    /// stops.
    native_hotkey_owner: Option<(String, String)>,
    pub repos: Vec<RepoEntry>,
    /// Checked tag-filter chips (OR semantics: a repo matches when it has any).
    pub tag_filters: Vec<String>,
    /// The Archive filter: while on, the list shows the archived repositories
    /// alone. The choice persists with the settings (the chip is the filter's
    /// control, not an extra toggle).
    pub show_archived: bool,
    /// Session-only scope: only repos that need attention — uncommitted work,
    /// an open issue, or commits still to push. Never persisted.
    pub attention_only: bool,
    pub sort_mode: RepoSortMode,
    /// false = the mode's default "best-first" read, true = flipped. Seeded
    /// from the persisted direction when set, else the mode's default.
    pub sort_ascending: bool,
    /// Session-only solo filter: while set, only that folder group's rows
    /// are projected (the header's filter icon; Clear removes it).
    pub group_filter: Option<String>,
    /// Collapsible folder groups on/off; seeded from the persisted
    /// setting (or the WARP_STATION_GROUPS E2E hook), flipped by the Settings save.
    pub group_by_root: bool,
    /// Folder levels above each repo (1 = the folder containing it); seeded
    /// from the persisted setting, flipped by the Settings save.
    pub group_depth: usize,
    /// Collapsed group keys (folder paths, or "other"); mirrored into
    /// `ReposSettings::collapsed_groups` on every toggle.
    pub collapsed_groups: Option<Vec<String>>,
    /// The list's rows: folder group headers interleaved with repo
    /// indices (flat repo rows when grouping is off).
    pub projected: Vec<projection::ProjectedRow>,
    /// Folder path of the repo the rail and the workspace sheet describe.
    pub selected_repo: Option<String>,
    pub scanning: bool,
    /// The in-flight scan was started by the automatic refresh pass. Its
    /// settle probes only repos with no loaded status (the selected repo's
    /// probe comes from the workspace read), not the whole list.
    scan_auto: bool,
    /// The panel refresh the selected repo's refresh buttons are waiting on:
    /// the folder, and how many reads it kicked (the workspace read, plus an
    /// activity pass per enabled platform). The spinner drops when it reaches
    /// zero, so the buttons turn only while work they started is still out.
    panel_refresh: Option<(String, u8)>,
    /// Dialog-bound net results, drained by the page's render pass.
    pub deep_scan_result: Option<Vec<warp_station_core::scan::ScannedRepo>>,
    pub clone_result: Option<(String, String, warp_station_core::model::GitSyncResult)>,

    // ---- the selected repo's workspace ----
    changes: Option<warp_station_core::model::GitChangeSnapshot>,
    /// Bumped on every `changes` replacement; views cache derived lists
    /// against it instead of re-cloning the snapshot each frame.
    changes_generation: u64,
    pub changes_loaded_for: Option<String>,
    /// The selected repository's stash entries, newest first. Read once per
    /// workspace load and after every stash verb, off the `refs/stash` reflog
    /// in-process, so the render never runs it and no process is spawned.
    pub stashes: Vec<warp_station_core::model::StashEntry>,
    /// Bumped whenever `stashes` is replaced. The sheet caches its rail
    /// strings and per-OID request bookkeeping against this, never against
    /// a render.
    pub stashes_generation: u64,
    /// Per-OID list summaries read for the sheet rail: file count and line
    /// totals, computed on demand and never in the workspace load.
    pub stash_summaries:
        std::collections::HashMap<String, warp_station_core::model::GitStashSummary>,
    /// The latest stash detail answer, with the OID it belongs to. A settled
    /// `None` (unreadable entry) is recorded in `stash_details_for` so the
    /// sheet stops loading instead of waiting forever.
    pub stash_details: Option<std::sync::Arc<warp_station_core::model::GitStashDetails>>,
    pub stash_details_for: Option<String>,
    /// One stash file's patch, keyed `hash|path`, drained by the view. A
    /// queue because several file selections can be in flight at once.
    pub stash_file_patches: Vec<(String, String)>,
    /// Folders with a stopped merge-shaped operation, rebuilt by every status
    /// pass; the Merge rail item exists only while one is listed.
    pub merge_ops: std::collections::HashMap<String, MergeOperation>,
    /// Folders whose index still has unmerged paths, rebuilt by every status
    /// pass. A conflicting stash apply leaves the repository state Clean and
    /// only this set knows the resolver is still needed; `merge_ops` and this
    /// set together are the resolver's presence.
    pub conflict_repos: std::collections::HashSet<String>,
    /// The stash reference an in-session apply/pop conflict came from. It
    /// labels the resolver ("Stash apply"/"Stash pop") and names the entry
    /// git kept; it is memory-only, so a restart falls back to the generic
    /// "Unmerged changes" label while the conflicts themselves persist.
    pub stash_conflicts: std::collections::HashMap<String, StashConflict>,
    /// The Merge page's repository choice; `None` follows the selected repo.
    pub merge_folder: Option<String>,
    /// The loaded session for `merge_loaded_for`.
    pub merge: Option<MergeSession>,
    pub merge_loaded_for: Option<String>,
    /// Bumped whenever the loaded session changes, so the page clones it once
    /// per load instead of per frame.
    pub merge_generation: u64,
    /// A session load is in flight; the page draws its loading state rather
    /// than the resolved one until the answer lands.
    pub merge_loading: bool,
    /// The merge editor is open in the repository detail pane (session-only).
    pub merge_editor_open: bool,
    /// A Merge action or a conflicting stash verb asked for the resolver: the
    /// probe that follows decides whether there is a conflict session to open
    /// it on.
    merge_after: Option<String>,
    pub branches: Vec<warp_station_core::model::GitBranchRef>,
    /// The branch the checked-out branch was created from, from git's reflog
    /// during the workspace load. The New pull request form opens on it.
    pub base_branch: Option<String>,
    pub recent_commits: Vec<warp_station_core::model::GitCommitInfo>,
    pub unpushed: Option<std::collections::HashSet<String>>,
    /// Running git work by folder: [`GitAction::label`]. One job per repository;
    /// the others stay free.
    pub git_jobs: std::collections::HashMap<String, &'static str>,
    /// The pre-state of the last successful discard, waiting for its `GitDone`
    /// toast: that toast's Undo action takes it.
    discard_capture: Option<(String, warp_station_core::git::cli::DiscardCapture)>,
    /// The job that just landed, for the moment its button says so.
    pub git_finished: Option<(String, &'static str)>,
    finished_generation: u64,
    /// Folder names being cloned: each shows as a row at the top of the list.
    pub cloning: Vec<String>,
    /// The star just pressed: (folder, press count). Only that one jumps.
    pub star_pressed: Option<(String, u64)>,
    /// One freshly loaded change-row patch, drained by the Changes view.
    pub change_patch_result: Option<(String, bool, String)>,
    history: Vec<warp_station_core::model::GitCommitInfo>,
    history_generation: u64,
    /// Whether the selected repo's last history pass settled. An empty answer
    /// means "no commits", not "still loading"; the History tab tells the two
    /// apart with this and only shows its empty state once it is true.
    history_loaded: bool,
    /// GitHub activity per folder — feeds the PR/Issues tabs; the entry
    /// counts on the repo rows come from these snapshots. Arc-shared so a
    /// view render clones a pointer, not the whole snapshot.
    pub github_by_folder:
        std::collections::HashMap<String, Arc<warp_station_core::github::GitHubSnapshot>>,
    pub azure_by_folder:
        std::collections::HashMap<String, Arc<warp_station_core::azure::AzureSnapshot>>,
    /// The organization's people, for the reviewer picker. A folder with a
    /// read in flight is in `loading`; a failed read is in `failed`, so the
    /// picker can offer Retry instead of an empty list.
    pub azure_users: std::collections::HashMap<String, Vec<warp_station_core::azure::AzureUser>>,
    pub azure_users_loading: std::collections::HashSet<String>,
    pub azure_users_failed: std::collections::HashSet<String>,
    /// GitHub's assignable logins per folder, for the reviewer field's
    /// completion; an empty entry is a failed read.
    pub github_assignees: std::collections::HashMap<String, Vec<String>>,
    pub github_assignees_loading: std::collections::HashSet<String>,
    pub github_details: Option<warp_station_core::github::GitHubRepoDetails>,
    /// Closed rows by (folder, pull_requests, source), loaded when a tab
    /// first asks and kept as the shared row vocabulary so the union reads
    /// both sources the same way.
    pub closed: std::collections::HashMap<
        (String, bool, warp_station_core::activity::ActivitySource),
        Arc<Vec<warp_station_core::activity::ActivityItem>>,
    >,
    /// The pull request taking over the detail pane.
    pub open_pull: Option<Arc<OpenPull>>,
    /// The issue selected in the Issues tab's workbench.
    pub open_issue: Option<OpenIssue>,
    /// The selected pull request's patch, cut per file, by (folder, number).
    /// `Some(None)` is a call that failed — the Files tab offers Retry instead
    /// of spinning.
    pub pull_diff: SharedCache<PullDiffKey, PullPatchFiles>,
    /// Requests whose patch was already asked for (in flight or answered).
    pull_diff_requested: std::collections::HashSet<PullDiffKey>,
    /// One commit's files by (folder, SHA), as the Commits tab asks for them.
    pub pull_commit_files: SharedCache<PullCommitKey, PullPatchFiles>,
    pull_commits_requested: std::collections::HashSet<PullCommitKey>,
    /// A verb is running: the head's buttons stay dead until it answers.
    pub pull_acting: bool,
    /// A comment just landed: the view drains this to empty its composer.
    pub pull_comment_sent: bool,
    /// The armed Abandon confirmation: its number and title.
    pub confirm_abandon: Option<(u64, String)>,
    /// The New pull request form, when it is open.
    pub new_pull: Option<NewPullForm>,
    /// The form's generation: a tip-message read that names an older one is
    /// stale and must not seed the reopened form.
    new_pull_seq: u64,
    /// The form's branch preview, keyed by (base, head). `Some(None)` is a
    /// compare that found nothing to say — a branch that does not resolve.
    pub compare: Option<(
        (String, String),
        Option<warp_station_core::model::ComparePreview>,
    )>,
    /// Pairs whose compare was already asked for (in flight or answered).
    compare_requested: std::collections::HashSet<(String, String)>,
    /// A pull request was just created: the workbench switches its list to
    /// Open. The list view drains this.
    pub pull_created: bool,
    /// E2E hook: WARP_STATION_NEW_PULL=1 opens the New pull request form the
    /// first time the Pull requests tab draws; the workbench drains it.
    pub new_pull_requested: bool,
    /// A push just landed and the Workflow setting wants the form: armed here
    /// and consumed by the workspace reload, because the branch's pushed state
    /// is only in that answer. The deadline keeps a reload that never comes
    /// from surprising a later one.
    pending_pull_advance: Option<(String, std::time::Instant)>,
    /// The run open in the Pipelines tab: its lazy detail answers when the
    /// timeline and log array come back.
    pub open_run: Option<Arc<OpenRun>>,
    /// The live follow of that run, while it can still change.
    run_follow: Option<RunFollow>,
    /// The Pipelines tab's run-list cadence: the folder and when the next
    /// lightweight runs call is due.
    list_follow: Option<(String, std::time::Instant)>,
    /// The branch the Pipelines tab is focused on, set by a merged pull
    /// request's Pipelines button and cleared by its chip. Session-only: it
    /// belongs to the repository it was set in.
    pub pipeline_branch: Option<String>,
    /// Waiting for the first run on that branch, when the merge-triggered one
    /// has not appeared in the list yet.
    pipeline_watch: Option<PipelineWatch>,
    /// The watch-all setting's tally of every run the merge started.
    pipeline_gate: Option<PipelineGate>,
    /// The Azure pull request open in the Pipelines tab, when one is.
    pub open_azure_pull: Option<OpenAzurePull>,
    /// A comment just landed: the view drains this to empty its composer.
    pub azure_comment_sent: bool,
    /// Keys already asked for ("detail", "files", "commits", "diff:<path>"),
    /// so drawing cannot re-ask.
    azure_pull_requested: std::collections::HashSet<(String, u64, String)>,
    /// The armed Abandon confirmation for an Azure pull request.
    pub confirm_azure_abandon: Option<(u64, String)>,
    /// The closed list is already asked for (in flight or cached). One ask per
    /// (folder, pull_requests, source); cleared by Refresh, a merge, or Retry.
    closed_requested:
        std::collections::HashSet<(String, bool, warp_station_core::activity::ActivitySource)>,
    /// Closed list requests that failed, per source. The tab shows an error +
    /// Retry for that source instead of a "Loading…" that never ends (audit
    /// A2), while the other source's rows stay.
    pub closed_failed:
        std::collections::HashSet<(String, bool, warp_station_core::activity::ActivitySource)>,

    // ---- wand (warp-agent) state ----
    pub wand_busy: Option<WandKind>,
    /// The permission a live wand run is blocked on; the AI card renders it.
    pub wand_approval: Option<WandApproval>,
    /// The live run's id, for the progress chip's Cancel.
    pub wand_id: Option<String>,
    /// The live run commits its draft when it lands (Generate & Commit).
    wand_auto_commit: bool,
    /// Auto-committed messages by folder, kept until each commit lands so a
    /// failed commit hands the message back as a draft.
    wand_commits: std::collections::HashMap<String, String>,
    /// The repo the running wand was kicked for. A selection change keeps it
    /// so the title bar can name the run and Cancel stays reachable; its
    /// draft lands live only while that repo is selected and is otherwise
    /// kept in [`Self::wand_drafts`].
    pub wand_repo: Option<String>,
    pub wand_error: Option<String>,
    /// The commit-message wand's draft, drained into the Changes commit box.
    pub commit_message_draft: Option<String>,
    /// Set when a commit succeeded: the view drains it to empty the box.
    pub commit_message_clear: bool,
    /// The README wand's draft, rendered by the Overview's README card with
    /// Save/Discard.
    pub readme_draft: Option<String>,
    /// The New pull request form's generated Description, drained into the
    /// open form's description field.
    pub new_pull_description_draft: Option<String>,
    /// Finished drafts whose repo was off screen, keyed by folder: selecting
    /// the repo drains its entry into the live draft.
    pub wand_drafts: std::collections::HashMap<String, WandDraft>,
    /// Requests waiting for the one wand slot, oldest first; the live run's
    /// end starts the next.
    pub wand_queue: std::collections::VecDeque<WandRequest>,
    /// Folders with a Status-card AI tag run in flight; the tag action shows
    /// a busy label while its folder is in here. The background scan pass does
    /// not take this slot, so its work never blocks (or reads as) a click.
    ai_tag_busy: std::collections::HashSet<String>,
    /// The Settings "Tag all repositories" proposal: fills in as the net
    /// thread answers, waits for approval, and replaces every tag on Apply.
    pub bulk_tags: Option<BulkTagRun>,
    /// warp-agent's harness options; the door is the source, with a built-in
    /// fallback until its first answer or a cache exists.
    pub harnesses: Vec<warp_station_core::opencode::CatalogHarness>,
    /// Availability/capabilities from the door's `harness metadata`, keyed
    /// alongside [`Self::harnesses`] by id.
    pub harness_states: Vec<warp_station_core::warp::DoorHarness>,
    /// The model catalog (harness-qualified and carrying each model's
    /// variants), cache-backed for offline pickers.
    pub catalog: warp_station_core::opencode::ModelCatalog,
    /// The freshest settled prompt template (id, body, customized-vs-default)
    /// from the net thread; the Settings page's editor drains it reactively.
    pub template_loaded: Option<(String, String, bool)>,
    pub summary_busy: bool,
    /// A running warp-agent answered the door (status chip + row hints).
    pub warp_connected: bool,
    /// Live warp-agent status per workspace folder (running chat titles).
    pub warp_running: std::collections::HashMap<String, WarpWorkspaceStatus>,
    /// The Worktrees tab's rows per repository: loaded on open, kept until
    /// the tab asks again.
    worktrees: std::collections::HashMap<String, WorktreeLoad>,
    /// The row that could not be removed and why: the view turns it into the
    /// explicit force confirm.
    worktree_removal: Option<(String, String)>,
    /// The notification service: the toast stack (newest last, capped; the
    /// window overlay renders it and the per-second tick expires it) plus the
    /// desktop-mirror routing. `notify_*` calls into it.
    pub notices: Notices,
    /// Global-search results (repos by name/path + note content hits).
    pub global_search: Vec<GlobalSearchHit>,
    /// E2E hook: WARP_STATION_NOTES=1 asks for Notes on launch; the main
    /// window's render drains it into a warp-notes launch.
    pub notes_requested: bool,
    /// A note file to open in the notes app (the Summary detail's Open in
    /// Notes); the main window's render drains it into that launch.
    pub notes_open: Option<std::path::PathBuf>,
    /// The per-branch flow record behind the Changes strip. Regenerable cache:
    /// a deleted file loses only the strip's remembered step.
    pub flow: warp_station_core::flow::FlowCacheFile,
    /// Where [`Self::flow`] is written; `None` keeps a probe or a test from
    /// touching the owner's `~/.warp` cache.
    flow_cache_path: Option<std::path::PathBuf>,
    /// The tab open in the detail pane.
    pub detail_tab: WorkspaceTab,
    /// The Changes view's selected file path, reported on its last draw for
    /// the context-aware repo links. The view owns the selection; this is the
    /// copy the click-time resolver reads.
    pub(crate) web_changes_file: Option<String>,
    /// The History view's drilled-in commit and the file selected on its
    /// rail, reported the same way.
    pub(crate) web_history_commit: Option<String>,
    pub(crate) web_history_file: Option<String>,
    /// Repositories opened in a tab of their own, in strip order.
    pub repo_tabs: Vec<RepoTab>,
    /// Tabs from the last run whose repos haven't landed yet. The first full
    /// scan settles them: found, they join the strip; gone, they are dropped.
    pending_tabs: Vec<String>,
    /// The resting detail tabs the last run left each pending tab on.
    pending_views: std::collections::HashMap<String, WorkspaceTab>,
    /// The strip tab the last run left on screen, still waiting for its repo
    /// to land. Resolves in [Self::ensure_row_selected] like pending_tabs.
    pending_open_tab: Option<String>,
    /// The repo row the last run showed, waiting for the scan to name it.
    /// Resolves like pending_open_tab; a repo that left for good falls back
    /// to the first row.
    pending_selection: Option<String>,
    /// The list pane's width while it is dragged; the settings hold it after.
    list_width: Option<f32>,
    /// The workbench columns dragged this run, by pane. A column not in the
    /// map reads its saved width from `settings.layout.pane_widths`, or the
    /// design's; a drop writes the map's value back to the settings.
    pane_widths: std::collections::BTreeMap<Pane, f32>,
    /// The detail pane's width this frame, as the page measured it. The
    /// workbench splits or stacks on it; it is a render fact, never persisted.
    pub pane_width: f32,
    /// The tab on screen; None is the Repositories tab with the list.
    pub active_repo_tab: Option<String>,
    /// What the Repositories tab was showing when a repo tab took over.
    home_repo: Option<String>,
    home_tab: WorkspaceTab,
    /// Drill-down for the selected history commit, drained by the view.
    /// Shared so the History pane clones a handle per frame, not the file
    /// list of a ten-thousand-file commit.
    pub commit_details: Option<std::sync::Arc<warp_station_core::model::GitCommitDetails>>,
    /// One commit's file patches, keyed `hash|path`, drained by the view. A
    /// queue, not a slot: the rail can ask for two files before either lands.
    pub commit_file_patches: Vec<(String, String)>,
    /// A second copy of those patches for an embedded History detail (the New
    /// pull request preview's Commits tab), so consuming one queue never
    /// starves the other view's pending request.
    pub embedded_commit_patches: Vec<(String, String)>,
    /// When the next full-list GitHub/Azure activity pass fires: the rail's
    /// PR/issue counts cadence, deliberately slower than the refresh clock
    /// it no longer rides on. Armed by [Self::refresh_activity_schedule],
    /// checked on the same tick.
    pub next_activity_refresh: Option<std::time::Instant>,
    /// The start order behind the title bar's running panel: activity id →
    /// the sequence it began in. The panel sorts by it so concurrent jobs
    /// read in the order they actually started.
    activity_order: std::collections::HashMap<String, u64>,
    activity_seq: u64,
    /// A Refresh press landed while a scan was already in flight: the
    /// settle runs that press instead of dropping the click.
    refresh_pending: bool,
    /// When each repo's last GitHub snapshot landed, for the open and eager
    /// passes' freshness gate ([Self::maybe_activity_kick]). GitHub and Azure
    /// are tracked separately: a successful pass on one must not make a
    /// failed or never-asked pass on the other look fresh.
    github_landed_at: std::collections::HashMap<String, std::time::Instant>,
    azure_landed_at: std::collections::HashMap<String, std::time::Instant>,
    /// Folders whose GitHub/Azure pass is in flight. A pass settles once per
    /// folder; while it is out, another kick for that platform and folder is
    /// dropped instead of queueing a duplicate network sweep.
    github_in_flight: std::collections::HashSet<String>,
    azure_in_flight: std::collections::HashSet<String>,
    /// Folders a forced refresh asked for while a pass was already out. The
    /// in-flight pass predates the ask, so its settle sends one more pass.
    github_recheck: std::collections::HashSet<String>,
    azure_recheck: std::collections::HashSet<String>,
    /// The status capture epoch each folder has reached. A background probe
    /// pass stamps its probes with the epoch it started at; a probe at or
    /// below the folder's floor was captured before a mutation or a fresh
    /// workspace read and must not overwrite it.
    status_floor: std::collections::HashMap<String, u64>,
    /// Folders of the currently running full-list sweep. The sweep is
    /// single-flight and re-arms its clock only after every folder settles.
    sweep_github_pending: std::collections::HashSet<String>,
    sweep_azure_pending: std::collections::HashSet<String>,
    activity_sweep_active: bool,
    /// The harness a user-driven catalog refresh is waiting on; the answer's
    /// `fresh` flag decides whether it becomes "updated" or a cache notice.
    pub models_refresh_requested: Option<String>,
    /// Last focus state the tick observed, for the notification gate; None
    /// before the first observation reads as visible.
    window_focused: Option<bool>,
    /// When the next focused auto-refresh scan is due; None = off, unfocused,
    /// or waiting for the first arm.
    next_auto_refresh: Option<std::time::Instant>,
    /// A second launch asked this instance to come forward; the window clears
    /// it from its store observer (the single-instance door).
    focus_requested: bool,

    /// Write-behind cache saves: bumped on every cache-relevant mutation
    /// (tags, favorites and the status/activity counts); the deferred flush
    /// only writes when its generation is still current. Kept separate from
    /// [`Self::run_id_seq`]: a wand or summary run must not invalidate a
    /// pending cache save (the bug this split fixes).
    cache_generation: u64,
    /// Monotonic id source for wand/summary runs, so two runs in one session
    /// never share an id without touching the cache-save gate.
    run_id_seq: u64,
    /// Monotonic id source for "Tag all repositories" proposals, so a late
    /// answer from an abandoned table cannot land in the next one.
    bulk_tag_seq: u64,
    /// Debounce sequence for persisting the selected row: arrow-key browsing
    /// updates the in-memory selection at once but writes settings once.
    selection_generation: u64,
    /// Distinct tags across the list (filter chip row), recomputed on
    /// reproject so the toolbar does not rescan every render.
    tags_cache: Vec<String>,
    /// Bumped whenever the repo list (or the selection contract) changes in a
    /// way `ensure_row_selected` must react to. The repos page observes this
    /// instead of running an O(n) pass on every store notification (audit C5).
    pub list_version: u64,
    /// Debounce sequence for the global search; a keystroke invalidates any
    /// in-flight background search.
    search_generation: u32,
    /// True while the debounced global search is running (the popup shows a
    /// hint instead of a stale "No matches").
    pub global_search_pending: bool,
    /// Cross-repo ripgrep hits for the current search term (rendered after
    /// the repo/note rows); empty when the term is short or the feature is off.
    pub code_search_hits: Vec<warp_station_core::code_search::CodeHit>,
    /// Debounce sequence for the code-search sweep; a settled result applies
    /// only while its generation is still the latest.
    code_search_generation: u64,
    /// True while a ripgrep sweep is in flight (the popup's searching hint).
    pub code_searching: bool,
    /// Net commands that never reached the worker because its channel closed:
    /// the first one is a `tracing::warn!` (see [`Store::send_net`]), and the
    /// count keeps the rest from flooding the log one line per keystroke.
    /// Atomic so `send_net` stays a `&self` call: call sites hold borrows of
    /// the store's own state across the send (an open pull, a running job).
    dropped_net_commands: std::sync::atomic::AtomicU64,
}

/// One live job in the title bar's running panel, worded for display. The
/// chip shows the only job's title when one runs; the panel lists every job
/// in started order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningJob {
    /// Stable id for the row (also the probe selector): "refresh", "wand",
    /// "summary", "git:<folder>" or "clone:<name>".
    pub key: String,
    /// The one-line phrase, e.g. "Pushing alpha" or "Refreshing".
    pub title: String,
    /// The finer line under the title: the folder path or what the job does.
    pub detail: Option<String>,
}

impl Store {
    pub fn new(_cx: &App, net: async_channel::Sender<NetCommand>) -> Self {
        Self::with_settings(net, Arc::new(SettingsService::open()))
    }

    /// The probe seam: probes pass a scratch-backed service so a settings
    /// mutation never lands in the real ~/.warp/settings.json.
    pub fn with_settings(
        net: async_channel::Sender<NetCommand>,
        settings: Arc<SettingsService>,
    ) -> Self {
        Self::with_plugin_state(net, settings, plugins::PluginState::new())
    }

    /// The test seam behind [`Self::with_settings`]: the caller supplies the
    /// plugin environment (registry file, install/data roots and native cache
    /// root) so a unit test never reads or writes the real `~/.warp` tree.
    pub(crate) fn with_plugin_state(
        net: async_channel::Sender<NetCommand>,
        settings: Arc<SettingsService>,
        plugins: plugins::PluginState,
    ) -> Self {
        let app_settings = settings.get();
        let catalog = warp_station_core::opencode::cached_catalog();
        let harnesses = catalog.harnesses_or_default();
        let cached = repo_store::load_cache(&repo_store::cache_path())
            .map(|c| c.repos.iter().map(repo_store::entry_from_cache).collect())
            .unwrap_or_default();

        let mut store = Self {
            net,
            settings,
            plugins,
            native_hotkey_owner: None,
            repos: cached,
            tag_filters: Vec::new(),
            show_archived: app_settings.repos.show_archived.unwrap_or(false),
            attention_only: false,
            sort_mode: app_settings.repos.sort_mode,
            sort_ascending: app_settings
                .repos
                .sort_ascending
                .unwrap_or_else(|| app_settings.repos.sort_mode.default_ascending()),
            group_filter: None,
            group_by_root: std::env::var("WARP_STATION_GROUPS").as_deref() == Ok("1")
                || app_settings.repos.group_repos_by_root.unwrap_or(false),
            group_depth: app_settings.repos.group_root_depth.unwrap_or(1).clamp(1, 4) as usize,
            collapsed_groups: app_settings.repos.collapsed_groups.clone(),
            projected: Vec::new(),
            selected_repo: None,
            scanning: false,
            scan_auto: false,
            panel_refresh: None,
            deep_scan_result: None,
            clone_result: None,
            changes: None,
            changes_generation: 0,
            changes_loaded_for: None,
            stashes: Vec::new(),
            stashes_generation: 0,
            stash_summaries: std::collections::HashMap::new(),
            stash_details: None,
            stash_details_for: None,
            stash_file_patches: Vec::new(),
            merge_ops: std::collections::HashMap::new(),
            conflict_repos: std::collections::HashSet::new(),
            stash_conflicts: std::collections::HashMap::new(),
            merge_folder: None,
            merge: None,
            merge_loaded_for: None,
            merge_generation: 0,
            merge_loading: false,
            merge_editor_open: false,
            merge_after: None,
            branches: Vec::new(),
            base_branch: None,
            recent_commits: Vec::new(),
            unpushed: None,
            git_jobs: std::collections::HashMap::new(),
            discard_capture: None,
            git_finished: None,
            finished_generation: 0,
            cloning: Vec::new(),
            star_pressed: None,
            change_patch_result: None,
            history: Vec::new(),
            history_generation: 0,
            history_loaded: false,
            github_by_folder: std::collections::HashMap::new(),
            azure_by_folder: std::collections::HashMap::new(),
            azure_users: std::collections::HashMap::new(),
            azure_users_loading: std::collections::HashSet::new(),
            azure_users_failed: std::collections::HashSet::new(),
            github_assignees: std::collections::HashMap::new(),
            github_assignees_loading: std::collections::HashSet::new(),
            github_details: None,
            closed: std::collections::HashMap::new(),
            open_pull: None,
            open_issue: None,
            pull_diff: SharedCache::new(),
            pull_diff_requested: std::collections::HashSet::new(),
            pull_commit_files: SharedCache::new(),
            pull_commits_requested: std::collections::HashSet::new(),
            pull_acting: false,
            pull_comment_sent: false,
            confirm_abandon: None,
            new_pull: None,
            new_pull_seq: 0,
            compare: None,
            compare_requested: std::collections::HashSet::new(),
            pull_created: false,
            open_run: None,
            run_follow: None,
            list_follow: None,
            pipeline_branch: None,
            pipeline_watch: None,
            pipeline_gate: None,
            open_azure_pull: None,
            azure_comment_sent: false,
            azure_pull_requested: std::collections::HashSet::new(),
            confirm_azure_abandon: None,
            new_pull_requested: std::env::var("WARP_STATION_NEW_PULL").as_deref() == Ok("1"),
            pending_pull_advance: None,
            closed_requested: std::collections::HashSet::new(),
            closed_failed: std::collections::HashSet::new(),
            wand_busy: None,
            wand_approval: None,
            wand_id: None,
            wand_auto_commit: false,
            wand_commits: std::collections::HashMap::new(),
            wand_repo: None,
            wand_error: None,
            commit_message_draft: None,
            commit_message_clear: false,
            readme_draft: None,
            new_pull_description_draft: None,
            wand_drafts: std::collections::HashMap::new(),
            wand_queue: std::collections::VecDeque::new(),
            ai_tag_busy: std::collections::HashSet::new(),
            bulk_tags: None,
            harnesses,
            harness_states: Vec::new(),
            catalog,
            template_loaded: None,
            summary_busy: false,
            warp_connected: false,
            warp_running: std::collections::HashMap::new(),
            worktrees: std::collections::HashMap::new(),
            worktree_removal: None,
            notices: Notices::default(),
            global_search: Vec::new(),
            // E2E hook: WARP_STATION_NOTES=1 opens Notes (warp-notes) on launch
            notes_requested: std::env::var("WARP_STATION_NOTES").as_deref() == Ok("1"),
            notes_open: None,
            flow: warp_station_core::flow::load_cache(),
            flow_cache_path: Some(warp_station_core::flow::cache_path()),
            // E2E hook: WARP_STATION_SHEET=<tab> opens that detail tab on launch
            detail_tab: std::env::var("WARP_STATION_SHEET")
                .ok()
                .and_then(|tab| WorkspaceTab::parse(&tab))
                .unwrap_or_default(),
            web_changes_file: None,
            web_history_commit: None,
            web_history_file: None,
            repo_tabs: Vec::new(),
            pending_tabs: Vec::new(),
            pending_views: std::collections::HashMap::new(),
            pending_open_tab: None,
            pending_selection: None,
            list_width: None,
            pane_widths: std::collections::BTreeMap::new(),
            pane_width: f32::MAX,
            active_repo_tab: None,
            home_repo: None,
            home_tab: WorkspaceTab::default(),
            commit_details: None,
            commit_file_patches: Vec::new(),
            embedded_commit_patches: Vec::new(),
            next_activity_refresh: None,
            activity_order: std::collections::HashMap::new(),
            activity_seq: 0,
            refresh_pending: false,
            github_landed_at: std::collections::HashMap::new(),
            azure_landed_at: std::collections::HashMap::new(),
            github_in_flight: std::collections::HashSet::new(),
            azure_in_flight: std::collections::HashSet::new(),
            github_recheck: std::collections::HashSet::new(),
            azure_recheck: std::collections::HashSet::new(),
            status_floor: std::collections::HashMap::new(),
            sweep_github_pending: std::collections::HashSet::new(),
            sweep_azure_pending: std::collections::HashSet::new(),
            activity_sweep_active: false,
            models_refresh_requested: None,
            window_focused: None,
            next_auto_refresh: None,
            focus_requested: false,
            cache_generation: 0,
            run_id_seq: 0,
            bulk_tag_seq: 0,
            selection_generation: 0,
            tags_cache: Vec::new(),
            list_version: 0,
            search_generation: 0,
            global_search_pending: false,
            code_search_hits: Vec::new(),
            code_search_generation: 0,
            code_searching: false,
            dropped_net_commands: std::sync::atomic::AtomicU64::new(0),
        };

        // Settings own the repo tags; the cache only carries regenerable
        // status.
        let settings_tags = store.settings.get().repos.repo_tags;
        for repo in &mut store.repos {
            repo.tags = settings_tags
                .get(&repo.folder_path.to_string_lossy().to_string())
                .cloned()
                .unwrap_or_default();
        }
        store.pending_tabs = store.settings().repos.repo_tabs.unwrap_or_default();
        // the rest of the last run's arrangement waits for its repos to land:
        // each tab's resting view, the on-screen tab and the selected row
        // resolve in ensure_row_selected as the scan names them
        store.pending_views = app_settings
            .repos
            .tab_views
            .iter()
            .flatten()
            .filter_map(|view| WorkspaceTab::parse(&view.tab).map(|tab| (view.folder.clone(), tab)))
            .collect();
        store.pending_open_tab = app_settings.repos.open_tab.clone();
        store.pending_selection = app_settings.repos.selected_repo.clone();
        if let Some(view) = &app_settings.repos.home_view {
            store.home_repo = (!view.folder.trim().is_empty()).then(|| view.folder.clone());
            store.home_tab = WorkspaceTab::parse(&view.tab).unwrap_or_default();
            // nothing is open yet, so the detail pane rests where the
            // Repositories tab left it
            store.detail_tab = store.home_tab;
        }
        store.reproject();
        // Package-backed plugin state: the installed list comes from the shared
        // registry, activation from settings. Reading it here never starts a
        // process (a session starts lazily on its first request).
        store.refresh_plugins();
        // Cache first for instant labels. The scan is a filesystem walk
        // (milliseconds) and goes out first. The first full GitHub/Azure
        // sweep is due now but waits for a focused window: the beat runs it
        // once a window is active, so a minimized launch sends no network
        // fall pass before the user looks at it.
        store.next_activity_refresh = Some(std::time::Instant::now());
        store.kick_scan(&app_settings);

        // E2E hook: WARP_STATION_SELECT=<index-or-name-substring> picks the repo the
        // app opens on, so automation can verify the workspace surfaces
        if let Ok(pattern) = std::env::var("WARP_STATION_SELECT")
            && let Some(entry) = store
                .repos
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(&pattern))
                .or_else(|| {
                    store
                        .repos
                        .get(pattern.parse::<usize>().unwrap_or(usize::MAX))
                })
        {
            let folder = entry.folder_path.to_string_lossy().to_string();
            // the hook is an explicit ask: it outranks the restored selection
            store.pending_selection = None;
            store.pending_open_tab = None;
            store.load_repo_workspace(&folder);
            store.selected_repo = Some(folder);
        }
        // Notes stay closed until the user asks for them (titlebar button,
        // repo-row note icon, tools menu, or a global-search hit).
        store
    }

    /// A probe's store: no flow records and no path to write them to, so a
    /// headless test never reads or rewrites the owner's `cache/flow.json`.
    pub fn without_flow_cache(mut self) -> Self {
        self.flow = Default::default();
        self.flow_cache_path = None;
        self
    }

    pub fn settings(&self) -> AppSettings {
        self.settings.get()
    }

    /// Read one value out of the settings without cloning the whole graph.
    /// Tick and render hot paths use this; mutations still go through
    /// [`Self::update_settings`].
    pub fn settings_with<R>(&self, read: impl FnOnce(&AppSettings) -> R) -> R {
        self.settings.with(read)
    }

    /// Hands one command to the net worker. A closed channel means the worker
    /// thread is gone (a panic or a shutdown), and every feature behind it —
    /// git verbs, the platform passes, the pipelines follow — would otherwise
    /// sit still with no trace of why. Log the first drop at `warn!` and count
    /// the rest, so the log names the cause once instead of once per click.
    ///
    /// On success this is byte-for-byte the old bare `send_blocking` call: the
    /// command is queued and the call returns, with no read of its result.
    fn send_net(&self, command: NetCommand) {
        if let Err(err) = self.net.send_blocking(command) {
            let dropped = self
                .dropped_net_commands
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            if dropped == 1 {
                tracing::warn!("net worker is gone; command dropped: {err}");
            } else {
                tracing::debug!("net worker still gone; {dropped} commands dropped so far");
            }
        }
    }

    /// The Changes pane's persisted diff layout.
    pub fn diff_view(&self) -> DiffViewMode {
        self.settings().changes.diff_view
    }

    /// Persist the Changes pane's diff layout; the view repaints itself.
    pub fn set_diff_view(&mut self, mode: DiffViewMode) {
        self.update_settings(|s| s.changes.diff_view = mode);
    }

    /// Whether the Changes diff wraps long rows.
    pub fn diff_wrap(&self) -> bool {
        self.settings().changes.diff_wrap
    }

    /// Persist the word-wrap choice; the view repaints itself.
    pub fn set_diff_wrap(&mut self, wrap: bool) {
        self.update_settings(|s| s.changes.diff_wrap = wrap);
    }

    /// Whether every file list draws its tree; off is the flat list.
    pub fn tree_view(&self) -> bool {
        self.settings().files.tree_view
    }

    /// Persist the file-list view; every file list repaints itself on its next
    /// draw, because they all read this one switch.
    pub fn set_tree_view(&mut self, tree: bool) {
        self.update_settings(|s| s.files.tree_view = tree);
    }

    // ---- derived-cache change tokens + guarded snapshots ----

    pub fn changes(&self) -> Option<&warp_station_core::model::GitChangeSnapshot> {
        self.changes.as_ref()
    }

    pub fn changes_generation(&self) -> u64 {
        self.changes_generation
    }

    /// The tip commit's subject, or `None` in a repository with no commits.
    /// The Changes card reads it to decide whether Amend is offered and what
    /// it would rewrite; it comes off the already-loaded recent list, so a
    /// render never spawns `git log`.
    pub fn head_commit_message(&self) -> Option<String> {
        self.recent_commits
            .first()
            .map(|commit| commit.subject.clone())
            .filter(|subject| !subject.is_empty())
    }

    /// Whether `hash` is the branch's tip, so the drill-down only offers the
    /// verbs that rewrite it where they mean what they say. The subject is
    /// not enough on its own: two commits can share one.
    pub fn is_head_commit(&self, hash: &str) -> bool {
        self.recent_commits
            .first()
            .is_some_and(|commit| commit.hash == hash)
    }

    /// Replaces the change snapshot, bumping the generation views cache
    /// against (the direct field is private for that reason).
    pub fn set_changes(&mut self, snapshot: Option<warp_station_core::model::GitChangeSnapshot>) {
        self.changes = snapshot;
        self.changes_generation += 1;
    }

    /// Records what the Changes and History views are showing so the
    /// repo-level web links resolve against the same selection at click time.
    /// The views own these selections; this copy changes no view state.
    pub fn set_web_selection(
        &mut self,
        changes_file: Option<String>,
        history_commit: Option<String>,
        history_file: Option<String>,
    ) {
        self.web_changes_file = changes_file;
        self.web_history_commit = history_commit;
        self.web_history_file = history_file;
    }

    pub fn history(&self) -> &[warp_station_core::model::GitCommitInfo] {
        &self.history
    }

    pub fn history_generation(&self) -> u64 {
        self.history_generation
    }

    /// True once a history pass for the selected repo has answered — with
    /// commits or with none. Cleared when a pass starts and on repo switch.
    pub fn history_loaded(&self) -> bool {
        self.history_loaded
    }

    /// Marks the next history answer as in flight: the tab's empty list says
    /// "Loading history…" again instead of "no commits".
    pub fn start_history_pass(&mut self) {
        self.history_loaded = false;
    }

    pub fn set_history(&mut self, commits: Vec<warp_station_core::model::GitCommitInfo>) {
        self.history = commits;
        self.history_generation += 1;
    }

    /// Persist a settings change and report a failed write to the caller.
    ///
    /// Ordinary page autosaves may log and carry on through
    /// [`Self::update_settings`], but an action whose success is reported to
    /// the user (plugin activation, Add plugin) must be able to roll back
    /// against a write that did not land.
    pub fn try_update_settings(&self, mutate: impl FnOnce(&mut AppSettings)) -> Result<(), String> {
        self.settings
            .update(mutate)
            .map(|_| ())
            .map_err(|err| format!("{err:#}"))
    }

    pub fn update_settings(&self, mutate: impl FnOnce(&mut AppSettings)) {
        if let Err(err) = self.try_update_settings(mutate) {
            tracing::warn!("could not save settings: {err}");
        }
    }

    /// How many commands the palette remembers. Ten is a screenful and a
    /// half: long enough that the rows a person runs stay up top, short
    /// enough that a settings file never grows into a log.
    const PALETTE_RECENT_LIMIT: usize = 10;

    /// Records that the palette ran a command, so the next open leads with it.
    /// A command already in the list moves to the front rather than appearing
    /// twice, and the tail falls off at the limit.
    pub fn note_palette_command(&mut self, id: &str, cx: &mut Context<Self>) {
        let limit = Self::PALETTE_RECENT_LIMIT;
        self.update_settings(|settings| {
            settings.palette.recent.retain(|entry| entry != id);
            settings.palette.recent.insert(0, id.to_string());
            settings.palette.recent.truncate(limit);
        });
        cx.notify();
    }

    pub fn kick_scan(&mut self, settings: &AppSettings) {
        self.scan_auto = false;
        self.scanning = true;
        self.begin_activity("refresh");
        self.send_net(NetCommand::Scan {
            settings: settings.repos.clone(),
        });
    }

    /// The automatic refresh pass's scan: its settle does not probe the whole
    /// list. The selected repo's status rides the workspace read kicked by
    /// `refresh_active_tab`; only repos that never had a status probe stay in
    /// the settle's `ProbeAll`.
    fn kick_auto_scan(&mut self, settings: &AppSettings) {
        self.scan_auto = true;
        self.scanning = true;
        self.begin_activity("refresh");
        self.send_net(NetCommand::Scan {
            settings: settings.repos.clone(),
        });
    }

    /// The repository page's Refresh button: one local scan of the configured
    /// listing roots plus the eager GitHub/Azure set, so the list, its status
    /// badges and the activity counts all refresh without running a
    /// `git fetch`. The selected repository's worktrees re-read with it, like
    /// the automatic pass does: the listing follows the repository, not the tab
    /// on screen, so a hidden Worktrees tab is fresh when it is opened.
    /// The eager set (favorites + the selected repo) re-asks even when its
    /// snapshots are still inside [ACTIVITY_TTL]: an explicit ask outranks
    /// the clock. A press that lands while a scan is already in flight is
    /// remembered instead of dropped, and runs when that scan settles.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_inner(cx, true);
    }

    /// The refresh body: one local scan, the selected repository's worktree
    /// listing and the eager activity set. `force_activity` re-asks the eager
    /// set even inside its TTL.
    fn refresh_inner(&mut self, cx: &mut Context<Self>, force_activity: bool) {
        if self.scanning {
            // the local half is already on its way: remember this press so
            // its settle runs it, instead of swallowing the click
            self.refresh_pending = true;
            cx.notify();
            return;
        }
        let settings = self.settings();
        self.kick_scan(&settings);
        if let Some(folder) = self.selected_repo.clone() {
            self.kick_worktrees_force(&folder);
        }
        self.kick_eager_activity(force_activity);
        cx.notify();
    }

    pub fn on_net_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // One typed forwarder per feature: every state transition lives in its
        // domain's own `on_*_event`, so a change to the pull-request cache
        // touches that handler instead of a 1,300-line match. The dispatch is
        // exhaustive with no catch-all, so a new `UiEvent` fails to compile
        // until it is given a home.
        match event.group() {
            UiEventGroup::Scan => self.on_scan_event(event, cx),
            UiEventGroup::Changes => self.on_changes_event(event, cx),
            UiEventGroup::Merge => self.on_merge_event(event, cx),
            UiEventGroup::Activity => self.on_activity_event(event, cx),
            UiEventGroup::Pulls => self.on_pulls_event(event, cx),
            UiEventGroup::Pipeline => self.on_pipeline_event(event, cx),
            UiEventGroup::AzurePull => self.on_azure_pull_event(event, cx),
            UiEventGroup::Wand => self.on_wand_event(event, cx),
            UiEventGroup::Misc => self.on_misc_event(event, cx),
            UiEventGroup::Warp => self.on_warp_event(event, cx),
        }
    }

    /// The listing scan, the status pass, the dialogs' scans and the folder picker.
    fn on_scan_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Scan);
        match event {
            UiEvent::ScanSettled { scanned } => {
                let auto = self.scan_auto;
                self.scan_auto = false;
                // A repository is tagged when it first enters the list. One
                // already known keeps its tags verbatim; a rescan never adds,
                // retags or drops a tag (the user edits them from the Overview).
                let new_folders: Vec<std::path::PathBuf> = scanned
                    .iter()
                    .filter(|repo| {
                        !self.repos.iter().any(|known| {
                            warp_station_core::paths::same_folder_text(
                                &known.folder_path.to_string_lossy(),
                                &repo.folder_path.to_string_lossy(),
                            )
                        })
                    })
                    .map(|repo| repo.folder_path.clone())
                    .collect();
                // Merge into the live list, not into the snapshot the scan
                // was queued with: a status probe or a GitHub snapshot can
                // land while the scan waits behind a fetch or a `gh` sweep,
                // and replaying the older snapshot would blank the counts
                // they just filled.
                let (repos, _removed) = repo_store::merge_scan(&self.repos, &scanned);
                self.repos = repos;
                self.save_cache_now();
                self.list_version += 1;
                self.scanning = false;
                self.reproject();
                // Only the newly arrived folders get the opt-in AI README
                // pass; existing repositories are never touched by a scan.
                self.kick_auto_tags_for(&new_folders);
                // Explicit scans (launch, Refresh, registration) re-probe the
                // whole list so every row's badges are current. The automatic
                // pass already reloads the selected repo's status through its
                // workspace read; it probes only repos that never had one.
                let selected = self.selected_repo.clone();
                let folders: Vec<std::path::PathBuf> = self
                    .repos
                    .iter()
                    .filter(|repo| {
                        if repo.is_archived() {
                            return false;
                        }
                        if !auto {
                            return true;
                        }
                        let is_selected = selected.as_deref()
                            == Some(repo.folder_path.to_string_lossy().as_ref());
                        !is_selected && !repo.git_status_loaded
                    })
                    .map(|r| r.folder_path.clone())
                    .collect();
                if !folders.is_empty() {
                    self.send_net(NetCommand::ProbeAll { folders });
                }
                if std::mem::take(&mut self.refresh_pending) {
                    // a Refresh press arrived while this scan ran: run it now
                    // rather than losing the click. The kick keeps the same
                    // activity entry, so the panel row does not restart.
                    self.refresh_inner(cx, true);
                } else {
                    self.end_activity("refresh");
                }
                // the GitHub/Azure sweeps moved to the activity schedule and
                // the eager set; a scan settling no longer sweeps the list
                cx.notify();
            }
            UiEvent::StatusSettled { probes } => {
                self.apply_status_probes(probes, true, cx);
            }
            UiEvent::StatusProbed { probes } => {
                // A probe pass captured its epoch when it started. Keep only
                // probes newer than what the folder has already reached; an
                // older pass landing late must not overwrite a mutation's
                // fresh status or a newer pass's answer.
                let mut accepted = Vec::with_capacity(probes.len());
                for (probe, capture) in probes {
                    let floor = self
                        .status_floor
                        .get(&probe.folder_path)
                        .copied()
                        .unwrap_or(0);
                    if capture > floor {
                        self.status_floor.insert(probe.folder_path.clone(), capture);
                        accepted.push(probe);
                    }
                }
                self.apply_status_probes(accepted, false, cx);
            }
            UiEvent::DeepScanSettled { found, .. } => {
                self.deep_scan_result = Some(found);
                cx.notify();
            }
            UiEvent::CloneSettled {
                parent_dir,
                name,
                result,
                ..
            } => {
                self.end_activity(&format!("clone:{name}"));
                self.cloning.retain(|cloning| cloning != &name);
                self.clone_result = Some((parent_dir, name, result));
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// Applies one batch of status probes. `authoritative` marks a workspace
    /// read (selection, refresh, a git action's own settle): it always wins
    /// and raises the folder's floor, so a background pass captured earlier
    /// cannot overwrite it when that pass lands later. A user git action
    /// still owns the truth while it is running, for either kind of probe.
    fn apply_status_probes(
        &mut self,
        probes: Vec<warp_station_core::repo_store::StatusProbe>,
        authoritative: bool,
        cx: &mut Context<Self>,
    ) {
        let by_folder = self.repo_index_by_folder();
        // A user git action owns the truth until its own probe lands: now
        // that passes run off the command loop, a background probe can have
        // read mid-mutation (audit B1). The merge flags are guarded by the
        // same rule so a stale probe cannot flip the rail item either.
        let probes: Vec<&warp_station_core::repo_store::StatusProbe> = probes
            .iter()
            .filter(|probe| !self.git_jobs.contains_key(&probe.folder_path))
            .collect();
        // the probes carry the stopped-operation flag; a pass may be one
        // repository (a merge action re-probes its own), so each answer
        // replaces only its folder and no other flag is lost
        for probe in &probes {
            match probe.merge {
                Some(operation) => {
                    self.merge_ops.insert(probe.folder_path.clone(), operation);
                }
                None => {
                    self.merge_ops.remove(&probe.folder_path);
                }
            }
            if probe.conflicts {
                self.conflict_repos.insert(probe.folder_path.clone());
            } else {
                self.conflict_repos.remove(&probe.folder_path);
            }
        }
        // a repository that left the list (archived, removed) must not keep a
        // rail item alive
        self.merge_ops
            .retain(|folder, _| by_folder.contains_key(folder));
        self.conflict_repos
            .retain(|folder| by_folder.contains_key(folder));
        // the source label belongs to conflicts that still exist; a resolved
        // or externally cleared conflict drops it
        self.stash_conflicts
            .retain(|folder, _| self.conflict_repos.contains(folder));
        // a Merge action that stopped, or a stash verb that conflicted, opens
        // the resolver once the probe confirms a conflict session
        if let Some(folder) = self.merge_after.clone()
            && probes.iter().any(|probe| probe.folder_path == folder)
        {
            self.merge_after = None;
            if self.selected_repo.as_deref() == Some(folder.as_str())
                && self.resolver_present(&folder)
            {
                // the answer must be read afresh: an older session for the
                // same folder predates this verb's conflicts
                self.merge_loaded_for = None;
                self.merge = None;
                self.merge_folder = Some(folder);
                self.open_merge_editor(cx);
            }
        }
        // drop a loaded session whose conflicts ended (or vanished)
        if let Some(folder) = self.merge_loaded_for.clone()
            && !self.resolver_present(&folder)
        {
            self.merge = None;
            self.merge_loaded_for = None;
            self.merge_folder = None;
            self.merge_loading = false;
            self.merge_editor_open = false;
            self.merge_generation = self.merge_generation.wrapping_add(1);
        }
        let mut applied = false;
        let mut applied_folders = Vec::new();
        for probe in &probes {
            if let Some(&ix) = by_folder.get(&probe.folder_path) {
                repo_store::apply_status_probe(&mut self.repos[ix], probe);
                applied = true;
                applied_folders.push(probe.folder_path.clone());
            }
        }
        if authoritative && !applied_folders.is_empty() {
            let epoch = crate::net::advance_status_epoch();
            for folder in applied_folders {
                self.status_floor.insert(folder, epoch);
            }
        }
        // the cache carries the last known counts: keep it in step with the
        // probes so the next launch paints them at once
        if applied {
            self.persist_cache_soon(cx);
            self.maybe_advance_pull_after_push(cx);
        }
        self.reproject();
        cx.notify();
    }

    /// A mutation completed for `folder`: any background status pass that
    /// started before this point predates it and must be dropped.
    fn advance_status_floor(&mut self, folder: &str) {
        let epoch = crate::net::advance_status_epoch();
        self.status_floor.insert(folder.to_string(), epoch);
    }

    /// The Changes and History tabs: the shared load, the patch reads and the git verbs' settle.
    fn on_changes_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Changes);
        match event {
            UiEvent::ChangesLoaded {
                folder,
                snapshot,
                branches,
                base_branch,
                recent,
                stashes,
            } => {
                self.settle_panel_refresh(&folder);
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    self.set_changes(snapshot);
                    self.changes_loaded_for = Some(folder);
                    self.branches = branches;
                    self.base_branch = base_branch;
                    if !recent.is_empty() {
                        self.recent_commits = recent;
                    }
                    let hashes: std::collections::HashSet<String> =
                        stashes.iter().map(|entry| entry.hash.clone()).collect();
                    self.stashes = stashes;
                    self.stashes_generation = self.stashes_generation.wrapping_add(1);
                    self.stash_summaries.retain(|hash, _| hashes.contains(hash));
                    if self
                        .stash_details_for
                        .as_ref()
                        .is_some_and(|hash| !hashes.contains(hash))
                    {
                        self.stash_details = None;
                        self.stash_details_for = None;
                    }
                    self.stash_file_patches.retain(|(key, _)| {
                        key.split_once('|')
                            .is_some_and(|(hash, _)| hashes.contains(hash))
                    });
                }
                cx.notify();
            }
            UiEvent::ChangePatchLoaded {
                folder,
                path,
                staged,
                patch,
            } => {
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    self.change_patch_result = Some((path, staged, patch));
                }
                cx.notify();
            }
            UiEvent::HistoryLoaded {
                folder,
                commits,
                unpushed,
            } => {
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    self.set_history(commits);
                    self.unpushed = unpushed;
                    self.history_loaded = true;
                }
                cx.notify();
            }
            UiEvent::CommitDetailsLoaded { folder, details } => {
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    self.commit_details = details.map(std::sync::Arc::new);
                }
                cx.notify();
            }
            UiEvent::CommitFilePatchLoaded {
                folder,
                hash,
                path,
                patch,
            } => {
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    let key = format!("{hash}|{path}");
                    self.embedded_commit_patches
                        .push((key.clone(), patch.clone()));
                    self.commit_file_patches.push((key, patch));
                }
                cx.notify();
            }
            UiEvent::StashSummariesLoaded { folder, summaries } => {
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    let hashes: std::collections::HashSet<&str> = self
                        .stashes
                        .iter()
                        .map(|entry| entry.hash.as_str())
                        .collect();
                    for summary in summaries {
                        if hashes.contains(summary.hash.as_str()) {
                            self.stash_summaries.insert(summary.hash.clone(), summary);
                        }
                    }
                }
                cx.notify();
            }
            UiEvent::StashDetailsLoaded {
                folder,
                hash,
                details,
            } => {
                if self.selected_repo.as_deref() == Some(folder.as_str())
                    && self.stashes.iter().any(|entry| entry.hash == hash)
                {
                    self.stash_details_for = Some(hash);
                    self.stash_details = details.map(std::sync::Arc::new);
                }
                cx.notify();
            }
            UiEvent::StashFilePatchLoaded {
                folder,
                hash,
                path,
                patch,
            } => {
                if self.selected_repo.as_deref() == Some(folder.as_str())
                    && self.stashes.iter().any(|entry| entry.hash == hash)
                {
                    self.stash_file_patches
                        .push((format!("{hash}|{path}"), patch));
                }
                cx.notify();
            }
            UiEvent::DiscardCaptured { folder, capture } => {
                // the capture rides just ahead of the discard's GitDone; the
                // success toast takes it when it arrives
                self.discard_capture = Some((folder, capture));
                cx.notify();
            }
            UiEvent::GitDone {
                folder,
                label,
                ok,
                error,
                conflicts,
                commit_hash,
                detail,
            } => {
                self.end_activity(&format!("git:{folder}"));
                self.git_jobs.remove(&folder);
                // The git action changed this repo: a probe pass that began
                // before it settled must not land on top of the fresh read
                // the action's own settle is about to send.
                self.advance_status_floor(&folder);
                // The History list and its unpushed markers are not part of
                // the action's Changes reload: if History is on screen or
                // already loaded, re-read it so a commit/push/fetch is
                // reflected without waiting for a tab switch.
                let history_may_change = matches!(
                    label,
                    "commit"
                        | "amend"
                        | "commit and push"
                        | "undo commit"
                        | "checkout"
                        | "fetch"
                        | "pull"
                        | "push"
                        | "publish"
                        | "sync"
                        | "revert"
                        | "merge"
                        | "create branch"
                        | "delete branch"
                );
                if history_may_change
                    && self.selected_repo.as_deref() == Some(folder.as_str())
                    && (self.detail_tab == WorkspaceTab::History || self.history_loaded)
                {
                    self.start_history_pass();
                    self.send_net(NetCommand::LoadHistory {
                        folder: std::path::PathBuf::from(&folder),
                    });
                }
                // the commit a Generate & Commit run fired, if this is its
                // answer: its message must not be counted as a typed one
                let wand_message = if label == "commit" {
                    self.wand_commits.remove(&folder)
                } else {
                    None
                };
                if ok {
                    self.show_finished(folder.clone(), label, cx);
                }
                let name = self
                    .repos
                    .iter()
                    .find(|r| r.folder_path.to_string_lossy() == folder)
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| folder.clone());
                if !ok {
                    let err = error.unwrap_or_else(|| "git rejected it".into());
                    tracing::warn!("git {label} failed in {folder}: {err}");
                    if matches!(label, "discard" | "discard staged" | "discard unstaged") {
                        self.discard_capture
                            .take_if(|(captured, _)| captured.as_str() == folder.as_str());
                    }
                    // A stash verb that stopped on conflicts is not a generic
                    // failure: name the files, say the stash was kept, and
                    // hand the user the resolver (immediately when this repo
                    // is on screen, via the toast action otherwise).
                    let stash_conflict =
                        !conflicts.is_empty() && matches!(label, "stash apply" | "stash pop");
                    if stash_conflict {
                        let reference = detail.as_deref().unwrap_or("the stash");
                        let shown = conflicts
                            .iter()
                            .take(3)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ");
                        let more = conflicts.len().saturating_sub(3);
                        let files = if more > 0 {
                            format!("{shown} and {more} more")
                        } else {
                            shown
                        };
                        let plural = if conflicts.len() == 1 { "" } else { "s" };
                        let verb = if label == "stash pop" {
                            "Restored"
                        } else {
                            "Applied"
                        };
                        let message = format!(
                            "{verb} {reference} with {} conflict{plural} in {name}: {files} — the stash is still listed",
                            conflicts.len()
                        );
                        self.stash_conflicts.insert(
                            folder.clone(),
                            StashConflict {
                                label: if label == "stash pop" {
                                    "Stash pop"
                                } else {
                                    "Stash apply"
                                },
                                reference: reference.to_string(),
                            },
                        );
                        if self.selected_repo.as_deref() == Some(folder.as_str()) {
                            // the probe that follows this event opens the
                            // resolver on the conflicts it reports
                            self.merge_loaded_for = None;
                            self.merge = None;
                            self.merge_folder = Some(folder.clone());
                            self.merge_after = Some(folder.clone());
                            self.notify_error(message);
                        } else {
                            self.notify_action(
                                NoticeKind::Error,
                                message,
                                NoticeAction::OpenConflicts {
                                    folder: folder.clone(),
                                },
                            );
                        }
                    } else {
                        match blocked_by_local_changes(&capitalized_label(label), &name, &err) {
                            Some(message) => self.notify_error(message),
                            None => self.notify_error(format!(
                                "{} failed for {}: {err}",
                                capitalized_label(label),
                                name
                            )),
                        }
                    }
                    // nothing was committed: keep the generated message for
                    // its repo instead of losing it
                    if let Some(message) = wand_message {
                        if self.selected_repo.as_deref() == Some(folder.as_str()) {
                            // the box is on screen: hand it straight back
                            self.commit_message_draft = Some(message);
                        } else {
                            self.wand_drafts.insert(
                                folder.clone(),
                                WandDraft {
                                    kind: WandKind::Commit,
                                    text: message,
                                },
                            );
                        }
                        self.notify_info(format!("Commit message ready for {name}"));
                    }
                } else {
                    // commit-and-push moves the branch too, so the flow's
                    // push steps follow it exactly as they follow a push
                    if matches!(label, "push" | "publish" | "commit and push") {
                        self.arm_pull_advance(&folder);
                        self.note_flow_push(&folder);
                    }
                    let discard_undo =
                        if matches!(label, "discard" | "discard staged" | "discard unstaged") {
                            self.discard_capture
                                .take_if(|(captured, _)| captured.as_str() == folder.as_str())
                                .map(|(_, capture)| capture)
                        } else {
                            None
                        };
                    if let Some(capture) = discard_undo {
                        self.notify_action(
                            NoticeKind::Success,
                            format!("Discarded the changes in {name}"),
                            NoticeAction::UndoDiscard {
                                folder: folder.clone(),
                                capture: Box::new(capture),
                            },
                        );
                    } else {
                        self.notify_success(match (label, commit_hash.as_deref()) {
                            ("commit", Some(hash)) => format!("Committed {hash} to {name}"),
                            ("amend", Some(hash)) => format!("Amended {hash} in {name}"),
                            ("commit and push", Some(hash)) => {
                                format!("Committed {hash} and pushed {name}")
                            }
                            ("undo commit", _) => {
                                format!(
                                    "Took the last commit back in {name} — its changes are staged"
                                )
                            }
                            ("stash", _) => format!("Stashed the changes in {name}"),
                            ("stash pop", _) => format!(
                                "Restored {} in {name}",
                                detail.as_deref().unwrap_or("the stash")
                            ),
                            ("stash apply", _) => format!(
                                "Applied {} in {name}",
                                detail.as_deref().unwrap_or("the stash")
                            ),
                            ("stash drop", _) => format!(
                                "Dropped {} in {name}",
                                detail.as_deref().unwrap_or("the stash")
                            ),
                            ("fetch", _) => format!("Fetched {name}"),
                            ("pull", _) => format!("Pulled {name}"),
                            ("push", _) => format!("Pushed {name}"),
                            ("sync", _) => format!("Synced {name}"),
                            ("publish", _) => format!(
                                "Published {} — it tracks the remote",
                                detail.as_deref().unwrap_or(&name)
                            ),
                            ("checkout", _) => format!(
                                "Checked out {} in {name}",
                                detail.as_deref().unwrap_or(&name)
                            ),
                            ("create branch", _) => {
                                format!("Created {} in {name}", detail.as_deref().unwrap_or(&name))
                            }
                            ("delete branch", _) => {
                                format!("Deleted {} in {name}", detail.as_deref().unwrap_or(&name))
                            }
                            ("revert", _) => format!("Reverted in {name}"),
                            ("undo discard", _) => {
                                format!("Restored the discarded changes in {name}")
                            }
                            _ => format!("{label} ok"),
                        });
                    }
                    if let Some(hash) = commit_hash {
                        tracing::info!("committed {hash} in {folder}");
                    }
                    // an amend and a commit-and-push both consumed the box's
                    // message, so they clear it by the same rule a plain
                    // commit does
                    if matches!(label, "commit" | "amend" | "commit and push") {
                        // a store-fired commit never filled the box, so it
                        // must not empty a draft the user typed meanwhile
                        if wand_message.is_none()
                            && self.selected_repo.as_deref() == Some(folder.as_str())
                        {
                            self.commit_message_clear = true;
                        }
                        // the commit used the message: an older kept draft
                        // for the same repo is stale
                        if wand_message.is_some()
                            && self
                                .wand_drafts
                                .get(&folder)
                                .is_some_and(|draft| draft.kind == WandKind::Commit)
                        {
                            self.wand_drafts.remove(&folder);
                        }
                    }
                }
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The Merge page's session load and its verbs.
    fn on_merge_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Merge);
        match event {
            UiEvent::MergeLoaded { folder, session } => {
                if self.merge_loaded_for.as_deref() == Some(folder.as_str()) {
                    self.merge = session;
                    self.merge_loading = false;
                    self.merge_generation = self.merge_generation.wrapping_add(1);
                }
                cx.notify();
            }
            UiEvent::MergeActionDone {
                folder,
                error,
                action,
                operation,
                ..
            } => {
                self.merge_action_done(folder, error, action, operation, cx);
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The GitHub/Azure activity passes and the NuGet snapshot.
    fn on_activity_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Activity);
        match event {
            UiEvent::AzureSettled { items } => {
                let rechecked: Vec<String> = items
                    .iter()
                    .filter(|(folder, _)| self.azure_recheck.contains(folder))
                    .map(|(folder, _)| folder.clone())
                    .collect();
                self.settle_panel_refresh_for(&items);
                let by_folder = self.repo_index_by_folder();
                let mut counts_changed = false;
                for (folder, snapshot) in items {
                    self.azure_in_flight.remove(&folder);
                    self.sweep_azure_pending.remove(&folder);
                    // the freshness gate for the eager and open passes: a
                    // failed probe must not count as a fresh answer
                    if snapshot.available {
                        self.azure_landed_at
                            .insert(folder.clone(), std::time::Instant::now());
                        if let Some(&ix) = by_folder.get(&folder) {
                            let entry = &mut self.repos[ix];
                            let pulls = snapshot.pulls.len() as u32;
                            let work_items = snapshot.work_items.len() as u32;
                            if entry.azure_pull_count != pulls
                                || entry.azure_work_item_count != work_items
                            {
                                entry.azure_pull_count = pulls;
                                entry.azure_work_item_count = work_items;
                                counts_changed = true;
                            }
                        }
                    }
                    self.azure_by_folder.insert(folder, Arc::new(snapshot));
                }
                if self.activity_sweep_active
                    && self.sweep_github_pending.is_empty()
                    && self.sweep_azure_pending.is_empty()
                {
                    self.activity_sweep_active = false;
                    self.refresh_activity_schedule();
                }
                if counts_changed {
                    self.persist_cache_soon(cx);
                    // Only the projected rows read the counts; a settle that
                    // leaves every count unchanged has nothing to reproject.
                    self.reproject();
                }
                for folder in &rechecked {
                    self.azure_recheck.remove(folder);
                }
                for folder in rechecked {
                    self.kick_azure_pass(&[std::path::PathBuf::from(&folder)]);
                }
                cx.notify();
            }
            UiEvent::GitHubSettled { items } => {
                let rechecked: Vec<String> = items
                    .iter()
                    .filter(|(folder, _)| self.github_recheck.contains(folder))
                    .map(|(folder, _)| folder.clone())
                    .collect();
                self.settle_panel_refresh_for(&items);
                let by_folder = self.repo_index_by_folder();
                let mut counts_changed = false;
                for (folder, snapshot) in items {
                    self.github_in_flight.remove(&folder);
                    self.sweep_github_pending.remove(&folder);
                    // a failed probe is not a fresh answer: the rail keeps
                    // its last known counts, and the eager/open kick may
                    // retry at once instead of waiting out the TTL
                    if snapshot.available {
                        self.github_landed_at
                            .insert(folder.clone(), std::time::Instant::now());
                    }
                    if snapshot.available
                        && let Some(&ix) = by_folder.get(&folder)
                    {
                        let entry = &mut self.repos[ix];
                        let pulls = snapshot.pulls.len() as u32;
                        let issues = snapshot.issues.len() as u32;
                        if entry.github_pr_count != pulls || entry.github_issue_count != issues {
                            entry.github_pr_count = pulls;
                            entry.github_issue_count = issues;
                            counts_changed = true;
                        }
                    }
                    // the tab still records the failure, so it can offer a
                    // retry instead of showing stale pulls as current
                    self.github_by_folder.insert(folder, Arc::new(snapshot));
                }
                if self.activity_sweep_active
                    && self.sweep_github_pending.is_empty()
                    && self.sweep_azure_pending.is_empty()
                {
                    self.activity_sweep_active = false;
                    self.refresh_activity_schedule();
                }
                if counts_changed {
                    self.persist_cache_soon(cx);
                    self.reproject();
                }
                for folder in &rechecked {
                    self.github_recheck.remove(folder);
                }
                for folder in rechecked {
                    self.kick_github_pass(&[std::path::PathBuf::from(&folder)]);
                }
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The Pull requests and Issues workbench: the open detail, its patch caches and the create form.
    fn on_pulls_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Pulls);
        match event {
            UiEvent::GitHubDetailsLoaded { folder, details } => {
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    self.github_details = details;
                }
                cx.notify();
            }
            UiEvent::GitHubClosedLoaded {
                folder,
                pull_requests,
                items,
            } => {
                use warp_station_core::activity::{ActivityItem, ActivitySource};
                let key = (folder, pull_requests, ActivitySource::GitHub);
                match items {
                    Some(items) => {
                        self.closed_failed.remove(&key);
                        let rows: Vec<ActivityItem> =
                            items.iter().map(ActivityItem::of_github).collect();
                        self.closed.insert(key, Arc::new(rows));
                    }
                    None => {
                        // keep the guard so the tab does not re-ask every
                        // frame; the tab renders an error with Retry instead
                        self.closed_failed.insert(key);
                        self.notify_error("GitHub did not answer with the closed list");
                    }
                }
                cx.notify();
            }
            UiEvent::AzureClosedLoaded {
                folder,
                pull_requests,
                items,
            } => {
                use warp_station_core::activity::{ActivityItem, ActivityKind, ActivitySource};
                let key = (folder, pull_requests, ActivitySource::Azure);
                match items {
                    Some(items) => {
                        self.closed_failed.remove(&key);
                        let kind = if pull_requests {
                            ActivityKind::PullRequest
                        } else {
                            ActivityKind::Issue
                        };
                        let rows: Vec<ActivityItem> = items
                            .iter()
                            .map(|item| ActivityItem::of_azure(item, kind))
                            .collect();
                        self.closed.insert(key, Arc::new(rows));
                    }
                    None => {
                        self.closed_failed.insert(key);
                        self.notify_error("Azure DevOps did not answer with the closed list");
                    }
                }
                cx.notify();
            }
            UiEvent::GitHubPullLoaded {
                folder,
                number,
                pull,
            } => {
                if self
                    .open_pull
                    .as_ref()
                    .is_some_and(|open| open.folder == folder && open.item.number == number)
                {
                    let open = Arc::make_mut(self.open_pull.as_mut().expect("open pull checked"));
                    open.failed = pull.is_none();
                    if let Some(pull) = pull {
                        open.pull = Some(*pull);
                    }
                }
                let flow_pull = self
                    .open_pull
                    .as_ref()
                    .filter(|open| open.folder == folder && open.item.number == number)
                    .and_then(|open| open.pull.as_ref())
                    .map(|pull| FlowPull {
                        source: warp_station_core::activity::ActivitySource::GitHub,
                        number: pull.number,
                        title: pull.title.clone(),
                        state: match pull.state.as_str() {
                            "MERGED" => FlowPullState::Merged,
                            "CLOSED" => FlowPullState::Closed,
                            _ => FlowPullState::Open,
                        },
                        head: pull.head_ref_name.clone(),
                        target: pull.base_ref_name.clone(),
                        url: (!pull.url.is_empty()).then(|| pull.url.clone()),
                        merged_at: pull.merged_at.clone(),
                    });
                if let Some(pull) = flow_pull {
                    self.note_flow_pull(&folder, pull);
                }
                cx.notify();
            }
            UiEvent::GitHubMerged {
                folder,
                number,
                result,
            } => {
                if self
                    .open_pull
                    .as_ref()
                    .is_some_and(|open| open.folder == folder && open.item.number == number)
                {
                    Arc::make_mut(self.open_pull.as_mut().expect("open pull checked")).merging =
                        false;
                }
                match result {
                    Ok(()) => {
                        // the merge target, before the reload can replace the
                        // open pull: the run it starts lands on this branch
                        let (merge_target, merge_head, merge_time) = self
                            .open_pull
                            .as_ref()
                            .map(|open| {
                                let pull = open.pull.as_ref();
                                (
                                    pull.map(|pull| pull.base_ref_name.clone())
                                        .or_else(|| open.item.base_ref_name.clone()),
                                    pull.map(|pull| pull.head_ref_name.clone())
                                        .or_else(|| open.item.head_ref_name.clone()),
                                    pull.and_then(|pull| pull.merged_at.clone()),
                                )
                            })
                            .unwrap_or_default();
                        self.notify_success(format!("Merged #{number}"));
                        self.reload_open_pull();
                        self.kick_github_pass_force(&[std::path::PathBuf::from(&folder)]);
                        self.forget_closed(&folder, true);
                        self.note_flow_merge(
                            &folder,
                            merge_head.as_deref().unwrap_or_default(),
                            merge_target.as_deref().unwrap_or_default(),
                            warp_station_core::activity::ActivitySource::GitHub,
                            number,
                            merge_time.clone(),
                        );
                        if self.selected_repo.as_deref() == Some(folder.as_str()) {
                            self.maybe_watch_pipelines_after_merge(
                                merge_target,
                                Some(chrono::Local::now() - chrono::Duration::minutes(2)),
                                cx,
                            );
                        }
                    }
                    Err(err) if err.is_empty() => {
                        self.notify_error(format!("Could not merge #{number}"));
                    }
                    Err(err) => self.notify_error(err),
                }
                cx.notify();
            }
            UiEvent::GitHubIssueLoaded {
                folder,
                number,
                issue,
            } => {
                if let Some(open) = self
                    .open_issue
                    .as_mut()
                    .filter(|open| open.folder == folder && open.item.number == number)
                {
                    open.failed = issue.is_none();
                    if let Some(issue) = issue {
                        open.issue = Some(*issue);
                    }
                }
                cx.notify();
            }
            UiEvent::GitHubPullDiffLoaded {
                folder,
                number,
                files,
            } => {
                // the answer belongs to the (folder, number) pair that asked:
                // a reopened PR of the same number in another repository must
                // not take this patch, and a same-repo reopen must not read a
                // previous view's rows
                if self
                    .open_pull
                    .as_ref()
                    .is_some_and(|open| open.folder == folder && open.item.number == number)
                {
                    self.pull_diff.insert((folder, number), files);
                }
                cx.notify();
            }
            UiEvent::GitHubPullCommitFilesLoaded { folder, sha, files } => {
                if self
                    .open_pull
                    .as_ref()
                    .is_some_and(|open| open.folder == folder)
                {
                    self.pull_commit_files.insert((folder, sha), files);
                }
                cx.notify();
            }
            UiEvent::GitHubPullActed {
                folder,
                number,
                action,
                result,
            } => {
                self.pull_acting = false;
                match result {
                    Ok(()) => {
                        if matches!(action, warp_station_core::github::PullAction::Comment(_)) {
                            self.pull_comment_sent = true;
                        }
                        self.notify_success(action.done_word(number));
                        if self
                            .open_pull
                            .as_ref()
                            .is_some_and(|open| open.folder == folder && open.item.number == number)
                        {
                            self.reload_open_pull();
                        }
                        // the row may have moved between the open and closed
                        // lists, and the repo's counts changed with it
                        self.kick_github_pass_force(&[std::path::PathBuf::from(&folder)]);
                        self.forget_closed(&folder, true);
                    }
                    Err(err) if err.is_empty() => {
                        self.notify_error("GitHub did not answer the pull request".to_string());
                    }
                    Err(err) => self.notify_error(err),
                }
                cx.notify();
            }
            UiEvent::GithubAssigneesLoaded { folder, assignees } => {
                self.github_assignees_loading.remove(&folder);
                self.github_assignees.insert(folder, assignees);
                cx.notify();
            }
            UiEvent::AzureUsersLoaded { folder, users } => {
                self.azure_users_loading.remove(&folder);
                match users {
                    Some(users) => {
                        self.azure_users_failed.remove(&folder);
                        self.azure_users.insert(folder, users);
                    }
                    None => {
                        self.azure_users_failed.insert(folder);
                    }
                }
                cx.notify();
            }
            UiEvent::TipMessageLoaded {
                folder,
                seq,
                subject,
                body,
            } => {
                if self.selected_repo.as_deref() == Some(folder.as_str())
                    && let Some(form) = self.new_pull.as_mut().filter(|form| form.seq == seq)
                {
                    if form.prefill_title.trim().is_empty() {
                        form.prefill_title = subject;
                    }
                    form.prefill_body = body;
                }
                cx.notify();
            }
            UiEvent::CompareLoaded {
                folder,
                base,
                head,
                preview,
            } => {
                // the form may have moved on while the read ran; only the pair
                // it is showing is worth keeping
                let showing = self
                    .new_pull
                    .as_ref()
                    .is_some_and(|form| form.base.trim() == base && form.head.trim() == head);
                if showing && self.selected_repo.as_deref() == Some(folder.as_str()) {
                    self.compare = Some(((base, head), preview));
                }
                cx.notify();
            }
            UiEvent::GitHubPullCreated {
                folder,
                request,
                result,
            } => {
                if let Some(form) = self.new_pull.as_mut() {
                    form.creating = false;
                }
                match result {
                    Ok(number) => {
                        let url = self
                            .github_by_folder
                            .get(&folder)
                            .and_then(|snapshot| snapshot.url.clone())
                            .or_else(|| self.github_details.as_ref().and_then(|d| d.url.clone()))
                            .map(|url| format!("{url}/pull/{number}"))
                            .unwrap_or_default();
                        // the row the list and the pane both draw, before the
                        // full view answers
                        let item = warp_station_core::github::GitHubItem {
                            number,
                            title: request.title.clone(),
                            url,
                            head_ref_name: Some(request.head.clone()),
                            base_ref_name: Some(request.base.clone()),
                            is_draft: request.draft,
                            is_pull_request: true,
                            ..Default::default()
                        };
                        self.note_flow_pull(
                            &folder,
                            FlowPull {
                                source: warp_station_core::activity::ActivitySource::GitHub,
                                number,
                                title: request.title.clone(),
                                state: FlowPullState::Open,
                                head: request.head.clone(),
                                target: request.base.clone(),
                                url: (!item.url.is_empty()).then(|| item.url.clone()),
                                merged_at: None,
                            },
                        );
                        self.new_pull = None;
                        self.compare = None;
                        self.compare_requested.clear();
                        self.pull_created = true;
                        self.open_pull_request(item, cx);
                        self.notify_success(format!("Created #{number}"));
                        // the open list, the repo's counts and the pane all
                        // read from the pass
                        self.kick_github_pass_force(&[std::path::PathBuf::from(&folder)]);
                        self.forget_closed(&folder, true);
                    }
                    Err(err) => {
                        if let Some(form) = self.new_pull.as_mut() {
                            form.error = Some(if err.trim().is_empty() {
                                "GitHub did not answer.".to_string()
                            } else {
                                err
                            });
                        }
                    }
                }
                cx.notify();
            }
            UiEvent::AzurePullCreated {
                folder,
                request,
                result,
            } => {
                if let Some(form) = self.new_pull.as_mut() {
                    form.creating = false;
                }
                match result {
                    Ok(number) => {
                        let url = self
                            .azure_by_folder
                            .get(&folder)
                            .and_then(|snapshot| snapshot.url.clone())
                            .map(|url| {
                                format!("{}/pullrequest/{number}", url.trim_end_matches('/'))
                            })
                            .unwrap_or_default();
                        let item = warp_station_core::azure::AzureItem {
                            number,
                            title: request.title.clone(),
                            url,
                            state: Some("active".into()),
                            is_draft: request.draft,
                            source_ref_name: Some(format!("refs/heads/{}", request.head)),
                            target_ref_name: Some(format!("refs/heads/{}", request.base)),
                            ..Default::default()
                        };
                        self.note_flow_pull(
                            &folder,
                            FlowPull {
                                source: warp_station_core::activity::ActivitySource::Azure,
                                number,
                                title: request.title.clone(),
                                state: FlowPullState::Open,
                                head: request.head.clone(),
                                target: request.base.clone(),
                                url: (!item.url.is_empty()).then(|| item.url.clone()),
                                merged_at: None,
                            },
                        );
                        self.new_pull = None;
                        self.compare = None;
                        self.compare_requested.clear();
                        self.pull_created = true;
                        self.open_azure_pull(item, cx);
                        self.notify_success(format!("Created !{number}"));
                        self.kick_azure_pass_force(&[std::path::PathBuf::from(&folder)]);
                        self.forget_closed(&folder, true);
                    }
                    Err(err) => {
                        if let Some(form) = self.new_pull.as_mut() {
                            form.error = Some(if err.trim().is_empty() {
                                "Azure DevOps did not answer.".to_string()
                            } else {
                                err
                            });
                        }
                    }
                }
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The Pipelines tab: one run's detail and the recent-run lists.
    fn on_pipeline_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Pipeline);
        match event {
            UiEvent::GitHubRunDetailLoaded {
                folder,
                run_id,
                detail,
                budget,
            } => {
                self.apply_run_detail(
                    folder,
                    run_id,
                    warp_station_core::activity::ActivitySource::GitHub,
                    detail.map(|detail| *detail),
                    budget,
                    cx,
                );
            }
            UiEvent::AzureRunDetailLoaded {
                folder,
                build_id,
                detail,
                budget,
            } => {
                self.apply_run_detail(
                    folder,
                    build_id,
                    warp_station_core::activity::ActivitySource::Azure,
                    detail,
                    budget,
                    cx,
                );
            }
            UiEvent::GitHubRunsLoaded {
                folder,
                runs,
                budget,
            } => {
                // a failed call leaves the snapshot's list alone rather than
                // blanking rows the pass already filled
                if let Some(runs) = runs
                    && let Some(snapshot) = self.github_by_folder.get_mut(&folder)
                {
                    Arc::make_mut(snapshot).runs = runs;
                }
                self.resolve_pipeline_watch(cx);
                self.update_pipeline_gate(&folder, cx);
                self.park_list_follow(&folder, budget);
                cx.notify();
            }
            UiEvent::AzureRunsLoaded {
                folder,
                runs,
                budget,
            } => {
                if let Some(runs) = runs
                    && let Some(snapshot) = self.azure_by_folder.get_mut(&folder)
                {
                    Arc::make_mut(snapshot).pipelines = runs;
                }
                self.resolve_pipeline_watch(cx);
                self.update_pipeline_gate(&folder, cx);
                self.park_list_follow(&folder, budget);
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The Azure pull request workbench's detail, files, commits and diffs.
    fn on_azure_pull_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::AzurePull);
        match event {
            UiEvent::AzurePullLoaded {
                folder,
                number,
                detail,
            } => {
                if let Some(open) = self
                    .open_azure_pull
                    .as_mut()
                    .filter(|open| open.folder == folder && open.item.number == number)
                {
                    open.failed = detail.is_none();
                    if let Some(detail) = detail {
                        // the row's title and state ride the record once it is in
                        open.item.title = detail.pull.title.clone();
                        open.item.is_draft = detail.pull.is_draft;
                        open.detail = Some(*detail);
                    }
                }
                let flow_pull = self
                    .open_azure_pull
                    .as_ref()
                    .filter(|open| open.folder == folder && open.item.number == number)
                    .and_then(|open| open.detail.as_ref())
                    .map(|detail| {
                        let pull = &detail.pull;
                        FlowPull {
                            source: warp_station_core::activity::ActivitySource::Azure,
                            number: pull.number,
                            title: pull.title.clone(),
                            state: match pull.status.as_str() {
                                "completed" => FlowPullState::Merged,
                                "abandoned" => FlowPullState::Closed,
                                _ => FlowPullState::Open,
                            },
                            head: pull.source_branch(),
                            target: pull.target_branch(),
                            url: pull.url.clone(),
                            merged_at: pull.closed.clone(),
                        }
                    });
                if let Some(pull) = flow_pull {
                    self.note_flow_pull(&folder, pull);
                }
                cx.notify();
            }
            UiEvent::AzurePullFilesLoaded {
                folder,
                number,
                files,
            } => {
                if let Some(open) = self
                    .open_azure_pull
                    .as_mut()
                    .filter(|open| open.folder == folder && open.item.number == number)
                {
                    open.files = Some(files.unwrap_or_default());
                }
                cx.notify();
            }
            UiEvent::AzurePullCommitsLoaded {
                folder,
                number,
                commits,
            } => {
                if let Some(open) = self
                    .open_azure_pull
                    .as_mut()
                    .filter(|open| open.folder == folder && open.item.number == number)
                {
                    open.commits = Some(commits.unwrap_or_default());
                }
                cx.notify();
            }
            UiEvent::AzurePullFileDiffLoaded {
                folder,
                number,
                path,
                patch,
            } => {
                if let Some(open) = self
                    .open_azure_pull
                    .as_mut()
                    .filter(|open| open.folder == folder && open.item.number == number)
                {
                    open.diff = Some((path, patch));
                }
                cx.notify();
            }
            UiEvent::AzurePullActed {
                folder,
                number,
                action,
                result,
            } => {
                if let Some(open) = self.open_azure_pull.as_mut() {
                    open.acting = false;
                }
                match result {
                    Ok(()) => {
                        // a comment's composer empties only once its POST landed
                        if matches!(
                            action,
                            warp_station_core::azure::AzurePullAction::Comment { .. }
                        ) {
                            self.azure_comment_sent = true;
                        }
                        let done_word = action.done_word(number);
                        let completing =
                            matches!(action, warp_station_core::azure::AzurePullAction::Complete);
                        // the completion's run lands on the target branch; keep
                        // the pair before the record reload replaces the detail
                        let merge = completing
                            .then(|| {
                                self.open_azure_pull.as_ref().map(|open| {
                                    let detail = open.detail.as_ref().map(|detail| &detail.pull);
                                    let head = detail
                                        .map(|pull| pull.source_branch())
                                        .or_else(|| {
                                            open.item.source_ref_name.as_deref().map(|source| {
                                                source.trim_start_matches("refs/heads/").to_string()
                                            })
                                        })
                                        .unwrap_or_default();
                                    let target = detail
                                        .map(|pull| pull.target_branch())
                                        .or_else(|| {
                                            open.item.target_ref_name.as_deref().map(|target| {
                                                target.trim_start_matches("refs/heads/").to_string()
                                            })
                                        })
                                        .unwrap_or_default();
                                    let at = detail.and_then(|pull| pull.closed.clone());
                                    (head, target, at)
                                })
                            })
                            .flatten();
                        if let Some((head, target, at)) = merge.as_ref() {
                            self.note_flow_merge(
                                &folder,
                                head,
                                target,
                                warp_station_core::activity::ActivitySource::Azure,
                                number,
                                at.clone(),
                            );
                        }
                        self.notify_success(done_word);
                        // the record changed: read it again rather than guess
                        let key = (folder.clone(), number, "detail".to_string());
                        self.azure_pull_requested.remove(&key);
                        if let Some(open) = self.open_azure_pull.as_mut() {
                            open.detail = None;
                            open.failed = false;
                        }
                        self.load_azure_pull(cx);
                        // the project's cards and the rail read the pass
                        self.kick_azure_pass_force(&[std::path::PathBuf::from(&folder)]);
                        if let Some((_, target, _)) = merge
                            && self.selected_repo.as_deref() == Some(folder.as_str())
                        {
                            self.maybe_watch_pipelines_after_merge(
                                Some(target),
                                Some(chrono::Local::now() - chrono::Duration::minutes(2)),
                                cx,
                            );
                        }
                    }
                    Err(err) if err.trim().is_empty() => {
                        self.notify_error("Azure DevOps did not answer".to_string());
                    }
                    Err(err) => self.notify_error(err),
                }
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The AI surface: harnesses and models, the wand run and its approval cards.
    fn on_wand_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Wand);
        match event {
            UiEvent::HarnessesLoaded { harnesses } => {
                self.harness_states = harnesses;
                if !self.harness_states.is_empty() {
                    self.harnesses = self
                        .harness_states
                        .iter()
                        .map(|harness| warp_station_core::opencode::CatalogHarness {
                            id: harness.id.clone(),
                            label: harness.label.clone(),
                        })
                        .collect();
                    self.catalog.harnesses = self.harnesses.clone();
                }
                cx.notify();
            }
            UiEvent::WandApproval {
                wand_id,
                harness,
                session,
                request,
            } => {
                self.wand_approval = Some(WandApproval {
                    wand_id,
                    harness,
                    session,
                    request,
                });
                cx.notify();
            }
            UiEvent::WandReplyFailed { error } => {
                self.wand_approval = None;
                self.notify_error(format!("Could not answer the run: {error}"));
                cx.notify();
            }
            UiEvent::ModelsLoaded {
                harness,
                catalog,
                fresh,
            } => {
                self.apply_catalog(&harness, catalog, fresh);
                if self.models_refresh_requested.as_deref() == Some(harness.as_str()) {
                    self.models_refresh_requested = None;
                    if fresh {
                        self.notify_success("Models updated");
                    } else {
                        self.notify_error("Could not refresh models — showing the cached catalog");
                    }
                }
                cx.notify();
            }
            UiEvent::WandLog { line, .. } => {
                tracing::info!("wand: {line}");
            }
            UiEvent::SummaryDone { result, .. } => {
                self.end_activity("summary");
                self.summary_busy = false;
                match result {
                    Ok(path) => self.notify_success(format!("summary written: {path}")),
                    Err(err) => self.notify_error(format!("summary failed: {err}")),
                }
                cx.notify();
            }
            UiEvent::WandDone { kind, result, .. } => {
                // a run kicked for repo A must never land its draft in
                // another repo's box: the repo keeps it until it is selected
                let repo = self.wand_repo.clone();
                let for_selected = repo.as_deref() == self.selected_repo.as_deref();
                let name = repo.as_deref().map(|folder| self.repo_name(folder));
                let noun = wand_noun(kind);
                let for_name = name
                    .as_deref()
                    .map(|name| format!(" for {name}"))
                    .unwrap_or_default();
                self.end_activity("wand");
                self.wand_busy = None;
                self.wand_id = None;
                self.wand_repo = None;
                let cancelled = matches!(&result, Err(err) if err == "cancelled");
                // an auto-commit consumes the message: it never lands in a box
                let auto_commit = std::mem::take(&mut self.wand_auto_commit);
                match (&result, kind) {
                    (Ok(text), kind) => {
                        let text = text.trim().to_string();
                        if auto_commit && kind == WandKind::Commit && !text.is_empty() {
                            if let Some(folder) = repo {
                                self.commit_wand_message(folder, text);
                            }
                        } else if for_selected {
                            self.set_wand_draft(kind, text);
                        } else if let (Some(folder), Some(name)) = (repo, name) {
                            self.wand_drafts.insert(folder, WandDraft { kind, text });
                            // the repo is off screen, so the box the draft
                            // waits for cannot show it: say it is ready
                            self.notify_info(format!("{noun} ready for {name}"));
                        }
                    }
                    (Err(err), WandKind::Commit) => {
                        if cancelled {
                            self.notify_info("Commit message generation cancelled");
                        } else {
                            tracing::warn!("wand failed: {err}");
                            if for_selected {
                                self.wand_error = Some(err.clone());
                            }
                            self.notify_error(format!(
                                "Could not generate a commit message{for_name}"
                            ));
                        }
                    }
                    (Err(err), WandKind::Readme) => {
                        if cancelled {
                            self.notify_info("README generation cancelled");
                        } else {
                            tracing::warn!("wand failed: {err}");
                            if for_selected {
                                self.wand_error = Some(err.clone());
                            }
                            self.notify_error(format!("Could not generate a README{for_name}"));
                        }
                    }
                    (Err(err), WandKind::PullDescription) => {
                        if cancelled {
                            self.notify_info("Pull request description generation cancelled");
                        } else {
                            tracing::warn!("wand failed: {err}");
                            if for_selected {
                                self.wand_error = Some(err.clone());
                            }
                            self.notify_error(format!(
                                "Could not generate a pull request description{for_name}"
                            ));
                        }
                    }
                }
                cx.notify();
                // the slot is free: a request that waited behind this run
                // starts now
                self.start_next_wand(cx);
            }
            UiEvent::RepoTagsDone {
                folder,
                tags,
                error,
                mode,
            } => {
                let manual = matches!(mode, TagMode::Manual);
                if manual {
                    self.ai_tag_busy.remove(&folder);
                }
                let name = self.repo_name(&folder);
                if let Some(err) = error {
                    tracing::warn!("AI tags failed for {folder}: {err}");
                    if manual {
                        self.notify_error(format!("Could not generate tags for {name}"));
                    }
                } else {
                    let added = match self
                        .repos
                        .iter_mut()
                        .find(|repo| repo.folder_path.to_string_lossy() == folder)
                    {
                        Some(repo) => warp_station_core::tags::merge_tags(&mut repo.tags, &tags),
                        None => 0,
                    };
                    if added > 0 {
                        self.reproject();
                        // the README hash cache is already on disk, and an AI
                        // run is expensive: write the tags now, not after a
                        // debounce that a close could outrun
                        self.save_cache_now();
                    }
                    if manual {
                        if added == 0 {
                            self.notify_info(format!("No new tags for {name}"));
                        } else {
                            let noun = if added == 1 { "tag" } else { "tags" };
                            self.notify_success(format!("Added {added} AI {noun} to {name}"));
                        }
                    }
                }
                cx.notify();
            }
            UiEvent::TagBatchDone { run, result } => {
                let mut outcome: Option<Result<usize, String>> = None;
                if let Some(active) = self.bulk_tags.as_mut().filter(|active| active.id == run) {
                    match result {
                        Ok(answer) => {
                            active.vocabulary = answer.vocabulary;
                            let mut missing = 0usize;
                            for item in &mut active.items {
                                if item.done {
                                    continue;
                                }
                                match answer.repos.iter().find(|entry| entry.id == item.id) {
                                    Some(entry) => {
                                        item.ai = entry.tags.clone();
                                        item.error = None;
                                    }
                                    None => {
                                        item.ai = Vec::new();
                                        item.error = Some(
                                            "the AI did not return tags for this repository".into(),
                                        );
                                        missing += 1;
                                    }
                                }
                                item.done = true;
                            }
                            active.pending = 0;
                            outcome = Some(Ok(missing));
                        }
                        Err(err) => {
                            for item in &mut active.items {
                                item.done = true;
                                item.ai = Vec::new();
                                item.error = Some(err.clone());
                            }
                            active.pending = 0;
                            outcome = Some(Err(err));
                        }
                    }
                }
                match outcome {
                    Some(Ok(0)) => {
                        self.notify_info("Tag proposal ready — review and apply it in Settings");
                    }
                    Some(Ok(missing)) => {
                        self.notify_info(format!(
                            "Tag proposal ready — {missing} repositories got no answer and will keep their current tags"
                        ));
                    }
                    Some(Err(err)) => {
                        self.notify_error(format!("Could not generate the tag proposal: {err}"));
                    }
                    None => {}
                }
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The remaining app-level answers: templates, code search, focus and the clipboard hotkey.
    fn on_misc_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Misc);
        match event {
            UiEvent::TemplateLoaded {
                id,
                content,
                customized,
            } => {
                self.template_loaded = Some((id, content, customized));
                cx.notify();
            }
            UiEvent::CodeSearchSettled { generation, hits } => {
                // a newer keystroke's sweep wins; stale results drop silently
                if generation == self.code_search_generation {
                    self.code_search_hits = hits;
                    self.code_searching = false;
                    cx.notify();
                }
            }
            UiEvent::FocusRequested => {
                self.focus_requested = true;
                cx.notify();
            }
            UiEvent::OpenRepoRequested { path } => {
                self.request_open_repo(&path, cx);
            }
            UiEvent::NativeHotkeyTriggered { plugin_id, action } => {
                self.native_hotkey_triggered(&plugin_id, &action);
            }
            UiEvent::NativeHotkeyResult {
                plugin_id,
                action,
                ok,
                error,
            } => {
                self.native_hotkey_result(&plugin_id, &action, ok, error);
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// The warp-agent door: availability, workspaces, chats and the worktree commands.
    fn on_warp_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        // the dispatcher routes only this domain here; a mismatch means
        // `UiEvent::group` was edited without its arm, and the variant would
        // otherwise be dropped without a word
        debug_assert_eq!(event.group(), UiEventGroup::Warp);
        match event {
            UiEvent::WarpAvailability { connected } => {
                self.warp_connected = connected;
                if !connected {
                    self.warp_running.clear();
                }
                cx.notify();
            }
            UiEvent::WarpStatus { workspaces } => {
                self.warp_running = workspaces.into_iter().collect();
                cx.notify();
            }
            UiEvent::WorktreesLoaded { folder, result } => {
                let load = self.worktrees.entry(folder.clone()).or_default();
                load.loading = false;
                load.listing = false;
                let recheck = std::mem::take(&mut load.recheck_full);
                load.recheck_listing = false;
                // A forced reload arrived while this read was out: this answer
                // predates the ask, so keep it from replacing newer rows and
                // run the full read again.
                if !recheck {
                    load.listed_at = Some(std::time::Instant::now());
                    match result {
                        Ok(rows) => {
                            load.rows = rows;
                            load.error = None;
                        }
                        Err(err) => {
                            load.rows.clear();
                            load.error = Some(err);
                        }
                    }
                }
                if recheck {
                    self.kick_worktrees_full(&folder, true);
                }
                cx.notify();
            }
            UiEvent::WorktreesListed { folder, result } => {
                let load = self.worktrees.entry(folder.clone()).or_default();
                // A full load started after this cheap listing; its answer
                // supersedes this one.
                if !load.listing {
                    return;
                }
                load.listing = false;
                let recheck = std::mem::take(&mut load.recheck_listing);
                if !recheck {
                    load.listed_at = Some(std::time::Instant::now());
                    match result {
                        Ok(rows) => {
                            load.rows = rows;
                            load.error = None;
                        }
                        Err(err) => {
                            load.rows.clear();
                            load.error = Some(err);
                        }
                    }
                }
                if recheck {
                    self.kick_worktrees_list(&folder, true);
                }
                cx.notify();
            }
            UiEvent::WarpChatStarted { folder, error } => {
                match error {
                    Some(err) => {
                        tracing::warn!("Warp Agent chat failed for {folder}: {err}");
                        self.notify_error(format!("Warp Agent: {err}"));
                    }
                    None => {
                        let name = std::path::Path::new(&folder)
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| folder.clone());
                        self.notify_success(format!("Chat started in {name}"));
                    }
                }
                cx.notify();
            }
            UiEvent::FolderOpened {
                path,
                error: Some(err),
            } => {
                self.notify_error(format!("Could not open {path}: {err}"));
                cx.notify();
            }
            // a cancelled dialog reports no error: nothing to say
            UiEvent::FolderOpened { error: None, .. } => {}
            UiEvent::WorktreeRemoved {
                folder,
                path,
                force,
                result,
            } => {
                match result {
                    Ok(()) => {
                        self.worktree_removal = None;
                        let name = path
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(path.as_str())
                            .to_string();
                        self.notify_success(format!("Removed worktree {name}"));
                        if self.selected_repo.as_deref() == Some(folder.as_str()) {
                            self.kick_worktrees_force(&folder);
                            cx.notify();
                        } else if let Some(load) = self.worktrees.get_mut(&folder) {
                            // The repo is not on screen, so no refresh follows:
                            // drop its cached rows and make the next hidden
                            // listing ask again instead of reusing stale ones.
                            load.rows.clear();
                            load.listed_at = None;
                        }
                    }
                    // a refused dirty checkout parks the confirm on its row;
                    // a forced attempt that still failed only reports
                    Err(err) if force => {
                        self.worktree_removal = Some((path, err.clone()));
                        self.notify_error(format!("Could not remove the worktree: {err}"));
                    }
                    Err(err) => self.worktree_removal = Some((path, err)),
                }
                cx.notify();
            }
            UiEvent::WorktreesPruned { folder, result } => {
                match result {
                    Ok(0) => self.notify_success("Nothing to prune".to_string()),
                    Ok(1) => self.notify_success("Pruned 1 worktree entry".to_string()),
                    Ok(count) => self.notify_success(format!("Pruned {count} worktree entries")),
                    Err(err) => self.notify_error(format!("Could not prune: {err}")),
                }
                if self.selected_repo.as_deref() == Some(folder.as_str()) {
                    self.kick_worktrees_force(&folder);
                } else if let Some(load) = self.worktrees.get_mut(&folder) {
                    load.rows.clear();
                    load.listed_at = None;
                }
                cx.notify();
            }
            UiEvent::WarpOpened { folder, error } => {
                match error {
                    Some(err) => {
                        tracing::warn!("Warp Agent open failed for {folder}: {err}");
                        self.notify_error(format!("Warp Agent: {err}"));
                    }
                    None => {
                        if folder == "general" {
                            self.notify_success("Opened Warp Agent".to_string());
                        } else {
                            let name = self
                                .repos
                                .iter()
                                .find(|r| r.folder_path.to_string_lossy() == folder)
                                .map(|r| r.name.clone())
                                .unwrap_or_else(|| folder.clone());
                            self.notify_success(format!("opened {name} in Warp Agent"));
                        }
                    }
                }
                cx.notify();
            }
            // unreachable through the dispatcher: `group()` and this match
            // are the two halves of one mapping, and `debug_assert_eq!` above
            // catches a drift between them in a debug build
            _ => {}
        }
    }

    /// Fires the GitHub activity pass when the column is enabled and gh
    /// resolves; a disabled column spawns no processes at all. Answers whether
    /// the pass was sent: the refresh buttons count only passes that will
    /// report back.
    pub fn kick_github_pass(&mut self, folders: &[std::path::PathBuf]) -> bool {
        self.kick_github_pass_inner(folders, false)
    }

    /// A user-ask pass, or a post-mutation one. If a pass for the folder is
    /// already in flight, the ask is remembered and sent once after that pass
    /// settles: the in-flight answer predates the ask and must not be the
    /// last word.
    fn kick_github_pass_force(&mut self, folders: &[std::path::PathBuf]) -> bool {
        self.kick_github_pass_inner(folders, true)
    }

    fn kick_github_pass_inner(&mut self, folders: &[std::path::PathBuf], force: bool) -> bool {
        let settings = self.settings();
        if !settings.repos.enable_github || folders.is_empty() {
            return false;
        }
        let Some(gh_path) = warp_station_core::exe::locate(&settings.repos.github_executable)
        else {
            tracing::warn!(
                "GitHub column enabled but the gh CLI could not be located ({})",
                settings.repos.github_executable
            );
            return false;
        };
        let mut pending: Vec<std::path::PathBuf> = Vec::new();
        let mut rechecks: Vec<String> = Vec::new();
        for folder in folders {
            let key = folder.to_string_lossy().to_string();
            if self.github_in_flight.contains(&key) {
                if force {
                    rechecks.push(key);
                }
            } else {
                pending.push(folder.clone());
            }
        }
        for key in rechecks {
            self.github_recheck.insert(key);
        }
        if pending.is_empty() {
            return false;
        }
        self.send_net(NetCommand::GitHubPass {
            folders: pending.clone(),
            gh_exe: gh_path.to_string_lossy().to_string(),
        });
        for folder in pending {
            let key = folder.to_string_lossy().to_string();
            self.github_recheck.remove(&key);
            self.github_in_flight.insert(key);
        }
        true
    }

    /// Fires the Azure DevOps pass when the column is enabled and a PAT
    /// resolves (settings or the environment fallbacks).
    pub fn kick_azure_pass(&mut self, folders: &[std::path::PathBuf]) -> bool {
        self.kick_azure_pass_inner(folders, false)
    }

    fn kick_azure_pass_force(&mut self, folders: &[std::path::PathBuf]) -> bool {
        self.kick_azure_pass_inner(folders, true)
    }

    fn kick_azure_pass_inner(&mut self, folders: &[std::path::PathBuf], force: bool) -> bool {
        let settings = self.settings();
        if !settings.repos.enable_azure_devops || folders.is_empty() {
            return false;
        }
        let Some(pat) = warp_station_core::azure::resolve_pat(&settings.repos.azure_devops_pat)
        else {
            tracing::warn!(
                "Azure DevOps column enabled but no personal access token is configured; set one in Repos settings (or the AZURE_DEVOPS_PAT environment variable)"
            );
            return false;
        };
        let mut pending: Vec<std::path::PathBuf> = Vec::new();
        let mut rechecks: Vec<String> = Vec::new();
        for folder in folders {
            let key = folder.to_string_lossy().to_string();
            if self.azure_in_flight.contains(&key) {
                if force {
                    rechecks.push(key);
                }
            } else {
                pending.push(folder.clone());
            }
        }
        for key in rechecks {
            self.azure_recheck.insert(key);
        }
        if pending.is_empty() {
            return false;
        }
        self.send_net(NetCommand::AzurePass {
            folders: pending.clone(),
            pat,
            custom_base: settings.repos.azure_devops_url.clone(),
        });
        for folder in pending {
            let key = folder.to_string_lossy().to_string();
            self.azure_recheck.remove(&key);
            self.azure_in_flight.insert(key);
        }
        true
    }

    /// The eager GitHub/Azure set of a refresh: favorites and the selected
    /// repo, non-archived. The integration gates live in the kickers, so a
    /// disabled column means this sends nothing.
    fn eager_activity_folders(&self) -> Vec<std::path::PathBuf> {
        let selected = self.selected_repo.clone();
        self.repos
            .iter()
            .filter(|repo| {
                !repo.is_archived()
                    && (repo.is_favorite()
                        || selected.as_deref() == Some(repo.folder_path.to_string_lossy().as_ref()))
            })
            .map(|repo| repo.folder_path.clone())
            .collect()
    }

    fn due_activity_folders(
        landed: &std::collections::HashMap<String, std::time::Instant>,
        folders: &[std::path::PathBuf],
        force: bool,
        now: std::time::Instant,
    ) -> Vec<std::path::PathBuf> {
        folders
            .iter()
            .filter(|folder| {
                force
                    || landed
                        .get(&folder.to_string_lossy().to_string())
                        .map(|at| now.duration_since(*at) >= ACTIVITY_TTL)
                        .unwrap_or(true)
            })
            .cloned()
            .collect()
    }

    /// Kicks the GitHub/Azure passes for `folders`, skipping the snapshots
    /// that landed within [ACTIVITY_TTL] unless `force`. Each integration has
    /// its own freshness map: one platform's answer must not suppress the
    /// other platform's retry.
    fn maybe_activity_kick(&mut self, folders: &[std::path::PathBuf], force: bool) {
        if folders.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let github_due = Self::due_activity_folders(&self.github_landed_at, folders, force, now);
        self.kick_github_pass_inner(&github_due, force);
        let azure_due = Self::due_activity_folders(&self.azure_landed_at, folders, force, now);
        self.kick_azure_pass_inner(&azure_due, force);
    }

    /// Kicks the eager activity set (favorites + the selected repo) through
    /// the freshness gate; the Refresh button forces it, the open/select paths
    /// do not. Public so a probe can exercise the gate without the scan/fetch
    /// side effects of a full refresh.
    pub fn kick_eager_activity(&mut self, force: bool) {
        let folders = self.eager_activity_folders();
        self.maybe_activity_kick(&folders, force);
    }

    /// A repo just opened: its GitHub/Azure snapshots re-ask when stale — the
    /// "lazy on open" leg of the activity plan.
    fn kick_open_activity(&mut self, folder: &str) {
        let folders = vec![std::path::PathBuf::from(folder)];
        self.maybe_activity_kick(&folders, false);
    }

    /// The activity clock: a slower, dedicated cadence for the full-list
    /// GitHub/Azure sweeps (non-archived) that keep the rail's PR/issue
    /// counts fresh independently of the per-refresh eager set. The startup
    /// leaves the clock due; the first focused tick starts the initial sweep
    /// and the clock re-arms after that sweep settles.
    pub fn refresh_activity_schedule(&mut self) {
        self.next_activity_refresh =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(ACTIVITY_REFRESH_SECS));
    }

    /// The tick's activity check: when due and a window is focused, run the
    /// full-list GitHub/Azure passes once (single-flight) and re-arm a whole
    /// cadence out after every folder settles. The first scan and status pass
    /// must land first (an empty list has nothing to sweep).
    pub fn check_activity_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(due) = self.next_activity_refresh else {
            return;
        };
        if std::time::Instant::now() < due {
            return;
        }
        if self.window_focused != Some(true) {
            // The full-list sweep waits for a focused window; the clock stays
            // due so the first focused tick starts it.
            return;
        }
        if self.activity_sweep_active {
            return;
        }
        if self.repos.is_empty() || self.repos.iter().all(|repo| !repo.git_status_loaded) {
            return;
        }
        let folders: Vec<std::path::PathBuf> = self
            .repos
            .iter()
            .filter(|repo| !repo.is_archived())
            .map(|r| r.folder_path.clone())
            .collect();
        if folders.is_empty() {
            self.refresh_activity_schedule();
            cx.notify();
            return;
        }
        let github_before = self.github_in_flight.clone();
        let azure_before = self.azure_in_flight.clone();
        let github_sent = self.kick_github_pass(&folders);
        let azure_sent = self.kick_azure_pass(&folders);
        // Track only the folders this sweep newly put in flight: a folder an
        // eager pass already owns settles through that pass.
        let mut github_pending = std::collections::HashSet::new();
        if github_sent {
            for folder in &folders {
                let key = folder.to_string_lossy().to_string();
                if self.github_in_flight.contains(&key) && !github_before.contains(&key) {
                    github_pending.insert(key);
                }
            }
        }
        let mut azure_pending = std::collections::HashSet::new();
        if azure_sent {
            for folder in &folders {
                let key = folder.to_string_lossy().to_string();
                if self.azure_in_flight.contains(&key) && !azure_before.contains(&key) {
                    azure_pending.insert(key);
                }
            }
        }
        if github_pending.is_empty() && azure_pending.is_empty() {
            self.refresh_activity_schedule();
        } else {
            self.sweep_github_pending = github_pending;
            self.sweep_azure_pending = azure_pending;
            self.activity_sweep_active = true;
        }
        cx.notify();
    }

    /// Resolves the companion `warp-agent-cli` when the AI surface is enabled;
    /// None = the features are off (companion missing or toggled off). The
    /// warp-agent switch stands alone: runs go through the headless door, so
    /// the OpenCode CLI switch — which only arms the repo row's launch button
    /// — never gates them.
    fn warp_ready(&self) -> Option<std::path::PathBuf> {
        let settings = self.settings();
        if !ai_enabled(&settings) {
            return None;
        }
        warpui_kit_platform::agent::companion_path().ok()
    }

    /// Resolves the Warp Agent GUI for an explicit UI action (open a
    /// workspace, start a worktree chat): a missing registry entry may ask the
    /// bundle helper to repair it. Never call this from a render path or for
    /// background AI work.
    fn warp_launch(&self) -> Option<std::path::PathBuf> {
        let settings = self.settings();
        if !ai_enabled(&settings) {
            return None;
        }
        warpui_kit_platform::sibling::launch_path("warp-agent")
    }

    /// What an explicit window action needs: the companion CLI (so a protocol-4
    /// door can be ensured) and the registered Warp Agent GUI. The titlebar
    /// window launch uses [`Self::warp_launch`] directly and does not require
    /// the companion.
    fn warp_window_launch(&self) -> Result<std::path::PathBuf, String> {
        let settings = self.settings();
        if !settings.warp_agent.enable_warp_agent {
            return Err("Warp Agent is disabled in Settings".to_string());
        }
        // Resolve/repair the GUI first: a missing registry entry may ask the
        // bundle helper to repair it, and a missing GUI must not be reported
        // as a missing companion.
        let Some(gui) = warpui_kit_platform::sibling::launch_path("warp-agent") else {
            return Err(
                "Warp Agent window could not be opened — Warp Agent is not registered; update or reinstall Warp Agent"
                    .to_string(),
            );
        };
        if self.warp_ready().is_none() {
            return Err(
                "Warp Agent window could not be opened — warp-agent-cli is missing; update or reinstall Warp Agent"
                    .to_string(),
            );
        }
        Ok(gui)
    }

    /// Kicks the yesterday-summary wand across every tracked repo.
    /// Opens one note in the external notes app; the window drains this.
    pub fn open_note_in_notes(&mut self, path: std::path::PathBuf) {
        self.notes_open = Some(path);
    }

    pub fn run_summary(&mut self, cx: &mut Context<Self>) {
        if self.summary_busy {
            return;
        }
        let settings = self.settings();
        if !settings.warp_agent.enable_warp_agent {
            self.notify_error("Warp Agent is disabled in Settings");
            cx.notify();
            return;
        }
        if self.warp_ready().is_none() {
            self.notify_error("warp-agent-cli is missing — update or reinstall Warp Agent");
            cx.notify();
            return;
        }
        let choice = warp_station_core::warp::ModelChoice::from_settings(&settings);
        let folders: Vec<(String, std::path::PathBuf)> = self
            .repos
            .iter()
            .filter(|repo| !repo.is_archived())
            .map(|r| (r.name.clone(), r.folder_path.clone()))
            .collect();
        if folders.is_empty() {
            return;
        }
        let summaries_dir =
            warp_station_core::notes::resolve_store_root(&settings.general.notes_store_path)
                .join("Summaries");
        let day = chrono::Local::now().date_naive() - chrono::Duration::days(1);
        self.begin_activity("summary");
        self.summary_busy = true;
        let id = self.next_run_id("summary");
        self.send_net(NetCommand::WandSummary {
            id,
            folders,
            day,
            choice,
            summaries_dir,
        });
        cx.notify();
    }

    /// Loads one harness's model catalog through the door (cache-backed when
    /// offline; never launches warp-agent). The settings model picker asks
    /// for the harness it is showing; `refresh` asks the door to re-read the
    /// backend instead of answering from its in-memory list.
    /// Answers the permission a live run is blocked on through a fresh door
    /// connection; the run's own connection is busy waiting for its answer.
    pub fn respond_wand_approval(&mut self, decision: &str, cx: &mut Context<Self>) {
        let Some(card) = self.wand_approval.take() else {
            return;
        };
        let request = card
            .request
            .pointer("/data/id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        self.send_net(NetCommand::ReplyWandPermission {
            harness: card.harness,
            session: card.session,
            request,
            decision: decision.to_string(),
        });
        cx.notify();
    }

    pub fn dismiss_wand_approval(&mut self, cx: &mut Context<Self>) {
        self.wand_approval = None;
        cx.notify();
    }

    /// Answers a multi-field form a live run is blocked on. Field values are
    /// the shared `FormAnswer` map (field id → JSON value).
    pub fn respond_wand_form(
        &mut self,
        values: serde_json::Map<String, serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.wand_approval.take() else {
            return;
        };
        let form = card
            .request
            .pointer("/data/id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        self.send_net(NetCommand::ReplyWandForm {
            harness: card.harness,
            session: card.session,
            form,
            values,
        });
        cx.notify();
    }

    /// Loads the registry's enabled harnesses and their availability through
    /// the door; the settings AI card explains a disabled/unavailable pick.
    pub fn load_harnesses(&mut self, cx: &mut Context<Self>) {
        if self.warp_ready().is_some() {
            self.send_net(NetCommand::LoadHarnesses);
        } else {
            self.harness_states.clear();
        }
        let _ = cx;
    }

    pub fn load_models_for(&mut self, harness: String, refresh: bool, cx: &mut Context<Self>) {
        // a load for another harness retires the previous refresh's pending
        // toast: the answer would otherwise report a catalog the page left
        if self
            .models_refresh_requested
            .as_deref()
            .is_some_and(|pending| pending != harness)
        {
            self.models_refresh_requested = None;
        }
        if refresh {
            self.models_refresh_requested = Some(harness.clone());
        }
        if self.warp_ready().is_some() {
            self.send_net(NetCommand::LoadModels { harness, refresh });
        } else {
            if refresh {
                self.models_refresh_requested = None;
                self.notify_error(
                    "Could not refresh models — enable Warp Agent in Settings or update/reinstall Warp Agent",
                );
            }
            self.apply_catalog(
                &harness,
                warp_station_core::opencode::cached_harness_catalog(&harness),
                false,
            );
            cx.notify();
        }
    }

    /// Replaces one harness's slice of the catalog; the other harness's
    /// entries stay so switching the radio never empties a loaded list.
    /// A `fresh` empty answer clears the harness's slice (the backend really
    /// has no models now); an offline miss keeps the last known list.
    fn apply_catalog(
        &mut self,
        harness: &str,
        catalog: warp_station_core::opencode::ModelCatalog,
        fresh: bool,
    ) {
        if !catalog.harnesses.is_empty() {
            self.harnesses = catalog.harnesses.clone();
        }
        if self.harnesses.is_empty() {
            self.harnesses = warp_station_core::opencode::default_harnesses();
        }
        self.catalog.harnesses = self.harnesses.clone();
        if catalog.models.is_empty() {
            if fresh {
                self.catalog.models.retain(|model| model.harness != harness);
            }
            return;
        }
        self.catalog.models.retain(|model| model.harness != harness);
        for mut model in catalog.models {
            if model.harness.trim().is_empty() {
                model.harness = harness.to_string();
            }
            model.key = model.key.trim().to_string();
            if !model.key.is_empty() && !model.key.starts_with('(') {
                self.catalog.models.push(model);
            }
        }
    }

    /// One prompt-template op from the Settings card; the settled state
    /// returns as [UiEvent::TemplateLoaded].
    pub fn template_io(&mut self, id: &str, op: TemplateOp) {
        self.send_net(NetCommand::TemplateIo {
            id: id.to_string(),
            op,
        });
    }

    /// Kicks one wand run for the selected repo on the selected
    /// harness/model/variant — commit generation included; there is no
    /// separate commit model. While another run is live the request queues
    /// for its repo and starts when the slot frees. `auto_commit` commits the
    /// drafted message when the run lands (Generate & Commit).
    pub fn run_wand(&mut self, kind: WandKind, auto_commit: bool, cx: &mut Context<Self>) {
        self.run_wand_with(kind, auto_commit, None, cx);
    }

    /// The New pull request form's Description generator: a pull-request
    /// description of what `head` brings to `base`, read from the local
    /// compare. It shares the one wand slot and queue with every other kind.
    pub fn run_pull_description_wand(
        &mut self,
        base: String,
        head: String,
        cx: &mut Context<Self>,
    ) {
        let (base, head) = (base.trim().to_string(), head.trim().to_string());
        if base.is_empty() || head.is_empty() || base == head {
            return;
        }
        self.run_wand_with(WandKind::PullDescription, false, Some((base, head)), cx);
    }

    fn run_wand_with(
        &mut self,
        kind: WandKind,
        auto_commit: bool,
        pull_range: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        let auto_commit = auto_commit && kind == WandKind::Commit;
        // the gate is checked at the click so a disabled or missing
        // warp-agent reports now; a queued run re-checks when it starts
        let choice = match self.wand_launch() {
            Ok(choice) => choice,
            Err(message) => {
                self.notify_error(message);
                cx.notify();
                return;
            }
        };
        if self.wand_busy.is_some() {
            self.enqueue_wand(kind, folder, auto_commit, pull_range);
        } else {
            self.start_wand(kind, folder, choice, auto_commit, pull_range);
        }
        cx.notify();
    }

    /// Whether this repo's request of `kind` is waiting for the slot.
    pub fn wand_queued(&self, kind: WandKind, folder: &str) -> bool {
        self.wand_queue
            .iter()
            .any(|queued| queued.kind == kind && queued.folder == folder)
    }

    /// Queues one request for its repo; the live run's end starts it.
    fn enqueue_wand(
        &mut self,
        kind: WandKind,
        folder: String,
        auto_commit: bool,
        pull_range: Option<(String, String)>,
    ) {
        if self.wand_busy == Some(kind) && self.wand_repo.as_deref() == Some(folder.as_str()) {
            // this exact run is already live; the click would repeat it
            return;
        }
        if self
            .wand_queue
            .iter()
            .any(|queued| queued.kind == kind && queued.folder == folder)
        {
            return;
        }
        if self.wand_queue.len() >= WAND_QUEUE_CAP {
            self.notify_info(format!(
                "The generation queue is full ({WAND_QUEUE_CAP}); wait for one to finish"
            ));
            return;
        }
        let name = self.repo_name(&folder);
        self.wand_queue.push_back(WandRequest {
            kind,
            folder,
            auto_commit,
            pull_range,
        });
        self.notify_info(format!("{} queued for {name}", wand_noun(kind)));
    }

    /// Drops one queued request (the queued chip's Cancel).
    pub fn dequeue_wand(&mut self, kind: WandKind, folder: &str, cx: &mut Context<Self>) {
        let before = self.wand_queue.len();
        self.wand_queue
            .retain(|queued| !(queued.kind == kind && queued.folder == folder));
        if self.wand_queue.len() != before {
            self.notify_info("Queued generation cancelled");
        }
        cx.notify();
    }

    /// Stops everything: the live run and every queued request (the title
    /// bar's stop). The per-item Cancel drops one queue entry instead.
    pub fn cancel_all_wands(&mut self, cx: &mut Context<Self>) {
        let queued = self.wand_queue.len();
        self.wand_queue.clear();
        self.cancel_wand(cx);
        if queued > 0 {
            self.notify_info(match queued {
                1 => "1 queued generation cleared".to_string(),
                count => format!("{count} queued generations cleared"),
            });
        }
        cx.notify();
    }

    /// Stops the live wand run; a request queued behind it starts next. The
    /// run still answers with WandDone, so the busy state clears through the
    /// one path and a late draft can never land.
    pub fn cancel_wand(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.wand_id.clone() else {
            return;
        };
        self.send_net(NetCommand::CancelWand { id });
        cx.notify();
    }

    /// Starts queued requests until one takes the slot (or none is left);
    /// a request whose repo left the list is dropped.
    fn start_next_wand(&mut self, cx: &mut Context<Self>) {
        while self.wand_busy.is_none() {
            let Some(next) = self.wand_queue.pop_front() else {
                break;
            };
            if !self
                .repos
                .iter()
                .any(|repo| repo.folder_path.to_string_lossy() == next.folder)
            {
                continue;
            }
            match self.wand_launch() {
                Ok(choice) => self.start_wand(
                    next.kind,
                    next.folder,
                    choice,
                    next.auto_commit,
                    next.pull_range,
                ),
                Err(message) => {
                    // the same gate blocks every request behind this one:
                    // report once instead of once per entry
                    self.notify_error(message);
                    self.wand_queue.clear();
                    break;
                }
            }
        }
        cx.notify();
    }

    /// What a run needs, or why it cannot start. Checked at the click and
    /// again when a queued request takes the slot.
    fn wand_launch(&self) -> Result<warp_station_core::warp::ModelChoice, String> {
        let settings = self.settings();
        if !settings.warp_agent.enable_warp_agent {
            return Err("Could not generate — Warp Agent is disabled in Settings".to_string());
        }
        if self.warp_ready().is_none() {
            return Err(
                "Could not generate — warp-agent-cli is missing; update or reinstall Warp Agent"
                    .to_string(),
            );
        }
        Ok(warp_station_core::warp::ModelChoice::from_settings(
            &settings,
        ))
    }

    /// Takes the slot for one run; the caller checked the gate.
    fn start_wand(
        &mut self,
        kind: WandKind,
        folder: String,
        choice: warp_station_core::warp::ModelChoice,
        auto_commit: bool,
        pull_range: Option<(String, String)>,
    ) {
        self.begin_activity("wand");
        self.wand_busy = Some(kind);
        self.wand_repo = Some(folder.clone());
        self.wand_auto_commit = auto_commit;
        self.wand_error = None;
        let id = self.next_run_id("wand");
        self.wand_id = Some(id.clone());
        self.send_net(NetCommand::Wand {
            id,
            kind,
            folder: std::path::PathBuf::from(folder),
            pull_range,
            choice,
        });
    }

    /// Fires the commit a Generate & Commit run asked for, in its own repo —
    /// the user may be looking at another one by now. The message is kept
    /// until the commit answers so a failure can hand it back.
    fn commit_wand_message(&mut self, folder: String, message: String) {
        self.wand_commits.insert(folder.clone(), message.clone());
        self.begin_git_job(folder.clone(), "commit");
        self.send_net(NetCommand::Git {
            folder: std::path::PathBuf::from(folder),
            action: GitAction::Commit(message),
        });
    }

    /// Puts one finished draft in the slot its view drains.
    fn set_wand_draft(&mut self, kind: WandKind, text: String) {
        match kind {
            WandKind::Commit => self.commit_message_draft = Some(text),
            WandKind::Readme => self.readme_draft = Some(text),
            WandKind::PullDescription => self.new_pull_description_draft = Some(text),
        }
    }

    /// Hands a repo the draft that finished while it was off screen.
    fn take_pending_wand_draft(&mut self, folder: &str) {
        let Some(draft) = self.wand_drafts.remove(folder) else {
            return;
        };
        self.set_wand_draft(draft.kind, draft.text);
    }

    /// True when the AI surface can run (gates every wand button).
    pub fn wand_available(&self) -> bool {
        self.warp_ready().is_some()
    }

    /// True while the Status card's AI tags action for this repository is
    /// waiting on its manual run.
    pub fn repo_tags_busy(&self, folder: &str) -> bool {
        self.ai_tag_busy.contains(folder)
    }

    /// The Status card's "AI tags": one forced README run for this repository.
    /// The action is hidden unless `repos.auto_tag_with_ai` is on and
    /// warp-agent can run; the gate is checked here too, like the wand launch.
    pub fn generate_repo_tags(&mut self, folder: &str, cx: &mut Context<Self>) {
        if !self.settings().repos.auto_tag_with_ai || self.ai_tag_busy.contains(folder) {
            return;
        }
        match self.wand_launch() {
            Ok(choice) => {
                self.ai_tag_busy.insert(folder.to_string());
                let existing_tags = self.tag_vocabulary();
                self.send_net(NetCommand::TagRepos {
                    folders: vec![std::path::PathBuf::from(folder)],
                    mode: TagMode::Manual,
                    existing_tags,
                    choice,
                });
                cx.notify();
            }
            Err(message) => {
                self.notify_error(message);
                cx.notify();
            }
        }
    }

    /// After a repository is first added (a listing scan, the Add-Repositories
    /// dialog or a clone): queue the README tag pass for the new folders only,
    /// when the AI tag switch is on and warp-agent can run. Scans never re-tag
    /// a repository that was already in the list.
    fn kick_auto_tags_for(&mut self, folders: &[std::path::PathBuf]) {
        if folders.is_empty() {
            return;
        }
        let settings = self.settings();
        if !settings.repos.auto_tag_with_ai {
            return;
        }
        if self.warp_ready().is_none() {
            return;
        }
        let folders: Vec<std::path::PathBuf> = folders
            .iter()
            .filter(|folder| {
                let folder = folder.to_string_lossy();
                !self.ai_tag_busy.contains(folder.as_ref())
            })
            .cloned()
            .collect();
        if folders.is_empty() {
            return;
        }
        let choice = warp_station_core::warp::ModelChoice::from_settings(&settings);
        let existing_tags = self.tag_vocabulary();
        self.send_net(NetCommand::TagRepos {
            folders,
            mode: TagMode::Auto,
            existing_tags,
            choice,
        });
    }

    /// The distinct non-reserved tags currently on the repositories, most used
    /// first, for the AI prompt's vocabulary: the model reuses existing names
    /// instead of inventing a fresh set per repository.
    fn tag_vocabulary(&self) -> Vec<String> {
        let mut counts: std::collections::HashMap<String, (String, usize)> =
            std::collections::HashMap::new();
        for repo in &self.repos {
            for tag in &repo.tags {
                let trimmed = tag.trim();
                if trimmed.is_empty() || warp_station_core::tags::is_reserved_tag(trimmed) {
                    continue;
                }
                let entry = counts
                    .entry(trimmed.to_lowercase())
                    .or_insert_with(|| (trimmed.to_string(), 0));
                entry.1 += 1;
            }
        }
        let mut tags: Vec<(String, usize)> = counts.into_values().collect();
        tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        tags.into_iter().map(|(tag, _)| tag).collect()
    }

    /// The Settings "Tag all repositories" button: read every repository's
    /// README through warp-agent and fill an approval table with the proposed
    /// tags. Nothing changes until [Self::apply_bulk_repo_tags].
    pub fn start_bulk_repo_tags(&mut self, cx: &mut Context<Self>) {
        if self.bulk_tags.as_ref().is_some_and(BulkTagRun::is_running) {
            return;
        }
        let settings = self.settings();
        if !settings.repos.auto_tag_with_ai {
            return;
        }
        let choice = match self.wand_launch() {
            Ok(choice) => choice,
            Err(message) => {
                self.notify_error(message);
                cx.notify();
                return;
            }
        };
        if self.repos.is_empty() {
            self.notify_info("No repositories to tag");
            cx.notify();
            return;
        }
        self.bulk_tag_seq += 1;
        let run_id = self.bulk_tag_seq;
        let roots = settings.repos.repo_scan_folders.clone().unwrap_or_default();
        let mut items = Vec::with_capacity(self.repos.len());
        let mut repos = Vec::with_capacity(self.repos.len());
        for (index, repo) in self.repos.iter().enumerate() {
            let root = repo_scan_root(&repo.folder_path, &roots);
            let derived =
                warp_station_core::scan::repo_tags(&repo.folder_path, &root, &settings.repos);
            let current: Vec<String> = repo
                .tags
                .iter()
                .filter(|tag| !is_system_marker(tag))
                .cloned()
                .collect();
            let folder = repo.folder_path.to_string_lossy().to_string();
            let repo_id = format!("r{:02}", index + 1);
            repos.push(warp_station_core::tags::BatchTagRepo {
                id: repo_id.clone(),
                name: repo.name.clone(),
                folder: folder.clone(),
                // the net thread finds the README path off the UI thread
                readme_path: None,
                derived_tags: derived.clone(),
                current_tags: current.clone(),
            });
            items.push(BulkTagItem {
                id: repo_id,
                folder,
                name: repo.name.clone(),
                current,
                derived,
                ai: Vec::new(),
                error: None,
                done: false,
            });
        }
        self.bulk_tags = Some(BulkTagRun {
            id: run_id,
            items,
            pending: repos.len(),
            vocabulary: Vec::new(),
        });
        let existing_tags = self.tag_vocabulary();
        self.send_net(NetCommand::TagReposBatch {
            run: run_id,
            repos,
            existing_tags,
            choice,
        });
        cx.notify();
    }

    /// Approves the Settings table: every repository's tags are replaced by
    /// the proposed set (the derived tags plus the AI tags), keeping only the
    /// `favorites` and `archived` markers. A row whose README run failed keeps
    /// its current tags.
    pub fn apply_bulk_repo_tags(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.bulk_tags.take() else {
            return;
        };
        if run.is_running() {
            // still generating: put the table back, nothing applies early
            self.bulk_tags = Some(run);
            return;
        }
        let mut applied = 0usize;
        for item in &run.items {
            let Some(repo) = self
                .repos
                .iter_mut()
                .find(|repo| repo.folder_path.to_string_lossy() == item.folder)
            else {
                continue;
            };
            if item.error.is_some() {
                continue;
            }
            let mut tags = item.proposed();
            for marker in [repo_store::FAVORITES_TAG, repo_store::ARCHIVED_TAG] {
                if repo.tags.iter().any(|tag| tag.eq_ignore_ascii_case(marker)) {
                    tags.push(marker.to_string());
                }
            }
            repo.tags = tags;
            applied += 1;
        }
        self.reproject();
        self.save_cache_now();
        let noun = if applied == 1 {
            "repository"
        } else {
            "repositories"
        };
        self.notify_success(format!("Applied tags to {applied} {noun}"));
        cx.notify();
    }

    /// Dismisses the Settings approval table without touching any tag.
    pub fn cancel_bulk_repo_tags(&mut self, cx: &mut Context<Self>) {
        if self.bulk_tags.take().is_some() {
            cx.notify();
        }
    }

    /// Opens a repo as a warp-agent workspace (added there when missing).
    /// The Worktrees tab's state for a repository.
    pub fn worktree_load(&self, folder: &str) -> Option<&WorktreeLoad> {
        self.worktrees.get(folder)
    }

    /// Asks the net thread for the selected repository's worktrees: once per
    /// open press, and never while a listing is already in flight.
    pub fn load_worktrees(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        self.kick_worktrees(&folder);
        cx.notify();
    }

    /// The tab strip's own selection: what a click on a tab runs.
    ///
    /// A hidden tab is stale by definition — nothing polls a list nobody is
    /// looking at, and a pass is minutes apart — so selecting one re-reads it,
    /// which is the contract's "a hidden tab reloads when it is selected".
    /// This is deliberately not folded into [`Self::open_detail_tab`]: that
    /// runs from flow steps, a merge ending, a repository switch and probes,
    /// where the caller has already asked for the data it needs. Only a real
    /// change asks, so re-clicking the tab on screen fires no pass.
    pub fn select_detail_tab(&mut self, tab: WorkspaceTab, cx: &mut Context<Self>) {
        let changed = self.detail_tab != tab;
        self.open_detail_tab(tab, cx);
        if changed && self.selected_repo.is_some() {
            self.refresh_active_tab(cx);
        }
    }

    /// Asks the net thread for one repository's worktrees: the full probed
    /// rows while the Worktrees tab is on screen, and the cheap listing on the
    /// hidden path (where no per-checkout status probe is worth its cost).
    fn kick_worktrees(&mut self, folder: &str) {
        self.kick_worktrees_mode(folder, false);
    }

    /// An explicit Refresh re-asks the hidden tab's cheap listing even inside
    /// its freshness window; the visible tab still gets the full probe.
    fn kick_worktrees_force(&mut self, folder: &str) {
        self.kick_worktrees_mode(folder, true);
    }

    fn kick_worktrees_mode(&mut self, folder: &str, force: bool) {
        if self.detail_tab == WorkspaceTab::Worktrees {
            self.kick_worktrees_full(folder, force);
        } else {
            self.kick_worktrees_list(folder, force);
        }
    }

    /// The full listing: the kit's worktree list plus a status probe per
    /// checkout. A Worktrees open press always asks for this, regardless of
    /// the hidden tab's freshness window.
    fn kick_worktrees_full(&mut self, folder: &str, force: bool) {
        let load = self.worktrees.entry(folder.to_string()).or_default();
        if load.loading {
            if force {
                load.recheck_full = true;
            }
            return;
        }
        load.loading = true;
        // A full answer supersedes a cheap listing that is still out.
        load.listing = false;
        load.recheck_full = false;
        // A full read answers the forced hidden ask too; a pending cheap ask
        // would only be older than this full answer.
        load.recheck_listing = false;
        self.send_net(NetCommand::Worktrees {
            folder: std::path::PathBuf::from(folder),
        });
    }

    /// The hidden-tab path: the cheap worktree list only, reused inside the
    /// short freshness window so selection/refresh bursts do not re-list the
    /// same repository.
    fn kick_worktrees_list(&mut self, folder: &str, force: bool) {
        // Only the selected repository's hidden listing matters. A superseded
        // repository's still-running cheap listing must not land as current
        // when the user comes back to it later, so its in-flight flag is
        // cleared with the switch.
        for (other, load) in self.worktrees.iter_mut() {
            if other != folder {
                load.listing = false;
                load.recheck_listing = false;
            }
        }
        let load = self.worktrees.entry(folder.to_string()).or_default();
        if load.loading {
            if force {
                // A full read is already out; the forced ask runs a full read
                // again once it settles rather than downgrading to the cheap
                // listing.
                load.recheck_full = true;
            }
            return;
        }
        if load.listing {
            if force {
                load.recheck_listing = true;
            }
            return;
        }
        if !force
            && load
                .listed_at
                .is_some_and(|at| at.elapsed() < WORKTREE_LIST_TTL)
        {
            return;
        }
        load.listing = true;
        load.recheck_listing = false;
        self.send_net(NetCommand::WorktreesList {
            folder: std::path::PathBuf::from(folder),
        });
    }

    /// Opens the Warp Agent window (ensuring the headless host first) and starts
    /// a chat inside the worktree checkout. The door call keeps
    /// `workspace: <checkout folder>`, so the attached GUI adds the workspace
    /// row and creates the chat there.
    pub fn worktree_new_chat(&mut self, path: String, cx: &mut Context<Self>) {
        match self.warp_window_launch() {
            Ok(exe) => {
                self.send_net(NetCommand::WorktreeNewChat {
                    folder: path,
                    warp_exe: exe.to_string_lossy().to_string(),
                });
            }
            Err(message) => self.notify_error(message),
        }
        cx.notify();
    }

    /// Hands a worktree's folder to the desktop file manager.
    pub fn worktree_open_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.send_net(NetCommand::OpenFolder { path });
        cx.notify();
    }

    /// Removes one worktree's folder and entry. The net thread runs the git
    /// call; a dirty checkout comes back as an error the row turns into the
    /// explicit force confirm.
    pub fn remove_worktree(&mut self, path: String, force: bool, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        self.send_net(NetCommand::WorktreeRemove {
            folder: std::path::PathBuf::from(folder),
            path,
            force,
        });
        cx.notify();
    }

    /// Why a row could not be removed, while it is that row.
    pub fn worktree_removal_error(&self, path: &str) -> Option<&str> {
        self.worktree_removal
            .as_ref()
            .filter(|(removing, _)| removing == path)
            .map(|(_, error)| error.as_str())
    }

    /// Drops the row's confirm without removing anything.
    pub fn dismiss_worktree_removal(&mut self, cx: &mut Context<Self>) {
        self.worktree_removal = None;
        cx.notify();
    }

    /// Clears the entries whose folders are gone.
    pub fn prune_worktrees(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        self.send_net(NetCommand::WorktreePrune {
            folder: std::path::PathBuf::from(folder),
        });
        cx.notify();
    }

    pub fn open_in_warp(&mut self, folder: String, cx: &mut Context<Self>) {
        match self.warp_window_launch() {
            Ok(exe) => {
                self.send_net(NetCommand::WarpOpen {
                    folder: std::path::PathBuf::from(folder),
                    warp_exe: exe.to_string_lossy().to_string(),
                });
            }
            Err(message) => self.notify_error(message),
        }
        cx.notify();
    }

    /// Titlebar "Open Warp Agent": launch/focus the registered GUI directly.
    /// The headless companion is not required for raising the window, so a
    /// missing CLI never blocks a person from opening Warp Agent.
    pub fn open_warp_agent_window(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings();
        if !settings.warp_agent.enable_warp_agent {
            self.notify_error("Warp Agent is disabled in Settings");
            cx.notify();
            return;
        }
        let Some(exe) = self.warp_launch() else {
            self.notify_error(
                "Warp Agent window could not be opened — update or reinstall Warp Agent",
            );
            cx.notify();
            return;
        };
        self.send_net(NetCommand::WarpAgentWindow {
            warp_exe: exe.to_string_lossy().to_string(),
        });
        cx.notify();
    }

    /// Sends one mutation for the selected repo and marks the rail busy; the
    /// net thread settles the reload.
    pub fn run_git(&mut self, action: GitAction, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        if matches!(action, GitAction::Merge(_)) {
            // the editor opens on the probe that reports the stop, if any
            self.merge_after = Some(folder.clone());
        }
        self.begin_git_job(folder.clone(), action.label());
        self.send_net(NetCommand::Git {
            folder: std::path::PathBuf::from(folder),
            action,
        });
        cx.notify();
    }

    /// The selected repo's running job.
    pub fn running_job(&self) -> Option<&'static str> {
        let folder = self.selected_repo.as_ref()?;
        self.git_jobs.get(folder).copied()
    }

    pub fn git_busy(&self) -> bool {
        self.running_job().is_some()
    }

    /// The selected repo's job that just landed.
    pub fn finished_job(&self) -> Option<&'static str> {
        let (folder, label) = self.git_finished.as_ref()?;
        (self.selected_repo.as_ref() == Some(folder)).then_some(*label)
    }

    /// Holds the past tense on the job's button for a moment.
    fn show_finished(&mut self, folder: String, label: &'static str, cx: &mut Context<Self>) {
        self.git_finished = Some((folder, label));
        self.finished_generation += 1;
        let generation = self.finished_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FINISHED_HOLD).await;
            let _ = this.update(cx, |store, cx| {
                if store.finished_generation == generation {
                    store.git_finished = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Adopts scan results into the tracked list (the Add-Repositories
    /// dialog's Add button): new folders append; known folders keep their
    /// tags. Persists immediately and re-probes the new arrivals.
    pub fn register_repos(
        &mut self,
        found: &[warp_station_core::scan::ScannedRepo],
        cx: &mut Context<Self>,
    ) {
        let previous: Vec<RepoEntry> = self.repos.clone();
        let (mut merged, _) = repo_store::merge_scan(&previous, found);
        // merge_scan drops repos absent from `found`; the dialog adds to the
        // EXISTING list, so union instead
        for existing in &previous {
            if !merged
                .iter()
                .any(|m: &RepoEntry| m.folder_path == existing.folder_path)
            {
                merged.push(existing.clone());
            }
        }
        merged.sort_by_key(|a| a.name.to_lowercase());
        let new_folders: Vec<std::path::PathBuf> = merged
            .iter()
            .filter(|m| !previous.iter().any(|p| p.folder_path == m.folder_path))
            .map(|m| m.folder_path.clone())
            .collect();
        self.repos = merged;
        self.list_version += 1;
        self.reproject();
        // the listing scan rebuilds this list from the persisted scan roots
        // and drops everything else, so the new folders must join the roots
        // (roots are repo folders, like adopt_clone's) or the next rescan —
        // startup, Refresh — erases the add; the cache save below only
        // carries tags and git status across that scan
        if !new_folders.is_empty() {
            self.update_settings(|s| {
                let roots = s.repos.repo_scan_folders.get_or_insert_default();
                for folder in &new_folders {
                    let folder = folder.to_string_lossy().to_string();
                    if !roots
                        .iter()
                        .any(|f| warp_station_core::paths::same_folder_text(f, &folder))
                    {
                        roots.push(folder);
                    }
                }
                roots.sort();
            });
        }
        self.save_cache_now();
        // The dialog's Add (and a clone through it) is the one automatic tag
        // moment: the new repositories get their scan tags above and, with the
        // AI tag switch on, their README pass here.
        self.kick_auto_tags_for(&new_folders);
        if !new_folders.is_empty() {
            self.send_net(NetCommand::ProbeAll {
                folders: new_folders,
            });
        }
        cx.notify();
    }

    /// Adopts a finished clone: its folder joins the persisted scan roots
    /// (the roots are repo folders — this is how the rescan keeps finding it),
    /// the list re-scans, and the bar opens on the clone's Overview.
    pub fn adopt_clone(&mut self, parent_dir: &str, name: &str, cx: &mut Context<Self>) {
        let folder = std::path::PathBuf::from(parent_dir).join(name);
        if !folder.join(".git").is_dir() {
            tracing::warn!(
                "clone destination missing after clone: {}",
                folder.display()
            );
            self.notify_error("The clone landed but could not be added to the list");
            cx.notify();
            return;
        }
        let folder_str = folder.to_string_lossy().to_string();
        self.update_settings(|s| {
            if let Some(roots) = &mut s.repos.repo_scan_folders {
                if !roots
                    .iter()
                    .any(|f| warp_station_core::paths::same_folder_text(f, &folder_str))
                {
                    roots.push(folder_str.clone());
                    roots.sort();
                }
            } else {
                s.repos.repo_scan_folders = Some(vec![folder_str.clone()]);
            }
        });
        // the clone joins the list like any newly added repo: its tags are
        // derived once here (its own folder is the scan root, as it will be
        // for the next scan), never refreshed by later rescans
        let settings = self.settings();
        let tags = warp_station_core::scan::repo_tags(&folder, &folder, &settings.repos);
        let scanned = vec![warp_station_core::scan::ScannedRepo {
            name: name.to_string(),
            folder_path: folder.clone(),
            solution_path: None,
            tags,
        }];
        self.register_repos(&scanned, cx);
        self.kick_scan(&self.settings());
        self.select_repo(&folder_str, cx);
    }

    // ---- toasts -------------------------------------------------------------

    /// The one event walk: the toast lands as always, and the notification
    /// service decides whether the text also reaches the desktop (the
    /// settings' rules — unfocused gate, categories, dedup — all live there).
    /// The publish itself runs on a detached thread, so nothing here waits —
    /// including no context: this never touches a window, only the desktop.
    pub fn notify(&mut self, kind: NoticeKind, text: impl Into<String>) {
        let settings = self.settings().notifications;
        // the tick-tracked focus: `None` before the first tick means the
        // window state is unobserved and reads as visible
        let focused = self.window_focused;
        if let Some(desktop) = self.notices.push(kind, text, focused, &settings) {
            notices::publish_desktop(desktop);
        }
    }

    pub fn notify_success(&mut self, text: impl Into<String>) {
        self.notify(NoticeKind::Success, text);
    }

    pub fn notify_info(&mut self, text: impl Into<String>) {
        self.notify(NoticeKind::Info, text);
    }

    pub fn notify_error(&mut self, text: impl Into<String>) {
        self.notify(NoticeKind::Error, text);
    }

    /// A confirmation with one in-app follow-up press (the discard's Undo).
    pub fn notify_action(
        &mut self,
        kind: NoticeKind,
        text: impl Into<String>,
        action: NoticeAction,
    ) {
        let settings = self.settings().notifications;
        let focused = self.window_focused;
        if let Some(desktop) = self
            .notices
            .push_action(kind, text, action, focused, &settings)
        {
            notices::publish_desktop(desktop);
        }
    }

    /// A watched pipeline's end: the toast always lands, the desktop copy is
    /// gated by its own `notifications.pipelines` switch rather than by the
    /// action-confirmation row a success/error toast usually belongs to.
    fn notify_pipeline(
        &mut self,
        kind: NoticeKind,
        text: impl Into<String>,
        action: Option<NoticeAction>,
    ) {
        let settings = self.settings().notifications;
        let focused = self.window_focused;
        if let Some(desktop) = self.notices.push_for(
            kind,
            warp_station_core::desktop_notifications::Category::PipelineResults,
            text,
            action,
            focused,
            &settings,
        ) {
            notices::publish_desktop(desktop);
        }
    }

    /// One toast per watched run, worded by its outcome. The row's own name
    /// and number are enough; the branch is on screen behind the toast.
    fn announce_run_finished(
        &mut self,
        folder: &str,
        run: &warp_station_core::activity::ActivityRun,
        state: Option<warp_station_core::activity::RunState>,
    ) {
        use warp_station_core::activity::RunState;
        let (kind, outcome) = match state {
            Some(RunState::Succeeded) => (NoticeKind::Success, "passed"),
            Some(RunState::Failed) => (NoticeKind::Error, "failed"),
            Some(RunState::Skipped) => (NoticeKind::Info, "was skipped"),
            _ => return,
        };
        let name = if run.name.trim().is_empty() {
            "Pipeline"
        } else {
            run.name.trim()
        };
        let label = run.label.trim();
        let text = if label.is_empty() {
            format!("Pipeline {name} {outcome}")
        } else {
            format!("Pipeline {name} {label} {outcome}")
        };
        self.notify_pipeline(
            kind,
            text,
            Some(NoticeAction::OpenRun {
                folder: folder.to_string(),
                run: Box::new(run.clone()),
            }),
        );
    }

    /// The toast's close button.
    pub fn dismiss_notice(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.notices.dismiss(id) {
            cx.notify();
        }
    }

    /// Once-per-second tick: drops toasts past their kind's ttl, notifying
    /// only when one actually expired (idle windows stay idle).
    pub fn tick_notices(&mut self, cx: &mut Context<Self>) {
        if self.drain_native_host_events(cx) {
            cx.notify();
        }
        if self.notices.tick() {
            cx.notify();
        }
    }

    /// Apply the host-side native effects the plugin workers queued since the
    /// last beat: in-app toasts and hotkey arming. Returns true when a toast
    /// or error notice landed and the window should repaint.
    fn drain_native_host_events(&mut self, _cx: &mut Context<Self>) -> bool {
        let events = plugins::take_native_host_events();
        if events.is_empty() {
            return false;
        }
        let mut changed = false;
        for event in events {
            match event {
                plugins::NativeHostEvent::Toast { message, kind } => {
                    let kind = match kind {
                        warp_station_core::plugin::NativeToastKind::Info => NoticeKind::Info,
                        warp_station_core::plugin::NativeToastKind::Success => NoticeKind::Success,
                        warp_station_core::plugin::NativeToastKind::Error => NoticeKind::Error,
                    };
                    let settings = self.settings().notifications;
                    let focused = self.window_focused;
                    // In-app only: the plugin's `toast` never becomes a desktop
                    // notification, so the returned DesktopNotice is dropped.
                    let _ = self.notices.push(kind, message, focused, &settings);
                    changed = true;
                }
                plugins::NativeHostEvent::Hotkey {
                    plugin_id,
                    action,
                    enabled,
                } => {
                    changed |= self.apply_native_hotkey_event(&plugin_id, &action, enabled);
                }
            }
        }
        changed
    }

    // ---- focus --------------------------------------------------------------

    /// Whether any open window is the focused one. The notes window counts,
    /// so the user reading notes still counts as "looking at Warp Station".
    fn any_window_focused(cx: &mut App) -> bool {
        cx.windows().into_iter().any(|handle| {
            handle
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false)
        })
    }

    /// The tick's focus poll: keeps `window_focused` current for the
    /// notification gate and the automatic refresh schedule. Any open Warp
    /// Station window counts as focused, so moving between the main window and
    /// Notes does not look like a focus loss.
    pub fn check_window_focus(&mut self, cx: &mut Context<Self>) {
        let focused = Self::any_window_focused(cx);
        self.record_focus(focused, cx);
    }

    /// Records a focus transition. Regaining focus runs the configured scan
    /// once; losing it parks the periodic clock so an unfocused app never
    /// scans. The seam is public so a probe can drive a transition without a
    /// real compositor.
    pub fn record_focus(&mut self, focused: bool, cx: &mut Context<Self>) {
        let previous = self.window_focused;
        self.window_focused = Some(focused);
        if !focused {
            self.next_auto_refresh = None;
            return;
        }
        if previous == Some(true) {
            // steady focus: leave the periodic clock running
            return;
        }
        // Regaining focus re-reads Installer's package state, like the
        // periodic beat does; a package installed/removed while away shows up.
        self.check_plugins(cx);
        if previous == Some(false) && self.settings().repos.auto_refresh_on_focus {
            self.start_auto_refresh(cx);
        } else {
            self.arm_auto_refresh();
        }
    }

    /// The once-per-second tick's automatic refresh: when focused and the
    /// configured minutes have elapsed, rescan the list. The clock is armed
    /// only while focused, so an unfocused app spends nothing.
    pub fn check_auto_refresh(&mut self, now: std::time::Instant, cx: &mut Context<Self>) {
        if self.window_focused != Some(true) {
            return;
        }
        let minutes = self.settings_with(|s| s.repos.auto_refresh_minutes.unwrap_or(0));
        if minutes == 0 {
            self.next_auto_refresh = None;
            return;
        }
        match self.next_auto_refresh {
            Some(due) if now >= due => self.start_auto_refresh(cx),
            Some(_) => {}
            None => self.arm_auto_refresh(),
        }
    }

    /// Re-arms the periodic clock from the current settings. The settings save
    /// calls this when either auto-refresh key changes, so a new interval
    /// applies without a restart.
    pub fn refresh_auto_schedule(&mut self) {
        self.next_auto_refresh = None;
        self.arm_auto_refresh();
    }

    /// The next automatic scan's due time, for the settings page's probe and
    /// the tick (None = parked).
    pub fn auto_refresh_due(&self) -> Option<std::time::Instant> {
        self.next_auto_refresh
    }

    fn arm_auto_refresh(&mut self) {
        let minutes = self.settings_with(|s| s.repos.auto_refresh_minutes.unwrap_or(0));
        self.next_auto_refresh = (self.window_focused == Some(true) && minutes > 0).then(|| {
            std::time::Instant::now() + std::time::Duration::from_secs(u64::from(minutes) * 60)
        });
    }

    /// One automatic pass: the local scan, plus the selected tab's own
    /// content — the scan alone left Changes, History and the platform tabs
    /// stale until a switch or a manual Refresh. The full-list eager activity
    /// set stays off this path; a platform tab asks for its own repository
    /// only, at the configured interval.
    fn start_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.arm_auto_refresh();
        self.refresh_active_tab(cx);
        if self.scanning {
            // an in-flight scan already answers the list half
            return;
        }
        let settings = self.settings();
        self.kick_auto_scan(&settings);
        cx.notify();
    }

    /// Reloads what the selected repository's active tab shows: its changes
    /// always (Changes and the Overview both read them), its history when
    /// History is up, and one repository's activity pass when a platform tab
    /// is. The open pull/run detail follows the same rule as the panel's
    /// Refresh.
    fn refresh_active_tab(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        let path = std::path::PathBuf::from(&folder);
        self.send_net(NetCommand::LoadChanges {
            folder: path.clone(),
        });
        // the listing follows the repository, not the tab on screen: a
        // hidden Worktrees tab must still be fresh when it is opened
        self.kick_worktrees(&folder);
        match self.detail_tab {
            WorkspaceTab::History => {
                if !self.history.is_empty() {
                    self.start_history_pass();
                    self.send_net(NetCommand::LoadHistory { folder: path });
                }
            }
            WorkspaceTab::PullRequests | WorkspaceTab::Issues => {
                self.maybe_activity_kick(std::slice::from_ref(&path), false);
                if self.open_pull.is_some() {
                    self.reload_open_pull();
                }
            }
            WorkspaceTab::Pipelines => {
                self.maybe_activity_kick(std::slice::from_ref(&path), false);
                if self.open_run.is_some() {
                    self.load_run_detail(cx);
                    self.arm_run_follow();
                }
            }
            WorkspaceTab::Overview | WorkspaceTab::Changes | WorkspaceTab::Worktrees => {}
        }
        cx.notify();
    }

    // ---- list shaping ------------------------------------------------------

    /// Clears the tag filter and the group solo filter in one transition
    /// (the toolbar's Clear).
    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.tag_filters.clear();
        self.group_filter = None;
        self.attention_only = false;
        self.reproject();
        self.ensure_row_selected(cx);
        cx.notify();
    }

    /// The scope row's "Needs attention" filter: uncommitted work, an open
    /// issue, or commits still to push. Session-only, like the tag chips.
    pub fn set_attention_only(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.attention_only == on {
            return;
        }
        self.attention_only = on;
        self.reproject();
        self.ensure_row_selected(cx);
        cx.notify();
    }

    /// A sortable header click: the kit's cycle drives both the mode and the
    /// direction, so both land together.
    pub fn set_sort_direction(
        &mut self,
        mode: RepoSortMode,
        ascending: bool,
        cx: &mut Context<Self>,
    ) {
        self.sort_mode = mode;
        self.sort_ascending = ascending;
        self.update_settings(|s| {
            s.repos.sort_mode = mode;
            s.repos.sort_ascending = Some(ascending);
        });
        self.reproject();
        cx.notify();
    }

    /// A group header's chevron: collapses/expands that folder section and
    /// persists the key (absence-meaningful, like sort_ascending).
    pub fn toggle_group_collapse(&mut self, key: &str, cx: &mut Context<Self>) {
        let keys = self.collapsed_groups.get_or_insert_with(Vec::new);
        match keys.iter().position(|k| k == key) {
            Some(ix) => {
                keys.remove(ix);
            }
            None => keys.push(key.to_string()),
        }
        if keys.is_empty() {
            self.collapsed_groups = None;
        }
        self.update_settings(|s| s.repos.collapsed_groups = self.collapsed_groups.clone());
        self.reproject();
        // a collapse can take the selected row off the rail; the detail pane
        // follows the list like it does after every other filter
        self.ensure_row_selected(cx);
        cx.notify();
    }

    /// A group header's solo filter: shows only that group's rows; pressing
    /// the same header's icon again clears it.
    pub fn solo_group(&mut self, key: &str, cx: &mut Context<Self>) {
        self.group_filter = if self.group_filter.as_deref() == Some(key) {
            None
        } else {
            Some(key.to_string())
        };
        self.reproject();
        // soloing another group hides the selected row; the reconcile moves
        // the selection (and the detail) to a row the rail still draws
        self.ensure_row_selected(cx);
        cx.notify();
    }

    /// The Settings save path: flips grouping and re-projects. No rescan —
    /// the repos themselves did not change, only their presentation.
    pub fn set_group_by_root(&mut self, on: bool) {
        if self.group_by_root == on {
            return;
        }
        self.group_by_root = on;
        self.reproject();
    }

    /// The Settings save path: moves the group headers one folder further
    /// up (or down) and re-projects. No rescan, like the toggle —
    /// presentation only, so stale persisted collapse keys (from another
    /// depth) simply stop matching and their groups start expanded.
    pub fn set_group_depth(&mut self, depth: usize) {
        let depth = depth.clamp(1, 4);
        if self.group_depth == depth {
            return;
        }
        self.group_depth = depth;
        self.reproject();
    }

    /// Checks/unchecks one tag-filter chip (OR semantics across the set).
    pub fn clear_tag_filters(&mut self, cx: &mut Context<Self>) {
        self.tag_filters.clear();
        self.reproject();
        cx.notify();
    }

    pub fn toggle_tag_filter(&mut self, tag: &str, cx: &mut Context<Self>) {
        match self
            .tag_filters
            .iter()
            .position(|t| t.eq_ignore_ascii_case(tag))
        {
            Some(ix) => {
                self.tag_filters.remove(ix);
            }
            None => self.tag_filters.push(tag.to_string()),
        }
        self.reproject();
        self.ensure_row_selected(cx);
        cx.notify();
    }

    /// Selects the repo and asks for its workspace. Selecting the selected
    /// repo changes nothing, so it keeps what the rail already loaded.
    pub fn select_repo(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.selected_repo.as_deref() == Some(folder) {
            return;
        }
        self.selected_repo = Some(folder.to_string());
        self.persist_selection_soon(Some(folder.to_string()), cx);
        self.reset_repo_workspace();
        // a draft that finished while this repo was off screen belongs to it
        self.take_pending_wand_draft(folder);
        self.load_repo_workspace(folder);
        // the just-opened repo's GitHub/Azure snapshots re-ask once stale —
        // the rail's counts for it may date back an activity cadence
        self.kick_open_activity(folder);
        cx.notify();
    }

    /// Asks the net thread for what the rail and the workspace views show for
    /// the newly selected repo: its changes, and what GitHub says about it.
    fn load_repo_workspace(&mut self, folder: &str) {
        let path = std::path::PathBuf::from(folder);
        self.send_net(NetCommand::LoadChanges {
            folder: path.clone(),
        });
        // the startup hook loads the workspace before the selection is set, so
        // the folder comes in as an argument rather than from `selected_repo`
        self.kick_worktrees(folder);
        let settings = self.settings();
        if settings.repos.enable_github
            && let Some(gh) = warp_station_core::exe::locate(&settings.repos.github_executable)
        {
            self.send_net(NetCommand::GitHubDetails {
                folder: path,
                gh_exe: gh.to_string_lossy().to_string(),
            });
        }
    }

    /// The selected repo's GitHub page, from whichever pass answered first:
    /// the details request or the background activity pass.
    pub fn selected_github_url(&self) -> Option<String> {
        self.github_details
            .as_ref()
            .and_then(|details| details.url.clone())
            .or_else(|| {
                let folder = self.selected_repo.as_ref()?;
                self.github_by_folder.get(folder)?.url.clone()
            })
    }

    /// Shows `tab` in the detail pane, and records it as the current tab's
    /// resting view so a restart opens the pane where the user left it.
    pub fn open_detail_tab(&mut self, tab: WorkspaceTab, cx: &mut Context<Self>) {
        let before_detail = self.detail_tab;
        let before_home = self.home_tab;
        let before_tabs = self.repo_tabs.clone();
        let before_active = self.active_repo_tab.clone();
        // picking a tab leaves the merge editor, which is not a tab
        self.merge_editor_open = false;
        self.detail_tab = tab;
        if tab == WorkspaceTab::Worktrees {
            self.load_worktrees(cx);
        }
        match &self.active_repo_tab {
            Some(folder) => {
                if let Some(entry) = self.repo_tabs.iter_mut().find(|t| &t.folder == folder) {
                    entry.tab = tab;
                }
            }
            None => self.home_tab = tab,
        }
        // Re-clicking the tab that is already on screen must not rewrite the
        // settings file: only an actual arrangement change is persisted.
        if self.detail_tab != before_detail
            || self.home_tab != before_home
            || self.repo_tabs != before_tabs
            || self.active_repo_tab != before_active
        {
            self.save_repo_tabs();
        }
        cx.notify();
    }

    fn gh_exe(&self) -> Option<String> {
        let settings = self.settings();
        if !settings.repos.enable_github {
            return None;
        }
        warp_station_core::exe::locate(&settings.repos.github_executable)
            .map(|gh| gh.to_string_lossy().to_string())
    }

    /// Whether a platform answers this repository at all: the switch is on,
    /// and for Azure the pass resolved the remote.
    pub fn source_shown(
        &self,
        folder: &str,
        source: warp_station_core::activity::ActivitySource,
    ) -> bool {
        match source {
            warp_station_core::activity::ActivitySource::GitHub => {
                // The switch alone would count an Azure-only repository as a
                // GitHub source, so the New verb and the empty-state copy
                // pointed at GitHub for a repo it has never seen. Keep the
                // row "loading" until the probe settles, keep a repository
                // with a GitHub remote shown through a failed probe, and stop
                // showing one that settled unavailable without a remote.
                self.settings().repos.enable_github
                    && (self
                        .github_by_folder
                        .get(folder)
                        .is_none_or(|snapshot| snapshot.available)
                        || self.repos.iter().any(|repo| {
                            repo.folder_path.to_string_lossy().as_ref() == folder
                                && repo.github_web_url.is_some()
                        }))
            }
            warp_station_core::activity::ActivitySource::Azure => {
                self.settings().repos.enable_azure_devops
                    && self
                        .azure_by_folder
                        .get(folder)
                        .is_some_and(|snapshot| snapshot.available)
            }
        }
    }

    /// Forgets one kind's closed rows for a repo on both platforms: a merge, a
    /// close, a create or a refresh can move a row between the lists.
    fn forget_closed(&mut self, folder: &str, pull_requests: bool) {
        for source in [
            warp_station_core::activity::ActivitySource::GitHub,
            warp_station_core::activity::ActivitySource::Azure,
        ] {
            let key = (folder.to_string(), pull_requests, source);
            self.closed.remove(&key);
            self.closed_requested.remove(&key);
            self.closed_failed.remove(&key);
        }
    }

    /// Asks once for the selected repo's closed list, on every source that can
    /// answer. The tab calls this as it draws; the guard sets make that a
    /// no-op after the first ask and after a failure, so drawing cannot
    /// re-request (audit A2).
    pub fn load_closed(&mut self, pull_requests: bool) {
        use warp_station_core::activity::ActivitySource;
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        let github_on = self.settings().repos.enable_github;
        let azure = self.settings();
        let azure_on = azure.repos.enable_azure_devops;
        // a source that resolved nothing last pass cannot answer a closed
        // list either, so it is not asked
        let azure_available = self
            .azure_by_folder
            .get(&folder)
            .is_some_and(|snapshot| snapshot.available);

        if github_on {
            let key = (folder.clone(), pull_requests, ActivitySource::GitHub);
            if !self.closed_requested.contains(&key) && !self.closed_failed.contains(&key) {
                match self.gh_exe() {
                    Some(gh_exe) => {
                        self.closed_failed.remove(&key);
                        self.closed_requested.insert(key);
                        self.send_net(NetCommand::GitHubClosed {
                            folder: std::path::PathBuf::from(&folder),
                            gh_exe,
                            pull_requests,
                        });
                    }
                    // no gh: the same failure surface the tab shows for a
                    // failed request
                    None => {
                        self.closed_failed.insert(key);
                    }
                }
            }
        }

        if azure_on && azure_available {
            let key = (folder.clone(), pull_requests, ActivitySource::Azure);
            if !self.closed_requested.contains(&key) && !self.closed_failed.contains(&key) {
                match warp_station_core::azure::resolve_pat(&azure.repos.azure_devops_pat) {
                    Some(pat) => {
                        self.closed_failed.remove(&key);
                        self.closed_requested.insert(key);
                        self.send_net(NetCommand::AzureClosed {
                            folder: std::path::PathBuf::from(&folder),
                            pat,
                            custom_base: azure.repos.azure_devops_url.clone(),
                            pull_requests,
                        });
                    }
                    None => {
                        self.closed_failed.insert(key);
                    }
                }
            }
        }
    }

    /// The closed tab's Retry: forget both guards for both sources, then ask
    /// again for the selected repo.
    pub fn retry_closed(&mut self, pull_requests: bool) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        for source in [
            warp_station_core::activity::ActivitySource::GitHub,
            warp_station_core::activity::ActivitySource::Azure,
        ] {
            let key = (folder.clone(), pull_requests, source);
            self.closed_requested.remove(&key);
            self.closed_failed.remove(&key);
        }
        self.load_closed(pull_requests);
    }

    /// Appearance applies at once, without Save. The desktop's own wish stands
    /// when the switch goes off.
    pub fn set_reduce_motion(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|s| s.general.reduce_motion = on);
        warpui_kit_core::motion::set_reduced(
            on || warpui_kit_core::motion::system_prefers_reduced(),
        );
        cx.notify();
    }

    pub fn issue_sort(&self) -> warp_station_core::activity::IssueSort {
        warp_station_core::activity::IssueSort::from_key(
            self.settings().repos.issue_sort.as_deref(),
        )
    }

    pub fn set_issue_sort(
        &mut self,
        sort: warp_station_core::activity::IssueSort,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(|s| s.repos.issue_sort = Some(sort.key().to_string()));
        cx.notify();
    }

    /// Turns the detail pane into `item`, a row of the Pull requests tab. The
    /// row's own fields carry the head until the full view answers.
    /// The row the tab's detail shows, whichever platform it came from.
    pub fn open_activity(
        &self,
        pull_requests: bool,
    ) -> Option<warp_station_core::activity::ActivityItem> {
        let selected = self.selected_repo.as_deref()?;
        if pull_requests {
            // the pane is one or the other: an Azure pull request owns it
            // when one is open, the GitHub one otherwise
            if let Some(open) = self
                .open_azure_pull
                .as_ref()
                .filter(|open| open.folder == selected)
            {
                let item = &open.item;
                return Some(warp_station_core::activity::ActivityItem {
                    source: warp_station_core::activity::ActivitySource::Azure,
                    kind: warp_station_core::activity::ActivityKind::PullRequest,
                    number: item.number,
                    title: item.title.clone(),
                    url: item.url.clone(),
                    state: item.state.clone(),
                    ..Default::default()
                });
            }
            let open = self
                .open_pull
                .as_ref()
                .filter(|open| open.folder == selected)?;
            let item = &open.item;
            Some(warp_station_core::activity::ActivityItem {
                source: warp_station_core::activity::ActivitySource::GitHub,
                kind: warp_station_core::activity::ActivityKind::PullRequest,
                number: item.number,
                title: item.title.clone(),
                url: item.url.clone(),
                ..Default::default()
            })
        } else {
            let open = self
                .open_issue
                .as_ref()
                .filter(|open| open.folder == selected)?;
            let item = &open.item;
            Some(warp_station_core::activity::ActivityItem {
                source: warp_station_core::activity::ActivitySource::GitHub,
                kind: warp_station_core::activity::ActivityKind::Issue,
                number: item.number,
                title: item.title.clone(),
                url: item.url.clone(),
                ..Default::default()
            })
        }
    }

    /// Opens a row's own pane, by the platform that answered and what the row
    /// is. A work item has no pane yet, so it opens on Azure.
    pub fn open_activity_row(
        &mut self,
        item: warp_station_core::activity::ActivityItem,
        cx: &mut Context<Self>,
    ) {
        use warp_station_core::activity::{ActivityKind, ActivitySource};
        match (item.source, item.kind) {
            (ActivitySource::GitHub, ActivityKind::PullRequest) => {
                self.open_pull_request(item.to_github_item(), cx)
            }
            (ActivitySource::GitHub, ActivityKind::Issue) => {
                self.open_issue(item.to_github_item(), cx)
            }
            (ActivitySource::Azure, ActivityKind::PullRequest) => {
                self.open_azure_pull(item.to_azure_item(), cx)
            }
            (ActivitySource::Azure, ActivityKind::Issue) => {
                if !item.url.is_empty() {
                    let _ = warp_station_core::terminal::open_url(&item.url);
                }
            }
        }
    }

    pub fn open_pull_request(
        &mut self,
        item: warp_station_core::github::GitHubItem,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        // the pull request is the Pull requests tab's detail, so the tab comes
        // with it — a press on the Overview's row lands here
        if self.detail_tab != WorkspaceTab::PullRequests {
            self.open_detail_tab(WorkspaceTab::PullRequests, cx);
        }
        self.pull_acting = false;
        self.confirm_abandon = None;
        self.new_pull = None;
        self.compare = None;
        self.compare_requested.clear();
        self.pull_created = false;
        self.new_pull_requested = false;
        self.open_run = None;
        self.run_follow = None;
        self.open_azure_pull = None;
        self.azure_pull_requested.clear();
        self.confirm_azure_abandon = None;
        self.open_pull = Some(Arc::new(OpenPull {
            folder,
            item,
            pull: None,
            failed: false,
            merging: false,
            merge_armed: false,
        }));
        self.reload_open_pull();
        cx.notify();
    }

    /// Turns the Issues tab's detail column into `item`, a row of the list. The
    /// row's own fields carry the head until the full view answers.
    pub fn open_issue(
        &mut self,
        item: warp_station_core::github::GitHubItem,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        // the issue is the Issues tab's detail, so the tab comes with it
        if self.detail_tab != WorkspaceTab::Issues {
            self.open_detail_tab(WorkspaceTab::Issues, cx);
        }
        self.open_issue = Some(OpenIssue {
            folder,
            item,
            issue: None,
            failed: false,
        });
        self.reload_open_issue();
        cx.notify();
    }

    fn reload_open_issue(&mut self) {
        let Some(open) = &self.open_issue else { return };
        let number = open.item.number;
        if let Some(gh_exe) = self.gh_exe() {
            self.send_net(NetCommand::GitHubIssue {
                folder: std::path::PathBuf::from(&open.folder),
                gh_exe,
                number,
            });
        }
    }

    /// Back, or Escape, on the Issues tab. Returns whether an issue was open.
    pub fn close_issue(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.open_issue.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    fn reload_open_pull(&mut self) {
        let Some(open) = &self.open_pull else { return };
        let number = open.item.number;
        let key = (open.folder.clone(), number);
        // the full view may name different files than the one before it
        self.pull_diff.remove(&key);
        self.pull_diff_requested.remove(&key);
        if let Some(gh_exe) = self.gh_exe() {
            self.send_net(NetCommand::GitHubPull {
                folder: std::path::PathBuf::from(&open.folder),
                gh_exe,
                number,
            });
        }
    }

    /// The selected pull request's patch, asked for once per (folder, number).
    /// The Files tab calls this as it draws, so the call rides the same guard
    /// the closed lists use and drawing cannot re-request.
    pub fn load_pull_diff(&mut self) {
        let Some(open) = self.open_pull.as_ref() else {
            return;
        };
        let key = (open.folder.clone(), open.item.number);
        if self.pull_diff.contains_key(&key) || !self.pull_diff_requested.insert(key.clone()) {
            return;
        }
        let Some(gh_exe) = self.gh_exe() else {
            // no gh means no patch: say so instead of leaving the tab loading
            self.pull_diff.insert(key, None);
            return;
        };
        self.send_net(NetCommand::GitHubPullDiff {
            folder: std::path::PathBuf::from(&open.folder),
            gh_exe,
            number: open.item.number,
        });
    }

    /// One commit's files, asked for once per (folder, SHA).
    pub fn load_pull_commit_files(&mut self, sha: &str) {
        let Some(open) = self.open_pull.as_ref() else {
            return;
        };
        let key = (open.folder.clone(), sha.to_string());
        if self.pull_commit_files.contains_key(&key)
            || !self.pull_commits_requested.insert(key.clone())
        {
            return;
        }
        let Some(gh_exe) = self.gh_exe() else {
            self.pull_commit_files.insert(key, None);
            return;
        };
        self.send_net(NetCommand::GitHubPullCommitFiles {
            folder: std::path::PathBuf::from(&open.folder),
            gh_exe,
            sha: sha.to_string(),
        });
    }

    /// One verb on the selected pull request. The head's buttons stay dead
    /// until it answers.
    pub fn act_on_pull(
        &mut self,
        action: warp_station_core::github::PullAction,
        cx: &mut Context<Self>,
    ) {
        if self.pull_acting {
            return;
        }
        let Some(gh_exe) = self.gh_exe() else {
            return;
        };
        let Some(open) = self.open_pull.as_ref() else {
            return;
        };
        self.pull_acting = true;
        self.send_net(NetCommand::GitHubPullAction {
            folder: std::path::PathBuf::from(&open.folder),
            gh_exe,
            number: open.item.number,
            action,
        });
        cx.notify();
    }

    // ---- the Pipelines tab's run --------------------------------------------

    /// The Azure credentials the per-thing calls need: the PAT and the custom
    /// server URL, when the column is on and a token is configured.
    fn azure_auth(&self) -> Option<(String, String)> {
        let settings = self.settings();
        if !settings.repos.enable_azure_devops {
            return None;
        }
        let pat = warp_station_core::azure::resolve_pat(&settings.repos.azure_devops_pat)?;
        Some((pat, settings.repos.azure_devops_url.clone()))
    }

    /// Selects a run in the Pipelines tab and asks its own source for the
    /// stages and the log.
    pub fn open_run(
        &mut self,
        run: warp_station_core::activity::ActivityRun,
        cx: &mut Context<Self>,
    ) {
        self.open_run_with(run, false, cx);
    }

    /// [`Self::open_run`], with the merge watch's flag: the first finished
    /// answer raises a toast even if the run was over when it was opened.
    fn open_run_with(
        &mut self,
        run: warp_station_core::activity::ActivityRun,
        announce_finish: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        self.open_run = Some(Arc::new(OpenRun {
            folder,
            run,
            detail: None,
            failed: false,
            announce_finish,
        }));
        // a click (or the watch resolving) ends the wait for a run to appear
        self.pipeline_watch = None;
        self.run_follow = None;
        self.load_run_detail(cx);
        self.arm_run_follow();
        cx.notify();
    }

    /// Back, and the narrow pane's Escape. Returns whether a run was open.
    pub fn close_run(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.open_run.take().is_some();
        self.run_follow = None;
        if open {
            cx.notify();
        }
        open
    }

    /// The runs of one repository from both sources, newest first. The
    /// Pipelines list and the merge watch read the same assembly, so the
    /// branch focus can never show a row the watch would not pick.
    pub fn runs_for(&self, folder: &str) -> Vec<warp_station_core::activity::ActivityRun> {
        use warp_station_core::activity::{ActivityRun, ActivitySource};
        let mut runs = Vec::new();
        if let Some(snapshot) = self
            .azure_by_folder
            .get(folder)
            .filter(|snapshot| snapshot.available)
        {
            runs.extend(snapshot.pipelines.iter().map(ActivityRun::of_azure));
        }
        if self.source_shown(folder, ActivitySource::GitHub)
            && let Some(snapshot) = self
                .github_by_folder
                .get(folder)
                .filter(|snapshot| snapshot.available)
        {
            runs.extend(snapshot.runs.iter().map(ActivityRun::of_github));
        }
        warp_station_core::activity::sort_newest_first(&mut runs);
        runs
    }

    /// [`Self::runs_for`] narrowed to the merged pull request's target branch,
    /// while that focus is set.
    pub fn focused_runs(&self, folder: &str) -> Vec<warp_station_core::activity::ActivityRun> {
        let mut runs = self.runs_for(folder);
        if let Some(branch) = self.pipeline_branch.as_deref() {
            runs.retain(|run| run.display_branch().as_deref() == Some(branch));
        }
        runs
    }

    fn newest_run_on_branch(
        &self,
        folder: &str,
        branch: &str,
        since: Option<chrono::DateTime<chrono::Local>>,
    ) -> Option<warp_station_core::activity::ActivityRun> {
        self.runs_for(folder).into_iter().find(|run| {
            run.display_branch().as_deref() == Some(branch) && run_started_after(run, since)
        })
    }

    /// The merge success hook: the Workflow setting moves the pane to the
    /// pipeline the merge started. With the master off the same step is the
    /// pull request's Pipelines button, one click away.
    fn maybe_watch_pipelines_after_merge(
        &mut self,
        branch: Option<String>,
        since: Option<chrono::DateTime<chrono::Local>>,
        cx: &mut Context<Self>,
    ) {
        let workflow = self.settings().workflow;
        if !workflow.auto_advance || !workflow.open_pipelines_after_merge {
            return;
        }
        let Some(branch) = branch.filter(|branch| !branch.trim().is_empty()) else {
            return;
        };
        self.watch_pipelines_for(branch, since, true, cx);
    }

    /// The merged pull request's next step: open Pipelines on `branch`, select
    /// its newest run, and follow it. When the merge-triggered run has not
    /// appeared yet, wait for the list to name it and open it then.
    ///
    /// `branch` is the merge target (`base_ref_name` / Azure's `target`), not
    /// the source branch: the merge commit and its run land there.
    pub fn watch_pipelines_for(
        &mut self,
        branch: String,
        since: Option<chrono::DateTime<chrono::Local>>,
        announce: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        let branch = branch.trim().trim_start_matches("refs/heads/").to_string();
        if branch.is_empty() {
            return;
        }
        let flow_branch = self.flow_branch();
        self.open_detail_tab(WorkspaceTab::Pipelines, cx);
        // the Azure pull request lives in this column: the run list takes it
        self.open_azure_pull = None;
        self.azure_pull_requested.clear();
        self.confirm_azure_abandon = None;
        self.pipeline_branch = Some(branch.clone());
        self.close_run(cx);
        if let Some(run) = self.newest_run_on_branch(&folder, &branch, since) {
            if let Some(flow_branch) = flow_branch.as_deref() {
                self.note_flow_run(&folder, flow_branch, &run);
            }
            self.open_run_with(run, announce, cx);
        } else {
            let now = std::time::Instant::now();
            self.pipeline_watch = Some(PipelineWatch {
                folder: folder.clone(),
                branch,
                flow_branch: flow_branch.clone(),
                since,
                announce,
                next_poll: now,
                until: now + PIPELINE_WATCH_MAX,
            });
            // first read now; the once-a-second beat keeps it going
            self.check_pipeline_watch(now, cx);
        }
        if let Some(target) = self.pipeline_branch.clone() {
            self.start_pipeline_gate(&folder, &target, since, flow_branch, cx);
        }
        cx.notify();
    }

    /// The branch chip's X: back to the repository's whole run list. The open
    /// run stays open.
    pub fn clear_pipeline_branch(&mut self, cx: &mut Context<Self>) {
        let had_focus = self.pipeline_branch.take().is_some();
        let was_waiting = self.pipeline_watch.take().is_some();
        let was_gating = self.pipeline_gate.take().is_some();
        if had_focus || was_waiting || was_gating {
            cx.notify();
        }
    }

    /// Whether the Pipelines tab is waiting for a merge-triggered run to
    /// appear: the toolbar's spinner and the probes' handle.
    pub fn pipeline_watch_active(&self) -> bool {
        self.pipeline_watch.is_some()
    }

    /// One watch poll: re-read the lightweight runs list until the branch's
    /// first run appears, or the wait expires. The list's answer resolves the
    /// watch in [`Self::resolve_pipeline_watch`].
    fn check_pipeline_watch(&mut self, now: std::time::Instant, cx: &mut Context<Self>) {
        let Some(mut watch) = self.pipeline_watch.clone() else {
            return;
        };
        if self.selected_repo.as_deref() != Some(watch.folder.as_str()) {
            self.pipeline_watch = None;
            return;
        }
        if now >= watch.until {
            // a merge that starts no pipeline is not an error: stop quietly
            self.pipeline_watch = None;
            cx.notify();
            return;
        }
        if now < watch.next_poll {
            return;
        }
        watch.next_poll = now + PIPELINE_WATCH;
        self.pipeline_watch = Some(watch.clone());
        self.follow_runs(&watch.folder, now);
    }

    /// The runs list answered while the focus was waiting: the first run on
    /// the branch is opened and followed.
    fn resolve_pipeline_watch(&mut self, cx: &mut Context<Self>) {
        let Some(watch) = self.pipeline_watch.clone() else {
            return;
        };
        if self.selected_repo.as_deref() != Some(watch.folder.as_str()) {
            self.pipeline_watch = None;
            return;
        }
        let Some(run) = self.newest_run_on_branch(&watch.folder, &watch.branch, watch.since) else {
            return;
        };
        if let Some(flow_branch) = watch.flow_branch.as_deref() {
            self.note_flow_run(&watch.folder, flow_branch, &run);
        }
        self.open_run_with(run, watch.announce, cx);
        self.start_pipeline_gate(
            &watch.folder,
            &watch.branch,
            watch.since,
            watch.flow_branch.clone(),
            cx,
        );
    }

    // ---- the watch-all merge gate ------------------------------------------

    /// The runs on the focus branch since the merge, tallied. The gate never
    /// reads a run's detail; it only reads the lightweight runs list, so the
    /// open run's own follow stays the only detail cadence.
    fn gate_flow(&self, gate: &PipelineGate, settled: bool) -> FlowGate {
        use warp_station_core::activity::RunState;
        let mut flow = FlowGate {
            total: gate.runs.len(),
            settled,
            at: Some(chrono::Local::now().to_rfc3339()),
            ..Default::default()
        };
        for state in gate.runs.values() {
            match state {
                RunState::Succeeded => flow.passed += 1,
                RunState::Failed => flow.failed += 1,
                RunState::Skipped => flow.skipped += 1,
                RunState::Running | RunState::Queued => flow.running += 1,
            }
        }
        flow
    }

    /// Starts the watch-all tally when the setting is on and the branch
    /// already has a run. The list answer keeps it current.
    fn start_pipeline_gate(
        &mut self,
        folder: &str,
        branch: &str,
        since: Option<chrono::DateTime<chrono::Local>>,
        flow_branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.settings().workflow.watch_all_runs_on_branch {
            return;
        }
        let runs: Vec<warp_station_core::activity::ActivityRun> = self
            .runs_for(folder)
            .into_iter()
            .filter(|run| {
                run.display_branch().as_deref() == Some(branch) && run_started_after(run, since)
            })
            .collect();
        if runs.is_empty() {
            return;
        }
        let mut states = std::collections::BTreeMap::new();
        for run in &runs {
            states.insert((run.source, run.id), run.state);
        }
        let now = std::time::Instant::now();
        let gate = PipelineGate {
            folder: folder.to_string(),
            branch: branch.to_string(),
            flow_branch,
            since,
            runs: states,
            quiet_polls: 0,
            next_poll: now + PIPELINE_WATCH,
            until: now + PIPELINE_GATE_MAX,
        };
        let flow = self.gate_flow(&gate, false);
        if let Some(flow_branch) = gate.flow_branch.as_deref() {
            self.note_flow_gate(folder, flow_branch, flow);
        }
        self.pipeline_gate = Some(gate);
        cx.notify();
    }

    /// One runs-list answer: fold every run on the branch into the tally, and
    /// settle after two quiet answers. A newly started run resets the quiet
    /// count, so a workflow that starts a beat later still joins the gate.
    fn update_pipeline_gate(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(mut gate) = self.pipeline_gate.clone() else {
            return;
        };
        if gate.folder != folder {
            return;
        }
        let runs: Vec<warp_station_core::activity::ActivityRun> = self
            .runs_for(folder)
            .into_iter()
            .filter(|run| {
                run.display_branch().as_deref() == Some(gate.branch.as_str())
                    && run_started_after(run, gate.since)
            })
            .collect();
        let mut states = std::collections::BTreeMap::new();
        let mut running = 0;
        for run in &runs {
            states.insert((run.source, run.id), run.state);
            if run.is_running() || run.state == warp_station_core::activity::RunState::Queued {
                running += 1;
            }
        }
        // a run that dropped off the list's window keeps its last finished
        // state; only a running one is allowed to disappear
        for (key, state) in &gate.runs {
            if !states.contains_key(key)
                && !matches!(
                    state,
                    warp_station_core::activity::RunState::Running
                        | warp_station_core::activity::RunState::Queued
                )
            {
                states.insert(*key, *state);
            }
        }
        gate.runs = states;
        gate.quiet_polls = if running > 0 { 0 } else { gate.quiet_polls + 1 };
        let flow = self.gate_flow(&gate, running == 0 && gate.quiet_polls >= 2);
        if let Some(flow_branch) = gate.flow_branch.as_deref() {
            self.note_flow_gate(folder, flow_branch, flow);
        }
        if running == 0 && gate.quiet_polls >= 2 {
            self.settle_pipeline_gate(gate);
        } else {
            self.pipeline_gate = Some(gate);
        }
        cx.notify();
    }

    /// The gate's one toast: "Merge gate on main: 2 of 3 passed". A failure
    /// leads; the action opens the newest failed run, or the newest run.
    fn settle_pipeline_gate(&mut self, gate: PipelineGate) {
        let flow = self.gate_flow(&gate, true);
        if let Some(flow_branch) = gate.flow_branch.as_deref() {
            self.note_flow_gate(&gate.folder, flow_branch, flow.clone());
        }
        self.pipeline_gate = None;
        if flow.total == 0 {
            return;
        }
        let kind = if flow.failed > 0 {
            NoticeKind::Error
        } else if flow.all_passed() {
            NoticeKind::Success
        } else {
            NoticeKind::Info
        };
        let runs = self.runs_for(&gate.folder);
        let action = runs
            .iter()
            .find(|run| run.state == warp_station_core::activity::RunState::Failed)
            .or_else(|| runs.first())
            .map(|run| NoticeAction::OpenRun {
                folder: gate.folder.clone(),
                run: Box::new(run.clone()),
            });
        let text = format!("Merge gate on {}: {}", gate.branch, flow.summary());
        self.notify_pipeline(kind, text, action);
    }

    /// One gate poll: the list read is the gate's only request. The open run's
    /// detail follow keeps its own cadence.
    fn check_pipeline_gate(&mut self, now: std::time::Instant, cx: &mut Context<Self>) {
        let Some(mut gate) = self.pipeline_gate.clone() else {
            return;
        };
        if self.selected_repo.as_deref() != Some(gate.folder.as_str()) {
            self.pipeline_gate = None;
            return;
        }
        if now >= gate.until {
            // a stuck run is not a result: stop watching without a toast
            self.pipeline_gate = None;
            cx.notify();
            return;
        }
        if now < gate.next_poll {
            return;
        }
        gate.next_poll = now + PIPELINE_WATCH;
        self.pipeline_gate = Some(gate.clone());
        self.follow_runs(&gate.folder, now);
    }

    // ---- the Changes flow strip --------------------------------------------

    /// Writes the flow cache at most once per change; it is a small JSON file
    /// and the events that touch it are pushes, merges and run ends, not
    /// render ticks.
    fn save_flow(&mut self) {
        let Some(path) = self.flow_cache_path.clone() else {
            return;
        };
        if let Err(err) = warp_station_core::flow::save_to(&path, &self.flow) {
            tracing::warn!("could not save the flow cache: {err}");
        }
    }

    fn update_flow(&mut self, folder: &str, branch: &str, change: impl FnOnce(&mut FlowRecord)) {
        let now = chrono::Local::now().to_rfc3339();
        {
            let record = self.flow.record(folder, branch, now);
            change(record);
        }
        self.save_flow();
    }

    fn flow_branch(&self) -> Option<String> {
        let branch = self.selected_entry()?.git_branch_name.clone()?;
        (!branch.is_empty() && branch != "(detached)").then_some(branch)
    }

    /// A successful push on the selected branch starts or refreshes its flow.
    /// The default branch has no pull-request path, so it writes nothing.
    pub fn note_flow_push(&mut self, folder: &str) {
        if self.selected_repo.as_deref() != Some(folder) {
            return;
        }
        let Some(branch) = self.flow_branch() else {
            return;
        };
        if branch == self.default_branch() {
            return;
        }
        let now = chrono::Local::now().to_rfc3339();
        self.update_flow(folder, &branch, |record| record.begin_push(now));
    }

    fn note_flow_pull(&mut self, folder: &str, pull: FlowPull) {
        if pull.head.trim().is_empty() {
            return;
        }
        let branch = pull.head.clone();
        self.update_flow(folder, &branch, move |record| {
            // a detail read that raced the merge must not turn the finished
            // step back into "open"
            let stale_open = record.pull.as_ref().is_some_and(|old| {
                old.state == FlowPullState::Merged
                    && old.source == pull.source
                    && old.number == pull.number
                    && pull.state == FlowPullState::Open
            });
            if !stale_open {
                record.pull = Some(pull);
            }
        });
    }

    fn note_flow_merge(
        &mut self,
        folder: &str,
        head: &str,
        target: &str,
        source: warp_station_core::activity::ActivitySource,
        number: u64,
        merged_at: Option<String>,
    ) {
        let head = head.trim();
        if head.is_empty() {
            return;
        }
        let at = merged_at.unwrap_or_else(|| chrono::Local::now().to_rfc3339());
        let target = target.trim_start_matches("refs/heads/").to_string();
        self.update_flow(folder, head, |record| {
            let pull = record.pull.get_or_insert_with(|| FlowPull {
                source,
                number,
                title: String::new(),
                state: FlowPullState::Open,
                head: head.to_string(),
                target: target.clone(),
                url: None,
                merged_at: None,
            });
            pull.state = FlowPullState::Merged;
            pull.target = target;
            pull.merged_at = Some(at);
        });
    }

    fn note_flow_run(
        &mut self,
        folder: &str,
        branch: &str,
        run: &warp_station_core::activity::ActivityRun,
    ) {
        self.update_flow(folder, branch, |record| {
            record.run = Some(FlowRun::of(run));
        });
    }

    fn note_flow_gate(&mut self, folder: &str, branch: &str, gate: FlowGate) {
        self.update_flow(folder, branch, |record| record.gate = Some(gate));
    }

    /// The live pull request for a branch, newest answer first: the open
    /// lists, then the open detail (which can be merged/closed), then the
    /// record.
    fn live_flow_pull(&self, folder: &str, branch: &str) -> Option<FlowPull> {
        use warp_station_core::activity::ActivitySource;
        let pull_state = |state: &str| match state {
            "MERGED" | "completed" => FlowPullState::Merged,
            "CLOSED" | "abandoned" => FlowPullState::Closed,
            _ => FlowPullState::Open,
        };
        if let Some(snapshot) = self
            .github_by_folder
            .get(folder)
            .filter(|snapshot| snapshot.available)
            && let Some(item) = snapshot
                .pulls
                .iter()
                .find(|pull| pull.head_ref_name.as_deref() == Some(branch))
        {
            return Some(FlowPull {
                source: ActivitySource::GitHub,
                number: item.number,
                title: item.title.clone(),
                state: pull_state(item.state.as_deref().unwrap_or("OPEN")),
                head: branch.to_string(),
                target: item.base_ref_name.clone().unwrap_or_default(),
                url: (!item.url.is_empty()).then(|| item.url.clone()),
                merged_at: None,
            });
        }
        if let Some(snapshot) = self
            .azure_by_folder
            .get(folder)
            .filter(|snapshot| snapshot.available)
            && let Some(item) = snapshot.pulls.iter().find(|pull| {
                pull.source_ref_name
                    .as_deref()
                    .map(|source| source.trim_start_matches("refs/heads/"))
                    == Some(branch)
            })
        {
            return Some(FlowPull {
                source: ActivitySource::Azure,
                number: item.number,
                title: item.title.clone(),
                state: pull_state(item.state.as_deref().unwrap_or("active")),
                head: branch.to_string(),
                target: item
                    .target_ref_name
                    .as_deref()
                    .unwrap_or_default()
                    .trim_start_matches("refs/heads/")
                    .to_string(),
                url: (!item.url.is_empty()).then(|| item.url.clone()),
                merged_at: None,
            });
        }
        if let Some(open) = self.open_pull.as_ref().filter(|open| open.folder == folder) {
            let pull = open.pull.as_ref();
            let head = pull
                .map(|pull| pull.head_ref_name.as_str())
                .or(open.item.head_ref_name.as_deref());
            if head == Some(branch) {
                let state = pull
                    .map(|pull| pull.state.as_str())
                    .or(open.item.state.as_deref())
                    .unwrap_or("OPEN");
                return Some(FlowPull {
                    source: ActivitySource::GitHub,
                    number: open.item.number,
                    title: pull.map_or_else(|| open.item.title.clone(), |pull| pull.title.clone()),
                    state: pull_state(state),
                    head: branch.to_string(),
                    target: pull
                        .map(|pull| pull.base_ref_name.clone())
                        .or(open.item.base_ref_name.clone())
                        .unwrap_or_default(),
                    url: pull
                        .map(|pull| pull.url.clone())
                        .or((!open.item.url.is_empty()).then(|| open.item.url.clone())),
                    merged_at: pull.and_then(|pull| pull.merged_at.clone()),
                });
            }
        }
        if let Some(open) = self
            .open_azure_pull
            .as_ref()
            .filter(|open| open.folder == folder)
        {
            let detail = open.detail.as_ref().map(|detail| &detail.pull);
            let head = detail.map(|pull| pull.source_branch()).or_else(|| {
                open.item
                    .source_ref_name
                    .as_deref()
                    .map(|source| source.trim_start_matches("refs/heads/").to_string())
            });
            if head.as_deref() == Some(branch) {
                let state = detail
                    .map(|pull| pull.status.as_str())
                    .or(open.item.state.as_deref())
                    .unwrap_or("active");
                return Some(FlowPull {
                    source: ActivitySource::Azure,
                    number: open.item.number,
                    title: detail
                        .map_or_else(|| open.item.title.clone(), |pull| pull.title.clone()),
                    state: pull_state(state),
                    head: branch.to_string(),
                    target: detail
                        .map(|pull| pull.target_branch())
                        .or_else(|| {
                            open.item
                                .target_ref_name
                                .as_deref()
                                .map(|target| target.trim_start_matches("refs/heads/").to_string())
                        })
                        .unwrap_or_default(),
                    url: detail
                        .and_then(|pull| pull.url.clone())
                        .or((!open.item.url.is_empty()).then(|| open.item.url.clone())),
                    merged_at: detail.and_then(|pull| pull.closed.clone()),
                });
            }
        }
        None
    }

    /// The record's run with the live list and the open detail applied over
    /// it; when there is no record, a merged pull's newest run on the target
    /// is the fallback.
    fn flow_run(
        &self,
        folder: &str,
        record: Option<&FlowRecord>,
        pull: Option<&FlowPull>,
    ) -> Option<FlowRun> {
        let mut run = record.and_then(|record| record.run.clone());
        if let Some(run) = run.as_mut() {
            if let Some(live) = self
                .runs_for(folder)
                .into_iter()
                .find(|row| row.source == run.source && row.id == run.id)
            {
                run.state = live.state;
                run.branch = live.branch.clone();
                run.url = live.url.clone().or(run.url.clone());
                run.at = live.at.clone().or(run.at.clone());
            }
            if let Some(open) = self.open_run.as_ref().filter(|open| {
                open.folder == folder && open.run.source == run.source && open.run.id == run.id
            }) {
                run.state = open.run.state;
            }
        }
        if run.is_none()
            && let Some(pull) = pull.filter(|pull| pull.is_merged())
        {
            let since = pull
                .merged_at
                .as_deref()
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|at| at.with_timezone(&chrono::Local));
            if let Some(live) = self.newest_run_on_branch(folder, &pull.target, since) {
                run = Some(FlowRun::of(&live));
            }
        }
        run
    }

    /// The four steps for the selected branch, or `None` when the branch has
    /// no push, pull request or run to talk about.
    pub fn flow_view(&self) -> Option<FlowView> {
        use warp_station_core::activity::{ActivitySource, RunState};
        let folder = self.selected_repo.as_deref()?;
        let entry = self.selected_entry()?;
        let branch = entry
            .git_branch_name
            .as_deref()
            .filter(|branch| !branch.is_empty() && *branch != "(detached)")?;
        if branch == self.default_branch() {
            return None;
        }
        let record = self.flow.get(folder, branch);
        // a merge is irreversible: a stale open-list snapshot must not undo
        // the record's merged step for the same pull request
        let pull = match self.live_flow_pull(folder, branch) {
            Some(live) => {
                let merged = record
                    .and_then(|record| record.pull.as_ref())
                    .filter(|pull| {
                        pull.state == FlowPullState::Merged
                            && pull.source == live.source
                            && pull.number == live.number
                    });
                merged.cloned().or(Some(live))
            }
            None => record.and_then(|record| record.pull.clone()),
        };
        let pushed =
            entry.git_has_remote && entry.git_branch_published && entry.git_to_push_count == 0;
        let source_available = self.github_create_available(folder)
            || (self.azure_auth().is_some()
                && self
                    .azure_by_folder
                    .get(folder)
                    .is_some_and(|snapshot| snapshot.available));
        let run = self.flow_run(folder, record, pull.as_ref());
        let gate = record.and_then(|record| record.gate.clone());
        if !pushed && pull.is_none() && run.is_none() && gate.is_none() {
            return None;
        }
        // a pushed branch with no integration that can open a pull request has
        // no flow to offer; the Changes toolbar is where the push lives
        if pushed && pull.is_none() && !source_available {
            return None;
        }

        let reference = |pull: &FlowPull| match pull.source {
            ActivitySource::Azure => format!("!{}", pull.number),
            ActivitySource::GitHub => format!("#{}", pull.number),
        };
        let pull_word = |pull: &FlowPull| match pull.state {
            FlowPullState::Open => "open",
            FlowPullState::Merged => "merged",
            FlowPullState::Closed => "closed",
        };
        let open_pull = pull.as_ref().map(|pull| FlowAction::OpenPull {
            source: pull.source,
            number: pull.number,
            url: pull.url.clone(),
        });
        let target = pull
            .as_ref()
            .map(|pull| pull.target.clone())
            .filter(|target| !target.is_empty())
            .unwrap_or_else(|| self.default_branch());
        let since = pull.as_ref().and_then(|pull| {
            pull.merged_at
                .as_deref()
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|at| at.with_timezone(&chrono::Local))
        });
        let merged = pull
            .as_ref()
            .is_some_and(|pull| pull.state == FlowPullState::Merged);

        let create = FlowStepView {
            key: "create",
            label: "Create PR",
            state: if pull.is_some() {
                FlowStepState::Done
            } else if pushed && source_available {
                FlowStepState::Current
            } else {
                FlowStepState::Blocked
            },
            detail: match pull.as_ref() {
                Some(pull) => format!("{} {}", reference(pull), pull_word(pull)),
                None if pushed && source_available => format!("Pushed {branch}"),
                None if pushed => "No pull request integration".to_string(),
                None => "Push the branch first".to_string(),
            },
            action: open_pull.clone().or(if pushed && source_available {
                Some(FlowAction::CreatePull)
            } else {
                None
            }),
        };
        let merge = FlowStepView {
            key: "merge",
            label: "Merge",
            state: match pull.as_ref().map(|pull| pull.state) {
                Some(FlowPullState::Merged) => FlowStepState::Done,
                Some(FlowPullState::Open) => FlowStepState::Current,
                _ => FlowStepState::Blocked,
            },
            detail: match pull.as_ref() {
                Some(pull) if pull.state == FlowPullState::Merged => {
                    format!("Merged into {}", pull.target)
                }
                Some(pull) if pull.state == FlowPullState::Open => {
                    format!("{} open · ready to merge", reference(pull))
                }
                Some(pull) => format!("{} closed", reference(pull)),
                None => "No pull request".to_string(),
            },
            action: open_pull.clone(),
        };
        let gate_summary = gate.as_ref().map(FlowGate::summary);
        let pipeline = FlowStepView {
            key: "pipeline",
            label: "Pipeline",
            state: if !merged {
                FlowStepState::Blocked
            } else if gate.as_ref().is_some_and(|gate| gate.settled)
                || run.as_ref().is_some_and(FlowRun::finished)
            {
                FlowStepState::Done
            } else {
                FlowStepState::Current
            },
            detail: if !merged {
                "Merge the pull request first".to_string()
            } else if let Some(summary) = gate_summary.clone() {
                summary
            } else if let Some(run) = run.as_ref() {
                format!(
                    "{} {}",
                    run.label,
                    match run.state {
                        RunState::Succeeded => "passed",
                        RunState::Failed => "failed",
                        RunState::Skipped => "skipped",
                        RunState::Running => "running",
                        RunState::Queued => "queued",
                    }
                )
            } else {
                format!("Waiting for a run on {target}")
            },
            action: merged.then(|| FlowAction::WatchPipeline {
                branch: target.clone(),
                since,
            }),
        };
        let result = FlowStepView {
            key: "result",
            label: "Result",
            state: if gate.as_ref().is_some_and(|gate| gate.settled)
                || run.as_ref().is_some_and(FlowRun::finished)
            {
                FlowStepState::Done
            } else if merged && (run.is_some() || gate.is_some()) {
                FlowStepState::Current
            } else {
                FlowStepState::Blocked
            },
            detail: if let Some(summary) = gate_summary {
                summary
            } else if let Some(run) = run.as_ref() {
                match run.state {
                    RunState::Succeeded => "Passed".to_string(),
                    RunState::Failed => "Failed".to_string(),
                    RunState::Skipped => "Skipped".to_string(),
                    RunState::Running => "Running".to_string(),
                    RunState::Queued => "Queued".to_string(),
                }
            } else {
                "No result yet".to_string()
            },
            action: run
                .as_ref()
                .map(|run| FlowAction::OpenRun {
                    folder: folder.to_string(),
                    run: Box::new(run.to_activity_run()),
                })
                .or_else(|| {
                    merged.then(|| FlowAction::WatchPipeline {
                        branch: target.clone(),
                        since,
                    })
                }),
        };
        Some(FlowView {
            branch: branch.to_string(),
            steps: vec![create, merge, pipeline, result],
        })
    }

    /// The flow strip's one dispatch: every action is a press, never an
    /// automatic step.
    pub fn run_flow_action(&mut self, action: FlowAction, cx: &mut Context<Self>) {
        match action {
            FlowAction::ShowChanges => self.open_detail_tab(WorkspaceTab::Changes, cx),
            FlowAction::CreatePull => self.start_new_pull(cx),
            FlowAction::OpenPull {
                source,
                number,
                url,
            } => self.open_flow_pull(source, number, url, cx),
            FlowAction::WatchPipeline { branch, since } => {
                self.watch_pipelines_for(branch, since, false, cx)
            }
            FlowAction::OpenRun { folder, run } => self.open_flow_run(folder, *run, cx),
        }
    }

    /// The toast's follow-up press. The desktop copy has no callback on this
    /// app's notification path, so this is the in-app half.
    pub fn open_notice_action(&mut self, action: NoticeAction, cx: &mut Context<Self>) {
        match action {
            NoticeAction::OpenRun { folder, run } => self.open_flow_run(folder, *run, cx),
            NoticeAction::UndoDiscard { folder, capture } => {
                self.send_net(NetCommand::RestoreDiscard {
                    folder: std::path::PathBuf::from(folder),
                    capture: *capture,
                });
                self.notify_info("Putting the discarded changes back…");
            }
            NoticeAction::OpenConflicts { folder } => {
                self.select_repo(&folder, cx);
                self.merge_loaded_for = None;
                self.merge = None;
                self.merge_folder = Some(folder.clone());
                // the probe confirms the session if it has not landed yet;
                // an already known conflict opens right away below
                self.merge_after = Some(folder.clone());
                self.open_merge_editor(cx);
                self.send_net(NetCommand::ProbeAll {
                    folders: vec![std::path::PathBuf::from(folder)],
                });
                cx.notify();
            }
        }
    }

    fn open_flow_run(
        &mut self,
        folder: String,
        run: warp_station_core::activity::ActivityRun,
        cx: &mut Context<Self>,
    ) {
        if self.selected_repo.as_deref() != Some(folder.as_str()) {
            self.select_repo(&folder, cx);
        }
        self.open_detail_tab(WorkspaceTab::Pipelines, cx);
        if let Some(branch) = run.display_branch() {
            self.pipeline_branch = Some(branch);
        }
        let live = self
            .runs_for(&folder)
            .into_iter()
            .find(|row| row.source == run.source && row.id == run.id);
        self.open_run(live.unwrap_or(run), cx);
    }

    /// A completed step's link: the in-app row when the live list still has
    /// it, otherwise the record's own URL (a merged or closed pull request is
    /// not in the open list after a restart).
    fn open_flow_pull(
        &mut self,
        source: warp_station_core::activity::ActivitySource,
        number: u64,
        url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        use warp_station_core::activity::ActivitySource;
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        let listed = match source {
            ActivitySource::GitHub => self
                .github_by_folder
                .get(&folder)
                .filter(|snapshot| snapshot.available)
                .is_some_and(|snapshot| snapshot.pulls.iter().any(|pull| pull.number == number)),
            ActivitySource::Azure => self
                .azure_by_folder
                .get(&folder)
                .filter(|snapshot| snapshot.available)
                .is_some_and(|snapshot| snapshot.pulls.iter().any(|pull| pull.number == number)),
        };
        if listed {
            self.open_pull_shortcut(source, number, cx);
            return;
        }
        if let Some(url) = url.filter(|url| !url.trim().is_empty()) {
            let _ = warp_station_core::terminal::open_url(&url);
            let label = match source {
                ActivitySource::GitHub => format!("#{number}"),
                ActivitySource::Azure => format!("!{number}"),
            };
            self.notify_info(format!("Opening pull request {label}"));
            return;
        }
        self.open_pull_shortcut(source, number, cx);
    }

    /// The selected run's detail: the timeline and log for an Azure pipeline,
    /// `gh run view` and the failed log for an Actions run. A run the row says
    /// is still going is read without its log — the follow loop asks for that
    /// once the run finishes.
    pub fn load_run_detail(&mut self, cx: &mut Context<Self>) {
        let with_log = self.open_run.as_ref().is_some_and(|open| {
            !followable(&open.run) && wants_log(open.run.source, Some(open.run.state))
        });
        self.ask_run_detail(with_log, cx);
    }

    /// One detail request for the open run. Credentials that do not resolve
    /// are a failed answer, not a silent no-op: the pane says so.
    fn ask_run_detail(&mut self, with_log: bool, cx: &mut Context<Self>) -> bool {
        use warp_station_core::activity::ActivitySource;
        let Some(open) = self.open_run.as_ref() else {
            return false;
        };
        let folder = std::path::PathBuf::from(&open.folder);
        let run_id = open.run.id;
        let command = match open.run.source {
            ActivitySource::GitHub => self.gh_exe().map(|gh_exe| NetCommand::GitHubRunDetail {
                folder,
                gh_exe,
                run_id,
                with_log,
            }),
            ActivitySource::Azure => {
                self.azure_auth()
                    .map(|(pat, custom_base)| NetCommand::AzureRunDetail {
                        folder,
                        pat,
                        custom_base,
                        build_id: run_id,
                        with_log,
                    })
            }
        };
        match command {
            Some(command) => {
                self.send_net(command);
                true
            }
            None => {
                if let Some(open) = self.open_run.as_mut() {
                    Arc::make_mut(open).failed = true;
                }
                self.run_follow = None;
                cx.notify();
                false
            }
        }
    }

    /// Arms the follow for the open run when the row says it can still change.
    /// The open's own detail request counts as the first poll: its answer
    /// clock starts here, and `want_log` remembers the log has yet to come.
    fn arm_run_follow(&mut self) {
        let now = std::time::Instant::now();
        let Some(open) = self.open_run.as_ref() else {
            self.run_follow = None;
            return;
        };
        if !followable(&open.run) {
            self.run_follow = None;
            return;
        }
        self.run_follow = Some(RunFollow {
            folder: open.folder.clone(),
            source: open.run.source,
            id: open.run.id,
            next_poll: now + follow_detail_interval(open.run.source),
            asked_at: Some(now),
            asked_with_log: false,
            want_log: true,
            failures: 0,
            since: now,
        });
    }

    /// Whether the run in the pane is being followed: the strip's word, and
    /// the probes' handle on the loop.
    pub fn following_run(
        &self,
        source: warp_station_core::activity::ActivitySource,
        id: u64,
    ) -> bool {
        self.run_follow
            .as_ref()
            .is_some_and(|follow| follow.source == source && follow.id == id)
    }

    /// The once-a-second beat's follow step: re-reads the open run's detail
    /// while it can still change, and the run list behind it. Only while the
    /// Pipelines tab is the one on screen — a hidden pane spends no requests.
    pub fn check_run_follow(&mut self, now: std::time::Instant, cx: &mut Context<Self>) {
        let on_screen = self.active_detail_tab() == WorkspaceTab::Pipelines;
        if !on_screen {
            let watching = self.run_follow.is_some()
                || self.pipeline_watch.is_some()
                || self.pipeline_gate.is_some();
            if !watching || !self.settings_with(|s| s.workflow.watch_in_background) {
                // a hidden pane spends no requests unless the user asked a
                // watched run to keep going
                return;
            }
        }
        if self.pipeline_watch.is_some() {
            // waiting for the merge-triggered run: the branch's first
            // matching row is what the list read is for
            self.check_pipeline_watch(now, cx);
        } else if self.pipeline_gate.is_some() {
            // the watch-all gate: the same lightweight list read
            self.check_pipeline_gate(now, cx);
        } else if on_screen {
            self.check_run_list_follow(now, cx);
        }
        let Some(mut follow) = self.run_follow.clone() else {
            return;
        };
        let matches = self.open_run.as_ref().is_some_and(|open| {
            open.folder == follow.folder
                && open.run.id == follow.id
                && open.run.source == follow.source
        });
        if !matches {
            self.run_follow = None;
            return;
        }
        if now.duration_since(follow.since) >= FOLLOW_MAX {
            self.run_follow = None;
            return;
        }
        if let Some(asked) = follow.asked_at {
            if now.duration_since(asked) < FOLLOW_ANSWER_TIMEOUT {
                return;
            }
            // an answer that never came is a failure like any other: the poll
            // count backs off and the next one is let through
            follow.asked_at = None;
            follow.failures = follow.failures.saturating_add(1);
            follow.next_poll = now + follow_backoff(follow.source, follow.failures);
        }
        if now < follow.next_poll {
            self.run_follow = Some(follow);
            return;
        }
        if self.ask_run_detail(false, cx) {
            follow.asked_at = Some(now);
            follow.asked_with_log = false;
            follow.next_poll = now + follow_detail_interval(follow.source);
            self.run_follow = Some(follow);
        }
    }

    /// The list's own follow: one lightweight runs call a minute while a run
    /// is going, so rows and the Latest-run chip do not wait out the pass.
    fn check_run_list_follow(&mut self, now: std::time::Instant, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            self.list_follow = None;
            return;
        };
        let detail_going = self
            .run_follow
            .as_ref()
            .is_some_and(|follow| follow.folder == folder);
        if !detail_going && !self.run_list_going(&folder) {
            self.list_follow = None;
            return;
        }
        if self
            .list_follow
            .as_ref()
            .is_some_and(|(tracked, due)| tracked == &folder && now < *due)
        {
            return;
        }
        self.follow_runs(&folder, now);
        cx.notify();
    }

    /// Whether a snapshot carries a run that is going right now: the list's
    /// only reason to keep asking. A queued run is left to the detail's own
    /// follow, so a build waiting hours for an agent costs no list calls.
    fn run_list_going(&self, folder: &str) -> bool {
        let azure = self
            .azure_by_folder
            .get(folder)
            .is_some_and(|snapshot| snapshot.pipelines.iter().any(|run| run.is_running()));
        let github = self.github_by_folder.get(folder).is_some_and(|snapshot| {
            snapshot
                .runs
                .iter()
                .any(|run| run.status.as_deref() == Some("in_progress"))
        });
        azure || github
    }

    /// Pushes the list's next check out when the platform says its window is
    /// down to the reserve. An answer for another folder leaves the schedule
    /// alone.
    fn park_list_follow(&mut self, folder: &str, budget: warp_station_core::rate::RateBudget) {
        let Some(wait) = budget.wait(RATE_RESERVE) else {
            return;
        };
        if let Some((tracked, due)) = self.list_follow.as_mut()
            && tracked == folder
        {
            *due = (*due).max(std::time::Instant::now() + wait);
        }
    }

    /// One runs call per enabled source that resolved this repo, and the next
    /// list check is due a cadence later.
    fn follow_runs(&mut self, folder: &str, now: std::time::Instant) {
        use warp_station_core::activity::ActivitySource;
        let path = std::path::PathBuf::from(folder);
        if self.source_shown(folder, ActivitySource::GitHub)
            && let Some(gh_exe) = self.gh_exe()
        {
            self.send_net(NetCommand::GitHubRuns {
                folder: path.clone(),
                gh_exe,
            });
        }
        if self.source_shown(folder, ActivitySource::Azure)
            && let Some((pat, custom_base)) = self.azure_auth()
        {
            self.send_net(NetCommand::AzureRuns {
                folder: path,
                pat,
                custom_base,
            });
        }
        self.list_follow = Some((folder.to_string(), now + FOLLOW_LIST));
    }

    /// One run detail answer: the pane takes it, and the follow loop decides
    /// from the run's own state whether it is done, still owes the log, or
    /// waits out the source's cadence. A failed poll keeps the detail already
    /// on screen — a rate-limited source must not blank the run.
    fn apply_run_detail(
        &mut self,
        folder: String,
        run_id: u64,
        source: warp_station_core::activity::ActivitySource,
        detail: Option<warp_station_core::activity::RunDetail>,
        budget: warp_station_core::rate::RateBudget,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::Instant::now();
        let answered = detail.is_some();
        let matches = self.open_run.as_ref().is_some_and(|open| {
            open.folder == folder && open.run.id == run_id && open.run.source == source
        });
        // before the answer lands: was this a run the pane was watching go,
        // and did the merge watch ask for its finish to be announced even if
        // it was already over when the detail arrived?
        let (was_going, announce) = self.open_run.as_ref().map_or((false, false), |open| {
            (
                open.folder == folder
                    && open.run.id == run_id
                    && open.run.source == source
                    && followable(&open.run),
                open.announce_finish,
            )
        });
        if matches {
            match detail {
                Some(mut detail) => {
                    if let Some(open) = self.open_run.as_mut() {
                        let open = Arc::make_mut(open);
                        // a follow poll skips the log; the one already in hand
                        // is still the last the source sent
                        if detail.log.is_empty()
                            && let Some(previous) = open.detail.take()
                        {
                            detail.log = previous.log;
                        }
                        if let Some(state) = detail.state {
                            open.run.state = state;
                        }
                        open.detail = Some(detail);
                        open.failed = false;
                    }
                }
                None => {
                    let needs_failure = self
                        .open_run
                        .as_ref()
                        .is_some_and(|open| open.detail.is_none());
                    if needs_failure {
                        Arc::make_mut(self.open_run.as_mut().expect("open run checked")).failed =
                            true;
                    }
                }
            }
        }
        // keep the strip's remembered run in step with the detail, but only
        // when the record owns this run and the state actually moved
        if matches {
            let flow_branch = self.flow_branch();
            let state = self
                .open_run
                .as_ref()
                .filter(|open| {
                    open.folder == folder && open.run.id == run_id && open.run.source == source
                })
                .map(|open| open.run.state);
            if let (Some(branch), Some(state)) = (flow_branch, state) {
                let moved = self
                    .flow
                    .get(&folder, &branch)
                    .and_then(|record| record.run.as_ref())
                    .is_some_and(|run| {
                        run.source == source && run.id == run_id && run.state != state
                    });
                if moved {
                    self.update_flow(&folder, &branch, |record| {
                        if let Some(run) = record.run.as_mut() {
                            run.state = state;
                        }
                    });
                }
            }
        }
        let finished_state = self
            .open_run
            .as_ref()
            .filter(|open| {
                open.folder == folder && open.run.id == run_id && open.run.source == source
            })
            .and_then(|open| open.detail.as_ref())
            .and_then(|detail| detail.state);
        let still_going = finished_state.is_none_or(|state| {
            !matches!(
                state,
                warp_station_core::activity::RunState::Succeeded
                    | warp_station_core::activity::RunState::Failed
                    | warp_station_core::activity::RunState::Skipped
            )
        });
        let in_gate = self
            .pipeline_gate
            .as_ref()
            .is_some_and(|gate| gate.runs.contains_key(&(source, run_id)));
        let finished_run = (matches && !still_going && (was_going || announce) && !in_gate)
            .then(|| {
                self.open_run.as_mut().map(|open| {
                    let open = Arc::make_mut(open);
                    open.announce_finish = false;
                    open.run.clone()
                })
            })
            .flatten();
        if let Some(run) = finished_run {
            self.announce_run_finished(&folder, &run, finished_state);
        }
        let Some(mut follow) = self.run_follow.take() else {
            cx.notify();
            return;
        };
        if follow.folder != folder || follow.id != run_id || follow.source != source {
            self.run_follow = Some(follow);
            cx.notify();
            return;
        }
        let answered_with_log = follow.asked_with_log;
        follow.asked_with_log = false;
        follow.asked_at = None;
        if answered_with_log {
            follow.want_log = false;
        }
        // the platform's own window, when it says only the reserve is left:
        // the steady cadence waits for the refill, the one closing call does
        // not (the reserve exists so it fits)
        let floor = now + budget.wait(RATE_RESERVE).unwrap_or_default();
        if !answered {
            follow.failures = follow.failures.saturating_add(1);
            follow.next_poll = (now + follow_backoff(follow.source, follow.failures)).max(floor);
            self.run_follow = Some(follow);
            cx.notify();
            return;
        }
        if !still_going {
            // the run is over: the log first (a failure's reason is worth one
            // more call), then the list's last word
            if follow.want_log
                && wants_log(follow.source, finished_state)
                && self.ask_run_detail(true, cx)
            {
                follow.asked_at = Some(now);
                follow.asked_with_log = true;
                self.run_follow = Some(follow);
                cx.notify();
                return;
            }
            self.run_follow = None;
            self.follow_runs(&folder, now);
            cx.notify();
            return;
        }
        follow.failures = 0;
        follow.next_poll = (now + follow_detail_interval(follow.source)).max(floor);
        self.run_follow = Some(follow);
        cx.notify();
    }

    // ---- the Pipelines tab's Azure pull request ------------------------------

    /// Selects an Azure pull request and asks for its record. The run detail it
    /// was sharing the column with gives way.
    pub fn open_azure_pull(
        &mut self,
        item: warp_station_core::azure::AzureItem,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        self.open_run = None;
        self.run_follow = None;
        // Opening (or reopening) the same pull request asks for its record
        // again; keys from a previous open of this folder+number would
        // otherwise suppress the new request and leave it loading forever.
        self.azure_pull_requested
            .retain(|(key_folder, key_number, _)| {
                !(key_folder == &folder && *key_number == item.number)
            });
        self.open_azure_pull = Some(OpenAzurePull {
            folder,
            item,
            ..Default::default()
        });
        self.load_azure_pull(cx);
        cx.notify();
    }

    /// Back, and the narrow pane's Escape.
    pub fn close_azure_pull(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.open_azure_pull.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// The record, its policies and its threads: the Overview's one ask.
    pub fn load_azure_pull(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open_azure_pull.as_ref() else {
            return;
        };
        let key = (open.folder.clone(), open.item.number, "detail".to_string());
        if open.detail.is_some() || open.failed {
            return;
        }
        if self.azure_pull_requested.contains(&key) {
            return;
        }
        let Some((pat, custom_base)) = self.azure_auth() else {
            if let Some(open) = self.open_azure_pull.as_mut() {
                open.failed = true;
            }
            cx.notify();
            return;
        };
        self.azure_pull_requested.insert(key);
        self.send_net(NetCommand::AzurePullDetail {
            folder: std::path::PathBuf::from(&open.folder),
            pat,
            custom_base,
            number: open.item.number,
        });
    }

    /// The Files tab: the newest iteration's changed files, once.
    pub fn load_azure_pull_files(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open_azure_pull.as_ref() else {
            return;
        };
        let key = (open.folder.clone(), open.item.number, "files".to_string());
        if open.files.is_some() || self.azure_pull_requested.contains(&key) {
            return;
        }
        let Some((pat, custom_base, folder, number)) = self.azure_call_parts() else {
            return;
        };
        self.azure_pull_requested.insert(key);
        self.send_net(NetCommand::AzurePullFiles {
            folder,
            pat,
            custom_base,
            number,
        });
        let _ = cx;
    }

    /// The New pull request form's reviewer completion: GitHub asks for the
    /// repository's assignable logins once per folder, Azure reuses its people
    /// cache (the create path matches those names).
    pub fn load_new_pull_reviewers(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.new_pull.as_ref().map(|form| form.source) else {
            return;
        };
        match source {
            warp_station_core::activity::ActivitySource::Azure => {
                // an empty cached answer is what a failed/unpermitted Graph
                // read can leave behind; ask again when the form or its
                // Reviewer field opens so the suggestions can arrive
                if let Some(folder) = self.selected_repo.clone()
                    && self
                        .azure_users
                        .get(&folder)
                        .is_some_and(|users| users.is_empty())
                {
                    self.azure_users.remove(&folder);
                }
                self.load_azure_users(cx)
            }
            warp_station_core::activity::ActivitySource::GitHub => {
                let Some(folder) = self.selected_repo.clone() else {
                    return;
                };
                if self.github_assignees.contains_key(&folder)
                    || self.github_assignees_loading.contains(&folder)
                {
                    return;
                }
                let Some(gh_exe) = self.gh_exe() else {
                    return;
                };
                self.github_assignees_loading.insert(folder.clone());
                self.send_net(NetCommand::GithubAssignees {
                    folder: std::path::PathBuf::from(&folder),
                    gh_exe,
                });
                cx.notify();
            }
        }
    }

    /// The reviewer suggestions for the open form's platform, from the
    /// folder's cache; empty until the read lands (or when it failed).
    pub fn new_pull_reviewers(&self) -> Vec<ReviewerCandidate> {
        let (Some(form), Some(folder)) = (self.new_pull.as_ref(), self.selected_repo.as_ref())
        else {
            return Vec::new();
        };
        match form.source {
            warp_station_core::activity::ActivitySource::GitHub => self
                .github_assignees
                .get(folder)
                .map(|logins| {
                    logins
                        .iter()
                        .map(|login| ReviewerCandidate {
                            value: login.clone(),
                            label: login.clone(),
                            hint: "GitHub".to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            warp_station_core::activity::ActivitySource::Azure => self
                .azure_users
                .get(folder)
                .map(|users| {
                    users
                        .iter()
                        .map(|user| ReviewerCandidate {
                            // the create path resolves a unique name before a
                            // display name, so two people with one display
                            // name do not collide
                            value: if user.unique_name.is_empty() {
                                user.display_name.clone()
                            } else {
                                user.unique_name.clone()
                            },
                            label: user.display_name.clone(),
                            hint: user.unique_name.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// The organization's people, for the reviewer picker, once per folder.
    pub fn load_azure_users(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        if self.azure_users.contains_key(&folder) || self.azure_users_loading.contains(&folder) {
            return;
        }
        let Some((pat, custom_base)) = self.azure_auth() else {
            return;
        };
        self.azure_users_loading.insert(folder.clone());
        self.send_net(NetCommand::AzureUsers {
            folder: std::path::PathBuf::from(&folder),
            pat,
            custom_base,
        });
        cx.notify();
    }

    /// Ask again after a failed read.
    pub fn retry_azure_users(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        self.azure_users.remove(&folder);
        self.azure_users_failed.remove(&folder);
        self.azure_users_loading.remove(&folder);
        self.load_azure_users(cx);
    }

    /// The Commits tab: the pull request's commits, once.
    pub fn load_azure_pull_commits(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open_azure_pull.as_ref() else {
            return;
        };
        let key = (open.folder.clone(), open.item.number, "commits".to_string());
        if open.commits.is_some() || self.azure_pull_requested.contains(&key) {
            return;
        }
        let Some((pat, custom_base, folder, number)) = self.azure_call_parts() else {
            return;
        };
        self.azure_pull_requested.insert(key);
        self.send_net(NetCommand::AzurePullCommits {
            folder,
            pat,
            custom_base,
            number,
        });
        let _ = cx;
    }

    /// One file's diff, once per path.
    pub fn load_azure_pull_diff(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(open) = self.open_azure_pull.as_ref() else {
            return;
        };
        let key = (
            open.folder.clone(),
            open.item.number,
            format!("diff:{path}"),
        );
        if self.azure_pull_requested.contains(&key)
            || open.diff.as_ref().is_some_and(|(loaded, _)| loaded == path)
        {
            return;
        }
        let Some((pat, custom_base, folder, number)) = self.azure_call_parts() else {
            return;
        };
        self.azure_pull_requested.insert(key);
        self.send_net(NetCommand::AzurePullFileDiff {
            folder,
            pat,
            custom_base,
            number,
            path: path.to_string(),
        });
        let _ = cx;
    }

    /// The credentials and coordinates a per-thing Azure call needs.
    fn azure_call_parts(&self) -> Option<(String, String, std::path::PathBuf, u64)> {
        let open = self.open_azure_pull.as_ref()?;
        let (pat, custom_base) = self.azure_auth()?;
        Some((
            pat,
            custom_base,
            std::path::PathBuf::from(&open.folder),
            open.item.number,
        ))
    }

    /// One verb on the Azure pull request. Completing arms on the first press;
    /// abandoning asks through the page's card.
    pub fn act_on_azure_pull(
        &mut self,
        action: warp_station_core::azure::AzurePullAction,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open_azure_pull.as_ref() else {
            return;
        };
        if open.acting {
            return;
        }
        let Some(detail) = open.detail.as_ref() else {
            return;
        };
        // complete is the one verb that can't be taken back from the app
        if matches!(action, warp_station_core::azure::AzurePullAction::Complete)
            && !open.armed_complete
        {
            if let Some(open) = self.open_azure_pull.as_mut() {
                open.armed_complete = true;
            }
            cx.notify();
            return;
        }
        let Some((pat, custom_base)) = self.azure_auth() else {
            return;
        };
        let pull = detail.pull.clone();
        let folder = std::path::PathBuf::from(&open.folder);
        let number = open.item.number;
        if let Some(open) = self.open_azure_pull.as_mut() {
            open.acting = true;
            open.armed_complete = false;
        }
        self.send_net(NetCommand::AzurePullAction {
            folder,
            pat,
            custom_base,
            number,
            action,
            pull: Box::new(pull),
        });
        cx.notify();
    }

    /// Abandon asks first, through the page's confirmation card.
    pub fn ask_abandon_azure(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open_azure_pull.as_ref() else {
            return;
        };
        let title = open
            .detail
            .as_ref()
            .map_or_else(|| open.item.title.clone(), |d| d.pull.title.clone());
        self.confirm_azure_abandon = Some((open.item.number, title));
        cx.notify();
    }

    pub fn cancel_abandon_azure(&mut self, cx: &mut Context<Self>) {
        if self.confirm_azure_abandon.take().is_some() {
            cx.notify();
        }
    }

    pub fn confirm_abandon_azure(&mut self, cx: &mut Context<Self>) {
        if self.confirm_azure_abandon.take().is_none() {
            return;
        }
        self.act_on_azure_pull(warp_station_core::azure::AzurePullAction::Abandon, cx);
        cx.notify();
    }

    // ---- the New pull request form -----------------------------------------

    /// A push landed: remember that the Workflow setting wants the form once
    /// the repository's status reloads. `git_to_push_count` is still the old
    /// value at this event, so the decision waits for the probe.
    fn arm_pull_advance(&mut self, folder: &str) {
        let workflow = self.settings().workflow;
        if !workflow.auto_advance || !workflow.open_pull_request_after_push {
            return;
        }
        if self.selected_repo.as_deref() != Some(folder) {
            return;
        }
        self.pending_pull_advance = Some((
            folder.to_string(),
            std::time::Instant::now() + std::time::Duration::from_secs(30),
        ));
    }

    /// The status probe the push scheduled: the branch's own pushed count is
    /// in it now, so the form can open against a settled state. Azure's create
    /// page stays a click — launching a browser without one is more than the
    /// automation promised.
    fn maybe_advance_pull_after_push(&mut self, cx: &mut Context<Self>) {
        let Some((folder, deadline)) = self.pending_pull_advance.clone() else {
            return;
        };
        if self.selected_repo.as_deref() != Some(folder.as_str()) {
            self.pending_pull_advance = None;
            return;
        }
        if std::time::Instant::now() >= deadline {
            self.pending_pull_advance = None;
            return;
        }
        let settled = self
            .selected_entry()
            .is_some_and(|entry| entry.git_to_push_count == 0 && entry.git_branch_published);
        if !settled {
            return;
        }
        self.pending_pull_advance = None;
        if matches!(self.pull_shortcut(), Some(PullShortcut::Create { .. })) {
            self.start_new_pull(cx);
        }
    }

    /// The next pull-request step the selected repository's branch offers.
    /// This is state, not a one-shot: a branch pushed before a restart still
    /// offers Create, and one with an open pull request offers View instead.
    pub fn pull_shortcut(&self) -> Option<PullShortcut> {
        use warp_station_core::activity::ActivitySource;
        let folder = self.selected_repo.as_deref()?;
        let entry = self.selected_entry()?;
        let branch = entry
            .git_branch_name
            .as_deref()
            .filter(|branch| !branch.is_empty() && *branch != "(detached)")?;
        // a pull request only makes sense once the branch itself is on the
        // remote; uncommitted work is not the PR's business
        if !entry.git_has_remote || !entry.git_branch_published || entry.git_to_push_count > 0 {
            return None;
        }
        if branch == self.default_branch() {
            return None;
        }
        // an open pull request for this head wins, whichever platform owns it
        if let Some(snapshot) = self
            .github_by_folder
            .get(folder)
            .filter(|snapshot| snapshot.available)
            && let Some(item) = snapshot
                .pulls
                .iter()
                .find(|pull| pull.head_ref_name.as_deref() == Some(branch))
        {
            return Some(PullShortcut::Open {
                source: ActivitySource::GitHub,
                number: item.number,
            });
        }
        if let Some(snapshot) = self
            .azure_by_folder
            .get(folder)
            .filter(|snapshot| snapshot.available)
            && let Some(item) = snapshot.pulls.iter().find(|pull| {
                pull.source_ref_name
                    .as_deref()
                    .map(|source| source.trim_start_matches("refs/heads/"))
                    == Some(branch)
            })
        {
            return Some(PullShortcut::Open {
                source: ActivitySource::Azure,
                number: item.number,
            });
        }
        // Create in the pane: GitHub wins when both integrations resolve
        if self.github_create_available(folder) {
            return Some(PullShortcut::Create {
                source: ActivitySource::GitHub,
            });
        }
        if self.azure_auth().is_some()
            && self
                .azure_by_folder
                .get(folder)
                .is_some_and(|snapshot| snapshot.available)
        {
            return Some(PullShortcut::Create {
                source: ActivitySource::Azure,
            });
        }
        None
    }

    /// Whether the repository resolved as a GitHub one this pass (the switch,
    /// `gh`, and a URL or an available snapshot). A branch with a GitHub remote
    /// still counts while the first snapshot is on its way.
    fn github_create_available(&self, folder: &str) -> bool {
        if self.gh_exe().is_none() {
            return false;
        }
        self.github_by_folder
            .get(folder)
            .is_some_and(|snapshot| snapshot.available)
            || self
                .repos
                .iter()
                .find(|repo| repo.folder_path.to_string_lossy() == folder)
                .is_some_and(|repo| repo.github_web_url.is_some())
    }

    /// The toolbar's Create verb: the in-pane form for whichever integration
    /// resolved this repository.
    pub fn start_new_pull(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        let azure = self.azure_auth().is_some()
            && self
                .azure_by_folder
                .get(&folder)
                .is_some_and(|snapshot| snapshot.available);
        if !self.github_create_available(&folder) && !azure {
            return;
        }
        if self.detail_tab != WorkspaceTab::PullRequests {
            self.open_detail_tab(WorkspaceTab::PullRequests, cx);
        }
        self.open_new_pull(cx);
    }

    /// The toolbar's View verb: the existing pull request for this branch.
    pub fn open_pull_shortcut(
        &mut self,
        source: warp_station_core::activity::ActivitySource,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        use warp_station_core::activity::ActivitySource;
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        match source {
            ActivitySource::GitHub => {
                let item = self
                    .github_by_folder
                    .get(&folder)
                    .filter(|snapshot| snapshot.available)
                    .and_then(|snapshot| {
                        snapshot
                            .pulls
                            .iter()
                            .find(|pull| pull.number == number)
                            .cloned()
                    });
                match item {
                    Some(item) => self.open_pull_request(item, cx),
                    None => self.notify_error(format!("Pull request #{number} is not in the list")),
                }
            }
            ActivitySource::Azure => {
                let item = self
                    .azure_by_folder
                    .get(&folder)
                    .filter(|snapshot| snapshot.available)
                    .and_then(|snapshot| {
                        snapshot
                            .pulls
                            .iter()
                            .find(|pull| pull.number == number)
                            .cloned()
                    });
                match item {
                    Some(item) => {
                        self.open_detail_tab(WorkspaceTab::Pipelines, cx);
                        self.open_azure_pull(item, cx);
                    }
                    None => self.notify_error(format!("Pull request !{number} is not in the list")),
                }
            }
        }
    }

    /// Opens the form with the branches it would most likely want: the checked
    /// out branch as the source, the branch it was created from as the base,
    /// falling back to the repository's default branch.
    pub fn open_new_pull(&mut self, cx: &mut Context<Self>) {
        let head = self
            .selected_entry()
            .and_then(|repo| repo.git_branch_name.clone())
            .unwrap_or_default();
        let base = self
            .base_branch
            .clone()
            .filter(|base| !base.trim().is_empty() && base != &head)
            .unwrap_or_else(|| self.default_branch());
        let folder = self.selected_repo.clone();
        let source = match folder.as_deref() {
            Some(folder) if self.github_create_available(folder) => {
                warp_station_core::activity::ActivitySource::GitHub
            }
            Some(folder)
                if self.azure_auth().is_some()
                    && self
                        .azure_by_folder
                        .get(folder)
                        .is_some_and(|snapshot| snapshot.available) =>
            {
                warp_station_core::activity::ActivitySource::Azure
            }
            _ => warp_station_core::activity::ActivitySource::GitHub,
        };
        // the tip commit's subject is already in the workspace read; the
        // message body comes back from the net thread without holding render
        let title = self
            .recent_commits
            .first()
            .map(|commit| commit.subject.clone())
            .unwrap_or_default();
        self.new_pull_seq = self.new_pull_seq.wrapping_add(1);
        let seq = self.new_pull_seq;
        self.new_pull = Some(NewPullForm {
            source,
            head,
            base,
            error: None,
            creating: false,
            seq,
            prefill_title: title,
            prefill_body: String::new(),
        });
        if let Some(folder) = folder {
            let (base, head) = self
                .new_pull
                .as_ref()
                .map(|form| (form.base.clone(), form.head.clone()))
                .unwrap_or_default();
            self.send_net(NetCommand::TipMessage {
                folder: std::path::PathBuf::from(folder),
                base,
                head,
                seq,
            });
        }
        self.compare = None;
        self.compare_requested.clear();
        self.new_pull_description_draft = None;
        cx.notify();
    }

    /// Cancel and Back: the form goes, the selection it was drawn over stays.
    pub fn close_new_pull(&mut self, cx: &mut Context<Self>) {
        if self.new_pull.take().is_some() {
            self.compare = None;
            self.compare_requested.clear();
            self.new_pull_description_draft = None;
            cx.notify();
        }
    }

    /// The form's branches as they are typed, so the preview follows them.
    pub fn set_new_pull_branches(&mut self, head: String, base: String, cx: &mut Context<Self>) {
        let Some(form) = self.new_pull.as_mut() else {
            return;
        };
        if form.head == head && form.base == base {
            return;
        }
        form.head = head;
        form.base = base;
        // a branch the user is still typing is not an error yet
        form.error = None;
        cx.notify();
    }

    /// The base the form falls back to when the checked-out branch's reflog
    /// names no parent: what GitHub calls the default branch, then the usual
    /// two names if the details have not landed.
    fn default_branch(&self) -> String {
        if let Some(branch) = self
            .github_details
            .as_ref()
            .and_then(|details| details.default_branch.clone())
            .filter(|branch| !branch.trim().is_empty())
        {
            return branch;
        }
        let known = |name: &str| self.branches.iter().any(|branch| branch.name == name);
        if known("main") {
            "main".to_string()
        } else if known("master") {
            "master".to_string()
        } else {
            "main".to_string()
        }
    }

    /// The form's preview, asked for once per pair of branches. The form calls
    /// this as it draws, so a burst of typing costs one read.
    pub fn load_compare(&mut self) {
        let Some(form) = self.new_pull.as_ref() else {
            return;
        };
        let head = form.head.trim().to_string();
        let base = form.base.trim().to_string();
        if head.is_empty() || base.is_empty() || head == base {
            return;
        }
        let key = (base.clone(), head.clone());
        if self
            .compare
            .as_ref()
            .is_some_and(|(known, _)| *known == key)
            || !self.compare_requested.insert(key.clone())
        {
            return;
        }
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        self.send_net(NetCommand::CompareBranches {
            folder: std::path::PathBuf::from(folder),
            base: key.0,
            head: key.1,
        });
    }

    /// Whether the form's current pair has been answered at all — a compare
    /// that found nothing is an answer, and the form says so instead of
    /// spinning.
    pub fn compare_answered(&self) -> bool {
        let Some(form) = self.new_pull.as_ref() else {
            return false;
        };
        let key = (form.base.trim().to_string(), form.head.trim().to_string());
        self.compare
            .as_ref()
            .is_some_and(|(known, _)| *known == key)
    }

    /// The preview for the form's current branches, once it has landed.
    pub fn compare_preview(&self) -> Option<&warp_station_core::model::ComparePreview> {
        let form = self.new_pull.as_ref()?;
        let key = (form.base.trim().to_string(), form.head.trim().to_string());
        self.compare
            .as_ref()
            .filter(|(known, _)| *known == key)
            .and_then(|(_, preview)| preview.as_ref())
    }

    /// Create, or Create as draft. What the form refuses it says itself — the
    /// required fields, and Azure's own title/description caps — and what the
    /// platform refuses comes back in the form.
    pub fn create_pull(
        &mut self,
        title: String,
        body: String,
        reviewer: String,
        draft: bool,
        cx: &mut Context<Self>,
    ) {
        if self.new_pull.as_ref().is_some_and(|form| form.creating) {
            return;
        }
        let Some(form) = self.new_pull.as_ref() else {
            return;
        };
        let request = warp_station_core::github::NewPullRequest {
            title,
            body,
            base: form.base.trim().to_string(),
            head: form.head.trim().to_string(),
            reviewer: Some(reviewer).filter(|name| !name.trim().is_empty()),
            draft,
        };
        let source = form.source;
        if let Some(problem) = request.problem() {
            if let Some(form) = self.new_pull.as_mut() {
                form.error = Some(problem.to_string());
            }
            cx.notify();
            return;
        }
        if source == warp_station_core::activity::ActivitySource::Azure
            && let Some(problem) =
                warp_station_core::azure::pull_text_problem(&request.title, &request.body)
        {
            if let Some(form) = self.new_pull.as_mut() {
                form.error = Some(problem);
            }
            cx.notify();
            return;
        }
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        if let Some(form) = self.new_pull.as_mut() {
            form.creating = true;
            form.error = None;
        }
        match source {
            warp_station_core::activity::ActivitySource::GitHub => {
                let Some(gh_exe) = self.gh_exe() else {
                    if let Some(form) = self.new_pull.as_mut() {
                        form.creating = false;
                        form.error = Some("The gh CLI is not available.".to_string());
                    }
                    cx.notify();
                    return;
                };
                self.send_net(NetCommand::GitHubPullCreate {
                    folder: std::path::PathBuf::from(folder),
                    gh_exe,
                    request,
                });
            }
            warp_station_core::activity::ActivitySource::Azure => {
                let Some((pat, custom_base)) = self.azure_auth() else {
                    if let Some(form) = self.new_pull.as_mut() {
                        form.creating = false;
                        form.error = Some("The Azure DevOps PAT is not configured.".to_string());
                    }
                    cx.notify();
                    return;
                };
                self.send_net(NetCommand::AzurePullCreate {
                    folder: std::path::PathBuf::from(folder),
                    pat,
                    custom_base,
                    request: Box::new(request),
                });
            }
        }
        cx.notify();
    }

    /// Abandon can't be taken back, so the menu asks first and the page draws
    /// the card over the scrim.
    pub fn ask_abandon(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open_pull.as_ref() else {
            return;
        };
        let title = open
            .pull
            .as_ref()
            .map_or_else(|| open.item.title.clone(), |p| p.title.clone());
        self.confirm_abandon = Some((open.item.number, title));
        cx.notify();
    }

    pub fn cancel_abandon(&mut self, cx: &mut Context<Self>) {
        if self.confirm_abandon.take().is_some() {
            cx.notify();
        }
    }

    /// The dialog's confirm: closes the pull request, which is GitHub's word
    /// for abandoning it.
    pub fn confirm_abandon(&mut self, cx: &mut Context<Self>) {
        if self.confirm_abandon.take().is_none() {
            return;
        }
        self.act_on_pull(warp_station_core::github::PullAction::Close, cx);
        cx.notify();
    }

    /// Back, or Escape. Returns whether a pull request was open.
    pub fn close_pull_request(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.open_pull.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// Merging can't be taken back, so the first press only arms the button.
    pub fn press_merge(&mut self, cx: &mut Context<Self>) {
        let Some(gh_exe) = self.gh_exe() else { return };
        let Some(open) = self.open_pull.as_mut().map(Arc::make_mut) else {
            return;
        };
        if open.merging || !open.pull.as_ref().is_some_and(|p| p.ready_to_merge()) {
            return;
        }
        if !open.merge_armed {
            open.merge_armed = true;
            cx.notify();
            return;
        }
        open.merge_armed = false;
        open.merging = true;
        // build the command before the send: `open` still borrows `self`
        // mutably, and `send_net` takes the store again
        let command = NetCommand::GitHubMerge {
            folder: std::path::PathBuf::from(&open.folder),
            gh_exe,
            number: open.item.number,
        };
        self.send_net(command);
        cx.notify();
    }

    /// Whether the strip carries the Worktrees tab. Every selected repository
    /// gets it, settled or not: the page's empty state is what teaches the
    /// worktree toggle, and it could not teach anything while the tab waited
    /// for a row (the same mistake Pipelines had). A reload or a first read
    /// being in flight is not part of the question either — hiding the tab
    /// while a new answer is on its way would pull it from under the cursor.
    pub fn worktrees_tab_shown(&self) -> bool {
        self.selected_repo.is_some()
    }

    /// The detail tabs these settings allow. Pull requests and Issues list both
    /// platforms' rows, so either integration keeps them: a repository on
    /// Azure alone still gets the tab its open pull requests land in. Worktrees
    /// stays for every selected repository — a repository with no linked
    /// checkout gets the tab and its empty state, as Pipelines does — and is
    /// only absent while no repository is selected, when there is nothing to
    /// list.
    pub fn detail_tabs(&self) -> Vec<WorkspaceTab> {
        self.settings_with(|settings| {
            let platforms = settings.repos.enable_github || settings.repos.enable_azure_devops;
            WorkspaceTab::ALL
                .into_iter()
                .filter(|tab| match tab {
                    WorkspaceTab::PullRequests | WorkspaceTab::Issues => platforms,
                    WorkspaceTab::Worktrees => self.worktrees_tab_shown(),
                    WorkspaceTab::Overview
                    | WorkspaceTab::Changes
                    | WorkspaceTab::History
                    | WorkspaceTab::Pipelines => true,
                })
                .collect()
        })
    }

    /// The tab to draw: the one asked for, or Overview once it is unavailable.
    pub fn active_detail_tab(&self) -> WorkspaceTab {
        if self.detail_tabs().contains(&self.detail_tab) {
            self.detail_tab
        } else {
            WorkspaceTab::Overview
        }
    }

    /// Gives a repository its own tab, or goes to the one it has. A row's
    /// double click, its middle button and its "Open in tab" verb land here;
    /// a single press stays a preview in the Repositories tab.
    pub fn open_repo_tab(&mut self, folder: &str, cx: &mut Context<Self>) {
        if !self.repo_tabs.iter().any(|tab| tab.folder == folder) {
            let tab = if self.selected_repo.as_deref() == Some(folder) {
                self.detail_tab
            } else {
                WorkspaceTab::Overview
            };
            self.repo_tabs.push(RepoTab {
                folder: folder.to_string(),
                tab,
            });
            self.save_repo_tabs();
        }
        self.show_repo_tab(Some(folder.to_string()), cx);
    }

    /// Persists the whole tab arrangement: the strip, each tab's resting
    /// detail tab, the on-screen tab and what the Repositories tab was
    /// showing. One write per arrangement change.
    fn save_repo_tabs(&self) {
        let folders: Vec<String> = self
            .repo_tabs
            .iter()
            .map(|tab| tab.folder.clone())
            .chain(self.pending_tabs.iter().cloned())
            .collect();
        let views: Vec<warp_station_core::settings::RepoTabView> = self
            .repo_tabs
            .iter()
            .map(|tab| warp_station_core::settings::RepoTabView {
                folder: tab.folder.clone(),
                tab: tab.tab.label().to_string(),
            })
            .collect();
        let home = self
            .home_repo
            .as_ref()
            .map(|folder| warp_station_core::settings::RepoTabView {
                folder: folder.clone(),
                tab: self.home_tab.label().to_string(),
            });
        self.update_settings(|s| {
            s.repos.repo_tabs = Some(folders);
            s.repos.tab_views = (!views.is_empty()).then_some(views);
            s.repos.open_tab = self.active_repo_tab.clone();
            s.repos.home_view = home;
        });
    }

    /// Brings last run's tabs into the strip as their repos land, each with
    /// the detail tab it was left on.
    fn settle_pending_tabs(&mut self) {
        if self.pending_tabs.is_empty() {
            return;
        }
        let (found, waiting): (Vec<String>, Vec<String>) = std::mem::take(&mut self.pending_tabs)
            .into_iter()
            .partition(|folder| {
                self.repos
                    .iter()
                    .any(|repo| repo.folder_path.to_string_lossy() == folder.as_str())
            });
        self.repo_tabs.extend(found.into_iter().map(|folder| {
            let tab = self.pending_views.remove(&folder).unwrap_or_default();
            RepoTab { folder, tab }
        }));
        // once a scan has settled, what is still missing has left for good —
        // and the strip (with its resting views) is final enough to write
        let settled = !self.scanning && !self.repos.is_empty();
        if settled {
            self.pending_views.clear();
            self.save_repo_tabs();
        } else {
            self.pending_tabs = waiting;
        }
    }

    pub fn list_width(&self) -> f32 {
        let saved = self
            .list_width
            .or(self.settings().repos.list_width)
            .unwrap_or_else(|| warpui_kit_core::shell::scaled(warpui_kit_core::shell::LIST_WIDTH));
        warpui_kit_core::shell::clamp_list_width(saved)
    }

    /// A drag step. The settings file waits for [`Self::save_list_width`].
    pub fn set_list_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.list_width = Some(warpui_kit_core::shell::clamp_list_width(width));
        cx.notify();
    }

    pub fn save_list_width(&self) {
        if let Some(width) = self.list_width {
            self.update_settings(|s| s.repos.list_width = Some(width));
        }
    }

    /// A workbench column's width: this run's drag, the saved value, or the
    /// design's, always inside the column's bounds. The page list keeps its
    /// older `repos.list_width` home.
    pub fn pane_width(&self, pane: Pane) -> f32 {
        if pane == Pane::PageList {
            return self.list_width();
        }
        let saved = self
            .pane_widths
            .get(&pane)
            .copied()
            .or_else(|| self.settings().layout.pane_widths.get(pane.key()).copied())
            .unwrap_or_else(|| pane.default_width());
        pane.clamp(saved)
    }

    /// A drag step. The settings file waits for [`Self::save_pane_width`].
    pub fn set_pane_width(&mut self, pane: Pane, width: f32, cx: &mut Context<Self>) {
        if pane == Pane::PageList {
            self.set_list_width(width, cx);
            return;
        }
        self.pane_widths.insert(pane, pane.clamp(width));
        cx.notify();
    }

    /// Writes the column's dragged width, and only that one: the other
    /// columns keep what the settings file already holds.
    pub fn save_pane_width(&self, pane: Pane) {
        if pane == Pane::PageList {
            self.save_list_width();
            return;
        }
        let Some(width) = self.pane_widths.get(&pane).copied() else {
            return;
        };
        self.update_settings(|s| {
            s.layout.pane_widths.insert(pane.key().to_string(), width);
        });
    }

    /// Moves to a repo tab, or to the Repositories tab with `None`. Each keeps
    /// its own detail tab. The arrangement writes back, so a restart lands on
    /// the tab the user left on screen.
    pub fn show_repo_tab(&mut self, target: Option<String>, cx: &mut Context<Self>) {
        let tab = self.detail_tab;
        match &self.active_repo_tab {
            Some(folder) => {
                if let Some(entry) = self.repo_tabs.iter_mut().find(|t| &t.folder == folder) {
                    entry.tab = tab;
                }
            }
            None => {
                self.home_repo = self.selected_repo.clone();
                self.home_tab = tab;
            }
        }
        self.load_view(target, cx);
        self.save_repo_tabs();
    }

    fn load_view(&mut self, target: Option<String>, cx: &mut Context<Self>) {
        let (folder, tab) = match &target {
            Some(folder) => {
                let entry = self.repo_tabs.iter().find(|tab| &tab.folder == folder);
                (
                    Some(folder.clone()),
                    entry.map_or_else(WorkspaceTab::default, |e| e.tab),
                )
            }
            None => (self.home_repo.clone(), self.home_tab),
        };
        self.active_repo_tab = target;
        self.detail_tab = tab;
        if let Some(folder) = folder {
            self.select_repo(&folder, cx);
        }
        cx.notify();
    }

    /// Closes a repo tab. The active one hands over to its neighbour, or to
    /// Repositories when none is left. The arrangement writes back after the
    /// handover, so the persisted open tab is the one now on screen.
    pub fn close_repo_tab(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.repo_tabs.iter().position(|tab| tab.folder == folder) else {
            return;
        };
        self.repo_tabs.remove(ix);
        if self.active_repo_tab.as_deref() == Some(folder) {
            let next = self
                .repo_tabs
                .get(ix)
                .or_else(|| ix.checked_sub(1).and_then(|prev| self.repo_tabs.get(prev)))
                .map(|tab| tab.folder.clone());
            self.load_view(next, cx);
        } else {
            cx.notify();
        }
        self.save_repo_tabs();
    }

    /// Steps along the strip, Repositories included, wrapping at the ends.
    pub fn cycle_repo_tab(&mut self, delta: i32, cx: &mut Context<Self>) {
        let count = self.repo_tabs.len() as i32 + 1;
        let current = self
            .active_repo_tab
            .as_ref()
            .and_then(|folder| self.repo_tabs.iter().position(|tab| &tab.folder == folder))
            .map_or(0, |ix| ix as i32 + 1);
        self.show_repo_tab_at((current + delta).rem_euclid(count) as usize, cx);
    }

    /// Goes to a strip position: 0 is Repositories.
    pub fn show_repo_tab_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let target = match index.checked_sub(1) {
            None => None,
            Some(ix) => match self.repo_tabs.get(ix) {
                Some(tab) => Some(tab.folder.clone()),
                None => return,
            },
        };
        self.show_repo_tab(target, cx);
    }

    /// A press on a list row: a repo with a tab goes there from inside a tab,
    /// anything else previews in the Repositories tab.
    pub fn pick_repo(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.active_repo_tab.is_some() {
            if self.repo_tabs.iter().any(|tab| tab.folder == folder) {
                self.show_repo_tab(Some(folder.to_string()), cx);
                return;
            }
            self.show_repo_tab(None, cx);
        }
        self.select_repo(folder, cx);
    }

    /// Every live job, in the order it started. The title bar's chip counts
    /// this list and its panel draws it; one caller owns both so the count
    /// and the rows can never disagree.
    pub fn running_jobs(&self) -> Vec<RunningJob> {
        let mut jobs: Vec<(u64, usize, RunningJob)> = Vec::new();
        let seq = |key: &str| self.activity_order.get(key).copied().unwrap_or(u64::MAX);
        if self.scanning {
            jobs.push((
                seq("refresh"),
                0,
                RunningJob {
                    key: "refresh".into(),
                    title: "Refreshing".into(),
                    detail: Some("Scanning the configured folders".into()),
                },
            ));
        }
        for (folder, label) in &self.git_jobs {
            let key = format!("git:{folder}");
            let word = crate::net::git_working_word(label).trim_end_matches('…');
            jobs.push((
                seq(&key),
                1,
                RunningJob {
                    key,
                    title: format!("{word} {}", self.repo_name(folder)),
                    detail: Some(folder.clone()),
                },
            ));
        }
        if let Some(kind) = self.wand_busy {
            // name the repo: the run outlives the selection, so its chip is
            // the one place that still says whose generation is live
            let title = match self.wand_repo.as_deref() {
                Some(folder) => format!("Generating {}", self.repo_name(folder)),
                None => "Generating".to_string(),
            };
            jobs.push((
                seq("wand"),
                2,
                RunningJob {
                    key: "wand".into(),
                    title,
                    detail: Some(wand_noun(kind).to_string()),
                },
            ));
        }
        if self.summary_busy {
            jobs.push((
                seq("summary"),
                3,
                RunningJob {
                    key: "summary".into(),
                    title: "Summarizing".into(),
                    detail: Some("Yesterday's work across every repository".into()),
                },
            ));
        }
        for name in &self.cloning {
            let key = format!("clone:{name}");
            jobs.push((
                seq(&key),
                4,
                RunningJob {
                    key,
                    title: format!("Cloning {name}"),
                    detail: None,
                },
            ));
        }
        jobs.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then_with(|| a.2.key.cmp(&b.2.key))
        });
        jobs.into_iter().map(|(_, _, job)| job).collect()
    }

    /// What the title bar says, from the same list the running panel draws.
    pub fn activity(&self) -> Option<String> {
        let jobs = self.running_jobs();
        match jobs.as_slice() {
            [] => None,
            [job] => Some(job.title.clone()),
            jobs => Some(format!("{} running", jobs.len())),
        }
    }

    /// Records the sequence a job began in; a key already live keeps its
    /// original position.
    fn begin_activity(&mut self, key: impl Into<String>) {
        let key = key.into();
        if !self.activity_order.contains_key(&key) {
            self.activity_seq += 1;
            self.activity_order.insert(key, self.activity_seq);
        }
    }

    fn end_activity(&mut self, key: &str) {
        self.activity_order.remove(key);
    }

    /// Marks a repo's git job live; the running panel and the title chip read
    /// it from here, so the start order is recorded in one place.
    fn begin_git_job(&mut self, folder: String, label: &'static str) {
        self.begin_activity(format!("git:{folder}"));
        self.git_jobs.insert(folder, label);
    }

    /// Registers a clone before the dialog sends it; the row appears at the
    /// top of the list and in the running panel from the same call.
    pub fn begin_clone(&mut self, name: String) {
        self.begin_activity(format!("clone:{name}"));
        self.cloning.push(name);
    }

    /// A repo's display name, falling back to its folder when the list no
    /// longer carries it. The title-bar queue panel uses it too.
    pub fn repo_name(&self, folder: &str) -> String {
        self.repos
            .iter()
            .find(|repo| repo.folder_path.to_string_lossy() == folder)
            .map_or_else(|| folder.to_string(), |repo| repo.name.clone())
    }

    /// Takes a pending "bring the window forward" request from the
    /// single-instance door; the window activates itself and clears it.
    pub fn take_focus_request(&mut self) -> bool {
        std::mem::take(&mut self.focus_requested)
    }

    /// Ask the window to open one repository: select it when the list knows it,
    /// otherwise wait for the scan and never add an unknown path silently.
    pub fn request_open_repo(&mut self, path: &str, cx: &mut Context<Self>) {
        self.focus_requested = true;
        self.pending_selection = Some(path.to_owned());
        self.ensure_row_selected(cx);
        cx.notify();
    }

    /// Drops the selection. The page's next pass picks a row again, so this is
    /// how the selected repo leaves the rail.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selected_repo = None;
        // the page's next pass picks a row again; count it as a list change
        self.list_version += 1;
        self.persist_selection_soon(None, cx);
        self.reset_repo_workspace();
        cx.notify();
    }

    fn reset_repo_workspace(&mut self) {
        // a refresh belongs to the repo that asked for it; a selection change
        // drops the buttons' pending state with the reads it was waiting on
        self.panel_refresh = None;
        self.set_changes(None);
        self.changes_loaded_for = None;
        self.web_changes_file = None;
        self.web_history_commit = None;
        self.web_history_file = None;
        self.branches.clear();
        self.base_branch = None;
        self.recent_commits.clear();
        self.set_history(Vec::new());
        self.history_loaded = false;
        self.unpushed = None;
        self.commit_details = None;
        self.commit_file_patches.clear();
        self.embedded_commit_patches.clear();
        self.stashes.clear();
        self.stashes_generation = self.stashes_generation.wrapping_add(1);
        self.stash_summaries.clear();
        self.stash_details = None;
        self.stash_details_for = None;
        self.stash_file_patches.clear();
        self.github_details = None;
        self.open_pull = None;
        self.open_issue = None;
        // the Azure pull request belongs to the repository it was opened in,
        // and its requested keys belong to that open record: reopening it
        // after a switch must ask again
        self.open_azure_pull = None;
        self.azure_pull_requested.clear();
        self.confirm_azure_abandon = None;
        // the run detail belongs to the repository it was opened in
        self.open_run = None;
        self.run_follow = None;
        self.list_follow = None;
        self.pending_pull_advance = None;
        self.pipeline_branch = None;
        self.pipeline_watch = None;
        self.pipeline_gate = None;
        self.pull_diff.clear();
        self.pull_diff_requested.clear();
        self.pull_commit_files.clear();
        self.pull_commits_requested.clear();
        self.pull_acting = false;
        self.confirm_abandon = None;
        self.commit_message_draft = None;
        self.commit_message_clear = false;
        self.readme_draft = None;
        self.new_pull_description_draft = None;
        self.wand_error = None;
    }

    /// Folder text → index, so one status/GitHub pass does not scan the whole
    /// list per entry (n² `to_string_lossy` allocations).
    fn repo_index_by_folder(&self) -> std::collections::HashMap<String, usize> {
        self.repos
            .iter()
            .enumerate()
            .map(|(ix, repo)| (repo.folder_path.to_string_lossy().to_string(), ix))
            .collect()
    }

    /// Whether a repository currently needs the conflict resolver: git is
    /// stopped in an operation, or its index still has unmerged paths.
    pub fn resolver_present(&self, folder: &str) -> bool {
        self.merge_ops.contains_key(folder) || self.conflict_repos.contains(folder)
    }

    /// The resolver's source label for a repository: the stopped operation's
    /// own name, the stash verb an in-session conflict came from, or the
    /// generic unmerged label a restart falls back to.
    pub fn conflict_label(&self, folder: &str) -> String {
        if let Some(operation) = self.merge_ops.get(folder) {
            return operation.title().to_string();
        }
        if let Some(stash) = self.stash_conflicts.get(folder) {
            return stash.label.to_string();
        }
        "Unmerged changes".to_string()
    }

    /// The stash conflict this session remembers for a repository, if any.
    pub fn stash_conflict(&self, folder: &str) -> Option<&StashConflict> {
        self.stash_conflicts.get(folder)
    }

    /// The repositories with a conflict session, sorted by path, with the
    /// label each chip shows: the operation name or the conflict source.
    pub fn merge_repos(&self) -> Vec<(String, String)> {
        let mut repos: Vec<(String, String)> = self
            .merge_ops
            .iter()
            .map(|(folder, operation)| (folder.clone(), operation.title().to_string()))
            .collect();
        for folder in &self.conflict_repos {
            if !self.merge_ops.contains_key(folder) {
                repos.push((folder.clone(), self.conflict_label(folder)));
            }
        }
        repos.sort_by(|left, right| left.0.cmp(&right.0));
        repos
    }

    /// The repository the resolver page shows: the picked one while it still
    /// has a conflict session, else the selected repo, else the first one.
    pub fn merge_target(&self) -> Option<String> {
        if let Some(folder) = &self.merge_folder
            && self.resolver_present(folder)
        {
            return Some(folder.clone());
        }
        if let Some(folder) = &self.selected_repo
            && self.resolver_present(folder)
        {
            return Some(folder.clone());
        }
        let mut folders: Vec<&String> = self
            .merge_ops
            .keys()
            .chain(self.conflict_repos.iter())
            .collect();
        folders.sort();
        folders.first().map(|folder| (*folder).clone())
    }

    /// Loads the session for the current target once. The Merge page calls
    /// this from its render, so it stays idempotent.
    pub fn ensure_merge_loaded(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.merge_target() else {
            self.merge = None;
            self.merge_loaded_for = None;
            return;
        };
        if self.merge_loaded_for.as_deref() == Some(folder.as_str()) {
            return;
        }
        self.merge_loaded_for = Some(folder.clone());
        self.merge = None;
        self.merge_loading = true;
        let cap = (self.settings().repos.merge_max_kb as usize).max(64) * 1024;
        self.send_net(NetCommand::LoadMerge {
            folder: folder.into(),
            max_bytes: cap,
        });
        cx.notify();
    }

    /// Switches the Merge page to another stopped repository and loads it.
    pub fn select_merge_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        self.merge_folder = Some(folder);
        self.merge_loaded_for = None;
        self.merge = None;
        self.ensure_merge_loaded(cx);
    }

    /// Stages one resolved merge file. The page saves the buffer first, so the
    /// index sees the text on screen; the reload that follows drops the file
    /// from the session and, when it was the last one, the rail item.
    pub fn stage_merge_file(&mut self, folder: String, path: String, cx: &mut Context<Self>) {
        self.send_net(NetCommand::MergeAction {
            folder: folder.into(),
            path,
            action: MergeActionKind::Stage,
        });
        cx.notify();
    }

    /// Takes a whole-file conflict's side and stages it.
    pub fn take_merge_side(
        &mut self,
        folder: String,
        path: String,
        side: MergeSide,
        cx: &mut Context<Self>,
    ) {
        let action = match side {
            MergeSide::Ours => MergeActionKind::TakeOurs,
            MergeSide::Theirs => MergeActionKind::TakeTheirs,
        };
        self.send_net(NetCommand::MergeAction {
            folder: folder.into(),
            path,
            action,
        });
        cx.notify();
    }

    /// Finishes the stopped operation: every path is staged, so git only has
    /// to make the commit. The page greys the button out until the session has
    /// nothing left, so this is the one place the count is not re-checked —
    /// git's own refusal covers a stale draw.
    pub fn continue_merge(&mut self, folder: String, cx: &mut Context<Self>) {
        self.send_net(NetCommand::MergeAction {
            folder: folder.into(),
            path: String::new(),
            action: MergeActionKind::Continue,
        });
        cx.notify();
    }

    /// Throws the stopped operation away and puts the repository back where it
    /// stood before it started. Destructive, so the page arms it first.
    pub fn abort_merge(&mut self, folder: String, cx: &mut Context<Self>) {
        self.send_net(NetCommand::MergeAction {
            folder: folder.into(),
            path: String::new(),
            action: MergeActionKind::Abort,
        });
        cx.notify();
    }

    /// One merge mutation landed: reload that repository's session and its
    /// rail flag, or toast the failure over the page. The whole-operation verbs
    /// also say in words what just ended, because the page they leave is a
    /// different one (the conflict list is gone, the branch moved back).
    fn merge_action_done(
        &mut self,
        folder: String,
        error: Option<String>,
        action: MergeActionKind,
        operation: Option<MergeOperation>,
        cx: &mut Context<Self>,
    ) {
        let name = self.repo_name(&folder);
        match error {
            Some(error) => self.notify_error(format!("Merge action failed: {error}")),
            None => {
                // a whole-operation verb ends the page the toast is drawn
                // over, so it says in words what happened; a stage or a side
                // only changes the rows and needs no toast
                match (action, operation) {
                    (MergeActionKind::Continue, Some(operation)) => {
                        self.notify_success(format!("{} in {name}", operation.continue_done_word()))
                    }
                    (MergeActionKind::Abort, Some(operation)) => self.notify_info(format!(
                        "{} in {name} — {}",
                        operation.abort_done_word(),
                        operation.abort_gives_back()
                    )),
                    _ => {}
                }
                // claim the load slot before asking, so the answer applies
                self.merge = None;
                self.merge_loaded_for = Some(folder.clone());
                self.merge_loading = true;
                self.merge_generation = self.merge_generation.wrapping_add(1);
                // The merge writer changed the index/worktree; a status pass
                // that started before it settled must not overwrite the
                // re-probe this handler is about to ask for.
                self.advance_status_floor(&folder);
                let cap = (self.settings().repos.merge_max_kb as usize).max(64) * 1024;
                self.send_net(NetCommand::LoadMerge {
                    folder: folder.clone().into(),
                    max_bytes: cap,
                });
                self.send_net(NetCommand::ProbeAll {
                    folders: vec![folder.into()],
                });
            }
        }
        cx.notify();
    }

    /// Opens the merge editor over the repository detail; the session loads
    /// for the selected repository and Changes draws its conflict banner from
    /// the same load.
    pub fn open_merge_editor(&mut self, cx: &mut Context<Self>) {
        self.merge_editor_open = true;
        self.ensure_merge_loaded(cx);
        cx.notify();
    }

    pub fn close_merge_editor(&mut self, cx: &mut Context<Self>) {
        if self.merge_editor_open {
            self.merge_editor_open = false;
            cx.notify();
        }
    }

    /// The selected repository's stopped operation, once its session has
    /// loaded: what the Changes tab's Merge Changes rail lists. `None` while
    /// another repository's session is loaded, before the answer lands, or
    /// when nothing is stopped. A stopped operation whose every path is
    /// already staged is still `Some` with no files — only Complete or Abort
    /// ends it, so the tab must keep offering the way back to the page.
    pub fn merge_session(&self) -> Option<&MergeSession> {
        let folder = self.selected_repo.as_deref()?;
        if self.merge_loaded_for.as_deref() != Some(folder) {
            return None;
        }
        self.merge.as_ref()
    }

    /// The stopped operation's entry for `path`, when the selected repository
    /// is the one loaded: Changes uses it to tell a conflict from an
    /// untracked file.
    pub fn merge_file_for(&self, path: &str) -> Option<&warp_station_core::git::merge::MergeFile> {
        self.merge_session()?
            .files
            .iter()
            .find(|file| file.path() == path)
    }

    pub fn selected_entry(&self) -> Option<&RepoEntry> {
        self.selected_repo.as_ref().and_then(|folder| {
            self.repos
                .iter()
                .find(|r| r.folder_path.to_string_lossy() == *folder)
        })
    }

    /// Replaces the whole list (test setup; later also the Add-Repositories
    /// dialog's adoption path).
    pub fn replace_repos(&mut self, repos: Vec<RepoEntry>) {
        self.repos = repos;
        self.list_version += 1;
        self.reproject();
    }

    /// Move the selection one row down (`delta = 1`) or up (`-1`) through the
    /// projection: the split screen's footer advertises ↑↓ as the row keymap.
    /// Steps clamp at the ends of the list, where the row stays selected.
    pub fn step_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let rows: Vec<usize> = self
            .projected
            .iter()
            .filter_map(|row| row.repo_index())
            .collect();
        if rows.is_empty() {
            return;
        }
        let current = self
            .selected_repo
            .as_deref()
            .and_then(|folder| {
                rows.iter().position(|ix| {
                    self.repos
                        .get(*ix)
                        .is_some_and(|repo| repo.folder_path.to_string_lossy() == folder)
                })
            })
            .unwrap_or(0);
        let next = (current as i32 + delta).clamp(0, rows.len() as i32 - 1) as usize;
        let Some(repo) = rows.get(next).and_then(|ix| self.repos.get(*ix)) else {
            return;
        };
        let folder = repo.folder_path.to_string_lossy().to_string();
        self.select_repo(&folder, cx);
    }

    fn first_row_folder(&self) -> Option<String> {
        self.projected
            .iter()
            .find_map(|row| row.repo_index())
            .and_then(|ix| self.repos.get(ix))
            .map(|repo| repo.folder_path.to_string_lossy().to_string())
    }

    /// The rail describes one repo and loads its sections per selection, so a
    /// row is always selected: the first one stands in until the user picks
    /// another, and again when the selected repo leaves the list.
    pub fn ensure_row_selected(&mut self, cx: &mut Context<Self>) {
        self.settle_pending_tabs();
        // a repo that left the list takes its tab along
        let gone: Vec<String> = self
            .repo_tabs
            .iter()
            .filter(|tab| {
                !self
                    .repos
                    .iter()
                    .any(|repo| repo.folder_path.to_string_lossy() == tab.folder.as_str())
            })
            .map(|tab| tab.folder.clone())
            .collect();
        for folder in gone {
            self.close_repo_tab(&folder, cx);
        }
        // last run's on-screen tab lands as its repo arrives
        if let Some(folder) = self.pending_open_tab.clone()
            && self.repo_tabs.iter().any(|tab| tab.folder == folder)
        {
            self.pending_open_tab = None;
            self.pending_selection = None;
            self.load_view(Some(folder), cx);
            return;
        }
        // so does last run's selected row; one the scan no longer finds falls
        // back to the first row below. A sibling can hand us the repository
        // through a different path spelling (for example a symlinked parent),
        // so resolve aliases before deciding the pending selection is gone.
        if let Some(folder) = self.pending_selection.clone() {
            let matched = self.repos.iter().find_map(|repo| {
                let candidate = repo.folder_path.to_string_lossy();
                warp_station_core::paths::same_resolved_folder(&candidate, &folder)
                    .then(|| candidate.into_owned())
            });
            if let Some(found) = matched {
                self.pending_selection = None;
                self.select_repo(&found, cx);
                return;
            }
            if !self.scanning && !self.repos.is_empty() {
                self.pending_selection = None;
            }
        }
        // a tab holds its repo whatever the list is filtered to
        if self.active_repo_tab.is_some() {
            return;
        }
        // a filter can hide the selected repo: the rail follows the list and
        // falls back to the first row, or to the empty state when it has none
        if !self.selected_in_projection() {
            if let Some(folder) = self.first_row_folder() {
                self.select_repo(&folder, cx);
            } else if !self.scanning && self.selected_repo.take().is_some() {
                // an empty projection while a scan is in flight is not a
                // reason to drop the selection: the rows are still coming
                cx.notify();
            }
        }
    }

    /// Whether the selected repository is one of the projected rows.
    fn selected_in_projection(&self) -> bool {
        let Some(folder) = self.selected_repo.as_ref() else {
            return false;
        };
        self.projected.iter().any(|row| {
            row.repo_index()
                .and_then(|ix| self.repos.get(ix))
                .is_some_and(|repo| repo.folder_path.to_string_lossy() == *folder)
        })
    }

    fn reproject(&mut self) {
        // locals first: the grouping borrows them, not the store, so the
        // projection result can be assigned back without borrow fights
        let roots: Vec<String> = if self.group_by_root {
            self.settings_with(|settings| {
                settings.repos.repo_scan_folders.clone().unwrap_or_default()
            })
        } else {
            Vec::new()
        };
        let solo = self.group_filter.clone();
        let collapsed: std::collections::HashSet<String> =
            self.collapsed_groups.iter().flatten().cloned().collect();
        let grouping = self.group_by_root.then(|| projection::Grouping {
            roots: &roots,
            depth: self.group_depth,
            collapsed: &collapsed,
            solo: solo.as_deref(),
        });
        self.projected = projection::project_scoped(
            &self.repos,
            &self.tag_filters,
            self.sort_mode,
            self.sort_ascending,
            self.show_archived,
            self.attention_only,
            grouping.as_ref(),
        );
        self.tags_cache = projection::all_tags(&self.repos);
    }

    /// Every distinct tag across the list, favorites and platform leading —
    /// the filter chip row. Cached from the last reproject.
    pub fn all_tags(&self) -> Vec<String> {
        self.tags_cache.clone()
    }

    // ---- tag mutations (write-behind) ---------------------------------------

    pub fn toggle_favorite(&mut self, folder: &str, cx: &mut Context<Self>) {
        let presses = self.star_pressed.as_ref().map_or(0, |(_, n)| n + 1);
        self.star_pressed = Some((folder.to_string(), presses));
        self.toggle_repo_tag_inner(folder, repo_store::FAVORITES_TAG, cx);
    }

    pub fn toggle_repo_tag(&mut self, folder: &str, tag: &str, cx: &mut Context<Self>) {
        if tag.eq_ignore_ascii_case(repo_store::FAVORITES_TAG)
            || tag.eq_ignore_ascii_case(repo_store::ARCHIVED_TAG)
        {
            return;
        }
        self.toggle_repo_tag_inner(folder, tag, cx);
    }

    /// The bar header's "Add tag": case-insensitive duplicate check, then the
    /// normal tag toggle (which pushes when absent).
    pub fn add_repo_tag(&mut self, folder: &str, tag: &str, cx: &mut Context<Self>) {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            return;
        }
        let duplicate = self
            .repos
            .iter()
            .find(|r| r.folder_path.to_string_lossy() == folder)
            .is_some_and(|r| r.tags.iter().any(|t| t.eq_ignore_ascii_case(trimmed)));
        if duplicate {
            self.notify_info(format!("Tag \"{trimmed}\" already exists"));
            cx.notify();
            return;
        }
        self.toggle_repo_tag(folder, trimmed, cx);
    }

    /// The bar rail's refresh: re-probe the repo, reload its changes and an
    /// open history view.
    pub fn refresh_panel(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        // the workspace read always answers; each activity pass that was
        // actually kicked answers too, and the buttons spin until all do
        let mut pending = 1u8;
        let path = std::path::PathBuf::from(&folder);
        self.send_net(NetCommand::LoadChanges {
            folder: path.clone(),
        });
        // the listing is deliberately not in `pending`: `WorktreesLoaded` has
        // no settle path, so the buttons must not spin until git answers it
        self.kick_worktrees_force(&folder);
        self.closed_requested.retain(|(key, _, _)| key != &folder);
        self.closed_failed.retain(|(key, _, _)| key != &folder);
        self.closed.retain(|(key, _, _), _| key != &folder);
        let github_waiting = self.kick_github_pass_force(std::slice::from_ref(&path))
            || self.github_in_flight.contains(&folder);
        if github_waiting {
            pending += 1;
        }
        let azure_waiting = self.kick_azure_pass_force(std::slice::from_ref(&path))
            || self.azure_in_flight.contains(&folder);
        if azure_waiting {
            pending += 1;
        }
        self.reload_open_pull();
        // the open run's read is part of the panel's refresh, and the follow
        // clock restarts with it
        if self.open_run.is_some() {
            self.load_run_detail(cx);
            self.arm_run_follow();
        }
        if !self.history.is_empty() {
            self.start_history_pass();
            self.send_net(NetCommand::LoadHistory { folder: path });
        }
        self.panel_refresh = Some((folder, pending));
        cx.notify();
    }

    /// Whether the selected repo's refresh buttons should spin: the panel
    /// refresh they started is still waiting on at least one read.
    pub fn panel_refreshing(&self) -> bool {
        self.panel_refresh
            .as_ref()
            .is_some_and(|(folder, _)| self.selected_repo.as_deref() == Some(folder.as_str()))
    }

    /// One of the refresh's reads settled. The last one drops the busies, so
    /// the buttons turn only while work they started is still out.
    fn settle_panel_refresh(&mut self, folder: &str) {
        let Some((refreshing, pending)) = self.panel_refresh.as_mut() else {
            return;
        };
        if refreshing != folder {
            return;
        }
        *pending = pending.saturating_sub(1);
        if *pending == 0 {
            self.panel_refresh = None;
        }
    }

    /// The same, for an activity pass that settles one folder per row.
    fn settle_panel_refresh_for<T>(&mut self, items: &[(String, T)]) {
        let refreshed = items.iter().find_map(|(folder, _)| {
            self.panel_refresh
                .as_ref()
                .is_some_and(|(refreshing, _)| refreshing == folder)
                .then(|| folder.clone())
        });
        if let Some(folder) = refreshed {
            self.settle_panel_refresh(&folder);
        }
    }

    /// The bar kebab's "Remove from repositories": drops the repo's folder
    /// from the persisted scan roots (disk untouched), rescans so the row
    /// leaves the list, and closes the bar.
    pub fn remove_from_repositories(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.selected_repo.clone() else {
            return;
        };
        let name = self
            .repos
            .iter()
            .find(|r| r.folder_path.to_string_lossy() == folder)
            .map(|r| r.name.clone())
            .unwrap_or_else(|| folder.clone());
        self.update_settings(|s| {
            if let Some(roots) = &mut s.repos.repo_scan_folders {
                roots.retain(|f| !warp_station_core::paths::same_folder_text(f, &folder));
            }
        });
        self.notify_success(format!("Removed \"{name}\" from repositories"));
        self.clear_selection(cx);
        // a draft kept for the removed repo can never be selected again
        self.wand_drafts.remove(&folder);
        self.wand_queue.retain(|queued| queued.folder != folder);
        self.kick_scan(&self.settings());
    }

    fn toggle_repo_tag_inner(&mut self, folder: &str, tag: &str, cx: &mut Context<Self>) {
        let Some(entry) = self
            .repos
            .iter_mut()
            .find(|r| r.folder_path.to_string_lossy() == folder)
        else {
            return;
        };
        let existing = entry.tags.iter().position(|t| t.eq_ignore_ascii_case(tag));
        match existing {
            Some(ix) => {
                entry.tags.remove(ix);
            }
            None => {
                entry.tags.push(tag.to_string());
            }
        }
        self.reproject();
        self.persist_cache_soon(cx);
    }

    /// Persists the selected row after a short idle: holding an arrow key
    /// must not rewrite the whole settings file once per row. Only the newest
    /// timer's value lands.
    fn persist_selection_soon(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        self.selection_generation += 1;
        let generation = self.selection_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |store: &mut Store, _| {
                if store.selection_generation == generation {
                    store.update_settings(|s| s.repos.selected_repo = folder.clone());
                }
            });
        })
        .detach();
    }

    /// The next wand/summary id. Deliberately does not touch
    /// [`Self::cache_generation`]: allocating a run id used to invalidate the
    /// debounced tag/star cache write (audit A4).
    fn next_run_id(&mut self, prefix: &str) -> String {
        self.run_id_seq += 1;
        format!("{prefix}-{}", self.run_id_seq)
    }

    /// Write-behind cache save: a burst of star/tag/archive clicks or a
    /// stream of per-repo probe/GitHub settles collapses into one full-file
    /// write after a short debounce.
    fn persist_cache_soon(&mut self, cx: &mut Context<Self>) {
        self.cache_generation += 1;
        let generation = self.cache_generation;
        let repos = self.repos.clone();
        let settings = self.settings.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |store: &mut Store, _| {
                if store.cache_generation == generation {
                    persist_repo_state(&settings, &repos);
                    store.cache_generation = 0;
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Immediate cache write for an event that replaces the list (a scan
    /// settle, a registration): the list is new, and bumping the generation
    /// invalidates a pending debounced write so it cannot replay an older
    /// list over this one.
    fn save_cache_now(&mut self) {
        self.cache_generation += 1;
        persist_repo_state(&self.settings, &self.repos);
    }

    /// The Archive chip: flips the list between the live repositories and the
    /// archived ones. The choice persists — the next launch opens on the same
    /// view of the list.
    pub fn toggle_show_archived(&mut self, cx: &mut Context<Self>) {
        self.show_archived = !self.show_archived;
        // absence IS the off state, so only the opt-in is written
        let on = self.show_archived;
        self.update_settings(|s| s.repos.show_archived = on.then_some(true));
        self.reproject();
        self.ensure_row_selected(cx);
        cx.notify();
    }

    /// Adds or removes the archived marker. Archiving also closes the bar
    /// when it points at the repo (its row is leaving the visible list);
    /// restoring re-probes the folder so the row comes back with fresh
    /// status. Persistence rides the same debounced save as tags — the
    /// marker IS a tag, so rescan merges carry it for free.
    pub fn set_repo_archived(&mut self, folder: &str, archived: bool, cx: &mut Context<Self>) {
        let Some(entry) = self
            .repos
            .iter_mut()
            .find(|r| r.folder_path.to_string_lossy() == folder)
        else {
            return;
        };
        let has = entry.is_archived();
        if has == archived {
            return;
        }
        if archived {
            entry.tags.push(repo_store::ARCHIVED_TAG.to_string());
        } else {
            let ix = entry
                .tags
                .iter()
                .position(|t| t.eq_ignore_ascii_case(repo_store::ARCHIVED_TAG))
                .expect("archived flag just checked");
            entry.tags.remove(ix);
        }
        self.reproject();
        if archived {
            if self.selected_repo.as_deref() == Some(folder) {
                self.clear_selection(cx);
            }
        } else {
            self.send_net(NetCommand::ProbeAll {
                folders: vec![std::path::PathBuf::from(folder)],
            });
        }
        self.persist_cache_soon(cx);
    }

    /// The header menu's Archive/Restore row and `Alt+A`: flip the marker and
    /// name what happened. One action, so the menu label, the key and the
    /// toast cannot drift.
    pub fn toggle_repo_archived(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(entry) = self
            .repos
            .iter()
            .find(|r| r.folder_path.to_string_lossy() == folder)
        else {
            return;
        };
        let archived = entry.is_archived();
        let name = entry.name.clone();
        self.set_repo_archived(folder, !archived, cx);
        self.notify_success(if archived {
            format!("Restored {name}")
        } else {
            format!("Archived {name}")
        });
        cx.notify();
    }
}

#[derive(Clone, Debug)]
pub enum GlobalSearchHit {
    Repo {
        name: String,
        folder: String,
    },
    Note {
        title: String,
        excerpt: String,
        path: std::path::PathBuf,
    },
}

impl Store {
    /// One global search: repo name/path matches plus capped note-content
    /// hits across every tracked repo's notes root (6 repos, 12 notes,
    /// 40 files scanned per repo). The note walk reads files, so the work is
    /// debounced and runs off the UI thread; a newer keystroke wins.
    pub fn run_global_search(&mut self, term: &str, cx: &mut Context<Self>) {
        self.search_generation += 1;
        let generation = self.search_generation;
        let term = term.trim().to_string();
        if term.is_empty() {
            self.global_search.clear();
            self.global_search_pending = false;
            self.code_search_hits.clear();
            self.code_searching = false;
            // a sweep already out for the erased term must not land after it
            self.code_search_generation += 1;
            cx.notify();
            return;
        }
        // captured now, before the debounce: the background task must not
        // re-read the store, and archived repos stay out of both hit sets
        let repos: Vec<(String, String)> = self
            .repos
            .iter()
            .filter(|repo| !repo.is_archived())
            .map(|repo| {
                (
                    repo.name.clone(),
                    repo.folder_path.to_string_lossy().to_string(),
                )
            })
            .collect();
        let notes_root =
            warp_station_core::notes::resolve_store_root(&self.settings().general.notes_store_path);
        self.global_search_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(180))
                .await;
            let term_for_search = term.clone();
            let hits = cx
                .background_executor()
                .spawn(async move { global_search_hits(&repos, &notes_root, &term_for_search) })
                .await;
            let _ = this.update(cx, |store: &mut Store, cx| {
                if store.search_generation != generation {
                    return;
                }
                store.global_search = hits;
                store.global_search_pending = false;
                // the code sweep rides the same debounce: it dispatches once
                // the repo/note half settled, for this exact term
                store.dispatch_code_search(&term);
                cx.notify();
            });
        })
        .detach();
    }

    /// The code-search half of the global search: one ripgrep sweep over
    /// every non-archived repo folder, run on the net thread. Terms under
    /// three characters and the disabled setting skip it (a short term
    /// matches too much code to be useful); a missing rg binary warns once
    /// per settled term, like the gh pass. Each dispatch bumps the
    /// generation its [UiEvent::CodeSearchSettled] must answer with. The
    /// caller's `cx.notify()` covers the state changes made here.
    fn dispatch_code_search(&mut self, term: &str) {
        self.code_search_hits.clear();
        let settings = self.settings();
        if term.chars().count() < 3 || settings.repos.enable_code_search == Some(false) {
            self.code_searching = false;
            return;
        }
        let rg_setting = settings
            .repos
            .code_search_executable
            .clone()
            .unwrap_or_else(|| "rg".into());
        let Some(rg_exe) = warp_station_core::exe::locate(&rg_setting) else {
            self.code_searching = false;
            tracing::warn!("code search enabled but ripgrep could not be located ({rg_setting})");
            return;
        };
        // captured now: the net thread holds no repo state, and archived
        // repos stay out of the sweep (same capture-time filter as the hits)
        let folders: Vec<std::path::PathBuf> = self
            .repos
            .iter()
            .filter(|repo| !repo.is_archived())
            .map(|repo| repo.folder_path.clone())
            .collect();
        if folders.is_empty() {
            self.code_searching = false;
            return;
        }
        self.code_search_generation += 1;
        let generation = self.code_search_generation;
        self.code_searching = true;
        self.send_net(NetCommand::CodeSearch {
            generation,
            term: term.to_string(),
            folders,
            rg_exe,
        });
    }
}

fn global_search_hits(
    repos: &[(String, String)],
    notes_root: &std::path::Path,
    term: &str,
) -> Vec<GlobalSearchHit> {
    const REPO_CAP: usize = 6;
    const NOTE_CAP: usize = 12;
    let needle = term.to_lowercase();
    let mut hits: Vec<GlobalSearchHit> = repos
        .iter()
        .filter(|(name, folder)| {
            name.to_lowercase().contains(&needle) || folder.to_lowercase().contains(&needle)
        })
        .take(REPO_CAP)
        .map(|(name, folder)| GlobalSearchHit::Repo {
            name: name.clone(),
            folder: folder.clone(),
        })
        .collect();

    // note content: the settings' store root, per-repo subfolders
    for (name, _) in repos {
        if hits.len() >= REPO_CAP + NOTE_CAP {
            break;
        }
        let notes_root = warp_station_core::notes::repo_notes_root(notes_root, name);
        for hit in warp_station_core::notes::search_capped(&notes_root, term, 40) {
            hits.push(GlobalSearchHit::Note {
                title: hit.title,
                excerpt: hit.excerpt,
                path: hit.path,
            });
            if hits.len() >= REPO_CAP + NOTE_CAP {
                break;
            }
        }
    }
    hits
}

/// Capitalizes a git action label for toast texts ("stage all" → "Stage all").
/// The paths git lists after "would be overwritten by ...", up to three.
fn overwritten_files(error: &str) -> Vec<String> {
    let mut files = Vec::new();
    let mut in_list = false;
    for line in error.lines() {
        let trimmed = line.trim();
        if trimmed.to_lowercase().contains("would be overwritten") {
            in_list = true;
            continue;
        }
        if in_list {
            if trimmed.is_empty() || !(line.starts_with(' ') || line.starts_with('\t')) {
                break;
            }
            if files.len() == 3 {
                files.push("…".to_string());
                break;
            }
            files.push(trimmed.to_string());
        }
    }
    files
}

/// Git's refusal to start a merge or checkout because it would overwrite
/// work: the UI names the cause and the three ways out instead of echoing
/// the raw stderr, which reads like a conflict that never happened.
fn blocked_by_local_changes(action: &str, name: &str, error: &str) -> Option<String> {
    let lower = error.to_lowercase();
    if !lower.contains("would be overwritten") {
        return None;
    }
    let files = overwritten_files(error);
    let listed = if files.is_empty() {
        String::new()
    } else {
        format!(" ({})", files.join(", "))
    };
    let what = if lower.contains("untracked working tree files") {
        "untracked files"
    } else {
        "uncommitted changes"
    };
    Some(format!(
        "{action} blocked for {name}: {what} would be overwritten{listed}. Commit or discard them in Changes first, or use Stash."
    ))
}

fn capitalized_label(label: &str) -> String {
    let mut chars = label.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// The detail pane's tabs, in the strip's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceTab {
    #[default]
    Overview,
    Changes,
    History,
    Worktrees,
    PullRequests,
    Issues,
    Pipelines,
}

/// The next pull-request step a repository's pushed branch offers: open the
/// in-pane writing form, or revisit the pull request that already has this
/// head branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullShortcut {
    Create {
        source: warp_station_core::activity::ActivitySource,
    },
    Open {
        source: warp_station_core::activity::ActivitySource,
        number: u64,
    },
}

/// How one step of the Changes flow strip reads: done, the one the branch is
/// on now, or not reachable yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowStepState {
    Done,
    Current,
    Blocked,
}

/// What a flow strip step opens. A done step is a link back; the current one
/// is the next action. Nothing here creates or merges without a press.
#[derive(Clone, Debug)]
pub enum FlowAction {
    ShowChanges,
    CreatePull,
    OpenPull {
        source: warp_station_core::activity::ActivitySource,
        number: u64,
        url: Option<String>,
    },
    WatchPipeline {
        branch: String,
        since: Option<chrono::DateTime<chrono::Local>>,
    },
    OpenRun {
        folder: String,
        run: Box<warp_station_core::activity::ActivityRun>,
    },
}

/// One step of the Changes strip.
#[derive(Clone, Debug)]
pub struct FlowStepView {
    /// The debug-selector/state key: `create`, `merge`, `pipeline`, `result`.
    pub key: &'static str,
    pub label: &'static str,
    pub state: FlowStepState,
    /// The one-line fact under the label.
    pub detail: String,
    pub action: Option<FlowAction>,
}

/// The whole strip for the selected branch.
#[derive(Clone, Debug)]
pub struct FlowView {
    pub branch: String,
    pub steps: Vec<FlowStepView>,
}

/// A pull request open in the detail pane. It stays on `item`, the list's row,
/// until `pull`, the full view, answers.
#[derive(Clone, Debug)]
pub struct OpenPull {
    pub folder: String,
    pub item: warp_station_core::github::GitHubItem,
    pub pull: Option<warp_station_core::github::GitHubPull>,
    pub failed: bool,
    pub merging: bool,
    pub merge_armed: bool,
}

/// An issue selected in the Issues tab. It stays on `item`, the list's row,
/// until `issue`, the full view, answers.
#[derive(Clone, Debug)]
pub struct OpenIssue {
    pub folder: String,
    pub item: warp_station_core::github::GitHubItem,
    pub issue: Option<warp_station_core::github::GitHubIssue>,
    pub failed: bool,
}

/// One reviewer the new-pull form can suggest: what goes in the field, the
/// label, and the dim second line (a login's provider, an Azure unique name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewerCandidate {
    pub value: String,
    pub label: String,
    pub hint: String,
}

/// The New pull request form: the two branches it would compare and open
/// between, and what the last attempt said.
#[derive(Clone, Debug, Default)]
pub struct NewPullForm {
    /// Which integration writes this pull request.
    pub source: warp_station_core::activity::ActivitySource,
    pub head: String,
    pub base: String,
    /// Why the form refuses to send, or what `gh` answered.
    pub error: Option<String>,
    pub creating: bool,
    /// The form's generation; a tip-message answer for an older one is stale.
    pub seq: u64,
    /// The tip commit's subject, and that same commit's message body once the
    /// read answers.
    pub prefill_title: String,
    pub prefill_body: String,
}

/// One Azure pull request open in the Pipelines tab: its row until the record
/// answers, then what the detail's tabs draw.
#[derive(Clone, Debug, Default)]
pub struct OpenAzurePull {
    pub folder: String,
    pub item: warp_station_core::azure::AzureItem,
    pub detail: Option<warp_station_core::azure::AzurePullDetail>,
    pub failed: bool,
    pub files: Option<Vec<warp_station_core::azure::AzureFile>>,
    pub commits: Option<Vec<warp_station_core::azure::AzureCommit>>,
    /// The file whose diff is loaded: (path, patch). `None` inside is a read
    /// that failed (or a path with no content at either ref), not "no diff".
    pub diff: Option<(String, Option<String>)>,
    /// A verb is running: the head's buttons stay dead until it answers.
    pub acting: bool,
    /// Complete arms on the first press, like Merge on GitHub.
    pub armed_complete: bool,
}

/// One run open in the Pipelines tab: its row until its own source answers
/// with the stages and the log. The row is source-neutral, so the same
/// selection serves a GitHub Actions run and an Azure Pipeline.
#[derive(Clone, Debug)]
pub struct OpenRun {
    pub folder: String,
    pub run: warp_station_core::activity::ActivityRun,
    pub detail: Option<warp_station_core::activity::RunDetail>,
    /// The detail call failed: the pane says so instead of spinning.
    pub failed: bool,
    /// The run came from the merge watch, not a user click: its first answer
    /// that says the run finished is worth a toast even when it was already
    /// over by the time the detail landed.
    pub announce_finish: bool,
}

/// A merged pull request's target branch, waiting for the run the merge
/// started to show up in the lightweight runs list.
#[derive(Clone, Debug)]
pub struct PipelineWatch {
    folder: String,
    branch: String,
    /// The branch the flow strip belongs to (the PR's head when the watch was
    /// armed); a checkout while waiting must not move the record.
    flow_branch: Option<String>,
    /// The merge time: rows older than this are not the run the merge
    /// started. `None` accepts the branch's newest row.
    since: Option<chrono::DateTime<chrono::Local>>,
    /// The auto-merge hook asked for the finish to be announced even if the
    /// run was already over when it appeared; a button press did not.
    announce: bool,
    /// The next list read is due; first one immediately.
    next_poll: std::time::Instant,
    /// Give up after this: a merge that starts no pipeline is not an error.
    until: std::time::Instant,
}

/// The watch-all setting's merge gate: every run on the target branch since
/// the merge, tallied from the lightweight runs list. It never polls a second
/// detail; the open run's own follow is the only detail read.
#[derive(Clone, Debug)]
struct PipelineGate {
    folder: String,
    branch: String,
    /// The branch the flow record belongs to (the PR's head).
    flow_branch: Option<String>,
    since: Option<chrono::DateTime<chrono::Local>>,
    runs: std::collections::BTreeMap<
        (warp_station_core::activity::ActivitySource, u64),
        warp_station_core::activity::RunState,
    >,
    /// Consecutive list answers with no running run; the gate settles on the
    /// second so a workflow that starts a beat later still joins.
    quiet_polls: u32,
    next_poll: std::time::Instant,
    until: std::time::Instant,
}

/// The live follow of an open run in the Pipelines tab. While the run can
/// still change, the beat re-reads its detail on the source's cadence, and the
/// list behind it once a minute; a finished run clears the follow and one last
/// list call flips the row.
#[derive(Clone, Debug)]
pub struct RunFollow {
    folder: String,
    source: warp_station_core::activity::ActivitySource,
    id: u64,
    /// When the next detail poll is due.
    next_poll: std::time::Instant,
    /// The poll still waiting for an answer, if one is out.
    asked_at: Option<std::time::Instant>,
    /// That poll asked for the log: its answer closes the follow.
    asked_with_log: bool,
    /// No log has landed yet. The poll after the finish asks for it, so a run
    /// that failed while the pane watched still shows its reason.
    want_log: bool,
    /// Consecutive failed polls, for the backoff.
    failures: u32,
    /// When the follow began, for [FOLLOW_MAX].
    since: std::time::Instant,
}

/// How often one source's detail is re-read while the run is going.
fn follow_detail_interval(
    source: warp_station_core::activity::ActivitySource,
) -> std::time::Duration {
    match source {
        warp_station_core::activity::ActivitySource::GitHub => FOLLOW_DETAIL_GITHUB,
        warp_station_core::activity::ActivitySource::Azure => FOLLOW_DETAIL_AZURE,
    }
}

/// Whether the row says the run can still change: running, or waiting to
/// start. A skipped row is over like a succeeded one.
fn followable(run: &warp_station_core::activity::ActivityRun) -> bool {
    matches!(
        run.state,
        warp_station_core::activity::RunState::Queued
            | warp_station_core::activity::RunState::Running
    )
}

/// Whether a run started at or after the merge that should have triggered it.
/// A minute of slack covers runner clocks and the queue's own timestamp; a row
/// with no timestamp is not hidden by the filter.
fn run_started_after(
    run: &warp_station_core::activity::ActivityRun,
    since: Option<chrono::DateTime<chrono::Local>>,
) -> bool {
    let Some(since) = since else {
        return true;
    };
    let Some(at) = run
        .at
        .as_deref()
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
    else {
        return true;
    };
    at.with_timezone(&chrono::Local) + chrono::Duration::seconds(60) >= since
}

/// Whether a run's log is worth a call once it is over. An Actions run's log
/// call reads only the failed steps, so a passing run has none; an Azure
/// build's card shows the tail of its last log entry whether it passed or
/// failed.
fn wants_log(
    source: warp_station_core::activity::ActivitySource,
    state: Option<warp_station_core::activity::RunState>,
) -> bool {
    match source {
        warp_station_core::activity::ActivitySource::GitHub => !matches!(
            state,
            Some(
                warp_station_core::activity::RunState::Succeeded
                    | warp_station_core::activity::RunState::Skipped
            )
        ),
        warp_station_core::activity::ActivitySource::Azure => true,
    }
}

/// The wait after `failures` failed polls: the source's cadence, doubled per
/// failure and capped.
fn follow_backoff(
    source: warp_station_core::activity::ActivitySource,
    failures: u32,
) -> std::time::Duration {
    let factor = 1u32 << failures.min(4);
    (follow_detail_interval(source) * factor).min(FOLLOW_BACKOFF_MAX)
}

/// A repository opened in a tab of its own, and the detail tab it was left on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoTab {
    pub folder: String,
    pub tab: WorkspaceTab,
}

/// One repository's Worktrees tab: what the net thread answered, and whether
/// another answer is on its way.
#[derive(Clone, Debug, Default)]
pub struct WorktreeLoad {
    pub rows: Vec<warp_station_core::model::WorktreeRow>,
    pub error: Option<String>,
    pub loading: bool,
    /// A cheap hidden-tab listing is in flight.
    pub listing: bool,
    /// When the last worktree answer (cheap or full) landed, for the hidden
    /// tab's short freshness window.
    pub listed_at: Option<std::time::Instant>,
    /// A forced full reload arrived while a full read was already in flight:
    /// that read predates the ask, so its answer is dropped and one more
    /// full read runs after it.
    recheck_full: bool,
    /// The same for a forced hidden-tab cheap listing.
    recheck_listing: bool,
}

impl WorkspaceTab {
    pub const ALL: [WorkspaceTab; 7] = [
        WorkspaceTab::Overview,
        WorkspaceTab::Changes,
        WorkspaceTab::History,
        WorkspaceTab::Worktrees,
        WorkspaceTab::PullRequests,
        WorkspaceTab::Issues,
        WorkspaceTab::Pipelines,
    ];

    pub fn label(self) -> &'static str {
        match self {
            WorkspaceTab::Overview => "Overview",
            WorkspaceTab::Changes => "Changes",
            WorkspaceTab::History => "History",
            WorkspaceTab::Worktrees => "Worktrees",
            WorkspaceTab::PullRequests => "Pull requests",
            WorkspaceTab::Issues => "Issues",
            WorkspaceTab::Pipelines => "Pipelines",
        }
    }

    /// The tab's strip element, for its id and the probes' selectors.
    pub fn selector(self) -> &'static str {
        match self {
            WorkspaceTab::Overview => "detail-tab-overview",
            WorkspaceTab::Changes => "detail-tab-changes",
            WorkspaceTab::History => "detail-tab-history",
            WorkspaceTab::Worktrees => "detail-tab-worktrees",
            WorkspaceTab::PullRequests => "detail-tab-pulls",
            WorkspaceTab::Issues => "detail-tab-issues",
            WorkspaceTab::Pipelines => "detail-tab-pipelines",
        }
    }

    /// Case-insensitive label lookup.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tab| tab.label().eq_ignore_ascii_case(text.trim()))
    }
}

/// The AI surface's own switch: warp-agent alone. Kept apart from the OpenCode
/// CLI switch, which only arms the repo row's launch button — the runs
/// themselves happen in warp-agent, never in the opencode binary.
fn ai_enabled(settings: &AppSettings) -> bool {
    settings.warp_agent.enable_warp_agent
}

/// Persist the repo list's user tags and regenerable status as one step:
/// settings owns the tags, the cache owns the status.
fn persist_repo_state(settings: &SettingsService, repos: &[RepoEntry]) {
    let tags: std::collections::BTreeMap<String, Vec<String>> = repos
        .iter()
        .filter(|repo| !repo.tags.is_empty())
        .map(|repo| {
            (
                repo.folder_path.to_string_lossy().to_string(),
                persisted_tags(&repo.tags),
            )
        })
        .filter(|(_, tags)| !tags.is_empty())
        .collect();
    if settings.get().repos.repo_tags != tags
        && let Err(err) = settings.update(|settings| settings.repos.repo_tags = tags)
    {
        tracing::warn!("could not save repo tags: {err}");
    }
    if let Err(err) = repo_store::save_cache(&repo_store::cache_path(), repos) {
        tracing::warn!("could not save repo cache: {err}");
    }
}

/// Every tag on the entry persists, platform included: tags are assigned when
/// a repository is added and are never recomputed by a later scan, so the
/// settings file is their one home.
fn persisted_tags(tags: &[String]) -> Vec<String> {
    tags.to_vec()
}

/// `favorites` and `archived` are markers, not subject tags: the bulk table
/// hides them from the current set and the apply step carries them over.
fn is_system_marker(tag: &str) -> bool {
    tag.eq_ignore_ascii_case(repo_store::FAVORITES_TAG)
        || tag.eq_ignore_ascii_case(repo_store::ARCHIVED_TAG)
}

/// The configured scan root a repository belongs to: the deepest root that
/// contains it, or the repository's own folder when no root does (the listing
/// scan registers found repositories as roots). The bulk retag derives the
/// root and parent-folder tags from the same root the scan would.
fn repo_scan_root(repo: &std::path::Path, roots: &[String]) -> std::path::PathBuf {
    let mut best: Option<&String> = None;
    for root in roots {
        if repo.starts_with(std::path::Path::new(root))
            && best.is_none_or(|current| root.len() > current.len())
        {
            best = Some(root);
        }
    }
    best.map(std::path::PathBuf::from)
        .unwrap_or_else(|| repo.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two switches are independent: turning the OpenCode CLI off must
    /// leave the AI surface alone, and warp-agent off must alone turn it off.
    #[test]
    fn ai_surface_follows_warp_agent_only() {
        let mut settings = AppSettings::default();
        settings.opencode.enable_opencode = false;
        settings.warp_agent.enable_warp_agent = true;
        assert!(
            ai_enabled(&settings),
            "the OpenCode CLI switch must not gate AI features"
        );

        settings.opencode.enable_opencode = true;
        settings.warp_agent.enable_warp_agent = false;
        assert!(
            !ai_enabled(&settings),
            "warp-agent off turns the AI surface off"
        );
    }

    /// Pipelines is a tab of every repository, even with both integrations off:
    /// the tab itself carries the empty state that says what is missing. The
    /// platform tabs still follow the two switches.
    #[test]
    fn pipelines_is_always_a_detail_tab() {
        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-detail-tabs-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));

        let tabs = store.detail_tabs();
        assert!(tabs.contains(&WorkspaceTab::Pipelines));
        assert!(tabs.contains(&WorkspaceTab::PullRequests));
        assert!(tabs.contains(&WorkspaceTab::Issues));

        store.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = false;
        });
        let tabs = store.detail_tabs();
        assert!(tabs.contains(&WorkspaceTab::Pipelines));
        assert!(!tabs.contains(&WorkspaceTab::PullRequests));
        assert!(!tabs.contains(&WorkspaceTab::Issues));

        let _ = std::fs::remove_file(&scratch);
    }

    /// Worktrees is Pipelines' rule: every selected repository gets the tab,
    /// because the page's empty state is what teaches the worktree toggle.
    /// Only no selection at all leaves it out — there is nothing to list, and
    /// the pane's own empty state is the page then.
    #[test]
    fn worktrees_tab_follows_the_selection_not_the_listing() {
        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-worktrees-tab-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        store.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = false;
        });

        assert!(
            !store.worktrees_tab_shown(),
            "no selected repository has nothing to list"
        );
        assert_eq!(
            store.detail_tabs(),
            vec![
                WorkspaceTab::Overview,
                WorkspaceTab::Changes,
                WorkspaceTab::History,
                WorkspaceTab::Pipelines,
            ],
            "the other tabs stay with both platforms off"
        );

        // a selection earns the tab before any listing exists: the empty
        // state is the page, and it is what points at the worktree toggle
        store.selected_repo = Some("/probe/repo".into());
        assert!(
            store.worktrees_tab_shown(),
            "a selected repository gets the tab before its listing settles"
        );
        assert!(
            store.detail_tabs().contains(&WorkspaceTab::Worktrees),
            "the strip carries the tab for an unsettled listing"
        );

        store.worktrees.insert(
            "/probe/repo".into(),
            WorktreeLoad {
                loading: true,
                ..WorktreeLoad::default()
            },
        );
        assert!(
            store.worktrees_tab_shown(),
            "a first read in flight keeps the tab: its empty state is safe to draw"
        );

        store
            .worktrees
            .insert("/probe/repo".into(), WorktreeLoad::default());
        assert!(
            store.worktrees_tab_shown(),
            "a settled empty answer keeps the tab and its instruction card"
        );
        assert!(
            store.detail_tabs().contains(&WorkspaceTab::Worktrees),
            "an empty listing still earns the tab"
        );

        store.worktrees.insert(
            "/probe/repo".into(),
            WorktreeLoad {
                rows: vec![warp_station_core::model::WorktreeRow {
                    path: "/probe/repo/.worktrees/agent-one".into(),
                    branch: "agent/one".into(),
                    dirty: 0,
                    ahead: 0,
                    behind: 0,
                    created: None,
                    missing: false,
                }],
                loading: true,
                ..WorktreeLoad::default()
            },
        );
        assert!(
            store.worktrees_tab_shown(),
            "a reload keeps the tab of a listing that already has a row"
        );

        store.selected_repo = None;
        assert!(
            !store.worktrees_tab_shown(),
            "with no repository selected there is nothing to list"
        );

        let _ = std::fs::remove_file(&scratch);
    }

    /// A live net worker receives the command and no drop is recorded; a dead
    /// one (its receiver gone) records the drop instead of discarding it. The
    /// old bare `let _ = send_blocking(..)` did neither on the failure path,
    /// which is how a frozen feature left no trace in the log.
    #[test]
    fn send_net_counts_a_dropped_command_and_counts_nothing_on_success() {
        use std::sync::atomic::Ordering;
        let scratch =
            std::env::temp_dir().join(format!("warp-station-send-net-{}.json", std::process::id()));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

        let (tx, rx) = async_channel::unbounded();
        let store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        store.send_net(NetCommand::HotkeyDisarm {
            plugin_id: "scratch".into(),
        });
        assert_eq!(
            store.dropped_net_commands.load(Ordering::Relaxed),
            0,
            "a delivered command is not a drop"
        );
        assert!(rx.try_recv().is_ok(), "the worker really got the command");

        // the worker thread is gone: the send fails and the drop is counted
        drop(rx);
        store.send_net(NetCommand::HotkeyDisarm {
            plugin_id: "scratch".into(),
        });
        store.send_net(NetCommand::HotkeyDisarm {
            plugin_id: "scratch".into(),
        });
        assert_eq!(
            store.dropped_net_commands.load(Ordering::Relaxed),
            2,
            "a closed channel is a drop, counted once per failed command"
        );

        let _ = std::fs::remove_file(&scratch);
    }

    /// Azure alone keeps the merged Pull requests and Issues tabs. The gate
    /// hung on the GitHub switch alone, so an Azure repository with an open
    /// pull request — a count the row already shows — drew no tab for it.
    #[test]
    fn an_azure_only_setup_keeps_the_pull_request_tabs() {
        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-detail-tabs-azure-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));

        store.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = true;
        });

        let tabs = store.detail_tabs();
        assert!(
            tabs.contains(&WorkspaceTab::PullRequests),
            "an Azure pull request opens in the Pull requests tab, so the tab stays"
        );
        assert!(
            tabs.contains(&WorkspaceTab::Issues),
            "Azure work items list under Issues, so the tab stays too"
        );

        let _ = std::fs::remove_file(&scratch);
    }

    /// The GitHub switch says the integration is on, not that this repository
    /// is a GitHub one. Until the probe settles the row is still "loading" and
    /// counts as shown; once it says unavailable for a folder with no GitHub
    /// remote, the surface must stop treating it as a GitHub source — or an
    /// Azure-only repository loses its "New work item" verb and reads
    /// "Connect GitHub to file an issue".
    #[test]
    fn a_repo_without_a_github_remote_stops_being_shown_as_github() {
        use warp_station_core::activity::ActivitySource;
        use warp_station_core::azure::AzureSnapshot;
        use warp_station_core::github::GitHubSnapshot;

        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-source-shown-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        let folder = "/probe/azure".to_string();
        store.replace_repos(vec![RepoEntry {
            name: "azure".into(),
            folder_path: std::path::PathBuf::from(&folder),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 0,
            git_to_push_count: 0,
            git_to_pull_count: 0,
            git_last_commit_at: None,
            git_last_fetch_at: None,
            git_has_remote: true,
            git_branch_published: true,
            git_status_loaded: true,
            git_worktree_count: 0,
            github_pr_count: 0,
            github_issue_count: 0,
            azure_pull_count: 0,
            github_web_url: None,
            azure_work_item_count: 0,
        }]);
        store.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.enable_azure_devops = true;
        });
        // the probe is still out: the row is loading, not absent
        assert!(store.source_shown(&folder, ActivitySource::GitHub));

        store
            .github_by_folder
            .insert(folder.clone(), Arc::new(GitHubSnapshot::default()));
        store.azure_by_folder.insert(
            folder.clone(),
            Arc::new(AzureSnapshot {
                available: true,
                ..Default::default()
            }),
        );
        assert!(
            !store.source_shown(&folder, ActivitySource::GitHub),
            "a settled unavailable probe on a repo with no GitHub remote is not a GitHub source"
        );
        assert!(store.source_shown(&folder, ActivitySource::Azure));

        // a repository that does have a GitHub remote stays shown even while
        // gh is failing: the remote, not the last answer, decides.
        store.repos[0].github_web_url = Some("https://github.com/owner/repo".into());
        assert!(store.source_shown(&folder, ActivitySource::GitHub));

        let _ = std::fs::remove_file(&scratch);
    }

    /// A finished run's log is a call of its own, and only a failure has one
    /// on Actions: a passing workflow skips it, while an Azure build's card
    /// shows its last log entry whether it passed or failed.
    #[test]
    fn a_passing_actions_run_skips_the_log_call() {
        use warp_station_core::activity::ActivitySource::{Azure, GitHub};
        use warp_station_core::activity::RunState;
        assert!(
            wants_log(GitHub, None),
            "an unread state may still be a failure"
        );
        assert!(wants_log(GitHub, Some(RunState::Queued)));
        assert!(wants_log(GitHub, Some(RunState::Failed)));
        assert!(!wants_log(GitHub, Some(RunState::Succeeded)));
        assert!(!wants_log(GitHub, Some(RunState::Skipped)));
        assert!(
            wants_log(Azure, Some(RunState::Succeeded)),
            "the build's closing log entry is worth reading either way"
        );
    }

    /// The Changes toolbar's PR verb follows the branch, not the last action:
    /// a pushed feature branch offers Create, an open pull request with that
    /// head offers View, and the default branch or unpushed work offers
    /// neither.
    #[test]
    fn a_pushed_branch_offers_create_then_view() {
        use warp_station_core::activity::ActivitySource;
        use warp_station_core::github::{GitHubItem, GitHubSnapshot};

        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-pull-shortcut-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        let folder = "/probe/alpha".to_string();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from(&folder),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("feat/flow".into()),
            git_modified_count: 0,
            git_to_push_count: 0,
            git_to_pull_count: 0,
            git_last_commit_at: None,
            git_last_fetch_at: None,
            git_has_remote: true,
            git_branch_published: true,
            git_status_loaded: true,
            git_worktree_count: 0,
            github_pr_count: 0,
            github_issue_count: 0,
            azure_pull_count: 0,
            github_web_url: Some("https://github.com/o/alpha".into()),
            azure_work_item_count: 0,
        }]);
        store.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.enable_azure_devops = false;
            // the test binary stands in for gh so the machine's PATH is not
            // part of the assertion
            settings.repos.github_executable = std::env::current_exe()
                .expect("the test binary")
                .to_string_lossy()
                .to_string();
        });
        store.selected_repo = Some(folder.clone());
        assert_eq!(
            store.pull_shortcut(),
            Some(PullShortcut::Create {
                source: ActivitySource::GitHub
            })
        );

        // the branch already has an open pull request: the verb becomes View
        store.github_by_folder.insert(
            folder,
            Arc::new(GitHubSnapshot {
                available: true,
                pulls: vec![GitHubItem {
                    number: 7,
                    head_ref_name: Some("feat/flow".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        assert_eq!(
            store.pull_shortcut(),
            Some(PullShortcut::Open {
                source: ActivitySource::GitHub,
                number: 7
            })
        );

        store.repos[0].git_branch_name = Some("main".into());
        assert_eq!(store.pull_shortcut(), None, "the default branch has no PR");
        store.repos[0].git_branch_name = Some("feat/flow".into());
        store.repos[0].git_to_push_count = 1;
        assert_eq!(store.pull_shortcut(), None, "unpushed work is not a PR yet");

        let _ = std::fs::remove_file(&scratch);
    }

    /// The Pipelines branch focus narrows the same newest-first assembly the
    /// full list uses; clearing it brings the other branches back.
    #[test]
    fn the_pipelines_focus_narrows_to_the_merge_target() {
        use warp_station_core::github::{GitHubRun, GitHubSnapshot};

        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-pipeline-focus-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        let folder = "/probe/alpha".to_string();
        store.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.enable_azure_devops = false;
        });
        let run = |id: u64, branch: &str, created: &str| GitHubRun {
            id,
            number: id,
            name: "kits".into(),
            title: format!("run {id}"),
            branch: Some(branch.into()),
            status: Some("completed".into()),
            conclusion: Some("success".into()),
            url: None,
            created_at: Some(created.into()),
        };
        store.github_by_folder.insert(
            folder.clone(),
            Arc::new(GitHubSnapshot {
                available: true,
                runs: vec![
                    run(1, "feat/flow", "2026-11-11T15:00:00Z"),
                    run(2, "main", "2026-11-11T16:00:00Z"),
                ],
                ..Default::default()
            }),
        );
        assert_eq!(store.runs_for(&folder).len(), 2, "both branches by default");
        store.pipeline_branch = Some("main".into());
        let focused = store.focused_runs(&folder);
        assert_eq!(focused.len(), 1);
        assert_eq!(focused[0].branch.as_deref(), Some("main"));
        store.pipeline_branch = None;
        assert_eq!(store.focused_runs(&folder).len(), 2);

        let _ = std::fs::remove_file(&scratch);
    }

    /// The strip's four steps follow the record: pushed → open pull → merged
    /// → a finished run, with the action each state offers.
    #[test]
    fn the_flow_strip_walks_create_merge_pipeline_result() {
        use warp_station_core::activity::{ActivitySource, RunState};
        use warp_station_core::flow::{FlowPull, FlowPullState, FlowRun};

        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-flow-view-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())))
            .without_flow_cache();
        store.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.github_executable = std::env::current_exe()
                .expect("the test binary")
                .to_string_lossy()
                .to_string();
        });
        let folder = "/probe/alpha";
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from(folder),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("feat/flow".into()),
            git_modified_count: 0,
            git_to_push_count: 0,
            git_to_pull_count: 0,
            git_last_commit_at: None,
            git_last_fetch_at: None,
            git_has_remote: true,
            git_branch_published: true,
            git_status_loaded: true,
            git_worktree_count: 0,
            github_pr_count: 0,
            github_issue_count: 0,
            azure_pull_count: 0,
            github_web_url: Some("https://github.com/o/alpha".into()),
            azure_work_item_count: 0,
        }]);
        store.selected_repo = Some(folder.into());

        let view = store.flow_view().expect("a pushed branch has a flow");
        assert_eq!(view.steps[0].state, FlowStepState::Current);
        assert!(matches!(view.steps[0].action, Some(FlowAction::CreatePull)));
        assert_eq!(view.steps[1].state, FlowStepState::Blocked);

        let now = chrono::Local::now().to_rfc3339();
        let record = store.flow.record(folder, "feat/flow", now.clone());
        record.pull = Some(FlowPull {
            source: ActivitySource::Azure,
            number: 21,
            title: "Land the flow".into(),
            state: FlowPullState::Open,
            head: "feat/flow".into(),
            target: "main".into(),
            url: None,
            merged_at: None,
        });
        let view = store.flow_view().expect("open pull");
        assert_eq!(view.steps[0].state, FlowStepState::Done);
        assert_eq!(view.steps[1].state, FlowStepState::Current);
        assert!(matches!(
            view.steps[1].action,
            Some(FlowAction::OpenPull {
                source: ActivitySource::Azure,
                number: 21,
                ..
            })
        ));

        let record = store.flow.record(folder, "feat/flow", now.clone());
        let pull = record.pull.as_mut().expect("pull");
        pull.state = FlowPullState::Merged;
        pull.merged_at = Some(now.clone());
        record.run = Some(FlowRun {
            source: ActivitySource::Azure,
            id: 48,
            name: "kits".into(),
            label: "20261111.48".into(),
            state: RunState::Succeeded,
            branch: Some("main".into()),
            url: None,
            at: Some(now),
        });
        let view = store.flow_view().expect("merged run");
        for step in &view.steps {
            assert_eq!(step.state, FlowStepState::Done, "{}", step.label);
        }
        assert!(matches!(
            view.steps[3].action,
            Some(FlowAction::OpenRun { .. })
        ));

        let _ = std::fs::remove_file(&scratch);
    }

    /// The follow cadence is per source and bounded: GitHub's one-request
    /// poll can run faster than Azure's two-request one, a failed poll doubles
    /// the wait per source, and the cap keeps a rate-limited source from
    /// being hammered.
    #[test]
    fn the_follow_cadence_is_per_source_and_backs_off() {
        use warp_station_core::activity::ActivitySource::{Azure, GitHub};
        assert_eq!(follow_detail_interval(GitHub), FOLLOW_DETAIL_GITHUB);
        assert_eq!(follow_detail_interval(Azure), FOLLOW_DETAIL_AZURE);
        assert!(
            FOLLOW_DETAIL_GITHUB < FOLLOW_DETAIL_AZURE,
            "the two-request Azure poll waits longer than the one-request GitHub one"
        );
        assert_eq!(follow_backoff(GitHub, 0), FOLLOW_DETAIL_GITHUB);
        assert_eq!(follow_backoff(Azure, 1), FOLLOW_DETAIL_AZURE * 2);
        assert_eq!(follow_backoff(Azure, 2), FOLLOW_DETAIL_AZURE * 4);
        assert_eq!(
            follow_backoff(Azure, 9),
            FOLLOW_BACKOFF_MAX,
            "the backoff stops at the cap"
        );
        assert!(
            FOLLOW_LIST > FOLLOW_DETAIL_AZURE,
            "the list behind the detail is asked for less often than the detail"
        );
    }

    /// Tags persist as they are. The platform tag is assigned when a repo is
    /// added now, so it reaches settings beside favorites and user tags.
    #[test]
    fn platform_tags_persist_with_the_other_tags() {
        assert_eq!(
            persisted_tags(&["platform".into(), "favorites".into(), "work".into()]),
            vec![
                "platform".to_string(),
                "favorites".to_string(),
                "work".to_string()
            ]
        );
    }

    /// Allocating a run id must not move the cache-save generation: both
    /// shared one counter until the audit, so starting a wand within the
    /// 400 ms tag-save window silently dropped the favorite/tag write.
    #[test]
    fn run_ids_do_not_touch_the_cache_save_gate() {
        let (tx, _rx) = async_channel::unbounded();
        let scratch =
            std::env::temp_dir().join(format!("warp-station-run-id-{}.json", std::process::id()));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        let before = store.cache_generation;
        assert_eq!(store.next_run_id("wand"), "wand-1");
        assert_eq!(store.next_run_id("summary"), "summary-2");
        assert_eq!(
            store.cache_generation, before,
            "a run id must not invalidate a pending cache save"
        );
        let _ = std::fs::remove_file(&scratch);
    }

    /// The single-instance door's focus request is a one-shot latch: the
    /// window takes it once and a later notification does not re-activate.
    #[test]
    fn a_focus_request_is_taken_once() {
        let (tx, _rx) = async_channel::unbounded();
        let scratch =
            std::env::temp_dir().join(format!("warp-station-focus-{}.json", std::process::id()));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        assert!(!store.take_focus_request());
        store.focus_requested = true;
        assert!(store.take_focus_request());
        assert!(!store.take_focus_request(), "the request is one-shot");
        let _ = std::fs::remove_file(&scratch);
    }

    /// Unfocused alone is not the desktop's rule: the settings' master switch
    /// and per-category toggles decide. This store-side seam only mirrors —
    /// the gate math itself lives in core, already tested there.
    #[test]
    fn the_desktop_mirror_reads_the_store_settings() {
        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-notify-settings-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        // defaults: on and unfocused-only
        assert!(store.settings().notifications.enabled);

        store.update_settings(|s| {
            s.notifications.enabled = false;
        });
        assert!(!store.settings().notifications.enabled);
        let _ = std::fs::remove_file(&scratch);
    }

    #[test]
    fn a_blocked_merge_names_the_files_and_the_ways_out() {
        let stderr = "error: Your local changes to the following files would be overwritten by merge:\n\t.gitignore\n\tREADME.md\nPlease commit your changes or stash them before you merge.\nAborting";
        let message = blocked_by_local_changes("Merge", "KwmSwitcher", stderr)
            .expect("the overwrite refusal is recognised");
        assert!(message.contains(".gitignore, README.md"), "{message}");
        assert!(message.contains("uncommitted changes"), "{message}");
        assert!(message.contains("Commit or discard"), "{message}");
        assert!(message.contains("Stash"), "{message}");

        let untracked = "error: The following untracked working tree files would be overwritten by merge:\n\tnotes.txt\nPlease move or remove them before you merge.\nAborting";
        let message = blocked_by_local_changes("Checkout", "App", untracked).expect("recognised");
        assert!(message.contains("untracked files"), "{message}");

        assert!(
            blocked_by_local_changes("Merge", "App", "error: could not read from remote").is_none()
        );
    }

    /// The Azure pull request and its armed confirmation belong to the
    /// repository they were opened in, and `open_activity` must not let a
    /// record from a previously selected repository leak into the pane.
    #[test]
    fn a_repo_switch_clears_azure_state_and_open_activity_ignores_other_folders() {
        let (tx, _rx) = async_channel::unbounded();
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-azure-switch-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let mut store = Store::with_settings(tx, Arc::new(SettingsService::at(scratch.clone())));
        store.selected_repo = Some("/probe/alpha".into());
        let other = "/probe/beta";

        store.open_azure_pull = Some(OpenAzurePull {
            folder: other.into(),
            item: warp_station_core::azure::AzureItem {
                number: 7,
                title: "other repo's pr".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        store
            .azure_pull_requested
            .insert((other.into(), 7, "detail".into()));
        store.confirm_azure_abandon = Some((7, "other repo's pr".into()));
        assert!(
            store.open_activity(true).is_none(),
            "another repository's Azure pull request is not the selected repository's"
        );

        store.open_azure_pull = None;
        store.open_pull = Some(Arc::new(OpenPull {
            folder: other.into(),
            item: Default::default(),
            pull: None,
            failed: false,
            merging: false,
            merge_armed: false,
        }));
        assert!(
            store.open_activity(true).is_none(),
            "another repository's GitHub pull request is not the selected repository's"
        );
        store.open_pull = Some(Arc::new(OpenPull {
            folder: "/probe/alpha".into(),
            item: Default::default(),
            pull: None,
            failed: false,
            merging: false,
            merge_armed: false,
        }));
        assert!(
            store.open_activity(true).is_some(),
            "the selected repository's own open pull request still answers"
        );

        store.open_issue = Some(OpenIssue {
            folder: other.into(),
            item: Default::default(),
            issue: None,
            failed: false,
        });
        assert!(
            store.open_activity(false).is_none(),
            "another repository's issue is not the selected repository's"
        );

        // a switch drops the Azure record, its armed confirm and its requested
        // keys, so coming back can ask again
        store.open_azure_pull = Some(OpenAzurePull {
            folder: other.into(),
            item: Default::default(),
            ..Default::default()
        });
        store
            .azure_pull_requested
            .insert((other.into(), 7, "detail".into()));
        store.confirm_azure_abandon = Some((7, "other repo's pr".into()));
        store.reset_repo_workspace();
        assert!(store.open_azure_pull.is_none());
        assert!(store.azure_pull_requested.is_empty());
        assert!(store.confirm_azure_abandon.is_none());

        let _ = std::fs::remove_file(&scratch);
    }
}
