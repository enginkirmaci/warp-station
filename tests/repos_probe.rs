//! Headless probes for the repos page's flows: real Store + MainWindow pairs
//! drawn in a test window, covering the toasts, the sheet's branch picker, the
//! background passes, the dialogs and the folder grouping.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::store::Store;
use warp_station::store::projection::ProjectedRow;
use warp_station::ui::window::MainWindow;
use warp_station_core::repo_store::RepoEntry;

mod common;

/// Points HOME at a scratch folder: `Store::new` reads the settings file under
/// it, and what a probe saves must never reach the developer's real one.
fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home =
            std::env::temp_dir().join(format!("warp-station-repos-probe-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        // The suite's app registry names a fake warp-agent GUI with its
        // companion beside it for every AI gate in these probes.
        common::install_fake_warp_agent(&home);
        // SAFETY: process-global env; every probe here calls this first.
        // USERPROFILE too: Windows resolves the data root from it first, and
        // a HOME-only redirect leaves the real ~/.warp live for a save.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
        };
    });
}

fn entry(name: &str, path: &str, tags: &[&str]) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: PathBuf::from(path),
        solution_path: None,
        tags: tags.iter().map(|t| t.to_string()).collect(),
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

fn fake_store(cx: &mut TestAppContext) -> gpui::Entity<Store> {
    let (net_tx, _net_rx) = async_channel::unbounded();
    cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        // pin the flat layout: the developer's live settings must never
        // re-shape the probes' row math (the grouping probes seed their own
        // scratch-settings store)
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &["favorites"]),
            entry("beta", "/probe/beta", &[]),
            entry("gamma", "/probe/gamma", &[]),
        ]);
        store
    })
}

/// A list-head dropdown opens under the control it belongs to, not over the
/// rows at the top of the pane.
#[gpui::test]
fn the_sort_menu_opens_below_its_button(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let button = cx
        .debug_bounds("sort-button")
        .expect("the sort button draws");
    let at = button.center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let menu = cx.debug_bounds("sort-menu").expect("the sort menu draws");
    assert!(
        f32::from(menu.origin.y) >= f32::from(button.origin.y + button.size.height),
        "the sort menu starts below the button (button top {}, height {}, menu top {})",
        f32::from(button.origin.y),
        f32::from(button.size.height),
        f32::from(menu.origin.y)
    );
    assert!(
        f32::from(menu.origin.x) <= f32::from(button.origin.x + button.size.width)
            && f32::from(menu.origin.x + menu.size.width) >= f32::from(button.origin.x),
        "the sort menu overlaps the button horizontally"
    );
}

/// App alerts surface as toasts in the window's bottom-right corner, not as
/// inline header text: a store push renders a severity card, and its close
/// button removes exactly that card.
#[gpui::test]
fn toasts_render_stack_and_dismiss(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.notify_error("Pull failed for warp-agent: cannot pull with rebase");
        s.notify_success("Fetched alpha");
        cx.notify();
    });

    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("toast-stack").is_some(),
        "the toast stack renders"
    );
    assert!(
        cx.debug_bounds("toast-0").is_some(),
        "the error toast renders"
    );
    assert!(
        cx.debug_bounds("toast-1").is_some(),
        "the success toast renders"
    );

    let close = cx
        .debug_bounds("toast-close-1")
        .expect("each toast carries a close button");
    cx.simulate_click(close.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("toast-1").is_none(),
        "the dismissed toast is gone"
    );
    assert!(
        cx.debug_bounds("toast-0").is_some(),
        "the sibling toast stays"
    );
}

/// The dropdown groups local branches first, then an inert "Remote" label,
/// then the remote-tracking branches.
#[gpui::test]
fn branch_menu_groups_locals_above_remotes(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitBranchKind, GitBranchRef};

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        s.branches = vec![
            GitBranchRef {
                name: "main".into(),
                kind: GitBranchKind::Local,
            },
            GitBranchRef {
                name: "feature".into(),
                kind: GitBranchKind::Local,
            },
            GitBranchRef {
                name: "origin/main".into(),
                kind: GitBranchKind::Remote,
            },
            GitBranchRef {
                name: "origin/rust".into(),
                kind: GitBranchKind::Remote,
            },
        ];
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let button = cx
        .debug_bounds("branch-button")
        .expect("the branch selector renders in the rail");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("branch-menu").is_some(),
        "the dropdown opens"
    );
    let label = cx
        .debug_bounds("branch-group-remote")
        .expect("the Remote group label renders");
    let local = cx
        .debug_bounds("branch-row-main")
        .expect("the local row renders");
    let remote = cx
        .debug_bounds("branch-row-origin/main")
        .expect("the remote row renders");
    assert!(
        local.bottom() <= label.origin.y,
        "locals render above the Remote label"
    );
    assert!(
        label.bottom() <= remote.origin.y,
        "the Remote label renders above the remotes"
    );
}

/// The rail action's pending-work pill pins to the row's right edge instead
/// of hugging the label.
#[gpui::test]
fn the_push_button_carries_its_count(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let row = cx
        .debug_bounds("rail-Push")
        .expect("the Push action renders");
    let badge = cx
        .debug_bounds("rail-badge-Push")
        .expect("the pending-push count renders");
    assert!(
        badge.origin.x > row.origin.x && badge.right() <= row.right(),
        "the count sits inside its button ({badge:?} in {row:?})"
    );
}

/// The FilteredPicker branch dropdown: opening overlays the rail without
/// reflowing it, the auto-focused filter narrows the rows (dropping the
/// Remote group when no remote matches), and picking a match checks it out.
#[gpui::test]
fn branch_menu_filters_via_typing_and_pick_checks_out(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitBranchKind, GitBranchRef};

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        s.branches = vec![
            GitBranchRef {
                name: "main".into(),
                kind: GitBranchKind::Local,
            },
            GitBranchRef {
                name: "feature".into(),
                kind: GitBranchKind::Local,
            },
            GitBranchRef {
                name: "origin/main".into(),
                kind: GitBranchKind::Remote,
            },
        ];
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // the panel's entrance runs on the wall clock
    std::thread::sleep(warpui_kit_core::motion::BASE * 2);
    cx.update(|window, cx| drop(window.draw(cx)));

    let rail_fetch = cx
        .debug_bounds("rail-Fetch")
        .expect("the git actions render");
    let button = cx
        .debug_bounds("branch-button")
        .expect("the branch selector renders in the rail");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("branch-menu").is_some(),
        "the dropdown opens"
    );
    let rail_fetch_open = cx.debug_bounds("rail-Fetch").expect("the git actions stay");
    assert_eq!(
        rail_fetch.origin, rail_fetch_open.origin,
        "opening the popup overlays the rail, never reflowing it"
    );

    // the filter is focused on open: typing narrows straight away, and the
    // Remote group label vanishes when no remote matches
    cx.simulate_input("feat");
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("branch-row-feature").is_some(),
        "the filter keeps a match"
    );
    assert!(
        cx.debug_bounds("branch-row-main").is_none(),
        "the filter drops non-matches"
    );
    assert!(
        cx.debug_bounds("branch-group-remote").is_none(),
        "the Remote label only renders before a matching remote"
    );

    // picking the match checks it out and closes the dropdown
    let row = cx
        .debug_bounds("branch-row-feature")
        .expect("the matched row renders");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("branch-menu").is_none(),
        "picking a branch closes the dropdown"
    );
    assert!(
        cx.read_entity(&store, |s, _| s.git_busy()),
        "the checkout went out"
    );
}

/// Long branch names are only ever trimmed for display: the picker lists the
/// row under its full name and picking it checks out the full branch.
#[gpui::test]
fn a_long_branch_picks_under_its_full_name(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitBranchKind, GitBranchRef};

    const LONG: &str = "users/enginkirmaci/test";
    const ROW: &str = "branch-row-users/enginkirmaci/test";

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    // the receiver stays live so the checkout can be read off the channel;
    // startup status probes may queue their own commands first, hence the
    // scan for the Checkout below
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        let mut alpha = entry("alpha", "/probe/alpha", &[]);
        alpha.git_branch_name = Some(LONG.into());
        store.replace_repos(vec![alpha, entry("beta", "/probe/beta", &[])]);
        store
    });
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        s.branches = vec![
            GitBranchRef {
                name: LONG.into(),
                kind: GitBranchKind::Local,
            },
            GitBranchRef {
                name: "main".into(),
                kind: GitBranchKind::Local,
            },
            GitBranchRef {
                name: "origin/users/enginkirmaci/test".into(),
                kind: GitBranchKind::Remote,
            },
        ];
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let button = cx
        .debug_bounds("branch-button")
        .expect("the branch selector renders in the rail");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("branch-menu").is_some(),
        "the dropdown opens"
    );
    let menu = cx
        .debug_bounds("branch-menu")
        .expect("the dropdown panel draws");
    assert_eq!(
        menu.origin.x, button.origin.x,
        "the panel starts at the selector's own left edge"
    );
    assert_eq!(
        menu.size.width, button.size.width,
        "the panel is as wide as the selector above it"
    );
    let row = cx
        .debug_bounds(ROW)
        .expect("the row renders under its full name");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    let mut checkout = None;
    while let Ok(cmd) = net_rx.try_recv() {
        if let warp_station::net::NetCommand::Git { action, .. } = cmd
            && let warp_station::net::GitAction::Checkout(name) = action
        {
            checkout = Some(name);
        }
    }
    assert_eq!(
        checkout.as_deref(),
        Some(LONG),
        "picking the trimmed row checks out the full branch"
    );
}

/// The picker's label budget is the room the control actually has, never a
/// character count: a name that fits renders whole, an overflowing one sheds
/// its head only as far as the room requires.
#[gpui::test]
fn picker_label_shows_full_name_while_it_fits(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        drop(window.draw(cx));
        // past the old 18-character cap, but narrow enough to fit the trigger
        let fits = "fix/ui/list/title/tilt";
        assert_eq!(
            warp_station::ui::branch_label(
                fits,
                warp_station::ui::branch_trigger_label_width(260.),
                window,
            ),
            fits,
            "a name that fits the rail renders whole"
        );
        let long = "users/enginkirmaci/a-branch-name-far-too-long-for-the-rail";
        let label = warp_station::ui::branch_label(
            long,
            warp_station::ui::branch_trigger_label_width(260.),
            window,
        );
        assert!(
            label.starts_with('…'),
            "an overflowing name sheds its head (got {label:?})"
        );
        // a row has more room than the trigger: the old fixed 18-character
        // cap cut this to `…develop/sonar` although the row could show the
        // longer tail
        let tail = "users/enginkirmaci/develop/sonar";
        let row_label = warp_station::ui::branch_label(
            tail,
            warp_station::ui::branch_row_label_width(260.),
            window,
        );
        assert!(
            row_label.starts_with('…') && row_label.chars().count() > 18,
            "the row label keeps the tail it has room for (got {row_label:?})"
        );
    });
}

