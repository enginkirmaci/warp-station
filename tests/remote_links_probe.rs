//! The repo-level Open on GitHub / Azure DevOps links follow the view the user
//! is looking at: the selected changed file, the History drill and its selected
//! file, and the open records. The copy icon and the menu copy verb resolve the
//! same page at click time.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::{Path, PathBuf};
use warp_station::net::NetCommand;
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::model::{
    GitChangeSnapshot, GitChangedFile, GitCommitDetails, GitCommitInfo,
};
use warp_station_core::repo_store::RepoEntry;

const HASH: &str = "abc1234def567890abc1234def567890abc1234d";

fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home = std::env::temp_dir().join(format!(
            "warp-station-remote-links-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        // SAFETY: process-global env; every probe here calls a scratch helper first.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        };
    });
}

fn scratch_path(name: &str) -> PathBuf {
    scratch_home();
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "warp-station-probe-remote-links-{name}-{}-{seq}.json",
        std::process::id()
    ))
}

fn entry(name: &str, folder: &Path) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: folder.to_path_buf(),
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

fn scratch_store(
    cx: &mut TestAppContext,
    name: &str,
    repos: Vec<RepoEntry>,
) -> (gpui::Entity<Store>, async_channel::Receiver<NetCommand>) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = scratch_path(name);
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
        );
        store.group_by_root = false;
        store.replace_repos(repos);
        store
    });
    (store, net_rx)
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

fn open_window<'a>(
    store: &gpui::Entity<Store>,
    cx: &'a mut TestAppContext,
) -> &'a mut gpui::VisualTestContext {
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    cx
}

fn clipboard_text(cx: &gpui::VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A real commit, so HEAD's tree can answer whether a changed path exists.
fn committed_repo(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "warp-station-remote-links-repo-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).expect("repo folder");
    git(&dir, &["init", "--initial-branch=main", "--quiet"]);
    git(&dir, &["config", "user.email", "probe@example.com"]);
    git(&dir, &["config", "user.name", "Probe"]);
    std::fs::write(dir.join("src/lib.rs"), "fn main() {}\n").expect("source file");
    git(&dir, &["add", "src/lib.rs"]);
    git(&dir, &["commit", "--quiet", "-m", "first"]);
    dir
}

fn changed_file(path: &str, status_code: &str) -> GitChangedFile {
    GitChangedFile {
        path: path.into(),
        status_code: status_code.into(),
        additions: None,
        deletions: None,
    }
}

#[gpui::test]
fn the_header_copy_follows_the_history_drill(cx: &mut TestAppContext) {
    let mut alpha = entry("alpha", Path::new("/probe/alpha"));
    alpha.github_web_url = Some("https://github.com/o/alpha".into());
    let (store, _net_rx) = scratch_store(cx, "history-copy", vec![alpha]);
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |store: &mut Store, cx| {
        store.update_settings(|settings| settings.repos.enable_github = true);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "Land the drill".into(),
            author: Some("Probe".into()),
            date: chrono::Local::now(),
        }]);
        store.detail_tab = WorkspaceTab::History;
        cx.notify();
    });
    draw(cx);

    assert!(
        cx.debug_bounds("detail-copy-github").is_some(),
        "the copy icon is in the header's link group"
    );
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/o/alpha/commits/main"),
        "the History list copies the branch's commits page before a drill"
    );
    click(cx, "commit-abc1234");
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some(format!("https://github.com/o/alpha/commit/{HASH}").as_str()),
        "a drilled commit copies its commit page"
    );

    cx.update_entity(&store, |store: &mut Store, cx| {
        store.commit_details = Some(std::sync::Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![changed_file("src/lib.rs", "M")],
            body: None,
            stats_truncated: false,
        }));
        cx.notify();
    });
    draw(cx);
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some(format!("https://github.com/o/alpha/blob/{HASH}/src/lib.rs").as_str()),
        "the selected file on the commit's rail copies its blob page at that commit"
    );

    cx.update_entity(&store, |store: &mut Store, cx| {
        let snapshot = warp_station_core::azure::AzureSnapshot {
            url: Some("https://dev.azure.com/o/p/_git/alpha".into()),
            available: true,
            ..Default::default()
        };
        store
            .azure_by_folder
            .insert("/probe/alpha".into(), std::sync::Arc::new(snapshot));
        store.update_settings(|settings| settings.repos.enable_azure_devops = true);
        cx.notify();
    });
    draw(cx);
    click(cx, "insp-more");
    assert!(
        cx.debug_bounds("insp-menu-copy-azure-url").is_some(),
        "the repo menu has an Azure copy verb beside its open verb"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    click(cx, "detail-copy-azure");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some(
            format!("https://dev.azure.com/o/p/_git/alpha?path=/src/lib.rs&version=GC{HASH}")
                .as_str()
        ),
        "Azure follows the same commit file context"
    );
}

