//! The Worktrees tab's data and its one door call, without a window: a real
//! repository with a real worktree, the net thread's listing, and a stand-in
//! warp-agent door that records the command it receives.

use gpui::prelude::*;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use warp_station::net::{NetCommand, UiEvent, spawn_net_thread};
use warp_station::store::{Store, WorkspaceTab};
use warp_station_core::repo_store::RepoEntry;
use warpui_kit_platform::door;

mod common;

/// One scratch home per binary: `Store` and the door client both read paths
/// under it, and nothing may reach the developer's real `~/.warp`.
fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home = std::env::temp_dir().join(format!(
            "warp-station-worktrees-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(home.join(".warp/agent")).expect("scratch home");
        // SAFETY: process-global env; every test here calls this first.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
        };
        common::install_fake_warp_agent(&home);
    });
}

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        status.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// A repository at `root` with one commit and one worktree on `agent/one`.
fn repository_with_worktree(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root).expect("repo folder");
    git(root, &["init", "--initial-branch=main", "--quiet"]);
    git(root, &["config", "user.email", "probe@example.com"]);
    git(root, &["config", "user.name", "Probe"]);
    std::fs::write(root.join("readme.md"), "probe\n").expect("readme");
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "first"]);
    git(
        root,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "agent/one",
            ".worktrees/agent-one",
        ],
    );
    root.join(".worktrees").join("agent-one")
}