/// The warp status bridge: pushes land per folder, and availability-loss
/// clears them — the row hints follow warp-agent down with it.
#[gpui::test]
fn warp_status_tracks_running_workspaces(cx: &mut TestAppContext) {
    use warp_station::net::{UiEvent, WarpWorkspaceStatus};

    cx.update(gpui_kit::init);
    scratch_home();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WarpStatus {
                workspaces: vec![(
                    "/repos/a".into(),
                    WarpWorkspaceStatus {
                        connected: true,
                        running: vec!["chat one".into(), "chat two".into()],
                    },
                )],
            },
            cx,
        );
        s.on_net_event(UiEvent::WarpAvailability { connected: true }, cx);
    });

    assert!(cx.read_entity(&store, |s, _| s.warp_connected));
    assert_eq!(
        cx.read_entity(&store, |s, _| s
            .warp_running
            .get("/repos/a")
            .map(|w| w.running.clone()))
            .unwrap(),
        vec!["chat one".to_string(), "chat two".to_string()]
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(UiEvent::WarpAvailability { connected: false }, cx);
    });
    assert!(!cx.read_entity(&store, |s, _| s.warp_connected));
    assert!(cx.read_entity(&store, |s, _| s.warp_running.is_empty()));
}

/// Switching repos resets the whole per-repo workspace: snapshot, branches,
/// history, drafts, errors and the busy flags — the rail never shows the
/// previous repo's detail. The live wand run keeps its repo so the title bar
/// can name it and a return can still collect its draft.
#[gpui::test]
fn switching_repos_resets_the_workspace(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitBranchKind, GitBranchRef};

    cx.update(gpui_kit::init);
    scratch_home();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        // prime everything the switch must clear (repo A's state)
        s.set_changes(None);
        s.branches = vec![GitBranchRef {
            name: "main".into(),
            kind: GitBranchKind::Local,
        }];
        s.recent_commits = vec![warp_station_core::model::GitCommitInfo {
            hash: "abc".into(),
            subject: "old".into(),
            author: None,
            date: chrono::Local::now(),
        }];
        s.unpushed = Some(["abc".to_string()].into_iter().collect());
        s.commit_message_draft = Some("A's draft".into());
        s.readme_draft = Some("A's readme".into());
        s.wand_busy = Some(warp_station::net::WandKind::Commit);
        s.wand_repo = Some("/probe/alpha".into());
        s.wand_error = Some("stale".into());
        s.git_jobs.insert("/probe/alpha".into(), "pull");
    });

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/beta", cx);
    });
    cx.run_until_parked();

    cx.read_entity(&store, |s, _| {
        assert_eq!(s.selected_repo.as_deref(), Some("/probe/beta"));
        assert!(s.branches.is_empty(), "branches reset");
        assert!(s.recent_commits.is_empty(), "history reset");
        assert!(s.unpushed.is_none(), "unpushed reset");
        assert!(s.commit_message_draft.is_none(), "commit draft reset");
        assert!(s.readme_draft.is_none(), "readme draft reset");
        assert!(s.wand_error.is_none(), "wand error reset");
        assert!(!s.git_busy(), "the new repo is free");
        // the in-flight run keeps its repo: the title bar names it and
        // returning to alpha can still collect the draft
        assert_eq!(s.wand_repo.as_deref(), Some("/probe/alpha"));
        assert_eq!(s.wand_busy, Some(warp_station::net::WandKind::Commit));
    });
}

/// A wand run kicked for repo A never lands its draft in repo B's box: the
/// draft waits for A and is there when the user comes back.
#[gpui::test]
fn wand_done_for_a_switched_away_repo_lands_when_it_returns(cx: &mut TestAppContext) {
    use warp_station::net::{UiEvent, WandKind};

    cx.update(gpui_kit::init);
    scratch_home();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.repos = vec![
            entry("alpha", "/probe/alpha", &[]),
            entry("beta", "/probe/beta", &[]),
        ];
        s.scanning = false;
        s.select_repo("/probe/alpha", cx);
        s.wand_busy = Some(WandKind::Commit);
        s.wand_repo = Some("/probe/alpha".into());
    });
    // the user moves to beta while the run is still live
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/beta", cx);
    });
    // the title bar still names the run's repo, from beta's screen
    assert_eq!(
        cx.read_entity(&store, |s, _| s.activity()),
        Some("Generating alpha".to_string())
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: "w".into(),
                kind: WandKind::Commit,
                result: Ok("A's generated message".into()),
            },
            cx,
        );
    });

    cx.read_entity(&store, |s, _| {
        assert!(s.wand_busy.is_none(), "the run ended");
        assert_eq!(s.wand_repo, None);
        assert!(
            s.commit_message_draft.is_none(),
            "alpha's draft never lands in beta's commit box"
        );
        assert_eq!(
            s.wand_drafts.get("/probe/alpha").map(|d| d.text.as_str()),
            Some("A's generated message"),
            "the draft waits for its repo"
        );
    });

    // for comparison: a run for the still-selected repo lands its draft
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.wand_busy = Some(WandKind::Commit);
        s.wand_repo = Some("/probe/beta".into());
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: "w".into(),
                kind: WandKind::Commit,
                result: Ok("B's generated message".into()),
            },
            cx,
        );
    });
    cx.read_entity(&store, |s, _| {
        assert_eq!(
            s.commit_message_draft.as_deref(),
            Some("B's generated message")
        );
    });

    // selecting alpha drains the kept draft into its commit box
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
    });
    cx.read_entity(&store, |s, _| {
        assert_eq!(
            s.commit_message_draft.as_deref(),
            Some("A's generated message")
        );
        assert!(s.wand_drafts.is_empty(), "drained exactly once");
    });
}

/// A request made while the slot is busy waits for its own repo and starts
/// when the live run ends; asking twice does not queue it twice.
#[gpui::test]
fn a_second_wand_waits_for_the_live_run(cx: &mut TestAppContext) {
    use warp_station::net::{NetCommand, UiEvent, WandKind};

    cx.update(gpui_kit::init);
    scratch_home();

    // the fixture installs a fake warp-agent GUI with its companion, so the
    // queued start passes the gate without a real Warp Agent install
    let settings = std::env::temp_dir().join(format!(
        "warp-station-probe-wand-queue-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &settings,
        r#"{"schema_version":1,"warp_agent":{"enable_warp_agent":true},"opencode":{"default_model":"probe/model"}}"#,
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                settings.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &[]),
            entry("beta", "/probe/beta", &[]),
        ]);
        store.scanning = false;
        store
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        // a run for alpha already owns the slot
        s.wand_busy = Some(WandKind::Commit);
        s.wand_repo = Some("/probe/alpha".into());
        s.wand_id = Some("wand-live".into());
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/beta", cx);
        s.run_wand(WandKind::Commit, false, cx);
        s.run_wand(WandKind::Commit, false, cx);
    });
    cx.read_entity(&store, |s, _| {
        assert_eq!(s.wand_queue.len(), 1, "the repeat was deduped");
        assert!(s.wand_queued(WandKind::Commit, "/probe/beta"));
        assert_eq!(s.activity(), Some("Generating alpha".to_string()));
    });

    // the live run ends: beta's request takes the slot
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: "wand-live".into(),
                kind: WandKind::Commit,
                result: Ok("alpha's draft".into()),
            },
            cx,
        );
    });
    cx.read_entity(&store, |s, _| {
        assert!(s.wand_queue.is_empty(), "the request left the queue");
        assert_eq!(s.wand_busy, Some(WandKind::Commit));
        assert_eq!(s.wand_repo.as_deref(), Some("/probe/beta"));
        assert!(s.wand_id.is_some());
    });
    let mut started = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Wand { folder, .. } = command {
            started = Some(folder);
        }
    }
    assert_eq!(
        started.as_deref(),
        Some(std::path::Path::new("/probe/beta")),
        "the queued repo's run starts by itself"
    );
}

/// A Generate & Commit run commits in its own repo when it lands, even with
/// another repo selected; a failed commit hands the message back as that
/// repo's draft instead of losing it.
#[gpui::test]
fn a_generate_and_commit_run_commits_its_repo(cx: &mut TestAppContext) {
    use warp_station::net::{GitAction, NetCommand, UiEvent, WandKind};

    cx.update(gpui_kit::init);
    scratch_home();

    let settings = std::env::temp_dir().join(format!(
        "warp-station-probe-autocommit-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &settings,
        r#"{"schema_version":1,"warp_agent":{"enable_warp_agent":true},"opencode":{"default_model":"probe/model"}}"#,
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                settings.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &[]),
            entry("beta", "/probe/beta", &[]),
        ]);
        store.scanning = false;
        store
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.run_wand(WandKind::Commit, true, cx);
        // the user moves on while the run is still drafting
        s.select_repo("/probe/beta", cx);
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: "w".into(),
                kind: WandKind::Commit,
                result: Ok("first message".into()),
            },
            cx,
        );
    });
    let mut commit = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git {
            folder,
            action: GitAction::Commit(message),
        } = command
        {
            commit = Some((folder, message));
        }
    }
    assert_eq!(
        commit,
        Some((
            std::path::PathBuf::from("/probe/alpha"),
            "first message".to_string()
        )),
        "the message is committed in the repo that asked for it"
    );
    cx.read_entity(&store, |s, _| {
        assert_eq!(s.git_jobs.get("/probe/alpha").copied(), Some("commit"));
        assert!(
            s.wand_drafts.is_empty(),
            "an auto-commit does not leave a draft behind"
        );
        assert!(s.commit_message_draft.is_none());
    });

    // the commit fails (say the index no longer has staged files): the
    // message must survive as alpha's draft
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "commit",
                error: Some("nothing to commit".into()),
                ok: false,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
    });
    cx.read_entity(&store, |s, _| {
        assert_eq!(
            s.wand_drafts.get("/probe/alpha").map(|d| d.text.as_str()),
            Some("first message"),
            "a failed commit hands the message back"
        );
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
    });
    cx.read_entity(&store, |s, _| {
        assert_eq!(s.commit_message_draft.as_deref(), Some("first message"));
        assert!(s.wand_drafts.is_empty());
    });

    // a successful commit consumes the message: no draft, and the box is not
    // told to clear (the view never held this text)
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/beta", cx);
        s.run_wand(WandKind::Commit, true, cx);
        s.select_repo("/probe/alpha", cx);
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: "w2".into(),
                kind: WandKind::Commit,
                result: Ok("second message".into()),
            },
            cx,
        );
        s.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/beta".into(),
                label: "commit",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: Some("abc1234".into()),
                detail: None,
            },
            cx,
        );
    });
    cx.read_entity(&store, |s, _| {
        assert!(s.git_jobs.is_empty());
        assert!(s.wand_drafts.is_empty(), "a landed commit keeps no draft");
        assert!(!s.commit_message_clear, "the box was never holding it");
    });
}

