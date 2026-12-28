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
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::Store;
use warp_station::store::plugins::{NativePluginStatus, plugin_runtime};
use warp_station::ui::window::MainWindow;
use warp_station_core::plugin::{
    NativeActionValue, NativeEffect, NativeScreenUpdate, PackageId, PluginActivation,
    PluginRuntimeKind, RegistryState,
};
use warp_station_core::settings::SettingsService;
use warpui_kit_platform::packages::{PackageKind, PackageRecord, PackageRegistry, PackageSource};

mod common;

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

    fn plugin_cache_path(&self, id: &str) -> PathBuf {
        self.path()
            .join(".warp")
            .join("station")
            .join("plugin-cache")
            .join(id)
    }

    fn install_native_fixture(&self, id: &str, name: &str, version: &str) -> PathBuf {
        common::install_native_plugin_package(
            self.path(),
            id,
            name,
            version,
            common::native_fixture_library(),
        )
    }

    fn starts(&self, id: &str) -> Vec<serde_json::Value> {
        read_jsonl(&self.plugin_data_path(id).join("starts.jsonl"))
    }

    fn requests(&self, id: &str) -> Vec<serde_json::Value> {
        read_jsonl(&self.plugin_data_path(id).join("requests.jsonl"))
    }

    fn ui_requests(&self, id: &str) -> usize {
        self.requests(id)
            .iter()
            .filter(|request| request["method"] == "ui")
            .count()
    }

    fn open_window_requests(&self, id: &str) -> usize {
        self.requests(id)
            .iter()
            .filter(|request| request["method"] == "open_window")
            .count()
    }

    fn invoked_actions(&self, id: &str) -> Vec<String> {
        self.requests(id)
            .iter()
            .filter(|request| request["method"] == "invoke")
            .filter_map(|request| request["params"]["action"].as_str())
            .map(str::to_string)
            .collect()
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

/// A local plugin source folder outside Station's install root: a real
/// manifest and (optionally) a fixture executable, the way a user hands one to
/// Add plugin.
fn local_plugin_source(
    home: &ScratchHome,
    id: &str,
    name: &str,
    version: &str,
    requires: &[&str],
) -> PathBuf {
    let dir = home.path().join("sources").join(id);
    copy_fixture_to(&dir.join(relative_fixture_path()));
    write_manifest(
        &dir,
        id,
        name,
        version,
        requires,
        Some(&relative_fixture_text()),
        false,
    );
    dir
}

/// A local app-backed plugin source: a manifest with requirements and no
/// executable, relying on a Station adapter that local plugins cannot use.
fn local_app_backed_source(home: &ScratchHome, id: &str, name: &str, requires: &[&str]) -> PathBuf {
    let dir = home.path().join("sources").join(id);
    write_manifest(&dir, id, name, "1.0.0", requires, None, false);
    dir
}

/// Make the settings file unwritable without changing what the service loaded:
/// a directory where the file was makes the atomic save fail on every platform.
fn break_settings_writes(path: &Path) {
    let _ = fs::remove_file(path);
    fs::create_dir_all(path).expect("settings write obstacle");
}

/// Write a healthy executable plugin package and its installed registry record.
fn install_executable_plugin(home: &ScratchHome, id: &str, requires: &[&str]) -> PathBuf {
    install_executable_plugin_with_window(home, id, requires, false)
}

fn install_executable_plugin_with_window(
    home: &ScratchHome,
    id: &str,
    requires: &[&str],
    window: bool,
) -> PathBuf {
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
        window,
    );
    let mut record = plugin_record(home, id, &name, "1.0.0", requires);
    record.executable = Some(executable.clone());
    record.files = vec![dir.join("plugin.json"), executable];
    register(home, record);
    dir
}

/// Rewrite an installed package's manifest and registry record in place, the
/// way an Installer upgrade or same-version replacement replaces a package.
fn rewrite_plugin_package(
    home: &ScratchHome,
    id: &str,
    name: &str,
    version: &str,
    requires: &[&str],
    window: bool,
) {
    let dir = home.plugin_path(id);
    let executable = dir.join(relative_fixture_path());
    write_manifest(
        &dir,
        id,
        name,
        version,
        requires,
        Some(&relative_fixture_text()),
        window,
    );
    let mut record = plugin_record(home, id, name, version, requires);
    record.executable = Some(executable.clone());
    record.files = vec![dir.join("plugin.json"), executable];
    register(home, record);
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

/// Tick the Store's once-a-second notices/host-effects drain. Window probes do
/// not run main.rs's beat timer, so the test drives the host queue itself.
fn tick_store(cx: &mut gpui::VisualTestContext, store: &gpui::Entity<Store>) {
    cx.update_entity(store, |s, cx| {
        s.tick_notices(cx);
    });
}

fn wait_accessible_label(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    needle: &str,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        pump_native(cx);
        tick_store(cx, store);
        draw(cx);
        if has_label_containing(cx, needle) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Scroll the native page body until `selector`'s center sits inside the
/// visible part of the pane, so probe clicks land on tall screens.
fn scroll_into_view(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    for _ in 0..16 {
        let Some(bounds) = cx.debug_bounds(selector) else {
            draw(cx);
            continue;
        };
        let viewport = cx.update(|window, _| window.viewport_size());
        let y = bounds.center().y;
        if y > gpui::px(20.) && y < viewport.height - gpui::px(40.) {
            return;
        }
        let delta = if y >= viewport.height - gpui::px(40.) {
            gpui::px(-240.)
        } else {
            gpui::px(240.)
        };
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(viewport.width * 0.7, viewport.height / 2.),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), delta)),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        draw(cx);
    }
    panic!("could not scroll {selector} into view");
}

