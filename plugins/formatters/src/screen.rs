//! The native screen the Formatters plugin returns and the effects it asks
//! the host to apply. Both are plain data with snake_case keys and a closed
//! set of shapes: the plugin never draws or touches the clipboard from the UI.

use serde::Serialize;

use crate::format::Mode;

/// Placeholder of the multiline text input.
pub const INPUT_PLACEHOLDER: &str = "Paste text…";
/// Visible row count of the multiline text input.
pub const INPUT_ROWS: u32 = 6;
/// Shown in the result log while there is no formatted output.
pub const RESULT_EMPTY: &str = "Result appears here.";
/// Heading above the recent-results list.
pub const RECENT_TITLE: &str = "Recent";
/// Maximum characters kept before the history title is middle-truncated.
pub const HISTORY_TITLE_MAX: usize = 48;

fn is_false(value: &bool) -> bool {
    !*value
}

/// A complete native screen: the ordered blocks and the header actions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Screen {
    pub blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub header_actions: Vec<ActionItem>,
}

/// One block of the Formatters screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Choices {
        items: Vec<ChoiceItem>,
    },
    Inputs {
        items: Vec<InputItem>,
    },
    Log {
        lines: Vec<String>,
        empty: &'static str,
    },
    Markdown {
        text: &'static str,
    },
    Rows {
        items: Vec<RowItem>,
    },
    Actions {
        items: Vec<ActionItem>,
    },
}

/// One option of the mode segmented control.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChoiceItem {
    pub id: &'static str,
    pub label: &'static str,
    #[serde(skip_serializing_if = "is_false")]
    pub selected: bool,
}

/// The one multiline text input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InputItem {
    pub id: &'static str,
    pub kind: &'static str,
    pub placeholder: &'static str,
    pub rows: u32,
    pub value: String,
}

/// One action button in the body or in the page header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionItem {
    pub id: &'static str,
    pub label: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    #[serde(skip_serializing_if = "is_false")]
    pub disabled: bool,
}

/// One recent-result row. `id`, `action` and its button id share the
/// screen-wide interaction namespace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RowItem {
    pub id: String,
    pub title: String,
    pub action: String,
    pub buttons: Vec<RowButton>,
}

/// The small trailing button of one history row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RowButton {
    pub id: String,
    pub label: &'static str,
}

/// A host effect: the in-app toast shown after a clipboard write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    Toast { message: String, kind: ToastKind },
}

/// Tone of the toast effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    Success,
    Error,
}

/// Builds the current screen from the session state.
pub fn build(mode: Mode, text: &str, output: &str, history: &[String]) -> Screen {
    let mut blocks = vec![
        Block::Choices {
            items: Mode::ALL
                .into_iter()
                .map(|candidate| ChoiceItem {
                    id: candidate.id(),
                    label: candidate.label(),
                    selected: candidate == mode,
                })
                .collect(),
        },
        Block::Inputs {
            items: vec![InputItem {
                id: "text",
                kind: "multiline",
                placeholder: INPUT_PLACEHOLDER,
                rows: INPUT_ROWS,
                value: text.to_string(),
            }],
        },
        Block::Log {
            lines: result_lines(output),
            empty: RESULT_EMPTY,
        },
    ];

    if !history.is_empty() {
        blocks.push(Block::Markdown { text: RECENT_TITLE });
        blocks.push(Block::Rows {
            items: history
                .iter()
                .enumerate()
                .map(|(index, item)| RowItem {
                    id: format!("history-{index}"),
                    title: truncate_middle(item, HISTORY_TITLE_MAX),
                    action: format!("history-use-{index}"),
                    buttons: vec![RowButton {
                        id: format!("history-copy-{index}"),
                        label: "copy",
                    }],
                })
                .collect(),
        });
        blocks.push(Block::Actions {
            items: vec![ActionItem {
                id: "clear-history",
                label: "Clear history",
                kind: None,
                disabled: false,
            }],
        });
    }

    Screen {
        blocks,
        header_actions: vec![ActionItem {
            id: "run",
            label: "Run",
            kind: Some("primary"),
            // The host sends the current input text in `inputs` on every
            // action, so the plugin cannot know unsent typing when it builds
            // the screen; Run stays clickable and a blank run is a no-op.
            disabled: false,
        }],
    }
}

