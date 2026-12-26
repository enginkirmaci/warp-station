//! Package-registry-backed plugin state and activation rules.
//!
//! Station reads installed packages from the shared `~/.warp/packages.json`
//! registry (`warpui_kit_platform::packages`). This module turns the installed
//! `plugin:*` records into the package views Station's activation layer
//! consumes: it reads each plugin's `plugin.json`, checks that the record's
//! installed folder and executable agree with the manifest, resolves the
//! installed package and data folders, and reports required packages that are
//! not installed. A corrupt registry or a broken package fails closed: the
//! view carries a clear reason and nothing is launched or activated.
//!
//! Activation itself is Station's settings (`plugins.enabled`), never a package
//! record field; this module only computes whether a package is healthy and
//! what its requirements are.

use crate::paths::AppPaths;
use crate::plugin::manifest::PluginManifest;
use crate::plugin::{PluginError, PluginLaunch};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use warpui_kit_platform::packages::{
    PackageId, PackageKind, PackageRecord, PackageRegistry, PackagesFile,
};

/// The result of reading Station's package registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryState {
    /// The registry loaded; a missing file is the empty current registry.
    Ready,
    /// The file is corrupt, foreign-version or unreadable. Station shows this
    /// state in place of package activation and never guesses.
    Unreadable { message: String },
}

impl RegistryState {
    /// Whether the registry is readable.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    /// The unreadable reason, when the registry could not be read.
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Ready => None,
            Self::Unreadable { message } => Some(message),
        }
    }
}

/// Whether an installed plugin package is active in Station.
///
/// `Blocked` is not only about the user's switch: a package with a broken
/// manifest, path mismatch, missing required package or unavailable runtime
/// adapter is blocked even before it is enabled, so every surface can show the
/// reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginActivation {
    /// Enabled in settings and runnable by Station.
    Active,
    /// Installed and runnable, but not enabled in Station settings.
    Inactive,
    /// Installed but cannot be activated; `reason` explains what is missing.
    Blocked { reason: String },
}

impl PluginActivation {
    /// Whether the effective state is active.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }

    /// Why activation is blocked, if it is.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Blocked { reason } => Some(reason),
            Self::Active | Self::Inactive => None,
        }
    }
}

/// The Station-owned folders plugin packages are read from and write data to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginRoots {
    /// `~/.warp/station/plugins`: one installed folder per plugin id.
    pub install_root: PathBuf,
    /// `~/.warp/station/plugin-data`: one data folder per plugin id.
    pub data_root: PathBuf,
}

impl PluginRoots {
    /// The live Station folders under the current HOME.
    pub fn station() -> Self {
        Self {
            install_root: AppPaths::plugins_dir(),
            data_root: AppPaths::plugin_data_root(),
        }
    }

    /// The expected installed folder for `plugin_id`.
    pub fn package_dir(&self, plugin_id: &str) -> PathBuf {
        self.install_root.join(plugin_id)
    }

    /// The private data folder for `plugin_id`.
    pub fn data_dir(&self, plugin_id: &str) -> PathBuf {
        self.data_root.join(plugin_id)
    }
}

/// One read of the shared package registry.
///
/// The registry is the source of truth for which packages are installed.
/// Loading it is always graceful: a corrupt document is a typed
/// [`RegistryState::Unreadable`] state with an empty view, never a panic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageSnapshot {
    state: RegistryState,
    file: PackagesFile,
}

impl PackageSnapshot {
    /// Read `~/.warp/packages.json` through the shared registry API.
    pub fn load() -> Self {
        Self::from_registry(PackageRegistry::open())
    }

