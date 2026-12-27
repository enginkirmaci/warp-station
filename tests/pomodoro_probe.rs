//! The Pomodoro section: its rail item sits between Summary and Tools, the
//! page renders the snapshot its door answers, Pause writes the door command,
//! and a closed app with no state file reads as "Not running" with no toast.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::fs;
use std::io::{BufRead, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use warp_station::store::Store;
use warp_station::ui::window::MainWindow;
use warp_station_core::plugin::{PackageId, PluginActivation};
use warp_station_core::settings::SettingsService;
use warpui_kit_platform::door;
use warpui_kit_platform::packages::{PackageRecord, PackageRegistry, PackageSource};

/// The env hooks this probe drives (`WARP_STATION_POMODORO_DIR`,
/// `WARP_STATION_PAGE`) are process-wide, so the tests take turns.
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

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

fn platform_name() -> &'static str {
    if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    }
}

/// Scratch HOME for one probe: a stable per-test directory under the temp dir,
/// never the developer's live `~/.warp`, holding both settings and the shared
/// package registry.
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

/// The first-party `plugin:pomodoro` install: a manifest-only app-backed package
/// requiring `app:warp-pomodoro`, the way the Installer installs it.
fn install_pomodoro_package(home: &Path) {
    let dir = home
        .join(".warp")
        .join("station")
        .join("plugins")
        .join("pomodoro");
    fs::create_dir_all(&dir).expect("create plugin package dir");
    let manifest = serde_json::json!({
        "schema_version": 1,
        "id": "pomodoro",
        "name": "Pomodoro",
        "description": "Focus timer",
        "version": "1.0.0",
        "requires": ["app:warp-pomodoro"],
        "window": true,
    });
    fs::write(
        dir.join("plugin.json"),
        serde_json::to_string_pretty(&manifest).expect("encode manifest"),
    )
    .expect("write plugin.json");
    let mut record = PackageRecord::new(
        PackageId::plugin("pomodoro").expect("plugin id"),
        "Pomodoro",
        "1.0.0",
        platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    );
    record.install_dir = Some(dir.clone());
    record.files = vec![dir.join("plugin.json")];
    record.requires = vec![PackageId::parse("app:warp-pomodoro").expect("requirement")];
    PackageRegistry::open()
        .update(|file| {
            file.insert(record)?;
            Ok(())
        })
        .expect("register plugin package");
}

fn remove_pomodoro_package(home: &Path) {
    let id = PackageId::plugin("pomodoro").expect("plugin id");
    PackageRegistry::open()
        .update(|file| {
            file.remove(&id);
            Ok(())
        })
        .expect("remove plugin package");
    let _ = fs::remove_dir_all(
        home.join(".warp")
            .join("station")
            .join("plugins")
            .join("pomodoro"),
    );
}

fn register_app_package(id: &str) {
    let record = PackageRecord::new(
        PackageId::parse(id).expect("app package id"),
        "Suite App",
        "1.0.0",
        platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    );
    PackageRegistry::open()
        .update(|file| {
            file.insert(record)?;
            Ok(())
        })
        .expect("register app package");
}

fn remove_app_package(id: &str) {
    let id = PackageId::parse(id).expect("app package id");
    PackageRegistry::open()
        .update(|file| {
            file.remove(&id);
            Ok(())
        })
        .expect("remove app package");
}

/// A fake warp-pomodoro door: the family's auth handshake, a JSON snapshot as
/// every state answer, and a log of the commands it received. The listener
/// stays up until the probe drops it, so the page's once-a-second poll can
/// make as many calls as it likes.
struct FakeDoor {
    dir: tempfile::TempDir,
    log: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl FakeDoor {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let token = door::random_token();
        door::write_private(&door::token_file_in(dir.path()), &token).expect("token");
        door::write_private(&door::port_file_in(dir.path()), &format!("{port}\n")).expect("port");

        let snapshot = Arc::new(Mutex::new(snapshot_json(true, 1443)));
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let snapshot = snapshot.clone();
            let log = log.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => serve(stream, &token, &snapshot, &log),
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            dir,
            log,
            stop,
            server: Some(server),
        }
    }

    fn commands(&self) -> Vec<String> {
        self.log.lock().expect("log").clone()
    }

    fn status_polls(&self) -> usize {
        self.commands()
            .iter()
            .filter(|cmd| *cmd == "status")
            .count()
    }
}

