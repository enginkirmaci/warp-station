//! Test-only plugin process used by `tests/plugin_process.rs`.
//!
//! The integration test compiles this file once with the local `rustc` into a
//! scratch executable and launches it as the plugin process, so no fixture
//! binary ships with the crate and no network or real plugin is involved.
//!
//! The fixture speaks the V1 NDJSON protocol on stdin/stdout, writes its
//! start/environment record and every received request into
//! `WARP_STATION_PLUGIN_DATA_DIR`, and optionally logs to stderr. `invoke`
//! actions `fail`, `hang`, `crash`, `malformed`, `wrong-id` and `oversized`
//! trigger the corresponding protocol failure for the session tests. A
//! `fixture-mode` file in the package directory can contain `ignore-eof`,
//! `ignore-term`, `chatty-stderr`, `spawn-descendant` or `exit-after-reply` to
//! exercise stop, stderr-draining and process-group cleanup behaviour. The
//! one-shot modes `crash-on-ui-once`, `hang-on-ui-once` and `bad-view-once`
//! (and `bad-field-view-once` for an unknown field) fail the first `ui` request
//! of a plugin data folder (tracked by a marker file) and answer normally
//! afterwards, so a Retry can recover without resetting the installed package;
//! `open-window-fail` reports an error for `open_window`. A process started
//! with `--descendant` only sleeps; the plugin leader spawns it to test
//! descendant cleanup.

use std::env;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::Duration;

