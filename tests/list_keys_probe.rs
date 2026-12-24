//! The repo list's row keys follow the focused surface: the window delegates
//! while it owns the focus, the list takes over when clicked, and a field
//! takes them away again.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::net::NetCommand;
use warp_station::store::Store;
use warp_station::ui::window::MainWindow;
use warp_station_core::github::{GitHubItem, GitHubSnapshot};
use warp_station_core::model::{GitChangeSnapshot, GitChangedFile, GitCommitInfo};
use warp_station_core::repo_store::RepoEntry;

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

fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-list-keys-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn changes(paths: &[&str]) -> GitChangeSnapshot {
    let unstaged: Vec<GitChangedFile> = paths
        .iter()
        .map(|path| GitChangedFile {
            path: (*path).to_string(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: Some(0),
        })
        .collect();
    GitChangeSnapshot {
        status_files: unstaged.clone(),
        staged_files: Vec::new(),
        unstaged_files: unstaged,
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    }
}

fn pull(number: u64) -> GitHubItem {
    GitHubItem {
        number,
        title: format!("PR {number}"),
        url: format!("https://example.test/pull/{number}"),
        author: Some("Probe Author".into()),
        labels: Vec::new(),
        is_draft: false,
        review_decision: None,
        updated_at: None,
        created_at: None,
        comments: 0,
        head_ref_name: Some("feature".into()),
        base_ref_name: Some("main".into()),
        state: Some("OPEN".into()),
        is_pull_request: true,
    }
}

fn issue(number: u64) -> GitHubItem {
    GitHubItem {
        number,
        title: format!("Issue {number}"),
        url: format!("https://example.test/pull/{number}"),
        author: Some("Probe Author".into()),
        labels: Vec::new(),
        is_draft: false,
        review_decision: None,
        updated_at: None,
        created_at: None,
        comments: 0,
        head_ref_name: Some("feature".into()),
        base_ref_name: Some("main".into()),
        state: Some("OPEN".into()),
        is_pull_request: false,
    }
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

fn selection(cx: &gpui::VisualTestContext, store: &gpui::Entity<Store>) -> Option<String> {
    cx.read_entity(store, |store, _| store.selected_repo.clone())
}

#[gpui::test]
fn row_keys_follow_the_focused_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store =
            Store::with_settings(net_tx, scratch_service("row_keys_follow_the_focused_list"));
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
            entry("gamma", "/probe/gamma"),
        ]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    // the window owns the focus first: the delegation still steps the list
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/beta"),
        "the window delegates ↓ to the repo list"
    );

    // a press on a row gives the list the keys
    click(cx, "repo-row-0");
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "the click selects the row"
    );
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/beta"),
        "the focused list takes ↓"
    );

    // Ctrl+K focuses the search field; the list must not move under it
    cx.simulate_keystrokes("ctrl-k");
    draw(cx);
    let before = selection(cx, &store);
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        selection(cx, &store),
        before,
        "↓ in the search field does not move the repo list"
    );
}

#[gpui::test]
fn home_end_and_page_keys_step_the_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("home_end_and_page_keys_step_the_list"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
            entry("gamma", "/probe/gamma"),
        ]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    click(cx, "repo-row-0");

    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/gamma"),
        "End goes to the last row"
    );

    cx.simulate_keystrokes("home");
    cx.run_until_parked();
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "Home goes to the first row"
    );

    cx.simulate_keystrokes("pagedown");
    cx.run_until_parked();
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/gamma"),
        "PageDown clamps at the last row"
    );
}

#[gpui::test]
fn file_keys_follow_the_focused_changes_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("file_keys_follow_the_focused_changes_list"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(changes(&["a.txt", "b.txt", "c.txt"])));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    click(cx, "u-a.txt");
    // the click may already have asked for a's patch; the step's request is
    // what this test reads
    while net_rx.try_recv().is_ok() {}

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let mut asked = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GetChangePatch { path, staged, .. } = command {
            asked = Some((path, staged));
        }
    }
    assert_eq!(
        asked,
        Some(("b.txt".to_string(), false)),
        "↓ asks for the next file's patch"
    );
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "the focused file list does not move the repo list"
    );
}

