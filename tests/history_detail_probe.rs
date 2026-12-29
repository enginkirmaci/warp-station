//! The History tab's commit detail: the head band over a file rail and the
//! selected file's diff. The diff is selectable text, a plain press in it must
//! not change the selection, and a repository with no commits settles into the
//! design's empty state instead of "Loading history…" forever.

use gpui::prelude::*;
use gpui::{
    Context, Entity, Modifiers, MouseButton, Render, TestAppContext, VisualTestContext, Window,
    div, point, px,
};
use std::path::PathBuf;
use std::sync::Arc;
use warp_station::net::{GitAction, NetCommand, UiEvent};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::changes::ChangesView;
use warp_station_core::model::{GitChangedFile, GitCommitDetails, GitCommitInfo};
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::SettingsService;

const HASH: &str = "6272a3c0000000000000000000000000000000000";
const HASH_B: &str = "bbbbbbb0000000000000000000000000000000000";
const FILE: &str = "src/x.rs";
const OTHER_FILE: &str = "Cargo.toml";
const PATCH: &str = "\
--- a/src/x.rs
+++ b/src/x.rs
@@ -1,3 +1,3 @@
 fn a() {}
-fn b() {}
+fn b() { let x = 1; }
 fn c() {}
";
const OTHER_PATCH: &str = "\
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,2 +1,3 @@
 [package]
+version = \"0.2.0\"
";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "warp-station-history-detail-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, r#"{"schema_version":1}"#).unwrap();
    path
}

fn repo() -> RepoEntry {
    RepoEntry {
        name: "alpha".into(),
        folder_path: PathBuf::from("/probe/alpha"),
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

fn changed_file(path: &str, additions: u32, deletions: u32) -> GitChangedFile {
    GitChangedFile {
        path: path.into(),
        status_code: "M".into(),
        additions: Some(additions),
        deletions: Some(deletions),
    }
}

struct Host {
    changes: Entity<ChangesView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(gpui_kit::base::TextSelectionLayer)
            .child(self.changes.clone().into_any_element())
    }
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| drop(window.draw(cx)));
}

fn click(vcx: &mut VisualTestContext, selector: &'static str) {
    let bounds = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not drawn"));
    vcx.simulate_click(bounds.center(), Modifiers::default());
    draw(vcx);
}

#[gpui_kit::gpui::test]
fn the_selected_file_diff_stays_selectable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("split");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "fix: split the history detail".into(),
            author: Some("Probe Author".into()),
            date: chrono::Local::now(),
        }]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(std::sync::Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![changed_file(FILE, 1, 1), changed_file(OTHER_FILE, 1, 0)],
            body: Some("The body stays readable too.".into()),
            stats_truncated: false,
        }));
        store.commit_file_patches = vec![(format!("{HASH}|{FILE}"), PATCH.into())];
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);
    draw(vcx);

    assert!(
        vcx.debug_bounds("commit-subject").is_some(),
        "the head band names the commit it shows"
    );
    for selector in ["detail-copy-sha", "detail-revert", "detail-checkout"] {
        assert!(
            vcx.debug_bounds(selector).is_some(),
            "the head band keeps {selector}"
        );
    }
    assert!(
        vcx.debug_bounds("commit-file-0").is_some() && vcx.debug_bounds("commit-file-1").is_some(),
        "the rail lists every file in the commit"
    );
    assert!(
        vcx.debug_bounds("commit-detail-patch").is_none(),
        "the old inline patch fold is gone"
    );
    assert!(
        vcx.debug_bounds("commit-diff").is_some(),
        "the selected file gets the diff pane"
    );
    let patch = vcx
        .debug_bounds("diff-text")
        .expect("the selected file's patch is drawn");

    // A plain click in the diff body is a press into selectable text, not a
    // file selection: the rail and the diff must stay where they are.
    vcx.simulate_click(patch.center(), Modifiers::default());
    draw(vcx);
    assert!(
        vcx.debug_bounds("diff-text").is_some(),
        "a click inside the diff keeps it on screen"
    );

    // Dragging across a line selects it; the mouse-up is still inside the
    // diff, so it must not reach the rail either.
    // drag inside the diff's own text column, whose origin moves with the
    // code font: a fixed offset from the card would land in the gutter once
    // the diff drew one step smaller
    let text = vcx
        .debug_bounds("diff-text")
        .expect("the patch draws its code column");
    let line = text.size.height / 4.;
    let start = point(text.origin.x + px(2.), text.origin.y + line * 1.5);
    let end = point(text.origin.x + px(120.), text.origin.y + line * 1.5);
    vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    draw(vcx);

    let selected = vcx.update(gpui_kit::base::TextSelection::selected_text);
    assert!(
        selected.contains("fn a()") || selected.contains("fn b()"),
        "the drag selects the diff's code: {selected:?}"
    );

    // Pick the other file: the rail's selection moves and its patch is put on
    // the wire, which is what the store's answer below fills.
    click(vcx, "commit-file-1");
    let asked = std::iter::from_fn(|| net_rx.try_recv().ok()).any(|command| {
        matches!(
            command,
            NetCommand::GetCommitFilePatch { path, .. } if path == OTHER_FILE
        )
    });
    assert!(asked, "selecting a rail row asks for that file's patch");

    vcx.update_entity(&store, |store, _| {
        store.commit_file_patches = vec![(format!("{HASH}|{OTHER_FILE}"), OTHER_PATCH.into())];
    });
    draw(vcx);
    draw(vcx);
    assert!(
        vcx.debug_bounds("diff-text").is_some(),
        "the second file's patch draws in the same pane"
    );
    assert!(
        vcx.debug_bounds("commit-diff").is_some(),
        "the diff pane survives the selection"
    );
}

