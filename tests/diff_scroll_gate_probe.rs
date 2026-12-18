//! The diff scroll gate: pushing past the bottom of a diff, after the wheel
//! has rested at the edge, fills a loading bar and turns over to the next
//! changed file in rail order. The bar names the target, a pause leaves a
//! partly filled bar in place, `n`/`p` take the same step from the focused
//! body, and the first/last file has no gate in the direction that has no
//! neighbour. Space in the Changes file list stages or unstages the cursor
//! row and moves to the next file.

use gpui::prelude::*;
use gpui::{
    Modifiers, Pixels, Point, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase,
    VisualTestContext, point, px,
};
use std::path::PathBuf;
use std::sync::Arc;
use warp_station::net::NetCommand;
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::changes::ChangesView;
use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::SettingsService;

const PATCH_ROWS: usize = 80;

fn scratch_service() -> Arc<SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-scroll-gate-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    Arc::new(SettingsService::at(path))
}

fn entry() -> RepoEntry {
    RepoEntry {
        name: "alpha".into(),
        folder_path: PathBuf::from("/probe/alpha"),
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
        github_pr_count: 0,
        github_issue_count: 0,
        azure_pull_count: 0,
        github_web_url: None,
        azure_work_item_count: 0,
    }
}

fn changed_file(path: &str) -> GitChangedFile {
    GitChangedFile {
        path: path.into(),
        status_code: "M".into(),
        additions: Some(1),
        deletions: Some(1),
    }
}

fn snapshot() -> GitChangeSnapshot {
    let a = changed_file("a.rs");
    let b = changed_file("b.rs");
    GitChangeSnapshot {
        status_files: vec![a.clone(), b.clone()],
        staged_files: Vec::new(),
        unstaged_files: vec![a, b],
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    }
}

/// A long valid-looking patch so the body has room to scroll.
fn patch(path: &str) -> String {
    let mut text = format!("--- a/{path}\n+++ b/{path}\n@@ -1,{PATCH_ROWS} +1,{PATCH_ROWS} @@\n");
    for index in 0..PATCH_ROWS {
        text.push_str(&format!(" context line {index} of {path}\n"));
    }
    text
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn inject(cx: &mut VisualTestContext, store: &gpui::Entity<Store>, path: &str) {
    let store = store.clone();
    let text = patch(path);
    cx.update(|_, cx| {
        store.update(cx, |store, _| {
            store.change_patch_result = Some((path.into(), false, text));
        });
    });
    draw(cx);
}

fn wheel(cx: &mut VisualTestContext, at: Point<Pixels>, dy: f32) {
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    draw(cx);
}

fn body_center(cx: &mut VisualTestContext) -> Point<Pixels> {
    cx.debug_bounds("changes-diff-body")
        .expect("the diff body draws")
        .center()
}

/// A gate fill is visible only while the bar is up.
fn gate_up(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("diff-scroll-gate").is_some()
}

/// The label the head shows for the file whose diff is drawn.
fn head_path(cx: &mut VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = cx
        .debug_bounds("changes-diff-path")
        .expect("the diff head draws its path");
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter(|element| element.bounds() == bounds)
            .find_map(|element| {
                element
                    .label()
                    .or(element.value())
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default()
    })
}

fn take_change_patch_request(
    cx: &mut VisualTestContext,
    rx: &async_channel::Receiver<NetCommand>,
) -> Option<(String, bool)> {
    let mut found = None;
    while let Ok(command) = rx.try_recv() {
        if let NetCommand::GetChangePatch { path, staged, .. } = command {
            found = Some((path, staged));
        }
    }
    cx.run_until_parked();
    found
}

#[gpui_kit::gpui::test]
fn continued_scroll_after_a_rest_turns_to_the_next_file(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot()));
        store
    });
    let view_store = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(cx);
    inject(cx, &view_store, "a.rs");
    assert_eq!(head_path(cx), "a.rs");
    while net_rx.try_recv().is_ok() {}

    // A flick that reaches the bottom and keeps delivering events does not
    // arm the gate: the events are too close together to count as a rest.
    let at = body_center(cx);
    for _ in 0..12 {
        wheel(cx, at, -400.);
    }
    assert!(
        !gate_up(cx),
        "a continuous scroll into the end never shows the bar"
    );

    // Resting at the end arms the next push. The first push shows the bar at
    // its partial fill, the second reaches the threshold and moves on.
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    wheel(cx, at, -80.);
    assert!(gate_up(cx), "the push after a rest shows the gate bar");
    let gate_bounds = cx.debug_bounds("diff-scroll-gate").expect("the gate draws");
    let body_bounds = cx
        .debug_bounds("changes-diff-body")
        .expect("the body draws");
    assert!(
        (gate_bounds.bottom() - body_bounds.bottom()).abs() < px(1.),
        "the next gate bar sits on the body's bottom edge: {gate_bounds:?} vs {body_bounds:?}"
    );
    let bar = cx
        .debug_bounds("diff-scroll-gate-bar")
        .expect("the loading bar draws");
    let fill = cx
        .debug_bounds("diff-scroll-gate-fill")
        .expect("the bar fill draws");
    assert!(
        fill.size.width > px(20.) && fill.size.width < bar.size.width,
        "the bar is partially filled: {fill:?} of {bar:?}"
    );

    wheel(cx, at, -100.);
    assert!(!gate_up(cx), "the bar leaves when the threshold turns over");
    assert_eq!(
        take_change_patch_request(cx, &net_rx),
        Some(("b.rs".into(), false)),
        "the turn-over selects the next file in rail order"
    );
    inject(cx, &view_store, "b.rs");
    assert_eq!(head_path(cx), "b.rs", "the diff now shows the next file");

    // At the last file there is no next neighbour: pushing past the end must
    // not show a bar that would go nowhere.
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    let at = body_center(cx);
    for _ in 0..6 {
        wheel(cx, at, -400.);
    }
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    let at = body_center(cx);
    wheel(cx, at, -100.);
    assert!(!gate_up(cx), "the last file has no next gate to fill");
}

