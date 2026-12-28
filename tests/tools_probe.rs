//! Headless probes for the plugin-backed Tools section: the Tools shell lists
//! active `surface: "tools"` plugins, and the five former built-in tools run
//! as real native plugins loaded from scratch packages.
//!
//! Every probe uses a scratch HOME, a scratch settings file and a scratch
//! package registry. Fake `wl-copy` / `dotnet` scripts on the probe PATH keep
//! the probes off the real clipboard and off any real CLI or network.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::Store;
use warp_station::store::plugins::NativePluginStatus;
use warp_station::ui::window::MainWindow;
use warp_station_core::plugin::{NativeBlock, NativeScreen, NativeScreenUpdate};
use warp_station_core::settings::SettingsService;

mod common;

/// Serializes the HOME-swapping probes against each other.
static HOME_LOCK: Mutex<()> = Mutex::new(());

/// Restores one process-global environment variable when the probe ends.
struct EnvGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        // SAFETY: process-global env; the probe holds the HOME lock for its
        // whole run and restores the previous value on drop.
        unsafe { std::env::set_var(key, value) };
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: as above, single-probe env scope under the HOME lock.
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

/// A scratch HOME with fake `wl-copy` and `dotnet` executables on PATH for the
/// probe's lifetime. Drop restores HOME/USERPROFILE/XDG_CONFIG_HOME/PATH.
struct ScratchHome {
    _guard: MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    previous_home: Option<OsString>,
    previous_profile: Option<OsString>,
    previous_xdg_config: Option<OsString>,
    previous_path: Option<OsString>,
}