fn click_in_scrolling(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    scroll_into_view(cx, selector);
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

fn replace_native_input(cx: &mut gpui::VisualTestContext, selector: &'static str, text: &str) {
    scroll_into_view(cx, selector);
    let bounds = wait_native_bounds(cx, selector);
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input(text);
    draw(cx);
}

fn focus_native_input(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    scroll_into_view(cx, selector);
    let bounds = wait_native_bounds(cx, selector);
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

fn wait_store_log(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    id: &str,
    needle: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        pump_native(cx);
        let found = cx.update_entity(store, |s, _| {
            s.native_plugin_update(id)
                .map(|update| {
                    common::native_log_lines(&update.screen)
                        .iter()
                        .any(|line| line.starts_with(needle))
                })
                .unwrap_or(false)
        });
        if found {
            return;
        }
        if Instant::now() >= deadline {
            let logs = cx.update_entity(store, |s, _| {
                s.native_plugin_update(id)
                    .map(|update| common::native_log_lines(&update.screen))
            });
            panic!("timed out waiting for {id} log {needle:?}; logs: {logs:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn store_log(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    id: &str,
) -> Vec<String> {
    let update = cx
        .update_entity(store, |s, _| s.native_plugin_update(id))
        .expect("native screen update");
    common::native_log_lines(&update.screen)
}

fn diagram_rects(screen: &warp_station_core::plugin::NativeScreen) -> Option<usize> {
    screen.blocks.iter().find_map(|block| match block {
        warp_station_core::plugin::NativeBlock::Diagram { rects, .. } => Some(rects.len()),
        _ => None,
    })
}

fn wait_net_command(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    rx: &mut async_channel::Receiver<NetCommand>,
    mut matches: impl FnMut(&NetCommand) -> bool,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        pump_native(cx);
        tick_store(cx, store);
        while let Ok(command) = rx.try_recv() {
            if matches(&command) {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// One package's `fixture-mode` file selects the view its fake process sends.
fn set_fixture_mode(home: &ScratchHome, id: &str, mode: &str) {
    fs::write(home.plugin_path(id).join("fixture-mode"), mode).expect("write fixture mode");
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// Open a scratch-window probe over the scratch package registry and settings.
fn open_probe_window<'a>(
    cx: &'a mut TestAppContext,
    home: &ScratchHome,
    settings_json: &str,
) -> (
    gpui::Entity<Store>,
    async_channel::Receiver<NetCommand>,
    &'a mut gpui::VisualTestContext,
) {
    let settings_path = home.path().join("settings.json");
    fs::write(&settings_path, settings_json).expect("write scratch settings");
    let settings = Arc::new(SettingsService::at(settings_path));
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_| Store::with_settings(net_tx, settings));
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    draw(cx);
    (store, net_rx, cx)
}

fn click_in(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

/// A per-test dynamic selector for the UI helpers that take `&'static str`.
fn leaked(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

/// Press a control without draining the executor afterward, so a probe can see
/// the busy state of a request that is still in flight.
fn press_without_waiting(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    let position = bounds.center();
    let modifiers = gpui::Modifiers::default();
    cx.update(|window, cx| {
        use gpui::InputEvent as _;
        window.dispatch_event(
            gpui::MouseDownEvent {
                position,
                modifiers,
                button: gpui::MouseButton::Left,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui::MouseUpEvent {
                position,
                modifiers,
                button: gpui::MouseButton::Left,
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
    });
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn page_labels(cx: &mut gpui::VisualTestContext) -> Vec<String> {
    use gpui_kit::test::TestQueryExt as _;
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_string))
            .collect()
    })
}

fn has_label(cx: &mut gpui::VisualTestContext, label: &str) -> bool {
    page_labels(cx).iter().any(|candidate| candidate == label)
}

fn has_label_containing(cx: &mut gpui::VisualTestContext, needle: &str) -> bool {
    page_labels(cx)
        .iter()
        .any(|candidate| candidate.contains(needle))
}

fn has_role_label(cx: &mut gpui::VisualTestContext, role: gpui::Role, label: &str) -> bool {
    use gpui_kit::test::TestQueryExt as _;
    cx.update(|window, _| {
        window
            .find_all_by_role(role)
            .iter()
            .any(|element| element.label() == Some(label))
    })
}

fn wait_for_label(cx: &mut gpui::VisualTestContext, label: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        draw(cx);
        if has_label(cx, label) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_bounds(
    cx: &mut gpui::VisualTestContext,
    selector: &'static str,
) -> gpui::Bounds<gpui::Pixels> {
    wait_for_bounds_for(cx, selector, Duration::from_secs(5))
}

fn wait_for_bounds_for(
    cx: &mut gpui::VisualTestContext,
    selector: &'static str,
    timeout: Duration,
) -> gpui::Bounds<gpui::Pixels> {
    let deadline = Instant::now() + timeout;
    loop {
        draw(cx);
        if let Some(bounds) = cx.debug_bounds(selector) {
            return bounds;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {selector}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_native_ready(store: &Store, id: &str) -> NativeScreenUpdate {
    common::wait_until(Duration::from_secs(5), || {
        if !matches!(
            store.native_plugin_status(id),
            Some(NativePluginStatus::Ready)
        ) {
            return None;
        }
        store.native_plugin_update(id)
    })
}

fn wait_native_error(store: &Store, id: &str) -> String {
    common::wait_until(Duration::from_secs(5), || {
        match store.native_plugin_status(id)? {
            NativePluginStatus::Error { message } => Some(message),
            _ => None,
        }
    })
}

fn wait_native_label(cx: &mut gpui::VisualTestContext, label: &str) -> bool {
    common::wait_until(Duration::from_secs(5), || {
        pump_native(cx);
        has_label_containing(cx, label).then_some(true)
    })
}

fn set_native_field(cx: &mut gpui::VisualTestContext, selector: &'static str, text: &str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input(text);
    cx.simulate_keystrokes("enter");
    draw(cx);
}

fn wait_for_store<T>(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    mut check: impl FnMut(&Store) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        pump_native(cx);
        if let Some(value) = cx.update_entity(store, |s, _| check(s)) {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for store state"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Advance the GPUI test clock enough for the native page's one-second poll
/// to run and repaint from the Store's latest generation.
fn pump_native(cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(1100));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn wait_native_bounds(
    cx: &mut gpui::VisualTestContext,
    selector: &'static str,
) -> gpui::Bounds<gpui::Pixels> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        pump_native(cx);
        if let Some(bounds) = cx.debug_bounds(selector) {
            return bounds;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for native page selector {selector}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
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
    install_executable_plugin(&home, "focus-timer", &["app:companion"]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    let view = probe
        .installed_plugin("focus-timer")
        .expect("installed view");
    assert_eq!(
        view.requires(),
        &[PackageId::parse("app:companion").unwrap()]
    );
    let PluginActivation::Blocked { reason } = &view.activation else {
        panic!(
            "missing dependency must block activation, got {:?}",
            view.activation
        );
    };
    assert!(reason.contains("app:companion"), "{reason}");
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
    assert!(err.contains("app:companion"), "{err}");
    assert!(
        probe.settings().plugins.enabled.is_empty(),
        "a rejected enable writes no activation preference"
    );
    assert!(probe.plugin_session("focus-timer").is_none());
    assert!(home.starts("focus-timer").is_empty());

    // The Installer installs the required app package into the same registry.
    register(&home, app_record("app:companion"));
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
    register(&home, app_record("app:companion"));
    install_executable_plugin(&home, "focus-timer", &["app:companion"]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let pid = start_pids(&home, "focus-timer")[0];

    // The required app package disappears from the registry.
    remove_package(&home, "app:companion");
    assert!(probe.refresh_plugins(), "the dependency gate changes state");
    let view = probe.installed_plugin("focus-timer").unwrap();
    assert!(view.enabled, "the preference stays recorded");
    let PluginActivation::Blocked { reason } = &view.activation else {
        panic!(
            "missing requirement must block activation, got {:?}",
            view.activation
        );
    };
    assert!(reason.contains("app:companion"), "{reason}");
    assert!(probe.plugin_session("focus-timer").is_none());
    wait_until_exited(pid);

    // Reinstalling the requirement reactivates lazily.
    register(&home, app_record("app:companion"));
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
    register(&home, app_record("app:companion"));
    let dir = home.plugin_path("pomodoro-adapter");
    write_manifest(
        &dir,
        "pomodoro-adapter",
        "Pomodoro Adapter",
        "1.0.0",
        &["app:companion"],
        None,
        true,
    );
    let mut record = plugin_record(
        &home,
        "pomodoro-adapter",
        "Pomodoro Adapter",
        "1.0.0",
        &["app:companion"],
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
fn first_party_pomodoro_activates_as_a_native_package_without_an_app() {
    let home = ScratchHome::new();
    home.install_native_fixture("pomodoro", "Pomodoro", "1.0.0");
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    let view = probe
        .installed_plugin("pomodoro")
        .expect("the native Pomodoro package is installed");
    assert_eq!(view.package.runtime, PluginRuntimeKind::NativeLibrary);
    assert!(!view.package.app_backed, "the manifest carries a library");
    assert!(view.requires().is_empty(), "the native plugin needs no app");
    assert!(
        view.enabled,
        "the first-party plugin falls back to the V1 default on"
    );
    assert_eq!(
        view.activation,
        PluginActivation::Active,
        "the installed native package is activatable on its own"
    );
    assert!(
        probe.plugin_session("pomodoro").is_none(),
        "a native plugin never owns the process PluginSession"
    );
    let update = wait_native_ready(&probe, "pomodoro");
    assert_eq!(
        common::native_display_value(&update.screen, "Count").as_deref(),
        Some("0")
    );
    assert!(
        home.plugin_data_path("pomodoro").is_dir(),
        "the native session receives and creates its private data folder"
    );
    assert!(
        home.plugin_cache_path("pomodoro").is_dir(),
        "the library is loaded from the private cache copy"
    );

    // The explicit choices are stored in plugins.enabled and stop/reload the
    // native session just like a process plugin.
    probe
        .set_plugin_enabled("pomodoro", false)
        .expect("disable");
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["pomodoro"],
        false
    );
    assert_eq!(
        probe.installed_plugin("pomodoro").unwrap().activation,
        PluginActivation::Inactive
    );
    assert!(probe.native_plugin_status("pomodoro").is_none());
    common::wait_until(Duration::from_secs(5), || {
        (!home.plugin_cache_path("pomodoro").exists()).then_some(())
    });
    assert!(
        home.plugin_data_path("pomodoro").is_dir(),
        "disabling keeps the plugin data"
    );
    probe.set_plugin_enabled("pomodoro", true).expect("enable");
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["pomodoro"],
        true
    );
    assert_eq!(
        probe.installed_plugin("pomodoro").unwrap().activation,
        PluginActivation::Active
    );
    let fresh = wait_native_ready(&probe, "pomodoro");
    assert_eq!(
        common::native_display_value(&fresh.screen, "Count").as_deref(),
        Some("0")
    );
    assert!(
        probe.plugin_session("pomodoro").is_none(),
        "re-enabling still owns no process session"
    );
    probe.shutdown_plugins();
}

#[test]
fn first_party_pomodoro_activation_is_blocked_when_its_library_is_unusable() {
    let home = ScratchHome::new();
    let dir = home.install_native_fixture("pomodoro", "Pomodoro", "1.0.0");
    fs::remove_file(dir.join("lib").join(format!(
        "{}warp_native_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )))
    .expect("remove the installed native library");
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    let view = probe.installed_plugin("pomodoro").expect("installed");
    assert!(view.enabled, "the first-party plugin defaults on");
    let PluginActivation::Blocked { reason } = &view.activation else {
        panic!(
            "the unusable native package must block activation, got {:?}",
            view.activation
        );
    };
    assert!(
        reason.contains("library") && reason.contains("missing"),
        "{reason}"
    );
    assert!(
        probe.plugin_session("pomodoro").is_none(),
        "a blocked native plugin owns no process session"
    );
    assert!(probe.native_plugin_status("pomodoro").is_none());
    let err = probe
        .set_plugin_enabled("pomodoro", true)
        .expect_err("the missing library rejects activation");
    assert!(err.contains("library"), "{err}");
    assert!(
        probe.settings_json()["plugins"]
            .get("enabled")
            .and_then(|enabled| enabled.get("pomodoro"))
            .is_none(),
        "a rejected enable writes no activation entry"
    );
    assert!(!home.plugin_data_path("pomodoro").exists());
    assert!(!home.plugin_cache_path("pomodoro").exists());

    // The Installer restores the package contents; the default-on preference
    // activates the native session without a process or app package.
    home.install_native_fixture("pomodoro", "Pomodoro", "1.0.0");
    assert!(probe.refresh_plugins());
    let view = probe.installed_plugin("pomodoro").unwrap();
    assert_eq!(view.activation, PluginActivation::Active);
    assert!(probe.plugin_session("pomodoro").is_none());
    wait_native_ready(&probe, "pomodoro");
    assert!(home.plugin_data_path("pomodoro").is_dir());
    probe.shutdown_plugins();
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
        "the legacy Pomodoro flag survives activation writes"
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

#[gpui::test]
fn the_rail_lists_only_active_installed_plugins_in_order(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_native_fixture("pomodoro", "Pomodoro", "1.0.0");
    install_executable_plugin(&home, "alpha", &[]);
    install_executable_plugin(&home, "beta", &[]);
    install_executable_plugin(&home, "inactive", &[]);
    install_executable_plugin(&home, "broken", &["app:missing-app"]);
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (_store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{
            "schema_version": 1,
            "plugins": {"enabled": {
                "alpha": true,
                "beta": true,
                "inactive": false,
                "broken": true
            }}
        }"#,
    );
    draw(cx);
    draw(cx);

    wait_for_bounds(cx, "rail-pomodoro");
    assert!(
        cx.debug_bounds("rail-plugin-alpha").is_some(),
        "an installed, enabled plugin gets a rail entry"
    );
    assert!(cx.debug_bounds("rail-plugin-beta").is_some());
    assert!(
        cx.debug_bounds("rail-plugin-inactive").is_none(),
        "a disabled plugin has no rail entry"
    );
    assert!(
        cx.debug_bounds("rail-plugin-broken").is_none(),
        "a blocked plugin has no rail entry"
    );
    assert!(
        cx.debug_bounds("rail-plugin-pomodoro").is_none(),
        "the first-party Pomodoro has no generic plugin rail entry"
    );

    let summary = cx.debug_bounds("rail-summary").expect("the Summary item");
    let pomodoro = cx.debug_bounds("rail-pomodoro").expect("the Pomodoro item");
    let alpha = cx.debug_bounds("rail-plugin-alpha").expect("alpha's item");
    let beta = cx.debug_bounds("rail-plugin-beta").expect("beta's item");
    let tools = cx.debug_bounds("rail-tools").expect("the Tools item");
    assert!(
        summary.origin.y < pomodoro.origin.y,
        "Pomodoro {pomodoro:?} sits below Summary {summary:?}"
    );
    assert!(
        pomodoro.origin.y < alpha.origin.y,
        "an active plugin {alpha:?} sits below Pomodoro {pomodoro:?}"
    );
    assert!(
        alpha.origin.y < beta.origin.y,
        "active plugins keep the Store's dependency order: alpha {alpha:?}, beta {beta:?}"
    );
    assert!(
        beta.origin.y < tools.origin.y,
        "active plugins sit above Tools {tools:?}"
    );
    assert_eq!(alpha.origin.x, summary.origin.x, "the rail is one column");
    assert!(
        has_label(cx, "Plugin alpha"),
        "the rail entry carries the plugin's accessible name: {:?}",
        page_labels(cx)
    );
    assert!(has_label(cx, "Plugin beta"));
}

#[gpui::test]
fn active_plugins_take_the_rail_position_when_pomodoro_is_off(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_native_fixture("pomodoro", "Pomodoro", "1.0.0");
    install_executable_plugin(&home, "alpha", &[]);
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (_store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{
            "schema_version": 1,
            "pomodoro": {"enable_pomodoro": false},
            "plugins": {"enabled": {"alpha": true}}
        }"#,
    );
    draw(cx);
    draw(cx);

    assert!(
        cx.debug_bounds("rail-pomodoro").is_none(),
        "the saved-off Pomodoro keeps its rail item hidden"
    );
    let summary = cx.debug_bounds("rail-summary").expect("the Summary item");
    let alpha = cx.debug_bounds("rail-plugin-alpha").expect("alpha's item");
    let tools = cx.debug_bounds("rail-tools").expect("the Tools item");
    assert!(
        summary.origin.y < alpha.origin.y && alpha.origin.y < tools.origin.y,
        "an active plugin still sits between Summary and Tools"
    );
}

#[gpui::test]
fn opening_a_plugin_page_shows_loading_then_the_view(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    assert!(
        home.starts("focus-timer").is_empty(),
        "an enabled plugin does not start before its rail entry is selected"
    );

    // Press the rail entry without draining the executor: the page's first
    // `ui` request is still pending, so the loading state is what draws.
    press_without_waiting(cx, "rail-plugin-focus-timer");
    assert!(cx.debug_bounds("plugin-page").is_some(), "the page opens");
    assert!(
        cx.debug_bounds("plugin-loading").is_some(),
        "the page shows Loading before the first answer"
    );
    assert!(cx.debug_bounds("plugin-status-2").is_none());

    draw(cx);
    wait_for_bounds(cx, "plugin-status-2");
    assert!(
        cx.debug_bounds("plugin-loading").is_none(),
        "the loading state leaves once the view lands"
    );
    assert_eq!(
        home.starts("focus-timer").len(),
        1,
        "the first selection starts exactly one process"
    );
    assert!(home.ui_requests("focus-timer") >= 1);
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn selecting_a_plugin_starts_once_and_scopes_the_page(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "alpha", &[]);
    install_executable_plugin(&home, "beta", &[]);
    set_fixture_mode(&home, "alpha", "rich-view");
    set_fixture_mode(&home, "beta", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"alpha":true,"beta":true}}}"#,
    );
    draw(cx);
    assert!(
        home.starts("alpha").is_empty() && home.starts("beta").is_empty(),
        "activation never starts a plugin process"
    );

    click_in(cx, "rail-plugin-alpha");
    wait_for_bounds(cx, "plugin-title-alpha");
    assert_eq!(
        home.starts("alpha").len(),
        1,
        "the first selection starts one process"
    );
    assert!(
        home.starts("beta").is_empty(),
        "another active plugin stays idle"
    );
    assert!(cx.debug_bounds("plugin-title-beta").is_none());

    let first_alpha_ui = home.ui_requests("alpha");
    click_in(cx, "rail-plugin-alpha");
    draw(cx);
    assert_eq!(
        home.starts("alpha").len(),
        1,
        "selecting the same plugin again starts no second process"
    );

    click_in(cx, "rail-summary");
    draw(cx);
    assert!(cx.debug_bounds("plugin-page").is_none());
    click_in(cx, "rail-plugin-alpha");
    wait_for_bounds(cx, "plugin-title-alpha");
    assert_eq!(
        home.starts("alpha").len(),
        1,
        "returning to the plugin reuses its process"
    );
    assert!(
        home.ui_requests("alpha") > first_alpha_ui,
        "reopening asks for a fresh view on the same process"
    );

    click_in(cx, "rail-plugin-beta");
    wait_for_bounds(cx, "plugin-title-beta");
    assert!(
        cx.debug_bounds("plugin-title-alpha").is_none(),
        "the page is scoped to the selected plugin"
    );
    assert_eq!(home.starts("beta").len(), 1);
    assert_eq!(home.starts("alpha").len(), 1);

    click_in(cx, "rail-plugin-alpha");
    wait_for_bounds(cx, "plugin-title-alpha");
    assert_eq!(
        home.starts("alpha").len(),
        1,
        "switching back reuses alpha's single process"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn plugin_page_renders_blocks_and_invokes_rows_and_actions(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-block-markdown-0");

    let markdown = cx
        .debug_bounds("plugin-block-markdown-0")
        .expect("the markdown block");
    let list = cx
        .debug_bounds("plugin-block-list-1")
        .expect("the list block");
    let status = cx
        .debug_bounds("plugin-status-2")
        .expect("the status block");
    let actions = cx
        .debug_bounds("plugin-block-actions-3")
        .expect("the actions block");
    assert!(
        markdown.origin.y < list.origin.y,
        "blocks render in view order"
    );
    assert!(list.origin.y < status.origin.y);
    assert!(status.origin.y < actions.origin.y);

    cx.debug_bounds("plugin-list-row-1-0")
        .expect("the row carrying an action");
    cx.debug_bounds("plugin-list-row-1-1")
        .expect("the plain row");
    cx.debug_bounds("plugin-action-3-start")
        .expect("the primary action");
    cx.debug_bounds("plugin-action-3-slow")
        .expect("the secondary action");
    cx.debug_bounds("plugin-action-3-disabled")
        .expect("the disabled action");

    assert!(has_label(cx, "Row action"), "{:?}", page_labels(cx));
    assert!(has_label(cx, "Plain row"));
    assert!(
        has_label(cx, "fixture idle"),
        "the status label is exposed: {:?}",
        page_labels(cx)
    );
    assert!(
        has_label(cx, "Plugin focus-timer"),
        "the manifest name is the accessible rail/page name: {:?}",
        page_labels(cx)
    );

    click_in(cx, "plugin-list-row-1-0");
    assert_eq!(
        home.invoked_actions("focus-timer"),
        vec!["row-action".to_string()],
        "a row carrying an action sends invoke"
    );
    assert!(
        wait_for_label(cx, "action row-action #1"),
        "the returned view replaces the page: {:?}",
        page_labels(cx)
    );

    click_in(cx, "plugin-action-3-start");
    assert_eq!(
        home.invoked_actions("focus-timer"),
        vec!["row-action".to_string(), "start".to_string()],
        "an action button sends invoke"
    );
    assert!(
        wait_for_label(cx, "action start #2"),
        "the returned view replaces the page: {:?}",
        page_labels(cx)
    );

    click_in(cx, "plugin-action-3-disabled");
    assert_eq!(
        home.invoked_actions("focus-timer").len(),
        2,
        "a plugin-disabled action sends nothing"
    );
    assert!(has_label(cx, "action start #2"));
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn action_controls_are_busy_and_ignore_clicks_while_in_flight(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-action-3-slow");
    let ui_before = home.ui_requests("focus-timer");
    assert!(
        has_role_label(cx, gpui::Role::Button, "Row action"),
        "an idle action row is exposed as a button"
    );

    press_without_waiting(cx, "plugin-action-3-slow");
    assert!(
        cx.debug_bounds("plugin-busy").is_some(),
        "the page names the in-flight action"
    );
    assert!(
        !has_role_label(cx, gpui::Role::Button, "Row action"),
        "a busy action row is no longer exposed as an enabled button"
    );
    assert!(
        has_role_label(cx, gpui::Role::Label, "Row action"),
        "the busy row stays readable as plain content"
    );
    assert!(
        home.invoked_actions("focus-timer").is_empty(),
        "the slow request has not finished yet"
    );

    // Every control is busy while the request is in flight: this press is
    // ignored instead of queueing a second invoke.
    press_without_waiting(cx, "plugin-action-3-start");
    cx.run_until_parked();
    draw(cx);
    assert!(
        wait_for_label(cx, "action slow #1"),
        "the slow view lands: {:?}",
        page_labels(cx)
    );
    assert_eq!(
        home.invoked_actions("focus-timer"),
        vec!["slow".to_string()],
        "the second press sent nothing while the first was in flight"
    );
    assert!(
        cx.debug_bounds("plugin-busy").is_none(),
        "the busy state clears when the view lands"
    );
    assert!(
        has_role_label(cx, gpui::Role::Button, "Row action"),
        "the action row becomes a button again once the view lands"
    );
    assert_eq!(
        home.ui_requests("focus-timer"),
        ui_before,
        "the action triggered invoke, not a poll"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn plugin_polling_runs_once_a_second_only_while_visible(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-status-2");
    let initial = home.ui_requests("focus-timer");
    assert_eq!(initial, 1, "opening the page asks once at once");

    cx.executor().advance_clock(Duration::from_millis(999));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        initial,
        "no lap runs before the second is up"
    );
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        initial + 1,
        "one poll lap runs after one second"
    );

    cx.deactivate_window();
    draw(cx);
    let parked = home.ui_requests("focus-timer");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        parked,
        "an unfocused window makes no poll laps"
    );
    assert!(
        cx.debug_bounds("plugin-status-2").is_some(),
        "the last known view stays on screen"
    );

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    draw(cx);
    assert!(
        home.ui_requests("focus-timer") > parked,
        "reactivation resumes the poll at once"
    );

    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    draw(cx);
    let hidden = home.ui_requests("focus-timer");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        hidden,
        "a hidden window makes no poll laps"
    );
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    draw(cx);
    assert!(
        home.ui_requests("focus-timer") > hidden,
        "becoming visible again resumes the poll"
    );

    click_in(cx, "rail-summary");
    draw(cx);
    let left = home.ui_requests("focus-timer");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        left,
        "a hidden plugin section makes no poll laps"
    );
    assert!(cx.debug_bounds("plugin-page").is_none());

    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-status-2");
    assert!(
        home.ui_requests("focus-timer") > left,
        "reopening the section asks at once"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn plugin_page_distinguishes_empty_and_error_states(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "empty-plugin", &[]);
    install_executable_plugin(&home, "bad-plugin", &[]);
    set_fixture_mode(&home, "empty-plugin", "empty-view");
    set_fixture_mode(&home, "bad-plugin", "bad-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"empty-plugin":true,"bad-plugin":true}}}"#,
    );
    draw(cx);

    click_in(cx, "rail-plugin-empty-plugin");
    wait_for_bounds(cx, "plugin-empty");
    assert!(cx.debug_bounds("plugin-loading").is_none());
    assert!(cx.debug_bounds("plugin-error").is_none());
    assert!(cx.debug_bounds("plugin-status-0").is_none());
    assert!(cx.debug_bounds("plugin-block-markdown-0").is_none());

    click_in(cx, "rail-plugin-bad-plugin");
    wait_for_bounds(cx, "plugin-error");
    assert!(cx.debug_bounds("plugin-loading").is_none());
    assert!(cx.debug_bounds("plugin-empty").is_none());
    assert!(
        cx.debug_bounds("plugin-block-markdown-0").is_none(),
        "a rejected view renders no partial block"
    );
    assert!(
        has_label_containing(cx, "invalid plugin view"),
        "the error message names the invalid view: {:?}",
        page_labels(cx)
    );

    let failed = home.ui_requests("bad-plugin");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("bad-plugin"),
        failed,
        "an error page does not poll in a restart loop"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn deactivating_the_selected_plugin_removes_its_rail_entry_and_falls_back(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-status-2");
    let pid = start_pids(&home, "focus-timer")[0];

    cx.update_entity(&store, |s, cx| {
        s.set_plugin_enabled("focus-timer", false)
            .expect("disable the plugin");
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-plugin-focus-timer").is_none(),
        "a disabled plugin leaves the rail"
    );
    assert!(
        cx.debug_bounds("plugin-page").is_none(),
        "the selected plugin page falls back"
    );
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "a disabled selected plugin falls back to Repos"
    );
    wait_until_exited(pid);

    let stopped = home.ui_requests("focus-timer");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        stopped,
        "the hidden page stops polling"
    );

    // Re-enabling restores the rail without starting a process; only the next
    // explicit selection starts one again.
    cx.update_entity(&store, |s, cx| {
        s.set_plugin_enabled("focus-timer", true)
            .expect("re-enable");
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-plugin-focus-timer").is_some(),
        "re-enabling restores the rail entry"
    );
    assert!(
        cx.debug_bounds("plugin-page").is_none(),
        "no page is shown until the plugin is selected again"
    );
    assert_eq!(
        start_pids(&home, "focus-timer").len(),
        1,
        "re-enabling starts no process"
    );
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-status-2");
    let restarted = start_pids(&home, "focus-timer");
    assert_eq!(
        restarted.len(),
        2,
        "the next selection starts the one new process"
    );
    assert!(process_alive(restarted[1]));
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
    wait_until_exited(restarted[1]);
}

#[test]
fn a_stale_session_clone_does_not_respawn_after_disable() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let stale = probe.plugin_session("focus-timer").expect("session");
    let pid = start_pids(&home, "focus-timer")[0];

    probe
        .set_plugin_enabled("focus-timer", false)
        .expect("disable");
    let err = plugin_runtime()
        .block_on(stale.ui())
        .expect_err("a session retired by disabling must not restart the plugin");
    assert!(err.to_string().contains("retired"), "{err}");
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![pid],
        "a stale clone never spawns a second process"
    );
    wait_until_exited(pid);
}

#[test]
fn a_stale_session_clone_does_not_respawn_after_removal() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let stale = probe.plugin_session("focus-timer").expect("session");
    let pid = start_pids(&home, "focus-timer")[0];

    // The registry record goes away while the installed files still exist, as
    // an Installer `packages off` starts by rewriting the package record.
    remove_package(&home, "plugin:focus-timer");
    assert!(
        probe.refresh_plugins(),
        "removal changes the installed list"
    );
    let err = plugin_runtime()
        .block_on(stale.ui())
        .expect_err("a session retired by removal must not restart the plugin");
    assert!(err.to_string().contains("retired"), "{err}");
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![pid],
        "a stale clone never spawns a second process"
    );
    wait_until_exited(pid);
}

#[test]
fn a_stale_session_clone_does_not_respawn_after_an_upgrade() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let stale = probe.plugin_session("focus-timer").expect("session");
    let pid = start_pids(&home, "focus-timer")[0];

    rewrite_plugin_package(
        &home,
        "focus-timer",
        "Plugin focus-timer",
        "1.1.0",
        &[],
        false,
    );
    assert!(
        probe.refresh_plugins(),
        "the upgrade changes the installed view"
    );
    let err = plugin_runtime()
        .block_on(stale.ui())
        .expect_err("a session retired by an upgrade must not restart the old version");
    assert!(err.to_string().contains("retired"), "{err}");
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![pid],
        "the old session's clone never spawns another process"
    );
    wait_until_exited(pid);

    start_plugin(&probe, "focus-timer");
    let pids = start_pids(&home, "focus-timer");
    assert_eq!(pids.len(), 2, "the replacement session starts one process");
    assert_ne!(pids[1], pid);
    probe.shutdown_plugins();
    wait_until_exited(pids[1]);
}

#[test]
fn upgrading_waits_for_the_old_process_to_stop_before_starting_the_new_one() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "ignore-eof");
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let old_pid = start_pids(&home, "focus-timer")[0];
    assert!(process_alive(old_pid));

    rewrite_plugin_package(
        &home,
        "focus-timer",
        "Plugin focus-timer",
        "1.1.0",
        &[],
        false,
    );
    assert!(probe.refresh_plugins(), "the upgrade replaces the session");
    let replacement = probe
        .plugin_session("focus-timer")
        .expect("the replacement session");
    let worker = std::thread::spawn(move || {
        plugin_runtime()
            .block_on(replacement.ui())
            .expect("the replacement answers ui")
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while process_alive(old_pid) {
        assert_eq!(
            start_pids(&home, "focus-timer").len(),
            1,
            "the replacement process must not start while the old one is still stopping"
        );
        assert!(
            Instant::now() < deadline,
            "the old ignore-eof process did not stop within 10s"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let view = worker.join().expect("replacement worker");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    let pids = start_pids(&home, "focus-timer");
    assert_eq!(pids.len(), 2, "the replacement starts after the old stop");
    assert_eq!(pids[0], old_pid);
    assert_ne!(pids[1], old_pid);
    assert!(process_alive(pids[1]));
    probe.shutdown_plugins();
    wait_until_exited(pids[1]);
}

#[test]
fn shutdown_awaits_pending_upgrade_stops_and_retires_the_replacement_session() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "ignore-eof");
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let old_pid = start_pids(&home, "focus-timer")[0];
    assert!(process_alive(old_pid));

    rewrite_plugin_package(
        &home,
        "focus-timer",
        "Plugin focus-timer",
        "1.1.0",
        &[],
        false,
    );
    assert!(probe.refresh_plugins(), "the upgrade replaces the session");
    let replacement = probe
        .plugin_session("focus-timer")
        .expect("the replacement session");

    probe.shutdown_plugins();
    assert!(
        !process_alive(old_pid),
        "quit waits for the upgrade's pending stop instead of missing it"
    );
    let err = plugin_runtime()
        .block_on(replacement.ui())
        .expect_err("shutdown retires the replacement session");
    assert!(err.to_string().contains("retired"), "{err}");
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![old_pid],
        "shutdown starts no replacement process"
    );
}

#[test]
fn a_same_version_package_replacement_stops_the_old_process() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);
    probe
        .set_plugin_enabled("focus-timer", true)
        .expect("enable");
    start_plugin(&probe, "focus-timer");
    let old_pid = start_pids(&home, "focus-timer")[0];

    // An Installer reinstall replaces the executable in place at the same
    // version, manifest and record path.
    let executable = home
        .plugin_path("focus-timer")
        .join(relative_fixture_path());
    std::thread::sleep(Duration::from_millis(20));
    fs::remove_file(&executable).expect("remove the old executable");
    copy_fixture_to(&executable);
    assert!(
        probe.refresh_plugins(),
        "a replaced executable is a new session even at the same version"
    );
    wait_until_exited(old_pid);
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![old_pid],
        "the replacement starts only on request"
    );

    start_plugin(&probe, "focus-timer");
    let pids = start_pids(&home, "focus-timer");
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[1], old_pid);
    probe.shutdown_plugins();
    wait_until_exited(pids[1]);
}

#[gpui::test]
fn open_window_is_available_only_with_the_manifest_capability(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin_with_window(&home, "windowed", &[], true);
    install_executable_plugin(&home, "plain", &[]);
    set_fixture_mode(&home, "windowed", "rich-view");
    set_fixture_mode(&home, "plain", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"windowed":true,"plain":true}}}"#,
    );
    draw(cx);

    click_in(cx, "rail-plugin-windowed");
    wait_for_bounds(cx, "plugin-status-2");
    assert!(
        has_label(cx, "Open window"),
        "a window-capable plugin exposes the action by its accessible name: {:?}",
        page_labels(cx)
    );
    cx.debug_bounds("plugin-open-window")
        .expect("the Open window action renders in the page header");

    click_in(cx, "plugin-open-window");
    let deadline = Instant::now() + Duration::from_secs(5);
    while home.open_window_requests("windowed") == 0 {
        assert!(Instant::now() < deadline, "open_window was not requested");
        draw(cx);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(home.open_window_requests("windowed"), 1);
    assert_eq!(
        start_pids(&home, "windowed").len(),
        1,
        "open_window uses the one running process"
    );
    assert!(
        cx.debug_bounds("plugin-error").is_none(),
        "a successful open_window keeps the view on screen"
    );

    click_in(cx, "rail-plugin-plain");
    wait_for_bounds(cx, "plugin-title-plain");
    assert!(
        cx.debug_bounds("plugin-open-window").is_none(),
        "a manifest without window: true has no Open window action"
    );
    assert!(
        !has_label(cx, "Open window"),
        "the accessible name is absent too: {:?}",
        page_labels(cx)
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn open_window_errors_are_shown_and_retry_recovers_without_a_second_process(
    cx: &mut TestAppContext,
) {
    let home = ScratchHome::new();
    install_executable_plugin_with_window(&home, "windowed", &[], true);
    set_fixture_mode(&home, "windowed", "rich-view open-window-fail");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"windowed":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-windowed");
    wait_for_bounds(cx, "plugin-status-2");

    click_in(cx, "plugin-open-window");
    wait_for_bounds(cx, "plugin-error");
    assert_eq!(home.open_window_requests("windowed"), 1);
    assert!(
        has_label_containing(cx, "open_window"),
        "the page names the failed window request: {:?}",
        page_labels(cx)
    );
    cx.debug_bounds("plugin-retry")
        .expect("the error state offers Retry");
    assert_eq!(
        start_pids(&home, "windowed").len(),
        1,
        "a failed open_window starts no second process"
    );
    let ui_before = home.ui_requests("windowed");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.open_window_requests("windowed"),
        1,
        "the error page does not retry the window request"
    );
    assert_eq!(
        home.ui_requests("windowed"),
        ui_before,
        "the error page parks polling"
    );

    click_in(cx, "plugin-retry");
    wait_for_bounds(cx, "plugin-status-2");
    assert_eq!(
        start_pids(&home, "windowed").len(),
        1,
        "Retry reuses the same Store session and process"
    );
    assert_eq!(home.open_window_requests("windowed"), 1);
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn a_malformed_view_shows_error_and_retry_rearms_the_same_process(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view bad-view-once");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-error");
    cx.debug_bounds("plugin-retry")
        .expect("the error state offers Retry");
    assert_eq!(start_pids(&home, "focus-timer").len(), 1);
    let ui_after_error = home.ui_requests("focus-timer");

    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        ui_after_error,
        "an error page parks polling instead of retrying in a loop"
    );
    // Regaining OS focus only redraws the parked error; it does not silently
    // retry the plugin.
    cx.deactivate_window();
    draw(cx);
    cx.update(|window, _| window.activate_window());
    draw(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("plugin-error").is_some(),
        "the error stays on screen after window reactivation"
    );
    assert_eq!(
        home.ui_requests("focus-timer"),
        ui_after_error,
        "window reactivation does not retry an error"
    );

    // Leaving and re-selecting does not silently restart the plugin either:
    // Retry is the explicit recovery path.
    click_in(cx, "rail-summary");
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    draw(cx);
    assert!(
        cx.debug_bounds("plugin-error").is_some(),
        "the error stays until Retry is pressed"
    );
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        ui_after_error,
        "re-selecting the errored plugin makes no automatic request"
    );

    click_in(cx, "plugin-retry");
    wait_for_bounds(cx, "plugin-status-2");
    assert_eq!(
        start_pids(&home, "focus-timer").len(),
        1,
        "Retry reuses the Store-owned session and its one process"
    );
    assert_eq!(home.ui_requests("focus-timer"), ui_after_error + 1);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    draw(cx);
    assert!(
        home.ui_requests("focus-timer") > ui_after_error + 1,
        "Retry re-arms the one-second poll"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn an_unknown_view_field_is_rejected_and_retry_recovers_the_same_process(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view bad-field-view-once");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-error");
    assert!(
        has_label_containing(cx, "unknown field"),
        "the error names the unknown field: {:?}",
        page_labels(cx)
    );
    assert!(
        cx.debug_bounds("plugin-block-markdown-0").is_none(),
        "a view with an unknown field is rejected whole, never partially rendered"
    );
    cx.debug_bounds("plugin-retry")
        .expect("an unknown view field still offers Retry");
    assert_eq!(start_pids(&home, "focus-timer").len(), 1);
    let ui_after_error = home.ui_requests("focus-timer");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        ui_after_error,
        "the unknown-field error parks polling"
    );

    click_in(cx, "plugin-retry");
    wait_for_bounds(cx, "plugin-status-2");
    assert_eq!(
        start_pids(&home, "focus-timer").len(),
        1,
        "Retry reuses the one Store-owned process"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn a_crashed_plugin_shows_error_and_retry_starts_exactly_one_new_process(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view crash-on-ui-once");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-error");
    cx.debug_bounds("plugin-retry")
        .expect("the error state offers Retry");
    let crashed = start_pids(&home, "focus-timer");
    assert_eq!(crashed.len(), 1);
    wait_until_exited(crashed[0]);
    let ui_after_error = home.ui_requests("focus-timer");

    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        start_pids(&home, "focus-timer"),
        crashed,
        "a crashed plugin is not restarted automatically"
    );

    click_in(cx, "plugin-retry");
    wait_for_bounds(cx, "plugin-status-2");
    let restarted = start_pids(&home, "focus-timer");
    assert_eq!(restarted.len(), 2, "Retry starts exactly one new process");
    assert_eq!(restarted[0], crashed[0]);
    assert_ne!(restarted[1], crashed[0]);
    assert!(home.ui_requests("focus-timer") > ui_after_error);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    draw(cx);
    let after_poll = home.ui_requests("focus-timer");
    assert!(
        after_poll > ui_after_error + 1,
        "Retry re-arms polling on the recovered process"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
    wait_until_exited(restarted[1]);
}

#[gpui::test]
fn a_timed_out_request_shows_error_and_retry_starts_one_new_process(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view hang-on-ui-once");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    let press_started = Instant::now();
    press_without_waiting(cx, "rail-plugin-focus-timer");
    assert!(
        press_started.elapsed() < Duration::from_secs(2),
        "the selection returns and paints Loading without waiting for the plugin"
    );
    assert!(cx.debug_bounds("plugin-loading").is_some());

    wait_for_bounds_for(cx, "plugin-error", Duration::from_secs(15));
    assert!(
        has_label_containing(cx, "timed out"),
        "the error names the timeout: {:?}",
        page_labels(cx)
    );
    cx.debug_bounds("plugin-retry")
        .expect("the timeout error state offers Retry");
    let timed_out = start_pids(&home, "focus-timer");
    assert_eq!(timed_out.len(), 1);
    wait_until_exited(timed_out[0]);
    let ui_after_error = home.ui_requests("focus-timer");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        ui_after_error,
        "the timeout error parks polling"
    );

    click_in(cx, "plugin-retry");
    wait_for_bounds(cx, "plugin-status-2");
    let restarted = start_pids(&home, "focus-timer");
    assert_eq!(restarted.len(), 2, "Retry starts exactly one new process");
    assert_ne!(restarted[1], timed_out[0]);
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
    wait_until_exited(restarted[1]);
}

#[gpui::test]
fn installer_removal_falls_back_to_repos_and_keeps_the_activation_preference(
    cx: &mut TestAppContext,
) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"focus-timer":true}}}"#,
    );
    draw(cx);
    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-status-2");
    let pid = start_pids(&home, "focus-timer")[0];

    remove_package(&home, "plugin:focus-timer");
    fs::remove_dir_all(home.plugin_path("focus-timer")).expect("remove installed package");
    cx.update_entity(&store, |s, cx| {
        assert!(s.refresh_plugins(), "removal changes the installed list");
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-plugin-focus-timer").is_none(),
        "a removed plugin leaves the rail"
    );
    assert!(
        cx.debug_bounds("plugin-page").is_none(),
        "the selected plugin's page falls back"
    );
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "a removed selected plugin falls back to Repos"
    );
    assert_eq!(
        cx.update_entity(&store, |s, _| {
            s.settings().plugins.enabled.get("focus-timer").copied()
        }),
        Some(true),
        "the activation preference is preserved"
    );
    wait_until_exited(pid);
    let stopped = home.ui_requests("focus-timer");
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        home.ui_requests("focus-timer"),
        stopped,
        "the hidden page stops polling"
    );

    // Reinstalling applies the remembered preference again, without starting a
    // process until the plugin is selected.
    install_executable_plugin(&home, "focus-timer", &[]);
    set_fixture_mode(&home, "focus-timer", "rich-view");
    cx.update_entity(&store, |s, cx| {
        assert!(s.refresh_plugins(), "reinstall changes the installed list");
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-plugin-focus-timer").is_some(),
        "the remembered preference restores the rail entry"
    );
    assert!(cx.debug_bounds("plugin-page").is_none());
    assert_eq!(
        start_pids(&home, "focus-timer"),
        vec![pid],
        "reinstalling starts no process"
    );

    click_in(cx, "rail-plugin-focus-timer");
    wait_for_bounds(cx, "plugin-status-2");
    let restarted = start_pids(&home, "focus-timer");
    assert_eq!(restarted.len(), 2);
    assert_ne!(restarted[1], pid);
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
    wait_until_exited(restarted[1]);
}

