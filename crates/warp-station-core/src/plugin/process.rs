//! Plugin process sessions: lazy spawn, NDJSON stdio protocol and clean stop.
//!
//! A [`PluginSession`] owns at most one child process for one plugin id.
//! Creating the session spawns nothing; the first [`ui`], [`invoke`] or
//! [`open_window`] request starts the process. Requests are serialized through
//! the session, so concurrent callers share the one process and every request
//! is matched to its response id. A process that exits unexpectedly or breaks
//! the protocol is never restarted in the background: the failed request
//! reports a [`PluginError`], and a later request starts a fresh process. There
//! is no automatic restart loop; [`stop`] closes stdin, gives the plugin a
//! short grace period to exit, then terminates and reaps it. [`retire`]
//! additionally marks the session (and every clone) permanently closed, so a
//! clone held across a disable, removal or upgrade can never respawn a leaked
//! process. A session created with [`replacing`] waits for its predecessor's
//! stop before starting a process, so old and new versions never overlap.
//!
//! stdout is protocol-only. stderr is drained into tracing logs so a chatty
//! plugin cannot block on a full pipe or corrupt a frame.
//!
//! [`ui`]: PluginSession::ui
//! [`invoke`]: PluginSession::invoke
//! [`open_window`]: PluginSession::open_window
//! [`stop`]: PluginSession::stop
//! [`retire`]: PluginSession::retire
//! [`replacing`]: PluginSession::replacing

use crate::plugin::PluginError;
use crate::process::{hide_console, kill_tree, terminate_tree};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

/// Default bound on waiting for one plugin response.
pub const PLUGIN_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Default grace a stopping plugin gets after stdin closes, and again after a
/// graceful terminate request.
pub const PLUGIN_STOP_GRACE: Duration = Duration::from_secs(2);

/// Env var names every launched plugin receives.
const ENV_PLUGIN_ID: &str = "WARP_STATION_PLUGIN_ID";
const ENV_PLUGIN_DIR: &str = "WARP_STATION_PLUGIN_DIR";
const ENV_PLUGIN_DATA_DIR: &str = "WARP_STATION_PLUGIN_DATA_DIR";

/// How long the stderr logger gets to finish after the child exits.
const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(250);

/// Longest response line accepted from a plugin, in bytes. A longer line fails
/// the exchange and tears the process down instead of letting a plugin grow
/// the host's response buffer without bound.
const MAX_RESPONSE_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Everything needed to launch one installed plugin package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginLaunch {
    /// The manifest's plugin id, passed as `WARP_STATION_PLUGIN_ID`.
    pub plugin_id: String,
    /// The executable inside the installed package. A relative path is
    /// resolved against [`package_dir`](Self::package_dir) at launch, so it
    /// never depends on the parent process's working directory.
    pub executable: PathBuf,
    /// The installed package directory; the child's working directory.
    pub package_dir: PathBuf,
    /// The plugin's private data directory; created before launch.
    pub data_dir: PathBuf,
}

impl PluginLaunch {
    /// Build launch information from the installed plugin's id, executable,
    /// package directory and data directory.
    pub fn new(
        plugin_id: impl Into<String>,
        executable: impl Into<PathBuf>,
        package_dir: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            executable: executable.into(),
            package_dir: package_dir.into(),
            data_dir: data_dir.into(),
        }
    }
}

/// One plugin's process session.
///
/// Clones share the same process and request queue, so hold one session per
/// plugin id. Nothing starts until the first request. Results are raw
/// [`serde_json::Value`]s; parsing a view as [`crate::plugin::PluginView`]
/// belongs to the UI that renders it.
#[derive(Clone)]
pub struct PluginSession {
    inner: Arc<SessionInner>,
}

struct SessionInner {
    launch: PluginLaunch,
    request_timeout: Duration,
    stop_grace: Duration,
    /// Permanently closed: no clone may start or reuse a process.
    retired: AtomicBool,
    state: Mutex<SessionState>,
}

struct SessionState {
    process: Option<PluginProcess>,
    next_id: u64,
    /// The previous session for this plugin id. Its process must be fully
    /// stopped before this session starts one.
    predecessor: Option<PluginSession>,
}

struct PluginProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_task: Option<JoinHandle<()>>,
    pid: Option<u32>,
}