    /// Read an explicit registry path (tests and tools).
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self::from_registry(PackageRegistry::at(path))
    }

    fn from_registry(registry: PackageRegistry) -> Self {
        match registry.load() {
            Ok(file) => Self {
                state: RegistryState::Ready,
                file,
            },
            Err(err) => Self {
                state: RegistryState::Unreadable {
                    message: format!("{err:#}"),
                },
                file: PackagesFile::default(),
            },
        }
    }

    /// The typed registry state.
    pub fn state(&self) -> &RegistryState {
        &self.state
    }

    /// The unreadable reason, when the registry could not be read.
    pub fn error(&self) -> Option<&str> {
        self.state.error()
    }

    /// Whether the registry loaded.
    pub fn is_ready(&self) -> bool {
        self.state.is_ready()
    }

    /// The loaded registry document; the empty document when unreadable.
    pub fn file(&self) -> &PackagesFile {
        &self.file
    }

    /// The installed record for `id`, when the registry is readable.
    pub fn installed(&self, id: &PackageId) -> Option<&PackageRecord> {
        self.is_ready().then(|| self.file.installed(id)).flatten()
    }

    /// The required packages that are not installed, in canonical id order.
    ///
    /// An unreadable registry has no verified installed package, so every
    /// requirement reads as missing and activation fails closed.
    pub fn missing_requirements(&self, requires: &[PackageId]) -> Vec<PackageId> {
        let missing: BTreeSet<PackageId> = if self.is_ready() {
            requires
                .iter()
                .filter(|id| self.file.installed(id).is_none())
                .cloned()
                .collect()
        } else {
            requires.iter().cloned().collect()
        };
        missing.into_iter().collect()
    }

    /// Every installed plugin package, dependencies before dependents and
    /// canonical package id order for independent packages.
    pub fn installed_plugins(&self) -> Vec<PluginPackage> {
        self.installed_plugins_in(&PluginRoots::station())
    }

    /// Every installed plugin package under explicit roots (tests and tools).
    pub fn installed_plugins_in(&self, roots: &PluginRoots) -> Vec<PluginPackage> {
        if !self.is_ready() {
            return Vec::new();
        }
        let packages = self
            .file
            .installed_packages()
            .filter(|record| record.kind == PackageKind::Plugin)
            .map(|record| PluginPackage::from_record(record, roots))
            .collect();
        dependency_order(packages)
    }
}

/// One installed plugin package resolved from its registry record and manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginPackage {
    /// The canonical `plugin:<id>` package id.
    pub package_id: PackageId,
    /// The bare plugin id (the manifest id when healthy).
    pub plugin_id: String,
    /// Manifest display name (the record's name when the manifest is broken).
    pub name: String,
    /// Manifest description; empty when the manifest is unreadable.
    pub description: String,
    /// Manifest version (the record's version when the manifest is broken).
    pub version: String,
    /// Effective package requirements in canonical id order: the manifest's
    /// requirements plus any the record declares, so a stale record cannot
    /// open a missing-dependency gap.
    pub requires: Vec<PackageId>,
    /// The installed package folder; the plugin's working directory.
    pub package_dir: PathBuf,
    /// The plugin's private data folder.
    pub data_dir: PathBuf,
    /// The resolved current-platform executable, for a runnable plugin.
    pub executable: Option<PathBuf>,
    /// Whether the manifest omits `executable` and relies on a built-in
    /// Station adapter.
    pub app_backed: bool,
    /// The manifest's `window` capability.
    pub window: bool,
    /// Why this package cannot be activated, when its record or manifest is
    /// broken. The record's metadata stays in the view so Settings can show the
    /// error row.
    pub error: Option<String>,
}

