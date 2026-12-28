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

/// The text kind of one `inputs` item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeInputKind {
    #[default]
    Text,
    Multiline,
    Password,
}

/// One text, multiline or password field in a screen's `inputs` block.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeInput {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    pub value: String,
    #[serde(default)]
    pub kind: NativeInputKind,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub rows: Option<u32>,
    #[serde(default)]
    pub mask_toggle: bool,
}

/// How a `choices` block is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeChoiceStyle {
    #[default]
    Segmented,
    List,
}

/// One option in a `choices` block.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeChoice {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub selected: bool,
}

/// One filled rectangle in a diagram, in the figure's own units.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A proportional preview geometry: the frame size and its filled rectangles.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeFigure {
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub rects: Vec<NativeRect>,
}

/// One selectable thumbnail card in a `gallery` block.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeGalleryItem {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub selected: bool,
    #[serde(default)]
    pub figure: Option<NativeFigure>,
}

/// One small trailing button in a `rows` item.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRowButton {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub disabled: bool,
}

/// One interactive row in a `rows` block.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRow {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub tone: PluginTone,
    #[serde(default)]
    pub selected: bool,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub buttons: Vec<NativeRowButton>,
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
    Inputs {
        items: Vec<NativeInput>,
    },
    Choices {
        #[serde(default)]
        style: NativeChoiceStyle,
        items: Vec<NativeChoice>,
    },
    Gallery {
        items: Vec<NativeGalleryItem>,
    },
    Diagram {
        width: f64,
        height: f64,
        #[serde(default)]
        rects: Vec<NativeRect>,
    },
    Log {
        lines: Vec<String>,
        #[serde(default)]
        empty: Option<String>,
    },
    Rows {
        items: Vec<NativeRow>,
    },
}

/// A validated native plugin screen: an ordered list of closed blocks.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeScreen {
    pub blocks: Vec<NativeBlock>,
    /// Optional buttons drawn in the page header beside the title.
    #[serde(default)]
    pub header_actions: Vec<PluginAction>,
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
        for action in &self.header_actions {
            validate_interaction_id("header action", &action.id, &mut ids)?;
        }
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
    Toast {
        message: String,
        #[serde(default)]
        kind: NativeToastKind,
    },
    Hotkey {
        action: String,
        enabled: bool,
    },
}

/// The in-app toast tone a plugin asks for; omitted means `info`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeToastKind {
    #[default]
    Info,
    Success,
    Error,
}

impl NativeEffect {
    /// The value checks a parsed effect still needs before the host applies
    /// it (serde checks shape and types only).
    pub(crate) fn validate(&self) -> Result<(), PluginError> {
        match self {
            NativeEffect::Toast { message, .. } => {
                if message.trim().is_empty() {
                    return Err(PluginError::new("toast message must not be empty"));
                }
            }
            NativeEffect::Hotkey { action, .. } => {
                if action.trim().is_empty() {
                    return Err(PluginError::new("hotkey action must not be empty"));
                }
            }
            NativeEffect::Notify { .. } | NativeEffect::Alert {} => {}
        }
        Ok(())
    }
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
            NativeBlock::Inputs { items } => {
                for input in items {
                    validate_interaction_id("input", &input.id, ids)?;
                    validate_input(input)?;
                }
            }
            NativeBlock::Choices { items, .. } => {
                let mut selected = 0;
                for choice in items {
                    validate_interaction_id("choice", &choice.id, ids)?;
                    if choice.selected {
                        selected += 1;
                    }
                }
                if selected > 1 {
                    return Err(invalid_screen(
                        "choices block allows at most one selected item",
                    ));
                }
            }
            NativeBlock::Gallery { items } => {
                let mut selected = 0;
                for item in items {
                    validate_interaction_id("gallery item", &item.id, ids)?;
                    if item.selected {
                        selected += 1;
                    }
                    if let Some(figure) = &item.figure {
                        validate_figure(figure)?;
                    }
                }
                if selected > 1 {
                    return Err(invalid_screen(
                        "gallery block allows at most one selected item",
                    ));
                }
            }
            NativeBlock::Diagram {
                width,
                height,
                rects,
            } => {
                validate_figure(&NativeFigure {
                    width: *width,
                    height: *height,
                    rects: rects.clone(),
                })?;
            }
            NativeBlock::Log { .. } => {}
            NativeBlock::Rows { items } => {
                for row in items {
                    validate_interaction_id("row", &row.id, ids)?;
                    if let Some(action) = &row.action {
                        validate_interaction_id("row action", action, ids)?;
                    }
                    for button in &row.buttons {
                        validate_interaction_id("row button", &button.id, ids)?;
                    }
                }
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
            "duplicate interaction id {id:?}; every interaction id shares one namespace"
        )));
    }
    Ok(())
}