/// The Refresh button: one local scan, no `git fetch`. The list updates
/// without waiting on a remote; fetching is its own repo action.
#[gpui::test]
fn refresh_scans_without_a_git_fetch(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    cx.update(gpui_kit::init);
    scratch_home();

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-refresh-sync-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &[]),
            entry("beta", "/probe/beta", &[]),
        ]);
        store.repos[1].git_has_remote = false;
        store.scanning = false;
        store
    });
    while net_rx.try_recv().is_ok() {}

    cx.update_entity(&store, |s: &mut Store, cx| s.refresh(cx));

    let mut scanned = false;
    let mut fetched = false;
    while let Ok(command) = net_rx.try_recv() {
        match command {
            NetCommand::Scan { .. } => scanned = true,
            NetCommand::Git { .. } => fetched = true,
            _ => {}
        }
    }
    assert!(scanned, "refresh rescans the configured roots");
    assert!(!fetched, "refresh never runs a git fetch");
    cx.read_entity(&store, |s, _| {
        assert!(s.scanning, "the toolbar shows Refreshing");
        assert_eq!(s.activity(), Some("Refreshing".to_string()));
    });

    let _ = std::fs::remove_file(&scratch);
}

/// The title bar's activity chip opens the running panel: every live job, in
/// the order it started, with its repo or folder. The last job landing closes
/// the panel instead of leaving an empty card up.
#[gpui::test]
fn the_activity_chip_lists_running_jobs_in_start_order(cx: &mut TestAppContext) {
    use warp_station::net::{GitAction, UiEvent};

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.scanning = false;
        // alpha starts first, beta second: the panel must preserve that
        s.selected_repo = Some("/probe/alpha".into());
        s.run_git(GitAction::Push, cx);
        s.selected_repo = Some("/probe/beta".into());
        s.run_git(GitAction::Commit("generated".into()), cx);
    });
    assert_eq!(
        store.read_with(cx, |s, _| s.activity()),
        Some("2 running".to_string())
    );
    cx.read_entity(&store, |s, _| {
        let jobs = s.running_jobs();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].title, "Pushing alpha");
        assert_eq!(jobs[0].detail.as_deref(), Some("/probe/alpha"));
        assert_eq!(jobs[1].title, "Committing beta");
    });

    let store_handle = store.clone();
    let (_window, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let chip = cx
        .debug_bounds("activity-chip")
        .expect("the activity chip renders while jobs run");
    cx.simulate_click(chip.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("running-panel").is_some(),
        "a press on the chip opens the panel"
    );
    let alpha = cx
        .debug_bounds("running-row-git:/probe/alpha")
        .expect("alpha's row");
    let beta = cx
        .debug_bounds("running-row-git:/probe/beta")
        .expect("beta's row");
    assert!(
        alpha.origin.y < beta.origin.y,
        "rows follow the order the jobs started"
    );

    // alpha lands: its row leaves, beta's stays, and the panel stays up
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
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
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("running-row-git:/probe/alpha").is_none());
    assert!(cx.debug_bounds("running-row-git:/probe/beta").is_some());
    assert!(cx.debug_bounds("running-panel").is_some());

    // beta lands too: the empty panel and the idle chip both go
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/beta".into(),
                label: "commit",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("running-panel").is_none(),
        "the last job takes the panel with it"
    );
    assert!(
        cx.debug_bounds("activity-chip").is_none(),
        "and the chip rests"
    );
}

/// A Refresh press that lands while the scan runs is remembered and runs when
/// that scan settles: the first click is never swallowed.
#[gpui::test]
fn a_refresh_during_a_scan_runs_when_it_settles(cx: &mut TestAppContext) {
    use warp_station::net::{NetCommand, UiEvent};

    cx.update(gpui_kit::init);
    scratch_home();

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-refresh-pending-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        // the constructor's startup scan is not this probe's subject
        store.scanning = false;
        store
    });
    while net_rx.try_recv().is_ok() {}

    // a scan is already in flight (the launch or the settings save kicked it)
    cx.update_entity(&store, |s: &mut Store, cx| {
        let settings = s.settings();
        s.kick_scan(&settings);
        s.refresh(cx);
    });
    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(scans, 1, "the press during the scan queues nothing yet");
    cx.read_entity(&store, |s, _| {
        assert!(s.scanning);
        assert_eq!(s.activity(), Some("Refreshing".to_string()));
    });

    // the scan settles: the remembered press goes out as its own scan
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ScanSettled {
                scanned: Vec::new(),
            },
            cx,
        );
    });
    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(
        scans, 1,
        "the settle runs the press that arrived while the first scan ran"
    );
    cx.read_entity(&store, |s, _| {
        assert!(s.scanning, "the follow-up scan owns the busy state");
        assert_eq!(s.activity(), Some("Refreshing".to_string()));
    });

    // its own settle ends the refresh with nothing left running
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ScanSettled {
                scanned: Vec::new(),
            },
            cx,
        );
    });
    cx.read_entity(&store, |s, _| {
        assert!(!s.scanning);
        assert_eq!(s.activity(), None);
    });

    let _ = std::fs::remove_file(&scratch);
}

/// One press on the toolbar's Refresh button starts the scan; the button is
/// not dead while it shows its busy state, and the press is not lost when the
/// store is already scanning.
#[gpui::test]
fn one_press_on_refresh_starts_the_scan(cx: &mut TestAppContext) {
    use warp_station::net::{NetCommand, UiEvent};

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-refresh-click-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![entry("alpha", "/probe/alpha", &[])]);
        store.scanning = false;
        store
    });
    while net_rx.try_recv().is_ok() {}

    let store_handle = store.clone();
    let (_window, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let button = cx
        .debug_bounds("refresh-button")
        .expect("the toolbar carries the Refresh button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(scans, 1, "one press starts one scan");
    cx.read_entity(&store, |s, _| {
        assert!(s.scanning, "the button shows its busy state");
    });

    // a press during the scan is kept: its settle starts the follow-up scan
    let button = cx
        .debug_bounds("refresh-button")
        .expect("the busy button still takes the press");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    while net_rx.try_recv().is_ok() {}
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ScanSettled {
                scanned: Vec::new(),
            },
            cx,
        );
    });
    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(scans, 1, "the busy-state press is not dropped");

    let _ = std::fs::remove_file(&scratch);
}

/// Automatic refresh follows focus: the first focused tick arms the clock,
/// the due tick scans once, losing focus parks it, and regaining focus scans
/// at once when the focus switch is on. An unfocused app never scans.
#[gpui::test]
fn auto_refresh_runs_only_while_focused(cx: &mut TestAppContext) {
    use std::time::{Duration, Instant};
    use warp_station::net::{NetCommand, UiEvent};

    cx.update(gpui_kit::init);
    scratch_home();

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-auto-refresh-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        // the constructor's startup scan is not this probe's subject
        store.scanning = false;
        store
    });
    let scans = |net_rx: &async_channel::Receiver<warp_station::net::NetCommand>| {
        let mut count = 0;
        while let Ok(command) = net_rx.try_recv() {
            if matches!(command, NetCommand::Scan { .. }) {
                count += 1;
            }
        }
        count
    };
    while net_rx.try_recv().is_ok() {}

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| {
            settings.repos.auto_refresh_on_focus = true;
            settings.repos.auto_refresh_minutes = Some(1);
        });
        // first observation: focused, but not a regain, so it only arms
        s.record_focus(true, cx);
    });
    let due = store
        .read_with(cx, |s, _| s.auto_refresh_due())
        .expect("the focused tick arms the periodic clock");
    assert_eq!(scans(&net_rx), 0, "arming the clock does not scan");
    assert!(
        !store.read_with(cx, |s, _| s.scanning),
        "arming the clock does not start a scan"
    );

    // before due: nothing
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.check_auto_refresh(due - Duration::from_secs(1), cx);
    });
    assert_eq!(scans(&net_rx), 0);

    // due: one local scan, and the clock re-arms
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.check_auto_refresh(due, cx);
    });
    assert_eq!(scans(&net_rx), 1, "the due tick scans once");
    assert!(
        store.read_with(cx, |s, _| s.scanning),
        "the scan owns the busy state"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ScanSettled {
                scanned: Vec::new(),
            },
            cx,
        );
    });

    // unfocused: the clock parks and a far-future tick scans nothing
    cx.update_entity(&store, |s: &mut Store, cx| s.record_focus(false, cx));
    assert!(
        store.read_with(cx, |s, _| s.auto_refresh_due()).is_none(),
        "losing focus parks the clock"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.check_auto_refresh(Instant::now() + Duration::from_secs(3_600), cx);
    });
    assert_eq!(scans(&net_rx), 0, "an unfocused app never scans");

    // regaining focus with the switch on scans at once
    cx.update_entity(&store, |s: &mut Store, cx| s.record_focus(true, cx));
    assert_eq!(scans(&net_rx), 1, "a regain starts the scan immediately");
    assert!(store.read_with(cx, |s, _| s.scanning));

    let _ = std::fs::remove_file(&scratch);
}

/// The automatic pass also reloads what the selected tab shows: changes for
/// every tab, history on History, and one repository's activity pass on a
/// platform tab.
#[gpui::test]
fn auto_refresh_reloads_the_active_tab(cx: &mut TestAppContext) {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use warp_station::net::{NetCommand, UiEvent};
    use warp_station::store::WorkspaceTab;

    cx.update(gpui_kit::init);
    scratch_home();

    let scratch =
        std::env::temp_dir().join(format!("warp-station-auto-tab-{}.json", std::process::id()));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.scanning = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha", &[])]);
        store.selected_repo = Some("/probe/alpha".into());
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store
    });
    while net_rx.try_recv().is_ok() {}

    let regain = |cx: &mut gpui::TestAppContext| {
        cx.update_entity(&store, |s: &mut Store, cx| s.record_focus(false, cx));
        cx.update_entity(&store, |s: &mut Store, cx| s.record_focus(true, cx));
    };
    let drain = |net_rx: &async_channel::Receiver<NetCommand>| {
        let mut commands = Vec::new();
        while let Ok(command) = net_rx.try_recv() {
            commands.push(command);
        }
        commands
    };

    cx.update_entity(&store, |s: &mut Store, _| {
        s.update_settings(|settings| {
            settings.repos.auto_refresh_on_focus = true;
            settings.repos.auto_refresh_minutes = Some(1);
        });
    });

    // Changes: the scan plus the selected repo's changes
    regain(cx);
    let commands = drain(&net_rx);
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, NetCommand::Scan { .. })),
        "the list half still scans"
    );
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::LoadChanges { folder } if folder == Path::new("/probe/alpha")
        )),
        "the active Changes tab reloads"
    );
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::WorktreesList { folder } if folder == Path::new("/probe/alpha")
        )),
        "the hidden worktree listing reloads while Changes is on screen"
    );
    // the eager ask is in flight; its answer clears the gate so later passes
    // exercise their own unconditional kick rather than the dedupe
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/alpha".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });

    // History: its own read joins the changes
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_detail_tab(WorkspaceTab::History, cx);
        s.set_history(vec![warp_station_core::model::GitCommitInfo {
            hash: "0123456789".into(),
            subject: "probe".into(),
            author: Some("probe".into()),
            date: chrono::Local::now(),
        }]);
    });
    regain(cx);
    let commands = drain(&net_rx);
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::LoadHistory { folder } if folder == Path::new("/probe/alpha")
        )),
        "the active History tab reloads"
    );

    // A platform tab asks for its own repository only
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.github_executable = std::env::current_exe()
                .expect("the test binary")
                .to_string_lossy()
                .to_string();
        });
        s.open_detail_tab(WorkspaceTab::PullRequests, cx);
    });
    regain(cx);
    let commands = drain(&net_rx);
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::GitHubPass { folders, .. }
                if folders.as_slice() == [PathBuf::from("/probe/alpha")]
        )),
        "the active platform tab asks for its repository"
    );
    // clear the ask the History pass started, so the periodic tick's own kick
    // is what the next drain sees
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/alpha".into(),
                result: Ok(Vec::new()),
            },
            cx,
        );
    });

    // The periodic clock takes the same path as the focus regain.
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_detail_tab(WorkspaceTab::Changes, cx);
    });
    let due = store
        .read_with(cx, |s, _| s.auto_refresh_due())
        .expect("the clock is armed while focused");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.check_auto_refresh(due + Duration::from_secs(1), cx);
    });
    let commands = drain(&net_rx);
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::LoadChanges { folder } if folder == Path::new("/probe/alpha")
        )),
        "the periodic tick reloads the active tab too"
    );
    assert!(
        !commands.iter().any(|command| matches!(
            command,
            NetCommand::Worktrees { .. } | NetCommand::WorktreesList { .. }
        )),
        "within the 30s hidden-listing window the periodic tick asks nothing"
    );
    let _ = std::fs::remove_file(&scratch);
}

