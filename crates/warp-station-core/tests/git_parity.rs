//! Parity harness: the git2 read layer against real `git` CLI output on this
//! very repository. Skips silently when the repo (or git) is not available, so
//! the suite stays runnable anywhere.

use std::path::Path;
use std::process::Command;
use warp_station_core::git::read;

fn repo_root() -> Option<std::path::PathBuf> {
    // tests/ lives under the crate; the workspace repo is three levels up
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.ancestors().nth(2)?.to_path_buf();
    root.join(".git").is_dir().then_some(root)
}

fn git(args: &[&str]) -> Option<String> {
    let root = repo_root()?;
    let out = Command::new("git")
        .args(args)
        .current_dir(&root)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

fn require() -> Option<std::path::PathBuf> {
    let root = repo_root()?;
    git(&["rev-parse"]).is_some().then_some(root)
}

/// Runs `git` in a scratch repository the probe owns: an identity and no
/// signing, so the probe never depends on this machine's git config.
fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=warp-station probe",
            "-c",
            "user.email=probe@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// One commit on the scratch repository's current branch, returning its hash.
fn commit_in(dir: &Path, subject: &str, body: &str) -> String {
    git_in(
        dir,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            subject,
            "-m",
            body,
        ],
    );
    git_in(dir, &["rev-parse", "HEAD"])
}

#[test]
fn probe_matches_cli_status() {
    let Some(root) = require() else { return };
    let probe = read::probe(&root).expect("probe");

    let porcelain = git(&["status", "--porcelain=v1", "--untracked-files=all"]).unwrap_or_default();
    let cli_count = porcelain.lines().filter(|l| !l.trim().is_empty()).count();
    assert_eq!(
        probe.modified_count as usize, cli_count,
        "modified count vs porcelain"
    );

    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let branch = branch.trim();
    // A tag checkout is detached and git prints `HEAD`; the probe names that
    // state `(detached)` for the UI.
    let expected = if branch == "HEAD" {
        "(detached)"
    } else {
        branch
    };
    assert_eq!(probe.branch_name.as_deref(), Some(expected));

    let head_count = git(&["rev-list", "--count", "HEAD"]).unwrap_or_default();
    assert!(head_count.trim().parse::<usize>().is_ok_and(|n| n > 0));
    assert!(probe.last_commit_at.is_some());
}