#[gpui_kit::gpui::test]
fn a_pause_keeps_the_partly_filled_bar(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot()));
        store
    });
    let view_store = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(cx);
    inject(cx, &view_store, "a.rs");
    while net_rx.try_recv().is_ok() {}

    let at = body_center(cx);
    for _ in 0..12 {
        wheel(cx, at, -400.);
    }
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    wheel(cx, at, -80.);
    assert!(gate_up(cx), "the bar is up before the pause");

    // A pause leaves the partial fill alone: nothing moves while the wheel is
    // still, and the next push continues from where the bar stopped.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    draw(cx);
    assert!(gate_up(cx), "a pause keeps the partly filled bar");
    assert_eq!(gate_label(cx), "Next file: b.rs");
    assert!(
        take_change_patch_request(cx, &net_rx).is_none(),
        "a pause moves to no file"
    );

    wheel(cx, at, -100.);
    assert!(!gate_up(cx), "the push after the pause completes the fill");
    assert_eq!(
        take_change_patch_request(cx, &net_rx),
        Some(("b.rs".into(), false)),
        "the resumed push turns over to the next file"
    );
}

#[gpui_kit::gpui::test]
fn n_and_p_walk_the_files_from_the_focused_diff_body(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot()));
        store
    });
    let view_store = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(cx);
    inject(cx, &view_store, "a.rs");
    while net_rx.try_recv().is_ok() {}

    // Clicking the body focuses the diff pane, not the file list.
    let at = body_center(cx);
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
    cx.simulate_keystrokes("n");
    draw(cx);
    assert_eq!(
        take_change_patch_request(cx, &net_rx),
        Some(("b.rs".into(), false)),
        "n moves to the next changed file"
    );
    inject(cx, &view_store, "b.rs");
    assert_eq!(head_path(cx), "b.rs");

    cx.simulate_keystrokes("p");
    draw(cx);
    assert_eq!(
        head_path(cx),
        "a.rs",
        "p moves back to the previous changed file"
    );
    assert!(
        take_change_patch_request(cx, &net_rx).is_none(),
        "a file whose patch is already cached needs no new request"
    );
}

fn diff_controls_arm_plus() -> std::time::Duration {
    // One tick past the arm rest, so the timer's future is ready.
    std::time::Duration::from_millis(100)
}