#[gpui_kit::gpui::test]
fn commit_description_is_collapsible_and_skipped_when_empty(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("description");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "feat: describe the change".into(),
            author: Some("Probe Author".into()),
            date: chrono::Local::now(),
        }]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(std::sync::Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![changed_file(FILE, 1, 1)],
            body: Some("Why this change lands.\n\nRefs #42 and fixes - not a heading.".into()),
            stats_truncated: false,
        }));
        store.commit_file_patches = vec![(format!("{HASH}|{FILE}"), PATCH.into())];
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);
    draw(vcx);

    assert!(
        vcx.debug_bounds("commit-description-toggle").is_some(),
        "a commit with a message body offers a Description header"
    );
    let body = vcx
        .debug_bounds("commit-description-body")
        .expect("the description starts expanded");
    let diff = vcx
        .debug_bounds("commit-diff")
        .expect("the file diff is still drawn");
    assert!(
        body.origin.y + body.size.height <= diff.origin.y + px(1.),
        "the expanded description stays above the diff: {body:?} vs {diff:?}"
    );

    click(vcx, "commit-description-toggle");
    assert!(
        vcx.debug_bounds("commit-description-body").is_none(),
        "collapsing hides the description body"
    );
    assert!(
        vcx.debug_bounds("commit-description-toggle").is_some()
            && vcx.debug_bounds("commit-diff").is_some(),
        "the header and diff survive collapsing"
    );

    click(vcx, "commit-description-toggle");
    assert!(
        vcx.debug_bounds("commit-description-body").is_some(),
        "a second press expands the description again"
    );

    vcx.update_entity(&store, |store, _| {
        store.commit_details = Some(std::sync::Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![changed_file(FILE, 1, 1)],
            body: Some("   \n  ".into()),
            stats_truncated: false,
        }));
    });
    draw(vcx);
    assert!(
        vcx.debug_bounds("commit-description-toggle").is_none()
            && vcx.debug_bounds("commit-description-body").is_none(),
        "a blank body draws no empty Description section"
    );
}

#[gpui_kit::gpui::test]
fn a_repository_with_no_commits_shows_the_empty_state(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("empty");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);

    assert!(
        vcx.debug_bounds("history-loading").is_some(),
        "the tab says it is loading the first time it opens"
    );
    assert!(
        vcx.debug_bounds("history-empty").is_none(),
        "an in-flight pass is not an empty repository"
    );
    let asked = std::iter::from_fn(|| net_rx.try_recv().ok())
        .any(|command| matches!(command, NetCommand::LoadHistory { .. }));
    assert!(asked, "opening History asks the net thread for a pass");

    // The pass settles with no commits: emptiness is now an answer.
    vcx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::HistoryLoaded {
                folder: "/probe/alpha".into(),
                commits: Vec::new(),
                unpushed: None,
            },
            cx,
        );
    });
    draw(vcx);

    assert!(
        vcx.debug_bounds("history-empty").is_some(),
        "a settled empty history shows the design's empty state"
    );
    assert!(
        vcx.debug_bounds("history-loading").is_none(),
        "nothing is loading once the pass settles"
    );
}

