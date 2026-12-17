//! One-shot CLI runner for every spawned child (git, gh, opencode): spawn
//! with drained pipes, bound the run with a timeout, let the UI stop it with a
//! cancel flag, optionally cap the captured output, and stop the child's
//! whole process tree when a timeout or cancel fires. A stop asks nicely
//! first (SIGTERM / `taskkill /T`), waits [`TERMINATE_GRACE`], then uses the
//! hard tree kill, so a git write can clean up its index lock instead of
//! being SIGKILLed mid-write. Spawn failures propagate as `Err` so callers
//! can keep their per-service "CLI unavailable" handling.

use std::collections::VecDeque;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// How long a stopped child gets to exit after the graceful signal before its
/// process tree is killed outright.
const TERMINATE_GRACE: Duration = Duration::from_secs(2);

/// Bound on draining pipes and reaping a stopped/exited child.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(3);

/// Launchers (a terminal, the file manager, a sibling app) hand off a process
/// this one does not own; nobody waits for it, so on Unix it stays a zombie
/// until this process exits. `spawn_detached` reaps it on a detached thread.
pub trait DetachedSpawn {
    /// Spawn with the configured stdio/env and reap the child in the
    /// background; only the spawn failure is reported.
    fn spawn_detached(&mut self) -> std::io::Result<()>;
}

impl DetachedSpawn for std::process::Command {
    fn spawn_detached(&mut self) -> std::io::Result<()> {
        let mut child = self.spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// Set by Electron hosts (VS Code & forks) that the app may have been launched
/// from; it leaks into every child and turns Electron-packaged CLIs into bare
/// Node processes.
pub const ELECTRON_RUN_AS_NODE: &str = "ELECTRON_RUN_AS_NODE";

/// Suppresses the console window a GUI-spawned child would otherwise open on
/// Windows: the release exe is GUI-subsystem, so it has no console to hand
/// down and Windows creates one for every console-subsystem child. Every spawn
/// in this crate goes through here — a background read that flips a console is
/// exactly the bug this exists to prevent, so this is the one definition.
pub fn hide_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

/// A one-way stop request for a running child: the UI flips it, the runner
/// terminates the process tree (gracefully first) and reports the run as
/// cancelled. Used by the clone so a large transfer has no wall-clock cap but
/// can still be stopped.
#[derive(Clone, Debug, Default)]
pub struct CancelFlag(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputWindow {
    /// Keep the first `max_output_bytes` bytes. Reaching the cap on stdout
    /// kills the tree and completes with the head (existing contract); stderr
    /// keeps its head too, without killing the child.
    #[default]
    Head,
    /// Keep the last `max_output_bytes` bytes and drain the rest without
    /// stopping the child. `truncated` says earlier stdout bytes were dropped.
    Tail,
}

#[derive(Default)]
pub struct ProcessRunOptions<'a> {
    pub file_name: &'a str,
    pub args: &'a [String],
    pub working_dir: Option<&'a std::path::Path>,
    pub timeout: Option<Duration>,
    /// A user stop request: the flag flips, the tree is stopped (gracefully
    /// first), and the result reports `cancelled` instead of a failure.
    pub cancel: Option<CancelFlag>,
    /// Gives CLIs that read piped stdin an instant EOF instead of a hang.
    pub close_stdin: bool,
    /// Removes ELECTRON_RUN_AS_NODE from the child's environment.
    pub strip_electron_variable: bool,
    /// Output memory cap in bytes for stdout and stderr, kept according to
    /// [`output_window`](Self::output_window). In the default `Head` mode
    /// reaching the cap on stdout kills the tree and completes with the head
    /// (`truncated` flags it — the killed exit code is non-zero by contract).
    /// In `Tail` mode only the end is retained and the child keeps running.
    pub max_output_bytes: Option<usize>,
    /// Which end of the capped output [`max_output_bytes`] keeps. Defaults to
    /// the head so existing callers keep their contract.
    pub output_window: OutputWindow,
    /// Environment additions/overrides for the child (GIT_TERMINAL_PROMPT,
    /// GH_PROMPT, …).
    pub environment: Vec<(String, String)>,
}

pub struct ProcessRunResult {
    /// The child's exit code; `None` when it never completed (spawn failure,
    /// timeout or cancel).
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// The cancel flag flipped and the tree was stopped.
    pub cancelled: bool,
    /// The stdout cap was reached (`Head`) or cut earlier bytes off (`Tail`).
    /// For `Head`, the killed tree's exit code is non-zero by contract; for
    /// `Tail`, the output holds the last capped bytes and earlier bytes are
    /// gone.
    pub truncated: bool,
    /// The child exited but something it spawned kept the pipes open past the
    /// drain timeout, so `stdout`/`stderr` may be short. The bytes that did
    /// arrive are kept; callers that parse the output (git's commit hash) must
    /// not read an empty answer as an empty result.
    pub incomplete: bool,
}

impl ProcessRunResult {
    /// True only when the child ran and exited 0.
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0)
    }

