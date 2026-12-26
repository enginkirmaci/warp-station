//! Headless probes for package-backed plugin activation: the shared package
//! registry is the source of installed plugins, Station's `plugins.enabled`
//! map is the source of activation, and managed sessions follow both.
//!
//! Every probe uses a scratch HOME, a scratch settings file and a scratch
//! package registry fixture. The plugin process is a tiny Rust fixture compiled
//! once per test run with the local `rustc`; no real Installer, network or
//! `~/.warp` is involved.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use warp_station::net::NetCommand;
use warp_station::store::Store;
use warp_station::store::plugins::plugin_runtime;
use warp_station::ui::window::MainWindow;
use warp_station_core::plugin::{PackageId, PluginActivation, RegistryState};
use warp_station_core::settings::SettingsService;
use warpui_kit_platform::packages::{PackageRecord, PackageRegistry, PackageSource};

/// Serializes the HOME-swapping probes against each other.
static HOME_LOCK: Mutex<()> = Mutex::new(());

const FIXTURE_SOURCE: &str =
    include_str!("../crates/warp-station-core/tests/support/plugin_fixture.rs");

/// Compile the test-only plugin process once per test run.
fn fixture_executable() -> &'static Path {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let base = option_env!("CARGO_TARGET_TMPDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("warp-station-app-tests"));
            let dir = base.join(format!("plugin-probe-fixture-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("create fixture build dir");
            let source = dir.join("plugin_fixture.rs");
            fs::write(&source, FIXTURE_SOURCE).expect("write fixture source");
            let binary = dir.join(format!("plugin-fixture{}", std::env::consts::EXE_SUFFIX));
            let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
            let output = StdCommand::new(rustc)
                .arg("--edition=2024")
                .arg(&source)
                .arg("-o")
                .arg(&binary)
                .output()
                .expect("run rustc to build the fixture plugin");
            assert!(
                output.status.success(),
                "fixture plugin failed to compile:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                binary.is_file(),
                "fixture binary missing at {}",
                binary.display()
            );
            binary
        })
        .as_path()
}

/// A scratch HOME with the env lock held for the whole probe. Tests set the
/// process-global HOME one at a time and never touch the developer's `~/.warp`.
struct ScratchHome {
    _guard: MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}

impl ScratchHome {
    fn new() -> Self {
        let guard = HOME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().expect("scratch home");
        // SAFETY: process-global env; serialized against the sibling probes.
        unsafe {
            std::env::set_var("HOME", dir.path());
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", dir.path());
            std::env::set_var("XDG_CONFIG_HOME", dir.path().join(".config"));
        }
        Self { _guard: guard, dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn plugin_path(&self, id: &str) -> PathBuf {
        self.path()
            .join(".warp")
            .join("station")
            .join("plugins")
            .join(id)
    }

    fn plugin_data_path(&self, id: &str) -> PathBuf {
        self.path()
            .join(".warp")
            .join("station")
            .join("plugin-data")
            .join(id)
    }

    fn starts(&self, id: &str) -> Vec<serde_json::Value> {
        read_jsonl(&self.plugin_data_path(id).join("starts.jsonl"))
    }

    fn registry(&self) -> PackageRegistry {
        // Through the shared API's live `~/.warp/packages.json` location.
        PackageRegistry::open()
    }
}

/// A store built over a scratch settings file and scratch package registry. The
/// net command receiver stays alive so sending a scan never logs a dropped
/// channel.
struct ProbeStore {
    store: Store,
    settings_path: PathBuf,
    _net_rx: async_channel::Receiver<NetCommand>,
}

impl ProbeStore {
    fn new(home: &ScratchHome, settings_json: &str) -> Self {
        let settings_path = home.path().join("settings.json");
        fs::write(&settings_path, settings_json).expect("write scratch settings");
        let settings = Arc::new(SettingsService::at(settings_path.clone()));
        let (net_tx, net_rx) = async_channel::unbounded();
        let store = Store::with_settings(net_tx, settings);
        Self {
            store,
            settings_path,
            _net_rx: net_rx,
        }
    }

    fn settings_json(&self) -> serde_json::Value {
        serde_json::from_str(
            &fs::read_to_string(&self.settings_path).expect("read scratch settings"),
        )
        .expect("scratch settings json")
    }
}

impl std::ops::Deref for ProbeStore {
    type Target = Store;

    fn deref(&self) -> &Self::Target {
        &self.store
    }
}

impl std::ops::DerefMut for ProbeStore {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.store
    }
}

fn platform_key() -> &'static str {
    if cfg!(windows) { "windows" } else { "linux" }
}

