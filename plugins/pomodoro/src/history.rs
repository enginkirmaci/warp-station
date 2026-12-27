//! The completed-session log at `<data_dir>/history.json`: versioned
//! snake_case, newest last, holding completed Focus sessions only and capped
//! at the newest 500. A skipped work session records nothing.
//!
//! Today and Last 7 days are counted from these rows by the local calendar
//! date their `ended_at` string carries, so a session that ended before
//! midnight belongs to the day it ended on.

use std::path::Path;

use chrono::{DateTime, Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store;
use crate::timer::Phase;

/// The file keeps the newest 500 completed Focus sessions.
pub const MAX_WORK_SESSIONS: usize = 500;

/// The file name inside the plugin data directory.
pub const HISTORY_FILE: &str = "history.json";

fn rfc3339(at: DateTime<Local>) -> String {
    // Local time with its offset, seconds precision.
    at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// One completed session. The timestamps are RFC 3339 local strings written
/// by this plugin; `seconds` is the phase's full length when it completed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub kind: Phase,
    pub started_at: String,
    pub ended_at: String,
    pub seconds: u32,
}

impl Session {
    /// A session that ended at `ended_at` and ran its full `seconds`.
    pub fn completed(kind: Phase, ended_at: DateTime<Local>, seconds: u32) -> Self {
        let started = ended_at - Duration::seconds(i64::from(seconds.min(86_400)));
        Self {
            kind,
            started_at: rfc3339(started),
            ended_at: rfc3339(ended_at),
            seconds,
        }
    }

    /// The local calendar day the session ended on. The RFC 3339 string this
    /// plugin writes starts with that date, so no timezone conversion is
    /// needed; a hand-edited string in another offset still counts by the
    /// local date it claims.
    pub fn local_date(&self) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(self.ended_at.get(..10)?, "%Y-%m-%d").ok()
    }
}

/// Completed Focus sessions on the local calendar day `today` and in the
/// seven-day window ending there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkCounts {
    pub today: u32,
    pub week: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub sessions: Vec<Session>,
}

impl History {
    /// Reads the log. A missing, corrupt or unsupported file is empty history
    /// and is left alone; only completed Focus rows are retained and the cap
    /// is enforced on load as well as on record.
    pub fn load(dir: &Path) -> Self {
        let Some(object) = store::read_object(&dir.join(HISTORY_FILE)) else {
            return Self::default();
        };
        match serde_json::from_value::<History>(Value::Object(object)) {
            Ok(mut history) => {
                history
                    .sessions
                    .retain(|session| session.kind == Phase::Work);
                history.trim();
                history
            }
            Err(_) => Self::default(),
        }
    }