fn result_lines(output: &str) -> Vec<String> {
    if output.is_empty() {
        Vec::new()
    } else {
        output.split('\n').map(str::to_string).collect()
    }
}

/// The old page's middle truncation: strings up to `max` characters are kept
/// whole; longer ones show the first and last `(max - 1) / 2` characters
/// around a single ellipsis. It counts characters, not bytes.
pub fn truncate_middle(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let half = (max - 1) / 2;
    let start: String = text.chars().take(half).collect();
    let end: String = text.chars().skip(count - half).collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    fn screen_value(screen: &Screen) -> Value {
        serde_json::to_value(screen).unwrap()
    }

    #[test]
    fn the_initial_screen_matches_the_contract_document() {
        let screen = build(Mode::Base64Encode, "", "", &[]);
        assert_eq!(
            screen_value(&screen),
            json!({
                "blocks": [
                    {
                        "type": "choices",
                        "items": [
                            {"id": "mode-base64-encode", "label": "Base64 Encode", "selected": true},
                            {"id": "mode-base64-decode", "label": "Base64 Decode"},
                            {"id": "mode-snake", "label": "Snake Case"},
                            {"id": "mode-pascal", "label": "Pascal Case"}
                        ]
                    },
                    {
                        "type": "inputs",
                        "items": [
                            {
                                "id": "text",
                                "kind": "multiline",
                                "placeholder": "Paste text…",
                                "rows": 6,
                                "value": ""
                            }
                        ]
                    },
                    {
                        "type": "log",
                        "lines": [],
                        "empty": "Result appears here."
                    }
                ],
                "header_actions": [
                    {"id": "run", "label": "Run", "kind": "primary"}
                ]
            })
        );
    }

    #[test]
    fn a_populated_screen_has_the_expected_blocks_and_fields() {
        let long = "0123456789".repeat(6);
        let history = vec!["YQ==".to_string(), long];
        let screen = build(Mode::SnakeCase, "keep", "one\ntwo", &history);
        let truncated = "01234567890123456789012…78901234567890123456789";
        assert_eq!(
            screen_value(&screen),
            json!({
                "blocks": [
                    {
                        "type": "choices",
                        "items": [
                            {"id": "mode-base64-encode", "label": "Base64 Encode"},
                            {"id": "mode-base64-decode", "label": "Base64 Decode"},
                            {"id": "mode-snake", "label": "Snake Case", "selected": true},
                            {"id": "mode-pascal", "label": "Pascal Case"}
                        ]
                    },
                    {
                        "type": "inputs",
                        "items": [
                            {
                                "id": "text",
                                "kind": "multiline",
                                "placeholder": "Paste text…",
                                "rows": 6,
                                "value": "keep"
                            }
                        ]
                    },
                    {
                        "type": "log",
                        "lines": ["one", "two"],
                        "empty": "Result appears here."
                    },
                    {"type": "markdown", "text": "Recent"},
                    {
                        "type": "rows",
                        "items": [
                            {
                                "id": "history-0",
                                "title": "YQ==",
                                "action": "history-use-0",
                                "buttons": [{"id": "history-copy-0", "label": "copy"}]
                            },
                            {
                                "id": "history-1",
                                "title": truncated,
                                "action": "history-use-1",
                                "buttons": [{"id": "history-copy-1", "label": "copy"}]
                            }
                        ]
                    },
                    {
                        "type": "actions",
                        "items": [{"id": "clear-history", "label": "Clear history"}]
                    }
                ],
                "header_actions": [
                    {"id": "run", "label": "Run", "kind": "primary"}
                ]
            })
        );
    }

    #[test]
    fn every_interaction_id_is_non_empty_and_unique_across_the_screen() {
        let history: Vec<String> = (0..4).map(|n| format!("item-{n}")).collect();
        let screen = build(Mode::Base64Encode, "text", "result", &history);
        let value = screen_value(&screen);

        let mut ids = BTreeSet::new();
        let mut count = 0usize;
        let mut record = |id: &str| {
            assert!(!id.trim().is_empty(), "empty interaction id");
            assert!(
                ids.insert(id.to_string()),
                "duplicate interaction id {id:?}"
            );
            count += 1;
        };

        for action in value["header_actions"].as_array().unwrap() {
            record(action["id"].as_str().unwrap());
        }
        for block in value["blocks"].as_array().unwrap() {
            match block["type"].as_str().unwrap() {
                "choices" | "inputs" | "actions" => {
                    for item in block["items"].as_array().unwrap() {
                        record(item["id"].as_str().unwrap());
                    }
                }
                "rows" => {
                    for row in block["items"].as_array().unwrap() {
                        record(row["id"].as_str().unwrap());
                        record(row["action"].as_str().unwrap());
                        for button in row["buttons"].as_array().unwrap() {
                            record(button["id"].as_str().unwrap());
                        }
                    }
                }
                "markdown" | "log" => {}
                other => panic!("unexpected block type {other}"),
            }
        }
        assert_eq!(count, 1 + 4 + 1 + 4 * 3 + 1);
        assert_eq!(ids.len(), count);
    }

    #[test]
    fn the_log_lists_output_lines_and_is_empty_when_there_is_no_output() {
        let empty = screen_value(&build(Mode::Base64Encode, "", "", &[]));
        assert_eq!(empty["blocks"][2]["lines"], json!([]));
        assert_eq!(empty["blocks"][2]["empty"], "Result appears here.");

        let multi = screen_value(&build(Mode::Base64Encode, "x", "one\ntwo\nthree", &[]));
        assert_eq!(multi["blocks"][2]["lines"], json!(["one", "two", "three"]));

        let error = screen_value(&build(
            Mode::Base64Decode,
            "x",
            "[Invalid Base64: not@base64!]",
            &[],
        ));
        assert_eq!(
            error["blocks"][2]["lines"],
            json!(["[Invalid Base64: not@base64!]"])
        );
    }

    #[test]
    fn the_run_header_action_stays_clickable_for_blank_input() {
        // The host sends the live input text in `inputs`; the plugin cannot
        // know unsent typing while building the screen. Run is always
        // clickable and a blank run is a no-op.
        for text in ["", " \n\t ", "x"] {
            let value = screen_value(&build(Mode::Base64Encode, text, "", &[]));
            assert_eq!(value["header_actions"][0]["id"], "run");
            assert!(
                value["header_actions"][0]
                    .get("disabled")
                    .is_none_or(|disabled| disabled == false),
                "Run stays clickable for {text:?}: {value}"
            );
        }
    }

    #[test]
    fn middle_truncation_matches_the_old_47_character_shape() {
        assert_eq!(truncate_middle("", 48), "");
        assert_eq!(truncate_middle("abc", 48), "abc");
        let exactly_48 = "a".repeat(48);
        assert_eq!(truncate_middle(&exactly_48, 48), exactly_48);

        let forty_nine = format!("{}{}", "a".repeat(23), "b".repeat(26));
        assert_eq!(
            truncate_middle(&forty_nine, 48),
            format!("{}…{}", "a".repeat(23), "b".repeat(23))
        );
        assert_eq!(truncate_middle(&forty_nine, 48).chars().count(), 47);

        let unicode = "ä".repeat(49);
        assert_eq!(
            truncate_middle(&unicode, 48),
            format!("{}…{}", "ä".repeat(23), "ä".repeat(23))
        );
    }

    #[test]
    fn toast_effects_serialize_with_the_host_shape() {
        assert_eq!(
            serde_json::to_value(Effect::Toast {
                message: "Copied to clipboard".to_string(),
                kind: ToastKind::Success,
            })
            .unwrap(),
            json!({
                "type": "toast",
                "message": "Copied to clipboard",
                "kind": "success"
            })
        );
        assert_eq!(
            serde_json::to_value(Effect::Toast {
                message: "Clipboard copy failed (wl-copy not installed)".to_string(),
                kind: ToastKind::Error,
            })
            .unwrap(),
            json!({
                "type": "toast",
                "message": "Clipboard copy failed (wl-copy not installed)",
                "kind": "error"
            })
        );
    }
}
