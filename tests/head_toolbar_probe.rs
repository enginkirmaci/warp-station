//! The detail head's branch shelf: the branch selector, the git verbs and the
//! remote link live in the head on every tab, below the identity row and above
//! the tab strip. The Stash verb reaches its sheet from another tab, and the
//! picker's popup and row menu open over the head there too.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::net::NetCommand;
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::model::{GitBranchKind, GitBranchRef};
use warp_station_core::repo_store::RepoEntry;

fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home = std::env::temp_dir().join(format!(
            "warp-station-head-toolbar-probe-{}",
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
        "warp-station-probe-head-toolbar-{name}-{}-{seq}.json",
        std::process::id()
    ))
}

fn entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: PathBuf::from(path),
        solution_path: None,
        tags: Vec::new(),
        git_branch_name: Some("main".into()),
        git_modified_count: 3,
        git_to_push_count: 2,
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
        github_web_url: Some("https://github.com/o/alpha".into()),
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

fn right_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    let at = bounds.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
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

fn with_branches(store: &gpui::Entity<Store>, cx: &mut gpui::VisualTestContext) {
    cx.update_entity(store, |s: &mut Store, _| {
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
}

/// The picker, the verbs and the remote link sit on one shelf row between the
/// identity row and the tab strip, whichever tab is open.
#[gpui::test]
fn the_branch_shelf_keeps_its_verbs_in_the_head_on_every_tab(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "every-tab", vec![entry("alpha", "/probe/alpha")]);
    cx.update_entity(&store, |s, _| {
        s.update_settings(|settings| settings.repos.enable_github = true);
    });
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |s, cx| {
        s.select_repo("/probe/alpha", cx);
    });
    draw(cx);

    let pane = cx.debug_bounds("repos-detail").expect("the detail pane");
    let tabs = cx.read_entity(&store, |s, _| s.detail_tabs());
    assert!(tabs.contains(&WorkspaceTab::Overview));
    assert!(tabs.contains(&WorkspaceTab::Changes));
    for tab in tabs {
        cx.update_entity(&store, |s, cx| {
            s.open_detail_tab(tab, cx);
        });
        draw(cx);

        let identity = cx
            .debug_bounds("insp-title-copy")
            .expect("the identity title");
        let branch = cx
            .debug_bounds("branch-button")
            .unwrap_or_else(|| panic!("{tab:?}: the branch selector renders in the head"));
        let fetch = cx
            .debug_bounds("rail-Fetch")
            .unwrap_or_else(|| panic!("{tab:?}: Fetch renders in the head"));
        let push = cx
            .debug_bounds("rail-Push")
            .unwrap_or_else(|| panic!("{tab:?}: Push renders in the head"));
        let stash = cx
            .debug_bounds("rail-Stash")
            .unwrap_or_else(|| panic!("{tab:?}: Stash renders in the head"));
        let link = cx
            .debug_bounds("detail-open-github")
            .unwrap_or_else(|| panic!("{tab:?}: Open on GitHub renders on the shelf"));
        let strip = cx
            .debug_bounds("detail-tab-changes")
            .expect("the tab strip renders");

        assert!(
            branch.origin.y >= identity.bottom(),
            "{tab:?}: the branch selector sits on the shelf below the identity row"
        );
        assert!(
            (branch.center().y - fetch.center().y).abs() <= gpui::px(2.),
            "{tab:?}: the selector and Fetch share the shelf row"
        );
        assert!(
            (push.center().y - fetch.center().y).abs() <= gpui::px(2.),
            "{tab:?}: Push shares the shelf row"
        );
        assert!(
            (stash.center().y - fetch.center().y).abs() <= gpui::px(2.),
            "{tab:?}: Stash shares the shelf row"
        );
        assert!(
            (link.center().y - fetch.center().y).abs() <= gpui::px(2.),
            "{tab:?}: the remote link sits at the shelf's right end"
        );
        assert!(
            link.origin.x > stash.right(),
            "{tab:?}: the remote link follows the verbs"
        );
        assert!(
            pane.right() - link.right() <= gpui::px(28.),
            "{tab:?}: the host mark is the rightmost thing on the shelf ({} vs pane {})",
            link.right(),
            pane.right()
        );
        assert!(
            strip.origin.y >= fetch.bottom() && strip.origin.y >= branch.bottom(),
            "{tab:?}: the tab strip sits below the shelf"
        );
    }
}