fn platform_name() -> &'static str {
    if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    }
}

fn relative_fixture_path() -> PathBuf {
    PathBuf::from("bin").join(format!("plugin-fixture{}", std::env::consts::EXE_SUFFIX))
}

fn relative_fixture_text() -> String {
    relative_fixture_path().to_string_lossy().replace('\\', "/")
}

fn read_jsonl(path: &Path) -> Vec<serde_json::Value> {
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    contents
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid fixture log line"))
        .collect()
}

fn write_manifest(
    dir: &Path,
    id: &str,
    name: &str,
    version: &str,
    requires: &[&str],
    executable: Option<&str>,
    window: bool,
) {
    let mut manifest = serde_json::json!({
        "schema_version": 1,
        "id": id,
        "name": name,
        "description": format!("{name} test plugin"),
        "version": version,
        "requires": requires,
        "window": window,
    });
    if let Some(executable) = executable {
        manifest["executable"] = serde_json::json!({ platform_key(): executable });
    }
    fs::create_dir_all(dir).expect("create package dir");
    fs::write(
        dir.join("plugin.json"),
        serde_json::to_string_pretty(&manifest).expect("encode manifest"),
    )
    .expect("write plugin.json");
}

fn copy_fixture_to(dest: &Path) -> PathBuf {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).expect("create fake executable parent");
    }
    fs::copy(fixture_executable(), dest).expect("copy fixture plugin");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = fs::metadata(dest).expect("fixture metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(dest, permissions).expect("chmod fixture plugin");
    }
    dest.to_path_buf()
}

fn plugin_record(
    home: &ScratchHome,
    id: &str,
    name: &str,
    version: &str,
    requires: &[&str],
) -> PackageRecord {
    let package_id = PackageId::plugin(id).expect("valid plugin id");
    let mut record = PackageRecord::new(
        package_id,
        name,
        version,
        platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    );
    record.install_dir = Some(home.plugin_path(id));
    record.requires = requires
        .iter()
        .map(|id| PackageId::parse(id).expect("valid requirement id"))
        .collect();
    record
}

fn app_record(id: &str) -> PackageRecord {
    PackageRecord::new(
        PackageId::parse(id).expect("valid app id"),
        "Required app",
        "1.0.0",
        platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    )
}

fn register(home: &ScratchHome, record: PackageRecord) {
    home.registry()
        .update(|file| {
            file.insert(record)?;
            Ok(())
        })
        .expect("register package record");
}

fn remove_package(home: &ScratchHome, id: &str) {
    let package_id = PackageId::parse(id).expect("valid package id");
    home.registry()
        .update(|file| {
            file.remove(&package_id);
            Ok(())
        })
        .expect("remove package record");
}

/// Write a healthy executable plugin package and its installed registry record.
fn install_executable_plugin(home: &ScratchHome, id: &str, requires: &[&str]) -> PathBuf {
    let dir = home.plugin_path(id);
    let executable = copy_fixture_to(&dir.join(relative_fixture_path()));
    let name = format!("Plugin {id}");
    write_manifest(
        &dir,
        id,
        &name,
        "1.0.0",
        requires,
        Some(&relative_fixture_text()),
        false,
    );
    let mut record = plugin_record(home, id, &name, "1.0.0", requires);
    record.executable = Some(executable.clone());
    record.files = vec![dir.join("plugin.json"), executable];
    register(home, record);
    dir
}

fn start_pids(home: &ScratchHome, id: &str) -> Vec<u64> {
    home.starts(id)
        .iter()
        .map(|start| start["pid"].as_u64().expect("start record has a pid"))
        .collect()
}

