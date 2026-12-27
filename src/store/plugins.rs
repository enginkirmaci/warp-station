//! Package-backed plugin state for the Store: installed plugin packages, the
//! Station activation map, and the per-plugin process sessions.
//!
//! The shared package registry (`~/.warp/packages.json`) is the source of truth
//! for which plugins are installed; Station's `plugins.enabled` settings map is
//! the source of truth for which installed plugins are activated. This module
//! re-reads the registry on startup, focus regain and the once-a-second beat,
//! reconciles the activation views, and stops or restarts managed sessions as
//! the package state changes. It never writes package records or activation
//! settings on its own: Installer install/uninstall only changes the registry,
//! and only the user's enable/disable actions change `plugins.enabled`.

use super::Store;
use gpui::Context;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use warp_station_core::plugin::{
    PLUGIN_MANIFEST_FILE, PackageId, PackageSnapshot, PluginActivation, PluginLaunch,
    PluginManifest, PluginPackage, PluginRoots, PluginSession, RegistryState,
};
use warp_station_core::settings::AppSettings;
use warpui_kit_platform::packages::{PackageRecord, PackageRegistry, PackageSource};

/// The reserved id of the first-party Pomodoro plugin package.
pub const POMODORO_PLUGIN_ID: &str = "pomodoro";

/// The tokio runtime that owns plugin process sessions.
///
/// Plugin sessions use tokio's process, time and IO APIs, so their futures must
/// run on a tokio runtime rather than GPUI's executor. Session creation itself
/// does not spawn; a request started on this runtime's handle spawns lazily.
pub fn plugin_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("station-plugins")
            .enable_all()
            .build()
            .expect("plugin runtime")
    })
}

/// One installed plugin package as Station's Settings and rail scenes consume
/// it: package-derived metadata and readiness, the activation preference, and
/// the effective activation state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPlugin {
    /// The package view read from the registry record and its `plugin.json`.
    pub package: PluginPackage,
    /// Station's effective activation preference: an explicit `plugins.enabled`
    /// choice wins; otherwise the first-party `pomodoro` plugin falls back to
    /// the legacy `pomodoro.enable_pomodoro` value (default true), while every
    /// other plugin is off.
    pub enabled: bool,
    /// The effective activation. `Active` requires the preference, a healthy
    /// package, installed requirements and an available runtime (executable or
    /// built-in adapter).
    pub activation: PluginActivation,
}

impl InstalledPlugin {
    /// The bare plugin id (the key in `plugins.enabled`).
    pub fn id(&self) -> &str {
        &self.package.plugin_id
    }

    /// The canonical `plugin:<id>` package id.
    pub fn package_id(&self) -> &PackageId {
        &self.package.package_id
    }

    /// The manifest display name (record fallback when the manifest is broken).
    pub fn name(&self) -> &str {
        &self.package.name
    }

    /// The manifest description.
    pub fn description(&self) -> &str {
        &self.package.description
    }

    /// The manifest version (record fallback when the manifest is broken).
    pub fn version(&self) -> &str {
        &self.package.version
    }

    /// The plugin's required packages in canonical id order.
    pub fn requires(&self) -> &[PackageId] {
        &self.package.requires
    }

    /// Installed state of this view: the list only carries installed packages.
    pub fn installed(&self) -> bool {
        true
    }

    /// Whether the plugin is effectively active.
    pub fn is_active(&self) -> bool {
        self.activation.is_active()
    }

    /// Why activation is blocked, when it is.
    pub fn reason(&self) -> Option<&str> {
        self.activation.reason()
    }
}

/// Store-owned plugin state: the last registry snapshot, the computed view
/// list in dependency order, and one reusable session per active executable
/// plugin id.
pub(super) struct PluginState {
    snapshot: PackageSnapshot,
    installed: Vec<InstalledPlugin>,
    sessions: BTreeMap<String, SessionEntry>,
    /// Background stops started by a disable, removal, upgrade or replacement.
    /// They are awaited on quit so no old process outlives the host.
    pending_stops: Vec<tokio::task::JoinHandle<()>>,
}