#[derive(Serialize)]
struct RequestFrame<'a> {
    id: u64,
    method: &'a str,
    params: Value,
}

#[derive(Deserialize)]
struct ResponseFrame {
    id: u64,
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<String>,
}

/// A failed exchange and whether the process is still usable afterwards.
enum Failure {
    /// The plugin answered with an application error; the stream is in sync.
    Reported(PluginError),
    /// The exchange failed, so the process is torn down.
    Broken(PluginError),
}

impl PluginSession {
    /// Create a session for one plugin. Nothing is spawned until the first
    /// `ui`, `invoke` or `open_window` request.
    pub fn new(launch: PluginLaunch) -> Self {
        Self::with_timeouts(launch, PLUGIN_REQUEST_TIMEOUT, PLUGIN_STOP_GRACE)
    }

    /// Create a session with explicit timeouts: the per-request response bound
    /// and the grace a stopping child gets after stdin closes (and again after
    /// a graceful terminate request).
    pub fn with_timeouts(
        launch: PluginLaunch,
        request_timeout: Duration,
        stop_grace: Duration,
    ) -> Self {
        Self::build(launch, request_timeout, stop_grace, None)
    }

    /// Create a session that replaces `previous` for the same plugin id.
    ///
    /// The previous session is retired immediately: its clones fail requests
    /// from now on. Before this session starts a process it waits for the
    /// previous process to finish stopping, so an upgrade cannot overlap the
    /// old and new plugin processes.
    pub fn replacing(launch: PluginLaunch, previous: PluginSession) -> Self {
        previous.close();
        Self::build(
            launch,
            PLUGIN_REQUEST_TIMEOUT,
            PLUGIN_STOP_GRACE,
            Some(previous),
        )
    }

    fn build(
        launch: PluginLaunch,
        request_timeout: Duration,
        stop_grace: Duration,
        predecessor: Option<PluginSession>,
    ) -> Self {
        Self {
            inner: Arc::new(SessionInner {
                launch,
                request_timeout,
                stop_grace,
                retired: AtomicBool::new(false),
                state: Mutex::new(SessionState {
                    process: None,
                    next_id: 1,
                    predecessor,
                }),
            }),
        }
    }

    /// The plugin id this session belongs to.
    pub fn plugin_id(&self) -> &str {
        &self.inner.launch.plugin_id
    }

    /// Whether the session has been retired: every future request on any clone
    /// fails and no process is started.
    pub fn is_retired(&self) -> bool {
        self.inner.retired.load(Ordering::SeqCst)
    }

    /// Mark the session retired without waiting for the running process to
    /// stop. No queued or stale clone can start or reuse a process afterwards;
    /// [`retire`](Self::retire) is the awaited form that also stops the
    /// process. Prefer [`retire`](Self::retire) unless the caller must
    /// invalidate clones synchronously and track the stop separately.
    pub fn close(&self) {
        self.inner.retired.store(true, Ordering::SeqCst);
    }

    /// Retire the session and stop its process, if any: mark every clone
    /// closed synchronously, then close stdin, wait for the plugin to exit and
    /// terminate and reap it after the grace period. Idempotent; a retired
    /// session never starts another process.
    pub async fn retire(&self) -> Result<(), PluginError> {
        self.close();
        let previous = {
            let mut state = self.inner.state.lock().await;
            state.predecessor.take()
        };
        if let Some(previous) = previous {
            // The chain of replaced sessions is finite at runtime, but the
            // compiler needs an indirection for the recursive async call.
            Box::pin(previous.retire()).await?;
        }
        self.stop().await
    }

    /// Request the plugin's current declarative view, `{"blocks": [...]}`.
    pub async fn ui(&self) -> Result<Value, PluginError> {
        self.request("ui", serde_json::json!({})).await
    }

    /// Ask the plugin to run `action` and return its updated view.
    pub async fn invoke(&self, action: &str) -> Result<Value, PluginError> {
        self.request("invoke", serde_json::json!({ "action": action }))
            .await
    }

    /// Ask the plugin to show or raise its own window. V1 answers `{}`.
    pub async fn open_window(&self) -> Result<Value, PluginError> {
        self.request("open_window", serde_json::json!({})).await
    }