/// Waits for the next event of one kind, or panics on the deadline.
fn wait_for<T>(
    evt_rx: &async_channel::Receiver<UiEvent>,
    what: &str,
    mut take: impl FnMut(UiEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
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

#[test]
fn the_listing_reads_a_real_worktree() {
    scratch_home();
    let root = std::env::temp_dir().join(format!(
        "warp-station-worktrees-repo-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let worktree = repository_with_worktree(&root);

    let (_handle, cmd_tx, evt_rx) = spawn_net_thread();
    cmd_tx
        .send_blocking(NetCommand::Worktrees {
            folder: root.clone(),
        })
        .expect("send");

    let rows = wait_for(&evt_rx, "the worktree listing", |event| match event {
        UiEvent::WorktreesLoaded { result, .. } => Some(result),
        _ => None,
    })
    .expect("the listing succeeds");
    assert_eq!(rows.len(), 1, "the repository's own checkout is not a row");
    assert_eq!(rows[0].branch, "agent/one");
    assert_eq!(
        warp_station_core::git::read::probe(&root).map(|probe| probe.worktree_count),
        Some(1),
        "the status probe counts the linked worktrees, main excluded"
    );
    assert_eq!(
        rows[0].path,
        worktree.to_string_lossy().to_string(),
        "the row names the checkout's own folder"
    );
    assert_eq!(rows[0].dirty, 0, "a fresh worktree is clean");
    assert!(!rows[0].missing, "a live checkout is not missing");
    if std::fs::metadata(&worktree)
        .and_then(|meta| meta.created())
        .is_ok()
    {
        assert!(
            rows[0].created.is_some(),
            "a filesystem with birth time gives the row its creation stamp"
        );
    }

    // a change in that checkout shows up on its own row
    std::fs::write(worktree.join("readme.md"), "probe\nedited\n").expect("edit");
    cmd_tx
        .send_blocking(NetCommand::Worktrees {
            folder: root.clone(),
        })
        .expect("send");
    let rows = wait_for(&evt_rx, "the second listing", |event| match event {
        UiEvent::WorktreesLoaded { result, .. } => Some(result),
        _ => None,
    })
    .expect("the listing succeeds");
    assert_eq!(rows[0].dirty, 1);

    // a checkout whose folder went away is still listed, but git marks it
    // prunable and there is no folder left to carry a birth time
    std::fs::remove_dir_all(&worktree).expect("remove the checkout folder");
    cmd_tx
        .send_blocking(NetCommand::Worktrees {
            folder: root.clone(),
        })
        .expect("send");
    let rows = wait_for(&evt_rx, "the prunable listing", |event| match event {
        UiEvent::WorktreesLoaded { result, .. } => Some(result),
        _ => None,
    })
    .expect("the listing succeeds");
    assert_eq!(rows.len(), 1, "the entry survives its folder");
    assert!(rows[0].missing, "git marks the entry prunable");
    assert!(
        rows[0].created.is_none(),
        "a gone folder has no birth time to show"
    );
    assert_eq!(
        warp_station_core::git::read::probe(&root).map(|probe| probe.worktree_count),
        Some(1),
        "a prunable entry is still a linked worktree in the status probe"
    );
}

/// A stand-in warp-agent door: the family handshake, one answer, and a log of
/// the frames it received.
struct FakeDoor {
    log: Arc<Mutex<Vec<serde_json::Value>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl FakeDoor {
    fn start() -> Self {
        let dir = warpui_kit_platform::paths::app_dir("agent");
        std::fs::create_dir_all(&dir).expect("door dir");
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let token = door::random_token();
        door::write_private(&door::token_file_in(&dir), &token).expect("token");
        door::write_private(&door::port_file_in(&dir), &format!("{port}\n")).expect("port");

        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = {
            let log = log.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // The status watcher keeps one connection open for
                            // its push stream; the UI action arrives on a
                            // second connection. Serve each connection on its
                            // own thread so neither can starve the other.
                            let token = token.clone();
                            let log = log.clone();
                            std::thread::spawn(move || serve(stream, &token, &log));
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            log,
            stop,
            server: Some(server),
        }
    }

    fn frames(&self) -> Vec<serde_json::Value> {
        self.log.lock().expect("log").clone()
    }
}

impl Drop for FakeDoor {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn serve(stream: std::net::TcpStream, token: &str, log: &Mutex<Vec<serde_json::Value>>) {
    let mut writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut auth = String::new();
    if reader.read_line(&mut auth).is_err() {
        return;
    }
    let provided = serde_json::from_str::<serde_json::Value>(auth.trim())
        .ok()
        .and_then(|value| {
            value
                .get("auth")
                .and_then(|auth| auth.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    if !door::token_matches(&provided, token) {
        let _ = writer.write_all(b"{\"ok\":false,\"error\":\"auth\"}\n");
        return;
    }
    if writer.write_all(b"{\"ok\":true}\n").is_err() {
        return;
    }
    loop {
        let mut request = String::new();
        if reader.read_line(&mut request).unwrap_or(0) == 0 {
            return;
        }
        let Ok(request) = serde_json::from_str::<serde_json::Value>(request.trim()) else {
            return;
        };
        let id = request.get("id").and_then(|id| id.as_u64()).unwrap_or(1);
        log.lock().expect("log").push(request.clone());
        let cmd = request
            .get("cmd")
            .and_then(|cmd| cmd.as_str())
            .unwrap_or_default();
        let payload = match cmd {
            "ping" => serde_json::json!({
                "version": warpui_kit_platform::door::PROTOCOL,
                "app": "warp-agent",
            }),
            "status" => serde_json::json!({"workspaces": [], "gui_attached": true}),
            _ => serde_json::json!({}),
        };
        let frame = door::answer_frame(id, Ok(payload));
        if writer.write_all(format!("{frame}\n").as_bytes()).is_err() {
            return;
        }
    }
}

#[test]
fn the_chat_button_sends_new_chat_for_the_worktree() {
    scratch_home();
    let door = FakeDoor::start();
    let folder = std::env::temp_dir()
        .join(format!(
            "warp-station-worktrees-chat-{}",
            std::process::id()
        ))
        .join(".worktrees")
        .join("agent-one");
    std::fs::create_dir_all(&folder).expect("checkout folder");
    let folder = folder.to_string_lossy().to_string();

    let (_handle, cmd_tx, evt_rx) = spawn_net_thread();
    let gui = warpui_kit_platform::sibling::launch_path("warp-agent")
        .expect("the fake Warp Agent GUI is registered");
    cmd_tx
        .send_blocking(NetCommand::WorktreeNewChat {
            folder: folder.clone(),
            warp_exe: gui.to_string_lossy().to_string(),
        })
        .expect("send");

    // the door answers, and the settled event says it worked
    let error = wait_for(&evt_rx, "the door answer", |event| match event {
        UiEvent::WarpChatStarted { error, .. } => Some(error),
        _ => None,
    });
    assert_eq!(error, None, "a stand-in door answers ok");

    // the status watcher polls the same door, so the chat is found by its
    // command rather than by position
    let frames = door.frames();
    let chat = frames
        .iter()
        .find(|frame| frame.get("cmd").and_then(|cmd| cmd.as_str()) == Some("new-chat"))
        .unwrap_or_else(|| panic!("no new-chat frame among {frames:?}"));
    assert_eq!(
        chat.get("workspace").and_then(|ws| ws.as_str()),
        Some(folder.as_str()),
        "the chat names the checkout as its workspace"
    );
}

/// The tab itself: a settled two-row listing gives the strip the tab, and its
/// page draws the rows.
#[gpui_kit::gpui::test]
fn the_worktrees_tab_draws_its_rows(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });
    store.update(cx, |store, cx| {
        store.open_detail_tab(warp_station::store::WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(vec![
                    warp_station_core::model::WorktreeRow {
                        path: "/probe/repo/.worktrees/agent-one".into(),
                        branch: "agent/one".into(),
                        dirty: 2,
                        ahead: 1,
                        behind: 0,
                        created: None,
                        missing: false,
                    },
                    warp_station_core::model::WorktreeRow {
                        path: "/probe/repo/.worktrees/agent-two".into(),
                        branch: "agent/two".into(),
                        dirty: 0,
                        ahead: 0,
                        behind: 2,
                        created: None,
                        missing: false,
                    },
                ]),
            },
            cx,
        );
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("detail-tab-worktrees").is_some(),
        "the strip carries the Worktrees tab"
    );
    assert!(
        cx.debug_bounds("detail-tab-worktrees-count").is_some(),
        "a tab with linked checkouts names how many it holds"
    );
    let page = cx
        .debug_bounds("worktrees-page")
        .expect("the tab's page draws");
    let row = cx
        .debug_bounds("worktree-row")
        .expect("the worktree row draws");
    assert!(
        row.origin.y >= page.origin.y,
        "the row sits inside the page: page {page:?}, row {row:?}"
    );
}

/// The strip's count does not wait for the Worktrees tab to open: the cheap
/// hidden-tab listing already names the linked checkouts, so the number is up
/// while the tab is still closed.
#[gpui_kit::gpui::test]
fn the_worktrees_count_shows_while_the_tab_is_hidden(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesListed {
                folder: "/probe/repo".into(),
                result: Ok(vec![warp_station_core::model::WorktreeRow {
                    path: "/probe/repo/.worktrees/agent-one".into(),
                    branch: "agent/one".into(),
                    dirty: 0,
                    ahead: 0,
                    behind: 0,
                    created: None,
                    missing: false,
                }]),
            },
            cx,
        );
    });
    assert_ne!(
        store.read_with(cx, |store, _| store.active_detail_tab()),
        WorkspaceTab::Worktrees,
        "the probe leaves the tab closed"
    );

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("detail-tab-worktrees-count").is_some(),
        "the closed tab still counts its linked checkouts"
    );
}

/// An empty settled listing keeps the tab and draws its empty state: the
/// instruction card is the page, and it is what teaches the worktree toggle.
#[gpui_kit::gpui::test]
fn an_empty_worktree_listing_shows_the_tab_and_its_empty_state(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        // the listing answers with nothing before any tab is opened
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
        store
    });
    // opening the tab re-reads the listing; its answer is the empty one the
    // settled state draws
    store.update(cx, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    store.read_with(cx, |store, _| {
        assert!(
            store.detail_tabs().contains(&WorkspaceTab::Worktrees),
            "an empty listing still earns the Worktrees tab"
        );
        assert_eq!(
            store.active_detail_tab(),
            WorkspaceTab::Worktrees,
            "the pane keeps the tab it was left on"
        );
    });
    assert!(
        cx.debug_bounds("detail-tab-worktrees").is_some(),
        "the strip carries the Worktrees tab at zero rows"
    );
    assert!(
        cx.debug_bounds("detail-tab-worktrees-count").is_none(),
        "an empty listing shows no count beside the tab"
    );
    assert!(
        cx.debug_bounds("worktrees-page").is_some(),
        "the empty page draws"
    );
    assert!(
        cx.debug_bounds("worktrees-empty").is_some(),
        "the instruction card that teaches the worktree toggle is reachable"
    );
    assert!(
        cx.debug_bounds("worktree-row").is_none(),
        "an empty listing draws no row"
    );
}

/// The toolbar Refresh re-reads the selected repository's worktrees, so an
/// empty listing does not stay empty until a tab click or a focus change: the
/// press shows the tab, and the answer lands on its empty state.
#[gpui_kit::gpui::test]
fn refresh_on_an_empty_listing_shows_the_tab_and_the_empty_state(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        // the activity passes stay out of this probe: only the scan and the
        // worktree read are its subject
        store.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = false;
        });
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        // the constructor's startup scan is not this probe's subject; a press
        // while it runs would be remembered instead of going out here
        store.scanning = false;
        store
    });

    // the selection's own ask settles empty, so the tab is drawn from a
    // settled listing before the press
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });
    while net_rx.try_recv().is_ok() {}

    store.update(cx, |store, cx| store.refresh(cx));
    let mut commands = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        commands.push(command);
    }
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::WorktreesList { folder } if folder == Path::new("/probe/repo")
        )),
        "the toolbar Refresh re-asks the hidden tab's cheap worktree listing"
    );

    store.update(cx, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });
    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("detail-tab-worktrees").is_some(),
        "the refreshed empty listing still carries the tab"
    );
    assert!(
        cx.debug_bounds("worktrees-empty").is_some(),
        "the empty state is the page the refreshed tab draws"
    );
}

