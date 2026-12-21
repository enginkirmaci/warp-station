#![cfg(unix)]

//! App-side headless AI probes: background wand/summary/tag actions ensure the
//! fake `warp-agent-cli` companion once and never launch the fake GUI;
//! passive watcher/catalog paths never start a host; an explicit refresh may
//! ensure; missing companion errors settle once.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use warp_station::net::{NetCommand, TagMode, UiEvent, WandKind, spawn_net_thread};
use warp_station_core::tags::BatchTagRepo;
use warp_station_core::warp::ModelChoice;
use warpui_kit_platform::door;

mod common;

static HOME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static IPC_ONCE: std::sync::Once = std::sync::Once::new();

fn lock_env() -> MutexGuard<'static, ()> {
    HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn scratch_ipc_dir() {
    IPC_ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!(
            "warp-station-warp-probe-ipc-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: every probe in this binary calls this before spawning the
        // net thread; the value only redirects the single-instance endpoint.
        unsafe { std::env::set_var("WARP_STATION_IPC_DIR", &dir) };
    });
}

fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

struct ScratchHome {
    dir: tempfile::TempDir,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ScratchHome {
    fn new() -> Self {
        scratch_ipc_dir();
        let dir = tempfile::tempdir().expect("scratch home");
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".warp/agent")).expect("agent dir");
        std::fs::create_dir_all(home.join(".warp/station")).expect("station dir");
        std::fs::write(
            home.join(".warp/station/settings.json"),
            r#"{"schema_version":1,"warp_agent":{"enable_warp_agent":true}}"#,
        )
        .expect("scratch settings");
        let keys: &[&str] = &[
            "HOME",
            "USERPROFILE",
            "XDG_CONFIG_HOME",
            "WARP_STATION_IPC_DIR",
        ];
        let saved = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        // SAFETY: process-global env; serialized by HOME_ENV_LOCK in this
        // binary, with every probe holding the lock for its whole body.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            let ipc = std::env::temp_dir().join(format!(
                "warp-station-warp-probe-ipc-{}",
                std::process::id()
            ));
            let _ = std::fs::create_dir_all(&ipc);
            std::env::set_var("WARP_STATION_IPC_DIR", &ipc);
        }
        Self { dir, saved }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn agent_dir(&self) -> PathBuf {
        self.path().join(".warp/agent")
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            // SAFETY: restoring the process-global env replaced in `new`.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

fn install_fake_gui(home: &Path, gui_marker: &Path) -> PathBuf {
    let bin = home.join("bin");
    let gui = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent"));
    common::write_script(
        &gui,
        &format!(
            "#!/bin/sh\nprintf 'gui\\n' >> {}\nexit 0\n",
            sh_quote(gui_marker)
        ),
    );
    common::write_registry(home, &gui);
    gui
}

fn install_publishing_cli(
    home: &Path,
    agent_dir: &Path,
    port: u16,
    token: &str,
    cli_marker: &Path,
) -> PathBuf {
    let cli = home
        .join("bin")
        .join(warpui_kit_platform::sibling::exe_name("warp-agent-cli"));
    common::write_script(
        &cli,
        &format!(
            "#!/bin/sh\n\
             [ \"$1\" = serve ] || {{ printf 'bad-args:%s\\n' \"$*\" >> {marker}; exit 9; }}\n\
             printf 'spawned\\n' >> {marker}\n\
             printf '%s\\n' '{token}' > {token_file}\n\
             printf '%s\\n' '{port}' > {port_file}\n",
            marker = sh_quote(cli_marker),
            token_file = sh_quote(&door::token_file_in(agent_dir)),
            port_file = sh_quote(&door::port_file_in(agent_dir)),
        ),
    );
    cli
}

/// Install a fake `warp-agent` GUI that records its argv, optionally marks
/// itself attached and optionally publishes the door endpoint.
fn install_window_gui(
    home: &Path,
    log: &Path,
    attach_marker: Option<&Path>,
    publish: Option<(u16, &str, &Path)>,
) -> PathBuf {
    let gui = home
        .join("bin")
        .join(warpui_kit_platform::sibling::exe_name("warp-agent"));
    let mut body = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\n", sh_quote(log));
    if let Some(marker) = attach_marker {
        body.push_str(&format!(": > {}\n", sh_quote(marker)));
    }
    if let Some((port, token, agent_dir)) = publish {
        body.push_str(&format!(
            "printf '%s\\n' '{token}' > {token_file}\n\
             printf '%s\\n' '{port}' > {port_file}\n",
            token_file = sh_quote(&door::token_file_in(agent_dir)),
            port_file = sh_quote(&door::port_file_in(agent_dir)),
        ));
    }
    body.push_str("exit 0\n");
    common::write_script(&gui, &body);
    common::write_registry(home, &gui);
    gui
}

fn launch_count(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn spawn_count(marker: &Path) -> usize {
    std::fs::read_to_string(marker)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

#[derive(Clone, Debug)]
struct RunRecord {
    run: String,
    state: String,
    result: Option<String>,
}

struct DoorState {
    responses: VecDeque<String>,
    submissions: Vec<Value>,
    requests: Vec<Value>,
    harness_calls: Vec<Value>,
    runs: HashMap<String, RunRecord>,
    idempotency: HashMap<String, String>,
    next_run: u64,
    ask_flow: bool,
    phase: u8,
    gui_attach_marker: Option<PathBuf>,
    ui_requests: Vec<Value>,
    ui_error: Option<String>,
}

struct AppDoor {
    port: u16,
    token: String,
    state: Arc<Mutex<DoorState>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl AppDoor {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake door");
        let port = listener.local_addr().expect("addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let token = door::random_token();
        let state = Arc::new(Mutex::new(DoorState {
            responses: VecDeque::new(),
            submissions: Vec::new(),
            requests: Vec::new(),
            harness_calls: Vec::new(),
            runs: HashMap::new(),
            idempotency: HashMap::new(),
            next_run: 0,
            ask_flow: false,
            phase: 0,
            gui_attach_marker: None,
            ui_requests: Vec::new(),
            ui_error: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            let token = token.clone();
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let state = Arc::clone(&state);
                            let token = token.clone();
                            thread::spawn(move || serve_app_door(stream, &token, &state));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            port,
            token,
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn queue_result(&self, result: &str) {
        self.state
            .lock()
            .expect("state")
            .responses
            .push_back(result.to_string());
    }

    fn submissions(&self) -> Vec<Value> {
        self.state.lock().expect("state").submissions.clone()
    }

    fn harness_calls(&self) -> Vec<Value> {
        self.state.lock().expect("state").harness_calls.clone()
    }

    fn ui_requests(&self) -> Vec<Value> {
        self.state.lock().expect("state").ui_requests.clone()
    }

    fn set_gui_attach_marker(&self, path: PathBuf) {
        self.state.lock().expect("state").gui_attach_marker = Some(path);
    }

    fn set_ui_error(&self, error: &str) {
        self.state.lock().expect("state").ui_error = Some(error.to_string());
    }

    fn enable_ask_flow(&self) {
        self.state.lock().expect("state").ask_flow = true;
    }

    fn model_requests(&self) -> usize {
        self.state
            .lock()
            .expect("state")
            .requests
            .iter()
            .filter(|frame| frame.get("cmd").and_then(Value::as_str) == Some("models"))
            .count()
    }
}

impl Drop for AppDoor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn write_json(writer: &mut TcpStream, frame: &Value) -> std::io::Result<()> {
    writer.write_all(format!("{frame}\n").as_bytes())?;
    writer.flush()
}

fn read_json(reader: &mut BufReader<TcpStream>) -> Option<Value> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    serde_json::from_str(line.trim()).ok()
}

fn serve_app_door(stream: TcpStream, token: &str, state: &Arc<Mutex<DoorState>>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let Some(auth) = read_json(&mut reader) else {
        return;
    };
    let provided = auth.get("auth").and_then(Value::as_str).unwrap_or("");
    if !door::token_matches(provided, token) {
        let _ = write_json(&mut writer, &json!({"ok": false, "error": "auth"}));
        return;
    }
    if write_json(&mut writer, &json!({"ok": true})).is_err() {
        return;
    }
    loop {
        let Some(frame) = read_json(&mut reader) else {
            return;
        };
        let cmd = frame
            .get("cmd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        state.lock().expect("state").requests.push(frame.clone());
        match cmd.as_str() {
            "ping" => {
                if write_json(
                    &mut writer,
                    &json!({
                        "id": id,
                        "ok": true,
                        "version": door::PROTOCOL,
                        "app": "warp-agent",
                    }),
                )
                .is_err()
                {
                    return;
                }
            }
            "subscribe" => {
                let subscription = frame
                    .get("subscription")
                    .cloned()
                    .unwrap_or_else(|| json!("sub"));
                if write_json(
                    &mut writer,
                    &json!({"id": id, "ok": true, "subscription": subscription}),
                )
                .is_err()
                {
                    return;
                }
            }
            "run-prompt" => {
                let idempotency = frame
                    .get("idempotency")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let (run, result, created) = {
                    let mut state = state.lock().expect("state");
                    state.submissions.push(frame.clone());
                    let existing = idempotency
                        .as_ref()
                        .and_then(|key| state.idempotency.get(key).cloned());
                    match existing {
                        Some(run) => {
                            let result = state
                                .runs
                                .get(&run)
                                .and_then(|record| record.result.clone())
                                .unwrap_or_else(|| "done".to_string());
                            (run, result, false)
                        }
                        None => {
                            state.next_run += 1;
                            let run = format!("run-{}", state.next_run);
                            if let Some(key) = &idempotency {
                                state.idempotency.insert(key.clone(), run.clone());
                            }
                            let result = state
                                .responses
                                .pop_front()
                                .unwrap_or_else(|| "done".to_string());
                            state.runs.insert(
                                run.clone(),
                                RunRecord {
                                    run: run.clone(),
                                    state: "completed".into(),
                                    result: Some(result.clone()),
                                },
                            );
                            (run, result, true)
                        }
                    }
                };
                if !created {
                    let answer = json!({"id": id, "ok": true, "run": run, "state": "completed"});
                    if write_json(&mut writer, &answer).is_err() {
                        return;
                    }
                    continue;
                }
                if write_json(
                    &mut writer,
                    &json!({"id": id, "ok": true, "run": run, "state": "queued"}),
                )
                .is_err()
                {
                    return;
                }
                let ask_flow = state.lock().expect("state").ask_flow;
                if ask_flow {
                    let permission = json!({
                        "event": "harness-event",
                        "harness": "opencode",
                        "session": "ses-hidden",
                        "type": "permission-asked",
                        "data": {
                            "id": "p1",
                            "action": "edit",
                            "resources": ["a.rs"],
                            "message": "allow the edit?",
                        },
                    });
                    if write_json(&mut writer, &permission).is_err() {
                        return;
                    }
                    wait_for_phase(state, 1);
                    let question = json!({
                        "event": "harness-event",
                        "harness": "opencode",
                        "session": "ses-hidden",
                        "type": "question-asked",
                        "data": {
                            "id": "q1",
                            "title": "Proceed?",
                            "fields": [{
                                "id": "answer",
                                "title": "Answer",
                                "kind": "text",
                                "required": true,
                            }],
                        },
                    });
                    if write_json(&mut writer, &question).is_err() {
                        return;
                    }
                    wait_for_phase(state, 2);
                }
                let push = json!({
                    "event": "run-progress",
                    "run": run,
                    "state": "running",
                    "progress": "working",
                });
                let _ = write_json(&mut writer, &push);
                let completed = json!({
                    "event": "run-state",
                    "run": run,
                    "state": "completed",
                    "result": result,
                });
                if write_json(&mut writer, &completed).is_err() {
                    return;
                }
            }
            "run" => {
                let run_id = frame.get("run").and_then(Value::as_str).unwrap_or("");
                let answer = {
                    let state = state.lock().expect("state");
                    match state.runs.get(run_id) {
                        Some(record) => json!({
                            "id": id,
                            "ok": true,
                            "run": record.run,
                            "state": record.state,
                            "result": record.result,
                        }),
                        None => json!({
                            "id": id,
                            "ok": false,
                            "error": format!("not-found: run {run_id}"),
                        }),
                    }
                };
                if write_json(&mut writer, &answer).is_err() {
                    return;
                }
            }
            "models" => {
                let answer = json!({
                    "id": id,
                    "ok": true,
                    "harnesses": [{"id": "opencode", "label": "opencode"}],
                    "catalog": [{
                        "key": "probe/model",
                        "harness": "opencode",
                        "variants": ["low"]
                    }],
                    "models": ["probe/model"],
                });
                if write_json(&mut writer, &answer).is_err() {
                    return;
                }
            }
            "status" => {
                let gui_attached = state
                    .lock()
                    .expect("state")
                    .gui_attach_marker
                    .as_ref()
                    .is_some_and(|path| path.exists());
                if write_json(
                    &mut writer,
                    &json!({
                        "id": id,
                        "ok": true,
                        "workspaces": [],
                        "gui_attached": gui_attached,
                    }),
                )
                .is_err()
                {
                    return;
                }
            }
            "open-workspace" | "new-chat" => {
                let (attached, error) = {
                    let mut state = state.lock().expect("state");
                    state.ui_requests.push(frame.clone());
                    (
                        state
                            .gui_attach_marker
                            .as_ref()
                            .is_some_and(|path| path.exists()),
                        state.ui_error.clone(),
                    )
                };
                let answer = if let Some(error) = error {
                    json!({"id": id, "ok": false, "error": error})
                } else if attached {
                    json!({"id": id, "ok": true})
                } else {
                    json!({
                        "id": id,
                        "ok": false,
                        "error": "gui-required: no Warp Agent window is attached",
                    })
                };
                if write_json(&mut writer, &answer).is_err() {
                    return;
                }
            }
            "harness" => {
                let method = frame
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                {
                    let mut state = state.lock().expect("state");
                    state.harness_calls.push(frame.clone());
                    match method.as_str() {
                        "reply_permission" => {
                            state.phase = state.phase.max(1);
                        }
                        "reply_form" => {
                            state.phase = state.phase.max(2);
                        }
                        _ => {}
                    }
                }
                if write_json(&mut writer, &json!({"id": id, "ok": true, "harnesses": []})).is_err()
                {
                    return;
                }
            }
            _ => {
                if write_json(&mut writer, &json!({"id": id, "ok": true})).is_err() {
                    return;
                }
            }
        }
    }
}

fn wait_for_phase(state: &Arc<Mutex<DoorState>>, target: u8) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while state.lock().expect("state").phase < target {
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for<T>(
    evt_rx: &async_channel::Receiver<UiEvent>,
    what: &str,
    mut take: impl FnMut(UiEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        match evt_rx.recv_blocking() {
            Ok(event) => {
                if let Some(value) = take(event) {
                    return value;
                }
            }
            Err(_) => panic!("the net thread stopped while waiting for {what}"),
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn scratch_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo");
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("repo folder");
    std::fs::write(repo.join("README.md"), "# Probe\n\nA probe repository.\n").expect("README");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "Probe"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "initial probe"]);
    repo
}

#[test]
fn background_actions_spawn_the_cli_once_and_never_the_gui() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let gui_marker = home.join("gui-launched");
    let cli_marker = home.join("cli-spawned");
    let door = AppDoor::start();
    install_fake_gui(home, &gui_marker);
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );
    door.queue_result("# Daily summary\n\nProbe work done.");
    door.queue_result("feat: add probe");
    door.queue_result("[\"notes\",\"rust\"]");
    door.queue_result(r#"{"vocabulary":["shared"],"repos":{"r01":["notes","shared"]}}"#);

    let repo = scratch_repo(home);
    let repo_text = repo.to_string_lossy().to_string();
    let summaries_dir = home.join("notes").join("Summaries");
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::WandSummary {
            id: "summary-1".into(),
            folders: vec![("repo".into(), repo.clone())],
            day: chrono::Local::now().date_naive(),
            choice: ModelChoice::default(),
            summaries_dir: summaries_dir.clone(),
        })
        .expect("send summary");
    let path = wait_for(&evt_rx, "the summary", |event| match event {
        UiEvent::SummaryDone { result, .. } => Some(result),
        _ => None,
    })
    .expect("the summary completes");
    let written = std::fs::read_to_string(&path).expect("summary file");
    assert!(written.contains("Probe work done"), "{written}");

    cmd_tx
        .send_blocking(NetCommand::Wand {
            id: "wand-1".into(),
            kind: WandKind::Commit,
            folder: repo.clone(),
            pull_range: None,
            choice: ModelChoice::default(),
        })
        .expect("send wand");
    let draft = wait_for(&evt_rx, "the wand", |event| match event {
        UiEvent::WandDone { result, .. } => Some(result),
        _ => None,
    })
    .expect("the wand completes");
    assert_eq!(draft, "feat: add probe");

    cmd_tx
        .send_blocking(NetCommand::TagRepos {
            folders: vec![repo.clone()],
            mode: TagMode::Manual,
            existing_tags: Vec::new(),
            choice: ModelChoice::default(),
        })
        .expect("send tags");
    let tags = wait_for(&evt_rx, "the tags", |event| match event {
        UiEvent::RepoTagsDone { tags, error, .. } => Some((tags, error)),
        _ => None,
    });
    assert_eq!(tags.1, None, "the tag run succeeds: {:?}", tags.1);
    assert_eq!(tags.0, vec!["notes".to_string(), "rust".to_string()]);

    cmd_tx
        .send_blocking(NetCommand::TagReposBatch {
            run: 1,
            repos: vec![BatchTagRepo {
                id: "r01".into(),
                name: "repo".into(),
                folder: repo_text.clone(),
                readme_path: None,
                derived_tags: vec!["rust".into()],
                current_tags: Vec::new(),
            }],
            existing_tags: Vec::new(),
            choice: ModelChoice::default(),
        })
        .expect("send bulk tags");
    let answer = wait_for(&evt_rx, "the bulk tags", |event| match event {
        UiEvent::TagBatchDone { result, .. } => Some(result),
        _ => None,
    })
    .expect("the bulk tags complete");
    assert_eq!(answer.vocabulary, vec!["shared".to_string()]);
    assert_eq!(answer.repos.len(), 1);
    assert_eq!(answer.repos[0].id, "r01");
    assert_eq!(
        answer.repos[0].tags,
        vec!["notes".to_string(), "shared".to_string()]
    );

    assert_eq!(
        spawn_count(&cli_marker),
        1,
        "the four actions reuse one headless companion"
    );
    assert!(
        !gui_marker.exists(),
        "no background action may launch the Warp Agent GUI"
    );
    let submissions = door.submissions();
    assert_eq!(submissions.len(), 4);
    let mut keys = std::collections::HashSet::new();
    for submission in &submissions {
        assert_eq!(submission["background"], true);
        assert_eq!(submission["workspace"], "general");
        let key = submission["idempotency"]
            .as_str()
            .expect("every action carries an idempotency key");
        assert!(!key.is_empty());
        assert!(keys.insert(key.to_string()), "keys are unique per action");
    }

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn passive_catalog_and_watcher_never_start_a_host_but_manual_refresh_may() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let gui_marker = home.join("gui-launched");
    let cli_marker = home.join("cli-spawned");
    let door = AppDoor::start();
    install_fake_gui(home, &gui_marker);
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );

    let (handle, cmd_tx, evt_rx) = spawn_net_thread();
    cmd_tx
        .send_blocking(NetCommand::LoadModels {
            harness: "opencode".into(),
            refresh: false,
        })
        .expect("send passive models");
    let fresh = wait_for(&evt_rx, "the passive catalog", |event| match event {
        UiEvent::ModelsLoaded { fresh, .. } => Some(fresh),
        _ => None,
    });
    assert!(!fresh, "a passive read serves the cache, not a fresh host");

    cmd_tx
        .send_blocking(NetCommand::LoadHarnesses)
        .expect("send passive harnesses");
    let harnesses = wait_for(&evt_rx, "the passive harnesses", |event| match event {
        UiEvent::HarnessesLoaded { harnesses } => Some(harnesses),
        _ => None,
    });
    assert!(harnesses.is_empty());

    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        spawn_count(&cli_marker),
        0,
        "the status watcher and passive catalog never start a host"
    );
    assert!(!gui_marker.exists());
    assert_eq!(door.model_requests(), 0, "no host answered a passive read");

    // An explicit refresh may ensure the headless host. The door is started
    // now, but only the spawned companion publishes its endpoint.
    door.queue_result("[]");
    cmd_tx
        .send_blocking(NetCommand::LoadModels {
            harness: "opencode".into(),
            refresh: true,
        })
        .expect("send refresh");
    let (catalog, fresh) = wait_for(&evt_rx, "the refreshed catalog", |event| match event {
        UiEvent::ModelsLoaded { catalog, fresh, .. } => Some((catalog, fresh)),
        _ => None,
    });
    assert!(fresh, "the explicit refresh started a host and read it");
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.models[0].key, "probe/model");
    assert_eq!(spawn_count(&cli_marker), 1);
    assert!(door.model_requests() >= 1);
    assert!(!gui_marker.exists());

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn missing_companion_is_named_once_without_starting_the_gui() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let gui_marker = home.join("gui-launched");
    install_fake_gui(home, &gui_marker);
    // No warp-agent-cli is installed beside the registered GUI.
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::TagReposBatch {
            run: 7,
            repos: vec![BatchTagRepo {
                id: "r01".into(),
                name: "repo".into(),
                folder: home.join("repo").to_string_lossy().to_string(),
                readme_path: None,
                derived_tags: Vec::new(),
                current_tags: Vec::new(),
            }],
            existing_tags: Vec::new(),
            choice: ModelChoice::default(),
        })
        .expect("send bulk tags");
    let error = wait_for(
        &evt_rx,
        "the missing-companion error",
        |event| match event {
            UiEvent::TagBatchDone { result, .. } => Some(result),
            _ => None,
        },
    )
    .expect_err("the action fails once with a named error");
    assert!(error.contains("warp-agent-cli"), "{error}");
    assert!(
        error.contains("update") || error.contains("reinstall"),
        "{error}"
    );

    // No busy-loop: no second settle arrives for the same action.
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        match evt_rx.try_recv() {
            Ok(UiEvent::TagBatchDone { .. }) => {
                panic!("the missing-companion error must settle once")
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(
        !gui_marker.exists(),
        "a missing companion never falls back to the GUI"
    );

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn background_asks_surface_cards_and_replies_for_the_hidden_run() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let gui_marker = home.join("gui-launched");
    let cli_marker = home.join("cli-spawned");
    let door = AppDoor::start();
    install_fake_gui(home, &gui_marker);
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );
    door.enable_ask_flow();
    door.queue_result("approved result");
    let repo = scratch_repo(home);
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::Wand {
            id: "wand-ask".into(),
            kind: WandKind::Commit,
            folder: repo,
            pull_range: None,
            choice: ModelChoice::default(),
        })
        .expect("send wand");

    let (wand_id, harness, session, request) =
        wait_for(&evt_rx, "the permission ask", |event| match event {
            UiEvent::WandApproval {
                wand_id,
                harness,
                session,
                request,
            } if request.get("type").and_then(Value::as_str) == Some("permission-asked") => {
                Some((wand_id, harness, session, request))
            }
            _ => None,
        });
    assert_eq!(wand_id, "wand-ask");
    assert_eq!(harness, "opencode");
    assert_eq!(session, "ses-hidden");
    assert_eq!(
        request.pointer("/data/id").and_then(Value::as_str),
        Some("p1")
    );
    assert_eq!(
        request.pointer("/data/action").and_then(Value::as_str),
        Some("edit")
    );
    assert!(
        door.harness_calls().is_empty(),
        "a background permission is never auto-answered"
    );

    cmd_tx
        .send_blocking(NetCommand::ReplyWandPermission {
            harness: harness.clone(),
            session: session.clone(),
            request: "p1".into(),
            decision: "once".into(),
        })
        .expect("send permission reply");

    let (wand_id, harness2, session2, question) =
        wait_for(&evt_rx, "the question ask", |event| match event {
            UiEvent::WandApproval {
                wand_id,
                harness,
                session,
                request,
            } if request.get("type").and_then(Value::as_str) == Some("question-asked") => {
                Some((wand_id, harness, session, request))
            }
            _ => None,
        });
    assert_eq!(wand_id, "wand-ask");
    assert_eq!(harness2, "opencode");
    assert_eq!(session2, "ses-hidden");
    assert_eq!(
        question.pointer("/data/id").and_then(Value::as_str),
        Some("q1")
    );
    assert!(
        door.harness_calls()
            .iter()
            .all(|frame| frame.get("method").and_then(Value::as_str) != Some("reply_form")),
        "a background question is never auto-answered"
    );

    let mut values = serde_json::Map::new();
    values.insert("answer".into(), Value::String("yes".into()));
    cmd_tx
        .send_blocking(NetCommand::ReplyWandForm {
            harness: harness2,
            session: session2,
            form: "q1".into(),
            values,
        })
        .expect("send form reply");

    let draft = wait_for(&evt_rx, "the approved wand", |event| match event {
        UiEvent::WandDone { result, .. } => Some(result),
        _ => None,
    })
    .expect("the run completes after both replies");
    assert_eq!(draft, "approved result");

    let calls = door.harness_calls();
    assert_eq!(calls.len(), 2);
    let permission = calls
        .iter()
        .find(|frame| frame.get("method").and_then(Value::as_str) == Some("reply_permission"))
        .expect("the permission reply reached the door");
    assert_eq!(
        permission
            .pointer("/params/harness")
            .and_then(Value::as_str),
        Some("opencode")
    );
    assert_eq!(
        permission
            .pointer("/params/session")
            .and_then(Value::as_str),
        Some("ses-hidden")
    );
    assert_eq!(
        permission
            .pointer("/params/request")
            .and_then(Value::as_str),
        Some("p1")
    );
    assert_eq!(
        permission
            .pointer("/params/decision")
            .and_then(Value::as_str),
        Some("once")
    );
    let form = calls
        .iter()
        .find(|frame| frame.get("method").and_then(Value::as_str) == Some("reply_form"))
        .expect("the form reply reached the door");
    assert_eq!(
        form.pointer("/params/form").and_then(Value::as_str),
        Some("q1")
    );
    assert_eq!(
        form.pointer("/params/values/answer")
            .and_then(Value::as_str),
        Some("yes")
    );
    assert_eq!(spawn_count(&cli_marker), 1);
    assert!(!gui_marker.exists());
    assert_eq!(door.harness_calls().len(), 2);

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn restarted_station_actions_get_fresh_idempotency_keys() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let gui_marker = home.join("gui-launched");
    let cli_marker = home.join("cli-spawned");
    let door = AppDoor::start();
    install_fake_gui(home, &gui_marker);
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );
    for response in [
        "old summary",
        "new summary",
        "old wand",
        "new wand",
        "[\"old_tag\"]",
        "[\"new_tag\"]",
        r#"{"vocabulary":["v"],"repos":{"r01":["old"]}}"#,
        r#"{"vocabulary":["v"],"repos":{"r01":["new"]}}"#,
    ] {
        door.queue_result(response);
    }

    let repo = scratch_repo(home);
    let repo_text = repo.to_string_lossy().to_string();
    let summaries_dir = home.join("notes").join("Summaries");
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();
    let send_summary = |id: &str| {
        cmd_tx
            .send_blocking(NetCommand::WandSummary {
                id: id.into(),
                folders: vec![("repo".into(), repo.clone())],
                day: chrono::Local::now().date_naive(),
                choice: ModelChoice::default(),
                summaries_dir: summaries_dir.clone(),
            })
            .expect("send summary");
    };

    // Simulate a Station restart: the Store's run_id sequence resets, so the
    // same event id is reused for a brand-new action.
    send_summary("summary-1");
    let path = wait_for(&evt_rx, "the first summary", |event| match event {
        UiEvent::SummaryDone { result, .. } => Some(result),
        _ => None,
    })
    .expect("first summary");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("old summary")
    );
    send_summary("summary-1");
    let path = wait_for(&evt_rx, "the second summary", |event| match event {
        UiEvent::SummaryDone { result, .. } => Some(result),
        _ => None,
    })
    .expect("second summary");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("new summary"),
        "a reused Store id must not return the old durable run"
    );

    for expected in ["old wand", "new wand"] {
        cmd_tx
            .send_blocking(NetCommand::Wand {
                id: "wand-1".into(),
                kind: WandKind::Commit,
                folder: repo.clone(),
                pull_range: None,
                choice: ModelChoice::default(),
            })
            .expect("send wand");
        let draft = wait_for(&evt_rx, "a wand", |event| match event {
            UiEvent::WandDone { result, .. } => Some(result),
            _ => None,
        })
        .expect("wand completes");
        assert_eq!(draft, expected);
    }

    for expected in [vec!["old_tag".to_string()], vec!["new_tag".to_string()]] {
        cmd_tx
            .send_blocking(NetCommand::TagRepos {
                folders: vec![repo.clone()],
                mode: TagMode::Manual,
                existing_tags: Vec::new(),
                choice: ModelChoice::default(),
            })
            .expect("send tags");
        let tags = wait_for(&evt_rx, "a tag run", |event| match event {
            UiEvent::RepoTagsDone { tags, error, .. } => Some((tags, error)),
            _ => None,
        });
        assert_eq!(tags.1, None);
        assert_eq!(tags.0, expected);
    }

    for expected in ["old", "new"] {
        cmd_tx
            .send_blocking(NetCommand::TagReposBatch {
                run: 1,
                repos: vec![BatchTagRepo {
                    id: "r01".into(),
                    name: "repo".into(),
                    folder: repo_text.clone(),
                    readme_path: None,
                    derived_tags: vec!["rust".into()],
                    current_tags: Vec::new(),
                }],
                existing_tags: Vec::new(),
                choice: ModelChoice::default(),
            })
            .expect("send bulk tags");
        let answer = wait_for(&evt_rx, "a bulk tag run", |event| match event {
            UiEvent::TagBatchDone { result, .. } => Some(result),
            _ => None,
        })
        .expect("bulk tags complete");
        assert_eq!(answer.repos.len(), 1);
        assert_eq!(answer.repos[0].tags, vec![expected.to_string()]);
    }

    let submissions = door.submissions();
    assert_eq!(submissions.len(), 8);
    let mut keys = std::collections::HashSet::new();
    for submission in &submissions {
        let key = submission["idempotency"]
            .as_str()
            .expect("every action carries an idempotency key");
        assert!(
            keys.insert(key.to_string()),
            "a fresh action must never reuse a durable idempotency key: {key}"
        );
    }
    assert_eq!(spawn_count(&cli_marker), 1);
    assert!(!gui_marker.exists());

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn open_workspace_action_ensures_cli_launches_gui_with_folder_and_skips_duplicate_open() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let cli_marker = home.join("cli-spawned");
    let gui_log = home.join("gui-log");
    let attach_marker = home.join("gui-attached");
    let door = AppDoor::start();
    door.set_gui_attach_marker(attach_marker.clone());
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );
    let gui = install_window_gui(
        home,
        &gui_log,
        Some(&attach_marker),
        Some((door.port, &door.token, &scratch.agent_dir())),
    );
    let folder = home.join("repo-one");
    std::fs::create_dir_all(&folder).expect("folder");
    let folder_text = folder.to_string_lossy().to_string();
    let second = home.join("repo-two");
    std::fs::create_dir_all(&second).expect("second folder");
    let second_text = second.to_string_lossy().to_string();
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::WarpOpen {
            folder: folder.clone(),
            warp_exe: gui.to_string_lossy().to_string(),
        })
        .expect("send open");
    let error = wait_for(&evt_rx, "the open action", |event| match event {
        UiEvent::WarpOpened { error, .. } => Some(error),
        _ => None,
    });
    assert_eq!(error, None, "launching with the folder opens the workspace");
    assert_eq!(spawn_count(&cli_marker), 1, "the headless host is ensured");
    assert_eq!(launch_count(&gui_log), 1, "the GUI is launched once");
    let logged = std::fs::read_to_string(&gui_log).expect("GUI argv log");
    assert!(
        logged.contains(&folder_text),
        "the launched GUI carries the folder argument: {logged}"
    );
    assert!(
        door.ui_requests().is_empty(),
        "a folder launch must not send a duplicate open-workspace"
    );

    // A second action finds the GUI already attached and sends the door call.
    cmd_tx
        .send_blocking(NetCommand::WarpOpen {
            folder: second.clone(),
            warp_exe: gui.to_string_lossy().to_string(),
        })
        .expect("send second open");
    let error = wait_for(&evt_rx, "the second open action", |event| match event {
        UiEvent::WarpOpened { error, .. } => Some(error),
        _ => None,
    });
    assert_eq!(error, None);
    assert_eq!(
        launch_count(&gui_log),
        1,
        "an attached GUI is not launched again"
    );
    let requests = door.ui_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["cmd"], "open-workspace");
    assert_eq!(requests[0]["path"], second_text);
    assert_eq!(spawn_count(&cli_marker), 1);

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn worktree_new_chat_ensures_cli_launches_gui_and_sends_the_checkout_workspace() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let cli_marker = home.join("cli-spawned");
    let gui_log = home.join("gui-log");
    let attach_marker = home.join("gui-attached");
    let door = AppDoor::start();
    door.set_gui_attach_marker(attach_marker.clone());
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );
    let gui = install_window_gui(
        home,
        &gui_log,
        Some(&attach_marker),
        Some((door.port, &door.token, &scratch.agent_dir())),
    );
    let checkout = home.join("repo").join(".worktrees").join("agent-one");
    std::fs::create_dir_all(&checkout).expect("checkout");
    let checkout_text = checkout.to_string_lossy().to_string();
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::WorktreeNewChat {
            folder: checkout_text.clone(),
            warp_exe: gui.to_string_lossy().to_string(),
        })
        .expect("send worktree chat");
    let error = wait_for(&evt_rx, "the worktree chat", |event| match event {
        UiEvent::WarpChatStarted { error, .. } => Some(error),
        _ => None,
    });
    assert_eq!(error, None);
    assert_eq!(spawn_count(&cli_marker), 1);
    assert_eq!(launch_count(&gui_log), 1);
    let logged = std::fs::read_to_string(&gui_log).expect("GUI argv log");
    assert!(
        logged.contains(&checkout_text),
        "the worktree chat launches the GUI with the checkout: {logged}"
    );
    let requests = door.ui_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["cmd"], "new-chat");
    assert_eq!(
        requests[0]["workspace"], checkout_text,
        "new-chat keeps the checkout folder as its single workspace argument"
    );

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn ui_action_surfaces_gui_disconnected_without_false_success() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let cli_marker = home.join("cli-spawned");
    let gui_log = home.join("gui-log");
    let attach_marker = home.join("gui-attached");
    std::fs::write(&attach_marker, "attached\n").expect("pre-attached GUI");
    let door = AppDoor::start();
    door.set_gui_attach_marker(attach_marker.clone());
    door.set_ui_error("gui-disconnected: the Warp Agent window closed before answering");
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );
    let gui = install_window_gui(
        home,
        &gui_log,
        Some(&attach_marker),
        Some((door.port, &door.token, &scratch.agent_dir())),
    );
    let folder = home.join("repo");
    std::fs::create_dir_all(&folder).expect("folder");
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::WarpOpen {
            folder,
            warp_exe: gui.to_string_lossy().to_string(),
        })
        .expect("send open");
    let error = wait_for(&evt_rx, "the disconnected open", |event| match event {
        UiEvent::WarpOpened { error, .. } => Some(error),
        _ => None,
    })
    .expect("the door's gui-disconnected error is surfaced");
    assert!(error.contains("gui-disconnected:"), "{error}");
    assert_eq!(spawn_count(&cli_marker), 1);
    assert_eq!(
        launch_count(&gui_log),
        0,
        "an attached GUI is reused, not relaunched"
    );
    assert_eq!(door.ui_requests().len(), 1);

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn ui_action_launch_failure_is_named_and_never_false_succeeds() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let cli_marker = home.join("cli-spawned");
    let attach_marker = home.join("gui-attached");
    let door = AppDoor::start();
    door.set_gui_attach_marker(attach_marker.clone());
    install_publishing_cli(
        home,
        &scratch.agent_dir(),
        door.port,
        &door.token,
        &cli_marker,
    );
    let gui = home
        .join("bin")
        .join(warpui_kit_platform::sibling::exe_name("warp-agent"));
    common::write_script(&gui, "#!/definitely/not/a/real/interpreter\n");
    common::write_registry(home, &gui);
    let checkout = home.join("checkout");
    std::fs::create_dir_all(&checkout).expect("checkout");
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::WorktreeNewChat {
            folder: checkout.to_string_lossy().to_string(),
            warp_exe: gui.to_string_lossy().to_string(),
        })
        .expect("send worktree chat");
    let error = wait_for(&evt_rx, "the launch failure", |event| match event {
        UiEvent::WarpChatStarted { error, .. } => Some(error),
        _ => None,
    })
    .expect("a GUI launch failure is a named error");
    assert!(
        error.contains("Warp Agent window could not be opened"),
        "{error}"
    );
    assert!(
        door.ui_requests().is_empty(),
        "no new-chat reaches a headless door when the window cannot open"
    );
    assert_eq!(spawn_count(&cli_marker), 1);
    assert!(!attach_marker.exists());

    drop(cmd_tx);
    let _ = handle.join();
}

