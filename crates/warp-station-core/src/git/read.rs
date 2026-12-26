//! The in-process git read layer behind the status service: status probes,
//! change snapshots, branches, diffs, history — one repository handle per
//! operation, no shared state, no index locks, so reads never interfere with
//! the user's own git operations. Every failure maps to None/empty results.

use crate::git::merge::MergeOperation;
use crate::model::*;
use chrono::{DateTime, Local, TimeZone as _};
use git2::{Repository, Status, StatusOptions};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Read cap for one file's patch row (commit detail and the expandable rows).
pub const FILE_PATCH_READ_CAP: usize = 64 * 1024;

/// Read cap for a commit-detail message body.
pub const COMMIT_BODY_READ_CAP: usize = 16 * 1024;

/// Prompt cap for the commit-message wand's staged patch head.
pub const COMMIT_PROMPT_PATCH_CAP: usize = 8000;

/// Upper bound on commits visited when computing unpushed hashes. History
/// lists at most 200 commits, so the first 2,000 commits reachable from the
/// local tips cover the visible rows; unpushed history deeper than the cap is
/// left unflagged instead of walking an unbounded revwalk.
pub const UNPUSHED_WALK_CAP: usize = 2000;

/// Upper bound on commits examined for one day's activity. Commit timestamps
/// are not monotonic across merges, rebases or clock skew, so the walk cannot
/// stop early when it sees an older commit; instead it keeps this fixed bound
/// and only builds a diff for commits whose date is the target day.
const MAX_DAY_SCAN_COMMITS: usize = 2000;

/// Per-commit file entries fed to the daily-summary prompt. Line stats are
/// computed only for these leading deltas; the rest of the commit's files are
/// never patched and are not listed.
const MAX_DAY_COMMIT_FILE_ENTRIES: usize = 40;

const PATCH_TRUNCATION_SUFFIX: &str = "\n… (patch truncated)";

// Test-only probe counters so the bounds tests can assert that skipped rows
// and non-matching days do no patch/diff work without relying on timing.
// They are per-thread because Rust runs unit tests in parallel.
#[cfg(test)]
thread_local! {
    static PATCH_LINE_STAT_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DAY_DIFF_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_patch_line_stat_work() {
    PATCH_LINE_STAT_WORK.with(|count| count.set(count.get() + 1));
}

#[cfg(not(test))]
#[inline]
fn note_patch_line_stat_work() {}

#[cfg(test)]
fn take_patch_line_stat_work() -> usize {
    PATCH_LINE_STAT_WORK.with(|count| count.replace(0))
}

#[cfg(test)]
fn note_day_diff_work() {
    DAY_DIFF_WORK.with(|count| count.set(count.get() + 1));
}

#[cfg(not(test))]
#[inline]
fn note_day_diff_work() {}

#[cfg(test)]
fn take_day_diff_work() -> usize {
    DAY_DIFF_WORK.with(|count| count.replace(0))
}

/// One repo's status probe: branch, change count, ahead/behind vs the upstream
/// as of the last fetch, the last commit's committer time, whether any remote
/// is configured, whether the current branch has a remote-tracking
/// counterpart (the publish affordance's gate), the GitHub page its `origin`
/// remote names, and the stopped operation when one is in progress.
#[derive(Clone, Debug, Default)]
pub struct Probe {
    pub branch_name: Option<String>,
    pub modified_count: u32,
    pub ahead_count: u32,
    pub behind_count: u32,
    pub last_commit_at: Option<DateTime<Local>>,
    pub has_remote: bool,
    pub branch_on_remote: bool,
    pub github_web_url: Option<String>,
    /// The merge-shaped operation the repository is stopped in, if any: the
    /// Merge rail item and page read this without loading a full session.
    pub merge: Option<MergeOperation>,
    /// Whether the index still has unmerged paths, whatever the operation
    /// state: a conflicting stash apply leaves state Clean with an unmerged
    /// index, and the Conflicts rail must still see it without loading files.
    pub conflicts: bool,
    /// Linked worktrees on this repository, its own checkout excluded.
    pub worktree_count: u32,
}

pub fn probe(folder: &Path) -> Option<Probe> {
    with_repo(folder, |repo| {
        let mut opts = StatusOptions::new();
        status_options(&mut opts);
        let statuses = repo.statuses(Some(&mut opts)).ok()?;
        probe_from_statuses(repo, &statuses)
    })
    .flatten()
}

/// The status walk is already done: build the row probe from it, so the
/// combined workspace read does not scan the same repository twice.
fn probe_from_statuses(repo: &Repository, statuses: &git2::Statuses<'_>) -> Option<Probe> {
    let modified = statuses.len() as u32;
    let conflicts = statuses
        .iter()
        .any(|entry| entry.status().contains(git2::Status::CONFLICTED));

    let head = repo.find_reference("HEAD").ok()?;
    // git2 returns Ok(None) for a direct (detached) HEAD; `is_err()`
    // would miss it and report the literal "HEAD"
    let detached = head.symbolic_target().ok().flatten().is_none();
    let resolved = head.resolve().ok()?;
    let branch_name = if detached {
        "(detached)".to_string()
    } else {
        resolved.shorthand().ok().unwrap_or("HEAD").to_string()
    };

    let remotes: Vec<String> = repo
        .remotes()
        .map(|r| {
            r.iter()
                .filter_map(|name| name.ok().flatten().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let has_remote = !remotes.is_empty();
    let branch_on_remote = has_remote
        && !detached
        && repo
            .branches(Some(git2::BranchType::Remote))
            .ok()
            .is_some_and(|mut branches| {
                branches.any(|b| {
                    let Ok((b, _)) = b else { return false };
                    let Some(name) = b.name().ok().flatten() else {
                        return false;
                    };
                    // A remote-tracking branch is named `<remote>/<branch>`;
                    // compare the whole remainder so local `main` is not
                    // published by an unrelated `origin/release/main`.
                    remotes.iter().any(|remote| {
                        name.strip_prefix(remote)
                            .and_then(|rest| rest.strip_prefix('/'))
                            .is_some_and(|branch| branch == branch_name)
                    })
                })
            });

    let (ahead, behind) = if detached {
        (0, 0)
    } else {
        ahead_behind(repo, &resolved)
    };

    let github_web_url = repo
        .find_remote("origin")
        .ok()
        .and_then(|remote| remote.url().ok().and_then(github_web_url_from_remote));
    // libgit2 lists the linked worktrees from the common git dir; the main
    // checkout is not an entry there, so the count matches the Worktrees tab
    let worktree_count = repo
        .worktrees()
        .map(|worktrees| worktrees.len() as u32)
        .unwrap_or(0);

    Some(Probe {
        branch_name: Some(branch_name),
        modified_count: modified,
        ahead_count: ahead,
        behind_count: behind,
        last_commit_at: resolved.peel_to_commit().ok().map(|c| to_local(c.time())),
        has_remote,
        branch_on_remote,
        github_web_url,
        // the operation, not the unmerged index: once every path is
        // staged the operation is still stopped and only Continue or
        // Abort ends it, so the Merge page has to stay reachable
        merge: MergeOperation::of_state(repo.state()),
        conflicts,
        worktree_count,
    })
}

/// A repository's GitHub web page, derived from its `remote.origin.url`.
///
/// Accepts the shapes a clone hands out: the scp-style
/// `git@github.com:owner/repo.git`, an `https://` or `ssh://` URL with the
/// same `owner/repo` path, either with a trailing `.git` or `/`. Any other
/// host — an Azure DevOps remote, say — yields `None` rather than a guessed
/// page, and so does a path that is not exactly two segments.
pub fn github_web_url_from_remote(remote: &str) -> Option<String> {
    let (host, path) = split_remote(remote.trim())?;
    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    // the clone URL's decorative tail: `.git` and/or a trailing slash
    let path = path.trim_end_matches('/');
    let path = path
        .strip_suffix(".git")
        .or_else(|| path.strip_suffix(".GIT"))
        .unwrap_or(path)
        .trim_end_matches('/');
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    let owner = segments.next()?;
    let repo = segments.next()?;
    if segments.next().is_some() {
        return None;
    }
    let valid = |part: &str| {
        part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid(owner) || !valid(repo) {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}"))
}

/// Splits a git remote into its host and path: URL forms on `://`, the
/// scp-style `[user@]host:path` otherwise. A scheme or path shape the parser
/// does not know yields `None`.
fn split_remote(remote: &str) -> Option<(&str, &str)> {
    if remote.is_empty() || remote.contains(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = remote.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "ssh" | "git"
        ) {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        // a URL authority may carry a user and a port; neither names the page
        let host = authority.rsplit('@').next()?.split(':').next()?;
        return Some((host, path));
    }
    let (authority, path) = remote.split_once(':')?;
    // a slash in the authority half is a local path or an unknown scheme
    if authority.contains('/') {
        return None;
    }
    let host = authority.rsplit('@').next()?;
    Some((host, path))
}

/// Ahead/behind of the branch against its upstream, as of the last fetch.
fn ahead_behind(repo: &Repository, reference: &git2::Reference<'_>) -> (u32, u32) {
    let Some(local_oid) = reference.target() else {
        return (0, 0);
    };
    let Some(branch_ref) = reference.name().ok() else {
        return (0, 0);
    };
    let upstream_ref = match repo.branch_upstream_name(branch_ref) {
        Ok(buf) => match buf.as_str().ok().filter(|s| !s.is_empty()) {
            Some(name) => name.to_string(),
            None => return (0, 0),
        },
        Err(_) => return (0, 0),
    };
    let Some(upstream_oid) = repo
        .find_reference(&upstream_ref)
        .ok()
        .and_then(|r| r.target())
    else {
        return (0, 0);
    };
    repo.graph_ahead_behind(local_oid, upstream_oid)
        .map(|(ahead, behind)| (ahead as u32, behind as u32))
        .unwrap_or((0, 0))
}

/// The Changes tab's shared snapshot: status entries shaped for both views
/// plus the per-side numstat maps. An empty status short-circuits without the
/// diff probes.
pub fn change_snapshot(folder: &Path) -> Option<GitChangeSnapshot> {
    with_repo(folder, |repo| {
        let mut opts = StatusOptions::new();
        status_options(&mut opts);
        let statuses = repo.statuses(Some(&mut opts)).ok()?;
        change_snapshot_from_statuses(repo, &statuses)
    })
    .flatten()
}

fn change_snapshot_from_statuses(
    repo: &Repository,
    statuses: &git2::Statuses<'_>,
) -> Option<GitChangeSnapshot> {
    let mut snapshot = GitChangeSnapshot::default();
    if statuses.is_empty() {
        return Some(snapshot);
    }
    // Per-side sizes while shaping the rows: each side earns its line
    // counts on its own (a ten-file index under a 10k-file worktree still
    // shows gutters), and past the cap the counts are decoration — see
    // MAX_EAGER_COUNTS. Building the diff is most of it: with untracked
    // content libgit2 reads every untracked file to count it.
    let mut index_side = 0usize;
    let mut worktree_side = 0usize;
    for entry in statuses.iter() {
        let state = entry.status();
        if state.intersects(
            git2::Status::INDEX_NEW
                | git2::Status::INDEX_MODIFIED
                | git2::Status::INDEX_DELETED
                | git2::Status::INDEX_RENAMED
                | git2::Status::INDEX_TYPECHANGE,
        ) {
            index_side += 1;
        }
        if state.intersects(
            git2::Status::WT_NEW
                | git2::Status::WT_MODIFIED
                | git2::Status::WT_DELETED
                | git2::Status::WT_RENAMED
                | git2::Status::WT_TYPECHANGE
                | git2::Status::CONFLICTED,
        ) {
            worktree_side += 1;
        }
        describe_status_entry(entry, &mut snapshot);
    }

    // Worktree diff = index vs worktree (git diff); cached = HEAD vs index
    // (git diff --cached). Untracked rows join the worktree side so their
    // gutters carry the file's line count, like the staged view's.
    let index = repo.index().ok()?;
    if worktree_side <= MAX_EAGER_COUNTS {
        let mut diff_opts = diff_options(repo);
        diff_opts
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .show_untracked_content(true);
        if let Ok(mut diff) = repo.diff_index_to_workdir(Some(&index), Some(&mut diff_opts)) {
            let _ = find_renames(&mut diff);
            snapshot.worktree_counts = numstat_counts(&diff);
        }
    }

    if index_side <= MAX_EAGER_COUNTS {
        let head_tree = head_tree(repo);
        let mut diff_opts = diff_options(repo);
        if let Ok(mut diff) =
            repo.diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut diff_opts))
        {
            let _ = find_renames(&mut diff);
            snapshot.cached_counts = numstat_counts(&diff);
        }
    }
    Some(snapshot)
}

/// The combined workspace read: one status walk feeds both the row probe and
/// the Changes snapshot, so selecting or refreshing a repository does not pay
/// two full worktree scans.
pub fn probe_and_change_snapshot(
    folder: &Path,
) -> Option<(Option<Probe>, Option<GitChangeSnapshot>)> {
    with_repo(folder, |repo| {
        let mut opts = StatusOptions::new();
        status_options(&mut opts);
        let statuses = repo.statuses(Some(&mut opts)).ok()?;
        Some((
            probe_from_statuses(repo, &statuses),
            change_snapshot_from_statuses(repo, &statuses),
        ))
    })
    .flatten()
}

/// Above this many changed files on one side the per-file line counts cost
/// more than they say: generating every patch to count its lines took ~190 ms
/// for 10k small files (and grows with the changed content), while the +/−
/// gutter is only read on a handful of rows. Past the cap the rows keep their
/// status letter and the diff pane still builds one file's patch when it is
/// picked.
const MAX_EAGER_COUNTS: usize = 500;

/// Upper bound on deltas in one diff that earn per-file patch line counts in
/// [`files_from_diff`]. Same 500-file budget as [`MAX_EAGER_COUNTS`]: every
/// delta still lists a row, but past the cap `additions`/`deletions` stay
/// `None` so a huge commit or compare does not build a patch for every file.
pub const MAX_DIFF_LINE_STAT_FILES: usize = MAX_EAGER_COUNTS;

/// Upper bound on stash entries whose list summaries are computed in one
/// batch for the sheet rail. Older entries remain selectable; their summary
/// lands when the rail asks for them in a later batch.
pub const MAX_STASH_SUMMARY_ENTRIES: usize = 50;

/// Local then remote-tracking branches, each group name-sorted, HEAD aliases
/// dropped.
pub fn branches(folder: &Path) -> Option<Vec<GitBranchRef>> {
    with_repo(folder, |repo| {
        let mut locals: Vec<String> = Vec::new();
        let mut remotes: Vec<String> = Vec::new();
        for branch in repo.branches(None).ok()? {
            let Ok((branch, kind)) = branch else { continue };
            let Some(name) = branch.name().ok().flatten() else {
                continue;
            };
            if name.ends_with("/HEAD") {
                continue;
            }
            match kind {
                git2::BranchType::Local => locals.push(name.to_string()),
                git2::BranchType::Remote => remotes.push(name.to_string()),
            }
        }
        locals.sort();
        remotes.sort();
        Some(
            locals
                .into_iter()
                .map(|n| GitBranchRef {
                    name: n,
                    kind: GitBranchKind::Local,
                })
                .chain(remotes.into_iter().map(|n| GitBranchRef {
                    name: n,
                    kind: GitBranchKind::Remote,
                }))
                .collect(),
        )
    })
    .flatten()
}

/// The branch the checked-out branch was created from, when git's reflog still
/// records it: the local branch named in `branch: Created from <parent>`, or
/// for a plain `git checkout -b <name>` the branch HEAD moved from in the
/// matching `checkout: moving from <parent> to <name>` entry. A remote-tracking
/// parent (`origin/develop`) is reported as its branch name (`develop`), since
/// that is what a pull request compares against. `None` on a detached HEAD,
/// an unborn branch, a repository without reflogs, a parent that no longer
/// exists, or a branch created from a commit/tag rather than a branch.
pub fn base_branch(folder: &Path) -> Option<String> {
    with_repo(folder, |repo| {
        let head = repo.head().ok()?;
        if !head.is_branch() {
            return None;
        }
        let head_name = head.shorthand().ok()?.to_string();
        let reflog = repo.reflog(&format!("refs/heads/{head_name}")).ok()?;
        // reflog index 0 is the newest entry; the creation entry is the oldest
        let created = reflog.iter().next_back()?;
        let message = created.message().ok().flatten()?.trim().to_string();
        let parent = message
            .strip_prefix("branch: Created from ")?
            .trim()
            .to_string();
        let parent = if parent == "HEAD" {
            checkout_source(repo, &head_name, created.committer().when().seconds())?
        } else {
            parent
        };
        let base = branch_from_source(repo, &parent)?;
        (base != head_name).then_some(base)
    })
    .flatten()
}

/// The branch HEAD moved from in the checkout that created `head_name`, read
/// from HEAD's reflog. The creation entry is the oldest matching one at or
/// after the branch's own creation time, so a later checkout of the same
/// branch cannot claim it.
fn checkout_source(repo: &Repository, head_name: &str, created_seconds: i64) -> Option<String> {
    let reflog = repo.reflog("HEAD").ok()?;
    let suffix = format!(" to {head_name}");
    for entry in reflog.iter().rev() {
        let Ok(Some(message)) = entry.message() else {
            continue;
        };
        let Some(parent) = message
            .trim()
            .strip_prefix("checkout: moving from ")
            .and_then(|rest| rest.strip_suffix(&suffix))
        else {
            continue;
        };
        if entry.committer().when().seconds() >= created_seconds {
            return Some(parent.to_string());
        }
    }
    None
}

/// A branch creation source resolved to a base branch name: an exact local
/// branch wins, a remote-tracking ref maps to the branch name after its remote,
/// and anything else (a commit, tag or vanished branch) has no base.
fn branch_from_source(repo: &Repository, source: &str) -> Option<String> {
    let source = source.trim();
    if source.is_empty() || source == "HEAD" {
        return None;
    }
    if let Some(local) = source.strip_prefix("refs/heads/") {
        return local_branch_exists(repo, local).then(|| local.to_string());
    }
    if local_branch_exists(repo, source) {
        return Some(source.to_string());
    }
    let remotes = repo.remotes().ok()?;
    let mut names: Vec<String> = remotes
        .iter()
        .filter_map(|remote| remote.ok().flatten().map(str::to_string))
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    for remote in names {
        let Some(branch) = source
            .strip_prefix(&remote)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|branch| !branch.is_empty())
        else {
            continue;
        };
        if repo
            .find_reference(&format!("refs/remotes/{source}"))
            .is_ok()
        {
            return Some(branch.to_string());
        }
    }
    None
}

fn local_branch_exists(repo: &Repository, name: &str) -> bool {
    repo.find_reference(&format!("refs/heads/{name}")).is_ok()
}

/// Upper bound on the commits one compare lists; a branch longer than this is
/// a rebase waiting to happen, not a preview.
const MAX_COMPARE_COMMITS: usize = 200;

/// What `head` would bring to `base`: the files and the commits a new pull
/// request previews. The three-dot range is deliberate — the merge base is the
/// starting point, so a base that moved on since the branch forked does not
/// read as removals. `None` when either name does not resolve (a branch that
/// was deleted, a typo) or when the two are the same branch.
pub fn compare(folder: &Path, base: &str, head: &str) -> Option<ComparePreview> {
    let base = base.trim();
    let head = head.trim();
    if base.is_empty() || head.is_empty() || base == head {
        return None;
    }
    with_repo(folder, |repo| {
        let base_oid = repo.revparse_single(base).ok()?.peel_to_commit().ok()?.id();
        let head_commit = repo.revparse_single(head).ok()?.peel_to_commit().ok()?;
        let head_oid = head_commit.id();
        let merge_base = repo.merge_base(base_oid, head_oid).ok()?;
        let base_tree = repo.find_commit(merge_base).ok()?.tree().ok()?;
        let head_tree = head_commit.tree().ok()?;
        let mut options = diff_options(repo);
        let mut diff = repo
            .diff_tree_to_tree(Some(&base_tree), Some(&head_tree), Some(&mut options))
            .ok()?;
        find_renames(&mut diff).ok();
        let stats_truncated = diff.deltas().len() > MAX_DIFF_LINE_STAT_FILES;
        let mut files = files_from_diff(&diff);
        for (file, delta) in files.iter_mut().zip(diff.deltas()) {
            file.status_code = delta_letter(delta.status()).to_string();
        }
        let patches = files
            .iter()
            .map(|file| {
                (
                    file.path.clone(),
                    patch_for_path(
                        &diff,
                        &file.path,
                        FILE_PATCH_READ_CAP,
                        PATCH_TRUNCATION_SUFFIX,
                    )
                    .unwrap_or_default(),
                )
            })
            .collect();
        Some(ComparePreview {
            files,
            commits: compare_commits(repo, head_oid, merge_base),
            stats_truncated,
            patches,
        })
    })
    .flatten()
}

/// The commits `head` carries that the merge base does not, newest first, each
/// with the number of files it touched.
fn compare_commits(
    repo: &Repository,
    head: git2::Oid,
    merge_base: git2::Oid,
) -> Vec<CompareCommit> {
    let Ok(mut walk) = repo.revwalk() else {
        return Vec::new();
    };
    if walk.push(head).is_err() || walk.hide(merge_base).is_err() {
        return Vec::new();
    }
    walk.take(MAX_COMPARE_COMMITS)
        .filter_map(|oid| repo.find_commit(oid.ok()?).ok())
        .map(|commit| CompareCommit {
            hash: commit.id().to_string(),
            subject: commit
                .summary()
                .ok()
                .flatten()
                .unwrap_or_default()
                .to_string(),
            author: commit.author().name().ok().map(str::to_string),
            committed_at: Some(to_local(commit.time()).to_rfc3339()),
            files: commit_file_count(repo, &commit),
        })
        .collect()
}

/// One commit's touched-file count: its tree against its first parent's.
fn commit_file_count(repo: &Repository, commit: &git2::Commit<'_>) -> usize {
    let Ok(tree) = commit.tree() else {
        return 0;
    };
    let parent_tree = commit.parent(0).ok().and_then(|parent| parent.tree().ok());
    repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), None)
        .map(|diff| diff.deltas().len())
        .unwrap_or(0)
}

