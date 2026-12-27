//! The headless Pomodoro state machine: phases, remaining time, the cycle
//! counter, completion and skip rules.
//!
//! Display-free and I/O-free; the plugin engine owns the wall clock, history,
//! persistence and effects, and the unit tests here drive the timer a second
//! at a time. Rules carried over from the old application:
//!
//! - a phase that reaches zero always advances. The caller hands it whole
//!   seconds, and a late tick reports every transition it crossed in one call;
//! - a completed work session is what increments the cycle, and the cycle's
//!   Nth completion enters the long break — a skipped work session does not;
//! - the long break closes the cycle: the next work phase starts a new count;
//! - the phase after a completion starts only when its auto-start switch says
//!   so, while a skip preserves the phase's running state.

use chrono::{DateTime, Duration, Local};
use serde::{Deserialize, Serialize};

use crate::settings::Settings;

/// One of the timer's three phases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Work,
    ShortBreak,
    LongBreak,
}

impl Phase {
    pub fn is_work(self) -> bool {
        matches!(self, Phase::Work)
    }

    /// The word the timer screen shows for this phase.
    pub fn display_label(self) -> &'static str {
        match self {
            Phase::Work => "Focus",
            Phase::ShortBreak => "Short break",
            Phase::LongBreak => "Long break",
        }
    }
}

/// What a natural completion did. The caller records history and builds the
/// desktop notification and alert effects from these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    pub ended: Phase,
    pub next: Phase,
    /// The ended phase's full length in seconds (the history entry's `seconds`).
    pub seconds: u32,
    /// The instant the phase really reached zero. A tick that crossed several
    /// boundaries hands back one of these per phase, replayed backwards from
    /// the tick's own sample: a machine that was asleep through a work phase
    /// and the break after it attributes each one to the moment it actually
    /// finished, so the rows do not overlap and a phase that ended before
    /// midnight is dated to the day it ended on.
    pub ended_at: DateTime<Local>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timer {
    settings: Settings,
    phase: Phase,
    remaining: u32,
    phase_seconds: u32,
    running: bool,
    completed_in_cycle: u32,
}

impl Timer {
    /// A timer paused at the start of a full work phase.
    pub fn new(settings: &Settings) -> Self {
        let mut timer = Self {
            settings: settings.clone(),
            phase: Phase::Work,
            remaining: 0,
            phase_seconds: 0,
            running: false,
            completed_in_cycle: 0,
        };
        timer.enter(Phase::Work);
        timer
    }