impl ScratchHome {
    fn new() -> Self {
        let guard = HOME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().expect("scratch home");
        let previous_home = std::env::var_os("HOME");
        let previous_profile = std::env::var_os("USERPROFILE");
        let previous_xdg_config = std::env::var_os("XDG_CONFIG_HOME");
        let previous_path = std::env::var_os("PATH");
        // SAFETY: process-global env; serialized against the sibling probes.
        unsafe {
            std::env::set_var("HOME", dir.path());
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", dir.path());
            std::env::set_var("XDG_CONFIG_HOME", dir.path().join(".config"));
            std::env::remove_var("WARP_STATION_TOOLS_OPEN");
            std::env::remove_var("WARP_STATION_PAGE");
        }
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).expect("create scratch bin");
        #[cfg(unix)]
        {
            common::write_script(
                &bin.join("wl-copy"),
                "#!/bin/sh\ncat > \"$HOME/.warp/wl-copy.out\"\n",
            );
            common::write_script(
                &bin.join("dotnet"),
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/.warp/fake-dotnet.log\"\n\
                 case \"$*\" in\n\
                   *\"locals global-packages --list\"*) printf 'global-packages: %s/.warp/nuget-global\\n' \"$HOME\" ;;\n\
                 esac\nexit 0\n",
            );
            let mut paths = vec![bin];
            if let Some(previous) = &previous_path {
                paths.extend(std::env::split_paths(previous));
            }
            // SAFETY: as above; PATH is restored by Drop.
            unsafe {
                std::env::set_var(
                    "PATH",
                    std::env::join_paths(paths).expect("join probe PATH"),
                );
            }
        }
        Self {
            _guard: guard,
            dir,
            previous_home,
            previous_profile,
            previous_xdg_config,
            previous_path,
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn plugin_data_path(&self, id: &str) -> PathBuf {
        self.path()
            .join(".warp")
            .join("station")
            .join("plugin-data")
            .join(id)
    }

    fn wl_copy_output(&self) -> PathBuf {
        self.path().join(".warp").join("wl-copy.out")
    }

    fn fake_dotnet_log(&self) -> PathBuf {
        self.path().join(".warp").join("fake-dotnet.log")
    }

    fn install_tool(&self, id: &str, name: &str, _description: &str) -> PathBuf {
        common::install_tool_plugin_package(
            self.path(),
            id,
            name,
            &common::tool_plugin_library(id),
            serde_json::json!({}),
            &[],
        )
    }

    /// Install one of the fixture native plugins as a tool-surface package, so
    /// ordering/blocked-state probes do not need a real tool crate.
    fn install_fixture_tool(
        &self,
        id: &str,
        name: &str,
        extra: serde_json::Value,
        requires: &[&str],
    ) -> PathBuf {
        common::install_tool_plugin_package(
            self.path(),
            id,
            name,
            common::native_fixture_library(),
            extra,
            requires,
        )
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        // SAFETY: the HOME lock is still held (it drops after this body); put
        // the probe's process globals back the way they were found.
        unsafe {
            match &self.previous_home {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }
            match &self.previous_profile {
                Some(value) => std::env::set_var("USERPROFILE", value),
                None => std::env::remove_var("USERPROFILE"),
            }
            match &self.previous_xdg_config {
                Some(value) => std::env::set_var("XDG_CONFIG_HOME", value),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
            match &self.previous_path {
                Some(value) => std::env::set_var("PATH", value),
                None => std::env::remove_var("PATH"),
            }
        }
    }
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// Advance the GPUI test clock enough for the native page's one-second poll
/// and the Store's once-a-second beat to run, then repaint.
fn pump_native(cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(1100));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// Open a MainWindow over the scratch registry and settings file. The caller
/// sets any `WARP_STATION_*` env hook before calling, since MainWindow reads
/// them at construction.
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

fn wait_for_bounds(
    cx: &mut gpui::VisualTestContext,
    selector: &'static str,
) -> gpui::Bounds<gpui::Pixels> {
    let deadline = Instant::now() + Duration::from_secs(10);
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

fn wait_native_bounds(
    cx: &mut gpui::VisualTestContext,
    selector: &'static str,
) -> gpui::Bounds<gpui::Pixels> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        pump_native(cx);
        if let Some(bounds) = cx.debug_bounds(selector) {
            return bounds;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for native selector {selector}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_native_gone(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        pump_native(cx);
        if cx.debug_bounds(selector).is_none() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {selector} to disappear"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A per-test dynamic selector for the helpers that take `&'static str`.
fn leaked(selector: &str) -> &'static str {
    Box::leak(selector.to_string().into_boxed_str())
}

fn click_in(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = wait_for_bounds(cx, selector);
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

fn wait_native_ready(cx: &mut gpui::VisualTestContext, store: &gpui::Entity<Store>, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        pump_native(cx);
        if cx.update_entity(store, |s, _| {
            matches!(s.native_plugin_status(id), Some(NativePluginStatus::Ready))
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {id} to become Ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait until the plugin's last screen satisfies `check`.
fn wait_screen<T>(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    id: &str,
    mut check: impl FnMut(&NativeScreenUpdate) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        pump_native(cx);
        let ready = cx.update_entity(store, |s, _| {
            let update = s.native_plugin_update(id)?;
            check(&update)
        });
        if let Some(value) = ready {
            return value;
        }
        if Instant::now() >= deadline {
            let last = cx.update_entity(store, |s, _| {
                s.native_plugin_update(id)
                    .map(|update| format!("{:?}", update.screen))
            });
            panic!("timed out waiting for the {id} screen condition; last screen: {last:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn screen_now(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    id: &str,
) -> NativeScreenUpdate {
    cx.update_entity(store, |s, _| {
        s.native_plugin_update(id)
            .unwrap_or_else(|| panic!("{id} has a screen update"))
    })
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

fn tick_store(cx: &mut gpui::VisualTestContext, store: &gpui::Entity<Store>) {
    cx.update_entity(store, |s, cx| {
        s.tick_notices(cx);
    });
}

/// Wait for an in-app toast (or any accessible label) after draining the
/// host-side plugin effects on the Store's once-a-second tick. Probes have no
/// main-loop beat timer, so the test drives the tick itself.
fn wait_for_toast(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    needle: &str,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        pump_native(cx);
        tick_store(cx, store);
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
        if has_label_containing(cx, needle) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn focus_and_type(cx: &mut gpui::VisualTestContext, selector: &'static str, text: &str) {
    let bounds = wait_native_bounds(cx, selector);
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
    cx.simulate_input(text);
    draw(cx);
}

fn wait_file_contains(path: &Path, expected: &str) -> bool {
    common::wait_until(Duration::from_secs(8), || {
        fs::read_to_string(path)
            .ok()
            .filter(|text| text == expected)
            .map(|_| true)
    })
}

fn wait_file_contains_needle(path: &Path, needle: &str) -> bool {
    common::wait_until(Duration::from_secs(8), || {
        fs::read_to_string(path)
            .ok()
            .filter(|text| text.contains(needle))
            .map(|_| true)
    })
}

fn wait_command(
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

fn screen_has_diagram_rects(screen: &NativeScreen, expected: usize) -> bool {
    screen.blocks.iter().any(|block| match block {
        NativeBlock::Diagram { rects, .. } => rects.len() == expected,
        _ => false,
    })
}

// ---------------------------------------------------------------------------
// Tools shell
// ---------------------------------------------------------------------------

#[gpui::test]
fn tools_lists_active_plugins_in_order_falls_back_and_shows_empty_state(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_tool("formatters", "Formatters", "Base64 and case conversion");
    home.install_tool(
        "clipboard-password",
        "Clipboard Password",
        "One stored password",
    );
    home.install_tool("nuget-local", "NuGet Package Manager", "Watch a folder");
    home.install_fixture_tool("aaa-other", "Other Tool", serde_json::json!({}), &[]);
    home.install_fixture_tool("zzz-off", "Off Tool", serde_json::json!({}), &[]);
    // Real snapit manifests require the app package; a missing dependency
    // leaves it installed but blocked (never listed in Tools).
    home.install_fixture_tool(
        "snapit",
        "SnapIt",
        serde_json::json!({"platforms": ["windows"], "requires": ["app:warp-snapit"]}),
        &["app:warp-snapit"],
    );
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"aaa-other":true,"zzz-off":false}}}"#,
    );
    click_in(cx, "rail-tools");

    let formatters = wait_for_bounds(cx, "tool-formatters").origin.y;
    let clipboard = wait_for_bounds(cx, "tool-clipboard-password").origin.y;
    let nuget = wait_for_bounds(cx, "tool-nuget-local").origin.y;
    let other = wait_for_bounds(cx, "tool-aaa-other").origin.y;
    assert!(
        formatters < clipboard && clipboard < nuget && nuget < other,
        "first-party tools keep the old order, other tool plugins follow by id: \
         formatters={formatters} clipboard={clipboard} nuget={nuget} other={other}"
    );
    assert!(
        cx.debug_bounds("tool-zzz-off").is_none(),
        "a disabled tool plugin is not listed"
    );
    assert!(
        cx.debug_bounds("tool-snapit").is_none(),
        "a blocked tool plugin is not listed"
    );
    wait_for_bounds(cx, "tool-page");
    wait_native_ready(cx, &store, "formatters");
    wait_native_bounds(cx, "native-title-formatters");

    // Selecting another tool swaps the detail page.
    click_in(cx, "tool-clipboard-password");
    wait_native_ready(cx, &store, "clipboard-password");
    wait_native_bounds(cx, "native-title-clipboard-password");

    // Disabling the selected plugin falls back to the first active tool.
    cx.update_entity(&store, |s, _| {
        s.set_plugin_enabled("clipboard-password", false)
            .expect("disable clipboard-password")
    });
    wait_native_gone(cx, "tool-clipboard-password");
    wait_native_bounds(cx, "native-title-formatters");
    assert!(
        cx.debug_bounds("native-title-clipboard-password").is_none(),
        "the disabled tool's page is gone"
    );

    // Disabling the remaining tools leaves the empty Tools state.
    cx.update_entity(&store, |s, _| {
        for id in ["formatters", "nuget-local", "aaa-other"] {
            s.set_plugin_enabled(id, false).expect("disable tool");
        }
    });
    wait_for_bounds(cx, "tools-empty");
    wait_for_bounds(cx, "tool-page-empty");
    assert!(
        has_label(cx, "No tools enabled"),
        "the empty list names its state: {:?}",
        page_labels(cx)
    );
    assert!(
        has_label(
            cx,
            "No tools enabled — install or enable tool plugins in Settings → Plugins."
        ),
        "the empty detail points at Settings > Plugins: {:?}",
        page_labels(cx)
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn tool_plugins_never_get_a_rail_entry_and_switching_tools_keeps_unsent_edits(
    cx: &mut TestAppContext,
) {
    let home = ScratchHome::new();
    home.install_tool("formatters", "Formatters", "Base64 and case conversion");
    home.install_tool(
        "clipboard-password",
        "Clipboard Password",
        "One stored password",
    );
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-tools").is_some(),
        "the Tools rail item is present"
    );
    for id in ["formatters", "clipboard-password"] {
        assert!(
            cx.debug_bounds(leaked(&format!("rail-plugin-{id}")))
                .is_none(),
            "tool plugin {id} must not get a generic rail entry"
        );
    }
    // The tool plugins show in Tools, and nothing else is added to the rail.
    click_in(cx, "rail-tools");
    wait_for_bounds(cx, "tool-formatters");
    wait_native_ready(cx, &store, "formatters");
    wait_native_bounds(cx, "native-title-formatters");

    // The tool page keeps the old reading-width column.
    let page = cx.debug_bounds("native-page").expect("native page");
    let max_width = gpui::px(
        warpui_kit_core::shell::READING_WIDTH + 2. * warpui_kit_core::shell::DETAIL_PADDING,
    );
    assert!(
        page.size.width <= max_width + gpui::px(1.),
        "tool pages stay in the reading column: {:?}",
        page.size.width
    );

    // Unsent edit survives switching to another tool and back.
    focus_and_type(cx, "native-input-text", "kept draft");
    click_in(cx, "tool-clipboard-password");
    wait_native_ready(cx, &store, "clipboard-password");
    wait_native_bounds(cx, "native-title-clipboard-password");
    click_in(cx, "tool-formatters");
    wait_native_bounds(cx, "native-title-formatters");
    let value = cx.update(|window, _| {
        use gpui_kit::test::TestQueryExt as _;
        window
            .elements()
            .into_iter()
            .find(|element| matches!(element.label(), Some("Paste text…") | Some("text")))
            .and_then(|element| element.value().map(str::to_string))
    });
    assert_eq!(
        value.as_deref(),
        Some("kept draft"),
        "the cached page kept the unsent field text across a tool switch"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn tools_open_env_nuget_opens_the_nuget_local_plugin(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_tool("formatters", "Formatters", "Base64 and case conversion");
    home.install_tool(
        "nuget-local",
        "NuGet Package Manager",
        "Watch a folder for .nupkg builds",
    );
    let _env = EnvGuard::set("WARP_STATION_TOOLS_OPEN", "nuget");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    wait_native_ready(cx, &store, "nuget-local");
    wait_native_bounds(cx, "native-title-nuget-local");
    assert!(
        cx.debug_bounds("native-title-formatters").is_none(),
        "the legacy `nuget` value maps to `nuget-local`, not formatters"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn tools_open_env_clipboard_opens_the_clipboard_password_plugin(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_tool("formatters", "Formatters", "Base64 and case conversion");
    home.install_tool(
        "clipboard-password",
        "Clipboard Password",
        "One stored password",
    );
    let _env = EnvGuard::set("WARP_STATION_TOOLS_OPEN", "clipboard");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    wait_native_ready(cx, &store, "clipboard-password");
    wait_native_bounds(cx, "native-title-clipboard-password");
    assert!(
        cx.debug_bounds("native-title-formatters").is_none(),
        "the legacy `clipboard` value maps to `clipboard-password`"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn page_env_opens_tools_and_a_windows_only_tool_is_not_listed_here(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_fixture_tool(
        "win-only",
        "Windows Only",
        serde_json::json!({"platforms": ["windows"]}),
        &[],
    );
    let _env = EnvGuard::set("WARP_STATION_PAGE", "tools");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"win-only":true}}}"#,
    );
    wait_for_bounds(cx, "tool-page");
    if cfg!(windows) {
        wait_for_bounds(cx, "tool-win-only");
    } else {
        wait_for_bounds(cx, "tools-empty");
        assert!(
            cx.debug_bounds("tool-win-only").is_none(),
            "a windows-only tool is not listed outside Windows"
        );
    }
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

// ---------------------------------------------------------------------------
// Real plugins end to end
// ---------------------------------------------------------------------------

#[gpui::test]
fn formatters_plugin_runs_modes_commits_with_enter_and_copies_history(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_tool("formatters", "Formatters", "Base64 and case conversion");
    let _env = EnvGuard::set("WARP_STATION_TOOLS_OPEN", "formatters");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    wait_native_ready(cx, &store, "formatters");
    wait_native_bounds(cx, "native-title-formatters");
    wait_native_bounds(cx, "native-block-choices-0");
    wait_native_bounds(cx, "native-block-inputs-1");
    wait_native_bounds(cx, "native-block-log-2");
    assert!(
        screen_now(cx, &store, "formatters")
            .screen
            .blocks
            .iter()
            .any(
                |block| matches!(block, NativeBlock::Log { lines, empty: Some(empty) }
                if lines.is_empty() && empty == "Result appears here.")
            ),
        "the empty log carries its placeholder in the screen"
    );
    assert!(
        has_label(cx, "Result appears here."),
        "the empty log shows its placeholder: {:?}",
        page_labels(cx)
    );

    // Run is in the page head above the input, and mode choices share a row.
    let run = cx
        .debug_bounds("native-action-run")
        .expect("Run header button");
    let input = cx.debug_bounds("native-input-text").expect("text input");
    assert!(
        run.origin.y + run.size.height <= input.origin.y,
        "Run {run:?} sits above the input {input:?}"
    );
    let encode = cx
        .debug_bounds("native-choice-mode-base64-encode")
        .expect("encode choice");
    let decode = cx
        .debug_bounds("native-choice-mode-base64-decode")
        .expect("decode choice");
    assert_eq!(encode.origin.y, decode.origin.y, "modes share one row");
    assert!(
        input.size.height >= gpui::px(100.),
        "the multiline input keeps ~6 rows ({:?})",
        input.size.height
    );

    // Type, then press the header Run without Enter: the button is clickable
    // and the current text travels in the inputs map. The plugin runs, shows
    // the base64 output, clears the field and records the history row.
    focus_and_type(cx, "native-input-text", "hello world");
    click_in(cx, "native-action-run");
    wait_screen(cx, &store, "formatters", |update| {
        common::native_log_lines(&update.screen)
            .contains(&"aGVsbG8gd29ybGQ=".to_string())
            .then_some(())
    });
    wait_screen(cx, &store, "formatters", |update| {
        (common::native_input_value(&update.screen, "text").as_deref() == Some("")).then_some(())
    });
    wait_native_bounds(cx, "native-row-history-0");
    assert!(
        wait_for_toast(cx, &store, "aGVsbG8gd29ybGQ=", Duration::from_secs(4)),
        "the result box shows the base64 output: {:?}",
        page_labels(cx)
    );

    // Changing the mode and typing again: Enter commits with the new mode.
    click_in(cx, "native-choice-mode-snake");
    focus_and_type(cx, "native-input-text", "helloWorld Foo");
    cx.simulate_keystrokes("enter");
    draw(cx);
    wait_screen(cx, &store, "formatters", |update| {
        common::native_log_lines(&update.screen)
            .contains(&"hello_world__foo".to_string())
            .then_some(())
    });

    // Clicking a history row loads its value back into the plugin's screen
    // (which enables Run); Run then uses the current inputs text.
    click_in(cx, "native-choice-mode-base64-encode");
    click_in(cx, "native-row-history-0");
    wait_screen(cx, &store, "formatters", |update| {
        (common::native_input_value(&update.screen, "text").as_deref() == Some("hello_world__foo"))
            .then_some(())
    });
    click_in(cx, "native-action-run");
    wait_screen(cx, &store, "formatters", |update| {
        common::native_log_lines(&update.screen)
            .contains(&"aGVsbG9fd29ybGRfX2Zvbw==".to_string())
            .then_some(())
    });
    assert!(
        cx.debug_bounds("native-row-history-0").is_some(),
        "the base64 result added another history row"
    );
    assert!(
        cx.debug_bounds("native-row-history-1").is_some()
            && cx.debug_bounds("native-row-history-2").is_some(),
        "earlier history rows remain"
    );

    #[cfg(target_os = "linux")]
    {
        let _ = fs::remove_file(home.wl_copy_output());
        click_in(cx, "native-row-button-history-copy-0");
        assert!(
            wait_file_contains(&home.wl_copy_output(), "aGVsbG9fd29ybGRfX2Zvbw=="),
            "The history copy button hands the newest result to wl-copy"
        );
        // Copying a row must not also fire the row's own use action.
        wait_screen(cx, &store, "formatters", |update| {
            (common::native_input_value(&update.screen, "text").as_deref() == Some(""))
                .then_some(())
        });
        assert!(
            wait_for_toast(cx, &store, "Copied to clipboard", Duration::from_secs(4)),
            "the plugin's copy toast renders in the app: {:?}",
            page_labels(cx)
        );
    }
    // Clear history removes the rows and its button.
    click_in(cx, "native-action-clear-history");
    wait_screen(cx, &store, "formatters", |update| {
        (!update
            .screen
            .blocks
            .iter()
            .any(|block| matches!(block, NativeBlock::Rows { .. })))
        .then_some(())
    });
    wait_native_gone(cx, "native-row-history-0");
    assert!(
        cx.debug_bounds("native-action-clear-history").is_none(),
        "Clear history disappears with the empty history"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn clipboard_password_plugin_saves_copies_clears_and_arms_the_hotkey(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_tool(
        "clipboard-password",
        "Clipboard Password",
        "One stored password",
    );
    let _env = EnvGuard::set("WARP_STATION_TOOLS_OPEN", "clipboard");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, mut net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    wait_native_ready(cx, &store, "clipboard-password");
    wait_native_bounds(cx, "native-title-clipboard-password");
    wait_native_bounds(cx, "native-input-password");
    assert_eq!(
        common::native_input_placeholder(
            &screen_now(cx, &store, "clipboard-password").screen,
            "password"
        )
        .as_deref(),
        Some("Type your password here…"),
        "the empty store shows the type placeholder"
    );

    // The init hotkey effect arms Ctrl+Shift+V for this plugin's action.
    assert!(
        wait_command(cx, &store, &mut net_rx, |command| matches!(
            command,
            NetCommand::HotkeyArm { plugin_id, action }
                if plugin_id == "clipboard-password" && action == "hotkey-copy"
        )),
        "the init hotkey effect arms Ctrl+Shift+V for hotkey-copy"
    );

    // Pressing Save after typing must pick up the unsent input text.
    focus_and_type(cx, "native-input-password", ":pat123");
    click_in(cx, "native-action-save");
    let saved_path = home
        .plugin_data_path("clipboard-password")
        .join("settings.json");
    common::wait_until(Duration::from_secs(8), || {
        fs::read_to_string(&saved_path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .filter(|value| value["encoded_password"] == "OnBhdDEyMw==")
            .map(|_| ())
    });
    wait_screen(cx, &store, "clipboard-password", |update| {
        (common::native_status_label(&update.screen).as_deref()
            == Some("Password saved successfully! Use Ctrl+Shift+V to paste it."))
        .then_some(())
    });
    wait_screen(cx, &store, "clipboard-password", |update| {
        (common::native_input_value(&update.screen, "password").as_deref() == Some(""))
            .then_some(())
    });
    assert!(
        wait_for_toast(cx, &store, "Password saved", Duration::from_secs(4)),
        "the save toast renders in the app: {:?}",
        page_labels(cx)
    );
    assert_eq!(
        common::native_input_placeholder(
            &screen_now(cx, &store, "clipboard-password").screen,
            "password"
        )
        .as_deref(),
        Some("Stored — type a new password"),
        "the stored password becomes the placeholder"
    );

    // Copy writes the decoded secret through wl-copy and toasts.
    #[cfg(target_os = "linux")]
    {
        let _ = fs::remove_file(home.wl_copy_output());
        click_in(cx, "native-action-copy");
        assert!(
            wait_file_contains(&home.wl_copy_output(), ":pat123"),
            "Copy hands the stored password to wl-copy"
        );
        assert!(
            wait_for_toast(
                cx,
                &store,
                "Password copied to clipboard",
                Duration::from_secs(4)
            ),
            "Copy toasts the result: {:?}",
            page_labels(cx)
        );

        // A system-wide trigger invokes the armed plugin action; the plugin
        // copies and toasts, so nothing is copied by the host.
        let _ = fs::remove_file(home.wl_copy_output());
        cx.update_entity(&store, |s, cx| {
            s.on_net_event(
                UiEvent::NativeHotkeyTriggered {
                    plugin_id: "clipboard-password".into(),
                    action: "hotkey-copy".into(),
                },
                cx,
            );
        });
        assert!(
            wait_file_contains(&home.wl_copy_output(), ":pat123"),
            "the hotkey trigger invokes hotkey-copy which copies the password"
        );
        assert!(
            wait_for_toast(
                cx,
                &store,
                "Password copied to clipboard",
                Duration::from_secs(4)
            ),
            "hotkey-copy toasts through the plugin effect"
        );
    }

    // Two-step clear: first click asks for confirmation, second removes it.
    click_in(cx, "native-action-clear-stored");
    wait_screen(cx, &store, "clipboard-password", |update| {
        common::native_status_label(&update.screen)
            .as_deref()
            .filter(|label| *label == "Click Clear again to remove the stored password.")
            .map(|_| ())
    });
    assert!(
        has_label(cx, "Confirm clear?"),
        "the first clear click arms the confirmation: {:?}",
        page_labels(cx)
    );
    click_in(cx, "native-action-clear-stored");
    wait_screen(cx, &store, "clipboard-password", |update| {
        (common::native_status_label(&update.screen).as_deref() == Some("Password cleared"))
            .then_some(())
    });
    let cleared: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&saved_path).expect("cleared settings read"))
            .expect("cleared settings json");
    assert_eq!(
        cleared["encoded_password"],
        serde_json::Value::Null,
        "the stored password is removed from the plugin's document"
    );
    assert!(
        wait_for_toast(cx, &store, "Password cleared", Duration::from_secs(4)),
        "the clear toast renders: {:?}",
        page_labels(cx)
    );

    // Disabling the plugin releases the system-wide hotkey immediately.
    cx.update_entity(&store, |s, _| {
        s.set_plugin_enabled("clipboard-password", false)
            .expect("disable clipboard-password")
    });
    assert!(
        wait_command(cx, &store, &mut net_rx, |command| matches!(
            command,
            NetCommand::HotkeyDisarm { plugin_id } if plugin_id == "clipboard-password"
        )),
        "disabling the owner disarms Ctrl+Shift+V"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[cfg(unix)]
#[gpui::test]
fn nuget_local_plugin_watches_a_fake_folder_and_logs_activity(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_tool(
        "nuget-local",
        "NuGet Package Manager",
        "Watch a folder for .nupkg builds",
    );
    // The plugin's own settings file is written before its first session so
    // the copy delay stays short; the real default is honored by the plugin's
    // own unit tests.
    let data_dir = home.plugin_data_path("nuget-local");
    fs::create_dir_all(&data_dir).expect("plugin data dir");
    fs::write(
        data_dir.join("settings.json"),
        r#"{"schema_version":1,"watch_folder":null,"filter":"*.nupkg","file_copy_delay_ms":100,"count_reset_interval_seconds":60}"#,
    )
    .expect("plugin settings");
    let _env = EnvGuard::set("WARP_STATION_TOOLS_OPEN", "nuget");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    wait_native_ready(cx, &store, "nuget-local");
    wait_native_bounds(cx, "native-title-nuget-local");
    wait_native_bounds(cx, "native-input-folder");

    let build_folder = home.path().join("builds");
    fs::create_dir_all(&build_folder).expect("watch folder");
    let folder_text = build_folder.to_string_lossy().to_string();
    focus_and_type(cx, "native-input-folder", &folder_text);
    // Start Watch is clicked with the unsent folder still in the field: the
    // host sends it in the inputs map, and the plugin applies it before
    // starting.
    click_in(cx, "native-action-watch");
    wait_screen(cx, &store, "nuget-local", |update| {
        (common::native_metric_value(&update.screen, "Local cache")
            == Some(build_folder.join("nugets").to_string_lossy().to_string()))
        .then_some(())
    });
    wait_screen(cx, &store, "nuget-local", |update| {
        (common::native_status_label(&update.screen).as_deref() == Some("Watching for new builds"))
            .then_some(())
    });
    let saved: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(data_dir.join("settings.json")).expect("plugin settings read"),
    )
    .expect("plugin settings json");
    assert_eq!(
        saved["watch_folder"], folder_text,
        "Starting the watch applied the typed folder to the plugin's own settings"
    );

    // The running watch resolves the fake dotnet global cache and logs the
    // start line.
    wait_screen(cx, &store, "nuget-local", |update| {
        (common::native_metric_value(&update.screen, "Global cache")
            == Some(
                home.path()
                    .join(".warp")
                    .join("nuget-global")
                    .to_string_lossy()
                    .to_string(),
            ))
        .then_some(())
    });
    wait_screen(cx, &store, "nuget-local", |update| {
        common::native_log_lines(&update.screen)
            .iter()
            .any(|line| line.contains("▶ Watching"))
            .then_some(())
    });

    // Drop a package into the watched folder: the plugin clears its global
    // cache entry and copies it into `<watch>/nugets`, logging both.
    let package = build_folder.join("Example.1.0.0.nupkg");
    fs::write(&package, b"fake nupkg").expect("write fake package");
    wait_screen(cx, &store, "nuget-local", |update| {
        common::native_log_lines(&update.screen)
            .iter()
            .any(|line| line.contains("Copied to"))
            .then_some(())
    });
    assert!(
        build_folder
            .join("nugets")
            .join("Example.1.0.0.nupkg")
            .is_file(),
        "the package landed in the plugin's local cache folder"
    );
    let dotnet_log = fs::read_to_string(home.fake_dotnet_log()).unwrap_or_default();
    assert!(
        dotnet_log.contains("nuget locals global-packages --list"),
        "the plugin resolved the global cache through the fake dotnet: {dotnet_log}"
    );

    // Register source runs the plugin's dotnet layer and logs the outcome.
    click_in(cx, "native-action-register");
    assert!(
        wait_file_contains_needle(&home.fake_dotnet_log(), "nuget add source"),
        "Register source calls dotnet nuget add source"
    );
    wait_screen(cx, &store, "nuget-local", |update| {
        common::native_log_lines(&update.screen)
            .iter()
            .any(|line| line.contains("Registered NuGet source"))
            .then_some(())
    });

    click_in(cx, "native-action-watch");
    wait_screen(cx, &store, "nuget-local", |update| {
        (common::native_status_label(&update.screen).as_deref() == Some("Watch is idle"))
            .then_some(())
    });
    wait_screen(cx, &store, "nuget-local", |update| {
        common::native_log_lines(&update.screen)
            .iter()
            .any(|line| line.contains("Stopped watching"))
            .then_some(())
    });
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[gpui::test]
fn snapit_plugin_renders_layout_gallery_and_selects_a_diagram(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    // On Linux the shipped manifest is Windows-only; this probe installs the
    // same library without the platform gate so the page itself is exercised
    // everywhere (the engine toggle stays Windows-only).
    home.install_tool("snapit", "SnapIt", "Snap windows into zone layouts");
    let layouts = home.path().join(".warp").join("snapit").join("layouts");
    fs::create_dir_all(&layouts).expect("layouts dir");
    fs::write(
        layouts.join("a.json"),
        r#"{"name":"Two columns","size":"1920,1080","layout_lines":[{"point":"960,0","size":"0,1080"}]}"#,
    )
    .expect("layout a");
    fs::write(
        layouts.join("b.json"),
        r#"{"name":"Quad","size":"1920,1080","layout_lines":[{"point":"960,0","size":"0,1080"},{"point":"0,540","size":"1920,0"}]}"#,
    )
    .expect("layout b");
    let _env = EnvGuard::set("WARP_STATION_TOOLS_OPEN", "snapit");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    wait_native_ready(cx, &store, "snapit");
    wait_native_bounds(cx, "native-title-snapit");
    wait_native_bounds(cx, "native-gallery-layout-0");
    wait_native_bounds(cx, "native-gallery-layout-1");
    let diagram = wait_native_bounds(cx, "native-diagram-2");
    assert!(
        diagram.size.width > gpui::px(100.) && diagram.size.height > gpui::px(60.),
        "the diagram is a large proportional preview: {diagram:?}"
    );
    assert_eq!(
        common::native_gallery_selected(&screen_now(cx, &store, "snapit").screen),
        vec!["layout-0".to_string()],
        "the first layout starts selected"
    );
    assert!(
        screen_has_diagram_rects(&screen_now(cx, &store, "snapit").screen, 2),
        "the layouts sort by name (Quad first); its diagram draws both lines: {:?}",
        screen_now(cx, &store, "snapit").screen.blocks
    );

    click_in(cx, "native-gallery-layout-1");
    wait_screen(cx, &store, "snapit", |update| {
        (common::native_gallery_selected(&update.screen) == vec!["layout-1".to_string()])
            .then_some(())
    });
    wait_screen(cx, &store, "snapit", |update| {
        screen_has_diagram_rects(&update.screen, 1).then_some(())
    });
    assert!(
        wait_native_bounds(cx, "native-diagram-2").size.height > gpui::px(60.),
        "the second layout's larger-line diagram still renders"
    );
    assert!(
        has_label(cx, "Quad") && has_label(cx, "Two columns"),
        "the gallery cards carry the layout names: {:?}",
        page_labels(cx)
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

#[cfg(windows)]
#[gpui::test]
fn keep_awake_plugin_toggles_the_awake_state(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    home.install_tool(
        "keep-awake",
        "Keep Awake",
        "Holds the system and the display awake",
    );
    let _env = EnvGuard::set("WARP_STATION_TOOLS_OPEN", "keep-awake");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, _net_rx, cx) = open_probe_window(cx, &home, r#"{"schema_version":1}"#);
    wait_native_ready(cx, &store, "keep-awake");
    wait_native_bounds(cx, "native-title-keep-awake");
    wait_native_bounds(cx, "native-action-toggle");
    assert_eq!(
        common::native_status_label(&screen_now(cx, &store, "keep-awake").screen).as_deref(),
        Some("Off")
    );
    click_in(cx, "native-action-toggle");
    wait_screen(cx, &store, "keep-awake", |update| {
        (common::native_status_label(&update.screen).as_deref() == Some("On")).then_some(())
    });
    click_in(cx, "native-action-toggle");
    wait_screen(cx, &store, "keep-awake", |update| {
        (common::native_status_label(&update.screen).as_deref() == Some("Off")).then_some(())
    });
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}