#[test]
fn adding_a_local_plugin_copies_it_registers_the_package_and_activates_it() {
    let home = ScratchHome::new();
    register(&home, app_record("app:companion"));
    let source = local_plugin_source(
        &home,
        "local-demo",
        "Local Demo",
        "1.0.0",
        &["app:companion"],
    );
    let mut probe = ProbeStore::new(
        &home,
        r#"{
            "schema_version": 1,
            "pomodoro": {"enable_pomodoro": false, "later_pomodoro": 7},
            "plugins": {"later_flag": true},
            "future_section": {"flag": true}
        }"#,
    );

    let plugin_id = probe
        .add_local_plugin(&source)
        .expect("a valid local plugin is added");
    assert_eq!(plugin_id, "local-demo");

    let installed = home.plugin_path("local-demo");
    let registry = home.registry().load().expect("registry loads");
    let record = registry
        .installed(&PackageId::plugin("local-demo").expect("plugin id"))
        .expect("the added plugin is an installed package record");
    assert_eq!(record.kind, PackageKind::Plugin);
    let expected_source = source.canonicalize().expect("canonical source");
    match &record.source {
        PackageSource::LocalPlugin { folder } => {
            assert_eq!(
                folder, &expected_source,
                "the record keeps the source folder for packages on"
            );
        }
        other => panic!("expected a local-plugin source, got {other:?}"),
    }
    assert_eq!(
        record.install_dir.as_deref(),
        Some(installed.as_path()),
        "the record names the installed plugin folder"
    );
    assert!(
        record.files.iter().all(|path| path.is_absolute()),
        "recorded files are absolute: {:?}",
        record.files
    );
    assert!(
        record.files.contains(&installed.join("plugin.json")),
        "plugin.json is one of the recorded files: {:?}",
        record.files
    );
    let expected_executable = installed.join(relative_fixture_path());
    assert_eq!(
        record.executable.as_deref(),
        Some(expected_executable.as_path()),
        "the record names the installed executable"
    );
    assert_eq!(
        record.requires,
        vec![PackageId::parse("app:companion").expect("requirement id")]
    );
    assert!(installed.join("plugin.json").is_file());
    assert!(expected_executable.is_file());
    assert!(
        source.join("plugin.json").is_file(),
        "copying never removes the user's source folder"
    );

    let view = probe
        .installed_plugin("local-demo")
        .expect("the added package is listed");
    assert_eq!(view.name(), "Local Demo");
    assert_eq!(view.version(), "1.0.0");
    assert!(
        view.is_active(),
        "Add plugin activates: {:?}",
        view.activation
    );
    let saved = probe.settings_json();
    assert_eq!(saved["plugins"]["enabled"]["local-demo"], true);
    assert_eq!(saved["plugins"]["later_flag"], true);
    assert_eq!(saved["pomodoro"]["enable_pomodoro"], false);
    assert_eq!(saved["pomodoro"]["later_pomodoro"], 7);
    assert_eq!(saved["future_section"]["flag"], true);
    assert_eq!(
        registry
            .installed_packages()
            .filter(|record| record.kind == PackageKind::Plugin)
            .count(),
        1,
        "Station writes only the local plugin's own record"
    );
    probe.shutdown_plugins();
}

