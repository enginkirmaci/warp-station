//! The net thread: a dedicated OS thread with its own tokio runtime doing all
//! the blocking work (repo scans, git status passes) off the UI. Two unbounded
//! async_channels bridge the sides — commands in, events out. The net thread
//! keeps no repo state; commands carry their own inputs and every result comes
//! back as a fact (the filesystem's repos, a repo's status), which the store
//! applies to the live list when it lands.

use async_channel::{Receiver, Sender};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use warp_station_core::git::merge::MergeSide;
use warp_station_core::repo_store::{self, StatusProbe};
use warp_station_core::scan;
use warp_station_core::settings::ReposSettings;
use warp_station_core::warp::ModelChoice;
use warpui_kit_platform::door;

/// The order in which status reads are started. A background pass records the
/// epoch it starts at; the store records the epoch a mutation or an
/// authoritative workspace read has reached for each repository, so a pass
/// that began before that point cannot land stale values on top of it.
static STATUS_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Claim the next status epoch. Called for each background pass and by the
/// store when an authoritative read or a mutation moves a repo's floor.
pub(crate) fn advance_status_epoch() -> u64 {
    STATUS_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// The mutations the Merge page asks the net thread for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeActionKind {
    Stage,
    TakeOurs,
    TakeTheirs,
    /// Finish the stopped operation once every path is staged.
    Continue,
    /// Throw the stopped operation away and restore what it replaced.
    Abort,
}

pub enum NetCommand {
    /// The listing scan: the configured `max_scan_depth` levels below each
    /// scan root, so the setting the Settings page writes is the walk the list
    /// takes. It reports what the filesystem shows only; the store merges it
    /// into the live list when it settles, so status and activity that landed
    /// in the meantime are never rolled back.
    Scan { settings: ReposSettings },
    /// One status pass over every folder, 4-way parallel, burst-applied.
    ProbeAll { folders: Vec<PathBuf> },
    /// The Add-Repositories dialog's deep scan under one root.
    DeepScan {
        root: String,
        depth: i32,
        settings: ReposSettings,
    },
    /// The Clone-from-URL dialog's clone into a parent directory.
    Clone {
        url: String,
        parent_dir: String,
        name: String,
        /// The dialog's stop request; the clone has no wall-clock timeout.
        cancel: Option<warp_station_core::process::CancelFlag>,
    },
    /// The Changes tab's shared load: status snapshot + branches + history in
    /// one pass, settled together so the tab paints complete.
    LoadChanges { folder: PathBuf },
    /// The Merge page's per-repository load: the stopped operation, its
    /// unmerged paths and each text conflict's three sides.
    LoadMerge {
        folder: PathBuf,
        /// The largest side the merge editor opens as a text merge.
        max_bytes: usize,
    },
    /// One Merge page mutation: stage a resolved file, or take a side of a
    /// whole-file conflict. The index is the answer, so the caller reloads.
    MergeAction {
        folder: PathBuf,
        path: String,
        action: MergeActionKind,
    },
    /// One mutation; the net thread reloads the repo's changes and probes its
    /// status after it settles, success or failure.
    Git { folder: PathBuf, action: GitAction },
    /// Puts a captured discard back: the toast's Undo. It rides the same
    /// per-repository lane as git verbs, so it queues behind them.
    RestoreDiscard {
        folder: PathBuf,
        capture: warp_station_core::git::cli::DiscardCapture,
    },
    /// One change row's expandable patch.
    GetChangePatch {
        folder: PathBuf,
        path: String,
        staged: bool,
    },
    /// The history list's deeper commit cut plus the unpushed set.
    LoadHistory { folder: PathBuf },
    /// One commit's drill-down: files with counts + message body.
    GetCommitDetails { folder: PathBuf, hash: String },
    /// The New pull request form's prefill: the tip commit's subject and its
    /// message body. `seq` names the form that asked, so a stale answer cannot
    /// seed a form the user reopened.
    TipMessage {
        folder: PathBuf,
        base: String,
        head: String,
        seq: u64,
    },
    /// One drill-down file's patch.
    GetCommitFilePatch {
        folder: PathBuf,
        hash: String,
        path: String,
    },
    /// One stash entry's files with counts, read on demand for the sheet.
    GetStashDetails { folder: PathBuf, hash: String },
    /// The sheet rail's file counts and line totals for the listed stash ids.
    GetStashSummaries {
        folder: PathBuf,
        hashes: Vec<String>,
    },
    /// One stash file's patch.
    GetStashFilePatch {
        folder: PathBuf,
        hash: String,
        path: String,
    },
    /// The GitHub activity pass over every repo (2-way parallel gh spawns).
    GitHubPass {
        folders: Vec<PathBuf>,
        gh_exe: String,
    },
    /// The Overview tab's repo details.
    GitHubDetails { folder: PathBuf, gh_exe: String },
    /// The closed pull requests or issues, for the tab that shows them.
    GitHubClosed {
        folder: PathBuf,
        gh_exe: String,
        pull_requests: bool,
    },
    /// The closed pull requests or work items from Azure DevOps.
    AzureClosed {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        pull_requests: bool,
    },
    /// One pull request's full view.
    GitHubPull {
        folder: PathBuf,
        gh_exe: String,
        number: u64,
    },
    GitHubMerge {
        folder: PathBuf,
        gh_exe: String,
        number: u64,
    },
    /// One issue's full view, for the Issues tab's detail.
    GitHubIssue {
        folder: PathBuf,
        gh_exe: String,
        number: u64,
    },
    /// The pull request's whole patch, cut into one chunk per file.
    GitHubPullDiff {
        folder: PathBuf,
        gh_exe: String,
        number: u64,
    },
    /// One commit's changed files, patches included.
    GitHubPullCommitFiles {
        folder: PathBuf,
        gh_exe: String,
        sha: String,
    },
    /// One verb on the pull request (approve, draft, close…).
    GitHubPullAction {
        folder: PathBuf,
        gh_exe: String,
        number: u64,
        action: warp_station_core::github::PullAction,
    },
    /// What one branch would bring to another, for the New pull request form.
    CompareBranches {
        folder: PathBuf,
        base: String,
        head: String,
    },
    /// Opens the pull request the New pull request form filled in.
    GitHubPullCreate {
        folder: PathBuf,
        gh_exe: String,
        request: warp_station_core::github::NewPullRequest,
    },
    /// Opens the pull request the form filled in on Azure DevOps.
    AzurePullCreate {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        request: Box<warp_station_core::github::NewPullRequest>,
    },
    /// The Azure DevOps activity pass (2-way parallel REST probes).
    AzurePass {
        folders: Vec<PathBuf>,
        pat: String,
        custom_base: String,
    },
    /// One run's stages and the tail of its log, for the Pipelines detail.
    /// One GitHub Actions run's jobs and failed log, for the Pipelines pane.
    /// `with_log` is the follow loop's switch: a run that is still going has
    /// no failed log worth the call.
    GitHubRunDetail {
        folder: PathBuf,
        gh_exe: String,
        run_id: u64,
        with_log: bool,
    },
    AzureRunDetail {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        build_id: u64,
        with_log: bool,
    },
    /// The repository's recent runs only: the Pipelines follow loop's list
    /// call, one request where the activity pass makes four.
    GitHubRuns { folder: PathBuf, gh_exe: String },
    AzureRuns {
        folder: PathBuf,
        pat: String,
        custom_base: String,
    },
    /// One Azure pull request's record, policies and threads.
    AzurePullDetail {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        number: u64,
    },
    /// Its changed files (the newest iteration's changes).
    AzurePullFiles {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        number: u64,
    },
    /// Its commit list.
    AzurePullCommits {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        number: u64,
    },
    /// One changed file's diff, built from the two versions Azure serves.
    AzurePullFileDiff {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        number: u64,
        path: String,
    },
    /// One verb on the pull request (a vote, complete, abandon, auto-complete).
    AzurePullAction {
        folder: PathBuf,
        pat: String,
        custom_base: String,
        number: u64,
        action: warp_station_core::azure::AzurePullAction,
        pull: Box<warp_station_core::azure::AzurePull>,
    },
    /// The organization's people, for the reviewer picker.
    AzureUsers {
        folder: PathBuf,
        pat: String,
        custom_base: String,
    },
    /// The repository's assignable GitHub logins, for the reviewer field's
    /// completion list.
    GithubAssignees { folder: PathBuf, gh_exe: String },
    /// One AI wand run: the prompt is built here, the turn runs in the
    /// headless Warp Agent runtime over its door (ensuring the companion).
    Wand {
        id: String,
        kind: WandKind,
        folder: PathBuf,
        /// The branch pair a pull-request description reads; absent for the
        /// other prompt kinds.
        pull_range: Option<(String, String)>,
        choice: ModelChoice,
    },
    /// Stops one live wand run (the progress chip's Cancel). The run answers
    /// with its usual WandDone, so the busy flag always clears.
    CancelWand { id: String },
    /// The README tag pass for a new repository (cache-backed) or one forced
    /// run the Status card asked for. Each repository that actually runs
    /// answers with [UiEvent::RepoTagsDone].
    TagRepos {
        folders: Vec<PathBuf>,
        mode: TagMode,
        /// The tags currently used in the app, so the model reuses the
        /// vocabulary instead of inventing unrelated names.
        existing_tags: Vec<String>,
        choice: ModelChoice,
    },
    /// The Settings bulk pass: one prompt for all repositories, README paths
    /// given to warp-agent so it reads them itself, one shared vocabulary and
    /// per-repository assignments in a single answer. The whole table settles
    /// with one [UiEvent::TagBatchDone].
    TagReposBatch {
        run: u64,
        repos: Vec<warp_station_core::tags::BatchTagRepo>,
        /// The tags currently used in the app, so the model reuses the
        /// vocabulary instead of inventing unrelated names.
        existing_tags: Vec<String>,
        choice: ModelChoice,
    },
    /// The warp-agent model catalog for one harness through its door (+
    /// cache). Passive: a closed door falls back to the cache, never a launch.
    LoadModels {
        harness: String,
        /// Ask warp-agent to re-read the backend instead of answering from
        /// its in-memory catalog (the settings refresh button).
        refresh: bool,
    },
    /// The registry's enabled harnesses with availability and capabilities.
    LoadHarnesses,
    /// Answers a permission a wand run raised; a fresh door connection is
    /// used because the run's own connection is busy waiting for its answer.
    ReplyWandPermission {
        harness: String,
        session: String,
        request: String,
        decision: String,
    },
    ReplyWandForm {
        harness: String,
        session: String,
        form: String,
        values: serde_json::Map<String, Value>,
    },
    /// The yesterday-summary wand: day activity across every repo → prompt →
    /// one run in warp-agent's General workspace → the summary file path.
    WandSummary {
        id: String,
        folders: Vec<(String, PathBuf)>,
        day: chrono::NaiveDate,
        choice: ModelChoice,
        summaries_dir: PathBuf,
    },
    /// Opens a repo as a warp-agent workspace (added when missing).
    WarpOpen { folder: PathBuf, warp_exe: String },
    /// Raises the Warp Agent window without a workspace handoff (the titlebar
    /// action). Launches/focuses the registered GUI directly; the headless
    /// companion is not required.
    WarpAgentWindow { warp_exe: String },
    /// One repository's worktrees for the Worktrees tab: the kit's listing and
    /// a git probe per checkout.
    Worktrees { folder: PathBuf },
    /// The cheap worktree listing (paths and labels only) used while the
    /// Worktrees tab is hidden: no per-checkout status probe runs.
    WorktreesList { folder: PathBuf },
    /// A new chat inside a worktree through the warp-agent door.
    WorktreeNewChat { folder: String, warp_exe: String },
    /// Removes one worktree's folder and entry; `force` overrides a dirty
    /// checkout.
    WorktreeRemove {
        folder: PathBuf,
        path: String,
        force: bool,
    },
    /// Drops the worktree entries whose folders are gone.
    WorktreePrune { folder: PathBuf },
    /// Hands a folder (or any path) to the desktop file manager.
    OpenFolder { path: String },
    /// Arm Ctrl+Shift+V for one plugin action; the net thread owns the OS
    /// registration and reports the outcome as `NativeHotkeyResult`.
    HotkeyArm { plugin_id: String, action: String },
    /// Disarm Ctrl+Shift+V when `plugin_id` owns the binding.
    HotkeyDisarm { plugin_id: String },
    /// One prompt-template op from the Settings card; the settled state
    /// returns as [UiEvent::TemplateLoaded] for every op.
    TemplateIo { id: String, op: TemplateOp },
    /// One cross-repo ripgrep sweep for the titlebar search popup; the hits
    /// return as [UiEvent::CodeSearchSettled] with the dispatching generation.
    CodeSearch {
        generation: u64,
        term: String,
        folders: Vec<PathBuf>,
        rg_exe: PathBuf,
    },
}

/// A prompt-template management op (Settings → AI features card).
#[derive(Clone, Debug)]
pub enum TemplateOp {
    Read,
    Write(String),
    Reset,
}

/// Why a per-repository README tag run was started: a newly added repository
/// (cache-backed merge) or the Status card's action (forced merge). The
/// Settings bulk passes run as one batch through [NetCommand::TagReposBatch].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagMode {
    Auto,
    Manual,
}

/// Which generator a wand run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WandKind {
    Commit,
    Readme,
    /// The New pull request form's Description: a summary of what the source
    /// branch brings to its base, read from the local compare.
    PullDescription,
}

/// Every state-changing git operation the detail pane drives. The label rides
/// the result for surfacing.
#[derive(Clone, Debug)]
pub enum GitAction {
    StageAll,
    UnstageAll,
    Stage(String),
    Unstage(String),
    /// Stage or unstage a folder's subtree in one process (the Changes tree's
    /// folder rows).
    StagePaths(Vec<String>),
    UnstagePaths(Vec<String>),
    DiscardStaged(Vec<String>),
    DiscardUnstaged(Vec<String>),
    DiscardFile {
        path: String,
        is_staged: bool,
    },
    Commit(String),
    /// `git commit --amend -F`: the same message box, rewriting the tip.
    Amend(String),
    /// Commit the staged changes, then push them. A workflow verb, so one arm
    /// and one button cover it; a failed commit skips the push.
    CommitAndPush(String),
    /// `git reset --soft HEAD~1`: the tip goes back into the index.
    UndoCommit,
    /// `git stash push [-u] [--staged] [-m <message>]`: park every tracked
    /// change (and untracked with `include_untracked`), or only the staged
    /// changes when `staged_only` is set.
    StashPush {
        message: String,
        include_untracked: bool,
        staged_only: bool,
    },
    /// `git stash pop <stash@{n}>`: apply and drop one entry. `hash` is the
    /// stable stash commit id; `reference` is the reflog name the toast shows.
    StashPop {
        hash: String,
        reference: String,
    },
    /// `git stash apply <stash@{n}>`: apply one entry and keep it.
    StashApply {
        hash: String,
        reference: String,
    },
    /// `git stash drop <stash@{n}>`: drop one entry without touching the tree.
    StashDrop {
        hash: String,
        reference: String,
    },
    Checkout(String),
    CreateBranch {
        name: String,
        start: Option<String>,
        checkout: bool,
    },
    DeleteBranch(String),
    Fetch,
    Pull,
    Push,
    Publish {
        branch: String,
    },
    /// Pull then push; a failed pull skips the push.
    Sync,
    /// `git revert --no-edit` on one commit (the drill-down's Revert).
    Revert(String),
    /// `git merge --no-edit <branch>` into the checked-out branch; conflicts
    /// leave the operation stopped and open the merge editor.
    Merge(String),
}

