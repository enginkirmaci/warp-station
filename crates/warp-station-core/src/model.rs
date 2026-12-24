//! Plain data types shared by the git read layer, the CLI mutation layer and
//! the app store. Everything here is immutable once returned; the store owns
//! the mutable copies the UI renders.

use chrono::{DateTime, Local};
use std::time::SystemTime;

/// One working-tree change. `status_code` is the porcelain status ("M", "A",
/// "?"…); for staged+unstaged combinations the two XY characters are kept
/// verbatim. Counts come from the numstat diffs and are `None` for untracked
/// and binary files.
#[derive(Clone, Debug, PartialEq)]
pub struct GitChangedFile {
    pub path: String,
    pub status_code: String,
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
}

impl GitChangedFile {
    pub fn has_counts(&self) -> bool {
        self.additions.is_some() || self.deletions.is_some()
    }

    /// The status letter as the UI shows it — "U" for untracked (VS Code's
    /// letter). A merged two-sided code (".M", "M.") shows the side that
    /// changed, the index when both did.
    pub fn display_status_code(&self) -> &str {
        if self.status_code == "?" {
            return "U";
        }
        let code = self.status_code.trim_matches('.');
        code.get(..1).unwrap_or(code)
    }
}

/// One recent commit for the Changes tab's history list.
#[derive(Clone, Debug)]
pub struct GitCommitInfo {
    pub hash: String,
    pub subject: String,
    pub author: Option<String>,
    pub date: DateTime<Local>,
}

impl GitCommitInfo {
    pub fn short_hash(&self) -> &str {
        if self.hash.len() <= 7 {
            &self.hash
        } else {
            &self.hash[..7]
        }
    }

    pub fn initials(&self) -> String {
        let Some(author) = self.author.as_deref().filter(|a| !a.trim().is_empty()) else {
            return "?".into();
        };
        let parts: Vec<&str> = author.split_whitespace().collect();
        match parts.as_slice() {
            // a byte slice would panic on a multi-byte first char ("Žan")
            [only] => only
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string(),
            [first, .., last] => {
                let f = first
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                let l = last
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                format!("{f}{l}")
            }
            _ => "?".into(),
        }
    }
}

/// One commit's changed files plus the message body after the subject block.
#[derive(Clone, Debug)]
pub struct GitCommitDetails {
    pub hash: String,
    pub files: Vec<GitChangedFile>,
    pub body: Option<String>,
    /// True when the diff had more deltas than the eager line-stat budget:
    /// the rows past the budget carry `None` counts and the totals below
    /// would be an undercount, so callers must not present them as exact.
    pub stats_truncated: bool,
}

impl GitCommitDetails {
    /// `+adds −dels` across the commit, or `None` when the line-stat cap
    /// stopped before every changed file had counts.
    pub fn line_counts(&self) -> Option<(u64, u64)> {
        if self.stats_truncated {
            return None;
        }
        Some(self.files.iter().fold((0, 0), |(adds, dels), file| {
            (
                adds + u64::from(file.additions.unwrap_or(0)),
                dels + u64::from(file.deletions.unwrap_or(0)),
            )
        }))
    }
}

/// One repo's parsed change probes: the status entries shaped for the flat
/// list and the staged/unstaged split, plus the per-side numstat maps the
/// views merge with different rules.
#[derive(Clone, Debug, Default)]
pub struct GitChangeSnapshot {
    pub status_files: Vec<GitChangedFile>,
    pub staged_files: Vec<GitChangedFile>,
    pub unstaged_files: Vec<GitChangedFile>,
    pub worktree_counts: std::collections::HashMap<String, (Option<u32>, Option<u32>)>,
    pub cached_counts: std::collections::HashMap<String, (Option<u32>, Option<u32>)>,
}

impl GitChangeSnapshot {
    /// The flat file list with merged counts: the worktree diff first, the
    /// staged (cached) diff layered on top, so a path present in both reports
    /// its staged counts. Untracked and binary files stay count-less.
    pub fn merged_files(&self) -> Vec<GitChangedFile> {
        let mut counts = self.worktree_counts.clone();
        for (path, count) in &self.cached_counts {
            counts.insert(path.clone(), *count);
        }
        self.status_files
            .iter()
            .map(|file| match counts.get(&file.path) {
                Some((additions, deletions)) => GitChangedFile {
                    additions: *additions,
                    deletions: *deletions,
                    ..file.clone()
                },
                None => file.clone(),
            })
            .collect()
    }