#[test]
fn adding_a_local_plugin_rejects_invalid_reserved_and_duplicate_sources() {
    let home = ScratchHome::new();
    let mut probe = ProbeStore::new(&home, r#"{"schema_version": 1}"#);

    let empty = home.path().join("sources").join("empty");
    fs::create_dir_all(&empty).expect("empty source folder");
    let err = probe
        .add_local_plugin(&empty)
        .expect_err("a folder without plugin.json is rejected");
    assert!(err.contains("plugin.json"), "{err}");

    let invalid = home.path().join("sources").join("invalid");
    fs::create_dir_all(&invalid).expect("invalid source folder");
    fs::write(invalid.join("plugin.json"), "{ not json").expect("bad manifest");
    let err = probe
        .add_local_plugin(&invalid)
        .expect_err("an invalid manifest is rejected");
    assert!(err.contains("invalid plugin.json"), "{err}");

    let missing_executable = home.path().join("sources").join("missing-exe");
    write_manifest(
        &missing_executable,
        "missing-exe",
        "Missing Exe",
        "1.0.0",
        &[],
        Some("bin/absent"),
        false,
    );
    let err = probe
        .add_local_plugin(&missing_executable)
        .expect_err("a missing executable is rejected");
    assert!(err.contains("missing"), "{err}");

    let reserved = local_plugin_source(&home, "pomodoro", "Local Pomodoro", "1.0.0", &[]);
    let err = probe
        .add_local_plugin(&reserved)
        .expect_err("the first-party pomodoro id is reserved");
    assert!(err.contains("reserved"), "{err}");

    install_executable_plugin(&home, "duplicate", &[]);
    let duplicate = local_plugin_source(&home, "duplicate", "Duplicate", "2.0.0", &[]);
    let err = probe
        .add_local_plugin(&duplicate)
        .expect_err("an installed id cannot be added again");
    assert!(err.contains("already installed"), "{err}");

    let registry = home.registry().load().expect("registry loads");
    let reserved_id = PackageId::plugin("pomodoro").expect("plugin id");
    assert!(registry.record(&reserved_id).is_none());
    assert!(registry.known_local_source(&reserved_id).is_none());
    for id in ["empty", "invalid", "missing-exe", "pomodoro"] {
        assert!(
            !home.plugin_path(id).exists(),
            "a rejected source leaves no installed folder for {id}"
        );
    }
    assert_eq!(
        registry
            .installed_packages()
            .filter(|record| record.kind == PackageKind::Plugin)
            .count(),
        1,
        "only the pre-existing package record remains"
    );
    assert!(
        fs::read_to_string(home.plugin_path("duplicate").join("plugin.json"))
            .expect("installed manifest")
            .contains("1.0.0"),
        "the rejected duplicate did not overwrite the installed package"
    );
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["duplicate"],
        serde_json::Value::Null,
        "a rejected add writes no activation"
    );
    probe.shutdown_plugins();
}

