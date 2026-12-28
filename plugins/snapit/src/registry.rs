//! The suite's app registry (`<suite_root>/apps.json`), read-only here.
//!
//! The installer writes it and every suite app reads it as the single source
//! of truth for where a sibling binary lives. SnapIt resolves only its own
//! `warp-snapit` entry: a missing, malformed or wrong-version registry, a
//! missing entry, a non-regular file or a non-executable target all mean the
//! engine is not installed, never a fallback to `PATH` or a neighbouring file.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The key the engine is registered under.
pub const APP_KEY: &str = "warp-snapit";

/// The only registry schema this build understands.
pub const SCHEMA_VERSION: u64 = 1;

/// Resolves the registered `warp-snapit` executable, if it still exists and is
/// executable. A pure read: it never repairs or rewrites the registry.
pub fn resolve(apps_file: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(apps_file).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let object = value.as_object()?;
    if object.get("schema_version").and_then(Value::as_u64) != Some(SCHEMA_VERSION) {
        return None;
    }
    let path = PathBuf::from(object.get("apps")?.as_object()?.get(APP_KEY)?.as_str()?);
    if !path.is_absolute() || !is_executable(&path) {
        return None;
    }
    Some(path)
}

/// Whether `path` is a regular executable file. Unix also requires an execute
/// bit; Windows has no such bit, so an existing file is enough.
pub fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        if !metadata.is_file() {
            return false;
        }
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::json;

    fn write_registry(dir: &TempDir, value: &Value) -> PathBuf {
        let file = dir.path().join("apps.json");
        std::fs::write(&file, value.to_string()).unwrap();
        file
    }

    fn executable(dir: &TempDir, name: &str) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, b"fake executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&path, permissions).unwrap();
        }
        path
    }

    fn registry_for(path: &Path) -> Value {
        json!({"schema_version": 1, "apps": {APP_KEY: path.to_string_lossy()}})
    }

    #[test]
    fn a_valid_registry_resolves_the_registered_executable() {
        let dir = TempDir::new("registry-valid");
        let exe = executable(&dir, "warp-snapit");
        let file = write_registry(&dir, &registry_for(&exe));
        assert_eq!(resolve(&file), Some(exe));
    }

    #[test]
    fn missing_corrupt_or_wrong_schema_files_resolve_nothing() {
        let dir = TempDir::new("registry-bad-file");
        assert_eq!(resolve(&dir.path().join("absent.json")), None);

        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, "{ not json").unwrap();
        assert_eq!(resolve(&corrupt), None);

        let exe = executable(&dir, "warp-snapit");
        for value in [
            json!({"schema_version": 2, "apps": {APP_KEY: exe.to_string_lossy()}}),
            json!({"apps": {APP_KEY: exe.to_string_lossy()}}),
            json!({"schema_version": "1", "apps": {APP_KEY: exe.to_string_lossy()}}),
            json!({"schema_version": 1, "apps": []}),
            json!({"schema_version": 1}),
            json!({"schema_version": 1, "apps": {"warp-notes": exe.to_string_lossy()}}),
            json!({"schema_version": 1, "apps": {APP_KEY: 7}}),
            json!({"schema_version": 1, "apps": {APP_KEY: ""}}),
            json!({"schema_version": 1, "apps": {APP_KEY: "relative/warp-snapit"}}),
            json!({"schema_version": 1, "apps": {APP_KEY: dir.path().join("missing").to_string_lossy()}}),
            json!({"schema_version": 1, "apps": {APP_KEY: dir.path().to_string_lossy()}}),
        ] {
            let file = write_registry(&dir, &value);
            assert_eq!(resolve(&file), None, "{value} must not resolve");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_without_the_execute_bit_resolves_nothing() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = TempDir::new("registry-mode");
        let exe = dir.path().join("warp-snapit");
        std::fs::write(&exe, b"not executable").unwrap();
        let mut permissions = std::fs::metadata(&exe).unwrap().permissions();
        permissions.set_mode(0o644);
        std::fs::set_permissions(&exe, permissions).unwrap();

        let file = write_registry(&dir, &registry_for(&exe));
        assert_eq!(resolve(&file), None);
    }
}
