//! Integration tests for the plugin process session and its NDJSON stdio
//! protocol.
//!
//! The fixture is a real child process: a small Rust program under
//! `tests/support/plugin_fixture.rs` compiled once by the test with the local
//! `rustc` and written to a scratch directory. No fixture executable ships with
//! the crate and no network or real plugin app is involved.

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use warp_station_core::plugin::{PluginLaunch, PluginSession};

const FIXTURE_SOURCE: &str = include_str!("support/plugin_fixture.rs");
const TEST_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const TEST_STOP_GRACE: Duration = Duration::from_millis(150);

/// Compile the test-only fixture process once per test run.
fn fixture_executable() -> &'static Path {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let base = option_env!("CARGO_TARGET_TMPDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("warp-station-core-tests"));
            let dir = base.join(format!("plugin-fixture-{}", std::process::id()));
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

struct Harness {
    _dir: tempfile::TempDir,
    package_dir: PathBuf,
    data_dir: PathBuf,
    launch: PluginLaunch,
}

impl Harness {
    fn new(plugin_id: &str) -> Self {
        let dir = tempfile::tempdir().expect("scratch package dir");
        let package_dir = dir.path().join("plugins").join(plugin_id);
        let data_dir = dir.path().join("plugin-data").join(plugin_id);
        fs::create_dir_all(&package_dir).expect("create package dir");
        let launch = PluginLaunch::new(
            plugin_id,
            fixture_executable().to_path_buf(),
            package_dir.clone(),
            data_dir.clone(),
        );
        Self {
            _dir: dir,
            package_dir,
            data_dir,
            launch,
        }
    }

    fn session(&self) -> PluginSession {
        self.session_with_timeouts(TEST_REQUEST_TIMEOUT, TEST_STOP_GRACE)
    }

    fn session_with_timeouts(
        &self,
        request_timeout: Duration,
        stop_grace: Duration,
    ) -> PluginSession {
        PluginSession::with_timeouts(self.launch.clone(), request_timeout, stop_grace)
    }

    fn write_mode(&self, mode: &str) {
        fs::write(self.package_dir.join("fixture-mode"), mode).expect("write fixture mode");
    }

    fn starts(&self) -> Vec<Value> {
        read_jsonl(&self.data_dir.join("starts.jsonl"))
    }

    fn requests(&self) -> Vec<Value> {
        read_jsonl(&self.data_dir.join("requests.jsonl"))
    }

    fn descendants(&self) -> Vec<Value> {
        read_jsonl(&self.data_dir.join("descendants.jsonl"))
    }

    fn start_pids(&self) -> Vec<u64> {
        self.starts()
            .iter()
            .map(|start| start["pid"].as_u64().expect("start record has a pid"))
            .collect()
    }

    fn descendant_pids(&self) -> Vec<u64> {
        self.descendants()
            .iter()
            .map(|entry| entry["pid"].as_u64().expect("descendant record has a pid"))
            .collect()
    }
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    contents
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid fixture log line"))
        .collect()
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize()
        .unwrap_or_else(|err| panic!("canonicalize {}: {err}", path.display()))
}

