//! The pull request patch cache is keyed by (folder, number) and the commit
//! cache by (folder, sha). A number alone is not a key: PR #7 in repo A and PR
//! #7 in repo B are different requests, and before this the second one read the
//! first one's patch — repo A's rows rendered under repo B's header.

use gpui::prelude::*;
use gpui::{AppContext, Entity, Render, TestAppContext, VisualTestContext, Window, div};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::{OpenPull, Store};
use warp_station::ui::pull_request::PullRequestView;
use warp_station_core::github::{GitHubCommit, GitHubFilePatch, GitHubItem, GitHubPull};
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::SettingsService;
use warpui_kit_core::pane_nav;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "warp-station-pull-diff-cache-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, r#"{"schema_version":1}"#).unwrap();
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
        git_worktree_count: 0,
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
        store.open_pull = Some(Arc::new(OpenPull {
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
        }));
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
            .and_then(|files| files.as_ref().as_ref())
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
            .and_then(|files| files.as_ref().as_ref())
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

struct Host {
    view: Entity<PullRequestView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        div().size_full().flex().flex_col().child(self.view.clone())
    }
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| drop(window.draw(cx)));
}

fn click(vcx: &mut VisualTestContext, selector: &'static str) {
    let bounds = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    vcx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(vcx);
}

fn find_counter(vcx: &mut VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = vcx
        .debug_bounds("diff-find-count")
        .expect("the find counter draws while a term is live");
    vcx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .find(|element| element.bounds() == bounds)
            .and_then(|element| element.label().or(element.value()).map(str::to_string))
            .unwrap_or_default()
    })
}

/// A render hands the view the store's `Arc`s: the open snapshot, the patch
/// rows and the commit's files are shared allocations, never deep copies made
/// per frame.
#[gpui_kit::gpui::test]
fn render_shares_the_open_pull_and_patch_caches(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (store, _rx) = store_on(cx, "shared-pointers", "/probe/alpha", "Alpha seven");
    let files = vec![GitHubFilePatch {
        path: "src/a.rs".into(),
        status: "M".into(),
        additions: 1,
        deletions: 0,
        patch: "x".repeat(8192),
    }];
    let commit = GitHubCommit {
        oid: "cafe1234".into(),
        headline: "Share the snapshot".into(),
        author: None,
        committed_at: None,
    };
    cx.update_entity(&store, |store: &mut Store, cx| {
        let open = Arc::make_mut(store.open_pull.as_mut().expect("open pull"));
        open.pull = Some(GitHubPull {
            number: 7,
            body: "A description the markdown card draws".into(),
            files: files.clone(),
            commits: vec![commit.clone()],
            ..Default::default()
        });
        store
            .pull_diff
            .insert(("/probe/alpha".into(), 7), Some(files.clone()));
        store.pull_commit_files.insert(
            ("/probe/alpha".into(), commit.oid.clone()),
            Some(files.clone()),
        );
        cx.notify();
    });

    let store_pull_ptr = cx.read_entity(&store, |s, _| {
        Arc::as_ptr(s.open_pull.as_ref().expect("open pull")) as usize
    });
    let store_diff = cx.read_entity(&store, |s, _| {
        s.pull_diff
            .get(&("/probe/alpha".into(), 7))
            .cloned()
            .expect("patch cached")
    });
    let store_commit_files = cx.read_entity(&store, |s, _| {
        s.pull_commit_files
            .get(&("/probe/alpha".into(), commit.oid.clone()))
            .cloned()
            .expect("commit files cached")
    });

    let handle = store.clone();
    let (host, vcx) = cx.add_window_view(move |window, cx| {
        let view = cx
            .new(|cx| PullRequestView::new(handle, Rc::new(pane_nav::PaneNav::new()), window, cx));
        Host { view }
    });
    let view = vcx.read_entity(&host, |host, _| host.view.clone());
    draw(vcx);

    let (after_render_pull, open_strong) = vcx.read_entity(&store, |s, _| {
        let open = s.open_pull.as_ref().expect("open pull");
        (Arc::as_ptr(open) as usize, Arc::strong_count(open))
    });
    assert_eq!(
        after_render_pull, store_pull_ptr,
        "the render keeps the store's OpenPull allocation instead of cloning it"
    );
    assert_eq!(
        open_strong, 1,
        "the rendered view retains no reference to the open pull"
    );
    let rendered_diff = vcx
        .read_entity(&view, |view, _| view.rendered_diff())
        .expect("the render drew the cached patch");
    assert!(
        Arc::ptr_eq(&rendered_diff, &store_diff),
        "the render shares the cached patch allocation instead of cloning its rows"
    );

    click(vcx, "pull-tab-commits");
    let rendered_commit_files = vcx
        .read_entity(&view, |view, _| view.rendered_commit_files())
        .expect("the Commits tab drew the cached commit files");
    assert!(
        Arc::ptr_eq(&rendered_commit_files, &store_commit_files),
        "the render shares the cached commit-file allocation"
    );
    assert_eq!(
        store_pull_ptr,
        vcx.read_entity(
            &store,
            |s, _| Arc::as_ptr(s.open_pull.as_ref().expect("open pull")) as usize
        ),
        "the rendered snapshot is still the store's live allocation"
    );
}

