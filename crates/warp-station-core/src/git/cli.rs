//! The git CLI mutation layer: checkout/branch/clone, fetch/pull/push/publish,
//! stage/unstage/discard and commit — spawned through the shared process
//! runner with the prompt-proof environment and the per-class timeouts, so
//! hooks, gpg signing and credential helpers keep applying (in-process reads
//! never take this path). Args pass as a list; std applies the
//! CommandLineToArgvW-compatible quoting, so no manual quoting helper exists.

use crate::git::merge::{MergeOperation, MergeSide};
use crate::git::read;
use crate::model::GitSyncResult;
use crate::process::{self, ProcessRunOptions};
use std::path::Path;
use std::time::Duration;

/// Bound for a quick local git call that only touches metadata (branch
/// create/delete, soft undo, stash drop). It keeps a wedged helper from
/// stalling the UI for long.
pub const PROCESS_TIMEOUT: Duration = Duration::from_secs(30);
/// Bound for local worktree/index writes whose cost scales with the checkout:
/// stage/add (including `add -A` and folder adds), checkout, discard/clean,
/// unstage/reset paths, commit/amend (hooks, gpg signing),
/// merge/continue/abort, revert and stash push/pop. Large repositories
/// legitimately spend minutes rewriting the index, so these get more room
/// than [`PROCESS_TIMEOUT`] while staying bounded; the runner stops them
/// gracefully first (SIGTERM, grace, then tree kill), which gives git a
/// chance to drop `.git/index.lock` cleanly.
pub const LOCAL_WRITE_TIMEOUT: Duration = Duration::from_secs(600);
/// Bound for network sync transfers (fetch/pull/push/publish): the transfer
/// grows with the payload on the wire, so it keeps its own class, distinct
/// from quick local metadata calls and long local writes. Still stopped
/// gracefully first.
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(300);

pub struct GitOutcome {
    pub ok: bool,
    /// git's actionable line on failure (fatal:/error:/CONFLICT/rejected),
    /// read from stderr and stdout. Always `Some` when `ok` is false.
    pub error: Option<String>,
    /// Unmerged paths this run left in the index, sorted and unique. A
    /// conflicting stash apply or pop fills this even though git has no
    /// stopped-operation state to report.
    pub conflicts: Vec<String>,
}

impl GitOutcome {
    pub fn success() -> Self {
        Self {
            ok: true,
            error: None,
            conflicts: Vec::new(),
        }
    }

    /// A failed run always carries a non-empty reason; the invariant is what
    /// keeps the store from mistaking a failure for success.
    pub fn failed(error: impl Into<String>) -> Self {
        let error = error.into();
        debug_assert!(!error.trim().is_empty(), "a failure must say why");
        Self {
            ok: false,
            error: Some(error),
            conflicts: Vec::new(),
        }
    }

    fn with_conflicts(mut self, conflicts: Vec<String>) -> Self {
        self.conflicts = conflicts;
        self
    }

    fn from(result: &process::ProcessRunResult) -> Self {
        if result.timed_out || result.cancelled {
            // keep the distinct stop reason and any actionable line the
            // child wrote before it was stopped
            let reason = if result.cancelled {
                "cancelled"
            } else {
                "timed out"
            };
            let detail = summarize_output(&result.stdout, &result.stderr);
            Self::failed(match detail {
                Some(line) => format!("{reason}: {line}"),
                None => reason.to_string(),
            })
        } else if result.succeeded() || result.truncated {
            Self::success()
        } else {
            let error = summarize_output(&result.stdout, &result.stderr).unwrap_or_else(|| {
                match result.exit_code {
                    Some(code) => format!("git exited with code {code}"),
                    None => "git did not run".to_string(),
                }
            });
            Self::failed(error)
        }
    }

    pub fn into_sync_result(self) -> GitSyncResult {
        if self.ok {
            GitSyncResult::ok()
        } else {
            GitSyncResult::err(self.error)
        }
    }
}

/// One git invocation: never prompts (GIT_TERMINAL_PROMPT=0), returns stdout on
/// success or the summarized output on failure.
async fn run_git(
    working_dir: &Path,
    args: &[String],
    timeout: Duration,
    max_output_bytes: Option<usize>,
) -> anyhow::Result<process::ProcessRunResult> {
    run_git_with_env(working_dir, args, timeout, max_output_bytes, &[]).await
}

/// [`run_git`] with extra environment entries, for the commands that would
/// otherwise open an editor (`git merge --continue` and its siblings).
async fn run_git_with_env(
    working_dir: &Path,
    args: &[String],
    timeout: Duration,
    max_output_bytes: Option<usize>,
    extra_env: &[(&str, &str)],
) -> anyhow::Result<process::ProcessRunResult> {
    run_git_program(
        "git",
        working_dir,
        args,
        timeout,
        max_output_bytes,
        extra_env,
    )
    .await
}

/// [`run_git_with_env`] against an explicit program, so a test can put a
/// wrapper in front of the real git to reproduce an environment-specific
/// failure (a case-insensitive ref store) the local filesystem cannot.
async fn run_git_program(
    program: &str,
    working_dir: &Path,
    args: &[String],
    timeout: Duration,
    max_output_bytes: Option<usize>,
    extra_env: &[(&str, &str)],
) -> anyhow::Result<process::ProcessRunResult> {
    let mut environment: Vec<(String, String)> = vec![("GIT_TERMINAL_PROMPT".into(), "0".into())];
    for (key, value) in extra_env {
        environment.push(((*key).into(), (*value).into()));
    }
    let result = process::run(ProcessRunOptions {
        file_name: program,
        args,
        working_dir: Some(working_dir),
        timeout: Some(timeout),
        max_output_bytes,
        environment,
        ..Default::default()
    })
    .await?;
    if !result.succeeded() && !result.truncated {
        // some failures (a stash conflict, for one) write their only
        // actionable line to stdout; log what the outcome will report
        let detail = summarize_output(&result.stdout, &result.stderr)
            .unwrap_or_else(|| result.stderr.trim().to_string());
        let head: String = detail.chars().take(500).collect();
        let ending = if result.timed_out {
            "timed out".to_string()
        } else if result.cancelled {
            "was cancelled".to_string()
        } else {
            format!("exited {:?}", result.exit_code)
        };
        tracing::error!(
            "git {} {ending} in {}: {head}",
            args.join(" "),
            working_dir.display()
        );
    }
    Ok(result)
}

/// Picks the actionable line from git's stderr — the first
/// fatal/error/conflict/rejection line, falling back to the last non-empty one
/// (transfer chatter like "From origin" would otherwise fill the message).
pub fn summarize_sync_error(stderr: &str) -> Option<String> {
    let (actionable, fallback) = scan_stream(stderr);
    actionable.or(fallback)
}

/// Summarizes a failed run from both streams: git writes some diagnostics
/// (`CONFLICT`, for one) to stdout, so stderr alone can be empty for a real
/// failure. The first actionable line wins, stderr before stdout; with none,
/// the last non-empty stderr line or else the last stdout line is kept.
fn summarize_output(stdout: &str, stderr: &str) -> Option<String> {
    let (actionable, fallback) = scan_stream(stderr);
    if actionable.is_some() {
        return actionable;
    }
    let (actionable, stdout_fallback) = scan_stream(stdout);
    actionable.or(fallback).or(stdout_fallback)
}

/// One stream's actionable line, if any, plus its last non-empty line.
fn scan_stream(text: &str) -> (Option<String>, Option<String>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut fallback = None;
    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("fatal: ")
            || line.starts_with("error: ")
            || line.starts_with("CONFLICT")
            || line.starts_with("! [")
        {
            // git lists the paths it would overwrite on the indented lines
            // after the header; the blocked-merge toast names them, so keep
            // those lines (and stop at the sentence after the list)
            if line.contains("would be overwritten") {
                let mut message = line.to_string();
                for next in &lines[index + 1..] {
                    let trimmed = next.trim();
                    if trimmed.is_empty() || !(next.starts_with(' ') || next.starts_with('\t')) {
                        break;
                    }
                    message.push('\n');
                    message.push_str(next);
                }
                return (Some(message), fallback);
            }
            return (Some(line.to_string()), fallback);
        }
        fallback = Some(line.to_string());
    }
    (None, fallback)
}

/// Check out a branch, tag or commit. A remote-tracking pick (`origin/main`)
/// checks out its local tracking equivalent instead of detaching HEAD:
/// the local branch when it exists, otherwise a new one tracking the remote.
/// Anything else — a commit hash, a tag, a local branch — is a plain
/// `git checkout`, so the history drill-down's commit checkout still detaches.
pub async fn checkout(folder: &Path, target: &str) -> GitOutcome {
    // the ref lookup is a git2 read; keep it off the async worker
    let remote_pick = {
        let folder = folder.to_path_buf();
        let target = target.to_string();
        tokio::task::spawn_blocking(move || read::remote_tracking_local(&folder, &target))
            .await
            .ok()
            .flatten()
    };
    if let Some((local, exists)) = remote_pick {
        return if exists {
            checkout_ref(folder, &local).await
        } else {
            run_checkout(
                folder,
                &[
                    "checkout".into(),
                    "-b".into(),
                    local,
                    "--track".into(),
                    target.into(),
                ],
            )
            .await
        };
    }
    checkout_ref(folder, target).await
}