/// The label the gate bar announces, so the probe can prove the bar names the
/// file the turn-over will land on.
fn gate_label(cx: &mut VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = cx
        .debug_bounds("diff-scroll-gate")
        .expect("the gate bar draws");
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter(|element| element.bounds() == bounds)
            .find_map(|element| {
                element
                    .label()
                    .or(element.value())
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default()
    })
}

#[gpui_kit::gpui::test]
fn scrolling_up_at_the_top_turns_to_the_previous_file(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot()));
        store
    });
    let view_store = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(cx);
    inject(cx, &view_store, "a.rs");
    inject(cx, &view_store, "b.rs");
    // Select b.rs through the keyboard so the diff is on the second file.
    let at = body_center(cx);
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
    cx.simulate_keystrokes("n");
    draw(cx);
    assert_eq!(head_path(cx), "b.rs");

    // At the top of b.rs: a push up reaches the edge and schedules the rest.
    let at = body_center(cx);
    wheel(cx, at, 50.);
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    wheel(cx, at, 80.);
    assert!(gate_up(cx), "the push up at the top shows the gate bar");
    let gate_bounds = cx.debug_bounds("diff-scroll-gate").expect("the gate draws");
    let body_bounds = cx
        .debug_bounds("changes-diff-body")
        .expect("the body draws");
    assert!(
        (gate_bounds.origin.y - body_bounds.origin.y).abs() < px(1.),
        "the previous gate bar sits on the body's top edge: {gate_bounds:?} vs {body_bounds:?}"
    );
    assert_eq!(
        gate_label(cx),
        "Previous file: a.rs",
        "the bar names the previous file"
    );

    wheel(cx, at, 100.);
    draw(cx);
    assert_eq!(
        head_path(cx),
        "a.rs",
        "the top gate turns over to the previous file"
    );
}

#[gpui_kit::gpui::test]
fn the_wrapped_body_gates_like_the_unwrapped_one(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot()));
        store
    });
    let view_store = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(cx);
    inject(cx, &view_store, "a.rs");
    while net_rx.try_recv().is_ok() {}

    // Switch the body to its wrapped list before scrolling.
    let wrap = cx
        .debug_bounds("diff-wrap-toggle")
        .expect("the wrap toggle draws");
    cx.simulate_click(wrap.center(), Modifiers::default());
    draw(cx);
    assert!(
        cx.debug_bounds("diff-wrap-body").is_some(),
        "the body now draws as the wrapped list"
    );

    let at = body_center(cx);
    for _ in 0..12 {
        wheel(cx, at, -400.);
    }
    assert!(
        !gate_up(cx),
        "a continuous wrapped scroll does not show the bar"
    );
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    wheel(cx, at, -80.);
    assert!(gate_up(cx), "the wrapped body shows the gate after a rest");
    assert_eq!(
        gate_label(cx),
        "Next file: b.rs",
        "the wrapped gate names the next file"
    );
    wheel(cx, at, -100.);
    draw(cx);
    assert_eq!(
        take_change_patch_request(cx, &net_rx),
        Some(("b.rs".into(), false)),
        "the wrapped body turns over to the next file"
    );
}

// ---- the pull request's Files tab -----------------------------------------

use gpui::{AppContext, Entity, Render, Window, div};
use std::rc::Rc;
use warp_station::store::OpenPull;
use warp_station::ui::pull_request::PullRequestView;
use warp_station_core::github::{GitHubCommit, GitHubFilePatch, GitHubItem, GitHubPull};
use warpui_kit_core::pane_nav;

struct PullHost {
    view: Entity<PullRequestView>,
}

impl Render for PullHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().child(self.view.clone())
    }
}

fn github_patch(path: &str) -> String {
    github_patch_rows(path, PATCH_ROWS)
}

fn github_patch_rows(path: &str, rows: usize) -> String {
    let mut text = format!("--- a/{path}\n+++ b/{path}\n@@ -1,{rows} +1,{rows} @@\n");
    for index in 0..rows {
        text.push_str(&format!(" context line {index} of {path}\n"));
    }
    text
}