/// The rail's letter for a diff delta, in the app's own vocabulary.
fn delta_letter(status: git2::Delta) -> char {
    match status {
        git2::Delta::Added | git2::Delta::Untracked => 'A',
        git2::Delta::Deleted => 'D',
        git2::Delta::Renamed => 'R',
        git2::Delta::Copied => 'C',
        _ => 'M',
    }
}

/// Resolves a remote-tracking branch pick (`origin/main`) to the local branch
/// a checkout should land on: the name after the remote prefix, plus whether
/// that local branch already exists. None when `target` is not a
/// remote-tracking ref (a local branch, tag or commit hash) — those keep
/// plain checkout semantics, so a commit pick still detaches HEAD as intended.
/// Remote names are matched longest-first, so a slash in the remote name
/// still splits correctly.
pub fn remote_tracking_local(folder: &Path, target: &str) -> Option<(String, bool)> {
    with_repo(folder, |repo| {
        // an exact local branch always wins, even one whose name looks like
        // `origin/main` — plain checkout resolves it the same way
        if repo.find_reference(&format!("refs/heads/{target}")).is_ok() {
            return None;
        }
        repo.find_reference(&format!("refs/remotes/{target}"))
            .ok()?;
        let remotes = repo.remotes().ok()?;
        let mut names: Vec<&str> = remotes
            .iter()
            .filter_map(|remote| remote.ok().flatten())
            .collect();
        names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        let remote = names.into_iter().find(|name| {
            target
                .strip_prefix(*name)
                .is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'))
        })?;
        let local = &target[remote.len() + 1..];
        let exists = repo.find_reference(&format!("refs/heads/{local}")).is_ok();
        Some((local.to_string(), exists))
    })
    .flatten()
}

/// The publish target remote: "origin" when configured, else the first.
pub fn default_remote_name(folder: &Path) -> Option<String> {
    with_repo(folder, |repo| {
        let remotes = repo.remotes().ok()?;
        if remotes.is_empty() {
            return None;
        }
        if remotes.iter().any(|r| r.ok().flatten() == Some("origin")) {
            Some("origin".to_string())
        } else {
            remotes.get(0).ok().flatten().map(str::to_string)
        }
    })
    .flatten()
}

/// Where the checked-out branch's `git pull` gets the branch it merges: the
/// configured upstream remote and the remote branch. Only a single
/// `refs/heads/...` merge ref is represented, the shape a narrowed fetch can
/// map into `refs/remotes/<remote>/<branch>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullUpstream {
    pub remote: String,
    /// The remote branch name without `refs/heads/`, e.g. `feature/x`.
    pub branch: String,
}

impl PullUpstream {
    /// The remote ref `git pull` merges.
    pub fn merge_ref(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }

    /// The remote-tracking ref a fetch writes the branch to.
    pub fn tracking_ref(&self) -> String {
        format!("refs/remotes/{}/{}", self.remote, self.branch)
    }
}

/// The checked-out branch's configured pull upstream: `branch.<name>.remote`
/// and its single `branch.<name>.merge` branch ref. None on a detached HEAD,
/// on a branch with no upstream, or when the upstream names several merge
/// refs (an octopus pull cannot be narrowed to one branch). The local `.`
/// remote is skipped too: it has no remote-tracking namespace to write into.
pub fn pull_upstream(folder: &Path) -> Option<PullUpstream> {
    with_repo(folder, |repo| {
        let head = repo.find_reference("HEAD").ok()?;
        let branch = head
            .symbolic_target()
            .ok()
            .flatten()?
            .strip_prefix("refs/heads/")?
            .to_string();
        let config = repo.config().ok()?;
        let remote = config.get_string(&format!("branch.{branch}.remote")).ok()?;
        if remote.is_empty() || remote == "." {
            return None;
        }
        let mut merges = config
            .multivar(&format!("branch.{branch}.merge"), None)
            .ok()?;
        let merge = merges.next()?.ok()?.value().ok()?.to_string();
        // a second merge ref is an octopus pull: keep the original command
        if merges.next().is_some() {
            return None;
        }
        let branch = merge.strip_prefix("refs/heads/")?.to_string();
        if branch.is_empty() {
            return None;
        }
        Some(PullUpstream { remote, branch })
    })
    .flatten()
}

/// One commit's changed files with line counts (empty for a merge commit,
/// whose combined diff prints nothing) plus the message body after the subject
/// block.
pub fn commit_details(folder: &Path, hash: &str) -> Option<GitCommitDetails> {
    with_repo(folder, |repo| {
        let commit = find_commit(repo, hash)?;
        let mut files = Vec::new();
        let mut stats_truncated = false;
        if commit.parent_count() <= 1 {
            let parent_tree = commit.parent(0).ok().and_then(|p| p.tree().ok());
            let tree = commit.tree().ok()?;
            let mut opts = diff_options(repo);
            if let Ok(mut diff) =
                repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), Some(&mut opts))
                && find_renames(&mut diff).is_ok()
            {
                stats_truncated = diff.deltas().len() > MAX_DIFF_LINE_STAT_FILES;
                files = files_from_diff(&diff);
            }
        }
        Some(GitCommitDetails {
            hash: hash.to_string(),
            files,
            body: message_body(commit.message().unwrap_or_default()),
            stats_truncated,
        })
    })
    .flatten()
}

