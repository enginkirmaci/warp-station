//! Pomodoro as the first-party native plugin: the real `plugins/pomodoro`
//! cdylib is installed into a scratch package, loaded by the Store's native
//! session, and rendered by the generic native screen page. The probe covers
//! the rail/page, Start/Pause/Skip/Reset, fields and switches, background
//! ticking and effects, state resume/new-day reset, package hot reload/removal,
//! runtime error + Retry, and the preserved legacy activation preference.

use chrono::{Duration as ChronoDuration, Local};
use gpui::TestAppContext;
use gpui::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use warp_station::net::NetCommand;
use warp_station::store::Store;
use warp_station::store::plugins::NativePluginStatus;
use warp_station::ui::window::MainWindow;
use warp_station_core::plugin::{
    NativeActionValue, NativeEffect, NativeScreenUpdate, PluginActivation, PluginRuntimeKind,
};
use warp_station_core::settings::SettingsService;

mod common;

/// The env hooks these probes drive (`WARP_STATION_PAGE`,
/// `WARP_STATION_POMODORO_DIR`) are process-wide, so the tests take turns.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn env_guard() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// Advance the GPUI test clock enough for the native page's one-second poll
/// to run, then draw.
fn pump_native(cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(1100));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

fn wait_bounds(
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
            "timed out waiting for {selector}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_absent(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        pump_native(cx);
        if cx.debug_bounds(selector).is_none() {
            return;
        }
        assert!(Instant::now() < deadline, "{selector} never left the page");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_store<T>(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    mut check: impl FnMut(&Store) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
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

fn wait_label(cx: &mut gpui::VisualTestContext, label: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        pump_native(cx);
        if has_label(cx, label) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_label_containing(cx: &mut gpui::VisualTestContext, needle: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        pump_native(cx);
        if has_label_containing(cx, needle) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn set_field(cx: &mut gpui::VisualTestContext, selector: &'static str, text: &str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input(text);
    cx.simulate_keystrokes("enter");
    pump_native(cx);
}

/// Scratch HOME for one probe: a stable per-test directory under the temp dir,
/// never the developer's live `~/.warp`, holding settings, the shared package
/// registry and the native plugin data/cache.
fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warp-station-probe-pomodoro-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join(".warp")).expect("scratch .warp");
    // SAFETY: process-global env; every pomodoro probe holds ENV_LOCK.
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }
    home
}

fn settings_path(home: &Path) -> PathBuf {
    home.join(".warp").join("settings.json")
}

fn settings_json(home: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(settings_path(home)).expect("read saved settings"))
        .expect("valid settings json")
}

fn plugin_data_dir(home: &Path) -> PathBuf {
    home.join(".warp")
        .join("station")
        .join("plugin-data")
        .join("pomodoro")
}

fn plugin_settings_json(home: &Path) -> serde_json::Value {
    serde_json::from_str(
        &fs::read_to_string(plugin_data_dir(home).join("settings.json"))
            .expect("read plugin settings"),
    )
    .expect("valid plugin settings json")
}

fn plugin_state_json(home: &Path) -> serde_json::Value {
    serde_json::from_str(
        &fs::read_to_string(plugin_data_dir(home).join("state.json")).expect("read plugin state"),
    )
    .expect("valid plugin state json")
}

fn today_string() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

fn yesterday_string() -> String {
    (Local::now() - ChronoDuration::days(1))
        .format("%Y-%m-%d")
        .to_string()
}

/// Install the real built `plugins/pomodoro` cdylib from a scratch native
/// package. No app package or other dependency is registered.
fn install_pomodoro_package(home: &Path) -> PathBuf {
    common::install_native_plugin_package_with_manifest(
        home,
        "pomodoro",
        "Pomodoro",
        "Focus timer",
        "2.0.0",
        common::pomodoro_plugin_library(),
    )
}

fn remove_pomodoro_package(home: &Path) {
    common::remove_native_plugin_package(home, "pomodoro");
}

fn open_window_in<'a>(
    cx: &'a mut TestAppContext,
    home: &Path,
    settings_json: &str,
) -> (gpui::Entity<Store>, &'a mut gpui::VisualTestContext) {
    let path = settings_path(home);
    fs::write(&path, settings_json).expect("scratch settings");
    let settings = Arc::new(SettingsService::at(path.clone()));
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, settings));
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    // a probe window opens focused like the running app
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (store, cx)
}

fn open_headless_store(
    home: &Path,
    settings_json: &str,
) -> (Store, async_channel::Receiver<NetCommand>) {
    let path = settings_path(home);
    fs::write(&path, settings_json).expect("scratch settings");
    let settings = Arc::new(SettingsService::at(path));
    let (net_tx, net_rx) = async_channel::unbounded();
    (Store::with_settings(net_tx, settings), net_rx)
}

fn wait_ready_headless(store: &Store) -> NativeScreenUpdate {
    common::wait_until(Duration::from_secs(5), || {
        if !matches!(
            store.native_plugin_status("pomodoro"),
            Some(NativePluginStatus::Ready)
        ) {
            return None;
        }
        store.native_plugin_update("pomodoro")
    })
}