/// Wake a plugin session by asking for its view. This is what the rail/page's
/// first selection does in the real UI; activation itself never spawns.
fn start_plugin(store: &Store, id: &str) {
    let session = store
        .plugin_session(id)
        .unwrap_or_else(|| panic!("plugin {id} has a session"));
    let view = plugin_runtime()
        .block_on(session.ui())
        .expect("fixture plugin answers ui");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
}

#[cfg(unix)]
fn process_alive(pid: u64) -> bool {
    StdCommand::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(windows)]
fn process_alive(pid: u64) -> bool {
    let filter = format!("PID eq {pid}");
    let Ok(output) = StdCommand::new("tasklist")
        .args(["/FI", &filter, "/NH"])
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
}

#[cfg(not(any(unix, windows)))]
fn process_alive(_pid: u64) -> bool {
    false
}

fn wait_until_exited(pid: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) {
        assert!(
            Instant::now() < deadline,
            "plugin process {pid} was not stopped within 5s"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn installed_plugin_packages_come_from_the_shared_registry() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    assert_eq!(probe.plugin_registry_state(), &RegistryState::Ready);
    let plugins = probe.installed_plugins();
    assert_eq!(plugins.len(), 1);
    let plugin = &plugins[0];
    assert_eq!(plugin.id(), "focus-timer");
    assert_eq!(plugin.package_id().to_string(), "plugin:focus-timer");
    assert_eq!(plugin.name(), "Plugin focus-timer");
    assert_eq!(plugin.version(), "1.0.0");
    assert_eq!(plugin.package.description, "Plugin focus-timer test plugin");
    assert_eq!(plugin.package.package_dir, home.plugin_path("focus-timer"));
    assert_eq!(
        plugin.package.data_dir,
        home.plugin_data_path("focus-timer")
    );
    assert!(plugin.requires().is_empty());
    assert!(plugin.installed());
    assert!(!plugin.enabled, "a freshly installed package is passive");
    assert_eq!(plugin.activation, PluginActivation::Inactive);
    assert!(probe.installed_plugin("plugin:focus-timer").is_some());
    assert_eq!(
        probe.plugin_activation("focus-timer"),
        Some(PluginActivation::Inactive)
    );
    assert!(
        probe.plugin_session("focus-timer").is_none(),
        "passive packages own no process session"
    );
    assert!(
        !home.plugin_data_path("focus-timer").exists(),
        "reading the registry never creates data or starts a process"
    );
}

#[test]
fn a_missing_required_package_blocks_activation_until_installed() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &["app:warp-pomodoro"]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    let view = probe
        .installed_plugin("focus-timer")
        .expect("installed view");
    assert_eq!(
        view.requires(),
        &[PackageId::parse("app:warp-pomodoro").unwrap()]
    );
    let PluginActivation::Blocked { reason } = &view.activation else {
        panic!(
            "missing dependency must block activation, got {:?}",
            view.activation
        );
    };
    assert!(reason.contains("app:warp-pomodoro"), "{reason}");
    let err = probe
        .set_plugin_enabled("ghost-plugin", true)
        .expect_err("a package that is not installed cannot be enabled");
    assert!(err.contains("not installed"), "{err}");
    assert!(
        probe.settings().plugins.enabled.is_empty(),
        "neither rejected action writes an activation preference"
    );

    let err = probe
        .set_plugin_enabled("focus-timer", true)
        .expect_err("missing dependency rejects the switch");
    assert!(err.contains("app:warp-pomodoro"), "{err}");
    assert!(
        probe.settings().plugins.enabled.is_empty(),
        "a rejected enable writes no activation preference"
    );
    assert!(probe.plugin_session("focus-timer").is_none());
    assert!(home.starts("focus-timer").is_empty());

    // The Installer installs the required app package into the same registry.
    register(&home, app_record("app:warp-pomodoro"));
    assert!(
        probe.refresh_plugins(),
        "a new package changes the activation surface"
    );
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().activation,
        PluginActivation::Inactive
    );

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("dependencies are installed now");
    let view = probe.installed_plugin("focus-timer").unwrap();
    assert!(view.enabled);
    assert!(view.is_active());
    assert_eq!(view.activation, PluginActivation::Active);
    assert!(
        probe.plugin_session("focus-timer").is_some(),
        "an active executable plugin owns one reusable session"
    );
    assert!(
        home.starts("focus-timer").is_empty(),
        "enabling creates the session without spawning"
    );
    let saved = probe.settings_json();
    assert_eq!(saved["plugins"]["enabled"]["focus-timer"], true);
    assert!(
        saved["plugins"].get("installed").is_none(),
        "activation never creates a plugins.installed list"
    );

    probe
        .set_plugin_enabled("focus-timer", false)
        .expect("disable");
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().activation,
        PluginActivation::Inactive
    );
    assert!(probe.plugin_session("focus-timer").is_none());
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["focus-timer"],
        false
    );
}