    /// Rebuilds a timer from a same-day saved snapshot. The remaining time and
    /// the cycle are clamped to the current settings; a snapshot with no time
    /// left (or an unusable cycle) starts the current phase paused at its full
    /// length instead of sitting at zero.
    pub fn restore(
        settings: &Settings,
        phase: Phase,
        remaining_seconds: u32,
        completed_in_cycle: u32,
        running: bool,
    ) -> Self {
        let mut timer = Self {
            settings: settings.clone(),
            phase: Phase::Work,
            remaining: 0,
            phase_seconds: 0,
            running: false,
            completed_in_cycle: 0,
        };
        timer.enter(phase);
        timer.completed_in_cycle = completed_in_cycle.min(timer.long_break_every());
        if remaining_seconds == 0 {
            timer.running = false;
        } else {
            timer.remaining = remaining_seconds.min(timer.phase_seconds);
            timer.running = running;
        }
        timer
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn remaining_seconds(&self) -> u32 {
        self.remaining
    }

    pub fn phase_seconds(&self) -> u32 {
        self.phase_seconds
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn completed_in_cycle(&self) -> u32 {
        self.completed_in_cycle
    }

    pub fn long_break_every(&self) -> u32 {
        self.settings.long_break_every.clamp(
            crate::settings::LONG_BREAK_EVERY_MIN,
            crate::settings::LONG_BREAK_EVERY_MAX,
        )
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The phase a natural completion of the current one enters: the break
    /// after this work session (the long one when this completion fills the
    /// cycle), or work after either break.
    pub fn next_phase(&self) -> Phase {
        match self.phase {
            Phase::Work if self.completed_in_cycle + 1 >= self.long_break_every() => {
                Phase::LongBreak
            }
            Phase::Work => Phase::ShortBreak,
            Phase::ShortBreak | Phase::LongBreak => Phase::Work,
        }
    }

    /// The phase's length at the current settings.
    pub fn length_of(&self, phase: Phase) -> u32 {
        // The clamp lives in the settings, so a phase's length is one answer
        // wherever it is asked for.
        self.settings.phase_seconds(phase)
    }

    pub fn start(&mut self) {
        if self.remaining == 0 {
            self.remaining = self.phase_seconds;
        }
        self.running = true;
    }

    pub fn pause(&mut self) {
        self.running = false;
    }

    pub fn toggle(&mut self) {
        if self.running {
            self.pause();
        } else {
            self.start();
        }
    }

    /// Back to the phase's full length, paused. The cycle is not reset.
    pub fn reset(&mut self) {
        self.remaining = self.phase_seconds;
        self.running = false;
    }

    /// Advances to the next phase without completing this one: a skipped work
    /// session never counts, and the phase's running state is preserved.
    pub fn skip(&mut self) {
        let next = match self.phase {
            // A skipped work session does not fill the cycle.
            Phase::Work => Phase::ShortBreak,
            Phase::ShortBreak | Phase::LongBreak => Phase::Work,
        };
        if self.phase == Phase::LongBreak {
            self.completed_in_cycle = 0;
        }
        let running = self.running;
        self.enter(next);
        self.running = running;
    }

    /// Runs the countdown forward `seconds` from `now`, completing every phase
    /// boundary it crosses. Returns one transition per completed phase, in
    /// order; the caller records history and emits effects from them.
    ///
    /// `now` is the instant the countdown has reached — the tick's sample, not
    /// this call's — and each transition is stamped with the instant its own
    /// phase ended, recovered by walking the boundaries backwards from `now`
    /// once the forward pass knows them all.
    pub fn advance(&mut self, seconds: u64, now: DateTime<Local>) -> Vec<Transition> {
        let mut transitions = Vec::new();
        let mut left = seconds;
        // Seconds between the last boundary crossed and the tick's own
        // sample: either time run into the next phase after a boundary, or
        // time the countdown no longer consumes because auto-start parked it.
        let mut tail = 0u64;
        while left > 0 && self.running {
            if self.remaining > 0 && left < u64::from(self.remaining) {
                self.remaining -= left as u32;
                tail = left;
                break;
            }
            left = left.saturating_sub(u64::from(self.remaining));
            self.remaining = 0;
            let ended = self.phase;
            let ended_seconds = self.phase_seconds;
            let next = self.finish_phase();
            transitions.push(Transition {
                ended,
                next,
                seconds: ended_seconds,
                // Stamped below, once the walk back from `now` is known.
                ended_at: now,
            });
            if !self.running {
                tail = left;
                break;
            }
        }
        // Replay the boundaries backwards: the last phase in the list ended
        // `tail` seconds before the tick's sample, the one before it ended its
        // own length earlier, and so on. The first boundary crossed is
        // therefore the oldest stamp, which is the order the rows land in.
        let mut end = now - Duration::seconds(tail as i64);
        for transition in transitions.iter_mut().rev() {
            transition.ended_at = end;
            end -= Duration::seconds(i64::from(transition.seconds));
        }
        transitions
    }

    /// Retunes a running or paused timer when the settings change. A phase
    /// that was at its full length takes the new length; a phase paused
    /// halfway keeps its remaining time, capped by the new length. The cycle
    /// count is capped by the new long-break frequency.
    pub fn apply_settings(&mut self, settings: &Settings) {
        let was_full = self.remaining == self.phase_seconds();
        self.settings = settings.clone();
        self.completed_in_cycle = self.completed_in_cycle.min(self.long_break_every());
        self.phase_seconds = self.length_of(self.phase);
        self.remaining = if was_full {
            self.phase_seconds
        } else {
            self.remaining.min(self.phase_seconds)
        };
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.phase_seconds = self.length_of(phase);
        self.remaining = self.phase_seconds;
    }

    fn finish_phase(&mut self) -> Phase {
        let ended = self.phase;
        let next = self.next_phase();
        if ended == Phase::Work {
            self.completed_in_cycle += 1;
        }
        // The long break closes the cycle.
        if ended == Phase::LongBreak {
            self.completed_in_cycle = 0;
        }
        self.enter(next);
        self.running = if next == Phase::Work {
            self.settings.auto_start_work
        } else {
            self.settings.auto_start_breaks
        };
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use chrono::NaiveDate;

    /// The tick's sample for the tests that do not care about the stamp: the
    /// boundaries are all that `advance` reads it for in those.
    fn now() -> DateTime<Local> {
        Local::now()
    }

    fn settings(change: impl FnOnce(&mut Settings)) -> Settings {
        let mut settings = Settings::default();
        change(&mut settings);
        settings
    }

    /// Starts the phase if it is paused and runs it out, returning its one
    /// transition.
    fn finish(timer: &mut Timer) -> Transition {
        timer.start();
        let remaining = u64::from(timer.remaining_seconds());
        let mut transitions = timer.advance(remaining, now());
        assert_eq!(transitions.len(), 1, "one phase boundary per finish");
        transitions.remove(0)
    }

    #[test]
    fn a_new_timer_starts_paused_at_a_full_work_phase() {
        let timer = Timer::new(&Settings::default());
        assert_eq!(timer.phase(), Phase::Work);
        assert!(!timer.running());
        assert_eq!(timer.remaining_seconds(), 1500);
        assert_eq!(timer.phase_seconds(), 1500);
        assert_eq!(timer.completed_in_cycle(), 0);
        assert_eq!(timer.long_break_every(), 4);
        assert_eq!(timer.phase().display_label(), "Focus");
        assert_eq!(Phase::ShortBreak.display_label(), "Short break");
        assert_eq!(Phase::LongBreak.display_label(), "Long break");
    }

    #[test]
    fn the_countdown_runs_down_and_a_pause_freezes_it() {
        let mut timer = Timer::new(&Settings::default());
        timer.start();
        assert!(timer.advance(1, now()).is_empty());
        assert_eq!(timer.remaining_seconds(), 1499);
        timer.pause();
        assert!(timer.advance(10, now()).is_empty());
        assert_eq!(timer.remaining_seconds(), 1499);
        timer.start();
        assert_eq!(timer.remaining_seconds(), 1499);
    }

    #[test]
    fn a_completed_work_session_counts_and_starts_the_short_break() {
        let mut timer = Timer::new(&Settings::default());
        timer.start();
        let start = now();
        let transitions = timer.advance(1500, start);
        assert_eq!(
            transitions,
            vec![Transition {
                ended: Phase::Work,
                next: Phase::ShortBreak,
                seconds: 1500,
                // One phase, so the tick's own sample is its end.
                ended_at: start,
            }]
        );
        assert_eq!(timer.phase(), Phase::ShortBreak);
        assert_eq!(timer.remaining_seconds(), 300);
        assert_eq!(timer.completed_in_cycle(), 1);
        assert!(timer.running(), "auto_start_breaks defaults on");
    }

    #[test]
    fn the_next_phase_parks_paused_when_its_auto_start_is_off() {
        let mut timer = Timer::new(&settings(|settings| {
            settings.auto_start_breaks = false;
            settings.auto_start_work = true;
        }));
        timer.start();
        timer.advance(1500, now());
        assert_eq!(timer.phase(), Phase::ShortBreak);
        assert!(!timer.running());
        // auto_start_work is on: finishing the break starts work by itself.
        let transition = finish(&mut timer);
        assert_eq!(transition.next, Phase::Work);
        assert!(timer.running());
    }

    #[test]
    fn every_completed_work_session_moves_the_cycle_and_the_fourth_is_long() {
        let mut timer = Timer::new(&Settings::default());
        for round in 1..=4 {
            let work = finish(&mut timer);
            assert_eq!(work.ended, Phase::Work);
            if round < 4 {
                assert_eq!(work.next, Phase::ShortBreak);
                assert_eq!(timer.completed_in_cycle(), round);
                let brk = finish(&mut timer);
                assert_eq!(brk.next, Phase::Work);
            } else {
                assert_eq!(work.next, Phase::LongBreak);
                assert_eq!(timer.phase(), Phase::LongBreak);
                assert_eq!(timer.remaining_seconds(), 900);
                assert_eq!(timer.completed_in_cycle(), 4);
                let brk = finish(&mut timer);
                assert_eq!(brk.next, Phase::Work);
                assert_eq!(
                    timer.completed_in_cycle(),
                    0,
                    "the long break closes the cycle"
                );
            }
        }
    }

    #[test]
    fn a_skipped_work_session_records_nothing_and_keeps_running() {
        let mut timer = Timer::new(&Settings::default());
        timer.start();
        timer.advance(10, now());
        timer.skip();
        assert_eq!(timer.phase(), Phase::ShortBreak);
        assert_eq!(timer.completed_in_cycle(), 0);
        assert!(timer.running(), "a skip preserves the running state");
        assert_eq!(timer.remaining_seconds(), 300);
        timer.skip();
        assert_eq!(timer.phase(), Phase::Work);
        assert!(timer.running());
    }

    #[test]
    fn skipping_a_paused_phase_keeps_it_paused() {
        let mut timer = Timer::new(&Settings::default());
        timer.skip();
        assert_eq!(timer.phase(), Phase::ShortBreak);
        assert!(!timer.running());
        assert_eq!(timer.completed_in_cycle(), 0);
    }

    #[test]
    fn skipping_a_long_break_starts_the_next_cycle() {
        let mut timer = Timer::new(&Settings::default());
        for _ in 0..4 {
            finish(&mut timer);
            if timer.phase() != Phase::LongBreak {
                finish(&mut timer);
            }
        }
        assert_eq!(timer.phase(), Phase::LongBreak);
        assert_eq!(timer.completed_in_cycle(), 4);
        timer.skip();
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.completed_in_cycle(), 0);
    }

    #[test]
    fn skip_never_fills_the_cycle_past_a_short_break_or_the_cycle_boundary() {
        let mut timer = Timer::new(&settings(|settings| settings.long_break_every = 1));
        timer.start();
        timer.skip();
        assert_eq!(
            timer.phase(),
            Phase::ShortBreak,
            "a skipped work never maps to a long break"
        );
        assert_eq!(timer.completed_in_cycle(), 0);
        timer.skip();
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.completed_in_cycle(), 0);
    }

    #[test]
    fn a_reset_returns_the_phase_to_full_and_pauses() {
        let mut timer = Timer::new(&Settings::default());
        timer.start();
        timer.advance(10, now());
        timer.reset();
        assert_eq!(timer.remaining_seconds(), 1500);
        assert!(!timer.running());
    }

    #[test]
    fn a_reset_does_not_reset_the_cycle() {
        let mut timer = Timer::new(&Settings::default());
        finish(&mut timer); // work -> short break, cycle 1
        finish(&mut timer); // short break -> work
        assert_eq!(timer.completed_in_cycle(), 1);
        timer.start();
        timer.advance(10, now());
        timer.reset();
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.completed_in_cycle(), 1);
        assert_eq!(timer.remaining_seconds(), 1500);
        assert!(!timer.running());
    }

    #[test]
    fn a_long_tick_reports_every_phase_it_crossed() {
        let mut timer = Timer::new(&settings(|settings| settings.auto_start_work = true));
        timer.start();
        let transitions = timer.advance(1800, now());
        assert_eq!(transitions.len(), 2);
        assert_eq!(transitions[0].ended, Phase::Work);
        assert_eq!(transitions[0].next, Phase::ShortBreak);
        assert_eq!(transitions[1].ended, Phase::ShortBreak);
        assert_eq!(transitions[1].next, Phase::Work);
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.remaining_seconds(), 1500);
    }

