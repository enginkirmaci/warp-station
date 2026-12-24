//! The Changes tab's commit-shaped verbs: Amend (armed) and Commit & Push
//! (while the commit gives the push something to move). Each one is asserted by the
//! `NetCommand::Git` it sends, because the git call itself is the net thread's
//! contract (and the core crate tests it against a real repository). The
//! stash sheet's own probes live in `stash_sheet_probe`.

use gpui::TestAppContext;
use gpui::prelude::*;
use warp_station::net::{GitAction, NetCommand};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::model::{GitChangeSnapshot, GitChangedFile, GitCommitInfo};
use warp_station_core::repo_store::RepoEntry;

fn entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: std::path::PathBuf::from(path),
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

fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-gitverbs-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect("the control draws");
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

/// One staged file: enough for the commit card to draw.
fn staged() -> GitChangeSnapshot {
    let file = GitChangedFile {
        path: "a.txt".into(),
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

fn open<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    ahead: u32,
) -> (
    gpui::Entity<Store>,
    async_channel::Receiver<NetCommand>,
    &'a mut gpui::VisualTestContext,
) {
    open_with(cx, name, ahead, Some(staged()))
}

/// The same window with an explicit change snapshot, so a probe can open on
/// unstaged-only or no changes at all.
fn open_with<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    ahead: u32,
    changes: Option<GitChangeSnapshot>,
) -> (
    gpui::Entity<Store>,
    async_channel::Receiver<NetCommand>,
    &'a mut gpui::VisualTestContext,
) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service(name));
        store.group_by_root = false;
        let mut repo = entry("alpha", "/probe/alpha");
        repo.git_to_push_count = ahead;
        store.replace_repos(vec![repo]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(changes);
        store.recent_commits = vec![GitCommitInfo {
            hash: "abc1234def".into(),
            subject: "the tip".into(),
            author: Some("Someone".into()),
            date: chrono::Local::now(),
        }];
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    (store, net_rx, cx)
}

fn drain(net_rx: &async_channel::Receiver<NetCommand>) -> Vec<GitAction> {
    let mut actions = Vec::new();
    while let Ok(cmd) = net_rx.try_recv() {
        if let NetCommand::Git { action, .. } = cmd {
            actions.push(action);
        }
    }
    actions
}

/// Amend lives in the commit card's overflow, away from the primary row. It is
/// still an arm: the first press only arms the item, the second rewrites the
/// tip with the box's text.
#[gpui::test]
fn amend_arms_before_it_rewrites(cx: &mut TestAppContext) {
    let (_store, net_rx, cx) = open(cx, "amend-arm", 0);
    click(cx, "commit-message");
    cx.simulate_input("a better subject");
    draw(cx);
    assert!(
        cx.debug_bounds("commit-amend").is_none(),
        "Amend no longer competes with Commit in the primary row"
    );

    click(cx, "commit-options");
    click(cx, "commit-options-amend");
    assert!(
        drain(&net_rx).is_empty(),
        "the first press only arms the rewrite in the overflow card"
    );
    assert!(
        cx.debug_bounds("commit-options-amend").is_some(),
        "the overflow stays open for the confirmation"
    );

    click(cx, "commit-options-amend");
    assert!(
        matches!(
            drain(&net_rx).as_slice(),
            [GitAction::Amend(message)] if message == "a better subject"
        ),
        "the second press amends with the box's text"
    );
    assert!(
        cx.debug_bounds("commit-options-menu").is_none(),
        "the overflow closes once the rewrite is sent"
    );
}

/// Commit & Push exists whenever the commit gives the push something to move:
/// unpushed commits or staged changes on a published branch. A branch with no
/// upstream has no push verb; Publish owns that move.
#[gpui::test]
fn commit_and_push_needs_something_to_push(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_with(cx, "cap-staged", 0, Some(staged()));
    let push = cx
        .debug_bounds("commit-and-push")
        .expect("staged changes give the push verb something to move");
    let commit = cx
        .debug_bounds("commit-button")
        .expect("the plain commit stays beside it");
    assert!(
        push.left() < commit.left(),
        "Commit & Push leads the row while staged changes will be pushed"
    );

    cx.update_entity(&store, |s, _| {
        s.repos[0].git_branch_published = false;
    });
    draw(cx);
    assert!(
        cx.debug_bounds("commit-and-push").is_none(),
        "a branch with no upstream offers no push verb"
    );

    cx.update_entity(&store, |s, _| {
        s.repos[0].git_branch_published = true;
    });
    draw(cx);
    click(cx, "commit-message");
    cx.simulate_input("ship it");
    draw(cx);
    cx.simulate_keystrokes("ctrl-enter");
    draw(cx);
    assert!(
        matches!(
            drain(&net_rx).as_slice(),
            [GitAction::CommitAndPush(message)] if message == "ship it"
        ),
        "Ctrl+Enter runs Commit & Push on staged-only changes too"
    );

    let (_store, net_rx, cx) = open(cx, "cap-ahead", 2);
    click(cx, "commit-message");
    cx.simulate_input("ship it");
    draw(cx);
    click(cx, "commit-and-push");
    assert!(
        matches!(
            drain(&net_rx).as_slice(),
            [GitAction::CommitAndPush(message)] if message == "ship it"
        ),
        "one press commits and pushes"
    );
}

/// While the branch is ahead, Commit & Push is the row's default: it leads
/// Commit and the commit box's Ctrl+Enter runs it too.
#[gpui::test]
fn commit_and_push_is_the_default_when_ahead(cx: &mut TestAppContext) {
    let (_store, net_rx, cx) = open(cx, "ahead-default", 2);
    let push = cx
        .debug_bounds("commit-and-push")
        .expect("the push verb draws while ahead");
    let commit = cx
        .debug_bounds("commit-button")
        .expect("the plain commit stays beside it");
    assert!(
        push.left() < commit.left(),
        "Commit & Push leads the row as the primary: {push:?} vs {commit:?}"
    );

    click(cx, "commit-message");
    cx.simulate_input("ship it");
    draw(cx);
    cx.simulate_keystrokes("ctrl-enter");
    draw(cx);
    assert!(
        matches!(
            drain(&net_rx).as_slice(),
            [GitAction::CommitAndPush(message)] if message == "ship it"
        ),
        "Ctrl+Enter runs the default commit action"
    );
}
