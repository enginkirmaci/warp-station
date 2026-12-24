//! The pull-request and issue work lists' row cards: a right press opens the
//! row's verbs from the action table, the selected row's card opens at the
//! row with Shift+F10, and a row verb runs on the row the card names.

use gpui::prelude::*;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use std::path::PathBuf;
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::github::{GitHubItem, GitHubSnapshot};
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
        "warp-station-probe-activity-menu-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    draw(cx);
}

fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::default());
    draw(cx);
}

fn item(number: u64, pull: bool) -> GitHubItem {
    GitHubItem {
        number,
        title: format!("Item {number}"),
        url: format!("https://example.test/{number}"),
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
        is_pull_request: pull,
    }
}

fn open_list<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    tab: WorkspaceTab,
    pull: bool,
) -> (gpui::Entity<Store>, &'a mut VisualTestContext) {
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service(name)).without_flow_cache();
        store.group_by_root = false;
        store.pane_width = 1400.;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.github_by_folder.insert(
            "/probe/alpha".into(),
            std::sync::Arc::new(GitHubSnapshot {
                url: Some("https://github.com/probe/alpha".into()),
                pulls: if pull {
                    vec![item(1, true)]
                } else {
                    Vec::new()
                },
                issues: if pull {
                    Vec::new()
                } else {
                    vec![item(1, false)]
                },
                runs: Vec::new(),
                available: true,
            }),
        );
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(tab, cx);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    (store, cx)
}

#[gpui::test]
fn pull_request_rows_open_their_verb_card(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, cx) = open_list(cx, "pull", WorkspaceTab::PullRequests, true);

    right_click(cx, "PR-gh-1");
    for selector in [
        "activity-row-menu",
        "activity-menu-open",
        "activity-menu-open-external",
        "activity-menu-copy-link",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the row card carries {selector}"
        );
    }
    // the right press selected the row, so the detail followed it
    assert_eq!(
        store.read_with(cx, |store, _| store
            .open_pull
            .as_ref()
            .map(|open| open.item.number)),
        Some(1),
        "the row became the selection"
    );

    click(cx, "activity-menu-copy-link");
    assert!(
        cx.debug_bounds("activity-row-menu").is_none(),
        "running a row closes the card"
    );
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("https://example.test/1".to_string()),
        "Copy link puts the row's URL on the clipboard"
    );

    // the keyboard door: the selected row's card opens at the row
    cx.simulate_keystrokes("shift-f10");
    draw(cx);
    assert!(
        cx.debug_bounds("activity-row-menu").is_some(),
        "Shift+F10 opens the selected row's card"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("activity-row-menu").is_none(),
        "Escape closes the card"
    );
}

#[gpui::test]
fn issue_rows_open_their_verb_card(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (store, cx) = open_list(cx, "issue", WorkspaceTab::Issues, false);

    right_click(cx, "Issue-gh-1");
    for selector in [
        "activity-row-menu",
        "activity-menu-open",
        "activity-menu-open-external",
        "activity-menu-copy-link",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the issue card carries {selector}"
        );
    }
    assert_eq!(
        store.read_with(cx, |store, _| store
            .open_issue
            .as_ref()
            .map(|open| open.item.number)),
        Some(1),
        "the issue row became the selection"
    );

    click(cx, "activity-menu-open");
    assert!(
        cx.debug_bounds("activity-row-menu").is_none(),
        "Open runs and closes the card"
    );
}
