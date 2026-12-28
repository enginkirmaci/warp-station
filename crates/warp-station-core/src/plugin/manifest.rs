//! The plugin package manifest: `plugin.json` parsing and validation.
//!
//! The manifest carries only the package's identity, metadata, platform
//! executables, native libraries, package requirements and window capability.
//! A plugin describes its UI at runtime through the plugin protocol; it is never
//! declared here.
//!
//! A plugin's runtime source is exactly one of three forms: a process plugin
//! that ships an `executable` for the current platform, a native plugin that
//! ships a `library` for the current platform plus `abi_version: 1`, or an
//! app-backed plugin with no executable or library but at least one canonical
//! package requirement that relies on Station's built-in adapter for its
//! runtime code. Requirements use the shared `PackageId` grammar
//! (`app:<slug>` or `plugin:<slug>`); the reserved `pomodoro` id is still a
//! valid `plugin:pomodoro` requirement.
//!
//! The general [`PluginManifest::parse`] and [`PluginManifest::from_package`]
//! entry points accept the first-party `pomodoro` package id: that package is
//! loaded like any other. Local third-party installation (Station's Add plugin
//! flow) must call [`PluginManifest::validate_local_install`], which rejects the
//! reserved id and native library manifests.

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
/// Every first-party plugin id. Installer packages own these ids; Station's
/// local Add plugin flow refuses them.
pub const FIRST_PARTY_PLUGIN_IDS: &[&str] = &[
    "pomodoro",
    "formatters",
    "clipboard-password",
    "nuget-local",
    "snapit",
    "keep-awake",
];
/// Where an active plugin's page lives: the rail (default) or the Tools
/// section's plugin list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PluginSurface {
    /// The standard rail entry between Summary and Tools.
    #[default]
    Rail,
    /// Listed and drawn inside the Tools section; no rail entry.
    Tools,
}

/// Whether `id` belongs to the first-party plugin set reserved for Installer
/// packages.
pub fn is_reserved_plugin_id(id: &str) -> bool {
    FIRST_PARTY_PLUGIN_IDS.contains(&id)
}
/// Longest plugin id accepted, in ASCII bytes.
pub const MAX_PLUGIN_ID_LEN: usize = 40;
/// The native plugin ABI version this host understands. Native manifests must
/// declare this value and the loaded library's `warp_plugin_abi_version` export
/// must return it.
pub const NATIVE_PLUGIN_ABI_VERSION: u32 = 1;

/// Which runtime source a manifest declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginRuntimeKind {
    /// A process plugin launched from the platform `executable`.
    Executable,
    /// A native plugin loaded into the host from the platform `library`.
    NativeLibrary,
    /// A manifest with neither runtime that relies on a built-in host adapter.
    AppBacked,
}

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
    /// plugin or a native library plugin.
    pub executable: BTreeMap<String, String>,
    /// Relative native library paths keyed by the platform keys `linux` and
    /// `windows`. When `library` is declared, the current platform's key is
    /// always present after parsing; the map is empty for executable and
    /// app-backed plugins.
    pub library: BTreeMap<String, String>,
    /// The native ABI version declared beside `library`; always `Some(1)` for a
    /// native manifest and `None` otherwise.
    pub abi_version: Option<u32>,
    /// Canonical package ids this plugin requires, in manifest order. Empty
    /// for a self-contained plugin; non-empty whenever both `executable` and
    /// `library` are absent.
    pub requires: Vec<PackageId>,
    /// Where an active plugin's page appears. `Tools` plugins are listed in
    /// the Tools section and take no rail entry.
    pub surface: PluginSurface,
    /// The platforms this plugin supports, in manifest order. Absent means
    /// both Linux and Windows. A manifest whose list does not name the current
    /// platform parses, but its runtime is unavailable here.
    pub platforms: Vec<String>,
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
    #[serde(default, deserialize_with = "deserialize_library")]
    library: Option<BTreeMap<String, String>>,
    #[serde(default)]
    abi_version: Option<u32>,
    #[serde(default)]
    requires: Option<Vec<String>>,
    #[serde(default)]
    surface: Option<String>,
    #[serde(default)]
    platforms: Option<Vec<String>>,
    #[serde(default)]
    window: bool,
}

impl PluginManifest {
    /// Parse and validate a manifest from JSON. This checks structure, ids,
    /// requirements, runtime-source exclusivity, path shape and, when
    /// declared, the current platform's executable or library entry; use
    /// [`Self::from_package`] to also require a declared runtime file to exist
    /// on disk. This is the general entry point used by first-party packages;
    /// local installation must also call
    /// [`Self::validate_local_install`].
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
        let surface = parse_surface(raw.surface)?;
        let platforms = parse_platforms(raw.platforms)?;
        let available_here = platform_key()
            .map(|platform| platforms.iter().any(|entry| entry == platform))
            .unwrap_or(false);
        if raw.executable.is_some() && raw.library.is_some() {
            return Err(PluginError::new(
                "plugin.json cannot declare both executable and library",
            ));
        }