/// A reload does not pull the tab from under the cursor: the strip's predicate
/// follows the selection, so a drawn tab stays while a new answer is in
/// flight.
#[gpui_kit::gpui::test]
fn a_reload_keeps_a_drawn_worktrees_tab(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(vec![warp_station_core::model::WorktreeRow {
                    path: "/probe/repo/.worktrees/agent-one".into(),
                    branch: "agent/one".into(),
                    dirty: 2,
                    ahead: 1,
                    behind: 0,
                    created: None,
                    missing: false,
                }]),
            },
            cx,
        );
        store
    });
    // the re-read is in flight when the strip draws
    store.update(cx, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx)
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    store.read_with(cx, |store, _| {
        assert!(
            store.worktrees_tab_shown(),
            "the selection keeps the tab while its listing reloads"
        );
        assert!(
            store.detail_tabs().contains(&WorkspaceTab::Worktrees),
            "the strip still offers the tab"
        );
        let load = store
            .worktree_load("/probe/repo")
            .expect("the folder keeps its listing");
        assert!(load.loading, "the reload is still in flight");
    });
    assert!(
        cx.debug_bounds("detail-tab-worktrees").is_some(),
        "the strip draws the tab while the reload runs"
    );
}

/// A failed listing draws its error card in the tab, and the empty answer that
/// follows keeps the tab and swaps in the empty state — the tab never leaves
/// while a repository is selected.
#[gpui_kit::gpui::test]
fn a_listing_error_draws_its_card_and_the_empty_answer_keeps_the_tab(
    cx: &mut gpui::TestAppContext,
) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Err("git worktree list failed".into()),
            },
            cx,
        );
        store
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("detail-tab-worktrees").is_some(),
        "a failed listing keeps the tab"
    );
    assert!(
        cx.debug_bounds("worktrees-error").is_some(),
        "the error card is the page the tab draws"
    );

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("detail-tab-worktrees").is_some(),
        "the empty answer keeps the tab"
    );
    assert!(
        cx.debug_bounds("worktrees-error").is_none(),
        "the settled answer replaces the error card"
    );
    assert!(
        cx.debug_bounds("worktrees-empty").is_some(),
        "the empty state takes the error card's place"
    );
}

