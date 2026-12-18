//! Repo discovery: walks configured folders to the depth the caller asks for —
//! the listing scan takes `repos.max_scan_depth`, the Add-Repositories dialog
//! takes its own stepper, and both clamp to [MAX_SCAN_DEPTH] — honoring
//! leaf-name exclusions. Each repository it returns carries the tags it is
//! first added with: the platform folder name when its path contains it, plus
//! the derived root, parent-folder and language tags from `crate::tags`.

use crate::settings::ReposSettings;
use std::path::{Path, PathBuf};

/// The auto-tag for repos under the configured platform folder. Derived with
/// the other tags when the repository is first added; the store keeps it like
/// any other tag across rescans.
pub const PLATFORM_TAG: &str = "platform";

/// The deepest walk a scan may take, in folder levels below a scan root. One
/// shared bound, so the listing scan and the Add-Repositories dialog's stepper
/// cannot disagree about how deep "Max scan depth" reaches: past this a typed
/// value would walk a whole tree on every refresh.
pub const MAX_SCAN_DEPTH: i32 = 8;

#[derive(Clone, Debug)]
pub struct ScannedRepo {
    pub name: String,
    pub folder_path: PathBuf,
    pub solution_path: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RepoScanResult {
    pub repos: Vec<ScannedRepo>,
}

/// The tags one repository is added with: the platform tag when its path
/// contains the configured platform folder, plus the root, parent-folder and
/// language tags derived from its location under `root`. The store applies
/// these once, when the repository first enters the list; a rescan never
/// rewrites them.
pub fn repo_tags(repo: &Path, root: &Path, settings: &ReposSettings) -> Vec<String> {
    let platform = if settings.platform_folder_name.is_empty() {
        PLATFORM_TAG.to_string()
    } else {
        settings.platform_folder_name.clone()
    };
    let mut tags = Vec::new();
    if repo
        .to_string_lossy()
        .to_lowercase()
        .contains(&platform.to_lowercase())
    {
        tags.push(PLATFORM_TAG.to_string());
    }
    for tag in crate::tags::derived_tags(repo, Some(root)) {
        if !tags.iter().any(|known| known.eq_ignore_ascii_case(&tag)) {
            tags.push(tag);
        }
    }
    tags
}

/// Scoped scan for the Add-Repositories dialog: `root` wins over the
/// configured listing roots, so typing a folder actually searches that folder
/// instead of silently re-scanning the whole settings list.
pub fn scan_folder(
    settings: &ReposSettings,
    root: &Path,
    max_depth: Option<i32>,
) -> RepoScanResult {
    let mut scoped = settings.clone();
    scoped.repo_scan_folders = Some(vec![root.to_string_lossy().to_string()]);
    scan(&scoped, max_depth)
}

/// One scan pass. `max_depth: None` = the listing scan's default (each scan
/// root's direct children only); a `Some` value is a walk of that many levels
/// below each root, clamped to [MAX_SCAN_DEPTH]. Both the listing scan and the
/// Add-Repositories dialog pass their configured depth through here, so one
/// setting means the same walk in both places. Distinct by folder path,
/// name-sorted.
pub fn scan(settings: &ReposSettings, max_depth: Option<i32>) -> RepoScanResult {
    let roots = settings.repo_scan_folders.clone().unwrap_or_default();
    let git_pattern = if settings.git_folder_pattern.is_empty() {
        ".git".to_string()
    } else {
        settings.git_folder_pattern.clone()
    };
    let sln_patterns = parse_solution_patterns(&settings.solution_file_pattern);
    let excluded: Vec<String> = settings.excluded_folders.clone().unwrap_or_default();
    let effective_depth = max_depth.unwrap_or(1).clamp(1, MAX_SCAN_DEPTH);

    let mut repos: Vec<ScannedRepo> = Vec::new();
    for root in &roots {
        let root_path = Path::new(root);
        if !root_path.is_dir() {
            continue;
        }
        for dir in find_git_dirs(root_path, &git_pattern, 1, effective_depth, &excluded) {
            // a bare repo ("mirror.git") has no working tree to launch into;
            // taking its parent would register the containing folder as a
            // phantom repo, so skip it
            if is_bare_git_dir(&dir) {
                continue;
            }
            let Some(parent) = dir.parent() else { continue };
            let solution = first_solution_file(parent, &sln_patterns);
            let tags = repo_tags(parent, root_path, settings);
            repos.push(ScannedRepo {
                name: parent
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                folder_path: parent.to_path_buf(),
                solution_path: solution,
                tags,
            });
        }
    }

    repos.sort_by(|a, b| a.name.cmp(&b.name));
    repos.dedup_by(|a, b| {
        crate::paths::same_folder_text(
            &a.folder_path.to_string_lossy(),
            &b.folder_path.to_string_lossy(),
        )
    });
    RepoScanResult { repos }
}

/// Splits the solution pattern setting into individual patterns (comma- or
/// semicolon-separated); falls back to "*.sln".
fn parse_solution_patterns(pattern: &str) -> Vec<String> {
    let mut patterns: Vec<String> = pattern
        .split([',', ';'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    if patterns.is_empty() {
        patterns.push("*.sln".into());
    }
    patterns
}

fn first_solution_file(dir: &Path, patterns: &[String]) -> Option<String> {
    let mut found: Vec<String> = Vec::new();
    for pattern in patterns {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if matches_pattern(&name, pattern) {
                    found.push(entry.path().to_string_lossy().to_string());
                }
            }
        }
    }
    found.sort();
    found.into_iter().next()
}

/// Case-insensitive glob with a single '*' wildcard — the shape the settings
/// actually use ("*.sln", "*.slnx", "*.git").
fn matches_pattern(name: &str, pattern: &str) -> bool {
    let (name, pattern) = (name.to_lowercase(), pattern.to_lowercase());
    match pattern.split_once('*') {
        None => name == pattern,
        Some((prefix, suffix)) => {
            name.len() >= prefix.len() + suffix.len()
                && name.starts_with(prefix)
                && name.ends_with(suffix)
        }
    }
}

/// Whether the matched git dir is itself the repository — a bare checkout
/// (`git init --bare`, `git clone --bare`), whose `[core] bare` is set. A
/// worktree's `.git` dir carries the same file layout, so only the config
/// tells them apart; an unreadable config keeps the old behavior.
fn is_bare_git_dir(dir: &Path) -> bool {
    let Ok(config) = std::fs::read_to_string(dir.join("config")) else {
        return false;
    };
    let mut in_core = false;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_core = line.eq_ignore_ascii_case("[core]");
        } else if in_core
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("bare")
            && value.trim().eq_ignore_ascii_case("true")
        {
            return true;
        }
    }
    false
}