#[gpui_kit::gpui::test]
fn pull_request_files_gate_and_keys_walk_the_rail_order(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let files = vec![
        GitHubFilePatch {
            path: "src/a.rs".into(),
            status: "M".into(),
            additions: 1,
            deletions: 1,
            patch: github_patch("src/a.rs"),
        },
        GitHubFilePatch {
            path: "src/b.rs".into(),
            status: "M".into(),
            additions: 1,
            deletions: 1,
            patch: github_patch("src/b.rs"),
        },
    ];
    let commit = GitHubCommit {
        oid: "cafe1234".into(),
        headline: "Gate the PR diff".into(),
        author: Some("Probe".into()),
        committed_at: None,
    };
    store.update(cx, |store, cx| {
        store.open_pull = Some(Arc::new(OpenPull {
            folder: "/probe/alpha".into(),
            item: GitHubItem {
                number: 7,
                title: "Gate".into(),
                is_pull_request: true,
                ..Default::default()
            },
            pull: Some(GitHubPull {
                number: 7,
                files: files.clone(),
                commits: vec![commit.clone()],
                ..Default::default()
            }),
            failed: false,
            merging: false,
            merge_armed: false,
        }));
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
    let (host, cx) = cx.add_window_view(move |window, cx| {
        let view = cx
            .new(|cx| PullRequestView::new(handle, Rc::new(pane_nav::PaneNav::new()), window, cx));
        PullHost { view }
    });
    let view = cx.read_entity(&host, |host, _| host.view.clone());
    draw(cx);
    let tab = cx
        .debug_bounds("pull-tab-files")
        .expect("the Files tab draws");
    cx.simulate_click(tab.center(), Modifiers::default());
    draw(cx);
    assert!(
        cx.debug_bounds("pull-diff-src/a.rs").is_some(),
        "the first file's diff draws"
    );

    let at = cx
        .debug_bounds("diff-y-scroll")
        .expect("the diff body draws")
        .center();
    for _ in 0..12 {
        wheel(cx, at, -400.);
    }
    assert!(
        !gate_up(cx),
        "a continuous pull diff scroll does not show the bar"
    );
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    wheel(cx, at, -80.);
    assert!(gate_up(cx), "the pull diff shows the gate after a rest");
    assert_eq!(gate_label(cx), "Next file: src/b.rs");
    wheel(cx, at, -100.);
    draw(cx);
    assert!(
        cx.debug_bounds("pull-diff-src/b.rs").is_some(),
        "the gate moves the pull request to the next file"
    );

    // The focused diff body walks the same order with the keys.
    let at = cx
        .debug_bounds("diff-y-scroll")
        .expect("the next file's body draws")
        .center();
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
    cx.simulate_keystrokes("p");
    draw(cx);
    assert!(
        cx.debug_bounds("pull-diff-src/a.rs").is_some(),
        "p walks the pull request back to the previous file"
    );
    cx.simulate_keystrokes("n");
    draw(cx);
    assert!(
        cx.debug_bounds("pull-diff-src/b.rs").is_some(),
        "n walks the pull request forward again"
    );
    let _ = view;
}

// ---- the History commit detail --------------------------------------------

fn head_path_of(cx: &mut VisualTestContext, selector: &'static str) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} draws"));
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter(|element| element.bounds() == bounds)
            .find_map(|element| {
                element
                    .label()
                    .or(element.value())
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default()
    })
}

#[gpui_kit::gpui::test]
fn commit_detail_gate_walks_the_commit_files(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|path| path.join(".git").exists())
        .expect("probe repo is a git checkout")
        .to_path_buf();
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        let mut repo = entry();
        repo.name = "probe-repo".into();
        repo.folder_path = here.clone();
        store.replace_repos(vec![repo]);
        store.select_repo(&here.to_string_lossy(), cx);
        store.open_detail_tab(WorkspaceTab::History, cx);
        store.set_changes(warp_station_core::git::read::change_snapshot(&here));
        store.changes_loaded_for = Some(here.to_string_lossy().to_string());
        store.set_history(
            warp_station_core::git::read::history_commits(&here, 30).unwrap_or_default(),
        );
        store.set_tree_view(false);
        store
    });
    let head_hash = cx.read_entity(&store, |s, _| {
        s.history()
            .first()
            .map(|c| c.hash.clone())
            .unwrap_or_default()
    });
    let details = warp_station_core::git::read::commit_details(&here, &head_hash)
        .expect("the newest commit's details");
    assert!(details.files.len() >= 2, "the probe commit has two files");
    let first = details.files[0].path.clone();
    let second = details.files[1].path.clone();
    let patches = vec![
        (format!("{}|{}", details.hash, first), patch(&first)),
        (format!("{}|{}", details.hash, second), patch(&second)),
    ];
    let (view_handle, cx) =
        cx.add_window_view(|window, cx| ChangesView::new(store.clone(), window, cx));
    cx.run_until_parked();
    view_handle.update(cx, |view, cx| view.drill_commit(&head_hash, cx));
    store.update(cx, |s, _| {
        s.commit_details = Some(Arc::new(details.clone()))
    });
    store.update(cx, |s, _| s.commit_file_patches = patches);
    draw(cx);
    draw(cx);
    assert_eq!(head_path_of(cx, "commit-diff-path"), first);

    let at = cx
        .debug_bounds("commit-diff-body")
        .expect("the commit diff body draws")
        .center();
    for _ in 0..12 {
        wheel(cx, at, -400.);
    }
    assert!(
        !gate_up(cx),
        "a continuous commit diff scroll does not show the bar"
    );
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    wheel(cx, at, -80.);
    assert!(gate_up(cx), "the commit diff shows the gate after a rest");
    assert_eq!(gate_label(cx), format!("Next file: {second}"));
    wheel(cx, at, -100.);
    draw(cx);
    assert_eq!(
        head_path_of(cx, "commit-diff-path"),
        second,
        "the commit gate moves to the next file of the commit"
    );

    // `n`/`p` walk the commit's files from the focused body.
    let at = cx
        .debug_bounds("commit-diff-body")
        .expect("the next file's body draws")
        .center();
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
    cx.simulate_keystrokes("p");
    draw(cx);
    assert_eq!(
        head_path_of(cx, "commit-diff-path"),
        first,
        "p walks the commit back to the previous file"
    );
    cx.simulate_keystrokes("n");
    draw(cx);
    assert_eq!(
        head_path_of(cx, "commit-diff-path"),
        second,
        "n walks the commit forward again"
    );
}