/// A restored Worktrees resting tab draws the tab and its empty state when the
/// listing has no rows: the request survives a restart, and the page it lands
/// on is the one that teaches the toggle.
#[gpui_kit::gpui::test]
fn a_restored_worktrees_tab_draws_its_empty_state(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });
    store.update(cx, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    store.read_with(cx, |store, _| {
        assert_eq!(
            store.active_detail_tab(),
            WorkspaceTab::Worktrees,
            "the restored tab stays the tab on screen"
        );
    });
    assert!(
        cx.debug_bounds("detail-tab-worktrees").is_some(),
        "the strip carries the restored tab at zero rows"
    );
    assert!(
        cx.debug_bounds("worktrees-page").is_some(),
        "its empty page draws"
    );
    assert!(
        cx.debug_bounds("worktrees-empty").is_some(),
        "the empty state is reachable with nothing to list"
    );
}

/// A repository row for the store: only the tab's selection needs it.
fn entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: PathBuf::from(path),
        solution_path: None,
        tags: Vec::new(),
        git_branch_name: Some("main".into()),
        git_modified_count: 0,
        git_to_push_count: 0,
        git_to_pull_count: 0,
        git_last_commit_at: None,
        git_last_fetch_at: None,
        git_has_remote: true,
        git_branch_published: true,
        git_status_loaded: true,
        git_worktree_count: 0,
        github_pr_count: 0,
        github_issue_count: 0,
        azure_pull_count: 0,
        github_web_url: None,
        azure_work_item_count: 0,
    }
}