fn update(cx: &mut gpui::VisualTestContext, store: &gpui::Entity<Store>) -> NativeScreenUpdate {
    cx.update_entity(store, |s, _| s.native_plugin_update("pomodoro"))
        .expect("the Pomodoro native screen is present")
}

fn wait_screen<T>(
    cx: &mut gpui::VisualTestContext,
    store: &gpui::Entity<Store>,
    mut check: impl FnMut(&NativeScreenUpdate) -> Option<T>,
) -> T {
    wait_for_store(cx, store, |s| {
        let update = s.native_plugin_update("pomodoro")?;
        check(&update)
    })
}

fn parse_remaining(text: &str) -> Option<u32> {
    let parts = text.split(':').collect::<Vec<_>>();
    match parts.as_slice() {
        [minutes, seconds] => {
            Some(minutes.parse::<u32>().ok()? * 60 + seconds.parse::<u32>().ok()?)
        }
        [hours, minutes, seconds] => Some(
            hours.parse::<u32>().ok()? * 3600
                + minutes.parse::<u32>().ok()? * 60
                + seconds.parse::<u32>().ok()?,
        ),
        _ => None,
    }
}

fn write_history(home: &Path, days_ago: &[i64]) {
    let today = Local::now();
    let sessions = days_ago
        .iter()
        .map(|days| {
            let day = (today - ChronoDuration::days(*days))
                .format("%Y-%m-%d")
                .to_string();
            serde_json::json!({
                "kind": "work",
                "started_at": format!("{day}T09:00:00+00:00"),
                "ended_at": format!("{day}T09:25:00+00:00"),
                "seconds": 1500,
            })
        })
        .collect::<Vec<_>>();
    let document = serde_json::json!({
        "schema_version": 1,
        "sessions": sessions,
    });
    fs::create_dir_all(plugin_data_dir(home)).expect("create plugin data dir");
    fs::write(
        plugin_data_dir(home).join("history.json"),
        serde_json::to_string_pretty(&document).expect("encode history"),
    )
    .expect("write history.json");
}

fn write_state(
    home: &Path,
    phase: &str,
    running: bool,
    remaining_seconds: u32,
    completed_in_cycle: u32,
    session_date: &str,
) {
    fs::create_dir_all(plugin_data_dir(home)).expect("create plugin data dir");
    let document = serde_json::json!({
        "schema_version": 1,
        "phase": phase,
        "running": running,
        "remaining_seconds": remaining_seconds,
        "completed_in_cycle": completed_in_cycle,
        "session_date": session_date,
        "updated_at": format!("{session_date}T09:00:00+00:00"),
    });
    fs::write(
        plugin_data_dir(home).join("state.json"),
        serde_json::to_string_pretty(&document).expect("encode state"),
    )
    .expect("write state.json");
}