/// The New pull request form's prefill: the tip commit's one-line subject and
/// its message body. A read, never a write.
///
/// One commit seeds both fields, so the title and the description describe the
/// same change. The rest of the range keeps its messages in the Commits tab,
/// where each body sits beside its own subject; joining every body here made a
/// long branch open with a wall of paragraphs in no commit's name. The base
/// still says whether a range exists at all: a form opened between a branch and
/// itself has nothing to land, so it gets no body.
pub fn pull_prefill(folder: &Path, base: &str, head: &str) -> Option<(String, String)> {
    with_repo(folder, |repo| {
        let head_commit = repo.revparse_single(head).ok()?.peel_to_commit().ok()?;
        let subject = head_commit
            .summary()
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_string();
        let mut walk = repo.revwalk().ok()?;
        walk.push(head_commit.id()).ok()?;
        if let Some(base) = repo
            .revparse_single(base)
            .ok()
            .and_then(|object| object.peel_to_commit().ok())
        {
            let _ = walk.hide(base.id());
        }
        // the range's tip is the commit the title names, so its body is the
        // description; an empty range (base == head) carries no body
        let body = if walk.flatten().next().is_some() {
            message_body(head_commit.message().unwrap_or_default()).unwrap_or_default()
        } else {
            String::new()
        };
        Some((subject, body))
    })
    .flatten()
}

/// One commit's patch restricted to a single file, capped. Rename detection
/// stays off: a renamed path then renders its full new content.
pub fn commit_file_patch(folder: &Path, hash: &str, path: &str) -> Option<String> {
    with_repo(folder, |repo| {
        let commit = find_commit(repo, hash)?;
        if commit.parent_count() > 1 {
            return Some(String::new());
        }
        let parent_tree = commit.parent(0).ok().and_then(|p| p.tree().ok());
        let tree = commit.tree().ok()?;
        let mut opts = diff_options(repo);
        opts.pathspec(path);
        let diff = repo
            .diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), Some(&mut opts))
            .ok()?;
        patch_for_path(&diff, path, FILE_PATCH_READ_CAP, PATCH_TRUNCATION_SUFFIX)
    })
    .flatten()
}

/// One change row's patch: staged side diffs HEAD against the index, unstaged
/// the index against the working tree. Empty when the path carries no textual
/// delta (binary, untracked, mode-only).
pub fn change_file_patch(folder: &Path, path: &str, staged: bool) -> Option<String> {
    with_repo(folder, |repo| {
        let patch = if staged {
            let head_tree = head_tree(repo);
            let index = repo.index().ok()?;
            let mut opts = diff_options(repo);
            opts.pathspec(path);
            let diff = repo
                .diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut opts))
                .ok()?;
            patch_for_path(&diff, path, FILE_PATCH_READ_CAP, PATCH_TRUNCATION_SUFFIX)?
        } else {
            let index = repo.index().ok()?;
            let mut opts = diff_options(repo);
            // the status listing counts untracked files, so the patch must
            // too — without include_untracked the delta is missing entirely,
            // and without show_untracked_content its patch text comes back
            // empty and the diff pane renders a blank body
            opts.include_untracked(true)
                .recurse_untracked_dirs(true)
                .show_untracked_content(true);
            opts.pathspec(path);
            let diff = repo
                .diff_index_to_workdir(Some(&index), Some(&mut opts))
                .ok()?;
            patch_for_path(&diff, path, FILE_PATCH_READ_CAP, PATCH_TRUNCATION_SUFFIX)?
        };
        Some(patch)
    })
    .flatten()
}

/// Whether the commit is reachable from any fetched remote-tracking branch.
/// No remote refs means not pushed; failures fail open (true).
pub fn commit_pushed(folder: &Path, hash: &str) -> bool {
    with_repo(folder, |repo| {
        let Some(commit) = find_commit(repo, hash) else {
            return Some(true);
        };

        let remote_tips: Vec<git2::Oid> = repo
            .branches(Some(git2::BranchType::Remote))
            .ok()
            .map(|branches| {
                branches
                    .flatten()
                    .filter_map(|(b, _)| b.get().target())
                    .collect()
            })
            .unwrap_or_default();
        if remote_tips.is_empty() {
            return Some(false);
        }

        let mut walker = repo.revwalk().ok()?;
        for tip in &remote_tips {
            walker.push(*tip).ok()?;
        }
        for oid in walker.flatten() {
            if oid == commit.id() {
                return Some(true);
            }
        }
        Some(false)
    })
    .flatten()
    .unwrap_or(true)
}

/// Every hash reachable from a local branch but from no remote-tracking ref.
/// None when there is no remote or the repo is unreadable (cannot be answered
/// honestly); an empty set means everything is pushed. The walk stops after
/// [`UNPUSHED_WALK_CAP`] commits and returns the hashes found so far, so a
/// long unpushed branch cannot make this read unbounded.
pub fn unpushed_hashes(folder: &Path) -> Option<HashSet<String>> {
    unpushed_hashes_bounded(folder, UNPUSHED_WALK_CAP)
}

/// [`unpushed_hashes`] with an injectable commit cap, so tests can prove the
/// bound without creating 2,000 commits.
fn unpushed_hashes_bounded(folder: &Path, cap: usize) -> Option<HashSet<String>> {
    with_repo(folder, |repo| {
        if repo.remotes().map(|r| r.is_empty()).unwrap_or(true) {
            return None;
        }
        let mut local_tips = Vec::new();
        let mut remote_tips = Vec::new();
        for branch in repo.branches(None).ok()? {
            let Ok((branch, kind)) = branch else { continue };
            let Some(target) = branch.get().target() else {
                continue;
            };
            match kind {
                git2::BranchType::Local => local_tips.push(target),
                git2::BranchType::Remote => remote_tips.push(target),
            }
        }
        // A detached HEAD is still this repository's work; history reads
        // from HEAD, so its commits must be in the unpushed set too.
        if let Some(head) = repo.head().ok().and_then(|head| head.target())
            && !local_tips.contains(&head)
        {
            local_tips.push(head);
        }
        if local_tips.is_empty() {
            return Some(HashSet::new());
        }
        let mut walker = repo.revwalk().ok()?;
        for tip in &local_tips {
            walker.push(*tip).ok()?;
        }
        for tip in &remote_tips {
            walker.hide(*tip).ok()?;
        }
        Some(
            walker
                .flatten()
                .take(cap)
                .map(|oid| oid.to_string())
                .collect(),
        )
    })
    .flatten()
}

/// The commit-message wand's context in one repo pass: the staged patch head
/// capped for the prompt, the staged paths (renames as "old -> new"), and the
/// recent subjects for tone.
pub fn commit_prompt_context(folder: &Path) -> Option<(String, Vec<String>, Vec<String>)> {
    with_repo(folder, |repo| {
        let head_tree = head_tree(repo);
        let index = repo.index().ok()?;
        let mut opts = diff_options(repo);
        let mut diff = repo
            .diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut opts))
            .ok()?;
        let _ = find_renames(&mut diff);

        let mut files = Vec::new();
        for delta in diff.deltas() {
            let old = delta
                .old_file()
                .path()
                .map(|p| p.to_string_lossy().to_string());
            let new = delta
                .new_file()
                .path()
                .map(|p| p.to_string_lossy().to_string());
            if let Some(path) = delta_prompt_path(old.as_deref(), new.as_deref()) {
                files.push(path);
            }
        }
        let patch = patch_text(&diff, COMMIT_PROMPT_PATCH_CAP, PATCH_TRUNCATION_SUFFIX);

        let mut subjects = Vec::new();
        let mut walker = repo.revwalk().ok()?;
        walker.push_head().ok()?;
        for oid in walker.take(10).flatten() {
            if let Ok(commit) = repo.find_commit(oid) {
                subjects.push(
                    commit
                        .summary()
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                        .to_string(),
                );
            }
        }
        Some((patch, files, subjects))
    })
    .flatten()
}

/// One delta's prompt path: a rename reads "old -> new", everything else its
/// single side (new for adds, old for deletes).
fn delta_prompt_path(old: Option<&str>, new: Option<&str>) -> Option<String> {
    match (old, new) {
        (Some(old), Some(new)) if old != new => Some(format!("{old} -> {new}")),
        (Some(path), _) | (None, Some(path)) => Some(path.to_string()),
        (None, None) => None,
    }
}

/// The most recent commits, newest first (the history list's deeper cut).
pub fn history_commits(folder: &Path, limit: usize) -> Option<Vec<GitCommitInfo>> {
    with_repo(folder, |repo| {
        let mut walker = repo.revwalk().ok()?;
        walker.push_head().ok()?;
        let mut commits = Vec::new();
        for oid in walker.take(limit).flatten() {
            if let Ok(commit) = repo.find_commit(oid) {
                commits.push(GitCommitInfo {
                    hash: commit.id().to_string(),
                    subject: commit
                        .summary()
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                        .to_string(),
                    author: commit.author().name().ok().map(str::to_string),
                    date: to_local(commit.time()),
                });
            }
        }
        Some(commits)
    })
    .flatten()
}

/// The most recent commits, newest first.
pub fn recent_commits(folder: &Path) -> Option<Vec<GitCommitInfo>> {
    with_repo(folder, |repo| {
        let mut walker = repo.revwalk().ok()?;
        walker.push_head().ok()?;
        let mut commits = Vec::new();
        for oid in walker.take(10).flatten() {
            if let Ok(commit) = repo.find_commit(oid) {
                commits.push(GitCommitInfo {
                    hash: commit.id().to_string(),
                    subject: commit
                        .summary()
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                        .to_string(),
                    author: commit.author().name().ok().map(str::to_string),
                    date: to_local(commit.time()),
                });
            }
        }
        Some(commits)
    })
    .flatten()
}

/// The repository's stash entries, newest first, read in-process off the
/// `refs/stash` reflog.
///
/// This used to be one `git stash list` per workspace load, which put a
/// console-subsystem child on the refresh path: on Windows every refresh and
/// every git verb's settle flashed a terminal window. The reflog holds exactly
/// what that command printed, so the read belongs beside the other git2 reads
/// and costs no process at all.
///
/// The subject shaping mirrors `git stash list`: libgit2 stores the reflog
/// entry as `WIP on <branch>: <sha> <subject>` for a plain stash and
/// `On <branch>: <message>` for one made with `-m`. The sheet shows the
/// branch and the title separately, and keys every request on the commit id,
/// so the reflog index is only a display concern. A repository with no stash
/// is an empty list, not an error: the toolbar simply has no count to show.
pub fn stash_entries(folder: &Path) -> Vec<StashEntry> {
    with_repo(folder, |repo| {
        let reflog = repo.reflog("refs/stash").ok()?;
        Some(
            reflog
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let subject = entry
                        .message()
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let (branch, message) = stash_subject(&subject);
                    StashEntry {
                        index,
                        reference: format!("stash@{{{index}}}"),
                        hash: entry.id_new().to_string(),
                        message,
                        branch,
                        when: to_local(entry.committer().when()),
                    }
                })
                .collect(),
        )
    })
    .flatten()
    .unwrap_or_default()
}

/// The stash subject split into the branch it was made on and the title the
/// sheet shows. `WIP on <branch>: <sha> <subject>` yields the base subject
/// (the branch when that subject is empty); `On <branch>: <message>` yields
/// the message verbatim; a detached `(no branch)` has no branch; any other
/// reflog writer keeps its subject as the title.
fn stash_subject(subject: &str) -> (Option<String>, String) {
    if let Some(rest) = subject.strip_prefix("WIP on ") {
        if let Some((branch, tail)) = rest.split_once(": ") {
            let branch = stash_branch(branch);
            let base_subject = tail
                .split_once(' ')
                .map(|(_, subject)| subject.trim())
                .unwrap_or_default();
            let message = if base_subject.is_empty() {
                branch.clone().unwrap_or_else(|| subject.to_string())
            } else {
                base_subject.to_string()
            };
            return (branch, message);
        }
        return (None, subject.to_string());
    }
    if let Some(rest) = subject.strip_prefix("On ")
        && let Some((branch, message)) = rest.split_once(": ")
    {
        return (stash_branch(branch), message.to_string());
    }
    (None, subject.to_string())
}

/// A parsed branch name, or `None` for git's detached `(no branch)` marker.
fn stash_branch(branch: &str) -> Option<String> {
    let branch = branch.trim();
    (!branch.is_empty() && branch != "(no branch)").then(|| branch.to_string())
}

/// One stash entry's changed files and delta count, sharing `stats_budget`
/// line-stat slots across the tracked diff and the optional untracked parent.
/// `stats_truncated` is true when some row had to keep `None` counts because
/// the budget ran out.
fn stash_files_with_budget(
    repo: &Repository,
    stash: &git2::Commit<'_>,
    stats_budget: usize,
) -> Option<(Vec<GitChangedFile>, usize, bool)> {
    let mut files = Vec::new();
    let mut total_deltas = 0usize;
    let mut stats_left = stats_budget;

    let base_tree = stash.parent(0).ok().and_then(|parent| parent.tree().ok());
    let tree = stash.tree().ok()?;
    let mut opts = diff_options(repo);
    let mut tracked = repo
        .diff_tree_to_tree(base_tree.as_ref(), Some(&tree), Some(&mut opts))
        .ok()?;
    find_renames(&mut tracked).ok();
    let tracked_count = tracked.deltas().len();
    total_deltas += tracked_count;
    let mut tracked_rows = files_from_diff_bounded(&tracked, stats_left, usize::MAX);
    for (row, delta) in tracked_rows.iter_mut().zip(tracked.deltas()) {
        row.status_code = delta_letter(delta.status()).to_string();
    }
    stats_left = stats_left.saturating_sub(tracked_count);
    files.extend(tracked_rows);

    // A `-u`/`-a` stash keeps its untracked files in a third parent whose tree
    // holds only those paths; `git stash show -u` reads it against the empty
    // tree, so the sheet does the same.
    if stash.parent_count() > 2
        && let Ok(parent) = stash.parent(2)
        && let Ok(untracked_tree) = parent.tree()
    {
        let mut opts = diff_options(repo);
        let untracked = repo
            .diff_tree_to_tree(None, Some(&untracked_tree), Some(&mut opts))
            .ok()?;
        let count = untracked.deltas().len();
        total_deltas += count;
        let mut rows = files_from_diff_bounded(&untracked, stats_left, usize::MAX);
        for (row, delta) in rows.iter_mut().zip(untracked.deltas()) {
            row.status_code = delta_letter(delta.status()).to_string();
        }
        files.extend(rows);
    }

    Some((files, total_deltas, total_deltas > stats_budget))
}