/// One mutation's result.
struct GitRun {
    ok: bool,
    error: Option<String>,
    /// Unmerged paths the run left in the index, when it stopped on conflicts.
    conflicts: Vec<String>,
    commit_hash: Option<String>,
}

impl GitRun {
    fn plain(
        ok: bool,
        error: Option<String>,
        conflicts: Vec<String>,
        commit_hash: Option<String>,
    ) -> Self {
        Self {
            ok,
            error,
            conflicts,
            commit_hash,
        }
    }
}

/// The word a running git action's button shows. `label` is [`GitAction::label`].
pub fn git_working_word(label: &str) -> &'static str {
    match label {
        "fetch" => "Fetching…",
        "pull" => "Pulling…",
        "push" => "Pushing…",
        "publish" => "Publishing…",
        "sync" => "Syncing…",
        "commit" => "Committing…",
        "amend" => "Amending…",
        "commit and push" => "Committing…",
        "undo commit" => "Undoing…",
        "stash" => "Stashing…",
        "stash pop" => "Restoring…",
        "stash apply" => "Applying…",
        "stash drop" => "Dropping…",
        "checkout" => "Switching…",
        "revert" => "Reverting…",
        _ => "Working…",
    }
}

/// The word the button holds for a moment once the action landed.
pub fn git_done_word(label: &str) -> &'static str {
    match label {
        "fetch" => "Fetched",
        "pull" => "Pulled",
        "push" => "Pushed",
        "publish" => "Published",
        "sync" => "Synced",
        "commit" => "Committed",
        "amend" => "Amended",
        "commit and push" => "Pushed",
        "undo commit" => "Undone",
        "stash" => "Stashed",
        "stash pop" => "Restored",
        "stash apply" => "Applied",
        "stash drop" => "Dropped",
        _ => "Done",
    }
}

impl GitAction {
    pub fn label(&self) -> &'static str {
        match self {
            GitAction::StageAll => "stage all",
            GitAction::UnstageAll => "unstage all",
            GitAction::Stage(_) => "stage",
            GitAction::Unstage(_) => "unstage",
            GitAction::StagePaths(_) => "stage",
            GitAction::UnstagePaths(_) => "unstage",
            GitAction::DiscardStaged(_) => "discard staged",
            GitAction::DiscardUnstaged(_) => "discard unstaged",
            GitAction::DiscardFile { .. } => "discard",
            GitAction::Commit(_) => "commit",
            GitAction::Amend(_) => "amend",
            GitAction::CommitAndPush(_) => "commit and push",
            GitAction::UndoCommit => "undo commit",
            GitAction::StashPush { .. } => "stash",
            GitAction::StashPop { .. } => "stash pop",
            GitAction::StashApply { .. } => "stash apply",
            GitAction::StashDrop { .. } => "stash drop",
            GitAction::Checkout(_) => "checkout",
            GitAction::CreateBranch { .. } => "create branch",
            GitAction::DeleteBranch(_) => "delete branch",
            GitAction::Fetch => "fetch",
            GitAction::Pull => "pull",
            GitAction::Push => "push",
            GitAction::Publish { .. } => "publish",
            GitAction::Sync => "sync",
            GitAction::Revert(_) => "revert",
            GitAction::Merge(_) => "merge",
        }
    }

    /// The action's target (branch name) for toast texts.
    pub fn detail(&self) -> Option<String> {
        match self {
            GitAction::Checkout(target) | GitAction::Revert(target) | GitAction::Merge(target) => {
                Some(target.clone())
            }
            GitAction::StashPop { reference, .. }
            | GitAction::StashApply { reference, .. }
            | GitAction::StashDrop { reference, .. } => Some(reference.clone()),
            GitAction::DeleteBranch(name) => Some(name.clone()),
            GitAction::CreateBranch { name, .. } | GitAction::Publish { branch: name } => {
                Some(name.clone())
            }
            _ => None,
        }
    }
}

/// One warp-agent workspace as the repo rows see it: the running chats'
/// titles (empty when the workspace is idle).
#[derive(Clone, Debug, Default)]
pub struct WarpWorkspaceStatus {
    pub connected: bool,
    pub running: Vec<String>,
}

/// Parses a door status snapshot's `workspaces` payload.
fn parse_warp_status(workspaces: &serde_json::Value) -> Vec<(String, WarpWorkspaceStatus)> {
    workspaces
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|ws| {
                    let path = ws.get("path")?.as_str()?.to_string();
                    let running: Vec<String> = ws
                        .get("sessions")
                        .and_then(serde_json::Value::as_array)
                        .map(|sessions| {
                            sessions
                                .iter()
                                .filter(|s| {
                                    s.get("running")
                                        .and_then(serde_json::Value::as_bool)
                                        .unwrap_or(false)
                                })
                                .filter_map(|s| {
                                    s.get("title")
                                        .and_then(serde_json::Value::as_str)
                                        .map(str::to_string)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some((
                        path,
                        WarpWorkspaceStatus {
                            connected: ws
                                .get("connected")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false),
                            running,
                        },
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub enum UiEvent {
    /// The raw scan result: `merge_scan` runs in the store at settle time,
    /// against the live list.
    ScanSettled {
        scanned: Vec<warp_station_core::scan::ScannedRepo>,
    },
    /// One status pass's probes, applied together by the store.
    StatusSettled {
        probes: Vec<StatusProbe>,
    },
    /// One background status pass's probes, each with the epoch the pass
    /// started at. The store drops a probe that predates the folder's latest
    /// mutation or authoritative workspace read.
    StatusProbed {
        probes: Vec<(StatusProbe, u64)>,
    },
    DeepScanSettled {
        root: String,
        found: Vec<warp_station_core::scan::ScannedRepo>,
    },
    CloneSettled {
        url: String,
        parent_dir: String,
        name: String,
        result: warp_station_core::model::GitSyncResult,
    },
    ChangesLoaded {
        folder: String,
        snapshot: Option<warp_station_core::model::GitChangeSnapshot>,
        branches: Vec<warp_station_core::model::GitBranchRef>,
        /// The branch HEAD was created from, when its reflog records it: the
        /// New pull request form starts its base there.
        base_branch: Option<String>,
        recent: Vec<warp_station_core::model::GitCommitInfo>,
        /// The repository's stash entries, newest first: the `refs/stash`
        /// reflog rides the same in-process read, so a stash verb's settle
        /// shows the new list without a second round trip.
        stashes: Vec<warp_station_core::model::StashEntry>,
    },
    MergeLoaded {
        folder: String,
        session: Option<warp_station_core::git::merge::MergeSession>,
    },
    MergeActionDone {
        folder: String,
        path: String,
        error: Option<String>,
        /// Which verb answered: a stage or a side leaves the page on the same
        /// session, the whole-operation verbs end it.
        action: MergeActionKind,
        /// The operation the whole-operation verbs finished, for the toast's
        /// wording: read before the call, since the call itself ends it.
        operation: Option<warp_station_core::git::merge::MergeOperation>,
    },
    GitDone {
        folder: String,
        label: &'static str,
        /// Whether the action succeeded; a failure always also carries `error`.
        ok: bool,
        error: Option<String>,
        /// Unmerged paths the action left in the index (a conflicting stash
        /// apply or pop, for example).
        conflicts: Vec<String>,
        /// A commit's short hash on success.
        commit_hash: Option<String>,
        /// The action's branch/commit target, for toast texts.
        detail: Option<String>,
    },
    /// The pre-discard capture a successful discard sends ahead of its
    /// `GitDone`, so the success toast can carry an Undo.
    DiscardCaptured {
        folder: String,
        capture: warp_station_core::git::cli::DiscardCapture,
    },
    ChangePatchLoaded {
        folder: String,
        path: String,
        staged: bool,
        patch: String,
    },
    HistoryLoaded {
        folder: String,
        commits: Vec<warp_station_core::model::GitCommitInfo>,
        unpushed: Option<std::collections::HashSet<String>>,
    },
    CommitDetailsLoaded {
        folder: String,
        details: Option<warp_station_core::model::GitCommitDetails>,
    },
    TipMessageLoaded {
        folder: String,
        seq: u64,
        subject: String,
        body: String,
    },
    CommitFilePatchLoaded {
        folder: String,
        hash: String,
        path: String,
        patch: String,
    },
    StashSummariesLoaded {
        folder: String,
        summaries: Vec<warp_station_core::model::GitStashSummary>,
    },
    StashDetailsLoaded {
        folder: String,
        hash: String,
        details: Option<warp_station_core::model::GitStashDetails>,
    },
    StashFilePatchLoaded {
        folder: String,
        hash: String,
        path: String,
        patch: String,
    },
    GitHubSettled {
        items: Vec<(String, warp_station_core::github::GitHubSnapshot)>,
    },
    GitHubDetailsLoaded {
        folder: String,
        details: Option<warp_station_core::github::GitHubRepoDetails>,
    },
    GitHubClosedLoaded {
        folder: String,
        pull_requests: bool,
        items: Option<Vec<warp_station_core::github::GitHubItem>>,
    },
    AzureClosedLoaded {
        folder: String,
        pull_requests: bool,
        items: Option<Vec<warp_station_core::azure::AzureItem>>,
    },
    GitHubPullLoaded {
        folder: String,
        number: u64,
        // boxed: the full view is the widest thing this channel carries
        pull: Option<Box<warp_station_core::github::GitHubPull>>,
    },
    GitHubMerged {
        folder: String,
        number: u64,
        result: Result<(), String>,
    },
    GitHubIssueLoaded {
        folder: String,
        number: u64,
        issue: Option<Box<warp_station_core::github::GitHubIssue>>,
    },
    GitHubPullDiffLoaded {
        folder: String,
        number: u64,
        files: Option<Vec<warp_station_core::github::GitHubFilePatch>>,
    },
    GitHubPullCommitFilesLoaded {
        folder: String,
        sha: String,
        files: Option<Vec<warp_station_core::github::GitHubFilePatch>>,
    },
    GitHubPullActed {
        folder: String,
        number: u64,
        action: warp_station_core::github::PullAction,
        result: Result<(), String>,
    },
    CompareLoaded {
        folder: String,
        base: String,
        head: String,
        preview: Option<warp_station_core::model::ComparePreview>,
    },
    GitHubPullCreated {
        folder: String,
        request: Box<warp_station_core::github::NewPullRequest>,
        result: Result<u64, String>,
    },
    AzurePullCreated {
        folder: String,
        request: Box<warp_station_core::github::NewPullRequest>,
        result: Result<u64, String>,
    },
    AzureSettled {
        items: Vec<(String, warp_station_core::azure::AzureSnapshot)>,
    },
    GitHubRunDetailLoaded {
        folder: String,
        run_id: u64,
        detail: Option<Box<warp_station_core::activity::RunDetail>>,
        /// What gh said about the core budget; the follow loop parks on it.
        budget: warp_station_core::rate::RateBudget,
    },
    AzureRunDetailLoaded {
        folder: String,
        build_id: u64,
        detail: Option<warp_station_core::azure::RunDetail>,
        budget: warp_station_core::rate::RateBudget,
    },
    /// The follow loop's list answer: `None` is a failed call, which leaves
    /// the snapshot's list alone rather than blanking it.
    GitHubRunsLoaded {
        folder: String,
        runs: Option<Vec<warp_station_core::github::GitHubRun>>,
        budget: warp_station_core::rate::RateBudget,
    },
    AzureRunsLoaded {
        folder: String,
        runs: Option<Vec<warp_station_core::azure::PipelineRun>>,
        budget: warp_station_core::rate::RateBudget,
    },
    AzurePullLoaded {
        folder: String,
        number: u64,
        detail: Option<Box<warp_station_core::azure::AzurePullDetail>>,
    },
    AzurePullFilesLoaded {
        folder: String,
        number: u64,
        files: Option<Vec<warp_station_core::azure::AzureFile>>,
    },
    AzurePullCommitsLoaded {
        folder: String,
        number: u64,
        commits: Option<Vec<warp_station_core::azure::AzureCommit>>,
    },
    AzurePullFileDiffLoaded {
        folder: String,
        number: u64,
        path: String,
        patch: Option<String>,
    },
    AzurePullActed {
        folder: String,
        number: u64,
        action: warp_station_core::azure::AzurePullAction,
        result: Result<(), String>,
    },
    /// `None` is a failed read: the picker offers Retry instead of an empty
    /// list that would read as "nobody can review".
    AzureUsersLoaded {
        folder: String,
        users: Option<Vec<warp_station_core::azure::AzureUser>>,
    },
    /// The reviewer field's completion list; an empty list is a failed or
    /// empty read, which leaves the field free text.
    GithubAssigneesLoaded {
        folder: String,
        assignees: Vec<String>,
    },
    WandLog {
        wand_id: String,
        line: String,
    },
    WandDone {
        wand_id: String,
        kind: WandKind,
        result: Result<String, String>,
    },
    /// One repository's AI tag run settled: the parsed tags, or why it failed.
    RepoTagsDone {
        folder: String,
        tags: Vec<String>,
        error: Option<String>,
        mode: TagMode,
    },
    /// One all-repositories batch settled: the shared vocabulary and the
    /// per-repository assignments, or why no usable answer arrived after the
    /// single retry.
    TagBatchDone {
        run: u64,
        result: Result<warp_station_core::tags::BatchTagAnswer, String>,
    },
    ModelsLoaded {
        harness: String,
        catalog: warp_station_core::opencode::ModelCatalog,
        /// True when the door answered from the backend this time; false is
        /// the cache fallback (closed door, unknown command, timeout).
        fresh: bool,
    },
    HarnessesLoaded {
        harnesses: Vec<warp_station_core::warp::DoorHarness>,
    },
    /// A run waits on this permission/form; the AI card renders it.
    WandApproval {
        wand_id: String,
        harness: String,
        session: String,
        request: Value,
    },
    WandReplyFailed {
        error: String,
    },
    /// The summary wand finished (Ok = the written file path).
    SummaryDone {
        wand_id: String,
        result: Result<String, String>,
    },
    /// warp-agent came up or went away; `connected` gates the status chip.
    WarpAvailability {
        connected: bool,
    },
    /// A warp-agent status snapshot: workspace folder → running chats.
    WarpStatus {
        workspaces: Vec<(String, WarpWorkspaceStatus)>,
    },
    /// A warp-agent open/handoff settled; the error toasts on failure.
    WarpOpened {
        folder: String,
        error: Option<String>,
    },
    /// A repository's worktrees, probed per checkout.
    WorktreesLoaded {
        folder: String,
        result: Result<Vec<warp_station_core::model::WorktreeRow>, String>,
    },
    /// A cheap worktree listing settled: paths and labels only.
    WorktreesListed {
        folder: String,
        result: Result<Vec<warp_station_core::model::WorktreeRow>, String>,
    },
    /// A worktree chat the door started, or the reason it could not.
    WarpChatStarted {
        folder: String,
        error: Option<String>,
    },
    /// A worktree removal settled; the error is what the row shows before it
    /// offers the force confirm.
    WorktreeRemoved {
        folder: String,
        path: String,
        force: bool,
        result: Result<(), String>,
    },
    /// A prune settled, with the number of entries it dropped.
    WorktreesPruned {
        folder: String,
        result: Result<usize, String>,
    },
    /// A path handed to the desktop file manager.
    FolderOpened {
        path: String,
        error: Option<String>,
    },
    /// The armed global Ctrl+Shift+V fired: the Store invokes the plugin
    /// action that owns the binding.
    NativeHotkeyTriggered {
        plugin_id: String,
        action: String,
    },
    /// The outcome of a hotkey arm request; an error becomes a Store toast.
    NativeHotkeyResult {
        plugin_id: String,
        action: String,
        ok: bool,
        error: Option<String>,
    },
    /// A prompt template's settled state after any TemplateIo op: the raw
    /// body plus whether it differs from the built-in default.
    TemplateLoaded {
        id: String,
        content: String,
        customized: bool,
    },
    /// The cross-repo code search settled; the store applies it only when the
    /// generation is still the latest (a newer keystroke wins).
    CodeSearchSettled {
        generation: u64,
        hits: Vec<warp_station_core::code_search::CodeHit>,
    },
    /// A second launch asked the running instance to come forward (the
    /// single-instance door); the window takes it as an activation request.
    FocusRequested,
    /// A second launch asked the running instance to open one repository: the
    /// path is selected when it is in the list, never added silently.
    OpenRepoRequested {
        path: String,
    },
}

/// Which `Store::on_*_event` handler owns an event.
///
/// `Store::on_net_event` used to be one 1,296-line match over all 59 variants.
/// The handler split needs a cheap way to route the whole event before it has
/// been destructured, so each variant declares its domain here — one place to
/// read, and the compiler checks the mapping is exhaustive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UiEventGroup {
    Scan,
    Changes,
    Merge,
    Activity,
    Pulls,
    Pipeline,
    AzurePull,
    Wand,
    Misc,
    Warp,
}

impl UiEvent {
    /// The handler this event belongs to. See [`UiEventGroup`].
    pub fn group(&self) -> UiEventGroup {
        match self {
            UiEvent::ScanSettled { .. }
            | UiEvent::StatusSettled { .. }
            | UiEvent::StatusProbed { .. }
            | UiEvent::DeepScanSettled { .. }
            | UiEvent::CloneSettled { .. } => UiEventGroup::Scan,
            UiEvent::ChangesLoaded { .. }
            | UiEvent::ChangePatchLoaded { .. }
            | UiEvent::HistoryLoaded { .. }
            | UiEvent::CommitDetailsLoaded { .. }
            | UiEvent::CommitFilePatchLoaded { .. }
            | UiEvent::StashSummariesLoaded { .. }
            | UiEvent::StashDetailsLoaded { .. }
            | UiEvent::StashFilePatchLoaded { .. }
            | UiEvent::GitDone { .. }
            | UiEvent::DiscardCaptured { .. } => UiEventGroup::Changes,
            UiEvent::MergeLoaded { .. } | UiEvent::MergeActionDone { .. } => UiEventGroup::Merge,
            UiEvent::AzureSettled { .. } | UiEvent::GitHubSettled { .. } => UiEventGroup::Activity,
            UiEvent::GitHubDetailsLoaded { .. }
            | UiEvent::GitHubClosedLoaded { .. }
            | UiEvent::AzureClosedLoaded { .. }
            | UiEvent::GitHubPullLoaded { .. }
            | UiEvent::GitHubMerged { .. }
            | UiEvent::GitHubIssueLoaded { .. }
            | UiEvent::GitHubPullDiffLoaded { .. }
            | UiEvent::GitHubPullCommitFilesLoaded { .. }
            | UiEvent::GitHubPullActed { .. }
            | UiEvent::GithubAssigneesLoaded { .. }
            | UiEvent::AzureUsersLoaded { .. }
            | UiEvent::TipMessageLoaded { .. }
            | UiEvent::CompareLoaded { .. }
            | UiEvent::GitHubPullCreated { .. }
            | UiEvent::AzurePullCreated { .. } => UiEventGroup::Pulls,
            UiEvent::GitHubRunDetailLoaded { .. }
            | UiEvent::AzureRunDetailLoaded { .. }
            | UiEvent::GitHubRunsLoaded { .. }
            | UiEvent::AzureRunsLoaded { .. } => UiEventGroup::Pipeline,
            UiEvent::AzurePullLoaded { .. }
            | UiEvent::AzurePullFilesLoaded { .. }
            | UiEvent::AzurePullCommitsLoaded { .. }
            | UiEvent::AzurePullFileDiffLoaded { .. }
            | UiEvent::AzurePullActed { .. } => UiEventGroup::AzurePull,
            UiEvent::HarnessesLoaded { .. }
            | UiEvent::WandApproval { .. }
            | UiEvent::WandReplyFailed { .. }
            | UiEvent::ModelsLoaded { .. }
            | UiEvent::WandLog { .. }
            | UiEvent::SummaryDone { .. }
            | UiEvent::WandDone { .. }
            | UiEvent::RepoTagsDone { .. }
            | UiEvent::TagBatchDone { .. } => UiEventGroup::Wand,
            UiEvent::TemplateLoaded { .. }
            | UiEvent::CodeSearchSettled { .. }
            | UiEvent::FocusRequested
            | UiEvent::OpenRepoRequested { .. }
            | UiEvent::NativeHotkeyTriggered { .. }
            | UiEvent::NativeHotkeyResult { .. } => UiEventGroup::Misc,
            UiEvent::WarpAvailability { .. }
            | UiEvent::WarpStatus { .. }
            | UiEvent::WorktreesLoaded { .. }
            | UiEvent::WorktreesListed { .. }
            | UiEvent::WarpChatStarted { .. }
            | UiEvent::FolderOpened { .. }
            | UiEvent::WorktreeRemoved { .. }
            | UiEvent::WorktreesPruned { .. }
            | UiEvent::WarpOpened { .. } => UiEventGroup::Warp,
        }
    }
}

pub fn spawn_net_thread() -> (
    std::thread::JoinHandle<()>,
    Sender<NetCommand>,
    Receiver<UiEvent>,
) {
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<NetCommand>();
    let (evt_tx, evt_rx) = async_channel::unbounded::<UiEvent>();
    let handle = std::thread::Builder::new()
        .name("net".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("net runtime");
            rt.block_on(net_main(cmd_rx, evt_tx));
        })
        .expect("net thread");
    (handle, cmd_tx, evt_rx)
}

/// The ping socket the Hyprland bind's payload process connects to: one
/// "copy-password" line in; while a plugin holds the binding, one
/// `NativeHotkeyTriggered` event goes to the Store and "ok" back. With no
/// armed binding the line is answered "off" and nothing is invoked.
#[cfg(target_os = "linux")]
async fn listen_clipboard_ping(evt_tx: Sender<UiEvent>, armed: SharedHotkey) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Some(path) = warp_station_core::hotkey::clipboard_socket_path() else {
        tracing::warn!("XDG_RUNTIME_DIR unset; global Ctrl+Shift+V ping socket disabled");
        return;
    };
    // a crashed previous run leaves a stale socket file behind
    let _ = std::fs::remove_file(&path);
    let listener = match tokio::net::UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(err) => {
            tracing::warn!("clipboard ping socket bind failed: {err}");
            return;
        }
    };
    while let Ok((mut stream, _)) = listener.accept().await {
        let evt_tx = evt_tx.clone();
        let armed = armed.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 32];
            if stream.read(&mut buf).await.unwrap_or(0) == 0 {
                return;
            }
            if buf.starts_with(b"copy-password") {
                let binding = armed.lock().expect("hotkey binding lock poisoned").clone();
                if let Some((plugin_id, action)) = binding {
                    let _ = evt_tx
                        .send(UiEvent::NativeHotkeyTriggered { plugin_id, action })
                        .await;
                    let _ = stream.write_all(b"ok\n").await;
                } else {
                    let _ = stream.write_all(b"off\n").await;
                }
            }
        });
    }
}