    /// Writes the log with the schema version into `<dir>/history.json`.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let body = store::body(self)?;
        store::write_document(&dir.join(HISTORY_FILE), body)
    }

    /// Appends one completed Focus session and enforces the cap.
    pub fn record_work(&mut self, ended_at: DateTime<Local>, seconds: u32) {
        self.sessions
            .push(Session::completed(Phase::Work, ended_at, seconds));
        self.trim();
    }

    /// Keeps the newest 500 completed Focus sessions.
    pub fn trim(&mut self) {
        if self.sessions.len() > MAX_WORK_SESSIONS {
            let excess = self.sessions.len() - MAX_WORK_SESSIONS;
            self.sessions.drain(..excess);
        }
    }

    /// Counts completed Focus sessions on `today` and in the seven-day window
    /// ending there. Breaks and malformed timestamps are never counted.
    pub fn counts(&self, today: NaiveDate) -> WorkCounts {
        let week_start = today - Duration::days(6);
        let mut counts = WorkCounts::default();
        for session in &self.sessions {
            if session.kind != Phase::Work {
                continue;
            }
            let Some(day) = session.local_date() else {
                continue;
            };
            if day == today {
                counts.today += 1;
            }
            if day >= week_start && day <= today {
                counts.week += 1;
            }
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::fs;

    fn session(kind: Phase, day: &str, clock: &str) -> Session {
        Session {
            kind,
            started_at: format!("{day}T{clock}:00+03:00"),
            ended_at: format!("{day}T{clock}:00+03:00"),
            seconds: 60,
        }
    }

    fn local_at(day: u32, hour: u32, minute: u32) -> DateTime<Local> {
        NaiveDate::from_ymd_opt(2026, 11, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
            .and_local_timezone(Local)
            .single()
            .expect("an unambiguous local time")
    }

    #[test]
    fn the_cap_keeps_the_newest_focus_sessions() {
        let mut history = History::default();
        for index in 0..(MAX_WORK_SESSIONS + 5) {
            let day = format!("2026-11-{:02}", index % 28 + 1);
            history.sessions.push(session(Phase::Work, &day, "09:00"));
        }
        history.trim();
        assert_eq!(history.sessions.len(), MAX_WORK_SESSIONS);
        assert_eq!(
            history.sessions.first().unwrap().ended_at.get(..10),
            Some("2026-11-06"),
            "the five oldest sessions are the ones dropped"
        );
        assert_eq!(
            history.sessions.last().unwrap().ended_at.get(11..16),
            Some("09:00")
        );

        for _ in 0..10 {
            history.record_work(local_at(15, 9, 0), 1500);
        }
        assert_eq!(history.sessions.len(), MAX_WORK_SESSIONS);
        assert_eq!(history.sessions.last().unwrap().seconds, 1500);
    }

    #[test]
    fn the_cap_is_enforced_on_load_and_breaks_are_filtered_out() {
        let dir = TempDir::new("history-load");
        let mut history = History::default();
        for index in 0..(MAX_WORK_SESSIONS + 10) {
            let day = format!("2026-{:02}-{:02}", index % 12 + 1, index % 28 + 1);
            history.sessions.push(session(Phase::Work, &day, "09:00"));
        }
        history
            .sessions
            .push(session(Phase::ShortBreak, "2026-11-15", "09:30"));
        history.save(dir.path()).unwrap();

        let loaded = History::load(dir.path());
        assert_eq!(loaded.sessions.len(), MAX_WORK_SESSIONS);
        assert!(
            loaded
                .sessions
                .iter()
                .all(|session| session.kind == Phase::Work),
            "only completed Focus sessions survive"
        );
        assert_eq!(
            loaded.sessions.first().unwrap().ended_at.get(..10),
            Some("2026-11-11"),
            "the ten oldest work sessions are dropped"
        );

        let raw: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join(HISTORY_FILE)).unwrap())
                .unwrap();
        assert_eq!(raw["schema_version"], 1);
    }

    #[test]
    fn a_missing_corrupt_or_unsupported_file_reads_empty_and_is_left_alone() {
        let dir = TempDir::new("history-absent");
        assert!(History::load(dir.path()).sessions.is_empty());

        let path = dir.path().join(HISTORY_FILE);
        let corrupt = "{ not json";
        fs::write(&path, corrupt).unwrap();
        assert!(History::load(dir.path()).sessions.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), corrupt);

        let old = r#"{"sessions":[{"kind":"work","started_at":"2026-11-15T09:00:00+03:00","ended_at":"2026-11-15T09:25:00+03:00","seconds":1500}]}"#;
        fs::write(&path, old).unwrap();
        assert!(
            History::load(dir.path()).sessions.is_empty(),
            "an unversioned document is not read as current history"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
    }

    #[test]
    fn the_history_file_round_trips_through_the_data_dir() {
        let dir = TempDir::new("history-roundtrip");
        let mut history = History::default();
        history.record_work(local_at(15, 9, 25), 1500);
        history.save(dir.path()).unwrap();

        let loaded = History::load(dir.path());
        assert_eq!(loaded, history);
        assert_eq!(loaded.sessions.len(), 1);
        assert_eq!(loaded.sessions[0].kind, Phase::Work);
        assert_eq!(loaded.sessions[0].seconds, 1500);
        assert_eq!(
            loaded.sessions[0].local_date(),
            NaiveDate::from_ymd_opt(2026, 11, 15)
        );
    }

    #[test]
    fn the_counts_read_local_days_and_ignore_breaks_and_malformed_rows() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 15).unwrap();
        let mut history = History {
            sessions: vec![
                session(Phase::Work, "2026-11-15", "09:00"),
                session(Phase::Work, "2026-11-15", "10:00"),
                session(Phase::ShortBreak, "2026-11-15", "09:30"),
                session(Phase::Work, "2026-11-10", "11:00"),
                session(Phase::Work, "2026-11-08", "11:00"),
                session(Phase::LongBreak, "2026-11-09", "12:00"),
                Session {
                    kind: Phase::Work,
                    started_at: "nope".into(),
                    ended_at: "nope".into(),
                    seconds: 60,
                },
            ],
        };
        let counts = history.counts(today);
        assert_eq!(counts.today, 2);
        assert_eq!(counts.week, 3, "today plus the six days before it");

        // A session before the window never counts as today or in the week.
        history
            .sessions
            .push(session(Phase::Work, "2026-11-16", "09:00"));
        let counts = history.counts(today);
        assert_eq!(counts.today, 2, "a future-dated row is outside the window");
        assert_eq!(counts.week, 3);
    }

    #[test]
    fn a_completed_session_spans_its_full_length() {
        let now = local_at(15, 9, 25);
        let work = Session::completed(Phase::Work, now, 1500);
        assert_eq!(
            work.local_date(),
            Some(NaiveDate::from_ymd_opt(2026, 11, 15).unwrap())
        );
        assert_eq!(work.seconds, 1500);
        assert_eq!(
            work.started_at,
            (now - Duration::seconds(1500)).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
        );
        assert_eq!(
            work.ended_at,
            now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
        );
    }
}