        let (executable, library, abi_version) = match (raw.executable, raw.library) {
            (Some(executable), None) => {
                if raw.abi_version.is_some() {
                    return Err(PluginError::new(
                        "plugin.json abi_version is only allowed with a library",
                    ));
                }
                if available_here {
                    let platform = platform_key()?;
                    if !executable.contains_key(platform) {
                        return Err(PluginError::new(format!(
                            "plugin.json has no executable for {platform}"
                        )));
                    }
                }
                for (platform, path) in &executable {
                    validate_executable_path(platform, path)?;
                }
                (executable, BTreeMap::new(), None)
            }
            (None, Some(library)) => {
                let abi_version = match raw.abi_version {
                    Some(version) if version == NATIVE_PLUGIN_ABI_VERSION => version,
                    Some(version) => {
                        return Err(PluginError::new(format!(
                            "plugin.json abi_version {version} is not supported (expected {NATIVE_PLUGIN_ABI_VERSION})"
                        )));
                    }
                    None => {
                        return Err(PluginError::new(
                            "plugin.json library requires abi_version 1",
                        ));
                    }
                };
                if raw.window {
                    return Err(PluginError::new(
                        "plugin.json window: true is not allowed for a library plugin",
                    ));
                }
                if available_here {
                    let platform = platform_key()?;
                    if !library.contains_key(platform) {
                        return Err(PluginError::new(format!(
                            "plugin.json has no library for {platform}"
                        )));
                    }
                }
                for (platform, path) in &library {
                    validate_library_path(platform, path)?;
                }
                (BTreeMap::new(), library, Some(abi_version))
            }
            (None, None) => {
                if raw.abi_version.is_some() {
                    return Err(PluginError::new(
                        "plugin.json abi_version is only allowed with a library",
                    ));
                }
                if requires.is_empty() {
                    return Err(PluginError::new(
                        "plugin.json must declare an executable, a library, or a non-empty requires list",
                    ));
                }
                (BTreeMap::new(), BTreeMap::new(), None)
            }
            (Some(_), Some(_)) => unreachable!("both runtime sources were rejected above"),
        };

        Ok(Self {
            schema_version,
            id,
            name,
            description,
            version,
            executable,
            library,
            abi_version,
            requires,
            surface,
            platforms,
            window: raw.window,
        })
    }

    /// Read `plugin.json` from `package_dir`, validate it and, when the
    /// manifest declares an executable or library, require the current
    /// platform's file to exist inside the package. App-backed manifests omit
    /// both and load without one. Like [`Self::parse`], this accepts the
    /// first-party `pomodoro` package; local installation must also call
    /// [`Self::validate_local_install`].
    pub fn from_package(package_dir: &Path) -> Result<Self, PluginError> {
        let manifest = Self::read_manifest(package_dir)?;
        if !manifest.is_available_here() {
            // A package built for another platform declares no runtime file
            // for this one; resolve it later as an explicit unavailable view.
            return Ok(manifest);
        }
        match manifest.runtime_kind() {
            PluginRuntimeKind::Executable => {
                manifest.executable_path(package_dir)?;
            }
            PluginRuntimeKind::NativeLibrary => {
                manifest.library_path(package_dir)?;
            }
            PluginRuntimeKind::AppBacked => {}
        }
        Ok(manifest)
    }

    /// Read and parse `plugin.json` without checking that the declared runtime
    /// file exists. Package views use this after a file check failure to keep
    /// the manifest's metadata and runtime kind visible beside the error.
    pub(crate) fn read_manifest(package_dir: &Path) -> Result<Self, PluginError> {
        let manifest_path = package_dir.join(PLUGIN_MANIFEST_FILE);
        let json = std::fs::read_to_string(&manifest_path).map_err(|err| {
            PluginError::new(format!("cannot read {}: {err}", manifest_path.display()))
        })?;
        Self::parse(&json)
    }

    /// Check that this manifest may be installed as a local third-party
    /// plugin. Station's Add plugin flow reserves the first-party `pomodoro`
    /// id and only accepts process plugins or app-backed manifests; native
    /// library plugins come from trusted suite packages through the Installer.
    /// The first-party Pomodoro package itself uses the general
    /// [`Self::parse`] and [`Self::from_package`] entry points instead.
    pub fn validate_local_install(&self) -> Result<(), PluginError> {
        if self.runtime_kind() == PluginRuntimeKind::NativeLibrary {
            return Err(PluginError::new(
                "native library plugins can only be installed from suite packages",
            ));
        }
        if is_reserved_plugin_id(&self.id) {
            return Err(PluginError::new(format!(
                "plugin id '{}' is reserved for a built-in plugin",
                self.id
            )));
        }
        Ok(())
    }

    /// Whether `platform` (`linux` or `windows`) is listed in the manifest's
    /// `platforms`.
    pub fn supports_platform(&self, platform: &str) -> bool {
        self.platforms.iter().any(|entry| entry == platform)
    }

    /// Whether this manifest declares support for the running platform.
    pub fn is_available_here(&self) -> bool {
        platform_key()
            .map(|platform| self.supports_platform(platform))
            .unwrap_or(false)
    }

    /// The clear error for a manifest whose `platforms` does not name this
    /// platform.
    pub fn unavailable_error(&self) -> PluginError {
        let platform = platform_key().unwrap_or("this platform");
        PluginError::new(format!(
            "plugin '{}' is not available on {platform}",
            self.id
        ))
    }

    /// Which runtime source this manifest declares.
    pub fn runtime_kind(&self) -> PluginRuntimeKind {
        if !self.library.is_empty() {
            PluginRuntimeKind::NativeLibrary
        } else if !self.executable.is_empty() {
            PluginRuntimeKind::Executable
        } else {
            PluginRuntimeKind::AppBacked
        }
    }

    /// Resolve the current platform's executable inside `package_dir`. The
    /// path must stay inside the package even after symlinks are resolved, be
    /// a regular file, and (on Unix) carry an execute bit. An app-backed
    /// manifest has no executable and returns an error.
    pub fn executable_path(&self, package_dir: &Path) -> Result<PathBuf, PluginError> {
        if !self.is_available_here() {
            return Err(self.unavailable_error());
        }
        let platform = platform_key()?;
        let relative = self.executable.get(platform).ok_or_else(|| {
            PluginError::new(format!("plugin manifest has no executable for {platform}"))
        })?;
        let (resolved, metadata) = resolve_package_file(package_dir, relative, "executable")?;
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

    /// Resolve the current platform's native library inside `package_dir`. The
    /// path must stay inside the package even after symlinks are resolved and
    /// name a regular file; no execute bit is required. Executable and
    /// app-backed manifests have no library and return an error.
    pub fn library_path(&self, package_dir: &Path) -> Result<PathBuf, PluginError> {
        if !self.is_available_here() {
            return Err(self.unavailable_error());
        }
        let platform = platform_key()?;
        let relative = self.library.get(platform).ok_or_else(|| {
            PluginError::new(format!("plugin manifest has no library for {platform}"))
        })?;
        let (resolved, _metadata) = resolve_package_file(package_dir, relative, "library")?;
        Ok(resolved)
    }
}