/// One stash entry's changed files with line counts, read on demand for the
/// sheet's detail. The tracked half is the first parent's tree against the
/// stash tree (renames found); an untracked parent, when present, adds its
/// files as pure additions after the tracked rows. The shared line-stat
/// budget is the same 500-file cap the commit detail uses.
pub fn stash_details(folder: &Path, hash: &str) -> Option<GitStashDetails> {
    with_repo(folder, |repo| {
        let stash = find_commit(repo, hash)?;
        let (files, _, stats_truncated) =
            stash_files_with_budget(repo, &stash, MAX_DIFF_LINE_STAT_FILES)?;
        Some(GitStashDetails {
            hash: stash.id().to_string(),
            files,
            stats_truncated,
        })
    })
    .flatten()
}

/// One stash file's patch restricted to a single path, capped. Rename
/// detection stays off so a renamed path renders its full new content. A path
/// held by the untracked parent is read from that tree; otherwise the
/// base-to-stash diff answers.
pub fn stash_file_patch(folder: &Path, hash: &str, path: &str) -> Option<String> {
    with_repo(folder, |repo| {
        let stash = find_commit(repo, hash)?;
        if stash.parent_count() > 2
            && let Ok(parent) = stash.parent(2)
            && let Ok(tree) = parent.tree()
            && tree.get_path(Path::new(path)).is_ok()
        {
            let mut opts = diff_options(repo);
            opts.pathspec(path);
            let diff = repo
                .diff_tree_to_tree(None, Some(&tree), Some(&mut opts))
                .ok()?;
            return patch_for_path(&diff, path, FILE_PATCH_READ_CAP, PATCH_TRUNCATION_SUFFIX);
        }
        let base_tree = stash.parent(0).ok().and_then(|parent| parent.tree().ok());
        let tree = stash.tree().ok()?;
        let mut opts = diff_options(repo);
        opts.pathspec(path);
        let diff = repo
            .diff_tree_to_tree(base_tree.as_ref(), Some(&tree), Some(&mut opts))
            .ok()?;
        patch_for_path(&diff, path, FILE_PATCH_READ_CAP, PATCH_TRUNCATION_SUFFIX)
    })
    .flatten()
}

/// List summaries for the sheet rail. At most [`MAX_STASH_SUMMARY_ENTRIES`]
/// requested ids are examined, and the whole batch shares one line-stat
/// budget, so a rail of many stashes cannot become a full diff pass. Hashes
/// that no longer resolve are skipped.
pub fn stash_summaries(folder: &Path, hashes: &[String]) -> Vec<GitStashSummary> {
    with_repo(folder, |repo| {
        let mut out = Vec::new();
        let mut stats_left = MAX_DIFF_LINE_STAT_FILES;
        for hash in hashes.iter().take(MAX_STASH_SUMMARY_ENTRIES) {
            let Some(stash) = find_commit(repo, hash) else {
                continue;
            };
            let Some((files, deltas, truncated)) =
                stash_files_with_budget(repo, &stash, stats_left)
            else {
                continue;
            };
            stats_left = stats_left.saturating_sub(deltas);
            let additions = files
                .iter()
                .map(|file| u64::from(file.additions.unwrap_or(0)))
                .sum();
            let deletions = files
                .iter()
                .map(|file| u64::from(file.deletions.unwrap_or(0)))
                .sum();
            out.push(GitStashSummary {
                hash: stash.id().to_string(),
                files: files.len(),
                additions,
                deletions,
                stats_truncated: truncated,
            });
        }
        Some(out)
    })
    .flatten()
    .unwrap_or_default()
}

/// The live `stash@{n}` reference for a stash commit id. Pop/drop take a
/// reference rather than an object id, and the reflog index shifts after
/// every push/pop/drop, so callers resolve it immediately before the verb
/// runs. A unique abbreviated prefix is accepted; an ambiguous one is not.
pub fn stash_reference_for(folder: &Path, hash: &str) -> Option<String> {
    with_repo(folder, |repo| {
        let reflog = repo.reflog("refs/stash").ok()?;
        let mut matched = None;
        for (index, entry) in reflog.iter().enumerate() {
            let oid = entry.id_new().to_string();
            if oid == hash {
                return Some(format!("stash@{{{index}}}"));
            }
            if hash.len() >= 7 && oid.starts_with(hash) {
                if matched.is_some() {
                    return None;
                }
                matched = Some(index);
            }
        }
        matched.map(|index| format!("stash@{{{index}}}"))
    })
    .flatten()
}

/// One local day's activity: commits committer-dated that day plus the
/// still-uncommitted working-tree state with merged staged+unstaged counts.
pub fn day_activity(folder: &Path, day: chrono::NaiveDate) -> Option<GitDayActivity> {
    with_repo(folder, |repo| {
        let mut commits = Vec::new();
        let mut walker = repo.revwalk().ok()?;
        walker.push_head().ok()?;
        for (examined, oid) in (&mut walker).enumerate() {
            if examined >= MAX_DAY_SCAN_COMMITS {
                break;
            }
            let Ok(commit) = repo.find_commit(oid.ok()?) else {
                continue;
            };
            // Timestamps are not monotonic across merges/rebase/clock skew, so
            // an older commit is not a safe stop signal: keep walking (bounded
            // by MAX_DAY_SCAN_COMMITS) and skip the diff entirely for commits
            // outside the target day.
            if to_local(commit.time()).date_naive() != day {
                continue;
            }
            let mut files = Vec::new();
            if commit.parent_count() <= 1 {
                let parent_tree = commit.parent(0).ok().and_then(|p| p.tree().ok());
                let tree = commit.tree().ok()?;
                let mut opts = diff_options(repo);
                note_day_diff_work();
                if let Ok(mut diff) =
                    repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), Some(&mut opts))
                    && find_renames(&mut diff).is_ok()
                {
                    files = files_from_diff_bounded(
                        &diff,
                        MAX_DAY_COMMIT_FILE_ENTRIES,
                        MAX_DAY_COMMIT_FILE_ENTRIES,
                    );
                }
            }
            commits.push(GitDayCommit {
                hash: commit.id().to_string(),
                subject: commit
                    .summary()
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    .to_string(),
                author: commit.author().name().ok().map(str::to_string),
                when: to_local(commit.time()),
                files,
            });
        }

        let mut snapshot = GitChangeSnapshot::default();
        let mut opts = StatusOptions::new();
        status_options(&mut opts);
        if let Ok(statuses) = repo.statuses(Some(&mut opts)) {
            for entry in statuses.iter() {
                describe_status_entry(entry, &mut snapshot);
            }
        }
        if !snapshot.status_files.is_empty() {
            let index = repo.index().ok()?;
            let mut diff_opts = diff_options(repo);
            // untracked rows carry their line counts like staged ones do
            diff_opts
                .include_untracked(true)
                .recurse_untracked_dirs(true)
                .show_untracked_content(true);
            if let Ok(mut diff) = repo.diff_index_to_workdir(Some(&index), Some(&mut diff_opts))
                && find_renames(&mut diff).is_ok()
            {
                snapshot.worktree_counts = numstat_counts(&diff);
            }
            let head_tree = head_tree(repo);
            if let Ok(index) = repo.index() {
                let mut diff_opts = diff_options(repo);
                if let Ok(mut diff) =
                    repo.diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut diff_opts))
                    && find_renames(&mut diff).is_ok()
                {
                    snapshot.cached_counts = numstat_counts(&diff);
                }
            }
        }

        let uncommitted = snapshot
            .status_files
            .iter()
            .map(|file| {
                // untracked rows merge too: the worktree diff now includes
                // them, and their counts ride the same +N/−N gutters
                let wt = snapshot.worktree_counts.get(&file.path).copied();
                let ix = snapshot.cached_counts.get(&file.path).copied();
                let merge = |a: Option<u32>, b: Option<u32>| match (a, b) {
                    (None, None) => None,
                    (x, y) => Some(x.unwrap_or(0) + y.unwrap_or(0)),
                };
                GitChangedFile {
                    additions: merge(wt.and_then(|c| c.0), ix.and_then(|c| c.0)),
                    deletions: merge(wt.and_then(|c| c.1), ix.and_then(|c| c.1)),
                    ..file.clone()
                }
            })
            .collect();

        let branch_name = repo.find_reference("HEAD").ok().and_then(|head| {
            // Ok(None) is the detached HEAD; see `probe`
            if head.symbolic_target().ok().flatten().is_none() {
                Some("(detached)".to_string())
            } else {
                head.resolve()
                    .ok()
                    .map(|r| r.shorthand().ok().unwrap_or("HEAD").to_string())
            }
        });

        Some(GitDayActivity {
            branch_name,
            commits,
            uncommitted_files: uncommitted,
        })
    })
    .flatten()
}

/// The given paths the index knows (the discard flow's tracked/untracked
/// split).
pub fn indexed_paths(folder: &Path, paths: &[String]) -> Option<HashSet<String>> {
    with_repo(folder, |repo| {
        let index = repo.index().ok()?;
        let mut listed = HashSet::new();
        for path in paths {
            if index.get_path(Path::new(path), 0).is_some() {
                listed.insert(path.clone());
            }
        }
        Some(listed)
    })
    .flatten()
}

/// Whether the index knows the path; false on failure, like an empty
/// ls-files output.
pub fn is_tracked(folder: &Path, path: &str) -> bool {
    indexed_paths(folder, std::slice::from_ref(&path.to_string()))
        .is_some_and(|set| !set.is_empty())
}

/// Whether HEAD's tree contains `path`. A changed path that is untracked,
/// newly staged, renamed or deleted is not there, so a web blob link would
/// 404; callers fall back to the branch tree instead.
pub fn head_contains(folder: &Path, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    with_repo(folder, |repo| {
        let tree = head_tree(repo)?;
        tree.get_path(Path::new(path)).ok().map(|_| ())
    })
    .flatten()
    .is_some()
}

// ---- shaping helpers --------------------------------------------------------

fn with_repo<T>(folder: &Path, action: impl FnOnce(&Repository) -> Option<T>) -> Option<Option<T>> {
    let discovered = Repository::discover(folder).ok()?;
    Some(action(&discovered))
}

/// The commit HEAD resolves to, or `None` on an unborn branch (a fresh repo
/// with no commit yet).
pub fn head_oid(folder: &Path) -> Option<git2::Oid> {
    with_repo(folder, |repo| {
        repo.head().ok().and_then(|head| head.target())
    })
    .flatten()
}

fn find_commit<'r>(repo: &'r Repository, hash: &str) -> Option<git2::Commit<'r>> {
    if let Ok(oid) = git2::Oid::from_str(hash)
        && let Ok(commit) = repo.find_commit(oid)
    {
        return Some(commit);
    }
    // abbreviated hash: resolve by unique prefix
    let (min_len, len) = (4, hash.len());
    if len < min_len || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut matches = Vec::new();
    let mut walker = repo.revwalk().ok()?;
    walker.push_head().ok()?;
    let _ = walker.simplify_first_parent();
    for oid in walker.flatten() {
        if oid.to_string().starts_with(hash) {
            matches.push(oid);
            if matches.len() > 1 {
                return None;
            }
        }
    }
    matches.pop().and_then(|oid| repo.find_commit(oid).ok())
}

fn status_options(opts: &mut StatusOptions) {
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .renames_head_to_index(true)
        .renames_index_to_workdir(true);
}

/// Patch options matching the git CLI: the indent heuristic git anchors hunks
/// with by default, and the repo's configured diff.algorithm (libgit2 has no
/// histogram; patience anchors the same way on ordinary diffs).
///
/// Trailing whitespace is never a change. A worktree that holds LF lines in a
/// CRLF repo (an editor or a tool rewrote part of the file) would otherwise
/// read as a hit on every such line: the two sides carry the same text, so the
/// pane drew a red row and a green row that look identical. That is the
/// `--ignore-space-at-eol` comparison, and it is the one an editor makes when
/// it compares two buffers line by line.
fn diff_options(repo: &Repository) -> git2::DiffOptions {
    let mut opts = git2::DiffOptions::new();
    let algorithm = repo
        .config()
        .ok()
        .and_then(|config| config.get_string("diff.algorithm").ok())
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    opts.indent_heuristic(true);
    opts.ignore_whitespace_eol(true);
    match algorithm.as_str() {
        "histogram" | "patience" => {
            opts.patience(true);
        }
        "minimal" => {
            opts.minimal(true);
        }
        _ => {}
    }
    opts
}

/// git turns diff.renames on by itself since 2.9; libgit2 only honors the
/// config entry, so apply detection explicitly.
fn find_renames(diff: &mut git2::Diff<'_>) -> Result<(), git2::Error> {
    let mut find = git2::DiffFindOptions::new();
    find.renames(true);
    diff.find_similar(Some(&mut find))
}

fn head_tree(repo: &Repository) -> Option<git2::Tree<'_>> {
    repo.find_reference("HEAD")
        .ok()?
        .peel_to_commit()
        .ok()?
        .tree()
        .ok()
}

