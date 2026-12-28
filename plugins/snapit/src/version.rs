//! Asking the installed warp-snapit for its `--version` line.
//!
//! Every suite app answers `--version` as
//! `<name> <version> (<commit>) · <channel>` before it opens a window. The
//! plugin reads the first line under a short deadline, stops the child as soon
//! as that line is complete (or at the deadline), and derives the same
//! `version`, `commit` and `channel` fields the kit's `sibling::version` did.
//! Any missing binary, failed exit or unreadable line is `None`.

use std::io::Read as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long the engine gets to answer `--version`.
pub const VERSION_DEADLINE: Duration = Duration::from_secs(3);

/// The license shown in the page's support line.
pub const LICENSE: &str = "GPL-3.0";

/// The facts a sibling prints for `--version`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionInfo {
    pub version: String,
    pub commit: String,
    pub channel: String,
}

/// The page's support line: the engine's own facts when its binary answers,
/// and a plain statement when it does not.
pub fn line(info: Option<&VersionInfo>) -> String {
    match info {
        Some(facts) => format!(
            "SnapIt {} ({}) · {} · {LICENSE}",
            facts.version, facts.commit, facts.channel
        ),
        None => format!("SnapIt · the engine is not installed · {LICENSE}"),
    }
}

/// Asks `exe` for its version line.
pub fn probe(exe: &Path) -> Option<VersionInfo> {
    probe_with_deadline(exe, VERSION_DEADLINE)
}

fn probe_with_deadline(exe: &Path, deadline: Duration) -> Option<VersionInfo> {
    let mut command = command(exe);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + deadline;
    // Read stdout on its own thread. A descendant that inherits the pipe keeps
    // writing it after the child is gone, so waiting for EOF here would block
    // forever; the thread sends what it reads and this side stops at the
    // deadline.
    let mut pipe = child.stdout.take()?;
    let (sender, reader) = mpsc::channel();
    let _ = std::thread::spawn(move || {
        let mut buffer = [0u8; 1024];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    if sender.send(buffer[..read].to_vec()).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });
    let mut stdout = Vec::new();
    loop {
        // The answer is the line, not the exit: stop the child as soon as a
        // complete line arrives, so a launcher that prints and then keeps
        // running (or opens a window) costs one line, not the deadline.
        match reader.recv_timeout(Duration::from_millis(10)) {
            Ok(bytes) => {
                stdout.extend_from_slice(&bytes);
                if stdout.contains(&b'\n') {
                    stop_child(&mut child);
                    return first_line(&stdout);
                }
            }
            // EOF: the last line may have no terminator, so parse what arrived.
            Err(RecvTimeoutError::Disconnected) => {
                stop_child(&mut child);
                return first_line(&stdout);
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => {}
            Ok(None) => {
                stop_child(&mut child);
                return None;
            }
            Err(_) => {
                stop_child(&mut child);
                return None;
            }
        }
    }
    // The child is gone, so the bytes it wrote are all there is; wait only for
    // its first line, not for the pipe to close.
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match reader.recv_timeout(remaining) {
            Ok(bytes) => {
                stdout.extend_from_slice(&bytes);
                if stdout.contains(&b'\n') {
                    break;
                }
            }
            // EOF: the last line may have no terminator, so parse what arrived.
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                stop_child(&mut child);
                return None;
            }
        }
    }
    first_line(&stdout)
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// The child's first line, parsed.
fn first_line(stdout: &[u8]) -> Option<VersionInfo> {
    let stdout = String::from_utf8_lossy(stdout);
    parse_version_line(stdout.lines().next()?)
}

/// Ports the kit's version-line parser: the version is the first
/// `major.minor.patch` token; the commit is the last `·`-separated segment
/// inside the first parentheses; the channel is the last `·`-separated
/// segment of the line. Missing pieces take the same defaults.
pub fn parse_version_line(line: &str) -> Option<VersionInfo> {
    let version = line.split_whitespace().find(|token| is_version(token))?;
    // The current line carries `(<commit>)`; an older install may still say
    // `(build 42 · <commit>)`, so the commit is the last segment in the parens.
    let commit = line
        .find('(')
        .and_then(|open| {
            let rest = &line[open + 1..];
            let close = rest.find(')')?;
            Some(rest[..close].rsplit('·').next().unwrap_or_default().trim())
        })
        .filter(|commit| !commit.is_empty())
        .unwrap_or("unknown");
    let channel = line
        .rsplit_once('·')
        .map(|(_, channel)| channel.trim())
        .filter(|channel| !channel.is_empty())
        .unwrap_or("dev");
    Some(VersionInfo {
        version: version.to_string(),
        commit: commit.to_string(),
        channel: channel.to_string(),
    })
}