#[test]
fn adding_a_plugin_with_a_missing_requirement_rolls_back_the_record_files_and_activation() {
    let home = ScratchHome::new();
    let source = local_plugin_source(
        &home,
        "needs-companion",
        "Needs Companion",
        "1.0.0",
        &["app:missing-app"],
    );
    let mut probe = ProbeStore::new(
        &home,
        r#"{"schema_version": 1, "plugins": {"enabled": {"other": true}, "later_flag": true}}"#,
    );

    let err = probe
        .add_local_plugin(&source)
        .expect_err("a missing requirement blocks activation and the add");
    assert!(err.contains("requires missing package"), "{err}");
    assert!(
        err.contains("app:missing-app"),
        "the error names the missing package: {err}"
    );
    assert!(
        !home.plugin_path("needs-companion").exists(),
        "the copied package folder is rolled back"
    );
    let registry = home.registry().load().expect("registry loads");
    let id = PackageId::plugin("needs-companion").expect("plugin id");
    assert!(registry.record(&id).is_none(), "the record is rolled back");
    assert!(
        registry.known_local_source(&id).is_none(),
        "the known local source is rolled back with the record"
    );
    assert!(
        probe.installed_plugin("needs-companion").is_none(),
        "the failed add is not listed"
    );
    let saved = probe.settings_json();
    assert_eq!(
        saved["plugins"]["enabled"]["needs-companion"],
        serde_json::Value::Null,
        "no activation entry survives the rollback"
    );
    assert_eq!(saved["plugins"]["enabled"]["other"], true);
    assert_eq!(saved["plugins"]["later_flag"], true);
}

#[test]
fn adding_an_app_backed_local_plugin_without_an_adapter_rolls_back() {
    let home = ScratchHome::new();
    register(&home, app_record("app:companion"));
    let source = local_app_backed_source(
        &home,
        "app-backed-local",
        "App Backed Local",
        &["app:companion"],
    );
    let mut probe = ProbeStore::new(&home, r#"{"schema_version": 1}"#);

    let err = probe
        .add_local_plugin(&source)
        .expect_err("an app-backed local plugin needs a built-in adapter");
    assert!(err.contains("no built-in adapter"), "{err}");
    assert!(!home.plugin_path("app-backed-local").exists());
    let registry = home.registry().load().expect("registry loads");
    let id = PackageId::plugin("app-backed-local").expect("plugin id");
    assert!(registry.record(&id).is_none());
    assert!(registry.known_local_source(&id).is_none());
    assert!(probe.installed_plugin("app-backed-local").is_none());
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["app-backed-local"],
        serde_json::Value::Null
    );
}

#[test]
fn adding_a_plugin_rolls_back_when_the_activation_cannot_be_saved() {
    let home = ScratchHome::new();
    let source = local_plugin_source(&home, "rollback", "Rollback", "1.0.0", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version": 1}"#);
    break_settings_writes(&probe.settings_path);

    let err = probe
        .add_local_plugin(&source)
        .expect_err("an activation that cannot be saved fails the add");
    assert!(
        err.contains("could not save plugin activation"),
        "the write failure is reported: {err}"
    );
    assert!(
        !home.plugin_path("rollback").exists(),
        "the copied package folder is rolled back"
    );
    let registry = home.registry().load().expect("registry loads");
    let id = PackageId::plugin("rollback").expect("plugin id");
    assert!(registry.record(&id).is_none());
    assert!(registry.known_local_source(&id).is_none());
    assert!(probe.installed_plugin("rollback").is_none());
    assert!(
        probe.settings().plugins.enabled.is_empty(),
        "a failed save leaves no activation in memory either"
    );
}

#[test]
fn plugin_activation_reports_a_settings_write_failure_and_keeps_the_previous_state() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "no-save", &[]);
    let mut probe = ProbeStore::new(&home, r#"{"schema_version": 1}"#);
    break_settings_writes(&probe.settings_path);

    let err = probe
        .set_plugin_enabled("no-save", true)
        .expect_err("a failed settings write is not reported as success");
    assert!(err.contains("could not save plugin activation"), "{err}");
    let view = probe.installed_plugin("no-save").expect("installed");
    assert!(!view.enabled, "the preference is unchanged");
    assert!(
        !view.is_active(),
        "the plugin is not active after the failed write: {:?}",
        view.activation
    );
    assert!(!probe.settings().plugins.enabled.contains_key("no-save"));
    probe.shutdown_plugins();
}