    /// Stop the plugin process, if any: close stdin, wait briefly for the
    /// plugin to exit, then terminate and reap it. Idempotent, and never
    /// restarts the process; a later request starts a fresh one.
    pub async fn stop(&self) -> Result<(), PluginError> {
        let mut state = self.inner.state.lock().await;
        if let Some(process) = state.process.take() {
            process
                .shutdown(&self.inner.launch.plugin_id, self.inner.stop_grace)
                .await?;
        }
        Ok(())
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, PluginError> {
        let mut state = self.inner.state.lock().await;
        self.ensure_not_retired()?;
        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);

        self.ensure_process(&mut state).await?;
        self.ensure_not_retired()?;

        let outcome = match state.process.as_mut() {
            Some(process) => self.exchange(process, id, method, params).await,
            None => Err(Failure::Broken(PluginError::new(format!(
                "plugin '{}' has no running process for request {id}",
                self.inner.launch.plugin_id
            )))),
        };
        match outcome {
            Ok(result) => Ok(result),
            Err(Failure::Reported(error)) => Err(error),
            Err(Failure::Broken(error)) => {
                if let Some(process) = state.process.take()
                    && let Err(stop_error) = process
                        .shutdown(&self.inner.launch.plugin_id, self.inner.stop_grace)
                        .await
                {
                    tracing::warn!(
                        "plugin '{}': clean-up after request {id} failed: {stop_error}",
                        self.inner.launch.plugin_id
                    );
                }
                Err(error)
            }
        }
    }

    /// Make sure a live process is available, starting one if needed. An
    /// exited process is reaped and replaced only when a request needs it.
    async fn ensure_process(&self, state: &mut SessionState) -> Result<(), PluginError> {
        if let Some(previous) = state.predecessor.take() {
            let plugin_id = previous.plugin_id().to_string();
            if let Err(error) = previous.retire().await {
                state.predecessor = Some(previous);
                return Err(PluginError::new(format!(
                    "plugin '{plugin_id}' could not be stopped before its replacement started: {error}"
                )));
            }
            self.ensure_not_retired()?;
        }
        self.ensure_not_retired()?;
        let liveness = match state.process.as_mut() {
            Some(process) => process.child.try_wait(),
            None => {
                self.ensure_not_retired()?;
                let process = self.spawn().await?;
                state.process = Some(process);
                return Ok(());
            }
        };
        match liveness {
            Ok(None) => {
                self.ensure_not_retired()?;
                return Ok(());
            }
            Ok(Some(_status)) => {
                if let Some(process) = state.process.take() {
                    process.retire().await;
                }
            }
            Err(err) => {
                let message = format!(
                    "plugin '{}' could not be checked before a request: {err}",
                    self.inner.launch.plugin_id
                );
                if let Some(process) = state.process.take() {
                    process.retire().await;
                }
                return Err(PluginError::new(message));
            }
        }
        self.ensure_not_retired()?;
        let process = self.spawn().await?;
        state.process = Some(process);
        Ok(())
    }

    fn ensure_not_retired(&self) -> Result<(), PluginError> {
        if self.is_retired() {
            return Err(PluginError::new(format!(
                "plugin '{}' session has been retired",
                self.inner.launch.plugin_id
            )));
        }
        Ok(())
    }

    async fn spawn(&self) -> Result<PluginProcess, PluginError> {
        let launch = &self.inner.launch;
        let executable = resolve_executable(launch)?;
        std::fs::create_dir_all(&launch.data_dir).map_err(|err| {
            PluginError::new(format!(
                "plugin '{}' data directory {} could not be created: {err}",
                launch.plugin_id,
                launch.data_dir.display()
            ))
        })?;

        let mut command = Command::new(&executable);
        command
            .current_dir(&launch.package_dir)
            .env(ENV_PLUGIN_ID, &launch.plugin_id)
            .env(ENV_PLUGIN_DIR, &launch.package_dir)
            .env(ENV_PLUGIN_DATA_DIR, &launch.data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Own process group on Unix so a hard stop can reach the plugin's
        // descendants too; Windows uses taskkill /T.
        #[cfg(unix)]
        command.process_group(0);
        hide_console(command.as_std_mut());

        let mut child = command.spawn().map_err(|err| {
            PluginError::new(format!(
                "plugin '{}' could not start {} in {}: {err}",
                launch.plugin_id,
                executable.display(),
                launch.package_dir.display()
            ))
        })?;

        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            // Pipes were requested above; this is cleanup if the child somehow
            // started without them.
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(PluginError::new(format!(
                "plugin '{}' started without piped stdio",
                launch.plugin_id
            )));
        };

        let stderr_id = launch.plugin_id.clone();
        let stderr_task = tokio::spawn(async move { log_stderr(stderr_id, stderr).await });

        Ok(PluginProcess {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_task: Some(stderr_task),
            pid,
        })
    }