#[test]
fn uninstalled_records_are_not_listed_or_activatable() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let package_id = PackageId::plugin("focus-timer").expect("plugin id");
    home.registry()
        .update(|file| {
            let mut record = file.record(&package_id).cloned().expect("installed record");
            record.installed = false;
            file.insert(record)?;
            Ok(())
        })
        .expect("mark the record uninstalled");
    let mut probe = ProbeStore::new(
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );

    assert!(
        probe.installed_plugins().is_empty(),
        "only records with installed=true are listed"
    );
    assert!(probe.installed_plugin("focus-timer").is_none());
    let err = probe
        .set_plugin_enabled("focus-timer", true)
        .expect_err("an uninstalled package cannot be enabled");
    assert!(err.contains("not installed"), "{err}");
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["focus-timer"],
        true,
        "the remembered preference is left inert, not deleted"
    );

    // Reinstalling the same package applies the remembered preference again.
    home.registry()
        .update(|file| {
            let mut record = file.record(&package_id).cloned().expect("record");
            record.installed = true;
            file.insert(record)?;
            Ok(())
        })
        .expect("mark the record installed again");
    assert!(probe.refresh_plugins());
    let view = probe
        .installed_plugin("focus-timer")
        .expect("installed again");
    assert!(view.enabled);
    assert_eq!(view.activation, PluginActivation::Active);
    assert!(probe.plugin_session("focus-timer").is_some());
    probe.shutdown_plugins();
}

#[test]
fn removing_an_active_package_stops_its_process_and_keeps_the_preference() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let starts = home.starts("focus-timer");
    assert_eq!(starts.len(), 1);
    let start = &starts[0];
    assert_eq!(start["plugin_id"], "focus-timer");
    assert_eq!(
        start["plugin_dir"],
        home.plugin_path("focus-timer")
            .to_string_lossy()
            .into_owned()
    );
    assert_eq!(
        start["data_dir"],
        home.plugin_data_path("focus-timer")
            .to_string_lossy()
            .into_owned()
    );
    let pid = start["pid"].as_u64().expect("pid");
    assert!(process_alive(pid), "fixture process is running");

    // Installer `packages off`: drop the record and the installed copy, keeping
    // Station's activation preference and the plugin's data.
    remove_package(&home, "plugin:focus-timer");
    fs::remove_dir_all(home.plugin_path("focus-timer")).expect("remove installed package");
    assert!(
        probe.refresh_plugins(),
        "removal changes the installed list"
    );
    assert!(probe.installed_plugins().is_empty());
    assert!(probe.installed_plugin("focus-timer").is_none());
    assert!(probe.plugin_session("focus-timer").is_none());
    wait_until_exited(pid);
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["focus-timer"],
        true,
        "the activation preference survives the package removal"
    );

    // Installer `packages on` again: the remembered preference applies again,
    // and nothing starts until the first request.
    install_executable_plugin(&home, "focus-timer", &[]);
    assert!(
        probe.refresh_plugins(),
        "reinstall changes the installed list"
    );
    let view = probe.installed_plugin("focus-timer").expect("reinstalled");
    assert!(view.enabled);
    assert_eq!(view.activation, PluginActivation::Active);
    assert!(probe.plugin_session("focus-timer").is_some());
    assert_eq!(
        start_pids(&home, "focus-timer").len(),
        1,
        "reinstall does not start a process on its own"
    );

    start_plugin(&probe, "focus-timer");
    let restarted = start_pids(&home, "focus-timer");
    assert_eq!(
        restarted.len(),
        2,
        "the next request starts the plugin again"
    );
    assert_ne!(restarted[1], pid);
    probe.shutdown_plugins();
    wait_until_exited(restarted[1]);
}