/// A commit that touched a thousand files must not lay out every rail row:
/// the file rail is a `uniform_list`, so only the viewport is built. The first
/// row exists and the thousandth cannot.
#[gpui_kit::gpui::test]
fn a_huge_commit_rail_draws_only_the_viewport(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("rail-10k");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "refactor: sweep every file".into(),
            author: Some("Probe Author".into()),
            date: chrono::Local::now(),
        }]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: (0..1000)
                .map(|ix| changed_file(&format!("src/f{ix:04}.rs"), 1, 0))
                .collect(),
            body: None,
            stats_truncated: false,
        }));
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);
    draw(vcx);

    assert!(
        vcx.debug_bounds("commit-file-0").is_some(),
        "the first rail row renders"
    );
    assert!(
        vcx.debug_bounds("commit-file-999").is_none(),
        "the last rail row is off screen and must not be built"
    );
}

/// The commit rail shows the commit's files as a tree: a folder folds with the
/// mouse and the keys, and folding never changes the file whose diff is shown.
#[gpui_kit::gpui::test]
fn the_commit_rail_folds_its_tree(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("rail-tree");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "feat: tree the rail".into(),
            author: Some("Probe Author".into()),
            date: chrono::Local::now(),
        }]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![
                changed_file("src/a.rs", 1, 0),
                changed_file("src/ui/b.rs", 1, 0),
                changed_file("Cargo.toml", 1, 0),
            ],
            body: None,
            stats_truncated: false,
        }));
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);
    draw(vcx);

    // the tree groups the nested files under their folders
    assert!(
        vcx.debug_bounds("commit-folder-src").is_some(),
        "the rail draws the commit's tree"
    );
    assert!(
        vcx.debug_bounds("commit-folder-src/ui").is_some(),
        "a nested folder keeps its own row"
    );
    assert!(vcx.debug_bounds("commit-file-0").is_some());

    // a press on a folder folds it away and never asks for a new diff
    click(vcx, "commit-folder-src");
    while net_rx.try_recv().is_ok() {}
    assert!(
        vcx.debug_bounds("commit-folder-src/ui").is_none(),
        "the fold hides the nested folder"
    );
    assert!(vcx.debug_bounds("commit-file-0").is_none(), "and its files");
    assert!(
        vcx.debug_bounds("commit-file-2").is_some(),
        "a file outside the folder stays"
    );
    assert!(
        vcx.debug_bounds("commit-diff").is_some(),
        "the diff pane keeps its file"
    );
    assert!(net_rx.try_recv().is_err(), "folding asked for no diff");

    // pressing it again unfolds the subtree
    click(vcx, "commit-folder-src");
    assert!(vcx.debug_bounds("commit-file-0").is_some());

    // the keys fold too: pick a file, step up to its folder, press left
    click(vcx, "commit-file-1");
    while net_rx.try_recv().is_ok() {}
    vcx.simulate_keystrokes("up");
    draw(vcx);
    vcx.simulate_keystrokes("left");
    draw(vcx);
    assert!(
        vcx.debug_bounds("commit-file-1").is_none(),
        "left folds the folder"
    );
    vcx.simulate_keystrokes("right");
    draw(vcx);
    assert!(
        vcx.debug_bounds("commit-file-1").is_some(),
        "right unfolds it"
    );
    vcx.simulate_keystrokes("enter");
    draw(vcx);
    assert!(
        vcx.debug_bounds("commit-file-1").is_none(),
        "enter toggles it"
    );
}