#[test]
fn missing_companion_ui_action_names_repair_error_and_titlebar_launches_gui_directly() {
    let _guard = lock_env();
    let scratch = ScratchHome::new();
    let home = scratch.path();
    let gui_log = home.join("gui-log");
    let gui = install_window_gui(home, &gui_log, None, None);
    // A fake registry with the GUI but no warp-agent-cli companion.
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();
    let folder = home.join("repo");
    std::fs::create_dir_all(&folder).expect("folder");

    cmd_tx
        .send_blocking(NetCommand::WarpOpen {
            folder,
            warp_exe: gui.to_string_lossy().to_string(),
        })
        .expect("send open");
    let error = wait_for(
        &evt_rx,
        "the missing-companion UI action",
        |event| match event {
            UiEvent::WarpOpened { error, .. } => Some(error),
            _ => None,
        },
    )
    .expect("a missing companion is a named repair error");
    assert!(error.contains("warp-agent-cli"), "{error}");
    assert!(
        error.contains("reinstall") || error.contains("update"),
        "{error}"
    );
    assert_eq!(
        launch_count(&gui_log),
        0,
        "a UI action never launches the GUI when the companion is missing"
    );

    // The titlebar launch needs only the GUI, so it still opens/focuses even
    // while the headless companion is missing.
    for expected in 1..=2 {
        cmd_tx
            .send_blocking(NetCommand::WarpAgentWindow {
                warp_exe: gui.to_string_lossy().to_string(),
            })
            .expect("send titlebar launch");
        let error = wait_for(&evt_rx, "the titlebar launch", |event| match event {
            UiEvent::WarpOpened { error, .. } => Some(error),
            _ => None,
        });
        assert_eq!(error, None);
        let deadline = Instant::now() + Duration::from_secs(2);
        while launch_count(&gui_log) < expected {
            assert!(Instant::now() < deadline, "the GUI was not launched");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert_eq!(spawn_count(&home.join("cli-spawned")), 0);
    assert!(
        !home.join(".warp/agent/ipc.port").exists(),
        "the titlebar launch does not require a door endpoint"
    );
    drop(cmd_tx);
    let _ = handle.join();
}