fn to_local(time: git2::Time) -> DateTime<Local> {
    if let Some(fixed) = chrono::FixedOffset::east_opt(time.offset_minutes() * 60)
        .and_then(|tz| tz.timestamp_opt(time.seconds(), 0).single())
    {
        fixed.with_timezone(&Local)
    } else {
        Local
            .timestamp_opt(time.seconds(), 0)
            .single()
            .unwrap_or_else(Local::now)
    }
}

fn describe_status_entry(entry: git2::StatusEntry<'_>, snapshot: &mut GitChangeSnapshot) {
    let Ok(path) = entry.path() else { return };
    let path = path.to_string();
    if path.is_empty() {
        return;
    }
    let state = entry.status();

    // `path()` is the old name of a rename: each side lists the file as it
    // stands on that side
    let staged_path = entry
        .head_to_index()
        .and_then(|delta| delta.new_file().path().map(path_text))
        .unwrap_or_else(|| path.clone());
    let worktree_path = entry
        .index_to_workdir()
        .and_then(|delta| delta.new_file().path().map(path_text))
        .unwrap_or_else(|| staged_path.clone());

    let file = |path: &str, code: &str| GitChangedFile {
        path: path.to_string(),
        status_code: code.to_string(),
        additions: None,
        deletions: None,
    };
    let make = |code: &str| file(&worktree_path, code);

    // Porcelain's unmerged XY pair is not exposed by libgit2's status flags;
    // both views carry the "U" the split view always used.
    if state.contains(Status::CONFLICTED) {
        let file = make("U");
        snapshot.unstaged_files.push(file.clone());
        snapshot.status_files.push(file);
        return;
    }
    if state.contains(Status::WT_NEW) {
        let file = make("?");
        snapshot.unstaged_files.push(file.clone());
        snapshot.status_files.push(file);
        return;
    }

    let index_code = index_code(state);
    let worktree_code = worktree_code(state);
    if let Some(code) = index_code {
        snapshot
            .staged_files
            .push(file(&staged_path, &code.to_string()));
    }
    if let Some(code) = worktree_code {
        snapshot.unstaged_files.push(make(&code.to_string()));
    }
    snapshot.status_files.push(make(&format!(
        "{}{}",
        index_code.unwrap_or('.'),
        worktree_code.unwrap_or('.')
    )));
}

/// git hands status paths back with forward slashes on every platform. On
/// Windows the UI vocabulary still wants `/`, but on Unix a backslash is an
/// ordinary filename character and must be preserved.
fn path_text(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        text.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        text
    }
}

fn index_code(state: Status) -> Option<char> {
    if state.contains(Status::INDEX_NEW) {
        Some('A')
    } else if state.contains(Status::INDEX_DELETED) {
        Some('D')
    } else if state.contains(Status::INDEX_RENAMED) {
        Some('R')
    } else if state.contains(Status::INDEX_TYPECHANGE) {
        Some('T')
    } else if state.contains(Status::INDEX_MODIFIED) {
        Some('M')
    } else {
        None
    }
}

fn worktree_code(state: Status) -> Option<char> {
    if state.contains(Status::WT_DELETED) {
        Some('D')
    } else if state.contains(Status::WT_RENAMED) {
        Some('R')
    } else if state.contains(Status::WT_TYPECHANGE) {
        Some('T')
    } else if state.contains(Status::WT_MODIFIED) {
        Some('M')
    } else {
        None
    }
}

