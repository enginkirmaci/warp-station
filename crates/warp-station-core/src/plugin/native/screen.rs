//! The native plugin screen and effect schema: closed declarative data.
//!
//! A native plugin returns data only. Station owns the widgets, palette and
//! accessibility, so the vocabulary is a closed set of blocks: the process
//! protocol's four blocks plus `display`, `metrics`, `fields`, `switches` and a
//! one-level `section`. Every block denies unknown fields, and any unknown
//! block, missing required field, invalid value, duplicate or empty
//! interaction id, or nested section rejects the whole screen. Effects are the
//! two closed host intents `notify` and `alert`.

use crate::plugin::{PluginAction, PluginError, PluginListItem, PluginTone};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;

/// Longest native plugin response accepted, in bytes; the same bound as the
/// process protocol's response line limit.
pub const NATIVE_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// A screen's `metrics` item: a label and its formatted value.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeMetric {
    pub label: String,
    pub value: String,
}

/// A numeric field in a screen's `fields` block.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeField {
    pub id: String,
    pub label: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    #[serde(default)]
    pub suffix: Option<String>,
}

/// A boolean switch in a screen's `switches` block.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeSwitch {
    pub id: String,
    pub label: String,
    pub value: bool,
}

/// One block of a native screen. The four process-protocol blocks share its
/// exact JSON and item types; the remaining blocks are the native host
/// controls.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeBlock {
    Markdown {
        text: String,
    },
    List {
        items: Vec<PluginListItem>,
    },
    Status {
        label: String,
        #[serde(default)]
        tone: PluginTone,
    },
    Actions {
        items: Vec<PluginAction>,
    },
    Display {
        value: String,
        #[serde(default)]
        label: Option<String>,
    },
    Metrics {
        items: Vec<NativeMetric>,
    },
    Fields {
        items: Vec<NativeField>,
    },
    Switches {
        items: Vec<NativeSwitch>,
    },
    Section {
        title: String,
        #[serde(default)]
        description: Option<String>,
        blocks: Vec<NativeBlock>,
    },
}

/// A validated native plugin screen: an ordered list of closed blocks.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeScreen {
    pub blocks: Vec<NativeBlock>,
}

impl NativeScreen {
    /// Parse and validate a native screen JSON document. Any unknown block or
    /// field, missing required field, invalid value, empty or duplicate
    /// interaction id, or nested section rejects the whole screen.
    pub fn parse(json: &str) -> Result<Self, PluginError> {
        let screen: Self =
            serde_json::from_str(json).map_err(|err| invalid_screen(err.to_string()))?;
        screen.validate()?;
        Ok(screen)
    }

    /// Parse and validate a native screen from a JSON value, as carried in a
    /// plugin response's `result`.
    pub fn from_value(value: Value) -> Result<Self, PluginError> {
        let screen: Self =
            serde_json::from_value(value).map_err(|err| invalid_screen(err.to_string()))?;
        screen.validate()?;
        Ok(screen)
    }

    fn validate(&self) -> Result<(), PluginError> {
        let mut ids = BTreeSet::new();
        validate_blocks(&self.blocks, 0, &mut ids)
    }
}

/// A host effect a native plugin requests. The host applies effects in
/// response order only after the whole response validates.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeEffect {
    Notify {
        summary: String,
        body: String,
        #[serde(default)]
        severity: NativeSeverity,
    },
    Alert {},
}

/// Severity of a notification effect; omitted means `info`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeSeverity {
    Success,
    #[default]
    Info,
    Error,
}

fn invalid_screen(message: impl Into<String>) -> PluginError {
    PluginError::new(format!("invalid native plugin screen: {}", message.into()))
}

fn validate_blocks(
    blocks: &[NativeBlock],
    depth: usize,
    ids: &mut BTreeSet<String>,
) -> Result<(), PluginError> {
    for block in blocks {
        match block {
            NativeBlock::Markdown { .. }
            | NativeBlock::Status { .. }
            | NativeBlock::Display { .. }
            | NativeBlock::Metrics { .. } => {}
            NativeBlock::List { items } => {
                for item in items {
                    if let Some(action) = &item.action
                        && action.trim().is_empty()
                    {
                        return Err(invalid_screen("list item action must not be empty"));
                    }
                }
            }
            NativeBlock::Actions { items } => {
                for action in items {
                    validate_interaction_id("action", &action.id, ids)?;
                }
            }
            NativeBlock::Fields { items } => {
                for field in items {
                    validate_interaction_id("field", &field.id, ids)?;
                    validate_field(field)?;
                }
            }
            NativeBlock::Switches { items } => {
                for switch in items {
                    validate_interaction_id("switch", &switch.id, ids)?;
                }
            }
            NativeBlock::Section { blocks, .. } => {
                if depth > 0 {
                    return Err(invalid_screen(
                        "section blocks cannot contain another section",
                    ));
                }
                validate_blocks(blocks, depth + 1, ids)?;
            }
        }
    }
    Ok(())
}