    /// True only when the child ran, exited 0, *and* its whole output arrived.
    /// The extra condition is what a caller that parses stdout wants: a
    /// grandchild holding the pipe can hand back half a line (or nothing) for
    /// a run that really succeeded.
    pub fn completed(&self) -> bool {
        self.succeeded() && !self.incomplete
    }
}

/// The read side of one pipe, shared with the drain so a timed-out read still
/// yields what arrived instead of dropping it on the floor. A `Tail` sink
/// keeps only the last `cap` bytes of everything pushed and bounds memory
/// while the pipe keeps draining.
#[derive(Clone, Default)]
struct SharedBytes(std::sync::Arc<std::sync::Mutex<Capture>>);

#[derive(Default)]
struct Capture {
    bytes: VecDeque<u8>,
    tail_cap: Option<usize>,
    /// Whether a tail cap dropped earlier bytes.
    dropped: bool,
}

impl SharedBytes {
    fn tail(cap: usize) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(Capture {
            tail_cap: Some(cap),
            ..Default::default()
        })))
    }

    fn push(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        // a poisoned lock only means another reader panicked mid-read; the
        // bytes already in the buffer are still the best answer available
        if let Ok(mut buffer) = self.0.lock() {
            let Some(cap) = buffer.tail_cap else {
                buffer.bytes.extend(bytes);
                return;
            };
            let total = buffer.bytes.len() + bytes.len();
            if total > cap {
                buffer.dropped = true;
            }
            if bytes.len() >= cap {
                buffer.bytes.clear();
                buffer.bytes.extend(&bytes[bytes.len() - cap..]);
            } else {
                let overflow = total.saturating_sub(cap);
                for _ in 0..overflow {
                    buffer.bytes.pop_front();
                }
                buffer.bytes.extend(bytes);
            }
        }
    }

    fn len(&self) -> usize {
        self.0.lock().map(|buffer| buffer.bytes.len()).unwrap_or(0)
    }

    fn dropped(&self) -> bool {
        self.0.lock().map(|buffer| buffer.dropped).unwrap_or(false)
    }

    /// Take everything captured so far. Called once per pipe, after the read
    /// task either finished or timed out.
    fn take(&self) -> Vec<u8> {
        self.0
            .lock()
            .map(|mut buffer| buffer.bytes.drain(..).collect())
            .unwrap_or_default()
    }
}

/// Whether the stdout cap cut or truncated this run's output. `Head` keeps
/// its existing "cap reached" contract; `Tail` only flags bytes it dropped.
fn stdout_truncated(cap: Option<usize>, window: OutputWindow, sink: &SharedBytes) -> bool {
    match (cap, window) {
        (Some(cap), OutputWindow::Head) => sink.len() >= cap,
        (Some(_), OutputWindow::Tail) => sink.dropped(),
        (None, _) => false,
    }
}