#[test]
fn disabling_stops_the_process_and_reenabling_starts_only_on_request() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let pid = start_pids(&home, "focus-timer")[0];

    probe
        .set_plugin_enabled("focus-timer", false)
        .expect("disable");
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().activation,
        PluginActivation::Inactive
    );
    assert!(probe.plugin_session("focus-timer").is_none());
    wait_until_exited(pid);
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["focus-timer"],
        false
    );

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("re-enable");
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().activation,
        PluginActivation::Active
    );
    assert_eq!(
        start_pids(&home, "focus-timer").len(),
        1,
        "enabling does not start a process"
    );
    start_plugin(&probe, "focus-timer");
    let pids = start_pids(&home, "focus-timer");
    assert_eq!(pids.len(), 2);
    probe.shutdown_plugins();
    wait_until_exited(pids[1]);
}

#[test]
fn refresh_keeps_one_session_until_the_package_version_changes() {
    let home = ScratchHome::new();
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    assert!(!probe.refresh_plugins(), "an empty registry starts settled");

    install_executable_plugin(&home, "focus-timer", &[]);
    assert!(
        probe.refresh_plugins(),
        "a package installed by Installer is picked up live"
    );
    let view = probe.installed_plugin("focus-timer").unwrap();
    assert!(!view.enabled, "Installer on never enables a package");
    assert_eq!(view.activation, PluginActivation::Inactive);
    assert_eq!(
        probe.settings_json(),
        serde_json::json!({"schema_version": 1}),
        "reading an Installer install never rewrites activation settings"
    );

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let pid = start_pids(&home, "focus-timer")[0];
    assert!(!probe.refresh_plugins(), "an unchanged registry is settled");
    assert!(!probe.refresh_plugins());
    assert!(probe.plugin_session("focus-timer").is_some());
    start_plugin(&probe, "focus-timer");
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![pid],
        "refreshes reuse the running session"
    );

    // Renaming at the same version changes the view without restarting.
    let dir = home.plugin_path("focus-timer");
    let executable = dir.join(relative_fixture_path());
    write_manifest(
        &dir,
        "focus-timer",
        "Focus Timer",
        "1.0.0",
        &[],
        Some(&relative_fixture_text()),
        false,
    );
    let mut record = plugin_record(&home, "focus-timer", "Focus Timer", "1.0.0", &[]);
    record.executable = Some(executable.clone());
    record.files = vec![dir.join("plugin.json"), executable.clone()];
    register(&home, record);
    assert!(probe.refresh_plugins());
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().name(),
        "Focus Timer"
    );
    start_plugin(&probe, "focus-timer");
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![pid],
        "a same-version metadata refresh keeps the session"
    );

    // Upgrading the package version stops the old process; the new version
    // starts only when it is next requested.
    write_manifest(
        &dir,
        "focus-timer",
        "Focus Timer",
        "1.1.0",
        &[],
        Some(&relative_fixture_text()),
        false,
    );
    let mut record = plugin_record(&home, "focus-timer", "Focus Timer", "1.1.0", &[]);
    record.executable = Some(executable.clone());
    record.files = vec![dir.join("plugin.json"), executable];
    register(&home, record);
    assert!(probe.refresh_plugins());
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().version(),
        "1.1.0"
    );
    wait_until_exited(pid);
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![pid],
        "the upgrade refresh stops the old process without starting the new one"
    );
    assert!(probe.plugin_session("focus-timer").is_some());
    start_plugin(&probe, "focus-timer");
    let pids = start_pids(&home, "focus-timer");
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[1], pid);
    probe.shutdown_plugins();
    wait_until_exited(pids[1]);
}

