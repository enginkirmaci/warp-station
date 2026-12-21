#![cfg(unix)]

//! Protocol-4 client, headless companion ensure and durable-run probes.
//!
//! A fake registry names a fake `warp-agent` GUI and a fake `warp-agent-cli`
//! beside it; the companion publishes the endpoint of an in-process protocol-4
//! door. Every probe stays in a scratch directory and never touches a real
//! `~/.warp` or opens a window.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use warp_station_core::warp::{self, Client, ModelChoice, PromptRun, RunOutcome};
use warpui_kit_platform::door;
use warpui_kit_platform::registry::{self, AppsFile};

fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn executable(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, content).expect("write fake executable");
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("chmod");
}

#[derive(Clone, Debug)]
struct DoorBehavior {
    version: u32,
    app: String,
    token: String,
    terminal_state: String,
    payload: String,
    push_terminal: bool,
    query_terminal: bool,
    progress: Option<String>,
    submit_delay: Duration,
    close_mode: CloseMode,
    gui_attached: bool,
    gui_attach_marker: Option<PathBuf>,
    ui_error: Option<String>,
    silent_status: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseMode {
    Never,
    AfterSubmitAnswer,
    BeforeSubmitAnswer,
}

impl DoorBehavior {
    fn v4(token: &str) -> Self {
        Self {
            version: 4,
            app: "warp-agent".into(),
            token: token.into(),
            terminal_state: "completed".into(),
            payload: "done".into(),
            push_terminal: false,
            query_terminal: true,
            progress: None,
            submit_delay: Duration::ZERO,
            close_mode: CloseMode::Never,
            gui_attached: false,
            gui_attach_marker: None,
            ui_error: None,
            silent_status: false,
        }
    }
}

impl DoorBehavior {
    fn gui_is_attached(&self) -> bool {
        self.gui_attached
            || self
                .gui_attach_marker
                .as_ref()
                .is_some_and(|marker| marker.exists())
    }
}

#[derive(Clone, Debug)]
struct RunRecord {
    run: String,
    state: String,
    result: Option<String>,
    error: Option<String>,
    harness: String,
    workspace: String,
    background: bool,
}

#[derive(Default)]
struct Inner {
    runs: HashMap<String, RunRecord>,
    idempotency: HashMap<String, String>,
    next_run: u64,
    turns_started: usize,
    requests: Vec<Value>,
    submissions: Vec<Value>,
    cancel_targets: Vec<String>,
    ui_requests: Vec<Value>,
    pings: usize,
}

struct Shared {
    inner: Mutex<Inner>,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
        })
    }

    fn submissions(&self) -> Vec<Value> {
        self.inner.lock().unwrap().submissions.clone()
    }

    fn cancel_targets(&self) -> Vec<String> {
        self.inner.lock().unwrap().cancel_targets.clone()
    }

    fn ui_requests(&self) -> Vec<Value> {
        self.inner.lock().unwrap().ui_requests.clone()
    }

    fn turns_started(&self) -> usize {
        self.inner.lock().unwrap().turns_started
    }

    fn runs(&self) -> usize {
        self.inner.lock().unwrap().runs.len()
    }

    fn request_count(&self, cmd: &str) -> usize {
        self.inner
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|frame| frame.get("cmd").and_then(Value::as_str) == Some(cmd))
            .count()
    }

    fn wait_for_command(&self, cmd: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.request_count(cmd) > 0 {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

struct DoorControl {
    stop: AtomicBool,
    stopped: Mutex<bool>,
    cv: Condvar,
}

impl DoorControl {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stop: AtomicBool::new(false),
            stopped: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    fn stop_and_wait(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let mut stopped = self.stopped.lock().unwrap();
        while !*stopped {
            let (guard, _) = self
                .cv
                .wait_timeout(stopped, Duration::from_secs(2))
                .unwrap();
            stopped = guard;
        }
    }

    fn mark_stopped(&self) {
        *self.stopped.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

struct FakeDoor {
    port: u16,
    token: String,
    control: Arc<DoorControl>,
    handle: Option<JoinHandle<()>>,
}

impl FakeDoor {
    fn start(shared: &Arc<Shared>, behavior: DoorBehavior) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake door");
        let port = listener.local_addr().expect("fake door addr").port();
        listener.set_nonblocking(true).expect("nonblocking door");
        let token = behavior.token.clone();
        let control = DoorControl::new();
        let handle = {
            let shared = Arc::clone(shared);
            let control = Arc::clone(&control);
            thread::spawn(move || accept_loop(listener, shared, behavior, control))
        };
        Self {
            port,
            token,
            control,
            handle: Some(handle),
        }
    }

    fn publish(&self, agent_dir: &Path) {
        write_endpoint(agent_dir, self.port, &self.token);
    }
}

impl Drop for FakeDoor {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn accept_loop(
    listener: TcpListener,
    shared: Arc<Shared>,
    behavior: DoorBehavior,
    control: Arc<DoorControl>,
) {
    while !control.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let shared = Arc::clone(&shared);
                let behavior = behavior.clone();
                let control = Arc::clone(&control);
                thread::spawn(move || serve_connection(stream, &shared, &behavior, &control));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(_) => break,
        }
    }
    drop(listener);
    control.mark_stopped();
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

fn terminal_fields(
    behavior: &DoorBehavior,
    active: bool,
) -> (String, Option<String>, Option<String>) {
    if active {
        return ("running".into(), None, None);
    }
    match behavior.terminal_state.as_str() {
        "completed" => ("completed".into(), Some(behavior.payload.clone()), None),
        "failed" => ("failed".into(), None, Some(behavior.payload.clone())),
        "cancelled" => ("cancelled".into(), None, None),
        "interrupted" => ("interrupted".into(), None, Some(behavior.payload.clone())),
        other => (other.to_string(), None, None),
    }
}

fn serve_connection(
    stream: TcpStream,
    shared: &Arc<Shared>,
    behavior: &DoorBehavior,
    control: &Arc<DoorControl>,
) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let Some(auth) = read_json(&mut reader) else {
        return;
    };
    let provided = auth.get("auth").and_then(Value::as_str).unwrap_or("");
    if !door::token_matches(provided, &behavior.token) {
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
        shared.inner.lock().unwrap().requests.push(frame.clone());
        match cmd.as_str() {
            "ping" => {
                shared.inner.lock().unwrap().pings += 1;
                let mut answer = json!({"id": id, "ok": true, "version": behavior.version});
                if !behavior.app.is_empty() {
                    answer["app"] = json!(behavior.app);
                }
                if write_json(&mut writer, &answer).is_err() {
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
                if !handle_run_prompt(&frame, &id, &mut writer, shared, behavior, control) {
                    return;
                }
            }
            "run" => {
                let run = frame.get("run").and_then(Value::as_str).unwrap_or("");
                let answer = {
                    let inner = shared.inner.lock().unwrap();
                    match inner.runs.get(run) {
                        Some(record) => json!({
                            "id": id,
                            "ok": true,
                            "run": record.run,
                            "state": record.state,
                            "owner": "runtime",
                            "harness": record.harness,
                            "workspace": record.workspace,
                            "model": Value::Null,
                            "variant": Value::Null,
                            "session": Value::Null,
                            "background": record.background,
                            "created_at": 0,
                            "updated_at": 0,
                            "result": record.result,
                            "error": record.error,
                            "recovery_attempts": 0,
                            "cancel_requested": record.state == "cancelled",
                            "accepted": true,
                            "sent": true,
                            "last_progress": Value::Null,
                        }),
                        None => json!({
                            "id": id,
                            "ok": false,
                            "error": format!("not-found: run {run}"),
                        }),
                    }
                };
                if write_json(&mut writer, &answer).is_err() {
                    return;
                }
            }
            "cancel" => {
                let run = frame
                    .get("run")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                {
                    let mut inner = shared.inner.lock().unwrap();
                    inner.cancel_targets.push(run.clone());
                    if let Some(record) = inner.runs.get_mut(&run) {
                        record.state = "cancelled".into();
                        record.result = None;
                        record.error = None;
                    }
                }
                if write_json(
                    &mut writer,
                    &json!({
                        "id": id,
                        "ok": true,
                        "run": run,
                        "cancelled": true,
                        "state": "cancelled",
                    }),
                )
                .is_err()
                {
                    return;
                }
                let push = json!({
                    "event": "run-state",
                    "run": run,
                    "state": "cancelled",
                    "result": Value::Null,
                    "error": Value::Null,
                    "last_progress": Value::Null,
                });
                if write_json(&mut writer, &push).is_err() {
                    return;
                }
            }
            "status" => {
                if !behavior.silent_status
                    && write_json(
                        &mut writer,
                        &json!({
                            "id": id,
                            "ok": true,
                            "workspaces": [],
                            "gui_attached": behavior.gui_is_attached(),
                        }),
                    )
                    .is_err()
                {
                    return;
                }
            }
            "open-workspace" | "new-chat" => {
                shared.inner.lock().unwrap().ui_requests.push(frame.clone());
                let answer = if let Some(error) = &behavior.ui_error {
                    json!({"id": id, "ok": false, "error": error})
                } else if behavior.gui_is_attached() {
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
            "models" => {
                if write_json(
                    &mut writer,
                    &json!({"id": id, "ok": true, "models": [], "catalog": [], "harnesses": []}),
                )
                .is_err()
                {
                    return;
                }
            }
            other => {
                if write_json(
                    &mut writer,
                    &json!({"id": id, "ok": false, "error": format!("invalid: unknown command {other}")}),
                )
                .is_err()
                {
                    return;
                }
            }
        }
    }
}

/// Returns false when the connection closed and the caller should stop.
fn handle_run_prompt(
    frame: &Value,
    id: &Value,
    writer: &mut TcpStream,
    shared: &Arc<Shared>,
    behavior: &DoorBehavior,
    control: &Arc<DoorControl>,
) -> bool {
    let prompt = frame.get("prompt").and_then(Value::as_str).unwrap_or("");
    let idempotency = frame
        .get("idempotency")
        .and_then(Value::as_str)
        .map(str::to_string);
    let workspace = frame
        .get("workspace")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let background = frame
        .get("background")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let harness = frame
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or("opencode")
        .to_string();

    let (run_id, created) = {
        let mut inner = shared.inner.lock().unwrap();
        inner.submissions.push(frame.clone());
        let existing = idempotency
            .as_ref()
            .and_then(|key| inner.idempotency.get(key).cloned());
        match existing {
            Some(run) => (run, false),
            None => {
                inner.next_run += 1;
                let run = format!("run-{}", inner.next_run);
                if let Some(key) = &idempotency {
                    inner.idempotency.insert(key.clone(), run.clone());
                }
                inner.turns_started += 1;
                (run, true)
            }
        }
    };
    if created {
        let (state, result, error) = terminal_fields(behavior, !behavior.query_terminal);
        let mut inner = shared.inner.lock().unwrap();
        inner.runs.insert(
            run_id.clone(),
            RunRecord {
                run: run_id.clone(),
                state,
                result,
                error,
                harness: harness.clone(),
                workspace: workspace.clone(),
                background,
            },
        );
    }
    if behavior.submit_delay > Duration::ZERO {
        thread::sleep(behavior.submit_delay);
    }
    if behavior.close_mode == CloseMode::BeforeSubmitAnswer {
        control.stop_and_wait();
        return false;
    }
    let state = {
        let inner = shared.inner.lock().unwrap();
        inner
            .runs
            .get(&run_id)
            .map(|record| record.state.clone())
            .unwrap_or_else(|| "queued".into())
    };
    let answer = json!({"id": id, "ok": true, "run": run_id, "state": state});
    if write_json(writer, &answer).is_err() {
        return false;
    }
    if behavior.close_mode == CloseMode::AfterSubmitAnswer {
        control.stop_and_wait();
        return false;
    }
    if let Some(progress) = &behavior.progress {
        let frame = json!({
            "event": "run-progress",
            "run": run_id,
            "state": "running",
            "harness": harness,
            "progress": progress,
        });
        if write_json(writer, &frame).is_err() {
            return false;
        }
    }
    if behavior.push_terminal {
        let (state, result, error) = terminal_fields(behavior, false);
        let push = json!({
            "event": "run-state",
            "run": run_id,
            "state": state,
            "result": result,
            "error": error,
            "harness": harness,
            "workspace": workspace,
            "background": background,
            "last_progress": behavior.progress,
        });
        if write_json(writer, &push).is_err() {
            return false;
        }
    }
    let _ = prompt;
    true
}

fn write_endpoint(agent_dir: &Path, port: u16, token: &str) {
    std::fs::create_dir_all(agent_dir).expect("agent dir");
    door::write_private(&door::token_file_in(agent_dir), &format!("{token}\n")).expect("token");
    door::write_private(&door::port_file_in(agent_dir), &format!("{port}\n")).expect("port");
}

struct Scratch {
    root: tempfile::TempDir,
    agent_dir: PathBuf,
    registry: PathBuf,
    gui_marker: PathBuf,
    cli_marker: PathBuf,
    cli: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let bin = root.path().join("bin");
        let agent_dir = root.path().join("agent");
        std::fs::create_dir_all(&bin).expect("bin dir");
        std::fs::create_dir_all(&agent_dir).expect("agent dir");
        let gui_marker = root.path().join("gui-launched");
        let cli_marker = root.path().join("cli-spawned");
        let gui = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent"));
        executable(
            &gui,
            &format!(
                "#!/bin/sh\nprintf 'gui\\n' >> {}\nexit 0\n",
                sh_quote(&gui_marker)
            ),
        );
        let registry = root.path().join("apps.json");
        let mut apps = AppsFile::default();
        apps.set("warp-agent", &gui);
        registry::write_at(&registry, &apps).expect("write registry");
        let cli = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent-cli"));
        Self {
            root,
            agent_dir,
            registry,
            gui_marker,
            cli_marker,
            cli,
        }
    }

    fn companion_raw(&self, content: &str) {
        executable(&self.cli, content);
    }

    fn companion(&self, body: &str) {
        executable(&self.cli, &format!("#!/bin/sh\n{body}"));
    }

    fn companion_publishes(&self, port: u16, token: &str) {
        self.companion(&format!(
            "[ \"$1\" = serve ] || {{ printf 'bad-args:%s\\n' \"$*\" >> {marker}; exit 9; }}\n\
             printf 'spawned\\n' >> {marker}\n\
             printf '%s\\n' '{token}' > {token_file}\n\
             printf '%s\\n' '{port}' > {port_file}\n",
            marker = sh_quote(&self.cli_marker),
            token_file = sh_quote(&door::token_file_in(&self.agent_dir)),
            port_file = sh_quote(&door::port_file_in(&self.agent_dir)),
        ));
    }

    fn companion_publishes_sequence(&self, first: (u16, &str), second: (u16, &str)) {
        let counter = self.root.path().join("spawn-count");
        self.companion(&format!(
            "[ \"$1\" = serve ] || {{ printf 'bad-args:%s\\n' \"$*\" >> {marker}; exit 9; }}\n\
             printf 'spawned\\n' >> {marker}\n\
             n=0\n\
             [ -f {counter} ] && n=$(cat {counter})\n\
             n=$((n + 1))\n\
             printf '%s\\n' \"$n\" > {counter}\n\
             if [ \"$n\" -le 1 ]; then\n\
               printf '%s\\n' '{t1}' > {token_file}\n\
               printf '%s\\n' '{p1}' > {port_file}\n\
             else\n\
               printf '%s\\n' '{t2}' > {token_file}\n\
               printf '%s\\n' '{p2}' > {port_file}\n\
             fi\n",
            marker = sh_quote(&self.cli_marker),
            counter = sh_quote(&counter),
            token_file = sh_quote(&door::token_file_in(&self.agent_dir)),
            port_file = sh_quote(&door::port_file_in(&self.agent_dir)),
            t1 = first.1,
            p1 = first.0,
            t2 = second.1,
            p2 = second.0,
        ));
    }

    fn trap_companion(&self) {
        self.companion(&format!(
            "printf 'spawned\\n' >> {}\nexit 0\n",
            sh_quote(&self.cli_marker)
        ));
    }

    fn gui_script(&self, body: &str) -> PathBuf {
        let gui = self
            .root
            .path()
            .join("bin")
            .join(warpui_kit_platform::sibling::exe_name("warp-agent"));
        executable(&gui, &format!("#!/bin/sh\n{body}"));
        gui
    }

    fn gui_attaching(&self, args_log: &Path, attach_marker: &Path) -> PathBuf {
        self.gui_script(&format!(
            "printf '%s\\n' \"$*\" >> {}\n: > {}\nexit 0\n",
            sh_quote(args_log),
            sh_quote(attach_marker)
        ))
    }

    fn gui_not_attaching(&self, args_log: &Path) -> PathBuf {
        self.gui_script(&format!(
            "printf '%s\\n' \"$*\" >> {}\nexit 0\n",
            sh_quote(args_log)
        ))
    }

    fn gui_broken(&self) -> PathBuf {
        self.gui_script_raw("#!/definitely/not/a/real/interpreter\n")
    }

    fn gui_script_raw(&self, content: &str) -> PathBuf {
        let gui = self
            .root
            .path()
            .join("bin")
            .join(warpui_kit_platform::sibling::exe_name("warp-agent"));
        executable(&gui, content);
        gui
    }

    fn cli_spawns(&self) -> usize {
        std::fs::read_to_string(&self.cli_marker)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn assert_gui_not_launched(&self) {
        assert!(
            !self.gui_marker.exists(),
            "a background path must never launch the Warp Agent GUI"
        );
    }
}

fn default_cancel() -> (async_channel::Sender<()>, async_channel::Receiver<()>) {
    async_channel::bounded(1)
}

fn expect_error<T, E>(result: Result<T, E>, message: &str) -> E {
    match result {
        Ok(_) => panic!("{message}"),
        Err(error) => error,
    }
}

fn wait_for_lines(path: &Path, expected: usize, timeout: Duration) -> usize {
    let deadline = Instant::now() + timeout;
    loop {
        let lines = std::fs::read_to_string(path)
            .map(|text| text.lines().count())
            .unwrap_or(0);
        if lines >= expected || Instant::now() >= deadline {
            return lines;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_prompt_spawns_the_companion_once_and_never_the_gui() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let door = FakeDoor::start(&shared, DoorBehavior::v4("probe-token"));
    scratch.companion_publishes(door.port, &door.token);

    let mut client = warp::connect_or_start_within(
        &scratch.agent_dir,
        &scratch.registry,
        Duration::from_secs(3),
    )
    .await
    .expect("the companion publishes a protocol-4 door");
    assert_eq!(scratch.cli_spawns(), 1);
    scratch.assert_gui_not_launched();

    let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true)
        .with_idempotency("probe-background-key");
    let (_tx, cancel) = default_cancel();
    let outcome = client
        .run_prompt_durable(run, |_| {}, |_| {}, cancel)
        .await
        .expect("the run completes");
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            run: "run-1".into(),
            text: "done".into(),
        }
    );
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 1);
    assert_eq!(submissions[0]["idempotency"], "probe-background-key");
    assert_eq!(submissions[0]["background"], true);
    assert_eq!(submissions[0]["workspace"], warp::GENERAL);
    assert_eq!(scratch.cli_spawns(), 1, "reuse the live host");
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passive_connect_never_starts_the_companion_or_the_gui() {
    let scratch = Scratch::new();
    scratch.trap_companion();

    let error = expect_error(
        Client::connect_in(&scratch.agent_dir).await,
        "no door endpoint is published",
    );
    assert!(
        format!("{error:#}").contains("not running"),
        "the passive miss is named: {error:#}"
    );
    assert_eq!(scratch.cli_spawns(), 0, "passive connect must not spawn");
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_companion_is_named_once_without_starting_the_gui() {
    let scratch = Scratch::new();

    let error = expect_error(
        warp::connect_or_start_within(
            &scratch.agent_dir,
            &scratch.registry,
            Duration::from_millis(500),
        )
        .await,
        "there is no warp-agent-cli beside the registered warp-agent",
    );
    let text = format!("{error:#}");
    assert!(text.contains("warp-agent-cli"), "{text}");
    assert!(
        text.contains("reinstall") || text.contains("update"),
        "the repair direction is named: {text}"
    );
    scratch.assert_gui_not_launched();
    assert_eq!(scratch.cli_spawns(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_failure_is_named_without_starting_the_gui() {
    let scratch = Scratch::new();
    scratch.companion_raw("#!/definitely/not/a/real/interpreter\n");

    let error = expect_error(
        warp::connect_or_start_within(
            &scratch.agent_dir,
            &scratch.registry,
            Duration::from_millis(500),
        )
        .await,
        "the broken companion cannot spawn",
    );
    let text = format!("{error:#}");
    assert!(text.contains("could not start"), "{text}");
    assert!(text.contains("warp-agent-cli"), "{text}");
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_companion_that_never_publishes_times_out_boundedly() {
    let scratch = Scratch::new();
    scratch.trap_companion();

    let started = Instant::now();
    let error = expect_error(
        warp::connect_or_start_within(
            &scratch.agent_dir,
            &scratch.registry,
            Duration::from_millis(300),
        )
        .await,
        "a host that never answers must time out",
    );
    let text = format!("{error:#}");
    assert!(
        text.contains("protocol-4") && text.contains("within"),
        "{text}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the deadline is bounded: {:?}",
        started.elapsed()
    );
    assert_eq!(scratch.cli_spawns(), 1);
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_rotation_while_starting_is_retried() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let behavior = DoorBehavior::v4("right-token");
    let door = FakeDoor::start(&shared, behavior);
    scratch.companion(&format!(
        "[ \"$1\" = serve ] || exit 9\n\
         printf 'spawned\\n' >> {marker}\n\
         printf '%s\\n' 'stale-token' > {token_file}\n\
         printf '%s\\n' '{port}' > {port_file}\n\
         sleep 0.2\n\
         printf '%s\\n' 'right-token' > {token_file}\n",
        marker = sh_quote(&scratch.cli_marker),
        token_file = sh_quote(&door::token_file_in(&scratch.agent_dir)),
        port_file = sh_quote(&door::port_file_in(&scratch.agent_dir)),
        port = door.port,
    ));

    let client = warp::connect_or_start_within(
        &scratch.agent_dir,
        &scratch.registry,
        Duration::from_secs(4),
    )
    .await
    .expect("the helper retries the rotating token");
    drop(client);
    assert_eq!(scratch.cli_spawns(), 1);
    assert!(shared.inner.lock().unwrap().pings >= 1);
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_and_unknown_door_owners_are_rejected_with_repair_guidance() {
    for (version, app, needle) in [
        (3u32, "", "protocol 3"),
        (4u32, "another-app", "unknown process"),
    ] {
        let scratch = Scratch::new();
        scratch.trap_companion();
        let shared = Shared::new();
        let mut behavior = DoorBehavior::v4("probe-token");
        behavior.version = version;
        behavior.app = app.into();
        let door = FakeDoor::start(&shared, behavior);
        door.publish(&scratch.agent_dir);

        let error = expect_error(
            Client::connect_in(&scratch.agent_dir).await,
            "an old or unknown owner is never used",
        );
        let text = format!("{error:#}");
        assert!(text.contains(needle), "{text}");
        assert!(
            text.contains("restart or update Warp Agent"),
            "the repair direction is named: {text}"
        );

        let error = expect_error(
            warp::connect_or_start_within(
                &scratch.agent_dir,
                &scratch.registry,
                Duration::from_millis(500),
            )
            .await,
            "ensure must not replace the old owner",
        );
        let text = format!("{error:#}");
        assert!(text.contains(needle), "{text}");
        assert_eq!(scratch.cli_spawns(), 0, "the old owner is never replaced");
        scratch.assert_gui_not_launched();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_starts_spawn_the_companion_once() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let door = FakeDoor::start(&shared, DoorBehavior::v4("probe-token"));
    scratch.companion_publishes(door.port, &door.token);
    let barrier = Arc::new(tokio::sync::Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let agent_dir = scratch.agent_dir.clone();
        let registry = scratch.registry.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            warp::connect_or_start_within(&agent_dir, &registry, Duration::from_secs(3)).await
        }));
    }
    for handle in handles {
        let client = handle
            .await
            .expect("task")
            .expect("every caller converges on the door");
        drop(client);
    }
    assert_eq!(scratch.cli_spawns(), 1);
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_completes_through_run_state_pushes() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.push_terminal = true;
    behavior.query_terminal = false;
    behavior.payload = "pushed".into();
    behavior.progress = Some("working".into());
    let door = FakeDoor::start(&shared, behavior);
    door.publish(&scratch.agent_dir);

    let mut client = Client::connect_in(&scratch.agent_dir)
        .await
        .expect("connect");
    let (_tx, cancel) = default_cancel();
    let mut logs = Vec::new();
    let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true);
    let outcome = client
        .run_prompt_durable(run, |line| logs.push(line), |_| {}, cancel)
        .await
        .expect("the pushed terminal state settles the run");
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            run: "run-1".into(),
            text: "pushed".into(),
        }
    );
    assert!(logs.iter().any(|line| line == "working"), "{logs:?}");
    assert_eq!(shared.submissions().len(), 1);
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_completes_through_durable_queries() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.payload = "queried".into();
    let door = FakeDoor::start(&shared, behavior);
    door.publish(&scratch.agent_dir);

    let mut client = Client::connect_in(&scratch.agent_dir)
        .await
        .expect("connect");
    let (_tx, cancel) = default_cancel();
    let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true);
    let outcome = client
        .run_prompt_durable(run, |_| {}, |_| {}, cancel)
        .await
        .expect("the durable query settles the run");
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            run: "run-1".into(),
            text: "queried".into(),
        }
    );
    assert!(
        shared.request_count("run") >= 1,
        "the terminal snapshot came from a `run` query"
    );
    assert_eq!(shared.submissions().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_before_the_submit_answer_targets_the_durable_run_id() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.query_terminal = false;
    behavior.submit_delay = Duration::from_millis(200);
    let door = FakeDoor::start(&shared, behavior);
    door.publish(&scratch.agent_dir);

    let (cancel_tx, cancel_rx) = async_channel::bounded(1);
    let agent_dir = scratch.agent_dir.clone();
    let shared_for_task = Arc::clone(&shared);
    let handle = tokio::spawn(async move {
        let mut client = Client::connect_in(&agent_dir).await.expect("connect");
        let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true);
        let result = client
            .run_prompt_durable(run, |_| {}, |_| {}, cancel_rx)
            .await;
        (result, shared_for_task)
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while shared.submissions().is_empty() {
        assert!(
            Instant::now() < deadline,
            "the submit never reached the door"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    cancel_tx.send(()).await.expect("cancel signal");

    let (result, shared) = handle.await.expect("run task");
    assert_eq!(
        result.expect("cancelled is a typed terminal outcome"),
        RunOutcome::Cancelled {
            run: "run-1".into(),
        }
    );
    assert_eq!(shared.cancel_targets(), vec!["run-1".to_string()]);
    assert_eq!(shared.submissions().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reconnect_requeries_the_same_durable_run_without_resubmitting() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut first = DoorBehavior::v4("first-token");
    first.close_mode = CloseMode::AfterSubmitAnswer;
    first.payload = "reconnected".into();
    let mut second = DoorBehavior::v4("second-token");
    second.payload = "reconnected".into();
    let door1 = FakeDoor::start(&shared, first);
    let door2 = FakeDoor::start(&shared, second);
    scratch.companion_publishes_sequence((door1.port, "first-token"), (door2.port, "second-token"));

    let mut client = warp::connect_or_start_within(
        &scratch.agent_dir,
        &scratch.registry,
        Duration::from_secs(3),
    )
    .await
    .expect("first host");
    assert_eq!(scratch.cli_spawns(), 1);
    let (_tx, cancel) = default_cancel();
    let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true);
    let outcome = tokio::time::timeout(
        Duration::from_secs(6),
        client.run_prompt_durable(run, |_| {}, |_| {}, cancel),
    )
    .await
    .expect("the reconnect is bounded")
    .expect("the reconnected run completes");
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            run: "run-1".into(),
            text: "reconnected".into(),
        }
    );
    assert_eq!(
        shared.submissions().len(),
        1,
        "a known durable run is requeried, never resubmitted"
    );
    assert!(shared.request_count("run") >= 1);
    assert_eq!(scratch.cli_spawns(), 2, "the lost host is re-ensured once");
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resubmit_after_a_lost_submit_answer_reuses_the_idempotency_key() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut first = DoorBehavior::v4("first-token");
    first.close_mode = CloseMode::BeforeSubmitAnswer;
    first.payload = "resubmitted".into();
    let mut second = DoorBehavior::v4("second-token");
    second.payload = "resubmitted".into();
    let door1 = FakeDoor::start(&shared, first);
    let door2 = FakeDoor::start(&shared, second);
    scratch.companion_publishes_sequence((door1.port, "first-token"), (door2.port, "second-token"));

    let mut client = warp::connect_or_start_within(
        &scratch.agent_dir,
        &scratch.registry,
        Duration::from_secs(3),
    )
    .await
    .expect("first host");
    let (_tx, cancel) = default_cancel();
    let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true)
        .with_idempotency("stable-resubmit-key");
    let outcome = tokio::time::timeout(
        Duration::from_secs(6),
        client.run_prompt_durable(run, |_| {}, |_| {}, cancel),
    )
    .await
    .expect("the reconnect is bounded")
    .expect("the resubmitted run completes");
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            run: "run-1".into(),
            text: "resubmitted".into(),
        }
    );
    let submissions = shared.submissions();
    assert_eq!(
        submissions.len(),
        2,
        "the submit was retried after the loss"
    );
    assert!(
        submissions
            .iter()
            .all(|frame| frame["idempotency"] == "stable-resubmit-key"),
        "{submissions:?}"
    );
    assert_eq!(shared.turns_started(), 1, "no second turn was started");
    assert_eq!(shared.runs(), 1);
    assert_eq!(scratch.cli_spawns(), 2);
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_after_reconnect_targets_the_same_durable_run() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut first = DoorBehavior::v4("first-token");
    first.close_mode = CloseMode::AfterSubmitAnswer;
    first.query_terminal = false;
    let mut second = DoorBehavior::v4("second-token");
    second.query_terminal = false;
    let door1 = FakeDoor::start(&shared, first);
    let door2 = FakeDoor::start(&shared, second);
    scratch.companion_publishes_sequence((door1.port, "first-token"), (door2.port, "second-token"));

    let (cancel_tx, cancel_rx) = async_channel::bounded(1);
    let agent_dir = scratch.agent_dir.clone();
    let registry = scratch.registry.clone();
    let handle = tokio::spawn(async move {
        let mut client =
            warp::connect_or_start_within(&agent_dir, &registry, Duration::from_secs(3))
                .await
                .expect("first host");
        let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true);
        client
            .run_prompt_durable(run, |_| {}, |_| {}, cancel_rx)
            .await
    });
    assert!(
        shared.wait_for_command("run", Duration::from_secs(5)),
        "the reconnected client queries the same durable run"
    );
    cancel_tx.send(()).await.expect("cancel signal");
    let result = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("bounded")
        .expect("task");
    assert_eq!(
        result.expect("cancelled is a typed outcome"),
        RunOutcome::Cancelled {
            run: "run-1".into(),
        }
    );
    assert_eq!(shared.cancel_targets(), vec!["run-1".to_string()]);
    assert_eq!(shared.submissions().len(), 1, "no second turn");
    assert_eq!(scratch.cli_spawns(), 2);
    scratch.assert_gui_not_launched();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_completed_answer_is_terminal_and_is_not_retried() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.payload.clear();
    let door = FakeDoor::start(&shared, behavior);
    door.publish(&scratch.agent_dir);

    let mut client = Client::connect_in(&scratch.agent_dir)
        .await
        .expect("connect");
    let (_tx, cancel) = default_cancel();
    let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true);
    let outcome = client
        .run_prompt_durable(run, |_| {}, |_| {}, cancel)
        .await
        .expect("a completed empty run is terminal");
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            run: "run-1".into(),
            text: String::new(),
        }
    );
    assert_eq!(shared.submissions().len(), 1);

    let (_tx, cancel) = default_cancel();
    let run = PromptRun::new(warp::GENERAL, "hello again", &ModelChoice::default(), true);
    let outcome = client
        .run_prompt_durable(run, |_| {}, |_| {}, cancel)
        .await
        .expect("the second empty completed run is terminal too");
    assert_eq!(
        outcome,
        RunOutcome::Completed {
            run: "run-2".into(),
            text: String::new(),
        }
    );
    assert_eq!(
        shared.submissions().len(),
        2,
        "the empty answer never starts a retry run"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_failed_cancelled_and_interrupted_runs_are_typed() {
    let cases = [
        (
            "failed",
            "boom",
            RunOutcome::Failed {
                run: "run-1".into(),
                reason: "boom".into(),
            },
        ),
        (
            "interrupted",
            "lost work",
            RunOutcome::Interrupted {
                run: "run-1".into(),
                reason: "lost work".into(),
            },
        ),
        (
            "cancelled",
            "",
            RunOutcome::Cancelled {
                run: "run-1".into(),
            },
        ),
    ];
    for (state, payload, expected) in cases {
        let scratch = Scratch::new();
        let shared = Shared::new();
        let mut behavior = DoorBehavior::v4("probe-token");
        behavior.terminal_state = state.into();
        behavior.payload = payload.into();
        let door = FakeDoor::start(&shared, behavior);
        door.publish(&scratch.agent_dir);
        let mut client = Client::connect_in(&scratch.agent_dir)
            .await
            .expect("connect");
        let (_tx, cancel) = default_cancel();
        let run = PromptRun::new(warp::GENERAL, "hello", &ModelChoice::default(), true);
        let outcome = client
            .run_prompt_durable(run, |_| {}, |_| {}, cancel)
            .await
            .expect("the terminal snapshot is a typed outcome");
        assert_eq!(outcome, expected, "{state}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_workspace_window_launches_gui_with_folder_and_skips_duplicate_open() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let args_log = scratch.root.path().join("gui-args");
    let attach_marker = scratch.root.path().join("gui-attached");
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.gui_attach_marker = Some(attach_marker.clone());
    let door = FakeDoor::start(&shared, behavior);
    scratch.companion_publishes(door.port, &door.token);
    let gui = scratch.gui_attaching(&args_log, &attach_marker);
    let folder = scratch.root.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();

    warp::open_workspace_window_within(
        &gui,
        &folder,
        &scratch.agent_dir,
        &scratch.registry,
        Duration::from_secs(2),
    )
    .await
    .expect("the launched GUI attaches and opens the folder");
    assert_eq!(scratch.cli_spawns(), 1);
    assert!(
        shared.ui_requests().is_empty(),
        "a folder launch must not send a duplicate open-workspace"
    );
    let logged = std::fs::read_to_string(&args_log).expect("GUI argv log");
    assert!(
        logged.contains(&folder.to_string_lossy().to_string()),
        "{logged}"
    );
    assert_eq!(logged.lines().count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_workspace_window_uses_the_door_when_the_gui_is_already_attached() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let args_log = scratch.root.path().join("gui-args");
    let attach_marker = scratch.root.path().join("gui-attached");
    std::fs::write(&attach_marker, "attached\n").unwrap();
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.gui_attach_marker = Some(attach_marker);
    let door = FakeDoor::start(&shared, behavior);
    scratch.companion_publishes(door.port, &door.token);
    let gui = scratch.gui_not_attaching(&args_log);
    let folder = scratch.root.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();

    warp::open_workspace_window_within(
        &gui,
        &folder,
        &scratch.agent_dir,
        &scratch.registry,
        Duration::from_secs(2),
    )
    .await
    .expect("the attached GUI answers open-workspace");
    assert!(!args_log.exists(), "an attached GUI is not relaunched");
    assert_eq!(scratch.cli_spawns(), 1);
    let requests = shared.ui_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["cmd"], "open-workspace");
    assert_eq!(requests[0]["path"], folder.to_string_lossy().as_ref());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_chat_window_attaches_gui_and_sends_the_checkout_workspace() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let args_log = scratch.root.path().join("gui-args");
    let attach_marker = scratch.root.path().join("gui-attached");
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.gui_attach_marker = Some(attach_marker.clone());
    let door = FakeDoor::start(&shared, behavior);
    scratch.companion_publishes(door.port, &door.token);
    let gui = scratch.gui_attaching(&args_log, &attach_marker);
    let checkout = scratch.root.path().join("worktree-checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let checkout_text = checkout.to_string_lossy().to_string();

    warp::new_chat_window_within(
        &gui,
        &checkout_text,
        &scratch.agent_dir,
        &scratch.registry,
        Duration::from_secs(2),
    )
    .await
    .expect("the GUI attaches and receives the new-chat");
    assert_eq!(scratch.cli_spawns(), 1);
    let logged = std::fs::read_to_string(&args_log).expect("GUI argv log");
    assert!(logged.contains(&checkout_text), "{logged}");
    let requests = shared.ui_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["cmd"], "new-chat");
    assert_eq!(requests[0]["workspace"], checkout_text);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_workspace_window_times_out_when_the_gui_never_attaches() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let args_log = scratch.root.path().join("gui-args");
    let attach_marker = scratch.root.path().join("gui-attached");
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.gui_attach_marker = Some(attach_marker.clone());
    let door = FakeDoor::start(&shared, behavior);
    scratch.companion_publishes(door.port, &door.token);
    let gui = scratch.gui_not_attaching(&args_log);
    let folder = scratch.root.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();

    let started = Instant::now();
    let error = expect_error(
        warp::open_workspace_window_within(
            &gui,
            &folder,
            &scratch.agent_dir,
            &scratch.registry,
            Duration::from_millis(250),
        )
        .await,
        "a GUI that never attaches must not report success",
    );
    let text = format!("{error:#}");
    assert!(
        text.contains("Warp Agent window could not be opened"),
        "{text}"
    );
    assert!(text.contains("gui-required:"), "{text}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(shared.ui_requests().is_empty());
    assert_eq!(scratch.cli_spawns(), 1);
    assert_eq!(wait_for_lines(&args_log, 1, Duration::from_secs(1)), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_status_probe_is_bounded_and_never_treated_as_unattached() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let args_log = scratch.root.path().join("gui-args");
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.silent_status = true;
    let door = FakeDoor::start(&shared, behavior);
    scratch.companion_publishes(door.port, &door.token);
    let gui = scratch.gui_not_attaching(&args_log);
    let folder = scratch.root.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();

    let started = Instant::now();
    let error = expect_error(
        warp::open_workspace_window_within(
            &gui,
            &folder,
            &scratch.agent_dir,
            &scratch.registry,
            Duration::from_millis(250),
        )
        .await,
        "a silent status probe must not be swallowed as unattached",
    );
    let text = format!("{error:#}");
    assert!(
        text.contains("Warp Agent window could not be opened"),
        "{text}"
    );
    assert!(text.contains("status in time"), "{text}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        !args_log.exists(),
        "the action must not launch a GUI just because status was silent"
    );
    assert!(shared.ui_requests().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ui_actions_surface_gui_required_and_gui_disconnected_from_the_door() {
    for door_error in [
        "gui-required: no Warp Agent window is attached",
        "gui-disconnected: the Warp Agent window closed before answering",
    ] {
        let scratch = Scratch::new();
        let shared = Shared::new();
        let args_log = scratch.root.path().join("gui-args");
        let mut behavior = DoorBehavior::v4("probe-token");
        behavior.gui_attached = true;
        behavior.ui_error = Some(door_error.to_string());
        let door = FakeDoor::start(&shared, behavior);
        scratch.companion_publishes(door.port, &door.token);
        let gui = scratch.gui_not_attaching(&args_log);
        let folder = scratch.root.path().join("repo");
        std::fs::create_dir_all(&folder).unwrap();

        let error = expect_error(
            warp::new_chat_window_within(
                &gui,
                &folder.to_string_lossy(),
                &scratch.agent_dir,
                &scratch.registry,
                Duration::from_secs(2),
            )
            .await,
            "a door command error is surfaced, not swallowed",
        );
        let text = format!("{error:#}");
        assert!(text.contains(door_error), "{text}");
        assert!(!args_log.exists(), "an attached GUI is not relaunched");
        assert_eq!(shared.ui_requests().len(), 1);
        assert_eq!(scratch.cli_spawns(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ui_action_missing_companion_names_the_cli_and_never_launches_the_gui() {
    let scratch = Scratch::new();
    let gui = scratch.gui_script(&format!(
        "printf 'gui\\n' >> {}\nexit 0\n",
        sh_quote(&scratch.gui_marker)
    ));
    let folder = scratch.root.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();

    let error = expect_error(
        warp::open_workspace_window_within(
            &gui,
            &folder,
            &scratch.agent_dir,
            &scratch.registry,
            Duration::from_millis(500),
        )
        .await,
        "a missing companion is a named repair error",
    );
    let text = format!("{error:#}");
    assert!(text.contains("warp-agent-cli"), "{text}");
    assert!(
        text.contains("reinstall") || text.contains("update"),
        "{text}"
    );
    assert!(!scratch.gui_marker.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_workspace_window_spawn_failure_names_the_window() {
    let scratch = Scratch::new();
    let shared = Shared::new();
    let mut behavior = DoorBehavior::v4("probe-token");
    behavior.gui_attach_marker = Some(scratch.root.path().join("gui-attached"));
    let door = FakeDoor::start(&shared, behavior);
    scratch.companion_publishes(door.port, &door.token);
    let gui = scratch.gui_broken();
    let folder = scratch.root.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();

    let error = expect_error(
        warp::open_workspace_window_within(
            &gui,
            &folder,
            &scratch.agent_dir,
            &scratch.registry,
            Duration::from_secs(1),
        )
        .await,
        "a broken GUI executable is a named window error",
    );
    assert!(
        format!("{error:#}").contains("Warp Agent window could not be opened"),
        "{error:#}"
    );
    assert!(shared.ui_requests().is_empty());
    assert_eq!(scratch.cli_spawns(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_gui_window_does_not_require_the_companion_or_door() {
    let scratch = Scratch::new();
    let args_log = scratch.root.path().join("gui-args");
    let gui = scratch.gui_not_attaching(&args_log);
    warp::launch_gui_window(&gui, None).expect("first launch");
    warp::launch_gui_window(&gui, None).expect("second launch/focus");
    assert_eq!(
        wait_for_lines(&args_log, 2, Duration::from_secs(2)),
        2,
        "the titlebar helper launches/focuses the GUI directly"
    );
    assert!(!scratch.agent_dir.join("ipc.port").exists());
    assert_eq!(scratch.cli_spawns(), 0);
}

fn code_text(source: &str) -> String {
    source
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("//") && !trimmed.starts_with('*')
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn shipped(source: &str) -> String {
    match source.find("#[cfg(test)]") {
        Some(at) => code_text(&source[..at]),
        None => code_text(source),
    }
}

fn net_arm(source: &str, name: &str) -> String {
    // Match the full struct-variant prefix so `Wand` cannot select
    // `WandSummary`.
    let needle = format!("NetCommand::{name} {{");
    let start = source
        .find(&needle)
        .unwrap_or_else(|| panic!("{name} arm is present"));
    let rest = &source[start + needle.len()..];
    let end = rest
        .find("NetCommand::")
        .map(|at| start + needle.len() + at)
        .unwrap_or(source.len());
    source[start..end].to_string()
}

#[test]
fn protocol4_client_source_guards() {
    let warp_src = shipped(include_str!("../src/warp.rs"));
    assert!(
        warp_src.contains("ensure_started_within"),
        "background starts go through the shared kit companion helper"
    );
    assert!(
        warp_src.contains("door::PROTOCOL"),
        "the client requires the shared protocol version"
    );
    assert!(
        !warp_src.contains("version < 3"),
        "no protocol-3 fallback may remain"
    );
    assert!(
        !warp_src.contains("connect_or_launch"),
        "the legacy implicit connect-or-launch path is gone; UI actions ensure-only"
    );
    assert!(
        warp_src.contains("pub async fn open_workspace_window")
            && warp_src.contains("pub async fn new_chat_window")
            && warp_src.contains("pub fn launch_gui_window"),
        "the UI-action and titlebar GUI helpers exist"
    );
    let ensure_at = warp_src
        .find("pub async fn connect_or_start_within")
        .expect("the ensure seam exists");
    let ensure = &warp_src[ensure_at..];
    for forbidden in [
        "connect_or_launch",
        "Command::new",
        "spawn_detached",
        "hide_console",
    ] {
        assert!(
            !ensure.contains(forbidden),
            "connect_or_start_within must not {forbidden}: a background ensure never launches the GUI or spawns directly"
        );
    }

    let net_src = code_text(include_str!("../../../src/net.rs"));
    for arm in ["WandSummary", "Wand", "TagRepos", "TagReposBatch"] {
        let body = net_arm(&net_src, arm);
        assert!(
            body.contains("connect_or_start"),
            "the {arm} action ensures the headless companion"
        );
        assert!(
            !body.contains("connect_or_launch"),
            "the {arm} action must never launch the GUI"
        );
        assert!(
            body.contains("next_ai_key"),
            "the {arm} action mints a globally unique action key"
        );
    }
    let models = net_arm(&net_src, "LoadModels");
    assert!(
        models.contains("connect_or_start") && models.contains("Client::connect"),
        "the explicit refresh ensures while a passive catalog read stays passive"
    );
    let watcher_at = net_src
        .find("async fn warp_status_loop")
        .expect("the status watcher exists");
    let cycle_at = net_src
        .find("async fn warp_status_cycle")
        .expect("the status cycle exists");
    let watcher = &net_src[watcher_at..cycle_at];
    assert!(
        !watcher.contains("connect_or_start") && !watcher.contains("connect_or_launch"),
        "the status watcher must stay passive"
    );
    for (arm, helper) in [
        ("WarpOpen", "open_workspace_window"),
        ("WorktreeNewChat", "new_chat_window"),
        ("WarpAgentWindow", "launch_gui_window"),
    ] {
        let body = net_arm(&net_src, arm);
        assert!(
            body.contains(helper),
            "the {arm} window action uses {helper}"
        );
        assert!(
            !body.contains("connect_or_launch"),
            "the {arm} window action must not use the legacy implicit helper"
        );
    }
    let titlebar = net_arm(&net_src, "WarpAgentWindow");
    assert!(
        !titlebar.contains("connect_or_start"),
        "raising the titlebar window must not require the headless companion"
    );
}
