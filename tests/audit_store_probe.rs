//! Probes for the store/net audit fixes: in-flight coalescing intents, status
//! generations, per-platform freshness, History reloads, worktree force reads,
//! palette/overview tab reloads and the Azure open-state switch.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::azure::{AzureItem, AzureSnapshot};
use warp_station_core::github::{GitHubSnapshot, PullAction};
use warp_station_core::model::{GitCommitInfo, WorktreeRow};
use warp_station_core::repo_store::{RepoEntry, StatusProbe};
use warp_station_core::settings::SettingsService;

fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home = std::env::temp_dir().join(format!(
            "warp-station-audit-store-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        // SAFETY: process-global env; every probe here calls this first.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
        }
    });
}

fn scratch_service(name: &str) -> Arc<SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-audit-store-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    Arc::new(SettingsService::at(path))
}

fn fake_gh(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "warp-station-audit-gh-{tag}-{}",
        std::process::id()
    ));
    std::fs::write(&path, b"").expect("scratch gh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

fn entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: PathBuf::from(path),
        solution_path: None,
        tags: Vec::new(),
        git_branch_name: Some("main".into()),
        git_modified_count: 3,
        git_to_push_count: 1,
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

fn open_store(
    cx: &mut TestAppContext,
    name: &str,
    github: bool,
    azure: bool,
) -> (gpui::Entity<Store>, async_channel::Receiver<NetCommand>) {
    let service = scratch_service(name);
    let gh = fake_gh(name);
    service
        .update(|settings| {
            settings.notifications.enabled = false;
            settings.repos.enable_github = github;
            settings.repos.enable_azure_devops = azure;
            settings.repos.github_executable = gh.to_string_lossy().to_string();
            settings.repos.azure_devops_pat = "pat".into();
        })
        .expect("scratch settings update");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(net_tx, service.clone());
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.selected_repo = Some("/probe/alpha".into());
        store
    });
    (store, net_rx)
}

fn drain(rx: &async_channel::Receiver<NetCommand>) -> Vec<NetCommand> {
    let mut commands = Vec::new();
    while let Ok(command) = rx.try_recv() {
        commands.push(command);
    }
    commands
}

fn github_passes(commands: &[NetCommand], folder: &str) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                NetCommand::GitHubPass { folders, .. }
                    if folders.iter().any(|path| path == std::path::Path::new(folder))
            )
        })
        .count()
}

fn azure_passes(commands: &[NetCommand], folder: &str) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                NetCommand::AzurePass { folders, .. }
                    if folders.iter().any(|path| path == std::path::Path::new(folder))
            )
        })
        .count()
}

fn worktrees_full(commands: &[NetCommand], folder: &str) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                NetCommand::Worktrees { folder: path } if path == std::path::Path::new(folder)
            )
        })
        .count()
}

fn worktrees_list(commands: &[NetCommand], folder: &str) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                NetCommand::WorktreesList { folder: path } if path == std::path::Path::new(folder)
            )
        })
        .count()
}

fn load_changes(commands: &[NetCommand], folder: &str) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                NetCommand::LoadChanges { folder: path } if path == std::path::Path::new(folder)
            )
        })
        .count()
}

fn load_history(commands: &[NetCommand], folder: &str) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                NetCommand::LoadHistory { folder: path } if path == std::path::Path::new(folder)
            )
        })
        .count()
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

const ALPHA: &str = "/probe/alpha";

/// A post-action pass kick while the previous pass is still out must run one
/// fresh pass once that pass settles, even though the first settle stamped the
/// folder as fresh.
#[gpui::test]
fn a_post_action_refresh_rechecks_after_the_in_flight_github_pass(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "recheck-action", true, false);
    drain(&net_rx);
    let folder = PathBuf::from(ALPHA);

    cx.update_entity(&store, |store, _| {
        assert!(store.kick_github_pass(std::slice::from_ref(&folder)));
    });
    assert_eq!(
        drain(&net_rx)
            .iter()
            .filter(|c| matches!(c, NetCommand::GitHubPass { .. }))
            .count(),
        1
    );

    // A merge/comment/create-style handler asks for a fresh pass while the
    // first one is still out.
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitHubPullActed {
                folder: ALPHA.into(),
                number: 4,
                action: PullAction::Approve,
                result: Ok(()),
            },
            cx,
        );
    });
    let between = drain(&net_rx);
    assert_eq!(
        github_passes(&between, ALPHA),
        0,
        "the forced ask is queued, not sent over the in-flight pass"
    );

    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    ALPHA.into(),
                    GitHubSnapshot {
                        available: true,
                        ..Default::default()
                    },
                )],
            },
            cx,
        );
    });
    let after = drain(&net_rx);
    assert_eq!(
        github_passes(&after, ALPHA),
        1,
        "the settle sends the forced recheck once"
    );

    // The recheck pass itself is now in flight; settling it must not loop.
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    ALPHA.into(),
                    GitHubSnapshot {
                        available: true,
                        ..Default::default()
                    },
                )],
            },
            cx,
        );
    });
    assert_eq!(
        github_passes(&drain(&net_rx), ALPHA),
        0,
        "one recheck, not a loop"
    );
}