/// Armed global Ctrl+Shift+V binding: the plugin id and the action id its
/// trigger invokes. Shared by the net command loop, the Linux ping listener
/// and the Windows hotkey thread.
type SharedHotkey = std::sync::Arc<std::sync::Mutex<Option<(String, String)>>>;

/// Reads a repo's workspace off the async threads, as the events the views
/// take it from. The status walk is shared with the row's status probe, so a
/// selection or refresh pays one full worktree scan, not two.
async fn workspace_loaded(folder: PathBuf) -> Vec<UiEvent> {
    let (probe, snapshot, branches, base_branch, recent, stashes) = tokio::task::spawn_blocking({
        let folder = folder.clone();
        move || {
            let fetch_seed = repo_store::read_last_fetch_seed(&folder);
            let (probe, snapshot) =
                warp_station_core::git::read::probe_and_change_snapshot(&folder)
                    .map(|(probe, snapshot)| {
                        (
                            probe.map(|probe| status_probe_from(&folder, Some(probe), fetch_seed)),
                            snapshot,
                        )
                    })
                    .unwrap_or((None, None));
            (
                probe,
                snapshot,
                warp_station_core::git::read::branches(&folder).unwrap_or_default(),
                warp_station_core::git::read::base_branch(&folder),
                warp_station_core::git::read::recent_commits(&folder).unwrap_or_default(),
                warp_station_core::git::read::stash_entries(&folder),
            )
        }
    })
    .await
    .unwrap_or((None, None, Vec::new(), None, Vec::new(), Vec::new()));
    // The row must settle even when the repository cannot be probed (an
    // unborn HEAD, a deleted folder, a failed status walk): the old full
    // pass always reported a zeroed probe, and the selection/refresh paths
    // now rely on this read for their only status answer.
    let probe = probe.unwrap_or_else(|| StatusProbe {
        folder_path: folder.to_string_lossy().to_string(),
        ..Default::default()
    });
    vec![
        UiEvent::StatusSettled {
            probes: vec![probe],
        },
        UiEvent::ChangesLoaded {
            folder: folder.to_string_lossy().to_string(),
            snapshot,
            branches,
            base_branch,
            recent,
            stashes,
        },
    ]
}

/// Arrow-key browsing asks for one workspace per row; a short trailing wait
/// lets only the row the burst lands on pay for a full git read.
const SELECTION_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(100);

/// Per repo, the newest workspace read asked for. Reads run side by side, so
/// one that finishes behind a newer read, or behind a mutation of that repo,
/// must not land: it would put an older snapshot back.
#[derive(Clone, Default)]
struct WorkspaceReads(std::sync::Arc<std::sync::Mutex<std::collections::HashMap<PathBuf, u64>>>);

impl WorkspaceReads {
    /// Claims the newest slot for `folder`, staling every read before it.
    fn begin(&self, folder: &Path) -> u64 {
        let mut reads = self.0.lock().expect("workspace reads lock");
        let newest = reads.entry(folder.to_path_buf()).or_default();
        *newest += 1;
        *newest
    }

    fn is_newest(&self, folder: &Path, read: u64) -> bool {
        self.0.lock().expect("workspace reads lock").get(folder) == Some(&read)
    }
}

/// One repository's mutation lock.
type RepoLock = std::sync::Arc<tokio::sync::Mutex<()>>;

/// One lock per repository. A remote action owns its repo while it runs, so a
/// local mutation of that repo waits for it instead of racing its index write,
/// while another repo's reads and mutations never queue behind it — the net
/// loop and the background lane both take this lock before touching a repo.
#[derive(Clone, Default)]
struct RepoLocks(std::sync::Arc<std::sync::Mutex<std::collections::HashMap<PathBuf, RepoLock>>>);

impl RepoLocks {
    fn lock(&self, folder: &Path) -> RepoLock {
        self.0
            .lock()
            .expect("repo locks")
            .entry(folder.to_path_buf())
            .or_default()
            .clone()
    }
}