#[gpui::test]
fn history_keys_follow_the_focused_commit_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("history_keys_follow_the_focused_commit_list"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![
            GitCommitInfo {
                hash: "aaaaaaa".into(),
                subject: "first".into(),
                author: Some("Probe Author".into()),
                date: chrono::Local::now(),
            },
            GitCommitInfo {
                hash: "bbbbbbb".into(),
                subject: "second".into(),
                author: Some("Probe Author".into()),
                date: chrono::Local::now(),
            },
            GitCommitInfo {
                hash: "ccccccc".into(),
                subject: "third".into(),
                author: Some("Probe Author".into()),
                date: chrono::Local::now(),
            },
        ]);
        store.open_detail_tab(warp_station::store::WorkspaceTab::History, cx);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    click(cx, "commit-aaaaaaa");
    while net_rx.try_recv().is_ok() {}

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let mut asked = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GetCommitDetails { hash, .. } = command {
            asked = Some(hash);
        }
    }
    assert_eq!(
        asked.as_deref(),
        Some("bbbbbbb"),
        "↓ drills the next commit"
    );
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "the focused commit list does not move the repo list"
    );
}

#[gpui::test]
fn pull_request_keys_follow_the_focused_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("pull_request_keys_follow_the_focused_list"),
        );
        store.group_by_root = false;
        store.pane_width = 1400.;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.github_by_folder.insert(
            "/probe/alpha".into(),
            std::sync::Arc::new(GitHubSnapshot {
                url: Some("https://github.com/probe/alpha".into()),
                pulls: vec![pull(1), pull(2), pull(3)],
                issues: Vec::new(),
                runs: Vec::new(),
                available: true,
            }),
        );
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::PullRequests, cx);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    click(cx, "PR-gh-1");
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let open = cx.read_entity(&store, |store, _| {
        store.open_pull.as_ref().map(|open| open.item.number)
    });
    assert_eq!(open, Some(2), "↓ opens the next pull request");
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "the focused pull request list does not move the repo list"
    );
}

#[gpui::test]
fn issue_keys_follow_the_focused_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("issue_keys_follow_the_focused_list"),
        );
        store.group_by_root = false;
        store.pane_width = 1400.;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.github_by_folder.insert(
            "/probe/alpha".into(),
            std::sync::Arc::new(GitHubSnapshot {
                url: Some("https://github.com/probe/alpha".into()),
                pulls: Vec::new(),
                issues: vec![issue(1), issue(2), issue(3)],
                runs: Vec::new(),
                available: true,
            }),
        );
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Issues, cx);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    click(cx, "Issue-gh-1");
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let open = cx.read_entity(&store, |store, _| {
        store.open_activity(false).map(|open| open.number)
    });
    assert_eq!(open, Some(2), "↓ opens the next issue");
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "the focused issue list does not move the repo list"
    );
}

#[gpui::test]
fn enter_opens_the_repo_in_a_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store =
            Store::with_settings(net_tx, scratch_service("enter_opens_the_repo_in_a_tab"));
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    click(cx, "repo-row-0");

    cx.simulate_keystrokes("enter");
    draw(cx);

    assert_eq!(
        cx.read_entity(&store, |s, _| s.active_repo_tab.clone()),
        Some("/probe/alpha".to_string()),
        "Enter opens the row's own tab"
    );
    assert_eq!(
        cx.read_entity(&store, |s, _| s.repo_tabs.len()),
        1,
        "one tab was opened"
    );
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "the selection stays on the row"
    );
}

