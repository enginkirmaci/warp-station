//! The `dotnet` command layer behind a small injectable trait, plus the
//! interruptible stop signal the worker threads share.
//!
//! The real runner spawns `dotnet` with stdin closed, captures stdout and
//! stderr and enforces an overall timeout (killing the child on timeout or
//! when the stop signal fires). Tests inject a fake runner and never invoke a
//! real `dotnet`.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// The overall timeout of one `dotnet` invocation.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// How often the process poll loop wakes to check completion, timeout and
/// cancellation.
const POLL_SLICE: Duration = Duration::from_millis(10);

/// A cloneable stop flag with a condition variable for interruptible sleeps.
/// `stop` wakes every waiter immediately, so worker threads exit promptly on
/// Stop/shutdown without waiting out a poll or copy delay.
#[derive(Default)]
pub struct StopSignal {
    stopped: Mutex<bool>,
    changed: Condvar,
}

impl StopSignal {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.stopped
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Signals every waiter to stop; idempotent.
    pub fn stop(&self) {
        *self.lock() = true;
        self.changed.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        *self.lock()
    }

    /// Sleeps up to `duration`. Returns `true` when the whole delay elapsed
    /// and `false` when the stop signal interrupted the sleep.
    pub fn sleep(&self, duration: Duration) -> bool {
        let deadline = Instant::now() + duration;
        let mut stopped = self.lock();
        loop {
            if *stopped {
                return false;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return true;
            };
            if remaining.is_zero() {
                return true;
            }
            let (guard, _) = self
                .changed
                .wait_timeout(stopped, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            stopped = guard;
        }
    }
}

/// The captured result of one completed process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
    pub timed_out: bool,
}

/// What one runner call produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandResult {
    /// The process ran to completion (or was killed by the timeout).
    Finished(CommandOutput),
    /// The process could not be spawned or polled.
    Failed(String),
    /// The stop signal interrupted the call; no result is reported.
    Cancelled,
}

/// The injectable command runner.
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
        cancel: &StopSignal,
    ) -> CommandResult;
}

/// The production runner: a real child process with captured output.
pub struct DotnetRunner;

impl CommandRunner for DotnetRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
        cancel: &StopSignal,
    ) -> CommandResult {
        if cancel.is_stopped() {
            return CommandResult::Cancelled;
        }
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => return CommandResult::Failed(err.to_string()),
        };
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_thread = std::thread::spawn(move || read_pipe(stdout_pipe));
        let stderr_thread = std::thread::spawn(move || read_pipe(stderr_pipe));

        let deadline = Instant::now() + timeout;
        let mut timed_out = false;
        let mut cancelled = false;
        let status = loop {
            if cancel.is_stopped() {
                cancelled = true;
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    // A short slice keeps timeout and cancellation responsive;
                    // the stop signal wakes it immediately.
                    cancel.sleep(POLL_SLICE);
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return CommandResult::Failed(err.to_string());
                }
            }
        };
        let stdout = stdout_thread.join().unwrap_or_default();
        let stderr = stderr_thread.join().unwrap_or_default();
        if cancelled {
            return CommandResult::Cancelled;
        }
        match status {
            Some(status) => CommandResult::Finished(CommandOutput {
                stdout,
                stderr,
                success: status.success(),
                timed_out: false,
            }),
            None => CommandResult::Finished(CommandOutput {
                stdout,
                stderr,
                success: false,
                timed_out,
            }),
        }
    }
}

fn read_pipe<R: Read + Send + 'static>(pipe: Option<R>) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut text = String::new();
    let _ = pipe.read_to_string(&mut text);
    text
}

/// Reads the folder from `dotnet nuget locals global-packages --list`
/// output: the line starting with `global-packages:`, trimmed and unquoted.
pub fn parse_global_packages(stdout: &str) -> Option<String> {
    let line = stdout
        .lines()
        .find(|line| line.trim_start().starts_with("global-packages:"))?;
    Some(line.split_once(':')?.1.trim().trim_matches('"').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn parse_global_packages_reads_the_quoted_line() {
        let stdout = "global-packages: \"/users/example/.nuget/packages\"\n\
                      http-cache: /users/example/.local/share/NuGet/v3-cache\n";
        assert_eq!(
            parse_global_packages(stdout).as_deref(),
            Some("/users/example/.nuget/packages")
        );
        assert_eq!(
            parse_global_packages("  global-packages: /tmp/gp  \n").as_deref(),
            Some("/tmp/gp")
        );
        assert_eq!(
            parse_global_packages("global-packages: C:\\Users\\x\\.nuget\\packages").as_deref(),
            Some("C:\\Users\\x\\.nuget\\packages")
        );
        assert_eq!(parse_global_packages("http-cache: /tmp/http\n"), None);
        assert_eq!(parse_global_packages(""), None);
    }

    #[test]
    fn the_stop_signal_interrupts_a_sleep_promptly() {
        let signal = Arc::new(StopSignal::default());
        assert!(
            signal.sleep(Duration::from_millis(5)),
            "an unstopped delay elapses"
        );
        assert!(!signal.is_stopped());

        let deadline = Instant::now();
        signal.stop();
        assert!(signal.is_stopped());
        assert!(
            !signal.sleep(Duration::from_secs(5)),
            "a stopped signal never sleeps through the full delay"
        );
        assert!(deadline.elapsed() < Duration::from_millis(200));
        assert!(!signal.sleep(Duration::ZERO));
    }

    #[test]
    fn stopping_wakes_a_thread_blocked_in_a_long_sleep() {
        let signal = Arc::new(StopSignal::default());
        let waiter = Arc::clone(&signal);
        let handle = std::thread::spawn(move || {
            let started = Instant::now();
            let elapsed_full = waiter.sleep(Duration::from_secs(10));
            (elapsed_full, started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(30));
        signal.stop();
        let (elapsed_full, elapsed) = handle.join().expect("the waiter finishes");
        assert!(!elapsed_full);
        assert!(
            elapsed < Duration::from_secs(2),
            "stop woke the waiter after {elapsed:?}"
        );
    }
}