/// Expanding a History diff hides the commit list, the head and the file rail
/// without remounting the diff: the selected file, folded tree, open find and
/// the diff's own width come back exactly as they were, and Escape restores
/// them. Leaving the tab also collapses the focused diff.
#[gpui_kit::gpui::test]
fn an_expanded_history_diff_restores_its_selection_folds_and_find(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("focus-mode");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "feat: focus the history diff".into(),
            author: Some("Probe Author".into()),
            date: chrono::Local::now(),
        }]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![
                changed_file("src/a.rs", 1, 0),
                changed_file("src/ui/b.rs", 1, 0),
                changed_file("Cargo.toml", 1, 1),
            ],
            body: None,
            stats_truncated: false,
        }));
        store.commit_file_patches = vec![
            (format!("{HASH}|src/a.rs"), PATCH.into()),
            (format!("{HASH}|src/ui/b.rs"), PATCH.into()),
            (format!("{HASH}|Cargo.toml"), OTHER_PATCH.into()),
        ];
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);
    draw(vcx);

    // Fold the src folder, pick the file outside it, and search its diff.
    click(vcx, "commit-folder-src");
    assert!(vcx.debug_bounds("commit-file-0").is_none());
    click(vcx, "commit-file-2");
    click(vcx, "diff-find");
    vcx.simulate_input("version");
    draw(vcx);
    assert!(
        vcx.debug_bounds("diff-find-count").is_some(),
        "the find counter is live before expanding"
    );
    let collapsed_width = vcx
        .debug_bounds("commit-diff")
        .expect("the collapsed diff draws")
        .size
        .width;
    while net_rx.try_recv().is_ok() {}

    click(vcx, "diff-expand-toggle");
    assert!(
        vcx.debug_bounds("history-list").is_none(),
        "the commit list steps aside"
    );
    assert!(
        vcx.debug_bounds("commit-files").is_none(),
        "the file rail steps aside"
    );
    assert!(
        vcx.debug_bounds("detail-copy-sha").is_none(),
        "the commit head steps aside"
    );
    assert!(vcx.debug_bounds("commit-diff").is_some());
    assert!(
        vcx.debug_bounds("diff-find-count").is_some(),
        "the open find band stays with the same diff"
    );
    let expanded_width = vcx
        .debug_bounds("commit-diff")
        .expect("the expanded diff draws")
        .size
        .width;
    assert!(
        expanded_width > collapsed_width,
        "the diff takes the hidden rail's width: {expanded_width} vs {collapsed_width}"
    );

    // Escape returns the layout; the folded tree, selected file and find stay.
    vcx.simulate_keystrokes("escape");
    draw(vcx);
    assert!(vcx.debug_bounds("history-list").is_some());
    assert!(vcx.debug_bounds("detail-copy-sha").is_some());
    assert!(vcx.debug_bounds("commit-files").is_some());
    assert!(
        vcx.debug_bounds("commit-file-0").is_none(),
        "the fold survives"
    );
    assert!(vcx.debug_bounds("commit-file-2").is_some());
    assert!(
        vcx.debug_bounds("diff-find-count").is_some(),
        "the find term survives"
    );
    assert!(
        net_rx.try_recv().is_err(),
        "restoring the diff asks for no new patch"
    );

    // The focused icon takes Enter after a mouse toggle; leaving the tab then
    // collapses the expanded diff, and coming back is the normal layout again.
    vcx.simulate_keystrokes("enter");
    draw(vcx);
    assert!(
        vcx.debug_bounds("history-list").is_none(),
        "Enter on the focused icon expands the diff again"
    );
    vcx.update_entity(&store, |store, cx| {
        store.open_detail_tab(WorkspaceTab::Changes, cx);
    });
    draw(vcx);
    vcx.update_entity(&store, |store, cx| {
        store.open_detail_tab(WorkspaceTab::History, cx);
    });
    draw(vcx);
    assert!(vcx.debug_bounds("history-list").is_some());
    assert!(vcx.debug_bounds("commit-files").is_some());
}

/// The workbench's root press handler closes menus, never the expanded
/// History diff: clicking the diff body must keep it full-tab just like the
/// Changes tab does.
#[gpui_kit::gpui::test]
fn clicking_an_expanded_history_diff_keeps_it_expanded(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("focus-click");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "fix: keep the expanded history diff open".into(),
            author: Some("Probe Author".into()),
            date: chrono::Local::now(),
        }]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![changed_file(FILE, 1, 1)],
            body: None,
            stats_truncated: false,
        }));
    });

    let (_window, vcx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    draw(vcx);
    draw(vcx);
    assert!(vcx.debug_bounds("history-list").is_some());

    click(vcx, "diff-expand-toggle");
    assert!(
        vcx.debug_bounds("history-list").is_none(),
        "the History commit list steps aside"
    );
    let diff = vcx
        .debug_bounds("commit-diff")
        .expect("the expanded commit diff draws");
    vcx.simulate_click(diff.center(), Modifiers::default());
    draw(vcx);
    assert!(
        vcx.debug_bounds("history-list").is_none(),
        "a press inside the expanded History diff keeps it expanded"
    );
    assert!(vcx.debug_bounds("commit-diff").is_some());
}