#[gpui_kit::gpui::test]
fn pull_request_commit_files_gate_and_keys_walk_the_commit(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let files = vec![
        GitHubFilePatch {
            path: "src/a.rs".into(),
            status: "M".into(),
            additions: 1,
            deletions: 1,
            patch: github_patch_rows("src/a.rs", 200),
        },
        GitHubFilePatch {
            path: "src/b.rs".into(),
            status: "M".into(),
            additions: 1,
            deletions: 1,
            patch: github_patch_rows("src/b.rs", 200),
        },
    ];
    let commit = GitHubCommit {
        oid: "cafe1234".into(),
        headline: "Gate the commit diff".into(),
        author: Some("Probe".into()),
        committed_at: None,
    };
    store.update(cx, |store, cx| {
        store.open_pull = Some(Arc::new(OpenPull {
            folder: "/probe/alpha".into(),
            item: GitHubItem {
                number: 7,
                title: "Gate".into(),
                is_pull_request: true,
                ..Default::default()
            },
            pull: Some(GitHubPull {
                number: 7,
                commits: vec![commit.clone()],
                ..Default::default()
            }),
            failed: false,
            merging: false,
            merge_armed: false,
        }));
        store.pull_commit_files.insert(
            ("/probe/alpha".into(), commit.oid.clone()),
            Some(files.clone()),
        );
        cx.notify();
    });
    let handle = store.clone();
    let (host, cx) = cx.add_window_view(move |window, cx| {
        let view = cx
            .new(|cx| PullRequestView::new(handle, Rc::new(pane_nav::PaneNav::new()), window, cx));
        PullHost { view }
    });
    let _view = cx.read_entity(&host, |host, _| host.view.clone());
    draw(cx);
    let tab = cx
        .debug_bounds("pull-tab-commits")
        .expect("the Commits tab draws");
    cx.simulate_click(tab.center(), Modifiers::default());
    draw(cx);
    assert!(
        cx.debug_bounds("pull-commit-diff-src/a.rs").is_some(),
        "the commit's first file diff draws"
    );

    let at = cx
        .debug_bounds("diff-y-scroll")
        .expect("the commit diff body draws")
        .center();
    for _ in 0..12 {
        wheel(cx, at, -400.);
    }
    assert!(
        !gate_up(cx),
        "a continuous commit scroll does not show the bar"
    );
    cx.executor().advance_clock(diff_controls_arm_plus());
    cx.run_until_parked();
    wheel(cx, at, -80.);
    assert!(gate_up(cx), "the commit diff shows the gate after a rest");
    assert_eq!(gate_label(cx), "Next file: src/b.rs");
    wheel(cx, at, -100.);
    draw(cx);
    assert!(
        cx.debug_bounds("pull-commit-diff-src/b.rs").is_some(),
        "the gate moves the commit to its next file"
    );

    let at = cx
        .debug_bounds("diff-y-scroll")
        .expect("the next file's body draws")
        .center();
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
    cx.simulate_keystrokes("p");
    draw(cx);
    assert!(
        cx.debug_bounds("pull-commit-diff-src/a.rs").is_some(),
        "p walks the commit back to the previous file"
    );
    cx.simulate_keystrokes("n");
    draw(cx);
    assert!(
        cx.debug_bounds("pull-commit-diff-src/b.rs").is_some(),
        "n walks the commit forward again"
    );
}