impl PluginPackage {
    fn from_record(record: &PackageRecord, roots: &PluginRoots) -> Self {
        let plugin_id = record.id.name().to_string();
        let expected_dir = roots.package_dir(&plugin_id);
        let mut package = Self {
            package_id: record.id.clone(),
            plugin_id: plugin_id.clone(),
            name: record.name.clone(),
            description: String::new(),
            version: record.version.clone(),
            requires: sorted_requirements(record.requires.iter()),
            package_dir: expected_dir.clone(),
            data_dir: roots.data_dir(&plugin_id),
            executable: None,
            app_backed: false,
            window: false,
            error: None,
        };

        let Some(recorded_dir) = record.install_dir.as_ref() else {
            package.error = Some(format!(
                "plugin '{plugin_id}' package record has no install folder"
            ));
            return package;
        };
        if !same_path(recorded_dir, &expected_dir) {
            package.error = Some(format!(
                "plugin '{plugin_id}' install folder {} is not {}",
                recorded_dir.display(),
                expected_dir.display()
            ));
            return package;
        }
        package.package_dir = recorded_dir.clone();

        let manifest = match PluginManifest::from_package(recorded_dir) {
            Ok(manifest) => manifest,
            Err(err) => {
                package.error = Some(format!("plugin '{plugin_id}': {err}"));
                return package;
            }
        };
        package.name = manifest.name.clone();
        package.description = manifest.description.clone();
        package.version = manifest.version.clone();
        package.window = manifest.window;
        package.app_backed = manifest.executable.is_empty();
        package.requires =
            sorted_requirements(manifest.requires.iter().chain(record.requires.iter()));
        if manifest.id != plugin_id {
            package.error = Some(format!(
                "plugin.json id '{}' does not match package '{}'",
                manifest.id, record.id
            ));
            return package;
        }
        if manifest.executable.is_empty() {
            // App-backed: no executable path from the record is used.
            return package;
        }

        let manifest_executable = match manifest.executable_path(recorded_dir) {
            Ok(path) => path,
            Err(err) => {
                package.error = Some(format!("plugin '{plugin_id}': {err}"));
                return package;
            }
        };
        let Some(record_executable) = record.executable.as_ref() else {
            package.error = Some(format!(
                "plugin '{plugin_id}' package record has no executable"
            ));
            return package;
        };
        let resolved_record = if record_executable.is_absolute() {
            record_executable.clone()
        } else {
            recorded_dir.join(record_executable)
        };
        let resolved_record = match std::fs::canonicalize(&resolved_record) {
            Ok(path) => path,
            Err(err) => {
                package.error = Some(format!(
                    "plugin '{plugin_id}' package executable {} is missing: {err}",
                    resolved_record.display()
                ));
                return package;
            }
        };
        if resolved_record != manifest_executable {
            package.error = Some(format!(
                "plugin '{plugin_id}' package executable {} does not match plugin.json executable {}",
                record_executable.display(),
                manifest_executable.display()
            ));
            return package;
        }
        package.executable = Some(manifest_executable);
        package
    }

    /// Whether the record and manifest agree and the manifest loaded.
    pub fn is_healthy(&self) -> bool {
        self.error.is_none()
    }

    /// Why this package cannot run, before Station's adapter check: a broken
    /// package first, then the missing required packages in canonical order.
    pub fn activation_blocker(&self, snapshot: &PackageSnapshot) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        let missing = snapshot.missing_requirements(&self.requires);
        if missing.is_empty() {
            return None;
        }
        let list = missing
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("requires missing package(s): {list}"))
    }

    /// The launch description for a runnable executable plugin. App-backed
    /// plugins have no process launch here; their runtime is a Station adapter.
    pub fn launch(&self) -> Result<PluginLaunch, PluginError> {
        if let Some(error) = &self.error {
            return Err(PluginError::new(error.clone()));
        }
        if self.app_backed {
            return Err(PluginError::new(format!(
                "plugin '{}' is app-backed and has no executable",
                self.plugin_id
            )));
        }
        let executable = self.executable.clone().ok_or_else(|| {
            PluginError::new(format!("plugin '{}' has no executable", self.plugin_id))
        })?;
        Ok(PluginLaunch::new(
            self.plugin_id.clone(),
            executable,
            self.package_dir.clone(),
            self.data_dir.clone(),
        ))
    }
}