/// The accessible text of one drawn control, read off the element tree.
fn label_text(vcx: &mut VisualTestContext, selector: &'static str) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    vcx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .find(|element| element.bounds() == bounds)
            .and_then(|element| element.label().or(element.value()).map(str::to_string))
            .unwrap_or_default()
    })
}

/// Arming Revert on one commit must not turn the next commit's Revert into an
/// immediate confirmation of the wrong hash.
#[gpui_kit::gpui::test]
fn arming_a_commit_verb_does_not_follow_to_the_next_commit(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("armed-verbs");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![
            GitCommitInfo {
                hash: HASH.into(),
                subject: "first: arm the verb".into(),
                author: Some("Probe Author".into()),
                date: chrono::Local::now(),
            },
            GitCommitInfo {
                hash: HASH_B.into(),
                subject: "second: keep it unarmed".into(),
                author: Some("Probe Author".into()),
                date: chrono::Local::now() - chrono::Duration::hours(1),
            },
        ]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![changed_file(FILE, 1, 1)],
            body: None,
            stats_truncated: false,
        }));
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);
    draw(vcx);
    while net_rx.try_recv().is_ok() {}
    click(vcx, "detail-revert");
    let mut armed_only = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git {
            action: GitAction::Revert(hash),
            ..
        } = command
        {
            armed_only.push(hash);
        }
    }
    assert!(
        armed_only.is_empty(),
        "one press on the first commit only arms it: {armed_only:?}"
    );

    // pick the other commit in the history list
    click(vcx, "commit-bbbbbbb");
    vcx.update_entity(&store, |store, cx| {
        store.commit_details = Some(Arc::new(GitCommitDetails {
            hash: HASH_B.into(),
            files: vec![changed_file(FILE, 1, 1)],
            body: None,
            stats_truncated: false,
        }));
        cx.notify();
    });
    draw(vcx);
    draw(vcx);
    while net_rx.try_recv().is_ok() {}

    assert!(
        vcx.debug_bounds("detail-revert").is_some(),
        "the next commit's Revert draws"
    );
    click(vcx, "detail-revert");
    let mut reverted = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git {
            action: GitAction::Revert(hash),
            ..
        } = command
        {
            reverted.push(hash);
        }
    }
    assert!(
        reverted.is_empty(),
        "one press on the new commit only arms it: {reverted:?}"
    );

    click(vcx, "detail-revert");
    let mut reverted = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git {
            action: GitAction::Revert(hash),
            ..
        } = command
        {
            reverted.push(hash);
        }
    }
    assert_eq!(
        reverted,
        vec![HASH_B.to_string()],
        "the second press reverts the commit whose confirm was armed"
    );
}

/// The shared diff pane's find works in History too: the commit's patch is
/// parsed for the counter and stepping, not only handed to the kit highlighter.
#[gpui_kit::gpui::test]
fn the_commit_diff_find_counts_its_matches(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let settings = scratch("find-history");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, Arc::new(SettingsService::at(settings)));
        store.replace_repos(vec![repo()]);
        store.select_repo("/probe/alpha", cx);
        store.set_history(vec![GitCommitInfo {
            hash: HASH.into(),
            subject: "fix: find in the commit diff".into(),
            author: Some("Probe Author".into()),
            date: chrono::Local::now(),
        }]);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    store.update(cx, |store, _| {
        store.commit_details = Some(Arc::new(GitCommitDetails {
            hash: HASH.into(),
            files: vec![changed_file(FILE, 1, 1)],
            body: None,
            stats_truncated: false,
        }));
        store.commit_file_patches = vec![(format!("{HASH}|{FILE}"), PATCH.into())];
    });

    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    draw(vcx);
    draw(vcx);
    assert!(
        vcx.debug_bounds("diff-text").is_some(),
        "the commit's patch draws"
    );
    assert!(
        vcx.debug_bounds("diff-open-editor").is_none(),
        "a historical commit has no worktree file to open in the editor"
    );

    click(vcx, "diff-find");
    vcx.simulate_input("let x");
    draw(vcx);
    assert_eq!(
        label_text(vcx, "diff-find-count"),
        "1 of 1",
        "the commit diff's find names the row its highlighter marks"
    );
}