impl Drop for FakeDoor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn snapshot_json(running: bool, remaining: u32) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "phase": "work",
        "running": running,
        "remaining_seconds": remaining,
        "phase_seconds": 1500,
        "long_break_every": 4,
        "completed_in_cycle": 2,
        "today_work": 5,
        "week_work": 18,
        "updated_at": "2026-11-15T20:45:14+03:00",
        "version": "0.1.2"
    })
}

fn serve(
    mut stream: TcpStream,
    token: &str,
    snapshot: &Mutex<serde_json::Value>,
    log: &Mutex<Vec<String>>,
) {
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);

    let mut auth = String::new();
    if reader.read_line(&mut auth).is_err() {
        return;
    }
    let provided = serde_json::from_str::<serde_json::Value>(auth.trim())
        .ok()
        .and_then(|value| {
            value
                .get("auth")
                .and_then(|auth| auth.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    if !door::token_matches(&provided, token) {
        let _ = stream.write_all(b"{\"ok\":false,\"error\":\"auth\"}\n");
        return;
    }
    if stream.write_all(b"{\"ok\":true}\n").is_err() {
        return;
    }

    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    let Ok(request) = serde_json::from_str::<serde_json::Value>(request.trim()) else {
        return;
    };
    let cmd = request
        .get("cmd")
        .and_then(|cmd| cmd.as_str())
        .unwrap_or_default()
        .to_string();
    let id = request.get("id").and_then(|id| id.as_u64()).unwrap_or(1);
    log.lock().expect("log").push(cmd.clone());

    let answer = {
        let mut snapshot = snapshot.lock().expect("snapshot");
        match cmd.as_str() {
            "pause" => snapshot["running"] = serde_json::json!(false),
            "start" => snapshot["running"] = serde_json::json!(true),
            // a skip ends the phase and hands over the next one, still running
            "skip" => {
                snapshot["running"] = serde_json::json!(true);
                snapshot["phase"] = serde_json::json!("long_break");
            }
            "reset" => {
                snapshot["running"] = serde_json::json!(false);
                let phase_seconds = snapshot["phase_seconds"].clone();
                snapshot["remaining_seconds"] = phase_seconds;
            }
            _ => {}
        }
        snapshot.clone()
    };
    let frame = door::answer_frame(id, Ok(answer));
    let _ = stream.write_all(format!("{frame}\n").as_bytes());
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
    // a probe window opens focused like the running app; the poll follows the
    // window's activation, not the test harness's default inactive window
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (store, cx)
}

/// The standard probe setup: a scratch HOME with `plugin:pomodoro` and its
/// required `app:warp-pomodoro` installed, plus the given settings document.
fn open_window<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    settings_json: &str,
) -> (gpui::Entity<Store>, &'a mut gpui::VisualTestContext) {
    let home = scratch_home(name);
    install_pomodoro_package(&home);
    register_app_package("app:warp-pomodoro");
    open_window_in(cx, &home, settings_json)
}

/// (a) The rail reads Summary, Pomodoro, Tools, top to bottom.
#[gpui_kit::gpui::test]
fn the_rail_lists_pomodoro_between_summary_and_tools(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (_store, cx) = open_window(cx, "rail-order", r#"{"schema_version":1}"#);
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
}

/// (b) The page renders the live snapshot the door answers.
#[gpui_kit::gpui::test]
fn the_page_renders_the_live_snapshot(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let door = FakeDoor::start();
    // SAFETY: the env var is read once by the page when this window builds it;
    // ENV_LOCK keeps every other pomodoro test out of the window construction
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", door.dir.path()) };
    let (_store, cx) = open_window(cx, "live-snapshot", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);

    cx.debug_bounds("pomodoro-page").expect("the page opens");
    cx.debug_bounds("pomodoro-status-Running")
        .expect("the live door reads as Running");
    cx.debug_bounds("pomodoro-remaining-24:03")
        .expect("the countdown shows 1443 s");
    cx.debug_bounds("pomodoro-phase-Work")
        .expect("the work phase chip");
    cx.debug_bounds("pomodoro-cycle-Cycle 2 of 4")
        .expect("the cycle dots and their count");
    cx.debug_bounds("pomodoro-today-5").expect("today's count");
    cx.debug_bounds("pomodoro-week-18")
        .expect("the 7-day count");
    assert!(
        door.commands().iter().any(|cmd| cmd == "status"),
        "the page polls the door: {:?}",
        door.commands()
    );
    assert!(
        cx.debug_bounds("toast-stack").is_none(),
        "a live door raises no toast"
    );
}

/// (c) Pause writes the door command and the answer moves the page.
#[gpui_kit::gpui::test]
fn the_pause_button_writes_the_door_command(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let door = FakeDoor::start();
    // SAFETY: see the live-snapshot probe
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", door.dir.path()) };
    let (_store, cx) = open_window(cx, "pause-command", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    click(cx, "pomodoro-primary");
    draw(cx);
    draw(cx);

    assert!(
        door.commands().iter().any(|cmd| cmd == "pause"),
        "Pause reaches the door: {:?}",
        door.commands()
    );
    cx.debug_bounds("pomodoro-status-Paused")
        .expect("the answer moves the page to Paused");
}

/// (c2) Skip is a door verb the contract names, so the page must offer it:
/// a running phase can be ended early, and the answer moves the page on.
#[gpui_kit::gpui::test]
fn the_skip_button_writes_the_door_command(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let door = FakeDoor::start();
    // SAFETY: see the live-snapshot probe
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", door.dir.path()) };
    let (_store, cx) = open_window(cx, "skip-command", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    click(cx, "pomodoro-skip");
    draw(cx);
    draw(cx);

    assert!(
        door.commands().iter().any(|cmd| cmd == "skip"),
        "Skip reaches the door: {:?}",
        door.commands()
    );
    cx.debug_bounds("pomodoro-phase-Long break")
        .expect("the answer moves the page to the next phase");
}

/// (d) No door and no state file: "Not running" is the page's state, and the
/// closed app raises no error toast.
#[gpui_kit::gpui::test]
fn a_closed_app_reads_as_not_running_without_a_toast(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let empty = tempfile::tempdir().expect("temp dir");
    // SAFETY: see the live-snapshot probe
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", empty.path()) };
    let (_store, cx) = open_window(cx, "not-running", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);

    cx.debug_bounds("pomodoro-status-Not running")
        .expect("a closed app is a state, not an error");
    cx.debug_bounds("pomodoro-empty").expect("the empty card");
    assert!(
        cx.debug_bounds("toast-stack").is_none(),
        "a closed app never toasts"
    );
}

/// The poll parks while the window is unfocused and resumes when it is
/// activated again; leaving the section parks it too. The last snapshot stays
/// on screen while parked.
#[gpui_kit::gpui::test]
fn polling_parks_while_unfocused_and_resumes_on_activation(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let door = FakeDoor::start();
    // SAFETY: see the live-snapshot probe
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", door.dir.path()) };
    let (_store, cx) = open_window(cx, "unfocused", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    cx.debug_bounds("pomodoro-status-Running")
        .expect("the focused window polls the live door");
    let polls_while_focused = door.status_polls();
    assert!(polls_while_focused >= 1, "the focused page polls");

    // blur the window: the loop parks and stops opening the door
    cx.deactivate_window();
    draw(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        door.status_polls(),
        polls_while_focused,
        "an unfocused window makes no poll laps"
    );
    cx.debug_bounds("pomodoro-status-Running")
        .expect("the last known status stays on screen");
    assert!(
        cx.debug_bounds("toast-stack").is_none(),
        "parking the poll raises no toast"
    );

    // focus it again: the loop resumes at once
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    draw(cx);
    draw(cx);
    assert!(
        door.status_polls() > polls_while_focused,
        "reactivation resumes polling: {:?}",
        door.commands()
    );
    cx.debug_bounds("pomodoro-status-Running")
        .expect("the resumed poll renders the live snapshot");

    // leaving the section parks the loop even while the window is focused
    click(cx, "rail-summary");
    let polls_when_left = door.status_polls();
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        door.status_polls(),
        polls_when_left,
        "the hidden section makes no poll laps"
    );
}

/// A minimized/occluded window reports hidden visibility: the poll parks and
/// resumes when the platform shows it again.
#[gpui_kit::gpui::test]
fn polling_parks_while_the_window_is_hidden(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let door = FakeDoor::start();
    // SAFETY: see the live-snapshot probe
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", door.dir.path()) };
    let (_store, cx) = open_window(cx, "hidden", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    let visible_polls = door.status_polls();
    assert!(visible_polls >= 1, "the visible page polls");

    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    draw(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        door.status_polls(),
        visible_polls,
        "a hidden (minimized) window makes no poll laps"
    );
    cx.debug_bounds("pomodoro-status-Running")
        .expect("the last known status stays on screen");

    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    draw(cx);
    draw(cx);
    assert!(
        door.status_polls() > visible_polls,
        "becoming visible again resumes polling: {:?}",
        door.commands()
    );
}

/// A saved-off Pomodoro section hides its rail item and falls back to Repos.
#[gpui_kit::gpui::test]
fn a_disabled_pomodoro_hides_the_rail_item_and_falls_back(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    // SAFETY: the page hook is read once when the window builds
    let original = std::env::var_os("WARP_STATION_PAGE");
    unsafe { std::env::set_var("WARP_STATION_PAGE", "pomodoro") };
    let (_store, cx) = open_window(
        cx,
        "disabled",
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
        "the saved-off section has no rail item"
    );
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "the selected but disabled section falls back to Repos"
    );
}

/// With the door down, the snapshot the app left in `state.json` is shown as
/// the last state — and never as a live one.
#[gpui_kit::gpui::test]
fn a_stale_state_file_reads_as_not_running_with_its_last_seen(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let closed = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        closed.path().join("state.json"),
        serde_json::to_string(&snapshot_json(false, 301)).expect("snapshot"),
    )
    .expect("state file");
    // SAFETY: see the live-snapshot probe
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", closed.path()) };
    let (_store, cx) = open_window(cx, "stale-file", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);

    cx.debug_bounds("pomodoro-status-Not running")
        .expect("a file without a door is never live");
    cx.debug_bounds("pomodoro-remaining-5:01")
        .expect("the file's last snapshot renders");
    cx.debug_bounds("pomodoro-last-seen")
        .expect("the page says when it last saw the app");
    assert!(
        cx.debug_bounds("toast-stack").is_none(),
        "a closed app never toasts"
    );
}

/// (e) The rail entry and rich page belong to the installed `plugin:pomodoro`
/// package and its required `app:warp-pomodoro`, not to a Station built-in:
/// installing/removing either while the window is open shows and hides the
/// section without a restart, and the app-backed plugin owns no process.
#[gpui_kit::gpui::test]
fn the_pomodoro_rail_and_page_require_the_installed_packages(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("package-gate");
    register_app_package("app:warp-pomodoro");
    let (store, cx) = open_window_in(cx, &home, r#"{"schema_version":1}"#);
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_none(),
        "no Pomodoro plugin package means no rail entry, even with the app installed"
    );
    assert!(cx.update_entity(&store, |s, _| s.installed_plugin("pomodoro").is_none()));

    // The Installer installs plugin:pomodoro. With no activation choice and no
    // legacy flag the V1 default is on; the app-backed plugin never starts a
    // plugin process.
    install_pomodoro_package(&home);
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    draw(cx);
    draw(cx);
    let view = cx
        .update_entity(&store, |s, _| s.installed_plugin("pomodoro").cloned())
        .expect("the installed package is listed");
    assert!(view.enabled, "the first-party Pomodoro defaults on");
    assert!(view.is_active());
    assert!(
        view.package.app_backed,
        "the manifest carries no executable"
    );
    assert!(
        cx.update_entity(&store, |s, _| s.plugin_session("pomodoro").is_none()),
        "an app-backed plugin never owns a PluginSession"
    );
    assert!(
        !home
            .join(".warp")
            .join("station")
            .join("plugin-data")
            .join("pomodoro")
            .exists(),
        "activating Pomodoro starts no process or data folder"
    );
    assert!(cx.debug_bounds("rail-pomodoro").is_some());
    assert!(
        cx.debug_bounds("rail-plugin-pomodoro").is_none(),
        "the first-party plugin gets no duplicate generic rail entry"
    );

    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    cx.debug_bounds("pomodoro-page")
        .expect("the rich Pomodoro page opens");

    // The required app package disappears: activation is blocked with the
    // dependency named, the rail and page leave, and the window falls back.
    remove_app_package("app:warp-pomodoro");
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_none(),
        "a missing required app hides the rail entry"
    );
    assert!(
        cx.debug_bounds("pomodoro-page").is_none(),
        "the selected Pomodoro page falls back when activation closes"
    );
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "the window falls back to Repositories"
    );
    let reason = cx
        .update_entity(&store, |s, _| {
            s.installed_plugin("pomodoro")
                .and_then(|view| view.reason().map(str::to_string))
        })
        .expect("the missing app blocks activation");
    assert!(reason.contains("app:warp-pomodoro"), "{reason}");

    // Reinstalling the app restores the default-on rail without a restart.
    register_app_package("app:warp-pomodoro");
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_some(),
        "reinstalling the required app restores the rail entry"
    );
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("pomodoro")
            .is_some_and(|view| view.is_active())),
        "the default-on preference applies again"
    );

    // Removing the plugin package removes the rail and list entry.
    remove_pomodoro_package(&home);
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    draw(cx);
    assert!(cx.debug_bounds("rail-pomodoro").is_none());
    assert!(cx.update_entity(&store, |s, _| s.installed_plugin("pomodoro").is_none()));
}