/// The view caches the description text but never holds any reference to the
/// store's `Arc<OpenPull>`: otherwise arming or merging a pull request would
/// make the store's `Arc::make_mut` deep-copy the whole pull, files included,
/// on every state flip.
#[gpui_kit::gpui::test]
fn a_rendered_pull_view_does_not_keep_the_open_pull_alive(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (store, _rx) = store_on(cx, "weak-open", "/probe/alpha", "Weakly held");
    let handle = store.clone();
    let (_host, vcx) = cx.add_window_view(move |window, cx| {
        let view = cx
            .new(|cx| PullRequestView::new(handle, Rc::new(pane_nav::PaneNav::new()), window, cx));
        Host { view }
    });
    draw(vcx);

    let (strong, before) = vcx.read_entity(&store, |s, _| {
        let open = s.open_pull.as_ref().expect("open pull");
        (Arc::strong_count(open), Arc::as_ptr(open) as usize)
    });
    assert_eq!(
        strong, 1,
        "the rendered view keeps the open pull only weakly"
    );

    vcx.update_entity(&store, |s: &mut Store, cx| {
        assert_eq!(
            Arc::strong_count(s.open_pull.as_ref().expect("open pull")),
            1,
            "nothing holds the open pull strongly while it is mutated"
        );
        Arc::make_mut(s.open_pull.as_mut().expect("open pull")).merging = true;
        cx.notify();
    });
    draw(vcx);
    let after = vcx.read_entity(&store, |s, _| {
        Arc::as_ptr(s.open_pull.as_ref().expect("open pull")) as usize
    });
    assert_eq!(
        before, after,
        "a merge-state flip mutates the open pull in place instead of cloning it"
    );
}