fn delta_path(delta: &git2::DiffDelta<'_>) -> String {
    delta
        .new_file()
        .path()
        .or_else(|| delta.old_file().path())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn files_from_diff(diff: &git2::Diff<'_>) -> Vec<GitChangedFile> {
    files_from_diff_bounded(diff, MAX_DIFF_LINE_STAT_FILES, usize::MAX)
}

/// Every delta as a row (up to `max_rows`), with patch line stats computed
/// for at most the first `max_stats` rows. Deltas past the stats cap keep
/// their row with `None` counts, the same shape as a binary or mode-only
/// delta, so a wide diff still lists every file without building a patch for
/// each one.
fn files_from_diff_bounded(
    diff: &git2::Diff<'_>,
    max_stats: usize,
    max_rows: usize,
) -> Vec<GitChangedFile> {
    let mut files = Vec::with_capacity(diff.deltas().len().min(max_rows));
    for (idx, delta) in diff.deltas().enumerate() {
        if idx >= max_rows {
            break;
        }
        let counts = if idx < max_stats {
            line_counts_for_delta(diff, idx)
        } else {
            (None, None)
        };
        files.push(GitChangedFile {
            path: delta_path(&delta),
            status_code: String::new(),
            additions: counts.0,
            deletions: counts.1,
        });
    }
    files
}

/// One delta's patch line counts. Zero on both sides means binary or
/// mode-only (the UI shows no counts), and a missing patch fails the same way.
fn line_counts_for_delta(diff: &git2::Diff<'_>, idx: usize) -> (Option<u32>, Option<u32>) {
    note_patch_line_stat_work();
    let (additions, deletions) = git2::Patch::from_diff(diff, idx)
        .ok()
        .flatten()
        .and_then(|patch| patch.line_stats().ok())
        .map(|(_, additions, deletions)| (additions as u32, deletions as u32))
        .unwrap_or((0, 0));
    if additions == 0 && deletions == 0 {
        (None, None)
    } else {
        (Some(additions), Some(deletions))
    }
}

fn numstat_counts(diff: &git2::Diff<'_>) -> HashMap<String, (Option<u32>, Option<u32>)> {
    let mut counts = HashMap::new();
    for (idx, delta) in diff.deltas().enumerate() {
        counts.insert(delta_path(&delta), line_counts_for_delta(diff, idx));
    }
    counts
}

fn patch_text(diff: &git2::Diff<'_>, cap: usize, suffix: &'static str) -> String {
    let mut collector = CappedPatch::new(cap, suffix);
    for idx in 0..diff.deltas().len() {
        if collector.is_full() {
            break;
        }
        if let Ok(Some(mut patch)) = git2::Patch::from_diff(diff, idx) {
            let checkpoint = collector.checkpoint();
            if collect_bounded_patch(&mut patch, &mut collector).is_err() {
                collector.restore(checkpoint);
            }
        }
    }
    collector.finish()
}

fn patch_for_path(
    diff: &git2::Diff<'_>,
    path: &str,
    cap: usize,
    suffix: &'static str,
) -> Option<String> {
    for (idx, delta) in diff.deltas().enumerate() {
        if delta_path(&delta) == path {
            if let Ok(Some(mut patch)) = git2::Patch::from_diff(diff, idx) {
                let mut collector = CappedPatch::new(cap, suffix);
                if collect_bounded_patch(&mut patch, &mut collector).is_ok() {
                    return Some(collector.finish());
                }
            }
            return Some(String::new());
        }
    }
    Some(String::new())
}

/// Collects normalized patch text up to `cap` characters. Mirrors the old
/// normalize-then-cap behavior: once `cap` characters are reached, the result
/// is those characters plus `suffix`; callers stop the patch callback there
/// instead of materializing, normalizing and counting the whole patch.
struct CappedPatch {
    text: String,
    chars: usize,
    cap: usize,
    suffix: &'static str,
    truncated: bool,
}

impl CappedPatch {
    fn new(cap: usize, suffix: &'static str) -> Self {
        Self {
            text: String::new(),
            chars: 0,
            cap,
            suffix,
            truncated: cap == 0,
        }
    }

    fn is_full(&self) -> bool {
        self.truncated
    }

    fn checkpoint(&self) -> (usize, usize) {
        (self.text.len(), self.chars)
    }

    fn restore(&mut self, checkpoint: (usize, usize)) {
        let (len, chars) = checkpoint;
        self.text.truncate(len);
        self.chars = chars;
        self.truncated = self.chars >= self.cap;
    }

    fn push_char(&mut self, ch: char) -> bool {
        if self.truncated {
            return false;
        }
        self.text.push(ch);
        self.chars += 1;
        if self.chars >= self.cap {
            self.truncated = true;
            return false;
        }
        true
    }

    fn push(&mut self, piece: &str) -> bool {
        if self.truncated {
            return false;
        }
        let remaining = self.cap.saturating_sub(self.chars);
        if remaining == 0 {
            self.truncated = true;
            return false;
        }
        // Stop at the cap-th character without walking or copying the rest of
        // a huge line.
        if let Some((cut, _)) = piece.char_indices().nth(remaining) {
            self.text.push_str(&piece[..cut]);
            self.chars = self.cap;
            self.truncated = true;
            false
        } else {
            self.text.push_str(piece);
            self.chars += piece.chars().count();
            if self.chars >= self.cap {
                self.truncated = true;
                return false;
            }
            true
        }
    }

    fn finish(mut self) -> String {
        if self.truncated {
            self.text.push_str(self.suffix);
        }
        self.text
    }
}

/// Feeds a patch to the collector, reconstructing `Patch::to_buf`'s text
/// (content lines carry their origin sigil, EOF/binary/header lines do not)
/// and normalizing each line before appending it. Returns `Err` when the
/// patch cannot be printed or is not UTF-8, so callers can match the old
/// empty/skip behavior.
fn collect_bounded_patch(
    patch: &mut git2::Patch<'_>,
    collector: &mut CappedPatch,
) -> Result<(), ()> {
    let result = patch.print(&mut |_delta, _hunk, line| push_patch_callback_line(collector, &line));
    match result {
        Ok(()) => Ok(()),
        Err(_) if collector.is_full() => Ok(()),
        Err(_) => Err(()),
    }
}

fn push_patch_callback_line(collector: &mut CappedPatch, line: &git2::DiffLine<'_>) -> bool {
    let Ok(content) = std::str::from_utf8(line.content()) else {
        return false;
    };
    match line.origin() {
        '+' | '-' | ' ' => {
            let origin = line.origin();
            // A content line is the origin byte then its text. Only a
            // deleted/added line whose own text starts with the rest of a
            // mnemonic header can match the normalizer; every other line
            // streams through without being copied first.
            let mimics_header = match origin {
                '-' => content.starts_with("-- c/") || content.starts_with("-- i/"),
                '+' => {
                    content.starts_with("++ c/")
                        || content.starts_with("++ i/")
                        || content.starts_with("++ w/")
                }
                _ => false,
            };
            if mimics_header {
                let mut line = String::with_capacity(content.len() + 1);
                line.push(origin);
                line.push_str(content);
                line.split_inclusive('\n')
                    .all(|part| push_patch_line(collector, part))
            } else {
                collector.push_char(origin) && collector.push(content)
            }
        }
        _ => content
            .split_inclusive('\n')
            .all(|part| push_patch_line(collector, part)),
    }
}

/// Appends one normalized patch line; returns whether more input is wanted.
fn push_patch_line(collector: &mut CappedPatch, line: &str) -> bool {
    match normalized_patch_line(line) {
        Some(normalized) => collector.push(&normalized),
        None => collector.push(line),
    }
}

/// The %b semantics: everything after the subject block, trimmed and capped; a
/// subject-only message has no body.
fn message_body(message: &str) -> Option<String> {
    let body = match message.find("\n\n") {
        Some(idx) => message[idx + 2..].trim(),
        None => "",
    };
    if body.is_empty() {
        return None;
    }
    Some(body.chars().take(COMMIT_BODY_READ_CAP).collect())
}

/// The normalized form of one patch line, or `None` when the line passes
/// through unchanged.
///
/// Normalizes the mnemonic diff prefixes a user's diff.mnemonicPrefix makes
/// libgit2 emit back to the a/ b/ convention plain git diff prints (the old
/// side reads c/ or i/, the new side c/, i/ or w/). Anchored to the three
/// header forms, so a path genuinely starting with c/, i/ or w/ is never
/// touched. Kept per line so the bounded patch writer can normalize while it
/// writes instead of normalizing a whole patch before capping it.
fn normalized_patch_line(line: &str) -> Option<String> {
    // Keep the terminator: these are header lines and the next line must
    // start on a new row. Dropping it merged `--- a/` into the `+++ b/`
    // line, which in turn hid the `@@` hunk header and reset the diff
    // line numbers to zero.
    let (body, ending) = match line.strip_suffix('\n') {
        Some(body) => (body, "\n"),
        None => (line, ""),
    };
    if let Some(rest) = body.strip_prefix("diff --git ") {
        if let Some((old, new)) = split_git_line(rest) {
            return Some(format!("diff --git a/{old} b/{new}{ending}"));
        }
    } else if let Some(path) = body
        .strip_prefix("--- c/")
        .or_else(|| body.strip_prefix("--- i/"))
    {
        return Some(format!("--- a/{path}{ending}"));
    } else if let Some(path) = body
        .strip_prefix("+++ c/")
        .or_else(|| body.strip_prefix("+++ i/"))
        .or_else(|| body.strip_prefix("+++ w/"))
    {
        return Some(format!("+++ b/{path}{ending}"));
    }
    None
}

/// Whole-text form of [`normalized_patch_line`], kept for the prefix tests
/// that pin header normalization.
#[cfg(test)]
fn normalize_patch_prefixes(patch: &str) -> String {
    let mut out = String::with_capacity(patch.len());
    for line in patch.split_inclusive('\n') {
        match normalized_patch_line(line) {
            Some(normalized) => out.push_str(&normalized),
            None => out.push_str(line),
        }
    }
    out
}

/// "c/path i/path" → ("path", "path") — each side a single-letter prefix dir,
/// optional quoting on the tokens.
fn split_git_line(rest: &str) -> Option<(String, String)> {
    let trimmed = rest.trim_end_matches('\n');
    let (old_token, new_token) = trimmed.split_once(' ')?;
    let strip = |token: &str, valid: &[u8]| -> Option<String> {
        let unquoted = token.trim_matches('"');
        let ub = unquoted.as_bytes();
        if ub.len() >= 2 && ub[1] == b'/' && valid.contains(&ub[0]) {
            Some(unquoted[2..].to_string())
        } else {
            None
        }
    };
    let old = strip(old_token, b"ci")?;
    let new = strip(new_token, b"ciw")?;
    Some((old, new))
}

/// The pre-streaming whole-string truncation rule, kept for tests that pin
/// the cap semantics.
#[cfg(test)]
fn cap(content: String, cap: usize, suffix: &str) -> String {
    if content.chars().count() >= cap {
        let head: String = content.chars().take(cap).collect();
        format!("{head}{suffix}")
    } else {
        content
    }
}

#[cfg(test)]
mod github_remote_tests {
    use super::*;

    #[test]
    fn accepts_every_github_remote_shape() {
        for remote in [
            "git@github.com:owner/repo.git",
            "https://github.com/owner/repo.git",
            "https://github.com/owner/repo",
            "ssh://git@github.com/owner/repo.git",
            "https://github.com/owner/repo/",
            "https://github.com/owner/repo.git/",
        ] {
            assert_eq!(
                github_web_url_from_remote(remote).as_deref(),
                Some("https://github.com/owner/repo"),
                "{remote}"
            );
        }
    }

    #[test]
    fn rejects_other_hosts_and_odd_shapes() {
        for remote in [
            "git@gitlab.com:owner/repo.git",
            "https://dev.azure.com/org/proj/_git/repo",
            "",
            "github.com",
            "git@github.com:",
            "git@github.com:owner",
            "https://github.com/owner/repo/tree/main",
        ] {
            assert_eq!(github_web_url_from_remote(remote), None, "{remote}");
        }
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    use crate::model::GitChangeSnapshot;

    #[test]
    fn merged_files_layer_cached_over_worktree() {
        let mut snap = GitChangeSnapshot {
            status_files: vec![GitChangedFile {
                path: "a.txt".into(),
                status_code: "MM".into(),
                additions: None,
                deletions: None,
            }],
            ..Default::default()
        };
        snap.worktree_counts
            .insert("a.txt".into(), (Some(1), Some(2)));
        snap.cached_counts
            .insert("a.txt".into(), (Some(10), Some(20)));
        let merged = snap.merged_files();
        assert_eq!(merged[0].additions, Some(10));
        assert_eq!(merged[0].deletions, Some(20));
    }

    #[test]
    fn change_groups_apply_their_own_sides() {
        let mut snap = GitChangeSnapshot {
            staged_files: vec![GitChangedFile {
                path: "b.txt".into(),
                status_code: "A".into(),
                additions: None,
                deletions: None,
            }],
            unstaged_files: vec![GitChangedFile {
                path: "c.txt".into(),
                status_code: "M".into(),
                additions: None,
                deletions: None,
            }],
            ..Default::default()
        };
        snap.cached_counts.insert("b.txt".into(), (Some(3), None));
        snap.worktree_counts.insert("c.txt".into(), (None, Some(4)));
        let (staged, unstaged) = snap.change_groups();
        assert_eq!(staged[0].additions, Some(3));
        assert_eq!(unstaged[0].deletions, Some(4));
    }
}

#[cfg(test)]
mod untracked_patch_tests {
    use super::*;

    /// A real repo with one commit, so HEAD and the index exist. Each caller
    /// gets its own folder: the tests run in parallel and a shared `.git`
    /// locks up.
    fn scratch_repo(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ws-read-untracked-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        std::fs::write(dir.join("base.txt"), "base\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("base.txt")).unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        dir
    }

    #[test]
    fn an_untracked_file_patches_as_pure_additions() {
        let dir = scratch_repo("patch");
        std::fs::write(dir.join("new.txt"), "line one\nline two\n").unwrap();
        let patch = change_file_patch(&dir, "new.txt", false).expect("untracked patch");
        assert!(patch.contains("+++ b/new.txt"), "patch was: {patch}");
        assert!(patch.contains("+line one"), "patch was: {patch}");
        assert!(patch.contains("+line two"), "patch was: {patch}");
        assert!(!patch.contains("-base"), "patch was: {patch}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn head_contains_knows_committed_and_untracked_paths() {
        let dir = scratch_repo("head-contains");
        assert!(head_contains(&dir, "base.txt"));
        assert!(!head_contains(&dir, "new.txt"));
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        assert!(
            !head_contains(&dir, "new.txt"),
            "an untracked file is not in HEAD's tree"
        );
        assert!(!head_contains(&dir, ""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_untracked_file_carries_line_counts_in_the_snapshot() {
        let dir = scratch_repo("counts");
        std::fs::write(dir.join("new.txt"), "a\nb\nc\n").unwrap();
        let snapshot = change_snapshot(&dir).expect("snapshot");
        // counts ride change_groups, not the raw status lists
        let (staged, unstaged) = snapshot.change_groups();
        assert!(staged.is_empty());
        let counts = unstaged
            .iter()
            .find(|file| file.path == "new.txt")
            .expect("untracked row");
        assert_eq!(counts.additions, Some(3));
        assert_eq!(counts.deletions, Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On Unix a backslash is an ordinary filename character; it must survive
    /// into the snapshot path instead of being rewritten to a separator.
    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_unix_filename_survives_the_snapshot() {
        let dir = scratch_repo("backslash");
        let name = "a\\b.txt";
        std::fs::write(dir.join(name), "hello\n").unwrap();
        let snapshot = change_snapshot(&dir).expect("snapshot");
        assert!(
            snapshot.status_files.iter().any(|file| file.path == name),
            "the status path kept its backslash: {:?}",
            snapshot.status_files
        );
        assert!(
            snapshot.unstaged_files.iter().any(|file| file.path == name),
            "the worktree row kept its backslash: {:?}",
            snapshot.unstaged_files
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod read_bound_tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ws-read-bound-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn signature(seconds: i64) -> git2::Signature<'static> {
        git2::Signature::new("t", "t@example.com", &git2::Time::new(seconds, 0)).unwrap()
    }

    /// Writes each named file with `a\n` and commits it to `update_ref`.
    fn commit_files(
        repo: &git2::Repository,
        dir: &Path,
        names: &[String],
        message: &str,
        timestamp: i64,
        update_ref: Option<&str>,
        parent: Option<&git2::Commit<'_>>,
    ) -> git2::Oid {
        let mut index = repo.index().unwrap();
        for name in names {
            std::fs::write(dir.join(name), "a\n").unwrap();
            index.add_path(Path::new(name)).unwrap();
        }
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = signature(timestamp);
        let parents: Vec<&git2::Commit<'_>> = parent.into_iter().collect();
        repo.commit(update_ref, &sig, &sig, message, &tree, &parents)
            .unwrap()
    }

    /// The whole-patch read used as the test oracle: `to_buf`, normalize,
    /// then cap.
    fn whole_patch_from_diff(diff: &git2::Diff<'_>, path: &str) -> String {
        for (idx, delta) in diff.deltas().enumerate() {
            if delta_path(&delta) == path {
                let raw = match git2::Patch::from_diff(diff, idx) {
                    Ok(Some(mut patch)) => patch
                        .to_buf()
                        .ok()
                        .and_then(|buf| buf.as_str().ok().map(str::to_string))
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                return cap(
                    normalize_patch_prefixes(&raw),
                    FILE_PATCH_READ_CAP,
                    PATCH_TRUNCATION_SUFFIX,
                );
            }
        }
        String::new()
    }

    #[test]
    fn commit_details_and_compare_bound_line_stats_but_keep_rows() {
        let dir = scratch_dir("line-stat-cap");
        let repo = git2::Repository::init(&dir).unwrap();
        repo.set_head("refs/heads/main").ok();
        let base = commit_files(
            &repo,
            &dir,
            &["base.txt".to_string()],
            "base",
            1_770_000_000,
            Some("refs/heads/main"),
            None,
        );
        let base_commit = repo.find_commit(base).unwrap();
        repo.branch("feat", &base_commit, false).unwrap();

        let total = MAX_DIFF_LINE_STAT_FILES + 2;
        let names: Vec<String> = (0..total).map(|ix| format!("f{ix:04}.txt")).collect();
        let feat = commit_files(
            &repo,
            &dir,
            &names,
            "wide",
            1_770_000_100,
            Some("refs/heads/feat"),
            Some(&base_commit),
        );

        let details = commit_details(&dir, &feat.to_string()).expect("commit details");
        assert_eq!(details.files.len(), total, "every delta keeps a row");
        assert!(
            details.stats_truncated,
            "totals must not be presented as exact past the stat cap"
        );
        assert_eq!(details.line_counts(), None);
        for (ix, file) in details.files.iter().enumerate() {
            assert_eq!(file.path, names[ix]);
            if ix < MAX_DIFF_LINE_STAT_FILES {
                assert_eq!(
                    (file.additions, file.deletions),
                    (Some(1), Some(0)),
                    "{}",
                    file.path
                );
            } else {
                assert_eq!(
                    (file.additions, file.deletions),
                    (None, None),
                    "{} past the stats cap has no counts",
                    file.path
                );
            }
        }

        let preview = compare(&dir, "main", "feat").expect("compare preview");
        assert_eq!(preview.files.len(), total, "compare lists every file");
        assert_eq!(preview.files[0].status_code, "A");
        assert!(preview.stats_truncated);
        assert_eq!(preview.line_counts(), None);
        for (ix, file) in preview.files.iter().enumerate() {
            let counts = (file.additions, file.deletions);
            if ix < MAX_DIFF_LINE_STAT_FILES {
                assert_eq!(counts, (Some(1), Some(0)), "{}", file.path);
            } else {
                assert_eq!(
                    counts,
                    (None, None),
                    "{} past the stats cap has no counts",
                    file.path
                );
            }
        }
        assert_eq!(preview.commits.len(), 1);
        assert_eq!(preview.commits[0].files, total);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn day_activity_stats_and_lists_only_the_leading_file_entries() {
        let dir = scratch_dir("day-stats");
        let repo = git2::Repository::init(&dir).unwrap();
        let timestamp = 1_770_000_000;
        let total = MAX_DAY_COMMIT_FILE_ENTRIES + 5;
        let names: Vec<String> = (0..total).map(|ix| format!("d{ix:02}.txt")).collect();
        commit_files(&repo, &dir, &names, "day", timestamp, Some("HEAD"), None);

        let day = to_local(git2::Time::new(timestamp, 0)).date_naive();
        let _ = take_patch_line_stat_work();
        let _ = take_day_diff_work();
        let activity = day_activity(&dir, day).expect("day activity");

        assert_eq!(activity.commits.len(), 1);
        assert_eq!(activity.commits[0].files.len(), MAX_DAY_COMMIT_FILE_ENTRIES);
        assert!(
            activity.commits[0]
                .files
                .iter()
                .all(|file| (file.additions, file.deletions) == (Some(1), Some(0))),
            "only the listed entries should carry counts"
        );
        assert_eq!(
            take_patch_line_stat_work(),
            MAX_DAY_COMMIT_FILE_ENTRIES,
            "line stats run for the first 40 deltas only"
        );
        assert_eq!(take_day_diff_work(), 1, "one diff for the matching commit");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn day_activity_skips_diff_work_for_other_days() {
        let dir = scratch_dir("day-skip");
        let repo = git2::Repository::init(&dir).unwrap();
        let timestamp = 1_770_000_000;
        let names: Vec<String> = (0..45).map(|ix| format!("d{ix:02}.txt")).collect();
        commit_files(&repo, &dir, &names, "day", timestamp, Some("HEAD"), None);

        let day = to_local(git2::Time::new(timestamp, 0)).date_naive();
        let other_day = day.succ_opt().expect("a next day");
        let _ = take_patch_line_stat_work();
        let _ = take_day_diff_work();
        let activity = day_activity(&dir, other_day).expect("day activity");

        assert!(activity.commits.is_empty());
        assert_eq!(
            take_patch_line_stat_work(),
            0,
            "no line stats outside the target day"
        );
        assert_eq!(
            take_day_diff_work(),
            0,
            "no commit diff outside the target day"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_patch_matches_normalize_then_cap() {
        let dir = scratch_dir("patch-equivalence");
        let repo = git2::Repository::init(&dir).unwrap();
        let sig = signature(1_770_000_000);
        let original = "one\n-- c/old\n++ b/old\n";
        std::fs::write(dir.join("a.txt"), original).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let base = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();

        let edited = "one\ntwo\n-- c/old\n++ b/old\n";
        std::fs::write(dir.join("a.txt"), edited).unwrap();

        // Unstaged: index vs worktree.
        let index = repo.index().unwrap();
        let mut opts = diff_options(&repo);
        opts.pathspec("a.txt");
        let unstaged = repo
            .diff_index_to_workdir(Some(&index), Some(&mut opts))
            .unwrap();
        let expected = whole_patch_from_diff(&unstaged, "a.txt");
        let live = change_file_patch(&dir, "a.txt", false).expect("unstaged patch");
        assert_eq!(live, expected);
        assert!(!live.ends_with(PATCH_TRUNCATION_SUFFIX));

        // Staged: HEAD vs index.
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let mut index = repo.index().unwrap();
        let head_tree = head_tree(&repo);
        let mut opts = diff_options(&repo);
        opts.pathspec("a.txt");
        let staged = repo
            .diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut opts))
            .unwrap();
        let expected = whole_patch_from_diff(&staged, "a.txt");
        let live = change_file_patch(&dir, "a.txt", true).expect("staged patch");
        assert_eq!(live, expected);
        assert!(!live.ends_with(PATCH_TRUNCATION_SUFFIX));

        // Committed: parent tree vs commit tree.
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let base_commit = repo.find_commit(base).unwrap();
        let new_commit = repo
            .commit(Some("HEAD"), &sig, &sig, "edit", &tree, &[&base_commit])
            .unwrap();
        let parent_tree = base_commit.tree().unwrap();
        let commit_tree = repo.find_commit(new_commit).unwrap().tree().unwrap();
        let mut opts = diff_options(&repo);
        opts.pathspec("a.txt");
        let committed = repo
            .diff_tree_to_tree(Some(&parent_tree), Some(&commit_tree), Some(&mut opts))
            .unwrap();
        let expected = whole_patch_from_diff(&committed, "a.txt");
        let live = commit_file_patch(&dir, &new_commit.to_string(), "a.txt").expect("commit patch");
        assert_eq!(live, expected);
        assert!(!live.ends_with(PATCH_TRUNCATION_SUFFIX));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_large_single_file_patch_is_capped_without_changing_its_head() {
        let dir = scratch_dir("patch-large");
        let repo = git2::Repository::init(&dir).unwrap();
        let sig = signature(1_770_000_000);
        let line = "x".repeat(80);
        let original: String = (0..2000).map(|_| format!("{line}\n")).collect();
        std::fs::write(dir.join("big.txt"), &original).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("big.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let base = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();

        let changed_line = "y".repeat(80);
        let edited: String = (0..2000).map(|_| format!("{changed_line}\n")).collect();
        std::fs::write(dir.join("big.txt"), &edited).unwrap();
        let index = repo.index().unwrap();
        let mut opts = diff_options(&repo);
        opts.pathspec("big.txt");
        let unstaged = repo
            .diff_index_to_workdir(Some(&index), Some(&mut opts))
            .unwrap();
        let expected = whole_patch_from_diff(&unstaged, "big.txt");
        let live = change_file_patch(&dir, "big.txt", false).expect("large patch");
        assert_eq!(live, expected, "the capped output keeps old semantics");
        assert_eq!(
            live.chars().count(),
            FILE_PATCH_READ_CAP + PATCH_TRUNCATION_SUFFIX.chars().count()
        );
        assert!(live.ends_with(PATCH_TRUNCATION_SUFFIX));
        assert!(live.starts_with("diff --git a/big.txt b/big.txt\n"));
        assert!(live.contains("--- a/big.txt\n+++ b/big.txt\n"));

        // Commit the edit and check the commit-detail patch path too.
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("big.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let base_commit = repo.find_commit(base).unwrap();
        let new_commit = repo
            .commit(Some("HEAD"), &sig, &sig, "edit", &tree, &[&base_commit])
            .unwrap();
        let parent_tree = base_commit.tree().unwrap();
        let commit_tree = repo.find_commit(new_commit).unwrap().tree().unwrap();
        let mut opts = diff_options(&repo);
        opts.pathspec("big.txt");
        let committed = repo
            .diff_tree_to_tree(Some(&parent_tree), Some(&commit_tree), Some(&mut opts))
            .unwrap();
        let expected = whole_patch_from_diff(&committed, "big.txt");
        let live =
            commit_file_patch(&dir, &new_commit.to_string(), "big.txt").expect("commit patch");
        assert_eq!(live, expected);
        assert_eq!(
            live.chars().count(),
            FILE_PATCH_READ_CAP + PATCH_TRUNCATION_SUFFIX.chars().count()
        );

        // The prompt patch path is bounded by its own smaller cap.
        let staged: String = (0..200).map(|_| format!("{}\n", "z".repeat(80))).collect();
        std::fs::write(dir.join("staged.txt"), &staged).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("staged.txt")).unwrap();
        index.write().unwrap();
        let index = repo.index().unwrap();
        let head_tree = head_tree(&repo);
        let mut opts = diff_options(&repo);
        let mut staged_diff = repo
            .diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut opts))
            .unwrap();
        let _ = find_renames(&mut staged_diff);
        let mut raw = String::new();
        for idx in 0..staged_diff.deltas().len() {
            if let Ok(Some(mut patch)) = git2::Patch::from_diff(&staged_diff, idx)
                && let Ok(buf) = patch.to_buf()
            {
                raw.push_str(buf.as_str().unwrap_or_default());
            }
        }
        let expected = cap(
            normalize_patch_prefixes(&raw),
            COMMIT_PROMPT_PATCH_CAP,
            PATCH_TRUNCATION_SUFFIX,
        );
        let (patch, _files, _subjects) = commit_prompt_context(&dir).expect("prompt context");
        assert_eq!(patch, expected);
        assert_eq!(
            patch.chars().count(),
            COMMIT_PROMPT_PATCH_CAP + PATCH_TRUNCATION_SUFFIX.chars().count()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A remote branch under a different remote-side path (`origin/release/
    /// main`) must not make local `main` look published on the remote.
    #[test]
    fn branch_on_remote_matches_the_whole_branch_name_after_the_remote() {
        let dir = scratch_dir("remote-branch-suffix");
        let repo = git2::Repository::init(&dir).unwrap();
        repo.set_head("refs/heads/main").ok();
        repo.remote("origin", "https://example.com/example.git")
            .unwrap();
        let base = commit_files(
            &repo,
            &dir,
            &["base.txt".to_string()],
            "base",
            1_770_000_000,
            Some("refs/heads/main"),
            None,
        );
        repo.reference("refs/remotes/origin/release/main", base, false, "test")
            .unwrap();
        let found = probe(&dir).expect("probe");
        assert!(
            !found.branch_on_remote,
            "origin/release/main is not local main published on origin"
        );

        repo.reference("refs/remotes/origin/main", base, false, "test")
            .unwrap();
        let found = probe(&dir).expect("probe");
        assert!(
            found.branch_on_remote,
            "a real origin/main still marks the branch published"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod unpushed_cap_tests {
    use super::*;

    /// A repo with `origin` configured, a remote-tracking `origin/main` at the
    /// base commit, and `count` local commits on `main` ahead of it.
    fn repo_ahead_of_origin(name: &str, count: usize) -> (std::path::PathBuf, Vec<String>, String) {
        let dir =
            std::env::temp_dir().join(format!("ws-read-unpushed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        repo.set_head("refs/heads/main").ok();
        repo.remote("origin", "https://example.com/example.git")
            .unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        std::fs::write(dir.join("base.txt"), "base\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("base.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let base = repo
            .commit(Some("refs/heads/main"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        repo.reference("refs/remotes/origin/main", base, false, "test")
            .unwrap();

        let mut hashes = Vec::new();
        let mut parent = repo.find_commit(base).unwrap();
        for ix in 0..count {
            let name = format!("c{ix:02}.txt");
            std::fs::write(dir.join(&name), format!("{ix}\n")).unwrap();
            let mut index = repo.index().unwrap();
            index.add_path(Path::new(&name)).unwrap();
            index.write().unwrap();
            let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
            let oid = repo
                .commit(
                    Some("refs/heads/main"),
                    &sig,
                    &sig,
                    &format!("c{ix}"),
                    &tree,
                    &[&parent],
                )
                .unwrap();
            hashes.push(oid.to_string());
            parent = repo.find_commit(oid).unwrap();
        }
        (dir, hashes, base.to_string())
    }

    #[test]
    fn unpushed_hashes_keeps_every_hash_below_the_cap() {
        let (dir, hashes, base) = repo_ahead_of_origin("normal", 3);
        let found = unpushed_hashes(&dir).expect("unpushed hashes");
        let expected: HashSet<String> = hashes.iter().cloned().collect();
        assert_eq!(found, expected);
        assert!(!found.contains(&base), "the pushed base is hidden");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpushed_hashes_stops_at_the_injected_cap() {
        assert_eq!(UNPUSHED_WALK_CAP, 2000, "documented walk bound");
        let (dir, hashes, base) = repo_ahead_of_origin("cap", 5);
        let all: HashSet<String> = hashes.iter().cloned().collect();
        let full = unpushed_hashes(&dir).expect("full walk");
        assert_eq!(full, all);

        let capped = unpushed_hashes_bounded(&dir, 3).expect("capped walk");
        assert_eq!(capped.len(), 3, "the walk stops at the cap");
        assert!(capped.is_subset(&all));
        assert!(!capped.contains(&base));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// History walks HEAD, so a commit made on a detached HEAD must be in the
    /// unpushed set even though no local branch points at it.
    #[test]
    fn unpushed_hashes_includes_a_detached_head_commit() {
        let (dir, _hashes, base) = repo_ahead_of_origin("detached", 0);
        let repo = git2::Repository::open(&dir).unwrap();
        let base_oid = git2::Oid::from_str(&base).unwrap();
        repo.set_head_detached(base_oid).unwrap();

        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        std::fs::write(dir.join("detached.txt"), "detached\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("detached.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let parent = repo.find_commit(base_oid).unwrap();
        let detached = repo
            .commit(Some("HEAD"), &sig, &sig, "detached", &tree, &[&parent])
            .unwrap();

        let found = unpushed_hashes(&dir).expect("unpushed hashes");
        assert!(
            found.contains(&detached.to_string()),
            "a commit only on a detached HEAD is unpushed: {found:?}"
        );
        assert!(!found.contains(&base), "the pushed base is hidden");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The stopped merge the Changes band reads: the snapshot carries the source
/// name from `MERGE_MSG` and the unmerged paths, with no session state.
#[cfg(test)]
mod eol_patch_tests {
    use super::*;

    /// A repo whose one committed file uses CRLF, so the worktree copy below
    /// can go back with LF on some lines only.
    fn crlf_repo(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ws-read-eol-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        std::fs::write(dir.join("a.cs"), "one\r\ntwo\r\nthree\r\nfour\r\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.cs")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        dir
    }

    #[test]
    fn a_line_ending_mix_alone_is_no_patch() {
        let dir = crlf_repo("mixed");
        std::fs::write(dir.join("a.cs"), "one\ntwo\r\nthree\nfour\r\n").unwrap();
        let patch = change_file_patch(&dir, "a.cs", false).expect("a patch result");
        assert!(patch.is_empty(), "no content moved, so no rows: {patch:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_real_edit_keeps_only_its_pair_through_a_line_ending_mix() {
        let dir = crlf_repo("real");
        std::fs::write(dir.join("a.cs"), "one\ntwo\r\nTHREE\nfour\r\n").unwrap();
        let patch = change_file_patch(&dir, "a.cs", false).expect("a patch result");
        assert!(patch.contains("-three"), "patch was: {patch:?}");
        assert!(patch.contains("+THREE"), "patch was: {patch:?}");
        // one deletion and one addition: the EOL-only lines are context
        let del = patch
            .lines()
            .filter(|line| line.starts_with('-') && !line.starts_with("---"))
            .count();
        let add = patch
            .lines()
            .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
            .count();
        assert_eq!((del, add), (1, 1), "patch was: {patch:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod compare_tests {
    use super::*;

    /// A repo with `main` and a `feat` branch one commit ahead, so the compare
    /// has both a file and a commit to report.
    fn forked_repo(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ws-compare-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        repo.set_head("refs/heads/main").ok();
        std::fs::write(dir.join("base.txt"), "base\nsecond\nthird\nfourth\n").unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("base.txt")).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        let head = repo
            .find_commit(repo.revparse_single("main").unwrap().id())
            .unwrap();
        repo.branch("feat", &head, false).unwrap();

        std::fs::write(dir.join("feat.txt"), "one\ntwo\nthree\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("feat.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        repo.commit(
            Some("refs/heads/feat"),
            &sig,
            &sig,
            "add the feature",
            &tree,
            &[&head],
        )
        .unwrap();
        dir
    }

    #[test]
    fn a_compare_lists_the_branchs_files_and_commits() {
        let dir = forked_repo("files");
        let preview = compare(&dir, "main", "feat").expect("a compare");

        assert_eq!(preview.files.len(), 1);
        assert_eq!(preview.files[0].path, "feat.txt");
        assert_eq!(preview.files[0].status_code, "A");
        assert_eq!(preview.files[0].additions, Some(3));
        assert_eq!(preview.commits.len(), 1);
        assert_eq!(preview.commits[0].subject, "add the feature");
        assert_eq!(preview.commits[0].files, 1);
        assert!(preview.commits[0].committed_at.is_some());
        assert_eq!(preview.line_counts(), Some((3, 0)));
        assert!(!preview.stats_truncated);
        assert_eq!(preview.patches.len(), preview.files.len());
        let patch = preview.patch_for("feat.txt").expect("feat.txt patch");
        assert!(
            patch.contains("diff --git a/feat.txt b/feat.txt"),
            "{patch}"
        );
        assert!(patch.contains("@@ -0,0 +1,3 @@"), "{patch}");
        assert!(patch.contains("+one\n+two\n+three"), "{patch}");
        assert!(preview.patch_for("missing.txt").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Rename detection runs before patches are built, so a renamed file is
    /// keyed by its new row path and its patch carries the rename headers.
    #[test]
    fn a_renamed_file_patch_is_keyed_by_its_new_path() {
        let dir = forked_repo("rename");
        let repo = git2::Repository::open(&dir).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        std::fs::remove_file(dir.join("base.txt")).unwrap();
        std::fs::write(dir.join("renamed.txt"), "base\nsecond\nthird\nchanged\n").unwrap();
        let mut index = repo.index().unwrap();
        index.remove_path(Path::new("base.txt")).unwrap();
        index.add_path(Path::new("renamed.txt")).unwrap();
        index.write().unwrap();
        let feat = repo
            .find_commit(repo.revparse_single("feat").unwrap().id())
            .unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        repo.commit(
            Some("refs/heads/feat"),
            &sig,
            &sig,
            "rename base",
            &tree,
            &[&feat],
        )
        .unwrap();

        let preview = compare(&dir, "main", "feat").expect("a compare");
        let renamed = preview
            .files
            .iter()
            .find(|file| file.path == "renamed.txt")
            .expect("the renamed row");
        assert_eq!(renamed.status_code, "R");
        assert!(preview.files.iter().all(|file| file.path != "base.txt"));
        let patch = preview
            .patch_for("renamed.txt")
            .expect("the patch under the new path");
        assert!(patch.contains("rename from base.txt"), "{patch}");
        assert!(patch.contains("rename to renamed.txt"), "{patch}");
        assert!(patch.contains("-fourth"), "{patch}");
        assert!(patch.contains("+changed"), "{patch}");
        assert!(preview.patch_for("base.txt").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Three-dot: a base that moved on does not show up as removals.
    #[test]
    fn a_moved_base_does_not_read_as_removals() {
        let dir = forked_repo("three-dot");
        let repo = git2::Repository::open(&dir).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        // main gains a file the feature never saw
        std::fs::write(dir.join("later.txt"), "later\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("later.txt")).unwrap();
        index.write().unwrap();
        let main = repo
            .find_commit(repo.revparse_single("main").unwrap().id())
            .unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        repo.commit(
            Some("refs/heads/main"),
            &sig,
            &sig,
            "later",
            &tree,
            &[&main],
        )
        .unwrap();

        let preview = compare(&dir, "main", "feat").expect("a compare");

        assert!(
            preview.files.iter().all(|file| file.path != "later.txt"),
            "the base's own file stays out of the preview"
        );
        assert_eq!(preview.files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_branch_or_a_typo_is_no_compare() {
        let dir = forked_repo("guard");
        assert!(compare(&dir, "main", "main").is_none());
        assert!(compare(&dir, "main", "gone").is_none());
        assert!(compare(&dir, "  ", "feat").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod patch_prefix_tests {
    use super::*;

    #[test]
    fn rewrites_mnemonic_headers_without_losing_lines_or_paths() {
        let patch = "diff --git i/src/main.rs w/src/main.rs\n\
                     index 476a51b..bdf883c 100644\n\
                     --- i/src/main.rs\n\
                     +++ w/src/main.rs\n\
                     @@ -15,2 +15,3 @@\n\
                     \x20context\n\
                     +added\n";
        let normalized = normalize_patch_prefixes(patch);
        assert_eq!(
            normalized,
            "diff --git a/src/main.rs b/src/main.rs\n\
             index 476a51b..bdf883c 100644\n\
             --- a/src/main.rs\n\
             +++ b/src/main.rs\n\
             @@ -15,2 +15,3 @@\n\
             \x20context\n\
             +added\n",
        );
        // every header must still occupy its own row
        assert!(normalized.lines().any(|line| line == "+++ b/src/main.rs"));
        assert!(normalized.lines().any(|line| line.starts_with("@@ -15,2")));
    }

    #[test]
    fn keeps_plain_a_b_headers_and_a_missing_final_newline() {
        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new";
        assert_eq!(normalize_patch_prefixes(patch), patch);
    }

    #[test]
    fn leaves_unrecognized_header_shapes_alone() {
        let patch = "diff --git a/x b/x\n--- a/x\n+++ b/x\n";
        assert_eq!(normalize_patch_prefixes(patch), patch);
        assert_eq!(normalize_patch_prefixes(""), "");
    }
}

#[cfg(test)]
mod prompt_path_tests {
    use super::*;

    #[test]
    fn shapes_delta_paths_by_status() {
        assert_eq!(
            delta_prompt_path(Some("old.txt"), Some("new.txt")),
            Some("old.txt -> new.txt".into())
        );
        assert_eq!(
            delta_prompt_path(Some("a.rs"), Some("a.rs")),
            Some("a.rs".into())
        );
        assert_eq!(
            delta_prompt_path(None, Some("added.rs")),
            Some("added.rs".into())
        );
        assert_eq!(
            delta_prompt_path(Some("gone.rs"), None),
            Some("gone.rs".into())
        );
        assert_eq!(delta_prompt_path(None, None), None);
    }
}

#[cfg(test)]
mod snapshot_scale_tests {
    use super::*;

    /// A tree past [`MAX_EAGER_COUNTS`] skips the per-file patch work on the
    /// side that big — the status rows are still shaped, and the small staged
    /// side keeps its line counts.
    #[test]
    fn a_huge_worktree_skips_counts_but_keeps_the_rows() {
        let total = MAX_EAGER_COUNTS + 100;
        let dir = std::env::temp_dir().join(format!(
            "warp-station-snapshot-scale-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();

        for ix in 0..total {
            std::fs::write(dir.join(format!("f{ix:04}.txt")), "a\n").unwrap();
        }
        let mut index = repo.index().unwrap();
        for ix in 0..total {
            index.add_path(Path::new(&format!("f{ix:04}.txt"))).unwrap();
        }
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let signature = git2::Signature::now("T", "t@t").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "base", &tree, &[])
            .unwrap();

        // every file changes, and two of them are staged: the worktree side is
        // past the cap, the index side is not
        for ix in 0..total {
            std::fs::write(dir.join(format!("f{ix:04}.txt")), "a\nb\n").unwrap();
        }
        for ix in 0..2 {
            index.add_path(Path::new(&format!("f{ix:04}.txt"))).unwrap();
        }
        index.write().unwrap();

        let snapshot = change_snapshot(&dir).expect("a snapshot");
        assert_eq!(snapshot.status_files.len(), total);
        // the two staged files sit only on the index side
        assert_eq!(snapshot.staged_files.len(), 2);
        assert_eq!(snapshot.unstaged_files.len(), total - 2);
        assert!(
            snapshot.worktree_counts.is_empty(),
            "the big side earns no counts"
        );
        assert_eq!(
            snapshot.cached_counts.len(),
            2,
            "the small staged side keeps its counts"
        );
        assert_eq!(snapshot.merged_files().len(), total);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod stash_subject_tests {
    use super::stash_subject;

    #[test]
    fn a_wip_subject_splits_branch_and_base_subject() {
        let (branch, title) = stash_subject(
            "WIP on feat/changes-sheet: 5a10a60 fix(ui): keep the row inside the card",
        );
        assert_eq!(branch.as_deref(), Some("feat/changes-sheet"));
        assert_eq!(title, "fix(ui): keep the row inside the card");
    }

    #[test]
    fn a_named_stash_keeps_its_message_verbatim() {
        let (branch, title) = stash_subject("On main: wip: stash detail rail");
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(title, "wip: stash detail rail");

        let (branch, title) = stash_subject("On main: WIP on main: still my message");
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(title, "WIP on main: still my message");
    }

    #[test]
    fn detached_and_unknown_shapes_do_not_invent_a_branch() {
        let (branch, title) = stash_subject("WIP on (no branch): abc1234 detached work");
        assert_eq!(branch, None);
        assert_eq!(title, "detached work");

        let (branch, title) = stash_subject("On (no branch): detached named");
        assert_eq!(branch, None);
        assert_eq!(title, "detached named");

        let (branch, title) = stash_subject("custom reflog writer");
        assert_eq!(branch, None);
        assert_eq!(title, "custom reflog writer");
    }

    #[test]
    fn an_empty_wip_subject_falls_back_to_the_branch() {
        let (branch, title) = stash_subject("WIP on main: abc1234");
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(title, "main");
    }
}

#[cfg(test)]
mod pull_upstream_tests {
    use super::*;

    /// A repository on `main` with one commit and an `origin` remote; the
    /// caller writes the branch config it wants to exercise.
    fn repo(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ws-read-pull-upstream-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        repo.commit(Some("refs/heads/main"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        repo.set_head("refs/heads/main").unwrap();
        repo.remote("origin", "https://example.com/example.git")
            .unwrap();
        dir
    }

    fn set_config(dir: &Path, key: &str, value: &str) {
        let repo = git2::Repository::open(dir).unwrap();
        repo.config().unwrap().set_str(key, value).unwrap();
    }

    #[test]
    fn reads_the_configured_remote_and_single_merge_branch() {
        let dir = repo("tracked");
        set_config(&dir, "branch.main.remote", "origin");
        set_config(&dir, "branch.main.merge", "refs/heads/release/main");

        let upstream = pull_upstream(&dir).expect("upstream");
        assert_eq!(upstream.remote, "origin");
        assert_eq!(upstream.branch, "release/main");
        assert_eq!(upstream.merge_ref(), "refs/heads/release/main");
        assert_eq!(upstream.tracking_ref(), "refs/remotes/origin/release/main");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_merge_ref_is_an_octopus_and_is_not_narrowed() {
        let dir = repo("octopus");
        set_config(&dir, "branch.main.remote", "origin");
        set_config(&dir, "branch.main.merge", "refs/heads/main");
        {
            let repo = git2::Repository::open(&dir).unwrap();
            let mut config = repo.config().unwrap();
            config
                .set_multivar(
                    "branch.main.merge",
                    "^refs/heads/other$",
                    "refs/heads/other",
                )
                .unwrap();
        }
        assert_eq!(pull_upstream(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detached_head_and_untracked_branches_have_no_upstream() {
        let dir = repo("none");
        assert_eq!(pull_upstream(&dir), None, "no branch config");

        set_config(&dir, "branch.main.remote", "origin");
        set_config(&dir, "branch.main.merge", "refs/heads/main");
        assert!(pull_upstream(&dir).is_some());

        let oid = head_oid(&dir).expect("base commit");
        let repo = git2::Repository::open(&dir).unwrap();
        repo.set_head_detached(oid).unwrap();
        assert_eq!(pull_upstream(&dir), None, "detached HEAD");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_dot_remote_and_non_branch_merge_refs_are_not_narrowed() {
        let dir = repo("shapes");
        set_config(&dir, "branch.main.remote", ".");
        set_config(&dir, "branch.main.merge", "refs/heads/main");
        assert_eq!(pull_upstream(&dir), None, "local remote");

        set_config(&dir, "branch.main.remote", "origin");
        set_config(&dir, "branch.main.merge", "refs/tags/v1");
        assert_eq!(pull_upstream(&dir), None, "a tag is not a branch ref");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod base_branch_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ws-base-branch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-c")
            .arg("user.name=t")
            .arg("-c")
            .arg("user.email=t@example.com")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A repository with one commit on `main` and branches `develop` and
    /// `release` at the same commit.
    fn repo(name: &str) -> PathBuf {
        let dir = scratch(name);
        let repo = git2::Repository::init(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let oid = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        run(&dir, &["branch", "-m", "main"]);
        let commit = repo.find_commit(oid).unwrap();
        repo.branch("develop", &commit, false).unwrap();
        repo.branch("release", &commit, false).unwrap();
        dir
    }

    /// `git checkout -b <name> <parent>` records the named parent directly.
    #[test]
    fn a_branch_created_from_a_named_branch_uses_it_as_base() {
        let dir = repo("named");
        run(&dir, &["checkout", "-q", "-b", "feature/dev", "develop"]);
        assert_eq!(base_branch(&dir).as_deref(), Some("develop"));

        run(&dir, &["checkout", "-q", "-b", "feature/rel", "release"]);
        assert_eq!(base_branch(&dir).as_deref(), Some("release"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `git switch -c <name>` records `Created from HEAD`; HEAD's reflog names
    /// the branch it moved from.
    #[test]
    fn a_branch_created_from_head_uses_the_previous_branch() {
        let dir = repo("head");
        run(&dir, &["checkout", "-q", "develop"]);
        run(&dir, &["switch", "-q", "-c", "feature/head"]);
        assert_eq!(base_branch(&dir).as_deref(), Some("develop"));

        // switching back and forth later must not replace the creation parent
        run(&dir, &["checkout", "-q", "release"]);
        run(&dir, &["checkout", "-q", "feature/head"]);
        run(&dir, &["checkout", "-q", "main"]);
        run(&dir, &["checkout", "-q", "feature/head"]);
        assert_eq!(base_branch(&dir).as_deref(), Some("develop"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A branch started from a remote-tracking ref compares against the branch
    /// on the remote, not its `origin/`-prefixed name.
    #[test]
    fn a_remote_tracking_parent_maps_to_the_branch_name() {
        let dir = repo("remote");
        let repo = git2::Repository::open(&dir).unwrap();
        repo.remote("origin", "https://example.com/example.git")
            .unwrap();
        let oid = head_oid(&dir).expect("head");
        repo.reference("refs/remotes/origin/develop", oid, false, "test")
            .unwrap();
        run(
            &dir,
            &["checkout", "-q", "-b", "feature/remote", "origin/develop"],
        );
        assert_eq!(base_branch(&dir).as_deref(), Some("develop"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A setup branch created without a reflog (`git branch <name> <parent>`
    /// followed by a checkout) still records its named parent.
    #[test]
    fn a_branch_created_in_place_keeps_its_parent() {
        let dir = repo("in-place");
        run(&dir, &["branch", "feature/inplace", "release"]);
        run(&dir, &["checkout", "-q", "feature/inplace"]);
        assert_eq!(base_branch(&dir).as_deref(), Some("release"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A commit/tag start point, a vanished parent, a detached HEAD, a missing
    /// reflog and a directory that is not a repository all yield no base.
    #[test]
    fn no_branch_parent_yields_no_base() {
        let dir = repo("missing");
        let oid = head_oid(&dir).expect("head");
        run(
            &dir,
            &["checkout", "-q", "-b", "feature/commit", &oid.to_string()],
        );
        assert_eq!(base_branch(&dir), None, "a commit is not a branch");

        run(&dir, &["checkout", "-q", "-b", "feature/orphan", "develop"]);
        assert_eq!(base_branch(&dir).as_deref(), Some("develop"));
        run(&dir, &["branch", "-D", "develop"]);
        assert_eq!(base_branch(&dir), None, "the parent no longer exists");

        run(&dir, &["checkout", "-q", "--detach"]);
        assert_eq!(
            base_branch(&dir),
            None,
            "detached HEAD has no branch parent"
        );

        run(
            &dir,
            &[
                "-c",
                "core.logAllRefUpdates=false",
                "checkout",
                "-q",
                "-b",
                "feature/nolog",
            ],
        );
        assert_eq!(
            base_branch(&dir),
            None,
            "no reflog means no recorded parent"
        );

        let empty = scratch("empty");
        assert_eq!(base_branch(&empty), None, "not a repository");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }
}
