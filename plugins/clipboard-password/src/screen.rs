//! The native screen the plugin returns and the effects it asks the host to
//! apply. Both are plain data with snake_case keys; the host owns every widget
//! and applies effects in order only after the whole response validates.
//!
//! The password input is always rendered empty: the stored secret never travels
//! back in a screen. The typed text is remembered only long enough to compute
//! the Save button's disabled state until a tick or a successful save.

use serde::Serialize;

/// Interaction ids shared by the screen and the `invoke` handler.
pub const PASSWORD_INPUT_ID: &str = "password";
pub const COPY_ACTION_ID: &str = "copy";
pub const SAVE_ACTION_ID: &str = "save";
pub const CLEAR_ACTION_ID: &str = "clear-stored";

/// The action id the host's global Ctrl+Shift+V invokes.
pub const HOTKEY_ACTION: &str = "hotkey-copy";

/// The password field's placeholder before and after a password is stored.
pub const PLACEHOLDER_STORED: &str = "Stored — type a new password";
pub const PLACEHOLDER_EMPTY: &str = "Type your password here…";

/// The fixed help line under the form.
pub const HELP_TEXT: &str = "Ctrl+Shift+V copies the stored password system-wide while Warp Station runs (focused-only where the OS refuses a global grab).";

/// The clear button's resting and armed labels.
pub const CLEAR_LABEL: &str = "Clear Stored Password";
pub const CONFIRM_CLEAR_LABEL: &str = "Confirm clear?";

/// The status tone; this screen only uses the neutral line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Neutral,
}

/// The in-app toast tone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

/// One host effect: an in-app toast or the global hotkey binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    Toast {
        message: &'static str,
        kind: ToastKind,
    },
    Hotkey {
        action: &'static str,
        enabled: bool,
    },
}

/// One validated native screen: an ordered list of closed blocks plus the
/// optional header actions (omitted from JSON when empty).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Screen {
    pub blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub header_actions: Vec<ActionItem>,
}

/// The screen's four blocks, in order: the password input, Save/Clear, the
/// status line and the fixed explanation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Inputs { items: Vec<InputItem> },
    Actions { items: Vec<ActionItem> },
    Status { label: &'static str, tone: Tone },
    Markdown { text: &'static str },
}

/// One text field in the `inputs` block. A password field has no label and
/// always carries an empty value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InputItem {
    pub id: &'static str,
    pub label: &'static str,
    pub value: &'static str,
    pub kind: &'static str,
    pub placeholder: &'static str,
    pub mask_toggle: bool,
}

/// One button in `header_actions` or the `actions` block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionItem {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: &'static str,
    pub disabled: bool,
}