struct SessionEntry {
    launch: PluginLaunch,
    version: String,
    stamp: ExecutableStamp,
    session: PluginSession,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DesiredSession {
    launch: PluginLaunch,
    version: String,
    stamp: ExecutableStamp,
}

/// Cheap identity of the installed executable, so replacing a package's files
/// at the same version starts a new session instead of keeping the old
/// process. A manifest metadata change leaves the executable untouched and
/// keeps the running process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ExecutableStamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl PluginState {
    pub(super) fn new() -> Self {
        Self {
            snapshot: PackageSnapshot::load(),
            installed: Vec::new(),
            sessions: BTreeMap::new(),
            pending_stops: Vec::new(),
        }
    }
}

impl Store {
    /// Re-read the shared package registry and reconcile plugin activation and
    /// managed sessions. Returns true when the registry document or the plugin
    /// views changed, so the caller can repaint.
    ///
    /// A corrupt registry is a typed [`RegistryState::Unreadable`] state: the
    /// plugin list is empty and activation is closed until the file is
    /// repaired. A removed package stops its managed process; its activation
    /// preference stays in settings, inert until the package returns.
    pub fn refresh_plugins(&mut self) -> bool {
        let snapshot = PackageSnapshot::load();
        let settings = self.settings.get();
        let mut installed = Vec::new();
        let mut desired = BTreeMap::new();
        if snapshot.is_ready() {
            for package in snapshot.installed_plugins() {
                let enabled = enabled_preference(&settings, &package.plugin_id);
                let (activation, launch) =
                    activation_for(&package, &snapshot, enabled, plugin_has_adapter(&package));
                if let (PluginActivation::Active, Some(launch)) = (&activation, launch) {
                    desired.insert(
                        package.plugin_id.clone(),
                        DesiredSession {
                            launch: launch.clone(),
                            version: package.version.clone(),
                            stamp: executable_stamp(&launch),
                        },
                    );
                }
                installed.push(InstalledPlugin {
                    package,
                    enabled,
                    activation,
                });
            }
        }

        let old_state = self.plugins.snapshot.state().clone();
        let changed = self.plugins.snapshot != snapshot || self.plugins.installed != installed;
        if old_state != *snapshot.state()
            && let Some(message) = snapshot.error()
        {
            tracing::warn!("package registry is unreadable: {message}");
        }
        let sessions_changed = sync_sessions(
            &mut self.plugins.sessions,
            &mut self.plugins.pending_stops,
            desired,
        );
        self.plugins.snapshot = snapshot;
        self.plugins.installed = installed;
        changed || sessions_changed
    }

    /// The once-a-second beat's package check: Installer install/uninstall
    /// shows up without a restart. Notifies views when the state changed.
    pub fn check_plugins(&mut self, cx: &mut Context<Self>) {
        if self.refresh_plugins() {
            cx.notify();
        }
    }

    /// The last registry read's typed state.
    pub fn plugin_registry_state(&self) -> &RegistryState {
        self.plugins.snapshot.state()
    }

    /// The last registry snapshot, for the Suite apps activation surface and
    /// anything else that needs installed package records.
    pub fn package_snapshot(&self) -> &PackageSnapshot {
        &self.plugins.snapshot
    }

    /// Installed plugin packages in dependency order (dependencies first,
    /// canonical package id order for independent plugins).
    pub fn installed_plugins(&self) -> &[InstalledPlugin] {
        &self.plugins.installed
    }

    /// Look up an installed plugin package by bare plugin id or canonical
    /// `plugin:<id>`.
    pub fn installed_plugin(&self, plugin_id: &str) -> Option<&InstalledPlugin> {
        let bare = normalize_plugin_id(plugin_id)?;
        self.plugins.installed.iter().find(|view| view.id() == bare)
    }

    /// The effective activation for an installed plugin, if it is installed.
    pub fn plugin_activation(&self, plugin_id: &str) -> Option<PluginActivation> {
        self.installed_plugin(plugin_id)
            .map(|view| view.activation.clone())
    }

    /// Every effectively active plugin, in dependency order.
    pub fn active_plugins(&self) -> Vec<&InstalledPlugin> {
        self.plugins
            .installed
            .iter()
            .filter(|view| view.is_active())
            .collect()
    }

    /// Whether the installed first-party Pomodoro plugin is effectively active.
    ///
    /// This is the single activation authority for the rich Pomodoro rail
    /// entry, page and poll: it requires the installed plugin package, its
    /// required `app:warp-pomodoro` package, the built-in adapter and the
    /// resolved activation preference.
    pub fn pomodoro_active(&self) -> bool {
        self.installed_plugin(POMODORO_PLUGIN_ID)
            .is_some_and(InstalledPlugin::is_active)
    }