/// The automatic pass re-probes only repos that have no status yet; the
/// selected repo's status comes from its workspace read, so the scan settle
/// does not scan it a second time.
#[gpui::test]
fn auto_refresh_probes_only_repos_without_a_status(cx: &mut TestAppContext) {
    use warp_station::net::{NetCommand, UiEvent};

    cx.update(gpui_kit::init);
    scratch_home();

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-auto-probe-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.scanning = false;
        store.selected_repo = Some("/probe/alpha".into());
        let mut beta = entry("beta", "/probe/beta", &[]);
        beta.git_status_loaded = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha", &[]), beta]);
        store.update_settings(|settings| {
            settings.repos.auto_refresh_on_focus = true;
            settings.repos.auto_refresh_minutes = Some(1);
        });
        store
    });
    while net_rx.try_recv().is_ok() {}

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.record_focus(false, cx);
        s.record_focus(true, cx);
    });
    let mut saw_scan = false;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            saw_scan = true;
        }
    }
    assert!(saw_scan, "the automatic pass starts its local scan");

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ScanSettled {
                scanned: vec![
                    scanned("alpha", "/probe/alpha"),
                    scanned("beta", "/probe/beta"),
                ],
            },
            cx,
        );
    });
    let mut probed: Option<Vec<PathBuf>> = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::ProbeAll { folders } = command {
            probed = Some(folders);
        }
    }
    assert_eq!(
        probed,
        Some(vec![PathBuf::from("/probe/beta")]),
        "only the never-probed repo is in the automatic settle's ProbeAll; \
         the selected repo's status rides its workspace read"
    );

    let _ = std::fs::remove_file(&scratch);
}

/// A scan that settles after a status probe and a GitHub snapshot landed must
/// keep their counts: the merge runs against the live list, not against the
/// snapshot the scan was queued with (the launch queues its activity pass
/// behind the scan, and a fetch can hold the scan for longer).
#[gpui::test]
fn a_settling_scan_keeps_counts_that_landed_while_it_waited(cx: &mut TestAppContext) {
    use warp_station::net::UiEvent;
    use warp_station_core::github::{GitHubItem, GitHubSnapshot};
    use warp_station_core::repo_store::StatusProbe;

    cx.update(gpui_kit::init);
    scratch_home();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        // the cache load: known identity, no runtime state
        store.replace_repos(vec![entry("alpha", "/probe/alpha", &[])]);
        store.repos[0].git_status_loaded = false;
        store.repos[0].git_modified_count = 0;
        store.repos[0].github_pr_count = 0;
        store.repos[0].github_issue_count = 0;
        store
    });

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![StatusProbe {
                    folder_path: "/probe/alpha".into(),
                    branch_name: Some("main".into()),
                    modified_count: 10,
                    ..Default::default()
                }],
            },
            cx,
        );
        s.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    "/probe/alpha".into(),
                    GitHubSnapshot {
                        url: Some("https://github.com/example/alpha".into()),
                        runs: Vec::new(),
                        pulls: vec![GitHubItem {
                            number: 1,
                            ..Default::default()
                        }],
                        issues: vec![
                            GitHubItem {
                                number: 2,
                                ..Default::default()
                            },
                            GitHubItem {
                                number: 3,
                                ..Default::default()
                            },
                        ],
                        available: true,
                    },
                )],
            },
            cx,
        );
    });

    // the scan settles last, naming the same repo it named when it was queued
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ScanSettled {
                scanned: vec![scanned("alpha", "/probe/alpha")],
            },
            cx,
        );
    });

    cx.read_entity(&store, |s, _| {
        let alpha = s
            .repos
            .iter()
            .find(|repo| repo.name == "alpha")
            .expect("alpha survives the scan");
        assert!(
            alpha.git_status_loaded,
            "the probe's loaded flag survives the scan"
        );
        assert_eq!(
            alpha.git_branch_name.as_deref(),
            Some("main"),
            "the probe's branch survives the scan"
        );
        assert_eq!(
            alpha.git_modified_count, 10,
            "the probe's change count survives the scan"
        );
        assert_eq!(
            alpha.github_pr_count, 1,
            "the GitHub snapshot's pull count survives the scan"
        );
        assert_eq!(
            alpha.github_issue_count, 2,
            "the GitHub snapshot's issue count survives the scan"
        );
    });
}

/// Local-first at launch: the scan goes out before the network-bound
/// GitHub/Azure pass, no separate probe rides in front of it (the scan's
/// settle probes the merged list), and a repo the scan names joins the list.
#[gpui::test]
fn launch_scans_first_and_probes_on_settle(cx: &mut TestAppContext) {
    use warp_station::net::{NetCommand, UiEvent};

    cx.update(gpui_kit::init);
    scratch_home();

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));

    let mut commands = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        commands.push(command);
    }
    let scan = commands
        .iter()
        .position(|command| matches!(command, NetCommand::Scan { .. }))
        .expect("the launch scans");
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, NetCommand::ProbeAll { .. })),
        "the settle probes the scanned list; a launch probe would double the work"
    );
    if let Some(activity) = commands.iter().position(|command| {
        matches!(
            command,
            NetCommand::GitHubPass { .. } | NetCommand::AzurePass { .. }
        )
    }) {
        assert!(
            scan < activity,
            "the local scan never waits for the network"
        );
    }

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ScanSettled {
                scanned: vec![scanned("alpha", "/probe/alpha")],
            },
            cx,
        );
    });

    let mut probed = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::ProbeAll { folders } = command {
            probed = folders;
        }
    }
    assert_eq!(
        probed,
        vec![PathBuf::from("/probe/alpha")],
        "the settle probes the repo the scan names"
    );
}

/// Drains the store's net channel, reporting whether a GitHub pass was
/// queued (the eager kick and the activity clock both emit one).
fn drained_a_github_pass(net_rx: &async_channel::Receiver<warp_station::net::NetCommand>) -> bool {
    let mut found = false;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, warp_station::net::NetCommand::GitHubPass { .. }) {
            found = true;
        }
    }
    found
}

/// A failed GitHub probe is not a fresh answer: the row keeps its last known
/// counts, the eager kick retries instead of parking for the TTL, and the
/// Refresh button's explicit ask outranks the gate even when it is fresh.
#[gpui::test]
fn activity_failures_keep_counts_and_the_eager_kick_retries(cx: &mut TestAppContext) {
    use warp_station::net::UiEvent;
    use warp_station_core::github::{GitHubItem, GitHubSnapshot};

    cx.update(gpui_kit::init);
    scratch_home();

    let gh = fake_gh_executable("keep-counts");
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-github-failure-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &scratch,
        format!(
            r#"{{"schema_version": 1, "repos": {{ "github_executable": "{}" }}, "notifications": {{ "enabled": false }}}}"#,
            gh.display()
        ),
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        // a favorite, so the eager set names it
        store.replace_repos(vec![entry("alpha", "/probe/alpha", &["favorites"])]);
        store.scanning = false;
        store
    });
    while net_rx.try_recv().is_ok() {}

    let snapshot = |available: bool, pulls: u32, issues: u32| GitHubSnapshot {
        url: Some("https://github.com/example/alpha".into()),
        runs: Vec::new(),
        pulls: (0..pulls)
            .map(|ix| GitHubItem {
                number: u64::from(ix) + 1,
                ..Default::default()
            })
            .collect(),
        issues: (0..issues)
            .map(|ix| GitHubItem {
                number: u64::from(ix) + 1,
                ..Default::default()
            })
            .collect(),
        available,
    };
    let settle = |folder: &str, snapshot: GitHubSnapshot| UiEvent::GitHubSettled {
        items: vec![(folder.to_string(), snapshot)],
    };

    // nothing has landed yet: the eager set is due
    cx.update_entity(&store, |s: &mut Store, _| s.kick_eager_activity(false));
    assert!(drained_a_github_pass(&net_rx), "the first eager kick asks");

    // a failed pass must not stamp the freshness gate
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(settle("/probe/alpha", snapshot(false, 0, 0)), cx);
    });
    cx.update_entity(&store, |s: &mut Store, _| s.kick_eager_activity(false));
    assert!(
        drained_a_github_pass(&net_rx),
        "a failed probe leaves the eager set due"
    );

    // a good pass fills the counts and counts as the fresh answer
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(settle("/probe/alpha", snapshot(true, 2, 1)), cx);
    });
    cx.read_entity(&store, |s, _| {
        assert_eq!(s.repos[0].github_pr_count, 2);
        assert_eq!(s.repos[0].github_issue_count, 1);
    });
    cx.update_entity(&store, |s: &mut Store, _| s.kick_eager_activity(false));
    assert!(
        !drained_a_github_pass(&net_rx),
        "a fresh snapshot is not re-asked by the next kick"
    );

    // a later failure keeps the counts it cannot replace
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(settle("/probe/alpha", snapshot(false, 0, 0)), cx);
    });
    cx.read_entity(&store, |s, _| {
        assert_eq!(
            s.repos[0].github_pr_count, 2,
            "a failed probe does not blank the row"
        );
        assert_eq!(s.repos[0].github_issue_count, 1);
    });

    // the Refresh button forces the eager set even inside the TTL
    cx.update_entity(&store, |s: &mut Store, cx| s.refresh(cx));
    assert!(
        drained_a_github_pass(&net_rx),
        "a manual refresh re-asks the eager set"
    );
}