/// Explicit `plugins.enabled` wins over the legacy flag in either direction.
#[gpui_kit::gpui::test]
fn explicit_plugins_enabled_overrides_the_legacy_pomodoro_preference(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("explicit-wins");
    install_pomodoro_package(&home);
    register_app_package("app:warp-pomodoro");
    let (store, cx) = open_window_in(
        cx,
        &home,
        r#"{
            "schema_version": 1,
            "pomodoro": {"enable_pomodoro": true},
            "plugins": {"enabled": {"pomodoro": false}}
        }"#,
    );
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_none(),
        "an explicit false in plugins.enabled hides Pomodoro despite the legacy true"
    );
    let view = cx
        .update_entity(&store, |s, _| s.installed_plugin("pomodoro").cloned())
        .expect("installed");
    assert!(!view.enabled);
    assert_eq!(view.activation, PluginActivation::Inactive);
    assert_eq!(
        settings_json(&home)["plugins"]["enabled"]["pomodoro"],
        false,
        "reading the settings never rewrites the explicit choice"
    );
}

/// The first-party switch in Settings writes `plugins.enabled.pomodoro`, turns
/// the rich rail/page on and off, and leaves the legacy `enable_pomodoro` and
/// unknown neighbours untouched.
#[gpui_kit::gpui::test]
fn the_pomodoro_switch_migrates_the_legacy_preference(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("legacy-migration");
    install_pomodoro_package(&home);
    register_app_package("app:warp-pomodoro");
    let (store, cx) = open_window_in(
        cx,
        &home,
        r#"{
            "schema_version": 1,
            "pomodoro": {"enable_pomodoro": false, "later_pomodoro": 7}
        }"#,
    );
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_none(),
        "the legacy off preference keeps the installed Pomodoro closed"
    );
    let view = cx
        .update_entity(&store, |s, _| s.installed_plugin("pomodoro").cloned())
        .expect("installed");
    assert!(!view.enabled);
    assert_eq!(view.activation, PluginActivation::Inactive);
    assert!(
        settings_json(&home)["plugins"]
            .get("enabled")
            .and_then(|enabled| enabled.get("pomodoro"))
            .is_none(),
        "resolving the legacy default writes no activation map entry"
    );

    click(cx, "rail-settings");
    click(cx, "settings-plugins");
    draw(cx);
    assert!(cx.debug_bounds("settings-row-plugin-pomodoro").is_some());
    click(cx, "switch-Enable Pomodoro");
    draw(cx);
    draw(cx);
    let saved = settings_json(&home);
    assert_eq!(saved["plugins"]["enabled"]["pomodoro"], true);
    assert_eq!(
        saved["pomodoro"]["enable_pomodoro"], false,
        "the legacy field is preserved, not deleted or flipped"
    );
    assert_eq!(saved["pomodoro"]["later_pomodoro"], 7);
    assert!(
        cx.update_entity(&store, |s, _| s
            .installed_plugin("pomodoro")
            .is_some_and(|view| view.is_active())),
        "the switch activates the plugin immediately"
    );
    assert!(
        cx.debug_bounds("rail-pomodoro").is_some(),
        "the rail entry appears without a restart"
    );
    assert!(cx.debug_bounds("rail-plugin-pomodoro").is_none());

    // Selecting the rich page then disabling through the Store (the same path
    // as the switch) removes the rail/page and falls back to Repositories.
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    cx.debug_bounds("pomodoro-page")
        .expect("the rich page opens");
    cx.update_entity(&store, |s, cx| {
        s.set_plugin_enabled("pomodoro", false)
            .expect("disable the first-party plugin");
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("rail-pomodoro").is_none());
    assert!(cx.debug_bounds("pomodoro-page").is_none());
    assert!(cx.debug_bounds("repos-list-pane").is_some());
    let saved = settings_json(&home);
    assert_eq!(saved["plugins"]["enabled"]["pomodoro"], false);
    assert_eq!(saved["pomodoro"]["enable_pomodoro"], false);
    assert_eq!(saved["pomodoro"]["later_pomodoro"], 7);
}