#[test]
fn an_enabled_plugin_behind_a_missing_requirement_is_deactivated_and_stopped() {
    let home = ScratchHome::new();
    register(&home, app_record("app:warp-pomodoro"));
    install_executable_plugin(&home, "focus-timer", &["app:warp-pomodoro"]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let pid = start_pids(&home, "focus-timer")[0];

    // The required app package disappears from the registry.
    remove_package(&home, "app:warp-pomodoro");
    assert!(probe.refresh_plugins(), "the dependency gate changes state");
    let view = probe.installed_plugin("focus-timer").unwrap();
    assert!(view.enabled, "the preference stays recorded");
    let PluginActivation::Blocked { reason } = &view.activation else {
        panic!(
            "missing requirement must block activation, got {:?}",
            view.activation
        );
    };
    assert!(reason.contains("app:warp-pomodoro"), "{reason}");
    assert!(probe.plugin_session("focus-timer").is_none());
    wait_until_exited(pid);

    // Reinstalling the requirement reactivates lazily.
    register(&home, app_record("app:warp-pomodoro"));
    assert!(probe.refresh_plugins());
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().activation,
        PluginActivation::Active
    );
    assert!(probe.plugin_session("focus-timer").is_some());
    assert_eq!(start_pids(&home, "focus-timer").len(), 1);
    start_plugin(&probe, "focus-timer");
    let pids = start_pids(&home, "focus-timer");
    assert_eq!(pids.len(), 2);
    probe.shutdown_plugins();
    wait_until_exited(pids[1]);
}

#[test]
fn an_unreadable_registry_is_typed_state_and_closes_activation() {
    let home = ScratchHome::new();
    let registry_path = home.path().join(".warp").join("packages.json");
    fs::create_dir_all(registry_path.parent().expect("registry dir")).expect("create .warp");
    fs::write(&registry_path, "{ this is not json").expect("write corrupt registry");
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    let RegistryState::Unreadable { message } = probe.plugin_registry_state() else {
        panic!("corrupt registry must be reported as unreadable");
    };
    assert!(message.contains("packages.json"), "{message}");
    assert!(
        probe.installed_plugins().is_empty(),
        "unreadable state lists no guessed installed plugins"
    );
    let err = probe
        .set_plugin_enabled("focus-timer", true)
        .expect_err("activation is closed while the registry is unreadable");
    assert!(err.contains("package registry is unreadable"), "{err}");
    assert!(probe.settings().plugins.enabled.is_empty());

    // Repair: removing the corrupt document lets the registry load (a missing
    // file is the empty current registry) and a fresh install shows up.
    fs::remove_file(&registry_path).expect("remove corrupt registry");
    install_executable_plugin(&home, "focus-timer", &[]);
    assert!(probe.refresh_plugins());
    assert_eq!(probe.plugin_registry_state(), &RegistryState::Ready);
    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("activation works again");
    assert_eq!(
        probe.installed_plugin("focus-timer").unwrap().activation,
        PluginActivation::Active
    );
    probe.shutdown_plugins();
}

#[test]
fn a_broken_manifest_stays_visible_with_a_reason_and_never_activates() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "good-plugin", &[]);
    let dir = home.plugin_path("broken-plugin");
    fs::create_dir_all(&dir).expect("create broken plugin folder");
    fs::write(
        dir.join("plugin.json"),
        r#"{"schema_version":1,"id":"broken-plugin"}"#,
    )
    .expect("write invalid manifest");
    let mut record = plugin_record(&home, "broken-plugin", "Broken Plugin", "0.9.0", &[]);
    record.install_dir = Some(dir.clone());
    record.files = vec![dir.join("plugin.json")];
    register(&home, record);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    let broken = probe
        .installed_plugin("broken-plugin")
        .expect("the record keeps the broken package listed");
    assert_eq!(
        broken.name(),
        "Broken Plugin",
        "record metadata is the readable fallback"
    );
    assert_eq!(broken.version(), "0.9.0");
    let PluginActivation::Blocked { reason } = &broken.activation else {
        panic!(
            "broken manifest must block activation, got {:?}",
            broken.activation
        );
    };
    assert!(reason.contains("plugin"), "{reason}");
    let err = probe
        .set_plugin_enabled("broken-plugin", true)
        .expect_err("broken manifest rejects activation");
    assert!(err.contains("plugin"), "{err}");
    assert!(probe.plugin_session("broken-plugin").is_none());

    // Other plugins keep working.
    probe
        .set_plugin_enabled("good-plugin", true)
        .expect("healthy sibling still activates");
    start_plugin(&probe, "good-plugin");
    let pid = start_pids(&home, "good-plugin")[0];
    assert!(process_alive(pid));
    probe.shutdown_plugins();
    wait_until_exited(pid);
}