/// The panel's explicit Refresh while a pass is out re-asks after that pass;
/// the recheck is a background pass, not an extra read the buttons wait on.
#[gpui::test]
fn an_explicit_refresh_while_a_pass_is_in_flight_rechecks_after_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "recheck-refresh", true, false);
    drain(&net_rx);
    let folder = PathBuf::from(ALPHA);

    cx.update_entity(&store, |store, _| {
        store.kick_github_pass(std::slice::from_ref(&folder));
    });
    drain(&net_rx);

    cx.update_entity(&store, |store, cx| store.refresh_panel(cx));
    let asked = drain(&net_rx);
    assert_eq!(
        github_passes(&asked, ALPHA),
        0,
        "the refresh reuses the in-flight answer's slot"
    );
    assert!(
        cx.read_entity(&store, |store, _| store.panel_refreshing()),
        "the refresh is busy while the pass is out"
    );

    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    ALPHA.into(),
                    GitHubSnapshot {
                        available: true,
                        ..Default::default()
                    },
                )],
            },
            cx,
        );
    });
    let rechecked = drain(&net_rx);
    assert_eq!(
        github_passes(&rechecked, ALPHA),
        1,
        "the refresh rechecks after the old pass"
    );
    assert!(
        cx.read_entity(&store, |store, _| store.panel_refreshing()),
        "the workspace read still holds the spinner"
    );

    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: ALPHA.into(),
                snapshot: None,
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: Vec::new(),
            },
            cx,
        );
    });
    // the changes read is done; the recheck runs in the background
    assert!(!cx.read_entity(&store, |store, _| store.panel_refreshing()));
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    ALPHA.into(),
                    GitHubSnapshot {
                        available: true,
                        ..Default::default()
                    },
                )],
            },
            cx,
        );
    });
    assert!(
        !cx.read_entity(&store, |store, _| store.panel_refreshing()),
        "the recheck answer does not disturb the settled buttons"
    );
}

/// An old status pass landing after a fresh workspace read must not replace it
/// (nor flip the merge rail with its stale merge flag).
#[gpui::test]
fn an_old_status_pass_landing_after_a_fresh_read_is_ignored(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, _net_rx) = open_store(cx, "probe-epoch", false, false);

    // A background pass captured at an early epoch is new to the store.
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::StatusProbed {
                probes: vec![(
                    StatusProbe {
                        folder_path: ALPHA.into(),
                        modified_count: 7,
                        ..Default::default()
                    },
                    1,
                )],
            },
            cx,
        );
    });
    assert_eq!(
        cx.read_entity(&store, |store, _| store.repos[0].git_modified_count),
        7
    );

    // A fresh workspace read (selection / refresh / an action's own settle)
    // raises the folder's floor.
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![StatusProbe {
                    folder_path: ALPHA.into(),
                    modified_count: 0,
                    ..Default::default()
                }],
            },
            cx,
        );
    });
    assert_eq!(
        cx.read_entity(&store, |store, _| store.repos[0].git_modified_count),
        0
    );

    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::StatusProbed {
                probes: vec![(
                    StatusProbe {
                        folder_path: ALPHA.into(),
                        modified_count: 7,
                        merge: Some(warp_station_core::git::merge::MergeOperation::Merge),
                        ..Default::default()
                    },
                    1,
                )],
            },
            cx,
        );
    });
    cx.read_entity(&store, |store, _| {
        assert_eq!(
            store.repos[0].git_modified_count, 0,
            "the old pass's count did not overwrite the fresh read"
        );
        assert!(
            !store.merge_ops.contains_key(ALPHA),
            "the old pass's merge flag did not revive the rail item"
        );
    });
}

