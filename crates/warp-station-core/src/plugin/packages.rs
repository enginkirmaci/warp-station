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
use crate::plugin::manifest::{PluginManifest, PluginRuntimeKind, PluginSurface};
use crate::plugin::native::NativeLaunch;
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
    /// Which runtime source the package declares. A package whose manifest
    /// could not be parsed keeps the `Executable` default and carries the
    /// reason in `error`; a valid manifest with a missing runtime file keeps
    /// its declared kind.
    pub runtime: PluginRuntimeKind,
    /// The resolved current-platform native library, for a native plugin.
    pub library: Option<PathBuf>,
    /// Whether the manifest omits `executable` and relies on a built-in
    /// Station adapter.
    pub app_backed: bool,
    /// The manifest's `window` capability.
    pub window: bool,
    /// Where an active plugin's page lives: the rail or the Tools list.
    pub surface: PluginSurface,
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
            runtime: PluginRuntimeKind::Executable,
            library: None,
            app_backed: false,
            window: false,
            surface: PluginSurface::Rail,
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
                // A valid manifest whose runtime file is missing still tells the
                // view which runtime it expects and what it requires.
                if let Ok(manifest) = PluginManifest::read_manifest(recorded_dir) {
                    package.runtime = manifest.runtime_kind();
                    package.app_backed = package.runtime == PluginRuntimeKind::AppBacked;
                    package.requires =
                        sorted_requirements(manifest.requires.iter().chain(record.requires.iter()));
                    package.name = manifest.name;
                    package.description = manifest.description;
                    package.version = manifest.version;
                    package.window = manifest.window;
                    package.surface = manifest.surface;
                }
                return package;
            }
        };
        package.name = manifest.name.clone();
        package.description = manifest.description.clone();
        package.version = manifest.version.clone();
        package.window = manifest.window;
        package.surface = manifest.surface;
        package.runtime = manifest.runtime_kind();
        package.app_backed = package.runtime == PluginRuntimeKind::AppBacked;
        package.requires =
            sorted_requirements(manifest.requires.iter().chain(record.requires.iter()));
        if manifest.id != plugin_id {
            package.error = Some(format!(
                "plugin.json id '{}' does not match package '{}'",
                manifest.id, record.id
            ));
            return package;
        }
        if !manifest.is_available_here() {
            package.error = Some(manifest.unavailable_error().message().to_string());
            return package;
        }
        match package.runtime {
            PluginRuntimeKind::AppBacked => {
                // App-backed: no executable or library path from the record is used.
            }
            PluginRuntimeKind::NativeLibrary => match manifest.library_path(recorded_dir) {
                Ok(path) => package.library = Some(path),
                Err(err) => {
                    package.error = Some(format!("plugin '{plugin_id}': {err}"));
                }
            },
            PluginRuntimeKind::Executable => {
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
            }
        }
        package
    }

    /// Whether the record and manifest agree and the manifest loaded.
    pub fn is_healthy(&self) -> bool {
        self.error.is_none()
    }

    /// Which runtime source this installed package declares.
    pub fn runtime_kind(&self) -> PluginRuntimeKind {
        self.runtime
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
        if self.runtime == PluginRuntimeKind::NativeLibrary {
            return Err(PluginError::new(format!(
                "plugin '{}' is a native library plugin and has no executable",
                self.plugin_id
            )));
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

    /// The launch description for a runnable native plugin. The session stages
    /// a private copy of the installed library under `cache_root/<id>/` before
    /// loading it.
    pub fn native_launch(
        &self,
        cache_root: impl Into<PathBuf>,
    ) -> Result<NativeLaunch, PluginError> {
        if let Some(error) = &self.error {
            return Err(PluginError::new(error.clone()));
        }
        if self.runtime != PluginRuntimeKind::NativeLibrary {
            return Err(PluginError::new(format!(
                "plugin '{}' is not a native library plugin",
                self.plugin_id
            )));
        }
        let library = self.library.clone().ok_or_else(|| {
            PluginError::new(format!(
                "plugin '{}' has no resolved native library",
                self.plugin_id
            ))
        })?;
        Ok(NativeLaunch::new(
            self.plugin_id.clone(),
            library,
            self.package_dir.clone(),
            self.data_dir.clone(),
            cache_root,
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
    use crate::plugin::PLUGIN_MANIFEST_FILE;
    use serde_json::json;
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
            runtime: PluginRuntimeKind::Executable,
            library: None,
            app_backed: false,
            window: false,
            surface: PluginSurface::Rail,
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

    fn native_library_relative() -> &'static str {
        if cfg!(target_os = "windows") {
            "lib/pomodoro.dll"
        } else {
            "lib/libpomodoro.so"
        }
    }

    fn write_native_package(package_dir: &Path, abi_version: u32, with_library: bool) {
        fs::create_dir_all(package_dir).expect("create package dir");
        let manifest = json!({
            "schema_version": 1,
            "id": "pomodoro",
            "name": "Pomodoro",
            "description": "Focus timer",
            "version": "2.0.0",
            "library": {
                "linux": "lib/libpomodoro.so",
                "windows": "lib/pomodoro.dll"
            },
            "abi_version": abi_version
        });
        fs::write(
            package_dir.join(PLUGIN_MANIFEST_FILE),
            serde_json::to_string_pretty(&manifest).expect("manifest JSON"),
        )
        .expect("write manifest");
        if with_library {
            let library = package_dir.join(native_library_relative());
            fs::create_dir_all(library.parent().expect("library parent"))
                .expect("create library dir");
            fs::write(library, b"native library bytes").expect("write library");
        }
    }

    fn native_record(package_dir: &Path) -> PackageRecord {
        let mut record = PackageRecord::new(
            PackageId::plugin("pomodoro").expect("plugin id"),
            "Pomodoro",
            "2.0.0",
            "linux-x64",
            warpui_kit_platform::packages::PackageSource::Channel {
                channel: "stable".into(),
            },
        );
        record.install_dir = Some(package_dir.to_path_buf());
        record
    }

    #[test]
    fn a_native_package_view_exposes_the_runtime_kind_and_resolved_library() {
        let dir = tempfile::tempdir().expect("temp dir");
        let roots = PluginRoots {
            install_root: dir.path().join("plugins"),
            data_root: dir.path().join("plugin-data"),
        };
        let package_dir = roots.package_dir("pomodoro");
        write_native_package(&package_dir, 1, true);
        let record = native_record(&package_dir);

        let view = PluginPackage::from_record(&record, &roots);

        assert!(view.is_healthy(), "{:?}", view.error);
        assert_eq!(view.runtime, PluginRuntimeKind::NativeLibrary);
        assert_eq!(view.runtime_kind(), PluginRuntimeKind::NativeLibrary);
        assert!(!view.app_backed);
        assert!(view.executable.is_none());
        assert!(
            view.requires.is_empty(),
            "a native package needs no app package"
        );
        assert!(!view.window);
        let resolved = view.library.as_ref().expect("resolved library");
        assert!(resolved.is_absolute());
        assert!(
            resolved.starts_with(package_dir.canonicalize().expect("canonical package dir")),
            "{resolved:?}"
        );
        assert!(resolved.ends_with(Path::new(native_library_relative())));

        let snapshot = PackageSnapshot::at(dir.path().join("packages.json"));
        assert!(view.activation_blocker(&snapshot).is_none());

        let err = view
            .launch()
            .expect_err("native plugin is not a process plugin");
        assert!(err.message().contains("native library"), "{err}");
        assert!(err.message().contains("no executable"), "{err}");

        let cache_root = dir.path().join("plugin-cache");
        let launch = view.native_launch(&cache_root).expect("native launch");
        assert_eq!(launch.plugin_id, "pomodoro");
        assert_eq!(launch.library, *resolved);
        assert_eq!(launch.package_dir, package_dir);
        assert_eq!(launch.data_dir, roots.data_dir("pomodoro"));
        assert_eq!(launch.cache_root, cache_root);
    }

    #[test]
    fn a_native_package_blocks_with_the_manifest_library_reason_when_it_is_missing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let roots = PluginRoots {
            install_root: dir.path().join("plugins"),
            data_root: dir.path().join("plugin-data"),
        };
        let package_dir = roots.package_dir("pomodoro");
        write_native_package(&package_dir, 1, false);
        let record = native_record(&package_dir);

        let view = PluginPackage::from_record(&record, &roots);

        assert!(!view.is_healthy());
        assert_eq!(view.runtime, PluginRuntimeKind::NativeLibrary);
        assert!(view.library.is_none());
        let error = view.error.as_deref().expect("missing library error");
        assert!(error.contains("library"), "{error}");
        assert!(error.contains("missing"), "{error}");
        let snapshot = PackageSnapshot::at(dir.path().join("packages.json"));
        let blocker = view.activation_blocker(&snapshot).expect("blocked reason");
        assert!(blocker.contains("library"), "{blocker}");
        let err = view
            .native_launch(dir.path().join("plugin-cache"))
            .expect_err("broken package has no launch");
        assert!(err.message().contains("library"), "{err}");
    }

    #[test]
    fn a_native_package_blocks_with_the_manifest_abi_reason_when_the_abi_is_unsupported() {
        let dir = tempfile::tempdir().expect("temp dir");
        let roots = PluginRoots {
            install_root: dir.path().join("plugins"),
            data_root: dir.path().join("plugin-data"),
        };
        let package_dir = roots.package_dir("pomodoro");
        write_native_package(&package_dir, 2, true);
        let record = native_record(&package_dir);

        let view = PluginPackage::from_record(&record, &roots);

        assert!(!view.is_healthy());
        let error = view.error.as_deref().expect("invalid manifest error");
        assert!(error.contains("abi_version"), "{error}");
        let snapshot = PackageSnapshot::at(dir.path().join("packages.json"));
        let blocker = view.activation_blocker(&snapshot).expect("blocked reason");
        assert!(blocker.contains("abi_version"), "{blocker}");
        assert!(view.native_launch(dir.path().join("plugin-cache")).is_err());
    }

    #[test]
    fn native_launch_rejects_a_package_that_is_not_native() {
        let dir = tempfile::tempdir().expect("temp dir");
        let plugin = plugin("focus-timer", &[]);
        let err = plugin
            .native_launch(dir.path().join("plugin-cache"))
            .expect_err("executable-style package");
        assert!(
            err.message().contains("not a native library plugin"),
            "{err}"
        );

        let app_backed = PluginPackage {
            runtime: PluginRuntimeKind::AppBacked,
            app_backed: true,
            ..plugin
        };
        let err = app_backed
            .native_launch(dir.path().join("plugin-cache"))
            .expect_err("app-backed package");
        assert!(
            err.message().contains("not a native library plugin"),
            "{err}"
        );
    }

    #[test]
    fn a_plugin_for_another_platform_parses_but_blocks_with_the_platform_reason() {
        let dir = tempfile::tempdir().expect("temp dir");
        let roots = PluginRoots {
            install_root: dir.path().join("plugins"),
            data_root: dir.path().join("plugin-data"),
        };
        let package_dir = roots.package_dir("snapit");
        fs::create_dir_all(&package_dir).expect("create package dir");
        let other = if cfg!(target_os = "windows") {
            "linux"
        } else {
            "windows"
        };
        let library = if other == "windows" {
            "lib/snapit.dll"
        } else {
            "lib/libsnapit.so"
        };
        let manifest = json!({
            "schema_version": 1,
            "id": "snapit",
            "name": "SnapIt",
            "description": "Snap windows into zone layouts",
            "version": "1.0.0",
            "surface": "tools",
            "platforms": [other],
            "library": { other: library },
            "abi_version": 1
        });
        fs::write(
            package_dir.join(PLUGIN_MANIFEST_FILE),
            serde_json::to_string_pretty(&manifest).expect("manifest JSON"),
        )
        .expect("write manifest");
        let mut record = PackageRecord::new(
            PackageId::plugin("snapit").expect("plugin id"),
            "SnapIt",
            "1.0.0",
            "linux-x64",
            warpui_kit_platform::packages::PackageSource::Channel {
                channel: "stable".into(),
            },
        );
        record.install_dir = Some(package_dir.clone());

        let view = PluginPackage::from_record(&record, &roots);

        let here = if cfg!(target_os = "windows") {
            "windows"
        } else {
            "linux"
        };
        let error = view.error.as_deref().expect("platform blocker");
        assert_eq!(error, format!("plugin 'snapit' is not available on {here}"));
        assert_eq!(view.surface, PluginSurface::Tools);
        assert_eq!(view.runtime, PluginRuntimeKind::NativeLibrary);
        assert!(view.library.is_none());
        let snapshot = PackageSnapshot::at(dir.path().join("packages.json"));
        assert_eq!(view.activation_blocker(&snapshot).as_deref(), Some(error));
        assert!(view.native_launch(dir.path().join("plugin-cache")).is_err());
    }

    #[test]
    fn a_tools_surface_package_exposes_its_surface() {
        let dir = tempfile::tempdir().expect("temp dir");
        let roots = PluginRoots {
            install_root: dir.path().join("plugins"),
            data_root: dir.path().join("plugin-data"),
        };
        let package_dir = roots.package_dir("formatters");
        fs::create_dir_all(&package_dir).expect("create package dir");
        let platform = if cfg!(target_os = "windows") {
            "windows"
        } else {
            "linux"
        };
        let library = if platform == "windows" {
            "lib/formatters.dll"
        } else {
            "lib/libformatters.so"
        };
        let manifest = json!({
            "schema_version": 1,
            "id": "formatters",
            "name": "Formatters",
            "description": "Base64 and case conversion",
            "version": "1.0.0",
            "surface": "tools",
            "library": { platform: library },
            "abi_version": 1
        });
        fs::write(
            package_dir.join(PLUGIN_MANIFEST_FILE),
            serde_json::to_string_pretty(&manifest).expect("manifest JSON"),
        )
        .expect("write manifest");
        fs::create_dir_all(package_dir.join("lib")).expect("create lib dir");
        fs::write(package_dir.join(library), b"native library bytes").expect("write library");
        let mut record = PackageRecord::new(
            PackageId::plugin("formatters").expect("plugin id"),
            "Formatters",
            "1.0.0",
            "linux-x64",
            warpui_kit_platform::packages::PackageSource::Channel {
                channel: "stable".into(),
            },
        );
        record.install_dir = Some(package_dir);

        let view = PluginPackage::from_record(&record, &roots);

        assert!(view.is_healthy(), "{:?}", view.error);
        assert_eq!(view.surface, PluginSurface::Tools);
        assert_eq!(view.runtime_kind(), PluginRuntimeKind::NativeLibrary);
    }
}
