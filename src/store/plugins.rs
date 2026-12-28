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
use crate::notices;
use gpui::Context;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use warp_station_core::paths::AppPaths;
use warp_station_core::plugin::{
    NativeActionValue, NativeEffect, NativeLaunch, NativeScreenUpdate, NativeSession,
    NativeSeverity, NativeToastKind, PLUGIN_MANIFEST_FILE, PackageId, PackageSnapshot,
    PluginActivation, PluginLaunch, PluginManifest, PluginPackage, PluginRoots, PluginRuntimeKind,
    PluginSession, RegistryState, clear_plugin_cache, sweep_plugin_cache,
};
use warp_station_core::settings::AppSettings;
use warpui_kit_platform::alert;
use warpui_kit_platform::desktop_notify::{DesktopNotice, Severity};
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
    /// choice wins; otherwise the first-party `pomodoro` plugin is on, or an
    /// existing legacy `pomodoro.enable_pomodoro` value if the old section is
    /// still in the file. Every other plugin is off.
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

/// A native plugin's runtime status as the Store exposes it to the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativePluginStatus {
    /// The session exists and its library load, `init` or first `ui` is still
    /// in progress.
    Starting,
    /// The session is initialized and has a validated screen.
    Ready,
    /// A load/init call or a later `ui`/`invoke`/`tick` failed. `message` is the
    /// plugin error shown on the page; the session is stopped until Retry.
    Error { message: String },
}

impl NativePluginStatus {
    /// Whether the native plugin is ready for interactions.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    /// The failure message, when the status is an error.
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Error { message } => Some(message),
            Self::Starting | Self::Ready => None,
        }
    }
}

/// The shared, lock-protected view of one native plugin's worker. The Store
/// reads it from the UI thread and the actor writes it after every validated
/// response or failure.
#[derive(Debug)]
struct NativeRuntimeState {
    status: NativePluginStatus,
    /// The last validated screen update. Effects were applied when it landed;
    /// the UI renders `view.screen` and never re-applies them.
    view: Option<NativeScreenUpdate>,
    /// An `invoke` is in flight: interactive controls stay disabled.
    busy: bool,
    /// Bumped on every screen, status or busy change so a visible page can
    /// repaint without forcing a whole-window notify on every tick.
    generation: u64,
    /// Set when a library load, ABI check or `init` failed; such a failure
    /// blocks activation until the package, activation or a Retry changes.
    activation_error: Option<String>,
}

impl NativeRuntimeState {
    fn starting() -> Self {
        Self {
            status: NativePluginStatus::Starting,
            view: None,
            busy: false,
            generation: 0,
            activation_error: None,
        }
    }

    fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }
}

/// What the Store tells a native plugin actor to do. Orders sent by the Store
/// are processed one at a time by the actor and then by the core worker.
enum NativeCommand {
    Invoke {
        action: String,
        value: NativeActionValue,
        inputs: BTreeMap<String, String>,
        now_ms: u64,
    },
    Ui,
    Tick {
        now_ms: u64,
    },
}

/// The Store-owned identity and handles of one active native plugin session.
struct NativeEntry {
    plugin_id: String,
    version: String,
    stamp: ExecutableStamp,
    launch: NativeLaunch,
    cache_root: PathBuf,
    session: Option<NativeSession>,
    sender: Option<UnboundedSender<NativeCommand>>,
    actor: Option<tokio::task::JoinHandle<()>>,
    shared: Arc<Mutex<NativeRuntimeState>>,
}

impl NativeEntry {
    fn matches(&self, wanted: &DesiredNative) -> bool {
        self.version == wanted.version && self.stamp == wanted.stamp && self.launch == wanted.launch
    }

    fn activation_error(&self) -> Option<String> {
        self.shared
            .lock()
            .expect("native plugin state lock poisoned")
            .activation_error
            .clone()
    }

    fn status(&self) -> NativePluginStatus {
        self.shared
            .lock()
            .expect("native plugin state lock poisoned")
            .status
            .clone()
    }

    fn update(&self) -> Option<NativeScreenUpdate> {
        self.shared
            .lock()
            .expect("native plugin state lock poisoned")
            .view
            .clone()
    }

    fn busy(&self) -> bool {
        self.shared
            .lock()
            .expect("native plugin state lock poisoned")
            .busy
    }

    fn generation(&self) -> u64 {
        self.shared
            .lock()
            .expect("native plugin state lock poisoned")
            .generation
    }
}

/// The installed native package as the label the actor/entry watches.
struct DesiredNative {
    launch: NativeLaunch,
    version: String,
    stamp: ExecutableStamp,
}

