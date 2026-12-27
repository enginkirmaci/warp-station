//! The persistent timer state at `<data_dir>/state.json`: phase, remaining
//! time, cycle count, running state and the local date the state belongs to,
//! plus an `updated_at` stamp for diagnostics.
//!
//! The file is written at the timer's edges (start/pause/reset/skip, a natural
//! phase end, a settings change) and on a clean shutdown — never on every
//! tick. A same-local-day document restores the phase, remaining time, cycle
//! and running state; a document from an earlier local day starts the new day
//! at a paused full Focus phase with cycle 0. A continuously running session
//! that crosses midnight is never reset: the check only runs when the
//! document is restored.

use std::path::Path;

use chrono::{DateTime, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::Settings;
use crate::store;
use crate::timer::{Phase, Timer};

/// The file name inside the plugin data directory.
pub const STATE_FILE: &str = "state.json";

/// The saved timer state. `session_date` is the local calendar day
/// (`YYYY-MM-DD`) the document was written for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerState {
    pub phase: Phase,
    pub running: bool,
    pub remaining_seconds: u32,
    pub completed_in_cycle: u32,
    pub session_date: String,
    #[serde(default)]
    pub updated_at: String,
}

impl TimerState {
    /// Captures the timer as it stands at `now`.
    pub fn capture(timer: &Timer, now: DateTime<Local>) -> Self {
        Self {
            phase: timer.phase(),
            running: timer.running(),
            remaining_seconds: timer.remaining_seconds(),
            completed_in_cycle: timer.completed_in_cycle(),
            session_date: now.date_naive().format("%Y-%m-%d").to_string(),
            updated_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        }
    }
}

/// Reads `<dir>/state.json`. A missing, corrupt or unsupported document is
/// absent and is left untouched.
pub fn load(dir: &Path) -> Option<TimerState> {
    let object = store::read_object(&dir.join(STATE_FILE))?;
    serde_json::from_value(Value::Object(object)).ok()
}

/// Writes the state document into `<dir>/state.json`.
pub fn save(dir: &Path, state: &TimerState) -> Result<(), String> {
    let body = store::body(state)?;
    store::write_document(&dir.join(STATE_FILE), body)
}