/// Stash is a Changes mode: from another tab its press selects Changes and
/// opens the sheet there.
#[gpui::test]
fn stash_from_another_tab_opens_changes_and_the_sheet(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "stash", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |s, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(WorkspaceTab::Overview, cx);
    });
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.active_detail_tab()),
        WorkspaceTab::Overview
    );

    click(cx, "rail-Stash");

    assert_eq!(
        cx.read_entity(&store, |s, _| s.active_detail_tab()),
        WorkspaceTab::Changes,
        "the Stash press selects the Changes tab"
    );
    assert!(
        cx.debug_bounds("stash-sheet").is_some(),
        "and opens the sheet there"
    );
}

/// The picker's popup opens from the head on another tab without moving the
/// shelf, and its row menu rides the pane root so right-click still works.
#[gpui::test]
fn the_branch_picker_and_row_menu_work_from_another_tab(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "picker", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |s, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(WorkspaceTab::Overview, cx);
    });
    with_branches(&store, cx);
    draw(cx);

    let fetch_before = cx.debug_bounds("rail-Fetch").expect("Fetch renders");
    click(cx, "branch-button");
    assert!(
        cx.debug_bounds("branch-menu").is_some(),
        "the branch popup opens from the head"
    );
    let fetch_after = cx.debug_bounds("rail-Fetch").expect("Fetch stays");
    assert_eq!(
        fetch_before.origin, fetch_after.origin,
        "opening the popup overlays the shelf and never reflows it"
    );

    right_click(cx, "branch-row-main");
    assert!(
        cx.debug_bounds("branch-menu-catcher").is_some(),
        "the row menu is mounted at the pane root"
    );
    click(cx, "branch-menu-catcher");
    assert!(
        cx.debug_bounds("branch-menu").is_none(),
        "closing the row menu closes the dropdown with it"
    );
}

/// The shelf keeps its words at a normal pane width and drops them to icons on
/// a stacked pane, so the row never pushes a verb past the edge.
#[gpui::test]
fn the_shelf_compacts_on_a_stacked_pane(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "compact", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    cx.simulate_resize(gpui::size(gpui::px(1600.), gpui::px(900.)));
    cx.update_entity(&store, |s, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(WorkspaceTab::Overview, cx);
    });
    draw(cx);

    let wide_branch = cx.debug_bounds("branch-button").expect("branch selector");
    let wide_fetch = cx.debug_bounds("rail-Fetch").expect("Fetch");
    assert!(
        wide_branch.size.width > gpui::px(200.),
        "a wide pane gives the selector its full width"
    );
    assert!(
        wide_fetch.size.width > gpui::px(60.),
        "a wide pane keeps the verb's word"
    );

    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(760.)));
    draw(cx);
    let narrow_branch = cx.debug_bounds("branch-button").expect("branch selector");
    let narrow_fetch = cx.debug_bounds("rail-Fetch").expect("Fetch");
    assert!(
        narrow_branch.size.width < wide_branch.size.width,
        "a stacked pane narrows the selector"
    );
    assert!(
        narrow_fetch.size.width < wide_fetch.size.width,
        "a stacked pane drops the verb's word"
    );
    assert!(
        cx.debug_bounds("rail-Fetch").is_some()
            && cx.debug_bounds("rail-Push").is_some()
            && cx.debug_bounds("rail-Stash").is_some(),
        "the verbs stay visible, only their words drop"
    );
}