fn main() {
    if env::args().any(|arg| arg == "--descendant") {
        loop {
            thread::sleep(Duration::from_millis(100));
        }
    }

    let plugin_id = env::var("WARP_STATION_PLUGIN_ID").unwrap_or_default();
    let package_dir = env::var("WARP_STATION_PLUGIN_DIR").unwrap_or_default();
    let data_dir = env::var("WARP_STATION_PLUGIN_DATA_DIR").unwrap_or_default();
    let package = PathBuf::from(&package_dir);
    let data = PathBuf::from(&data_dir);
    let mode = fs::read_to_string(package.join("fixture-mode")).unwrap_or_default();
    let flag = |name: &str| mode.split_whitespace().any(|word| word == name);
    let ignore_eof = flag("ignore-eof");
    let exit_after_reply = flag("exit-after-reply");
    let rich_view = flag("rich-view");
    let empty_view = flag("empty-view");
    let bad_view = flag("bad-view");
    let crash_on_ui_once = flag("crash-on-ui-once");
    let hang_on_ui_once = flag("hang-on-ui-once");
    let bad_view_once = flag("bad-view-once");
    let bad_field_view_once = flag("bad-field-view-once");
    let open_window_fail = flag("open-window-fail");
    if flag("ignore-term") {
        ignore_sigterm();
    }

    let cwd = env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let start = format!(
        "{{\"pid\":{},\"cwd\":{},\"plugin_id\":{},\"plugin_dir\":{},\"data_dir\":{}}}",
        std::process::id(),
        json_string(&cwd),
        json_string(&plugin_id),
        json_string(&package_dir),
        json_string(&data_dir),
    );
    if let Err(err) = append_line(&data.join("starts.jsonl"), &start) {
        eprintln!("fixture: cannot record start: {err}");
        std::process::exit(11);
    }

    if flag("spawn-descendant") {
        spawn_descendant(&data);
    }

    if flag("chatty-stderr") {
        let mut stderr = io::stderr().lock();
        for index in 0..2000 {
            let line = format!("fixture stderr line {index:04} {}", "x".repeat(80));
            if writeln!(stderr, "{line}").is_err() {
                break;
            }
        }
        let _ = stderr.flush();
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut handled = 0_u64;
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                eprintln!("fixture: stdin read failed: {err}");
                std::process::exit(12);
            }
        };
        if let Err(err) = append_line(&data.join("requests.jsonl"), &line) {
            eprintln!("fixture: cannot record request: {err}");
            std::process::exit(13);
        }
        let Some(id) = number_field(&line, "id") else {
            eprintln!("fixture: request has no id: {line}");
            std::process::exit(14);
        };
        let method = string_field(&line, "method").unwrap_or_default();
        let action = string_field(&line, "action");
        if method == "ui" && crash_on_ui_once && mark_once(&data, "crash-on-ui-once") {
            std::process::exit(7);
        }
        if method == "ui" && hang_on_ui_once && mark_once(&data, "hang-on-ui-once") {
            loop {
                thread::sleep(Duration::from_millis(100));
            }
        }
        let malformed_now = method == "ui" && bad_view_once && mark_once(&data, "bad-view-once");
        let malformed_field_now =
            method == "ui" && bad_field_view_once && mark_once(&data, "bad-field-view-once");
        if method == "invoke" {
            match action.as_deref() {
                Some("fail") => {
                    let response = format!(
                        "{{\"id\":{id},\"ok\":false,\"error\":{}}}",
                        json_string("fixture error: fail")
                    );
                    if let Err(err) = respond(&stdout, &response) {
                        eprintln!("fixture: cannot answer: {err}");
                        std::process::exit(15);
                    }
                    continue;
                }
                Some("hang") => loop {
                    thread::sleep(Duration::from_millis(100));
                },
                Some("crash") => std::process::exit(7),
                Some("malformed") => {
                    if let Err(err) = respond(&stdout, "this is not json") {
                        eprintln!("fixture: cannot answer: {err}");
                        std::process::exit(15);
                    }
                    continue;
                }
                Some("wrong-id") => {
                    let response = format!(
                        "{{\"id\":{},\"ok\":true,\"result\":{}}}",
                        id.wrapping_add(1),
                        view("fixture wrong id", rich_view, empty_view, bad_view)
                    );
                    if let Err(err) = respond(&stdout, &response) {
                        eprintln!("fixture: cannot answer: {err}");
                        std::process::exit(15);
                    }
                    continue;
                }
                Some("oversized") => {
                    if let Err(err) = respond_oversized(&stdout) {
                        eprintln!("fixture: cannot answer: {err}");
                        std::process::exit(15);
                    }
                    continue;
                }
                Some("slow") => {
                    thread::sleep(Duration::from_millis(350));
                }
                _ => {}
            }
        }
        let response = match method.as_str() {
            "ui" => {
                let result = if malformed_field_now {
                    "{\"blocks\":[{\"type\":\"markdown\",\"text\":\"x\",\"extra\":true}]}"
                        .to_string()
                } else {
                    view(
                        "fixture idle",
                        rich_view,
                        empty_view,
                        bad_view || malformed_now,
                    )
                };
                format!("{{\"id\":{id},\"ok\":true,\"result\":{result}}}")
            }
            "invoke" => {
                handled += 1;
                let action = action.unwrap_or_default();
                let label = format!("action {action} #{handled}");
                format!(
                    "{{\"id\":{id},\"ok\":true,\"result\":{}}}",
                    view(&label, rich_view, empty_view, bad_view)
                )
            }
            "open_window" if open_window_fail => format!(
                "{{\"id\":{id},\"ok\":false,\"error\":{}}}",
                json_string("fixture error: open_window")
            ),
            "open_window" => format!("{{\"id\":{id},\"ok\":true,\"result\":{{}}}}"),
            other => format!(
                "{{\"id\":{id},\"ok\":false,\"error\":{}}}",
                json_string(&format!("unknown method: {other}"))
            ),
        };
        if let Err(err) = respond(&stdout, &response) {
            eprintln!("fixture: cannot answer: {err}");
            std::process::exit(15);
        }
        if exit_after_reply {
            std::process::exit(0);
        }
    }

    if ignore_eof {
        loop {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

const OVERSIZED_LINE_BYTES: usize = 9 * 1024 * 1024;

fn respond_oversized(stdout: &io::Stdout) -> io::Result<()> {
    let mut out = stdout.lock();
    let chunk = [b'x'; 4096];
    let mut remaining = OVERSIZED_LINE_BYTES;
    while remaining > 0 {
        let take = remaining.min(chunk.len());
        out.write_all(&chunk[..take])?;
        remaining -= take;
    }
    out.flush()
}

fn spawn_descendant(data: &Path) {
    let executable = match env::current_exe() {
        Ok(executable) => executable,
        Err(err) => {
            eprintln!("fixture: cannot resolve own executable: {err}");
            std::process::exit(16);
        }
    };
    let child = match std::process::Command::new(executable)
        .arg("--descendant")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            eprintln!("fixture: cannot start descendant: {err}");
            std::process::exit(16);
        }
    };
    let record = format!(
        "{{\"pid\":{},\"parent\":{}}}",
        child.id(),
        std::process::id()
    );
    if let Err(err) = append_line(&data.join("descendants.jsonl"), &record) {
        eprintln!("fixture: cannot record descendant: {err}");
        std::process::exit(16);
    }
    // The descendant stays alive, orphaned in the plugin's process group,
    // until the host cleans the group up.
    drop(child);
}