#[test]
fn inconsistent_package_record_paths_fail_closed() {
    let home = ScratchHome::new();

    // Record points at a package folder outside ~/.warp/station/plugins/<id>.
    let wrong_dir = home.path().join("elsewhere").join("wrong-dir");
    let wrong_exe = copy_fixture_to(&wrong_dir.join(relative_fixture_path()));
    write_manifest(
        &wrong_dir,
        "wrong-dir",
        "Wrong Dir",
        "1.0.0",
        &[],
        Some(&relative_fixture_text()),
        false,
    );
    let mut record = plugin_record(&home, "wrong-dir", "Wrong Dir", "1.0.0", &[]);
    record.install_dir = Some(wrong_dir.clone());
    record.executable = Some(wrong_exe);
    register(&home, record);

    // Manifest executable is inside the package, record names another file.
    let dir = home.plugin_path("outside-exe");
    let inside = copy_fixture_to(&dir.join(relative_fixture_path()));
    write_manifest(
        &dir,
        "outside-exe",
        "Outside Exe",
        "1.0.0",
        &[],
        Some(&relative_fixture_text()),
        false,
    );
    let outside = copy_fixture_to(&home.path().join("elsewhere").join("outside-fixture"));
    let mut record = plugin_record(&home, "outside-exe", "Outside Exe", "1.0.0", &[]);
    record.install_dir = Some(dir.clone());
    record.executable = Some(outside);
    record.files = vec![dir.join("plugin.json"), inside];
    register(&home, record);

    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    for (id, expected) in [
        ("wrong-dir", "install folder"),
        ("outside-exe", "executable"),
    ] {
        let view = probe
            .installed_plugin(id)
            .unwrap_or_else(|| panic!("{id} is listed from its record"));
        let PluginActivation::Blocked { reason } = &view.activation else {
            panic!("{id} must fail closed, got {:?}", view.activation);
        };
        assert!(reason.contains(expected), "{id}: {reason}");
        let err = probe
            .set_plugin_enabled(id, true)
            .expect_err("inconsistent paths reject activation");
        assert!(err.contains(expected), "{id}: {err}");
        assert!(probe.plugin_session(id).is_none());
        assert!(home.starts(id).is_empty(), "{id} never starts a process");
    }
}

#[test]
fn an_app_backed_plugin_is_blocked_without_an_adapter_and_owns_no_session() {
    let home = ScratchHome::new();
    register(&home, app_record("app:warp-pomodoro"));
    let dir = home.plugin_path("pomodoro-adapter");
    write_manifest(
        &dir,
        "pomodoro-adapter",
        "Pomodoro Adapter",
        "1.0.0",
        &["app:warp-pomodoro"],
        None,
        true,
    );
    let mut record = plugin_record(
        &home,
        "pomodoro-adapter",
        "Pomodoro Adapter",
        "1.0.0",
        &["app:warp-pomodoro"],
    );
    record.install_dir = Some(dir.clone());
    // Tempt the layer with an executable path: an app-backed manifest must
    // ignore the record's executable and never start a process.
    record.executable = Some(copy_fixture_to(
        &home.path().join("elsewhere").join("tempting-fixture"),
    ));
    record.files = vec![dir.join("plugin.json")];
    register(&home, record);
    let mut probe = ProbeStore::new(
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"pomodoro-adapter":true}}}"#,
    );

    let view = probe
        .installed_plugin("pomodoro-adapter")
        .expect("app-backed plugin is installed");
    assert!(view.enabled, "a stored preference is preserved");
    assert!(view.package.app_backed);
    let PluginActivation::Blocked { reason } = &view.activation else {
        panic!(
            "app-backed plugin without an adapter must be blocked, got {:?}",
            view.activation
        );
    };
    assert!(
        reason.contains("app-backed") && reason.contains("adapter"),
        "{reason}"
    );
    assert!(
        probe.plugin_session("pomodoro-adapter").is_none(),
        "app-backed plugins never own a PluginSession"
    );
    assert!(
        !home.plugin_data_path("pomodoro-adapter").exists(),
        "nothing starts for an app-backed plugin"
    );
    let err = probe
        .set_plugin_enabled("pomodoro-adapter", true)
        .expect_err("no built-in adapter rejects activation");
    assert!(err.contains("adapter"), "{err}");

    probe
        .set_plugin_enabled("pomodoro-adapter", false)
        .expect("disable keeps the preference explicit");
    let view = probe.installed_plugin("pomodoro-adapter").unwrap();
    assert!(!view.enabled);
    assert!(
        view.activation.reason().is_some(),
        "the missing-adapter reason stays visible while disabled"
    );
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["pomodoro-adapter"],
        false
    );
}