#[test]
fn disabling_a_plugin_reports_a_settings_write_failure_and_keeps_it_active() {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "no-save", &[]);
    let mut probe = ProbeStore::new(
        &home,
        r#"{"schema_version": 1, "plugins": {"enabled": {"no-save": true}}}"#,
    );
    assert!(
        probe
            .installed_plugin("no-save")
            .is_some_and(|view| view.is_active())
    );
    break_settings_writes(&probe.settings_path);

    let err = probe
        .set_plugin_enabled("no-save", false)
        .expect_err("a failed settings write is not reported as success");
    assert!(err.contains("could not save plugin activation"), "{err}");
    let view = probe.installed_plugin("no-save").expect("installed");
    assert!(view.enabled, "the previous preference survives the failure");
    assert!(
        view.is_active(),
        "the plugin stays active after the failed disable: {:?}",
        view.activation
    );
    assert_eq!(
        probe.settings().plugins.enabled.get("no-save").copied(),
        Some(true)
    );
    probe.shutdown_plugins();
}

#[gpui::test]
fn settings_plugins_list_installed_packages_and_toggle_activation_into_the_rail(
    cx: &mut TestAppContext,
) {
    let home = ScratchHome::new();
    register(&home, app_record("app:companion"));
    install_executable_plugin(&home, "focus-timer", &["app:companion"]);
    install_executable_plugin(&home, "blocked", &["app:missing-app"]);
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version": 1}"#);
    draw(cx);
    click_in(cx, "rail-settings");
    click_in(cx, "settings-plugins");

    assert!(
        cx.debug_bounds("settings-row-plugin-focus-timer").is_some(),
        "the installed package's row is listed"
    );
    assert!(
        cx.debug_bounds("settings-row-plugin-blocked").is_some(),
        "a blocked installed package still has its row"
    );
    assert!(
        cx.debug_bounds("switch-Enable Plugin focus-timer")
            .is_some(),
        "the installed package has its activation switch"
    );
    assert!(
        cx.debug_bounds("switch-Enable Plugin blocked").is_some(),
        "the blocked package has a switch"
    );
    assert!(
        !page_labels(cx).iter().any(|label| label == "Remove"),
        "Plugins offers no Remove control: {:?}",
        page_labels(cx)
    );

    // A blocked plugin's switch is disabled: clicking cannot enable it.
    click_in(cx, leaked("switch-Enable Plugin blocked".to_string()));
    assert_eq!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("blocked")
            .map(|view| view.enabled)),
        Some(false),
        "the blocked plugin's preference is untouched"
    );
    assert!(
        cx.update_entity(&store, |s, _| s.plugin_activation("blocked").is_some_and(
            |activation| matches!(activation, PluginActivation::Blocked { .. })
        )),
        "the plugin stays blocked"
    );
    assert_eq!(
        cx.update_entity(&store, |s, _| s
            .settings()
            .plugins
            .enabled
            .get("blocked")
            .copied()),
        None,
        "a disabled switch writes no activation entry"
    );

    // Enabling through the Settings switch persists and reaches the rail
    // without a restart.
    click_in(cx, leaked("switch-Enable Plugin focus-timer".to_string()));
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("focus-timer")
            .is_some_and(|view| view.is_active())),
        "the plugin is active after the switch"
    );
    let saved: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.path().join("settings.json")).expect("saved settings"),
    )
    .expect("valid settings json");
    assert_eq!(saved["plugins"]["enabled"]["focus-timer"], true);
    assert!(
        cx.debug_bounds("rail-plugin-focus-timer").is_some(),
        "an enabled plugin appears in the rail at once"
    );

    // The Installer removes the package while Settings is open: the row and
    // rail entry go, the activation preference stays for a reinstall.
    remove_package(&home, "plugin:focus-timer");
    fs::remove_dir_all(home.plugin_path("focus-timer")).expect("remove installed package");
    cx.update_entity(&store, |s, cx| {
        let changed = s.refresh_plugins();
        cx.notify();
        assert!(changed, "removal changes the plugin state");
    });
    draw(cx);
    assert!(
        cx.debug_bounds("settings-row-plugin-focus-timer").is_none(),
        "a removed package's row leaves Settings"
    );
    assert!(cx.debug_bounds("rail-plugin-focus-timer").is_none());
    let saved: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.path().join("settings.json")).expect("saved settings"),
    )
    .expect("valid settings json");
    assert_eq!(
        saved["plugins"]["enabled"]["focus-timer"], true,
        "the activation preference survives removal"
    );

    // Reinstalling brings the row and its remembered active state back.
    install_executable_plugin(&home, "focus-timer", &["app:companion"]);
    cx.update_entity(&store, |s, cx| {
        s.check_plugins(cx);
    });
    draw(cx);
    assert!(
        cx.debug_bounds("settings-row-plugin-focus-timer").is_some(),
        "the reinstalled package's row returns"
    );
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("focus-timer")
            .is_some_and(|view| view.is_active())),
        "the remembered preference applies when the package returns"
    );
    assert!(cx.debug_bounds("rail-plugin-focus-timer").is_some());

    // Turning it off through the same switch stops the activation and the rail
    // entry, and persists the explicit false.
    click_in(cx, leaked("switch-Enable Plugin focus-timer".to_string()));
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("focus-timer")
            .is_some_and(|view| !view.is_active())),
        "the plugin is inactive after disabling"
    );
    assert!(cx.debug_bounds("rail-plugin-focus-timer").is_none());
    let saved: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.path().join("settings.json")).expect("saved settings"),
    )
    .expect("valid settings json");
    assert_eq!(saved["plugins"]["enabled"]["focus-timer"], false);
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn a_failed_activation_write_is_shown_in_settings(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    install_executable_plugin(&home, "focus-timer", &[]);
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version": 1}"#);
    draw(cx);
    click_in(cx, "rail-settings");
    click_in(cx, "settings-plugins");
    break_settings_writes(&home.path().join("settings.json"));

    click_in(cx, leaked("switch-Enable Plugin focus-timer".to_string()));
    draw(cx);
    assert!(
        has_label_containing(cx, "could not save plugin activation"),
        "the failed write is shown inline: {:?}",
        page_labels(cx)
    );
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("focus-timer")
            .is_some_and(|view| !view.is_active())),
        "the plugin stays inactive after the failed write"
    );
    assert!(
        !page_labels(cx).iter().any(|label| label == "Remove"),
        "Plugins still offers no Remove control"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[test]
fn native_fixture_package_activates_loads_and_updates_its_cache() {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture", "Native Fixture", "1.0.0");
    let mut probe = ProbeStore::new(
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture":true}}}"#,
    );

    let view = probe.installed_plugin("fixture").expect("installed");
    assert_eq!(view.package.runtime, PluginRuntimeKind::NativeLibrary);
    assert!(!view.package.app_backed);
    assert!(view.requires().is_empty());
    assert_eq!(view.activation, PluginActivation::Active);
    assert!(
        probe.plugin_session("fixture").is_none(),
        "a native plugin owns no process PluginSession"
    );
    let update = wait_native_ready(&probe, "fixture");
    assert_eq!(
        common::native_display_value(&update.screen, "Count").as_deref(),
        Some("0")
    );
    assert_eq!(
        common::native_status_label(&update.screen).as_deref(),
        Some("Ready")
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Ticks").as_deref(),
        Some("0")
    );
    assert_eq!(
        common::native_action(&update.screen, "increment").map(|action| action.label.as_str()),
        Some("Increment")
    );
    assert_eq!(
        common::native_field_value(&update.screen, "count"),
        Some(0.0)
    );
    assert_eq!(
        common::native_switch_value(&update.screen, "enabled"),
        Some(false)
    );
    assert!(home.plugin_data_path("fixture").is_dir());
    assert!(home.plugin_cache_path("fixture").is_dir());

    probe
        .invoke_native_plugin("fixture", "increment", NativeActionValue::Null)
        .expect("increment");
    let update = common::wait_until(Duration::from_secs(5), || {
        if probe.native_plugin_busy("fixture") {
            return None;
        }
        let update = probe.native_plugin_update("fixture")?;
        (common::native_display_value(&update.screen, "Count").as_deref() == Some("1"))
            .then_some(update)
    });
    assert_eq!(
        common::native_metric_value(&update.screen, "Count").as_deref(),
        Some("1")
    );
    probe
        .invoke_native_plugin("fixture", "count", NativeActionValue::Number(42.0))
        .expect("field invoke");
    let update = common::wait_until(Duration::from_secs(5), || {
        if probe.native_plugin_busy("fixture") {
            return None;
        }
        let update = probe.native_plugin_update("fixture")?;
        (common::native_field_value(&update.screen, "count") == Some(42.0)).then_some(update)
    });
    assert_eq!(
        common::native_display_value(&update.screen, "Count").as_deref(),
        Some("42")
    );
    probe
        .invoke_native_plugin("fixture", "enabled", NativeActionValue::Bool(true))
        .expect("switch invoke");
    let update = common::wait_until(Duration::from_secs(5), || {
        if probe.native_plugin_busy("fixture") {
            return None;
        }
        let update = probe.native_plugin_update("fixture")?;
        (common::native_switch_value(&update.screen, "enabled") == Some(true)).then_some(update)
    });
    assert_eq!(
        common::native_switch_value(&update.screen, "enabled"),
        Some(true)
    );

    // Upgrading the package stops the old session and starts the new one from
    // its new private cache copy; the data folder is preserved.
    home.install_native_fixture("fixture", "Native Fixture", "2.0.0");
    assert!(probe.refresh_plugins());
    assert_eq!(
        probe.installed_plugin("fixture").unwrap().version(),
        "2.0.0"
    );
    let upgraded = wait_native_ready(&probe, "fixture");
    assert_eq!(
        common::native_display_value(&upgraded.screen, "Count").as_deref(),
        Some("0"),
        "the fresh session starts from the fixture's clean state"
    );
    assert!(home.plugin_data_path("fixture").is_dir());
    assert!(home.plugin_cache_path("fixture").is_dir());

    // Removing the package stops the session, clears the cache copy and keeps
    // the data folder and activation preference for a reinstall.
    common::remove_native_plugin_package(home.path(), "fixture");
    assert!(probe.refresh_plugins());
    assert!(probe.installed_plugin("fixture").is_none());
    assert!(probe.native_plugin_status("fixture").is_none());
    common::wait_until(Duration::from_secs(5), || {
        (!home.plugin_cache_path("fixture").exists()).then_some(())
    });
    assert!(home.plugin_data_path("fixture").is_dir());
    assert_eq!(
        probe.settings_json()["plugins"]["enabled"]["fixture"],
        true,
        "the activation preference survives package removal"
    );
    home.install_native_fixture("fixture", "Native Fixture", "2.0.0");
    assert!(probe.refresh_plugins());
    assert_eq!(
        probe.installed_plugin("fixture").unwrap().activation,
        PluginActivation::Active
    );
    wait_native_ready(&probe, "fixture");
    probe.shutdown_plugins();
}

#[test]
fn native_fixture_failure_modes_are_reported_without_partial_screens() {
    let home = ScratchHome::new();
    let ids = [
        "fixture-bad-json",
        "fixture-unknown-effect",
        "fixture-oversize",
        "fixture-error",
        "fixture-init-error",
        "fixture-empty",
    ];
    let mut enabled = serde_json::Map::new();
    for id in ids {
        home.install_native_fixture(id, id, "1.0.0");
        enabled.insert(id.to_string(), serde_json::Value::Bool(true));
    }
    let settings = serde_json::json!({
        "schema_version": 1,
        "plugins": {"enabled": enabled},
    })
    .to_string();
    let mut probe = ProbeStore::new(&home, &settings);

    let bad_json = wait_native_error(&probe, "fixture-bad-json");
    assert!(bad_json.contains("invalid JSON response"), "{bad_json}");
    assert!(probe.native_plugin_update("fixture-bad-json").is_none());
    let unknown_effect = wait_native_error(&probe, "fixture-unknown-effect");
    assert!(
        unknown_effect.contains("bogus") || unknown_effect.contains("invalid JSON response"),
        "{unknown_effect}"
    );
    assert!(
        probe
            .native_plugin_update("fixture-unknown-effect")
            .is_none(),
        "a response with an unknown effect must not apply its screen"
    );
    let oversize = wait_native_error(&probe, "fixture-oversize");
    assert!(
        oversize.contains("exceeds") && oversize.contains("byte limit"),
        "{oversize}"
    );
    assert!(probe.native_plugin_update("fixture-oversize").is_none());
    let error = wait_native_error(&probe, "fixture-error");
    assert!(error.contains("fixture error"), "{error}");
    assert!(probe.native_plugin_update("fixture-error").is_none());
    let init_error = wait_native_error(&probe, "fixture-init-error");
    assert!(init_error.contains("fixture init failed"), "{init_error}");
    assert!(probe.native_plugin_update("fixture-init-error").is_none());
    let empty = wait_native_ready(&probe, "fixture-empty");
    assert!(
        empty.screen.blocks.is_empty(),
        "a valid empty screen is ready"
    );

    probe.refresh_plugins();
    for id in [
        "fixture-bad-json",
        "fixture-unknown-effect",
        "fixture-oversize",
        "fixture-error",
    ] {
        assert_eq!(
            probe.installed_plugin(id).expect("installed").activation,
            PluginActivation::Active,
            "a runtime response failure is a page error, not an activation block: {id}"
        );
        let err = probe
            .request_native_plugin_ui(id)
            .expect_err("the runtime error page rejects a normal ui request");
        assert!(!err.is_empty(), "{id}: {err}");
    }
    let PluginActivation::Blocked { reason } = &probe
        .installed_plugin("fixture-init-error")
        .expect("installed")
        .activation
    else {
        panic!("a failed init blocks activation");
    };
    assert!(reason.contains("fixture init failed"), "{reason}");
    assert!(
        !home.plugin_cache_path("fixture-init-error").exists(),
        "a failed init leaves no cache copy"
    );
    assert!(
        probe
            .native_plugin_status("fixture-empty")
            .is_some_and(|status| status.is_ready())
    );
    probe.shutdown_plugins();
}

#[test]
fn native_fixture_tick_effects_are_emitted_and_advance_the_screen() {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture-tick-effects", "Tick Effects", "1.0.0");
    let mut probe = ProbeStore::new(
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture-tick-effects":true}}}"#,
    );
    wait_native_ready(&probe, "fixture-tick-effects");
    let before = probe.native_plugin_generation("fixture-tick-effects");
    probe.tick_native_plugins();
    let update = common::wait_until(Duration::from_secs(5), || {
        let update = probe.native_plugin_update("fixture-tick-effects")?;
        let ticks = common::native_metric_value(&update.screen, "Ticks")?;
        (ticks != "0").then_some(update)
    });
    assert!(
        probe.native_plugin_generation("fixture-tick-effects") > before,
        "the tick lands a new validated screen"
    );
    assert!(
        update.effects.iter().any(|effect| matches!(
            effect,
            NativeEffect::Notify { summary, body, .. }
                if summary == "Fixture notice" && body == "Fixture body"
        )),
        "the first tick carries the notify effect: {:?}",
        update.effects
    );
    assert!(
        update
            .effects
            .iter()
            .any(|effect| matches!(effect, NativeEffect::Alert {})),
        "the first tick carries the alert effect: {:?}",
        update.effects
    );
    probe.shutdown_plugins();
}

#[test]
fn adding_a_native_library_manifest_locally_is_rejected() {
    let home = ScratchHome::new();
    let source = home.path().join("sources").join("native-local");
    let relative = Path::new("lib").join(format!(
        "{}warp_native_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    let library = source.join(&relative);
    fs::create_dir_all(library.parent().expect("library parent")).expect("create source lib dir");
    fs::copy(common::native_fixture_library(), &library).expect("copy fixture into source");
    let manifest = serde_json::json!({
        "schema_version": 1,
        "id": "native-local",
        "name": "Native Local",
        "description": "Local native plugin",
        "version": "1.0.0",
        "library": { common::native_platform_key(): relative.to_string_lossy().replace('\\', "/") },
        "abi_version": 1,
    });
    fs::write(
        source.join("plugin.json"),
        serde_json::to_string_pretty(&manifest).expect("encode manifest"),
    )
    .expect("write source manifest");
    let mut probe = ProbeStore::new(&home, r#"{"schema_version":1}"#);

    let err = probe
        .add_local_plugin(&source)
        .expect_err("local Add rejects a native library manifest");
    assert!(
        err.contains("native library plugins can only be installed from suite packages"),
        "{err}"
    );
    assert!(probe.installed_plugin("native-local").is_none());
    assert!(!home.plugin_path("native-local").exists());
    let package_id = PackageId::plugin("native-local").expect("plugin id");
    let file = home.registry().load().expect("registry loads");
    assert!(file.installed(&package_id).is_none());
    assert!(
        file.known_local_source(&package_id).is_none(),
        "the rejected local Add records no source"
    );
    assert!(
        probe.settings_json()["plugins"]["enabled"]
            .get("native-local")
            .is_none(),
        "the rejected local Add writes no activation"
    );
}

#[gpui::test]
fn native_fixture_screen_renders_all_blocks_and_controls(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture", "Native Fixture", "1.0.0");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture":true}}}"#,
    );
    wait_for_bounds(cx, "rail-plugin-fixture");
    click_in(cx, "rail-plugin-fixture");
    wait_native_bounds(cx, "native-page");
    wait_native_bounds(cx, "native-display-value-1-1");

    for selector in [
        "native-page-body",
        "native-title-fixture",
        "native-description-fixture",
        "native-block-markdown-0",
        "native-section-1",
        "native-section-title-1",
        "native-status-1-0",
        "native-block-display-1-1",
        "native-display-label-1-1",
        "native-display-value-1-1",
        "native-block-metrics-1-2",
        "native-metric-1-2-0",
        "native-metric-value-1-2-1",
        "native-block-actions-1-3",
        "native-action-increment",
        "native-action-decrement",
        "native-action-notify",
        "native-action-alert",
        "native-block-fields-1-4",
        "native-field-row-count",
        "native-field-count",
        "native-field-input-count",
        "native-block-switches-1-5",
        "native-switch-row-enabled",
        "native-switch-enabled",
        "native-block-list-1-6",
        "native-list-row-1-6-0",
        "native-list-title-1-6-0",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "{selector} renders on the generic native page"
        );
    }
    assert!(wait_native_label(cx, "Ready"));

    click_in(cx, "native-action-increment");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture")?;
        (common::native_display_value(&update.screen, "Count").as_deref() == Some("1"))
            .then_some(())
    });
    click_in(cx, "native-action-decrement");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture")?;
        (common::native_display_value(&update.screen, "Count").as_deref() == Some("0"))
            .then_some(())
    });
    click_in(cx, "native-list-row-1-6-0");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture")?;
        (common::native_display_value(&update.screen, "Count").as_deref() == Some("1"))
            .then_some(())
    });

    click_in(cx, "native-action-notify");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture")?;
        update
            .effects
            .iter()
            .any(|effect| matches!(effect, NativeEffect::Notify { .. }))
            .then_some(())
    });
    click_in(cx, "native-action-alert");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture")?;
        update
            .effects
            .iter()
            .any(|effect| matches!(effect, NativeEffect::Alert {}))
            .then_some(())
    });

    set_native_field(cx, "native-field-count", "42");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture")?;
        (common::native_field_value(&update.screen, "count") == Some(42.0)).then_some(())
    });
    click_in(cx, "native-switch-enabled");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture")?;
        (common::native_switch_value(&update.screen, "enabled") == Some(true)).then_some(())
    });
    assert!(cx.debug_bounds("toast-stack").is_none());
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn a_slow_native_invoke_shows_busy_and_rejects_a_second_action(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture-slow", "Slow Fixture", "1.0.0");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture-slow":true}}}"#,
    );
    wait_for_bounds(cx, "rail-plugin-fixture-slow");
    click_in(cx, "rail-plugin-fixture-slow");
    wait_native_bounds(cx, "native-action-increment");

    press_without_waiting(cx, "native-action-increment");
    assert!(
        cx.debug_bounds("native-busy").is_some(),
        "an in-flight invoke shows the busy state"
    );
    let err = cx
        .update_entity(&store, |s, _| {
            s.invoke_native_plugin("fixture-slow", "increment", NativeActionValue::Null)
        })
        .expect_err("a second invoke while busy is rejected");
    assert!(err.contains("already handling"), "{err}");
    press_without_waiting(cx, leaked("native-action-increment".to_string()));

    wait_for_store(cx, &store, |s| {
        if s.native_plugin_busy("fixture-slow") {
            return None;
        }
        let update = s.native_plugin_update("fixture-slow")?;
        (common::native_display_value(&update.screen, "Count").as_deref() == Some("1"))
            .then_some(())
    });
    // Allow any stray queued work to land before asserting only one increment
    // happened.
    std::thread::sleep(Duration::from_millis(150));
    draw(cx);
    let count = cx
        .update_entity(&store, |s, _| {
            let update = s.native_plugin_update("fixture-slow")?;
            common::native_display_value(&update.screen, "Count")
        })
        .expect("the fixture keeps its screen");
    assert_eq!(
        count, "1",
        "the second press was ignored, not queued into a second increment"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn a_native_invoke_error_shows_the_error_page_and_retry_recovers(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture-invoke-error", "Invoke Error", "1.0.0");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture-invoke-error":true}}}"#,
    );
    wait_for_bounds(cx, "rail-plugin-fixture-invoke-error");
    click_in(cx, "rail-plugin-fixture-invoke-error");
    wait_native_bounds(cx, "native-action-increment");

    click_in(cx, "native-action-increment");
    wait_native_bounds(cx, "native-error");
    assert!(
        cx.debug_bounds("native-retry").is_some(),
        "the error card offers Retry"
    );
    let message = cx
        .update_entity(&store, |s, _| s.native_plugin_error("fixture-invoke-error"))
        .expect("the runtime error is exposed");
    assert!(message.contains("fixture invoke failed"), "{message}");
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("fixture-invoke-error")
            .is_some_and(|view| view.is_active())),
        "a runtime invoke error keeps activation active"
    );
    assert!(
        wait_native_label(cx, "fixture invoke failed"),
        "the page shows the plugin error message: {:?}",
        page_labels(cx)
    );

    click_in(cx, "native-retry");
    wait_native_bounds(cx, "native-action-increment");
    assert!(
        cx.debug_bounds("native-error").is_none(),
        "Retry recreates the session and leaves the error state"
    );
    let update = cx
        .update_entity(&store, |s, _| {
            s.native_plugin_update("fixture-invoke-error")
        })
        .expect("the fresh screen");
    assert_eq!(
        common::native_display_value(&update.screen, "Count").as_deref(),
        Some("0"),
        "the retried session starts from the plugin's initial screen"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn a_native_empty_screen_renders_the_empty_state(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture-empty", "Empty Fixture", "1.0.0");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture-empty":true}}}"#,
    );
    wait_for_bounds(cx, "rail-plugin-fixture-empty");
    click_in(cx, "rail-plugin-fixture-empty");
    wait_native_bounds(cx, "native-empty");
    assert!(cx.debug_bounds("native-page").is_some());
    assert!(cx.debug_bounds("native-error").is_none());
    assert!(cx.debug_bounds("native-loading").is_none());
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