/// (a) The rail reads Summary, Pomodoro, Tools, top to bottom; the first-party
/// native package owns the slot and no generic duplicate.
#[gpui_kit::gpui::test]
fn the_rail_lists_pomodoro_between_summary_and_tools(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("rail-order");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    draw(cx);

    let summary = cx.debug_bounds("rail-summary").expect("the Summary item");
    let pomodoro = cx.debug_bounds("rail-pomodoro").expect("the Pomodoro item");
    let tools = cx.debug_bounds("rail-tools").expect("the Tools item");
    assert!(
        summary.origin.y < pomodoro.origin.y,
        "Pomodoro {pomodoro:?} sits below Summary {summary:?}"
    );
    assert!(
        pomodoro.origin.y < tools.origin.y,
        "Pomodoro {pomodoro:?} sits above Tools {tools:?}"
    );
    assert_eq!(
        pomodoro.origin.x, summary.origin.x,
        "the rail is one column"
    );
    assert!(
        cx.debug_bounds("rail-plugin-pomodoro").is_none(),
        "the first-party plugin has no generic duplicate rail entry"
    );

    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-page");
    wait_bounds(cx, "native-status-0-0");
    assert!(
        cx.debug_bounds("pomodoro-page").is_none(),
        "the old rich Pomodoro page is gone"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// (b) The generic native page renders the plugin's Timer and Settings
/// sections with Station's own controls and no old page or door state.
#[gpui_kit::gpui::test]
fn the_native_page_renders_the_pomodoro_screen(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("page-render");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-page");
    wait_bounds(cx, "native-status-0-0");
    wait_bounds(cx, "native-display-value-0-1");

    for selector in [
        "native-page-body",
        "native-title-pomodoro",
        "native-description-pomodoro",
        "native-section-0",
        "native-section-title-0",
        "native-status-0-0",
        "native-block-display-0-1",
        "native-display-label-0-1",
        "native-display-value-0-1",
        "native-block-metrics-0-2",
        "native-metric-0-2-0",
        "native-metric-0-2-1",
        "native-metric-0-2-2",
        "native-block-actions-0-3",
        "native-action-primary",
        "native-action-skip",
        "native-action-reset",
        "native-section-1",
        "native-section-title-1",
        "native-block-fields-1-0",
        "native-field-row-work_minutes",
        "native-field-work_minutes",
        "native-field-short_break_minutes",
        "native-field-long_break_minutes",
        "native-field-long_break_every",
        "native-field-suffix-work_minutes",
        "native-block-switches-1-1",
        "native-switch-row-auto_start_breaks",
        "native-switch-auto_start_breaks",
        "native-switch-auto_start_work",
        "native-switch-desktop_notifications",
        "native-switch-sound_enabled",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "{selector} renders on the generic native page"
        );
    }
    assert!(wait_label(cx, "Paused"));

    let screen = update(cx, &store);
    assert_eq!(
        common::native_status_label(&screen.screen).as_deref(),
        Some("Paused")
    );
    assert_eq!(
        common::native_display_label(&screen.screen).as_deref(),
        Some("Focus")
    );
    assert_eq!(
        common::native_display_value(&screen.screen, "Focus").as_deref(),
        Some("25:00")
    );
    assert_eq!(
        common::native_metric_value(&screen.screen, "Cycle").as_deref(),
        Some("0 of 4")
    );
    assert_eq!(
        common::native_field_value(&screen.screen, "work_minutes"),
        Some(25.0)
    );
    assert_eq!(
        common::native_switch_value(&screen.screen, "auto_start_breaks"),
        Some(true)
    );
    assert_eq!(
        common::native_switch_value(&screen.screen, "sound_enabled"),
        Some(true)
    );
    assert_eq!(
        common::native_action(&screen.screen, "skip").map(|action| action.disabled),
        Some(true),
        "Skip is disabled while paused"
    );

    let view = cx
        .update_entity(&store, |s, _| s.installed_plugin("pomodoro").cloned())
        .expect("the native package is installed");
    assert_eq!(view.package.runtime, PluginRuntimeKind::NativeLibrary);
    assert!(view.requires().is_empty(), "no app package is required");
    assert!(view.is_active());
    assert!(
        cx.update_entity(&store, |s, _| s.plugin_session("pomodoro").is_none()),
        "the native plugin owns no process session"
    );
    assert!(
        !home.join(".warp").join("pomodoro").exists(),
        "the retired app data folder is never created"
    );
    for old in [
        "pomodoro-page",
        "pomodoro-primary",
        "pomodoro-skip",
        "pomodoro-remaining-25:00",
        "pomodoro-status-Paused",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the retired rich-page selector {old} is gone"
        );
    }
    assert!(
        !page_labels(cx).iter().any(|label| label == "Not running"),
        "there is no closed-app state: {:?}",
        page_labels(cx)
    );
    assert!(cx.debug_bounds("toast-stack").is_none());
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// WARP_STATION_PAGE=pomodoro opens the native page directly when the plugin is
/// active.
#[gpui_kit::gpui::test]
fn warp_station_page_pomodoro_opens_the_native_page(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("page-env");
    install_pomodoro_package(&home);
    // SAFETY: process-global env; ENV_LOCK serializes every pomodoro probe.
    let original = std::env::var_os("WARP_STATION_PAGE");
    unsafe { std::env::set_var("WARP_STATION_PAGE", "pomodoro") };
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_PAGE", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_PAGE") },
    }

    wait_bounds(cx, "native-page");
    wait_bounds(cx, "native-status-0-0");
    assert!(wait_label(cx, "Paused"));
    wait_screen(cx, &store, |screen| {
        (common::native_display_value(&screen.screen, "Focus").as_deref() == Some("25:00"))
            .then_some(())
    });
    assert!(cx.debug_bounds("repos-list-pane").is_none());
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// (c) Start/Pause/Skip/Reset drive the real plugin's timer through the
/// generic actions and write the plugin's own state file at each edge.
#[gpui_kit::gpui::test]
fn the_timer_actions_drive_start_pause_skip_reset(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("actions");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-status-0-0");
    assert!(wait_label(cx, "Paused"));

    // Start: Running, the primary action becomes Pause, Skip enables.
    click(cx, "native-action-primary");
    wait_screen(cx, &store, |screen| {
        (common::native_status_label(&screen.screen).as_deref() == Some("Running")
            && common::native_action(&screen.screen, "primary")
                .is_some_and(|action| action.label == "Pause")
            && common::native_action(&screen.screen, "skip").is_some_and(|action| !action.disabled))
        .then_some(())
    });
    assert!(wait_label(cx, "Running"));
    let state = plugin_state_json(&home);
    assert_eq!(state["phase"], "work");
    assert_eq!(state["running"], true);

    // Pause: back to Paused/Start, state saved as not running.
    click(cx, "native-action-primary");
    wait_screen(cx, &store, |screen| {
        (common::native_status_label(&screen.screen).as_deref() == Some("Paused")
            && common::native_action(&screen.screen, "primary")
                .is_some_and(|action| action.label == "Start"))
        .then_some(())
    });
    assert!(wait_label(cx, "Paused"));
    assert_eq!(plugin_state_json(&home)["running"], false);

    // Start again then Skip: the work session is not recorded, the next phase
    // keeps the running state and the cycle stays at zero.
    click(cx, "native-action-primary");
    wait_screen(cx, &store, |screen| {
        (common::native_status_label(&screen.screen).as_deref() == Some("Running")).then_some(())
    });
    click(cx, "native-action-skip");
    wait_screen(cx, &store, |screen| {
        (common::native_status_label(&screen.screen).as_deref() == Some("Running")
            && common::native_display_label(&screen.screen).as_deref() == Some("Short break")
            && common::native_metric_value(&screen.screen, "Cycle").as_deref() == Some("0 of 4"))
        .then_some(())
    });
    let state = plugin_state_json(&home);
    assert_eq!(state["phase"], "short_break");
    assert_eq!(state["running"], true);
    assert_eq!(state["completed_in_cycle"], 0);
    assert!(
        !plugin_data_dir(&home).join("history.json").exists(),
        "a skipped work session is not written to history"
    );

    // Reset: full phase length, paused, cycle unchanged.
    click(cx, "native-action-reset");
    wait_screen(cx, &store, |screen| {
        (common::native_status_label(&screen.screen).as_deref() == Some("Paused")
            && common::native_display_label(&screen.screen).as_deref() == Some("Short break")
            && common::native_display_value(&screen.screen, "Short break").as_deref()
                == Some("5:00"))
        .then_some(())
    });
    assert!(wait_label(cx, "Paused"));
    let state = plugin_state_json(&home);
    assert_eq!(state["phase"], "short_break");
    assert_eq!(state["running"], false);
    assert_eq!(state["remaining_seconds"], 300);
    assert_eq!(state["completed_in_cycle"], 0);
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// (c2) Fields and switches invoke the plugin and persist its own settings;
/// Station's `settings.json` never receives them.
#[gpui_kit::gpui::test]
fn the_fields_and_switches_change_the_plugin_settings(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("settings-invoke");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-status-0-0");
    wait_bounds(cx, "native-field-work_minutes");

    set_field(cx, "native-field-work_minutes", "30");
    wait_screen(cx, &store, |screen| {
        (common::native_field_value(&screen.screen, "work_minutes") == Some(30.0)
            && common::native_display_value(&screen.screen, "Focus").as_deref() == Some("30:00"))
        .then_some(())
    });
    assert_eq!(plugin_settings_json(&home)["work_minutes"], 30);

    set_field(cx, "native-field-long_break_every", "3");
    wait_screen(cx, &store, |screen| {
        (common::native_field_value(&screen.screen, "long_break_every") == Some(3.0)
            && common::native_metric_value(&screen.screen, "Cycle").as_deref() == Some("0 of 3"))
        .then_some(())
    });
    assert_eq!(plugin_settings_json(&home)["long_break_every"], 3);

    // Out-of-range input is clamped to the field's maximum.
    set_field(cx, "native-field-work_minutes", "9999");
    wait_screen(cx, &store, |screen| {
        (common::native_field_value(&screen.screen, "work_minutes") == Some(1440.0)
            && common::native_display_value(&screen.screen, "Focus").as_deref() == Some("24:00:00"))
        .then_some(())
    });
    assert_eq!(plugin_settings_json(&home)["work_minutes"], 1440);

    click(cx, "native-switch-sound_enabled");
    wait_screen(cx, &store, |screen| {
        (common::native_switch_value(&screen.screen, "sound_enabled") == Some(false)).then_some(())
    });
    assert_eq!(plugin_settings_json(&home)["sound_enabled"], false);

    click(cx, "native-switch-auto_start_work");
    wait_screen(cx, &store, |screen| {
        (common::native_switch_value(&screen.screen, "auto_start_work") == Some(true)).then_some(())
    });
    assert_eq!(plugin_settings_json(&home)["auto_start_work"], true);

    let station = settings_json(&home);
    assert!(
        station.get("work_minutes").is_none(),
        "plugin settings are not mirrored into Station's AppSettings"
    );
    assert!(
        station
            .get("pomodoro")
            .and_then(|pomodoro| pomodoro.get("work_minutes"))
            .is_none(),
        "the retired app settings namespace stays empty"
    );
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// (d) A running timer keeps ticking in the background while the page is
/// hidden; the Store's native actor owns the tick, not the visible page.
#[gpui_kit::gpui::test]
fn background_tick_advances_the_timer_while_the_page_is_hidden(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("hidden-tick");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-status-0-0");
    click(cx, "native-action-primary");
    let running = wait_screen(cx, &store, |screen| {
        (common::native_status_label(&screen.screen).as_deref() == Some("Running"))
            .then_some(screen.clone())
    });
    let before = common::native_display_value(&running.screen, "Focus")
        .as_deref()
        .and_then(parse_remaining)
        .expect("the running countdown is readable");
    assert!(
        before <= 1500 && before > 1490,
        "starts near 25:00: {before}"
    );

    // Leave the Pomodoro section: the page is gone from the screen.
    click(cx, "rail-summary");
    pump_native(cx);
    assert!(
        cx.debug_bounds("native-page").is_none(),
        "the Pomodoro page is hidden"
    );

    // The Store's actor keeps ticking on its own wall clock while the page is
    // not on screen.
    let after = common::wait_until(Duration::from_secs(8), || {
        let update = cx.update_entity(&store, |s, _| s.native_plugin_update("pomodoro"))?;
        let value = common::native_display_value(&update.screen, "Focus")?;
        let remaining = parse_remaining(&value)?;
        (remaining < before).then_some(remaining)
    });
    assert!(
        after < before,
        "a hidden page still receives background ticks: {before} -> {after}"
    );
    assert!(
        cx.debug_bounds("native-page").is_none(),
        "the page stayed hidden while the timer advanced"
    );

    // Reopening shows the advanced countdown from the same session.
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-display-value-0-1");
    let shown = update(cx, &store);
    let shown_remaining = common::native_display_value(&shown.screen, "Focus")
        .as_deref()
        .and_then(parse_remaining)
        .expect("the countdown renders");
    assert!(shown_remaining < before, "{before} -> {shown_remaining}");
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// A same-day state file resumes the phase, remaining time, cycle and running
/// state; a previous-day state resets the timer while history survives.
#[test]
fn same_day_state_resumes_and_a_previous_day_resets_with_history_kept() {
    let _guard = env_guard();
    let home = scratch_home("resume-reset");
    install_pomodoro_package(&home);
    let today = today_string();
    let yesterday = yesterday_string();
    write_history(&home, &[0, 1, 3, 10]);
    write_state(&home, "short_break", true, 120, 2, &today);

    let (mut store, _net_rx) = open_headless_store(&home, r#"{"schema_version":1}"#);
    let update = wait_ready_headless(&store);
    assert_eq!(
        common::native_status_label(&update.screen).as_deref(),
        Some("Running"),
        "a same-day running state resumes running"
    );
    assert_eq!(
        common::native_display_label(&update.screen).as_deref(),
        Some("Short break")
    );
    let remaining = common::native_display_value(&update.screen, "Short break")
        .as_deref()
        .and_then(parse_remaining)
        .expect("the restored countdown is readable");
    assert!(remaining <= 120 && remaining > 110, "{remaining}");
    assert_eq!(
        common::native_metric_value(&update.screen, "Cycle").as_deref(),
        Some("2 of 4")
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Today").as_deref(),
        Some("1"),
        "today's history row survives"
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Last 7 days").as_deref(),
        Some("3"),
        "today, yesterday and three days ago are in the seven-day window"
    );
    store.shutdown_plugins();

    // The previous day's saved state resets the timer; history still counts.
    write_state(&home, "long_break", true, 600, 4, &yesterday);
    let (mut store, _net_rx) = open_headless_store(&home, r#"{"schema_version":1}"#);
    let update = wait_ready_headless(&store);
    assert_eq!(
        common::native_status_label(&update.screen).as_deref(),
        Some("Paused"),
        "a previous-day state starts paused"
    );
    assert_eq!(
        common::native_display_label(&update.screen).as_deref(),
        Some("Focus")
    );
    assert_eq!(
        common::native_display_value(&update.screen, "Focus").as_deref(),
        Some("25:00")
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Cycle").as_deref(),
        Some("0 of 4")
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Today").as_deref(),
        Some("1"),
        "the new day keeps the history-derived Today count"
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Last 7 days").as_deref(),
        Some("3")
    );
    let history: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(plugin_data_dir(&home).join("history.json")).expect("read history"),
    )
    .expect("valid history");
    assert_eq!(
        history["sessions"].as_array().map(Vec::len),
        Some(4),
        "the new-day reset never truncates history"
    );
    store.shutdown_plugins();

    let state = plugin_state_json(&home);
    assert_eq!(state["session_date"], today);
    assert_eq!(state["phase"], "work");
    assert_eq!(state["running"], false);
    assert_eq!(state["completed_in_cycle"], 0);
    assert_eq!(state["remaining_seconds"], 1500);
}

/// A clean data folder starts a paused full Focus phase with zero counts and
/// ignores lookalike files under the retired `~/.warp/pomodoro` folder.
#[test]
fn a_clean_start_is_paused_focus_and_leaves_legacy_files_untouched() {
    let _guard = env_guard();
    let home = scratch_home("clean-start");
    install_pomodoro_package(&home);
    let legacy = home.join(".warp").join("pomodoro");
    fs::create_dir_all(&legacy).expect("create legacy pomodoro dir");
    let legacy_state = r#"{"schema_version":1,"phase":"long_break","running":true,"remaining_seconds":60,"completed_in_cycle":4,"session_date":"2026-01-01"}"#;
    let legacy_settings = r#"{"schema_version":1,"work_minutes":5}"#;
    fs::write(legacy.join("state.json"), legacy_state).expect("write legacy state");
    fs::write(legacy.join("settings.json"), legacy_settings).expect("write legacy settings");

    let (mut store, _net_rx) = open_headless_store(&home, r#"{"schema_version":1}"#);
    let update = wait_ready_headless(&store);
    assert_eq!(
        common::native_status_label(&update.screen).as_deref(),
        Some("Paused")
    );
    assert_eq!(
        common::native_display_label(&update.screen).as_deref(),
        Some("Focus")
    );
    assert_eq!(
        common::native_display_value(&update.screen, "Focus").as_deref(),
        Some("25:00")
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Cycle").as_deref(),
        Some("0 of 4")
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Today").as_deref(),
        Some("0")
    );
    assert_eq!(
        common::native_metric_value(&update.screen, "Last 7 days").as_deref(),
        Some("0")
    );
    assert_eq!(
        common::native_field_value(&update.screen, "work_minutes"),
        Some(25.0),
        "the retired app's settings are not read"
    );
    assert!(
        !plugin_data_dir(&home).join("state.json").exists(),
        "a clean start writes no state before an edge"
    );
    assert!(
        !plugin_data_dir(&home).join("settings.json").exists(),
        "a clean start writes no settings before a change"
    );
    assert_eq!(
        fs::read_to_string(legacy.join("state.json")).expect("legacy state"),
        legacy_state,
        "legacy state is never read, rewritten or removed"
    );
    assert_eq!(
        fs::read_to_string(legacy.join("settings.json")).expect("legacy settings"),
        legacy_settings
    );
    let view = store.installed_plugin("pomodoro").expect("installed");
    assert_eq!(view.package.runtime, PluginRuntimeKind::NativeLibrary);
    assert!(view.requires().is_empty());
    assert!(view.is_active());
    store.shutdown_plugins();
}

/// A natural Focus completion records history and emits the notify + alert
/// effects; the default auto-start moves to a running Short break.
#[test]
fn a_phase_completion_emits_notify_and_alert_effects_and_records_history() {
    let _guard = env_guard();
    let home = scratch_home("effects");
    install_pomodoro_package(&home);
    let today = today_string();
    write_state(&home, "work", true, 1, 0, &today);

    let (mut store, _net_rx) = open_headless_store(&home, r#"{"schema_version":1}"#);
    let initial = wait_ready_headless(&store);
    assert_eq!(
        common::native_status_label(&initial.screen).as_deref(),
        Some("Running")
    );
    assert_eq!(
        common::native_display_value(&initial.screen, "Focus").as_deref(),
        Some("0:01")
    );

    let completed = common::wait_until(Duration::from_secs(8), || {
        let update = store.native_plugin_update("pomodoro")?;
        (common::native_display_label(&update.screen).as_deref() == Some("Short break"))
            .then_some(update)
    });
    assert_eq!(
        common::native_status_label(&completed.screen).as_deref(),
        Some("Running"),
        "auto-start breaks starts the Short break by default"
    );
    assert_eq!(
        common::native_metric_value(&completed.screen, "Cycle").as_deref(),
        Some("1 of 4")
    );
    assert_eq!(
        common::native_metric_value(&completed.screen, "Today").as_deref(),
        Some("1")
    );
    assert_eq!(
        common::native_metric_value(&completed.screen, "Last 7 days").as_deref(),
        Some("1")
    );
    assert!(
        completed.effects.iter().any(|effect| matches!(
            effect,
            NativeEffect::Notify { summary, body, .. }
                if summary == "Warp Pomodoro: Work session complete"
                    && body == "A short break is next."
        )),
        "the completion carries the notify effect: {:?}",
        completed.effects
    );
    assert!(
        completed
            .effects
            .iter()
            .any(|effect| matches!(effect, NativeEffect::Alert {})),
        "the completion carries the alert effect: {:?}",
        completed.effects
    );

    let history: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(plugin_data_dir(&home).join("history.json")).expect("read history"),
    )
    .expect("valid history");
    assert_eq!(history["schema_version"], 1);
    let sessions = history["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["kind"], "work");
    assert_eq!(sessions[0]["seconds"], 1500);
    let state = plugin_state_json(&home);
    assert_eq!(state["phase"], "short_break");
    assert_eq!(state["running"], true);
    assert_eq!(state["completed_in_cycle"], 1);
    store.shutdown_plugins();
}

/// (e) An Installer upgrade, a same-version replacement and a removal hot
/// reload the native session without a restart and preserve plugin data.
#[gpui_kit::gpui::test]
fn package_upgrade_removal_and_hot_reload_keep_plugin_data(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("package-lifecycle");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-status-0-0");
    wait_bounds(cx, "native-field-work_minutes");

    set_field(cx, "native-field-work_minutes", "30");
    wait_screen(cx, &store, |screen| {
        (common::native_field_value(&screen.screen, "work_minutes") == Some(30.0)
            && common::native_display_value(&screen.screen, "Focus").as_deref() == Some("30:00"))
        .then_some(())
    });

    // Installer upgrade: a new package version stops the old session and
    // loads the new copy; the plugin's data folder keeps the setting.
    common::install_native_plugin_package_with_manifest(
        &home,
        "pomodoro",
        "Pomodoro",
        "Focus timer",
        "2.0.1",
        common::pomodoro_plugin_library(),
    );
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wait_for_store(cx, &store, |s| {
        let view = s.installed_plugin("pomodoro")?;
        (view.version() == "2.0.1"
            && matches!(
                s.native_plugin_status("pomodoro"),
                Some(NativePluginStatus::Ready)
            ))
        .then_some(())
    });
    let upgraded = update(cx, &store);
    assert_eq!(
        common::native_field_value(&upgraded.screen, "work_minutes"),
        Some(30.0),
        "the reloaded plugin resumes its own settings"
    );
    assert_eq!(
        common::native_display_value(&upgraded.screen, "Focus").as_deref(),
        Some("30:00")
    );

    // Same-version replacement: the changed library file stamp reloads the
    // session too.
    common::install_native_plugin_package_with_manifest(
        &home,
        "pomodoro",
        "Pomodoro",
        "Focus timer",
        "2.0.1",
        common::pomodoro_plugin_library(),
    );
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wait_for_store(cx, &store, |s| {
        matches!(
            s.native_plugin_status("pomodoro"),
            Some(NativePluginStatus::Ready)
        )
        .then_some(())
    });
    let reloaded = update(cx, &store);
    assert_eq!(
        common::native_field_value(&reloaded.screen, "work_minutes"),
        Some(30.0)
    );

    // Installer removal: the rail and page leave, the session stops, and the
    // plugin data and activation preference stay for a reinstall.
    remove_pomodoro_package(&home);
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wait_absent(cx, "rail-pomodoro");
    wait_absent(cx, "native-page");
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "removal falls back to Repositories"
    );
    assert!(cx.update_entity(&store, |s, _| s.installed_plugin("pomodoro").is_none()));
    assert!(cx.update_entity(&store, |s, _| s.native_plugin_status("pomodoro").is_none()));
    assert_eq!(
        plugin_settings_json(&home)["work_minutes"],
        30,
        "removing the package preserves the plugin data"
    );

    install_pomodoro_package(&home);
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wait_bounds(cx, "rail-pomodoro");
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-status-0-0");
    wait_screen(cx, &store, |screen| {
        (common::native_field_value(&screen.screen, "work_minutes") == Some(30.0)
            && common::native_display_value(&screen.screen, "Focus").as_deref() == Some("30:00"))
        .then_some(())
    });
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// A plugin runtime error (an invalid action from the host) shows the error
/// card on the Pomodoro page; Retry recreates the real plugin's session and
/// restores its screen.
#[gpui_kit::gpui::test]
fn a_runtime_error_shows_on_the_pomodoro_page_and_retry_recovers(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("error-retry");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-status-0-0");
    assert!(wait_label(cx, "Paused"));

    cx.update_entity(&store, |s, _| {
        s.invoke_native_plugin("pomodoro", "bogus", NativeActionValue::Null)
    })
    .expect("the invalid action is sent to the plugin");
    wait_bounds(cx, "native-error");
    assert!(
        cx.debug_bounds("native-retry").is_some(),
        "the error card offers Retry"
    );
    let message = cx
        .update_entity(&store, |s, _| s.native_plugin_error("pomodoro"))
        .expect("the runtime error is exposed");
    assert!(message.contains("unknown action: bogus"), "{message}");
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("pomodoro")
            .is_some_and(|view| view.is_active())),
        "a runtime error keeps the package activated"
    );
    assert!(
        wait_label_containing(cx, "unknown action: bogus"),
        "the page shows the plugin error: {:?}",
        page_labels(cx)
    );

    click(cx, "native-retry");
    wait_bounds(cx, "native-status-0-0");
    assert!(cx.debug_bounds("native-error").is_none());
    assert!(wait_label(cx, "Paused"));
    wait_screen(cx, &store, |screen| {
        (common::native_status_label(&screen.screen).as_deref() == Some("Paused")
            && common::native_display_value(&screen.screen, "Focus").as_deref() == Some("25:00"))
        .then_some(())
    });
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// (f) The legacy `pomodoro.enable_pomodoro` preference still gates the native
/// plugin and an explicit `plugins.enabled` choice wins; the legacy field is
/// preserved.
#[gpui_kit::gpui::test]
fn the_legacy_pomodoro_preference_gates_the_native_plugin(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("legacy-off");
    install_pomodoro_package(&home);
    let original = std::env::var_os("WARP_STATION_PAGE");
    unsafe { std::env::set_var("WARP_STATION_PAGE", "pomodoro") };
    let (store, cx) = open_window_in(
        cx,
        &home,
        r#"{"schema_version":1,"pomodoro":{"enable_pomodoro":false}}"#,
    );
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_PAGE", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_PAGE") },
    }
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_none(),
        "the legacy off preference hides the native rail entry"
    );
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "the selected but disabled page falls back to Repositories"
    );
    assert!(
        cx.update_entity(&store, |s, _| s.native_plugin_status("pomodoro").is_none()),
        "a disabled plugin starts no native session"
    );
    let view = cx
        .update_entity(&store, |s, _| s.installed_plugin("pomodoro").cloned())
        .expect("installed");
    assert!(!view.enabled);
    assert_eq!(view.activation, PluginActivation::Inactive);

    // The explicit Plugins switch writes plugins.enabled and overrides the
    // legacy value, preserving the old field.
    cx.update_entity(&store, |s, cx| {
        s.set_plugin_enabled("pomodoro", true)
            .expect("explicit enable overrides the legacy off");
        cx.notify();
    });
    wait_bounds(cx, "rail-pomodoro");
    wait_for_store(cx, &store, |s| {
        matches!(
            s.native_plugin_status("pomodoro"),
            Some(NativePluginStatus::Ready)
        )
        .then_some(())
    });
    let saved = settings_json(&home);
    assert_eq!(saved["plugins"]["enabled"]["pomodoro"], true);
    assert_eq!(
        saved["pomodoro"]["enable_pomodoro"], false,
        "the legacy field is preserved, not flipped"
    );
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-status-0-0");
    assert!(wait_label(cx, "Paused"));
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// An explicit `plugins.enabled` false wins over a legacy true and reading it
/// writes nothing.
#[test]
fn explicit_plugins_enabled_wins_over_the_legacy_preference() {
    let _guard = env_guard();
    let home = scratch_home("explicit-wins");
    install_pomodoro_package(&home);
    let (mut store, _net_rx) = open_headless_store(
        &home,
        r#"{
            "schema_version": 1,
            "pomodoro": {"enable_pomodoro": true},
            "plugins": {"enabled": {"pomodoro": false}}
        }"#,
    );
    let view = store.installed_plugin("pomodoro").expect("installed");
    assert!(!view.enabled);
    assert_eq!(view.activation, PluginActivation::Inactive);
    assert!(store.native_plugin_status("pomodoro").is_none());
    assert_eq!(
        settings_json(&home)["plugins"]["enabled"]["pomodoro"],
        false,
        "reading the settings never rewrites the explicit choice"
    );
    store.shutdown_plugins();
}

