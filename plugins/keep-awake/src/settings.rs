//! The persisted Keep Awake state: `<data_dir>/settings.json`, schema
//! `{"schema_version": 1, "enabled": false}`.
//!
//! A missing, unreadable, corrupt or unsupported document reads as disabled
//! and is left untouched until the next save. Writes go through a sibling
//! temp file and a rename so a crash never leaves a half-written document.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file name inside the plugin data directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// The schema version this build writes and reads.
pub const SCHEMA_VERSION: u32 = 1;

/// The state the toggle persists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
}

#[derive(Deserialize)]
struct SettingsDocument {
    schema_version: u32,
    #[serde(default)]
    enabled: bool,
}

#[derive(Serialize)]
struct SettingsBody {
    schema_version: u32,
    enabled: bool,
}

impl Settings {
    /// Reads `<dir>/settings.json`. Anything other than a version 1 object
    /// with a boolean (or absent) `enabled` field is the disabled default.
    pub fn load(dir: &Path) -> Self {
        let Ok(text) = fs::read_to_string(dir.join(SETTINGS_FILE)) else {
            return Self::default();
        };
        let Ok(document) = serde_json::from_str::<SettingsDocument>(&text) else {
            return Self::default();
        };
        if document.schema_version != SCHEMA_VERSION {
            return Self::default();
        }
        Self {
            enabled: document.enabled,
        }
    }

    /// Writes the document atomically, replacing any previous file. The
    /// parent directory is created if it is missing.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        fs::create_dir_all(dir)
            .map_err(|err| format!("could not prepare {}: {err}", dir.display()))?;
        let text = serde_json::to_string_pretty(&SettingsBody {
            schema_version: SCHEMA_VERSION,
            enabled: self.enabled,
        })
        .map_err(|err| format!("could not serialize the Keep Awake settings: {err}"))?;
        let path = dir.join(SETTINGS_FILE);
        let tmp = dir.join(format!("{SETTINGS_FILE}.tmp"));
        if let Err(err) = fs::write(&tmp, text) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("could not write {}: {err}", tmp.display()));
        }
        if let Err(err) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("could not replace {}: {err}", path.display()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).expect("the file exists"))
            .expect("valid JSON")
    }

    #[test]
    fn a_missing_file_reads_as_disabled() {
        let dir = TempDir::new("settings-missing");
        assert_eq!(Settings::load(dir.path()), Settings { enabled: false });
        assert!(!dir.path().join(SETTINGS_FILE).exists());
    }

    #[test]
    fn the_document_round_trips_with_its_schema_version() {
        let dir = TempDir::new("settings-roundtrip");
        let path = dir.path().join(SETTINGS_FILE);

        Settings { enabled: false }.save(dir.path()).unwrap();
        assert_eq!(
            read_json(&path),
            json!({"schema_version": 1, "enabled": false})
        );
        assert_eq!(Settings::load(dir.path()), Settings { enabled: false });

        Settings { enabled: true }.save(dir.path()).unwrap();
        assert_eq!(
            read_json(&path),
            json!({"schema_version": 1, "enabled": true})
        );
        assert_eq!(Settings::load(dir.path()), Settings { enabled: true });
        assert!(!dir.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn corrupt_or_unknown_documents_read_as_disabled_and_are_left_alone() {
        let dir = TempDir::new("settings-corrupt");
        let path = dir.path().join(SETTINGS_FILE);
        for text in [
            "{ not json",
            "[]",
            r#"{"enabled":true}"#,
            r#"{"schema_version":2,"enabled":true}"#,
            r#"{"schema_version":1,"enabled":"yes"}"#,
            r#"{"schema_version":1,"enabled":1}"#,
            r#"{"schema_version":1,"enabled":null}"#,
        ] {
            fs::write(&path, text).unwrap();
            assert_eq!(
                Settings::load(dir.path()),
                Settings { enabled: false },
                "{text}"
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                text,
                "a read leaves the file alone: {text}"
            );
        }
    }

    #[test]
    fn unknown_fields_in_a_current_document_are_ignored_and_dropped_on_save() {
        let dir = TempDir::new("settings-extra");
        fs::write(
            dir.path().join(SETTINGS_FILE),
            r#"{"schema_version":1,"enabled":true,"future":1}"#,
        )
        .unwrap();
        assert_eq!(Settings::load(dir.path()), Settings { enabled: true });

        Settings { enabled: true }.save(dir.path()).unwrap();
        assert_eq!(
            read_json(&dir.path().join(SETTINGS_FILE)),
            json!({"schema_version": 1, "enabled": true})
        );
    }

    #[test]
    fn a_save_replaces_the_document_atomically_and_cleans_up_its_temp_file() {
        let dir = TempDir::new("settings-atomic");
        let path = dir.path().join(SETTINGS_FILE);
        Settings { enabled: false }.save(dir.path()).unwrap();

        // A stale temp file from a crashed writer is replaced, not kept.
        fs::write(dir.path().join("settings.json.tmp"), "stale").unwrap();
        Settings { enabled: true }.save(dir.path()).unwrap();
        assert_eq!(
            read_json(&path),
            json!({"schema_version": 1, "enabled": true})
        );
        assert!(!dir.path().join("settings.json.tmp").exists());

        // A save that cannot replace its destination reports an error, cleans
        // up its temp file and leaves the destination alone.
        let blocked = TempDir::new("settings-blocked");
        fs::create_dir(blocked.path().join(SETTINGS_FILE)).unwrap();
        let error = Settings { enabled: true }.save(blocked.path()).unwrap_err();
        assert!(error.contains("could not replace"), "{error}");
        assert!(!blocked.path().join("settings.json.tmp").exists());
        assert!(blocked.path().join(SETTINGS_FILE).is_dir());
    }
}
