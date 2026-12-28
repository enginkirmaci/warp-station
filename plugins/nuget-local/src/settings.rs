//! The plugin's persistent settings: the watched folder, the package filter,
//! the copy delay and the activity-counter window. Stored in
//! `<data_dir>/settings.json` with top-level `schema_version: 1`.
//!
//! A missing, unreadable, corrupt or unsupported document reads as the
//! settled defaults and is left untouched until the next save. Writes go
//! through a sibling temp file and a rename so a crash never leaves a
//! half-written document.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The file name inside the plugin data directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// The schema version this build writes and reads.
pub const SCHEMA_VERSION: u32 = 1;

/// The package filter a fresh install watches.
pub const DEFAULT_FILTER: &str = "*.nupkg";

/// The copy delay before each attempt, in milliseconds.
pub const DEFAULT_FILE_COPY_DELAY_MS: u64 = 2000;

/// The activity-counter reset window, in seconds.
pub const DEFAULT_COUNT_RESET_INTERVAL_SECONDS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub watch_folder: Option<String>,
    pub filter: String,
    pub file_copy_delay_ms: u64,
    pub count_reset_interval_seconds: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            watch_folder: None,
            filter: DEFAULT_FILTER.to_string(),
            file_copy_delay_ms: DEFAULT_FILE_COPY_DELAY_MS,
            count_reset_interval_seconds: DEFAULT_COUNT_RESET_INTERVAL_SECONDS,
        }
    }
}

/// The exact field order the document is written with.
#[derive(Serialize)]
struct SettingsDocument<'a> {
    schema_version: u32,
    watch_folder: &'a Option<String>,
    filter: &'a str,
    file_copy_delay_ms: u64,
    count_reset_interval_seconds: u64,
}

