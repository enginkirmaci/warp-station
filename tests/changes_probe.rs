//! Headless draw probe for the Changes workspace: a real window over a store
//! loaded with the live repository's actual snapshot, branches and history —
//! two draws without a panic means the view's element tree is sound.

use gpui::prelude::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;

mod common;

/// Serializes the HOME-swapping new-branch probe against its siblings.
static HOME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A scratch HOME for one probe, with the suite's app registry naming the test
/// binary as warp-agent. It restores the previous environment and removes the
/// scratch directory on drop. Callers hold [`HOME_ENV_LOCK`] for the test's
/// body.
struct ScratchHome {
    home: std::path::PathBuf,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ScratchHome {
    fn new(tag: &str) -> Self {
        let home =
            std::env::temp_dir().join(format!("warp-station-{tag}-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        let keys: &[&str] = if cfg!(windows) {
            &["HOME", "USERPROFILE", "XDG_CONFIG_HOME"]
        } else {
            &["HOME", "XDG_CONFIG_HOME"]
        };
        let saved = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        // SAFETY: process-global env; serialized against the siblings by
        // HOME_ENV_LOCK. USERPROFILE too on Windows: the data root resolves
        // from it first, and a HOME-only scratch leaves the real ~/.warp live.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        }
        common::install_fake_warp_agent(&home);
        Self { home, saved }
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            // SAFETY: restoring the process-global env we replaced in `new`.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// Scratch settings for one probe, keyed by the test's name, the pid and a
/// per-call counter so parallel probes never share a file. Arrangement state
/// (selection, open tabs, the archive toggle) persists now, so an unisolated
/// store would read the developer's live arrangement — the first-row probe
/// flaked on exactly that — and write test choices into the real
/// ~/.warp/settings.json.
fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-changes-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

#[gpui_kit::gpui::test]
fn changes_view_draws_over_real_data(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    // The app repository root: the nearest ancestor that carries .git. The
    // old fixed depth assumed the monorepo's apps/<name> nesting.
    let here = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|path| path.join(".git").exists())
        .expect("probe repo should be a git checkout")
        .to_path_buf();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-changes_view_draws_over_real_data"),
        );
        // prime the bottom bar with a REAL snapshot of this repository
        let snapshot = warp_station_core::git::read::change_snapshot(&here);
        let branches = warp_station_core::git::read::branches(&here).unwrap_or_default();
        let recent = warp_station_core::git::read::recent_commits(&here).unwrap_or_default();
        let unpushed = warp_station_core::git::read::unpushed_hashes(&here);
        store.replace_repos(vec![warp_station_core::repo_store::RepoEntry {
            name: "probe-repo".into(),
            folder_path: here.clone(),
            solution_path: None,
            tags: vec![],
            git_branch_name: Some("main".into()),
            git_modified_count: snapshot
                .as_ref()
                .map(|s| s.status_files.len() as u32)
                .unwrap_or(0),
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
        }]);
        store.select_repo(&here.to_string_lossy(), cx);
        store.set_changes(snapshot);
        store.changes_loaded_for = Some(here.to_string_lossy().to_string());
        store.branches = branches;
        store.recent_commits = recent;
        store.unpushed = unpushed;
        store
    });

    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    // a second draw after an expand toggle would need input; two consecutive
    // draws still exercise the full tree including the rail and both sections
    cx.update(|window, cx| drop(window.draw(cx)));

    let loaded = cx.read_entity(&store, |s, _| s.changes_loaded_for.is_some());
    assert!(loaded, "changes should be loaded for the selected repo");
}