/// The command loop runs one command at a time and a pass holds it for as long
/// as the pass takes, so the reads Overview waits on must not queue behind it.
/// This takes them off the channel as they arrive and hands everything else on
/// to the loop, in order.
fn spawn_read_intake(
    cmd_rx: Receiver<NetCommand>,
    evt_tx: Sender<UiEvent>,
    workspace_reads: WorkspaceReads,
) -> Receiver<NetCommand> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    let (queue_tx, queue_rx) = async_channel::unbounded();
    tokio::spawn(async move {
        let details_reads = Arc::new(AtomicU64::new(0));
        let compare_reads = Arc::new(AtomicU64::new(0));
        // Hidden Worktrees listings coalesce across the selected repository:
        // only the newest selection's cheap `git worktree list` starts after
        // the debounce, and an older answer cannot land behind it.
        let worktree_list_seq = Arc::new(AtomicU64::new(0));
        while let Ok(cmd) = cmd_rx.recv().await {
            match cmd {
                NetCommand::LoadChanges { folder } => {
                    let read = workspace_reads.begin(&folder);
                    let reads = workspace_reads.clone();
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        // a burst of selections (held arrow keys, a fast click
                        // through the list) must not start one full status +
                        // diff read per row: wait it out, then check again so
                        // only the newest read does any work
                        tokio::time::sleep(SELECTION_DEBOUNCE).await;
                        if !reads.is_newest(&folder, read) {
                            return;
                        }
                        let loaded = workspace_loaded(folder.clone()).await;
                        if reads.is_newest(&folder, read) {
                            for event in loaded {
                                let _ = evt_tx.send_blocking(event);
                            }
                        }
                    });
                }
                NetCommand::WorktreesList { folder } => {
                    let seq = worktree_list_seq.fetch_add(1, Ordering::SeqCst) + 1;
                    let seqs = worktree_list_seq.clone();
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(SELECTION_DEBOUNCE).await;
                        if seqs.load(Ordering::SeqCst) != seq {
                            return;
                        }
                        let task_folder = folder.clone();
                        let result = tokio::task::spawn_blocking(move || {
                            warp_station_core::worktree::listing(&task_folder)
                        })
                        .await
                        .unwrap_or_else(|err| Err(format!("worktree listing task failed: {err}")));
                        if seqs.load(Ordering::SeqCst) == seq {
                            let _ = evt_tx.send_blocking(UiEvent::WorktreesListed {
                                folder: folder.to_string_lossy().to_string(),
                                result,
                            });
                        }
                    });
                }
                NetCommand::GitHubDetails { folder, gh_exe } => {
                    // `gh` is slow and ↑↓ through the list asks once per row,
                    // so the burst is waited out and only its last row asks
                    let generation = details_reads.fetch_add(1, Ordering::SeqCst) + 1;
                    let newest = details_reads.clone();
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        if newest.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        let details =
                            warp_station_core::github::repo_details(&folder, &gh_exe).await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubDetailsLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            details,
                        });
                    });
                }
                NetCommand::GitHubClosed {
                    folder,
                    gh_exe,
                    pull_requests,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let items = warp_station_core::github::closed_items(
                            &folder,
                            &gh_exe,
                            pull_requests,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubClosedLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            pull_requests,
                            items,
                        });
                    });
                }
                NetCommand::AzureClosed {
                    folder,
                    pat,
                    custom_base,
                    pull_requests,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let items = warp_station_core::azure::closed_items(
                            &folder,
                            &pat,
                            &custom_base,
                            pull_requests,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzureClosedLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            pull_requests,
                            items,
                        });
                    });
                }
                NetCommand::GitHubPull {
                    folder,
                    gh_exe,
                    number,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let pull =
                            warp_station_core::github::pull_request(&folder, &gh_exe, number).await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubPullLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            pull: pull.map(Box::new),
                        });
                    });
                }
                NetCommand::GitHubMerge {
                    folder,
                    gh_exe,
                    number,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let result =
                            warp_station_core::github::merge_pull_request(&folder, &gh_exe, number)
                                .await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubMerged {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            result,
                        });
                    });
                }
                NetCommand::GitHubIssue {
                    folder,
                    gh_exe,
                    number,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let issue =
                            warp_station_core::github::issue_view(&folder, &gh_exe, number).await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubIssueLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            issue: issue.map(Box::new),
                        });
                    });
                }
                NetCommand::GitHubPullDiff {
                    folder,
                    gh_exe,
                    number,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let files =
                            warp_station_core::github::pull_diff(&folder, &gh_exe, number).await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubPullDiffLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            files,
                        });
                    });
                }
                NetCommand::GitHubPullCommitFiles {
                    folder,
                    gh_exe,
                    sha,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let files =
                            warp_station_core::github::commit_files(&folder, &gh_exe, &sha).await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubPullCommitFilesLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            sha,
                            files,
                        });
                    });
                }
                NetCommand::CompareBranches { folder, base, head } => {
                    // the form's two fields are typed into, so only the last
                    // ask of a burst reads the repository
                    let generation = compare_reads.fetch_add(1, Ordering::SeqCst) + 1;
                    let newest = compare_reads.clone();
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(SELECTION_DEBOUNCE).await;
                        if newest.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        let preview = tokio::task::spawn_blocking({
                            let folder = folder.clone();
                            let base = base.clone();
                            let head = head.clone();
                            move || warp_station_core::git::read::compare(&folder, &base, &head)
                        })
                        .await
                        .ok()
                        .flatten();
                        let _ = evt_tx.send_blocking(UiEvent::CompareLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            base,
                            head,
                            preview,
                        });
                    });
                }
                NetCommand::GitHubPullCreate {
                    folder,
                    gh_exe,
                    request,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let result =
                            warp_station_core::github::create_pull(&folder, &gh_exe, &request)
                                .await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubPullCreated {
                            folder: folder.to_string_lossy().to_string(),
                            request: Box::new(request),
                            result,
                        });
                    });
                }
                NetCommand::AzurePullCreate {
                    folder,
                    pat,
                    custom_base,
                    request,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let result = warp_station_core::azure::create_pull(
                            &folder,
                            &pat,
                            &custom_base,
                            &request,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzurePullCreated {
                            folder: folder.to_string_lossy().to_string(),
                            request,
                            result,
                        });
                    });
                }
                NetCommand::AzurePullDetail {
                    folder,
                    pat,
                    custom_base,
                    number,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let detail = warp_station_core::azure::pull_detail(
                            &folder,
                            &pat,
                            &custom_base,
                            number,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzurePullLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            detail: detail.map(Box::new),
                        });
                    });
                }
                NetCommand::AzurePullFiles {
                    folder,
                    pat,
                    custom_base,
                    number,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let files = warp_station_core::azure::pull_files(
                            &folder,
                            &pat,
                            &custom_base,
                            number,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzurePullFilesLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            files,
                        });
                    });
                }
                NetCommand::AzurePullCommits {
                    folder,
                    pat,
                    custom_base,
                    number,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let commits = warp_station_core::azure::pull_commits(
                            &folder,
                            &pat,
                            &custom_base,
                            number,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzurePullCommitsLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            commits,
                        });
                    });
                }
                NetCommand::AzurePullFileDiff {
                    folder,
                    pat,
                    custom_base,
                    number,
                    path,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let patch = warp_station_core::azure::pull_file_diff(
                            &folder,
                            &pat,
                            &custom_base,
                            number,
                            &path,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzurePullFileDiffLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            path,
                            patch,
                        });
                    });
                }
                NetCommand::AzurePullAction {
                    folder,
                    pat,
                    custom_base,
                    number,
                    action,
                    pull,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let result = warp_station_core::azure::pull_action(
                            &folder,
                            &pat,
                            &custom_base,
                            number,
                            action.clone(),
                            &pull,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzurePullActed {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            action,
                            result,
                        });
                    });
                }
                NetCommand::GithubAssignees { folder, gh_exe } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let assignees = warp_station_core::github::assignees(&folder, &gh_exe)
                            .await
                            .unwrap_or_default();
                        let _ = evt_tx.send_blocking(UiEvent::GithubAssigneesLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            assignees,
                        });
                    });
                }
                NetCommand::AzureUsers {
                    folder,
                    pat,
                    custom_base,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let users =
                            warp_station_core::azure::users(&folder, &pat, &custom_base).await;
                        let _ = evt_tx.send_blocking(UiEvent::AzureUsersLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            users,
                        });
                    });
                }
                NetCommand::GitHubRunDetail {
                    folder,
                    gh_exe,
                    run_id,
                    with_log,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let detail = warp_station_core::github::run_detail(
                            &folder, &gh_exe, run_id, with_log,
                        )
                        .await;
                        // a refused call may be the budget: the free probe
                        // says when it refills, so the loop can park instead
                        // of retrying into the same hour
                        let budget = if detail.is_none() {
                            warp_station_core::github::rate_limit(&folder, &gh_exe)
                                .await
                                .unwrap_or_default()
                        } else {
                            Default::default()
                        };
                        let _ = evt_tx.send_blocking(UiEvent::GitHubRunDetailLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            run_id,
                            detail: detail.map(Box::new),
                            budget,
                        });
                    });
                }
                NetCommand::AzureRunDetail {
                    folder,
                    pat,
                    custom_base,
                    build_id,
                    with_log,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let (detail, budget) = warp_station_core::azure::run_detail(
                            &folder,
                            &pat,
                            &custom_base,
                            build_id,
                            with_log,
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzureRunDetailLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            build_id,
                            detail,
                            budget,
                        });
                    });
                }
                NetCommand::GitHubRuns { folder, gh_exe } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let runs = warp_station_core::github::runs(&folder, &gh_exe).await;
                        let budget = if runs.is_none() {
                            warp_station_core::github::rate_limit(&folder, &gh_exe)
                                .await
                                .unwrap_or_default()
                        } else {
                            Default::default()
                        };
                        let _ = evt_tx.send_blocking(UiEvent::GitHubRunsLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            runs,
                            budget,
                        });
                    });
                }
                NetCommand::AzureRuns {
                    folder,
                    pat,
                    custom_base,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let (runs, budget) =
                            warp_station_core::azure::pipeline_runs(&folder, &pat, &custom_base)
                                .await;
                        let _ = evt_tx.send_blocking(UiEvent::AzureRunsLoaded {
                            folder: folder.to_string_lossy().to_string(),
                            runs,
                            budget,
                        });
                    });
                }
                NetCommand::GitHubPullAction {
                    folder,
                    gh_exe,
                    number,
                    action,
                } => {
                    let evt_tx = evt_tx.clone();
                    tokio::spawn(async move {
                        let result = warp_station_core::github::act_on_pull(
                            &folder,
                            &gh_exe,
                            number,
                            action.clone(),
                        )
                        .await;
                        let _ = evt_tx.send_blocking(UiEvent::GitHubPullActed {
                            folder: folder.to_string_lossy().to_string(),
                            number,
                            action,
                            result,
                        });
                    });
                }
                queued => {
                    if queue_tx.send(queued).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    queue_rx
}

/// The background lane: repo scans and the activity passes run one at a time,
/// off the command loop and off the git-action lane, so a minutes-long `gh`
/// sweep never holds a read or a commit behind it (audit B1).
async fn background_loop(rx: Receiver<NetCommand>, evt_tx: Sender<UiEvent>) {
    while let Ok(cmd) = rx.recv().await {
        match cmd {
            NetCommand::Scan { settings } => {
                // The listing scan honours the configured depth, like the
                // Add-Repositories dialog does: "Max scan depth" is the one
                // setting that says how far a walk goes, and a nested
                // checkout under a scan root was invisible to every scan but
                // the dialog's. The walk is bounded and depth-limited, so the
                // deepest configured value still costs one stat per directory
                // below the roots, not a whole-tree traversal.
                let depth = settings.max_scan_depth.max(1);
                let scanned =
                    tokio::task::spawn_blocking(move || scan::scan(&settings, Some(depth)))
                        .await
                        .unwrap_or_default();
                let _ = evt_tx.send_blocking(UiEvent::ScanSettled {
                    scanned: scanned.repos,
                });
            }
            NetCommand::GitHubPass { folders, gh_exe } => {
                let gh = gh_exe.clone();
                let evt_tx = evt_tx.clone();
                warp_station_core::refresh::throttled_pass(folders, 2, move |folder| {
                    let evt_tx = evt_tx.clone();
                    let gh = gh.clone();
                    async move {
                        let snapshot = warp_station_core::github::refresh(&folder, &gh).await;
                        // one repo at a time, so the PR counts stream in as
                        // their `gh` calls land
                        let _ = evt_tx.send_blocking(UiEvent::GitHubSettled {
                            items: vec![(folder.to_string_lossy().to_string(), snapshot)],
                        });
                    }
                })
                .await;
            }
            NetCommand::AzurePass {
                folders,
                pat,
                custom_base,
            } => {
                let evt_tx = evt_tx.clone();
                warp_station_core::refresh::throttled_pass(folders, 2, move |folder| {
                    let evt_tx = evt_tx.clone();
                    let pat = pat.clone();
                    let custom_base = custom_base.clone();
                    async move {
                        let snapshot =
                            warp_station_core::azure::refresh(&folder, &pat, &custom_base).await;
                        // streamed per repo like the GitHub pass
                        let _ = evt_tx.send_blocking(UiEvent::AzureSettled {
                            items: vec![(folder.to_string_lossy().to_string(), snapshot)],
                        });
                    }
                })
                .await;
            }
            _ => {}
        }
    }
}

/// Git actions, local and remote, get their own per-repository FIFO lane:
/// a fetch or push never waits behind a `gh` sweep, and two actions on the
/// same repository still run in arrival order behind that repository's lock.
#[derive(Clone)]
struct RepoActions {
    senders: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<PathBuf, async_channel::Sender<NetCommand>>>,
    >,
    evt_tx: Sender<UiEvent>,
    workspace_reads: WorkspaceReads,
    repo_locks: RepoLocks,
}

impl RepoActions {
    fn new(
        evt_tx: Sender<UiEvent>,
        workspace_reads: WorkspaceReads,
        repo_locks: RepoLocks,
    ) -> Self {
        Self {
            senders: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            evt_tx,
            workspace_reads,
            repo_locks,
        }
    }

    fn dispatch(&self, folder: PathBuf, command: NetCommand) {
        let evt_tx = self.evt_tx.clone();
        let workspace_reads = self.workspace_reads.clone();
        let repo_locks = self.repo_locks.clone();
        let mut senders = self.senders.lock().expect("repo action senders");
        let sender = senders.entry(folder).or_insert_with(|| {
            let (tx, rx) = async_channel::unbounded();
            tokio::spawn(repo_action_loop(
                rx,
                evt_tx.clone(),
                workspace_reads.clone(),
                repo_locks.clone(),
            ));
            tx
        });
        let _ = sender.send_blocking(command);
    }
}

async fn repo_action_loop(
    rx: Receiver<NetCommand>,
    evt_tx: Sender<UiEvent>,
    workspace_reads: WorkspaceReads,
    repo_locks: RepoLocks,
) {
    while let Ok(cmd) = rx.recv().await {
        match cmd {
            NetCommand::Git { folder, action } => {
                let _repo = repo_locks.lock(&folder).lock_owned().await;
                settle_git_action(folder, action, &evt_tx, &workspace_reads).await;
            }
            NetCommand::RestoreDiscard { folder, capture } => {
                let _repo = repo_locks.lock(&folder).lock_owned().await;
                let ok = warp_station_core::git::cli::restore_discard(&folder, &capture).await;
                let _ = evt_tx.send_blocking(UiEvent::GitDone {
                    folder: folder.to_string_lossy().to_string(),
                    label: "undo discard",
                    ok,
                    error: (!ok).then(|| "could not restore the discarded changes".to_string()),
                    conflicts: Vec::new(),
                    commit_hash: None,
                    detail: None,
                });
                workspace_reads.begin(&folder);
                for event in workspace_loaded(folder.clone()).await {
                    let _ = evt_tx.send_blocking(event);
                }
            }
            _ => {}
        }
    }
}

