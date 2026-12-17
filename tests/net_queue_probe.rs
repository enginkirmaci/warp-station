//! The net loop runs its passes one at a time, so the reads the rail waits on
//! must not queue behind them. These drive the real net thread with a stand-in
//! `gh` whose timing they control.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use warp_station::net::{GitAction, MergeActionKind, NetCommand, UiEvent, spawn_net_thread};

/// Keep the net thread's single-instance door out of the developer's real
/// `~/.warp/station`: every test in this binary shares the first scratch dir.
fn scratch_ipc_dir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir =
            std::env::temp_dir().join(format!("warp-station-probe-ipc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: this test binary's tests all call this before spawning the
        // net thread; no other thread reads the variable before it is set.
        unsafe { std::env::set_var("WARP_STATION_IPC_DIR", &dir) };
    });
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "warp-station-probe-net-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// A `gh` that logs each run, then takes `seconds` to answer nothing.
fn fake_gh(dir: &Path, seconds: u32) -> String {
    let path = dir.join("gh");
    let log = dir.join("gh.log");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\necho run >> \"{}\"\nsleep {seconds}\n",
            log.display()
        ),
    )
    .expect("fake gh");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    path.display().to_string()
}

fn gh_runs(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("gh.log"))
        .map(|log| log.lines().count())
        .unwrap_or(0)
}

#[test]
fn a_changes_read_does_not_wait_out_a_pass_ahead_of_it() {
    scratch_ipc_dir();
    let dir = scratch_dir("pass");
    let gh_exe = fake_gh(&dir, 3);
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    cmd_tx
        .send_blocking(NetCommand::GitHubPass {
            folders: vec![dir.clone()],
            gh_exe,
        })
        .expect("send");
    let deadline = Instant::now() + Duration::from_secs(2);
    while gh_runs(&dir) == 0 {
        assert!(Instant::now() < deadline, "the pass never started");
        std::thread::sleep(Duration::from_millis(10));
    }

    cmd_tx
        .send_blocking(NetCommand::LoadChanges {
            folder: dir.clone(),
        })
        .expect("send");

    loop {
        match evt_rx.recv_blocking() {
            Ok(UiEvent::ChangesLoaded { folder, .. }) => {
                assert_eq!(folder, dir.to_string_lossy());
                break;
            }
            Ok(UiEvent::GitHubSettled { .. }) => {
                panic!("the read queued behind the pass instead of overtaking it")
            }
            Ok(_) => continue,
            Err(err) => panic!("event channel closed: {err}"),
        }
    }

    drop(cmd_tx);
    let _ = handle.join();
}

/// A repository with an unborn HEAD cannot answer a normal status probe; the
/// workspace read must still settle its row with a zeroed probe instead of
/// sending only the Changes answer.
#[test]
fn a_read_of_an_unborn_repository_still_settles_its_status() {
    scratch_ipc_dir();
    let dir = scratch_dir("unborn-status");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).expect("scratch repo");
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .expect("git init");
    assert!(status.success(), "scratch repo initialised");

    let (handle, cmd_tx, evt_rx) = spawn_net_thread();
    cmd_tx
        .send_blocking(NetCommand::LoadChanges {
            folder: repo.clone(),
        })
        .expect("send");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "no status settle ever arrived");
        match evt_rx.recv_blocking() {
            Ok(UiEvent::StatusSettled { probes }) => {
                assert_eq!(probes.len(), 1);
                assert_eq!(probes[0].folder_path, repo.to_string_lossy());
                assert_eq!(probes[0].modified_count, 0);
                break;
            }
            Ok(UiEvent::ChangesLoaded { .. }) => {
                panic!("the workspace read settled Changes without settling status")
            }
            Ok(_) => continue,
            Err(err) => panic!("event channel closed: {err}"),
        }
    }

    drop(cmd_tx);
    let _ = handle.join();
}