fn is_version(token: &str) -> bool {
    let core = token.split(['-', '+']).next().unwrap_or(token);
    let mut parts = core.split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [major, minor, patch]
        .into_iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn command(binary: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = Command::new(binary);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(binary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::test_support::TempDir;

    fn facts(version: &str, commit: &str, channel: &str) -> Option<VersionInfo> {
        Some(VersionInfo {
            version: version.to_string(),
            commit: commit.to_string(),
            channel: channel.to_string(),
        })
    }

    #[test]
    fn the_version_line_yields_the_engine_facts() {
        assert_eq!(
            parse_version_line("SnapIt 1.2.3 (abc1234) · dev"),
            facts("1.2.3", "abc1234", "dev")
        );
        assert_eq!(
            parse_version_line("warp-snapit 0.1.4 (abc1234) · stable"),
            facts("0.1.4", "abc1234", "stable")
        );
        assert_eq!(
            parse_version_line("SnapIt 1.2.3 (build 42 · abc) · dev"),
            facts("1.2.3", "abc", "dev")
        );
        assert_eq!(
            parse_version_line("SnapIt 1.2.3"),
            facts("1.2.3", "unknown", "dev")
        );
        assert_eq!(
            parse_version_line("SnapIt 1.2.3 (abc) · "),
            facts("1.2.3", "abc", "dev"),
            "an empty channel falls back to dev"
        );
        assert_eq!(parse_version_line("not a version line"), None);
        assert_eq!(parse_version_line("SnapIt 1.2 (abc) · dev"), None);
        assert_eq!(parse_version_line(""), None);
    }

    #[test]
    fn a_version_token_is_three_numeric_parts() {
        assert!(is_version("0.1.51"));
        assert!(is_version("1.2.3-rc.1"));
        assert!(is_version("1.2.3+build"));
        assert!(!is_version("0.1"));
        assert!(!is_version("0.1.x"));
        assert!(!is_version("v0.1.51"));
    }

    #[test]
    fn the_support_line_covers_installed_and_missing_engines() {
        assert_eq!(
            line(Some(&VersionInfo {
                version: "1.2.3".to_string(),
                commit: "abc1234".to_string(),
                channel: "stable".to_string(),
            })),
            "SnapIt 1.2.3 (abc1234) · stable · GPL-3.0"
        );
        assert_eq!(line(None), "SnapIt · the engine is not installed · GPL-3.0");
    }

    #[cfg(unix)]
    fn script(dir: &TempDir, name: &str, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;

        let path = dir.path().join(name);
        std::fs::write(&path, body).expect("write script");
        let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("chmod");
        path
    }

    #[cfg(unix)]
    #[test]
    fn an_installed_script_answers_its_version_line() {
        let dir = TempDir::new("version-probe");
        let path = script(
            &dir,
            "warp-fake",
            "#!/bin/sh\nprintf 'SnapIt 1.2.3 (abc1234) · dev\\n'\n",
        );
        assert_eq!(probe(&path), facts("1.2.3", "abc1234", "dev"));
    }

    #[cfg(unix)]
    #[test]
    fn a_launcher_that_prints_and_keeps_running_is_stopped_after_its_line() {
        let dir = TempDir::new("version-running");
        let path = script(
            &dir,
            "warp-fake",
            "#!/bin/sh\nprintf 'SnapIt 1.2.3 (abc1234) · dev\\n'\nexec sleep 5\n",
        );
        let started = Instant::now();
        assert_eq!(probe(&path), facts("1.2.3", "abc1234", "dev"));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the probe waited for the launcher to exit for {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_holder_after_the_child_exits_does_not_block_the_probe() {
        let dir = TempDir::new("version-pipe");
        // The shell is done at once, but the background sleep inherits stdout
        // and keeps the pipe open: waiting for EOF would take the whole sleep.
        let path = script(
            &dir,
            "warp-fake",
            "#!/bin/sh\nsleep 5 &\nprintf 'SnapIt 1.2.3 (abc1234) · dev\\n'\n",
        );
        let started = Instant::now();
        assert_eq!(probe(&path), facts("1.2.3", "abc1234", "dev"));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the probe waited on the pipe holder for {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_binary_returns_none_at_the_deadline() {
        let dir = TempDir::new("version-timeout");
        let path = script(&dir, "warp-fake", "#!/bin/sh\nexec sleep 5\n");
        let started = Instant::now();
        assert_eq!(probe_with_deadline(&path, Duration::from_millis(100)), None);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the probe did not stop at the deadline: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_the_first_line_counts() {
        let dir = TempDir::new("version-first-line");
        let path = script(
            &dir,
            "warp-fake",
            "#!/bin/sh\nprintf 'not a version line\\nSnapIt 1.2.3 (abc1234) · dev\\n'\n",
        );
        assert_eq!(probe(&path), None);
    }
}