/// The retired app page, door client, env hook and old state file shape are
/// not consulted: the native plugin's own screen is the only source.
#[gpui_kit::gpui::test]
fn the_old_pomodoro_page_door_and_legacy_data_are_not_used(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("no-old-door");
    install_pomodoro_package(&home);
    let fake_door = home.join("fake-door");
    fs::create_dir_all(&fake_door).expect("create fake door dir");
    fs::write(
        fake_door.join("state.json"),
        r#"{"schema_version":1,"phase":"work","running":true,"remaining_seconds":301,"phase_seconds":1500,"long_break_every":4,"completed_in_cycle":2,"today_work":5,"week_work":18}"#,
    )
    .expect("write fake door state");

    // SAFETY: process-global env; ENV_LOCK serializes every pomodoro probe.
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", &fake_door) };
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-page");
    wait_bounds(cx, "native-status-0-0");
    assert!(wait_label(cx, "Paused"));
    wait_screen(cx, &store, |screen| {
        (common::native_display_value(&screen.screen, "Focus").as_deref() == Some("25:00"))
            .then_some(())
    });
    for old in [
        "pomodoro-page",
        "pomodoro-status-Not running",
        "pomodoro-status-Running",
        "pomodoro-remaining-5:01",
        "pomodoro-last-seen",
        "pomodoro-empty",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the retired page selector {old} never renders"
        );
    }
    assert!(
        !page_labels(cx).iter().any(|label| label == "Open Pomodoro"),
        "there is no Open Pomodoro action: {:?}",
        page_labels(cx)
    );
    assert!(
        !page_labels(cx).iter().any(|label| label == "Not running"),
        "there is no closed-app state: {:?}",
        page_labels(cx)
    );
    assert!(cx.debug_bounds("toast-stack").is_none());
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}

/// The manifest's name and description title the generic page.
#[gpui_kit::gpui::test]
fn the_page_title_comes_from_the_plugin_manifest(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("manifest-title");
    install_pomodoro_package(&home);
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    click(cx, "rail-pomodoro");
    wait_bounds(cx, "native-title-pomodoro");
    wait_bounds(cx, "native-description-pomodoro");
    assert!(has_label(cx, "Pomodoro"));
    let description = cx
        .update_entity(&store, |s, _| {
            s.installed_plugin("pomodoro")
                .map(|view| view.description().to_string())
        })
        .expect("installed");
    assert_eq!(description, "Focus timer");
    cx.update_entity(&store, |s, _| s.shutdown_plugins());
}