/// A row with no status yet says so; a quiet row prints no tick after the
/// probe settles, because the clean chip is gone and zero counts simply leave.
#[gpui::test]
fn an_unprobed_row_says_checking_instead_of_clean(cx: &mut TestAppContext) {
    use warp_station::net::UiEvent;
    use warp_station_core::repo_store::StatusProbe;

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        let mut alpha = entry("alpha", "/probe/alpha", &[]);
        alpha.git_status_loaded = false;
        alpha.git_branch_name = None;
        alpha.git_modified_count = 0;
        store.replace_repos(vec![alpha]);
        store
    });

    let store_handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store_handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("repo-checking-0").is_some(),
        "an unprobed row shows the checking state"
    );
    assert!(
        cx.debug_bounds("repo-clean-0").is_none(),
        "and never claims the repo is clean"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![StatusProbe {
                    folder_path: "/probe/alpha".into(),
                    branch_name: Some("main".into()),
                    modified_count: 0,
                    ..Default::default()
                }],
            },
            cx,
        );
    });
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("repo-clean-0").is_none(),
        "the settled row prints no clean chip"
    );
    assert!(cx.debug_bounds("repo-checking-0").is_none());
}

/// A row with linked worktrees prints their count beside its git counts; a
/// repo without any prints none.
#[gpui::test]
fn a_row_with_worktrees_shows_their_count(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        let mut linked = entry("alpha", "/probe/alpha", &[]);
        linked.git_worktree_count = 2;
        let plain = entry("beta", "/probe/beta", &[]);
        store.replace_repos(vec![linked, plain]);
        store
    });

    let store_handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store_handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("repo-worktrees-0").is_some(),
        "the row names how many linked worktrees it has"
    );
    assert!(
        cx.debug_bounds("repo-worktrees-1").is_none(),
        "a repo without worktrees prints no count"
    );
}

/// Opens a fake `gh` executable so the pass kickers resolve deterministically
/// (the real `gh` on PATH would leak in through the same code path).
fn fake_gh_executable(tag: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("warp-station-fake-gh-{tag}-{}", std::process::id()));
    std::fs::write(&path, b"").expect("scratch gh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

/// The GitHub/Azure activity schedule: when due it sweeps the live list —
/// every remote-relevant non-archived repo, archived rows stay out — then
/// re-arms the cadence; with either integration switched off, nothing goes
/// out at all.
#[gpui::test]
fn activity_passes_sweep_the_live_list_and_skip_archived(cx: &mut TestAppContext) {
    use warp_station::net::{NetCommand, UiEvent};

    cx.update(gpui_kit::init);
    scratch_home();

    let gh = fake_gh_executable("activity");
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-activity-probe-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &scratch,
        format!(
            r#"{{"schema_version": 1, "repos": {{ "github_executable": "{}", "azure_devops_pat": "pat" }}, "notifications": {{ "enabled": false }}}}"#,
            gh.display()
        ),
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &[]),
            entry("beta", "/probe/beta", &["archived"]),
        ]);
        // a pass due right now on the next tick
        store.next_activity_refresh =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        store
    });
    // the constructor's own startup scan and full activity pass are in flight
    while net_rx.try_recv().is_ok() {}

    // Due but unfocused: the full sweep waits for a focused window.
    cx.update_entity(&store, |s: &mut Store, cx| s.check_activity_refresh(cx));
    while let Ok(command) = net_rx.try_recv() {
        assert!(
            !matches!(
                command,
                NetCommand::GitHubPass { .. } | NetCommand::AzurePass { .. }
            ),
            "an unfocused window starts no full sweep"
        );
    }
    cx.update_entity(&store, |s: &mut Store, cx| s.record_focus(true, cx));
    cx.update_entity(&store, |s: &mut Store, cx| s.check_activity_refresh(cx));

    let mut github_folders: Option<Vec<PathBuf>> = None;
    let mut azure_folders: Option<Vec<PathBuf>> = None;
    while let Ok(command) = net_rx.try_recv() {
        match command {
            NetCommand::GitHubPass { folders, .. } => github_folders = Some(folders),
            NetCommand::AzurePass { folders, .. } => azure_folders = Some(folders),
            _ => {}
        }
    }
    let live = vec![PathBuf::from("/probe/alpha")];
    assert_eq!(
        github_folders.expect("the GitHub sweep fires when enabled"),
        live,
        "the activity sweep covers the live repos only"
    );
    assert_eq!(
        azure_folders.expect("the Azure sweep fires when enabled"),
        live,
        "the activity sweep covers the live repos only"
    );
    cx.read_entity(&store, |s, _| {
        assert!(
            s.next_activity_refresh.expect("the sweep clock stays set")
                <= std::time::Instant::now(),
            "the sweep clock waits for every folder to settle before re-arming"
        );
    });
    // Even if the clock is forced due again, the in-flight sweep is
    // single-flight: no second pass may be queued behind it.
    cx.update_entity(&store, |s: &mut Store, _| {
        s.next_activity_refresh =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    });
    cx.update_entity(&store, |s: &mut Store, cx| s.check_activity_refresh(cx));
    while let Ok(command) = net_rx.try_recv() {
        assert!(
            !matches!(
                command,
                NetCommand::GitHubPass { .. } | NetCommand::AzurePass { .. }
            ),
            "a running full sweep is not overlapped by a second one"
        );
    }
    // Both platform answers settle: the sweep is no longer in flight and the
    // clock re-arms a whole cadence out.
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    "/probe/alpha".into(),
                    warp_station_core::github::GitHubSnapshot::default(),
                )],
            },
            cx,
        );
        s.on_net_event(
            UiEvent::AzureSettled {
                items: vec![(
                    "/probe/alpha".into(),
                    warp_station_core::azure::AzureSnapshot::default(),
                )],
            },
            cx,
        );
    });
    cx.read_entity(&store, |s, _| {
        assert!(
            s.next_activity_refresh.expect("the settled sweep re-arms") > std::time::Instant::now(),
            "the activity clock re-arms a cadence out after the sweep settles"
        );
    });

    // an integration switched off sends nothing, even due
    cx.update_entity(&store, |s: &mut Store, _| {
        s.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = false;
        });
        s.next_activity_refresh =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    });
    cx.update_entity(&store, |s: &mut Store, cx| s.check_activity_refresh(cx));
    while let Ok(command) = net_rx.try_recv() {
        assert!(
            !matches!(
                command,
                NetCommand::GitHubPass { .. } | NetCommand::AzurePass { .. }
            ),
            "disabled integrations never queue an activity pass"
        );
    }
    cx.read_entity(&store, |s, _| {
        assert!(
            s.next_activity_refresh.expect("the clock re-arms anyway") > std::time::Instant::now(),
        );
    });

    let _ = std::fs::remove_file(&scratch);
    let _ = std::fs::remove_file(&gh);
}

/// A refresh's eager GitHub/Azure set: favorites and the selected repo, the
/// archived tagged rows excluded; disabled integrations keep the eager set
/// silent too.
#[gpui::test]
fn refresh_kicks_the_eager_github_and_azure_set_only(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    cx.update(gpui_kit::init);
    scratch_home();

    let gh = fake_gh_executable("eager");
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-eager-probe-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &scratch,
        format!(
            r#"{{"schema_version": 1, "repos": {{ "github_executable": "{}", "azure_devops_pat": "pat" }}, "notifications": {{ "enabled": false }}}}"#,
            gh.display()
        ),
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &["favorites"]),
            entry("beta", "/probe/beta", &[]),
            entry("gamma", "/probe/gamma", &["favorites", "archived"]),
        ]);
        store
    });
    while net_rx.try_recv().is_ok() {}

    cx.update_entity(&store, |s: &mut Store, _| {
        s.scanning = false;
        s.selected_repo = Some("/probe/beta".to_string());
    });
    cx.update_entity(&store, |s: &mut Store, cx| s.refresh(cx));

    let mut github_folders: Option<Vec<PathBuf>> = None;
    let mut azure_folders: Option<Vec<PathBuf>> = None;
    while let Ok(command) = net_rx.try_recv() {
        match command {
            NetCommand::GitHubPass { folders, .. } => github_folders = Some(folders),
            NetCommand::AzurePass { folders, .. } => azure_folders = Some(folders),
            _ => {}
        }
    }
    let eager = vec![PathBuf::from("/probe/alpha"), PathBuf::from("/probe/beta")];
    assert_eq!(
        github_folders.expect("the favorite and the selected repo re-ask"),
        eager,
        "the eager set covers favorites and the selection, not the archived"
    );
    assert_eq!(
        azure_folders.expect("the same set feeds Azure"),
        eager,
        "the eager set covers favorites and the selection, not the archived"
    );

    // a disabled integration silences its side of the eager set
    cx.update_entity(&store, |s: &mut Store, _| {
        s.scanning = false;
        s.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = false;
        });
    });
    cx.update_entity(&store, |s: &mut Store, cx| s.refresh(cx));
    while let Ok(command) = net_rx.try_recv() {
        assert!(
            !matches!(
                command,
                NetCommand::GitHubPass { .. } | NetCommand::AzurePass { .. }
            ),
            "disabled integrations never queue the eager set"
        );
    }

    let _ = std::fs::remove_file(&scratch);
    let _ = std::fs::remove_file(&gh);
}

/// Leaks a per-row selector for debug_bounds (which wants 'static).
fn row_selector(prefix: &str, row: usize) -> &'static str {
    Box::leak(format!("{prefix}{row}").into_boxed_str())
}

