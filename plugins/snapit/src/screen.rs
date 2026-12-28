//! The native screen the plugin returns and the toast effect it asks the host
//! to apply. Both are plain data with snake_case keys and a closed set of
//! shapes: the plugin never draws or shows a notification itself.
//!
//! The page keeps the old SnapIt layout: the running state, the gallery of
//! layout cards with their proportional figures, the selected layout's large
//! diagram, the engine's support line and the auto-start switch. With no
//! layouts the gallery and diagram give way to the engine's empty-folder hint.

use serde::Serialize;

use crate::layouts::SnapLayout;
use crate::version::{self, VersionInfo};

/// The most rectangles a screen figure may carry.
const MAX_RECTS: usize = 64;

const NO_LAYOUTS: &str = "No layouts yet. SnapIt writes its defaults the first time it starts.";
const DESCRIPTION: &str = "The engine snaps a dragged window into the zones these lines make.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Success,
    Neutral,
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
pub struct SwitchItem {
    pub id: &'static str,
    pub label: &'static str,
    pub value: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Figure {
    pub width: f32,
    pub height: f32,
    pub rects: Vec<Rect>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GalleryItem {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub figure: Figure,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Status {
        label: &'static str,
        tone: Tone,
    },
    Gallery {
        items: Vec<GalleryItem>,
    },
    Diagram {
        width: f32,
        height: f32,
        rects: Vec<Rect>,
    },
    Markdown {
        text: String,
    },
    Switches {
        items: Vec<SwitchItem>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    Toast { message: String, kind: ToastKind },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Screen {
    pub blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub header_actions: Vec<ActionItem>,
}

/// The toggle button drawn beside the page title.
pub fn header_actions(running: bool) -> Vec<ActionItem> {
    vec![ActionItem {
        id: "toggle",
        label: if running {
            "Stop SnapIt"
        } else {
            "Start SnapIt"
        },
        kind: Some("primary"),
        disabled: false,
    }]
}

/// Builds the page from the layouts read from disk, the selected index, the
/// engine state, the switch and the engine's cached version facts.
pub fn build(
    layouts: &[SnapLayout],
    selected: usize,
    running: bool,
    auto_start: bool,
    engine: Option<&VersionInfo>,
) -> Screen {
    let mut blocks = vec![Block::Status {
        label: if running { "Running" } else { "Stopped" },
        tone: if running {
            Tone::Success
        } else {
            Tone::Neutral
        },
    }];
    if layouts.is_empty() {
        blocks.push(Block::Markdown {
            text: NO_LAYOUTS.to_string(),
        });
    } else {
        let selected = selected.min(layouts.len() - 1);
        let items = layouts
            .iter()
            .enumerate()
            .map(|(index, layout)| GalleryItem {
                id: format!("layout-{index}"),
                label: layout.name.clone(),
                selected: index == selected,
                figure: figure(layout),
            })
            .collect();
        blocks.push(Block::Gallery { items });
        let figure = figure(&layouts[selected]);
        blocks.push(Block::Diagram {
            width: figure.width,
            height: figure.height,
            rects: figure.rects,
        });
    }
    blocks.push(Block::Markdown {
        text: DESCRIPTION.to_string(),
    });
    blocks.push(Block::Markdown {
        text: version::line(engine),
    });
    blocks.push(Block::Switches {
        items: vec![SwitchItem {
            id: "auto-start",
            label: "Start SnapIt automatically",
            value: auto_start,
        }],
    });
    Screen {
        blocks,
        header_actions: header_actions(running),
    }
}

/// The figure the host schema accepts: a positive finite frame and at most 64
/// finite, non-negative rectangles. A hand-edited layout that breaks those
/// bounds is normalized here instead of rejecting the whole page.
fn figure(layout: &SnapLayout) -> Figure {
    let rects = layout
        .lines
        .iter()
        .filter(|line| {
            line.x.is_finite()
                && line.y.is_finite()
                && line.width.is_finite()
                && line.height.is_finite()
                && line.x >= 0.0
                && line.y >= 0.0
                && line.width >= 0.0
                && line.height >= 0.0
        })
        .take(MAX_RECTS)
        .map(|line| Rect {
            x: line.x,
            y: line.y,
            width: line.width,
            height: line.height,
        })
        .collect();
    Figure {
        width: positive_or_one(layout.width),
        height: positive_or_one(layout.height),
        rects,
    }
}

fn positive_or_one(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::SnapLine;
    use serde_json::json;

    fn layout(name: &str, width: f32, height: f32, lines: &[(f32, f32, f32, f32)]) -> SnapLayout {
        SnapLayout {
            name: name.to_string(),
            width,
            height,
            lines: lines
                .iter()
                .map(|&(x, y, width, height)| SnapLine {
                    x,
                    y,
                    width,
                    height,
                })
                .collect(),
        }
    }

    fn value(screen: &Screen) -> serde_json::Value {
        serde_json::to_value(screen).expect("a serializable screen")
    }

    #[test]
    fn an_empty_layout_folder_shows_the_hint_and_the_controls() {
        let screen = build(&[], 0, false, false, None);
        let value = value(&screen);
        assert_eq!(
            value["header_actions"],
            json!([{"id": "toggle", "label": "Start SnapIt", "kind": "primary"}])
        );
        assert_eq!(
            value["blocks"],
            json!([
                {"type": "status", "label": "Stopped", "tone": "neutral"},
                {
                    "type": "markdown",
                    "text": "No layouts yet. SnapIt writes its defaults the first time it starts."
                },
                {
                    "type": "markdown",
                    "text": "The engine snaps a dragged window into the zones these lines make."
                },
                {
                    "type": "markdown",
                    "text": "SnapIt · the engine is not installed · GPL-3.0"
                },
                {
                    "type": "switches",
                    "items": [
                        {
                            "id": "auto-start",
                            "label": "Start SnapIt automatically",
                            "value": false
                        }
                    ]
                }
            ])
        );
    }

    #[test]
    fn the_gallery_and_diagram_carry_layout_geometry_and_selection() {
        let layouts = vec![
            layout("Two", 100.0, 50.0, &[(50.0, 0.0, 0.0, 50.0)]),
            layout(
                "Three",
                200.0,
                100.0,
                &[(100.0, 0.0, 0.0, 100.0), (0.0, 50.0, 200.0, 0.0)],
            ),
        ];
        let engine = VersionInfo {
            version: "1.2.3".to_string(),
            commit: "abc1234".to_string(),
            channel: "stable".to_string(),
        };
        let screen = build(&layouts, 1, true, true, Some(&engine));
        let value = value(&screen);
        assert_eq!(
            value["header_actions"],
            json!([{"id": "toggle", "label": "Stop SnapIt", "kind": "primary"}])
        );
        assert_eq!(
            value["blocks"][0],
            json!({"type": "status", "label": "Running", "tone": "success"})
        );
        assert_eq!(
            value["blocks"][1],
            json!({
                "type": "gallery",
                "items": [
                    {
                        "id": "layout-0",
                        "label": "Two",
                        "selected": false,
                        "figure": {
                            "width": 100.0,
                            "height": 50.0,
                            "rects": [{"x": 50.0, "y": 0.0, "width": 0.0, "height": 50.0}]
                        }
                    },
                    {
                        "id": "layout-1",
                        "label": "Three",
                        "selected": true,
                        "figure": {
                            "width": 200.0,
                            "height": 100.0,
                            "rects": [
                                {"x": 100.0, "y": 0.0, "width": 0.0, "height": 100.0},
                                {"x": 0.0, "y": 50.0, "width": 200.0, "height": 0.0}
                            ]
                        }
                    }
                ]
            })
        );
        assert_eq!(
            value["blocks"][2],
            json!({
                "type": "diagram",
                "width": 200.0,
                "height": 100.0,
                "rects": [
                    {"x": 100.0, "y": 0.0, "width": 0.0, "height": 100.0},
                    {"x": 0.0, "y": 50.0, "width": 200.0, "height": 0.0}
                ]
            })
        );
        assert_eq!(
            value["blocks"][3],
            json!({
                "type": "markdown",
                "text": "The engine snaps a dragged window into the zones these lines make."
            })
        );
        assert_eq!(
            value["blocks"][4],
            json!({
                "type": "markdown",
                "text": "SnapIt 1.2.3 (abc1234) · stable · GPL-3.0"
            })
        );
        assert_eq!(
            value["blocks"][5],
            json!({
                "type": "switches",
                "items": [
                    {
                        "id": "auto-start",
                        "label": "Start SnapIt automatically",
                        "value": true
                    }
                ]
            })
        );
    }

    #[test]
    fn a_selection_past_the_end_clamps_to_the_last_layout() {
        let layouts = vec![
            layout("One", 10.0, 10.0, &[]),
            layout("Two", 20.0, 10.0, &[(10.0, 0.0, 0.0, 10.0)]),
        ];
        let screen = build(&layouts, 99, false, false, None);
        let value = value(&screen);
        assert_eq!(value["blocks"][1]["items"][0]["selected"], false);
        assert_eq!(value["blocks"][1]["items"][1]["selected"], true);
        assert_eq!(value["blocks"][2]["width"], 20.0);
    }

    #[test]
    fn an_empty_header_action_list_is_omitted() {
        let screen = Screen {
            blocks: vec![Block::Markdown {
                text: "Nothing".to_string(),
            }],
            header_actions: Vec::new(),
        };
        assert_eq!(
            value(&screen),
            json!({"blocks": [{"type": "markdown", "text": "Nothing"}]})
        );
    }

    #[test]
    fn a_malformed_layout_is_normalized_into_valid_host_geometry() {
        let mut lines = vec![
            (-1.0, 0.0, 1.0, 1.0),
            (1.0, 0.0, f32::INFINITY, 1.0),
            (2.0, 3.0, 0.0, 4.0),
        ];
        lines.extend((0..70).map(|index| (index as f32, 0.0, 0.0, 10.0)));
        let bad = layout("Bad", f32::NAN, -5.0, &lines);
        let screen = build(&[bad], 0, false, false, None);
        let value = value(&screen);
        let figure = &value["blocks"][1]["items"][0]["figure"];
        assert_eq!(figure["width"], 1.0);
        assert_eq!(figure["height"], 1.0);
        let rects = figure["rects"].as_array().expect("rects");
        assert_eq!(rects.len(), MAX_RECTS);
        assert_eq!(
            rects[0],
            json!({"x": 2.0, "y": 3.0, "width": 0.0, "height": 4.0})
        );
        assert_eq!(value["blocks"][2]["width"], 1.0);
        assert_eq!(value["blocks"][2]["height"], 1.0);
    }
}
