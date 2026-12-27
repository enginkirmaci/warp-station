//! The native screen the plugin returns and the effects it asks the host to
//! apply. Both are plain data with snake_case keys and a closed set of shapes:
//! the plugin never draws, plays sounds or publishes notifications itself.
//!
//! Timer section: status (Running/Paused), the phase label with the remaining
//! time, the Cycle/Today/Last 7 days metrics, and the primary/skip/reset
//! actions. Settings section: the four numeric fields and four switches. Skip
//! is enabled only while the phase is running; there is no ring, window,
//! history screen or custom sound control.

use serde::Serialize;

use crate::history::WorkCounts;
use crate::settings::{
    LONG_BREAK_EVERY_MAX, LONG_BREAK_EVERY_MIN, MINUTES_MAX, MINUTES_MIN, Settings,
};
use crate::timer::{Phase, Timer, Transition};

/// The application name carried on a phase-end notification.
const APP_NAME: &str = "Warp Pomodoro";

/// The countdown text: `mm:ss`, or `h:mm:ss` once a phase runs past an hour.
/// Minutes are not capped at two digits and are not padded for a sub-hour
/// phase (`25:00`, `5:00`, `0:59`, `1:00:00`), matching the countdown the
/// old Station page showed.
pub fn remaining_label(seconds: u32) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let rest = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Success,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Screen {
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Section {
        title: &'static str,
        blocks: Vec<Block>,
    },
    Status {
        label: &'static str,
        tone: Tone,
    },
    Display {
        label: &'static str,
        value: String,
    },
    Metrics {
        items: Vec<Metric>,
    },
    Actions {
        items: Vec<ActionItem>,
    },
    Fields {
        items: Vec<FieldItem>,
    },
    Switches {
        items: Vec<SwitchItem>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Metric {
    pub label: &'static str,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionItem {
    pub id: &'static str,
    pub label: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    #[serde(skip_serializing_if = "is_false")]
    pub disabled: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FieldItem {
    pub id: &'static str,
    pub label: &'static str,
    pub value: u32,
    pub min: u32,
    pub max: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suffix: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SwitchItem {
    pub id: &'static str,
    pub label: &'static str,
    pub value: bool,
}

/// Builds the full Timer + Settings screen from the timer, its settings and
/// the day's completed-session counts.
pub fn build(timer: &Timer, counts: WorkCounts) -> Screen {
    let settings = timer.settings();
    let running = timer.running();
    Screen {
        blocks: vec![
            Block::Section {
                title: "Timer",
                blocks: vec![
                    Block::Status {
                        label: if running { "Running" } else { "Paused" },
                        tone: if running {
                            Tone::Success
                        } else {
                            Tone::Warning
                        },
                    },
                    Block::Display {
                        label: timer.phase().display_label(),
                        value: remaining_label(timer.remaining_seconds()),
                    },
                    Block::Metrics {
                        items: vec![
                            Metric {
                                label: "Cycle",
                                value: format!(
                                    "{} of {}",
                                    timer.completed_in_cycle(),
                                    timer.long_break_every()
                                ),
                            },
                            Metric {
                                label: "Today",
                                value: counts.today.to_string(),
                            },
                            Metric {
                                label: "Last 7 days",
                                value: counts.week.to_string(),
                            },
                        ],
                    },
                    Block::Actions {
                        items: vec![
                            ActionItem {
                                id: "primary",
                                label: if running { "Pause" } else { "Start" },
                                kind: Some("primary"),
                                disabled: false,
                            },
                            ActionItem {
                                id: "skip",
                                label: "Skip",
                                kind: None,
                                // Skip ends a phase early, so it only applies
                                // to a phase that is actually running.
                                disabled: !running,
                            },
                            ActionItem {
                                id: "reset",
                                label: "Reset",
                                kind: None,
                                disabled: false,
                            },
                        ],
                    },
                ],
            },
            Block::Section {
                title: "Settings",
                blocks: vec![
                    Block::Fields {
                        items: vec![
                            FieldItem {
                                id: "work_minutes",
                                label: "Focus",
                                value: settings.work_minutes,
                                min: MINUTES_MIN,
                                max: MINUTES_MAX,
                                suffix: Some("min"),
                            },
                            FieldItem {
                                id: "short_break_minutes",
                                label: "Short break",
                                value: settings.short_break_minutes,
                                min: MINUTES_MIN,
                                max: MINUTES_MAX,
                                suffix: Some("min"),
                            },
                            FieldItem {
                                id: "long_break_minutes",
                                label: "Long break",
                                value: settings.long_break_minutes,
                                min: MINUTES_MIN,
                                max: MINUTES_MAX,
                                suffix: Some("min"),
                            },
                            FieldItem {
                                id: "long_break_every",
                                label: "Long break every",
                                value: settings.long_break_every,
                                min: LONG_BREAK_EVERY_MIN,
                                max: LONG_BREAK_EVERY_MAX,
                                suffix: None,
                            },
                        ],
                    },
                    Block::Switches {
                        items: vec![
                            SwitchItem {
                                id: "auto_start_breaks",
                                label: "Auto-start breaks",
                                value: settings.auto_start_breaks,
                            },
                            SwitchItem {
                                id: "auto_start_work",
                                label: "Auto-start focus",
                                value: settings.auto_start_work,
                            },
                            SwitchItem {
                                id: "desktop_notifications",
                                label: "Desktop notifications",
                                value: settings.desktop_notifications,
                            },
                            SwitchItem {
                                id: "sound_enabled",
                                label: "Alert sound",
                                value: settings.sound_enabled,
                            },
                        ],
                    },
                ],
            },
        ],
    }
}

/// The severity a phase-end notification carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
}

/// One host-side effect. `notify` publishes a desktop notification; `alert`
/// plays the bundled alert sound. The host applies them in order after it has
/// validated the whole response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    Notify {
        summary: String,
        body: String,
        severity: Severity,
    },
    Alert,
}

/// The one-line title and body of a phase-end notice, with the old
/// application's wording.
pub fn phase_summary(ended: Phase, next: Phase) -> (&'static str, String) {
    match ended {
        Phase::Work => (
            "Work session complete",
            match next {
                Phase::LongBreak => "A long break is next.".to_string(),
                _ => "A short break is next.".to_string(),
            },
        ),
        Phase::ShortBreak | Phase::LongBreak => ("Break over", "Back to work.".to_string()),
    }
}

/// Effects for natural phase completions. Each transition yields a `notify`
/// when desktop notifications are on and an `alert` when the alert sound is
/// on, in that order; a transition is only ever turned into effects once, and
/// the engine passes only the transitions it just processed.
pub fn phase_effects(transitions: &[Transition], settings: &Settings) -> Vec<Effect> {
    let mut effects = Vec::new();
    for transition in transitions {
        let (summary, body) = phase_summary(transition.ended, transition.next);
        if settings.desktop_notifications {
            effects.push(Effect::Notify {
                summary: format!("{APP_NAME}: {summary}"),
                body,
                severity: Severity::Info,
            });
        }
        if settings.sound_enabled {
            effects.push(Effect::Alert);
        }
    }
    effects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::Timer;
    use chrono::{Local, NaiveDate};
    use serde_json::{Value, json};

    fn timer(settings: &Settings) -> Timer {
        Timer::new(settings)
    }

    fn running_timer(settings: &Settings, phase: Phase, remaining: u32, cycle: u32) -> Timer {
        Timer::restore(settings, phase, remaining, cycle, true)
    }

    fn value_of(screen: &Screen) -> Value {
        serde_json::to_value(screen).unwrap()
    }

    fn transition(ended: Phase, next: Phase, seconds: u32) -> Transition {
        let at = NaiveDate::from_ymd_opt(2026, 11, 15)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .single()
            .unwrap();
        Transition {
            ended,
            next,
            seconds,
            ended_at: at,
        }
    }

    #[test]
    fn the_countdown_text_is_mm_ss_or_h_mm_ss() {
        assert_eq!(remaining_label(1500), "25:00");
        assert_eq!(remaining_label(1443), "24:03");
        assert_eq!(remaining_label(300), "5:00");
        assert_eq!(remaining_label(600), "10:00");
        assert_eq!(remaining_label(59), "0:59");
        assert_eq!(remaining_label(0), "0:00");
        assert_eq!(remaining_label(3600), "1:00:00");
        assert_eq!(remaining_label(3723), "1:02:03");
        assert_eq!(remaining_label(86_400), "24:00:00");
    }

    #[test]
    fn the_default_screen_matches_the_contract_document() {
        let screen = build(&timer(&Settings::default()), WorkCounts::default());
        assert_eq!(
            value_of(&screen),
            json!({
                "blocks": [
                    {
                        "type": "section",
                        "title": "Timer",
                        "blocks": [
                            {"type": "status", "label": "Paused", "tone": "warning"},
                            {"type": "display", "label": "Focus", "value": "25:00"},
                            {
                                "type": "metrics",
                                "items": [
                                    {"label": "Cycle", "value": "0 of 4"},
                                    {"label": "Today", "value": "0"},
                                    {"label": "Last 7 days", "value": "0"}
                                ]
                            },
                            {
                                "type": "actions",
                                "items": [
                                    {"id": "primary", "label": "Start", "kind": "primary"},
                                    {"id": "skip", "label": "Skip", "disabled": true},
                                    {"id": "reset", "label": "Reset"}
                                ]
                            }
                        ]
                    },
                    {
                        "type": "section",
                        "title": "Settings",
                        "blocks": [
                            {
                                "type": "fields",
                                "items": [
                                    {"id": "work_minutes", "label": "Focus", "value": 25, "min": 1, "max": 1440, "suffix": "min"},
                                    {"id": "short_break_minutes", "label": "Short break", "value": 5, "min": 1, "max": 1440, "suffix": "min"},
                                    {"id": "long_break_minutes", "label": "Long break", "value": 15, "min": 1, "max": 1440, "suffix": "min"},
                                    {"id": "long_break_every", "label": "Long break every", "value": 4, "min": 1, "max": 12}
                                ]
                            },
                            {
                                "type": "switches",
                                "items": [
                                    {"id": "auto_start_breaks", "label": "Auto-start breaks", "value": true},
                                    {"id": "auto_start_work", "label": "Auto-start focus", "value": false},
                                    {"id": "desktop_notifications", "label": "Desktop notifications", "value": true},
                                    {"id": "sound_enabled", "label": "Alert sound", "value": true}
                                ]
                            }
                        ]
                    }
                ]
            })
        );
    }

    #[test]
    fn a_running_timer_shows_running_pause_skip_and_the_current_counts() {
        let settings = Settings::default();
        let timer = running_timer(&settings, Phase::Work, 1499, 1);
        let screen = build(&timer, WorkCounts { today: 2, week: 9 });
        let value = value_of(&screen);
        let timer_blocks = &value["blocks"][0]["blocks"];
        assert_eq!(
            timer_blocks[0],
            json!({"type": "status", "label": "Running", "tone": "success"})
        );
        assert_eq!(
            timer_blocks[1],
            json!({"type": "display", "label": "Focus", "value": "24:59"})
        );
        assert_eq!(
            timer_blocks[2]["items"],
            json!([
                {"label": "Cycle", "value": "1 of 4"},
                {"label": "Today", "value": "2"},
                {"label": "Last 7 days", "value": "9"}
            ])
        );
        assert_eq!(
            timer_blocks[3]["items"],
            json!([
                {"id": "primary", "label": "Pause", "kind": "primary"},
                {"id": "skip", "label": "Skip"},
                {"id": "reset", "label": "Reset"}
            ])
        );
    }

    #[test]
    fn the_phase_label_names_focus_and_both_breaks() {
        let settings = Settings::default();
        let short = build(
            &running_timer(&settings, Phase::ShortBreak, 300, 1),
            WorkCounts::default(),
        );
        assert_eq!(
            value_of(&short)["blocks"][0]["blocks"][1]["label"],
            "Short break"
        );
        assert_eq!(value_of(&short)["blocks"][0]["blocks"][1]["value"], "5:00");

        let long = build(
            &running_timer(&settings, Phase::LongBreak, 900, 4),
            WorkCounts::default(),
        );
        let value = value_of(&long);
        assert_eq!(value["blocks"][0]["blocks"][1]["label"], "Long break");
        assert_eq!(value["blocks"][0]["blocks"][1]["value"], "15:00");
        assert_eq!(
            value["blocks"][0]["blocks"][2]["items"][0]["value"],
            "4 of 4"
        );
    }

    #[test]
    fn the_settings_section_reflects_the_current_values_without_retired_controls() {
        let settings = Settings {
            work_minutes: 40,
            short_break_minutes: 7,
            long_break_minutes: 20,
            long_break_every: 3,
            auto_start_breaks: false,
            auto_start_work: true,
            desktop_notifications: false,
            sound_enabled: false,
        };
        let screen = build(&timer(&settings), WorkCounts::default());
        let value = value_of(&screen);
        let fields = &value["blocks"][1]["blocks"][0]["items"];
        assert_eq!(fields[0]["value"], 40);
        assert_eq!(fields[1]["value"], 7);
        assert_eq!(fields[2]["value"], 20);
        assert_eq!(fields[3]["value"], 3);
        let switches = &value["blocks"][1]["blocks"][1]["items"];
        assert_eq!(switches[0]["value"], false);
        assert_eq!(switches[1]["value"], true);
        assert_eq!(switches[2]["value"], false);
        assert_eq!(switches[3]["value"], false);

        let text = value.to_string();
        for retired in [
            "sound_volume",
            "sound_path",
            "reduce_motion",
            "window_mode",
            "always_on_top",
            "bounds",
            "ring",
            "Open Pomodoro",
            "Not running",
            "last seen",
            "history",
        ] {
            assert!(
                !text.contains(retired),
                "the native screen does not expose the retired {retired} surface"
            );
        }
    }

    #[test]
    fn a_work_completion_notification_keeps_the_old_wording() {
        assert_eq!(
            phase_summary(Phase::Work, Phase::ShortBreak),
            (
                "Work session complete",
                "A short break is next.".to_string()
            )
        );
        assert_eq!(
            phase_summary(Phase::Work, Phase::LongBreak),
            ("Work session complete", "A long break is next.".to_string())
        );
        assert_eq!(
            phase_summary(Phase::ShortBreak, Phase::Work),
            ("Break over", "Back to work.".to_string())
        );
        assert_eq!(
            phase_summary(Phase::LongBreak, Phase::Work),
            ("Break over", "Back to work.".to_string())
        );
    }

    #[test]
    fn a_phase_end_emits_notify_then_alert_when_both_settings_are_on() {
        let settings = Settings::default();
        let transitions = vec![transition(Phase::Work, Phase::ShortBreak, 1500)];
        let effects = phase_effects(&transitions, &settings);
        assert_eq!(
            serde_json::to_value(&effects).unwrap(),
            json!([
                {
                    "type": "notify",
                    "summary": "Warp Pomodoro: Work session complete",
                    "body": "A short break is next.",
                    "severity": "info"
                },
                {"type": "alert"}
            ])
        );
    }

    #[test]
    fn each_phase_end_uses_its_own_words() {
        let settings = Settings::default();
        let work_to_long = phase_effects(
            &[transition(Phase::Work, Phase::LongBreak, 1500)],
            &settings,
        );
        assert_eq!(
            work_to_long[0],
            Effect::Notify {
                summary: "Warp Pomodoro: Work session complete".to_string(),
                body: "A long break is next.".to_string(),
                severity: Severity::Info,
            }
        );
        let break_over =
            phase_effects(&[transition(Phase::LongBreak, Phase::Work, 900)], &settings);
        assert_eq!(
            break_over[0],
            Effect::Notify {
                summary: "Warp Pomodoro: Break over".to_string(),
                body: "Back to work.".to_string(),
                severity: Severity::Info,
            }
        );
    }

    #[test]
    fn the_notification_and_sound_switches_gate_their_own_effect() {
        let transitions = [transition(Phase::Work, Phase::ShortBreak, 1500)];

        let no_notifications = Settings {
            desktop_notifications: false,
            ..Settings::default()
        };
        assert_eq!(
            phase_effects(&transitions, &no_notifications),
            vec![Effect::Alert]
        );

        let no_sound = Settings {
            sound_enabled: false,
            ..Settings::default()
        };
        let only_notify = phase_effects(&transitions, &no_sound);
        assert_eq!(only_notify.len(), 1);
        assert!(matches!(only_notify[0], Effect::Notify { .. }));

        let neither = Settings {
            desktop_notifications: false,
            sound_enabled: false,
            ..Settings::default()
        };
        assert!(phase_effects(&transitions, &neither).is_empty());
    }

    #[test]
    fn a_late_tick_that_crossed_two_phases_emits_one_set_per_phase() {
        let settings = Settings::default();
        let transitions = vec![
            transition(Phase::Work, Phase::ShortBreak, 1500),
            transition(Phase::ShortBreak, Phase::Work, 300),
        ];
        let effects = phase_effects(&transitions, &settings);
        assert_eq!(effects.len(), 4);
        assert_eq!(
            effects[2],
            Effect::Notify {
                summary: "Warp Pomodoro: Break over".to_string(),
                body: "Back to work.".to_string(),
                severity: Severity::Info,
            }
        );
        assert_eq!(effects[3], Effect::Alert);
    }
}