/// One platform's successful pass must not make the other platform look fresh:
/// a GitHub answer does not suppress the Azure retry on a hidden tab select.
#[gpui::test]
fn a_github_success_does_not_suppress_the_azure_retry(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "per-source-freshness", true, true);
    drain(&net_rx);

    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    ALPHA.into(),
                    GitHubSnapshot {
                        available: true,
                        ..Default::default()
                    },
                )],
            },
            cx,
        );
        store.on_net_event(
            UiEvent::AzureSettled {
                items: vec![(
                    ALPHA.into(),
                    AzureSnapshot {
                        available: false,
                        ..Default::default()
                    },
                )],
            },
            cx,
        );
    });
    drain(&net_rx);

    cx.update_entity(&store, |store, cx| {
        store.select_detail_tab(WorkspaceTab::PullRequests, cx);
    });
    let asked = drain(&net_rx);
    assert_eq!(
        azure_passes(&asked, ALPHA),
        1,
        "the failed Azure platform is retried although GitHub is fresh"
    );
    assert_eq!(
        github_passes(&asked, ALPHA),
        0,
        "the fresh GitHub platform stays quiet"
    );
}

/// A commit/push on the History tab refreshes its commit list and unpushed
/// markers without waiting for a tab switch; a loaded History does the same
/// even while another tab is showing.
#[gpui::test]
fn a_git_action_refreshes_a_loaded_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "history-reload", false, false);
    drain(&net_rx);

    cx.update_entity(&store, |store, _| store.detail_tab = WorkspaceTab::History);
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: ALPHA.into(),
                label: "commit",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: Some("1234567".into()),
                detail: None,
            },
            cx,
        );
    });
    let commands = drain(&net_rx);
    assert_eq!(
        load_history(&commands, ALPHA),
        1,
        "History on screen reloads after the action"
    );

    // History loaded but the Changes tab is showing: its markers still refresh.
    cx.update_entity(&store, |store, cx| {
        store.detail_tab = WorkspaceTab::Changes;
        store.on_net_event(
            UiEvent::HistoryLoaded {
                folder: ALPHA.into(),
                commits: vec![GitCommitInfo {
                    hash: "1234567".into(),
                    subject: "old".into(),
                    author: None,
                    date: chrono::Local::now(),
                }],
                unpushed: None,
            },
            cx,
        );
    });
    drain(&net_rx);
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: ALPHA.into(),
                label: "push",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
    });
    let commands = drain(&net_rx);
    assert_eq!(
        load_history(&commands, ALPHA),
        1,
        "a loaded History reloads even when its tab is hidden"
    );
}

/// A forced full worktree read while one is in flight drops the stale answer
/// and runs a second full read; the rows only come from the new answer.
#[gpui::test]
fn a_forced_worktree_read_waits_for_the_in_flight_full_read(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "worktree-recheck-full", false, false);
    drain(&net_rx);
    cx.update_entity(&store, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx);
    });
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_full(&asked, ALPHA),
        1,
        "opening the tab asks for full rows"
    );

    cx.update_entity(&store, |store, cx| store.refresh_panel(cx));
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_full(&asked, ALPHA),
        0,
        "the refresh waits for the read in flight"
    );

    let stale = WorktreeRow {
        path: "/probe/alpha/.worktrees/stale".into(),
        branch: "stale".into(),
        dirty: 0,
        ahead: 0,
        behind: 0,
        created: None,
        missing: false,
    };
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: ALPHA.into(),
                result: Ok(vec![stale]),
            },
            cx,
        );
    });
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_full(&asked, ALPHA),
        1,
        "the forced full read runs after the old one"
    );
    assert!(
        cx.read_entity(&store, |store, _| store
            .worktree_load(ALPHA)
            .is_some_and(|load| load.rows.is_empty())),
        "the stale answer did not win"
    );

    let fresh = WorktreeRow {
        path: "/probe/alpha/.worktrees/fresh".into(),
        branch: "fresh".into(),
        dirty: 1,
        ahead: 1,
        behind: 0,
        created: None,
        missing: false,
    };
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: ALPHA.into(),
                result: Ok(vec![fresh]),
            },
            cx,
        );
    });
    cx.read_entity(&store, |store, _| {
        let load = store.worktree_load(ALPHA).expect("load exists");
        assert_eq!(load.rows.len(), 1);
        assert_eq!(load.rows[0].branch, "fresh");
    });
}