/// Installer removal and reinstall keep the activation preference: the rail and
/// page disappear while the package is missing and return with the remembered
/// choice when it is installed again.
#[gpui_kit::gpui::test]
fn installer_removal_and_reinstall_keep_the_pomodoro_preference(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = scratch_home("remove-reinstall");
    install_pomodoro_package(&home);
    register_app_package("app:warp-pomodoro");
    let (store, cx) = open_window_in(
        cx,
        &home,
        r#"{"schema_version":1,"plugins":{"enabled":{"pomodoro":true}}}"#,
    );
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("rail-pomodoro").is_some());
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    cx.debug_bounds("pomodoro-page")
        .expect("the rich page opens");

    remove_pomodoro_package(&home);
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("rail-pomodoro").is_none());
    assert!(cx.debug_bounds("pomodoro-page").is_none());
    assert!(cx.debug_bounds("repos-list-pane").is_some());
    assert_eq!(
        settings_json(&home)["plugins"]["enabled"]["pomodoro"],
        true,
        "the activation preference survives package removal"
    );

    install_pomodoro_package(&home);
    cx.update_entity(&store, |s, cx| s.check_plugins(cx));
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_some(),
        "reinstalling the package reapplies the remembered preference"
    );
    assert!(cx.update_entity(&store, |s, _| {
        s.installed_plugin("pomodoro")
            .is_some_and(|view| view.is_active())
    }));
    assert!(
        cx.debug_bounds("pomodoro-page").is_none(),
        "the reinstalled plugin waits for the rail to be selected"
    );
}