async fn checkout_ref(folder: &Path, target: &str) -> GitOutcome {
    run_checkout(folder, &["checkout".into(), target.into()]).await
}

async fn run_checkout(folder: &Path, args: &[String]) -> GitOutcome {
    match run_git(folder, args, LOCAL_WRITE_TIMEOUT, None).await {
        Ok(r) => GitOutcome::from(&r),
        Err(err) => GitOutcome::failed(err.to_string()),
    }
}

pub async fn create_branch(
    folder: &Path,
    branch: &str,
    start_point: Option<&str>,
    checkout: bool,
) -> GitSyncResult {
    let mut args = if checkout {
        vec!["checkout".into(), "-b".into(), branch.into()]
    } else {
        vec!["branch".into(), branch.into()]
    };
    if let Some(start) = start_point.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(start.to_string());
    }
    let timeout = if checkout {
        LOCAL_WRITE_TIMEOUT
    } else {
        PROCESS_TIMEOUT
    };
    match run_git(folder, &args, timeout, None).await {
        Ok(r) => GitOutcome::from(&r).into_sync_result(),
        Err(err) => GitSyncResult::err(Some(err.to_string())),
    }
}

/// `git branch -D`: reflog keeps the tip recoverable, so the two-click
/// arm-confirm in the menu is the only guard it needs.
pub async fn delete_branch(folder: &Path, branch: &str) -> GitSyncResult {
    let args = vec!["branch".into(), "-D".into(), branch.into()];
    match run_git(folder, &args, PROCESS_TIMEOUT, None).await {
        Ok(r) => GitOutcome::from(&r).into_sync_result(),
        Err(err) => GitSyncResult::err(Some(err.to_string())),
    }
}

pub async fn clone(url: &str, parent_directory: &Path, repo_name: &str) -> GitSyncResult {
    clone_with_cancel(url, parent_directory, repo_name, None).await
}

/// [`clone`] with the dialog's stop request attached. Deliberately has no
/// wall-clock cap: a large history over a slow link can legitimately run past
/// any fixed bound, and Cancel kills the tree instead.
pub async fn clone_with_cancel(
    url: &str,
    parent_directory: &Path,
    repo_name: &str,
    cancel: Option<process::CancelFlag>,
) -> GitSyncResult {
    // The working directory is the destination's PARENT — the one command that
    // runs outside any existing repo. A cancelled (killed) clone leaves a
    // partial worktree; remove it so a retry finds the slot free.
    let args = vec![
        "clone".into(),
        url.trim().to_string(),
        repo_name.trim().to_string(),
    ];
    let result = process::run(ProcessRunOptions {
        file_name: "git",
        args: &args,
        working_dir: Some(parent_directory),
        timeout: None,
        cancel,
        environment: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
        ..Default::default()
    })
    .await;
    match result {
        Ok(r) if r.succeeded() => GitSyncResult::ok(),
        Ok(r) => {
            remove_partial_clone(parent_directory.join(repo_name)).await;
            if r.cancelled {
                return GitSyncResult::cancelled();
            }
            // surface git's fatal line like every other mutation — "clone
            // failed" alone can't tell an auth failure from a bad URL or an
            // scp-style remote (host:repo is not a valid Windows folder name)
            GitOutcome::from(&r).into_sync_result()
        }
        Err(err) => GitSyncResult::err(Some(err.to_string())),
    }
}