fn sorted_requirements<'a>(requirements: impl Iterator<Item = &'a PackageId>) -> Vec<PackageId> {
    requirements
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn same_path(recorded: &Path, expected: &Path) -> bool {
    if recorded == expected {
        return true;
    }
    match (
        std::fs::canonicalize(recorded),
        std::fs::canonicalize(expected),
    ) {
        (Ok(recorded), Ok(expected)) => recorded == expected,
        _ => false,
    }
}

/// Dependencies before dependents, breaking ties by canonical package id.
///
/// Installer rejects dependency cycles; if a hand-edited registry contains one,
/// the cyclic remainder is appended in canonical id order rather than looping
/// or hiding the packages.
fn dependency_order(mut packages: Vec<PluginPackage>) -> Vec<PluginPackage> {
    packages.sort_by(|a, b| a.package_id.cmp(&b.package_id));
    let present: BTreeSet<PackageId> = packages.iter().map(|p| p.package_id.clone()).collect();
    let mut remaining: BTreeMap<PackageId, PluginPackage> = packages
        .into_iter()
        .map(|package| (package.package_id.clone(), package))
        .collect();
    let mut emitted: BTreeSet<PackageId> = BTreeSet::new();
    let mut ordered = Vec::with_capacity(remaining.len());
    loop {
        let next = remaining.iter().find_map(|(id, package)| {
            let ready = package
                .requires
                .iter()
                .filter(|required| {
                    required.kind() == PackageKind::Plugin && present.contains(*required)
                })
                .all(|required| emitted.contains(required) || required == id);
            ready.then(|| id.clone())
        });
        let Some(id) = next else {
            break;
        };
        if let Some(package) = remaining.remove(&id) {
            emitted.insert(id);
            ordered.push(package);
        }
    }
    ordered.extend(remaining.into_values());
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn plugin(id: &str, requires: &[&str]) -> PluginPackage {
        PluginPackage {
            package_id: PackageId::plugin(id).expect("plugin id"),
            plugin_id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            version: "1.0.0".into(),
            requires: requires
                .iter()
                .map(|id| PackageId::parse(id).expect("requirement id"))
                .collect(),
            package_dir: PathBuf::from("/tmp").join("plugins").join(id),
            data_dir: PathBuf::from("/tmp").join("plugin-data").join(id),
            executable: None,
            app_backed: false,
            window: false,
            error: None,
        }
    }

    #[test]
    fn a_missing_registry_is_ready_and_empty() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = PackageSnapshot::at(dir.path().join("packages.json"));
        assert_eq!(snapshot.state(), &RegistryState::Ready);
        assert!(snapshot.installed_plugins().is_empty());
        let requires = [PackageId::parse("plugin:other").unwrap()];
        assert_eq!(snapshot.missing_requirements(&requires), requires);
    }

    #[test]
    fn a_corrupt_registry_is_unreadable_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("packages.json");
        fs::write(&path, "{ not json").unwrap();
        let snapshot = PackageSnapshot::at(&path);
        let RegistryState::Unreadable { message } = snapshot.state() else {
            panic!("corrupt registry must be unreadable");
        };
        assert!(message.contains("packages.json"), "{message}");
        assert!(snapshot.installed_plugins().is_empty());
        assert_eq!(
            snapshot.missing_requirements(&[
                PackageId::parse("app:warp-pomodoro").unwrap(),
                PackageId::parse("plugin:other").unwrap(),
            ]),
            vec![
                PackageId::parse("app:warp-pomodoro").unwrap(),
                PackageId::parse("plugin:other").unwrap(),
            ]
        );
    }

    #[test]
    fn dependency_order_puts_required_plugins_first_and_breaks_ties_by_id() {
        let ordered = dependency_order(vec![
            plugin("zeta", &["plugin:alpha"]),
            plugin("alpha", &[]),
            plugin("beta", &[]),
            plugin("omega", &["app:warp-pomodoro"]),
        ]);
        let ids: Vec<&str> = ordered.iter().map(|p| p.plugin_id.as_str()).collect();
        assert_eq!(ids, ["alpha", "beta", "omega", "zeta"]);
    }

    #[test]
    fn a_cyclic_remainder_is_appended_in_canonical_order() {
        let ordered =
            dependency_order(vec![plugin("b", &["plugin:a"]), plugin("a", &["plugin:b"])]);
        let ids: Vec<&str> = ordered.iter().map(|p| p.plugin_id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn a_record_without_an_install_folder_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let roots = PluginRoots {
            install_root: dir.path().join("plugins"),
            data_root: dir.path().join("plugin-data"),
        };
        let package = plugin("example", &[]);
        let record = PackageRecord::new(
            package.package_id.clone(),
            "Example",
            "1.0.0",
            "linux-x64",
            warpui_kit_platform::packages::PackageSource::Channel {
                channel: "stable".into(),
            },
        );
        // No install_dir at all fails closed with a clear reason.
        let view = PluginPackage::from_record(&record, &roots);
        assert!(
            view.error
                .as_deref()
                .is_some_and(|error| error.contains("install folder"))
        );
    }
}