/// The Plugins switch is the activation authority for the poll too: turning
/// Pomodoro off while its page is open parks the poll, drops the page to
/// Repositories and sends no verb to the running app; turning it back on
/// restores the rail and the poll waits for the page to be selected again.
#[gpui_kit::gpui::test]
fn disabling_pomodoro_parks_its_poll_without_touching_the_app(cx: &mut TestAppContext) {
    let _guard = env_guard();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let door = FakeDoor::start();
    // SAFETY: see the live-snapshot probe
    let original = std::env::var_os("WARP_STATION_POMODORO_DIR");
    unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", door.dir.path()) };
    let (store, cx) = open_window(cx, "disable-polls", r#"{"schema_version":1}"#);
    match original {
        Some(value) => unsafe { std::env::set_var("WARP_STATION_POMODORO_DIR", value) },
        None => unsafe { std::env::remove_var("WARP_STATION_POMODORO_DIR") },
    }

    draw(cx);
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    cx.debug_bounds("pomodoro-status-Running")
        .expect("the live page polls the door");
    assert!(
        door.status_polls() >= 1,
        "the visible page polls: {:?}",
        door.commands()
    );

    cx.update_entity(&store, |store, cx| {
        store
            .set_plugin_enabled("pomodoro", false)
            .expect("disable the first-party plugin");
        cx.notify();
    });
    draw(cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_none(),
        "the disabled plugin leaves the rail"
    );
    assert!(cx.debug_bounds("pomodoro-page").is_none());
    assert!(cx.debug_bounds("repos-list-pane").is_some());
    let polls_after_disable = door.status_polls();
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        door.status_polls(),
        polls_after_disable,
        "a disabled Pomodoro makes no poll laps"
    );
    assert!(
        door.commands().iter().all(|command| command == "status"),
        "disabling sends no Start/Pause/Reset/Skip or Focus verb: {:?}",
        door.commands()
    );

    cx.update_entity(&store, |store, cx| {
        store
            .set_plugin_enabled("pomodoro", true)
            .expect("enable the first-party plugin");
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("rail-pomodoro").is_some(),
        "re-enabling restores the rail entry"
    );
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        door.status_polls(),
        polls_after_disable,
        "the restored rail does not poll until its page is selected again"
    );
    click(cx, "rail-pomodoro");
    draw(cx);
    draw(cx);
    assert!(
        door.status_polls() > polls_after_disable,
        "selecting the restored page resumes polling"
    );
}