#[gpui::test]
fn alt_chords_act_on_the_repo_and_plain_letters_do_not(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("alt_chords_act_on_the_repo_and_plain_letters_do_not"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
            entry("gamma", "/probe/gamma"),
        ]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    click(cx, "repo-row-0");

    // no bare letter is bound any more: `c` no longer opens Changes
    cx.simulate_keystrokes("c");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.active_detail_tab()),
        warp_station::store::WorkspaceTab::Overview,
        "a plain letter does nothing"
    );

    cx.simulate_keystrokes("alt-c");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.active_detail_tab()),
        warp_station::store::WorkspaceTab::Changes,
        "Alt+C opens the Changes tab"
    );

    cx.simulate_keystrokes("alt-f");
    draw(cx);
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "Alt+F favorites the row"
    );

    cx.simulate_keystrokes("alt-a");
    draw(cx);
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].is_archived()),
        "Alt+A archives the row"
    );

    // the archive view lists the archived repo; the same chord restores it
    cx.update_entity(&store, |s: &mut Store, cx| s.toggle_show_archived(cx));
    draw(cx);
    click(cx, "repo-row-0");
    cx.simulate_keystrokes("alt-a");
    draw(cx);
    assert!(
        !cx.read_entity(&store, |s, _| s.repos[0].is_archived()),
        "Alt+A restores it"
    );
}

#[gpui::test]
fn pane_keys_walk_from_the_repo_list_into_the_files(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store =
            Store::with_settings(net_tx, scratch_service("pane_keys_walk_from_the_repo_list"));
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(changes(&["a.txt", "b.txt", "c.txt"])));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    click(cx, "repo-row-0");
    while net_rx.try_recv().is_ok() {}

    // → moves the keyboard into the file list; ↓ steps its cursor
    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("down");
    draw(cx);
    let mut asked = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GetChangePatch { path, .. } = command {
            asked = Some(path);
        }
    }
    assert_eq!(
        asked.as_deref(),
        Some("b.txt"),
        "the file list took the keyboard"
    );
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "the repo list stayed where it was"
    );

    // ← hands the keys back to the repo list
    cx.simulate_keystrokes("left");
    cx.simulate_keystrokes("down");
    draw(cx);
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/beta"),
        "the repo list took them back"
    );

    // Tab is the same move as →
    cx.simulate_keystrokes("tab");
    cx.simulate_keystrokes("down");
    draw(cx);
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/beta"),
        "Tab crossed into the file list, not the repo list"
    );

    // Shift+Tab is the same move as ←: it hands the keys back to the repo list
    cx.simulate_keystrokes("shift-tab");
    cx.simulate_keystrokes("up");
    draw(cx);
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "Shift+Tab crossed back into the repo list"
    );
}

#[gpui::test]
fn pane_keys_do_not_wrap_or_cross_into_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("pane_keys_do_not_wrap_or_cross_into_nothing"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    // a clean tree draws no file list, so → from the repo list goes nowhere
    cx.update_entity(&store, |s: &mut Store, _| {
        s.changes_loaded_for = Some("/probe/alpha".into());
        s.set_changes(Some(changes(&[])));
    });
    draw(cx);
    click(cx, "repo-row-0");
    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("down");
    draw(cx);
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/beta"),
        "no list on the right, so ↓ still moves the repo list"
    );

    // with files, the file list is the right stop: → again does nothing
    cx.update_entity(&store, |s: &mut Store, _| {
        s.set_changes(Some(changes(&["a.txt", "b.txt"])));
    });
    draw(cx);
    cx.simulate_keystrokes("home");
    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("down");
    draw(cx);
    assert_eq!(
        selection(cx, &store).as_deref(),
        Some("/probe/alpha"),
        "→ at the right end never wraps back to the repo list"
    );
}

/// A folder row keeps `Left`/`Right` for folding and `Enter` for the toggle;
/// the cursor walks over it like any other row, and a folded folder takes its
/// files out of the walk.
#[gpui::test]
fn tree_keys_fold_the_changes_file_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("tree_keys_fold_the_changes_file_list"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(changes(&["src/ui/a.rs", "src/ui/b.rs", "top.txt"])));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    // the list's cursor starts on the first file; up reaches the folder above
    click(cx, "u-src/ui/a.rs");
    cx.simulate_keystrokes("up");
    draw(cx);

    // a folder row keeps Left/Right for folding
    cx.simulate_keystrokes("left");
    draw(cx);
    assert!(
        cx.debug_bounds("u-src/ui/a.rs").is_none(),
        "left folds the folder"
    );
    cx.simulate_keystrokes("right");
    draw(cx);
    assert!(
        cx.debug_bounds("u-src/ui/a.rs").is_some(),
        "right unfolds the folder"
    );

    // Enter toggles the same row and the folder keeps its own row
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(
        cx.debug_bounds("u-src/ui/a.rs").is_none(),
        "enter folds the folder"
    );
    assert!(
        cx.debug_bounds("u-folder-src/ui").is_some(),
        "a folded folder keeps its row"
    );

    // ↓ steps past the folded folder to the next visible row
    cx.simulate_keystrokes("down");
    draw(cx);
    assert!(
        cx.debug_bounds("u-top.txt").is_some(),
        "the root file is still a row"
    );
}