/// The archiving flow: an archived repo leaves the live projection (and every
/// background pass) by default, the Archive chip counts it and switches the
/// list to the archived rows alone, and the rail's menu restores the selected
/// one: the tag drops, the folder re-probes, a toast confirms.
#[gpui::test]
fn archived_repos_hide_toggle_and_restore(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &["favorites"]),
            entry("beta", "/probe/beta", &["archived"]),
            entry("gamma", "/probe/gamma", &[]),
        ]);
        store
    });
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.read_entity(&store, |s, _| s
            .repos
            .iter()
            .find(|r| r.name == "beta")
            .is_some_and(|r| r.is_archived())),
        "the seeded repo carries the archived tag"
    );
    assert_eq!(
        cx.read_entity(&store, |s, _| s.projected.len()),
        2,
        "the archived repo hides from the default projection"
    );
    assert!(
        cx.debug_bounds("archive-chip").is_some(),
        "the Archive chip shows while an archived repo exists"
    );

    // the chip switches the list to the archived rows alone
    let chip = cx
        .debug_bounds("archive-chip")
        .expect("the archive chip renders");
    cx.simulate_click(chip.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.read_entity(&store, |s, _| s.show_archived));
    assert_eq!(
        cx.read_entity(&store, |s, _| s.projected.len()),
        1,
        "the Archive filter projects the archived repo alone"
    );
    let beta_row = cx.read_entity(&store, |s, _| {
        s.projected
            .iter()
            .position(|row| matches!(row, ProjectedRow::Repo(ix) if s.repos[*ix].name == "beta"))
            .expect("the archived row is the archive view's only row")
    });
    assert_eq!(beta_row, 0, "the archive view holds the archived row alone");
    // toggling the chip off restores the live projection
    dialog_click(cx, "archive-chip");
    assert!(!cx.read_entity(&store, |s, _| s.show_archived));
    assert_eq!(
        cx.read_entity(&store, |s, _| s.projected.len()),
        2,
        "the live rows return when the Archive filter is off"
    );
    // back to the archive view for the restore flow below
    dialog_click(cx, "archive-chip");
    assert!(cx.read_entity(&store, |s, _| s.show_archived));
    // restore: the rail's menu acts on the row it opened on
    dialog_click(cx, row_selector("repo-row-", beta_row));
    dialog_click(cx, "insp-more");
    dialog_click(cx, "insp-menu-archive");
    assert!(
        !cx.read_entity(&store, |s, _| s
            .repos
            .iter()
            .find(|r| r.name == "beta")
            .is_some_and(|r| r.is_archived())),
        "restore drops the archived tag"
    );
    let mut restored_probe = false;
    while let Ok(command) = net_rx.try_recv() {
        let NetCommand::ProbeAll { folders } = command else {
            continue;
        };
        if folders == vec![PathBuf::from("/probe/beta")] {
            restored_probe = true;
        }
    }
    assert!(restored_probe, "restore re-probes the restored folder");
    assert!(
        cx.debug_bounds("toast-0").is_some(),
        "restore confirms with a toast"
    );
}

fn scanned(name: &str, path: &str) -> warp_station_core::scan::ScannedRepo {
    warp_station_core::scan::ScannedRepo {
        name: name.into(),
        folder_path: PathBuf::from(path),
        solution_path: None,
        tags: Vec::new(),
    }
}

fn dialog_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let b = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} missing from the frame"));
    cx.simulate_click(b.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn dialog_draw(cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// The Add dialog: results arrive through the store (the net settle path),
/// Add stays gated until a row is checked — a no-op click must not close the
/// dialog — and Rescan resets to the Scan state through the real field +
/// button interaction.
#[gpui::test]
fn add_dialog_gated_add_and_rescan(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    dialog_draw(cx);

    dialog_click(cx, "add-repo-button");
    assert!(
        cx.debug_bounds("add-repo-overlay").is_some(),
        "dialog opens"
    );
    assert!(
        cx.debug_bounds("btn-Scan").is_some(),
        "the dedicated Scan button renders"
    );
    assert!(
        cx.debug_bounds("add-dialog-close").is_some(),
        "the header close button renders"
    );

    // every action in the card is the family's control height, and the field
    // is the field height: a 26px action beside the 36px field left the row
    // ragged (the Browse button floated mid-field)
    let control = warpui_kit_core::shell::control_height();
    for selector in ["btn-Browse…", "btn-Scan", "depth-stepper"] {
        let bound = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} draws"));
        assert_eq!(
            bound.size.height, control,
            "{selector} is one control height"
        );
    }
    let field = cx
        .debug_bounds("add-root-input")
        .expect("the folder field draws");
    assert_eq!(
        field.size.height,
        warpui_kit_core::shell::field_height(),
        "the folder field keeps the shared field height"
    );

    // the net settle path: the worker drops results on the store, the page
    // drains them while drawing
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.deep_scan_result = Some(vec![
            scanned("repo-x", "/probe/scan/repo-x"),
            scanned("repo-y", "/probe/scan/repo-y"),
        ]);
        cx.notify();
    });
    cx.run_until_parked();
    dialog_draw(cx);
    assert!(
        cx.debug_bounds("btn-accent-Add 2").is_some(),
        "the footer names the count it will add"
    );
    assert!(cx.debug_bounds("found-repo-0").is_some());

    // uncheck both rows: the disabled Add must be a no-op, not a close
    dialog_click(cx, "found-repo-0");
    dialog_click(cx, "found-repo-1");
    dialog_click(cx, "btn-accent-Add");
    assert!(
        cx.debug_bounds("add-repo-overlay").is_some(),
        "gated Add must not close the dialog"
    );

    // type a fresh path and Scan again: stale rows are cleared, the dialog
    // holds; the results well is back to its empty text
    dialog_click(cx, "add-root-input");
    cx.simulate_input("/probe/scan-root");
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "btn-Scan");
    assert!(
        cx.debug_bounds("found-repo-0").is_none(),
        "stale results are cleared on rescan"
    );
    assert!(cx.debug_bounds("add-repo-overlay").is_some());

    // the header X closes the dialog
    dialog_click(cx, "add-dialog-close");
    assert!(
        cx.debug_bounds("add-repo-overlay").is_none(),
        "the X close button dismisses the dialog"
    );
}

/// Browse → pick is the whole answer: the picked folder fills the field and
/// the scan starts without a second press (no "pick it, then scan it" step).
#[gpui::test]
fn add_dialog_scans_the_picked_folder(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "add-repo-button");

    dialog_click(cx, "btn-Browse…");
    assert!(
        cx.did_prompt_for_paths(),
        "Browse opens the platform folder picker"
    );
    cx.simulate_path_prompt_response(|options| {
        assert!(!options.files, "the picker selects folders only");
        assert!(options.directories);
        assert!(!options.multiple);
        Some(vec!["/probe/picked".into()])
    });
    cx.run_until_parked();
    dialog_draw(cx);

    assert!(
        cx.debug_bounds("btn-Scanning…").is_some(),
        "the pick starts the scan on its own"
    );
    let mut roots = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::DeepScan { root, .. } = command {
            roots.push(root);
        }
    }
    assert_eq!(
        roots,
        vec!["/probe/picked".to_string()],
        "the scan asks for the folder the picker returned"
    );

    // the settle brings the rows back and the button out of its busy state
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.deep_scan_result = Some(vec![scanned("picked-repo", "/probe/picked/repo")]);
        cx.notify();
    });
    cx.run_until_parked();
    dialog_draw(cx);
    assert!(
        cx.debug_bounds("found-repo-0").is_some(),
        "the picked folder's results render"
    );
    assert!(
        cx.debug_bounds("btn-Scan").is_some(),
        "the scan control returns after the settle"
    );

    // a cancelled picker answers with no folder: nothing is scanned, and the
    // button stops waiting (the dialog stays as it was)
    dialog_click(cx, "btn-Browse…");
    assert!(
        cx.did_prompt_for_paths(),
        "Browse opens the platform folder picker again"
    );
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    dialog_draw(cx);
    assert!(
        net_rx.try_recv().is_err(),
        "a cancelled picker does not scan anything"
    );
    assert!(
        cx.debug_bounds("btn-Browse…").is_some(),
        "Browse is a button again after a cancelled picker"
    );
}

/// A folder picked while a scan is still running is the newer question: it
/// waits for that scan to settle, then rescans against the picked folder — a
/// stale result set never stands in for the folder the user just chose.
#[gpui::test]
fn add_dialog_rescans_a_pick_that_lands_mid_scan(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "add-repo-button");

    // type a path, open the picker, then start the typed scan before the
    // picker answers
    dialog_click(cx, "add-root-input");
    cx.simulate_input("/probe/typed");
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "btn-Browse…");
    assert!(
        cx.did_prompt_for_paths(),
        "Browse opens the platform folder picker"
    );
    dialog_click(cx, "btn-Scan");
    let mut roots = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::DeepScan { root, .. } = command {
            roots.push(root);
        }
    }
    assert_eq!(
        roots,
        vec!["/probe/typed".to_string()],
        "the typed path scans"
    );

    // the pick lands before that scan settles: no second scan yet
    cx.simulate_path_prompt_response(|_| Some(vec!["/probe/picked".into()]));
    cx.run_until_parked();
    dialog_draw(cx);
    assert!(
        net_rx.try_recv().is_err(),
        "the running scan is not cut off mid-flight"
    );

    // its settle releases the queued scan of the picked folder
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.deep_scan_result = Some(vec![scanned("typed-repo", "/probe/typed/repo")]);
        cx.notify();
    });
    cx.run_until_parked();
    dialog_draw(cx);
    let mut rescanned = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::DeepScan { root, .. } = command {
            rescanned.push(root);
        }
    }
    assert_eq!(
        rescanned,
        vec!["/probe/picked".to_string()],
        "the picked folder wins once the earlier scan settles"
    );
}

/// The Add dialog's commit must persist the new folders as scan roots: the
/// listing scan rebuilds the list from the roots and drops everything else,
/// so an add that only lands in the repo cache is erased by the next rescan
/// (startup, Refresh).
#[gpui::test]
fn register_repos_persists_new_folders_as_scan_roots(cx: &mut TestAppContext) {
    let home = std::env::temp_dir().join(format!(
        "warp-station-register-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; other tests in this binary tolerate a
    // default-settings store, so a racing HOME read is harmless. USERPROFILE
    // too on Windows: this probe saves through the store's default service,
    // which would otherwise persist into the real ~/.warp.
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
    };

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    cx.update_entity(&store, |s: &mut Store, _| {
        s.replace_repos(vec![entry("alpha", "/probe/alpha", &[])]);
    });

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.register_repos(
            &[
                scanned("repo-x", "/probe/scan/repo-x"),
                scanned("alpha", "/probe/alpha"),
            ],
            cx,
        )
    });

    let (roots, names) = cx.read_entity(&store, |s, _| {
        (
            s.settings().repos.repo_scan_folders.clone(),
            s.repos.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
        )
    });
    assert_eq!(
        names,
        vec!["alpha", "repo-x"],
        "the add lands in the live list"
    );
    assert_eq!(
        roots,
        Some(vec!["/probe/scan/repo-x".to_string()]),
        "the new folder joins the persisted scan roots; known folders stay untouched"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The titlebar's window controls keep their designed 26px boxes and 30px
/// pitch: the right group's width is computed from the enabled chips, and the
/// old fixed guess sat below the real content, so the flex row crushed the
/// minimize/maximize/close cluster to a fraction of its pitch.
#[gpui::test]
fn titlebar_window_controls_keep_their_pitch(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    // a missing scratch file = default settings = NuGet + warp chips on, the
    // widest right-group the Linux build can render
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-probe-titlebar-{}.json",
        std::process::id()
    ));
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let right = cx
        .debug_bounds("titlebar-right")
        .expect("right group renders");
    let list = cx.debug_bounds("list-toggle").expect("list toggle bounds");
    let zoom = cx.debug_bounds("zoom").expect("maximize renders");
    let close = cx.debug_bounds("close-window").expect("close renders");
    // The minimize control is drawn only off Hyprland (rule R4), so this test
    // states it: the pitch below is asserted between the controls that are
    // always drawn, and minimize joins the width check when it exists. Reading
    // the session instead would make the assertion depend on the machine.
    let minimize = cx.debug_bounds("minimize-window");
    // the computed width must actually hold the content: a too-small box
    // spills the chips out of its start edge and collapses the row's gaps
    assert!(
        list.origin.x >= right.origin.x - gpui::px(0.5),
        "the toggle fits inside the right group (toggle at {:?}, group at {:?})",
        list.origin.x,
        right.origin.x
    );
    let mut controls = vec![("zoom", zoom), ("close", close)];
    if let Some(bounds) = minimize {
        controls.push(("minimize", bounds));
    }
    for (name, bounds) in controls.iter().copied() {
        assert!(
            (bounds.size.width - gpui::px(36.)).abs() < gpui::px(0.5),
            "{name} keeps its 36px box (got {:?})",
            bounds.size.width
        );
    }
    // adjacent caption buttons: glyph centers one 36px box apart — the
    // export's caption box, and the pitch has to survive the right column.
    // The zoom/close pair carries this assertion in every session; the
    // minimize pair joins it where the control is drawn.
    let pitch = |a: gpui::Bounds<gpui::Pixels>, b: gpui::Bounds<gpui::Pixels>| {
        (b.center().x - a.center().x).abs()
    };
    if let Some(minimize) = minimize {
        assert!(
            (pitch(minimize, zoom) - gpui::px(36.)).abs() < gpui::px(1.),
            "minimize/maximize sit box-to-box (got {:?})",
            pitch(minimize, zoom)
        );
    }
    assert!(
        (pitch(zoom, close) - gpui::px(36.)).abs() < gpui::px(1.),
        "maximize/close sit box-to-box (got {:?})",
        pitch(zoom, close)
    );

    let _ = std::fs::remove_file(&scratch);
}