async fn net_main(cmd_rx: Receiver<NetCommand>, evt_tx: Sender<UiEvent>) {
    let hotkey_armed: SharedHotkey = std::sync::Arc::new(std::sync::Mutex::new(None));
    #[cfg(windows)]
    let mut hotkey_thread: Option<warp_station_core::hotkey::HotkeyThread> = None;
    let workspace_reads = WorkspaceReads::default();
    let cmd_rx = spawn_read_intake(cmd_rx, evt_tx.clone(), workspace_reads.clone());

    // live wand runs: id → the run's kill signal
    let wands: std::sync::Arc<
        tokio::sync::Mutex<std::collections::HashMap<String, async_channel::Sender<()>>>,
    > = std::sync::Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new()));
    // The automatic README tag passes serialize: a scan that settles while one
    // is still running waits, then skips the READMEs the cache by then holds.
    let tag_scan_lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));

    #[cfg(target_os = "linux")]
    {
        let evt_tx = evt_tx.clone();
        let armed = hotkey_armed.clone();
        tokio::spawn(async move {
            listen_clipboard_ping(evt_tx, armed).await;
        });
    }

    // the single-instance door: a second launch forwards focus here and
    // exits, so two instances never share the settings/cache writers
    let single_instance = match crate::ipc::start(evt_tx.clone()).await {
        Ok(door) => Some(door),
        Err(err) => {
            tracing::warn!("single-instance door unavailable: {err:#}");
            None
        }
    };

    // the warp-agent door watcher: availability for the status chip and
    // status pushes for the repo rows. Passive — it never launches; runs
    // that need warp-agent launch it themselves.
    {
        let evt_tx = evt_tx.clone();
        tokio::spawn(async move {
            warp_status_loop(evt_tx).await;
        });
    }

    // Scans and activity passes run one at a time on the background lane;
    // git actions get a per-repository FIFO lane so a long fetch never waits
    // behind a gh sweep (audit B1).
    let repo_locks = RepoLocks::default();
    let repo_actions =
        RepoActions::new(evt_tx.clone(), workspace_reads.clone(), repo_locks.clone());
    let (background_tx, background_rx) = async_channel::unbounded::<NetCommand>();
    {
        let evt_tx = evt_tx.clone();
        tokio::spawn(background_loop(background_rx, evt_tx));
    }

    while let Ok(cmd) = cmd_rx.recv().await {
        let git_folder = match &cmd {
            NetCommand::Git { folder, .. } | NetCommand::RestoreDiscard { folder, .. } => {
                Some(folder.clone())
            }
            _ => None,
        };
        if let Some(folder) = git_folder {
            repo_actions.dispatch(folder, cmd);
            continue;
        }
        let routed = matches!(
            &cmd,
            NetCommand::Scan { .. } | NetCommand::GitHubPass { .. } | NetCommand::AzurePass { .. }
        );
        if routed {
            let _ = background_tx.send(cmd).await;
            continue;
        }
        match cmd {
            // routed to the background lane before this match
            NetCommand::Scan { .. }
            | NetCommand::GitHubPass { .. }
            | NetCommand::AzurePass { .. } => {}
            // dispatched to its own per-repository lane above
            NetCommand::Git { .. } | NetCommand::RestoreDiscard { .. } => {}
            // peeled by the read intake: cheap worktree listings coalesce
            // there, like the workspace reads
            NetCommand::WorktreesList { .. } => {}
            NetCommand::ProbeAll { folders } => {
                // A full status pass is filesystem-heavy: keep its blocking
                // git2 work on the blocking pool and let this loop serve the
                // commands queued behind it while the pass runs.
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let probes = probe_pass(folders).await;
                    let _ = evt_tx.send_blocking(UiEvent::StatusProbed { probes });
                });
            }
            NetCommand::DeepScan {
                root,
                depth,
                settings,
            } => {
                // the dialog's scan is a user action: run it now rather than
                // queueing it behind a background pass
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let scan_root = PathBuf::from(root.clone());
                    let found = tokio::task::spawn_blocking(move || {
                        scan::scan_folder(&settings, &scan_root, Some(depth))
                    })
                    .await
                    .unwrap_or_default();
                    let _ = evt_tx.send_blocking(UiEvent::DeepScanSettled {
                        root,
                        found: found.repos,
                    });
                });
            }
            NetCommand::Clone {
                url,
                parent_dir,
                name,
                cancel,
            } => {
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let result = warp_station_core::git::cli::clone_with_cancel(
                        &url,
                        Path::new(&parent_dir),
                        &name,
                        cancel,
                    )
                    .await;
                    let _ = evt_tx.send_blocking(UiEvent::CloneSettled {
                        url,
                        parent_dir,
                        name,
                        result,
                    });
                });
            }
            NetCommand::GetChangePatch {
                folder,
                path,
                staged,
            } => {
                let patch = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    let path = path.clone();
                    move || warp_station_core::git::read::change_file_patch(&folder, &path, staged)
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                let _ = evt_tx.send_blocking(UiEvent::ChangePatchLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    path,
                    staged,
                    patch,
                });
            }
            NetCommand::WandSummary {
                id,
                folders,
                day,
                choice,
                summaries_dir,
            } => {
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    // gather every repo's day activity (blocking reads)
                    let activities = tokio::task::spawn_blocking(move || {
                        let mut collected: Vec<(String, warp_station_core::model::GitDayActivity)> =
                            Vec::new();
                        for (name, folder) in &folders {
                            if let Some(activity) =
                                warp_station_core::git::read::day_activity(folder, day)
                                && !activity.is_empty()
                            {
                                collected.push((name.clone(), activity));
                            }
                        }
                        collected.sort_by(|a, b| a.0.cmp(&b.0));
                        collected
                    })
                    .await
                    .unwrap_or_default();

                    if activities.is_empty() {
                        let _ = evt_tx.send_blocking(UiEvent::SummaryDone {
                            wand_id: id,
                            result: Err("no repository activity that day".into()),
                        });
                        return;
                    }

                    let date_label = day.format("%A, %b %-d, %Y").to_string();
                    let prompt = warp_station_core::opencode::daily_summary_prompt(
                        &date_label,
                        &warp_station_core::opencode::format_repositories_block(&activities),
                    );

                    // the summary runs silently in the headless runtime's
                    // General workspace: the note lands here, nothing surfaces
                    // in the Warp Agent window
                    // A fresh key is minted once for this logical action: the
                    // Store's run id cannot be the idempotency key because it
                    // restarts from 1 after a Station restart while runtime
                    // idempotency records survive.
                    let action_key = next_ai_key("summary");
                    let run = match warp_station_core::warp::connect_or_start().await {
                        Ok(mut client) => {
                            let run = warp_station_core::warp::PromptRun::new(
                                warp_station_core::warp::GENERAL,
                                &prompt,
                                &choice,
                                true,
                            )
                            .with_idempotency(format!("{action_key}-{id}"));
                            let logs = evt_tx.clone();
                            let log_id = id.clone();
                            let approvals = evt_tx.clone();
                            let approval_id = id.clone();
                            let (_kill_tx, kill_rx) = async_channel::unbounded::<()>();
                            client
                                .run_prompt_with_harness_events(
                                    run,
                                    move |line| {
                                        let _ = logs.send_blocking(UiEvent::WandLog {
                                            wand_id: log_id.clone(),
                                            line,
                                        });
                                    },
                                    move |event: Value| {
                                        let kind =
                                            event.get("type").and_then(Value::as_str).unwrap_or("");
                                        if kind == "permission-asked" || kind == "question-asked" {
                                            let _ =
                                                approvals.send_blocking(UiEvent::WandApproval {
                                                    wand_id: approval_id.clone(),
                                                    harness: event
                                                        .get("harness")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                    session: event
                                                        .get("session")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                    request: event,
                                                });
                                        }
                                    },
                                    kill_rx,
                                )
                                .await
                        }
                        Err(err) => Err(err),
                    };

                    let outcome = match run {
                        Ok(summary) => {
                            let summary: String = summary.chars().take(30000).collect();
                            let path = summaries_dir.join(format!("{}.md", day.format("%Y-%m-%d")));
                            match std::fs::create_dir_all(&summaries_dir)
                                .and_then(|_| std::fs::write(&path, format!("{summary}\n")))
                            {
                                Ok(()) => Ok(path.to_string_lossy().to_string()),
                                Err(err) => Err(format!("write failed: {err}")),
                            }
                        }
                        Err(err) => Err(format!("{err:#}")),
                    };
                    let _ = evt_tx.send_blocking(UiEvent::SummaryDone {
                        wand_id: id,
                        result: outcome,
                    });
                });
            }
            NetCommand::ReplyWandForm {
                harness,
                session,
                form,
                values,
            } => {
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let result = match warp_station_core::warp::Client::connect().await {
                        Ok(mut client) => client
                            .request(
                                door::cmd::HARNESS,
                                json!({
                                    "method": "reply_form",
                                    "params": {
                                        "harness": harness,
                                        "session": session,
                                        "form": form,
                                        "values": values,
                                    }
                                }),
                            )
                            .await
                            .map(|_| ()),
                        Err(err) => Err(err),
                    };
                    if let Err(err) = result {
                        let _ = evt_tx.send_blocking(UiEvent::WandReplyFailed {
                            error: err.to_string(),
                        });
                    }
                });
            }
            NetCommand::ReplyWandPermission {
                harness,
                session,
                request,
                decision,
            } => {
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let result = match warp_station_core::warp::Client::connect().await {
                        Ok(mut client) => client
                            .request(
                                door::cmd::HARNESS,
                                json!({
                                    "method": "reply_permission",
                                    "params": {
                                        "harness": harness,
                                        "session": session,
                                        "request": request,
                                        "decision": decision,
                                    }
                                }),
                            )
                            .await
                            .map(|_| ()),
                        Err(err) => Err(err),
                    };
                    if let Err(err) = result {
                        let _ = evt_tx.send_blocking(UiEvent::WandReplyFailed {
                            error: err.to_string(),
                        });
                    }
                });
            }
            NetCommand::LoadHarnesses => {
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let harnesses = match warp_station_core::warp::Client::connect().await {
                        Ok(mut client) => client.harnesses().await.unwrap_or_default(),
                        Err(_) => Vec::new(),
                    };
                    let _ = evt_tx.send_blocking(UiEvent::HarnessesLoaded { harnesses });
                });
            }
            NetCommand::LoadModels { harness, refresh } => {
                // Passive unless the user explicitly asked for a fresh
                // catalog read: a closed door serves the cache so the settings
                // pickers keep working offline without starting a daemon.
                // Spawned because the door round-trip can take the full
                // command answer timeout, which must not stall other actions.
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let connected = if refresh {
                        warp_station_core::warp::connect_or_start().await
                    } else {
                        warp_station_core::warp::Client::connect().await
                    };
                    let (catalog, fresh) = match connected {
                        Ok(mut client) => match client.models(&harness, refresh).await {
                            Ok(catalog) => {
                                warp_station_core::opencode::store_harness_catalog(
                                    &harness, &catalog,
                                );
                                (catalog, true)
                            }
                            Err(_) => (
                                warp_station_core::opencode::cached_harness_catalog(&harness),
                                false,
                            ),
                        },
                        Err(_) => (
                            warp_station_core::opencode::cached_harness_catalog(&harness),
                            false,
                        ),
                    };
                    let _ = evt_tx.send_blocking(UiEvent::ModelsLoaded {
                        harness,
                        catalog,
                        fresh,
                    });
                });
            }
            NetCommand::HotkeyArm { plugin_id, action } => {
                let already_armed = hotkey_armed
                    .lock()
                    .expect("hotkey binding lock poisoned")
                    .is_some();
                *hotkey_armed.lock().expect("hotkey binding lock poisoned") =
                    Some((plugin_id.clone(), action.clone()));
                let result: anyhow::Result<()> = (|| {
                    if already_armed {
                        return Ok(());
                    }
                    #[cfg(target_os = "linux")]
                    {
                        warp_station_core::hotkey::register_hyprland_bind()?;
                    }
                    #[cfg(windows)]
                    {
                        let armed = hotkey_armed.clone();
                        let events = evt_tx.clone();
                        hotkey_thread =
                            Some(warp_station_core::hotkey::spawn_ctrl_shift_v(move || {
                                let binding =
                                    armed.lock().expect("hotkey binding lock poisoned").clone();
                                if let Some((plugin_id, action)) = binding {
                                    let _ = events.send_blocking(UiEvent::NativeHotkeyTriggered {
                                        plugin_id,
                                        action,
                                    });
                                }
                            })?);
                    }
                    #[cfg(not(any(target_os = "linux", windows)))]
                    {
                        anyhow::bail!("global hotkeys are not supported on this platform");
                    }
                    Ok(())
                })();
                if result.is_err() {
                    *hotkey_armed.lock().expect("hotkey binding lock poisoned") = None;
                    #[cfg(windows)]
                    if let Some(thread) = hotkey_thread.take() {
                        thread.stop();
                    }
                }
                let _ = evt_tx
                    .send(UiEvent::NativeHotkeyResult {
                        plugin_id,
                        action,
                        ok: result.is_ok(),
                        error: result.err().map(|err| format!("{err:#}")),
                    })
                    .await;
            }
            NetCommand::HotkeyDisarm { plugin_id } => {
                let owned = hotkey_armed
                    .lock()
                    .expect("hotkey binding lock poisoned")
                    .as_ref()
                    .is_some_and(|(owner, _)| owner == &plugin_id);
                if owned {
                    *hotkey_armed.lock().expect("hotkey binding lock poisoned") = None;
                    #[cfg(target_os = "linux")]
                    if let Err(err) = warp_station_core::hotkey::unregister_hyprland_bind() {
                        tracing::warn!("global Ctrl+Shift+V grip could not be released: {err:#}");
                    }
                    #[cfg(windows)]
                    if let Some(thread) = hotkey_thread.take() {
                        thread.stop();
                    }
                }
            }
            NetCommand::TemplateIo { id, op } => {
                // unknown ids are ignored: no file, no event
                if let Some(template) = warp_station_core::opencode::PROMPT_TEMPLATES
                    .iter()
                    .find(|t| t.id == id)
                {
                    match op {
                        TemplateOp::Read => {}
                        TemplateOp::Write(content) => {
                            if let Err(err) =
                                warp_station_core::opencode::write_template(&id, &content)
                            {
                                tracing::warn!("template write failed: {err}");
                            }
                        }
                        TemplateOp::Reset => {
                            if let Err(err) = warp_station_core::opencode::reset_template(&id) {
                                tracing::warn!("template reset failed: {err}");
                            }
                        }
                    }
                    // every op answers with the settled on-disk state so the
                    // rows' badges and the open editor refresh together
                    let content = warp_station_core::opencode::read_template(&id)
                        .unwrap_or_else(|| template.default.to_string());
                    let customized = warp_station_core::opencode::is_customized(&id);
                    let _ = evt_tx.send_blocking(UiEvent::TemplateLoaded {
                        id,
                        content,
                        customized,
                    });
                }
            }
            NetCommand::CodeSearch {
                generation,
                term,
                folders,
                rg_exe,
            } => {
                // spawned, not awaited: an 8s ripgrep sweep must not stall the
                // net loop behind it
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let hits = warp_station_core::code_search::run_code_search(
                        &rg_exe,
                        &folders,
                        &term,
                        warp_station_core::code_search::CODE_SEARCH_CAP,
                    )
                    .await;
                    let _ = evt_tx.send_blocking(UiEvent::CodeSearchSettled { generation, hits });
                });
            }
            NetCommand::Wand {
                id,
                kind,
                folder,
                pull_range,
                choice,
            } => {
                let evt_tx = evt_tx.clone();
                let wands = wands.clone();
                tokio::spawn(async move {
                    let (kill_tx, kill_rx) = async_channel::unbounded::<()>();
                    wands.lock().await.insert(id.clone(), kill_tx);

                    // build the prompt for the kind (blocking reads)
                    let prompt = tokio::task::spawn_blocking({
                        let folder = folder.clone();
                        let pull_range = pull_range.clone();
                        move || build_wand_prompt(kind, &folder, pull_range.as_ref())
                    })
                    .await
                    .unwrap_or_default();

                    // the turn runs silently in the headless runtime's
                    // General workspace, like the daily summary: the prompt
                    // carries the diff or the tree, so the run needs no repo
                    // folder, and nothing surfaces in the Warp Agent window.
                    let action_key = next_ai_key("wand");
                    let result = match warp_station_core::warp::connect_or_start().await {
                        Ok(mut client) => {
                            let run = warp_station_core::warp::PromptRun::new(
                                warp_station_core::warp::GENERAL,
                                &prompt,
                                &choice,
                                true,
                            )
                            .with_idempotency(format!("{action_key}-{id}"));
                            let logs = evt_tx.clone();
                            let log_id = id.clone();
                            let approvals = evt_tx.clone();
                            let approval_id = id.clone();
                            client
                                .run_prompt_with_harness_events(
                                    run,
                                    move |line| {
                                        let _ = logs.send_blocking(UiEvent::WandLog {
                                            wand_id: log_id.clone(),
                                            line,
                                        });
                                    },
                                    move |event: Value| {
                                        let kind =
                                            event.get("type").and_then(Value::as_str).unwrap_or("");
                                        if kind == "permission-asked" || kind == "question-asked" {
                                            let _ =
                                                approvals.send_blocking(UiEvent::WandApproval {
                                                    wand_id: approval_id.clone(),
                                                    harness: event
                                                        .get("harness")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                    session: event
                                                        .get("session")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                    request: event,
                                                });
                                        }
                                    },
                                    kill_rx,
                                )
                                .await
                        }
                        Err(err) => Err(err),
                    };

                    wands.lock().await.remove(&id);
                    let _ = evt_tx.send_blocking(UiEvent::WandDone {
                        wand_id: id,
                        kind,
                        result: result.map_err(|err| format!("{err:#}")),
                    });
                });
            }
            NetCommand::CancelWand { id } => {
                // the wand task answers its own WandDone after the run stops,
                // so the store's busy flag still clears through one path
                if let Some(kill) = wands.lock().await.get(&id) {
                    let _ = kill.send(()).await;
                }
            }
            NetCommand::TagRepos {
                folders,
                mode,
                existing_tags,
                choice,
            } => {
                let evt_tx = evt_tx.clone();
                let scan_lock = tag_scan_lock.clone();
                tokio::spawn(async move {
                    let manual = matches!(mode, TagMode::Manual);
                    let force = !matches!(mode, TagMode::Auto);
                    // a manual Status-card run never waits behind a scan's
                    // batch; two automatic batches run one after the other
                    let _pass = if manual {
                        None
                    } else {
                        Some(scan_lock.lock().await)
                    };
                    let cache_path = warp_station_core::paths::AppPaths::ai_tag_cache_file();
                    let mut cache = tokio::task::spawn_blocking({
                        let cache_path = cache_path.clone();
                        move || warp_station_core::tags::load_ai_tag_cache(&cache_path)
                    })
                    .await
                    .unwrap_or_default();
                    let existing_tags_text =
                        warp_station_core::tags::format_tag_vocabulary(&existing_tags);
                    let mut client: Option<warp_station_core::warp::Client> = None;
                    let mut unreachable: Option<String> = None;
                    for folder in folders {
                        let folder_text = folder.to_string_lossy().to_string();
                        let name = folder
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let readme = tokio::task::spawn_blocking({
                            let folder = folder.clone();
                            move || warp_station_core::tags::read_readme(&folder)
                        })
                        .await
                        .ok()
                        .flatten();
                        // no README, nothing for the prompt to read: silently
                        // skipped by the new-repository pass, but a manual
                        // request must still answer or its busy label never
                        // clears
                        let Some(readme) = readme else {
                            if manual {
                                let _ = evt_tx.send_blocking(UiEvent::RepoTagsDone {
                                    folder: folder_text,
                                    tags: Vec::new(),
                                    error: Some("this repository has no README to read".into()),
                                    mode,
                                });
                            }
                            continue;
                        };
                        if !force
                            && cache
                                .repos
                                .get(&folder_text)
                                .is_some_and(|entry| entry.readme_hash == readme.hash)
                        {
                            continue;
                        }
                        let prompt = warp_station_core::opencode::repo_tags_prompt(
                            &name,
                            &folder_text,
                            &readme.text,
                            &existing_tags_text,
                        );
                        if client.is_none() && unreachable.is_none() {
                            match warp_station_core::warp::connect_or_start().await {
                                Ok(connected) => client = Some(connected),
                                Err(err) => unreachable = Some(format!("{err:#}")),
                            }
                        }
                        let result = match (client.as_mut(), unreachable.as_deref()) {
                            (Some(client), _) => {
                                run_tag_prompt(client, &prompt, &choice, next_ai_key("tags")).await
                            }
                            (None, Some(err)) => Err(err.to_string()),
                            (None, None) => Err("Warp Agent is unavailable".to_string()),
                        };
                        match result {
                            Ok(answer) => {
                                let tags = warp_station_core::tags::parse_ai_tags(&answer);
                                cache.repos.insert(
                                    folder_text.clone(),
                                    warp_station_core::tags::AiTagCacheEntry {
                                        readme_hash: readme.hash.clone(),
                                    },
                                );
                                let cache_path = cache_path.clone();
                                let cache_for_save = cache.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    warp_station_core::tags::save_ai_tag_cache(
                                        &cache_path,
                                        &cache_for_save,
                                    )
                                })
                                .await;
                                let _ = evt_tx.send_blocking(UiEvent::RepoTagsDone {
                                    folder: folder_text,
                                    tags,
                                    error: None,
                                    mode,
                                });
                            }
                            Err(err) => {
                                tracing::warn!("AI tags failed for {folder_text}: {err}");
                                let _ = evt_tx.send_blocking(UiEvent::RepoTagsDone {
                                    folder: folder_text,
                                    tags: Vec::new(),
                                    error: Some(err),
                                    mode,
                                });
                            }
                        }
                    }
                });
            }
            NetCommand::TagReposBatch {
                run,
                repos,
                existing_tags,
                choice,
            } => {
                let evt_tx = evt_tx.clone();
                let scan_lock = tag_scan_lock.clone();
                tokio::spawn(async move {
                    // a bulk proposal is an automatic batch: it serializes
                    // with the new-repo passes, never with the Status card
                    let _pass = scan_lock.lock().await;
                    let expected_ids: Vec<String> =
                        repos.iter().map(|repo| repo.id.clone()).collect();
                    // the store hands the folders over; finding each root
                    // README path is directory I/O, off the UI and async lanes
                    let repos = match tokio::task::spawn_blocking(move || {
                        repos
                            .into_iter()
                            .map(|mut repo| {
                                repo.readme_path = warp_station_core::tags::readme_path(
                                    std::path::Path::new(&repo.folder),
                                )
                                .map(|path| path.to_string_lossy().to_string());
                                repo
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
                    {
                        Ok(repos) => repos,
                        Err(err) => {
                            let _ = evt_tx.send_blocking(UiEvent::TagBatchDone {
                                run,
                                result: Err(format!("the batch path lookup failed: {err}")),
                            });
                            return;
                        }
                    };
                    let lines = warp_station_core::tags::batch_repo_lines(&repos);
                    let existing_tags_text =
                        warp_station_core::tags::format_tag_vocabulary(&existing_tags);
                    let prompt = warp_station_core::opencode::repo_tags_batch_prompt(
                        &lines,
                        &existing_tags_text,
                    );
                    let mut client = match warp_station_core::warp::connect_or_start().await {
                        Ok(connected) => connected,
                        Err(err) => {
                            let _ = evt_tx.send_blocking(UiEvent::TagBatchDone {
                                run,
                                result: Err(format!("{err:#}")),
                            });
                            return;
                        }
                    };
                    // one attempt plus one retry: a partial or unreadable
                    // answer gets a second chance, then the rows it did carry
                    // still reach the table
                    let action_key = next_ai_key("tags-batch");
                    let mut answer = None;
                    let mut partial: Option<warp_station_core::tags::BatchTagAnswer> = None;
                    let mut last_error = "the batch answer could not be parsed".to_string();
                    for attempt in 0..2 {
                        let attempt_prompt = if attempt == 0 {
                            prompt.clone()
                        } else {
                            let missing: Vec<String> = expected_ids
                                .iter()
                                .filter(|id| {
                                    !partial.as_ref().is_some_and(|answer| {
                                        answer.repos.iter().any(|entry| &entry.id == *id)
                                    })
                                })
                                .cloned()
                                .collect();
                            let missing_note = if missing.is_empty() {
                                String::new()
                            } else {
                                format!("\nThe missing repository ids are: {}.", missing.join(", "))
                            };
                            format!(
                                "{prompt}\n\nYour previous reply could not be used. Reply again with ONLY the required JSON object and include every repository id from the list above.{missing_note}"
                            )
                        };
                        let key = format!("{action_key}-{attempt}");
                        match run_tag_prompt(&mut client, &attempt_prompt, &choice, key).await {
                            Ok(text) => match warp_station_core::tags::parse_batch_tags(&text) {
                                Some(parsed) => {
                                    let complete = expected_ids
                                        .iter()
                                        .all(|id| parsed.repos.iter().any(|entry| &entry.id == id));
                                    if complete || attempt == 1 {
                                        answer = Some(parsed);
                                        break;
                                    }
                                    last_error =
                                        "the batch answer missed some repositories".to_string();
                                    partial = Some(parsed);
                                    tracing::warn!(
                                        "AI batch tags missed repositories on attempt {}",
                                        attempt + 1
                                    );
                                }
                                None => {
                                    last_error = "the batch answer could not be parsed".to_string();
                                    tracing::warn!(
                                        "AI batch tags: unparseable answer (attempt {})",
                                        attempt + 1
                                    );
                                }
                            },
                            Err(err) => {
                                last_error = err;
                                tracing::warn!(
                                    "AI batch tags failed (attempt {}): {last_error}",
                                    attempt + 1
                                );
                            }
                        }
                    }
                    let result = match answer {
                        Some(answer) => Ok(answer),
                        None => match partial {
                            Some(answer) => Ok(answer),
                            None => Err(last_error),
                        },
                    };
                    let _ = evt_tx.send_blocking(UiEvent::TagBatchDone { run, result });
                });
            }
            NetCommand::Worktrees { folder } => {
                let evt_tx = evt_tx.clone();
                // the kit shells out to git and the probe reads in-process:
                // both are blocking work, never this lane's business
                tokio::task::spawn_blocking(move || {
                    let result = warp_station_core::worktree::rows(&folder);
                    let _ = evt_tx.send_blocking(UiEvent::WorktreesLoaded {
                        folder: folder.to_string_lossy().to_string(),
                        result,
                    });
                });
            }
            NetCommand::WorktreeRemove {
                folder,
                path,
                force,
            } => {
                let evt_tx = evt_tx.clone();
                let repo_locks = repo_locks.clone();
                tokio::spawn(async move {
                    let _repo = repo_locks.lock(&folder).lock_owned().await;
                    let task_folder = folder.clone();
                    let task_path = path.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        warp_station_core::worktree::remove(
                            &task_folder,
                            std::path::Path::new(&task_path),
                            force,
                        )
                    })
                    .await
                    .unwrap_or_else(|err| Err(format!("worktree removal task failed: {err}")));
                    let _ = evt_tx.send_blocking(UiEvent::WorktreeRemoved {
                        folder: folder.to_string_lossy().to_string(),
                        path,
                        force,
                        result,
                    });
                });
            }
            NetCommand::WorktreePrune { folder } => {
                let evt_tx = evt_tx.clone();
                let repo_locks = repo_locks.clone();
                tokio::spawn(async move {
                    let _repo = repo_locks.lock(&folder).lock_owned().await;
                    let task_folder = folder.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        warp_station_core::worktree::prune(&task_folder)
                    })
                    .await
                    .unwrap_or_else(|err| Err(format!("worktree prune task failed: {err}")));
                    let _ = evt_tx.send_blocking(UiEvent::WorktreesPruned {
                        folder: folder.to_string_lossy().to_string(),
                        result,
                    });
                });
            }
            NetCommand::WorktreeNewChat { folder, warp_exe } => {
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let result = warp_station_core::warp::new_chat_window(
                        std::path::Path::new(&warp_exe),
                        &folder,
                    )
                    .await
                    .map_err(|err| format!("{err:#}"));
                    let _ = evt_tx
                        .send(UiEvent::WarpChatStarted {
                            folder,
                            error: result.err(),
                        })
                        .await;
                });
            }
            NetCommand::OpenFolder { path } => {
                let evt_tx = evt_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let error = warp_station_core::terminal::open_folder(&path).err();
                    let _ = evt_tx.send_blocking(UiEvent::FolderOpened { path, error });
                });
            }
            NetCommand::WarpOpen { folder, warp_exe } => {
                let evt_tx = evt_tx.clone();
                tokio::spawn(async move {
                    let result = warp_station_core::warp::open_workspace_window(
                        std::path::Path::new(&warp_exe),
                        &folder,
                    )
                    .await
                    .map_err(|err| format!("{err:#}"));
                    let _ = evt_tx.send_blocking(UiEvent::WarpOpened {
                        folder: folder.to_string_lossy().to_string(),
                        error: result.err(),
                    });
                });
            }
            NetCommand::WarpAgentWindow { warp_exe } => {
                let evt_tx = evt_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let result = warp_station_core::warp::launch_gui_window(
                        std::path::Path::new(&warp_exe),
                        None,
                    );
                    let _ = evt_tx.send_blocking(UiEvent::WarpOpened {
                        folder: "general".into(),
                        error: result.err().map(|err| format!("{err:#}")),
                    });
                });
            }
            // the intake answers these before they reach this queue
            NetCommand::GitHubDetails { .. }
            | NetCommand::GitHubClosed { .. }
            | NetCommand::AzureClosed { .. }
            | NetCommand::GitHubPull { .. }
            | NetCommand::GitHubMerge { .. }
            | NetCommand::GitHubIssue { .. }
            | NetCommand::GitHubPullDiff { .. }
            | NetCommand::GitHubPullCommitFiles { .. }
            | NetCommand::GitHubPullAction { .. }
            | NetCommand::CompareBranches { .. }
            | NetCommand::GitHubPullCreate { .. }
            | NetCommand::AzurePullCreate { .. }
            | NetCommand::AzureRunDetail { .. }
            | NetCommand::GitHubRunDetail { .. }
            | NetCommand::GitHubRuns { .. }
            | NetCommand::AzureRuns { .. }
            | NetCommand::AzurePullDetail { .. }
            | NetCommand::AzurePullFiles { .. }
            | NetCommand::AzurePullCommits { .. }
            | NetCommand::AzurePullFileDiff { .. }
            | NetCommand::AzurePullAction { .. }
            | NetCommand::AzureUsers { .. }
            | NetCommand::GithubAssignees { .. }
            | NetCommand::LoadChanges { .. } => {}
            NetCommand::LoadMerge { folder, max_bytes } => {
                let path = folder.clone();
                let session = tokio::task::spawn_blocking(move || {
                    warp_station_core::git::merge::session_with_cap(&path, max_bytes)
                })
                .await
                .ok()
                .flatten();
                let _ = evt_tx.send_blocking(UiEvent::MergeLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    session,
                });
            }
            NetCommand::MergeAction {
                folder,
                path,
                action,
            } => {
                // A merge resolution is a git writer like any other: take the
                // repository's lock and run it off the command loop, so it
                // never races a background pull/checkout on the index.
                let evt_tx = evt_tx.clone();
                let repo_locks = repo_locks.clone();
                tokio::spawn(async move {
                    let _repo = repo_locks.lock(&folder).lock_owned().await;
                    // the whole-operation verbs end what they act on, so the
                    // name for the toast is read before the call, not after
                    let operation = match action {
                        MergeActionKind::Continue | MergeActionKind::Abort => {
                            warp_station_core::git::merge::operation(&folder)
                        }
                        MergeActionKind::Stage
                        | MergeActionKind::TakeOurs
                        | MergeActionKind::TakeTheirs => None,
                    };
                    let outcome = match action {
                        MergeActionKind::Stage => {
                            warp_station_core::git::cli::stage(&folder, &path).await
                        }
                        MergeActionKind::TakeOurs => {
                            warp_station_core::git::cli::take_side(&folder, &path, MergeSide::Ours)
                                .await
                        }
                        MergeActionKind::TakeTheirs => {
                            warp_station_core::git::cli::take_side(
                                &folder,
                                &path,
                                MergeSide::Theirs,
                            )
                            .await
                        }
                        // the two whole-operation verbs read the operation off
                        // the repository itself: by the time they run the page
                        // may be drawing a session another process already moved
                        MergeActionKind::Continue | MergeActionKind::Abort => {
                            operation_verb(&folder, action).await
                        }
                    };
                    let _ = evt_tx.send_blocking(UiEvent::MergeActionDone {
                        folder: folder.to_string_lossy().to_string(),
                        path,
                        error: outcome.error,
                        action,
                        operation,
                    });
                });
            }
            NetCommand::LoadHistory { folder } => {
                let (commits, unpushed) = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    move || {
                        (
                            warp_station_core::git::read::history_commits(&folder, 200)
                                .unwrap_or_default(),
                            warp_station_core::git::read::unpushed_hashes(&folder),
                        )
                    }
                })
                .await
                .unwrap_or((Vec::new(), None));
                let _ = evt_tx.send_blocking(UiEvent::HistoryLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    commits,
                    unpushed,
                });
            }
            NetCommand::GetCommitDetails { folder, hash } => {
                let details = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    let hash = hash.clone();
                    move || warp_station_core::git::read::commit_details(&folder, &hash)
                })
                .await
                .ok()
                .flatten();
                let _ = evt_tx.send_blocking(UiEvent::CommitDetailsLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    details,
                });
            }
            NetCommand::TipMessage {
                folder,
                base,
                head,
                seq,
            } => {
                let message = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    move || warp_station_core::git::read::pull_prefill(&folder, &base, &head)
                })
                .await
                .ok()
                .flatten();
                let (subject, body) = message.unwrap_or_default();
                let _ = evt_tx.send_blocking(UiEvent::TipMessageLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    seq,
                    subject,
                    body,
                });
            }
            NetCommand::GetCommitFilePatch { folder, hash, path } => {
                let patch = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    let hash = hash.clone();
                    let path = path.clone();
                    move || warp_station_core::git::read::commit_file_patch(&folder, &hash, &path)
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                let _ = evt_tx.send_blocking(UiEvent::CommitFilePatchLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    hash,
                    path,
                    patch,
                });
            }
            NetCommand::GetStashDetails { folder, hash } => {
                let details = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    let hash = hash.clone();
                    move || warp_station_core::git::read::stash_details(&folder, &hash)
                })
                .await
                .ok()
                .flatten();
                let _ = evt_tx.send_blocking(UiEvent::StashDetailsLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    hash,
                    details,
                });
            }
            NetCommand::GetStashSummaries { folder, hashes } => {
                let summaries = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    let hashes = hashes.clone();
                    move || warp_station_core::git::read::stash_summaries(&folder, &hashes)
                })
                .await
                .unwrap_or_default();
                let _ = evt_tx.send_blocking(UiEvent::StashSummariesLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    summaries,
                });
            }
            NetCommand::GetStashFilePatch { folder, hash, path } => {
                let patch = tokio::task::spawn_blocking({
                    let folder = folder.clone();
                    let hash = hash.clone();
                    let path = path.clone();
                    move || warp_station_core::git::read::stash_file_patch(&folder, &hash, &path)
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                let _ = evt_tx.send_blocking(UiEvent::StashFilePatchLoaded {
                    folder: folder.to_string_lossy().to_string(),
                    hash,
                    path,
                    patch,
                });
            }
        }
    }
    if let Some(door) = &single_instance {
        crate::ipc::unpublish(door);
    }
}