pub async fn run(options: ProcessRunOptions<'_>) -> anyhow::Result<ProcessRunResult> {
    let mut command = Command::new(options.file_name);
    command
        .args(options.args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if options.close_stdin {
            Stdio::null()
        } else {
            Stdio::inherit()
        });
    if let Some(dir) = options.working_dir {
        command.current_dir(dir);
    }
    if options.strip_electron_variable {
        command.env_remove(ELECTRON_RUN_AS_NODE);
    }
    for (name, value) in &options.environment {
        command.env(name, value);
    }
    // Own process group on Unix so a timeout can kill the whole tree with one
    // signal; Windows tree-kill goes through taskkill /T.
    #[cfg(unix)]
    command.process_group(0);
    hide_console(command.as_std_mut());

    let mut child = command.spawn()?;

    let pid = child.id();
    let cap = options.max_output_bytes;
    let window = options.output_window;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    // Each pipe's bytes land in a buffer the drain below shares with the read
    // task. A read task that a grandchild keeps open past the drain timeout is
    // abandoned, not joined — and with the bytes only inside that task they
    // used to be thrown away, so a `git commit` whose hooks left a daemon
    // holding stdout came back with no output (and therefore no hash) after
    // really committing.
    let stdout_bytes = match (cap, window) {
        (Some(cap), OutputWindow::Tail) => SharedBytes::tail(cap),
        _ => SharedBytes::default(),
    };
    let stderr_bytes = match (cap, window) {
        (Some(cap), OutputWindow::Tail) => SharedBytes::tail(cap),
        _ => SharedBytes::default(),
    };
    let stdout_sink = stdout_bytes.clone();
    let stderr_sink = stderr_bytes.clone();

    let stdout_task = tokio::spawn(async move {
        let Some(pipe) = stdout_pipe.as_mut() else {
            return;
        };
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let (Some(cap), OutputWindow::Head) = (cap, window) {
                        let remaining = cap.saturating_sub(stdout_sink.len());
                        stdout_sink.push(&buf[..n.min(remaining)]);
                        if stdout_sink.len() >= cap {
                            // head captured — kill the tree so the pipes EOF and
                            // the exit wait completes
                            kill_tree(pid);
                            break;
                        }
                    } else {
                        stdout_sink.push(&buf[..n]);
                    }
                }
            }
        }
    });
    let stderr_task = tokio::spawn(async move {
        if let Some(pipe) = stderr_pipe.as_mut() {
            let mut buf = [0u8; 8192];
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        match (cap, window) {
                            (Some(cap), OutputWindow::Head) => {
                                // capped like stdout, but never killed for it:
                                // stderr is diagnostic, and the process may
                                // still exit 0. Draining the rest keeps the
                                // child from blocking on a full pipe.
                                let keep = cap.saturating_sub(stderr_sink.len()).min(n);
                                stderr_sink.push(&buf[..keep]);
                            }
                            // Tail mode keeps the end of stderr too, still
                            // draining every chunk so the pipe never blocks.
                            _ => stderr_sink.push(&buf[..n]),
                        }
                    }
                }
            }
        }
    });

    let deadline = options.timeout;
    let cancel = options.cancel.clone();
    let mut timed_out = false;
    let mut cancelled = false;
    let mut exit = if deadline.is_none() && cancel.is_none() {
        Some(child.wait().await?)
    } else {
        tokio::select! {
            status = child.wait() => Some(status?),
            _ = async {
                match deadline {
                    Some(limit) => tokio::time::sleep(limit).await,
                    None => std::future::pending().await,
                }
            } => {
                timed_out = true;
                None
            }
            _ = async {
                match &cancel {
                    // one poll beats a wake-up channel: the UI flips a plain
                    // atomic and the lag is imperceptible next to a clone
                    Some(flag) => {
                        while !flag.is_cancelled() {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                    None => std::future::pending().await,
                }
            } => {
                cancelled = true;
                None
            }
        }
    };

    // A stop that fires in the same tick as the exit must not discard work
    // that already landed: the child's own status wins over the flag.
    if (timed_out || cancelled)
        && let Ok(Some(status)) = child.try_wait()
    {
        timed_out = false;
        cancelled = false;
        exit = Some(status);
    }

    if timed_out || cancelled {
        stop_tree(&mut child, pid).await;
        // the stop closes the pipes; give the tasks a bounded beat to drain
        // whatever the child wrote before it went down
        let _ = tokio::time::timeout(DRAIN_TIMEOUT, stdout_task).await;
        let _ = tokio::time::timeout(DRAIN_TIMEOUT, stderr_task).await;
        let truncated = stdout_truncated(cap, window, &stdout_bytes);
        let stdout = stdout_bytes.take();
        let stderr = stderr_bytes.take();
        return Ok(ProcessRunResult {
            exit_code: None,
            stdout: String::from_utf8_lossy(&stdout).to_string(),
            stderr: String::from_utf8_lossy(&stderr).to_string(),
            timed_out,
            cancelled,
            truncated,
            // a stopped run already says why it did not finish; the flag
            // describes a *successful* run whose pipes outlived it
            incomplete: false,
        });
    }

    // the child exited, but a grandchild that inherited its pipes (a git
    // hook daemon, a credential helper) can keep them open forever — bound
    // the drain like the timeout path does, or the net thread wedges here.
    // A timed-out drain keeps whatever the reader already put in the shared
    // buffer and marks the result `incomplete`: reporting success with no
    // output told a caller that parsed stdout (git's "[branch abc1234]" hash
    // line) that a commit had produced nothing.
    let drained = tokio::time::timeout(DRAIN_TIMEOUT, stdout_task).await;
    let incomplete_stdout = drained.is_err();
    let drained_err = tokio::time::timeout(DRAIN_TIMEOUT, stderr_task).await;
    let incomplete_stderr = drained_err.is_err();
    let truncated = stdout_truncated(cap, window, &stdout_bytes);
    let stdout = stdout_bytes.take();
    let stderr = stderr_bytes.take();
    Ok(ProcessRunResult {
        exit_code: exit.and_then(|s| s.code()),
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        timed_out: false,
        cancelled: false,
        truncated,
        incomplete: incomplete_stdout || incomplete_stderr,
    })
}

/// Stops a child after a timeout or cancel request: ask the whole tree to
/// terminate first, give it [`TERMINATE_GRACE`] to exit cleanly (letting git
/// remove its locks and hooks run their handlers), then kill the tree and reap
/// the child. On Unix any remaining member of the group that ignored SIGTERM
/// is killed too, even when the leader already exited.
async fn stop_tree(child: &mut tokio::process::Child, pid: Option<u32>) {
    terminate_tree(pid);
    match tokio::time::timeout(TERMINATE_GRACE, child.wait()).await {
        Ok(Ok(_status)) => {
            #[cfg(unix)]
            if let Some(pid) = pid
                && process_group_alive(pid)
            {
                // a descendant ignored SIGTERM and may still hold the pipes
                kill_tree(Some(pid));
            }
            // On Windows `taskkill /T` without `/F` is only a graceful
            // request; the leader exiting does not mean its descendants did.
            // Force the tree once the leader is gone, mirroring the Unix
            // process-group check above.
            #[cfg(windows)]
            if let Some(pid) = pid {
                kill_tree(Some(pid));
            }
        }
        _ => {
            // the grace period ran out (or the wait itself failed): finish
            // the whole tree the hard way and reap the child
            kill_tree(pid);
            let _ = tokio::time::timeout(DRAIN_TIMEOUT, child.wait()).await;
        }
    }
}

/// Asks a child's entire process tree to stop gracefully: SIGTERM to the
/// process group on Unix (the spawn made the child its leader), `taskkill /T`
/// without `/F` on Windows. The caller escalates to [`kill_tree`] after
/// [`TERMINATE_GRACE`]; never call this for a successful run.
pub fn terminate_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(unix)]
    {
        // SAFETY: the spawn put the child in its own process group, so the
        // negative pid signals the whole tree; SIGTERM needs no preconditions
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
    }
    #[cfg(windows)]
    {
        // `/T` reaches the descendants; without `/F` this is the graceful
        // request. Console children may refuse it, which the grace-then-kill
        // fallback handles.
        let mut command = std::process::Command::new("taskkill");
        command
            .args(["/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut command);
        let _ = command.status();
    }
}

/// Whether any member of the child's process group is still alive after the
/// leader was reaped (a signal-0 probe; Unix only).
#[cfg(unix)]
fn process_group_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only tests for the group's existence and has no effect
    unsafe { libc::kill(-(pid as i32), 0) == 0 }
}

