//! The declarative Keep Awake screen and the one effect it can emit.
//!
//! These are plain data with snake_case keys: the plugin never draws. The old
//! page's status word, hint and toggle button are preserved: `status` "On"/
//! "Off", a `markdown` hint, and the `toggle` header action labelled "Let it
//! sleep"/"Keep awake". A failed platform call becomes an error `toast`.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Neutral,
    Success,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionItem {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Screen {
    pub blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub header_actions: Vec<ActionItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Status { label: &'static str, tone: Tone },
    Markdown { text: &'static str },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    Error,
}

/// One host-side effect. `toast` shows an in-app notice; the host applies it
/// after it has validated the whole response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    Toast { message: String, kind: ToastKind },
}

/// Builds the page from the one piece of state: whether the machine is held
/// awake.
pub fn build(enabled: bool) -> Screen {
    Screen {
        blocks: vec![
            Block::Status {
                label: if enabled { "On" } else { "Off" },
                tone: if enabled {
                    Tone::Success
                } else {
                    Tone::Neutral
                },
            },
            Block::Markdown {
                text: "Holds the system and the display awake",
            },
        ],
        header_actions: vec![ActionItem {
            id: "toggle",
            label: if enabled {
                "Let it sleep"
            } else {
                "Keep awake"
            },
            kind: "primary",
        }],
    }
}

/// The error toast a failed platform call returns; the screen stays unchanged.
pub fn error_toast(message: impl Into<String>) -> Effect {
    Effect::Toast {
        message: message.into(),
        kind: ToastKind::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn value_of(screen: &Screen) -> Value {
        serde_json::to_value(screen).unwrap()
    }

    #[test]
    fn the_off_screen_keeps_the_old_page_copy() {
        assert_eq!(
            value_of(&build(false)),
            json!({
                "blocks": [
                    {"type": "status", "label": "Off", "tone": "neutral"},
                    {"type": "markdown", "text": "Holds the system and the display awake"}
                ],
                "header_actions": [
                    {"id": "toggle", "label": "Keep awake", "kind": "primary"}
                ]
            })
        );
    }

    #[test]
    fn the_on_screen_switches_status_tone_and_toggle_label() {
        assert_eq!(
            value_of(&build(true)),
            json!({
                "blocks": [
                    {"type": "status", "label": "On", "tone": "success"},
                    {"type": "markdown", "text": "Holds the system and the display awake"}
                ],
                "header_actions": [
                    {"id": "toggle", "label": "Let it sleep", "kind": "primary"}
                ]
            })
        );
    }

    #[test]
    fn an_empty_screen_omits_header_actions() {
        let screen = Screen {
            blocks: Vec::new(),
            header_actions: Vec::new(),
        };
        let value = value_of(&screen);
        assert_eq!(value, json!({"blocks": []}));
        assert!(value.get("header_actions").is_none());
    }

    #[test]
    fn a_failed_call_is_an_error_toast() {
        assert_eq!(
            serde_json::to_value(vec![error_toast("SetThreadExecutionState failed")]).unwrap(),
            json!([{
                "type": "toast",
                "message": "SetThreadExecutionState failed",
                "kind": "error"
            }])
        );
    }
}