#[test]
fn change_snapshot_matches_cli_diffs() {
    let Some(root) = require() else { return };
    let snapshot = read::change_snapshot(&root).expect("snapshot");

    // staged side vs `git diff --cached --name-only` (status staged entries are
    // a superset only when renames/binary diverge — for this repo they match)
    let cached = git(&["diff", "--cached", "--name-only"]).unwrap_or_default();
    let cached_names: Vec<&str> = cached
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    for name in &cached_names {
        assert!(
            snapshot.staged_files.iter().any(|f| f.path == *name),
            "staged side missing {name}"
        );
    }

    // unstaged side vs `git diff --name-only` plus untracked
    let unstaged = git(&["diff", "--name-only"]).unwrap_or_default();
    for name in unstaged.lines().map(str::trim).filter(|l| !l.is_empty()) {
        assert!(
            snapshot.unstaged_files.iter().any(|f| f.path == name),
            "unstaged side missing {name}"
        );
    }
    let untracked = git(&["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    for name in untracked.lines().map(str::trim).filter(|l| !l.is_empty()) {
        assert!(
            snapshot
                .unstaged_files
                .iter()
                .any(|f| f.path == name && f.status_code == "?"),
            "untracked missing from unstaged: {name}"
        );
    }
}

#[test]
fn recent_commits_match_log() {
    let Some(root) = require() else { return };
    let commits = read::recent_commits(&root).expect("commits");
    let log = git(&["log", "-10", "--pretty=%s"]).unwrap_or_default();
    let subjects: Vec<&str> = log.lines().collect();
    assert_eq!(commits.len(), subjects.len());
    for (commit, subject) in commits.iter().zip(subjects) {
        assert_eq!(commit.subject, subject);
        assert_eq!(commit.hash.len(), 40);
    }
}

#[test]
fn branches_and_remotes_match_cli() {
    let Some(root) = require() else { return };
    let branches = read::branches(&root).expect("branches");
    let local =
        git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"]).unwrap_or_default();
    let local_names: Vec<String> = local.lines().map(str::trim).map(str::to_string).collect();
    let ours_locals: Vec<&str> = branches
        .iter()
        .filter(|b| b.kind == warp_station_core::model::GitBranchKind::Local)
        .map(|b| b.name.as_str())
        .collect();
    assert_eq!(
        ours_locals,
        local_names.iter().map(|s| s.as_str()).collect::<Vec<_>>()
    );

    if read::default_remote_name(&root).is_some() {
        let remote = git(&["remote"]).unwrap_or_default();
        assert!(remote.trim().contains("origin"));
    }
}

#[test]
fn commit_prompt_context_matches_cli() {
    let Some(root) = require() else { return };
    let Some((patch, files, subjects)) = read::commit_prompt_context(&root) else {
        panic!("commit_prompt_context returned None");
    };

    // file list vs `git diff --cached --name-only`; a rename pair reads
    // "old -> new" and the CLI name-only line is the new side
    let cached = git(&["diff", "--cached", "--name-only"]).unwrap_or_default();
    let cli_names: Vec<&str> = cached
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let our_names: Vec<String> = files
        .iter()
        .map(|path| {
            path.rsplit_once(" -> ")
                .map(|(_, new)| new.to_string())
                .unwrap_or_else(|| path.clone())
        })
        .collect();
    assert_eq!(
        our_names.len(),
        cli_names.len(),
        "staged count vs CLI: {files:?}"
    );
    for (ours, cli) in our_names.iter().zip(&cli_names) {
        assert_eq!(ours, cli);
    }
    if cli_names.is_empty() {
        assert!(
            patch.is_empty(),
            "no staged files but a non-empty patch head"
        );
    } else {
        assert!(
            patch.contains("diff --git "),
            "patch head: {}",
            &patch[..patch.len().min(80)]
        );
    }

    let log = git(&["log", "-10", "--pretty=%s"]).unwrap_or_default();
    let cli_subjects: Vec<&str> = log.lines().collect();
    assert_eq!(subjects.len(), cli_subjects.len());
    for (ours, cli) in subjects.iter().zip(&cli_subjects) {
        assert_eq!(ours, cli);
    }
}

#[test]
fn unpushed_hashes_answerable() {
    let Some(root) = require() else { return };
    if git(&["remote"]).unwrap_or_default().trim().is_empty() {
        assert!(read::unpushed_hashes(&root).is_none());
    } else {
        assert!(read::unpushed_hashes(&root).is_some());
    }
}

#[test]
fn the_pull_prefill_matches_the_log() {
    let Some(root) = require() else { return };
    let head = git(&["rev-parse", "HEAD"]).unwrap_or_default();
    let base = git(&["rev-parse", "HEAD~1"]).unwrap_or_default();
    if head.trim().is_empty() || base.trim().is_empty() {
        return;
    }
    let (subject, body) = read::pull_prefill(&root, base.trim(), head.trim()).expect("prefill");
    let cli_subject = git(&["log", "-1", "--format=%s"]).unwrap_or_default();
    assert_eq!(subject, cli_subject.trim(), "tip subject");
    let cli_body = git(&["log", "-1", "--format=%b"]).unwrap_or_default();
    assert_eq!(
        body.trim(),
        cli_body.trim(),
        "the tip commit's body is the description"
    );
}

/// The tip's subject and body are the contract, so the probe builds its own
/// history instead of leaning on this repository's latest two commits: one
/// commit names both fields, and the bodies of the rest of the range — the
/// base's, already on the branch the pull lands on, included — stay out.
#[test]
fn the_pull_prefill_takes_the_tip_body_and_drops_the_rest() {
    let dir = tempfile::tempdir().expect("scratch repo");
    let root = dir.path();
    git_in(root, &["init", "--quiet", "--initial-branch=main"]);
    let base = commit_in(
        root,
        "base subject",
        "the base body is already on the branch",
    );
    let first = commit_in(root, "first subject", "the first body");
    let tip = commit_in(root, "tip subject", "the tip body");

    let (subject, body) = read::pull_prefill(root, &base, &tip).expect("prefill");
    assert_eq!(subject, "tip subject", "the tip subject is the title");
    assert_eq!(
        body.trim(),
        "the tip body",
        "the tip body is the description"
    );
    assert!(
        !body.contains("the first body"),
        "an earlier commit's body stays out: {body:?}"
    );
    assert!(
        !body.contains("the base body is already on the branch"),
        "the base commit is outside the range: {body:?}"
    );
    assert!(
        !body.contains("first subject"),
        "bodies carry no subjects: {body:?}"
    );

    // a single-commit range is the common case: the value is the same
    let (_, one) = read::pull_prefill(root, &first, &tip).expect("prefill");
    assert_eq!(one.trim(), "the tip body");

    // a branch compared with itself has nothing to land, so it has no body
    let (_, same) = read::pull_prefill(root, &tip, &tip).expect("prefill");
    assert_eq!(same, "", "an empty range carries no body");
}

/// The stash list is a git2 read, and `git stash list` is what it must match:
/// same entries, same order, same message the band shows. The read used to be
/// that command, and on Windows each run flashed a console on the refresh path
/// (the file's own `spawn_guard` probe now pins that it stays in-process).
#[test]
fn stash_entries_match_the_cli_list() {
    let dir = tempfile::tempdir().expect("scratch repo");
    let root = dir.path();
    git_in(root, &["init", "-q"]);
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    git_in(root, &["add", "a.txt"]);
    git_in(root, &["commit", "-q", "-m", "first"]);

    // no stash yet: an empty list, not an error
    assert!(
        read::stash_entries(root).is_empty(),
        "a repository with no stash reads as empty"
    );

    // a plain stash keeps git's `WIP on <branch>` banner; the band shows the
    // branch instead
    std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
    git_in(root, &["stash", "push", "-q"]);
    // and an explicit -m becomes `On <branch>: <message>`
    std::fs::write(root.join("a.txt"), "one\nthree\n").unwrap();
    git_in(root, &["stash", "push", "-q", "-m", "a named stash"]);

    let ours = read::stash_entries(root);
    let cli = git_in(root, &["stash", "list", "--format=%gd"]);
    let references: Vec<&str> = cli.lines().collect();
    assert_eq!(ours.len(), references.len(), "one entry per stash line");
    assert_eq!(ours.len(), 2);
    for (position, (entry, reference)) in ours.iter().zip(&references).enumerate() {
        assert_eq!(&entry.reference, reference, "newest first, git's own refs");
        assert_eq!(
            entry.index, position,
            "row {position} is stash@{{{position}}}"
        );
    }
    assert_eq!(
        ours[0].message, "a named stash",
        "an -m stash shows its message"
    );
    assert!(
        !ours[1].message.starts_with("WIP on "),
        "the branch replaces git's WIP banner: {:?}",
        ours[1].message
    );

    // dropping the newest leaves the older one in the index-0 slot
    git_in(root, &["stash", "drop", "-q", "stash@{0}"]);
    let after = read::stash_entries(root);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].reference, "stash@{0}");
    assert_eq!(
        after[0].message, ours[1].message,
        "the older stash moves up"
    );
}