/// Selecting a repository asks for its worktrees before any tab is opened, so
/// the tab can be drawn from a settled listing. A second ask while the first
/// is still in flight is dropped instead of queueing git again.
#[gpui_kit::gpui::test]
fn selecting_a_repo_asks_for_its_worktrees(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });

    let take_asks = |net_rx: &async_channel::Receiver<NetCommand>| {
        let mut asks = Vec::new();
        while let Ok(command) = net_rx.try_recv() {
            if let NetCommand::WorktreesList { folder } = command {
                asks.push(folder);
            }
        }
        asks
    };

    assert_eq!(
        take_asks(&net_rx),
        vec![PathBuf::from("/probe/repo")],
        "the selection asks for the repository's cheap worktree listing with no tab open"
    );

    store.update(cx, |store, cx| store.load_worktrees(cx));
    assert!(
        take_asks(&net_rx).is_empty(),
        "a re-read while the first ask is in flight does not queue a duplicate"
    );
}

/// Rapid selection leaves only the newest repository's hidden listing in
/// flight; the superseded repository's flag is cleared so coming back to it
/// later asks again instead of waiting on an answer that was dropped.
#[gpui_kit::gpui::test]
fn a_rapid_switch_leaves_only_the_newest_hidden_listing_in_flight(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.select_repo("/probe/beta", cx);
        store
    });

    let mut asks = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::WorktreesList { folder } = command {
            asks.push(folder);
        }
    }
    assert_eq!(
        asks.last(),
        Some(&PathBuf::from("/probe/beta")),
        "the newest selection is the last listing asked for"
    );
    assert!(
        !store.read_with(cx, |store, _| {
            store
                .worktree_load("/probe/alpha")
                .is_some_and(|load| load.listing)
        }),
        "the superseded repository's listing flag is no longer in flight"
    );
    assert!(
        store.read_with(cx, |store, _| {
            store
                .worktree_load("/probe/beta")
                .is_some_and(|load| load.listing)
        }),
        "the newest repository's listing is in flight"
    );
}

/// Refresh asks for the selected repository's worktrees even while another tab
/// is showing, and the worktree read never holds the button's busy state open.
#[gpui_kit::gpui::test]
fn refresh_asks_for_worktrees_with_another_tab_showing(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        // the task's "settle the changes answer" assertion is about the
        // worktree read, so the activity passes stay out of `pending`
        store.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = false;
        });
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });

    // the selection's own ask answers, so the refresh below is a fresh ask;
    // Changes is the resting tab throughout
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
    });
    while net_rx.try_recv().is_ok() {}

    store.update(cx, |store, cx| store.refresh_panel(cx));
    let mut commands = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        commands.push(command);
    }
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::WorktreesList { folder } if folder == Path::new("/probe/repo")
        )),
        "Refresh re-asks the cheap worktree listing while Changes is on screen"
    );
    assert!(
        store.read_with(cx, |store, _| store.panel_refreshing()),
        "the refresh starts the button's busy state"
    );

    // only the changes read settles; the worktree answer never arrives
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/repo".into(),
                snapshot: None,
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: Vec::new(),
            },
            cx,
        );
    });
    assert!(
        !store.read_with(cx, |store, _| store.panel_refreshing()),
        "the worktree read is not part of the button's pending count"
    );
}