fn validate_interaction_id(
    kind: &str,
    id: &str,
    ids: &mut BTreeSet<String>,
) -> Result<(), PluginError> {
    if id.trim().is_empty() {
        return Err(invalid_screen(format!("{kind} id must not be empty")));
    }
    if !ids.insert(id.to_string()) {
        return Err(invalid_screen(format!(
            "duplicate action id {id:?}; actions, fields and switches share one namespace"
        )));
    }
    Ok(())
}

fn validate_field(field: &NativeField) -> Result<(), PluginError> {
    if !field.value.is_finite() || !field.min.is_finite() || !field.max.is_finite() {
        return Err(invalid_screen(format!(
            "field {:?} must use finite numbers",
            field.id
        )));
    }
    if field.min > field.max {
        return Err(invalid_screen(format!(
            "field {:?} min {} is greater than max {}",
            field.id, field.min, field.max
        )));
    }
    if field.value < field.min || field.value > field.max {
        return Err(invalid_screen(format!(
            "field {:?} value {} is outside {}..={}",
            field.id, field.value, field.min, field.max
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::PluginActionKind;
    use serde_json::json;

    fn full_screen() -> Value {
        serde_json::json!({
            "blocks": [
                {"type": "markdown", "text": "# Pomodoro"},
                {"type": "list", "items": [
                    {"title": "First", "subtitle": "one", "badge": "new", "tone": "warning", "action": "open"},
                    {"title": "Second"}
                ]},
                {"type": "status", "label": "Running"},
                {"type": "status", "label": "Stopped", "tone": "danger"},
                {"type": "actions", "items": [
                    {"id": "start", "label": "Start", "kind": "primary"},
                    {"id": "stop", "label": "Stop", "disabled": true}
                ]},
                {"type": "display", "label": "Focus", "value": "25:00"},
                {"type": "display", "value": "25:00"},
                {"type": "metrics", "items": [
                    {"label": "Cycle", "value": "1 of 4"},
                    {"label": "Today", "value": "2"}
                ]},
                {"type": "fields", "items": [
                    {"id": "work_minutes", "label": "Focus", "value": 25, "min": 1, "max": 1440, "suffix": "min"},
                    {"id": "long_break_every", "label": "Long break every", "value": 4, "min": 1, "max": 12}
                ]},
                {"type": "switches", "items": [
                    {"id": "auto_start_breaks", "label": "Auto-start breaks", "value": true},
                    {"id": "sound_enabled", "label": "Alert sound", "value": false}
                ]},
                {"type": "section", "title": "Timer", "description": "Focus", "blocks": [
                    {"type": "status", "label": "Running", "tone": "success"},
                    {"type": "display", "label": "Focus", "value": "25:00"}
                ]}
            ]
        })
    }

    #[test]
    fn the_native_screen_parses_all_blocks_and_defaults() {
        let screen = NativeScreen::from_value(full_screen()).expect("valid native screen");

        assert!(matches!(screen.blocks[0], NativeBlock::Markdown { .. }));
        match &screen.blocks[1] {
            NativeBlock::List { items } => {
                assert_eq!(items[0].title, "First");
                assert_eq!(items[0].tone, PluginTone::Warning);
                assert_eq!(items[0].action.as_deref(), Some("open"));
                assert_eq!(items[1].tone, PluginTone::Neutral);
            }
            other => panic!("expected list block, got {other:?}"),
        }
        match &screen.blocks[2] {
            NativeBlock::Status { label, tone } => {
                assert_eq!(label, "Running");
                assert_eq!(*tone, PluginTone::Neutral);
            }
            other => panic!("expected status block, got {other:?}"),
        }
        match &screen.blocks[4] {
            NativeBlock::Actions { items } => {
                assert_eq!(items[0].id, "start");
                assert_eq!(items[0].kind, PluginActionKind::Primary);
                assert_eq!(items[1].kind, PluginActionKind::Secondary);
                assert!(items[1].disabled);
            }
            other => panic!("expected actions block, got {other:?}"),
        }
        match &screen.blocks[5] {
            NativeBlock::Display { value, label } => {
                assert_eq!(value, "25:00");
                assert_eq!(label.as_deref(), Some("Focus"));
            }
            other => panic!("expected display block, got {other:?}"),
        }
        assert!(matches!(
            &screen.blocks[6],
            NativeBlock::Display { label: None, .. }
        ));
        match &screen.blocks[8] {
            NativeBlock::Fields { items } => {
                assert_eq!(items[0].id, "work_minutes");
                assert_eq!(items[0].value, 25.0);
                assert_eq!(items[0].suffix.as_deref(), Some("min"));
                assert_eq!(items[1].suffix, None);
            }
            other => panic!("expected fields block, got {other:?}"),
        }
        match &screen.blocks[10] {
            NativeBlock::Section {
                title,
                description,
                blocks,
            } => {
                assert_eq!(title, "Timer");
                assert_eq!(description.as_deref(), Some("Focus"));
                assert_eq!(blocks.len(), 2);
            }
            other => panic!("expected section block, got {other:?}"),
        }
    }

    #[test]
    fn the_native_screen_parses_json_and_an_empty_screen() {
        let screen = NativeScreen::parse(r#"{"blocks":[]}"#).expect("empty screen");
        assert!(screen.blocks.is_empty());

        let screen = NativeScreen::parse(&full_screen().to_string()).expect("json screen");
        assert_eq!(screen.blocks.len(), 11);
    }

    #[test]
    fn the_native_screen_rejects_unknown_blocks_fields_and_types() {
        let invalid = [
            json!({"blocks": [{"type": "chart"}]}),
            json!({"blocks": [{"type": "section", "title": "Timer", "blocks": [{"type": "chart"}]}]}),
            json!({"blocks": [{"type": "markdown"}]}),
            json!({"blocks": [{"type": "markdown", "text": "x", "extra": true}]}),
            json!({"blocks": [{"type": "status", "label": "x", "extra": true}]}),
            json!({"blocks": [{"type": "status", "label": "x", "tone": "loud"}]}),
            json!({"blocks": [{"type": "status"}]}),
            json!({"blocks": [{"type": "list"}]}),
            json!({"blocks": [{"type": "list", "items": [{"title": "Row", "extra": true}]}]}),
            json!({"blocks": [{"type": "actions", "items": [{"id": "x", "label": "X", "extra": true}]}]}),
            json!({"blocks": [{"type": "actions", "items": [{"id": "x", "label": "X", "kind": "ghost"}]}]}),
            json!({"blocks": [{"type": "actions", "items": [{"id": "start"}]}]}),
            json!({"blocks": [{"type": "actions", "items": [{"label": "Start"}]}]}),
            json!({"blocks": [{"type": "display"}]}),
            json!({"blocks": [{"type": "display", "value": "25:00", "extra": 1}]}),
            json!({"blocks": [{"type": "metrics"}]}),
            json!({"blocks": [{"type": "metrics", "items": [{"label": "Cycle"}]}]}),
            json!({"blocks": [{"type": "metrics", "items": [{"label": "Cycle", "value": 1}]}]}),
            json!({"blocks": [{"type": "fields"}]}),
            json!({"blocks": [{"type": "fields", "items": [{"id": "x", "label": "X", "value": 1, "min": 1, "max": 2, "extra": true}]}]}),
            json!({"blocks": [{"type": "fields", "items": [{"id": "x", "label": "X", "value": "1", "min": 1, "max": 2}]}]}),
            json!({"blocks": [{"type": "fields", "items": [{"id": "x", "label": "X", "value": 1, "min": 1}]}]}),
            json!({"blocks": [{"type": "switches"}]}),
            json!({"blocks": [{"type": "switches", "items": [{"id": "x", "label": "X", "value": 1}]}]}),
            json!({"blocks": [{"type": "switches", "items": [{"id": "x", "label": "X", "value": true, "extra": 1}]}]}),
            json!({"blocks": [{"type": "section", "blocks": []}]}),
            json!({"blocks": [{"type": "section", "title": "Timer"}]}),
            json!({"blocks": [{"type": "section", "title": "Timer", "blocks": [], "extra": true}]}),
            json!({"blocks": [], "extra": true}),
            json!({}),
            json!({"blocks": "not-an-array"}),
        ];
        for raw in invalid {
            let err = NativeScreen::from_value(raw.clone()).expect_err("invalid screen");
            assert!(
                err.message().contains("invalid native plugin screen"),
                "{raw}: {err}"
            );
        }
        assert!(NativeScreen::parse("{not json").is_err());
    }

    #[test]
    fn the_native_screen_rejects_nested_sections_and_unknown_section_blocks() {
        let nested = json!({
            "blocks": [{
                "type": "section",
                "title": "Outer",
                "blocks": [{
                    "type": "section",
                    "title": "Inner",
                    "blocks": [{"type": "display", "value": "x"}]
                }]
            }]
        });
        let err = NativeScreen::from_value(nested).expect_err("nested section");
        assert!(err.message().contains("section"), "{err}");
        assert!(err.message().contains("another section"), "{err}");
    }

    #[test]
    fn the_native_screen_rejects_empty_and_duplicate_interaction_ids() {
        let invalids = [
            json!({"blocks": [{"type": "actions", "items": [{"id": "  ", "label": "Start"}]}]}),
            json!({"blocks": [{"type": "fields", "items": [{"id": "", "label": "Focus", "value": 1, "min": 1, "max": 2}]}]}),
            json!({"blocks": [{"type": "switches", "items": [{"id": " ", "label": "Sound", "value": true}]}]}),
            json!({"blocks": [{"type": "actions", "items": [{"id": "start", "label": "Start"}, {"id": "start", "label": "Again"}]}]}),
            json!({"blocks": [
                {"type": "actions", "items": [{"id": "primary", "label": "Start"}]},
                {"type": "fields", "items": [{"id": "primary", "label": "Focus", "value": 1, "min": 1, "max": 2}]}
            ]}),
            json!({"blocks": [
                {"type": "switches", "items": [{"id": "sound", "label": "Sound", "value": true}]},
                {"type": "switches", "items": [{"id": "sound", "label": "Again", "value": false}]}
            ]}),
            json!({"blocks": [
                {"type": "actions", "items": [{"id": "skip", "label": "Skip"}]},
                {"type": "section", "title": "Timer", "blocks": [
                    {"type": "fields", "items": [{"id": "skip", "label": "Skip", "value": 1, "min": 1, "max": 2}]}
                ]}
            ]}),
        ];
        for raw in invalids {
            let err = NativeScreen::from_value(raw.clone()).expect_err("invalid id");
            assert!(err.message().contains("id"), "{raw}: {err}");
        }
    }

    #[test]
    fn the_native_screen_rejects_invalid_field_ranges_and_values() {
        let invalids = [
            json!({"blocks": [{"type": "fields", "items": [{"id": "x", "label": "X", "value": 1, "min": 5, "max": 2}]}]}),
            json!({"blocks": [{"type": "fields", "items": [{"id": "x", "label": "X", "value": 0, "min": 1, "max": 2}]}]}),
            json!({"blocks": [{"type": "fields", "items": [{"id": "x", "label": "X", "value": 3, "min": 1, "max": 2}]}]}),
            json!({"blocks": [{"type": "fields", "items": [{"id": "x", "label": "X", "value": 1.5, "min": 1.5, "max": 1.5}]}]}),
        ];
        for raw in invalids[..3].iter() {
            let err = NativeScreen::from_value(raw.clone()).expect_err("invalid field");
            assert!(err.message().contains("field"), "{raw}: {err}");
        }
        let valid = &invalids[3];
        assert!(NativeScreen::from_value(valid.clone()).is_ok());
    }

    #[test]
    fn the_native_screen_rejects_empty_list_item_action() {
        let raw = json!({
            "blocks": [{"type": "list", "items": [{"title": "Row", "action": "  "}]}]
        });
        let err = NativeScreen::from_value(raw).expect_err("empty list action");
        assert!(err.message().contains("list item action"), "{err}");
    }

    #[test]
    fn effects_parse_the_closed_notify_and_alert_shapes() {
        let effects: Vec<NativeEffect> = serde_json::from_value(json!([
            {"type": "notify", "summary": "Work session complete", "body": "A short break is next."},
            {"type": "notify", "summary": "Done", "body": "Back to work.", "severity": "success"},
            {"type": "notify", "summary": "Broken", "body": "Error", "severity": "error"},
            {"type": "alert"}
        ]))
        .expect("valid effects");
        assert_eq!(
            effects[0],
            NativeEffect::Notify {
                summary: "Work session complete".into(),
                body: "A short break is next.".into(),
                severity: NativeSeverity::Info,
            }
        );
        assert_eq!(
            effects[1],
            NativeEffect::Notify {
                summary: "Done".into(),
                body: "Back to work.".into(),
                severity: NativeSeverity::Success,
            }
        );
        assert_eq!(effects[3], NativeEffect::Alert {});
    }

    #[test]
    fn effects_reject_unknown_types_fields_and_invalid_values() {
        let invalids = [
            json!([{"type": "sound"}]),
            json!([{"type": "alert", "volume": 1}]),
            json!([{"type": "alert", "extra": true}]),
            json!([{"type": "notify", "summary": "Only summary"}]),
            json!([{"type": "notify", "body": "Only body"}]),
            json!([{"type": "notify", "summary": 1, "body": "x"}]),
            json!([{"type": "notify", "summary": "x", "body": "y", "severity": "loud"}]),
            json!([{"type": "notify", "summary": "x", "body": "y", "extra": true}]),
            json!([{"type": "notify", "summary": "x", "body": "y", "severity": "info", "extra": true}]),
            json!({}),
            json!(null),
        ];
        for raw in invalids {
            assert!(
                serde_json::from_value::<Vec<NativeEffect>>(raw.clone()).is_err(),
                "effect {raw} must be rejected"
            );
        }
    }
}