/// Store-owned plugin state: the last registry snapshot, the computed view
/// list in dependency order, one reusable process session per active executable
/// plugin id, and one native actor/session per active native plugin id.
pub(crate) struct PluginState {
    snapshot: PackageSnapshot,
    /// `None` means the live shared registry; the probe seam reads an explicit
    /// registry file instead.
    registry_path: Option<PathBuf>,
    roots: PluginRoots,
    cache_root: PathBuf,
    installed: Vec<InstalledPlugin>,
    sessions: BTreeMap<String, SessionEntry>,
    /// Background stops started by a disable, removal, upgrade or replacement.
    /// They are awaited on quit so no old process outlives the host.
    pending_stops: Vec<tokio::task::JoinHandle<()>>,
    native: BTreeMap<String, NativeEntry>,
    /// Stops of removed/upgraded native entries; awaited on quit.
    pending_native_stops: Vec<tokio::task::JoinHandle<()>>,
    /// Completion gates for stops whose replacement starts during the next
    /// reconcile: the replacement actor must wait for the old session's state
    /// save and cache clear before loading the new library.
    native_gates: BTreeMap<String, oneshot::Receiver<()>>,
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
        let cache_root = AppPaths::plugin_cache_root();
        let state = Self::with_env(
            PackageSnapshot::load(),
            None,
            PluginRoots::station(),
            cache_root,
        );
        // Crash leftovers in the private cache root are swept at startup,
        // before any native session loads. Unit tests in this crate skip the
        // real home; the injected test environment sweeps its own root below.
        #[cfg(not(test))]
        if let Err(err) = sweep_plugin_cache(&state.cache_root) {
            tracing::warn!(
                "could not sweep native plugin cache {}: {err}",
                state.cache_root.display()
            );
        }
        state
    }

    fn with_env(
        snapshot: PackageSnapshot,
        registry_path: Option<PathBuf>,
        roots: PluginRoots,
        cache_root: PathBuf,
    ) -> Self {
        Self {
            snapshot,
            registry_path,
            roots,
            cache_root,
            installed: Vec::new(),
            sessions: BTreeMap::new(),
            pending_stops: Vec::new(),
            native: BTreeMap::new(),
            pending_native_stops: Vec::new(),
            native_gates: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    fn for_tests(registry_path: PathBuf, roots: PluginRoots, cache_root: PathBuf) -> Self {
        if let Err(err) = sweep_plugin_cache(&cache_root) {
            tracing::warn!(
                "could not sweep test native plugin cache {}: {err}",
                cache_root.display()
            );
        }
        Self::with_env(
            PackageSnapshot::at(registry_path.clone()),
            Some(registry_path),
            roots,
            cache_root,
        )
    }

    fn load_snapshot(&self) -> PackageSnapshot {
        match &self.registry_path {
            Some(path) => PackageSnapshot::at(path.clone()),
            None => PackageSnapshot::load(),
        }
    }
}

impl Drop for PluginState {
    fn drop(&mut self) {
        let entries: Vec<NativeEntry> = std::mem::take(&mut self.native).into_values().collect();
        for entry in entries {
            self.stop_native_entry(entry);
        }
    }
}

impl Store {
    /// Re-read the shared package registry and reconcile plugin activation and
    /// managed sessions. Returns true when the registry document, the plugin
    /// views or the set of native/process sessions changed, so the caller can
    /// repaint.
    ///
    /// A corrupt registry is a typed [`RegistryState::Unreadable`] state: the
    /// plugin list is empty and activation is closed until the file is
    /// repaired. A removed package stops its managed process or native session;
    /// its activation preference stays in settings, inert until the package
    /// returns.
    pub fn refresh_plugins(&mut self) -> bool {
        let snapshot = self.plugins.load_snapshot();
        let settings = self.settings.get();
        let roots = self.plugins.roots.clone();
        let cache_root = self.plugins.cache_root.clone();
        self.plugins
            .pending_stops
            .retain(|stop| !stop.is_finished());
        self.plugins
            .pending_native_stops
            .retain(|stop| !stop.is_finished());

        let mut candidates = Vec::new();
        let mut desired_native = BTreeMap::new();
        let mut seeded = Vec::new();
        if snapshot.is_ready() {
            for package in snapshot.installed_plugins_in(&roots) {
                let enabled = enabled_preference(&settings, &package.plugin_id);
                let blocker = package.activation_blocker(&snapshot);
                if enabled
                    && blocker.is_none()
                    && let Some(section) = seed_tool_plugin_data(
                        &package,
                        &roots.data_dir(&package.plugin_id),
                        &settings,
                    )
                {
                    seeded.push(section);
                }
                if package.runtime == PluginRuntimeKind::NativeLibrary
                    && enabled
                    && blocker.is_none()
                    && let Ok(launch) = package.native_launch(&cache_root)
                {
                    let stamp = file_stamp(&launch.library);
                    desired_native.insert(
                        package.plugin_id.clone(),
                        DesiredNative {
                            launch: launch.clone(),
                            version: package.version.clone(),
                            stamp,
                        },
                    );
                }
                candidates.push((package, enabled));
            }
        }

        if !seeded.is_empty() {
            // The seeds are safely on disk: drop the legacy data they consumed
            // so a second activation cannot replay them. Failure to save keeps
            // the old values (the seeds are already the plugin's truth).
            if let Err(err) = self.try_update_settings(|settings| {
                clear_consumed_legacy_data(settings, &seeded);
            }) {
                tracing::warn!("could not clear seeded legacy tool settings: {err:#}");
            }
        }

        // Reconcile native actors first: a failed init is an activation
        // blocker, so the installed views below must see its current error.
        let native_changed = self.plugins.sync_native_entries(desired_native);

        let mut installed = Vec::new();
        let mut desired_process = BTreeMap::new();
        for (package, enabled) in candidates {
            let native_error = self
                .plugins
                .native
                .get(&package.plugin_id)
                .and_then(NativeEntry::activation_error);
            let (activation, launch) =
                activation_for(&package, &snapshot, enabled, native_error, &cache_root);
            if matches!(activation, PluginActivation::Active)
                && package.runtime == PluginRuntimeKind::Executable
                && let Some(launch) = launch
            {
                desired_process.insert(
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
            desired_process,
        );
        self.plugins.snapshot = snapshot;
        self.plugins.installed = installed;
        self.sync_native_hotkey();
        changed || sessions_changed || native_changed
    }

    /// Apply one hotkey host event for `plugin_id`: arm its action on
    /// Ctrl+Shift+V or release a binding it owns. Returns true when the UI
    /// needs a repaint (a conflict error toast was queued).
    pub(crate) fn apply_native_hotkey_event(
        &mut self,
        plugin_id: &str,
        action: &str,
        enabled: bool,
    ) -> bool {
        let Some(bare) = normalize_plugin_id(plugin_id) else {
            return false;
        };
        if enabled {
            if let Some((owner, armed_action)) = &self.native_hotkey_owner {
                if owner != bare {
                    self.notify_error("Ctrl+Shift+V is already assigned to another plugin");
                    return true;
                }
                if armed_action == action {
                    return false;
                }
            }
            // A stale arm effect from a session that already stopped is
            // ignored: only a ready native plugin may own the binding.
            let ready = self
                .plugins
                .native
                .get(bare)
                .is_some_and(|entry| matches!(entry.status(), NativePluginStatus::Ready));
            if !ready {
                return false;
            }
            self.native_hotkey_owner = Some((bare.to_string(), action.to_string()));
            self.send_net(crate::net::NetCommand::HotkeyArm {
                plugin_id: bare.to_string(),
                action: action.to_string(),
            });
            false
        } else if self
            .native_hotkey_owner
            .as_ref()
            .is_some_and(|(owner, _)| owner == bare)
        {
            self.native_hotkey_owner = None;
            self.send_net(crate::net::NetCommand::HotkeyDisarm {
                plugin_id: bare.to_string(),
            });
            true
        } else {
            false
        }
    }

    /// Disarm Ctrl+Shift+V when the plugin that owns it is no longer an active
    /// ready native session (disabled, removed, failed or quitting).
    pub(crate) fn sync_native_hotkey(&mut self) {
        let Some((owner, _)) = self.native_hotkey_owner.clone() else {
            return;
        };
        let ready = self
            .plugins
            .native
            .get(&owner)
            .is_some_and(|entry| matches!(entry.status(), NativePluginStatus::Ready));
        if !ready {
            self.native_hotkey_owner = None;
            self.send_net(crate::net::NetCommand::HotkeyDisarm { plugin_id: owner });
        }
    }

    /// The global Ctrl+Shift+V fired: invoke the armed plugin action through
    /// the normal serialized worker queue. A busy or stopped session drops it.
    pub(crate) fn native_hotkey_triggered(&mut self, plugin_id: &str, action: &str) {
        let Some(bare) = normalize_plugin_id(plugin_id) else {
            return;
        };
        // Only the plugin that owns the armed binding may be invoked by a
        // trigger; a stale event for a disarmed or different plugin is dropped.
        let owns = self
            .native_hotkey_owner
            .as_ref()
            .is_some_and(|(owner, armed)| owner == bare && armed == action);
        if !owns {
            return;
        }
        let ready = self
            .plugins
            .native
            .get(bare)
            .is_some_and(|entry| matches!(entry.status(), NativePluginStatus::Ready));
        if !ready {
            return;
        }
        let _ = self.invoke_native_plugin_with_inputs(
            bare,
            action,
            NativeActionValue::Null,
            BTreeMap::new(),
        );
    }

    /// The in-window Ctrl+Shift+V fallback: invoke the action the currently
    /// armed plugin registered, exactly as a global trigger would.
    pub fn trigger_native_hotkey(&mut self, cx: &mut Context<Self>) {
        if let Some((plugin_id, action)) = self.native_hotkey_owner.clone() {
            self.native_hotkey_triggered(&plugin_id, &action);
            cx.notify();
        }
    }

    /// The net thread's answer to an arm request. A failure releases the
    /// owner and shows a host error toast.
    pub(crate) fn native_hotkey_result(
        &mut self,
        plugin_id: &str,
        action: &str,
        ok: bool,
        error: Option<String>,
    ) {
        if ok {
            return;
        }
        let owned = self
            .native_hotkey_owner
            .as_ref()
            .is_some_and(|(owner, armed)| owner == plugin_id && armed == action);
        if owned {
            self.native_hotkey_owner = None;
        }
        let message = error.unwrap_or_else(|| "unknown error".to_string());
        self.notify_error(format!("Ctrl+Shift+V could not be bound: {message}"));
    }

    /// The once-a-second beat's package check: Installer install/uninstall
    /// shows up without a restart. Native plugins tick in their own actor
    /// every second regardless of this beat, the focused window or the visible
    /// page. Notifies views when package/activation state changed.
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

    /// Whether the installed first-party Pomodoro native plugin is effectively
    /// active.
    ///
    /// This is the activation authority for the Pomodoro rail entry and page:
    /// it requires the installed native package, a healthy library/ABI, a
    /// ready or starting native session and the resolved activation preference.
    /// A failed init or load blocks activation with a clear reason.
    pub fn pomodoro_active(&self) -> bool {
        self.installed_plugin(POMODORO_PLUGIN_ID)
            .is_some_and(InstalledPlugin::is_active)
    }

    /// Enable or disable an installed plugin, validating activation first.
    ///
    /// Enabling requires an installed, healthy package whose required packages
    /// are all installed and whose runtime is known (a process executable or a
    /// native library whose session has not failed initialization). A rejected
    /// enable returns the clear reason and writes nothing to settings.
    /// Disabling always stores an explicit `false`, so the preference survives
    /// package removal; the managed process or native session is stopped.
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
    /// when the plugin is not installed, not active, native, app-backed, or
    /// blocked. Native plugins are driven by the Store's native actor; use the
    /// `native_plugin_*` methods below.
    pub fn plugin_session(&self, plugin_id: &str) -> Option<PluginSession> {
        let bare = normalize_plugin_id(plugin_id)?;
        self.plugins
            .sessions
            .get(bare)
            .map(|entry| entry.session.clone())
    }

    /// The latest validated native screen update for `plugin_id`, including
    /// the effects that landed with it. Effects were already applied by the
    /// Store's background path; the UI renders `update.screen` and must not
    /// re-apply them. Retains the last good screen after a runtime error (check
    /// [`Self::native_plugin_status`] for the page state).
    pub fn native_plugin_update(&self, plugin_id: &str) -> Option<NativeScreenUpdate> {
        let bare = normalize_plugin_id(plugin_id)?;
        self.plugins.native.get(bare).and_then(NativeEntry::update)
    }

    /// The native plugin's runtime status, or `None` when it is not an active
    /// native session (not installed, not enabled, blocked at activation, or a
    /// process plugin).
    pub fn native_plugin_status(&self, plugin_id: &str) -> Option<NativePluginStatus> {
        let bare = normalize_plugin_id(plugin_id)?;
        self.plugins.native.get(bare).map(NativeEntry::status)
    }

    /// The runtime error message shown on the native plugin page, when its
    /// status is [`NativePluginStatus::Error`].
    pub fn native_plugin_error(&self, plugin_id: &str) -> Option<String> {
        let bare = normalize_plugin_id(plugin_id)?;
        self.plugins
            .native
            .get(bare)
            .and_then(|entry| entry.status().error().map(str::to_string))
    }

    /// Whether a native plugin `invoke` is in flight; interactive controls
    /// stay disabled while this is true.
    pub fn native_plugin_busy(&self, plugin_id: &str) -> bool {
        normalize_plugin_id(plugin_id)
            .and_then(|bare| self.plugins.native.get(bare))
            .is_some_and(NativeEntry::busy)
    }

    /// A monotonic counter bumped on every validated screen, status or busy
    /// change. A visible native page can poll this each second and repaint only
    /// when it changed, so background ticks do not force a whole-window notify.
    pub fn native_plugin_generation(&self, plugin_id: &str) -> u64 {
        normalize_plugin_id(plugin_id)
            .and_then(|bare| self.plugins.native.get(bare))
            .map_or(0, NativeEntry::generation)
    }

    /// Send one button, field or switch interaction to a ready native plugin.
    /// Returns immediately after queuing; the response lands in the shared
    /// update and clears [`Self::native_plugin_busy`]. A second invoke while one
    /// is in flight is rejected instead of queued.
    pub fn invoke_native_plugin(
        &mut self,
        plugin_id: &str,
        action: &str,
        value: NativeActionValue,
    ) -> Result<(), String> {
        self.invoke_native_plugin_with_inputs(plugin_id, action, value, BTreeMap::new())
    }

    /// Send one native plugin action together with the current text of the
    /// screen's `inputs` fields. The map travels only for screens that declare
    /// `inputs`; the page passes an empty map otherwise.
    pub fn invoke_native_plugin_with_inputs(
        &mut self,
        plugin_id: &str,
        action: &str,
        value: NativeActionValue,
        inputs: BTreeMap<String, String>,
    ) -> Result<(), String> {
        let bare = normalize_plugin_id(plugin_id)
            .ok_or_else(|| format!("'{plugin_id}' is not a plugin id"))?;
        if action.trim().is_empty() {
            return Err("native plugin action id must not be empty".into());
        }
        if let NativeActionValue::Number(number) = &value
            && !number.is_finite()
        {
            return Err("native plugin action value must be a finite number".into());
        }
        if inputs.keys().any(|id| id.trim().is_empty()) {
            return Err("native plugin input id must not be empty".into());
        }
        let Some(entry) = self.plugins.native.get(bare) else {
            return Err(format!("plugin '{bare}' is not an active native plugin"));
        };
        let mut state = entry
            .shared
            .lock()
            .expect("native plugin state lock poisoned");
        match &state.status {
            NativePluginStatus::Ready => {}
            NativePluginStatus::Starting => {
                return Err(format!("plugin '{bare}' native session is still starting"));
            }
            NativePluginStatus::Error { message } => return Err(message.clone()),
        }
        if state.busy {
            return Err(format!("plugin '{bare}' is already handling a request"));
        }
        let Some(sender) = entry.sender.as_ref() else {
            return Err(format!("plugin '{bare}' native session is not running"));
        };
        let now_ms = now_ms();
        state.busy = true;
        state.bump();
        if sender
            .send(NativeCommand::Invoke {
                action: action.to_string(),
                value,
                inputs,
                now_ms,
            })
            .is_err()
        {
            state.busy = false;
            let message = format!("plugin '{bare}' native session is not running");
            state.status = NativePluginStatus::Error {
                message: message.clone(),
            };
            state.bump();
            return Err(message);
        }
        Ok(())
    }

    /// Ask the Store's native session for a fresh `ui` screen (called when a
    /// native page opens). A starting session already fetches its initial
    /// screen; a failed one returns its error for the page's Retry state.
    pub fn request_native_plugin_ui(&mut self, plugin_id: &str) -> Result<(), String> {
        let bare = normalize_plugin_id(plugin_id)
            .ok_or_else(|| format!("'{plugin_id}' is not a plugin id"))?;
        let Some(entry) = self.plugins.native.get(bare) else {
            return Err(format!("plugin '{bare}' is not an active native plugin"));
        };
        let status = entry.status();
        match status {
            NativePluginStatus::Starting => return Ok(()),
            NativePluginStatus::Error { message } => return Err(message),
            NativePluginStatus::Ready => {}
        }
        let Some(sender) = entry.sender.as_ref() else {
            return Err(format!("plugin '{bare}' native session is not running"));
        };
        sender
            .send(NativeCommand::Ui)
            .map_err(|_| format!("plugin '{bare}' native session is not running"))
    }

    /// Recreate a native plugin's session after a runtime error or a failed
    /// init. The old worker is shut down and its cache copy cleared first; the
    /// fresh session loads the current installed package and its data folder
    /// is preserved. Returns the activation blocker when the package itself is
    /// not runnable.
    pub fn retry_native_plugin(&mut self, plugin_id: &str) -> Result<(), String> {
        let bare = normalize_plugin_id(plugin_id)
            .ok_or_else(|| format!("'{plugin_id}' is not a plugin id"))?
            .to_string();
        let Some(view) = self.installed_plugin(&bare) else {
            return Err(format!("plugin '{bare}' is not installed"));
        };
        if view.package.runtime != PluginRuntimeKind::NativeLibrary {
            return Err(format!("plugin '{bare}' is not a native plugin"));
        }
        if let Some(entry) = self.plugins.native.remove(&bare) {
            let done = self.plugins.stop_native_entry(entry);
            self.plugins.native_gates.insert(bare.clone(), done);
        }
        self.refresh_plugins();
        match self
            .installed_plugin(&bare)
            .map(|view| view.activation.clone())
        {
            Some(PluginActivation::Active) => Ok(()),
            Some(PluginActivation::Blocked { reason }) => Err(reason),
            Some(PluginActivation::Inactive) => Err(format!("plugin '{bare}' is not enabled")),
            None => Err(format!("plugin '{bare}' is not installed")),
        }
    }

    /// Ask every ready native actor to tick once immediately. The background
    /// actor already ticks about once per second while the plugin is active;
    /// this is the deterministic seam for probes and manual refresh.
    pub fn tick_native_plugins(&mut self) {
        let now_ms = now_ms();
        for (plugin_id, entry) in &self.plugins.native {
            let mut state = entry
                .shared
                .lock()
                .expect("native plugin state lock poisoned");
            if !matches!(state.status, NativePluginStatus::Ready) || state.busy {
                continue;
            }
            let Some(sender) = entry.sender.as_ref() else {
                continue;
            };
            if sender.send(NativeCommand::Tick { now_ms }).is_err() {
                let message = format!("plugin '{plugin_id}' native session is not running");
                state.status = NativePluginStatus::Error {
                    message: message.clone(),
                };
                state.bump();
            }
        }
    }

    /// Stop every managed plugin process and native session, clear the session
    /// maps, and block until each process has exited, each native worker has
    /// shut down and saved its state, and every pending stop from an earlier
    /// disable, removal or upgrade has finished. Called when Station quits so
    /// no plugin outlives the host; do not call it from an async runtime
    /// context.
    pub fn shutdown_plugins(&mut self) {
        let native_entries: Vec<NativeEntry> = std::mem::take(&mut self.plugins.native)
            .into_values()
            .collect();
        for entry in native_entries {
            drop(self.plugins.stop_native_entry(entry));
        }
        self.plugins.native_gates.clear();
        let sessions: Vec<PluginSession> = std::mem::take(&mut self.plugins.sessions)
            .into_values()
            .map(|entry| entry.session)
            .collect();
        let mut stops = std::mem::take(&mut self.plugins.pending_stops);
        stops.extend(std::mem::take(&mut self.plugins.pending_native_stops));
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

/// Resolve a plugin's activation preference from Station settings.
///
/// An explicit `plugins.enabled` entry always wins. The first-party Pomodoro
/// plugin is enabled by default, unless an existing file still carries V1's
/// `pomodoro.enable_pomodoro` value; every other plugin is off until explicitly
/// enabled. Reading the preference never writes settings.
/// The five first-party tool plugins that moved out of Station's old Tools
/// pages. They are enabled on a clean install and seed their own settings from
/// the retired legacy sections on first activation.
pub(crate) const TOOL_PLUGIN_IDS: &[&str] = &[
    "formatters",
    "clipboard-password",
    "nuget-local",
    "snapit",
    "keep-awake",
];

fn enabled_preference(settings: &AppSettings, plugin_id: &str) -> bool {
    if let Some(enabled) = settings.plugins.enabled.get(plugin_id) {
        return *enabled;
    }
    match plugin_id {
        POMODORO_PLUGIN_ID => settings
            .pomodoro
            .as_ref()
            .is_none_or(|legacy| legacy.enable_pomodoro),
        // The two old Tools gates are the legacy activation switches; when
        // their section is absent the default is on (lossless move).
        "clipboard-password" => settings
            .clipboard_password
            .as_ref()
            .is_none_or(|legacy| legacy.enable_clipboard_password),
        "nuget-local" => settings
            .nuget_local
            .as_ref()
            .is_none_or(|legacy| legacy.enable_nuget),
        "formatters" | "snapit" | "keep-awake" => true,
        _ => false,
    }
}

/// First-activation seed of a tool plugin's own `<data_dir>/settings.json`
/// from the retired Station settings sections. Returns the legacy section to
/// clear once the seed is safely on disk; a missing file, an already-seeded
/// plugin (file exists) or a write failure returns `None` and leaves the
/// legacy data untouched so the next refresh can retry or the plugin can use
/// its defaults. `formatters` has no persisted state and never seeds.
fn seed_tool_plugin_data(
    package: &PluginPackage,
    data_dir: &Path,
    settings: &AppSettings,
) -> Option<&'static str> {
    let id = package.plugin_id.as_str();
    if !TOOL_PLUGIN_IDS.contains(&id) || id == "formatters" {
        return None;
    }
    let path = data_dir.join("settings.json");
    if path.exists() {
        return None;
    }
    let (section, document) = match id {
        "clipboard-password" => {
            let legacy = settings.clipboard_password.as_ref()?;
            (
                "clipboard-password",
                json!({
                    "schema_version": 1,
                    "encoded_password": legacy.encrypted_password,
                }),
            )
        }
        "nuget-local" => {
            let legacy = settings.nuget_local.as_ref()?;
            (
                "nuget-local",
                json!({
                    "schema_version": 1,
                    "watch_folder": legacy.watch_folder,
                    "filter": legacy.nuget_package_filter,
                    "file_copy_delay_ms": legacy.file_copy_delay_ms,
                    "count_reset_interval_seconds": legacy.count_reset_interval_seconds,
                }),
            )
        }
        "snapit" => {
            let legacy = settings.snapit.as_ref()?;
            (
                "snapit",
                json!({"schema_version": 1, "auto_start": legacy.auto_start}),
            )
        }
        "keep-awake" => {
            let legacy = settings.keep_awake.as_ref()?;
            (
                "keep-awake",
                json!({"schema_version": 1, "enabled": legacy.enabled}),
            )
        }
        _ => return None,
    };
    if let Err(err) = std::fs::create_dir_all(data_dir) {
        tracing::warn!(
            "could not prepare plugin data directory {}: {err}",
            data_dir.display()
        );
        return None;
    }
    let temp = data_dir.join("settings.json.tmp");
    let text = match serde_json::to_string_pretty(&document) {
        Ok(text) => text,
        Err(err) => {
            tracing::warn!("could not serialize the {id} settings seed: {err}");
            return None;
        }
    };
    if let Err(err) = std::fs::write(&temp, text) {
        let _ = std::fs::remove_file(&temp);
        tracing::warn!("could not write {}: {err}", temp.display());
        return None;
    }
    if let Err(err) = std::fs::rename(&temp, &path) {
        let _ = std::fs::remove_file(&temp);
        tracing::warn!("could not replace {}: {err}", path.display());
        return None;
    }
    Some(section)
}

/// Clear the legacy data fields a first-activation seed consumed, keeping the
/// retired sections themselves (and the activation switches) for the legacy
/// fallback. Runs only after every seed was written successfully.
fn clear_consumed_legacy_data(settings: &mut AppSettings, seeded: &[&'static str]) {
    for id in seeded {
        match *id {
            "clipboard-password" => {
                if let Some(legacy) = settings.clipboard_password.as_mut() {
                    legacy.encrypted_password = None;
                }
            }
            "nuget-local" => {
                if let Some(legacy) = settings.nuget_local.as_mut() {
                    let defaults = warp_station_core::settings::NugetLocalSettings::default();
                    legacy.watch_folder = defaults.watch_folder;
                    legacy.nuget_package_filter = defaults.nuget_package_filter;
                    legacy.file_copy_delay_ms = defaults.file_copy_delay_ms;
                    legacy.count_reset_interval_seconds = defaults.count_reset_interval_seconds;
                }
            }
            "snapit" => {
                if let Some(legacy) = settings.snapit.as_mut() {
                    legacy.auto_start = false;
                }
            }
            "keep-awake" => {
                if let Some(legacy) = settings.keep_awake.as_mut() {
                    legacy.enabled = false;
                }
            }
            _ => {}
        }
    }
}

fn activation_for(
    package: &PluginPackage,
    snapshot: &PackageSnapshot,
    enabled: bool,
    native_error: Option<String>,
    cache_root: &Path,
) -> (PluginActivation, Option<PluginLaunch>) {
    if let Some(reason) = package.activation_blocker(snapshot) {
        return (PluginActivation::Blocked { reason }, None);
    }
    match package.runtime {
        PluginRuntimeKind::AppBacked => (
            PluginActivation::Blocked {
                reason: format!(
                    "app-backed plugin '{}' has no built-in adapter",
                    package.plugin_id
                ),
            },
            None,
        ),
        PluginRuntimeKind::NativeLibrary => {
            if !enabled {
                return (PluginActivation::Inactive, None);
            }
            if let Some(reason) = native_error {
                return (PluginActivation::Blocked { reason }, None);
            }
            match package.native_launch(cache_root) {
                Ok(_) => (PluginActivation::Active, None),
                Err(err) => (
                    PluginActivation::Blocked {
                        reason: err.to_string(),
                    },
                    None,
                ),
            }
        }
        PluginRuntimeKind::Executable => match package.launch() {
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
        },
    }
}

impl PluginState {
    /// Reconcile the native actor map with the active native packages. A
    /// matching entry is kept across refreshes (including one that failed init
    /// or a runtime call, so a broken plugin is not retried in a loop); removed,
    /// disabled and upgraded entries are stopped and their replacements wait
    /// for the old session's shutdown and cache clear before loading.
    fn sync_native_entries(&mut self, desired: BTreeMap<String, DesiredNative>) -> bool {
        let mut changed = false;
        let previous = std::mem::take(&mut self.native);
        let mut desired = desired;
        for (id, entry) in previous {
            let pending_gate = self.native_gates.remove(&id);
            drop(pending_gate);
            if let Some(wanted) = desired.get(&id)
                && entry.matches(wanted)
            {
                desired.remove(&id);
                self.native.insert(id, entry);
                continue;
            }
            changed = true;
            let replacement = desired.remove(&id);
            let done = self.stop_native_entry(entry);
            if let Some(wanted) = replacement {
                let entry = start_native_entry(wanted, Some(done));
                self.native.insert(id, entry);
            }
        }
        for (id, wanted) in desired {
            changed = true;
            let gate = self.native_gates.remove(&id);
            let entry = start_native_entry(wanted, gate);
            self.native.insert(id, entry);
        }
        self.native_gates.clear();
        changed
    }

    /// Stop one native entry: retire its session synchronously, drop the
    /// command channel, then let a background task await the actor, shut the
    /// worker down (saving plugin state), clear its cache copy and signal the
    /// returned gate.
    fn stop_native_entry(&mut self, mut entry: NativeEntry) -> oneshot::Receiver<()> {
        if let Some(session) = &entry.session {
            session.close();
        }
        let sender = entry.sender.take();
        drop(sender);
        let actor = entry.actor.take();
        let session = entry.session.take();
        let cache_root = entry.cache_root.clone();
        let plugin_id = entry.plugin_id.clone();
        let (done_tx, done_rx) = oneshot::channel();
        let handle = plugin_runtime().spawn(async move {
            if let Some(actor) = actor
                && let Err(err) = actor.await
            {
                tracing::warn!("native plugin '{plugin_id}' actor stopped with an error: {err}");
            }
            if let Some(session) = session
                && let Err(err) = session.shutdown().await
            {
                tracing::warn!("plugin '{plugin_id}' could not be shut down cleanly: {err}");
            }
            if let Err(err) = clear_plugin_cache(&cache_root, &plugin_id) {
                tracing::warn!("plugin '{plugin_id}' cache could not be cleared: {err}");
            }
            let _ = done_tx.send(());
        });
        self.pending_native_stops.push(handle);
        done_rx
    }
}

/// Create one native actor/session entry. A replacement actor waits for the
/// predecessor's shutdown gate before it loads the new library copy.
fn start_native_entry(
    wanted: DesiredNative,
    predecessor: Option<oneshot::Receiver<()>>,
) -> NativeEntry {
    let DesiredNative {
        launch,
        version,
        stamp,
    } = wanted;
    let plugin_id = launch.plugin_id.clone();
    let cache_root = launch.cache_root.clone();
    let shared = Arc::new(Mutex::new(NativeRuntimeState::starting()));
    let (sender, receiver) = mpsc::unbounded_channel();
    match NativeSession::new(launch.clone()) {
        Ok(session) => {
            let actor_session = session.clone();
            let actor_launch = launch.clone();
            let actor_shared = Arc::clone(&shared);
            let actor = plugin_runtime().spawn(async move {
                run_native_actor(
                    actor_session,
                    actor_launch,
                    actor_shared,
                    receiver,
                    predecessor,
                )
                .await;
            });
            NativeEntry {
                plugin_id,
                version,
                stamp,
                launch,
                cache_root,
                session: Some(session),
                sender: Some(sender),
                actor: Some(actor),
                shared,
            }
        }
        Err(error) => {
            drop(sender);
            let message = error.message().to_string();
            {
                let mut state = shared.lock().expect("native plugin state lock poisoned");
                state.status = NativePluginStatus::Error {
                    message: message.clone(),
                };
                state.activation_error = Some(message);
                state.bump();
            }
            NativeEntry {
                plugin_id,
                version,
                stamp,
                launch,
                cache_root,
                session: None,
                sender: None,
                actor: None,
                shared,
            }
        }
    }
}

/// One native plugin's background lifetime: initialize, fetch the first screen,
/// apply effects, then tick about once per second and answer Store commands
/// one at a time. A load/init error sets the activation blocker; any later
/// call error stops the actor and leaves the page error to Retry.
async fn run_native_actor(
    session: NativeSession,
    launch: NativeLaunch,
    shared: Arc<Mutex<NativeRuntimeState>>,
    mut commands: UnboundedReceiver<NativeCommand>,
    predecessor: Option<oneshot::Receiver<()>>,
) {
    if let Some(done) = predecessor {
        let _ = done.await;
    }
    let init_effects = match session.init().await {
        Ok(effects) => effects,
        Err(error) => {
            native_init_failed(&session, &launch, &shared, error.message()).await;
            return;
        }
    };
    apply_native_effects(&launch.plugin_id, &init_effects);
    let first = match session.ui().await {
        Ok(update) => update,
        Err(error) => {
            native_runtime_failed(&session, &launch, &shared, error.message()).await;
            return;
        }
    };
    native_apply_screen(&launch.plugin_id, &shared, first, false);

    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // The interval's first tick is immediate; the initial screen just landed.
    ticker.tick().await;
    loop {
        tokio::select! {
            biased;
            command = commands.recv() => {
                match command {
                    Some(NativeCommand::Invoke {
                        action,
                        value,
                        inputs,
                        now_ms,
                    }) => {
                        match session
                            .invoke_with_inputs(&action, value, inputs, now_ms)
                            .await
                        {
                            Ok(update) => {
                                native_apply_screen(&launch.plugin_id, &shared, update, true)
                            }
                            Err(error) => {
                                native_runtime_failed(&session, &launch, &shared, error.message()).await;
                                return;
                            }
                        }
                    }
                    Some(NativeCommand::Ui) => match session.ui().await {
                        Ok(update) => {
                            native_apply_screen(&launch.plugin_id, &shared, update, false)
                        }
                        Err(error) => {
                            native_runtime_failed(&session, &launch, &shared, error.message()).await;
                            return;
                        }
                    },
                    Some(NativeCommand::Tick { now_ms }) => {
                        if let Err(error) = native_tick_once(&session, &shared, now_ms).await {
                            native_runtime_failed(&session, &launch, &shared, error.message()).await;
                            return;
                        }
                    }
                    None => break,
                }
            }
            _ = ticker.tick() => {
                let busy = shared
                    .lock()
                    .expect("native plugin state lock poisoned")
                    .busy;
                if busy {
                    continue;
                }
                if let Err(error) = native_tick_once(&session, &shared, now_ms()).await {
                    native_runtime_failed(&session, &launch, &shared, error.message()).await;
                    return;
                }
            }
        }
    }
    // Channel closed: a stop requested by the Store. Shut down and clear even
    // though the Store's stop task also awaits this actor and repeats the
    // idempotent cleanup.
    if let Err(err) = session.shutdown().await {
        tracing::warn!(
            "plugin '{}' could not be shut down when its actor stopped: {err}",
            launch.plugin_id
        );
    }
    if let Err(err) = clear_plugin_cache(&launch.cache_root, &launch.plugin_id) {
        tracing::warn!(
            "plugin '{}' cache could not be cleared when its actor stopped: {err}",
            launch.plugin_id
        );
    }
}

async fn native_tick_once(
    session: &NativeSession,
    shared: &Arc<Mutex<NativeRuntimeState>>,
    now_ms: u64,
) -> Result<(), warp_station_core::plugin::PluginError> {
    let update = session.tick(now_ms).await?;
    native_apply_screen(session.plugin_id(), shared, update, false);
    Ok(())
}

fn native_apply_screen(
    plugin_id: &str,
    shared: &Arc<Mutex<NativeRuntimeState>>,
    update: NativeScreenUpdate,
    clear_busy: bool,
) {
    apply_native_effects(plugin_id, &update.effects);
    let mut state = shared.lock().expect("native plugin state lock poisoned");
    state.view = Some(update);
    state.status = NativePluginStatus::Ready;
    if clear_busy {
        state.busy = false;
    }
    state.bump();
}

async fn native_init_failed(
    session: &NativeSession,
    launch: &NativeLaunch,
    shared: &Arc<Mutex<NativeRuntimeState>>,
    message: impl Into<String>,
) {
    let message = message.into();
    if let Err(err) = session.shutdown().await {
        tracing::warn!(
            "plugin '{}' could not be shut down after init failed: {err}",
            launch.plugin_id
        );
    }
    if let Err(err) = clear_plugin_cache(&launch.cache_root, &launch.plugin_id) {
        tracing::warn!(
            "plugin '{}' cache could not be cleared after init failed: {err}",
            launch.plugin_id
        );
    }
    let mut state = shared.lock().expect("native plugin state lock poisoned");
    state.status = NativePluginStatus::Error {
        message: message.clone(),
    };
    state.activation_error = Some(message);
    state.busy = false;
    state.bump();
}

async fn native_runtime_failed(
    session: &NativeSession,
    launch: &NativeLaunch,
    shared: &Arc<Mutex<NativeRuntimeState>>,
    message: impl Into<String>,
) {
    let message = message.into();
    if let Err(err) = session.shutdown().await {
        tracing::warn!(
            "plugin '{}' could not be shut down after a failed call: {err}",
            launch.plugin_id
        );
    }
    if let Err(err) = clear_plugin_cache(&launch.cache_root, &launch.plugin_id) {
        tracing::warn!(
            "plugin '{}' cache could not be cleared after a failed call: {err}",
            launch.plugin_id
        );
    }
    let mut state = shared.lock().expect("native plugin state lock poisoned");
    state.status = NativePluginStatus::Error { message };
    state.busy = false;
    state.bump();
}

/// The desktop notification for a native `notify` effect. `alert` has no
/// notification and is played by [`apply_native_effects`].
fn desktop_notice_for(effect: &NativeEffect) -> Option<DesktopNotice> {
    match effect {
        NativeEffect::Notify {
            summary,
            body,
            severity,
        } => Some(DesktopNotice {
            severity: match severity {
                NativeSeverity::Success => Severity::Success,
                NativeSeverity::Info => Severity::Info,
                NativeSeverity::Error => Severity::Error,
            },
            summary: summary.clone(),
            body: body.clone(),
        }),
        NativeEffect::Alert {} | NativeEffect::Toast { .. } | NativeEffect::Hotkey { .. } => None,
    }
}

/// A host-side native effect that belongs to the Store on the UI thread. The
/// plugin worker runs off that thread, so [`apply_native_effects`] queues these
/// and the once-a-second beat drains them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NativeHostEvent {
    /// An in-app toast: the plugin's own feedback, never a desktop notice.
    Toast {
        message: String,
        kind: NativeToastKind,
    },
    /// Arm or disarm the global Ctrl+Shift+V for one plugin's action.
    Hotkey {
        plugin_id: String,
        action: String,
        enabled: bool,
    },
}

fn native_host_events() -> &'static Mutex<Vec<NativeHostEvent>> {
    static EVENTS: OnceLock<Mutex<Vec<NativeHostEvent>>> = OnceLock::new();
    EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Take the host-side native effects queued since the last Store drain.
pub(crate) fn take_native_host_events() -> Vec<NativeHostEvent> {
    let mut queue = native_host_events()
        .lock()
        .expect("native host event queue poisoned");
    std::mem::take(&mut *queue)
}

/// Apply validated native effects in order. Desktop notifications bypass
/// Station's general notification gate (the plugin's own setting is the gate);
/// the alert plays the bundled chime at its fixed default level. `toast` and
/// `hotkey` cross to the Store through [`NativeHostEvent`].
fn apply_native_effects(plugin_id: &str, effects: &[NativeEffect]) {
    for effect in effects {
        match effect {
            NativeEffect::Notify { .. } => {
                if let Some(notice) = desktop_notice_for(effect) {
                    notices::publish_desktop(notice);
                }
            }
            NativeEffect::Alert {} => alert::play_detached(alert::VOLUME_MAX),
            NativeEffect::Toast { message, kind } => {
                native_host_events()
                    .lock()
                    .expect("native host event queue poisoned")
                    .push(NativeHostEvent::Toast {
                        message: message.clone(),
                        kind: *kind,
                    });
            }
            NativeEffect::Hotkey { action, enabled } => {
                native_host_events()
                    .lock()
                    .expect("native host event queue poisoned")
                    .push(NativeHostEvent::Hotkey {
                        plugin_id: plugin_id.to_string(),
                        action: action.clone(),
                        enabled: *enabled,
                    });
            }
        }
    }
}

/// The host's current Unix epoch milliseconds for native `invoke`/`tick`.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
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
    file_stamp(&path)
}

/// Read a cheap identity of an installed runtime file (process executable or
/// native library), so replacing a package's files starts a fresh session even
/// at the same version.
fn file_stamp(path: &Path) -> ExecutableStamp {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;
    use warp_station_core::plugin::{NativeBlock, PluginManifest};
    use warp_station_core::settings::SettingsService;

    fn fixture_library() -> &'static Path {
        static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
        FIXTURE.get_or_init(|| {
            let base = option_env!("CARGO_TARGET_TMPDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("warp-station-lib-tests"));
            let dir = base.join(format!("native-plugin-fixture-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("create fixture build dir");
            let source_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures")
                .join("native_plugin")
                .join("src");
            let source = source_dir.join("lib.rs");
            let library = dir.join(format!(
                "{}warp_native_fixture{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ));
            let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
            let output = std::process::Command::new(rustc)
                .arg("--edition=2024")
                .arg("--crate-type=cdylib")
                .arg(&source)
                .arg("-o")
                .arg(&library)
                .output()
                .expect("run rustc to build the native fixture");
            assert!(
                output.status.success(),
                "native fixture failed to compile:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(library.is_file());
            library
        })
    }

    fn platform_name() -> &'static str {
        if cfg!(windows) {
            "windows-x64"
        } else {
            "linux-x64"
        }
    }

    fn fixture_relative() -> &'static str {
        if cfg!(windows) {
            "lib/warp_native_fixture.dll"
        } else {
            "lib/libwarp_native_fixture.so"
        }
    }

    struct NativeEnv {
        _dir: tempfile::TempDir,
        registry_path: PathBuf,
        settings_path: PathBuf,
        roots: PluginRoots,
        cache_root: PathBuf,
    }

    impl NativeEnv {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let registry_path = dir.path().join("packages.json");
            let settings_path = dir.path().join("settings.json");
            fs::write(&settings_path, r#"{"schema_version":1}"#).expect("write settings");
            let roots = PluginRoots {
                install_root: dir.path().join("plugins"),
                data_root: dir.path().join("plugin-data"),
            };
            let cache_root = dir.path().join("plugin-cache");
            Self {
                _dir: dir,
                registry_path,
                settings_path,
                roots,
                cache_root,
            }
        }

        fn registry(&self) -> PackageRegistry {
            PackageRegistry::at(self.registry_path.clone())
        }

        fn package_dir(&self, id: &str) -> PathBuf {
            self.roots.package_dir(id)
        }

        fn data_dir(&self, id: &str) -> PathBuf {
            self.roots.data_dir(id)
        }

        fn cache_dir(&self, id: &str) -> PathBuf {
            self.cache_root.join(id)
        }

        fn write_package(&self, id: &str, version: &str, abi_version: u32, with_library: bool) {
            let dir = self.package_dir(id);
            if dir.exists() {
                fs::remove_dir_all(&dir).expect("remove old package dir");
            }
            fs::create_dir_all(dir.join("lib")).expect("create package lib dir");
            let manifest = json!({
                "schema_version": 1,
                "id": id,
                "name": format!("Plugin {id}"),
                "description": "Native fixture",
                "version": version,
                "library": {
                    "linux": "lib/libwarp_native_fixture.so",
                    "windows": "lib/warp_native_fixture.dll"
                },
                "abi_version": abi_version
            });
            fs::write(
                dir.join(PLUGIN_MANIFEST_FILE),
                serde_json::to_string_pretty(&manifest).expect("manifest JSON"),
            )
            .expect("write manifest");
            if with_library {
                let library = dir.join(fixture_relative());
                fs::copy(fixture_library(), &library).expect("copy native fixture");
            }
            let package_id = PackageId::plugin(id).expect("valid plugin id");
            let mut record = PackageRecord::new(
                package_id.clone(),
                format!("Plugin {id}"),
                version,
                platform_name(),
                PackageSource::Channel {
                    channel: "stable".into(),
                },
            );
            record.install_dir = Some(dir.clone());
            record.files = vec![dir.join(PLUGIN_MANIFEST_FILE), dir.join(fixture_relative())];
            self.registry()
                .update(|file| {
                    file.remove(&package_id);
                    file.insert(record)?;
                    Ok(())
                })
                .expect("register native plugin package");
        }

        fn install(&self, id: &str) -> PathBuf {
            self.write_package(id, "1.0.0", 1, true);
            self.package_dir(id)
        }

        fn upgrade(&self, id: &str, version: &str) {
            self.write_package(id, version, 1, true);
        }

        fn remove(&self, id: &str) {
            let package_id = PackageId::plugin(id).expect("valid plugin id");
            self.registry()
                .update(|file| {
                    file.remove(&package_id);
                    Ok(())
                })
                .expect("remove native plugin package");
            let dir = self.package_dir(id);
            if dir.exists() {
                fs::remove_dir_all(dir).expect("remove package dir");
            }
        }

        fn store(&self) -> Store {
            let (tx, _rx) = async_channel::unbounded();
            let settings = Arc::new(SettingsService::at(self.settings_path.clone()));
            let plugins = PluginState::for_tests(
                self.registry_path.clone(),
                self.roots.clone(),
                self.cache_root.clone(),
            );
            Store::with_plugin_state(tx, settings, plugins)
        }

        fn store_with(&self, id: &str) -> Store {
            let mut store = self.store();
            if id != POMODORO_PLUGIN_ID {
                store
                    .set_plugin_enabled(id, true)
                    .expect("enable native test plugin");
            }
            store
        }
    }

    fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(value) = check() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_ready(store: &Store, id: &str) -> NativeScreenUpdate {
        wait_for(&format!("{id} ready"), || {
            if store.native_plugin_status(id) == Some(NativePluginStatus::Ready) {
                store.native_plugin_update(id)
            } else {
                None
            }
        })
    }

    fn wait_error(store: &Store, id: &str) -> String {
        wait_for(&format!("{id} error"), || {
            match store.native_plugin_status(id) {
                Some(NativePluginStatus::Error { message }) => Some(message),
                _ => None,
            }
        })
    }

    fn find_display(blocks: &[NativeBlock], label: &str) -> Option<String> {
        for block in blocks {
            match block {
                NativeBlock::Display {
                    label: Some(found),
                    value,
                } if found == label => return Some(value.clone()),
                NativeBlock::Section { blocks, .. } => {
                    if let Some(value) = find_display(blocks, label) {
                        return Some(value);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn find_metric(blocks: &[NativeBlock], label: &str) -> Option<String> {
        for block in blocks {
            match block {
                NativeBlock::Metrics { items } => {
                    if let Some(item) = items.iter().find(|item| item.label == label) {
                        return Some(item.value.clone());
                    }
                }
                NativeBlock::Section { blocks, .. } => {
                    if let Some(value) = find_metric(blocks, label) {
                        return Some(value);
                    }
                }
                _ => {}
            }
        }
        None
    }

    #[test]
    fn a_native_plugin_loads_ticks_in_the_background_and_shuts_down_cleanly() {
        let env = NativeEnv::new();
        env.install("fixture");
        let mut store = env.store_with("fixture");

        let first = wait_ready(&store, "fixture");
        assert_eq!(
            find_display(&first.screen.blocks, "Count").as_deref(),
            Some("0")
        );
        assert_eq!(
            store
                .installed_plugin("fixture")
                .expect("installed")
                .activation,
            PluginActivation::Active
        );
        assert!(
            store.plugin_session("fixture").is_none(),
            "native plugins own no process session"
        );
        assert!(
            env.data_dir("fixture").is_dir(),
            "init creates the plugin data dir"
        );
        assert!(
            env.cache_dir("fixture").is_dir(),
            "the library loads from a private cache copy"
        );

        // The actor ticks once a second on its own, with no window/page beat.
        let initial_ticks = find_metric(&first.screen.blocks, "Ticks").expect("Ticks metric");
        let auto = wait_for("background tick", || {
            let update = store.native_plugin_update("fixture")?;
            let ticks = find_metric(&update.screen.blocks, "Ticks")?;
            (ticks != initial_ticks).then_some(ticks)
        });
        let generation = store.native_plugin_generation("fixture");
        store.tick_native_plugins();
        wait_for("explicit tick", || {
            let update = store.native_plugin_update("fixture")?;
            let ticks = find_metric(&update.screen.blocks, "Ticks")?;
            (ticks != auto).then_some(())
        });
        assert!(store.native_plugin_generation("fixture") > generation);

        store.shutdown_plugins();
        assert!(store.native_plugin_status("fixture").is_none());
        assert!(
            !env.cache_dir("fixture").exists(),
            "shutdown clears the cache copy"
        );
        assert!(
            env.data_dir("fixture").is_dir(),
            "plugin data survives shutdown"
        );
    }

    #[test]
    fn native_invoke_updates_the_screen_and_rejects_a_second_action() {
        let env = NativeEnv::new();
        env.install("fixture-slow");
        let mut store = env.store_with("fixture-slow");
        wait_ready(&store, "fixture-slow");

        assert!(
            store
                .invoke_native_plugin("fixture-slow", "  ", NativeActionValue::Null)
                .is_err()
        );
        assert!(
            store
                .invoke_native_plugin(
                    "fixture-slow",
                    "increment",
                    NativeActionValue::Number(f64::NAN)
                )
                .is_err()
        );

        store
            .invoke_native_plugin("fixture-slow", "increment", NativeActionValue::Null)
            .expect("first invoke");
        assert!(store.native_plugin_busy("fixture-slow"));
        let err = store
            .invoke_native_plugin("fixture-slow", "increment", NativeActionValue::Null)
            .expect_err("a second invoke while busy is rejected, not queued");
        assert!(err.contains("already handling"), "{err}");

        let update = wait_for("invoke result", || {
            if store.native_plugin_busy("fixture-slow") {
                return None;
            }
            let update = store.native_plugin_update("fixture-slow")?;
            let count = find_display(&update.screen.blocks, "Count")?;
            (count == "1").then_some(update)
        });
        assert_eq!(
            find_display(&update.screen.blocks, "Count").as_deref(),
            Some("1")
        );

        let generation = store.native_plugin_generation("fixture-slow");
        store
            .request_native_plugin_ui("fixture-slow")
            .expect("request ui");
        wait_for("ui refresh", || {
            (store.native_plugin_generation("fixture-slow") > generation).then_some(())
        });
        store.shutdown_plugins();
    }

    #[test]
    fn a_failed_init_blocks_activation_and_retry_starts_a_fresh_session() {
        let env = NativeEnv::new();
        env.install("fixture-init-error");
        let mut store = env.store_with("fixture-init-error");

        let message = wait_error(&store, "fixture-init-error");
        assert!(message.contains("fixture init failed"), "{message}");
        store.refresh_plugins();
        let view = store
            .installed_plugin("fixture-init-error")
            .expect("installed");
        let PluginActivation::Blocked { reason } = &view.activation else {
            panic!("failed init must block activation: {:?}", view.activation);
        };
        assert!(reason.contains("fixture init failed"), "{reason}");
        assert!(!env.cache_dir("fixture-init-error").exists());

        store
            .retry_native_plugin("fixture-init-error")
            .expect("retry is accepted while the package is healthy");
        let retried = wait_error(&store, "fixture-init-error");
        assert!(retried.contains("fixture init failed"), "{retried}");
        store.refresh_plugins();
        assert!(matches!(
            store
                .installed_plugin("fixture-init-error")
                .expect("installed")
                .activation,
            PluginActivation::Blocked { .. }
        ));
        store.shutdown_plugins();
        assert!(env.data_dir("fixture-init-error").is_dir());
    }

    #[test]
    fn a_runtime_error_keeps_activation_active_and_retry_recreates_the_session() {
        let env = NativeEnv::new();
        env.install("fixture-error");
        let mut store = env.store_with("fixture-error");

        let message = wait_error(&store, "fixture-error");
        assert!(message.contains("fixture error"), "{message}");
        store.refresh_plugins();
        assert_eq!(
            store
                .installed_plugin("fixture-error")
                .expect("installed")
                .activation,
            PluginActivation::Active,
            "a runtime call failure is a page error, not an activation block"
        );
        let err = store
            .request_native_plugin_ui("fixture-error")
            .expect_err("error page");
        assert!(err.contains("fixture error"), "{err}");

        store.retry_native_plugin("fixture-error").expect("retry");
        let again = wait_error(&store, "fixture-error");
        assert!(again.contains("fixture error"), "{again}");
        store.shutdown_plugins();
    }

    #[test]
    fn disabling_upgrading_and_removing_a_native_plugin_stops_and_reloads_it() {
        let env = NativeEnv::new();
        env.install("fixture");
        let mut store = env.store_with("fixture");
        wait_ready(&store, "fixture");
        store
            .invoke_native_plugin("fixture", "increment", NativeActionValue::Null)
            .expect("increment");
        wait_for("incremented", || {
            let update = store.native_plugin_update("fixture")?;
            (find_display(&update.screen.blocks, "Count").as_deref() == Some("1")).then_some(())
        });

        store.set_plugin_enabled("fixture", false).expect("disable");
        assert_eq!(
            store
                .installed_plugin("fixture")
                .expect("installed")
                .activation,
            PluginActivation::Inactive
        );
        assert!(store.native_plugin_status("fixture").is_none());
        wait_for("cache cleared on disable", || {
            (!env.cache_dir("fixture").exists()).then_some(())
        });
        assert!(env.data_dir("fixture").is_dir());

        store
            .set_plugin_enabled("fixture", true)
            .expect("re-enable");
        let fresh = wait_ready(&store, "fixture");
        assert_eq!(
            find_display(&fresh.screen.blocks, "Count").as_deref(),
            Some("0"),
            "re-enabling starts a fresh session that resumes plugin state from disk"
        );

        store
            .invoke_native_plugin("fixture", "increment", NativeActionValue::Null)
            .expect("increment before upgrade");
        wait_for("incremented before upgrade", || {
            let update = store.native_plugin_update("fixture")?;
            (find_display(&update.screen.blocks, "Count").as_deref() == Some("1")).then_some(())
        });
        env.upgrade("fixture", "2.0.0");
        store.refresh_plugins();
        let upgraded = wait_ready(&store, "fixture");
        assert_eq!(
            store
                .installed_plugin("fixture")
                .expect("installed")
                .version(),
            "2.0.0"
        );
        assert_eq!(
            find_display(&upgraded.screen.blocks, "Count").as_deref(),
            Some("0")
        );
        assert!(env.cache_dir("fixture").is_dir());

        env.remove("fixture");
        store.refresh_plugins();
        assert!(store.installed_plugin("fixture").is_none());
        assert!(store.native_plugin_status("fixture").is_none());
        wait_for("cache cleared on removal", || {
            (!env.cache_dir("fixture").exists()).then_some(())
        });
        assert!(
            env.data_dir("fixture").is_dir(),
            "plugin data survives removal"
        );
        store.shutdown_plugins();
    }

    #[test]
    fn manifest_and_library_errors_block_activation() {
        let env = NativeEnv::new();
        env.write_package("bad-abi", "1.0.0", 2, true);
        let store = env.store();
        let view = store.installed_plugin("bad-abi").expect("installed");
        let PluginActivation::Blocked { reason } = &view.activation else {
            panic!("unsupported ABI must block: {:?}", view.activation);
        };
        assert!(reason.contains("abi_version"), "{reason}");
        assert!(view.package.requires.is_empty());
        assert!(store.native_plugin_status("bad-abi").is_none());

        let env = NativeEnv::new();
        env.write_package("missing-lib", "1.0.0", 1, false);
        let mut store = env.store();
        let view = store.installed_plugin("missing-lib").expect("installed");
        let PluginActivation::Blocked { reason } = &view.activation else {
            panic!("missing library must block: {:?}", view.activation);
        };
        assert!(reason.contains("library"), "{reason}");
        assert!(reason.contains("missing"), "{reason}");
        assert!(store.native_plugin_status("missing-lib").is_none());
        store.shutdown_plugins();
    }

    #[test]
    fn the_first_party_pomodoro_native_package_activates_without_an_app_dependency() {
        let env = NativeEnv::new();
        env.install("pomodoro");
        let mut store = env.store();

        let update = wait_ready(&store, "pomodoro");
        assert_eq!(
            find_display(&update.screen.blocks, "Count").as_deref(),
            Some("0")
        );
        let view = store.installed_plugin("pomodoro").expect("installed");
        assert!(view.package.requires.is_empty());
        assert_eq!(view.activation, PluginActivation::Active);
        assert!(store.pomodoro_active());
        assert!(store.plugin_session("pomodoro").is_none());

        store
            .set_plugin_enabled("pomodoro", false)
            .expect("disable");
        assert!(!store.pomodoro_active());
        wait_for("pomodoro cache cleared", || {
            (!env.cache_dir("pomodoro").exists()).then_some(())
        });
        store.set_plugin_enabled("pomodoro", true).expect("enable");
        wait_ready(&store, "pomodoro");
        assert!(store.pomodoro_active());
        store.shutdown_plugins();
    }

    #[test]
    fn native_effects_map_to_their_desktop_notice_shape() {
        let notify = NativeEffect::Notify {
            summary: "Warp Pomodoro: Work session complete".into(),
            body: "A short break is next.".into(),
            severity: NativeSeverity::Error,
        };
        let notice = desktop_notice_for(&notify).expect("notify maps to a desktop notice");
        assert_eq!(notice.severity, Severity::Error);
        assert_eq!(notice.summary, "Warp Pomodoro: Work session complete");
        assert_eq!(notice.body, "A short break is next.");
        assert_eq!(desktop_notice_for(&NativeEffect::Alert {}), None);
    }

    #[test]
    fn native_manifests_are_rejected_for_local_install() {
        let manifest = PluginManifest::parse(
            &json!({
                "schema_version": 1,
                "id": "native-example",
                "name": "Native",
                "version": "1.0.0",
                "library": {"linux": "lib/libnative.so", "windows": "lib/native.dll"},
                "abi_version": 1
            })
            .to_string(),
        )
        .expect("manifest");
        let err = manifest.validate_local_install().expect_err("local native");
        assert!(err.to_string().contains("native library"), "{err}");
    }
}