    /// Enable or disable an installed plugin, validating activation first.
    ///
    /// Enabling requires an installed, healthy package whose required packages
    /// are all installed and whose runtime is known (an executable, or a
    /// built-in adapter). A rejected enable returns the clear reason and writes
    /// nothing to settings. Disabling always stores an explicit `false`, so the
    /// preference survives package removal; the managed process is stopped.
    pub fn set_plugin_enabled(&mut self, plugin_id: &str, enabled: bool) -> Result<(), String> {
        let bare = normalize_plugin_id(plugin_id)
            .ok_or_else(|| format!("'{plugin_id}' is not a plugin id"))?
            .to_string();
        // Validate against the live registry and preferences rather than a
        // view the user may have seen before an Installer change.
        self.refresh_plugins();
        if let Some(message) = self.plugins.snapshot.error() {
            return Err(format!("package registry is unreadable: {message}"));
        }
        let Some(view) = self.plugins.installed.iter().find(|view| view.id() == bare) else {
            return Err(format!("plugin '{bare}' is not installed"));
        };
        if enabled && let PluginActivation::Blocked { reason } = &view.activation {
            return Err(reason.clone());
        }
        let saved = self.try_update_settings(|settings| {
            settings.plugins.enabled.insert(bare.clone(), enabled);
        });
        if let Err(err) = saved {
            return Err(format!("could not save plugin activation: {err}"));
        }
        self.refresh_plugins();
        Ok(())
    }

    /// Add a local plugin package through the shared package registry and
    /// activate it, as the Settings **Add plugin** action does.
    ///
    /// The folder is validated with the real `plugin.json` contract (including
    /// the reserved first-party id check), copied under
    /// `~/.warp/station/plugins/<id>/`, and registered as the one package record
    /// Station is allowed to write: a `local-plugin` record whose source is the
    /// user's folder. On any failure — invalid package, duplicate id, a refused
    /// activation or a settings write that does not land — the copied files,
    /// the package record and the known local source are rolled back, so a
    /// failed add never leaves a partial package or activation behind.
    pub fn add_local_plugin(&mut self, folder: &Path) -> Result<String, String> {
        let source = folder
            .canonicalize()
            .map_err(|err| format!("cannot read plugin folder {}: {err}", folder.display()))?;
        if !source.is_dir() {
            return Err(format!("{} is not a folder", folder.display()));
        }
        let manifest = PluginManifest::from_package(&source)
            .map_err(|err| format!("cannot add plugin from {}: {err}", source.display()))?;
        manifest
            .validate_local_install()
            .map_err(|err| format!("cannot add plugin from {}: {err}", source.display()))?;
        let plugin_id = manifest.id.clone();
        let package_id = PackageId::plugin(&plugin_id)
            .map_err(|err| format!("plugin '{plugin_id}' has an invalid package id: {err}"))?;
        let install_dir = PluginRoots::station().package_dir(&plugin_id);
        let registry = PackageRegistry::open();
        let file = registry
            .load()
            .map_err(|err| format!("package registry is unreadable: {err:#}"))?;
        if file.installed(&package_id).is_some() {
            return Err(format!(
                "plugin '{plugin_id}' is already installed; remove it first with `warp-installer packages off {package_id}`"
            ));
        }
        if file.known_local_source(&package_id).is_some() {
            return Err(format!(
                "plugin '{plugin_id}' is already a known local plugin in the package registry; reinstall it with `warp-installer packages on {package_id}`"
            ));
        }
        if install_dir.exists() {
            return Err(format!(
                "plugin '{plugin_id}' is already installed at {}",
                install_dir.display()
            ));
        }

        let relative_files = local_package_files(&source)?;
        let manifest_file = Path::new(PLUGIN_MANIFEST_FILE);
        if !relative_files
            .iter()
            .any(|relative| relative == manifest_file)
        {
            return Err(format!(
                "plugin '{plugin_id}' package is missing {PLUGIN_MANIFEST_FILE}"
            ));
        }
        let executable = if manifest.executable.is_empty() {
            None
        } else {
            let resolved = manifest
                .executable_path(&source)
                .map_err(|err| format!("cannot add plugin '{plugin_id}': {err}"))?;
            let relative = resolved.strip_prefix(&source).map_err(|_| {
                format!(
                    "plugin '{plugin_id}' executable {} resolves outside the package",
                    resolved.display()
                )
            })?;
            let relative = relative.to_path_buf();
            if !relative_files.iter().any(|file| file == &relative) {
                return Err(format!(
                    "plugin '{plugin_id}' declared executable {} is not one of its package files",
                    relative.display()
                ));
            }
            Some(install_dir.join(relative))
        };

        copy_local_plugin_package(&source, &install_dir, &relative_files)?;
        let files: Vec<PathBuf> = relative_files
            .iter()
            .map(|relative| install_dir.join(relative))
            .collect();
        let mut record = PackageRecord::new(
            package_id.clone(),
            manifest.name.clone(),
            manifest.version.clone(),
            local_platform(),
            PackageSource::LocalPlugin {
                folder: source.clone(),
            },
        );
        record.files = files;
        record.executable = executable;
        record.install_dir = Some(install_dir.clone());
        record.requires = manifest.requires.clone();

        let registration = registry.update(|file| {
            if file.installed(&package_id).is_some() {
                anyhow::bail!("plugin '{plugin_id}' is already installed");
            }
            if file.known_local_source(&package_id).is_some() {
                anyhow::bail!("plugin '{plugin_id}' is already known to the package registry");
            }
            file.insert(record.clone())?;
            Ok(())
        });
        if let Err(err) = registration {
            return Err(match fs::remove_dir_all(&install_dir) {
                Ok(()) => format!("could not register plugin '{plugin_id}': {err:#}"),
                Err(cleanup) => format!(
                    "could not register plugin '{plugin_id}': {err:#}; could not remove {}: {cleanup}",
                    install_dir.display()
                ),
            });
        }

        if let Err(reason) = self.set_plugin_enabled(&plugin_id, true) {
            let rollback = rollback_local_plugin(&registry, &package_id, &record, &install_dir);
            self.refresh_plugins();
            return Err(match rollback {
                Ok(()) => format!("cannot activate plugin '{plugin_id}': {reason}"),
                Err(rollback_err) => format!(
                    "cannot activate plugin '{plugin_id}': {reason}; rollback failed: {rollback_err}"
                ),
            });
        }
        self.refresh_plugins();
        Ok(plugin_id)
    }