    /// The staged/unstaged split with per-side counts applied.
    pub fn change_groups(&self) -> (Vec<GitChangedFile>, Vec<GitChangedFile>) {
        let apply =
            |files: &[GitChangedFile],
             counts: &std::collections::HashMap<String, (Option<u32>, Option<u32>)>| {
                files
                    .iter()
                    .map(|file| match counts.get(&file.path) {
                        Some((additions, deletions)) => GitChangedFile {
                            additions: *additions,
                            deletions: *deletions,
                            ..file.clone()
                        },
                        None => file.clone(),
                    })
                    .collect()
            };
        (
            apply(&self.staged_files, &self.cached_counts),
            apply(&self.unstaged_files, &self.worktree_counts),
        )
    }
}

/// One commit made on the queried day (empty files for a merge commit).
#[derive(Clone, Debug)]
pub struct GitDayCommit {
    pub hash: String,
    pub subject: String,
    pub author: Option<String>,
    pub when: DateTime<Local>,
    pub files: Vec<GitChangedFile>,
}

/// One repo's activity for a single local day.
#[derive(Clone, Debug)]
pub struct GitDayActivity {
    pub branch_name: Option<String>,
    pub commits: Vec<GitDayCommit>,
    pub uncommitted_files: Vec<GitChangedFile>,
}

impl GitDayActivity {
    pub fn empty() -> Self {
        Self {
            branch_name: None,
            commits: Vec::new(),
            uncommitted_files: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.commits.is_empty() && self.uncommitted_files.is_empty()
    }
}

/// What a branch dropdown row represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitBranchKind {
    /// A local branch; selecting it checks it out.
    Local,
    /// A remote-tracking branch; selecting it checks out the local tracking equivalent.
    Remote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitBranchRef {
    pub name: String,
    pub kind: GitBranchKind,
}

/// One stash entry as the Changes sheet lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashEntry {
    /// The index git's own commands take: `0` is the newest.
    pub index: usize,
    /// `stash@{0}`, the ref a person would type.
    pub reference: String,
    /// The stash commit's full object id. Reflog indices shift after every
    /// push/pop/drop; the sheet selects, caches and dispatches by this id and
    /// resolves the current `stash@{n}` only when a verb runs.
    pub hash: String,
    /// The title the list shows: the base commit's subject for git's own
    /// `WIP on <branch>: <sha> <subject>` line (the branch when that subject
    /// is empty), the message for an `On <branch>: <message>` entry, and the
    /// reflog subject verbatim when it is neither shape.
    pub message: String,
    /// The branch the stash was made on, or `None` for a detached stash or an
    /// unrecognised reflog shape.
    pub branch: Option<String>,
    /// When the stash entry was written, from the reflog committer's clock.
    pub when: DateTime<Local>,
}

/// One stash entry's changed files, read on demand for the sheet's detail.
#[derive(Clone, Debug)]
pub struct GitStashDetails {
    /// The stash commit's full object id.
    pub hash: String,
    /// Tracked files first, then any files held by the untracked parent.
    pub files: Vec<GitChangedFile>,
    /// True when the diff had more deltas than the line-stat budget: rows
    /// past the budget carry `None` counts and the totals are an undercount.
    pub stats_truncated: bool,
}

impl GitStashDetails {
    /// `+adds −dels` across the stash, or `None` when the line-stat cap
    /// stopped before every changed file had counts.
    pub fn line_counts(&self) -> Option<(u64, u64)> {
        if self.stats_truncated {
            return None;
        }
        Some(self.files.iter().fold((0, 0), |(adds, dels), file| {
            (
                adds + u64::from(file.additions.unwrap_or(0)),
                dels + u64::from(file.deletions.unwrap_or(0)),
            )
        }))
    }
}

/// One stash entry's list summary for the sheet's rail: the file count and
/// line totals without building every per-file patch in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitStashSummary {
    pub hash: String,
    /// Every changed file, including untracked files held by the third parent.
    pub files: usize,
    pub additions: u64,
    pub deletions: u64,
    /// True when the shared line-stat budget stopped before every file in the
    /// batch had counts.
    pub stats_truncated: bool,
}

impl GitStashSummary {
    /// `+adds −dels` when the batch stayed inside the line-stat budget.
    pub fn line_counts(&self) -> Option<(u64, u64)> {
        if self.stats_truncated {
            return None;
        }
        Some((self.additions, self.deletions))
    }
}

/// One commit a branch would bring, as the new-pull-request preview lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareCommit {
    pub hash: String,
    pub subject: String,
    pub author: Option<String>,
    /// RFC 3339, the shape the pull request's own commits carry.
    pub committed_at: Option<String>,
    pub files: usize,
}

