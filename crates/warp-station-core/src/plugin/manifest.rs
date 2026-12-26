//! The plugin package manifest: `plugin.json` parsing and validation.
//!
//! The manifest carries only the package's identity, metadata, platform
//! executables, package requirements and window capability. A plugin describes
//! its UI at runtime through the plugin protocol; it is never declared here.
//!
//! A plugin either ships an executable for the current platform or is
//! app-backed: it declares at least one canonical package requirement and
//! relies on Station's built-in adapter for its runtime code. Requirements use
//! the shared `PackageId` grammar (`app:<slug>` or `plugin:<slug>`); the
//! reserved `pomodoro` id is still a valid `plugin:pomodoro` requirement.
//!
//! The general [`PluginManifest::parse`] and [`PluginManifest::from_package`]
//! entry points accept the first-party `pomodoro` package id: that package is
//! an app-backed manifest loaded like any other. Local third-party installation
//! (Station's Add plugin flow) must call
//! [`PluginManifest::validate_local_install`], which rejects the reserved id.

use crate::plugin::PluginError;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use warpui_kit_platform::packages::{PackageId, PackageKind};

/// File name of the manifest at a plugin package's root.
pub const PLUGIN_MANIFEST_FILE: &str = "plugin.json";
/// The manifest schema version this build understands.
pub const PLUGIN_MANIFEST_SCHEMA_VERSION: u32 = 1;
/// The first-party id reserved for Station's built-in Pomodoro package; local
/// plugin installation must not use it.
pub const RESERVED_PLUGIN_ID: &str = "pomodoro";
/// Longest plugin id accepted, in ASCII bytes.
pub const MAX_PLUGIN_ID_LEN: usize = 40;

/// One validated `plugin.json` manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// Relative executable paths keyed by the platform keys `linux` and
    /// `windows`. When `executable` is declared, the current platform's key is
    /// always present after parsing; the map is empty for an app-backed
    /// plugin that omits `executable` and declares `requires`.
    pub executable: BTreeMap<String, String>,
    /// Canonical package ids this plugin requires, in manifest order. Empty
    /// for a self-contained plugin; non-empty whenever `executable` is absent.
    pub requires: Vec<PackageId>,
    pub window: bool,
}

/// The unchecked manifest shape. Every required field is optional here so a
/// missing field gets a clear plugin error instead of a raw serde message;
/// unknown fields are ignored for forward compatibility.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
struct RawManifest {
    #[serde(default)]
    schema_version: Option<u32>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    executable: Option<BTreeMap<String, String>>,
    #[serde(default)]
    requires: Option<Vec<String>>,
    #[serde(default)]
    window: bool,
}