/// Reads `<dir>/settings.json`. A missing, unreadable, corrupt or unsupported
/// document yields the defaults; the file on disk is not touched.
pub fn load(dir: &Path) -> Settings {
    let path = dir.join(SETTINGS_FILE);
    let Some(text) = std::fs::read_to_string(&path).ok() else {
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
    serde_json::from_value::<Settings>(value).unwrap_or_default()
}

/// Writes `settings` with the current `schema_version`, replacing
/// `<dir>/settings.json` atomically through `<dir>/settings.json.tmp`.
pub fn save(dir: &Path, settings: &Settings) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("could not prepare the settings directory: {err}"))?;
    let document = SettingsDocument {
        schema_version: SCHEMA_VERSION,
        watch_folder: &settings.watch_folder,
        filter: &settings.filter,
        file_copy_delay_ms: settings.file_copy_delay_ms,
        count_reset_interval_seconds: settings.count_reset_interval_seconds,
    };
    let text = serde_json::to_string_pretty(&document)
        .map_err(|err| format!("could not serialize the settings: {err}"))?;
    let path = dir.join(SETTINGS_FILE);
    let tmp = dir.join("settings.json.tmp");
    std::fs::write(&tmp, text).map_err(|err| format!("could not write the settings: {err}"))?;
    std::fs::rename(&tmp, &path).map_err(|err| format!("could not replace the settings: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::json;
    use std::fs;

    #[test]
    fn the_defaults_are_the_settled_contract() {
        let settings = Settings::default();
        assert_eq!(settings.watch_folder, None);
        assert_eq!(settings.filter, "*.nupkg");
        assert_eq!(settings.file_copy_delay_ms, 2000);
        assert_eq!(settings.count_reset_interval_seconds, 60);
    }

    #[test]
    fn a_missing_corrupt_or_unsupported_file_reads_the_defaults() {
        let dir = TempDir::new("settings-absent");
        assert_eq!(load(dir.path()), Settings::default());

        let path = dir.path().join(SETTINGS_FILE);
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(load(dir.path()), Settings::default());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{ not json",
            "a corrupt document is left alone"
        );

        fs::write(&path, r#"{"schema_version":2,"watch_folder":"/old"}"#).unwrap();
        assert_eq!(load(dir.path()), Settings::default());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            r#"{"schema_version":2,"watch_folder":"/old"}"#,
            "an unsupported document is not rewritten by a read"
        );

        fs::write(&path, r#"{"watch_folder":"/old"}"#).unwrap();
        assert_eq!(
            load(dir.path()),
            Settings::default(),
            "an unversioned document is unsupported"
        );

        fs::write(&path, r#"{"schema_version":1,"watch_folder":42}"#).unwrap();
        assert_eq!(load(dir.path()), Settings::default());

        fs::write(&path, r#"["not","an","object"]"#).unwrap();
        assert_eq!(load(dir.path()), Settings::default());
    }

    #[test]
    fn a_document_loads_its_values_and_defaults_missing_keys() {
        let dir = TempDir::new("settings-load");
        let path = dir.path().join(SETTINGS_FILE);
        fs::write(
            &path,
            r#"{"schema_version":1,"watch_folder":"/src/pkg","filter":"*.pkg","file_copy_delay_ms":25,"count_reset_interval_seconds":5}"#,
        )
        .unwrap();
        assert_eq!(
            load(dir.path()),
            Settings {
                watch_folder: Some("/src/pkg".to_string()),
                filter: "*.pkg".to_string(),
                file_copy_delay_ms: 25,
                count_reset_interval_seconds: 5,
            }
        );

        fs::write(
            &path,
            r#"{"schema_version":1,"count_reset_interval_seconds":7}"#,
        )
        .unwrap();
        assert_eq!(
            load(dir.path()),
            Settings {
                count_reset_interval_seconds: 7,
                ..Settings::default()
            }
        );

        fs::write(
            &path,
            r#"{"schema_version":1,"watch_folder":null,"future_key":true}"#,
        )
        .unwrap();
        assert_eq!(load(dir.path()), Settings::default());
    }

    #[test]
    fn saving_round_trips_the_exact_document_through_the_temp_file() {
        let dir = TempDir::new("settings-save");
        let path = dir.path().join(SETTINGS_FILE);
        let tmp = dir.path().join("settings.json.tmp");
        fs::write(&tmp, "stale temp contents").unwrap();

        let settings = Settings {
            watch_folder: Some("/src/pkg".to_string()),
            ..Settings::default()
        };
        save(dir.path(), &settings).unwrap();

        assert!(!tmp.exists(), "the temp file is renamed into place");
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({
                "schema_version": 1,
                "watch_folder": "/src/pkg",
                "filter": "*.nupkg",
                "file_copy_delay_ms": 2000,
                "count_reset_interval_seconds": 60,
            })
        );
        assert_eq!(load(dir.path()), settings);
    }

    #[test]
    fn saving_replaces_an_existing_document_atomically() {
        let dir = TempDir::new("settings-replace");
        let path = dir.path().join(SETTINGS_FILE);
        let first = Settings::default();
        save(dir.path(), &first).unwrap();
        let old = fs::read_to_string(&path).unwrap();

        let second = Settings {
            watch_folder: None,
            filter: "*.pkg".to_string(),
            file_copy_delay_ms: 10,
            count_reset_interval_seconds: 3,
        };
        save(dir.path(), &second).unwrap();

        assert_ne!(fs::read_to_string(&path).unwrap(), old);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["watch_folder"], Value::Null);
        assert_eq!(saved["filter"], "*.pkg");
        assert_eq!(saved["file_copy_delay_ms"], 10);
        assert_eq!(saved["count_reset_interval_seconds"], 3);
        assert_eq!(load(dir.path()), second);
        assert!(!dir.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn saving_creates_the_data_directory_when_missing() {
        let dir = TempDir::new("settings-missing-dir");
        let nested = dir.path().join("data");
        save(&nested, &Settings::default()).unwrap();
        assert_eq!(load(&nested), Settings::default());
    }
}