/// The same pending rule for the hidden tab's cheap listing.
#[gpui::test]
fn a_forced_hidden_listing_rechecks_after_the_in_flight_listing(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "worktree-recheck-list", false, false);
    cx.update_entity(&store, |store, _| store.detail_tab = WorkspaceTab::Changes);
    drain(&net_rx);
    cx.update_entity(&store, |store, cx| store.refresh_panel(cx));
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_list(&asked, ALPHA),
        1,
        "the hidden refresh asks for the cheap list"
    );

    cx.update_entity(&store, |store, cx| store.refresh_panel(cx));
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_list(&asked, ALPHA),
        0,
        "it waits for the listing in flight"
    );

    let stale = WorktreeRow {
        path: "/probe/alpha/.worktrees/stale".into(),
        branch: "stale".into(),
        dirty: 0,
        ahead: 0,
        behind: 0,
        created: None,
        missing: false,
    };
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesListed {
                folder: ALPHA.into(),
                result: Ok(vec![stale]),
            },
            cx,
        );
    });
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_list(&asked, ALPHA),
        1,
        "the forced listing runs after the old one"
    );
    assert!(
        cx.read_entity(&store, |store, _| store
            .worktree_load(ALPHA)
            .is_some_and(|load| load.rows.is_empty())),
        "the stale listing did not win"
    );

    let fresh = WorktreeRow {
        path: "/probe/alpha/.worktrees/fresh".into(),
        branch: "fresh".into(),
        dirty: 0,
        ahead: 0,
        behind: 0,
        created: None,
        missing: false,
    };
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesListed {
                folder: ALPHA.into(),
                result: Ok(vec![fresh]),
            },
            cx,
        );
    });
    cx.read_entity(&store, |store, _| {
        let load = store.worktree_load(ALPHA).expect("load exists");
        assert_eq!(load.rows.len(), 1);
        assert_eq!(load.rows[0].branch, "fresh");
    });
}

/// A worktree removal while the tab's full read is out asks for a fresh full
/// read after the stale answer instead of letting the removed row survive.
#[gpui::test]
fn a_worktree_removal_rechecks_the_read_in_flight(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "worktree-removal", false, false);
    drain(&net_rx);
    cx.update_entity(&store, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Worktrees, cx)
    });
    drain(&net_rx);

    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreeRemoved {
                folder: ALPHA.into(),
                path: "/probe/alpha/.worktrees/stale".into(),
                force: false,
                result: Ok(()),
            },
            cx,
        );
    });
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_full(&asked, ALPHA),
        0,
        "the removal waits for the read in flight"
    );

    let stale = WorktreeRow {
        path: "/probe/alpha/.worktrees/stale".into(),
        branch: "stale".into(),
        dirty: 0,
        ahead: 0,
        behind: 0,
        created: None,
        missing: false,
    };
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: ALPHA.into(),
                result: Ok(vec![stale]),
            },
            cx,
        );
    });
    let asked = drain(&net_rx);
    assert_eq!(
        worktrees_full(&asked, ALPHA),
        1,
        "the post-removal read runs after the old one"
    );
    assert!(
        cx.read_entity(&store, |store, _| store
            .worktree_load(ALPHA)
            .is_some_and(|load| load.rows.is_empty())),
        "the removed row did not come back from the stale answer"
    );
}