// ---- native screen additions: inputs, choices, gallery, log, rows ----------

#[gpui::test]
fn native_toolkit_blocks_render_and_drive_their_interactions(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture-toolkit", "Toolkit Fixture", "1.0.0");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture-toolkit":true}}}"#,
    );
    wait_for_bounds(cx, "rail-plugin-fixture-toolkit");
    click_in(cx, "rail-plugin-fixture-toolkit");
    wait_native_bounds(cx, "native-title-fixture-toolkit");
    wait_native_bounds(cx, "native-header-actions");
    for selector in [
        "native-action-toolkit-run",
        "native-action-toolkit-slow",
        "native-block-inputs-2",
        "native-input-row-text",
        "native-input-text",
        "native-input-row-note",
        "native-input-note",
        "native-input-row-secret",
        "native-input-secret",
        "native-block-choices-3",
        "native-choice-mode-a",
        "native-choice-mode-b",
        "native-choice-row-list-a",
        "native-choice-row-list-b",
        "native-block-gallery-5",
        "native-gallery-gallery-0",
        "native-gallery-gallery-1",
        "native-diagram-6",
        "native-block-log-7",
        "native-log-empty-7",
        "native-block-rows-8",
        "native-row-row-0",
        "native-row-row-1",
        "native-row-button-row-copy-0",
        "native-action-toast-info",
        "native-action-toast-success",
        "native-action-toast-error",
        "native-action-hotkey-on",
        "native-action-hotkey-off",
        "native-action-clear-inputs",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "{selector} renders on the toolkit screen"
        );
    }
    assert!(
        has_label(cx, "Nothing logged"),
        "the empty log shows its empty text: {:?}",
        page_labels(cx)
    );
    // The diagram keeps the figure's 2:1 proportion in the large preview.
    let diagram = cx.debug_bounds("native-diagram-6").expect("diagram");
    let ratio = f32::from(diagram.size.width) / f32::from(diagram.size.height);
    assert!(
        (ratio - 2.0).abs() < 0.05,
        "diagram keeps its 100x50 proportion (got {ratio})"
    );
    // The gallery cards are proportional small figures too.
    let gallery0 = cx
        .debug_bounds("native-gallery-gallery-0")
        .expect("gallery card");
    assert!(gallery0.size.width > gpui::px(20.) && gallery0.size.height > gpui::px(20.));
    let update = cx
        .update_entity(&store, |s, _| s.native_plugin_update("fixture-toolkit"))
        .expect("toolkit screen");
    assert_eq!(
        common::native_input_value(&update.screen, "text").as_deref(),
        Some("starting")
    );
    assert_eq!(update.screen.header_actions.len(), 2);
    assert_eq!(
        update.screen.header_actions[0].id, "toolkit-run",
        "header actions keep their order"
    );

    // Text input enter commits the field and carries the current text.
    replace_native_input(cx, "native-input-text", "draft");
    cx.simulate_keystrokes("enter");
    draw(cx);
    wait_store_log(cx, &store, "fixture-toolkit", "text-submit:draft");

    // A plugin tick that still carries the old plugin value ("draft" here)
    // must not overwrite dirty text while the user is editing; committing the
    // field later proves the typed text survived the tick.
    replace_native_input(cx, "native-input-text", "tick-survivor");
    cx.update_entity(&store, |s, _| s.tick_native_plugins());
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture-toolkit")?;
        // A tick screen came back with the last committed value, not the
        // unsent edit; the page's next render syncs inputs without touching
        // the dirty field.
        (common::native_input_value(&update.screen, "text").as_deref() == Some("draft"))
            .then_some(())
    });
    pump_native(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    wait_store_log(cx, &store, "fixture-toolkit", "text-submit:tick-survivor");

    // Blur reverts an unsent edit to the plugin's latest value; Run then sends
    // the reverted value in the inputs map.
    replace_native_input(cx, "native-input-text", "unsent");
    focus_native_input(cx, "native-input-note");
    click_in_scrolling(cx, "native-action-toolkit-run");
    wait_store_log(cx, &store, "fixture-toolkit", "run:tick-survivor||");

    // Multiline Enter commits, Shift+Enter inserts the newline first.
    focus_native_input(cx, "native-input-note");
    cx.simulate_input("line1");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("line2");
    draw(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    wait_store_log(cx, &store, "fixture-toolkit", "note-submit:line1\nline2");

    // Password input enter commits and the password value travels in the map.
    focus_native_input(cx, "native-input-secret");
    cx.simulate_input("s3cret");
    cx.simulate_keystrokes("enter");
    draw(cx);
    wait_store_log(cx, &store, "fixture-toolkit", "secret-submit:s3cret");

    // A local edit that was never submitted still travels in the inputs map
    // of a header button (Run): the host builds the map from the live fields.
    focus_native_input(cx, "native-input-text");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("with-map");
    draw(cx);
    click_in(cx, "native-action-toolkit-run");
    wait_store_log(
        cx,
        &store,
        "fixture-toolkit",
        "run:with-map|line1\nline2\n|s3cret",
    );
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture-toolkit")?;
        (common::native_input_value(&update.screen, "text").as_deref() == Some("")).then_some(())
    });

    // Segmented and list choices send their ids as actions.
    click_in_scrolling(cx, "native-choice-mode-b");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture-toolkit")?;
        (common::native_choice_selected(&update.screen, "mode-b") == Some(true)).then_some(())
    });
    click_in_scrolling(cx, "native-choice-row-list-b");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture-toolkit")?;
        (common::native_choice_selected(&update.screen, "list-b") == Some(true)).then_some(())
    });

    // Gallery selection updates the selected card and the diagram geometry.
    click_in_scrolling(cx, "native-gallery-gallery-1");
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture-toolkit")?;
        (common::native_gallery_selected(&update.screen) == vec!["gallery-1".to_string()])
            .then_some(())
    });
    wait_for_store(cx, &store, |s| {
        let update = s.native_plugin_update("fixture-toolkit")?;
        (diagram_rects(&update.screen) == Some(2)).then_some(())
    });

    // Rows invoke their action and their trailing button's own id.
    click_in_scrolling(cx, "native-row-row-1");
    wait_store_log(cx, &store, "fixture-toolkit", "row-use-1");
    click_in_scrolling(cx, "native-row-button-row-copy-0");
    wait_store_log(cx, &store, "fixture-toolkit", "row-copy-0");

    // Body actions carry the current inputs map too: the text field was
    // cleared by Run, while the note and the password still hold their values.
    click_in_scrolling(cx, "native-action-toast-info");
    wait_store_log(
        cx,
        &store,
        "fixture-toolkit",
        "toast-inputs:|line1\nline2\n|s3cret",
    );

    // A slow invoke shows busy, rejects a second invoke, and lands once.
    press_without_waiting(cx, "native-action-toolkit-slow");
    assert!(
        cx.debug_bounds("native-busy").is_some(),
        "an in-flight native action shows the busy state"
    );
    let err = cx
        .update_entity(&store, |s, _| {
            s.invoke_native_plugin("fixture-toolkit", "toolkit-run", NativeActionValue::Null)
        })
        .expect_err("an invoke while busy is rejected");
    assert!(err.contains("already handling"), "{err}");
    wait_for_store(cx, &store, |s| {
        (!s.native_plugin_busy("fixture-toolkit")
            && common::native_log_lines(&s.native_plugin_update("fixture-toolkit")?.screen)
                .iter()
                .any(|line| line == "slow"))
        .then_some(())
    });
    std::thread::sleep(Duration::from_millis(100));
    let slow_count = store_log(cx, &store, "fixture-toolkit")
        .iter()
        .filter(|line| line.as_str() == "slow")
        .count();
    assert_eq!(slow_count, 1, "the rejected second press queued nothing");
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn native_toast_effects_render_and_hotkey_effects_arm_conflict_trigger_and_disarm(
    cx: &mut TestAppContext,
) {
    let home = ScratchHome::new();
    home.install_native_fixture("fixture-toolkit-a", "Toolkit A", "1.0.0");
    home.install_native_fixture("fixture-toolkit-b", "Toolkit B", "1.0.0");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, mut net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"fixture-toolkit-a":true,"fixture-toolkit-b":true}}}"#,
    );
    for id in ["fixture-toolkit-a", "fixture-toolkit-b"] {
        wait_for_store(cx, &store, |s| {
            matches!(s.native_plugin_status(id), Some(NativePluginStatus::Ready)).then_some(())
        });
    }
    wait_for_bounds(cx, "rail-plugin-fixture-toolkit-a");

    // toast effects of every kind land in the app's in-app notice area.
    for (action, message) in [
        ("toast-info", "Toolkit info toast"),
        ("toast-success", "Toolkit success toast"),
        ("toast-error", "Toolkit error toast"),
    ] {
        cx.update_entity(&store, |s, _| {
            s.invoke_native_plugin("fixture-toolkit-a", action, NativeActionValue::Null)
                .expect("toast action accepted")
        });
        assert!(
            wait_accessible_label(cx, &store, message, Duration::from_secs(8)),
            "the {action} toast renders as an accessible notice: {:?}",
            page_labels(cx)
        );
    }

    // The first plugin arms Ctrl+Shift+V for its action.
    cx.update_entity(&store, |s, _| {
        s.invoke_native_plugin("fixture-toolkit-a", "hotkey-on", NativeActionValue::Null)
            .expect("arm action accepted")
    });
    assert!(
        wait_net_command(cx, &store, &mut net_rx, |command| matches!(
            command,
            NetCommand::HotkeyArm { plugin_id, action }
                if plugin_id == "fixture-toolkit-a" && action == "hotkey-action"
        )),
        "hotkey-on arms Ctrl+Shift+V for the plugin's action"
    );

    // A second plugin's arm is rejected with a host error toast and no arm
    // command; the first owner stays in place.
    cx.update_entity(&store, |s, _| {
        s.invoke_native_plugin("fixture-toolkit-b", "hotkey-on", NativeActionValue::Null)
            .expect("second arm action accepted")
    });
    assert!(
        wait_accessible_label(
            cx,
            &store,
            "Ctrl+Shift+V is already assigned to another plugin",
            Duration::from_secs(8)
        ),
        "a conflicting arm shows the host error toast"
    );
    while let Ok(command) = net_rx.try_recv() {
        assert!(
            !matches!(command, NetCommand::HotkeyArm { plugin_id, .. } if plugin_id == "fixture-toolkit-b"),
            "the rejected plugin never gets an arm command"
        );
    }

    // A failed OS registration (no Hyprland, key taken) releases the owner and
    // shows the host error toast; the plugin can retry later.
    cx.update_entity(&store, |s, cx| {
        s.on_net_event(
            UiEvent::NativeHotkeyResult {
                plugin_id: "fixture-toolkit-a".into(),
                action: "hotkey-action".into(),
                ok: false,
                error: Some("no Hyprland session".into()),
            },
            cx,
        );
    });
    assert!(
        wait_accessible_label(
            cx,
            &store,
            "Ctrl+Shift+V could not be bound: no Hyprland session",
            Duration::from_secs(8)
        ),
        "a registration failure shows a host error toast"
    );
    cx.update_entity(&store, |s, _| {
        s.invoke_native_plugin("fixture-toolkit-a", "hotkey-on", NativeActionValue::Null)
            .expect("retry arm accepted")
    });
    assert!(
        wait_net_command(cx, &store, &mut net_rx, |command| matches!(
            command,
            NetCommand::HotkeyArm { plugin_id, action }
                if plugin_id == "fixture-toolkit-a" && action == "hotkey-action"
        )),
        "after a failure the owner is free to arm again"
    );

    // A system-wide trigger reaches the armed plugin action, whose screen and
    // toast effects are applied like any other invoke.
    cx.update_entity(&store, |s, cx| {
        s.on_net_event(
            UiEvent::NativeHotkeyTriggered {
                plugin_id: "fixture-toolkit-a".into(),
                action: "hotkey-action".into(),
            },
            cx,
        );
    });
    wait_store_log(cx, &store, "fixture-toolkit-a", "hotkey-action");
    assert!(
        wait_accessible_label(cx, &store, "Toolkit hotkey fired", Duration::from_secs(8)),
        "the triggered action's toast renders: {:?}",
        page_labels(cx)
    );
    // A trigger with a missing/unarmed plugin is dropped without panic.
    cx.update_entity(&store, |s, cx| {
        s.on_net_event(
            UiEvent::NativeHotkeyTriggered {
                plugin_id: "fixture-toolkit-b".into(),
                action: "hotkey-action".into(),
            },
            cx,
        );
    });
    pump_native(cx);
    assert!(
        !store_log(cx, &store, "fixture-toolkit-b")
            .iter()
            .any(|line| line == "hotkey-action"),
        "an unarmed plugin is not invoked by the trigger"
    );

    // Disabling the owner releases the binding immediately.
    cx.update_entity(&store, |s, _| {
        s.set_plugin_enabled("fixture-toolkit-a", false)
            .expect("disable armed plugin")
    });
    assert!(
        wait_net_command(cx, &store, &mut net_rx, |command| matches!(
            command,
            NetCommand::HotkeyDisarm { plugin_id } if plugin_id == "fixture-toolkit-a"
        )),
        "disabling the owner disarms Ctrl+Shift+V"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}