/// A plugin package installed without its required app is blocked with the
/// missing dependency named; enabling writes nothing and no process starts.
#[test]
fn a_missing_app_package_blocks_pomodoro_activation() {
    let _guard = env_guard();
    let home = scratch_home("missing-app");
    install_pomodoro_package(&home);
    let path = settings_path(&home);
    fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    let settings = Arc::new(SettingsService::at(path.clone()));
    let (net_tx, _net_rx) = async_channel::unbounded();
    let mut store = Store::with_settings(net_tx, settings);

    let view = store.installed_plugin("pomodoro").expect("installed");
    assert!(view.enabled, "the first-party plugin defaults on");
    let PluginActivation::Blocked { reason } = &view.activation else {
        panic!(
            "a missing app package must block activation, got {:?}",
            view.activation
        );
    };
    assert!(reason.contains("app:warp-pomodoro"), "{reason}");
    let err = store
        .set_plugin_enabled("pomodoro", true)
        .expect_err("a missing app package rejects activation");
    assert!(err.contains("app:warp-pomodoro"), "{err}");
    let saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("read settings"))
            .expect("valid settings");
    assert!(
        saved["plugins"]
            .get("enabled")
            .and_then(|enabled| enabled.get("pomodoro"))
            .is_none(),
        "a rejected enable writes no activation entry"
    );
    assert!(store.plugin_session("pomodoro").is_none());
    assert!(
        !home
            .join(".warp")
            .join("station")
            .join("plugin-data")
            .join("pomodoro")
            .exists(),
        "a blocked app-backed plugin starts nothing"
    );

    register_app_package("app:warp-pomodoro");
    assert!(store.refresh_plugins());
    let view = store.installed_plugin("pomodoro").expect("still installed");
    assert_eq!(view.activation, PluginActivation::Active);
    assert!(store.plugin_session("pomodoro").is_none());
}