    async fn exchange(
        &self,
        process: &mut PluginProcess,
        id: u64,
        method: &str,
        params: Value,
    ) -> Result<Value, Failure> {
        let plugin_id = &self.inner.launch.plugin_id;
        let frame = RequestFrame { id, method, params };
        let mut line = serde_json::to_vec(&frame).map_err(|err| {
            Failure::Broken(PluginError::new(format!(
                "plugin '{plugin_id}' request {id} could not be encoded: {err}"
            )))
        })?;
        line.push(b'\n');

        let exchange = async {
            let stdin = process.stdin.as_mut().ok_or_else(|| {
                Failure::Broken(PluginError::new(format!(
                    "plugin '{plugin_id}' has no stdin for request {id}"
                )))
            })?;
            stdin.write_all(&line).await.map_err(|err| {
                Failure::Broken(PluginError::new(format!(
                    "plugin '{plugin_id}' could not receive request {id}: {err}"
                )))
            })?;
            stdin.flush().await.map_err(|err| {
                Failure::Broken(PluginError::new(format!(
                    "plugin '{plugin_id}' could not receive request {id}: {err}"
                )))
            })?;

            let mut response = Vec::new();
            loop {
                let (take, complete) = {
                    let available = process.stdout.fill_buf().await.map_err(|err| {
                        Failure::Broken(PluginError::new(format!(
                            "plugin '{plugin_id}' response to request {id} could not be read: {err}"
                        )))
                    })?;
                    if available.is_empty() {
                        break;
                    }
                    let newline = available.iter().position(|&byte| byte == b'\n');
                    let take = newline.map_or(available.len(), |at| at + 1);
                    if response.len().saturating_add(take) > MAX_RESPONSE_LINE_BYTES {
                        return Err(Failure::Broken(PluginError::new(format!(
                            "plugin '{plugin_id}' response to request {id} exceeds the {MAX_RESPONSE_LINE_BYTES} byte line limit"
                        ))));
                    }
                    response.extend_from_slice(&available[..take]);
                    (take, newline.is_some())
                };
                process.stdout.consume(take);
                if complete {
                    break;
                }
            }
            if response.is_empty() {
                let detail = match process.child.try_wait() {
                    Ok(Some(status)) => format!("exited ({status})"),
                    Ok(None) => "closed stdout".to_string(),
                    Err(err) => format!("closed stdout (status check failed: {err})"),
                };
                return Err(Failure::Broken(PluginError::new(format!(
                    "plugin '{plugin_id}' {detail} before answering request {id}"
                ))));
            }
            let response = String::from_utf8(response).map_err(|err| {
                Failure::Broken(PluginError::new(format!(
                    "plugin '{plugin_id}' response to request {id} is not valid UTF-8: {err}"
                )))
            })?;
            let frame: ResponseFrame =
                serde_json::from_str(response.trim_end()).map_err(|err| {
                    Failure::Broken(PluginError::new(format!(
                        "plugin '{plugin_id}' wrote invalid JSON for request {id}: {err}"
                    )))
                })?;
            if frame.id != id {
                return Err(Failure::Broken(PluginError::new(format!(
                    "plugin '{plugin_id}' answered request {id} with id {}",
                    frame.id
                ))));
            }
            if !frame.ok {
                let message = frame.error.ok_or_else(|| {
                    Failure::Broken(PluginError::new(format!(
                        "plugin '{plugin_id}' answered request {id} with ok=false but no error message"
                    )))
                })?;
                return Err(Failure::Reported(PluginError::new(format!(
                    "plugin '{plugin_id}' reported an error: {message}"
                ))));
            }
            frame.result.ok_or_else(|| {
                Failure::Broken(PluginError::new(format!(
                    "plugin '{plugin_id}' answered request {id} without a result"
                )))
            })
        };

        match tokio::time::timeout(self.inner.request_timeout, exchange).await {
            Ok(outcome) => outcome,
            Err(_) => Err(Failure::Broken(PluginError::new(format!(
                "plugin '{plugin_id}' timed out waiting for request {id} after {:?}",
                self.inner.request_timeout
            )))),
        }
    }
}