fn resolve_package_file(
    package_dir: &Path,
    relative: &str,
    kind: &str,
) -> Result<(PathBuf, std::fs::Metadata), PluginError> {
    let root = package_dir.canonicalize().map_err(|err| {
        PluginError::new(format!(
            "cannot resolve plugin package {}: {err}",
            package_dir.display()
        ))
    })?;
    let resolved = package_dir
        .join(relative)
        .canonicalize()
        .map_err(|err| PluginError::new(format!("plugin {kind} {relative:?} is missing: {err}")))?;
    if !resolved.starts_with(&root) {
        return Err(PluginError::new(format!(
            "plugin {kind} {relative:?} resolves outside the package"
        )));
    }
    let metadata = std::fs::metadata(&resolved).map_err(|err| {
        PluginError::new(format!("plugin {kind} {relative:?} cannot be read: {err}"))
    })?;
    if !metadata.is_file() {
        return Err(PluginError::new(format!(
            "plugin {kind} {relative:?} is not a file"
        )));
    }
    Ok((resolved, metadata))
}

/// `library` is either absent or a platform map; an explicit `null` is not an
/// object and must fail rather than read as absent.
fn deserialize_library<'de, D>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<BTreeMap<String, String>>::deserialize(deserializer)? {
        Some(map) => Ok(Some(map)),
        None => Err(serde::de::Error::custom("library must be an object")),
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

fn parse_surface(raw: Option<String>) -> Result<PluginSurface, PluginError> {
    match raw.as_deref() {
        None | Some("rail") => Ok(PluginSurface::Rail),
        Some("tools") => Ok(PluginSurface::Tools),
        Some(other) => Err(PluginError::new(format!(
            "plugin.json surface must be \"rail\" or \"tools\", got {other:?}"
        ))),
    }
}

fn parse_platforms(raw: Option<Vec<String>>) -> Result<Vec<String>, PluginError> {
    let Some(entries) = raw else {
        return Ok(vec!["linux".to_string(), "windows".to_string()]);
    };
    if entries.is_empty() {
        return Err(PluginError::new(
            "plugin.json platforms must list at least one of linux, windows",
        ));
    }
    let mut platforms = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry != "linux" && entry != "windows" {
            return Err(PluginError::new(format!(
                "plugin.json platform {entry:?} is not supported (expected linux or windows)"
            )));
        }
        if platforms.contains(&entry) {
            return Err(PluginError::new(format!(
                "plugin.json platforms lists {entry:?} more than once"
            )));
        }
        platforms.push(entry);
    }
    Ok(platforms)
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

pub(crate) fn validate_plugin_id(id: &str) -> Result<(), PluginError> {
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

fn validate_library_path(platform: &str, path: &str) -> Result<(), PluginError> {
    if path.trim().is_empty() {
        return Err(PluginError::new(format!(
            "plugin library for {platform} must not be empty"
        )));
    }
    if !is_safe_relative_path(path) {
        return Err(PluginError::new(format!(
            "plugin library for {platform} must stay inside the package: {path:?}"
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