/// Reopening an Azure pull request asks for its record again; a repository
/// switch clears its open record, armed confirm and requested keys.
#[gpui::test]
fn reopening_an_azure_pull_and_switching_repos_clears_the_open_state(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let (store, net_rx) = open_store(cx, "azure-open-state", false, true);
    drain(&net_rx);
    let item = || AzureItem {
        number: 7,
        title: "pr".into(),
        ..Default::default()
    };

    cx.update_entity(&store, |store, cx| store.open_azure_pull(item(), cx));
    let asked = drain(&net_rx);
    assert!(
        asked.iter().any(|command| matches!(
            command,
            NetCommand::AzurePullDetail { folder, number: 7, .. }
                if folder == std::path::Path::new(ALPHA)
        )),
        "the first open asks for the record"
    );
    cx.update_entity(&store, |store, cx| {
        assert!(store.close_azure_pull(cx));
    });
    drain(&net_rx);
    cx.update_entity(&store, |store, cx| store.open_azure_pull(item(), cx));
    let asked = drain(&net_rx);
    assert!(
        asked.iter().any(|command| matches!(
            command,
            NetCommand::AzurePullDetail { folder, number: 7, .. }
                if folder == std::path::Path::new(ALPHA)
        )),
        "reopening asks again instead of reusing the old requested key"
    );

    cx.update_entity(&store, |store, cx| store.ask_abandon_azure(cx));
    assert!(cx.read_entity(&store, |store, _| store.confirm_azure_abandon.is_some()));
    cx.update_entity(&store, |store, cx| store.select_repo("/probe/beta", cx));
    drain(&net_rx);
    cx.read_entity(&store, |store, _| {
        assert!(
            store.open_azure_pull.is_none(),
            "the old repo's Azure PR is gone"
        );
        assert!(
            store.confirm_azure_abandon.is_none(),
            "the old repo's abandon confirm is gone"
        );
        assert!(
            store.open_activity(true).is_none(),
            "the old repo's open item does not leak into the new selection"
        );
    });

    cx.update_entity(&store, |store, cx| store.select_repo(ALPHA, cx));
    drain(&net_rx);
    cx.update_entity(&store, |store, cx| store.open_azure_pull(item(), cx));
    let asked = drain(&net_rx);
    assert!(
        asked.iter().any(|command| matches!(
            command,
            NetCommand::AzurePullDetail { folder, number: 7, .. }
                if folder == std::path::Path::new(ALPHA)
        )),
        "coming back to the repo and reopening asks again"
    );
}

/// The command palette's tab rows reload a hidden tab like a tab-strip click.
#[gpui::test]
fn the_palette_reloads_the_hidden_tab_it_opens(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    scratch_home();
    let service = scratch_service("palette-tab");
    service
        .update(|settings| settings.notifications.enabled = false)
        .expect("settings");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, service.clone());
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", ALPHA)]);
        store.select_repo(ALPHA, cx);
        store
    });
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::HistoryLoaded {
                folder: ALPHA.into(),
                commits: vec![GitCommitInfo {
                    hash: "1234567".into(),
                    subject: "old".into(),
                    author: None,
                    date: chrono::Local::now(),
                }],
                unpushed: None,
            },
            cx,
        );
    });
    drain(&net_rx);
    let (_window, vcx) =
        cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    draw(vcx);
    drain(&net_rx);

    vcx.simulate_keystrokes("ctrl-p");
    vcx.simulate_input("show the ");
    draw(vcx);
    vcx.simulate_keystrokes("down");
    draw(vcx);
    vcx.simulate_keystrokes("enter");
    draw(vcx);

    assert_eq!(
        vcx.read_entity(&store, |store, _| store.detail_tab),
        WorkspaceTab::History,
        "the palette opened History"
    );
    let asked = drain(&net_rx);
    assert_eq!(
        load_changes(&asked, ALPHA),
        1,
        "the palette tab reloads changes"
    );
    assert_eq!(
        load_history(&asked, ALPHA),
        1,
        "and a loaded History reloads its list"
    );
}

/// The Overview's Review link reloads the Changes tab it opens.
#[gpui::test]
fn the_overview_review_link_reloads_changes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    scratch_home();
    let service = scratch_service("overview-link");
    service
        .update(|settings| settings.notifications.enabled = false)
        .expect("settings");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, service.clone());
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", ALPHA)]);
        store.select_repo(ALPHA, cx);
        store
    });
    drain(&net_rx);
    let (_window, vcx) =
        cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    draw(vcx);
    drain(&net_rx);

    let review = vcx
        .debug_bounds("insp-commit")
        .expect("the Overview's Review link draws");
    vcx.simulate_click(review.center(), gpui::Modifiers::default());
    draw(vcx);
    let asked = drain(&net_rx);
    assert_eq!(
        vcx.read_entity(&store, |store, _| store.detail_tab),
        WorkspaceTab::Changes,
        "the link opened Changes"
    );
    assert_eq!(load_changes(&asked, ALPHA), 1, "and reloads it");
}