impl PluginProcess {
    /// Reap a child that already exited, clean up its process group and let its
    /// stderr logger finish.
    async fn retire(mut self) {
        drop(self.stdin.take());
        kill_remaining_group(self.pid);
        self.finish_stderr().await;
    }

    /// Close stdin, wait for a clean exit, then terminate and reap a plugin
    /// that does not exit on its own.
    async fn shutdown(mut self, plugin_id: &str, grace: Duration) -> Result<(), PluginError> {
        drop(self.stdin.take());
        let pid = self.pid;

        let exited = match tokio::time::timeout(grace, self.child.wait()).await {
            Ok(Ok(_status)) => true,
            Ok(Err(err)) => {
                self.finish_stderr().await;
                return Err(PluginError::new(format!(
                    "plugin '{plugin_id}' could not be reaped: {err}"
                )));
            }
            Err(_) => false,
        };
        if !exited {
            terminate_tree(pid);
            let stopped = match tokio::time::timeout(grace, self.child.wait()).await {
                Ok(Ok(_status)) => true,
                Ok(Err(err)) => {
                    self.finish_stderr().await;
                    return Err(PluginError::new(format!(
                        "plugin '{plugin_id}' could not be reaped after terminate: {err}"
                    )));
                }
                Err(_) => false,
            };
            if !stopped {
                kill_tree(pid);
                match tokio::time::timeout(grace, self.child.wait()).await {
                    Ok(Ok(_status)) => {}
                    Ok(Err(err)) => {
                        self.finish_stderr().await;
                        return Err(PluginError::new(format!(
                            "plugin '{plugin_id}' could not be reaped after kill: {err}"
                        )));
                    }
                    Err(_) => {
                        self.finish_stderr().await;
                        return Err(PluginError::new(format!(
                            "plugin '{plugin_id}' did not exit after being killed"
                        )));
                    }
                }
            }
        }

        kill_remaining_group(pid);
        self.finish_stderr().await;
        Ok(())
    }

    async fn finish_stderr(&mut self) {
        let Some(mut task) = self.stderr_task.take() else {
            return;
        };
        if tokio::time::timeout(STDERR_DRAIN_GRACE, &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
}

/// Resolve a relative `PluginLaunch.executable` against the package directory.
///
/// Windows resolves a relative program name against the parent's working
/// directory rather than the child's, so resolving here keeps both platforms
/// on the installed package. An absolute executable is used as given.
fn resolve_executable(launch: &PluginLaunch) -> Result<PathBuf, PluginError> {
    if launch.executable.is_absolute() {
        return Ok(launch.executable.clone());
    }
    let package_dir = std::path::absolute(&launch.package_dir).map_err(|err| {
        PluginError::new(format!(
            "plugin '{}' package directory {} could not be resolved: {err}",
            launch.plugin_id,
            launch.package_dir.display()
        ))
    })?;
    Ok(package_dir.join(&launch.executable))
}

/// Reap any descendants the plugin left behind in its own process group.
fn kill_remaining_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid
        && process_group_alive(pid)
    {
        kill_tree(Some(pid));
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        kill_tree(Some(pid));
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

/// Whether any member of the child's process group is still alive.
#[cfg(unix)]
fn process_group_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only tests whether the process group exists and has no
    // effect on it.
    unsafe { libc::kill(-(pid as i32), 0) == 0 }
}

/// Drain plugin stderr into tracing logs. Chunked so a plugin cannot make the
/// host buffer an unbounded line.
async fn log_stderr(plugin_id: String, mut stderr: ChildStderr) {
    let mut buffer = [0_u8; 4096];
    loop {
        match stderr.read(&mut buffer).await {
            Ok(0) => break,
            Ok(read) => {
                let text = String::from_utf8_lossy(&buffer[..read]);
                let text = text.trim_end();
                if !text.is_empty() {
                    tracing::info!("plugin {plugin_id} stderr: {text}");
                }
            }
            Err(err) => {
                tracing::debug!("plugin {plugin_id} stderr read stopped: {err}");
                break;
            }
        }
    }
}