impl PluginManifest {
    /// Parse and validate a manifest from JSON. This checks structure, ids,
    /// requirements, path shape and, when declared, the current platform's
    /// executable entry; use [`Self::from_package`] to also require a declared
    /// executable file to exist on disk. This is the general entry point used
    /// by the first-party `pomodoro` package; local installation must also
    /// call [`Self::validate_local_install`].
    pub fn parse(json: &str) -> Result<Self, PluginError> {
        let raw: RawManifest = serde_json::from_str(json)
            .map_err(|err| PluginError::new(format!("invalid plugin.json: {err}")))?;

        let schema_version = raw
            .schema_version
            .ok_or_else(|| PluginError::new("plugin.json is missing schema_version"))?;
        if schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginError::new(format!(
                "plugin.json schema_version {schema_version} is not supported (expected {PLUGIN_MANIFEST_SCHEMA_VERSION})"
            )));
        }

        let id = raw.id.unwrap_or_default();
        validate_plugin_id(&id)?;

        let name = required_text(raw.name, "name")?;
        let version = required_text(raw.version, "version")?;
        let description = raw.description.unwrap_or_default().trim().to_string();

        let requires = validate_requirements(raw.requires, &id)?;
        let executable = match raw.executable {
            Some(executable) => {
                let platform = platform_key()?;
                if !executable.contains_key(platform) {
                    return Err(PluginError::new(format!(
                        "plugin.json has no executable for {platform}"
                    )));
                }
                for (platform, path) in &executable {
                    validate_executable_path(platform, path)?;
                }
                executable
            }
            None => {
                if requires.is_empty() {
                    return Err(PluginError::new(
                        "plugin.json must declare an executable or a non-empty requires list",
                    ));
                }
                BTreeMap::new()
            }
        };

        Ok(Self {
            schema_version,
            id,
            name,
            description,
            version,
            executable,
            requires,
            window: raw.window,
        })
    }

    /// Read `plugin.json` from `package_dir`, validate it and, when the
    /// manifest declares an executable, require the current platform's
    /// executable to exist inside the package. App-backed manifests omit
    /// `executable` and load without one. Like [`Self::parse`], this accepts
    /// the first-party `pomodoro` package; local installation must also call
    /// [`Self::validate_local_install`].
    pub fn from_package(package_dir: &Path) -> Result<Self, PluginError> {
        let manifest_path = package_dir.join(PLUGIN_MANIFEST_FILE);
        let json = std::fs::read_to_string(&manifest_path).map_err(|err| {
            PluginError::new(format!("cannot read {}: {err}", manifest_path.display()))
        })?;
        let manifest = Self::parse(&json)?;
        if !manifest.executable.is_empty() {
            manifest.executable_path(package_dir)?;
        }
        Ok(manifest)
    }

    /// Check that this manifest may be installed as a local third-party
    /// plugin. Station's Add plugin flow reserves the first-party `pomodoro`
    /// id and must call this before installing; the first-party Pomodoro
    /// package itself uses the general [`Self::parse`] and
    /// [`Self::from_package`] entry points instead.
    pub fn validate_local_install(&self) -> Result<(), PluginError> {
        if self.id == RESERVED_PLUGIN_ID {
            return Err(PluginError::new(format!(
                "plugin id '{RESERVED_PLUGIN_ID}' is reserved for a built-in plugin"
            )));
        }
        Ok(())
    }

    /// Resolve the current platform's executable inside `package_dir`. The
    /// path must stay inside the package even after symlinks are resolved, be
    /// a regular file, and (on Unix) carry an execute bit. An app-backed
    /// manifest has no executable and returns an error.
    pub fn executable_path(&self, package_dir: &Path) -> Result<PathBuf, PluginError> {
        let platform = platform_key()?;
        let relative = self.executable.get(platform).ok_or_else(|| {
            PluginError::new(format!("plugin manifest has no executable for {platform}"))
        })?;

        let root = package_dir.canonicalize().map_err(|err| {
            PluginError::new(format!(
                "cannot resolve plugin package {}: {err}",
                package_dir.display()
            ))
        })?;
        let resolved = package_dir.join(relative).canonicalize().map_err(|err| {
            PluginError::new(format!("plugin executable {relative:?} is missing: {err}"))
        })?;
        if !resolved.starts_with(&root) {
            return Err(PluginError::new(format!(
                "plugin executable {relative:?} resolves outside the package"
            )));
        }

        let metadata = std::fs::metadata(&resolved).map_err(|err| {
            PluginError::new(format!(
                "plugin executable {relative:?} cannot be read: {err}"
            ))
        })?;
        if !metadata.is_file() {
            return Err(PluginError::new(format!(
                "plugin executable {relative:?} is not a file"
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(PluginError::new(format!(
                    "plugin executable {relative:?} is not executable"
                )));
            }
        }

        Ok(resolved)
    }
}

fn platform_key() -> Result<&'static str, PluginError> {
    if cfg!(target_os = "windows") {
        Ok("windows")
    } else if cfg!(target_os = "linux") {
        Ok("linux")
    } else {
        Err(PluginError::new(
            "plugins are supported on Linux and Windows only",
        ))
    }
}

fn required_text(value: Option<String>, field: &str) -> Result<String, PluginError> {
    let value = value.unwrap_or_default();
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(PluginError::new(format!("plugin {field} is required")));
    }
    Ok(trimmed.to_string())
}

fn validate_requirements(
    raw: Option<Vec<String>>,
    plugin_id: &str,
) -> Result<Vec<PackageId>, PluginError> {
    let mut requires = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in raw.unwrap_or_default() {
        let package_id = PackageId::parse(&entry)
            .map_err(|err| PluginError::new(format!("plugin.json requires {err}")))?;
        if package_id.kind() == PackageKind::Plugin && package_id.name() == plugin_id {
            return Err(PluginError::new(format!(
                "plugin.json requires `{package_id}` which is the plugin itself"
            )));
        }
        if !seen.insert(package_id.clone()) {
            return Err(PluginError::new(format!(
                "plugin.json requires `{package_id}` more than once"
            )));
        }
        requires.push(package_id);
    }
    Ok(requires)
}

fn validate_plugin_id(id: &str) -> Result<(), PluginError> {
    if id.is_empty() {
        return Err(PluginError::new("plugin id is required"));
    }
    if id.len() > MAX_PLUGIN_ID_LEN
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || id.starts_with('-')
        || id.ends_with('-')
        || id.contains("--")
    {
        return Err(PluginError::new(format!(
            "plugin id must be a lowercase slug (a-z, 0-9, single hyphens), at most {MAX_PLUGIN_ID_LEN} characters"
        )));
    }
    Ok(())
}

fn validate_executable_path(platform: &str, path: &str) -> Result<(), PluginError> {
    if path.trim().is_empty() {
        return Err(PluginError::new(format!(
            "plugin executable for {platform} must not be empty"
        )));
    }
    if !is_safe_relative_path(path) {
        return Err(PluginError::new(format!(
            "plugin executable for {platform} must stay inside the package: {path:?}"
        )));
    }
    Ok(())
}

/// A manifest executable path must be relative and must not climb out of the
/// package on either target platform. Both separators are inspected so a
/// Windows traversal cannot hide on Unix (or vice versa).
fn is_safe_relative_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if path.split(['/', '\\']).any(|segment| segment == "..") {
        return false;
    }
    Path::new(path)
        .components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}
