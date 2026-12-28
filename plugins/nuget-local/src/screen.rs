//! The NuGet Package Manager native screen: a side-effect-free snapshot of
//! the watch state rendered as the host's closed block vocabulary.

use serde::Serialize;

/// The log placeholder shown while no activity has been recorded.
pub const EMPTY_ACTIVITY: &str = "No activity yet — start the watch and build something.";

/// The help line under the folder input.
pub const FOLDER_HELP: &str = "Enter applies the folder to a running watch.";

/// The three instruction lines, verbatim from the old page.
pub const HOW_IT_WORKS: &str = "1. Register your build folder as a local NuGet source.\n2. Start Watch to monitor for new build outputs (.nupkg).\n3. On every build, the tool clears the global cache, forcing consumer projects to fetch your fresh DLLs.";

/// The metric value shown while a cache path has not been resolved.
pub const NOT_RESOLVED: &str = "Not resolved yet";

/// Everything the screen renders; borrowed from the current plugin state.
pub struct ScreenData<'a> {
    pub watching: bool,
    pub count: u32,
    pub folder: &'a str,
    pub copy_folder: Option<&'a str>,
    pub global_packages: Option<&'a str>,
    pub activity: &'a [String],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Screen {
    pub blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub header_actions: Vec<HeaderAction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeaderAction {
    pub id: String,
    pub label: String,
    pub kind: ActionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Primary,
    Secondary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Neutral,
    Success,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Status { label: String, tone: Tone },
    Inputs { items: Vec<InputItem> },
    Markdown { text: String },
    Metrics { items: Vec<Metric> },
    Section { title: String, blocks: Vec<Block> },
    Log { lines: Vec<String>, empty: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InputItem {
    pub id: String,
    pub label: String,
    pub value: String,
    pub kind: InputKind,
    pub placeholder: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Metric {
    pub label: String,
    pub value: String,
}

/// Builds the current screen without touching any filesystem, thread or
/// process state.
pub fn build(data: &ScreenData<'_>) -> Screen {
    let (status_label, status_tone) = if data.watching {
        ("Watching for new builds", Tone::Success)
    } else {
        ("Watch is idle", Tone::Neutral)
    };
    let watch_label = if data.watching {
        "Stop Watch"
    } else {
        "Start Watch"
    };
    let count = data.count;
    Screen {
        blocks: vec![
            Block::Status {
                label: status_label.to_string(),
                tone: status_tone,
            },
            Block::Inputs {
                items: vec![InputItem {
                    id: "folder".to_string(),
                    label: "Watch directory".to_string(),
                    value: data.folder.to_string(),
                    kind: InputKind::Text,
                    placeholder: "Path of the folder to watch…".to_string(),
                }],
            },
            Block::Markdown {
                text: FOLDER_HELP.to_string(),
            },
            Block::Section {
                title: "Cache folders".to_string(),
                blocks: vec![Block::Metrics {
                    items: vec![
                        Metric {
                            label: "Local cache".to_string(),
                            value: data.copy_folder.unwrap_or(NOT_RESOLVED).to_string(),
                        },
                        Metric {
                            label: "Global cache".to_string(),
                            value: data.global_packages.unwrap_or(NOT_RESOLVED).to_string(),
                        },
                    ],
                }],
            },
            Block::Section {
                title: "How it works".to_string(),
                blocks: vec![Block::Markdown {
                    text: HOW_IT_WORKS.to_string(),
                }],
            },
            Block::Section {
                title: "Activity Log".to_string(),
                blocks: vec![
                    Block::Status {
                        label: format!("{count} refreshed"),
                        tone: Tone::Neutral,
                    },
                    Block::Log {
                        lines: data.activity.to_vec(),
                        empty: EMPTY_ACTIVITY.to_string(),
                    },
                ],
            },
        ],
        header_actions: vec![
            HeaderAction {
                id: "register".to_string(),
                label: "Register source".to_string(),
                kind: ActionKind::Secondary,
            },
            HeaderAction {
                id: "watch".to_string(),
                label: watch_label.to_string(),
                kind: ActionKind::Primary,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn value(data: &ScreenData<'_>) -> Value {
        serde_json::to_value(build(data)).expect("the screen serializes")
    }

    #[test]
    fn the_idle_screen_is_the_exact_contract_shape() {
        let data = ScreenData {
            watching: false,
            count: 0,
            folder: "/tmp/watch",
            copy_folder: None,
            global_packages: None,
            activity: &[],
        };
        let screen = value(&data);
        assert_eq!(
            screen,
            json!({
                "blocks": [
                    {"type": "status", "label": "Watch is idle", "tone": "neutral"},
                    {
                        "type": "inputs",
                        "items": [{
                            "id": "folder",
                            "label": "Watch directory",
                            "value": "/tmp/watch",
                            "kind": "text",
                            "placeholder": "Path of the folder to watch…"
                        }]
                    },
                    {"type": "markdown", "text": "Enter applies the folder to a running watch."},
                    {
                        "type": "section",
                        "title": "Cache folders",
                        "blocks": [{
                            "type": "metrics",
                            "items": [
                                {"label": "Local cache", "value": "Not resolved yet"},
                                {"label": "Global cache", "value": "Not resolved yet"}
                            ]
                        }]
                    },
                    {
                        "type": "section",
                        "title": "How it works",
                        "blocks": [{
                            "type": "markdown",
                            "text": "1. Register your build folder as a local NuGet source.\n2. Start Watch to monitor for new build outputs (.nupkg).\n3. On every build, the tool clears the global cache, forcing consumer projects to fetch your fresh DLLs."
                        }]
                    },
                    {
                        "type": "section",
                        "title": "Activity Log",
                        "blocks": [
                            {"type": "status", "label": "0 refreshed", "tone": "neutral"},
                            {
                                "type": "log",
                                "lines": [],
                                "empty": "No activity yet — start the watch and build something."
                            }
                        ]
                    }
                ],
                "header_actions": [
                    {"id": "register", "label": "Register source", "kind": "secondary"},
                    {"id": "watch", "label": "Start Watch", "kind": "primary"}
                ]
            })
        );
    }

    #[test]
    fn the_watching_screen_shows_live_state_and_newest_first_activity() {
        let activity = vec![
            "✓ Copied to /src/pkg/nugets/MyLib.1.0.0.nupkg".to_string(),
            "✓ Cleared cache for MyLib 1.0.0".to_string(),
            "▶ Watching '/src/pkg' for new packages...".to_string(),
        ];
        let data = ScreenData {
            watching: true,
            count: 3,
            folder: "/src/pkg",
            copy_folder: Some("/src/pkg/nugets"),
            global_packages: Some("/tmp/global-packages"),
            activity: &activity,
        };
        let screen = value(&data);
        assert_eq!(
            screen["blocks"][0],
            json!({"type": "status", "label": "Watching for new builds", "tone": "success"})
        );
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "/src/pkg");
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"],
            json!([
                {"label": "Local cache", "value": "/src/pkg/nugets"},
                {"label": "Global cache", "value": "/tmp/global-packages"}
            ])
        );
        assert_eq!(
            screen["blocks"][5]["blocks"][0],
            json!({"type": "status", "label": "3 refreshed", "tone": "neutral"})
        );
        assert_eq!(
            screen["blocks"][5]["blocks"][1],
            json!({
                "type": "log",
                "lines": activity,
                "empty": "No activity yet — start the watch and build something."
            })
        );
        assert_eq!(
            screen["header_actions"],
            json!([
                {"id": "register", "label": "Register source", "kind": "secondary"},
                {"id": "watch", "label": "Stop Watch", "kind": "primary"}
            ])
        );
    }

    #[test]
    fn the_how_it_works_lines_are_the_old_sentences() {
        let lines: Vec<&str> = HOW_IT_WORKS.lines().collect();
        assert_eq!(
            lines,
            vec![
                "1. Register your build folder as a local NuGet source.",
                "2. Start Watch to monitor for new build outputs (.nupkg).",
                "3. On every build, the tool clears the global cache, forcing consumer projects to fetch your fresh DLLs.",
            ]
        );
    }

    #[test]
    fn header_actions_are_omitted_when_empty() {
        let screen = Screen {
            blocks: Vec::new(),
            header_actions: Vec::new(),
        };
        let value = serde_json::to_value(screen).expect("the screen serializes");
        assert_eq!(value, json!({"blocks": []}));
        assert!(value.get("header_actions").is_none());
    }
}