/// A failed listing stays on screen while its retry is in flight: the ask
/// leaves the old error alone, and only the settled answer replaces it.
#[gpui_kit::gpui::test]
fn a_retry_keeps_the_old_error_until_the_new_answer(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
        store
    });

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Err("git worktree list failed".into()),
            },
            cx,
        );
    });
    let load = store
        .read_with(cx, |store, _| store.worktree_load("/probe/repo").cloned())
        .expect("the selection created a load");
    assert_eq!(
        load.error.as_deref(),
        Some("git worktree list failed"),
        "the failed answer is recorded"
    );

    while net_rx.try_recv().is_ok() {}
    store.update(cx, |store, cx| store.load_worktrees(cx));
    let retried = store
        .read_with(cx, |store, _| store.worktree_load("/probe/repo").cloned())
        .expect("the retry reuses the load");
    assert!(retried.loading, "the retry marks the listing loading");
    assert_eq!(
        retried.error.as_deref(),
        Some("git worktree list failed"),
        "the retry keeps the old error until the new answer arrives"
    );
    let mut asked = false;
    while let Ok(command) = net_rx.try_recv() {
        asked |= matches!(
            command,
            NetCommand::Worktrees { folder } if folder == Path::new("/probe/repo")
        );
    }
    assert!(asked, "the retry asks the net thread again");

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });
    let settled = store
        .read_with(cx, |store, _| store.worktree_load("/probe/repo").cloned())
        .expect("the folder still has a load");
    assert!(!settled.loading, "the settled answer ends the ask");
    assert!(
        settled.error.is_none(),
        "the settled answer replaces the old error"
    );
}

fn remove(
    cmd_tx: &async_channel::Sender<NetCommand>,
    evt_rx: &async_channel::Receiver<UiEvent>,
    repo: &Path,
    path: &Path,
    force: bool,
) -> Result<(), String> {
    cmd_tx
        .send_blocking(NetCommand::WorktreeRemove {
            folder: repo.to_path_buf(),
            path: path.to_string_lossy().to_string(),
            force,
        })
        .expect("send");
    wait_for(evt_rx, "the removal", |event| match event {
        UiEvent::WorktreeRemoved { result, .. } => Some(result),
        _ => None,
    })
}

