//! The declarative UI view a plugin describes at runtime.
//!
//! A plugin sends data only. Station owns the widgets, palette and
//! accessibility, so the vocabulary is a closed enum of V1 blocks; unknown
//! block kinds or invalid fields reject the whole view.

use crate::plugin::PluginError;
use serde::Deserialize;

/// A supported tone for status labels and list-item badges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTone {
    #[default]
    Neutral,
    Accent,
    Warning,
    Danger,
    Success,
}

/// How an action button is emphasized by the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginActionKind {
    Primary,
    #[default]
    Secondary,
}

/// One row of a plugin's `list` block.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginListItem {
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub tone: PluginTone,
    #[serde(default)]
    pub action: Option<String>,
}

/// One button of a plugin's `actions` block.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: PluginActionKind,
    #[serde(default)]
    pub disabled: bool,
}

/// One allowed view block.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginBlock {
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
}

/// A plugin's current page: an ordered list of allowed blocks.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginView {
    pub blocks: Vec<PluginBlock>,
}

impl PluginView {
    /// Parse and validate a view JSON document. Any unknown block type,
    /// missing required field, invalid enum value or empty action id rejects
    /// the entire view; the caller shows an error instead of partial UI.
    pub fn parse(json: &str) -> Result<Self, PluginError> {
        let view: Self = serde_json::from_str(json)
            .map_err(|err| PluginError::new(format!("invalid plugin view: {err}")))?;
        view.validate()?;
        Ok(view)
    }

    fn validate(&self) -> Result<(), PluginError> {
        for block in &self.blocks {
            match block {
                PluginBlock::List { items } => {
                    for item in items {
                        if let Some(action) = &item.action
                            && action.trim().is_empty()
                        {
                            return Err(PluginError::new(
                                "invalid plugin view: list item action must not be empty",
                            ));
                        }
                    }
                }
                PluginBlock::Actions { items } => {
                    for action in items {
                        if action.id.trim().is_empty() {
                            return Err(PluginError::new(
                                "invalid plugin view: action id must not be empty",
                            ));
                        }
                    }
                }
                PluginBlock::Markdown { .. } | PluginBlock::Status { .. } => {}
            }
        }
        Ok(())
    }
}