/// Expanding a PR diff hides the Files rail or the commit list and head, lets
/// the same diff fill the tab, and keeps the selected file. Escape and a tab
/// change both restore the normal layout.
#[gpui_kit::gpui::test]
fn expanding_a_pull_diff_hides_its_siblings_and_restores_them(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (store, _rx) = store_on(cx, "focus-mode", "/probe/alpha", "Focus the diff");
    let patch_text = "\
--- a/src/a.rs
+++ b/src/a.rs
@@ -1 +1 @@
-old
+new
";
    let files = vec![
        GitHubFilePatch {
            path: "src/a.rs".into(),
            status: "M".into(),
            additions: 1,
            deletions: 1,
            patch: patch_text.into(),
        },
        GitHubFilePatch {
            path: "src/b.rs".into(),
            status: "M".into(),
            additions: 1,
            deletions: 1,
            patch: patch_text.replace("src/a.rs", "src/b.rs"),
        },
    ];
    let commit = GitHubCommit {
        oid: "cafe1234".into(),
        headline: "Focus the diff".into(),
        author: Some("Probe".into()),
        committed_at: None,
    };
    cx.update_entity(&store, |store: &mut Store, cx| {
        let open = Arc::make_mut(store.open_pull.as_mut().expect("open pull"));
        open.pull = Some(GitHubPull {
            number: 7,
            files: files.clone(),
            commits: vec![commit.clone()],
            ..Default::default()
        });
        store
            .pull_diff
            .insert(("/probe/alpha".into(), 7), Some(files.clone()));
        store.pull_commit_files.insert(
            ("/probe/alpha".into(), commit.oid.clone()),
            Some(files.clone()),
        );
        cx.notify();
    });

    let handle = store.clone();
    let (_host, vcx) = cx.add_window_view(move |window, cx| {
        let view = cx
            .new(|cx| PullRequestView::new(handle, Rc::new(pane_nav::PaneNav::new()), window, cx));
        Host { view }
    });
    draw(vcx);
    click(vcx, "pull-tab-files");
    assert!(vcx.debug_bounds("pull-files").is_some(), "the rail draws");
    click(vcx, "pull-file-1");
    assert!(
        vcx.debug_bounds("pull-diff-src/b.rs").is_some(),
        "the selected file's diff draws"
    );
    let diff_head = vcx
        .debug_bounds("pull-diff-src/b.rs")
        .expect("the diff head draws");
    let tree_toggle = vcx
        .debug_bounds("files-tree-toggle")
        .expect("the Files head carries the tree toggle");
    assert!(
        tree_toggle.origin.x < diff_head.origin.x,
        "the tree toggle lives in the Files head, not the diff header"
    );
    assert!(vcx.debug_bounds("diff-copy-path").is_some());
    assert!(
        vcx.debug_bounds("diff-hunks").is_some()
            && vcx.debug_bounds("diff-added").is_some()
            && vcx.debug_bounds("diff-removed").is_some(),
        "the diff head states its hunks and line counts"
    );
    let tree_before = vcx.read_entity(&store, |store, _| store.settings().files.tree_view);
    click(vcx, "files-tree-toggle");
    assert_ne!(
        vcx.read_entity(&store, |store, _| store.settings().files.tree_view),
        tree_before,
        "the Files head's tree toggle persists the app-wide choice"
    );
    click(vcx, "files-tree-toggle");
    click(vcx, "diff-copy-path");
    assert_eq!(
        vcx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("src/b.rs"),
        "the diff head copies the selected file's path"
    );
    click(vcx, "diff-find");
    vcx.simulate_input("new");
    draw(vcx);
    assert_eq!(
        find_counter(vcx),
        "1 of 1",
        "the preview diff searches its parsed rows"
    );
    vcx.simulate_keystrokes("escape");
    draw(vcx);
    assert!(
        vcx.debug_bounds("diff-find-count").is_none(),
        "Escape closes the find band first"
    );
    assert!(vcx.debug_bounds("pull-files").is_some());
    let collapsed_width = vcx
        .debug_bounds("pull-diff-src/b.rs")
        .expect("the collapsed diff head draws")
        .size
        .width;

    click(vcx, "pull-expand-toggle");
    assert!(
        vcx.debug_bounds("pull-files").is_none(),
        "the Files rail steps aside"
    );
    assert!(
        vcx.debug_bounds("diff-text").is_some(),
        "the selected patch still draws"
    );
    let expanded_width = vcx
        .debug_bounds("pull-diff-src/b.rs")
        .expect("the expanded diff head draws")
        .size
        .width;
    assert!(
        expanded_width > collapsed_width,
        "the diff takes the rail's width: {expanded_width} vs {collapsed_width}"
    );

    vcx.simulate_keystrokes("escape");
    draw(vcx);
    assert!(vcx.debug_bounds("pull-files").is_some());
    assert!(
        vcx.debug_bounds("pull-diff-src/b.rs").is_some()
            && vcx.debug_bounds("pull-diff-src/a.rs").is_none(),
        "the selected file survives the round trip"
    );

    click(vcx, "pull-tab-commits");
    assert!(
        vcx.debug_bounds("pull-commits").is_some()
            && vcx.debug_bounds("pull-commit-files").is_some(),
        "the Commits tab draws its list, head and rail"
    );
    assert!(
        vcx.debug_bounds("diff-copy-path").is_some()
            && vcx.debug_bounds("diff-find").is_some()
            && vcx.debug_bounds("diff-hunks").is_some(),
        "the commit diff head carries the same controls and counts"
    );
    click(vcx, "diff-find");
    vcx.simulate_input("new");
    draw(vcx);
    assert_eq!(
        find_counter(vcx),
        "1 of 1",
        "the commit diff finds rows in its patch"
    );
    vcx.simulate_keystrokes("escape");
    draw(vcx);
    assert!(vcx.debug_bounds("diff-find-count").is_none());
    click(vcx, "pull-commit-expand-toggle");
    assert!(
        vcx.debug_bounds("pull-commits").is_none()
            && vcx.debug_bounds("pull-commit-files").is_none(),
        "the commit list and rail step aside"
    );
    assert!(
        vcx.debug_bounds("pull-commit-diff-src/a.rs").is_some(),
        "the selected commit file's diff still draws"
    );

    click(vcx, "pull-tab-files");
    click(vcx, "pull-tab-commits");
    assert!(
        vcx.debug_bounds("pull-commits").is_some()
            && vcx.debug_bounds("pull-commit-files").is_some(),
        "returning to the tab shows the normal layout"
    );
}