fn validate_input(input: &NativeInput) -> Result<(), PluginError> {
    if let Some(rows) = input.rows {
        if input.kind != NativeInputKind::Multiline {
            return Err(invalid_screen(format!(
                "input {:?} may declare rows only for a multiline input",
                input.id
            )));
        }
        if !(1..=20).contains(&rows) {
            return Err(invalid_screen(format!(
                "input {:?} rows {rows} is outside 1..=20",
                input.id
            )));
        }
    }
    if input.mask_toggle && input.kind != NativeInputKind::Password {
        return Err(invalid_screen(format!(
            "input {:?} may declare mask_toggle only for a password input",
            input.id
        )));
    }
    Ok(())
}

fn validate_figure(figure: &NativeFigure) -> Result<(), PluginError> {
    if !figure.width.is_finite() || !figure.height.is_finite() {
        return Err(invalid_screen("figure width and height must be finite"));
    }
    if figure.width <= 0.0 || figure.height <= 0.0 {
        return Err(invalid_screen(
            "figure width and height must be greater than zero",
        ));
    }
    if figure.rects.len() > 64 {
        return Err(invalid_screen("figure accepts at most 64 rectangles"));
    }
    for rect in &figure.rects {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
        {
            return Err(invalid_screen("figure rectangles must use finite numbers"));
        }
        if rect.x < 0.0 || rect.y < 0.0 || rect.width < 0.0 || rect.height < 0.0 {
            return Err(invalid_screen(
                "figure rectangle position and size must not be negative",
            ));
        }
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

    #[test]
    fn the_native_screen_parses_the_tools_blocks_and_header_actions() {
        let raw = serde_json::json!({
            "header_actions": [
                {"id": "run", "label": "Run", "kind": "primary"},
                {"id": "clear", "label": "Clear history"}
            ],
            "blocks": [
                {"type": "choices", "items": [
                    {"id": "mode-a", "label": "A", "selected": true},
                    {"id": "mode-b", "label": "B", "description": "second"}
                ]},
                {"type": "inputs", "items": [
                    {"id": "text", "label": "Input", "value": "hello", "kind": "multiline", "placeholder": "Paste", "rows": 6},
                    {"id": "plain", "value": "p"},
                    {"id": "password", "value": "", "kind": "password", "mask_toggle": true}
                ]},
                {"type": "log", "lines": ["first", "second"], "empty": "Nothing yet"},
                {"type": "gallery", "items": [
                    {"id": "layout-0", "label": "Two", "selected": true, "figure": {
                        "width": 100, "height": 50, "rects": [{"x": 50, "y": 0, "width": 0, "height": 50}]
                    }},
                    {"id": "layout-1", "label": "Tall"}
                ]},
                {"type": "diagram", "width": 100, "height": 50, "rects": [{"x": 50, "y": 0, "width": 0, "height": 50}]},
                {"type": "rows", "items": [
                    {"id": "history-0", "title": "abc", "tone": "success", "action": "history-use-0",
                     "buttons": [{"id": "history-copy-0", "label": "copy"}]}
                ]}
            ]
        });
        let screen = NativeScreen::from_value(raw).expect("valid tools screen");
        assert_eq!(screen.header_actions.len(), 2);
        assert_eq!(screen.header_actions[0].id, "run");
        assert_eq!(screen.blocks.len(), 6);
        match &screen.blocks[0] {
            NativeBlock::Choices { style, items } => {
                assert_eq!(*style, NativeChoiceStyle::Segmented);
                assert_eq!(items.len(), 2);
                assert!(items[0].selected);
                assert_eq!(items[1].description.as_deref(), Some("second"));
            }
            other => panic!("expected choices, got {other:?}"),
        }
        match &screen.blocks[1] {
            NativeBlock::Inputs { items } => {
                assert_eq!(items[0].kind, NativeInputKind::Multiline);
                assert_eq!(items[0].rows, Some(6));
                assert_eq!(items[1].kind, NativeInputKind::Text);
                assert_eq!(items[1].rows, None);
                assert_eq!(items[2].kind, NativeInputKind::Password);
                assert!(items[2].mask_toggle);
            }
            other => panic!("expected inputs, got {other:?}"),
        }
        match &screen.blocks[2] {
            NativeBlock::Log { lines, empty } => {
                assert_eq!(lines, &["first".to_string(), "second".to_string()]);
                assert_eq!(empty.as_deref(), Some("Nothing yet"));
            }
            other => panic!("expected log, got {other:?}"),
        }
        match &screen.blocks[3] {
            NativeBlock::Gallery { items } => {
                assert_eq!(items.len(), 2);
                assert!(items[0].selected);
                assert!(items[0].figure.is_some());
                assert!(items[1].figure.is_none());
            }
            other => panic!("expected gallery, got {other:?}"),
        }
        match &screen.blocks[4] {
            NativeBlock::Diagram {
                width,
                height,
                rects,
            } => {
                assert_eq!((*width, *height), (100.0, 50.0));
                assert_eq!(rects.len(), 1);
            }
            other => panic!("expected diagram, got {other:?}"),
        }
        match &screen.blocks[5] {
            NativeBlock::Rows { items } => {
                assert_eq!(items[0].action.as_deref(), Some("history-use-0"));
                assert_eq!(items[0].buttons[0].id, "history-copy-0");
                assert_eq!(items[0].tone, PluginTone::Success);
            }
            other => panic!("expected rows, got {other:?}"),
        }

        // Defaults: no header actions, empty rows buttons, segmented choices.
        let bare = NativeScreen::parse(
            r#"{"blocks":[{"type":"choices","items":[{"id":"a","label":"A"}]},{"type":"diagram","width":1,"height":1},{"type":"log","lines":[]}]}"#,
        )
        .expect("defaults");
        assert!(bare.header_actions.is_empty());
        assert!(matches!(
            &bare.blocks[0],
            NativeBlock::Choices {
                style: NativeChoiceStyle::Segmented,
                ..
            }
        ));
    }

    #[test]
    fn the_native_screen_rejects_invalid_tools_blocks() {
        let invalids = [
            serde_json::json!({"header_actions": [{"id": "", "label": "Run"}], "blocks": []}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x"}]}]}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x", "value": "v", "kind": "multiline", "rows": 0}]}]}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x", "value": "v", "kind": "multiline", "rows": 21}]}]}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x", "value": "v", "kind": "text", "rows": 3}]}]}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x", "value": "v", "mask_toggle": true}]}]}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x", "value": "v", "kind": "password", "rows": 3}]}]}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x", "value": 1}]}]}),
            serde_json::json!({"blocks": [{"type": "choices", "items": [{"id": "a", "label": "A", "selected": true}, {"id": "b", "label": "B", "selected": true}]}]}),
            serde_json::json!({"blocks": [{"type": "choices", "style": "grid", "items": []}]}),
            serde_json::json!({"blocks": [{"type": "gallery", "items": [{"id": "a", "label": "A", "selected": true}, {"id": "b", "label": "B", "selected": true}]}]}),
            serde_json::json!({"blocks": [{"type": "gallery", "items": [{"id": "a", "label": "A", "figure": {"width": 0, "height": 1}}]}]}),
            serde_json::json!({"blocks": [{"type": "gallery", "items": [{"id": "a", "label": "A", "figure": {"width": 1, "height": 1, "rects": [{"x": -1, "y": 0, "width": 1, "height": 1}]}}]}]}),
            serde_json::json!({"blocks": [{"type": "diagram", "width": 1, "height": 1, "rects": [{"x": 0, "y": 0, "width": -1, "height": 1}]}]}),
            serde_json::json!({"blocks": [{"type": "log", "lines": "nope"}]}),
            serde_json::json!({"blocks": [{"type": "rows", "items": [{"id": "r", "title": "T", "action": " "}]}]}),
            serde_json::json!({"blocks": [{"type": "rows", "items": [{"id": "r", "title": "T", "buttons": [{"id": "r", "label": "copy"}]}]}]}),
            serde_json::json!({"blocks": [{"type": "rows", "items": [{"title": "T"}]}]}),
            serde_json::json!({"blocks": [{"type": "rows", "items": [{"id": "r", "title": "T", "extra": 1}]}]}),
            serde_json::json!({"blocks": [{"type": "inputs", "items": [{"id": "x", "value": "v"}]}], "header_actions": [{"id": "x", "label": "Run"}]}),
        ];
        for raw in invalids {
            let err = NativeScreen::from_value(raw.clone()).expect_err("invalid tools screen");
            assert!(
                err.message().contains("invalid native plugin screen"),
                "{raw}: {err}"
            );
        }
    }

    #[test]
    fn effects_parse_and_validate_the_tools_extensions() {
        let effects: Vec<NativeEffect> = serde_json::from_value(serde_json::json!([
            {"type": "toast", "message": "Copied to clipboard"},
            {"type": "toast", "message": "Saved", "kind": "success"},
            {"type": "toast", "message": "Failed", "kind": "error"},
            {"type": "hotkey", "action": "hotkey-copy", "enabled": true},
            {"type": "hotkey", "action": "hotkey-copy", "enabled": false}
        ]))
        .expect("valid effects");
        assert_eq!(
            effects[0],
            NativeEffect::Toast {
                message: "Copied to clipboard".into(),
                kind: NativeToastKind::Info,
            }
        );
        assert_eq!(
            effects[2],
            NativeEffect::Toast {
                message: "Failed".into(),
                kind: NativeToastKind::Error,
            }
        );
        assert_eq!(
            effects[4],
            NativeEffect::Hotkey {
                action: "hotkey-copy".into(),
                enabled: false,
            }
        );
        for effect in &effects {
            effect.validate().expect("valid effect values");
        }

        let invalids = [
            serde_json::json!([{"type": "toast"}]),
            serde_json::json!([{"type": "toast", "message": "x", "kind": "loud"}]),
            serde_json::json!([{"type": "toast", "message": "x", "extra": true}]),
            serde_json::json!([{"type": "hotkey", "action": "a"}]),
            serde_json::json!([{"type": "hotkey", "action": "a", "enabled": "yes"}]),
            serde_json::json!([{"type": "hotkey", "action": "a", "enabled": true, "extra": 1}]),
        ];
        for raw in invalids {
            assert!(
                serde_json::from_value::<Vec<NativeEffect>>(raw.clone()).is_err(),
                "effect {raw} must be rejected"
            );
        }
        let blank_toast = NativeEffect::Toast {
            message: "  ".into(),
            kind: NativeToastKind::Info,
        };
        assert!(blank_toast.validate().is_err());
        let blank_hotkey = NativeEffect::Hotkey {
            action: " ".into(),
            enabled: true,
        };
        assert!(blank_hotkey.validate().is_err());
    }
}