/// A full status pass is versioned so the store can drop an older pass that
/// lands after a mutation; the plain `StatusSettled` remains the authoritative
/// workspace-read answer.
#[test]
fn a_probe_pass_reports_the_epoch_it_captured() {
    scratch_ipc_dir();
    let dir = scratch_dir("probe-epoch");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).expect("scratch repo");

    let (handle, cmd_tx, evt_rx) = spawn_net_thread();
    cmd_tx
        .send_blocking(NetCommand::ProbeAll {
            folders: vec![repo.clone()],
        })
        .expect("send");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "the status pass never reported");
        match evt_rx.recv_blocking() {
            Ok(UiEvent::StatusProbed { probes }) => {
                assert_eq!(probes.len(), 1);
                let (probe, capture) = &probes[0];
                assert_eq!(probe.folder_path, repo.to_string_lossy());
                assert!(*capture > 0, "a pass stamps the epoch it started at");
                break;
            }
            Ok(_) => continue,
            Err(err) => panic!("event channel closed: {err}"),
        }
    }

    drop(cmd_tx);
    let _ = handle.join();
}

/// ↑↓ through the list asks once per row, and `gh` is a network round trip per
/// call: only the row the burst lands on may reach it.
#[test]
fn a_burst_of_detail_requests_runs_gh_once() {
    scratch_ipc_dir();
    let dir = scratch_dir("burst");
    let gh_exe = fake_gh(&dir, 0);
    let folders: Vec<PathBuf> = ["one", "two", "three"]
        .iter()
        .map(|name| {
            let folder = dir.join(name);
            std::fs::create_dir_all(&folder).expect("scratch folder");
            folder
        })
        .collect();
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    for folder in &folders {
        cmd_tx
            .send_blocking(NetCommand::GitHubDetails {
                folder: folder.clone(),
                gh_exe: gh_exe.clone(),
            })
            .expect("send");
    }

    loop {
        match evt_rx.recv_blocking() {
            Ok(UiEvent::GitHubDetailsLoaded { folder, .. }) => {
                assert_eq!(folder, folders[2].to_string_lossy(), "the last row answers");
                break;
            }
            Ok(_) => continue,
            Err(err) => panic!("event channel closed: {err}"),
        }
    }
    assert_eq!(gh_runs(&dir), 1, "the burst reaches gh once");

    drop(cmd_tx);
    let _ = handle.join();
}

/// Git actions have their own per-repository lane: a user action must not wait
/// behind a slow activity sweep (the lane used to be shared with it).
#[test]
fn a_git_action_does_not_wait_behind_an_activity_pass() {
    scratch_ipc_dir();
    let dir = scratch_dir("action-lane");
    let gh_exe = fake_gh(&dir, 1);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).expect("scratch repo");
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .expect("git init");
    assert!(status.success(), "scratch repo initialised");
    std::fs::write(repo.join("a.txt"), "one\n").expect("scratch file");

    let (handle, cmd_tx, evt_rx) = spawn_net_thread();
    cmd_tx
        .send_blocking(NetCommand::GitHubPass {
            folders: vec![repo.clone()],
            gh_exe,
        })
        .expect("send");
    let deadline = Instant::now() + Duration::from_secs(2);
    while gh_runs(&dir) == 0 {
        assert!(Instant::now() < deadline, "the pass never started");
        std::thread::sleep(Duration::from_millis(10));
    }

    cmd_tx
        .send_blocking(NetCommand::Git {
            folder: repo.clone(),
            action: GitAction::Stage("a.txt".into()),
        })
        .expect("send");

    loop {
        match evt_rx.recv_blocking() {
            Ok(UiEvent::GitDone { folder, .. }) => {
                assert_eq!(folder, repo.to_string_lossy());
                break;
            }
            Ok(UiEvent::GitHubSettled { .. }) => {
                panic!("the git action waited behind the activity pass")
            }
            Ok(_) => continue,
            Err(err) => panic!("event channel closed: {err}"),
        }
    }

    drop(cmd_tx);
    let _ = handle.join();
}

