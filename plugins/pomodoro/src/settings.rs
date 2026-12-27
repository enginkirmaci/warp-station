//! The plugin's settings: durations, the long-break cycle, the two auto-start
//! switches and the notification/alert switches. Stored in
//! `<data_dir>/settings.json`, versioned `schema_version` through the store
//! helper, with the same bounds as the old application.
//!
//! Unknown top-level keys a newer build wrote are carried through the next
//! save so switching builds never drops a section this build does not know.
//! A missing, corrupt or unsupported document falls back to the defaults and
//! is left untouched until the next save; a hand-edited value is clamped when
//! it is read so a bad file can never make a zero-second phase.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::store;
use crate::timer::Phase;

/// The settled defaults.
pub const WORK_MINUTES: u32 = 25;
pub const SHORT_BREAK_MINUTES: u32 = 5;
pub const LONG_BREAK_MINUTES: u32 = 15;
pub const LONG_BREAK_EVERY: u32 = 4;

/// The bounds a hand-edited file or a field invocation is clamped into: a
/// phase runs 1..=1440 minutes (a whole day is legal), and a cycle is
/// 1..=12 focus sessions.
pub const MINUTES_MIN: u32 = 1;
pub const MINUTES_MAX: u32 = 24 * 60;
pub const LONG_BREAK_EVERY_MIN: u32 = 1;
pub const LONG_BREAK_EVERY_MAX: u32 = 12;

/// The file name inside the plugin data directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// The keys this build owns; every other top-level key is a preserved
/// unknown from a newer build.
const KNOWN_KEYS: [&str; 8] = [
    "work_minutes",
    "short_break_minutes",
    "long_break_minutes",
    "long_break_every",
    "auto_start_breaks",
    "auto_start_work",
    "desktop_notifications",
    "sound_enabled",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub work_minutes: u32,
    pub short_break_minutes: u32,
    pub long_break_minutes: u32,
    /// Focus sessions per cycle, 1..=12.
    pub long_break_every: u32,
    pub auto_start_breaks: bool,
    pub auto_start_work: bool,
    pub desktop_notifications: bool,
    /// The short chime at a phase end; the host plays its bundled alert.
    pub sound_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            work_minutes: WORK_MINUTES,
            short_break_minutes: SHORT_BREAK_MINUTES,
            long_break_minutes: LONG_BREAK_MINUTES,
            long_break_every: LONG_BREAK_EVERY,
            auto_start_breaks: true,
            auto_start_work: false,
            desktop_notifications: true,
            sound_enabled: true,
        }
    }
}

impl Settings {
    /// The values a hand-edited file may hold that the timer would otherwise
    /// re-check on every use.
    pub fn normalized(mut self) -> Self {
        self.work_minutes = clamp_minutes(self.work_minutes);
        self.short_break_minutes = clamp_minutes(self.short_break_minutes);
        self.long_break_minutes = clamp_minutes(self.long_break_minutes);
        self.long_break_every = self
            .long_break_every
            .clamp(LONG_BREAK_EVERY_MIN, LONG_BREAK_EVERY_MAX);
        self
    }

    pub fn set_work_minutes(&mut self, value: u32) {
        self.work_minutes = clamp_minutes(value);
    }

    pub fn set_short_break_minutes(&mut self, value: u32) {
        self.short_break_minutes = clamp_minutes(value);
    }

    pub fn set_long_break_minutes(&mut self, value: u32) {
        self.long_break_minutes = clamp_minutes(value);
    }

    pub fn set_long_break_every(&mut self, value: u32) {
        self.long_break_every = value.clamp(LONG_BREAK_EVERY_MIN, LONG_BREAK_EVERY_MAX);
    }

    /// A phase's length in seconds, clamped. The timer is the one caller: the
    /// timer must agree with the settings about what a phase is worth even
    /// after a hand edit, and one clamp cannot drift from another.
    pub fn phase_seconds(&self, phase: Phase) -> u32 {
        let minutes = match phase {
            Phase::Work => self.work_minutes,
            Phase::ShortBreak => self.short_break_minutes,
            Phase::LongBreak => self.long_break_minutes,
        };
        clamp_minutes(minutes) * 60
    }
}