/// Builds the screen from the stored-password flag, the pending-clear flag
/// and the already-resolved status label. Save stays clickable even while
/// the field looks empty: the host sends the current text in the `inputs`
/// map on every action, and a blank Save reports "Please enter a password".
pub fn build(has_stored: bool, armed: bool, status_label: &'static str) -> Screen {
    let placeholder = if has_stored {
        PLACEHOLDER_STORED
    } else {
        PLACEHOLDER_EMPTY
    };
    let clear_label = if armed {
        CONFIRM_CLEAR_LABEL
    } else {
        CLEAR_LABEL
    };
    Screen {
        blocks: vec![
            Block::Inputs {
                items: vec![InputItem {
                    id: PASSWORD_INPUT_ID,
                    label: "Password",
                    value: "",
                    kind: "password",
                    placeholder,
                    mask_toggle: true,
                }],
            },
            Block::Actions {
                items: vec![
                    ActionItem {
                        id: SAVE_ACTION_ID,
                        label: "Save Password",
                        kind: "secondary",
                        disabled: false,
                    },
                    ActionItem {
                        id: CLEAR_ACTION_ID,
                        label: clear_label,
                        kind: "secondary",
                        disabled: !has_stored && !armed,
                    },
                ],
            },
            Block::Status {
                label: status_label,
                tone: Tone::Neutral,
            },
            Block::Markdown { text: HELP_TEXT },
        ],
        header_actions: vec![ActionItem {
            id: COPY_ACTION_ID,
            label: "Copy",
            kind: "primary",
            disabled: !has_stored,
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn screen_json(has_stored: bool, armed: bool, status: &'static str) -> Value {
        serde_json::to_value(build(has_stored, armed, status)).unwrap()
    }

    #[test]
    fn the_screen_has_the_four_blocks_in_order_and_the_header_copy_action() {
        let value = screen_json(false, false, "No password stored yet");

        assert_eq!(
            value["header_actions"],
            json!([{"id": "copy", "label": "Copy", "kind": "primary", "disabled": true}])
        );
        let blocks = value["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0]["type"], "inputs");
        assert_eq!(blocks[1]["type"], "actions");
        assert_eq!(blocks[2]["type"], "status");
        assert_eq!(blocks[3]["type"], "markdown");

        let input = &blocks[0]["items"][0];
        assert_eq!(input["id"], "password");
        assert_eq!(input["kind"], "password");
        assert_eq!(input["mask_toggle"], true);
        assert_eq!(input["value"], "");
        assert_eq!(input["placeholder"], "Type your password here…");
        assert_eq!(input["label"], "Password");
        assert!(input.get("rows").is_none(), "rows is multiline-only");

        assert_eq!(
            blocks[1]["items"],
            json!([
                {"id": "save", "label": "Save Password", "kind": "secondary", "disabled": false},
                {"id": "clear-stored", "label": "Clear Stored Password", "kind": "secondary", "disabled": true}
            ])
        );
        assert_eq!(
            blocks[2],
            json!({"type": "status", "label": "No password stored yet", "tone": "neutral"})
        );
        assert_eq!(
            blocks[3],
            json!({
                "type": "markdown",
                "text": "Ctrl+Shift+V copies the stored password system-wide while Warp Station runs (focused-only where the OS refuses a global grab)."
            })
        );
    }

    #[test]
    fn the_screen_reflects_stored_armed_and_status_state() {
        let stored = screen_json(true, false, "Password is stored.");
        assert_eq!(stored["header_actions"][0]["disabled"], false);
        assert_eq!(
            stored["blocks"][0]["items"][0]["placeholder"],
            "Stored — type a new password"
        );
        assert_eq!(
            stored["blocks"][1]["items"][1],
            json!({"id": "clear-stored", "label": "Clear Stored Password", "kind": "secondary", "disabled": false})
        );
        assert_eq!(
            stored["blocks"][1]["items"][0]["disabled"], false,
            "Save stays clickable: the host sends the live text with the action"
        );

        let armed = screen_json(
            true,
            true,
            "Click Clear again to remove the stored password.",
        );
        assert_eq!(
            armed["blocks"][1]["items"][1],
            json!({"id": "clear-stored", "label": "Confirm clear?", "kind": "secondary", "disabled": false})
        );
        assert_eq!(
            armed["blocks"][2]["label"],
            "Click Clear again to remove the stored password."
        );

        let empty_input = screen_json(false, false, "Please enter a password");
        assert_eq!(
            empty_input["blocks"][1]["items"][0]["disabled"], false,
            "a blank Save is a clickable no-op with the status message"
        );
        assert_eq!(
            empty_input["blocks"][0]["items"][0]["value"], "",
            "typed text is never echoed back in the screen"
        );

        let after_clear = screen_json(false, false, "Password cleared");
        assert_eq!(after_clear["header_actions"][0]["disabled"], true);
        assert_eq!(after_clear["blocks"][1]["items"][1]["disabled"], true);
        assert_eq!(after_clear["blocks"][2]["label"], "Password cleared");
    }

    #[test]
    fn an_empty_header_action_list_is_omitted_from_json() {
        let screen = Screen {
            blocks: Vec::new(),
            header_actions: Vec::new(),
        };
        let value = serde_json::to_value(screen).unwrap();
        assert!(value.get("header_actions").is_none(), "{value}");
        assert_eq!(value, json!({"blocks": []}));
    }

    #[test]
    fn effects_serialize_the_contract_shapes() {
        assert_eq!(
            serde_json::to_value(Effect::Toast {
                message: "Password saved",
                kind: ToastKind::Success,
            })
            .unwrap(),
            json!({"type": "toast", "message": "Password saved", "kind": "success"})
        );
        assert_eq!(
            serde_json::to_value(Effect::Toast {
                message: "No password stored",
                kind: ToastKind::Info,
            })
            .unwrap(),
            json!({"type": "toast", "message": "No password stored", "kind": "info"})
        );
        assert_eq!(
            serde_json::to_value(Effect::Toast {
                message: "Clipboard copy failed",
                kind: ToastKind::Error,
            })
            .unwrap(),
            json!({"type": "toast", "message": "Clipboard copy failed", "kind": "error"})
        );
        assert_eq!(
            serde_json::to_value(Effect::Hotkey {
                action: HOTKEY_ACTION,
                enabled: true,
            })
            .unwrap(),
            json!({"type": "hotkey", "action": "hotkey-copy", "enabled": true})
        );
    }
}