/// A pushed feature branch with no pull request draws the toolbar's Create
/// verb; an open pull request with that head turns the same slot into View.
#[gpui_kit::gpui::test]
fn the_toolbar_offers_the_branchs_pull_request_step(cx: &mut TestAppContext) {
    use warp_station_core::github::{GitHubItem, GitHubSnapshot};

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store =
            Store::with_settings(net_tx, scratch_service("changes-pull-step")).without_flow_cache();
        store.replace_repos(vec![warp_station_core::repo_store::RepoEntry {
            name: "probe-repo".into(),
            folder_path: std::path::PathBuf::from("/probe/flow"),
            solution_path: None,
            tags: vec![],
            git_branch_name: Some("feat/flow".into()),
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
            github_web_url: Some("https://github.com/o/flow".into()),
            azure_work_item_count: 0,
        }]);
        store.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.enable_azure_devops = false;
            // the probe binary stands in for gh; nothing is spawned
            settings.repos.github_executable = std::env::current_exe()
                .expect("the test binary")
                .to_string_lossy()
                .to_string();
        });
        store.select_repo("/probe/flow", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store
    });
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("rail-create-pr").is_some(),
        "a pushed branch with no pull request draws Create PR"
    );
    assert!(
        cx.debug_bounds("rail-view-pr").is_none(),
        "and not the View verb"
    );
    assert!(
        cx.debug_bounds("flow-strip").is_some(),
        "the pushed branch draws the four-step flow strip"
    );
    assert!(
        cx.debug_bounds("flow-step-create").is_some(),
        "the strip starts at Create PR"
    );

    // the branch already has an open pull request
    cx.update_entity(&store, |s, _| {
        s.github_by_folder.insert(
            "/probe/flow".into(),
            std::sync::Arc::new(GitHubSnapshot {
                available: true,
                pulls: vec![GitHubItem {
                    number: 12,
                    head_ref_name: Some("feat/flow".into()),
                    is_pull_request: true,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("rail-view-pr").is_some(),
        "the open pull request turns the verb into View PR"
    );
    for step in ["create", "merge", "pipeline", "result"] {
        let selector = match step {
            "create" => "flow-step-create",
            "merge" => "flow-step-merge",
            "pipeline" => "flow-step-pipeline",
            _ => "flow-step-result",
        };
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the strip draws the {step} step"
        );
    }

    // the strip opens the detail pane, above the repo name, and no chip clips
    // its two text lines
    let flow = cx.debug_bounds("flow-strip").expect("the strip draws");
    let pane = cx.debug_bounds("repos-detail").expect("the pane draws");
    assert!(
        flow.origin.y <= pane.origin.y + gpui::px(1.),
        "the flow opens the pane: strip {flow:?}, pane {pane:?}"
    );
    assert!(
        flow.origin.x == pane.origin.x && flow.size.width == pane.size.width,
        "the band spans the pane: strip {flow:?}, pane {pane:?}"
    );
    for key in ["create", "merge", "pipeline", "result"] {
        let chip_selector: &'static str = Box::leak(format!("flow-step-{key}").into_boxed_str());
        let label_selector: &'static str = Box::leak(format!("flow-label-{key}").into_boxed_str());
        let detail_selector: &'static str =
            Box::leak(format!("flow-detail-{key}").into_boxed_str());
        let chip = cx.debug_bounds(chip_selector).expect("the chip draws");
        let Some(label) = cx.debug_bounds(label_selector) else {
            continue; // the compact strip carries the label alone
        };
        let detail = cx.debug_bounds(detail_selector).expect("the detail draws");
        assert!(
            label.origin.y >= chip.origin.y,
            "{key}: the label starts inside the chip: chip {chip:?}, label {label:?}"
        );
        assert!(
            detail.origin.y + detail.size.height <= chip.origin.y + chip.size.height,
            "{key}: the detail ends inside the chip: chip {chip:?}, detail {detail:?}"
        );
    }
}

#[gpui_kit::gpui::test]
fn history_and_drill_down_draw(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    // The app repository root: the nearest ancestor that carries .git. The
    // old fixed depth assumed the monorepo's apps/<name> nesting.
    let here = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|path| path.join(".git").exists())
        .expect("probe repo should be a git checkout")
        .to_path_buf();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-history_and_drill_down_draw"),
        );
        store.replace_repos(vec![warp_station_core::repo_store::RepoEntry {
            name: "probe-repo".into(),
            folder_path: here.clone(),
            solution_path: None,
            tags: vec![],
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
        }]);
        store.select_repo(&here.to_string_lossy(), cx);
        store.set_changes(warp_station_core::git::read::change_snapshot(&here));
        store.changes_loaded_for = Some(here.to_string_lossy().to_string());
        store.set_history(
            warp_station_core::git::read::history_commits(&here, 30).unwrap_or_default(),
        );
        store.unpushed = warp_station_core::git::read::unpushed_hashes(&here);
        store
    });
    assert!(
        cx.read_entity(&store, |s, _| s.history().len()) > 5,
        "probe repo should have history"
    );
    // The rail's row-width check below names `commit-file-0`; in the tree the
    // first row can be a folder and index 0 a root file below the fold, so
    // this probe reads the flat rail where the first row is the first file.
    store.update(cx, |store, _| store.set_tree_view(false));

    let (view_handle, cx) = cx.add_window_view(|window, cx| {
        warp_station::ui::changes::ChangesView::new(store.clone(), window, cx)
    });
    cx.run_until_parked();

    // list pane
    store.update(cx, |s: &mut Store, cx| {
        s.open_detail_tab(warp_station::store::WorkspaceTab::History, cx)
    });
    cx.run_until_parked();
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // drill into the newest commit (details pre-seeded the way the net would)
    let head_hash = cx.read_entity(&store, |s, _| {
        s.history()
            .first()
            .map(|c| c.hash.clone())
            .unwrap_or_default()
    });
    let details = warp_station_core::git::read::commit_details(&here, &head_hash);
    view_handle.update(cx, |view, cx| view.drill_commit(&head_hash, cx));
    store.update(cx, |s: &mut Store, _| {
        s.commit_details = details.map(std::sync::Arc::new);
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("commit-subject").is_some(),
        "the detail names the commit it shows"
    );

    // both virtualized lists stretch their items: a row laid out as a root
    // without `w_full` shrinks to its content, so the selected fill and the
    // counts stop mid-pane
    let head_short = cx
        .read_entity(&store, |s, _| {
            s.history().first().map(|c| c.short_hash().to_string())
        })
        .unwrap_or_default();
    let history = cx
        .debug_bounds("history-list")
        .expect("the history list draws");
    let row_selector: &'static str = Box::leak(format!("commit-{head_short}").into_boxed_str());
    let row = cx
        .debug_bounds(row_selector)
        .expect("the newest commit row draws");
    assert_eq!(
        row.origin.x, history.origin.x,
        "the history row starts at the list's edge"
    );
    assert_eq!(
        row.size.width, history.size.width,
        "the history row spans the list, not its own content"
    );
    // The day header is its own row: the commit under it keeps the full row
    // height instead of shrinking to fit the header.
    let body_selector: &'static str =
        Box::leak(format!("commit-body-{head_short}").into_boxed_str());
    let body = cx
        .debug_bounds(body_selector)
        .expect("the newest commit's body draws");
    assert!(
        body.size.height > px(50.),
        "the commit under a day header keeps its height (got {})",
        f32::from(body.size.height)
    );
    if let Some(rail) = cx.debug_bounds("commit-files") {
        let toggle = cx
            .debug_bounds("files-tree-toggle")
            .expect("the commit Files head carries the tree toggle");
        assert!(
            toggle.origin.y < rail.origin.y && toggle.origin.x < rail.origin.x + rail.size.width,
            "the tree toggle sits in the commit Files head, not the diff header"
        );
        let file_row = cx
            .debug_bounds("commit-file-0")
            .expect("the commit rail's first row draws");
        assert_eq!(
            file_row.origin.x, rail.origin.x,
            "the rail row starts at the list's edge"
        );
        assert_eq!(
            file_row.size.width, rail.size.width,
            "the rail row spans the list, not its own content"
        );
    }
}

/// The Changes rail only offers verbs that can act right now: no fetch without
/// a remote, no pull with nothing behind, no push with nothing ahead, no
/// publish for a published branch — and no commit box until something is
/// staged (the commit prompt reads the index, so an unstaged-only tree has
/// nothing to commit).
#[gpui_kit::gpui::test]
fn git_verbs_and_commit_follow_the_repo_state(cx: &mut TestAppContext) {
    use warp_station_core::model::{
        GitBranchKind, GitBranchRef, GitChangeSnapshot, GitChangedFile,
    };
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }
    fn snapshot(staged: bool, unstaged: bool) -> GitChangeSnapshot {
        let staged_files = if staged {
            vec![file("staged.txt")]
        } else {
            Vec::new()
        };
        let unstaged_files = if unstaged {
            vec![file("unstaged.txt")]
        } else {
            Vec::new()
        };
        let status_files = staged_files
            .iter()
            .chain(unstaged_files.iter())
            .cloned()
            .collect();
        GitChangeSnapshot {
            status_files,
            staged_files,
            unstaged_files,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }
    }

    // the receiver stays bound: the footer's Stage all must reach the net
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("changes-git-verbs-relevant"));
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 1,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.branches = vec![GitBranchRef {
            name: "main".into(),
            kind: GitBranchKind::Local,
        }];
        store.set_changes(Some(snapshot(true, false)));
        store
    });
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // published, in sync, one staged file: fetch and the commit box only
    assert!(
        cx.debug_bounds("rail-Fetch").is_some(),
        "a remote gets Fetch"
    );
    assert!(
        cx.debug_bounds("rail-Pull").is_none(),
        "nothing behind, no Pull"
    );
    assert!(
        cx.debug_bounds("rail-Push").is_none(),
        "nothing ahead, no Push"
    );
    assert!(
        cx.debug_bounds("rail-Publish").is_none(),
        "published, no Publish"
    );
    assert!(cx.debug_bounds("rail-Sync").is_none(), "in sync, no Sync");
    assert!(
        cx.debug_bounds("commit-message").is_some(),
        "staged: commit box"
    );
    assert!(
        cx.debug_bounds("stage-all-footer").is_none(),
        "a staged tree shows the commit box, not the stage footer"
    );
    assert!(
        cx.debug_bounds("stage-all-clear").is_some(),
        "the staged header's verb is visible without hovering"
    );
    assert!(
        cx.debug_bounds("discard-all-s").is_none(),
        "staged: discarding the whole index is not offered"
    );
    click(cx, "stage-all-clear");
    let mut unstaged_all = false;
    while let Ok(command) = net_rx.try_recv() {
        unstaged_all |= matches!(
            command,
            warp_station::net::NetCommand::Git {
                action: warp_station::net::GitAction::UnstageAll,
                ..
            }
        );
    }
    assert!(unstaged_all, "the header button unstages everything");

    // both sides present: the staged section sits above the unstaged one, so
    // the index reads first as the thing the commit box will take
    cx.update_entity(&store, |s: &mut Store, _| {
        s.set_changes(Some(snapshot(true, true)));
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let staged_header = cx
        .debug_bounds("changes-section-staged")
        .expect("the staged header draws");
    let unstaged_header = cx
        .debug_bounds("changes-section-unstaged")
        .expect("the unstaged header draws");
    assert!(
        staged_header.top() < unstaged_header.top(),
        "staged first: staged header {staged_header:?}, unstaged header {unstaged_header:?}"
    );

    assert!(
        cx.debug_bounds("stage-all").is_some() && cx.debug_bounds("discard-all-u").is_some(),
        "the unstaged header's verbs stay visible without hover"
    );
    let stage = cx
        .debug_bounds("stage-all")
        .expect("the stage button draws");
    let discard = cx
        .debug_bounds("discard-all-u")
        .expect("the discard button draws");
    assert!(
        discard.origin.x < stage.origin.x,
        "discard sits left of stage: discard {discard:?}, stage {stage:?}"
    );
    // the row's hover verbs follow the same order
    for (staged, row_selector, path) in [
        (false, "u-unstaged.txt", "unstaged.txt"),
        (true, "s-staged.txt", "staged.txt"),
    ] {
        let row = cx
            .debug_bounds(row_selector)
            .unwrap_or_else(|| panic!("the {path} row draws"));
        cx.simulate_mouse_move(
            gpui::point(
                row.origin.x + row.size.width / 2.,
                row.origin.y + row.size.height / 2.,
            ),
            None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
        let discard = cx
            .debug_bounds(if staged {
                "discard-true-staged.txt"
            } else {
                "discard-false-unstaged.txt"
            })
            .unwrap_or_else(|| panic!("the {path} row discard draws"));
        let toggle = cx
            .debug_bounds(if staged {
                "toggle-true-staged.txt"
            } else {
                "toggle-false-unstaged.txt"
            })
            .unwrap_or_else(|| panic!("the {path} row toggle draws"));
        assert!(
            discard.origin.x < toggle.origin.x,
            "{path}: discard sits left of the stage toggle: discard {discard:?}, toggle {toggle:?}"
        );
    }

    // a virtualized item is laid out as its own root: the row has to say
    // `w_full`, or its hover and selected fill stop at its content instead of
    // reaching the pane's edge (the reads and the counts sat mid-row)
    let list = cx
        .debug_bounds("changes-list")
        .expect("the changes list draws");
    for selector in ["u-unstaged.txt", "s-staged.txt"] {
        let row = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("the {selector} row draws"));
        assert_eq!(
            row.origin.x, list.origin.x,
            "{selector} starts at the list's edge"
        );
        assert_eq!(
            row.size.width, list.size.width,
            "{selector} spans the list, not its own content"
        );
    }

    // the hover verbs live in their own gutter at the row's end: an icon must
    // never land on the counts (they used to sit under the absolute cluster)
    for (row_selector, staged, path) in [
        ("u-unstaged.txt", false, "unstaged.txt"),
        ("s-staged.txt", true, "staged.txt"),
    ] {
        hover(cx, row_selector);
        let counts_selector: &'static str =
            Box::leak(format!("counts-{}-{path}", if staged { "s" } else { "u" }).into_boxed_str());
        let discard_selector: &'static str =
            Box::leak(format!("discard-{staged}-{path}").into_boxed_str());
        let toggle_selector: &'static str =
            Box::leak(format!("toggle-{staged}-{path}").into_boxed_str());
        let row = cx.debug_bounds(row_selector).expect("the row draws");
        let discard = cx
            .debug_bounds(discard_selector)
            .expect("the discard draws");
        let toggle = cx
            .debug_bounds(toggle_selector)
            .expect("the stage toggle draws");
        assert_eq!(
            f32::from(discard.size.height),
            f32::from(toggle.size.height),
            "{path}: the discard and stage verbs share one height (discard {}, toggle {})",
            f32::from(discard.size.height),
            f32::from(toggle.size.height)
        );
        let toggle_right = toggle.origin.x + toggle.size.width;
        if let Some(counts) = cx.debug_bounds(counts_selector) {
            // the counts' box is the trailing zone: the verbs must fit inside
            // it, or the path (whose text stops at the zone) would sit under
            // an icon — the zone is the counts' own width, not a paid gutter
            let zone_left = counts.origin.x;
            let zone_right = counts.origin.x + counts.size.width;
            assert!(
                discard.origin.x >= zone_left,
                "{path}: the discard starts inside the counts' zone (zone left {zone_left:?}, discard {discard:?})"
            );
            assert!(
                toggle_right <= zone_right,
                "{path}: the verbs end inside the counts' zone (zone right {zone_right:?}, toggle {toggle:?})"
            );
        }
        assert!(
            toggle_right <= row.origin.x + row.size.width,
            "{path}: the hover verbs stay inside the row"
        );
    }

    // a draft longer than the well scrolls inside it; it must not grow the
    // box past its row and paint under the Commit button
    cx.update_entity(&store, |s: &mut Store, _| {
        s.commit_message_draft = Some(
            "docs(agents): add suite-wide agent instructions and app guides\n\n\
             Add a root AGENTS.md as the entry point for agents working in the monorepo:\n\n\
             - read the suite guide first\n\
             - then the app guide\n\
             - keep the shared contracts in step\n\n\
             The app guides describe the store, the net thread and the UI."
                .into(),
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let well = cx
        .debug_bounds("commit-message")
        .expect("the commit well draws");
    let button = cx
        .debug_bounds("commit-button")
        .expect("the commit button draws");
    assert!(
        well.bottom() <= button.top(),
        "a long draft stays above the button: well {well:?}, button {button:?}"
    );

    // both headers fold their rows; their verbs and the commit box stay
    assert!(cx.debug_bounds("u-unstaged.txt").is_some());
    click(cx, "changes-section-unstaged");
    assert!(
        cx.debug_bounds("u-unstaged.txt").is_none(),
        "the folded rows are gone"
    );
    hover(cx, "changes-section-unstaged");
    assert!(
        cx.debug_bounds("stage-all").is_some(),
        "the header verb survives the fold"
    );
    click(cx, "changes-section-unstaged");
    assert!(
        cx.debug_bounds("u-unstaged.txt").is_some(),
        "the rows come back"
    );

    click(cx, "changes-section-staged");
    assert!(
        cx.debug_bounds("s-staged.txt").is_none(),
        "the staged rows fold too"
    );
    assert!(
        cx.debug_bounds("commit-message").is_some(),
        "the commit box survives a folded staged section"
    );
    click(cx, "changes-section-staged");
    assert!(
        cx.debug_bounds("s-staged.txt").is_some(),
        "the staged rows come back"
    );

    // behind and ahead: Pull, Push and Sync appear
    cx.update_entity(&store, |s: &mut Store, _| {
        let entry = s.repos.iter_mut().find(|r| r.name == "alpha").unwrap();
        entry.git_to_pull_count = 2;
        entry.git_to_push_count = 3;
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("rail-Pull").is_some());
    assert!(cx.debug_bounds("rail-Push").is_some());
    assert!(cx.debug_bounds("rail-Sync").is_some());

    // unstaged only: the commit box steps aside for the stage hint
    cx.update_entity(&store, |s: &mut Store, _| {
        s.set_changes(Some(snapshot(false, true)));
        let entry = s.repos.iter_mut().find(|r| r.name == "alpha").unwrap();
        entry.git_to_pull_count = 0;
        entry.git_to_push_count = 0;
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("commit-message").is_none(),
        "nothing staged"
    );
    assert!(cx.debug_bounds("commit-button").is_none());
    assert!(cx.debug_bounds("changes-stage-hint").is_some());
    assert!(
        cx.debug_bounds("discard-all-u").is_some(),
        "unstaged still offers its discard-all without hovering"
    );
    assert!(
        cx.debug_bounds("stage-all").is_some(),
        "the unstaged header names its stage-all action"
    );
    // one press discards every unstaged file; the success toast carries the
    // Undo for the captured pre-state
    click(cx, "discard-all-u");
    assert!(
        drain_discard(&net_rx),
        "one click discards every unstaged file"
    );
    // the same verb stays a single press on a fresh tree
    cx.update_entity(&store, |s: &mut Store, _| {
        s.set_changes(Some(snapshot(false, true)))
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "discard-all-u");
    assert!(
        drain_discard(&net_rx),
        "the fresh tree's discard-all runs in one press"
    );
    assert!(
        cx.debug_bounds("stage-all-footer").is_some(),
        "the footer keeps the stage-all action"
    );
    click(cx, "stage-all-footer");
    let mut staged_all = false;
    while let Ok(command) = net_rx.try_recv() {
        staged_all |= matches!(
            command,
            warp_station::net::NetCommand::Git {
                action: warp_station::net::GitAction::StageAll,
                ..
            }
        );
    }
    assert!(staged_all, "the footer button stages everything");
    assert!(cx.debug_bounds("rail-Pull").is_none());
    assert!(cx.debug_bounds("rail-Push").is_none());
    assert!(cx.debug_bounds("rail-Sync").is_none());

    // an unpublished local branch publishes; it is not pushed
    cx.update_entity(&store, |s: &mut Store, _| {
        let entry = s.repos.iter_mut().find(|r| r.name == "alpha").unwrap();
        entry.git_branch_name = Some("feature".into());
        entry.git_branch_published = false;
        s.branches.push(GitBranchRef {
            name: "feature".into(),
            kind: GitBranchKind::Local,
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("rail-Publish").is_some(),
        "unpublished branch"
    );
    assert!(cx.debug_bounds("rail-Push").is_none());

    // a detached HEAD keeps Fetch but offers no branch verbs
    cx.update_entity(&store, |s: &mut Store, _| {
        let entry = s.repos.iter_mut().find(|r| r.name == "alpha").unwrap();
        entry.git_branch_name = Some("(detached)".into());
        entry.git_to_pull_count = 2;
        entry.git_branch_published = false;
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("rail-Fetch").is_some(),
        "fetch stays useful"
    );
    assert!(cx.debug_bounds("rail-Pull").is_none());
    assert!(cx.debug_bounds("rail-Push").is_none());
    assert!(cx.debug_bounds("rail-Publish").is_none());
    assert!(cx.debug_bounds("rail-Sync").is_none());

    // no remote: even Fetch steps aside
    cx.update_entity(&store, |s: &mut Store, _| {
        let entry = s.repos.iter_mut().find(|r| r.name == "alpha").unwrap();
        entry.git_has_remote = false;
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("rail-Fetch").is_none());
}

/// The section headers' verbs are icon-only until the pointer rests on one:
/// the label then opens beside the icon, and another verb's hover closes it.
#[gpui_kit::gpui::test]
fn header_verbs_are_icons_until_hover_opens_their_label(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-header_verbs_are_icons_until_hover_opens_their_label"),
        );
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 2,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        let staged = file("staged.txt");
        let unstaged = file("unstaged.txt");
        store.set_changes(Some(GitChangeSnapshot {
            status_files: vec![staged.clone(), unstaged.clone()],
            staged_files: vec![staged],
            unstaged_files: vec![unstaged],
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store
    });
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let rest_stage = cx.debug_bounds("stage-all").expect("stage-all draws");
    let rest_discard = cx.debug_bounds("discard-all-u").expect("discard-all draws");
    assert!(
        rest_stage.size.width < px(40.),
        "the verb starts as its icon alone: {rest_stage:?}"
    );
    assert!(
        cx.debug_bounds("stage-all-label")
            .is_none_or(|label| label.size.width <= px(1.)),
        "the label takes no room at rest"
    );

    hover(cx, "stage-all");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let open_stage = cx.debug_bounds("stage-all").expect("stage-all still draws");
    let open_label = cx
        .debug_bounds("stage-all-label")
        .expect("the hovered verb draws its label");
    assert!(
        open_stage.size.width > rest_stage.size.width + px(30.),
        "hover opens the button sideways: {open_stage:?} vs {rest_stage:?}"
    );
    assert!(
        open_label.size.width > px(30.),
        "the label is fully open: {open_label:?}"
    );
    assert!(
        cx.debug_bounds("discard-all-u")
            .is_some_and(|button| button.size.width < px(40.)),
        "only the hovered verb opens"
    );

    hover(cx, "discard-all-u");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let open_discard = cx
        .debug_bounds("discard-all-u")
        .expect("discard-all still draws");
    assert!(
        open_discard.size.width > rest_discard.size.width + px(30.),
        "discard-all opens its label too: {open_discard:?} vs {rest_discard:?}"
    );
    assert!(
        cx.debug_bounds("stage-all")
            .is_some_and(|button| button.size.width < px(40.)),
        "leaving stage-all closes it again"
    );

    // Move the pointer to the header's title, away from both verbs.
    let header = cx
        .debug_bounds("changes-section-unstaged")
        .expect("the unstaged header draws");
    cx.simulate_mouse_move(
        point(
            header.origin.x + px(8.),
            header.origin.y + header.size.height / 2.,
        ),
        None,
        Modifiers::default(),
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("discard-all-u")
            .is_some_and(|button| button.size.width < px(40.)),
        "the label closes when the pointer leaves"
    );
}

/// The commit wand can never leave "Generate & Commit" stuck: the progress
/// chip's Cancel stops the live run, a cancel is not an error, and a draft
/// that lands after a failed/cancelled run is not armed to commit itself.
#[gpui_kit::gpui::test]
fn a_failed_generation_disarms_generate_and_commit(cx: &mut TestAppContext) {
    use warp_station::net::{GitAction, NetCommand, UiEvent, WandKind};
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _home = ScratchHome::new("wand");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }

    // the fixture installs a fake warp-agent GUI with its companion, so the
    // wand gate opens without a real Warp Agent install
    let settings =
        std::env::temp_dir().join(format!("warp-station-probe-wand-{}", std::process::id()));
    std::fs::write(
        &settings,
        r#"{"schema_version":1,"warp_agent":{"enable_warp_agent":true},"opencode":{"default_model":"probe/model"}}"#,
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                settings.clone(),
            )),
        );
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 1,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        let staged = vec![file("staged.txt")];
        store.set_changes(Some(GitChangeSnapshot {
            status_files: staged.clone(),
            staged_files: staged,
            unstaged_files: Vec::new(),
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store
    });
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // an empty box over a staged file starts the wand
    click(cx, "commit-button");
    let mut started = false;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Wand { .. }) {
            started = true;
        }
    }
    assert!(started, "the click starts a wand run");
    let run_id = cx
        .read_entity(&store, |s, _| s.wand_id.clone())
        .expect("the live run has an id");
    cx.read_entity(&store, |s, _| {
        assert_eq!(s.wand_busy, Some(WandKind::Commit))
    });

    // the progress chip offers Cancel, and it targets the live run
    assert!(
        cx.debug_bounds("wand-cancel").is_some(),
        "the working chip carries a Cancel"
    );
    // The commit row on a narrow file column must keep every control inside
    // the card: the old "working…" chip pushed the Cancel past the right edge.
    let message_box = cx
        .debug_bounds("commit-message")
        .expect("the message box draws");
    for selector in ["commit-button", "wand-cancel"] {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} draws while generating"));
        assert!(
            bounds.left() >= message_box.left() - px(1.)
                && bounds.right() <= message_box.right() + px(1.),
            "{selector} stays inside the commit card: {bounds:?} vs {message_box:?}"
        );
    }
    assert!(
        cx.debug_bounds("activity-cancel").is_some(),
        "the title bar offers Cancel while a wand runs"
    );
    click(cx, "wand-cancel");
    let mut cancelled = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::CancelWand { id } = command {
            cancelled = Some(id);
        }
    }
    assert_eq!(
        cancelled.as_deref(),
        Some(run_id.as_str()),
        "Cancel stops exactly the live run"
    );
    // the title bar's stop is the one that stays reachable after a repo
    // switch; it targets the same run
    click(cx, "activity-cancel");
    let mut cancelled_again = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::CancelWand { id } = command {
            cancelled_again = Some(id);
        }
    }
    assert_eq!(cancelled_again.as_deref(), Some(run_id.as_str()));

    // the stop answers like any run: busy clears, and it is not an error
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: run_id.clone(),
                kind: WandKind::Commit,
                result: Err("cancelled".into()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.read_entity(&store, |s, _| {
        assert!(s.wand_busy.is_none(), "cancelling clears busy");
        assert!(s.wand_error.is_none(), "a cancel is not a wand error");
    });

    // a genuine failure also clears busy (the button returns to Commit
    // instead of spinning forever)
    click(cx, "commit-button");
    while net_rx.try_recv().is_ok() {}
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: "w".into(),
                kind: WandKind::Commit,
                result: Err("the model returned no text".into()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.read_entity(&store, |s, _| {
        assert!(
            s.wand_busy.is_none(),
            "the failed run cleared the busy flag"
        )
    });
    assert!(
        cx.debug_bounds("commit-button").is_some(),
        "the commit control is back"
    );

    // a late draft is just text: the failed click was disarmed
    cx.update_entity(&store, |s: &mut Store, _| {
        s.commit_message_draft = Some("late draft".into());
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        git_commands(&net_rx).is_empty(),
        "no commit fires from a failed generation"
    );

    // a successful Generate & Commit commits by itself: the store owns the
    // follow-up, not this view
    cx.update_entity(&store, |s: &mut Store, _| s.commit_message_clear = true);
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "commit-button");
    while net_rx.try_recv().is_ok() {}
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandDone {
                wand_id: "w".into(),
                kind: WandKind::Commit,
                result: Ok("generated".into()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let committed: Vec<String> = git_commands(&net_rx)
        .into_iter()
        .filter_map(|command| match command {
            NetCommand::Git {
                action: GitAction::Commit(message),
                ..
            } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(committed, vec!["generated".to_string()]);
}

fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} must be on screen"));
    let at = point(bounds.center().x, bounds.center().y);
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
}

/// A press on the catcher (away from the card) takes the row menu down.
fn close_row_menu(cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds("branch-menu-catcher")
        .expect("the row menu catcher is up");
    cx.simulate_click(bounds.origin + point(px(4.), px(4.)), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// The Changes list groups a nested change under folder rows: a folder row
/// folds its files away, and folding never re-asks for the diff.
#[gpui_kit::gpui::test]
fn nested_changes_fold_into_folder_rows(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-nested_changes_fold_into_folder_rows"),
        )
        .without_flow_cache();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 3,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        let files = vec![file("src/ui/a.rs"), file("src/ui/b.rs"), file("top.txt")];
        store.set_changes(Some(GitChangeSnapshot {
            status_files: files.clone(),
            staged_files: Vec::new(),
            unstaged_files: files,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // the nested pair sits under one folder row; the root file has none
    let folder = cx
        .debug_bounds("u-folder-src/ui")
        .expect("the folder row draws");
    let nested = cx
        .debug_bounds("u-src/ui/a.rs")
        .expect("the nested file draws");
    assert!(
        folder.origin.y < nested.origin.y,
        "the folder sits above its files: folder {folder:?}, file {nested:?}"
    );
    assert!(cx.debug_bounds("u-src/ui/b.rs").is_some());
    assert!(
        cx.debug_bounds("u-top.txt").is_some(),
        "a root file has no folder"
    );

    // selecting a file loads its diff; folding the folder must not reload it
    click(cx, "u-src/ui/a.rs");
    while net_rx.try_recv().is_ok() {}
    click(cx, "u-folder-src/ui");
    assert!(
        cx.debug_bounds("u-src/ui/a.rs").is_none(),
        "the fold hides the folder's files"
    );
    assert!(
        cx.debug_bounds("u-folder-src/ui").is_some(),
        "the folded folder keeps its row"
    );
    assert!(
        net_rx.try_recv().is_err(),
        "folding asked for no diff: the selection stayed"
    );

    // unfolding brings the files back
    click(cx, "u-folder-src/ui");
    assert!(
        cx.debug_bounds("u-src/ui/a.rs").is_some(),
        "the unfold brings the file back"
    );
}

/// A folder row carries its section's verbs: stage sends one command for the
/// subtree, discard runs in one press (the toast's Undo restores the captured
/// subtree), and a staged folder offers unstage only.
#[gpui_kit::gpui::test]
fn folder_rows_carry_the_sections_verbs(cx: &mut TestAppContext) {
    use warp_station::net::{GitAction, NetCommand};
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }
    fn snapshot(staged: &[&str], unstaged: &[&str]) -> GitChangeSnapshot {
        let staged_files: Vec<GitChangedFile> = staged.iter().map(|path| file(path)).collect();
        let unstaged_files: Vec<GitChangedFile> = unstaged.iter().map(|path| file(path)).collect();
        GitChangeSnapshot {
            status_files: staged_files
                .iter()
                .chain(unstaged_files.iter())
                .cloned()
                .collect(),
            staged_files,
            unstaged_files,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }
    }

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-folder_rows_carry_the_sections_verbs"),
        )
        .without_flow_cache();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 3,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot(
            &[],
            &["src/ui/a.rs", "src/ui/b.rs", "top.txt"],
        )));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // the hover gutter carries both verbs for an unstaged folder
    hover(cx, "u-folder-src/ui");
    assert!(
        cx.debug_bounds("stage-folder-src/ui").is_some(),
        "an unstaged folder offers stage"
    );
    assert!(
        cx.debug_bounds("discard-folder-src/ui").is_some(),
        "and discard"
    );

    // stage is one command for the whole subtree
    click(cx, "stage-folder-src/ui");
    let mut staged = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git {
            action: GitAction::StagePaths(paths),
            ..
        } = command
        {
            staged = Some(paths);
        }
    }
    assert_eq!(
        staged.as_deref(),
        Some(["src/ui/a.rs".to_string(), "src/ui/b.rs".to_string()].as_slice()),
        "one command stages the folder's subtree, and only its files"
    );

    // discard runs in one press; the success toast's Undo restores it
    hover(cx, "u-folder-src/ui");
    click(cx, "discard-folder-src/ui");
    let mut discarded = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git {
            action: GitAction::DiscardUnstaged(paths),
            ..
        } = command
        {
            discarded = Some(paths);
        }
    }
    assert_eq!(
        discarded.as_deref(),
        Some(["src/ui/a.rs".to_string(), "src/ui/b.rs".to_string()].as_slice()),
        "one press discards the folder's subtree"
    );

    // a staged folder offers unstage, never stage
    cx.update_entity(&store, |store, _| {
        store.set_changes(Some(snapshot(&["src/ui/a.rs"], &["top.txt"])));
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    hover(cx, "s-folder-src/ui");
    assert!(
        cx.debug_bounds("unstage-folder-src/ui").is_some(),
        "a staged folder offers unstage"
    );
    assert!(
        cx.debug_bounds("stage-folder-src/ui").is_none(),
        "and never stage"
    );
}

/// The head's switch flips the list between the tree and today's flat list,
/// and the choice is persisted for every file list to read.
#[gpui_kit::gpui::test]
fn the_tree_toggle_restores_the_flat_list(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-the_tree_toggle_restores_the_flat_list"),
        )
        .without_flow_cache();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 2,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        let files = vec![file("src/ui/a.rs"), file("src/ui/b.rs")];
        store.set_changes(Some(GitChangeSnapshot {
            status_files: files.clone(),
            staged_files: Vec::new(),
            unstaged_files: files,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // the tree is the default, and the head carries its switch
    assert!(
        cx.debug_bounds("u-folder-src/ui").is_some(),
        "the tree is the default"
    );
    let files_head = cx
        .debug_bounds("files-head-focused")
        .or_else(|| cx.debug_bounds("files-head-idle"))
        .expect("the Files head draws");
    let toggle = cx
        .debug_bounds("files-tree-toggle")
        .expect("the Files head carries the tree toggle");
    let diff_pane = cx
        .debug_bounds("changes-diff")
        .expect("the diff pane draws");
    assert!(
        toggle.origin.x >= files_head.origin.x && toggle.origin.x < diff_pane.origin.x,
        "the tree toggle lives in the Files head, not the diff header"
    );
    let row = cx
        .debug_bounds("u-src/ui/a.rs")
        .expect("the unstaged file row draws");
    let toggle_right = toggle.origin.x + toggle.size.width;
    let row_right = row.origin.x + row.size.width;
    let inset = f32::from(row_right - toggle_right);
    assert!(
        (inset - 8.0).abs() <= 1.0,
        "the tree toggle keeps the row actions' 8px right gutter (got {inset})"
    );

    click(cx, "files-tree-toggle");
    assert!(
        cx.debug_bounds("u-folder-src/ui").is_none(),
        "the flat list has no folder rows"
    );
    assert!(
        cx.debug_bounds("u-src/ui/a.rs").is_some(),
        "the file rows stay in the flat list"
    );
    assert!(
        cx.read_entity(&store, |store, _| !store.settings().files.tree_view),
        "the switch is persisted"
    );

    click(cx, "files-tree-toggle");
    assert!(
        cx.debug_bounds("u-folder-src/ui").is_some(),
        "the tree comes back"
    );

    // An outside press (the window's root mouse-down) must not collapse an
    // expanded diff; only Escape or the expand control restores the layout.
    click(cx, "diff-expand-toggle");
    assert!(
        cx.debug_bounds("changes-list").is_none(),
        "the files column steps aside when the diff expands"
    );
    let diff = cx
        .debug_bounds("changes-diff")
        .expect("the expanded diff draws");
    cx.simulate_click(diff.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("changes-list").is_none(),
        "a press inside the expanded diff keeps it expanded"
    );
    assert!(cx.debug_bounds("changes-diff").is_some());
}

/// Staging the selected file moves it into the staged tree, and the diff
/// follows the path instead of jumping to the other section's first file.
#[gpui_kit::gpui::test]
fn the_diff_follows_a_file_across_the_sections(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }
    fn snapshot(staged: &[&str], unstaged: &[&str]) -> GitChangeSnapshot {
        let staged_files: Vec<GitChangedFile> = staged.iter().map(|path| file(path)).collect();
        let unstaged_files: Vec<GitChangedFile> = unstaged.iter().map(|path| file(path)).collect();
        GitChangeSnapshot {
            status_files: staged_files
                .iter()
                .chain(unstaged_files.iter())
                .cloned()
                .collect(),
            staged_files,
            unstaged_files,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }
    }

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-the_diff_follows_a_file_across_the_sections"),
        )
        .without_flow_cache();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 2,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot(&[], &["src/a.rs", "src/b.rs"])));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // pick the second file, then stage it: the diff must follow the path
    click(cx, "u-src/b.rs");
    while net_rx.try_recv().is_ok() {}
    cx.update_entity(&store, |store, _| {
        store.set_changes(Some(snapshot(&["src/b.rs"], &["src/a.rs"])));
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let mut asked = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let warp_station::net::NetCommand::GetChangePatch { path, staged, .. } = command {
            asked.push((path, staged));
        }
    }
    assert_eq!(
        asked,
        vec![("src/b.rs".to_string(), true)],
        "the diff followed the file into the staged tree"
    );
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let b = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} missing from the frame"));
    cx.simulate_click(
        gpui::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        },
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// Parks the pointer on an element so its group-hover children (the section
/// headers' verbs, a row's actions) are laid out and measurable.
fn hover(cx: &mut VisualTestContext, selector: &'static str) {
    let b = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} missing from the frame"));
    cx.simulate_mouse_move(
        gpui::point(
            b.origin.x + b.size.width / 2.,
            b.origin.y + b.size.height / 2.,
        ),
        None,
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn git_commands(
    net_rx: &async_channel::Receiver<warp_station::net::NetCommand>,
) -> Vec<warp_station::net::NetCommand> {
    let mut git = Vec::new();
    while let Ok(cmd) = net_rx.try_recv() {
        if matches!(cmd, warp_station::net::NetCommand::Git { .. }) {
            git.push(cmd);
        }
    }
    git
}

/// Drains the channel, reporting whether it carried a whole-tree discard.
fn drain_discard(net_rx: &async_channel::Receiver<warp_station::net::NetCommand>) -> bool {
    let mut found = false;
    while let Ok(command) = net_rx.try_recv() {
        found |= matches!(
            command,
            warp_station::net::NetCommand::Git {
                action: warp_station::net::GitAction::DiscardUnstaged(_),
                ..
            }
        );
    }
    found
}

#[gpui_kit::gpui::test]
fn branch_delete_gates_on_kind_current_and_two_clicks(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    // the receiver stays bound: the confirmed delete must arrive on it
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-branch_delete_gates_on_kind_current_and_two_clicks"),
        );
        store.replace_repos(vec![warp_station_core::repo_store::RepoEntry {
            name: "probe-repo".into(),
            folder_path: "/probe/alpha".into(),
            solution_path: None,
            tags: vec![],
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.branches = vec![
            warp_station_core::model::GitBranchRef {
                name: "main".into(),
                kind: warp_station_core::model::GitBranchKind::Local,
            },
            warp_station_core::model::GitBranchRef {
                name: "feature/x".into(),
                kind: warp_station_core::model::GitBranchKind::Local,
            },
            warp_station_core::model::GitBranchRef {
                name: "feature/keep".into(),
                kind: warp_station_core::model::GitBranchKind::Local,
            },
            warp_station_core::model::GitBranchRef {
                name: "origin/feature/x".into(),
                kind: warp_station_core::model::GitBranchKind::Remote,
            },
        ];
        store
    });

    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    click(cx, "branch-button");
    assert!(
        cx.debug_bounds("branch-menu").is_some(),
        "the branch picker opens"
    );

    // A remote row's menu carries Delete, but disabled: the press sends
    // nothing and the menu stays up.
    right_click(cx, "branch-row-origin/feature/x");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("branch-menu-catcher").is_some(),
        "a right-click opens the row menu"
    );
    click(cx, "branch-menu-delete");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        git_commands(&net_rx).is_empty(),
        "a remote row is never deleted"
    );
    close_row_menu(cx);
    assert!(
        cx.debug_bounds("branch-menu").is_none(),
        "closing the row menu closes the dropdown with it"
    );

    // The checked-out branch's menu cannot delete either.
    click(cx, "branch-button");
    cx.update(|window, cx| drop(window.draw(cx)));
    right_click(cx, "branch-row-main");
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "branch-menu-delete");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        git_commands(&net_rx).is_empty(),
        "the checked-out branch is never deleted"
    );
    close_row_menu(cx);

    // A local feature branch: the first press arms and keeps the menu open,
    // the second sends exactly one delete (never a checkout) and closes it.
    click(cx, "branch-button");
    cx.update(|window, cx| drop(window.draw(cx)));
    right_click(cx, "branch-row-feature/x");
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "branch-menu-delete");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("branch-menu-catcher").is_some(),
        "arming keeps the menu open"
    );
    assert!(
        git_commands(&net_rx).is_empty(),
        "the arm click must not run git"
    );
    click(cx, "branch-menu-delete");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("branch-menu-catcher").is_none(),
        "confirming closes the menu"
    );
    let sent = git_commands(&net_rx);
    assert_eq!(sent.len(), 1, "one git command — the delete");
    let warp_station::net::NetCommand::Git { folder, action } = &sent[0] else {
        unreachable!("git_commands only collects Git commands");
    };
    assert_eq!(folder, std::path::Path::new("/probe/alpha"));
    assert!(
        matches!(action, warp_station::net::GitAction::DeleteBranch(name) if name == "feature/x"),
        "the delete fires, not a checkout"
    );
    assert!(
        cx.read_entity(&store, |s, _| s.git_busy()),
        "run_git marked the rail busy"
    );
}

/// The branch picker's new-branch form: it replaces the rows list, Cancel
/// returns to the list without sending anything, and Create sends exactly one
/// CreateBranch (checked out) and closes the dropdown. Runs under a scratch
/// HOME so the live settings' branch-name prefix never leaks into the name.
#[gpui_kit::gpui::test]
fn branch_new_branch_form_creates_and_closes(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-new-branch-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the siblings by HOME_ENV_LOCK.
    // USERPROFILE too on Windows: the data root resolves from it first, and a
    // HOME-only scratch leaves the real ~/.warp live for a save.
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }
    let scratch = home.join(".warp").join("settings.json");
    // the settings default bakes in a personal branch-name prefix; the probe
    // pins an empty one so the typed name is the whole branch name
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"branch_name_prefix":""}}"#,
    )
    .expect("scratch settings");

    // the receiver stays bound: only the confirmed create must arrive on it
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![warp_station_core::repo_store::RepoEntry {
            name: "probe-repo".into(),
            folder_path: "/probe/alpha".into(),
            solution_path: None,
            tags: vec![],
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.branches = vec![warp_station_core::model::GitBranchRef {
            name: "main".into(),
            kind: warp_station_core::model::GitBranchKind::Local,
        }];
        store
    });

    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    click(cx, "branch-button");
    assert!(
        cx.debug_bounds("branch-row-main").is_some(),
        "the list renders"
    );

    // the form swaps in for the list, seeded with the settings prefix (empty
    // here) and focused; nothing is sent by opening it
    click(cx, "new-branch-row");
    assert!(
        cx.debug_bounds("new-branch-name").is_some(),
        "the form renders"
    );
    assert!(
        cx.debug_bounds("branch-row-main").is_none(),
        "the form replaces the rows list"
    );
    assert!(
        git_commands(&net_rx).is_empty(),
        "opening the form sends nothing"
    );

    // Cancel returns to the list, still without sending anything
    click(cx, "new-branch-cancel");
    assert!(
        cx.debug_bounds("branch-row-main").is_some(),
        "cancel restores the list"
    );
    assert!(git_commands(&net_rx).is_empty(), "cancel sends nothing");

    // reopen: the form field is focused, so typing lands straight in it
    click(cx, "new-branch-row");
    cx.simulate_input("feat/probe");
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "new-branch-create");
    let sent = git_commands(&net_rx);
    assert_eq!(sent.len(), 1, "one git command — the create");
    let warp_station::net::NetCommand::Git { folder, action } = &sent[0] else {
        unreachable!("git_commands only collects Git commands");
    };
    assert_eq!(folder, std::path::Path::new("/probe/alpha"));
    assert!(
        matches!(
            action,
            warp_station::net::GitAction::CreateBranch { name, checkout: true, .. } if name == "feat/probe"
        ),
        "the create fires checked out: {action:?}"
    );
    assert!(
        cx.debug_bounds("branch-menu").is_none(),
        "creating closes the dropdown"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The History list is virtualized: the store keeps 200 commits and every row
/// carries an avatar, a subject, an unpushed mark and a copy-SHA chip with its
/// own listener, so building all of them per repaint was the tab's cost. A
/// tall list in a short window lays out a screenful.
#[gpui_kit::gpui::test]
fn the_history_list_lays_out_only_its_visible_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    // The app repository root: the nearest ancestor that carries .git. The
    // old fixed depth assumed the monorepo's apps/<name> nesting.
    let here = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|path| path.join(".git").exists())
        .expect("probe repo should be a git checkout")
        .to_path_buf();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-the_history_list_lays_out_only_its_visible_rows"),
        );
        store.replace_repos(vec![warp_station_core::repo_store::RepoEntry {
            name: "probe-repo".into(),
            folder_path: here.clone(),
            solution_path: None,
            tags: vec![],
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
        }]);
        store.select_repo(&here.to_string_lossy(), cx);
        store.set_changes(warp_station_core::git::read::change_snapshot(&here));
        store.changes_loaded_for = Some(here.to_string_lossy().to_string());
        store.set_history(
            warp_station_core::git::read::history_commits(&here, 200).unwrap_or_default(),
        );
        store.unpushed = warp_station_core::git::read::unpushed_hashes(&here);
        store
    });
    let commits = cx.read_entity(&store, |s, _| s.history().len());
    assert!(
        commits > 60,
        "the probe repo needs a history longer than a screenful ({commits})",
    );

    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo(&here.to_string_lossy(), cx);
        s.open_repo_tab(&here.to_string_lossy(), cx);
        s.open_detail_tab(warp_station::store::WorkspaceTab::History, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("history-list").is_some(),
        "the history list renders",
    );
    // count the commit rows actually in the frame: each row carries its own
    // selector, so what the frame holds is what the list built
    let laid_out = commits;
    let mut built = 0usize;
    for commit in cx.read_entity(&store, |s, _| {
        s.history()
            .iter()
            .map(|c| c.short_hash().to_string())
            .collect::<Vec<_>>()
    }) {
        let selector: &'static str = Box::leak(format!("commit-{commit}").into_boxed_str());
        if cx.debug_bounds(selector).is_some() {
            built += 1;
        }
    }
    assert!(built > 0, "the top of the history is on screen",);
    assert!(
        built < laid_out,
        "a windowed list builds a screenful, not all {laid_out} commits ({built})",
    );
}