/// A PR file that exists in the selected local checkout gets the same
/// "Open in editor" control as a working-tree diff, on both Files and Commits.
#[gpui_kit::gpui::test]
fn pr_diff_headers_offer_the_editor_for_a_local_file(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let folder =
        std::env::temp_dir().join(format!("warp-station-pr-editor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(folder.join("src")).expect("scratch folder");
    std::fs::write(folder.join("src/a.rs"), "fn a() {}\n").expect("scratch file");
    let owner = folder.to_string_lossy().to_string();

    let (store, _rx) = store_on(cx, "editor-target", &owner, "Open in editor");
    let files = vec![GitHubFilePatch {
        path: "src/a.rs".into(),
        status: "M".into(),
        additions: 1,
        deletions: 1,
        patch: "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
    }];
    let commit = GitHubCommit {
        oid: "cafe1234".into(),
        headline: "Open the local file".into(),
        author: Some("Probe".into()),
        committed_at: None,
    };
    cx.update_entity(&store, |store: &mut Store, cx| {
        let open = Arc::make_mut(store.open_pull.as_mut().expect("open pull"));
        open.pull = Some(GitHubPull {
            number: 7,
            files: files.clone(),
            commits: vec![commit.clone()],
            ..Default::default()
        });
        store
            .pull_diff
            .insert((owner.clone(), 7), Some(files.clone()));
        store
            .pull_commit_files
            .insert((owner.clone(), commit.oid.clone()), Some(files.clone()));
        cx.notify();
    });

    let handle = store.clone();
    let (_host, vcx) = cx.add_window_view(move |window, cx| {
        let view = cx
            .new(|cx| PullRequestView::new(handle, Rc::new(pane_nav::PaneNav::new()), window, cx));
        Host { view }
    });
    draw(vcx);
    click(vcx, "pull-tab-files");
    assert!(
        vcx.debug_bounds("diff-open-editor").is_some(),
        "the local file gets an editor button in the Files diff head"
    );
    click(vcx, "pull-tab-commits");
    assert!(
        vcx.debug_bounds("diff-open-editor").is_some(),
        "the local file gets an editor button in the Commits diff head"
    );

    let _ = std::fs::remove_dir_all(&folder);
}