    /// A tick that walked two boundaries must stamp them a phase apart, not
    /// both at the wake-up instant. The work phase is 25 minutes and the break
    /// after it 5, so the work session ended five minutes before the break did.
    #[test]
    fn a_tick_that_crossed_two_boundaries_stamps_them_a_phase_apart() {
        let mut timer = Timer::new(&settings(|settings| settings.auto_start_work = true));
        timer.start();
        let woke = Local::now();
        // 1800 s is the whole work phase and the whole short break after it,
        // plus nothing: both boundaries fall inside this one tick.
        let transitions = timer.advance(1800, woke);
        assert_eq!(transitions.len(), 2, "the tick crossed two boundaries");
        assert_eq!(
            transitions[1].ended_at, woke,
            "the last phase in the list is the one that ended at the tick's own sample"
        );
        assert_eq!(
            transitions[0].ended_at,
            woke - Duration::seconds(300),
            "the work phase ended a whole break before the tick that noticed it"
        );
        assert_eq!(
            transitions[1].ended_at - transitions[0].ended_at,
            Duration::seconds(300),
            "the rows are the break's length apart, not the same instant"
        );
        assert_ne!(transitions[0].ended_at, transitions[1].ended_at);
    }

    /// The tick's `now` is the sample the countdown reached, so a phase that
    /// ended before midnight is stamped before midnight even when the tick
    /// lands after it — the day attribution the counts read.
    #[test]
    fn a_phase_that_ended_before_midnight_is_stamped_before_it() {
        let mut timer = Timer::new(&settings(|settings| settings.auto_start_work = true));
        timer.start();
        let midnight = NaiveDate::from_ymd_opt(2026, 11, 15)
            .and_then(|day| day.and_hms_opt(0, 0, 0))
            .expect("a legal local midnight")
            .and_local_timezone(Local)
            .earliest()
            .expect("a local offset for that midnight");
        // A tick just after midnight that walked the work phase and the break
        // before it: the work session ended five minutes before midnight.
        let transitions = timer.advance(1800, midnight + Duration::seconds(60));
        assert_eq!(transitions.len(), 2);
        assert_eq!(
            transitions[0].ended_at.date_naive(),
            NaiveDate::from_ymd_opt(2026, 11, 14).unwrap(),
            "a work session that finished before midnight belongs to the day it ended on"
        );
        assert_eq!(
            transitions[1].ended_at.date_naive(),
            NaiveDate::from_ymd_opt(2026, 11, 15).unwrap(),
            "the break that ended after it belongs to the new day"
        );
    }