/// A request waiting behind another repo's run renders as queued on its own
/// repo, and its Cancel drops just that entry: the live run keeps the slot.
#[gpui_kit::gpui::test]
fn a_queued_generation_offers_its_own_cancel(cx: &mut TestAppContext) {
    use warp_station::net::{NetCommand, WandKind};
    use warp_station::store::WandRequest;
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _home = ScratchHome::new("wand-queue");
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn repo(name: &str, folder: &str) -> RepoEntry {
        RepoEntry {
            name: name.into(),
            folder_path: std::path::PathBuf::from(folder),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 1,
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

    let settings =
        std::env::temp_dir().join(format!("warp-station-probe-queue-{}", std::process::id()));
    std::fs::write(
        &settings,
        r#"{"schema_version":1,"warp_agent":{"enable_warp_agent":true},"opencode":{"default_model":"probe/model"}}"#,
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                settings.clone(),
            )),
        );
        store.replace_repos(vec![
            repo("alpha", "/probe/alpha"),
            repo("beta", "/probe/beta"),
            repo("gamma", "/probe/gamma"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        let staged = vec![GitChangedFile {
            path: "staged.txt".into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }];
        store.set_changes(Some(GitChangeSnapshot {
            status_files: staged.clone(),
            staged_files: staged,
            unstaged_files: Vec::new(),
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        // beta's run owns the slot; alpha's request is waiting for it
        store.wand_busy = Some(WandKind::Commit);
        store.wand_id = Some("wand-live".into());
        store.wand_repo = Some("/probe/beta".into());
        store.wand_queue.push_back(WandRequest {
            kind: WandKind::Commit,
            folder: "/probe/alpha".into(),
            auto_commit: false,
            pull_range: None,
        });
        store.wand_queue.push_back(WandRequest {
            kind: WandKind::Commit,
            folder: "/probe/gamma".into(),
            auto_commit: false,
            pull_range: None,
        });
        store
    });
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(cx.debug_bounds("commit-button").is_some());
    assert!(
        cx.debug_bounds("wand-dequeue").is_some(),
        "the queued chip renders on the waiting repo"
    );
    let message_box = cx
        .debug_bounds("commit-message")
        .expect("the message box draws");
    let dequeue = cx.debug_bounds("wand-dequeue").expect("the dequeue draws");
    assert!(
        dequeue.left() >= message_box.left() - px(1.)
            && dequeue.right() <= message_box.right() + px(1.),
        "the queued Cancel stays inside the commit card"
    );
    assert!(
        cx.debug_bounds("wand-queue-toggle").is_some(),
        "the title bar counts the queue"
    );

    // the panel lists the queue in run order: alpha is next, gamma after it
    click(cx, "wand-queue-toggle");
    assert!(
        cx.debug_bounds("wand-queue-panel").is_some(),
        "the toggle opens the panel"
    );
    let first = cx
        .debug_bounds("wand-queue-row-0")
        .expect("the first queue row");
    let second = cx
        .debug_bounds("wand-queue-row-1")
        .expect("the second queue row");
    assert!(
        first.origin.y < second.origin.y,
        "rows follow the order the runs will take"
    );

    // the panel's own Cancel drops the row it names, not the live run
    click(cx, "wand-queue-cancel-1");
    cx.read_entity(&store, |s, _| {
        assert_eq!(s.wand_queue.len(), 1);
        assert!(s.wand_queued(WandKind::Commit, "/probe/alpha"));
        assert!(!s.wand_queued(WandKind::Commit, "/probe/gamma"));
        assert!(s.wand_busy.is_some(), "the live run keeps the slot");
    });
    assert!(
        cx.debug_bounds("wand-queue-row-1").is_none(),
        "gamma's row left"
    );

    click(cx, "wand-dequeue");
    cx.read_entity(&store, |s, _| {
        assert!(s.wand_queue.is_empty(), "the request left the queue");
        assert!(s.wand_busy.is_some(), "the live run keeps the slot");
        assert_eq!(s.wand_repo.as_deref(), Some("/probe/beta"));
        assert!(!s.wand_queued(WandKind::Commit, "/probe/alpha"));
    });
    assert!(
        cx.debug_bounds("wand-queue-panel").is_none(),
        "an empty queue closes the panel"
    );
    assert!(cx.debug_bounds("wand-queue-toggle").is_none());
    let mut cancelled = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::CancelWand { .. }) {
            cancelled += 1;
        }
    }
    assert_eq!(cancelled, 0, "dequeue never stops the live run");

    // the title bar's stop is the broad one: it drops the queue and stops
    // the run that owns the slot
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.wand_queue.push_back(WandRequest {
            kind: WandKind::Commit,
            folder: "/probe/gamma".into(),
            auto_commit: false,
            pull_range: None,
        });
        s.cancel_all_wands(cx);
    });
    cx.read_entity(&store, |s, _| {
        assert!(s.wand_queue.is_empty(), "the queue was cleared");
    });
    let mut cancelled = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::CancelWand { .. }) {
            cancelled += 1;
        }
    }
    assert_eq!(cancelled, 1, "the live run was stopped too");
}