    /// The reusable process session for an active executable plugin. `None`
    /// when the plugin is not installed, not active, app-backed, or blocked.
    pub fn plugin_session(&self, plugin_id: &str) -> Option<PluginSession> {
        let bare = normalize_plugin_id(plugin_id)?;
        self.plugins
            .sessions
            .get(bare)
            .map(|entry| entry.session.clone())
    }

    /// Stop every managed plugin process and clear the session map, blocking
    /// until each child exits and every pending stop from an earlier disable,
    /// removal or upgrade has finished. Called when Station quits so no plugin
    /// process outlives the host; do not call it from an async runtime context.
    pub fn shutdown_plugins(&mut self) {
        let sessions: Vec<PluginSession> = std::mem::take(&mut self.plugins.sessions)
            .into_values()
            .map(|entry| entry.session)
            .collect();
        let mut stops = std::mem::take(&mut self.plugins.pending_stops);
        if sessions.is_empty() && stops.is_empty() {
            return;
        }
        for session in sessions {
            // Close synchronously first: a stale clone held by a page or
            // request task must fail instead of respawning while quit waits.
            session.close();
            let plugin_id = session.plugin_id().to_string();
            stops.push(plugin_runtime().spawn(async move {
                if let Err(err) = session.retire().await {
                    tracing::warn!("plugin '{plugin_id}' could not be stopped: {err}");
                }
            }));
        }
        plugin_runtime().block_on(async move {
            for stop in stops {
                if let Err(err) = stop.await {
                    tracing::warn!("plugin stop task failed: {err}");
                }
            }
        });
    }
}

/// The app-backed plugin ids Station has a built-in runtime adapter for. An
/// app-backed package whose id is absent stays blocked with the clear
/// missing-adapter reason instead of starting a process.
const BUILT_IN_PLUGIN_ADAPTERS: &[&str] = &[POMODORO_PLUGIN_ID];