fn respond(stdout: &io::Stdout, line: &str) -> io::Result<()> {
    let mut out = stdout.lock();
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Whether this is the first request to reach `marker` for this plugin data
/// folder. The marker file is shared by every process the fixture starts for
/// the same plugin, so a retry after a crash or timeout sees the second call.
fn mark_once(data: &Path, marker: &str) -> bool {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(data.join(marker))
        .is_ok()
}

fn append_line(path: &Path, line: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()
}

fn view(label: &str, rich: bool, empty: bool, bad: bool) -> String {
    if bad {
        // A valid block followed by an unsupported one: the whole view must be
        // rejected, never rendered partially.
        return "{\"blocks\":[{\"type\":\"markdown\",\"text\":\"partial view must not render\"},{\"type\":\"chart\"}]}".to_string();
    }
    if empty {
        return "{\"blocks\":[]}".to_string();
    }
    if rich {
        return format!(
            "{{\"blocks\":[{{\"type\":\"markdown\",\"text\":{}}},{{\"type\":\"list\",\"items\":[{{\"title\":\"Row action\",\"subtitle\":\"Runs a row action\",\"badge\":\"beta\",\"tone\":\"accent\",\"action\":\"row-action\"}},{{\"title\":\"Plain row\",\"subtitle\":\"No action here\"}}]}},{{\"type\":\"status\",\"label\":{},\"tone\":\"success\"}},{{\"type\":\"actions\",\"items\":[{{\"id\":\"start\",\"label\":\"Start\",\"kind\":\"primary\"}},{{\"id\":\"slow\",\"label\":\"Slow\"}},{{\"id\":\"disabled\",\"label\":\"Disabled\",\"disabled\":true}}]}}]}}",
            json_string("## Fixture\n\nHello from the plugin."),
            json_string(label)
        );
    }
    format!(
        "{{\"blocks\":[{{\"type\":\"status\",\"label\":{}}},{{\"type\":\"actions\",\"items\":[{{\"id\":\"start\",\"label\":\"Start\",\"kind\":\"primary\"}}]}}]}}",
        json_string(label)
    )
}

/// The value after `"key":` with JSON whitespace stripped.
fn value_start<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let rest = &line[line.find(&needle)? + needle.len()..];
    let rest = rest.trim_start().strip_prefix(':')?;
    Some(rest.trim_start())
}

fn number_field(line: &str, key: &str) -> Option<u64> {
    let rest = value_start(line, key)?;
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse().ok()
}

fn string_field(line: &str, key: &str) -> Option<String> {
    let rest = value_start(line, key)?.strip_prefix('"')?;
    let mut value = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(value),
            '\\' => match chars.next()? {
                '"' => value.push('"'),
                '\\' => value.push('\\'),
                '/' => value.push('/'),
                'n' => value.push('\n'),
                'r' => value.push('\r'),
                't' => value.push('\t'),
                'b' => value.push('\u{0008}'),
                'f' => value.push('\u{000c}'),
                'u' => {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        hex.push(chars.next()?);
                    }
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    value.push(char::from_u32(code)?);
                }
                _ => return None,
            },
            ch => value.push(ch),
        }
    }
    None
}

fn json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            ch if ch.is_control() => {
                write!(escaped, "\\u{:04x}", ch as u32).expect("write to string");
            }
            ch => escaped.push(ch),
        }
    }
    escaped.push('"');
    escaped
}

#[cfg(unix)]
fn ignore_sigterm() {
    const SIGTERM: i32 = 15;
    const SIG_IGN: usize = 1;
    // SAFETY: signal(2) with SIG_IGN installs the ignore disposition for
    // SIGTERM; the fixture intentionally keeps running until the host kills it.
    unsafe {
        signal(SIGTERM, SIG_IGN);
    }
}

#[cfg(not(unix))]
fn ignore_sigterm() {}

#[cfg(unix)]
unsafe extern "C" {
    fn signal(signal: i32, handler: usize) -> usize;
}
