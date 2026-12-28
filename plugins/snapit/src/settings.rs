//! The plugin's one persisted setting: whether Station starts the engine on
//! its own when the plugin session opens.
//!
//! The file is `<data_dir>/settings.json`, versioned `schema_version: 1`. A
//! missing, corrupt or unsupported document reads as `auto_start: false` and
//! is left untouched until the user changes the switch; a save goes through a
//! sibling temp file and a rename so a crash never leaves half a document.

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

/// The file name inside the plugin data directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// The only schema this build reads or writes.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub auto_start: bool,
}

#[derive(Serialize)]
struct Document {
    schema_version: u32,
    auto_start: bool,
}

/// Reads `<data_dir>/settings.json`. Missing, unreadable, malformed or
/// unsupported documents are the defaults and are not rewritten.
pub fn load(data_dir: &Path) -> Settings {
    let Ok(text) = fs::read_to_string(data_dir.join(SETTINGS_FILE)) else {
        return Settings::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Settings::default();
    };
    let Some(object) = value.as_object() else {
        return Settings::default();
    };
    if object.get("schema_version").and_then(Value::as_u64) != Some(u64::from(SCHEMA_VERSION)) {
        return Settings::default();
    }
    let auto_start = match object.get("auto_start") {
        Some(Value::Bool(value)) => *value,
        Some(_) => return Settings::default(),
        None => false,
    };
    Settings { auto_start }
}

/// Writes `<data_dir>/settings.json` atomically, creating the data directory
/// when it is missing.
pub fn save(data_dir: &Path, auto_start: bool) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|err| format!("could not prepare the plugin data directory: {err}"))?;
    let text = serde_json::to_string_pretty(&Document {
        schema_version: SCHEMA_VERSION,
        auto_start,
    })
    .map_err(|err| format!("could not serialize the settings: {err}"))?;
    let path = data_dir.join(SETTINGS_FILE);
    let temp = data_dir.join("settings.json.tmp");
    fs::write(&temp, text).map_err(|err| format!("could not write {}: {err}", temp.display()))?;
    if let Err(err) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("could not replace {}: {err}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::json;

    #[test]
    fn a_missing_file_reads_the_default_off() {
        let dir = TempDir::new("settings-missing");
        assert_eq!(load(dir.path()), Settings { auto_start: false });
    }

    #[test]
    fn corrupt_and_unsupported_documents_read_off_and_stay_untouched() {
        let dir = TempDir::new("settings-corrupt");
        let path = dir.path().join(SETTINGS_FILE);
        for text in [
            "{ not json",
            r#"{"schema_version":2,"auto_start":true}"#,
            r#"{"auto_start":true}"#,
            r#"{"schema_version":1,"auto_start":"yes"}"#,
            r#"{"schema_version":1,"auto_start":1}"#,
            "[]",
        ] {
            fs::write(&path, text).unwrap();
            assert_eq!(
                load(dir.path()),
                Settings { auto_start: false },
                "{text} must read as off"
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                text,
                "a read must not rewrite the file"
            );
        }
    }

    #[test]
    fn a_valid_document_reads_its_switch() {
        let dir = TempDir::new("settings-valid");
        fs::write(
            dir.path().join(SETTINGS_FILE),
            r#"{"schema_version":1,"auto_start":true}"#,
        )
        .unwrap();
        assert_eq!(load(dir.path()), Settings { auto_start: true });
    }

    #[test]
    fn saving_writes_the_schema_and_replaces_the_file_atomically() {
        let dir = TempDir::new("settings-save");
        let data_dir = dir.path().join("nested").join("data");
        save(&data_dir, true).unwrap();

        let path = data_dir.join(SETTINGS_FILE);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, json!({"schema_version": 1, "auto_start": true}));
        assert_eq!(load(&data_dir), Settings { auto_start: true });
        assert!(
            !data_dir.join("settings.json.tmp").exists(),
            "the temp file is renamed into place"
        );

        save(&data_dir, false).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["auto_start"], false);
        assert_eq!(load(&data_dir), Settings { auto_start: false });
    }

    #[test]
    fn a_save_into_a_blocked_path_reports_the_error() {
        let dir = TempDir::new("settings-blocked");
        let blocked = dir.path().join("not-a-directory");
        fs::write(&blocked, "x").unwrap();
        assert!(save(&blocked, true).is_err());
    }
}