impl CompareCommit {
    pub fn short_hash(&self) -> &str {
        if self.hash.len() <= 7 {
            &self.hash
        } else {
            &self.hash[..7]
        }
    }
}

/// What one branch would bring to another: the files and the commits a new
/// pull request previews before it exists. `base...head` (three-dot), so a
/// base that moved on does not read as removals.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComparePreview {
    pub files: Vec<GitChangedFile>,
    pub commits: Vec<CompareCommit>,
    /// True when more deltas existed than the eager line-stat budget: files
    /// past the budget keep their row with `None` counts, and the totals are
    /// not exact.
    pub stats_truncated: bool,
    /// Each changed file's unified diff text, keyed by its row path (the new
    /// path for a rename), capped per file. Lets the preview render a file
    /// without another git read; binary or mode-only rows map to an empty
    /// string.
    pub patches: std::collections::HashMap<String, String>,
}

impl ComparePreview {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.commits.is_empty()
    }

    /// The capped unified diff for one changed file row, when that path is in
    /// the preview.
    pub fn patch_for(&self, path: &str) -> Option<&str> {
        self.patches.get(path).map(String::as_str)
    }

    /// `+adds −dels` across the preview, or `None` when the line-stat cap
    /// stopped before every file had counts.
    pub fn line_counts(&self) -> Option<(u64, u64)> {
        if self.stats_truncated {
            return None;
        }
        Some(self.files.iter().fold((0, 0), |(adds, dels), file| {
            (
                adds + u64::from(file.additions.unwrap_or(0)),
                dels + u64::from(file.deletions.unwrap_or(0)),
            )
        }))
    }
}

/// One worktree of a repository, as the Worktrees tab lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeRow {
    /// The worktree's own folder.
    pub path: String,
    /// The branch it is checked out on, or its folder name when detached.
    pub branch: String,
    /// Uncommitted files in that checkout.
    pub dirty: u32,
    /// Commits ahead of and behind its upstream, from the same probe the
    /// repository row uses.
    pub ahead: u32,
    pub behind: u32,
    /// The checkout folder's birth time, the only creation stamp git does not
    /// record. `None` when the folder is gone or the filesystem keeps no
    /// birth time.
    pub created: Option<SystemTime>,
    /// Git considers the checkout gone (prunable): the folder it names is no
    /// longer on disk.
    pub missing: bool,
}

/// Outcome of one sync command: success, the actionable stderr line on
/// failure, or a user abort (neither success nor a git error).
#[derive(Clone, Debug)]
pub struct GitSyncResult {
    pub success: bool,
    pub error: Option<String>,
    pub cancelled: bool,
}

impl GitSyncResult {
    pub fn ok() -> Self {
        Self {
            success: true,
            error: None,
            cancelled: false,
        }
    }

    pub fn err(error: Option<String>) -> Self {
        Self {
            success: false,
            error,
            cancelled: false,
        }
    }

    pub fn cancelled() -> Self {
        Self {
            success: false,
            error: None,
            cancelled: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(author: Option<&str>) -> GitCommitInfo {
        GitCommitInfo {
            hash: "0123456789abcdef".into(),
            subject: "s".into(),
            author: author.map(str::to_string),
            date: Local::now(),
        }
    }

    #[test]
    fn the_status_letter_reads_one_side_of_a_merged_code() {
        let shown = |code: &str| {
            GitChangedFile {
                path: "a".into(),
                status_code: code.into(),
                additions: None,
                deletions: None,
            }
            .display_status_code()
            .to_string()
        };

        assert_eq!(shown(".M"), "M");
        assert_eq!(shown("A."), "A");
        assert_eq!(shown("MD"), "M", "the index side wins when both changed");
        assert_eq!(shown("D"), "D", "a one-sided code passes through");
        assert_eq!(shown("?"), "U");
    }

    #[test]
    fn initials_handles_multi_byte_and_missing_authors() {
        // a byte-slice regression: single-token "Ünal" panicked on a
        // non-char boundary
        assert_eq!(commit(Some("Ünal")).initials(), "Ü");
        assert_eq!(commit(Some("Žan Koder")).initials(), "ŽK");
        assert_eq!(commit(Some("Emil Detjen")).initials(), "ED");
        assert_eq!(commit(Some("madonna")).initials(), "M");
        assert_eq!(commit(Some("   ")).initials(), "?");
        assert_eq!(commit(None).initials(), "?");
    }
}