/// `Space` on the focused Changes list stages or unstages the row under the
/// cursor — the hover gutter's verb without the pointer — and on a folder row
/// it does the subtree in one command, like the folder's own button.
#[gpui::test]
fn space_stages_the_focused_changes_row(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("space-stages-row"));
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(changes(&["a.txt", "b.txt"])));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    click(cx, "u-a.txt");
    while net_rx.try_recv().is_ok() {}

    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    let mut sent = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git { action, folder } = command {
            sent.push((folder, action));
        }
    }
    assert!(
        sent.iter()
            .any(|(folder, action)| folder == &PathBuf::from("/probe/alpha")
                && matches!(action, warp_station::net::GitAction::Stage(path) if path == "a.txt")),
        "Space stages the file under the cursor: {sent:?}"
    );
}

/// The commit box belongs to the repository it was written for: typing into
/// alpha's box, looking at beta and coming back leaves alpha's message intact,
/// and beta never sees alpha's text.
#[gpui::test]
fn the_commit_draft_follows_its_repository(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("draft-follows-repo"));
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(warp_station::store::WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        // one staged file keeps the commit box on screen
        store.set_changes(Some(GitChangeSnapshot {
            status_files: vec![GitChangedFile {
                path: "a.txt".into(),
                status_code: "M".into(),
                additions: Some(1),
                deletions: None,
            }],
            staged_files: vec![GitChangedFile {
                path: "a.txt".into(),
                status_code: "M".into(),
                additions: Some(1),
                deletions: None,
            }],
            unstaged_files: Vec::new(),
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    click(cx, "commit-message");
    cx.simulate_input("alpha message");
    draw(cx);
    assert_eq!(
        commit_box_text(cx),
        "alpha message",
        "the field takes the typed message"
    );

    // Look at beta, then come back to alpha. A selection change also drops
    // the loaded change snapshot (the views re-read it from the new repo), so
    // the probe re-seeds alpha's staged file to keep the commit box on screen;
    // what is under test is the message, not the snapshot.
    cx.update_entity(&store, |s, cx| s.select_repo("/probe/beta", cx));
    draw(cx);
    assert_eq!(
        commit_box_text(cx),
        "",
        "another repository opens its own empty box"
    );
    cx.update_entity(&store, |s, cx| {
        s.select_repo("/probe/alpha", cx);
        s.changes_loaded_for = Some("/probe/alpha".into());
        s.set_changes(Some(staged_changes("a.txt")));
    });
    draw(cx);

    assert_eq!(
        commit_box_text(cx),
        "alpha message",
        "coming back to alpha restores the message written there"
    );
}

/// One staged file: enough for the commit box to draw.
fn staged_changes(path: &str) -> GitChangeSnapshot {
    let file = GitChangedFile {
        path: path.into(),
        status_code: "M".into(),
        additions: Some(1),
        deletions: None,
    };
    GitChangeSnapshot {
        status_files: vec![file.clone()],
        staged_files: vec![file],
        unstaged_files: Vec::new(),
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    }
}

/// The commit box's live text, read off the accessibility tree.
fn commit_box_text(cx: &mut gpui::VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    cx.update(|window, _| {
        // the commit well is the app's one multi-line field
        window
            .elements()
            .into_iter()
            .find(|element| element.role() == Some(gpui::Role::MultilineTextInput))
            .and_then(|element| element.value().map(|value| value.to_string()))
            .unwrap_or_default()
    })
}