#[test]
fn activation_writes_only_plugins_enabled_and_keeps_existing_settings() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let mut probe = ProbeStore::new(
        &home,
        r#"{
            "schema_version": 1,
            "pomodoro": {"enable_pomodoro": false, "later_pomodoro": 7},
            "plugins": {"installed": ["legacy-plugin"], "later_flag": true},
            "future_section": {"flag": true}
        }"#,
    );

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    let saved = probe.settings_json();
    assert_eq!(saved["schema_version"], 1);
    assert_eq!(saved["plugins"]["enabled"]["focus-timer"], true);
    assert_eq!(
        saved["plugins"]["later_flag"], true,
        "unknown settings fields survive the activation write"
    );
    assert_eq!(
        saved["plugins"]["installed"][0], "legacy-plugin",
        "the retired V1 list is carried through, never consulted"
    );
    assert_eq!(
        saved["pomodoro"]["enable_pomodoro"], false,
        "Task 15 still needs the old Pomodoro flag"
    );
    assert_eq!(saved["pomodoro"]["later_pomodoro"], 7);
    assert_eq!(saved["future_section"]["flag"], true);
    probe.shutdown_plugins();
}

#[gpui::test]
fn focus_and_the_beat_refresh_the_package_registry(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    let settings_path = home.path().join("settings.json");
    fs::write(&settings_path, r#"{"schema_version":1}"#).expect("write scratch settings");
    let settings = Arc::new(SettingsService::at(settings_path));
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_| Store::with_settings(net_tx, settings));
    assert!(cx.update_entity(&store, |s, _| s.installed_plugins().is_empty()));

    // The once-a-second beat picks up an Installer install without restart.
    install_executable_plugin(&home, "beat-plugin", &[]);
    cx.update_entity(&store, |s: &mut Store, cx| s.check_plugins(cx));
    assert!(
        cx.update_entity(&store, |s, _| s.installed_plugin("beat-plugin").is_some()),
        "the beat reads the registry"
    );

    // Regaining window focus refreshes too: the removed beat plugin goes and a
    // package installed while unfocused appears.
    remove_package(&home, "plugin:beat-plugin");
    fs::remove_dir_all(home.plugin_path("beat-plugin")).expect("remove beat plugin");
    cx.update_entity(&store, |s: &mut Store, cx| s.record_focus(false, cx));
    install_executable_plugin(&home, "focus-plugin", &[]);
    cx.update_entity(&store, |s: &mut Store, cx| s.record_focus(true, cx));
    assert!(
        cx.update_entity(&store, |s, _| {
            s.installed_plugin("focus-plugin").is_some()
                && s.installed_plugin("beat-plugin").is_none()
        }),
        "regaining focus reads the registry"
    );
}

#[gpui::test]
fn opening_settings_refreshes_the_package_registry(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let settings_path = home.path().join("settings.json");
    fs::write(&settings_path, r#"{"schema_version":1}"#).expect("write scratch settings");
    let settings = Arc::new(SettingsService::at(settings_path));
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_| Store::with_settings(net_tx, settings));
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // The app starts on Repositories; an Installer install lands while that
    // section is open and no beat runs in this probe.
    install_executable_plugin(&home, "settings-plugin", &[]);
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("settings-plugin")
            .is_none()),
        "the store has not refreshed yet"
    );

    let bounds = cx
        .debug_bounds("rail-settings")
        .expect("the rail carries Settings");
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("settings-plugin")
            .is_some()),
        "opening Settings reads the package registry"
    );
}
