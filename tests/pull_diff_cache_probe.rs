//! The pull request patch cache is keyed by (folder, number) and the commit
//! cache by (folder, sha). A number alone is not a key: PR #7 in repo A and PR
//! #7 in repo B are different requests, and before this the second one read the
//! first one's patch — repo A's rows rendered under repo B's header.

use gpui::{AppContext, Entity, TestAppContext};
use std::path::PathBuf;
use std::sync::Arc;
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::{OpenPull, Store};
use warp_station_core::github::{GitHubFilePatch, GitHubItem, GitHubPull};
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::SettingsService;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "warp-station-pull-diff-cache-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, "{}").unwrap();
    path
}

fn patch(path: &str) -> GitHubFilePatch {
    GitHubFilePatch {
        path: path.into(),
        status: "M".into(),
        additions: 1,
        deletions: 0,
        patch: String::new(),
    }
}

fn repo(name: &str, folder: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: PathBuf::from(folder),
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
        github_pr_count: 0,
        github_issue_count: 0,
        azure_pull_count: 0,
        github_web_url: None,
        azure_work_item_count: 0,
    }
}

/// A store over two repositories, with PR #7 open in `folder`.
fn store_on(
    cx: &mut TestAppContext,
    name: &str,
    folder: &str,
    title: &str,
) -> (Entity<Store>, async_channel::Receiver<NetCommand>) {
    let settings = scratch(name);
    let (net_tx, net_rx) = async_channel::unbounded();
    let owner = folder.to_string();
    let title = title.to_string();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![
            repo("alpha", "/probe/alpha"),
            repo("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    store.update(cx, |store, _| {
        store.selected_repo = Some(owner.clone());
        store.open_pull = Some(OpenPull {
            folder: owner,
            item: GitHubItem {
                number: 7,
                title,
                is_pull_request: true,
                ..Default::default()
            },
            pull: Some(GitHubPull {
                number: 7,
                ..Default::default()
            }),
            failed: false,
            merging: false,
            merge_armed: false,
        });
    });
    (store, net_rx)
}

/// The load handler must file the answer under the pair that asked. A patch
/// that lands while repo A's PR #7 is open must never become repo B's PR #7.
#[gpui_kit::gpui::test]
fn the_same_number_in_two_repositories_does_not_collide(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    // repo A's patch lands
    let (alpha, _alpha_rx) = store_on(cx, "collide-a", "/probe/alpha", "Alpha seven");
    cx.update_entity(&alpha, |store: &mut Store, cx| {
        store.on_net_event(
            UiEvent::GitHubPullDiffLoaded {
                folder: "/probe/alpha".into(),
                number: 7,
                files: Some(vec![patch("alpha/only.rs")]),
            },
            cx,
        );
    });
    cx.read_entity(&alpha, |store, _| {
        let files = store
            .pull_diff
            .get(&("/probe/alpha".to_string(), 7))
            .cloned()
            .flatten()
            .expect("repo A's patch is cached under its own folder");
        assert_eq!(files[0].path, "alpha/only.rs");
        assert!(
            !store
                .pull_diff
                .contains_key(&("/probe/beta".to_string(), 7)),
            "repo B never asked, so it has nothing cached"
        );
    });

    // now repo B opens PR #7: it must start empty, not inherit A's rows
    let (beta, _beta_rx) = store_on(cx, "collide-b", "/probe/beta", "Beta seven");
    cx.update_entity(&beta, |store: &mut Store, cx| {
        store.on_net_event(
            UiEvent::GitHubPullDiffLoaded {
                folder: "/probe/alpha".into(),
                number: 7,
                files: Some(vec![patch("alpha/only.rs")]),
            },
            cx,
        );
    });
    cx.read_entity(&beta, |store, _| {
        assert!(
            !store
                .pull_diff
                .contains_key(&("/probe/beta".to_string(), 7)),
            "another repository's answer is not filed under beta"
        );
    });

    // B's own answer lands under B, and both entries coexist
    cx.update_entity(&beta, |store: &mut Store, cx| {
        store.on_net_event(
            UiEvent::GitHubPullDiffLoaded {
                folder: "/probe/beta".into(),
                number: 7,
                files: Some(vec![patch("beta/only.rs")]),
            },
            cx,
        );
    });
    cx.read_entity(&beta, |store, _| {
        let files = store
            .pull_diff
            .get(&("/probe/beta".to_string(), 7))
            .cloned()
            .flatten()
            .expect("repo B's own patch lands under B");
        assert_eq!(files[0].path, "beta/only.rs");
    });
}

/// The commit cache follows the same rule: a SHA from repo A must not answer a
/// commit list in repo B.
#[gpui_kit::gpui::test]
fn a_commit_sha_files_under_its_repository(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (store, _rx) = store_on(cx, "commit", "/probe/alpha", "Alpha seven");
    cx.update_entity(&store, |store: &mut Store, cx| {
        store.on_net_event(
            UiEvent::GitHubPullCommitFilesLoaded {
                folder: "/probe/alpha".into(),
                sha: "abc1234".into(),
                files: Some(vec![patch("alpha/only.rs")]),
            },
            cx,
        );
    });
    cx.read_entity(&store, |store, _| {
        assert!(
            store
                .pull_commit_files
                .contains_key(&("/probe/alpha".to_string(), "abc1234".to_string())),
            "the answer files under (folder, sha)"
        );
        assert!(
            !store
                .pull_commit_files
                .contains_key(&("/probe/beta".to_string(), "abc1234".to_string())),
            "another repository's commit does not answer here"
        );
    });
}

/// The loader asks once per pair: reopening the same PR number in a different
/// repository must send its own request. With a number-only guard, repo A's
/// ask marked number 7 as requested and repo B's Files tab never loaded at all.
#[gpui_kit::gpui::test]
fn reopening_the_same_number_asks_again(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (alpha, alpha_rx) = store_on(cx, "reopen-a", "/probe/alpha", "Alpha seven");
    cx.update_entity(&alpha, |store: &mut Store, _| store.load_pull_diff());
    while alpha_rx.try_recv().is_ok() {}

    let (beta, beta_rx) = store_on(cx, "reopen-b", "/probe/beta", "Beta seven");
    cx.update_entity(&beta, |store: &mut Store, _| store.load_pull_diff());
    // the same PR number in another repository is a different request: if gh
    // resolves it goes on the wire, and if it does not the pair is answered
    // with the failed marker. Either way the pair must not be left "already
    // asked for" by the other repository's call.
    let asked: Vec<String> = std::iter::from_fn(|| beta_rx.try_recv().ok())
        .filter_map(|command| match command {
            NetCommand::GitHubPullDiff { folder, number, .. } => {
                Some(format!("{}#{number}", folder.display()))
            }
            _ => None,
        })
        .collect();
    let answered = cx.read_entity(&beta, |store, _| {
        store
            .pull_diff
            .contains_key(&("/probe/beta".to_string(), 7))
    });
    assert!(
        answered || asked.iter().any(|ask| ask == "/probe/beta#7"),
        "beta's Files tab asked for its own patch (asked: {asked:?}, answered: {answered})"
    );
}