fn clamp_minutes(minutes: u32) -> u32 {
    minutes.clamp(MINUTES_MIN, MINUTES_MAX)
}

/// The loaded settings document plus the unknown keys it carried.
pub struct SettingsFile {
    settings: Settings,
    unknown: Map<String, Value>,
}

impl SettingsFile {
    /// Reads `<dir>/settings.json`. A missing, unreadable or unsupported file
    /// is the defaults with no preserved keys.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(SETTINGS_FILE);
        let Some(object) = store::read_object(&path) else {
            return Self {
                settings: Settings::default(),
                unknown: Map::new(),
            };
        };
        let settings = match serde_json::from_value::<Settings>(Value::Object(object.clone())) {
            Ok(settings) => settings.normalized(),
            Err(_) => Settings::default(),
        };
        let unknown = object
            .into_iter()
            .filter(|(key, _)| !KNOWN_KEYS.contains(&key.as_str()) && key != "schema_version")
            .collect();
        Self { settings, unknown }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    /// Writes the current settings, the preserved unknown keys and the schema
    /// version to `<dir>/settings.json`.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let mut body = self.unknown.clone();
        if let Value::Object(fields) = serde_json::to_value(&self.settings)
            .map_err(|err| format!("could not serialize the settings: {err}"))?
        {
            body.extend(fields);
        }
        store::write_document(&dir.join(SETTINGS_FILE), body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::fs;

    #[test]
    fn the_defaults_are_the_settled_contract() {
        let settings = Settings::default();
        assert_eq!(settings.work_minutes, 25);
        assert_eq!(settings.short_break_minutes, 5);
        assert_eq!(settings.long_break_minutes, 15);
        assert_eq!(settings.long_break_every, 4);
        assert!(settings.auto_start_breaks);
        assert!(!settings.auto_start_work);
        assert!(settings.desktop_notifications);
        assert!(settings.sound_enabled);
        assert_eq!(settings.phase_seconds(Phase::Work), 1500);
        assert_eq!(settings.phase_seconds(Phase::ShortBreak), 300);
        assert_eq!(settings.phase_seconds(Phase::LongBreak), 900);
    }

    #[test]
    fn a_hand_edited_file_is_clamped_into_the_contract_bounds() {
        let settings = Settings {
            work_minutes: 0,
            short_break_minutes: 5_000,
            long_break_minutes: 15,
            long_break_every: 0,
            ..Settings::default()
        }
        .normalized();
        assert_eq!(settings.work_minutes, MINUTES_MIN);
        assert_eq!(settings.short_break_minutes, MINUTES_MAX);
        assert_eq!(settings.long_break_every, LONG_BREAK_EVERY_MIN);

        let wide = Settings {
            long_break_every: 99,
            ..Settings::default()
        }
        .normalized();
        assert_eq!(wide.long_break_every, LONG_BREAK_EVERY_MAX);
    }

    #[test]
    fn the_setters_keep_the_bounds() {
        let mut settings = Settings::default();
        settings.set_work_minutes(0);
        settings.set_short_break_minutes(99_999);
        settings.set_long_break_minutes(1);
        settings.set_long_break_every(0);
        assert_eq!(settings.work_minutes, MINUTES_MIN);
        assert_eq!(settings.short_break_minutes, MINUTES_MAX);
        assert_eq!(settings.long_break_minutes, MINUTES_MIN);
        assert_eq!(settings.long_break_every, LONG_BREAK_EVERY_MIN);
        settings.set_long_break_every(40);
        assert_eq!(settings.long_break_every, LONG_BREAK_EVERY_MAX);
    }

    #[test]
    fn the_serialized_defaults_have_no_retired_app_fields() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        let object = value.as_object().unwrap();
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "auto_start_breaks",
                "auto_start_work",
                "desktop_notifications",
                "long_break_every",
                "long_break_minutes",
                "short_break_minutes",
                "sound_enabled",
                "work_minutes",
            ]
        );
        for retired in [
            "sound_volume",
            "sound_path",
            "reduce_motion",
            "window_mode",
            "always_on_top",
            "bounds_full",
            "bounds_mini",
        ] {
            assert!(
                !object.contains_key(retired),
                "the retired {retired} field is not part of the settings"
            );
        }
    }

    #[test]
    fn a_document_without_some_keys_reads_their_defaults() {
        let text = r#"{
            "work_minutes": 30,
            "short_break_minutes": 6,
            "long_break_minutes": 20,
            "long_break_every": 3,
            "auto_start_breaks": false,
            "auto_start_work": true,
            "desktop_notifications": false
        }"#;
        let settings: Settings = serde_json::from_str(text).unwrap();
        assert_eq!(settings.work_minutes, 30);
        assert!(!settings.auto_start_breaks);
        assert!(settings.auto_start_work);
        assert!(!settings.desktop_notifications);
        assert!(settings.sound_enabled, "a missing switch takes its default");
    }

    #[test]
    fn the_settings_file_round_trips_through_the_data_dir() {
        let dir = TempDir::new("settings-roundtrip");
        let mut file = SettingsFile::load(dir.path());
        assert_eq!(file.settings(), &Settings::default());
        file.settings_mut().set_work_minutes(50);
        file.settings_mut().set_long_break_every(2);
        file.settings_mut().auto_start_work = true;
        file.save(dir.path()).unwrap();

        let saved: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap())
                .unwrap();
        assert_eq!(saved["schema_version"], 1);
        assert_eq!(saved["work_minutes"], 50);
        assert_eq!(saved["long_break_every"], 2);
        assert_eq!(saved["auto_start_work"], true);

        let loaded = SettingsFile::load(dir.path());
        assert_eq!(loaded.settings().work_minutes, 50);
        assert_eq!(loaded.settings().long_break_every, 2);
        assert!(loaded.settings().auto_start_work);
    }

    #[test]
    fn a_hand_edited_file_is_normalized_on_load() {
        let dir = TempDir::new("settings-normalized");
        fs::write(
            dir.path().join(SETTINGS_FILE),
            r#"{"schema_version":1,"work_minutes":0,"short_break_minutes":5000,"long_break_every":99}"#,
        )
        .unwrap();
        let loaded = SettingsFile::load(dir.path());
        assert_eq!(loaded.settings().work_minutes, MINUTES_MIN);
        assert_eq!(loaded.settings().short_break_minutes, MINUTES_MAX);
        assert_eq!(loaded.settings().long_break_every, LONG_BREAK_EVERY_MAX);
    }

    #[test]
    fn a_newer_settings_file_loads_and_keeps_its_unknown_keys() {
        let dir = TempDir::new("settings-newer");
        let path = dir.path().join(SETTINGS_FILE);
        fs::write(
            &path,
            r#"{"schema_version":1,"work_minutes":50,"later_flag":true,"nested":{"a":1}}"#,
        )
        .unwrap();

        let mut file = SettingsFile::load(dir.path());
        assert_eq!(file.settings().work_minutes, 50);
        file.settings_mut().set_work_minutes(45);
        file.save(dir.path()).unwrap();

        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["later_flag"], true, "the newer key survives");
        assert_eq!(saved["nested"]["a"], 1);
        assert_eq!(saved["work_minutes"], 45);
        assert_eq!(saved["schema_version"], 1);
    }

    #[test]
    fn a_missing_corrupt_or_unsupported_file_reads_the_defaults_and_is_left_alone() {
        let dir = TempDir::new("settings-absent");
        let missing = SettingsFile::load(dir.path());
        assert_eq!(missing.settings(), &Settings::default());

        let path = dir.path().join(SETTINGS_FILE);
        fs::write(&path, "{ not json").unwrap();
        let corrupt = SettingsFile::load(dir.path());
        assert_eq!(corrupt.settings(), &Settings::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");

        fs::write(&path, r#"{"schema_version":2,"work_minutes":50}"#).unwrap();
        let newer = SettingsFile::load(dir.path());
        assert_eq!(newer.settings(), &Settings::default());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            r#"{"schema_version":2,"work_minutes":50}"#,
            "an unsupported document is not rewritten by a read"
        );

        fs::write(&path, r#"{"schema_version":1,"work_minutes":"abc"}"#).unwrap();
        let wrong_type = SettingsFile::load(dir.path());
        assert_eq!(wrong_type.settings(), &Settings::default());
    }
}