/// A 10k-file tree must not lay out every row: the changes list is a
/// `uniform_list`, so one draw builds only the rows in the viewport. The last
/// file of a ten-thousand-row snapshot has no element while the first one does,
/// which the old full loop could never satisfy.
#[gpui_kit::gpui::test]
fn a_ten_thousand_file_tree_draws_only_the_viewport(cx: &mut TestAppContext) {
    use warp_station::store::Store;
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = std::env::temp_dir().join(format!("warp-station-10k-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&folder);
    let folder_text = folder.to_string_lossy().to_string();

    let mut snapshot = GitChangeSnapshot::default();
    for ix in 0..10_000 {
        let path = format!("file-{ix:05}.txt");
        let file = GitChangedFile {
            path,
            status_code: "M".into(),
            additions: None,
            deletions: None,
        };
        snapshot.status_files.push(file.clone());
        snapshot.unstaged_files.push(file);
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("changes-10k-tree"));
        store.replace_repos(vec![warp_station_core::repo_store::RepoEntry {
            name: "big-repo".into(),
            folder_path: folder.clone(),
            solution_path: None,
            tags: vec![],
            git_branch_name: Some("main".into()),
            git_modified_count: 10_000,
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
        }]);
        store.select_repo(&folder_text, cx);
        store.set_changes(Some(snapshot));
        store.changes_loaded_for = Some(folder_text.clone());
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store
    });

    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    let started = std::time::Instant::now();
    cx.update(|window, cx| drop(window.draw(cx)));
    let draw = started.elapsed();

    assert!(
        cx.debug_bounds("changes-section-unstaged").is_some(),
        "the section header renders"
    );
    assert!(
        cx.debug_bounds("u-file-00000.txt").is_some(),
        "the first row renders"
    );
    assert!(
        cx.debug_bounds("u-file-09999.txt").is_none(),
        "the last row is off screen and must not be built"
    );
    assert!(
        draw < std::time::Duration::from_secs(2),
        "one draw of a 10k-file tree took {draw:?}"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

/// A read-only diff body opens the kit's Copy menu, and because the window
/// answers Ctrl+C for the read-only selection the row prints that key.
#[gpui::test]
fn the_diff_menu_prints_the_copy_key(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let file = GitChangedFile {
        path: "src/a.rs".into(),
        status_code: "M".into(),
        additions: Some(1),
        deletions: Some(1),
    };
    let snapshot = GitChangeSnapshot {
        status_files: vec![file.clone()],
        staged_files: Vec::new(),
        unstaged_files: vec![file],
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    };
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-the_diff_menu_prints_the_copy_key"),
        )
        .without_flow_cache();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 1,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    // answer the first frame's patch request the way the net thread would
    let patch = "diff --git a/src/a.rs b/src/a.rs\nindex 1111111..2222222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n-old line\n+new line\n";
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            warp_station::net::UiEvent::ChangePatchLoaded {
                folder: "/probe/alpha".into(),
                path: "src/a.rs".into(),
                staged: false,
                patch: patch.into(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let pane = cx
        .debug_bounds("changes-diff")
        .expect("the diff pane renders");
    let at = point(
        pane.origin.x + pane.size.width / 2.,
        pane.origin.y + px(120.),
    );
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("menu-key-Ctrl C").is_some(),
        "the read-only Copy row prints the window's Ctrl C"
    );
}

/// A history row's right press selects the row and opens its card: Copy SHA
/// puts the full hash on the clipboard, Copy subject puts the subject there.
#[gpui::test]
fn the_history_row_menu_copies_the_sha_and_subject(cx: &mut TestAppContext) {
    use warp_station_core::model::GitCommitInfo;
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-the_history_row_menu_copies_the_sha_and_subject"),
        )
        .without_flow_cache();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![
            GitCommitInfo {
                hash: "aaaaaaa1111".into(),
                subject: "first commit".into(),
                author: Some("Probe Author".into()),
                date: chrono::Local::now(),
            },
            GitCommitInfo {
                hash: "bbbbbbb2222".into(),
                subject: "second commit".into(),
                author: Some("Probe Author".into()),
                date: chrono::Local::now(),
            },
        ]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    right_click(cx, "commit-aaaaaaa");
    assert!(
        cx.debug_bounds("commit-row-menu").is_some(),
        "a history row's right press opens its card"
    );
    click(cx, "commit-row-menu-copy-sha");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref(),
        Some("aaaaaaa1111"),
        "Copy SHA writes the full hash"
    );
    assert!(
        cx.debug_bounds("commit-row-menu").is_none(),
        "the row's action closes the card"
    );

    right_click(cx, "commit-bbbbbbb");
    click(cx, "commit-row-menu-copy-subject");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref(),
        Some("second commit"),
        "Copy subject writes the subject"
    );
}