/// The Clone dialog: the destination is editable and feeds validation — an
/// empty destination holds the dialog open with the inline error, a valid
/// one lets the commit flip the button to its busy label.
#[gpui::test]
fn clone_dialog_editable_destination_feeds_validation(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    dialog_draw(cx);

    dialog_click(cx, "clone-button");
    assert!(cx.debug_bounds("clone-overlay").is_some(), "dialog opens");
    assert!(cx.debug_bounds("btn-accent-Clone").is_some());

    // no URL yet: the disabled Clone is a no-op
    dialog_click(cx, "btn-accent-Clone");
    assert!(cx.debug_bounds("clone-overlay").is_some());

    // URL typed, destination cleared: validation must hold the dialog open
    dialog_click(cx, "clone-url-input");
    cx.simulate_input("https://github.com/owner/dt-probe-clone.git");
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "clone-dest-input");
    cx.simulate_keystrokes("ctrl-a backspace");
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "btn-accent-Clone");
    assert!(
        cx.debug_bounds("clone-overlay").is_some(),
        "a missing destination keeps the dialog open"
    );
    assert!(
        cx.debug_bounds("btn-accent-Cloning…").is_none(),
        "the clone must not have been sent"
    );

    // a valid destination passes validation: the button flips to busy (the
    // net channel has no worker in the probe, so the result never settles).
    // The platform temp dir: validation wants an existing folder, and `/tmp`
    // is only one on Unix.
    dialog_click(cx, "clone-dest-input");
    let dest = std::env::temp_dir().to_string_lossy().into_owned();
    cx.simulate_input(&dest);
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "btn-accent-Clone");
    assert!(
        cx.debug_bounds("btn-accent-Cloning…").is_some(),
        "validation passed and the commit went out"
    );
    assert!(cx.debug_bounds("clone-overlay").is_some());
}

// ---- repo groups by folder -------------------------------------------------

/// Leaks a per-key selector for debug_bounds (which wants 'static).
fn key_selector(prefix: &str, key: &str) -> &'static str {
    Box::leak(format!("{prefix}{key}").into_boxed_str())
}

/// A scratch-settings store with grouping on: two roots in disjoint trees,
/// two repos under root A, one under root B, one under neither (the "Other"
/// fallback). The default depth (1) makes each disjoint root its own header.
fn grouped_store(cx: &mut TestAppContext, probe: &str) -> gpui::Entity<Store> {
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-groups-{probe}-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"repo_scan_folders":["/roots/a","/second/b"],"group_repos_by_root":true}}"#,
    )
    .expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/roots/a/alpha", &[]),
            entry("beta", "/roots/a/beta", &[]),
            entry("gamma", "/second/b/gamma", &[]),
            entry("delta", "/elsewhere/delta", &[]),
        ]);
        store
    })
}

/// The grouped list: bands render keyed by their root and interleave before
/// their repos, and the "Other" fallback sorts last.
#[gpui::test]
fn grouped_bands_render_in_folder_order(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = grouped_store(cx, "render");
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let sketch = cx.read_entity(&store, |s, _| {
        s.projected
            .iter()
            .map(|row| match row {
                ProjectedRow::Repo(ix) => s.repos[*ix].name.clone(),
                ProjectedRow::Group { key, count, .. } => format!("#{key}({count})"),
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(
        sketch,
        vec![
            "#/roots/a(2)",
            "alpha",
            "beta",
            "#/second/b(1)",
            "gamma",
            "#other(1)",
            "delta",
        ],
        "headers interleave before their group's repos; the fallback group sorts last"
    );

    for key in ["/roots/a", "/second/b", "other"] {
        assert!(
            cx.debug_bounds(key_selector("repo-band-", key)).is_some(),
            "the {key} band renders"
        );
        assert!(
            cx.debug_bounds(key_selector("repo-band-solo-", key))
                .is_some(),
            "the {key} solo glyph renders"
        );
    }

    let _ = std::fs::remove_file(std::env::temp_dir().join(format!(
        "warp-station-groups-render-{}.json",
        std::process::id()
    )));
}

/// Depth-level grouping: depth 1 names each repo's parent, pressing a band
/// persists that key, and set_group_depth(2) live-moves the headers to the
/// folder the parents share without a rescan.
#[gpui::test]
fn depth_one_headers_sit_on_the_repos_parent_and_climb(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-groups-depth-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"repo_scan_folders":["/roots/a"],"group_repos_by_root":true}}"#,
    )
    .expect("scratch settings");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/roots/a/work/alpha", &[]),
            entry("beta", "/roots/a/work/beta", &[]),
            entry("gamma", "/roots/a/side/gamma", &[]),
        ]);
        store
    });
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let sketch = cx.read_entity(&store, |s, _| {
        s.projected
            .iter()
            .map(|row| match row {
                ProjectedRow::Repo(ix) => s.repos[*ix].name.clone(),
                ProjectedRow::Group { key, count, .. } => format!("#{key}({count})"),
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(
        sketch,
        vec![
            "#/roots/a/side(1)",
            "gamma",
            "#/roots/a/work(2)",
            "alpha",
            "beta"
        ],
        "depth 1 names each repo's parent"
    );
    assert!(
        cx.debug_bounds("repo-band-/roots").is_none(),
        "the parent-folder band is not where depth 1 puts it"
    );
    assert!(
        cx.debug_bounds("repo-band-/roots/a").is_none(),
        "the shared-folder band waits for depth 2"
    );
    assert!(
        cx.debug_bounds("repo-band-/roots/a/work").is_some(),
        "the parent band renders"
    );
    assert!(
        cx.debug_bounds("repo-band-/roots/a/side").is_some(),
        "the nested parent's band renders too"
    );

    let band = cx
        .debug_bounds("repo-band-/roots/a/work")
        .expect("the parent band renders");
    cx.simulate_click(band.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert_eq!(
        cx.read_entity(&store, |s, _| s.settings().repos.collapsed_groups.clone()),
        Some(vec!["/roots/a/work".to_string()]),
        "the parent-folder key persists like any group key"
    );

    cx.update_entity(&store, |s: &mut Store, _| s.set_group_depth(2));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let sketch = cx.read_entity(&store, |s, _| {
        s.projected
            .iter()
            .map(|row| match row {
                ProjectedRow::Repo(ix) => s.repos[*ix].name.clone(),
                ProjectedRow::Group { key, count, .. } => format!("#{key}({count})"),
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(
        sketch,
        vec!["#/roots/a(3)", "alpha", "beta", "gamma"],
        "depth 2 raises the headers to the folder the parents share; the old collapse key stops matching"
    );

    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(scans, 1, "the depth move must not rescan");

    let _ = std::fs::remove_file(std::env::temp_dir().join(format!(
        "warp-station-groups-depth-{}.json",
        std::process::id()
    )));
}

/// Without the grouping setting the list stays flat: no bands anywhere and one
/// row per repo.
#[gpui::test]
fn grouping_off_keeps_the_list_flat(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    // same scan roots, no GroupReposByRoot — the setting's absence means off
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-groups-off-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"repo_scan_folders":["/roots/a","/roots/b"]}}"#,
    )
    .expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/roots/a/alpha", &[]),
            entry("beta", "/roots/a/beta", &[]),
            entry("gamma", "/roots/b/gamma", &[]),
            entry("delta", "/elsewhere/delta", &[]),
        ]);
        store
    });
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert_eq!(
        cx.read_entity(&store, |s, _| s.projected.len()),
        4,
        "one row per repo, no headers"
    );
    for key in ["/roots/a", "/roots/b", "other"] {
        assert!(
            cx.debug_bounds(key_selector("repo-band-", key)).is_none(),
            "no band renders for {key} while grouping is off"
        );
    }
    assert!(
        cx.debug_bounds("repo-row-0").is_some(),
        "row 0 is a repo row, not a header"
    );

    let _ = std::fs::remove_file(&scratch);
}

/// Soloing a group is a filter like any other: the selected repo can fall out
/// of the projection, so the rail and the detail pane move to a row the list
/// still draws instead of keeping a hidden repository on screen.
#[gpui::test]
fn soloing_another_group_reconciles_the_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = grouped_store(cx, "solo-reconcile");
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // alpha lives under /roots/a; delta is the one repo under "other"
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/roots/a/alpha", cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone())
            .as_deref(),
        Some("/roots/a/alpha"),
        "the selected row is the one the detail pane names"
    );

    // solo "other", which alpha is not in
    store.update(cx, |s, cx| s.solo_group("other", cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let selected = cx.read_entity(&store, |s, _| s.selected_repo.clone());
    assert_eq!(
        selected.as_deref(),
        Some("/elsewhere/delta"),
        "the selection moves to a row the soloed rail still draws"
    );
    // the soloed projection is the "other" band and its one repo row
    assert!(
        cx.debug_bounds("repo-band-other").is_some(),
        "the soloed group's band draws"
    );
    assert!(
        cx.debug_bounds(key_selector("repo-band-", "/roots/a"))
            .is_none(),
        "the soloed-away group's band is not on the rail"
    );
    assert!(
        cx.debug_bounds("repo-row-1").is_some(),
        "the soloed group's repo row draws under its band"
    );
    let detail = cx.read_entity(&store, |s, _| {
        s.selected_entry().map(|repo| repo.name.clone())
    });
    assert_eq!(
        detail.as_deref(),
        Some("delta"),
        "the detail pane no longer shows the row the rail hides"
    );

    let _ = std::fs::remove_file(std::env::temp_dir().join(format!(
        "warp-station-groups-solo-reconcile-{}.json",
        std::process::id()
    )));
}

/// Collapsing the selected repo's folder takes its row off the rail; the
/// selection falls back to a visible row rather than keeping the detail on a
/// repository nothing draws any more.
#[gpui::test]
fn collapsing_the_selected_group_reconciles_the_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = grouped_store(cx, "collapse-reconcile");
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/roots/a/alpha", cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    store.update(cx, |s, cx| s.toggle_group_collapse("/roots/a", cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert_eq!(
        cx.read_entity(&store, |s, _| s.settings().repos.collapsed_groups.clone()),
        Some(vec!["/roots/a".to_string()]),
        "the band press persists the collapsed key"
    );
    let selected = cx.read_entity(&store, |s, _| s.selected_repo.clone());
    assert!(
        selected.as_deref() != Some("/roots/a/alpha"),
        "the hidden repository is no longer selected: {selected:?}"
    );
    let detail = cx.read_entity(&store, |s, _| s.selected_entry().map(|r| r.name.clone()));
    assert_eq!(
        detail.as_deref(),
        Some("gamma"),
        "the detail pane follows the first row the collapsed rail still draws"
    );

    let _ = std::fs::remove_file(std::env::temp_dir().join(format!(
        "warp-station-groups-collapse-reconcile-{}.json",
        std::process::id()
    )));
}