#[cfg(unix)]
fn process_alive(pid: u64) -> bool {
    // SAFETY: signal 0 only tests whether the pid exists and has no effect.
    unsafe { libc::kill(pid as i32, 0) == 0 }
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

async fn wait_until_exited(pid: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) {
        assert!(
            Instant::now() < deadline,
            "fixture process {pid} was not reaped within 5s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn plugin_session_starts_lazily_on_the_first_request() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();

    assert!(
        !harness.data_dir.exists(),
        "constructing a session must not create the data dir"
    );
    assert!(
        harness.starts().is_empty(),
        "constructing a session must not start the plugin"
    );

    session
        .stop()
        .await
        .expect("stop without a process is a no-op");
    assert!(
        harness.starts().is_empty(),
        "stop without a process must not start one"
    );
    assert!(
        !harness.data_dir.exists(),
        "stop without a process must not create the data dir"
    );

    let view = session.ui().await.expect("first ui request");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    assert_eq!(
        harness.starts().len(),
        1,
        "the first request spawns exactly one process"
    );
    assert_eq!(harness.requests().len(), 1);
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_launch_uses_package_directory_and_environment() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();
    session.ui().await.expect("ui");

    let starts = harness.starts();
    assert_eq!(starts.len(), 1);
    let start = &starts[0];
    assert_eq!(start["plugin_id"], "example-plugin");
    assert_eq!(
        canonical(Path::new(
            start["plugin_dir"].as_str().expect("plugin_dir string")
        )),
        canonical(&harness.package_dir),
        "WARP_STATION_PLUGIN_DIR names the installed package"
    );
    assert_eq!(
        canonical(Path::new(
            start["data_dir"].as_str().expect("data_dir string")
        )),
        canonical(&harness.data_dir),
        "WARP_STATION_PLUGIN_DATA_DIR names the plugin data dir"
    );
    assert_eq!(
        canonical(Path::new(start["cwd"].as_str().expect("cwd string"))),
        canonical(&harness.package_dir),
        "the plugin runs in its installed package directory"
    );
    assert!(
        harness.data_dir.is_dir(),
        "the data dir was created before launch"
    );
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_session_reuses_one_process_for_ui_invoke_and_open_window() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();

    let ui = session.ui().await.expect("ui");
    assert_eq!(ui["blocks"][0]["type"], "status");
    assert_eq!(ui["blocks"][0]["label"], "fixture idle");

    let invoked = session.invoke("start").await.expect("invoke");
    assert_eq!(invoked["blocks"][0]["label"], "action start #1");

    let opened = session.open_window().await.expect("open_window");
    assert_eq!(opened, json!({}));

    let starts = harness.starts();
    assert_eq!(starts.len(), 1, "all three methods share the one process");
    let requests = harness.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0], json!({"id": 1, "method": "ui", "params": {}}));
    assert_eq!(
        requests[1],
        json!({"id": 2, "method": "invoke", "params": {"action": "start"}})
    );
    assert_eq!(
        requests[2],
        json!({"id": 3, "method": "open_window", "params": {}})
    );
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_concurrent_first_requests_spawn_one_process() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();
    let barrier = Arc::new(tokio::sync::Barrier::new(6));
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let session = session.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            session.ui().await
        }));
    }
    for task in tasks {
        task.await
            .expect("join concurrent request")
            .expect("concurrent ui");
    }

    let starts = harness.starts();
    assert_eq!(
        starts.len(),
        1,
        "concurrent first requests must not duplicate the spawn"
    );
    let requests = harness.requests();
    assert_eq!(requests.len(), 6);
    let mut ids: Vec<u64> = requests
        .iter()
        .map(|request| request["id"].as_u64().expect("request id"))
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![1, 2, 3, 4, 5, 6],
        "requests are serialized with unique ids"
    );
    for request in &requests {
        assert_eq!(request["method"], "ui");
    }
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_malformed_json_is_reported_and_the_next_request_restarts() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();

    let err = session
        .invoke("malformed")
        .await
        .expect_err("malformed response must fail");
    assert!(err.message().contains("invalid JSON"), "{err}");
    assert!(err.message().contains("example-plugin"), "{err}");
    let first_pid = harness.start_pids()[0];
    assert_eq!(harness.starts().len(), 1);
    wait_until_exited(first_pid).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.starts().len(),
        1,
        "a failed exchange is not restarted in the background"
    );

    let view = session
        .ui()
        .await
        .expect("a fresh process serves the next request");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    let starts = harness.starts();
    assert_eq!(starts.len(), 2);
    assert_ne!(starts[0]["pid"], starts[1]["pid"]);
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_mismatched_response_id_is_reported_and_the_next_request_restarts() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();

    let err = session
        .invoke("wrong-id")
        .await
        .expect_err("mismatched id must fail");
    assert!(
        err.message().contains("answered request 1 with id 2"),
        "{err}"
    );
    let first_pid = harness.start_pids()[0];
    wait_until_exited(first_pid).await;

    let view = session
        .ui()
        .await
        .expect("fresh process after mismatched id");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    assert_eq!(harness.starts().len(), 2);
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_error_frame_is_reported_and_keeps_the_process_alive() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();

    let err = session
        .invoke("fail")
        .await
        .expect_err("plugin error frame must fail");
    assert!(err.message().contains("fixture error: fail"), "{err}");
    assert_eq!(harness.starts().len(), 1);

    let view = session
        .ui()
        .await
        .expect("an application error leaves the process in service");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    assert_eq!(
        harness.starts().len(),
        1,
        "an error frame does not restart the process"
    );
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_process_exit_is_reported_and_the_next_request_restarts() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();

    let err = session
        .invoke("crash")
        .await
        .expect_err("an exiting process must fail the request");
    assert!(
        err.message().contains("before answering request 1"),
        "{err}"
    );
    let first_pid = harness.start_pids()[0];
    assert_eq!(harness.starts().len(), 1);
    wait_until_exited(first_pid).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.starts().len(),
        1,
        "an exited process is not restarted in the background"
    );

    let view = session
        .ui()
        .await
        .expect("a fresh process serves the next request");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    let starts = harness.starts();
    assert_eq!(starts.len(), 2);
    assert_ne!(starts[0]["pid"], starts[1]["pid"]);
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_timeout_is_reported_and_the_next_request_restarts() {
    let harness = Harness::new("example-plugin");
    let session =
        harness.session_with_timeouts(Duration::from_millis(200), Duration::from_millis(100));

    let started = Instant::now();
    let err = session
        .invoke("hang")
        .await
        .expect_err("an unanswered request must time out");
    assert!(err.message().contains("timed out"), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the timeout is bounded: {:?}",
        started.elapsed()
    );
    let first_pid = harness.start_pids()[0];
    assert_eq!(harness.starts().len(), 1);
    wait_until_exited(first_pid).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.starts().len(),
        1,
        "a timeout does not start a restart loop"
    );

    let view = session.ui().await.expect("fresh process after timeout");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    let starts = harness.starts();
    assert_eq!(starts.len(), 2);
    assert_ne!(starts[0]["pid"], starts[1]["pid"]);
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_stop_closes_stdin_and_reaps_without_restarting() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();
    session.ui().await.expect("ui");
    let pid = harness.start_pids()[0];

    session.stop().await.expect("stop");
    wait_until_exited(pid).await;
    session.stop().await.expect("second stop is a no-op");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(harness.starts().len(), 1, "stop never restarts the plugin");
    assert_eq!(harness.requests().len(), 1);

    session.ui().await.expect("ui after stop");
    assert_eq!(
        harness.starts().len(),
        2,
        "a later request starts one fresh process"
    );
    session.stop().await.expect("stop");
}