/// Resolve a plugin's activation preference from Station settings.
///
/// An explicit `plugins.enabled` entry always wins. The first-party Pomodoro
/// plugin keeps V1's `pomodoro.enable_pomodoro` preference as its fallback
/// (absent means enabled); every other plugin is off until explicitly enabled.
/// Reading the preference never writes settings: the legacy field and any
/// plugin without an explicit choice stay untouched until the user flips a
/// switch or calls [`Store::set_plugin_enabled`].
fn enabled_preference(settings: &AppSettings, plugin_id: &str) -> bool {
    if let Some(enabled) = settings.plugins.enabled.get(plugin_id) {
        return *enabled;
    }
    plugin_id == POMODORO_PLUGIN_ID && settings.pomodoro.enable_pomodoro
}

fn plugin_has_adapter(package: &PluginPackage) -> bool {
    BUILT_IN_PLUGIN_ADAPTERS.contains(&package.plugin_id.as_str())
}

fn activation_for(
    package: &PluginPackage,
    snapshot: &PackageSnapshot,
    enabled: bool,
    has_adapter: bool,
) -> (PluginActivation, Option<PluginLaunch>) {
    if let Some(reason) = package.activation_blocker(snapshot) {
        return (PluginActivation::Blocked { reason }, None);
    }
    if package.app_backed {
        if !has_adapter {
            return (
                PluginActivation::Blocked {
                    reason: format!(
                        "app-backed plugin '{}' has no built-in adapter",
                        package.plugin_id
                    ),
                },
                None,
            );
        }
        let activation = if enabled {
            PluginActivation::Active
        } else {
            PluginActivation::Inactive
        };
        return (activation, None);
    }
    match package.launch() {
        Err(err) => (
            PluginActivation::Blocked {
                reason: err.to_string(),
            },
            None,
        ),
        Ok(launch) => {
            if enabled {
                (PluginActivation::Active, Some(launch))
            } else {
                (PluginActivation::Inactive, None)
            }
        }
    }
}

/// Reconcile the session map with the active executable plugins. A session
/// whose launch, version and executable stamp are unchanged is kept across
/// refreshes; a removed, disabled or changed plugin's old session is retired
/// immediately (so stale clones fail) and stopped in the background, with the
/// handle tracked until quit. A replacement session waits for its predecessor
/// to finish stopping before it can start a new process.
fn sync_sessions(
    sessions: &mut BTreeMap<String, SessionEntry>,
    pending_stops: &mut Vec<tokio::task::JoinHandle<()>>,
    desired: BTreeMap<String, DesiredSession>,
) -> bool {
    pending_stops.retain(|stop| !stop.is_finished());
    let mut changed = false;
    let previous = std::mem::take(sessions);
    let mut desired = desired;
    for (id, entry) in previous {
        if let Some(wanted) = desired.get(&id)
            && wanted.launch == entry.launch
            && wanted.version == entry.version
            && wanted.stamp == entry.stamp
        {
            desired.remove(&id);
            sessions.insert(id, entry);
            continue;
        }
        changed = true;
        let SessionEntry { session, .. } = entry;
        session.close();
        let replacement = desired.remove(&id);
        pending_stops.push(stop_in_background(session.clone()));
        if let Some(wanted) = replacement {
            let session = PluginSession::replacing(wanted.launch.clone(), session);
            sessions.insert(
                id,
                SessionEntry {
                    launch: wanted.launch,
                    version: wanted.version,
                    stamp: wanted.stamp,
                    session,
                },
            );
        }
    }
    for (id, wanted) in desired {
        changed = true;
        let session = PluginSession::new(wanted.launch.clone());
        sessions.insert(
            id,
            SessionEntry {
                launch: wanted.launch,
                version: wanted.version,
                stamp: wanted.stamp,
                session,
            },
        );
    }
    changed
}

fn stop_in_background(session: PluginSession) -> tokio::task::JoinHandle<()> {
    let plugin_id = session.plugin_id().to_string();
    plugin_runtime().spawn(async move {
        if let Err(err) = session.retire().await {
            tracing::warn!("plugin '{plugin_id}' could not be stopped: {err}");
        }
    })
}

