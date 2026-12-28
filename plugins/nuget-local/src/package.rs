//! Package discovery and naming helpers: the recursive scan, the package
//! filter, the copy-folder computation and the `Id.Version.nupkg` parser.
//! Everything here is pure filesystem/path logic with no threads or processes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Recursive scan depth limit: the watch folder is walked up to ten directory
/// levels below it.
pub const WALK_DEPTH: usize = 10;

/// The copy folder sits next to the watch folder: `<watch>/nugets`. A blank
/// watch folder has no copy folder.
pub fn compute_copy_folder(watch_folder: &str) -> Option<String> {
    if watch_folder.trim().is_empty() {
        return None;
    }
    // join collapses a trailing separator, so "/src/pkg/" → "/src/pkg/nugets"
    Some(
        Path::new(watch_folder)
            .join("nugets")
            .to_string_lossy()
            .to_string(),
    )
}

/// Finds every file under `folder` matching `filter`, sorted by path.
pub fn scan_packages(folder: &Path, filter: &str) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    walk(folder, filter, 0, &mut found);
    found
}

fn walk(dir: &Path, filter: &str, depth: usize, found: &mut BTreeSet<PathBuf>) {
    if depth > WALK_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            walk(&path, filter, depth + 1, found);
        } else if file_type.is_file()
            && matches_filter(&entry.file_name().to_string_lossy(), filter)
        {
            found.insert(path);
        }
    }
}

/// "*.nupkg" style filter: `*`/empty matches everything, `*.ext` is a
/// case-insensitive extension check, anything else is a literal name.
pub fn matches_filter(name: &str, filter: &str) -> bool {
    let filter = filter.trim();
    if filter.is_empty() || filter == "*" {
        return true;
    }
    let lower_name = name.to_ascii_lowercase();
    match filter.strip_prefix("*.") {
        Some(ext) => lower_name.ends_with(&ext.to_ascii_lowercase()),
        None => lower_name == filter.to_ascii_lowercase(),
    }
}

/// (id, version) from "Id.Version.nupkg" — the leftmost dot whose remainder
/// is version-shaped.
pub fn extract_package_info(file_name: &str) -> Option<(String, String)> {
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".nupkg") {
        return None;
    }
    let stem = &file_name[..file_name.len() - 6];
    for (index, _) in stem.match_indices('.') {
        let (id, version) = (&stem[..index], &stem[index + 1..]);
        if is_version(version) {
            return Some((id.to_string(), version.to_string()));
        }
    }
    None
}

fn is_version(candidate: &str) -> bool {
    let mut chars = candidate.chars();
    chars.next().is_some_and(|c| c.is_ascii_digit())
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn extracts_id_and_version() {
        assert_eq!(
            extract_package_info("MyLib.1.2.3.nupkg"),
            Some(("MyLib".into(), "1.2.3".into()))
        );
        assert_eq!(
            extract_package_info("Microsoft.Extensions.Logging.8.0.1.nupkg"),
            Some(("Microsoft.Extensions.Logging".into(), "8.0.1".into()))
        );
        assert_eq!(
            extract_package_info("Pkg.2.0.0-beta.1+build.nupkg"),
            Some(("Pkg".into(), "2.0.0-beta.1+build".into()))
        );
        assert_eq!(extract_package_info("readme.txt"), None);
        assert_eq!(extract_package_info("NoVersion.nupkg"), None);
        assert_eq!(extract_package_info(".nupkg"), None);
    }

    #[test]
    fn filters_package_files() {
        assert!(matches_filter("a.NUPKG", "*.nupkg"));
        assert!(!matches_filter("a.zip", "*.nupkg"));
        assert!(matches_filter("anything.bin", "*"));
        assert!(matches_filter("anything.bin", ""));
        assert!(matches_filter("exact.dll", "exact.dll"));
        assert!(matches_filter("EXACT.DLL", "exact.dll"));
        assert!(!matches_filter("other.dll", "exact.dll"));
    }

    #[test]
    fn copy_folder_sits_next_to_the_watch_folder() {
        assert_eq!(
            compute_copy_folder("/src/packages").as_deref(),
            Some(Path::new("/src/packages").join("nugets").to_str().unwrap())
        );
        assert_eq!(
            compute_copy_folder("/src/packages/").as_deref(),
            Some(Path::new("/src/packages").join("nugets").to_str().unwrap())
        );
        assert_eq!(compute_copy_folder("  "), None);
        assert_eq!(compute_copy_folder(""), None);
    }

    #[test]
    fn scan_packages_recurses_matching_files_and_sorts_them() {
        let dir = TempDir::new("scan");
        let root = dir.path().join("builds");
        let nested = root.join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        let first = root.join("Alpha.1.0.0.nupkg");
        let second = nested.join("Beta.2.0.0.NUPKG");
        std::fs::write(&first, b"a").unwrap();
        std::fs::write(&second, b"b").unwrap();
        std::fs::write(nested.join("ignored.zip"), b"c").unwrap();
        std::fs::write(root.join("readme.txt"), b"d").unwrap();

        let found = scan_packages(&root, "*.nupkg");
        let expected: BTreeSet<PathBuf> = [first, second].into_iter().collect();
        assert_eq!(found, expected);
        assert!(scan_packages(&dir.path().join("missing"), "*.nupkg").is_empty());
    }

    #[test]
    fn scan_packages_stops_eleven_levels_below_the_watch_folder() {
        let dir = TempDir::new("scan-depth");
        let root = dir.path().join("builds");
        std::fs::create_dir_all(&root).unwrap();
        let mut current = root.clone();
        for level in 1..=11 {
            current = current.join(format!("level{level}"));
            std::fs::create_dir_all(&current).unwrap();
            if level == 10 || level == 11 {
                std::fs::write(current.join(format!("Pkg{level}.1.0.0.nupkg")), b"payload")
                    .unwrap();
            }
        }

        let found = scan_packages(&root, "*.nupkg");
        assert_eq!(found.len(), 1, "only depth 10 is scanned: {found:?}");
        assert!(
            found
                .iter()
                .all(|path| path.file_name().unwrap() == "Pkg10.1.0.0.nupkg")
        );
    }
}
