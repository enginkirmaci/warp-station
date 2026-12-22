//! Store/window-action readiness split: the titlebar tile launches/focuses the
//! GUI without the headless companion, window actions need both the companion
//! and the GUI and name the repair when the companion is missing, and the
//! background AI gate follows the companion.

use gpui::prelude::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use warp_station::net::NetCommand;
use warp_station::store::{NoticeKind, Store};
use warp_station::ui::window::MainWindow;
use warp_station_core::settings::SettingsService;

mod common;

struct ScratchHome {
    dir: tempfile::TempDir,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    gui: PathBuf,
}

impl ScratchHome {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("scratch home");
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        std::fs::create_dir_all(home.join(".warp/station")).expect("station dir");
        let keys: &[&str] = &["HOME", "USERPROFILE", "XDG_CONFIG_HOME"];
        let saved = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        // SAFETY: one test in this binary changes the process-global env.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        }
        let bin = home.join("bin");
        let gui = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent"));
        common::write_script(&gui, "#!/bin/sh\nexit 0\n");
        common::write_registry(&home, &gui);
        std::fs::write(
            home.join(".warp/station/settings.json"),
            r#"{"schema_version":1,"warp_agent":{"enable_warp_agent":true}}"#,
        )
        .expect("scratch settings");
        Self { dir, saved, gui }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn companion(&self) -> PathBuf {
        self.gui
            .with_file_name(warpui_kit_platform::sibling::exe_name("warp-agent-cli"))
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

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} missing"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn drain(rx: &async_channel::Receiver<NetCommand>) -> Vec<NetCommand> {
    let mut commands = Vec::new();
    while let Ok(command) = rx.try_recv() {
        commands.push(command);
    }
    commands
}

#[gpui::test]
fn titlebar_and_window_action_readiness_split(cx: &mut TestAppContext) {
    let home = ScratchHome::new();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = home.path().join(".warp/station/settings.json");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store =
        cx.new(|_cx| Store::with_settings(net_tx, Arc::new(SettingsService::at(scratch.clone()))));
    let store_handle = store.clone();
    // SAFETY: one test in this binary changes the process-global env; the page
    // is read once at MainWindow::new and removed right after.
    unsafe { std::env::set_var("WARP_STATION_PAGE", "summary") };
    let (_window, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    // SAFETY: restoring the env after the page was chosen at construction.
    unsafe { std::env::remove_var("WARP_STATION_PAGE") };
    draw(cx);
    assert!(
        cx.debug_bounds("summary-button").is_some(),
        "the summary page starts on screen"
    );
    let _ = drain(&net_rx);

    // The titlebar tile raises the GUI directly and does not require the
    // companion CLI.
    click(cx, "station-launch-agent");
    let commands = drain(&net_rx);
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::WarpAgentWindow { warp_exe } if Path::new(warp_exe) == home.gui.as_path()
        )),
        "the titlebar launches the registered GUI directly without the companion"
    );
    assert!(
        !home.companion().exists(),
        "the fixture starts without warp-agent-cli"
    );
    assert!(
        !cx.read_entity(&store, |s, _| s.wand_available()),
        "background AI readiness requires the companion"
    );

    // Window actions require both; a missing companion is a named repair error
    // and queues nothing (no false success and no GUI launch).
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_in_warp(home.path().join("repo").to_string_lossy().to_string(), cx);
        s.worktree_new_chat(
            home.path().join("checkout").to_string_lossy().to_string(),
            cx,
        );
    });
    let commands = drain(&net_rx);
    assert!(
        commands.is_empty(),
        "a missing companion queues neither window action"
    );
    let notices = cx.read_entity(&store, |s, _| s.notices.list().to_vec());
    let cli_errors = notices
        .iter()
        .filter(|notice| {
            notice.kind == NoticeKind::Error
                && notice.text.contains("warp-agent-cli")
                && (notice.text.contains("reinstall") || notice.text.contains("update"))
        })
        .count();
    assert_eq!(
        cli_errors, 2,
        "both window actions name warp-agent-cli and the update/reinstall repair: {notices:?}"
    );

    // The summary page distinguishes "off" from "enabled but companion
    // missing": the latter must name warp-agent-cli and the update/reinstall
    // repair instead of showing the enable hint.
    assert!(
        cx.debug_bounds("summary-message-runtime-missing").is_some(),
        "an enabled summary with a missing companion names the CLI repair"
    );
    assert!(
        cx.debug_bounds("summary-message-disabled").is_none(),
        "the missing-companion copy is not the enable hint"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| settings.warp_agent.enable_warp_agent = false);
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("summary-message-disabled").is_some(),
        "a disabled summary shows the enable hint"
    );
    assert!(
        cx.debug_bounds("summary-message-runtime-missing").is_none(),
        "a disabled summary does not blame the missing companion"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| settings.warp_agent.enable_warp_agent = true);
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("summary-message-runtime-missing").is_some(),
        "re-enabling with the companion still missing restores the CLI repair"
    );

    // Installing the companion beside the GUI makes background readiness and
    // window actions available again.
    common::write_script(&home.companion(), "#!/bin/sh\nexit 0\n");
    assert!(
        cx.read_entity(&store, |s, _| s.wand_available()),
        "the background AI gate opens once the companion is beside the GUI"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_in_warp(home.path().join("repo").to_string_lossy().to_string(), cx);
        s.worktree_new_chat(
            home.path().join("checkout").to_string_lossy().to_string(),
            cx,
        );
    });
    let commands = drain(&net_rx);
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::WarpOpen { warp_exe, .. }
                if Path::new(warp_exe) == home.gui.as_path()
        )),
        "a ready window open queues WarpOpen for the registered GUI"
    );
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::WorktreeNewChat { warp_exe, folder }
                if Path::new(warp_exe) == home.gui.as_path()
                    && folder.ends_with("checkout")
        )),
        "a ready worktree chat queues WorktreeNewChat for the registered GUI"
    );
}