/// On Windows, handles on the killed clone's files (AV, indexer) can outlive
/// the taskkill; retry so a clone retry doesn't die on "folder already
/// exists".
async fn remove_partial_clone(path: std::path::PathBuf) {
    if !path.exists() {
        return;
    }
    for _ in 0..3 {
        if std::fs::remove_dir_all(&path).is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

pub async fn fetch(folder: &Path) -> GitOutcome {
    // the default remote only, no tags: negotiating every tag and sweeping
    // every configured remote is the dominant per-repo cost of a fetch,
    // and the ahead/behind badges track the default remote's refs alone.
    // A folder without a resolvable remote keeps the plain fetch (its outcome
    // is "git rejected it", which the caller reports either way).
    fetch_with("git", folder).await
}

/// [`fetch`] with an explicit git program, like [`pull_with`].
async fn fetch_with(program: &str, folder: &Path) -> GitOutcome {
    let outcome = sync_with(
        program,
        folder,
        &fetch_args(read::default_remote_name(folder).as_deref()),
    )
    .await;
    if !case_colliding_remote_refs(&outcome) {
        return outcome;
    }
    let Some(upstream) = read::pull_upstream(folder) else {
        return outcome;
    };
    sync_with(program, folder, &fetch_recovery_args(&upstream)).await
}

/// The Fetch action's command line. Separated from [`fetch`] so a unit test
/// can pin the shape without a git fixture.
pub fn fetch_args(remote: Option<&str>) -> Vec<String> {
    match remote {
        Some(remote) => vec![
            "fetch".into(),
            "--prune".into(),
            "--no-tags".into(),
            remote.to_string(),
        ],
        None => vec!["fetch".into(), "--prune".into()],
    }
}

pub async fn pull(folder: &Path) -> GitOutcome {
    pull_with("git", folder).await
}

/// [`pull`] with an explicit git program, so a test can stand a wrapper in
/// front of the real binary that reproduces the case-insensitive ref-store
/// failure the test machine's filesystem cannot.
async fn pull_with(program: &str, folder: &Path) -> GitOutcome {
    let outcome = sync_with(program, folder, &["pull".into()]).await;
    if !case_colliding_remote_refs(&outcome) {
        return outcome;
    }
    let Some(upstream) = read::pull_upstream(folder) else {
        return outcome;
    };
    sync_with(program, folder, &pull_recovery_args(&upstream)).await
}

/// Git's refusal when a fetch would store remote refs that differ only in
/// case on a case-insensitive filesystem: the files ref backend cannot hold
/// both, so the whole fetch exits non-zero. The summarized line is
/// "error: You're on a case-insensitive filesystem, and the remote you are";
/// a per-ref rejection carries the shorter "reference conflict" wording.
fn case_colliding_remote_refs(outcome: &GitOutcome) -> bool {
    if outcome.ok {
        return false;
    }
    outcome.error.as_deref().is_some_and(|error| {
        error.contains("You're on a case-insensitive filesystem, and the remote you are")
            || error.contains("reference conflict due to case-insensitive filesystem")
    })
}

/// The narrowed retry after the full `git pull` fetch tripped over remote
/// refs that differ only in case: fetch and merge just the upstream branch,
/// without tags so a case-colliding tag pair cannot trip the same rule.
/// Naming the remote and refspec explicitly leaves the branch's `rebase` and
/// `ff` configuration in charge, as with the plain verb.
fn pull_recovery_args(upstream: &read::PullUpstream) -> Vec<String> {
    vec![
        "pull".into(),
        "--no-tags".into(),
        upstream.remote.clone(),
        upstream.merge_ref(),
    ]
}

/// The narrowed retry after a full fetch tripped over remote refs that differ
/// only in case: update only the checked-out branch's remote-tracking ref,
/// without tags. The other remote-tracking refs stay as they were; a files
/// ref store on a case-insensitive filesystem cannot hold the colliding pair.
fn fetch_recovery_args(upstream: &read::PullUpstream) -> Vec<String> {
    vec![
        "fetch".into(),
        "--prune".into(),
        "--no-tags".into(),
        upstream.remote.clone(),
        format!("+{}:{}", upstream.merge_ref(), upstream.tracking_ref()),
    ]
}

pub async fn push(folder: &Path) -> GitOutcome {
    sync(folder, &["push".into()]).await
}

/// Whether the worktree is mid merge after a command that may have stopped
/// one: the state, not the exit line, decides.
fn merge_stopped(folder: &Path) -> bool {
    git2::Repository::open(folder)
        .ok()
        .and_then(|repo| crate::git::merge::MergeOperation::of_state(repo.state()))
        .is_some()
}

/// How many paths the index still lists as unmerged. git's own continue verbs
/// refuse on a non-zero count, and asking the index first lets the refusal
/// name the count instead of echoing git's paragraph.
fn unmerged_count(folder: &Path) -> usize {
    let Ok(repo) = git2::Repository::open(folder) else {
        return 0;
    };
    let Ok(index) = repo.index() else {
        return 0;
    };
    let Ok(conflicts) = index.conflicts() else {
        return 0;
    };
    conflicts.flatten().count()
}

/// The outcome of a merge-shaped verb (`merge`, `--continue`, and their
/// siblings): a stopped operation is a state, not a failure, but a run that
/// was stopped by its timeout or cancel flag is a failure even though the
/// state it left behind is still stopped. Check the stop reason first so a
/// killed operation is never reported as finished.
fn merge_outcome(result: &process::ProcessRunResult, folder: &Path) -> GitOutcome {
    if result.timed_out || result.cancelled {
        return GitOutcome::from(result);
    }
    if result.succeeded() || result.truncated || merge_stopped(folder) {
        GitOutcome::success()
    } else {
        GitOutcome::from(result)
    }
}

/// `git merge --no-edit <branch>` into the checked-out branch. A merge that
/// stops on conflicts is a state, not a failure: the index carries them and
/// the merge editor takes over, so the outcome is ok either way, and only a
/// refused merge (unknown branch, unrelated histories) reports git's line.
pub async fn merge_branch(folder: &Path, branch: &str) -> GitOutcome {
    let args = ["merge".into(), "--no-edit".into(), branch.into()];
    match run_git(folder, &args, LOCAL_WRITE_TIMEOUT, None).await {
        Ok(result) => merge_outcome(&result, folder),
        Err(err) => GitOutcome::failed(err.to_string()),
    }
}

pub async fn publish_branch(folder: &Path, branch: &str) -> GitSyncResult {
    let Some(remote) = read::default_remote_name(folder) else {
        return GitSyncResult::err(Some("no remote configured".into()));
    };
    sync(folder, &["push".into(), "-u".into(), remote, branch.into()])
        .await
        .into_sync_result()
}

/// Finishes the stopped operation once every path is staged: `git merge
/// --continue` and its rebase/cherry-pick/revert siblings. git opens the
/// message editor for all four, and `GIT_EDITOR=:` answers it with the message
/// the operation already prepared — the same text `--no-edit` would keep — so
/// the call never blocks on a terminal this process does not own.
pub async fn continue_operation(folder: &Path, operation: MergeOperation) -> GitOutcome {
    // the page greys its Continue out on the same count, so this guard is the
    // backstop for a stale draw rather than the usual path
    let left = unmerged_count(folder);
    if left > 0 {
        return GitOutcome::failed(format!(
            "{left} path{} still unmerged — stage {them} first",
            if left == 1 { "" } else { "s" },
            them = if left == 1 { "it" } else { "them" },
        ));
    }
    let args: Vec<String> = operation
        .continue_args()
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    match run_git_with_env(
        folder,
        &args,
        LOCAL_WRITE_TIMEOUT,
        None,
        &[("GIT_EDITOR", ":")],
    )
    .await
    {
        Ok(result) => merge_outcome(&result, folder),
        Err(err) => GitOutcome::failed(err.to_string()),
    }
}

/// Throws the stopped operation away: `git merge --abort` and its three
/// siblings restore the state the repository had before it started.
pub async fn abort_operation(folder: &Path, operation: MergeOperation) -> GitOutcome {
    let args: Vec<String> = operation
        .abort_args()
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    simple(folder, &args, LOCAL_WRITE_TIMEOUT).await
}

async fn sync(folder: &Path, args: &[String]) -> GitOutcome {
    sync_with("git", folder, args).await
}

/// [`sync`] with an explicit git program (see [`run_git_program`]).
async fn sync_with(program: &str, folder: &Path, args: &[String]) -> GitOutcome {
    match run_git_program(program, folder, args, SYNC_TIMEOUT, None, &[]).await {
        Ok(r) => GitOutcome::from(&r),
        Err(err) => GitOutcome::failed(err.to_string()),
    }
}

pub async fn stage(folder: &Path, path: &str) -> GitOutcome {
    let result = run_git(
        folder,
        &["add".into(), "--".into(), path.into()],
        LOCAL_WRITE_TIMEOUT,
        None,
    )
    .await;
    match result {
        Ok(r) => GitOutcome::from(&r),
        Err(err) => GitOutcome::failed(err.to_string()),
    }
}

/// Takes one side of a whole-file conflict and stages the result:
/// `checkout --ours` / `--theirs` updates the index and the worktree, while a
/// side that deleted the path is taken with `git rm`.
pub async fn take_side(folder: &Path, path: &str, side: MergeSide) -> GitOutcome {
    if !side_present(folder, path, side) {
        return simple(
            folder,
            &["rm".into(), "-f".into(), "--".into(), path.into()],
            LOCAL_WRITE_TIMEOUT,
        )
        .await;
    }
    let flag = match side {
        MergeSide::Ours => "--ours",
        MergeSide::Theirs => "--theirs",
    };
    // `checkout --ours` writes the worktree but leaves the index conflicted,
    // so the stage is what resolves the path
    let checked = simple(
        folder,
        &["checkout".into(), flag.into(), "--".into(), path.into()],
        LOCAL_WRITE_TIMEOUT,
    )
    .await;
    if !checked.ok {
        return checked;
    }
    simple(
        folder,
        &["add".into(), "--".into(), path.into()],
        LOCAL_WRITE_TIMEOUT,
    )
    .await
}

/// Whether the index holds that side's stage for the path; a missing stage is
/// a side that deleted the file.
fn side_present(folder: &Path, path: &str, side: MergeSide) -> bool {
    let Ok(repo) = git2::Repository::discover(folder) else {
        return true;
    };
    let Ok(index) = repo.index() else {
        return true;
    };
    let stage = match side {
        MergeSide::Ours => 2,
        MergeSide::Theirs => 3,
    };
    index.get_path(Path::new(path), stage).is_some()
}

pub async fn stage_all(folder: &Path) -> GitOutcome {
    simple(folder, &["add".into(), "-A".into()], LOCAL_WRITE_TIMEOUT).await
}

pub async fn unstage(folder: &Path, path: &str) -> GitOutcome {
    simple(
        folder,
        &[
            "reset".into(),
            "-q".into(),
            "HEAD".into(),
            "--".into(),
            path.into(),
        ],
        LOCAL_WRITE_TIMEOUT,
    )
    .await
}

pub async fn unstage_all(folder: &Path) -> GitOutcome {
    simple(
        folder,
        &["reset".into(), "-q".into(), "HEAD".into()],
        LOCAL_WRITE_TIMEOUT,
    )
    .await
}

/// Stage several paths in one `git add`: a folder row acts on its whole
/// subtree without one process per file.
pub async fn stage_paths(folder: &Path, paths: &[String]) -> GitOutcome {
    let mut args = vec!["add".to_string(), "--".to_string()];
    args.extend(paths.iter().cloned());
    simple(folder, &args, LOCAL_WRITE_TIMEOUT).await
}

/// Unstage several paths in one `git reset`.
pub async fn unstage_paths(folder: &Path, paths: &[String]) -> GitOutcome {
    let mut args = vec![
        "reset".to_string(),
        "-q".to_string(),
        "HEAD".to_string(),
        "--".to_string(),
    ];
    args.extend(paths.iter().cloned());
    simple(folder, &args, LOCAL_WRITE_TIMEOUT).await
}

async fn simple(folder: &Path, args: &[String], timeout: Duration) -> GitOutcome {
    match run_git(folder, args, timeout, None).await {
        Ok(r) => {
            let mut outcome = GitOutcome::from(&r);
            if !outcome.ok {
                // git's exit line does not name every conflict shape; the
                // unmerged index does, and it is what the resolver reads.
                let conflicts = crate::git::merge::unmerged_paths(folder);
                if !conflicts.is_empty() {
                    outcome = outcome.with_conflicts(conflicts);
                }
            }
            outcome
        }
        Err(err) => GitOutcome::failed(err.to_string()),
    }
}

/// Shared tail of the section discards: with `reset_first` the paths are
/// unstaged first (a staged discard's files return to HEAD), then every path
/// still in the index is checked out and every path that is not (untracked
/// files, just-unstaged additions) is deleted.
pub async fn discard_paths(folder: &Path, paths: &[String], reset_first: bool) -> bool {
    if paths.is_empty() {
        return false;
    }
    if reset_first {
        let mut args = vec!["reset".into(), "-q".into(), "HEAD".into(), "--".into()];
        args.extend(paths.iter().cloned());
        if !simple(folder, &args, LOCAL_WRITE_TIMEOUT).await.ok {
            return false;
        }
    }

    let in_index = read::indexed_paths(folder, paths).unwrap_or_default();
    let (tracked, untracked): (Vec<&String>, Vec<&String>) =
        paths.iter().partition(|p| in_index.contains(*p));

    if !tracked.is_empty() {
        let mut args = vec!["checkout".into(), "--".into()];
        args.extend(tracked.into_iter().cloned());
        if !simple(folder, &args, LOCAL_WRITE_TIMEOUT).await.ok {
            return false;
        }
    }
    if !untracked.is_empty() {
        let mut args = vec!["clean".into(), "-f".into(), "--".into()];
        args.extend(untracked.into_iter().cloned());
        if !simple(folder, &args, LOCAL_WRITE_TIMEOUT).await.ok {
            return false;
        }
    }
    true
}

/// Single-file discard: a staged row loses its staged state too (ends at
/// HEAD); an unstaged row keeps the index (a partially staged file keeps its
/// edits).
pub async fn discard_file(folder: &Path, path: &str, is_staged: bool) -> bool {
    if is_staged && !unstage(folder, path).await.ok {
        return false;
    }
    let in_index = read::is_tracked(folder, path);
    let args = if in_index {
        vec!["checkout".into(), "--".into(), path.into()]
    } else {
        vec!["clean".into(), "-f".into(), "--".into(), path.into()]
    };
    simple(folder, &args, LOCAL_WRITE_TIMEOUT).await.ok
}

/// Commits with `-F` (the message may carry quotes, newlines or anything a
/// shell-style argument would mangle) and returns the short hash from git's
/// "[branch abc1234] subject" output line.
pub async fn commit(folder: &Path, message: &str) -> Option<String> {
    commit_with_args(folder, message, &[]).await
}

/// [`commit`] with extra `git commit` flags (`--amend` is the only caller
/// today). The message always rides a temp file: quotes, newlines and anything
/// a shell-style argument would mangle survive, and an amend rewrites exactly
/// the text the box showed.
async fn commit_with_args(folder: &Path, message: &str, extra: &[&str]) -> Option<String> {
    let message_file = std::env::temp_dir().join(format!(
        "warp-station-commit-{}-{}.msg",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if let Err(err) = std::fs::write(&message_file, message) {
        tracing::debug!("commit message temp file failed: {err}");
        return None;
    }
    let mut args: Vec<String> = vec!["commit".into()];
    args.extend(extra.iter().map(|flag| flag.to_string()));
    args.push("-F".into());
    args.push(message_file.to_string_lossy().to_string());
    let outcome = run_git(folder, &args, LOCAL_WRITE_TIMEOUT, None).await;
    let _ = std::fs::remove_file(&message_file);
    let result = outcome.ok()?;
    if !result.succeeded() {
        let stderr = result.stderr.trim();
        let head: String = stderr.chars().take(500).collect();
        tracing::warn!(
            "git commit in {} exited {:?} without committing: {head}",
            folder.display(),
            result.exit_code
        );
        return None;
    }
    // A grandchild holding the pipes (a hook daemon, a credential helper) can
    // cut stdout short after the commit really landed. The short answer is
    // still the child's first line when it arrived; when it did not, say so
    // instead of returning an empty hash as if git had printed nothing.
    if result.incomplete && result.stdout.trim().is_empty() {
        tracing::warn!(
            "git commit in {} exited {:?} but its output was still held open; the hash is unknown",
            folder.display(),
            result.exit_code
        );
        return None;
    }
    let first_line = result.stdout.lines().next().unwrap_or("");
    // "[branch abc1234] subject" — pick the hash
    let hash = first_line
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .and_then(|(inside, _)| inside.rsplit(' ').next())
        .unwrap_or("");
    if hash.is_empty() {
        tracing::warn!(
            "git commit in {} succeeded but its output carried no hash: {:?}",
            folder.display(),
            first_line
        );
        return None;
    }
    Some(hash.chars().take(7).collect())
}

pub async fn revert_commit(folder: &Path, hash: &str) -> GitOutcome {
    simple(
        folder,
        &["revert".into(), "--no-edit".into(), hash.into()],
        LOCAL_WRITE_TIMEOUT,
    )
    .await
}

/// `git commit --amend -F`: the same message-file path a plain commit takes,
/// so a subject with quotes, newlines or anything a shell would mangle is
/// never re-quoted. An amend rewrites the tip, which is why the Changes UI
/// only offers it behind a two-click arm.
pub async fn amend_commit(folder: &Path, message: &str) -> Option<String> {
    commit_with_args(folder, message, &["--amend"]).await
}

/// The last commit's full message, so the Amend arm can seed the box with
/// what it is about to rewrite. `None` covers both "no commits yet" and a
/// read git refused; the caller treats both as "nothing to amend".
pub fn last_commit_message(folder: &Path) -> Option<String> {
    let mut command = std::process::Command::new("git");
    command
        .args(["log", "-1", "--format=%B"])
        .current_dir(folder);
    process::hide_console(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let message = String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string();
    (!message.is_empty()).then_some(message)
}

/// Takes the tip commit back into the index and the working tree, leaving
/// every change staged: the one-tap undo for "I committed too early". It is
/// on the History drill-down rather than a toolbar, because it is a rewrite
/// and deserves the confirmation the drill-down's verbs already carry.
pub async fn undo_last_commit(folder: &Path) -> GitOutcome {
    simple(
        folder,
        &["reset".into(), "--soft".into(), "HEAD~1".into()],
        PROCESS_TIMEOUT,
    )
    .await
}

/// Which changes `stash push` parks: every tracked change or only the index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StashScope {
    /// Every tracked change, staged and unstaged.
    #[default]
    All,
    /// Only what is staged (`--staged`); unstaged changes stay in the tree.
    StagedOnly,
}

/// `git stash push [-u] [-m <message>]`: parks every tracked change, and with
/// `include_untracked` the untracked files too. An empty message keeps git's
/// own `WIP on <branch>` line. A push that created no entry — an untracked-only
/// tree without `-u`, or a clean tree — exits 0 with "No local changes to
/// save"; that is reported as a failure instead of a false "Stashed".
pub async fn stash_push(folder: &Path, message: &str, include_untracked: bool) -> GitOutcome {
    stash_push_scoped(folder, message, StashScope::All, include_untracked).await
}

/// [`stash_push`] with a scope: `StagedOnly` passes `--staged` and never
/// `-u`, since an untracked file has nothing staged to park.
pub async fn stash_push_scoped(
    folder: &Path,
    message: &str,
    scope: StashScope,
    include_untracked: bool,
) -> GitOutcome {
    let before = stash_head(folder);
    let mut args: Vec<String> = vec!["stash".into(), "push".into()];
    match scope {
        StashScope::All => {
            if include_untracked {
                args.push("-u".into());
            }
        }
        StashScope::StagedOnly => {
            args.push("--staged".into());
        }
    }
    if !message.trim().is_empty() {
        args.push("-m".into());
        args.push(message.trim().to_string());
    }
    let outcome = simple(folder, &args, LOCAL_WRITE_TIMEOUT).await;
    if outcome.ok && stash_head(folder) == before {
        return GitOutcome::failed("no local changes to stash");
    }
    outcome
}

/// The newest stash commit id, the entry a successful push creates.
fn stash_head(folder: &Path) -> Option<String> {
    read::stash_entries(folder)
        .into_iter()
        .next()
        .map(|entry| entry.hash)
}

/// The failure for an OID the live reflog no longer carries.
fn stash_missing() -> GitOutcome {
    GitOutcome::failed("the stash is no longer on the list")
}

/// `git stash apply <ref>`: apply the entry and keep it. A conflict leaves the
/// entry in place and the working tree stopped, which is git's own rule.
pub async fn stash_apply(folder: &Path, hash: &str) -> GitOutcome {
    let Some(reference) = read::stash_reference_for(folder, hash) else {
        return stash_missing();
    };
    simple(
        folder,
        &["stash".into(), "apply".into(), reference],
        LOCAL_WRITE_TIMEOUT,
    )
    .await
}

/// `git stash pop <ref>`: apply the entry and drop it. A conflict leaves the
/// entry in place and the working tree stopped, which is git's own rule. The
/// reference is resolved from the stash commit id immediately before the verb
/// runs, since reflog indices shift after every push/pop/drop.
pub async fn stash_pop(folder: &Path, hash: &str) -> GitOutcome {
    let Some(reference) = read::stash_reference_for(folder, hash) else {
        return stash_missing();
    };
    simple(
        folder,
        &["stash".into(), "pop".into(), reference],
        LOCAL_WRITE_TIMEOUT,
    )
    .await
}

/// `git stash drop <ref>`: throw one entry away without touching the tree.
/// The reference is resolved from the stash commit id, as for pop.
pub async fn stash_drop(folder: &Path, hash: &str) -> GitOutcome {
    let Some(reference) = read::stash_reference_for(folder, hash) else {
        return stash_missing();
    };
    simple(
        folder,
        &["stash".into(), "drop".into(), reference],
        PROCESS_TIMEOUT,
    )
    .await
}

// ---- discard capture / undo ------------------------------------------------

/// What a discard removed, captured before git touches the checkout so the
/// toast's Undo can put the same content and index state back.
#[derive(Clone, Debug, Default)]
pub struct DiscardCapture {
    /// One entry per path the discard acted on, in the order it was given.
    pub files: Vec<CapturedFile>,
}

/// One path's state before a discard.
#[derive(Clone, Debug)]
pub struct CapturedFile {
    /// The repository-relative path.
    pub path: String,
    /// The working-tree entry before the discard: regular-file bytes (with
    /// the executable bit), a symlink's target, or `None` when absent.
    pub worktree: Option<CapturedWorktree>,
    /// The stage-0 index entry before the discard: (mode, blob sha). The
    /// pre-discard blob stays in git's object database, so restoring the
    /// index needs the sha rather than a second copy of the bytes.
    pub index: Option<(String, String)>,
}

/// The working-tree half of a captured path.
#[derive(Clone, Debug)]
pub enum CapturedWorktree {
    File { bytes: Vec<u8>, executable: bool },
    Symlink(String),
}

/// Captures `paths` before a discard: the working-tree bytes and the index
/// entries. `None` when the working tree or the index could not be read in
/// full, so a caller only offers Undo for a complete capture.
pub async fn capture_discard(folder: &Path, paths: &[String]) -> Option<DiscardCapture> {
    if paths.is_empty() {
        return Some(DiscardCapture { files: Vec::new() });
    }
    let mut args: Vec<String> = vec!["ls-files".into(), "-s".into(), "-z".into(), "--".into()];
    args.extend(paths.iter().cloned());
    let listing = run_git(folder, &args, PROCESS_TIMEOUT, None).await.ok()?;
    if !listing.succeeded() {
        return None;
    }
    let index = parse_index_entries(&listing.stdout);
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let full = folder.join(path);
        let worktree = match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = std::fs::read_link(&full).ok()?;
                Some(CapturedWorktree::Symlink(
                    target.to_string_lossy().to_string(),
                ))
            }
            Ok(meta) if meta.is_file() => {
                let executable = executable_bit(&meta);
                let bytes = std::fs::read(&full).ok()?;
                Some(CapturedWorktree::File { bytes, executable })
            }
            // a path that does not exist has no worktree half; a captured
            // index entry (a staged deletion) restores the absence
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            _ => return None,
        };
        files.push(CapturedFile {
            path: path.clone(),
            worktree,
            index: index.get(path).cloned(),
        });
    }
    Some(DiscardCapture { files })
}

/// Restores a capture: the working-tree entries and every stage-0 index
/// entry it held. Returns whether every write succeeded.
pub async fn restore_discard(folder: &Path, capture: &DiscardCapture) -> bool {
    let mut ok = true;
    for file in &capture.files {
        let full = folder.join(&file.path);
        match &file.worktree {
            Some(CapturedWorktree::File { bytes, executable }) => {
                if let Some(parent) = full.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::write(&full, bytes).is_err() {
                    ok = false;
                    continue;
                }
                set_executable(&full, *executable);
            }
            Some(CapturedWorktree::Symlink(target)) => {
                let _ = std::fs::remove_file(&full);
                #[cfg(unix)]
                {
                    if std::os::unix::fs::symlink(target, &full).is_err() {
                        ok = false;
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = target;
                    ok = false;
                }
            }
            None => {
                let _ = std::fs::remove_file(&full);
            }
        }
        let outcome = match &file.index {
            Some((mode, sha)) => {
                let args = vec![
                    "update-index".to_string(),
                    "--add".to_string(),
                    "--cacheinfo".to_string(),
                    format!("{mode},{sha},{}", file.path),
                ];
                simple(folder, &args, LOCAL_WRITE_TIMEOUT).await
            }
            None => {
                let args = vec![
                    "update-index".to_string(),
                    "--force-remove".to_string(),
                    "--".to_string(),
                    file.path.clone(),
                ];
                simple(folder, &args, LOCAL_WRITE_TIMEOUT).await
            }
        };
        ok = ok && outcome.ok;
    }
    ok
}

/// The stage-0 entries of `git ls-files -s -z`, keyed by path as
/// (mode, blob sha). Unmerged stages are skipped: a capture never discards
/// inside a stopped merge.
fn parse_index_entries(stdout: &str) -> std::collections::HashMap<String, (String, String)> {
    let mut entries = std::collections::HashMap::new();
    for record in stdout.split('\0') {
        let Some((meta, path)) = record.split_once('\t') else {
            continue;
        };
        let mut parts = meta.split_whitespace();
        let (Some(mode), Some(sha), Some(stage)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if stage == "0" {
            entries.insert(path.to_string(), (mode.to_string(), sha.to_string()));
        }
    }
    entries
}

fn executable_bit(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn set_executable(path: &Path, executable: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mode = meta.permissions().mode();
            let mode = if executable {
                mode | 0o111
            } else {
                mode & !0o111
            };
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, executable);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sweep's command line fetches the default remote only, without
    /// tags; a folder the remote lookup cannot resolve keeps the plain
    /// fetch — whose `git` error the pass logs.
    #[test]
    fn fetch_args_fetch_the_default_remote_without_tags() {
        assert_eq!(
            fetch_args(Some("origin")),
            vec!["fetch", "--prune", "--no-tags", "origin"]
        );
        assert_eq!(fetch_args(None), vec!["fetch", "--prune"]);
    }

    /// A throwaway repository with one committed file, so the commit-shaped
    /// verbs have a tip to rewrite and a tree to park.
    ///
    /// The identity is written into the repository, not inherited: a plain
    /// `git commit` reads `user.name`/`user.email` from the *global* config,
    /// which lives under `$HOME`, and the suite runs in parallel with tests
    /// that park a scratch `HOME` (`crate::test_support::HOME_LOCK`). While
    /// that `HOME` is set, git finds no identity and every commit here fails
    /// — the flake this fixture closes. A repo-local config makes the child
    /// independent of the ambient environment.
    fn repo(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ws-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        {
            let mut config = repo.config().unwrap();
            config.set_str("user.name", "t").unwrap();
            config.set_str("user.email", "t@example.com").unwrap();
        }
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "first", &tree, &[])
            .unwrap();
        dir
    }

    fn run(folder: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(folder)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A repository stopped on one content conflict: `feature` wrote
    /// "feature", the checked-out branch wrote "main", both from "base".
    fn conflicted(name: &str) -> std::path::PathBuf {
        let dir = repo(name);
        // git2's init names the first branch after the machine's
        // init.defaultBranch; the fixture needs one known name to come back to
        run(&dir, &["branch", "-m", "main"]);
        run(&dir, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(dir.join("a.txt"), "feature\n").unwrap();
        run(&dir, &["commit", "-qam", "feature"]);
        run(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("a.txt"), "main\n").unwrap();
        run(&dir, &["commit", "-qam", "main"]);
        let status = std::process::Command::new("git")
            .args(["merge", "-q", "feature"])
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(!status.success(), "the merge must stop on a conflict");
        dir
    }

    /// `--amend` keeps the subject when the box is empty and rewrites it when
    /// the box carries text; both paths ride the same message file.
    #[tokio::test]
    async fn amend_rewrites_the_tip_message() {
        let dir = repo("amend");
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        run(&dir, &["add", "a.txt"]);

        let hash = amend_commit(&dir, "first, reworded").await.expect("amend");
        assert_eq!(hash.len(), 7);
        assert_eq!(
            last_commit_message(&dir).as_deref(),
            Some("first, reworded")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A commit git refuses (nothing staged, or a failing hook) must read as a
    /// failure, not as a commit with an empty hash: the caller would otherwise
    /// report success and Commit and Push would still push.
    #[tokio::test]
    async fn a_refused_commit_or_amend_returns_none() {
        let dir = repo("commit-refused");
        assert!(
            commit(&dir, "nothing to commit").await.is_none(),
            "nothing staged is not a commit"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let hook = dir.join(".git").join("hooks").join("pre-commit");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            std::fs::write(&hook, "#!/bin/sh\necho 'pre-commit refused' >&2\nexit 1\n").unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                commit(&dir, "hook refuses the commit").await.is_none(),
                "a failing pre-commit hook is not a commit"
            );
            assert!(
                amend_commit(&dir, "hook refuses the amend").await.is_none(),
                "a failing pre-commit hook is not an amend"
            );
            assert_eq!(
                last_commit_message(&dir).as_deref(),
                Some("first"),
                "the tip commit was left alone"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `reset --soft HEAD~1` puts the tip's changes back in the index, which
    /// is the whole promise of Undo: nothing is lost, everything is staged.
    #[tokio::test]
    async fn undo_returns_the_tip_to_the_index() {
        let dir = repo("undo");
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        run(&dir, &["add", "a.txt"]);
        assert!(commit(&dir, "second").await.is_some());

        let outcome = undo_last_commit(&dir).await;
        assert!(outcome.ok, "{:?}", outcome.error);
        assert_eq!(last_commit_message(&dir).as_deref(), Some("first"));

        // the undone change is staged, not gone
        let status = std::process::Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&status.stdout).trim(), "a.txt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The stash round trip: park the change, read it back off the list, pop
    /// it out, and the tree is dirty again with no entry left behind.
    #[tokio::test]
    async fn a_stash_reads_back_and_pops() {
        let dir = repo("stash");
        std::fs::write(dir.join("a.txt"), "one\nchanged\n").unwrap();

        let pushed = stash_push(&dir, "parked for later", false).await;
        assert!(pushed.ok, "{:?}", pushed.error);

        let entries = read::stash_entries(&dir);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].reference, "stash@{0}");
        assert_eq!(entries[0].message, "parked for later");

        let popped = stash_pop(&dir, &entries[0].hash).await;
        assert!(popped.ok, "{:?}", popped.error);
        assert!(
            read::stash_entries(&dir).is_empty(),
            "the pop drops the entry"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "one\nchanged\n",
            "the parked change is back in the working tree"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An empty message keeps git's own `WIP on <branch>` line; the list
    /// shows the base commit's subject as the title and keeps the branch
    /// beside it, which is what the sheet's rows read.
    #[tokio::test]
    async fn a_stash_without_a_message_reads_as_its_base_subject_and_branch() {
        let dir = repo("stash-default");
        std::fs::write(dir.join("a.txt"), "one\nchanged\n").unwrap();

        assert!(stash_push(&dir, "", false).await.ok);
        let entries = read::stash_entries(&dir);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].message, "first",
            "the base commit subject is the title"
        );
        assert!(entries[0].branch.is_some(), "the stash records its branch");
        assert_eq!(entries[0].hash.len(), 40, "the entry carries the stash OID");

        let dropped = stash_drop(&dir, &entries[0].hash).await;
        assert!(dropped.ok, "{:?}", dropped.error);
        assert!(read::stash_entries(&dir).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Apply writes the entry into the tree and keeps it in the list; pop is
    /// tested above. The entry is addressed by its commit id, which stays
    /// stable while its reflog index moves.
    #[tokio::test]
    async fn stash_apply_keeps_the_entry_and_restores_the_worktree() {
        let dir = repo("stash-apply");
        std::fs::write(dir.join("a.txt"), "one\nchanged\n").unwrap();

        assert!(stash_push(&dir, "apply me", false).await.ok);
        let entries = read::stash_entries(&dir);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "one\n",
            "push restored the base content"
        );

        let applied = stash_apply(&dir, &entries[0].hash).await;
        assert!(applied.ok, "{:?}", applied.error);
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "one\nchanged\n",
            "apply brings the parked change back"
        );
        assert_eq!(
            read::stash_entries(&dir).len(),
            1,
            "apply keeps the entry in the list"
        );

        let dropped = stash_drop(&dir, &entries[0].hash).await;
        assert!(dropped.ok, "{:?}", dropped.error);
        assert!(read::stash_entries(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A conflicting apply is a failure with a readable conflict line and the
    /// unmerged path, not a silent success: git writes CONFLICT to stdout and
    /// leaves stderr empty (with rerere off), while the entry stays listed.
    #[tokio::test]
    async fn a_conflicting_stash_apply_reports_the_conflict_and_keeps_the_entry() {
        let dir = repo("stash-apply-conflict");
        std::fs::write(dir.join("a.txt"), "one\nstashed\n").unwrap();
        assert!(stash_push(&dir, "conflicting", false).await.ok);

        std::fs::write(dir.join("a.txt"), "one\nlocal\n").unwrap();
        run(&dir, &["commit", "-am", "local"]);

        let entries = read::stash_entries(&dir);
        let applied = stash_apply(&dir, &entries[0].hash).await;
        assert!(!applied.ok, "the conflict is not a clean apply");
        assert!(
            applied
                .error
                .as_deref()
                .is_some_and(|error| error.contains("CONFLICT") && error.contains("a.txt")),
            "stderr was empty; stdout carries the conflict line: {:?}",
            applied.error
        );
        assert_eq!(applied.conflicts, vec!["a.txt".to_string()]);
        assert_eq!(
            read::stash_entries(&dir).len(),
            1,
            "a conflicted apply keeps the entry"
        );
        assert_eq!(
            crate::git::merge::unmerged_paths(&dir),
            vec!["a.txt".to_string()],
            "the index carries the conflict for the resolver"
        );
        let probe = read::probe(&dir).expect("probe");
        assert_eq!(probe.merge, None, "stash apply stops no operation");
        assert!(
            probe.conflicts,
            "the probe reports the unmerged index without a stopped operation"
        );
        // staging the resolved path ends the conflict session
        run(&dir, &["add", "a.txt"]);
        let probe = read::probe(&dir).expect("probe");
        assert!(!probe.conflicts);
        assert!(crate::git::merge::session(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pop follows the same rule: a conflict keeps the entry and reports the
    /// unmerged paths instead of dropping the stash.
    #[tokio::test]
    async fn a_conflicting_stash_pop_reports_the_conflict_and_keeps_the_entry() {
        let dir = repo("stash-pop-conflict");
        std::fs::write(dir.join("a.txt"), "one\nstashed\n").unwrap();
        assert!(stash_push(&dir, "conflicting", false).await.ok);

        std::fs::write(dir.join("a.txt"), "one\nlocal\n").unwrap();
        run(&dir, &["commit", "-am", "local"]);

        let entries = read::stash_entries(&dir);
        let popped = stash_pop(&dir, &entries[0].hash).await;
        assert!(!popped.ok, "the conflict is not a clean pop");
        assert!(
            popped
                .error
                .as_deref()
                .is_some_and(|error| error.contains("CONFLICT") && error.contains("a.txt")),
            "{:?}",
            popped.error
        );
        assert_eq!(popped.conflicts, vec!["a.txt".to_string()]);
        assert_eq!(
            read::stash_entries(&dir).len(),
            1,
            "a conflicted pop keeps the entry"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An untracked file in the way fails before git touches the index: there
    /// is no conflict session to open, only an honest error and an intact stash.
    #[tokio::test]
    async fn a_stash_blocked_by_an_existing_untracked_file_has_no_conflict_session() {
        let dir = repo("stash-untracked-collision");
        std::fs::write(dir.join("new.txt"), "stashed\n").unwrap();
        assert!(stash_push(&dir, "with untracked", true).await.ok);

        std::fs::write(dir.join("new.txt"), "local\n").unwrap();
        let entries = read::stash_entries(&dir);
        let applied = stash_apply(&dir, &entries[0].hash).await;
        assert!(!applied.ok, "the collision is not a clean apply");
        assert!(
            applied
                .error
                .as_deref()
                .is_some_and(|error| error.contains("untracked")),
            "the refusal says what git refused: {:?}",
            applied.error
        );
        assert!(
            applied.conflicts.is_empty(),
            "an untracked collision leaves no unmerged index: {:?}",
            applied.conflicts
        );
        assert!(
            crate::git::merge::session(&dir).is_none(),
            "no conflict session exists for a refusal that never touched the index"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("new.txt")).unwrap(),
            "local\n",
            "the existing file is untouched"
        );
        assert_eq!(read::stash_entries(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Untracked files join the stash only with `-u`. A push that created no
    /// entry must fail instead of reporting success; a missing id must not
    /// silently target another entry.
    #[tokio::test]
    async fn untracked_files_join_only_when_requested() {
        let dir = repo("stash-untracked");
        std::fs::write(dir.join("new.txt"), "fresh\n").unwrap();

        let no_op = stash_push(&dir, "only untracked", false).await;
        assert!(!no_op.ok, "nothing tracked changed, so no stash is created");
        assert!(
            no_op
                .error
                .as_deref()
                .is_some_and(|error| error.contains("no local changes")),
            "{:?}",
            no_op.error
        );
        assert!(read::stash_entries(&dir).is_empty());

        let pushed = stash_push(&dir, "only untracked", true).await;
        assert!(pushed.ok, "{:?}", pushed.error);
        let entries = read::stash_entries(&dir);
        assert_eq!(entries.len(), 1);
        let details = read::stash_details(&dir, &entries[0].hash).expect("stash detail");
        assert!(
            details
                .files
                .iter()
                .any(|file| file.path == "new.txt" && file.status_code == "A"),
            "the untracked file rides the third parent: {:?}",
            details.files
        );

        let missing = "0000000000000000000000000000000000000000";
        for outcome in [
            stash_apply(&dir, missing).await,
            stash_pop(&dir, missing).await,
            stash_drop(&dir, missing).await,
        ] {
            assert!(!outcome.ok, "an unknown id cannot be targeted");
            assert!(
                outcome
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("no longer on the list")),
                "{:?}",
                outcome.error
            );
        }
        assert_eq!(read::stash_entries(&dir).len(), 1, "nothing was removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--staged` parks only the index: the unstaged worktree edit and the
    /// untracked file both stay put, and the staged file returns to HEAD.
    #[tokio::test]
    async fn staged_only_stash_parks_just_the_index() {
        let dir = repo("stash-staged-only");
        std::fs::write(dir.join("b.txt"), "base\n").unwrap();
        run(&dir, &["add", "b.txt"]);
        run(&dir, &["commit", "-qm", "second"]);

        std::fs::write(dir.join("a.txt"), "staged\n").unwrap();
        run(&dir, &["add", "a.txt"]);
        std::fs::write(dir.join("b.txt"), "worktree\n").unwrap();
        std::fs::write(dir.join("new.txt"), "untracked\n").unwrap();

        let pushed = stash_push_scoped(&dir, "staged only", StashScope::StagedOnly, true).await;
        assert!(pushed.ok, "{:?}", pushed.error);
        let entries = read::stash_entries(&dir);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].message, "staged only");
        let details = read::stash_details(&dir, &entries[0].hash).expect("stash detail");
        assert_eq!(
            details
                .files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            vec!["a.txt"],
            "only the staged file is parked"
        );
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).unwrap(),
            "worktree\n",
            "the unstaged edit stays in the tree"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("new.txt")).unwrap(),
            "untracked\n",
            "untracked files never enter a staged-only stash"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Continue finishes the operation git had stopped: the staged resolution
    /// becomes the merge commit, and nothing is left stopped.
    #[tokio::test]
    async fn continue_finishes_the_stopped_merge() {
        let dir = conflicted("continue");
        std::fs::write(dir.join("a.txt"), "resolved\n").unwrap();
        run(&dir, &["add", "a.txt"]);

        let outcome = continue_operation(&dir, MergeOperation::Merge).await;
        assert!(outcome.ok, "{:?}", outcome.error);
        assert!(
            crate::git::merge::session(&dir).is_none(),
            "the operation is no longer stopped"
        );
        let message = last_commit_message(&dir).expect("a merge commit");
        assert!(
            message.starts_with("Merge branch 'feature'"),
            "git's own merge message is kept: {message:?}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "resolved\n",
            "the resolved text is what the merge committed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A continue with unmerged paths left is a refusal, not a half commit:
    /// git says what is missing and the operation stays stopped.
    #[tokio::test]
    async fn continue_refuses_while_paths_are_unmerged() {
        let dir = conflicted("continue-unmerged");

        let outcome = continue_operation(&dir, MergeOperation::Merge).await;
        assert!(!outcome.ok, "an unresolved index cannot commit");
        assert!(
            crate::git::merge::session(&dir).is_some(),
            "the merge is still stopped"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Abort puts the branch back on its own last commit: the conflict text
    /// is gone from the worktree and the index has nothing unmerged.
    #[tokio::test]
    async fn abort_puts_the_branch_back() {
        let dir = conflicted("abort");

        let outcome = abort_operation(&dir, MergeOperation::Merge).await;
        assert!(outcome.ok, "{:?}", outcome.error);
        assert!(crate::git::merge::session(&dir).is_none());
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "main\n",
            "the branch is back on its own commit"
        );
        assert_eq!(last_commit_message(&dir).as_deref(), Some("main"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_would_be_overwritten_error_keeps_the_file_list() {
        let stderr = "error: Your local changes to the following files would be overwritten by merge:\n\t.gitignore\n\tREADME.md\nPlease commit your changes or stash them before you merge.\nAborting\n";
        let summary = summarize_sync_error(stderr).expect("the error line");
        assert!(
            summary.starts_with("error: Your local changes"),
            "{summary}"
        );
        assert!(summary.contains("\t.gitignore"), "{summary}");
        assert!(summary.contains("\tREADME.md"), "{summary}");
        assert!(!summary.contains("Aborting"), "{summary}");

        // an ordinary failure still summarizes to its actionable line
        assert_eq!(
            summarize_sync_error("From origin\nfatal: unable to access\n"),
            Some("fatal: unable to access".to_string())
        );
    }

    /// The timeout classes stay ordered and pinned: quick metadata calls are
    /// short, sync transfers get their own bound, and long local writes get
    /// enough room that a large index/worktree update is not killed early.
    #[test]
    fn timeout_classes_keep_long_local_writes_on_a_larger_bound() {
        assert_eq!(PROCESS_TIMEOUT, Duration::from_secs(30));
        assert_eq!(SYNC_TIMEOUT, Duration::from_secs(300));
        assert_eq!(LOCAL_WRITE_TIMEOUT, Duration::from_secs(600));
        assert!(PROCESS_TIMEOUT < SYNC_TIMEOUT);
        assert!(SYNC_TIMEOUT < LOCAL_WRITE_TIMEOUT);
    }

    fn stopped_result(timed_out: bool, cancelled: bool, stderr: &str) -> process::ProcessRunResult {
        process::ProcessRunResult {
            exit_code: None,
            stdout: String::new(),
            stderr: stderr.to_string(),
            timed_out,
            cancelled,
            truncated: false,
            incomplete: false,
        }
    }

    /// A timed-out or cancelled write still fails distinctively, and the
    /// first actionable stderr line written before the stop survives in the
    /// reported error instead of disappearing with the old empty-output path.
    #[test]
    fn a_stopped_write_reports_its_reason_and_actionable_stderr() {
        let timed_out = GitOutcome::from(&stopped_result(
            true,
            false,
            "From origin\nfatal: unable to write new index file\n",
        ));
        assert!(!timed_out.ok);
        assert_eq!(
            timed_out.error.as_deref(),
            Some("timed out: fatal: unable to write new index file")
        );

        let cancelled = GitOutcome::from(&stopped_result(
            false,
            true,
            "error: interrupted while staging\n",
        ));
        assert!(!cancelled.ok);
        assert_eq!(
            cancelled.error.as_deref(),
            Some("cancelled: error: interrupted while staging")
        );

        // with no stderr the reason still stands on its own
        assert_eq!(
            GitOutcome::from(&stopped_result(true, false, ""))
                .error
                .as_deref(),
            Some("timed out")
        );
        assert_eq!(
            GitOutcome::from(&stopped_result(false, true, "  \n"))
                .error
                .as_deref(),
            Some("cancelled")
        );
    }

    /// git writes stash-apply conflicts to stdout and can leave stderr empty
    /// (or holding only rerere's note). A failed run must read both streams
    /// and never pair ok:false with error:None.
    #[test]
    fn a_failed_run_reads_the_conflict_line_from_stdout() {
        let result = process::ProcessRunResult {
            exit_code: Some(1),
            stdout:
                "Auto-merging a.txt\nCONFLICT (content): Merge conflict in a.txt\nOn branch main\n"
                    .into(),
            stderr: "Recorded preimage for 'a.txt'\n".into(),
            timed_out: false,
            cancelled: false,
            truncated: false,
            incomplete: false,
        };
        let outcome = GitOutcome::from(&result);
        assert!(!outcome.ok);
        assert_eq!(
            outcome.error.as_deref(),
            Some("CONFLICT (content): Merge conflict in a.txt"),
            "the actionable stdout line beats the rerere note"
        );

        let bare = process::ProcessRunResult {
            exit_code: Some(2),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            cancelled: false,
            truncated: false,
            incomplete: false,
        };
        let outcome = GitOutcome::from(&bare);
        assert!(!outcome.ok);
        assert_eq!(
            outcome.error.as_deref(),
            Some("git exited with code 2"),
            "a silent failure still says why it failed"
        );
    }

    /// A timeout or cancel is a failure even when the repository is still
    /// stopped in the merge/rebase the command was working on: the stopped
    /// state is what the killed command left behind, not a finished
    /// operation.
    #[test]
    fn a_stopped_merge_verb_never_reports_success_while_the_repository_is_stopped() {
        let dir = conflicted("merge-timeout");
        assert!(merge_stopped(&dir), "the fixture is a stopped merge");

        for (result, reason) in [
            (stopped_result(true, false, ""), "timed out"),
            (stopped_result(false, true, ""), "cancelled"),
        ] {
            let outcome = merge_outcome(&result, &dir);
            assert!(!outcome.ok, "a stopped verb is not a finished merge");
            assert_eq!(outcome.error.as_deref(), Some(reason));
        }

        // A normal conflict stop is still a state, not a failure.
        let stopped = process::ProcessRunResult {
            exit_code: Some(1),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            cancelled: false,
            truncated: false,
            incomplete: false,
        };
        assert!(
            merge_outcome(&stopped, &dir).ok,
            "a conflicted merge that exited normally is a stopped state"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A discard capture puts back every shape the undo promises: an
    /// unstaged edit, an untracked file, and a partially staged file's
    /// working tree and index.
    #[tokio::test]
    async fn discarding_captures_and_undoes_the_working_tree_and_index() {
        let dir = repo("discard-undo");
        std::fs::write(dir.join("a.txt"), "unstaged\n").unwrap();
        std::fs::write(dir.join("b.txt"), "base\n").unwrap();
        run(&dir, &["add", "b.txt"]);
        run(&dir, &["commit", "-qm", "b base"]);
        std::fs::write(dir.join("b.txt"), "staged\n").unwrap();
        run(&dir, &["add", "b.txt"]);
        std::fs::write(dir.join("b.txt"), "worktree\n").unwrap();
        std::fs::write(dir.join("c.txt"), "untracked\n").unwrap();

        let paths = vec![
            "a.txt".to_string(),
            "b.txt".to_string(),
            "c.txt".to_string(),
        ];
        let capture = capture_discard(&dir, &paths).await.expect("capture");

        // the unstaged discard clears a and c; b keeps its index
        assert!(discard_paths(&dir, &paths, false).await);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
        assert!(!dir.join("c.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).unwrap(),
            "staged\n"
        );

        assert!(restore_discard(&dir, &capture).await);
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "unstaged\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("c.txt")).unwrap(),
            "untracked\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).unwrap(),
            "worktree\n"
        );
        let out = std::process::Command::new("git")
            .args(["show", ":b.txt"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "staged\n",
            "the index keeps the partially staged blob"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A staged discard returns the file to HEAD; undoing it restores both
    /// the worktree text and the staged index blob.
    #[tokio::test]
    async fn undo_restores_a_staged_discard() {
        let dir = repo("discard-staged");
        std::fs::write(dir.join("b.txt"), "base\n").unwrap();
        run(&dir, &["add", "b.txt"]);
        run(&dir, &["commit", "-qm", "b base"]);
        std::fs::write(dir.join("b.txt"), "staged\n").unwrap();
        run(&dir, &["add", "b.txt"]);
        std::fs::write(dir.join("b.txt"), "worktree\n").unwrap();

        let paths = vec!["b.txt".to_string()];
        let capture = capture_discard(&dir, &paths).await.expect("capture");
        assert!(discard_file(&dir, "b.txt", true).await);
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).unwrap(),
            "base\n"
        );
        assert!(restore_discard(&dir, &capture).await);
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).unwrap(),
            "worktree\n"
        );
        let out = std::process::Command::new("git")
            .args(["show", ":b.txt"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "staged\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_args_narrow_to_the_upstream_branch() {
        let upstream = read::PullUpstream {
            remote: "origin".into(),
            branch: "release/main".into(),
        };
        assert_eq!(
            pull_recovery_args(&upstream),
            vec!["pull", "--no-tags", "origin", "refs/heads/release/main"]
        );
        assert_eq!(
            fetch_recovery_args(&upstream),
            vec![
                "fetch",
                "--prune",
                "--no-tags",
                "origin",
                "+refs/heads/release/main:refs/remotes/origin/release/main"
            ]
        );
    }

    #[test]
    fn case_colliding_remote_refs_recognises_git_refusals() {
        let first_line = GitOutcome::failed(
            "error: You're on a case-insensitive filesystem, and the remote you are",
        );
        assert!(case_colliding_remote_refs(&first_line));
        let per_ref = GitOutcome::failed(
            "error: fetching ref refs/heads/foo failed: reference conflict due to case-insensitive filesystem",
        );
        assert!(case_colliding_remote_refs(&per_ref));
        assert!(!case_colliding_remote_refs(&GitOutcome::failed(
            "error: could not read from remote"
        )));
        assert!(!case_colliding_remote_refs(&GitOutcome::success()));
        // a different refusal that merely mentions a case-insensitive
        // filesystem is not a narrowed-fetch candidate
        assert!(!case_colliding_remote_refs(&GitOutcome::failed(
            "error: paths differ only in case on a case-insensitive filesystem"
        )));
    }

    #[cfg(unix)]
    fn git_head(dir: &Path, rev: &str) -> String {
        let out = std::process::Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "rev-parse {rev}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A bare remote holding `main` plus the case-colliding branches `foo`
    /// and `Foo`, a local clone tracking `origin/main`, and the seed repo.
    /// Only a case-sensitive filesystem can hold the colliding pair, so the
    /// fixture and its tests are Unix-only.
    #[cfg(unix)]
    fn case_colliding_remote(
        name: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let base =
            std::env::temp_dir().join(format!("ws-cli-case-refs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let remote = base.join("remote.git");
        let seed = base.join("seed");
        let local = base.join("local");
        std::fs::create_dir_all(&seed).unwrap();
        run(&base, &["init", "-q", "--bare", remote.to_str().unwrap()]);
        run(&seed, &["init", "-q"]);
        run(&seed, &["config", "user.name", "t"]);
        run(&seed, &["config", "user.email", "t@example.com"]);
        std::fs::write(seed.join("a.txt"), "one\n").unwrap();
        run(&seed, &["add", "a.txt"]);
        run(&seed, &["commit", "-qm", "one"]);
        run(&seed, &["branch", "-m", "main"]);
        run(&seed, &["branch", "foo"]);
        run(&seed, &["branch", "Foo"]);
        run(
            &seed,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        run(&seed, &["push", "-q", "origin", "main", "foo", "Foo"]);
        run(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        run(
            &base,
            &[
                "clone",
                "-q",
                remote.to_str().unwrap(),
                local.to_str().unwrap(),
            ],
        );
        run(&local, &["config", "user.name", "t"]);
        run(&local, &["config", "user.email", "t@example.com"]);
        (base, seed, local)
    }

    /// Advances `main` on the fixture's seed repo and pushes it.
    #[cfg(unix)]
    fn advance_remote_main(seed: &Path, text: &str) {
        run(seed, &["checkout", "-q", "main"]);
        std::fs::write(seed.join("a.txt"), text).unwrap();
        run(seed, &["commit", "-qam", "advance"]);
        run(seed, &["push", "-q", "origin", "main"]);
    }

    /// A `git` stand-in that refuses one exact command line with the
    /// case-insensitive ref-store error and delegates every other call to the
    /// real git, recording each invocation.
    #[cfg(unix)]
    fn fake_git(dir: &Path, log: &Path, intercept: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-git");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$*\" = '{}' ]; then\n  printf '%s\\n' \"error: You're on a case-insensitive filesystem, and the remote you are\" >&2\n  printf '%s\\n' \"trying to fetch from has references that only differ in casing. It\" >&2\n  exit 1\nfi\nexec git \"$@\"\n",
            log.display(),
            intercept
        );
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// The first `git pull` fails with git's case-insensitive ref refusal;
    /// the retry fetches only the upstream branch, updates its tracking ref
    /// and merges it, leaving the colliding remote-tracking refs untouched.
    #[cfg(unix)]
    #[tokio::test]
    async fn pull_retries_with_only_the_upstream_branch_after_a_case_refusal() {
        let (base, seed, local) = case_colliding_remote("pull");
        advance_remote_main(&seed, "two\n");
        let remote_main = git_head(&seed, "refs/heads/main");
        let remote_foo = git_head(&seed, "refs/heads/foo");
        let log = base.join("calls.log");
        let git = fake_git(&base, &log, "pull");

        let outcome = pull_with(git.to_str().unwrap(), &local).await;
        assert!(outcome.ok, "pull recovers: {:?}", outcome.error);
        assert_eq!(
            std::fs::read_to_string(local.join("a.txt")).unwrap(),
            "two\n"
        );
        assert_eq!(git_head(&local, "HEAD"), remote_main);
        assert_eq!(git_head(&local, "refs/remotes/origin/main"), remote_main);
        assert_eq!(git_head(&local, "refs/remotes/origin/foo"), remote_foo);
        assert_eq!(git_head(&local, "refs/remotes/origin/Foo"), remote_foo);
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            calls.lines().collect::<Vec<_>>(),
            vec!["pull", "pull --no-tags origin refs/heads/main"]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The full fetch is refused the same way; the retry refreshes only the
    /// checked-out branch's remote-tracking ref and leaves the worktree alone.
    #[cfg(unix)]
    #[tokio::test]
    async fn fetch_retries_with_only_the_upstream_branch_after_a_case_refusal() {
        let (base, seed, local) = case_colliding_remote("fetch");
        advance_remote_main(&seed, "two\n");
        let remote_main = git_head(&seed, "refs/heads/main");
        let remote_foo = git_head(&seed, "refs/heads/foo");
        let log = base.join("calls.log");
        let git = fake_git(&base, &log, "fetch --prune --no-tags origin");

        let outcome = fetch_with(git.to_str().unwrap(), &local).await;
        assert!(outcome.ok, "fetch recovers: {:?}", outcome.error);
        assert_eq!(git_head(&local, "refs/remotes/origin/main"), remote_main);
        assert_eq!(git_head(&local, "refs/remotes/origin/foo"), remote_foo);
        assert_eq!(
            std::fs::read_to_string(local.join("a.txt")).unwrap(),
            "one\n",
            "fetch does not touch the worktree"
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            calls.lines().collect::<Vec<_>>(),
            vec![
                "fetch --prune --no-tags origin",
                "fetch --prune --no-tags origin +refs/heads/main:refs/remotes/origin/main",
            ]
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
