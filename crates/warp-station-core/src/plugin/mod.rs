//! Plugin package, process session and declarative UI contracts for Warp
//! Station.
//!
//! This module is the gpui-free half of plugin support: it parses and validates
//! a package's `plugin.json` manifest, runs a plugin's process session over
//! NDJSON stdio, and describes the view a plugin sends at runtime. Installation
//! and UI rendering live in later layers.

mod manifest;
mod packages;
mod process;
mod ui;

pub use manifest::{
    MAX_PLUGIN_ID_LEN, PLUGIN_MANIFEST_FILE, PLUGIN_MANIFEST_SCHEMA_VERSION, PluginManifest,
    RESERVED_PLUGIN_ID,
};
pub use packages::{PackageSnapshot, PluginActivation, PluginPackage, PluginRoots, RegistryState};
pub use process::{PLUGIN_REQUEST_TIMEOUT, PLUGIN_STOP_GRACE, PluginLaunch, PluginSession};
pub use ui::{PluginAction, PluginActionKind, PluginBlock, PluginListItem, PluginTone, PluginView};
/// Canonical `kind:id` package id, re-exported for `PluginManifest::requires`.
pub use warpui_kit_platform::packages::PackageId;

use std::fmt;

/// A plugin contract error with a user-readable message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginError {
    message: String,
}

impl PluginError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The human-readable description shown in plugin error states.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PluginError {}