    #[test]
    fn changing_the_durations_retunes_a_waiting_phase() {
        let mut timer = Timer::new(&Settings::default());
        timer.start();
        timer.advance(10, now());
        timer.pause();
        timer.apply_settings(&settings(|settings| settings.work_minutes = 30));
        assert_eq!(timer.phase_seconds(), 1800);
        assert_eq!(
            timer.remaining_seconds(),
            1490,
            "a paused phase keeps its time"
        );
        timer.reset();
        assert_eq!(timer.remaining_seconds(), 1800);
        timer.apply_settings(&settings(|settings| settings.work_minutes = 5));
        assert_eq!(
            timer.remaining_seconds(),
            300,
            "a full phase takes the new full length"
        );
    }

    #[test]
    fn a_partly_run_phase_is_capped_by_a_shorter_setting() {
        let mut timer = Timer::new(&Settings::default());
        timer.start();
        timer.advance(1200, now());
        timer.pause();
        assert_eq!(timer.remaining_seconds(), 300);
        timer.apply_settings(&settings(|settings| settings.work_minutes = 3));
        assert_eq!(timer.phase_seconds(), 180);
        assert_eq!(timer.remaining_seconds(), 180);
    }

    #[test]
    fn the_cycle_count_is_capped_by_a_shorter_long_break_frequency() {
        let mut timer = Timer::new(&Settings::default());
        for _ in 0..3 {
            finish(&mut timer);
            finish(&mut timer);
        }
        finish(&mut timer); // the fourth work completion enters the long break
        assert_eq!(timer.phase(), Phase::LongBreak);
        assert_eq!(timer.completed_in_cycle(), 4);
        timer.apply_settings(&settings(|settings| settings.long_break_every = 2));
        assert_eq!(timer.completed_in_cycle(), 2);
    }