#[cfg(unix)]
#[tokio::test]
async fn plugin_idle_exit_cleans_up_descendants() {
    let harness = Harness::new("example-plugin");
    harness.write_mode("spawn-descendant exit-after-reply");
    let session = harness.session();

    session.ui().await.expect("first ui");
    let first_pid = harness.start_pids()[0];
    let descendants = harness.descendant_pids();
    assert_eq!(descendants.len(), 1);
    let first_descendant = descendants[0];
    assert!(
        process_alive(first_descendant),
        "the fixture started its sleeping descendant"
    );
    // The leader exits on its own right after replying; give it a bounded beat
    // to become an idle exit before the next request inspects it.
    tokio::time::sleep(Duration::from_millis(100)).await;

    let view = session
        .ui()
        .await
        .expect("the next request starts a fresh process");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    wait_until_exited(first_descendant).await;
    wait_until_exited(first_pid).await;

    let starts = harness.starts();
    assert_eq!(starts.len(), 2);
    let second_pid = harness.start_pids()[1];
    let descendants = harness.descendant_pids();
    assert_eq!(descendants.len(), 2);
    let second_descendant = descendants[1];
    assert!(process_alive(second_descendant));

    // The second process also exits after its reply; stop() reaps it and
    // cleans the group it left behind.
    session.stop().await.expect("stop");
    wait_until_exited(second_pid).await;
    wait_until_exited(second_descendant).await;
}