/// Read a cheap identity of the installed executable. A missing file (the
/// package is already blocked and owns no session) stamps as the default.
fn executable_stamp(launch: &PluginLaunch) -> ExecutableStamp {
    let path = if launch.executable.is_absolute() {
        launch.executable.clone()
    } else {
        launch.package_dir.join(&launch.executable)
    };
    let Ok(metadata) = std::fs::metadata(path) else {
        return ExecutableStamp::default();
    };
    ExecutableStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        #[cfg(unix)]
        dev: std::os::unix::fs::MetadataExt::dev(&metadata),
        #[cfg(unix)]
        ino: std::os::unix::fs::MetadataExt::ino(&metadata),
    }
}

fn local_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows-x64"
    } else {
        "linux-x64"
    }
}

/// Recursively list a local plugin source's regular files, relative and
/// sorted. Symlinks and special entries are refused: an installed package is
/// exactly the regular files copied under Station's plugin root.
fn local_package_files(source: &Path) -> Result<Vec<PathBuf>, String> {
    fn visit(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        let mut entries = fs::read_dir(dir)
            .map_err(|err| format!("read {}: {err}", dir.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("read {}: {err}", dir.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if entry.file_name() == std::ffi::OsStr::new(".git") {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)
                .map_err(|err| format!("inspect {}: {err}", path.display()))?;
            if metadata.file_type().is_symlink() {
                let relative = path.strip_prefix(base).unwrap_or(&path);
                return Err(format!(
                    "plugin package contains symlink {}; packages carry regular files only",
                    relative.display()
                ));
            }
            if metadata.is_dir() {
                visit(base, &path, out)?;
            } else if metadata.is_file() {
                let relative = path
                    .strip_prefix(base)
                    .map_err(|_| format!("{} is outside {}", path.display(), base.display()))?;
                out.push(relative.to_path_buf());
            } else {
                return Err(format!(
                    "plugin package contains unsupported entry {}",
                    path.display()
                ));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    visit(source, source, &mut files)?;
    files.sort();
    Ok(files)
}

fn staging_suffix() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos:x}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

/// Copy the validated package into a temporary sibling of `install_dir` and
/// rename it into place only once every file is there. A failed copy leaves
/// neither a staging folder nor a half-populated installed package.
fn copy_local_plugin_package(
    source: &Path,
    install_dir: &Path,
    files: &[PathBuf],
) -> Result<(), String> {
    let Some(root) = install_dir.parent() else {
        return Err(format!(
            "plugin folder {} has no parent for staging",
            install_dir.display()
        ));
    };
    fs::create_dir_all(root).map_err(|err| format!("create {}: {err}", root.display()))?;
    let plugin_id = install_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("plugin");
    let staging = root.join(format!(".staging-{plugin_id}-{}", staging_suffix()));
    let result = (|| -> Result<(), String> {
        for relative in files {
            let from = source.join(relative);
            let to = staging.join(relative);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("create {}: {err}", parent.display()))?;
            }
            fs::copy(&from, &to)
                .map_err(|err| format!("copy {} -> {}: {err}", from.display(), to.display()))?;
        }
        if install_dir.exists() {
            return Err(format!(
                "plugin folder {} already exists",
                install_dir.display()
            ));
        }
        fs::rename(&staging, install_dir)
            .map_err(|err| format!("move plugin package into {}: {err}", install_dir.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

/// Undo an Add plugin registration after activation failed: remove the record
/// and its known local source if the record is still ours, and remove the
/// installed files. A record another writer replaced is left alone.
fn rollback_local_plugin(
    registry: &PackageRegistry,
    package_id: &PackageId,
    record: &PackageRecord,
    install_dir: &Path,
) -> Result<(), String> {
    let mut removed = false;
    registry
        .update(|file| {
            if file.record(package_id) == Some(record) {
                file.remove(package_id);
                file.remove_local_source(package_id);
                removed = true;
            }
            Ok(())
        })
        .map_err(|err| format!("could not roll back package '{package_id}': {err:#}"))?;
    if !removed {
        return Ok(());
    }
    if install_dir.exists() {
        fs::remove_dir_all(install_dir).map_err(|err| {
            format!(
                "could not remove plugin folder {}: {err}",
                install_dir.display()
            )
        })?;
    }
    Ok(())
}

fn normalize_plugin_id(plugin_id: &str) -> Option<&str> {
    if let Some(bare) = plugin_id.strip_prefix("plugin:") {
        (!bare.is_empty()).then_some(bare)
    } else if plugin_id.contains(':') || plugin_id.is_empty() {
        None
    } else {
        Some(plugin_id)
    }
}