/// Kills a child's entire process tree: the process group on Unix (the spawn
/// put it in its own group), `taskkill /T /F` on Windows.
pub fn kill_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(unix)]
    {
        // SAFETY: the spawn put the child in its own process group, so the
        // negative pid signals the whole tree; SIGKILL needs no preconditions
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("taskkill");
        command
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut command);
        let _ = command.status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn captures_output_and_exit_code() {
        let result = run(ProcessRunOptions {
            file_name: "echo",
            args: &["hello".to_string()],
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.succeeded());
        assert_eq!(result.stdout.trim(), "hello");
    }

    #[tokio::test]
    async fn timeout_kills_and_reports() {
        let result = run(ProcessRunOptions {
            file_name: "sleep",
            args: &["30".to_string()],
            timeout: Some(Duration::from_millis(300)),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.timed_out);
        assert!(!result.cancelled);
        assert!(!result.succeeded());
    }

    /// The dialog's Cancel is not a failure: the tree dies and the run reports
    /// `cancelled`, so a clone can tell "the user stopped it" from "git failed".
    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_kills_and_reports_cancelled() {
        let cancel = CancelFlag::new();
        let flip = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                cancel.cancel();
            })
        };
        let started = std::time::Instant::now();
        let result = run(ProcessRunOptions {
            file_name: "sleep",
            args: &["30".to_string()],
            cancel: Some(cancel),
            ..Default::default()
        })
        .await
        .unwrap();
        flip.await.unwrap();
        assert!(result.cancelled);
        assert!(!result.timed_out);
        assert!(!result.succeeded());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the kill returns promptly"
        );
    }

    /// stderr is capped too, but a chatty stderr must not kill a process that
    /// is otherwise succeeding (audit B12).
    #[cfg(unix)]
    #[tokio::test]
    async fn caps_stderr_without_killing_the_child() {
        let script = "i=0; while [ $i -lt 3000 ]; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n' >&2; i=$((i+1)); done";
        let args = ["-c".to_string(), script.to_string()];
        let result = run(ProcessRunOptions {
            file_name: "sh",
            args: &args,
            max_output_bytes: Some(4096),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.succeeded(), "stderr chatter is not a failure");
        assert_eq!(result.stderr.len(), 4096, "stderr honors the cap");
        assert!(result.stdout.is_empty());
    }

    #[tokio::test]
    async fn cap_kills_chatty_child() {
        let result = run(ProcessRunOptions {
            file_name: "yes",
            args: &["x".to_string()],
            max_output_bytes: Some(4096),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.truncated);
        assert_eq!(result.stdout.len(), 4096);
    }

    /// A grandchild that inherited stdout keeps the pipe open after the child
    /// exits. The drain is bounded, so the run returns — but it must keep the
    /// bytes that arrived and say the answer is short. Before the shared
    /// buffer, this path returned `Vec::new()` and a `git commit` that
    /// succeeded came back with no hash.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_grandchild_holding_stdout_keeps_the_output_and_flags_it() {
        // the shell prints the line, backgrounds a sleeper that inherits the
        // pipe, and exits: the child is gone, the pipe is not
        let script = "printf '[main abc1234] done\\n'; sleep 30 & exit 0";
        let args = ["-c".to_string(), script.to_string()];
        let started = std::time::Instant::now();
        let result = run(ProcessRunOptions {
            file_name: "sh",
            args: &args,
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the drain is bounded even with the pipe held open"
        );
        assert!(result.succeeded(), "the child itself exited 0");
        assert_eq!(
            result.stdout.trim(),
            "[main abc1234] done",
            "the bytes that arrived are kept, not discarded"
        );
        assert!(result.incomplete, "the result says its output may be short");
        assert!(
            !result.completed(),
            "a caller that parses stdout must not treat it as whole"
        );
    }

    /// The ordinary path is whole: nothing held the pipe, so `incomplete`
    /// stays false and `completed()` is the plain success test.
    #[tokio::test]
    async fn an_ordinary_run_is_complete() {
        let result = run(ProcessRunOptions {
            file_name: "echo",
            args: &["whole".to_string()],
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.completed(), "no held pipe means a whole answer");
        assert!(!result.incomplete);
        assert_eq!(result.stdout.trim(), "whole");
    }

    #[cfg(unix)]
    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ws-process-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A timeout asks first: SIGTERM lets the child run its handler (git
    /// removes its lock) within the grace period, and the diagnostic it wrote
    /// before stopping is still reported instead of being discarded.
    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_sends_sigterm_first_and_keeps_stderr() {
        let dir = scratch_dir("graceful");
        let marker = dir.join("graceful");
        let script = "trap 'printf graceful > \"$1\"; exit 0' TERM; \
                      printf 'fatal: index write stalled\\n' >&2; sleep 30";
        let args = [
            "-c".to_string(),
            script.to_string(),
            "sh".to_string(),
            marker.display().to_string(),
        ];
        let result = run(ProcessRunOptions {
            file_name: "sh",
            args: &args,
            timeout: Some(Duration::from_secs(1)),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.timed_out);
        assert!(!result.cancelled);
        assert!(!result.succeeded());
        assert_eq!(result.exit_code, None);
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap_or_default(),
            "graceful",
            "the SIGTERM handler ran before any escalation"
        );
        assert!(
            result.stderr.contains("fatal: index write stalled"),
            "stderr survived the stop: {:?}",
            result.stderr
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A child that ignores SIGTERM is still killed after the grace period,
    /// the run reports `timed_out`, and the leader is reaped (no zombie).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_child_ignoring_sigterm_is_killed_after_the_grace_period() {
        let dir = scratch_dir("escalate");
        let pid_file = dir.join("pid");
        let script = format!(
            "trap '' TERM; echo $$ > \"{}\"; while :; do sleep 0.2; done",
            pid_file.display()
        );
        let args = ["-c".to_string(), script];
        let started = std::time::Instant::now();
        let result = run(ProcessRunOptions {
            file_name: "sh",
            args: &args,
            timeout: Some(Duration::from_secs(1)),
            ..Default::default()
        })
        .await
        .unwrap();
        let elapsed = started.elapsed();
        assert!(result.timed_out);
        assert!(!result.succeeded());
        assert!(
            elapsed >= TERMINATE_GRACE,
            "waited the grace period before killing: {elapsed:?}"
        );
        assert!(
            elapsed < TERMINATE_GRACE + Duration::from_secs(5),
            "escalation is bounded: {elapsed:?}"
        );
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("the child wrote its pid")
            .trim()
            .parse()
            .unwrap();
        // SAFETY: signal 0 only checks whether the (reaped) pid still exists
        let alive = unsafe { libc::kill(pid, 0) == 0 };
        assert!(!alive, "the killed leader was reaped, not left a zombie");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cancel goes through the same graceful path and still reports
    /// `cancelled` (not `timed_out`), with the stderr written before the stop.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_stops_gracefully_and_keeps_stderr() {
        let cancel = CancelFlag::new();
        let script = "printf 'fatal: write interrupted\\n' >&2; exec sleep 30";
        let args = ["-c".to_string(), script.to_string()];
        let flip = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                cancel.cancel();
            })
        };
        let started = std::time::Instant::now();
        let result = run(ProcessRunOptions {
            file_name: "sh",
            args: &args,
            cancel: Some(cancel),
            ..Default::default()
        })
        .await
        .unwrap();
        flip.await.unwrap();
        assert!(result.cancelled);
        assert!(!result.timed_out);
        assert!(!result.succeeded());
        assert!(
            result.stderr.contains("fatal: write interrupted"),
            "stderr survived cancel: {:?}",
            result.stderr
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the graceful stop returns promptly"
        );
    }

    /// Tail mode keeps only the end of a larger output, drains the rest
    /// without killing the child, and marks the result truncated.
    #[cfg(unix)]
    #[tokio::test]
    async fn tail_mode_keeps_the_last_bytes_and_drains_the_rest() {
        let script = "i=0; while [ $i -lt 100 ]; do printf '0123456789'; i=$((i+1)); done";
        let args = ["-c".to_string(), script.to_string()];
        let result = run(ProcessRunOptions {
            file_name: "sh",
            args: &args,
            max_output_bytes: Some(100),
            output_window: OutputWindow::Tail,
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.succeeded(), "the child ran to completion");
        assert!(result.truncated, "earlier bytes were dropped");
        assert!(!result.incomplete);
        assert_eq!(result.stdout.len(), 100);
        assert_eq!(result.stdout, "0123456789".repeat(10));
    }

    /// Tail mode never kills a child and does not call an output that fits
    /// the cap (even exactly) truncated.
    #[cfg(unix)]
    #[tokio::test]
    async fn tail_mode_keeps_an_exact_cap_whole() {
        let script = "printf '0123456789'";
        let args = ["-c".to_string(), script.to_string()];
        let result = run(ProcessRunOptions {
            file_name: "sh",
            args: &args,
            max_output_bytes: Some(10),
            output_window: OutputWindow::Tail,
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.succeeded());
        assert!(!result.truncated);
        assert_eq!(result.stdout, "0123456789");
    }
}