#[cfg(unix)]
#[tokio::test]
async fn plugin_stop_cleans_up_descendants() {
    let harness = Harness::new("example-plugin");
    harness.write_mode("spawn-descendant");
    let session = harness.session();

    session.ui().await.expect("ui");
    let leader = harness.start_pids()[0];
    let descendants = harness.descendant_pids();
    assert_eq!(descendants.len(), 1);
    let descendant = descendants[0];
    assert!(process_alive(descendant));

    session.stop().await.expect("stop");
    wait_until_exited(leader).await;
    wait_until_exited(descendant).await;
    assert_eq!(
        harness.starts().len(),
        1,
        "stop does not restart the plugin"
    );
}

#[tokio::test]
async fn plugin_oversized_response_line_is_rejected_and_next_request_restarts() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();

    let started = Instant::now();
    let err = session
        .invoke("oversized")
        .await
        .expect_err("a response line over the cap must fail");
    assert!(err.message().contains("line limit"), "{err}");
    assert!(err.message().contains("example-plugin"), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the line cap is enforced within the request bound: {:?}",
        started.elapsed()
    );
    let first_pid = harness.start_pids()[0];
    wait_until_exited(first_pid).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.starts().len(),
        1,
        "an oversized response is not restarted in the background"
    );

    let view = session
        .ui()
        .await
        .expect("a fresh process serves the next request");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    let starts = harness.starts();
    assert_eq!(starts.len(), 2);
    assert_ne!(starts[0]["pid"], starts[1]["pid"]);
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_relative_executable_is_resolved_against_package_dir() {
    let harness = Harness::new("example-plugin");
    let name = format!("plugin-fixture{}", std::env::consts::EXE_SUFFIX);
    let packaged = harness.package_dir.join(&name);
    #[cfg(unix)]
    {
        // A symlink (rather than a copy) avoids ETXTBSY: another test thread
        // forking while a fresh executable is open for writing can make
        // execve fail with "Text file busy".
        std::os::unix::fs::symlink(fixture_executable(), &packaged)
            .expect("link fixture into package");
    }
    #[cfg(not(unix))]
    fs::copy(fixture_executable(), &packaged).expect("copy fixture into package");

    let launch = PluginLaunch::new(
        "example-plugin",
        PathBuf::from(&name),
        harness.package_dir.clone(),
        harness.data_dir.clone(),
    );
    let session = PluginSession::with_timeouts(launch, TEST_REQUEST_TIMEOUT, TEST_STOP_GRACE);

    let view = session
        .ui()
        .await
        .expect("a bare relative executable resolves inside the package dir");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    let starts = harness.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(
        canonical(Path::new(starts[0]["cwd"].as_str().expect("cwd string"))),
        canonical(&harness.package_dir)
    );
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn stop_terminates_a_plugin_that_ignores_stdin_eof() {
    let harness = Harness::new("example-plugin");
    harness.write_mode("ignore-eof");
    let stop_grace = Duration::from_millis(150);
    let session = harness.session_with_timeouts(TEST_REQUEST_TIMEOUT, stop_grace);
    session.ui().await.expect("ui");
    let pid = harness.start_pids()[0];

    let started = Instant::now();
    session.stop().await.expect("forced stop");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= stop_grace,
        "the plugin got its grace before being terminated: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the forced stop is bounded: {elapsed:?}"
    );
    wait_until_exited(pid).await;
    assert_eq!(
        harness.starts().len(),
        1,
        "the forced stop does not restart"
    );
}

#[tokio::test]
async fn stop_kills_a_plugin_that_ignores_stdin_eof_and_sigterm() {
    let harness = Harness::new("example-plugin");
    harness.write_mode("ignore-eof ignore-term");
    let stop_grace = Duration::from_millis(120);
    let session = harness.session_with_timeouts(TEST_REQUEST_TIMEOUT, stop_grace);
    session.ui().await.expect("ui");
    let pid = harness.start_pids()[0];

    let started = Instant::now();
    session.stop().await.expect("hard stop");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= stop_grace,
        "the plugin got its grace before being killed: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the hard stop is bounded: {elapsed:?}"
    );
    wait_until_exited(pid).await;
    assert_eq!(harness.starts().len(), 1, "the hard stop does not restart");
}