    #[test]
    fn the_cycle_prediction_names_the_break_that_will_follow() {
        let mut timer = Timer::new(&Settings::default());
        assert_eq!(timer.next_phase(), Phase::ShortBreak);
        for _ in 0..3 {
            finish(&mut timer);
            finish(&mut timer);
        }
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.completed_in_cycle(), 3);
        assert_eq!(timer.next_phase(), Phase::LongBreak);
    }

    #[test]
    fn restore_keeps_a_same_day_phase_remaining_cycle_and_run_state() {
        let timer = Timer::restore(&Settings::default(), Phase::ShortBreak, 120, 2, true);
        assert_eq!(timer.phase(), Phase::ShortBreak);
        assert_eq!(timer.remaining_seconds(), 120);
        assert_eq!(timer.phase_seconds(), 300);
        assert_eq!(timer.completed_in_cycle(), 2);
        assert!(timer.running());

        let paused = Timer::restore(&Settings::default(), Phase::Work, 1490, 1, false);
        assert!(!paused.running());
        assert_eq!(paused.remaining_seconds(), 1490);
    }

    #[test]
    fn restore_clamps_bad_values_to_the_current_settings() {
        let settings = settings(|settings| {
            settings.work_minutes = 10;
            settings.long_break_every = 3;
        });
        let timer = Timer::restore(&settings, Phase::Work, 9_999, 99, true);
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.phase_seconds(), 600);
        assert_eq!(timer.remaining_seconds(), 600);
        assert_eq!(timer.completed_in_cycle(), 3);
        assert!(timer.running());

        let zero = Timer::restore(&settings, Phase::Work, 0, 1, true);
        assert_eq!(zero.remaining_seconds(), 600);
        assert!(
            !zero.running(),
            "a zero-length saved phase starts paused and full"
        );
        assert_eq!(zero.completed_in_cycle(), 1);
    }

    #[test]
    fn a_tick_that_parks_the_timer_stamps_the_boundary_before_the_sample() {
        let mut timer = Timer::new(&settings(|settings| {
            settings.work_minutes = 15;
            settings.auto_start_work = false;
        }));
        timer.start();
        let woke = Local::now();
        // 1800 s from the start: the 15-minute focus ends at woke-900, the
        // 5-minute break ends at woke-600, and the remaining ten minutes are
        // not counted because auto-start focus parked the next work phase.
        let transitions = timer.advance(1800, woke);
        assert_eq!(transitions.len(), 2);
        assert_eq!(timer.phase(), Phase::Work);
        assert!(!timer.running());
        assert_eq!(transitions[1].ended_at, woke - Duration::seconds(600));
        assert_eq!(transitions[0].ended_at, woke - Duration::seconds(900));
    }

    #[test]
    fn a_tick_that_lands_mid_phase_stamps_the_previous_boundary_before_the_sample() {
        let mut timer = Timer::new(&settings(|settings| settings.auto_start_work = true));
        timer.start();
        let woke = Local::now();
        // 25-minute focus + 5-minute break + 100 s into the next focus.
        let transitions = timer.advance(1900, woke);
        assert_eq!(transitions.len(), 2);
        assert_eq!(timer.phase(), Phase::Work);
        assert_eq!(timer.remaining_seconds(), 1400);
        assert_eq!(transitions[1].ended_at, woke - Duration::seconds(100));
        assert_eq!(transitions[0].ended_at, woke - Duration::seconds(400));
    }
}
