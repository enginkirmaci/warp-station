//! Global per-user locations. Every app's data lives under `~/.warp` — one
//! shared suite root carrying each app's own folder, the kit's `ui.json` and
//! the SnapIt settings; the notes store is user content in `~/notes`. Paths
//! are fixed to this layout; nothing relocates a folder on startup.

use std::path::PathBuf;
use warpui_kit_platform::paths as suite;

pub struct AppPaths;

impl AppPaths {
    /// The shared suite root, `~/.warp`.
    pub fn user_data_root() -> PathBuf {
        suite::suite_root()
    }
    /// This app's own folder, `~/.warp/station`.
    pub fn app_dir() -> PathBuf {
        suite::app_dir("station")
    }
    /// The one logs folder every app writes into, `~/.warp/logs`.
    pub fn logs_dir() -> PathBuf {
        suite::logs_dir()
    }
    pub fn settings_file() -> PathBuf {
        Self::app_dir().join("settings.json")
    }
    pub fn repos_cache_file() -> PathBuf {
        Self::app_dir().join("cache").join("repos.json")
    }
    pub fn notes_dir() -> PathBuf {
        suite::notes_store_root()
    }
    /// The assistant folder: one user-editable prompt template per wand
    /// (commit message, README, daily summary). General to the AI surface —
    /// it belongs to neither the OpenCode CLI nor warp-agent, so its name
    /// carries neither.
    pub fn assistant_dir() -> PathBuf {
        Self::app_dir().join("assistant")
    }
    /// The model catalog cache, beside the repo cache — both are throwaway
    /// catalogs the app rewrites from its source (the door, the repo tree).
    pub fn models_cache_file() -> PathBuf {
        Self::app_dir().join("cache").join("models.json")
    }
    /// The README content-hash cache for AI-derived repo tags. Regenerable:
    /// deleting it only makes the next AI tag pass run again.
    pub fn ai_tag_cache_file() -> PathBuf {
        Self::app_dir().join("cache").join("ai_tags.json")
    }
    /// The per-branch flow record behind the Changes strip. Regenerable: it
    /// carries no user setting and a deleted file only loses the strip's
    /// remembered step until the passes answer again.
    pub fn flow_cache_file() -> PathBuf {
        Self::app_dir().join("cache").join("flow.json")
    }
    /// Installed plugin packages, one folder per plugin id,
    /// `~/.warp/station/plugins/<id>/`.
    pub fn plugins_dir() -> PathBuf {
        Self::app_dir().join("plugins")
    }
    /// The root holding each plugin's private data,
    /// `~/.warp/station/plugin-data`.
    pub fn plugin_data_root() -> PathBuf {
        Self::app_dir().join("plugin-data")
    }
    /// One plugin's private data directory, `~/.warp/station/plugin-data/<id>/`.
    pub fn plugin_data_dir(plugin_id: &str) -> PathBuf {
        Self::plugin_data_root().join(plugin_id)
    }
    /// The root holding private loadable copies of native plugin libraries,
    /// `~/.warp/station/plugin-cache`. Packages stay replaceable while a
    /// library is loaded from its cache copy.
    pub fn plugin_cache_root() -> PathBuf {
        Self::app_dir().join("plugin-cache")
    }
    /// One native plugin's private cache directory,
    /// `~/.warp/station/plugin-cache/<id>/`.
    pub fn plugin_cache_dir(plugin_id: &str) -> PathBuf {
        Self::plugin_cache_root().join(plugin_id)
    }
}

/// $HOME on unix; USERPROFILE first on Windows — a POSIX-style $HOME leaked
/// from a Git Bash parent shell is not a valid Win32 path.
pub(crate) fn home() -> PathBuf {
    suite::home()
}

/// Folder-text identity: case-insensitive on Windows (the filesystem is),
/// exact on case-sensitive platforms.
pub fn same_folder_text(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Whether two folder spellings name the same folder on disk, including
/// aliases through a symlink or a different canonical prefix. The text compare
/// stays the fast path; only a mismatch canonicalizes both (an external door
/// may hand us `/mnt/...` while the scan list holds `/home/.../Developments`).
pub fn same_resolved_folder(a: &str, b: &str) -> bool {
    if same_folder_text(a, b) {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suite_root_and_the_app_folder_sit_under_home() {
        // a sibling test parks a scratch HOME while it seeds templates
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let root = AppPaths::user_data_root();
        assert_eq!(root, home().join(".warp"));
        assert_eq!(AppPaths::app_dir(), root.join("station"));
        assert_eq!(AppPaths::logs_dir(), root.join("logs"));
        assert_eq!(
            AppPaths::settings_file(),
            AppPaths::app_dir().join("settings.json")
        );
        assert_eq!(
            AppPaths::repos_cache_file(),
            AppPaths::app_dir().join("cache").join("repos.json")
        );
        assert_eq!(
            AppPaths::assistant_dir(),
            AppPaths::app_dir().join("assistant")
        );
        assert_eq!(
            AppPaths::models_cache_file(),
            AppPaths::app_dir().join("cache").join("models.json")
        );
        assert_eq!(
            AppPaths::ai_tag_cache_file(),
            AppPaths::app_dir().join("cache").join("ai_tags.json")
        );
        assert_eq!(
            AppPaths::plugins_dir(),
            root.join("station").join("plugins")
        );
        assert_eq!(
            AppPaths::plugin_data_root(),
            root.join("station").join("plugin-data")
        );
        assert_eq!(
            AppPaths::plugin_data_dir("example"),
            root.join("station").join("plugin-data").join("example")
        );
        assert_eq!(
            AppPaths::plugin_cache_root(),
            root.join("station").join("plugin-cache")
        );
        assert_eq!(
            AppPaths::plugin_cache_dir("example"),
            root.join("station").join("plugin-cache").join("example")
        );
        assert_eq!(AppPaths::notes_dir(), home().join("notes"));
    }

    #[test]
    fn the_flow_cache_sits_in_its_known_place() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            AppPaths::flow_cache_file(),
            AppPaths::app_dir().join("cache").join("flow.json")
        );
    }
}

#[cfg(test)]
mod resolved_folder_tests {
    use super::*;

    #[test]
    fn same_resolved_folder_follows_a_symlinked_parent() {
        let dir = std::env::temp_dir().join(format!(
            "warp-station-paths-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let real = dir.join("real");
        let link = dir.join("alias");
        std::fs::create_dir_all(real.join("repo")).expect("real repo");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let left = real.join("repo");
        let right = link.join("repo");
        if right.exists() {
            assert!(same_resolved_folder(
                &left.to_string_lossy(),
                &right.to_string_lossy()
            ));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