fn find_git_dirs(
    root: &Path,
    git_pattern: &str,
    depth: i32,
    max_depth: i32,
    excluded: &[String],
) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return found;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if matches_pattern(&name, git_pattern) {
            found.push(entry.path());
        } else if !excluded.iter().any(|ex| ex.eq_ignore_ascii_case(&name)) {
            subdirs.push(entry.path());
        }
    }
    if depth < max_depth {
        for sub in subdirs {
            found.extend(find_git_dirs(
                &sub,
                git_pattern,
                depth + 1,
                max_depth,
                excluded,
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(roots: Vec<String>) -> ReposSettings {
        ReposSettings {
            repo_scan_folders: Some(roots),
            ..Default::default()
        }
    }

    #[test]
    fn finds_direct_children_only_by_default() {
        // the real settings point scan folders AT repos — .git is a direct child
        let tmp = std::env::temp_dir().join(format!("dt-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("repo-a/.git")).unwrap();
        std::fs::create_dir_all(tmp.join("repo-a/deep/.git")).unwrap();
        std::fs::write(tmp.join("repo-a/a.slnx"), "").unwrap();

        let result = scan(
            &settings(vec![tmp.join("repo-a").to_string_lossy().to_string()]),
            None,
        );
        assert_eq!(result.repos.len(), 1);
        assert_eq!(result.repos[0].name, "repo-a");
        assert_eq!(
            result.repos[0].solution_path.as_deref(),
            tmp.join("repo-a").join("a.slnx").to_str()
        );
        let parent_tag = tmp
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        assert_eq!(result.repos[0].tags, vec![parent_tag, "csharp".to_string()]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn the_configured_depth_reaches_the_listing_scan() {
        // The listing scan used to pass None and stop at a scan root's own
        // checkout, so "Max scan depth" only ever moved the Add-Repositories
        // dialog: a repository one folder under a root never joined the list.
        // Depth counts folders walked from the root, and a checkout is found by
        // its `.git` child, so depth 1 is the root's own checkout and depth 3
        // reaches two folders below it.
        let tmp = std::env::temp_dir().join(format!("dt-scan-depth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("root");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("one/.git")).unwrap();
        std::fs::create_dir_all(root.join("one/two/.git")).unwrap();
        let roots = settings(vec![root.to_string_lossy().to_string()]);

        let names = |result: RepoScanResult| -> Vec<String> {
            result.repos.into_iter().map(|repo| repo.name).collect()
        };

        // each level adds exactly the next folder's checkout
        assert_eq!(
            names(scan(&roots, Some(1))),
            vec!["root"],
            "depth 1 stops at the root's own checkout"
        );
        assert_eq!(
            names(scan(&roots, Some(2))),
            vec!["one", "root"],
            "depth 2 reaches one folder below"
        );
        assert_eq!(
            names(scan(&roots, Some(3))),
            vec!["one", "root", "two"],
            "depth 3 reaches two folders below"
        );
        // the same walk the settings file asks for, through the value the
        // listing scan builds from `repos.max_scan_depth`
        let mut configured = roots.clone();
        configured.max_scan_depth = 2;
        assert_eq!(
            names(scan(&configured, Some(configured.max_scan_depth))),
            vec!["one", "root"],
            "the configured depth is the walk the scan takes"
        );
        // a typed value past the bound clamps instead of walking a whole tree
        assert_eq!(
            names(scan(&roots, Some(999))),
            vec!["one", "root", "two"],
            "an over-deep request stops at MAX_SCAN_DEPTH"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deep_scan_and_exclusions() {
        let tmp = std::env::temp_dir().join(format!("dt-scan-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("group/repo-b/.git")).unwrap();
        std::fs::create_dir_all(tmp.join("group/vendor/repo-c/.git")).unwrap();
        std::fs::create_dir_all(tmp.join("skip/repo-d/.git")).unwrap();

        let mut s = settings(vec![tmp.to_string_lossy().to_string()]);
        s.excluded_folders = Some(vec!["skip".into()]);
        let result = scan(&s, Some(4));
        let names: Vec<&str> = result.repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["repo-b", "repo-c"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn platform_folder_autotags() {
        let tmp = std::env::temp_dir().join("dt-scan-plat");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("platform/repo-p/.git")).unwrap();
        let result = scan(&settings(vec![tmp.to_string_lossy().to_string()]), Some(3));
        let root_tag = tmp
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        assert_eq!(
            result.repos[0].tags,
            vec![PLATFORM_TAG.to_string(), root_tag]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scan_derives_root_folder_and_language_tags() {
        let tmp = std::env::temp_dir().join(format!("dt-scan-derived-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("work");
        let repo = root.join("group").join("app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();

        let result = scan(&settings(vec![root.to_string_lossy().to_string()]), Some(3));
        assert_eq!(result.repos.len(), 1);
        assert_eq!(
            result.repos[0].tags,
            vec!["work".to_string(), "group".to_string(), "rust".to_string()]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scan_root_equal_to_the_repo_tags_parent_folder_and_language_only() {
        let tmp = std::env::temp_dir().join(format!("dt-scan-root-eq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("work").join("app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "").unwrap();

        let result = scan(&settings(vec![repo.to_string_lossy().to_string()]), Some(1));
        assert_eq!(result.repos.len(), 1);
        assert_eq!(
            result.repos[0].tags,
            vec!["work".to_string(), "rust".to_string()]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dialog_scan_is_scoped_to_the_typed_folder() {
        let tmp = std::env::temp_dir().join(format!("dt-scan-scoped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("typed/repo-typed/.git")).unwrap();
        std::fs::create_dir_all(tmp.join("elsewhere/repo-elsewhere/.git")).unwrap();

        let configured = settings(vec![tmp.join("elsewhere").to_string_lossy().to_string()]);
        let result = scan_folder(&configured, &tmp.join("typed"), Some(3));
        let names: Vec<&str> = result.repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["repo-typed"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bare_repos_are_skipped_not_mapped_to_their_parent() {
        // a "*.git" pattern matches bare checkouts too; registering their
        // parent folder as a repo made a phantom entry next to the real ones
        let tmp = std::env::temp_dir().join(format!("dt-scan-bare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let bare = tmp.join("container/origin.git");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(
            bare.join("config"),
            "[core]\n\trepositoryformatversion = 0\n\tbare = true\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.join("container/repo-x/.git")).unwrap();

        let mut s = settings(vec![tmp.to_string_lossy().to_string()]);
        s.git_folder_pattern = "*.git".into();
        let result = scan(&s, Some(3));
        let names: Vec<&str> = result.repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["repo-x"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