#[tokio::test]
async fn plugin_chatty_stderr_does_not_block_or_corrupt_the_protocol() {
    let harness = Harness::new("example-plugin");
    harness.write_mode("chatty-stderr");
    let session = harness.session();

    let view = session.ui().await.expect("ui despite chatty stderr");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    assert_eq!(harness.starts().len(), 1);
    assert_eq!(harness.requests().len(), 1);
    session.stop().await.expect("stop");
}

#[tokio::test]
async fn plugin_missing_executable_is_reported_without_starting_a_process() {
    let harness = Harness::new("example-plugin");
    let missing = harness.package_dir.join("no-such-executable");
    let launch = PluginLaunch::new(
        "example-plugin",
        missing,
        harness.package_dir.clone(),
        harness.data_dir.clone(),
    );
    let session =
        PluginSession::with_timeouts(launch, TEST_REQUEST_TIMEOUT, Duration::from_millis(100));

    let err = session
        .ui()
        .await
        .expect_err("missing executable must fail");
    assert!(err.message().contains("could not start"), "{err}");
    assert!(err.message().contains("example-plugin"), "{err}");
    assert!(harness.starts().is_empty());
    session.stop().await.expect("stop after a failed spawn");
}

#[tokio::test]
async fn retiring_a_session_stops_its_process_and_retires_every_clone() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();
    let clone = session.clone();
    session.ui().await.expect("ui");
    let pid = harness.start_pids()[0];

    session.retire().await.expect("retire");
    assert!(session.is_retired());
    assert!(clone.is_retired());
    let err = clone
        .ui()
        .await
        .expect_err("a retired clone must not respawn the process");
    assert!(err.message().contains("retired"), "{err}");
    assert_eq!(
        harness.starts().len(),
        1,
        "the retired clone started no second process"
    );
    assert_eq!(harness.requests().len(), 1);
    wait_until_exited(pid).await;
    session.stop().await.expect("retire is idempotent");
}

#[tokio::test]
async fn retiring_a_session_before_any_request_never_starts_a_process() {
    let harness = Harness::new("example-plugin");
    let session = harness.session();
    let clone = session.clone();

    session.retire().await.expect("retire without a process");
    assert!(clone.is_retired());
    let err = clone
        .invoke("start")
        .await
        .expect_err("a retired session rejects every request");
    assert!(err.message().contains("retired"), "{err}");
    let err = session
        .open_window()
        .await
        .expect_err("a retired session rejects open_window");
    assert!(err.message().contains("retired"), "{err}");
    assert!(harness.starts().is_empty());
    assert!(!harness.data_dir.exists());
}

#[tokio::test]
async fn replacing_a_session_waits_for_the_old_process_to_stop() {
    let harness = Harness::new("example-plugin");
    harness.write_mode("ignore-eof");
    let stop_grace = Duration::from_millis(150);
    let old = harness.session_with_timeouts(TEST_REQUEST_TIMEOUT, stop_grace);
    old.ui().await.expect("old ui");
    let old_pid = harness.start_pids()[0];

    let new = PluginSession::replacing(harness.launch.clone(), old.clone());
    assert!(
        old.is_retired(),
        "replacing retires the old session at once"
    );
    let err = old
        .ui()
        .await
        .expect_err("the replaced session never serves another request");
    assert!(err.message().contains("retired"), "{err}");
    assert_eq!(harness.starts().len(), 1);

    let started = Instant::now();
    let view = new.ui().await.expect("the replacement answers ui");
    assert_eq!(view["blocks"][0]["label"], "fixture idle");
    assert!(
        started.elapsed() >= stop_grace,
        "the replacement waited for the old process's grace: {:?}",
        started.elapsed()
    );
    assert_eq!(
        harness.starts().len(),
        2,
        "the replacement started exactly one process"
    );
    assert!(
        !process_alive(old_pid),
        "the old process was stopped before the replacement started"
    );
    new.stop().await.expect("stop the replacement");
    wait_until_exited(old_pid).await;
}