/// One README tag prompt on the shared warp-agent door connection. The run
/// stays out of warp-agent's own UI, like every other background generation.
async fn run_tag_prompt(
    client: &mut warp_station_core::warp::Client,
    prompt: &str,
    choice: &ModelChoice,
    idempotency: String,
) -> Result<String, String> {
    let (_kill_tx, kill_rx) = async_channel::unbounded::<()>();
    let run = warp_station_core::warp::PromptRun::new(
        warp_station_core::warp::GENERAL,
        prompt,
        choice,
        true,
    )
    .with_idempotency(idempotency);
    client
        .run_prompt(run, |_| {}, kill_rx)
        .await
        .map_err(|err| format!("{err:#}"))
}

/// A globally unique idempotency key for one background action. Runtime
/// idempotency survives Station restarts and Store event ids restart at 1,
/// so neither the event id nor a process-local counter may be the whole key:
/// the wall-clock nanos plus the process id and a process-local sequence stay
/// unique across restarts and concurrent actions.
fn next_ai_key(kind: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("warp-station-{kind}-{}-{nanos}-{seq}", std::process::id())
}

/// Builds a wand prompt for the kind from local git state.
fn build_wand_prompt(
    kind: WandKind,
    folder: &Path,
    pull_range: Option<&(String, String)>,
) -> String {
    match kind {
        WandKind::Commit => {
            let (patch, files, subjects) =
                warp_station_core::git::read::commit_prompt_context(folder).unwrap_or_default();
            let file_list = files.join(", ");
            let subjects: Vec<String> = subjects.into_iter().take(5).collect();
            let context = if subjects.is_empty() {
                String::new()
            } else {
                format!("Recent commit subjects for tone:\n{}", subjects.join("\n"))
            };
            warp_station_core::opencode::commit_message_prompt(&file_list, &patch, &context)
        }
        WandKind::Readme => {
            let name = folder
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let tree = warp_station_core::opencode::file_tree(folder, 200);
            warp_station_core::opencode::readme_prompt(&name, &tree, "")
        }
        WandKind::PullDescription => {
            let (base, head) = pull_range.cloned().unwrap_or_default();
            let preview = warp_station_core::git::read::compare(folder, &base, &head);
            let (file_list, commits, diff) = match preview {
                Some(preview) => {
                    let file_list = preview
                        .files
                        .iter()
                        .map(|file| file.path.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let commits = preview
                        .commits
                        .iter()
                        .map(|commit| commit.subject.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    // one prompt-sized window of the branch diff: every file's
                    // patch is already capped at 64 KB, so stop before the
                    // whole compare becomes the prompt
                    const PROMPT_DIFF_CAP: usize = 16 * 1024;
                    let mut diff = String::new();
                    for file in &preview.files {
                        if diff.len() >= PROMPT_DIFF_CAP {
                            break;
                        }
                        let patch = preview.patch_for(&file.path).unwrap_or("");
                        let room = PROMPT_DIFF_CAP - diff.len();
                        let mut end = room.min(patch.len());
                        while end > 0 && !patch.is_char_boundary(end) {
                            end -= 1;
                        }
                        diff.push_str(&patch[..end]);
                        if end < patch.len() {
                            break;
                        }
                        diff.push('\n');
                    }
                    (file_list, commits, diff)
                }
                None => (String::new(), String::new(), String::new()),
            };
            warp_station_core::opencode::pull_request_prompt(
                &base, &head, &commits, &file_list, &diff, "",
            )
        }
    }
}

/// Watches the warp-agent door: availability changes and status pushes for
/// the repo-row indicators. Passive — a missing warp-agent only reports
/// "away"; the runs launch it themselves when they need it.
const WARP_SETTINGS_RECHECK: std::time::Duration = std::time::Duration::from_secs(60);
const WARP_RECONNECT_MAX: std::time::Duration = std::time::Duration::from_secs(30);

/// The warp-agent switch, cached across the status loop's five-second wakeups.
/// The file's metadata is checked cheaply; a full re-read happens on a
/// metadata change or at most once a minute.
struct WarpSettingsCache {
    path: std::path::PathBuf,
    enabled: bool,
    fingerprint: Option<(std::time::SystemTime, u64)>,
    checked_at: std::time::Instant,
}

impl WarpSettingsCache {
    fn new(path: std::path::PathBuf) -> Self {
        let mut cache = Self {
            path,
            enabled: false,
            fingerprint: None,
            checked_at: std::time::Instant::now(),
        };
        cache.reload();
        cache
    }

    fn fingerprint(&self) -> Option<(std::time::SystemTime, u64)> {
        let metadata = std::fs::metadata(&self.path).ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    }

    fn reload(&mut self) {
        let service = warp_station_core::settings::SettingsService::at_readonly(self.path.clone());
        self.enabled = service.with(|settings| settings.warp_agent.enable_warp_agent);
        self.fingerprint = self.fingerprint();
        self.checked_at = std::time::Instant::now();
    }

    fn enabled(&mut self) -> bool {
        let fingerprint = self.fingerprint();
        if fingerprint != self.fingerprint || self.checked_at.elapsed() >= WARP_SETTINGS_RECHECK {
            self.reload();
        }
        self.enabled
    }
}

fn warp_reconnect_delay(current: std::time::Duration) -> std::time::Duration {
    (current * 2).min(WARP_RECONNECT_MAX)
}

async fn warp_status_loop(evt_tx: Sender<UiEvent>) {
    let mut announced = false;
    let mut settings = WarpSettingsCache::new(warp_station_core::paths::AppPaths::settings_file());
    let mut reconnect = std::time::Duration::from_secs(1);
    loop {
        if !settings.enabled() {
            announce_warp(&evt_tx, &mut announced, false);
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            continue;
        }
        let connected = warp_status_cycle(
            warp_station_core::warp::Client::connect,
            &evt_tx,
            &mut announced,
        )
        .await;
        if connected {
            reconnect = std::time::Duration::from_secs(1);
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        } else {
            tokio::time::sleep(reconnect).await;
            reconnect = warp_reconnect_delay(reconnect);
        }
    }
}

/// Sends one availability change when it differs from what was already
/// announced, so the chip hears only the real transitions.
fn announce_warp(evt_tx: &Sender<UiEvent>, announced: &mut bool, connected: bool) {
    if *announced != connected {
        *announced = connected;
        let _ = evt_tx.send_blocking(UiEvent::WarpAvailability { connected });
    }
}

/// One watcher cycle: connect, announce green, ride the push stream until the
/// door drops, announce gray. `connect` is a seam so tests can point the cycle
/// at endpoint files in a temp dir.
async fn warp_status_cycle<F, Fut>(
    connect: F,
    evt_tx: &Sender<UiEvent>,
    announced: &mut bool,
) -> bool
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<warp_station_core::warp::Client>>,
{
    let Ok(mut client) = connect().await else {
        announce_warp(evt_tx, announced, false);
        return false;
    };
    announce_warp(evt_tx, announced, true);
    if let Ok(workspaces) = client.status().await {
        let _ = evt_tx.send_blocking(UiEvent::WarpStatus {
            workspaces: parse_warp_status(&workspaces),
        });
    }
    // ride the push stream until the door drops
    while let Ok(frame) = client.next_frame().await {
        if frame.get("event").and_then(serde_json::Value::as_str) == Some("status")
            && let Some(workspaces) = frame.pointer("/data/workspaces")
        {
            let _ = evt_tx.send_blocking(UiEvent::WarpStatus {
                workspaces: parse_warp_status(workspaces),
            });
        }
    }
    announce_warp(evt_tx, announced, false);
    true
}

/// The two Merge page verbs that act on the whole stopped operation rather
/// than one path. The operation is read from the repository, not from the page's
/// session, because a rebase can stop again on its next commit: the answer is
/// the new session either way, and the page reloads from the index.
async fn operation_verb(
    folder: &Path,
    action: MergeActionKind,
) -> warp_station_core::git::cli::GitOutcome {
    let Some(operation) = warp_station_core::git::merge::operation(folder) else {
        return warp_station_core::git::cli::GitOutcome::failed("no operation is stopped");
    };
    match action {
        MergeActionKind::Continue => {
            warp_station_core::git::cli::continue_operation(folder, operation).await
        }
        MergeActionKind::Abort => {
            warp_station_core::git::cli::abort_operation(folder, operation).await
        }
        // the per-path verbs never reach here: their caller matches them first
        MergeActionKind::Stage | MergeActionKind::TakeOurs | MergeActionKind::TakeTheirs => {
            warp_station_core::git::cli::GitOutcome::failed("not a whole-operation verb")
        }
    }
}

/// Runs one git mutation and streams its settle events: the toast, the fresh
/// workspace read and the repo's status probe, in that order. The caller holds
/// the repo's lock for the whole call, so no read or probe sees the repo
/// mid-mutation and a local mutation stays ordered behind a network action of
/// the same repository.
async fn settle_git_action(
    folder: PathBuf,
    action: GitAction,
    evt_tx: &Sender<UiEvent>,
    workspace_reads: &WorkspaceReads,
) {
    // a discard takes its pre-state before git touches the checkout, so the
    // success toast can offer Undo; a capture that could not be read in full
    // still lets the discard run, just without the Undo
    let captured_paths = match &action {
        GitAction::DiscardFile { path, .. } => Some(vec![path.clone()]),
        GitAction::DiscardUnstaged(paths) | GitAction::DiscardStaged(paths) => Some(paths.clone()),
        _ => None,
    };
    let capture = match &captured_paths {
        Some(paths) => warp_station_core::git::cli::capture_discard(&folder, paths).await,
        None => None,
    };
    let run = run_git_action(&folder, &action).await;
    if run.ok
        && let Some(capture) = capture
    {
        let _ = evt_tx.send_blocking(UiEvent::DiscardCaptured {
            folder: folder.to_string_lossy().to_string(),
            capture,
        });
    }
    // a remote pick lands on its local tracking branch; name that in the toast
    // instead of the remote-tracking ref the user clicked
    let detail = match &action {
        GitAction::Checkout(target) => {
            warp_station_core::git::read::remote_tracking_local(&folder, target)
                .map(|(local, _)| local)
                .or_else(|| action.detail())
        }
        _ => action.detail(),
    };
    let _ = evt_tx.send_blocking(UiEvent::GitDone {
        folder: folder.to_string_lossy().to_string(),
        label: action.label(),
        ok: run.ok,
        error: if run.ok { None } else { run.error },
        conflicts: run.conflicts,
        commit_hash: run.commit_hash,
        detail,
    });
    // every mutation re-checks the repo it touched: the fresh status and the
    // rebuilt changes snapshot land together, and any read still in flight
    // predates them
    workspace_reads.begin(&folder);
    for event in workspace_loaded(folder.clone()).await {
        let _ = evt_tx.send_blocking(event);
    }
}

async fn run_git_action(folder: &Path, action: &GitAction) -> GitRun {
    let (ok, error, conflicts, commit_hash) = plain_git_action(folder, action).await;
    GitRun::plain(ok, error, conflicts, commit_hash)
}

/// Every mutation behind the generic toast.
async fn plain_git_action(
    folder: &Path,
    action: &GitAction,
) -> (bool, Option<String>, Vec<String>, Option<String>) {
    use warp_station_core::git::cli;
    match action {
        GitAction::StageAll => cli::stage_all(folder).await.into_outcome(),
        GitAction::UnstageAll => cli::unstage_all(folder).await.into_outcome(),
        GitAction::Stage(path) => cli::stage(folder, path).await.into_outcome(),
        GitAction::Unstage(path) => cli::unstage(folder, path).await.into_outcome(),
        GitAction::StagePaths(paths) => cli::stage_paths(folder, paths).await.into_outcome(),
        GitAction::UnstagePaths(paths) => cli::unstage_paths(folder, paths).await.into_outcome(),
        GitAction::DiscardStaged(paths) => (
            cli::discard_paths(folder, paths, true).await,
            None,
            Vec::new(),
            None,
        ),
        GitAction::DiscardUnstaged(paths) => (
            cli::discard_paths(folder, paths, false).await,
            None,
            Vec::new(),
            None,
        ),
        GitAction::DiscardFile { path, is_staged } => (
            cli::discard_file(folder, path, *is_staged).await,
            None,
            Vec::new(),
            None,
        ),
        GitAction::Commit(message) => match cli::commit(folder, message).await {
            Some(hash) => (true, None, Vec::new(), Some(hash)),
            None => (
                false,
                Some("nothing staged, or git rejected it".into()),
                Vec::new(),
                None,
            ),
        },
        GitAction::Amend(message) => match cli::amend_commit(folder, message).await {
            Some(hash) => (true, None, Vec::new(), Some(hash)),
            None => (
                false,
                Some("nothing to amend, or git rejected it".into()),
                Vec::new(),
                None,
            ),
        },
        GitAction::CommitAndPush(message) => {
            // the commit decides whether the push runs: pushing a tree that
            // never got committed would move the previous tip instead
            match cli::commit(folder, message).await {
                Some(hash) => {
                    let pushed = cli::push(folder).await;
                    (pushed.ok, pushed.error, pushed.conflicts, Some(hash))
                }
                None => (
                    false,
                    Some("nothing staged, or git rejected it".into()),
                    Vec::new(),
                    None,
                ),
            }
        }
        GitAction::UndoCommit => cli::undo_last_commit(folder).await.into_outcome(),
        GitAction::StashPush {
            message,
            include_untracked,
            staged_only,
        } => {
            let scope = if *staged_only {
                cli::StashScope::StagedOnly
            } else {
                cli::StashScope::All
            };
            cli::stash_push_scoped(folder, message, scope, *include_untracked)
                .await
                .into_outcome()
        }
        GitAction::StashPop { hash, .. } => cli::stash_pop(folder, hash).await.into_outcome(),
        GitAction::StashApply { hash, .. } => cli::stash_apply(folder, hash).await.into_outcome(),
        GitAction::StashDrop { hash, .. } => cli::stash_drop(folder, hash).await.into_outcome(),
        GitAction::Checkout(branch) => cli::checkout(folder, branch).await.into_outcome(),
        GitAction::CreateBranch {
            name,
            start,
            checkout,
        } => {
            let result = cli::create_branch(folder, name, start.as_deref(), *checkout).await;
            (result.success, result.error, Vec::new(), None)
        }
        GitAction::DeleteBranch(name) => {
            let result = cli::delete_branch(folder, name).await;
            (result.success, result.error, Vec::new(), None)
        }
        GitAction::Merge(branch) => cli::merge_branch(folder, branch).await.into_outcome(),
        GitAction::Fetch => cli::fetch(folder).await.into_outcome(),
        GitAction::Pull => cli::pull(folder).await.into_outcome(),
        GitAction::Push => cli::push(folder).await.into_outcome(),
        GitAction::Publish { branch } => {
            let result = cli::publish_branch(folder, branch).await;
            (result.success, result.error, Vec::new(), None)
        }
        GitAction::Sync => {
            // pull then push; a failed pull skips the push, first error wins
            let pulled = cli::pull(folder).await;
            if !pulled.ok {
                (false, pulled.error, pulled.conflicts, None)
            } else {
                let pushed = cli::push(folder).await;
                (pushed.ok, pushed.error, pushed.conflicts, None)
            }
        }
        GitAction::Revert(hash) => cli::revert_commit(folder, hash).await.into_outcome(),
    }
}

trait OutcomeExt {
    fn into_outcome(self) -> (bool, Option<String>, Vec<String>, Option<String>);
}
impl OutcomeExt for warp_station_core::git::cli::GitOutcome {
    fn into_outcome(self) -> (bool, Option<String>, Vec<String>, Option<String>) {
        (
            self.ok,
            self.error
                .or_else(|| (!self.ok).then(|| "git rejected it".into())),
            self.conflicts,
            None,
        )
    }
}

fn probe_one_with_seed(
    folder: &Path,
    fetch_seed: Option<chrono::DateTime<chrono::Local>>,
) -> StatusProbe {
    status_probe_from(
        folder,
        warp_station_core::git::read::probe(folder),
        fetch_seed,
    )
}

fn status_probe_from(
    folder: &Path,
    probe: Option<warp_station_core::git::read::Probe>,
    fetch_seed: Option<chrono::DateTime<chrono::Local>>,
) -> StatusProbe {
    probe
        .map(|p| StatusProbe {
            folder_path: folder.to_string_lossy().to_string(),
            branch_name: p.branch_name,
            modified_count: p.modified_count,
            ahead_count: p.ahead_count,
            behind_count: p.behind_count,
            worktree_count: p.worktree_count,
            last_commit_at: p.last_commit_at,
            last_fetch_at: fetch_seed,
            has_remote: p.has_remote,
            branch_on_remote: p.branch_on_remote,
            github_web_url: p.github_web_url,
            merge: p.merge,
            conflicts: p.conflicts,
        })
        .unwrap_or_else(|| StatusProbe {
            folder_path: folder.to_string_lossy().to_string(),
            ..Default::default()
        })
}

/// One throttled status pass: git2 probes under a 4-way semaphore, every
/// failure settling as a zeroed snapshot for its folder. Collected, then
/// returned for one burst apply.
async fn probe_pass(folders: Vec<PathBuf>) -> Vec<(StatusProbe, u64)> {
    use std::sync::{Arc, Mutex};
    let pass_epoch = advance_status_epoch();
    let collected = Arc::new(Mutex::new(Vec::with_capacity(folders.len())));
    let sink = collected.clone();
    warp_station_core::refresh::throttled_pass(folders, 4, move |folder| {
        let collected = sink.clone();
        async move {
            let folder_text = folder.to_string_lossy().to_string();
            let probe_folder = folder.clone();
            let probe = tokio::task::spawn_blocking(move || {
                let fetch_seed = repo_store::read_last_fetch_seed(&probe_folder);
                probe_one_with_seed(&probe_folder, fetch_seed)
            })
            .await
            .unwrap_or_else(|_| StatusProbe {
                folder_path: folder_text,
                ..Default::default()
            });
            collected.lock().unwrap().push((probe, pass_epoch));
        }
    })
    .await;
    let mut probes = Arc::try_unwrap(collected)
        .map(|m| m.into_inner().unwrap())
        .unwrap_or_default();
    // keep the list's burst-apply order stable (by folder path)
    probes.sort_by(|a, b| a.0.folder_path.cmp(&b.0.folder_path));
    probes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A conflicting stash apply reaches the store as a failure carrying the
    /// unmerged paths, so the app can open the resolver instead of toasting a
    /// clean apply.
    #[tokio::test]
    async fn a_conflicting_stash_apply_reaches_the_store_with_its_conflict_paths() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-qm", "base"]);
        std::fs::write(dir.path().join("a.txt"), "one\nstashed\n").unwrap();
        let pushed = plain_git_action(
            dir.path(),
            &GitAction::StashPush {
                message: "conflicting".into(),
                include_untracked: false,
                staged_only: false,
            },
        )
        .await;
        assert!(pushed.0, "the stash was pushed: {pushed:?}");
        std::fs::write(dir.path().join("a.txt"), "one\nlocal\n").unwrap();
        run(&["commit", "-qam", "local"]);

        let entries = warp_station_core::git::read::stash_entries(dir.path());
        let (ok, error, conflicts, _) = plain_git_action(
            dir.path(),
            &GitAction::StashApply {
                hash: entries[0].hash.clone(),
                reference: entries[0].reference.clone(),
            },
        )
        .await;
        assert!(!ok, "the conflict is not a clean apply");
        assert!(
            error
                .as_deref()
                .is_some_and(|error| error.contains("CONFLICT") && error.contains("a.txt")),
            "{error:?}"
        );
        assert_eq!(conflicts, vec!["a.txt".to_string()]);
    }

    /// A mutation stales the reads of its own repo only: dropping another
    /// repo's read would leave the rail waiting for an answer that never comes.
    #[test]
    fn a_mutation_stales_only_its_own_repos_reads() {
        let reads = WorkspaceReads::default();
        let mutated = Path::new("/probe/mutated");
        let other = Path::new("/probe/other");
        let stale = reads.begin(mutated);
        let unrelated = reads.begin(other);

        reads.begin(mutated);

        assert!(!reads.is_newest(mutated, stale));
        assert!(reads.is_newest(other, unrelated));
    }

    /// The availability announcements must ride the real transitions: green
    /// right after a door answers, gray right after the door drops. The old
    /// loop carried the green over the ride and delivered it only on the drop
    /// — the chip lit up a beat before going gray, exactly backwards.
    #[tokio::test]
    async fn warp_status_cycle_announces_up_then_away() {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ipc.port"), format!("{port}\n")).unwrap();
        std::fs::write(dir.path().join("ipc.token"), "test-token\n").unwrap();

        // one door connection: auth, protocol-4 ping, answer the status
        // snapshot (echoing the request's id), hang up — the hang-up ends the
        // cycle's ride loop
        let door = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half.write_all(b"{\"ok\": true}\n").await.unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let ping: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            let pong = serde_json::json!({
                "id": ping.get("id").cloned().unwrap_or(serde_json::json!(0)),
                "ok": true,
                "version": warpui_kit_platform::door::PROTOCOL,
                "app": "warp-agent",
            });
            write_half
                .write_all(format!("{pong}\n").as_bytes())
                .await
                .unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let request: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            let status = serde_json::json!({
                "id": request.get("id").cloned().unwrap_or(serde_json::json!(0)),
                "ok": true,
                "workspaces": [{
                    "path": "/repo",
                    "connected": true,
                    "sessions": [{"title": "fix the chip", "running": true}],
                }]
            });
            write_half
                .write_all(format!("{status}\n").as_bytes())
                .await
                .unwrap();
        });

        let (evt_tx, evt_rx) = async_channel::unbounded::<UiEvent>();
        let mut announced = false;
        warp_status_cycle(
            || warp_station_core::warp::Client::connect_in(dir.path()),
            &evt_tx,
            &mut announced,
        )
        .await;
        drop(evt_tx);
        door.await.unwrap();

        let events: Vec<UiEvent> = drain_events(&evt_rx);
        assert!(matches!(
            events.first(),
            Some(UiEvent::WarpAvailability { connected: true })
        ));
        let UiEvent::WarpStatus { workspaces } = &events[1] else {
            panic!("the second event should be the status snapshot");
        };
        assert_eq!(workspaces.len(), 1);
        assert_eq!(workspaces[0].0, "/repo");
        assert!(workspaces[0].1.connected);
        assert_eq!(workspaces[0].1.running, vec!["fix the chip".to_string()]);
        assert!(matches!(
            events.last(),
            Some(UiEvent::WarpAvailability { connected: false })
        ));
        assert_eq!(events.len(), 3);
        assert!(!announced);
    }

    /// The dedupe on the away side: while the chip was never green, a missed
    /// door stays silent; once the door was announced up, the next missed
    /// door reports away exactly once.
    #[tokio::test]
    async fn warp_status_cycle_announces_away_on_missed_door() {
        let dir = tempfile::tempdir().unwrap();
        let (evt_tx, evt_rx) = async_channel::unbounded::<UiEvent>();
        let mut announced = false;

        // never green: a missed door dedupes to silence (the chip is already gray)
        warp_status_cycle(
            || warp_station_core::warp::Client::connect_in(dir.path()),
            &evt_tx,
            &mut announced,
        )
        .await;
        assert_eq!(drain_events(&evt_rx).len(), 0);
        assert!(!announced);

        // the door was up: the next missed door reports away once
        announced = true;
        warp_status_cycle(
            || warp_station_core::warp::Client::connect_in(dir.path()),
            &evt_tx,
            &mut announced,
        )
        .await;
        drop(evt_tx);
        let events = drain_events(&evt_rx);
        assert!(matches!(
            events.first(),
            Some(UiEvent::WarpAvailability { connected: false })
        ));
        assert_eq!(events.len(), 1);
        assert!(!announced);
    }

    #[test]
    fn warp_settings_cache_rechecks_on_change_and_at_the_minute() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let service = warp_station_core::settings::SettingsService::at(path.clone());
        service
            .update(|settings| settings.warp_agent.enable_warp_agent = false)
            .unwrap();
        let mut cache = WarpSettingsCache::new(path.clone());
        assert!(!cache.enabled());

        // a metadata change (a settings save) is noticed without waiting
        service
            .update(|settings| settings.warp_agent.enable_warp_agent = true)
            .unwrap();
        assert!(cache.enabled());

        // even when metadata cannot tell, the minute bounds the stale value
        cache.enabled = false;
        cache.checked_at =
            std::time::Instant::now() - WARP_SETTINGS_RECHECK - std::time::Duration::from_secs(1);
        assert!(cache.enabled(), "the full recheck refreshes the switch");
    }

    #[test]
    fn warp_reconnect_backoff_doubles_to_thirty_seconds() {
        let mut delay = std::time::Duration::from_secs(1);
        for expected in [1, 2, 4, 8, 16, 30, 30] {
            assert_eq!(delay, std::time::Duration::from_secs(expected));
            delay = warp_reconnect_delay(delay);
        }
    }

    /// The workspace read that drives the Changes tab also tells the store
    /// which branch the checked-out branch was created from, so the New pull
    /// request form can start its base there.
    #[tokio::test]
    async fn the_workspace_load_carries_the_heads_created_from_branch() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-qm", "base"]);
        run(&["branch", "-m", "main"]);
        run(&["branch", "develop"]);
        run(&["switch", "-q", "-c", "feature/dev", "develop"]);

        let events = workspace_loaded(dir.path().to_path_buf()).await;
        let base = events.into_iter().find_map(|event| match event {
            UiEvent::ChangesLoaded { base_branch, .. } => Some(base_branch),
            _ => None,
        });
        assert_eq!(
            base,
            Some(Some("develop".to_string())),
            "the workspace read names the branch the head was created from"
        );
    }

    /// async_channel's receiver has no try_iter; drain what is queued.
    fn drain_events(rx: &async_channel::Receiver<UiEvent>) -> Vec<UiEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }
}