/// A changed-file row's right press opens its verb card from the same table
/// the row buttons read: stage, the editor and the armed discard. The Menu
/// key opens the cursor row's card at the row; Escape closes it.
#[gpui_kit::gpui::test]
fn a_changes_file_row_opens_its_verb_menu(cx: &mut TestAppContext) {
    use warp_station::net::GitAction;
    use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
    use warp_station_core::repo_store::RepoEntry;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    fn file(path: &str) -> GitChangedFile {
        GitChangedFile {
            path: path.into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: None,
        }
    }

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("changes-a_changes_file_row_opens_its_verb_menu"),
        )
        .without_flow_cache();
        store.replace_repos(vec![RepoEntry {
            name: "alpha".into(),
            folder_path: std::path::PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: Some("main".into()),
            git_modified_count: 2,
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
        }]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        let files = vec![file("src/ui/a.rs"), file("src/ui/b.rs")];
        store.set_changes(Some(GitChangeSnapshot {
            status_files: files.clone(),
            staged_files: Vec::new(),
            unstaged_files: files,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    while net_rx.try_recv().is_ok() {}

    right_click(cx, "u-src/ui/a.rs");
    cx.update(|window, cx| drop(window.draw(cx)));
    for selector in [
        "file-row-menu",
        "changes-menu-stage",
        "changes-menu-editor",
        "changes-menu-discard",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the file card carries {selector}"
        );
    }

    click(cx, "changes-menu-stage");
    let git = git_commands(&net_rx);
    assert!(
        git.iter().any(|command| matches!(
            command,
            warp_station::net::NetCommand::Git {
                action: GitAction::Stage(path),
                ..
            } if path == "src/ui/a.rs"
        )),
        "Stage runs from the menu"
    );
    assert!(
        cx.debug_bounds("file-row-menu").is_none(),
        "running a row closes the card"
    );

    // the Menu key opens the cursor row's card at the row; Escape takes it down
    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("file-row-menu").is_some(),
        "Shift+F10 opens the cursor row's card"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("file-row-menu").is_none(),
        "Escape closes the card"
    );

    // discard is undoable in the table: one press runs it, and the success
    // toast carries the Undo for the captured pre-state
    right_click(cx, "u-src/ui/a.rs");
    cx.update(|window, cx| drop(window.draw(cx)));
    while net_rx.try_recv().is_ok() {}
    click(cx, "changes-menu-discard");
    let git = git_commands(&net_rx);
    assert!(
        git.iter().any(|command| matches!(
            command,
            warp_station::net::NetCommand::Git {
                action: GitAction::DiscardFile { path, is_staged },
                ..
            } if path == "src/ui/a.rs" && !is_staged
        )),
        "one press discards the file"
    );
    assert!(cx.debug_bounds("file-row-menu").is_none());

    // a folder row's card carries the whole-subtree verbs only
    right_click(cx, "u-folder-src/ui");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("changes-menu-stage").is_some());
    assert!(cx.debug_bounds("changes-menu-discard").is_some());
    assert!(
        cx.debug_bounds("changes-menu-editor").is_none(),
        "a folder row has no editor verb"
    );
    click(cx, "changes-menu-discard");
    assert!(
        git_commands(&net_rx).iter().any(|command| matches!(
            command,
            warp_station::net::NetCommand::Git {
                action: GitAction::DiscardUnstaged(paths),
                ..
            } if paths == &vec!["src/ui/a.rs".to_string(), "src/ui/b.rs".to_string()]
        )),
        "the folder's press discards the whole subtree in one command"
    );
    assert!(cx.debug_bounds("file-row-menu").is_none());
}