#[test]
fn a_clean_worktree_goes_and_its_branch_stays() {
    scratch_home();
    let root = std::env::temp_dir().join(format!(
        "warp-station-worktrees-remove-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let worktree = repository_with_worktree(&root);
    let (_handle, cmd_tx, evt_rx) = spawn_net_thread();

    remove(&cmd_tx, &evt_rx, &root, &worktree, false).expect("a clean worktree goes");
    assert!(!worktree.exists(), "the checkout's folder is gone");
    // the branch survives its checkout: the work is not thrown away
    assert!(
        std::process::Command::new("git")
            .args(["rev-parse", "--verify", "refs/heads/agent/one"])
            .current_dir(&root)
            .output()
            .expect("git runs")
            .status
            .success(),
        "the branch outlives the worktree"
    );
}

#[test]
fn a_dirty_worktree_refuses_until_forced() {
    scratch_home();
    let root = std::env::temp_dir().join(format!(
        "warp-station-worktrees-dirty-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let worktree = repository_with_worktree(&root);
    std::fs::write(worktree.join("readme.md"), "uncommitted\n").expect("edit");
    let (_handle, cmd_tx, evt_rx) = spawn_net_thread();

    assert!(
        remove(&cmd_tx, &evt_rx, &root, &worktree, false).is_err(),
        "uncommitted work refuses the plain removal"
    );
    assert!(worktree.exists(), "nothing was deleted");

    remove(&cmd_tx, &evt_rx, &root, &worktree, true).expect("the force confirm removes it");
    assert!(!worktree.exists());
}

#[test]
fn prune_clears_a_worktree_whose_folder_is_gone() {
    scratch_home();
    let root = std::env::temp_dir().join(format!(
        "warp-station-worktrees-prune-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let worktree = repository_with_worktree(&root);
    std::fs::remove_dir_all(&worktree).expect("delete the checkout");
    let (_handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::WorktreePrune {
            folder: root.clone(),
        })
        .expect("send");
    let pruned = wait_for(&evt_rx, "the prune", |event| match event {
        UiEvent::WorktreesPruned { result, .. } => Some(result),
        _ => None,
    })
    .expect("the prune succeeds");
    assert_eq!(pruned, 1, "the stale entry went");

    // and the tab's next read agrees
    cmd_tx
        .send_blocking(NetCommand::Worktrees {
            folder: root.clone(),
        })
        .expect("send");
    let rows = wait_for(&evt_rx, "the listing", |event| match event {
        UiEvent::WorktreesLoaded { result, .. } => Some(result),
        _ => None,
    })
    .expect("the listing succeeds");
    assert!(rows.is_empty(), "no rows are left: {rows:?}");
}

#[gpui_kit::gpui::test]
fn a_refused_removal_draws_its_force_confirm(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });
    let path = "/probe/repo/.worktrees/agent-one".to_string();
    store.update(cx, |store, cx| {
        store.open_detail_tab(warp_station::store::WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(vec![warp_station_core::model::WorktreeRow {
                    path: path.clone(),
                    branch: "agent/one".into(),
                    dirty: 1,
                    ahead: 0,
                    behind: 0,
                    created: None,
                    missing: false,
                }]),
            },
            cx,
        );
        store.on_net_event(
            UiEvent::WorktreeRemoved {
                folder: "/probe/repo".into(),
                path: path.clone(),
                force: false,
                result: Err("fatal: contains modified or untracked files".into()),
            },
            cx,
        );
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("worktree-removal-confirm").is_some(),
        "the refused row asks before forcing"
    );
    assert!(
        cx.debug_bounds("worktree-force").is_some(),
        "the confirm carries the force action"
    );
}

/// A worktree row's right press opens its verb card from the same table the
/// card's buttons read: the three rows exist, Escape takes the card down, and
/// running a row closes it after the store got the command.
#[gpui_kit::gpui::test]
fn a_worktree_row_opens_its_verbs_on_right_click(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });
    let path = "/probe/repo/.worktrees/agent-one".to_string();
    store.update(cx, |store, cx| {
        store.open_detail_tab(warp_station::store::WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(vec![warp_station_core::model::WorktreeRow {
                    path: path.clone(),
                    branch: "agent/one".into(),
                    dirty: 0,
                    ahead: 0,
                    behind: 0,
                    created: None,
                    missing: false,
                }]),
            },
            cx,
        );
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let row = cx.debug_bounds("worktree-row").expect("the row draws");
    let at = row.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    for selector in [
        "worktree-row-menu",
        "worktree-menu-chat",
        "worktree-menu-folder",
        "worktree-menu-remove",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the row menu carries {selector}"
        );
    }

    // a menu row closes the card and asks the store for its verb
    while net_rx.try_recv().is_ok() {}
    let folder_row = cx
        .debug_bounds("worktree-menu-folder")
        .expect("the Open folder row draws");
    cx.simulate_click(folder_row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    match net_rx.try_recv().expect("the row runs the verb") {
        NetCommand::OpenFolder { path: opened } => assert_eq!(opened, path),
        _ => panic!("Open folder sent another command"),
    }
    assert!(
        cx.debug_bounds("worktree-row-menu").is_none(),
        "running a row closes the card"
    );

    // Escape closes what right-click opened, before the page under it sees it
    let row = cx.debug_bounds("worktree-row").expect("the row draws");
    let at = row.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("worktree-row-menu").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("worktree-row-menu").is_none(),
        "Escape takes the row card down"
    );

    // the keyboard door: arrows put a cursor on the row, Shift+F10 opens the
    // same card for it
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("worktree-row-menu").is_some(),
        "Shift+F10 opens the cursor row's card"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("worktree-row-menu").is_none());
}

/// The list carries the creation date where the checkout folder has one, and a
/// missing checkout dims to its Remove verb: Chat here and Open folder are not
/// drawn for a folder that is gone.
#[gpui_kit::gpui::test]
fn the_list_shows_created_dates_and_hides_verbs_for_a_missing_checkout(
    cx: &mut gpui::TestAppContext,
) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });
    let created = SystemTime::now() - Duration::from_secs(3 * 60 * 60);
    store.update(cx, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(vec![
                    warp_station_core::model::WorktreeRow {
                        path: "/probe/repo/.worktrees/agent-one".into(),
                        branch: "agent/one".into(),
                        dirty: 1,
                        ahead: 2,
                        behind: 0,
                        created: Some(created),
                        missing: false,
                    },
                    warp_station_core::model::WorktreeRow {
                        path: "/probe/repo/.worktrees/agent-two".into(),
                        branch: "agent/two".into(),
                        dirty: 0,
                        ahead: 0,
                        behind: 0,
                        created: None,
                        missing: true,
                    },
                ]),
            },
            cx,
        );
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("worktree-list").is_some(),
        "the rows share one list surface"
    );
    assert!(
        cx.debug_bounds("worktree-created:/probe/repo/.worktrees/agent-one")
            .is_some(),
        "a checkout with a birth time shows its creation date"
    );
    assert!(
        cx.debug_bounds("worktree-created:/probe/repo/.worktrees/agent-two")
            .is_none(),
        "a missing checkout has no date to show"
    );
    assert!(
        cx.debug_bounds("worktree-missing:/probe/repo/.worktrees/agent-two")
            .is_some(),
        "a prunable checkout wears the missing chip"
    );
    assert!(
        cx.debug_bounds("worktree-missing:/probe/repo/.worktrees/agent-one")
            .is_none(),
        "a live checkout is not missing"
    );

    for selector in [
        "worktree-chat:/probe/repo/.worktrees/agent-one",
        "worktree-folder:/probe/repo/.worktrees/agent-one",
        "worktree-remove:/probe/repo/.worktrees/agent-one",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector} renders");
    }
    for selector in [
        "worktree-chat:/probe/repo/.worktrees/agent-two",
        "worktree-folder:/probe/repo/.worktrees/agent-two",
    ] {
        assert!(
            cx.debug_bounds(selector).is_none(),
            "{selector} is hidden for a missing checkout"
        );
    }
    assert!(
        cx.debug_bounds("worktree-remove:/probe/repo/.worktrees/agent-two")
            .is_some(),
        "Remove stays for a missing checkout"
    );
}