/// Hidden Worktrees listings follow the selected repository, so a rapid switch
/// across three rows waits once and runs only the newest cheap listing.
#[test]
fn a_burst_of_hidden_worktree_listings_runs_only_the_last() {
    scratch_ipc_dir();
    let dir = scratch_dir("worktree-burst");
    let folders: Vec<PathBuf> = ["one", "two", "three"]
        .iter()
        .map(|name| {
            let folder = dir.join(name);
            std::fs::create_dir_all(&folder).expect("scratch folder");
            folder
        })
        .collect();
    let (handle, cmd_tx, evt_rx) = spawn_net_thread();

    for folder in &folders {
        cmd_tx
            .send_blocking(NetCommand::WorktreesList {
                folder: folder.clone(),
            })
            .expect("send");
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        assert!(Instant::now() < deadline, "the newest listing never landed");
        match evt_rx.recv_blocking() {
            Ok(UiEvent::WorktreesListed { folder, .. }) => {
                assert_eq!(
                    folder,
                    folders[2].to_string_lossy(),
                    "only the newest selected repository's listing runs"
                );
                break;
            }
            Ok(_) => continue,
            Err(err) => panic!("event channel closed: {err}"),
        }
    }

    // the superseded asks were dropped, not merely delayed behind the last one
    let quiet_until = Instant::now() + Duration::from_millis(250);
    while Instant::now() < quiet_until {
        match evt_rx.try_recv() {
            Ok(UiEvent::WorktreesListed { folder, .. }) => {
                panic!("superseded listing for {folder} still ran")
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }

    drop(cmd_tx);
    let _ = handle.join();
}

/// A merge action is a git writer too: on a repository that is already running
/// a slow git action it waits for that repository's lock, while another
/// repository's merge action goes straight through.
#[test]
fn a_merge_action_waits_for_its_own_repository_only() {
    scratch_ipc_dir();
    let dir = scratch_dir("merge-locks");
    let repo_a = dir.join("alpha");
    let repo_b = dir.join("beta");
    for repo in [&repo_a, &repo_b] {
        std::fs::create_dir_all(repo).expect("scratch repo");
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repo)
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?}");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "probe@example.com"]);
        run(&["config", "user.name", "probe"]);
        std::fs::write(repo.join("a.txt"), "one\n").expect("scratch file");
        run(&["add", "a.txt"]);
        run(&["commit", "-qm", "init"]);
    }

    // A pre-commit hook holds alpha's git action open long enough to queue
    // merge actions behind it, and tells the test when it has started.
    let started = repo_a.join("hook-started");
    let hook = repo_a.join(".git/hooks/pre-commit");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\ntouch \"{}\"\nsleep 1\n",
            started.to_string_lossy()
        ),
    )
    .expect("hook");
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::fs::write(repo_a.join("a.txt"), "changed\n").expect("edit");
    let status = std::process::Command::new("git")
        .args(["add", "a.txt"])
        .current_dir(&repo_a)
        .status()
        .expect("git add");
    assert!(status.success());

    let (handle, cmd_tx, evt_rx) = spawn_net_thread();
    cmd_tx
        .send_blocking(NetCommand::Git {
            folder: repo_a.clone(),
            action: GitAction::Commit("slow".into()),
        })
        .expect("send");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !started.exists() {
        assert!(Instant::now() < deadline, "the commit hook never started");
        std::thread::sleep(Duration::from_millis(10));
    }

    for (folder, path) in [(&repo_a, "a.txt"), (&repo_b, "a.txt")] {
        cmd_tx
            .send_blocking(NetCommand::MergeAction {
                folder: folder.clone(),
                path: path.to_string(),
                action: MergeActionKind::Stage,
            })
            .expect("send");
    }

    let mut order: Vec<&'static str> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(6);
    while order.len() < 3 {
        assert!(Instant::now() < deadline, "timed out waiting for settle");
        match evt_rx.recv_blocking() {
            Ok(UiEvent::GitDone { folder, .. }) if folder == repo_a.to_string_lossy() => {
                order.push("git-a");
            }
            Ok(UiEvent::MergeActionDone { folder, .. }) if folder == repo_a.to_string_lossy() => {
                order.push("merge-a");
            }
            Ok(UiEvent::MergeActionDone { folder, .. }) if folder == repo_b.to_string_lossy() => {
                order.push("merge-b");
            }
            Ok(_) => {}
            Err(err) => panic!("event channel closed: {err}"),
        }
    }
    let at = |label: &str| order.iter().position(|seen| *seen == label).unwrap();
    assert!(
        at("merge-b") < at("git-a"),
        "beta's merge action was not held behind alpha's commit: {order:?}"
    );
    assert!(
        at("git-a") < at("merge-a"),
        "alpha's merge action did not wait for alpha's lock: {order:?}"
    );

    drop(cmd_tx);
    let _ = handle.join();
}