/// Held arrow keys must not rewrite settings per row (audit B2): the
/// in-memory selection moves at once, the file gets only the final row after
/// the debounce.
#[gpui::test]
fn selection_persists_once_after_the_debounce(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-selection-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
        );
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha", &[]),
            entry("beta", "/probe/beta", &[]),
        ]);
        store
    });

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.select_repo("/probe/beta", cx);
    });
    assert_eq!(
        store.read_with(cx, |s: &Store, _| s.settings().repos.selected_repo.clone()),
        None,
        "the burst has not written the settings file yet"
    );

    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    assert_eq!(
        store.read_with(cx, |s: &Store, _| s.settings().repos.selected_repo.clone()),
        Some("/probe/beta".to_string()),
        "only the row the burst landed on is persisted"
    );
}

/// Cancel during a clone is a real stop, not just a dismissed dialog: the
/// flag the net command carries flips, a busy clone cannot be sent twice by
/// Enter, and the settle closes the dialog with a toast.
#[gpui::test]
fn clone_cancel_stops_the_running_clone(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    dialog_draw(cx);

    dialog_click(cx, "clone-button");
    dialog_click(cx, "clone-url-input");
    cx.simulate_input("https://github.com/owner/dt-probe-clone.git");
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "clone-dest-input");
    let dest = std::env::temp_dir().to_string_lossy().into_owned();
    cx.simulate_input(&dest);
    cx.run_until_parked();
    dialog_draw(cx);
    dialog_click(cx, "btn-accent-Clone");
    assert!(
        cx.debug_bounds("btn-accent-Cloning…").is_some(),
        "the clone went out and the button is busy"
    );

    // the command carries the dialog's stop request
    let mut cancel = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Clone { cancel: flag, .. } = command {
            cancel = flag;
        }
    }
    let cancel = cancel.expect("the clone carries a cancel flag");
    assert!(!cancel.is_cancelled());

    // Enter in the URL field lands on commit_clone too; busy must swallow it
    dialog_click(cx, "clone-url-input");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let mut sent_again = false;
    while let Ok(command) = net_rx.try_recv() {
        sent_again |= matches!(command, NetCommand::Clone { .. });
    }
    assert!(!sent_again, "a second clone must not start while one runs");

    // Cancel flips the flag and holds the dialog for the settle
    dialog_click(cx, "btn-Cancel");
    assert!(cancel.is_cancelled(), "Cancel stops the transfer");
    assert!(
        cx.debug_bounds("clone-overlay").is_some(),
        "the dialog stays until the killed clone settles"
    );
    assert!(
        cx.debug_bounds("btn-accent-Cancelling…").is_some(),
        "the button says what it is doing"
    );

    // the settle closes the dialog and confirms the stop
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.clone_result = Some((
            dest,
            "dt-probe-clone".into(),
            warp_station_core::model::GitSyncResult::cancelled(),
        ));
        cx.notify();
    });
    cx.run_until_parked();
    dialog_draw(cx);
    assert!(
        cx.debug_bounds("clone-overlay").is_none(),
        "the cancelled clone closes its dialog"
    );
    assert!(
        cx.debug_bounds("toast-0").is_some(),
        "the stop is confirmed as a toast"
    );
}

/// The Add dialog's enabled Add button really commits: the checked row joins
/// the list and its folder becomes a persisted scan root — the "it did not
/// save" report. The store takes an explicit settings file so a sibling probe
/// swapping the process HOME cannot move the assertions.
#[gpui::test]
fn add_dialog_commit_persists_the_checked_repo(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch =
        std::env::temp_dir().join(format!("warp-station-add-save-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&scratch);
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha", &[])]);
        store
    });
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    dialog_draw(cx);

    dialog_click(cx, "add-repo-button");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.deep_scan_result = Some(vec![scanned("repo-x", "/probe/scan/repo-x")]);
        cx.notify();
    });
    cx.run_until_parked();
    dialog_draw(cx);
    assert!(
        cx.debug_bounds("btn-accent-Add 1").is_some(),
        "the scanned row starts checked and Add is armed"
    );

    dialog_click(cx, "btn-accent-Add 1");
    assert!(
        cx.debug_bounds("add-repo-overlay").is_none(),
        "a committed add closes the dialog"
    );
    let (list_has, roots_have) = cx.read_entity(&store, |s, _| {
        (
            s.repos.iter().any(|r| r.name == "repo-x"),
            s.settings()
                .repos
                .repo_scan_folders
                .iter()
                .flatten()
                .any(|root| root == "/probe/scan/repo-x"),
        )
    });
    assert!(list_has, "the added repo joins the live list");
    assert!(roots_have, "the added folder becomes a scan root");

    // a fresh read of the same file finds the root the add wrote: the next
    // launch's scan is what rebuilds the list from
    let saved = std::fs::read_to_string(&scratch).unwrap_or_default();
    assert!(
        saved.contains("/probe/scan/repo-x"),
        "the root is persisted: {saved}"
    );
    let reopened = warp_station_core::settings::SettingsService::at_readonly(scratch.clone());
    assert!(
        reopened
            .get()
            .repos
            .repo_scan_folders
            .iter()
            .flatten()
            .any(|root| root == "/probe/scan/repo-x"),
        "the next launch reads the root back"
    );

    let _ = std::fs::remove_file(&scratch);
}

fn probe_draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn probe_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    probe_draw(cx);
}

fn probe_right_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    let at = bounds.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    probe_draw(cx);
}

/// The head's "⋯" card prints the sheet's Alt chords beside the two verbs they
/// act on; every row without a binding prints no keycap.
#[gpui::test]
fn the_repo_head_menu_prints_the_alt_chords(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    probe_draw(cx);

    probe_click(cx, "insp-more");
    assert!(
        cx.debug_bounds("insp-repo-menu").is_some(),
        "the head's card opens"
    );
    assert!(
        cx.debug_bounds("menu-key-Alt F").is_some(),
        "favorite prints the sheet's Alt F"
    );
    assert!(
        cx.debug_bounds("menu-key-Alt A").is_some(),
        "archive prints the sheet's Alt A"
    );
    assert!(
        cx.debug_bounds("insp-menu-copy-path").is_some(),
        "a row with no binding still draws"
    );
    assert!(
        cx.debug_bounds("menu-key-Alt C").is_none(),
        "the head's card has no Changes row, so no Alt C keycap"
    );
}

/// A list row's right press selects it and opens the same verbs as the head's
/// card for that repository, with the keys the sheet binds and the remove's
/// two-press arm.
#[gpui::test]
fn the_repo_row_menu_mirrors_the_head_verbs(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    store.update(cx, |s, _| {
        // the row card offers Open in GitHub under the same rule as the head's
        s.repos[1].github_web_url = Some("https://github.com/probe/beta".into());
        s.update_settings(|settings| {
            settings.repos.repo_scan_folders = Some(vec![
                "/probe/alpha".into(),
                "/probe/beta".into(),
                "/probe/gamma".into(),
            ]);
        });
    });
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    probe_draw(cx);

    probe_right_click(cx, "repo-row-1");
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone())
            .as_deref(),
        Some("/probe/beta"),
        "the right press selects the row"
    );
    assert!(
        cx.debug_bounds("repo-row-menu").is_some(),
        "the row's card opens at the pointer"
    );
    for keys in ["Enter", "Alt C", "Alt F", "Alt A"] {
        let selector: &'static str = Box::leak(format!("menu-key-{keys}").into_boxed_str());
        assert!(
            cx.debug_bounds(selector).is_some(),
            "{keys} prints on the row card"
        );
    }
    assert!(
        cx.debug_bounds("insp-menu-copy-path").is_some(),
        "Copy folder path is one of the row's verbs"
    );
    assert!(
        cx.debug_bounds("insp-menu-github").is_some(),
        "Open in GitHub follows the head's web-URL rule"
    );

    // Escape takes the card down and removes nothing
    cx.simulate_keystrokes("escape");
    probe_draw(cx);
    assert!(
        cx.debug_bounds("repo-row-menu").is_none(),
        "Escape closes the row card"
    );

    // the favorite verb runs the store's toggle and closes the card
    probe_right_click(cx, "repo-row-1");
    probe_click(cx, "insp-menu-favorite");
    assert!(
        cx.read_entity(&store, |s, _| {
            s.repos[1]
                .tags
                .iter()
                .any(|tag| tag.eq_ignore_ascii_case("favorites"))
        }),
        "the row's favorite verb toggled the repository's tag"
    );
    assert!(
        cx.debug_bounds("repo-row-menu").is_none(),
        "the action closes the card"
    );

    // remove takes two presses: the first arms, the second removes
    probe_right_click(cx, "repo-row-1");
    probe_click(cx, "insp-menu-remove");
    assert!(
        cx.debug_bounds("repo-row-menu").is_some(),
        "arming keeps the row card open"
    );
    assert_eq!(
        cx.read_entity(&store, |s, _| {
            s.settings()
                .repos
                .repo_scan_folders
                .clone()
                .unwrap_or_default()
        })
        .len(),
        3,
        "the first press removes nothing"
    );
    probe_click(cx, "insp-menu-remove");
    assert_eq!(
        cx.read_entity(&store, |s, _| {
            s.settings()
                .repos
                .repo_scan_folders
                .clone()
                .unwrap_or_default()
        }),
        vec!["/probe/alpha".to_string(), "/probe/gamma".to_string()],
        "the second press removes the repository"
    );
    assert!(
        cx.debug_bounds("repo-row-menu").is_none(),
        "the removal closes the row card"
    );
}