/// The row card follows the same table as the row: a missing checkout's
/// right-click card carries Remove alone.
#[gpui_kit::gpui::test]
fn a_missing_worktree_row_keeps_only_remove_in_its_menu(cx: &mut gpui::TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("repo", "/probe/repo")]);
        store.select_repo("/probe/repo", cx);
        store
    });
    store.update(cx, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/repo".into(),
                result: Ok(vec![warp_station_core::model::WorktreeRow {
                    path: "/probe/repo/.worktrees/agent-two".into(),
                    branch: "agent/two".into(),
                    dirty: 0,
                    ahead: 0,
                    behind: 0,
                    created: None,
                    missing: true,
                }]),
            },
            cx,
        );
    });

    let (_window, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let row = cx.debug_bounds("worktree-row").expect("the row draws");
    let at = row.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("worktree-row-menu").is_some(),
        "the row card opens"
    );
    assert!(
        cx.debug_bounds("worktree-menu-remove").is_some(),
        "Remove is the one verb left"
    );
    assert!(
        cx.debug_bounds("worktree-menu-chat").is_none(),
        "Chat here is hidden for a missing checkout"
    );
    assert!(
        cx.debug_bounds("worktree-menu-folder").is_none(),
        "Open folder is hidden for a missing checkout"
    );
}