#[gpui_kit::gpui::test]
fn space_stages_a_file_and_moves_to_the_next_file(cx: &mut TestAppContext) {
    use warp_station::net::GitAction;
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        let files = vec![
            changed_file("a.rs"),
            changed_file("b.rs"),
            changed_file("c.rs"),
        ];
        store.set_changes(Some(GitChangeSnapshot {
            status_files: files.clone(),
            staged_files: Vec::new(),
            unstaged_files: files,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store
    });
    let view_store = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(cx);
    let row = cx
        .debug_bounds("u-a.rs")
        .expect("the first file row draws")
        .center();
    cx.simulate_click(row, Modifiers::default());
    draw(cx);
    assert_eq!(head_path(cx), "a.rs");
    while net_rx.try_recv().is_ok() {}

    cx.simulate_keystrokes("space");
    draw(cx);
    let mut staged = Vec::new();
    let mut patch_request = None;
    while let Ok(command) = net_rx.try_recv() {
        match command {
            NetCommand::Git {
                action: GitAction::Stage(path),
                ..
            } => staged.push(path),
            NetCommand::GetChangePatch { path, staged, .. } => {
                patch_request = Some((path, staged));
            }
            _ => {}
        }
    }
    assert_eq!(staged, ["a.rs"], "Space stages the cursor file");
    assert_eq!(head_path(cx), "b.rs", "Space moves to the next file");
    assert_eq!(
        patch_request,
        Some(("b.rs".into(), false)),
        "the next file's patch loads"
    );

    // The snapshot the action produces moves a.rs to staged; the cursor and
    // the diff stay on the next file.
    let staged_a = changed_file("a.rs");
    let unstaged = vec![changed_file("b.rs"), changed_file("c.rs")];
    view_store.update(cx, |store, cx| {
        store.set_changes(Some(GitChangeSnapshot {
            status_files: vec![staged_a.clone(), unstaged[0].clone(), unstaged[1].clone()],
            staged_files: vec![staged_a],
            unstaged_files: unstaged,
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        cx.notify();
    });
    draw(cx);
    assert_eq!(
        head_path(cx),
        "b.rs",
        "the selection stays on the next file after the snapshot"
    );
    while net_rx.try_recv().is_ok() {}

    cx.simulate_keystrokes("space");
    draw(cx);
    let mut staged = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Git {
            action: GitAction::Stage(path),
            ..
        } = command
        {
            staged.push(path);
        }
    }
    assert_eq!(
        staged,
        ["b.rs"],
        "the cursor is on the next file for the next Space"
    );
    assert_eq!(head_path(cx), "c.rs", "the second Space moves on to c.rs");
}
