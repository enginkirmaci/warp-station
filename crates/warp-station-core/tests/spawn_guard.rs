//! No background read may spawn a console-subsystem child.
//!
//! Windows opens a fresh console for every child of this GUI-subsystem exe
//! unless the spawn passes `CREATE_NO_WINDOW`. That is invisible in review and
//! invisible on Linux, so a single unguarded `git` on a hot path — the stash
//! list used to be one `git stash list` per workspace load — put a terminal
//! window on screen for every refresh, fetch and mutation settle. The bug is a
//! spawn, so the guard is a source scan over the shipped code.
//!
//! Two rules, both cheap to satisfy and hard to break by accident:
//!
//! 1. The git read layer is in-process. `git/read.rs` is the one module the
//!    refresh path trusts to cost no process, and its module doc says so; it
//!    must contain no `Command` at all.
//! 2. Every other spawn calls `hide_console` somewhere in its own function,
//!    unless it is a launch the user asked for (a terminal, an editor window)
//!    or a Linux-only helper with no console to suppress.

/// Files of this crate's shipped code, as they compile.
const SOURCES: &[(&str, &str)] = &[
    ("autostart.rs", include_str!("../src/autostart.rs")),
    ("git/cli.rs", include_str!("../src/git/cli.rs")),
    ("git/read.rs", include_str!("../src/git/read.rs")),
    ("hotkey.rs", include_str!("../src/hotkey.rs")),
    (
        "plugin/process.rs",
        include_str!("../src/plugin/process.rs"),
    ),
    ("pomodoro.rs", include_str!("../src/pomodoro.rs")),
    ("process.rs", include_str!("../src/process.rs")),
    ("snapit.rs", include_str!("../src/snapit.rs")),
    ("terminal.rs", include_str!("../src/terminal.rs")),
    ("warp.rs", include_str!("../src/warp.rs")),
    ("warp_notes.rs", include_str!("../src/warp_notes.rs")),
];

/// `#[cfg(test)]` and everything after it: the fixtures spawn `git` freely to
/// build their repositories, and none of that ships.
fn shipped_prefix(source: &str) -> &str {
    match source.find("#[cfg(test)]") {
        Some(at) => &source[..at],
        None => source,
    }
}

#[test]
fn the_git_read_layer_spawns_nothing() {
    let (_, source) = SOURCES
        .iter()
        .find(|(name, _)| *name == "git/read.rs")
        .expect("read.rs is listed");
    let shipped = shipped_prefix(source);

    // a process of any shape would run on every refresh; `entry.status()` is
    // git2's own accessor, which is why the needle is the type, not the method
    for needle in ["Command", "std::process"] {
        assert!(
            !shipped.contains(needle),
            "git/read.rs must stay in-process (found {needle}); a subprocess here runs on \
             every refresh and flashes a console on Windows"
        );
    }
}

/// A terminal, editor or file-manager launch is the window the user asked for,
/// so it deliberately inherits a console. Named by the function that spawns it.
const USER_ASKED_LAUNCHES: &[&str] = &[
    // the file manager's own window
    "open_folder",
    // the configured terminal: a console terminal IS the window requested
    "open_terminal",
    "launch_argv_in_terminal",
    // VS Code's own window (a .cmd shim is redirected below)
    "open_in_vscode",
    "open_code_plan",
];

/// Linux-only helpers have no console to suppress (and no `hide_console` gate
/// to pass: the flag is a Windows API).
const LINUX_ONLY: &[&str] = &["wl-copy"];

/// The shipped function a line belongs to: from its `fn` line to the closing
/// brace at column zero. `rustfmt` puts that brace there, and the fixtures this
/// scans are formatted, so a tolerant scan is enough.
fn function_range(lines: &[&str], at: usize) -> (usize, usize) {
    let start = lines[..=at]
        .iter()
        .rposition(|line| {
            let trimmed = line.trim_start();
            (trimmed.starts_with("fn ")
                || trimmed.starts_with("pub fn ")
                || trimmed.starts_with("pub async fn ")
                || trimmed.starts_with("async fn "))
                && !trimmed.starts_with("//")
        })
        .unwrap_or(0);
    let end = lines[start..]
        .iter()
        .position(|line| *line == "}")
        .map(|offset| start + offset)
        .unwrap_or(lines.len() - 1);
    (start, end)
}

fn function_of<'a>(lines: &[&'a str], at: usize) -> &'a str {
    let (start, _) = function_range(lines, at);
    lines[start]
}

#[test]
fn every_ship_spawn_hides_its_console() {
    let mut offenders = Vec::new();
    for (file, source) in SOURCES {
        let shipped = shipped_prefix(source);
        let lines: Vec<&str> = shipped.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            if !line.contains("Command::new") || line.trim_start().starts_with("//") {
                continue;
            }
            if LINUX_ONLY.iter().any(|needle| line.contains(needle)) {
                continue;
            }
            let (start, end) = function_range(&lines, at);
            let body = lines[start..=end].join("\n");
            if USER_ASKED_LAUNCHES
                .iter()
                .any(|name| function_of(&lines, at).contains(&format!("fn {name}")))
            {
                continue;
            }
            // the command is configured and then spawned, so the flag is set
            // somewhere in the same function
            if !body.contains("hide_console") {
                offenders.push(format!("{file}:{}: {}", at + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these spawn a console-subsystem child with no CREATE_NO_WINDOW, so Windows opens a \
         terminal window for it:\n{}\ncall process::hide_console, or add the launch to \
         USER_ASKED_LAUNCHES when the window is what the user asked for",
        offenders.join("\n")
    );
}