/// Restores the timer from a saved document. A same-local-day document keeps
/// phase, remaining time, cycle and running state; a previous-day document,
/// an unusable one, or no document at all starts clean at a paused full Focus
/// phase with cycle 0.
pub fn restore(settings: &Settings, saved: Option<TimerState>, today: NaiveDate) -> Timer {
    match saved {
        Some(state) if state.session_date == today.format("%Y-%m-%d").to_string() => {
            Timer::restore(
                settings,
                state.phase,
                state.remaining_seconds,
                state.completed_in_cycle,
                state.running,
            )
        }
        _ => Timer::new(settings),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::fs;

    fn local_at(year: i32, month: u32, day: u32, hour: u32) -> DateTime<Local> {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .single()
            .expect("an unambiguous local time")
    }

    fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn state(phase: Phase, remaining: u32, cycle: u32, running: bool, date: &str) -> TimerState {
        TimerState {
            phase,
            running,
            remaining_seconds: remaining,
            completed_in_cycle: cycle,
            session_date: date.to_string(),
            updated_at: "2026-11-15T09:00:00+03:00".to_string(),
        }
    }

    #[test]
    fn capture_keeps_the_state_and_the_local_date() {
        let at = local_at(2026, 11, 15, 9);
        let timer = Timer::restore(&Settings::default(), Phase::ShortBreak, 120, 2, true);
        let captured = TimerState::capture(&timer, at);
        assert_eq!(captured.phase, Phase::ShortBreak);
        assert!(captured.running);
        assert_eq!(captured.remaining_seconds, 120);
        assert_eq!(captured.completed_in_cycle, 2);
        assert_eq!(captured.session_date, "2026-11-15");
        assert_eq!(
            captured.updated_at,
            at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
        );
    }

    #[test]
    fn a_state_file_round_trips_through_the_data_dir() {
        let dir = TempDir::new("state-roundtrip");
        let saved = state(Phase::LongBreak, 600, 4, false, "2026-11-15");
        save(dir.path(), &saved).unwrap();

        let raw: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join(STATE_FILE)).unwrap())
                .unwrap();
        assert_eq!(raw["schema_version"], 1);
        assert_eq!(raw["phase"], "long_break");
        assert_eq!(raw["running"], false);
        assert_eq!(raw["remaining_seconds"], 600);
        assert_eq!(raw["completed_in_cycle"], 4);
        assert_eq!(raw["session_date"], "2026-11-15");

        assert_eq!(load(dir.path()), Some(saved));
    }

    #[test]
    fn a_missing_corrupt_or_unsupported_state_reads_as_absent() {
        let dir = TempDir::new("state-absent");
        assert_eq!(load(dir.path()), None);

        let path = dir.path().join(STATE_FILE);
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(load(dir.path()), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");

        fs::write(&path, r#"{"schema_version":2,"phase":"work"}"#).unwrap();
        assert_eq!(load(dir.path()), None);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            r#"{"schema_version":2,"phase":"work"}"#,
            "an unsupported document is not rewritten by a read"
        );

        fs::write(
            &path,
            r#"{"schema_version":1,"phase":"nap","running":false,"remaining_seconds":1,"completed_in_cycle":0,"session_date":"2026-11-15"}"#,
        )
        .unwrap();
        assert_eq!(load(dir.path()), None);
    }

    #[test]
    fn a_same_day_state_keeps_phase_remaining_cycle_and_run_state() {
        let settings = Settings::default();
        let saved = state(Phase::ShortBreak, 120, 2, true, "2026-11-15");
        let timer = restore(&settings, Some(saved), day(2026, 11, 15));
        assert_eq!(timer.phase(), Phase::ShortBreak);
        assert_eq!(timer.remaining_seconds(), 120);
        assert_eq!(timer.completed_in_cycle(), 2);
        assert!(timer.running());

        let paused = state(Phase::Work, 1490, 1, false, "2026-11-15");
        let timer = restore(&settings, Some(paused), day(2026, 11, 15));
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.remaining_seconds(), 1490);
        assert_eq!(timer.completed_in_cycle(), 1);
        assert!(!timer.running());
    }

    #[test]
    fn a_previous_day_state_resets_to_a_paused_full_focus_phase_with_cycle_zero() {
        let settings = Settings::default();
        let saved = state(Phase::LongBreak, 600, 4, true, "2026-11-14");
        let timer = restore(&settings, Some(saved), day(2026, 11, 15));
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.remaining_seconds(), 1500);
        assert_eq!(timer.phase_seconds(), 1500);
        assert_eq!(timer.completed_in_cycle(), 0);
        assert!(!timer.running());
    }

    #[test]
    fn a_missing_or_malformed_date_starts_clean() {
        let settings = Settings::default();
        let missing = restore(&settings, None, day(2026, 11, 15));
        assert_eq!(missing.phase(), Phase::Work);
        assert_eq!(missing.remaining_seconds(), 1500);
        assert_eq!(missing.completed_in_cycle(), 0);
        assert!(!missing.running());

        let malformed = state(Phase::ShortBreak, 120, 2, true, "not-a-date");
        let timer = restore(&settings, Some(malformed), day(2026, 11, 15));
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.remaining_seconds(), 1500);
        assert!(!timer.running());
    }

    #[test]
    fn a_same_day_state_is_clamped_to_the_current_settings() {
        let settings = Settings {
            work_minutes: 10,
            long_break_every: 3,
            ..Settings::default()
        };
        let saved = state(Phase::Work, 9_999, 99, true, "2026-11-15");
        let timer = restore(&settings, Some(saved), day(2026, 11, 15));
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.phase_seconds(), 600);
        assert_eq!(timer.remaining_seconds(), 600);
        assert_eq!(timer.completed_in_cycle(), 3);
        assert!(timer.running());

        let zero = state(Phase::Work, 0, 1, true, "2026-11-15");
        let timer = restore(&settings, Some(zero), day(2026, 11, 15));
        assert_eq!(timer.remaining_seconds(), 600);
        assert!(!timer.running());
    }

    #[test]
    fn capture_and_restore_round_trip_when_saved_and_loaded() {
        let dir = TempDir::new("state-roundtrip-timer");
        let at = local_at(2026, 11, 15, 9);
        let timer = Timer::restore(&Settings::default(), Phase::LongBreak, 600, 4, true);
        save(dir.path(), &TimerState::capture(&timer, at)).unwrap();
        let loaded = load(dir.path()).expect("the state loads");
        let restored = restore(&Settings::default(), Some(loaded), at.date_naive());
        assert_eq!(restored.phase(), Phase::LongBreak);
        assert_eq!(restored.remaining_seconds(), 600);
        assert_eq!(restored.completed_in_cycle(), 4);
        assert!(restored.running());
    }
}