#[gpui::test]
fn the_header_copy_follows_the_selected_changed_file(cx: &mut TestAppContext) {
    let dir = committed_repo("changes-copy");
    let folder = dir.to_string_lossy().to_string();
    let mut alpha = entry("alpha", &dir);
    alpha.github_web_url = Some("https://github.com/o/alpha".into());
    let (store, _net_rx) = scratch_store(cx, "changes-copy", vec![alpha]);
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |store: &mut Store, cx| {
        store.update_settings(|settings| settings.repos.enable_github = true);
        store.set_changes(Some(GitChangeSnapshot {
            status_files: vec![changed_file("src/lib.rs", "M")],
            unstaged_files: vec![changed_file("src/lib.rs", "M")],
            ..Default::default()
        }));
        store.changes_loaded_for = Some(folder.clone());
        store.detail_tab = WorkspaceTab::Changes;
        cx.notify();
    });
    draw(cx);

    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/o/alpha/blob/main/src/lib.rs"),
        "a tracked changed file copies its blob page on the branch"
    );

    cx.update_entity(&store, |store: &mut Store, cx| {
        store.set_changes(Some(GitChangeSnapshot {
            status_files: vec![changed_file("new.txt", "?")],
            unstaged_files: vec![changed_file("new.txt", "?")],
            ..Default::default()
        }));
        cx.notify();
    });
    draw(cx);
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/o/alpha/tree/main"),
        "an untracked file has no blob on the branch, so the link falls back to the tree"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn the_header_copy_follows_an_open_pull_request(cx: &mut TestAppContext) {
    let mut alpha = entry("alpha", Path::new("/probe/alpha"));
    alpha.github_web_url = Some("https://github.com/o/alpha".into());
    let (store, _net_rx) = scratch_store(cx, "pull-copy", vec![alpha]);
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |store: &mut Store, cx| {
        store.update_settings(|settings| settings.repos.enable_github = true);
        store.detail_tab = WorkspaceTab::PullRequests;
        cx.notify();
    });
    draw(cx);
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/o/alpha/pulls"),
        "an empty Pull requests tab copies its list page"
    );

    cx.update_entity(&store, |store: &mut Store, cx| {
        store.open_pull = Some(std::sync::Arc::new(warp_station::store::OpenPull {
            folder: "/probe/alpha".into(),
            item: warp_station_core::github::GitHubItem {
                number: 7,
                title: "Follow the pull".into(),
                url: "https://github.com/o/alpha/pull/7".into(),
                ..Default::default()
            },
            pull: None,
            failed: false,
            merging: false,
            merge_armed: false,
        }));
        cx.notify();
    });
    draw(cx);
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/o/alpha/pull/7"),
        "an open pull request copies its own page"
    );
}

#[gpui::test]
fn a_history_commit_that_is_not_on_the_remote_falls_back(cx: &mut TestAppContext) {
    let dir = committed_repo("unpushed-history");
    let first = git_stdout(&dir, &["rev-parse", "HEAD"]);
    std::fs::write(dir.join("src/lib.rs"), "fn main() { let _ = 1; }\n").expect("edit");
    git(&dir, &["add", "src/lib.rs"]);
    git(&dir, &["commit", "--quiet", "-m", "second"]);
    let second = git_stdout(&dir, &["rev-parse", "HEAD"]);
    // The remote branch still stands on the first commit: the second is local
    // only, exactly what the History list marks with its up arrow.
    git(&dir, &["update-ref", "refs/remotes/origin/main", &first]);

    let mut alpha = entry("alpha", &dir);
    alpha.github_web_url = Some("https://github.com/o/alpha".into());
    let (store, _net_rx) = scratch_store(cx, "unpushed-history", vec![alpha]);
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |store: &mut Store, cx| {
        store.update_settings(|settings| settings.repos.enable_github = true);
        store.set_history(vec![GitCommitInfo {
            hash: second.clone(),
            subject: "Second".into(),
            author: Some("Probe".into()),
            date: chrono::Local::now(),
        }]);
        store.detail_tab = WorkspaceTab::History;
        cx.notify();
    });
    draw(cx);
    let row: &'static str = Box::leak(format!("commit-{}", &second[..7]).into_boxed_str());
    click(cx, row);
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/o/alpha/commits/main"),
        "an unpushed commit has no remote page, so History falls back to the branch's commits"
    );

    cx.update_entity(&store, |store: &mut Store, cx| {
        store.commit_details = Some(std::sync::Arc::new(GitCommitDetails {
            hash: second.clone(),
            files: vec![changed_file("src/lib.rs", "M")],
            body: None,
            stats_truncated: false,
        }));
        cx.notify();
    });
    draw(cx);
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/o/alpha/commits/main"),
        "a file on an unpushed commit falls back the same way"
    );

    // Once the remote branch reaches the commit, the link follows it.
    git(&dir, &["update-ref", "refs/remotes/origin/main", &second]);
    click(cx, "detail-copy-github");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some(format!("https://github.com/o/alpha/blob/{second}/src/lib.rs").as_str()),
        "a pushed commit copies its blob page at that commit"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
