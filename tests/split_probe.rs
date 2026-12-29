//! The split main screen's detail rail must dispatch, not just draw: the star
//! toggles the repo's favourite flag and the sync verbs reach the net thread.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::net::{GitAction, MergeActionKind, NetCommand, UiEvent};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::merge::MergePage;
use warp_station::ui::window::MainWindow;
use warp_station_core::git::merge::{MergeOperation, MergeSession};
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::RepoSortMode;

mod common;

/// A scratch HOME for the whole probe binary: the suite's app registry and any
/// other per-user file the window reads resolve there, never the developer's
/// `~/.warp`.
fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home =
            std::env::temp_dir().join(format!("warp-station-split-probe-{}", std::process::id()));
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
        github_web_url: None,
        azure_work_item_count: 0,
    }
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

fn find_counter(cx: &mut gpui::VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = cx
        .debug_bounds("diff-find-count")
        .expect("the find counter draws while a term is live");
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .find(|element| element.bounds() == bounds)
            .and_then(|element| element.label().or(element.value()).map(str::to_string))
            .unwrap_or_default()
    })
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

/// A double click: the platform's second press and release carry
/// `click_count: 2`, so both clicks reach the row.
fn double_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    let center = bounds.center();
    for click_count in 1..=2 {
        cx.simulate_event(gpui::MouseDownEvent {
            position: center,
            modifiers: gpui::Modifiers::default(),
            button: gpui::MouseButton::Left,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: center,
            modifiers: gpui::Modifiers::default(),
            button: gpui::MouseButton::Left,
            click_count,
        });
        draw(cx);
    }
}

fn middle_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    let center = bounds.center();
    cx.simulate_mouse_down(
        center,
        gpui::MouseButton::Middle,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        center,
        gpui::MouseButton::Middle,
        gpui::Modifiers::default(),
    );
    draw(cx);
}

fn selected(store: &gpui::Entity<Store>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    cx.read_entity(store, |s, _| s.selected_repo.clone())
}

/// A store on scratch settings: what a probe saves must not reach the
/// developer's file, and what it reads must not depend on it.
///
/// The file belongs to this probe alone: one scratch path per test thread and
/// name. Ten probes here shared one name-keyed file, and a sibling's synchronous
/// save (an opened repo tab, the selected row) could land between this helper's
/// reset and the store's load. The store then came back on that sibling's tab,
/// so the list pane was already out of the way on the first draw — the CI flake
/// at the first `repos-list-pane` assertion. Reopening the same file on purpose
/// (a restart probe) still works: [`scratch_path`] hands out one path per name
/// per test thread.
fn scratch_path(name: &str) -> PathBuf {
    scratch_home();
    thread_local! {
        static PATHS: std::cell::RefCell<std::collections::HashMap<String, PathBuf>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    PATHS.with(|paths| {
        paths
            .borrow_mut()
            .entry(name.to_string())
            .or_insert_with(|| {
                use std::sync::atomic::{AtomicU64, Ordering};
                static SEQ: AtomicU64 = AtomicU64::new(0);
                let seq = SEQ.fetch_add(1, Ordering::SeqCst);
                std::env::temp_dir().join(format!(
                    "warp-station-probe-split-{name}-{}-{seq}.json",
                    std::process::id()
                ))
            })
            .clone()
    })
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

/// A store on a settings file a previous window wrote: the restart half of a
/// persistence probe. The channel stays open for the whole probe.
fn reopened_store(
    cx: &mut TestAppContext,
    path: &std::path::Path,
    repos: Vec<RepoEntry>,
) -> gpui::Entity<Store> {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                path.to_path_buf(),
            )),
        );
        store.group_by_root = false;
        store.replace_repos(repos);
        store
    });
    std::mem::forget(net_rx);
    store
}

/// Two folder groups, for the probes that drive the bands.
fn grouped_store(cx: &mut TestAppContext, name: &str) -> gpui::Entity<Store> {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = scratch_path(name);
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"repo_scan_folders":["/roots/a","/second/b"],"group_repos_by_root":true}}"#,
    )
    .expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
        );
        store.replace_repos(vec![
            entry("alpha", "/roots/a/alpha"),
            entry("beta", "/roots/a/beta"),
            entry("gamma", "/second/b/gamma"),
        ]);
        store
    })
}

/// Scratch settings for one probe, keyed by the test's name, the pid and a
/// per-call counter so parallel probes never share a file. Arrangement state
/// (selection, open tabs, the archive toggle) persists now, so an unisolated
/// store would read the developer's live arrangement — the first-row probe
/// flaked on exactly that — and write test choices into the real
/// ~/.warp/settings.json.
fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    scratch_home();
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-split-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

/// The projected repo rows, top to bottom.
fn row_names(store: &gpui::Entity<Store>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    cx.read_entity(store, |s, _| {
        s.projected
            .iter()
            .filter_map(|row| row.repo_index())
            .map(|ix| s.repos[ix].name.clone())
            .collect()
    })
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

fn scan_folders(store: &gpui::Entity<Store>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    cx.read_entity(store, |s, _| s.settings().repos.repo_scan_folders)
        .unwrap_or_default()
}

fn load_changes_folders(net_rx: &async_channel::Receiver<NetCommand>) -> Vec<String> {
    let mut folders = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::LoadChanges { folder } = command {
            folders.push(folder.to_string_lossy().to_string());
        }
    }
    folders
}

#[gpui::test]
fn rail_star_toggles_the_favourite(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-rail_star_toggles_the_favourite"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    let star = cx.debug_bounds("insp-star").expect("the rail star renders");
    cx.simulate_click(star.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "clicking the rail star adds the favourites tag"
    );

    // and the same control takes it back off
    draw(cx);
    let star = cx.debug_bounds("insp-star").expect("the rail star renders");
    cx.simulate_click(star.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(
        !cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "a second click removes it again"
    );
}

#[gpui::test]
fn rail_sync_verbs_reach_the_net_thread(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-rail_sync_verbs_reach_the_net_thread"),
        );
        store.group_by_root = false;
        // both directions waiting, so both Needs-you verbs render
        let mut repo = entry("alpha", "/probe/alpha");
        repo.git_to_pull_count = 2;
        store.replace_repos(vec![repo]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    for (selector, expected) in [
        ("insp-pull", GitAction::Pull),
        ("insp-push", GitAction::Push),
    ] {
        // the previous verb's job is over: one git action runs per repo
        cx.update_entity(&store, |s: &mut Store, cx| {
            s.git_jobs.clear();
            cx.notify();
        });
        draw(cx);
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} renders"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        cx.run_until_parked();

        let mut seen = false;
        while let Ok(command) = net_rx.try_recv() {
            if let NetCommand::Git { action, .. } = command
                && std::mem::discriminant(&action) == std::mem::discriminant(&expected)
            {
                seen = true;
            }
        }
        assert!(seen, "{selector} dispatches its git action");
        draw(cx);
    }
}

#[gpui::test]
fn keymap_steps_rows_and_favorites(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-keymap_steps_rows_and_favorites"),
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

    // the first row starts selected, so the first ↓ lands on the second
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone())
            .as_deref(),
        Some("/probe/beta"),
        "↓ steps to the next row"
    );

    draw(cx);
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone())
            .as_deref(),
        Some("/probe/alpha"),
        "↑ steps back"
    );

    draw(cx);
    cx.simulate_keystrokes("alt-f");
    cx.run_until_parked();
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "S favorites the focused row"
    );
}

#[gpui::test]
fn commit_key_opens_the_changes_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-commit_key_opens_the_changes_tab"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    assert!(
        cx.debug_bounds("detail-tab-changes-panel").is_none(),
        "Overview comes first"
    );
    cx.simulate_keystrokes("alt-c");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("detail-tab-changes-panel").is_some(),
        "C opens the Changes tab"
    );
}

#[gpui::test]
fn rail_menu_opens_and_the_tag_chip_switches_to_an_editor(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-rail_menu_opens_and_the_tag_chip_switches_to_an_editor"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    // "+ tag" swaps the chip for the inline editor
    assert!(
        cx.debug_bounds("insp-add-tag").is_some(),
        "the add-tag chip renders"
    );
    let chip = cx
        .debug_bounds("insp-add-tag")
        .expect("the add-tag chip renders");
    cx.simulate_click(chip.center(), gpui::Modifiers::default());
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("insp-add-tag").is_none(),
        "the chip is replaced by the tag editor"
    );

    // the "⋯" menu lists the repo verbs, over the rail rather than in it
    assert!(
        cx.debug_bounds("insp-repo-menu").is_none(),
        "the menu starts closed"
    );
    let primary = cx
        .debug_bounds("insp-primary")
        .expect("the primary action renders");
    let more = cx
        .debug_bounds("insp-more")
        .expect("the more button renders");
    cx.simulate_click(more.center(), gpui::Modifiers::default());
    draw(cx);
    assert!(
        cx.debug_bounds("insp-repo-menu").is_some(),
        "the ⋯ button opens the repo menu"
    );
    assert_eq!(
        cx.debug_bounds("insp-primary").map(|bounds| bounds.origin),
        Some(primary.origin),
        "opening the menu never reflows the rail"
    );

    // "Archive" tags the repo, which drops it from the live list
    let archive = cx
        .debug_bounds("insp-menu-archive")
        .expect("the archive row renders");
    cx.simulate_click(archive.center(), gpui::Modifiers::default());
    draw(cx);
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].is_archived()),
        "the menu's Archive row tags the repo"
    );
}

#[gpui::test]
fn scope_segments_filter_the_projected_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-scope_segments_filter_the_projected_list"),
        );
        store.group_by_root = false;
        let mut clean = entry("beta", "/probe/beta");
        clean.git_modified_count = 0;
        clean.git_to_push_count = 0;
        store.replace_repos(vec![entry("alpha", "/probe/alpha"), clean]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    let rows = |cx: &mut gpui::VisualTestContext| cx.read_entity(&store, |s, _| s.projected.len());
    assert_eq!(rows(cx), 2, "both rows projected at the start");

    let attention = cx
        .debug_bounds("scope-attention")
        .expect("the needs-attention segment renders");
    cx.simulate_click(attention.center(), gpui::Modifiers::default());
    draw(cx);
    assert_eq!(
        rows(cx),
        1,
        "Needs attention keeps only the repo with work waiting"
    );

    let all = cx
        .debug_bounds("scope-all")
        .expect("the All segment renders");
    cx.simulate_click(all.center(), gpui::Modifiers::default());
    draw(cx);
    assert_eq!(rows(cx), 2, "All clears the scope again");
}

#[gpui::test]
fn tag_editor_commits_on_enter(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store =
            Store::with_settings(net_tx, scratch_service("split-tag_editor_commits_on_enter"));
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    let chip = cx
        .debug_bounds("insp-add-tag")
        .expect("the add-tag chip renders");
    cx.simulate_click(chip.center(), gpui::Modifiers::default());
    draw(cx);
    draw(cx);

    cx.simulate_keystrokes("fresh");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.read_entity(&store, |s, _| s.repos[0]
            .tags
            .iter()
            .any(|t| t.eq_ignore_ascii_case("fresh"))),
        "typing a tag and pressing Enter writes it"
    );
}

#[gpui::test]
fn rail_file_rows_render_from_a_snapshot(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-rail_file_rows_render_from_a_snapshot"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.set_changes(Some(warp_station_core::model::GitChangeSnapshot {
            status_files: vec![warp_station_core::model::GitChangedFile {
                path: "src/main.rs".into(),
                status_code: "M".into(),
                additions: Some(3),
                deletions: Some(1),
            }],
            staged_files: Vec::new(),
            unstaged_files: Vec::new(),
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store.selected_repo = Some("/probe/alpha".into());
        store.changes_loaded_for = Some("/probe/alpha".into());
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    assert!(
        cx.debug_bounds("insp-uncommitted").is_some(),
        "the uncommitted row renders from the snapshot's counts"
    );
    assert!(
        cx.debug_bounds("insp-commit").is_some(),
        "and its Review link is there to open Changes"
    );
}

#[gpui::test]
fn rail_issue_rows_render_from_a_github_snapshot(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-rail_issue_rows_render_from_a_github_snapshot"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        let snapshot = warp_station_core::github::GitHubSnapshot {
            available: true,
            issues: vec![warp_station_core::github::GitHubItem {
                number: 482,
                title: "Agent stream drops on reconnect".into(),
                url: "https://example.invalid/482".into(),
                author: None,
                labels: Vec::new(),
                is_draft: false,
                review_decision: None,
                state: None,
                updated_at: None,
                created_at: None,
                comments: 0,
                head_ref_name: None,
                base_ref_name: None,
                is_pull_request: false,
            }],
            // the snapshot's other fields default: no PRs, no URL
            ..Default::default()
        };
        store
            .github_by_folder
            .insert("/probe/alpha".to_string(), std::sync::Arc::new(snapshot));
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    assert!(
        cx.debug_bounds("insp-issue-482").is_some(),
        "the issue row renders from the GitHub snapshot"
    );
}

/// The press-again-to-close toggle belongs to the old table's bar. Here the
/// rail stays open, so pressing the selected row must leave it selected, not
/// drop the rail back to the first row.
#[gpui::test]
fn pressing_the_selected_row_keeps_it_selected(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-pressing_the_selected_row_keeps_it_selected"),
        );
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

    click(cx, "repo-row-1");
    assert_eq!(
        selected(&store, cx).as_deref(),
        Some("/probe/beta"),
        "a press selects the row"
    );

    click(cx, "repo-row-1");
    assert_eq!(
        selected(&store, cx).as_deref(),
        Some("/probe/beta"),
        "a second press changes nothing"
    );
}

/// ↑↓ clamp at the ends of the list; re-selecting the clamped row used to
/// count as a second press and clear the selection.
#[gpui::test]
fn stepping_past_the_list_ends_keeps_the_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-stepping_past_the_list_ends_keeps_the_selection"),
        );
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

    cx.simulate_keystrokes("down");
    draw(cx);
    cx.simulate_keystrokes("down");
    draw(cx);
    assert_eq!(
        selected(&store, cx).as_deref(),
        Some("/probe/beta"),
        "↓ on the last row stays there"
    );

    cx.simulate_keystrokes("up");
    draw(cx);
    cx.simulate_keystrokes("up");
    draw(cx);
    assert_eq!(
        selected(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "↑ on the first row stays there"
    );
}

/// The rail's sections load per selection, so the row it opens on has to be a
/// real selection: a rail that only previewed the first row sat on "loading
/// changes…" forever.
#[gpui::test]
fn the_first_row_is_selected_and_loaded_without_a_press(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-the_first_row_is_selected_and_loaded_without_a_press"),
        );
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

    assert_eq!(selected(&store, cx).as_deref(), Some("/probe/alpha"));
    assert_eq!(
        load_changes_folders(&net_rx),
        vec!["/probe/alpha".to_string()],
        "the rail's file list loads for the row it opens on"
    );

    // the selected repo leaving the list hands the rail to the next row
    click(cx, "insp-more");
    click(cx, "insp-menu-archive");
    assert_eq!(selected(&store, cx).as_deref(), Some("/probe/beta"));
    assert_eq!(
        load_changes_folders(&net_rx),
        vec!["/probe/beta".to_string()],
        "the replacement row loads too"
    );

    // so does a rescan that no longer finds it
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.replace_repos(vec![entry("gamma", "/probe/gamma")]);
        cx.notify();
    });
    draw(cx);
    assert_eq!(selected(&store, cx).as_deref(), Some("/probe/gamma"));
    assert_eq!(
        load_changes_folders(&net_rx),
        vec!["/probe/gamma".to_string()]
    );
}

/// A first launch opens on an empty list: the rail picks up the first row as
/// soon as a scan delivers one.
#[gpui::test]
fn the_first_repo_to_arrive_is_selected(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-the_first_repo_to_arrive_is_selected"),
        );
        store.group_by_root = false;
        store.replace_repos(Vec::new());
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    assert_eq!(selected(&store, cx), None, "nothing to select yet");

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        cx.notify();
    });
    draw(cx);

    assert_eq!(selected(&store, cx).as_deref(), Some("/probe/alpha"));
    assert_eq!(
        load_changes_folders(&net_rx),
        vec!["/probe/alpha".to_string()]
    );
}

fn open_changes_tab(
    cx: &mut TestAppContext,
) -> (gpui::Entity<Store>, &mut gpui::VisualTestContext) {
    use warp_station_core::model::{GitBranchKind, GitBranchRef};

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("split-open_changes_tab"));
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.branches = vec![GitBranchRef {
            name: "main".into(),
            kind: GitBranchKind::Local,
        }];
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    cx.simulate_keystrokes("alt-c");
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("detail-tab-changes-panel").is_some(),
        "C opens it"
    );
    (store, cx)
}

/// The branch popup closes on Escape and on a press anywhere else, and leaves
/// the tab where it is.
#[gpui::test]
fn the_branch_menu_closes_on_escape_and_outside_presses(cx: &mut TestAppContext) {
    let (_store, cx) = open_changes_tab(cx);

    click(cx, "branch-button");
    assert!(cx.debug_bounds("branch-menu").is_some(), "it opens");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("branch-menu").is_none(), "Escape closes it");
    assert!(
        cx.debug_bounds("detail-tab-changes-panel").is_some(),
        "and leaves the tab open"
    );

    click(cx, "branch-button");
    click(cx, "changes-diff");
    assert!(
        cx.debug_bounds("branch-menu").is_none(),
        "a press elsewhere closes it"
    );
    assert!(cx.debug_bounds("detail-tab-changes-panel").is_some());
}

/// The rail's keycaps are a promise: a letter runs its row for the repo the
/// rail shows. warp-agent's row is the one a probe can press: it only messages
/// the net thread, where the others start real processes.
#[gpui::test]
fn a_letter_key_runs_its_launcher(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "letters", vec![entry("alpha", "/probe/alpha")]);
    let home = PathBuf::from(std::env::var_os("HOME").expect("scratch home"));
    common::install_fake_warp_agent(&home);
    let cx = open_window(&store, cx);

    cx.simulate_keystrokes("shift-a");
    cx.run_until_parked();

    let mut opened = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::WarpOpen { folder, .. } = command {
            opened = Some(folder);
        }
    }
    assert_eq!(
        opened,
        Some(PathBuf::from("/probe/alpha")),
        "A runs the warp-agent row"
    );
}

/// A held letter repeats; a launcher row must not start once per repeat.
#[gpui::test]
fn a_held_letter_does_not_repeat(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "held", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);

    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("alt-f").expect("a keystroke"),
        is_held: true,
        prefer_character_input: false,
    });
    draw(cx);

    assert!(
        !cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "the repeat of a held S is ignored"
    );
}

/// The row keys act on the list, so nothing open on top of it may let them
/// through: they used to star repos and move the selection behind the sheet.
#[gpui::test]
fn the_keymap_stays_out_of_open_layers(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "layers",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    let cx = open_window(&store, cx);

    let assert_rows_untouched = |cx: &mut gpui::VisualTestContext, layer: &str| {
        cx.simulate_keystrokes("alt-f");
        draw(cx);
        cx.simulate_keystrokes("down");
        draw(cx);
        assert_eq!(
            selected(&store, cx).as_deref(),
            Some("/probe/alpha"),
            "↓ stays out of the {layer}"
        );
        assert!(
            !cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
            "S stays out of the {layer}"
        );
    };

    click(cx, "insp-more");
    assert_rows_untouched(cx, "repo menu");
    cx.simulate_keystrokes("escape");
    draw(cx);

    click(cx, "sort-button");
    assert_rows_untouched(cx, "sort menu");
    cx.simulate_keystrokes("escape");
    draw(cx);

    click(cx, "add-repo-button");
    assert_rows_untouched(cx, "Add repo dialog");
}

#[gpui::test]
fn pressing_a_band_folds_its_group_and_persists(cx: &mut TestAppContext) {
    let store = grouped_store(cx, "fold");
    let cx = open_window(&store, cx);
    let collapsed = |cx: &mut gpui::VisualTestContext| {
        cx.read_entity(&store, |s, _| s.settings().repos.collapsed_groups)
    };
    assert_eq!(row_names(&store, cx), ["alpha", "beta", "gamma"]);

    click(cx, "repo-band-/roots/a");
    assert_eq!(row_names(&store, cx), ["gamma"]);
    assert_eq!(collapsed(cx), Some(vec!["/roots/a".to_string()]));

    click(cx, "repo-band-/roots/a");
    assert_eq!(row_names(&store, cx), ["alpha", "beta", "gamma"]);
    assert_eq!(collapsed(cx), None);
}

/// The folder glyph sits inside the band, so its press must not fold too.
#[gpui::test]
fn the_folder_glyph_solos_its_group_without_folding_it(cx: &mut TestAppContext) {
    let store = grouped_store(cx, "solo");
    let cx = open_window(&store, cx);
    let soloed =
        |cx: &mut gpui::VisualTestContext| cx.read_entity(&store, |s, _| s.group_filter.clone());

    click(cx, "repo-band-solo-/roots/a");
    assert_eq!(soloed(cx).as_deref(), Some("/roots/a"));
    assert_eq!(
        row_names(&store, cx),
        ["alpha", "beta"],
        "the group keeps its rows and the others leave"
    );

    click(cx, "repo-band-solo-/roots/a");
    assert_eq!(soloed(cx), None, "the same glyph lifts the filter");

    click(cx, "repo-band-solo-/roots/a");
    click(cx, "clear-button");
    assert_eq!(soloed(cx), None, "and so does Clear");
    assert_eq!(row_names(&store, cx), ["alpha", "beta", "gamma"]);
}

#[gpui::test]
fn the_sort_menu_reorders_the_list_and_persists(cx: &mut TestAppContext) {
    let mut old = entry("alpha", "/probe/alpha");
    old.git_last_commit_at = Some(chrono::Local::now() - chrono::Duration::days(2));
    let mut new = entry("beta", "/probe/beta");
    new.git_last_commit_at = Some(chrono::Local::now());
    let (store, _net_rx) = scratch_store(cx, "sort", vec![old, new]);
    let cx = open_window(&store, cx);
    assert_eq!(row_names(&store, cx), ["alpha", "beta"]);

    click(cx, "sort-button");
    click(cx, "sort-mode-Last activity");
    assert_eq!(
        row_names(&store, cx),
        ["beta", "alpha"],
        "a new mode starts in its own default direction: newest first"
    );
    assert_eq!(
        cx.read_entity(&store, |s, _| s.settings().repos.sort_mode),
        RepoSortMode::LastActivity,
        "the choice is saved"
    );
    assert!(
        cx.debug_bounds("sort-menu").is_none(),
        "picking closes the menu"
    );

    click(cx, "sort-button");
    click(cx, "sort-mode-Last activity");
    assert_eq!(
        row_names(&store, cx),
        ["alpha", "beta"],
        "picking the active mode flips it"
    );
}

/// With GitHub off nothing ranks repos by its counts, so the menu drops it.
#[gpui::test]
fn the_sort_menu_follows_the_github_switch(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "sort-github", vec![entry("alpha", "/probe/alpha")]);
    cx.read_entity(&store, |s, _| {
        s.update_settings(|settings| settings.repos.enable_github = false);
    });
    let cx = open_window(&store, cx);

    click(cx, "sort-button");

    assert!(cx.debug_bounds("sort-mode-GitHub").is_none());
    assert!(cx.debug_bounds("sort-mode-Attention first").is_some());
}

#[gpui::test]
fn the_sort_menu_closes_on_outside_presses_and_escape(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "sort-close",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    let cx = open_window(&store, cx);

    click(cx, "sort-button");
    assert!(cx.debug_bounds("sort-menu").is_some(), "it opens");
    click(cx, "insp-star");
    assert!(
        cx.debug_bounds("sort-menu").is_none(),
        "a press elsewhere closes it"
    );
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "and still lands on what it hit"
    );

    click(cx, "sort-button");
    click(cx, "sort-button");
    assert!(
        cx.debug_bounds("sort-menu").is_none(),
        "the button toggles rather than closing and reopening"
    );

    click(cx, "sort-button");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("sort-menu").is_none());
}

/// The star sits on the row, but pressing it is not a press on the row.
#[gpui::test]
fn the_row_star_toggles_the_favorite_without_selecting(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "row-star",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    let cx = open_window(&store, cx);

    click(cx, "repo-star-1");

    assert!(
        cx.read_entity(&store, |s, _| s.repos[1].is_favorite()),
        "beta's star marks beta"
    );
    assert_eq!(
        selected(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "the selection stays where it was"
    );
}

#[gpui::test]
fn an_archived_row_has_no_star_to_press(cx: &mut TestAppContext) {
    let mut archived = entry("beta", "/probe/beta");
    archived.tags = vec![warp_station_core::repo_store::ARCHIVED_TAG.to_string()];
    let (store, _net_rx) = scratch_store(
        cx,
        "row-archived",
        vec![entry("alpha", "/probe/alpha"), archived],
    );
    cx.update_entity(&store, |s: &mut Store, cx| s.toggle_show_archived(cx));
    let cx = open_window(&store, cx);

    // the Archive filter shows the archived repo alone, so it is row 0
    click(cx, "repo-star-0");

    assert!(!cx.read_entity(&store, |s, _| s.repos[1].is_favorite()));
}

/// Every count that waits is printed, and nothing waits silently: the row has
/// no clean chip, so an open PR is the one thing it says.
#[gpui::test]
fn a_row_shows_all_that_waits_on_it(cx: &mut TestAppContext) {
    let quiet = |name: &str, path: &str| {
        let mut repo = entry(name, path);
        repo.git_modified_count = 0;
        repo.git_to_push_count = 0;
        repo
    };
    let mut pulled = quiet("alpha", "/probe/alpha");
    pulled.git_to_pull_count = 2;
    let mut reviewed = quiet("beta", "/probe/beta");
    reviewed.github_pr_count = 1;
    let (store, _net_rx) = scratch_store(
        cx,
        "row-meta",
        vec![pulled, reviewed, quiet("gamma", "/probe/gamma")],
    );
    let cx = open_window(&store, cx);

    assert!(cx.debug_bounds("repo-behind-0").is_some());
    assert!(cx.debug_bounds("repo-prs-1").is_some());
    for ix in 0..3 {
        let clean = format!("repo-clean-{ix}");
        assert!(
            cx.debug_bounds(Box::leak(clean.into_boxed_str())).is_none(),
            "row {ix} prints no clean chip"
        );
    }
}

#[gpui::test]
fn the_github_switch_takes_its_counts_off_the_row(cx: &mut TestAppContext) {
    let mut repo = entry("alpha", "/probe/alpha");
    repo.git_modified_count = 0;
    repo.git_to_push_count = 0;
    repo.github_pr_count = 1;
    let (store, _net_rx) = scratch_store(cx, "row-github", vec![repo]);
    cx.read_entity(&store, |s, _| {
        s.update_settings(|settings| settings.repos.enable_github = false);
    });
    let cx = open_window(&store, cx);

    assert!(cx.debug_bounds("repo-prs-0").is_none());
    assert!(cx.debug_bounds("repo-clean-0").is_none());
}

/// The Azure pass's counts land on the entry and sum with GitHub's: one row,
/// one count, whichever platform answered. The platform-specific chips are
/// gone now that the lists carry the rows.
#[gpui::test]
fn a_row_sums_both_platforms_counts(cx: &mut TestAppContext) {
    let mut repo = entry("alpha", "/probe/alpha");
    repo.git_modified_count = 0;
    repo.git_to_push_count = 0;
    repo.github_pr_count = 1;
    repo.github_issue_count = 1;
    let (store, _net_rx) = scratch_store(cx, "row-azure", vec![repo]);
    let cx = open_window(&store, cx);
    draw(cx);
    assert!(cx.debug_bounds("repo-prs-0").is_some());
    assert!(
        cx.debug_bounds("repo-azure-0").is_none(),
        "no separate chips"
    );

    // the Azure pass settles: its counts reach the entry and the row's counts
    // now read the union
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzureSettled {
                items: vec![(
                    "/probe/alpha".to_string(),
                    warp_station_core::azure::AzureSnapshot {
                        available: true,
                        pulls: vec![warp_station_core::azure::AzureItem::default()],
                        ..Default::default()
                    },
                )],
            },
            cx,
        );
    });
    draw(cx);
    let (pulls, issues) = store.read_with(cx, |s: &Store, _| {
        let repo = &s.repos[0];
        (repo.pull_total(), repo.issue_total())
    });
    assert_eq!(pulls, 2, "one GitHub and one Azure pull request");
    assert_eq!(issues, 1);

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| settings.repos.enable_azure_devops = false);
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("repo-azure-0").is_none(),
        "the switch still takes the platform's rows away"
    );
}

#[gpui::test]
fn a_row_marks_a_running_warp_agent_workspace(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "row-warp", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    assert!(cx.debug_bounds("repo-warp-0").is_none());

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.warp_running.insert(
            "/probe/alpha".to_string(),
            warp_station::net::WarpWorkspaceStatus {
                connected: true,
                running: vec!["chat".into()],
            },
        );
        cx.notify();
    });
    draw(cx);

    assert!(cx.debug_bounds("repo-warp-0").is_some());
}

#[gpui::test]
fn the_repo_menu_copies_the_folder_path(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "copy-path", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);

    click(cx, "insp-more");
    click(cx, "insp-menu-copy-path");

    assert_eq!(clipboard_text(cx).as_deref(), Some("/probe/alpha"));
    assert!(
        cx.debug_bounds("insp-repo-menu").is_none(),
        "the row closes the menu behind its action"
    );
}

/// Refresh lives in the list head, not repeated in the repo's "⋯" card.
#[gpui::test]
fn the_repo_menu_leaves_refresh_to_the_list_head(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "refresh", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    load_changes_folders(&net_rx);

    click(cx, "insp-more");
    assert!(
        cx.debug_bounds("insp-menu-refresh").is_none(),
        "Refresh is not repeated in the repo menu"
    );
    assert!(
        cx.debug_bounds("insp-menu-copy-path").is_some(),
        "the card still carries its repo verbs"
    );
    assert!(
        load_changes_folders(&net_rx).is_empty(),
        "opening the menu asks for nothing"
    );
}

#[gpui::test]
fn the_list_head_refreshes_the_selected_repo(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "head-refresh", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    load_changes_folders(&net_rx);

    click(cx, "refresh-button");

    assert_eq!(
        load_changes_folders(&net_rx),
        vec!["/probe/alpha".to_string()],
        "the list head's refresh reloads the selected repo's changes"
    );
}

/// The ⋯ menu carries the favorite toggle too, in the design's order: one row,
/// both directions, closing behind itself like every other verb.
#[gpui::test]
fn the_repo_menu_toggles_the_favorite(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "menu-favorite", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);

    click(cx, "insp-more");
    click(cx, "insp-menu-favorite");
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "the row marks the repo"
    );
    assert!(
        cx.debug_bounds("insp-repo-menu").is_none(),
        "the row closes the menu behind its action"
    );

    click(cx, "insp-more");
    click(cx, "insp-menu-favorite");
    assert!(
        !cx.read_entity(&store, |s, _| s.repos[0].is_favorite()),
        "and the second press takes the mark back off"
    );
}

/// Nothing links to GitHub before a pass has named the repo's page, and either
/// pass can be the first to answer.
#[gpui::test]
fn the_github_rows_wait_for_a_url(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "github-url", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);

    click(cx, "insp-more");
    assert!(
        cx.debug_bounds("insp-menu-github").is_none(),
        "no URL yet, no GitHub row"
    );
    assert!(
        cx.debug_bounds("insp-menu-copy-url").is_none(),
        "no URL yet, no copy row"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        let snapshot = warp_station_core::github::GitHubSnapshot {
            url: Some("https://example.invalid/alpha".into()),
            available: true,
            ..Default::default()
        };
        s.github_by_folder
            .insert("/probe/alpha".to_string(), std::sync::Arc::new(snapshot));
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("insp-menu-github").is_some(),
        "the activity pass names the page"
    );

    click(cx, "insp-menu-copy-url");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://example.invalid/alpha")
    );
}

/// The status probe's own read of `remote.origin.url` keeps both GitHub rows
/// on a repo with no snapshot: a plain GitHub remote and no `gh` must not
/// lose them.
#[gpui::test]
fn the_github_rows_fall_back_to_the_repo_remote(cx: &mut TestAppContext) {
    let mut alpha = entry("alpha", "/probe/alpha");
    alpha.github_web_url = Some("https://github.com/owner/repo".into());
    let (store, _net_rx) = scratch_store(cx, "github-remote", vec![alpha]);
    let cx = open_window(&store, cx);

    click(cx, "insp-more");
    assert!(
        cx.debug_bounds("insp-menu-github").is_some(),
        "the remote names the page without a snapshot"
    );
    assert!(
        cx.debug_bounds("insp-menu-copy-url").is_some(),
        "and the copy row follows it"
    );

    click(cx, "insp-menu-copy-url");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("https://github.com/owner/repo")
    );
}

#[gpui::test]
fn removing_a_repo_takes_two_clicks(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(
        cx,
        "remove",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    cx.read_entity(&store, |s, _| {
        s.update_settings(|settings| {
            settings.repos.repo_scan_folders =
                Some(vec!["/probe/alpha".into(), "/probe/beta".into()]);
        });
    });
    let cx = open_window(&store, cx);

    click(cx, "insp-more");
    click(cx, "insp-menu-remove");
    assert_eq!(
        scan_folders(&store, cx).len(),
        2,
        "the first click only arms the row"
    );
    assert!(
        cx.debug_bounds("insp-repo-menu").is_some(),
        "and keeps the menu open for the second"
    );

    click(cx, "insp-menu-remove");
    assert_eq!(scan_folders(&store, cx), ["/probe/beta"]);
    assert!(cx.debug_bounds("insp-repo-menu").is_none());

    let mut rescanned = false;
    while let Ok(command) = net_rx.try_recv() {
        rescanned |= matches!(command, NetCommand::Scan { .. });
    }
    assert!(rescanned, "the list rebuilds without the repo");
}

/// An armed Remove must never fire on a repo it wasn't armed for.
#[gpui::test]
fn a_moved_selection_closes_the_menu_and_disarms_it(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "disarm",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    cx.read_entity(&store, |s, _| {
        s.update_settings(|settings| {
            settings.repos.repo_scan_folders =
                Some(vec!["/probe/alpha".into(), "/probe/beta".into()]);
        });
    });
    let cx = open_window(&store, cx);

    click(cx, "insp-more");
    click(cx, "insp-menu-remove");

    // a search hit, say: anything that moves the selection without a press
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/beta", cx);
    });
    draw(cx);
    assert!(
        cx.debug_bounds("insp-repo-menu").is_none(),
        "the menu belongs to the repo it opened on"
    );

    click(cx, "insp-more");
    click(cx, "insp-menu-remove");
    assert_eq!(
        scan_folders(&store, cx).len(),
        2,
        "the reopened menu starts disarmed"
    );
}

#[gpui::test]
fn the_repo_menu_closes_on_outside_presses_and_escape(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "menu-close",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    let cx = open_window(&store, cx);

    click(cx, "insp-more");
    click(cx, "repo-row-1");
    assert!(
        cx.debug_bounds("insp-repo-menu").is_none(),
        "a press elsewhere closes it"
    );
    assert_eq!(
        selected(&store, cx).as_deref(),
        Some("/probe/beta"),
        "and still lands on what it hit"
    );

    click(cx, "insp-more");
    click(cx, "insp-more");
    assert!(
        cx.debug_bounds("insp-repo-menu").is_none(),
        "the ⋯ button toggles rather than closing and reopening"
    );

    click(cx, "insp-more");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("insp-repo-menu").is_none());
}

#[gpui::test]
fn a_tag_chip_removes_its_tag(cx: &mut TestAppContext) {
    let mut tagged = entry("alpha", "/probe/alpha");
    tagged.tags = vec!["rust".into(), "llm".into()];
    let (store, _net_rx) = scratch_store(cx, "tags", vec![tagged]);
    let cx = open_window(&store, cx);

    click(cx, "insp-tag-remove-rust");

    assert_eq!(
        cx.read_entity(&store, |s, _| s.repos[0].tags.clone()),
        ["llm"]
    );
}

#[gpui::test]
fn the_branch_line_copies_the_branch(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "branch", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);

    click(cx, "insp-branch");

    assert_eq!(clipboard_text(cx).as_deref(), Some("main"));
}

/// Details always leads with the folder path; the GitHub facts fill in when
/// the details request answers and leave the path row alone when it does not.
#[gpui::test]
fn the_details_section_leads_with_the_folder_path_and_follows_the_github_answer(
    cx: &mut TestAppContext,
) {
    let (store, _net_rx) = scratch_store(cx, "details", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    assert!(
        cx.debug_bounds("insp-details").is_some(),
        "Details always leads with the folder path"
    );
    assert!(cx.debug_bounds("insp-folder-path").is_some());

    let answer = |cx: &mut gpui::VisualTestContext, details| {
        cx.update_entity(&store, |s: &mut Store, cx| {
            s.github_details = Some(details);
            cx.notify();
        });
        draw(cx);
    };

    answer(
        cx,
        warp_station_core::github::GitHubRepoDetails {
            owner: Some("enginkirmaci".into()),
            primary_language: Some("Rust".into()),
            topics: vec!["gpui".into()],
            ..Default::default()
        },
    );
    assert!(cx.debug_bounds("insp-details").is_some());

    answer(cx, Default::default());
    assert!(
        cx.debug_bounds("insp-details").is_some(),
        "the folder path keeps the card when GitHub has no facts"
    );
}

#[gpui::test]
fn the_header_and_details_copy_on_click(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "header-copy", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);

    let star = cx.debug_bounds("insp-star").expect("the star");
    let title = cx.debug_bounds("insp-title-copy").expect("the title");
    let branch_selector = cx
        .debug_bounds("branch-button")
        .expect("the branch selector");
    let branch_copy = cx
        .debug_bounds("insp-branch-copy")
        .expect("the branch copy");
    let primary = cx.debug_bounds("insp-primary").expect("the primary launch");
    let more = cx.debug_bounds("insp-more").expect("the repo menu");
    assert_eq!(
        primary.size.height, more.size.height,
        "the primary launch and the repo menu share one control height"
    );
    if let Some(split) = cx.debug_bounds("insp-launch-menu") {
        assert_eq!(
            split.size.height, primary.size.height,
            "the split half matches the primary and the repo menu"
        );
    }
    assert!(star.origin.x < title.origin.x);
    assert!(
        branch_selector.origin.y >= title.bottom(),
        "the branch selector sits on the shelf below the identity row"
    );
    assert!(
        branch_copy.origin.x >= branch_selector.right(),
        "the copy glyph sits beside the selector"
    );
    assert!(
        primary.origin.x >= title.right(),
        "the primary launch stays at the right of the identity row"
    );

    click(cx, "insp-title-copy");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("alpha"),
        "the title copies the repository name"
    );
    click(cx, "insp-branch-copy");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("main"),
        "the branch chip copies the branch name"
    );
    click(cx, "insp-folder-path");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("/probe/alpha"),
        "the Details folder path copies the folder"
    );
    click(cx, "insp-branch");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("main"),
        "the Status card's branch line still copies too"
    );
}

#[gpui::test]
fn the_remote_links_and_repo_menu_follow_the_integrations(cx: &mut TestAppContext) {
    let mut alpha = entry("alpha", "/probe/alpha");
    alpha.github_web_url = Some("https://github.com/o/alpha".into());
    let (store, _net_rx) = scratch_store(cx, "remote-links", vec![alpha]);
    cx.update_entity(&store, |s, cx| {
        let snapshot = warp_station_core::azure::AzureSnapshot {
            url: Some("https://dev.azure.com/o/p/_git/alpha".into()),
            available: true,
            ..Default::default()
        };
        s.azure_by_folder
            .insert("/probe/alpha".into(), std::sync::Arc::new(snapshot));
        s.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.enable_azure_devops = true;
        });
        cx.notify();
    });
    let cx = open_window(&store, cx);
    assert!(
        cx.debug_bounds("detail-open-github").is_some(),
        "GitHub is on and the repo has its URL"
    );
    assert!(
        cx.debug_bounds("detail-open-azure").is_some(),
        "Azure DevOps is on and the snapshot names the repo"
    );

    click(cx, "insp-more");
    assert!(cx.debug_bounds("insp-menu-copy-url").is_some());
    assert!(cx.debug_bounds("insp-menu-github").is_some());
    assert!(cx.debug_bounds("insp-menu-azure").is_some());
    assert!(cx.debug_bounds("insp-menu-refresh").is_none());
    cx.simulate_keystrokes("escape");
    draw(cx);

    cx.update_entity(&store, |s, cx| {
        s.update_settings(|settings| settings.repos.enable_github = false);
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("detail-open-github").is_none(),
        "turning GitHub off removes its link"
    );
    assert!(cx.debug_bounds("detail-open-azure").is_some());
    click(cx, "insp-more");
    assert!(cx.debug_bounds("insp-menu-github").is_none());
    assert!(cx.debug_bounds("insp-menu-copy-url").is_none());
    assert!(cx.debug_bounds("insp-menu-azure").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);

    cx.update_entity(&store, |s, cx| {
        s.update_settings(|settings| settings.repos.enable_azure_devops = false);
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("detail-open-azure").is_none(),
        "turning Azure DevOps off removes its link"
    );
    click(cx, "insp-more");
    assert!(cx.debug_bounds("insp-menu-azure").is_none());
    assert!(cx.debug_bounds("insp-menu-copy-path").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
}

#[gpui::test]
fn azure_link_follows_the_origin_remote_before_the_snapshot(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!(
        "warp-station-probe-azure-remote-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".git")).expect("scratch repo");
    std::fs::write(
        dir.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://dev.azure.com/org/proj/_git/repo\n",
    )
    .expect("scratch remote");
    let repo = entry("azure-repo", dir.to_string_lossy().as_ref());
    let (store, _net_rx) = scratch_store(cx, "azure-remote", vec![repo]);
    cx.update_entity(&store, |s, cx| {
        s.update_settings(|settings| settings.repos.enable_azure_devops = true);
        cx.notify();
    });
    let cx = open_window(&store, cx);
    assert!(
        cx.debug_bounds("detail-open-azure").is_some(),
        "the Azure link needs only the remote and the enabled integration"
    );
    assert!(cx.debug_bounds("detail-open-github").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn last_commit_opens_history_at_that_commit(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "last-commit", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    let hash = "abc1234def567890abc1234def567890abc1234d";
    cx.update_entity(&store, |s, cx| {
        s.recent_commits = vec![warp_station_core::model::GitCommitInfo {
            hash: hash.into(),
            subject: "Land the last commit".into(),
            author: Some("Probe".into()),
            date: chrono::Local::now(),
        }];
        cx.notify();
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}

    click(cx, "insp-last-commit");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.active_detail_tab()),
        WorkspaceTab::History,
        "Last commit opens the History tab"
    );
    assert!(
        cx.debug_bounds("detail-tab-history-panel").is_some(),
        "the History panel is on screen"
    );
    let mut asked = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GetCommitDetails { hash, .. } = command {
            asked = Some(hash);
        }
    }
    assert_eq!(
        asked.as_deref(),
        Some(hash),
        "the clicked commit's detail is requested"
    );
}

#[gpui::test]
fn repositories_heading_and_add_sit_over_the_list_beside_the_repo_tabs(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "topbar", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    let list = cx.debug_bounds("repos-list-pane").expect("the list");
    let lead = cx.debug_bounds("repo-tab-lead").expect("the list lead");
    let strip = cx.debug_bounds("repo-tab-strip").expect("the tab strip");
    let add = cx.debug_bounds("add-repo-button").expect("Add repo");
    let clone = cx.debug_bounds("clone-button").expect("Clone");
    assert_eq!(lead.origin.x, list.origin.x);
    assert_eq!(lead.size.width, list.size.width);
    assert_eq!(
        strip.origin.x,
        lead.origin.x + lead.size.width,
        "the tab strip starts where the list column ends"
    );
    assert!(
        cx.debug_bounds("repo-tab-home").is_some(),
        "Repositories is the list lead's heading, not a strip tab"
    );
    assert!(add.origin.x > list.origin.x + list.size.width / 2.);
    assert!(clone.origin.x > add.origin.x);
    assert!(add.origin.y < list.origin.y, "Add repo sits above the list");
    let refresh = cx.debug_bounds("refresh-button").expect("Refresh");
    let refresh_right = refresh.origin.x + refresh.size.width;
    let lead_right = clone.origin.x + clone.size.width;
    let drift = f32::from(refresh_right - lead_right).abs();
    assert!(
        drift <= 1.5,
        "the list head's Refresh lines up with the lead bar's right edge \
         (off by {drift}px)"
    );

    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    assert!(
        cx.debug_bounds("repo-tab-lead").is_some(),
        "opening a repo tab keeps the list and its lead on screen"
    );
    assert!(cx.debug_bounds("repo-tab-home").is_some());
    let strip = cx.debug_bounds("repo-tab-strip").expect("the tab strip");
    assert_eq!(
        strip.origin.x,
        lead.origin.x + lead.size.width,
        "with the list open the tabs still start after the list column"
    );

    click(cx, "list-toggle");
    assert!(cx.debug_bounds("repo-tab-lead").is_none());
    assert!(cx.debug_bounds("repo-tab-home").is_none());
    let strip = cx.debug_bounds("repo-tab-strip").expect("the tab strip");
    assert_eq!(
        strip.origin.x, lead.origin.x,
        "with the list explicitly hidden the tabs start at the stage's left edge"
    );
}

/// The details used to be requested by the Overview tab's view, which only
/// lived on because the hidden workspace bar held it.
#[gpui::test]
fn selecting_a_row_asks_github_for_its_details(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(
        cx,
        "details-ask",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    let exe = std::env::current_exe().expect("test binary path");
    cx.read_entity(&store, |s, _| {
        s.update_settings(|settings| {
            settings.repos.github_executable = exe.display().to_string();
        });
    });
    let cx = open_window(&store, cx);

    click(cx, "repo-row-1");

    let mut asked = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GitHubDetails { folder, .. } = command {
            asked.push(folder);
        }
    }
    assert_eq!(
        asked,
        [PathBuf::from("/probe/alpha"), PathBuf::from("/probe/beta")],
        "the row the rail opens on, then the pressed one"
    );
}

fn github_item(number: u64, is_pull_request: bool) -> warp_station_core::github::GitHubItem {
    warp_station_core::github::GitHubItem {
        number,
        title: format!("item {number}"),
        url: format!("https://example.invalid/{number}"),
        author: None,
        labels: Vec::new(),
        is_draft: false,
        review_decision: None,
        state: None,
        updated_at: None,
        created_at: None,
        comments: 0,
        head_ref_name: None,
        base_ref_name: None,
        is_pull_request,
    }
}

fn seed_github(
    store: &gpui::Entity<Store>,
    folder: &str,
    pulls: u64,
    issues: u64,
    cx: &mut TestAppContext,
) {
    let snapshot = warp_station_core::github::GitHubSnapshot {
        available: true,
        // a resolved repository: the Issues tab's New verb needs the link
        url: Some("https://github.com/o/alpha".into()),
        runs: Vec::new(),
        pulls: (0..pulls).map(|n| github_item(n, true)).collect(),
        issues: (0..issues).map(|n| github_item(100 + n, false)).collect(),
    };
    cx.update_entity(store, |s: &mut Store, _| {
        s.github_by_folder
            .insert(folder.to_string(), std::sync::Arc::new(snapshot));
    });
}

/// A press in the tab strip swaps the panel; every other stays unmounted.
#[gpui::test]
fn the_tab_strip_switches_the_panel(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "tabs", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 1, cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.azure_by_folder.insert(
            "/probe/alpha".to_string(),
            std::sync::Arc::new(warp_station_core::azure::AzureSnapshot {
                available: true,
                ..Default::default()
            }),
        );
        cx.notify();
    });
    let cx = open_window(&store, cx);
    cx.simulate_keystrokes("alt-c");
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("detail-tab-changes-panel").is_some());

    click(cx, "detail-tab-pulls");
    assert!(cx.debug_bounds("detail-tab-pulls-panel").is_some());
    assert!(cx.debug_bounds("pr-list").is_some(), "the PR rows mount");
    assert!(cx.debug_bounds("detail-tab-changes-panel").is_none());

    click(cx, "detail-tab-issues");
    assert!(cx.debug_bounds("issue-list").is_some(), "so do the issues");

    click(cx, "detail-tab-overview");
    assert!(
        cx.debug_bounds("readme-card").is_some(),
        "the README card lives on Overview"
    );
    assert!(
        cx.debug_bounds("detail-tab-readme").is_none(),
        "there is no README tab"
    );

    click(cx, "detail-tab-pipelines");
    assert!(cx.debug_bounds("detail-tab-pipelines-panel").is_some());
}

fn ready_pull(number: u64) -> warp_station_core::github::GitHubPull {
    warp_station_core::github::GitHubPull {
        number,
        title: format!("item {number}"),
        state: "OPEN".into(),
        mergeable: "MERGEABLE".into(),
        body: "What it does".into(),
        ..Default::default()
    }
}

/// `gh` stands in as a binary every machine has: the channel nobody drains
/// keeps it from ever running.
fn use_a_located_gh(store: &gpui::Entity<Store>, cx: &mut TestAppContext) {
    cx.update_entity(store, |s: &mut Store, _| {
        s.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.github_executable = std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .to_string();
        });
    });
}

/// The net thread's answer to one verb: without it the head stays busy, as it
/// would while `gh` runs.
fn settle(
    store: &gpui::Entity<Store>,
    action: warp_station_core::github::PullAction,
    cx: &mut gpui::VisualTestContext,
) {
    cx.update_entity(store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubPullActed {
                folder: "/probe/alpha".into(),
                number: 0,
                action,
                result: Ok(()),
            },
            cx,
        );
    });
    draw(cx);
}

fn sent_issue_asks(net_rx: &async_channel::Receiver<NetCommand>) -> Vec<u64> {
    let mut numbers = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GitHubIssue { number, .. } = command {
            numbers.push(number);
        }
    }
    numbers
}

fn sent_creates(
    net_rx: &async_channel::Receiver<NetCommand>,
) -> Vec<warp_station_core::github::NewPullRequest> {
    let mut requests = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GitHubPullCreate { request, .. } = command {
            requests.push(request);
        }
    }
    requests
}

fn sent_actions(
    net_rx: &async_channel::Receiver<NetCommand>,
) -> Vec<warp_station_core::github::PullAction> {
    let mut actions = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GitHubPullAction { action, .. } = command {
            actions.push(action);
        }
    }
    actions
}

fn sent_merges(net_rx: &async_channel::Receiver<NetCommand>) -> Vec<u64> {
    let mut numbers = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GitHubMerge { number, .. } = command {
            numbers.push(number);
        }
    }
    numbers
}

/// A failed closed load is not "still loading": the tab offers Retry, and
/// Retry clears the ask guard so the request goes out again (audit A2).
#[gpui::test]
fn a_failed_closed_load_offers_retry(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "closed-fail", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    while net_rx.try_recv().is_ok() {}

    click(cx, "pr-state-closed");
    draw(cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubClosedLoaded {
                folder: "/probe/alpha".into(),
                pull_requests: true,
                items: None,
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("closed-retry").is_some(),
        "a failed load must offer Retry, not spin forever"
    );

    while net_rx.try_recv().is_ok() {}
    click(cx, "closed-retry");
    draw(cx);
    let mut asked = 0;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GitHubClosed { pull_requests, .. } = command {
            assert!(pull_requests);
            asked += 1;
        }
    }
    assert_eq!(asked, 1, "Retry asks once");
}

/// The Pull requests tab is the design's workbench: the 320 work list beside
/// the selected pull request, with the repository's own head still above it.
/// The first row is the selection where both columns fit.
#[gpui::test]
fn a_pull_request_opens_beside_the_list(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "pull", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 2, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    draw(cx);

    assert!(cx.debug_bounds("pr-list").is_some(), "the work list shows");
    assert!(
        cx.debug_bounds("pull-request").is_some(),
        "the first row opens beside it"
    );
    assert!(
        cx.debug_bounds("detail-tab-pulls").is_some(),
        "the repo head stays above the workbench"
    );
    assert!(
        cx.debug_bounds("pull-back").is_none(),
        "Back belongs to the narrow pane"
    );
    assert!(
        cx.debug_bounds("pull-merge").is_none(),
        "no verb until the full view says it is allowed"
    );

    click(cx, "PR-gh-1");
    assert!(cx.debug_bounds("pull-request").is_some());
    assert_eq!(
        store.read_with(cx, |s, _| s.open_pull.as_ref().map(|o| o.item.number)),
        Some(1),
        "a press selects that row"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(ready_pull(1));
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("pull-merge").is_some());
    assert!(cx.debug_bounds("pull-comments").is_some());
    assert!(cx.debug_bounds("pull-policies").is_some());
    assert!(cx.debug_bounds("pull-reviewers-card").is_some());

    // the split's two halves are one control: the chevron continues the
    // action's edges instead of sitting beside it
    for (action, chevron) in [
        ("pull-approve", "pull-approve-menu"),
        ("pull-merge", "pull-primary-menu"),
    ] {
        let action = cx
            .debug_bounds(action)
            .unwrap_or_else(|| panic!("{action} draws"));
        let chevron = cx
            .debug_bounds(chevron)
            .unwrap_or_else(|| panic!("{chevron} draws"));
        assert_eq!(action.top(), chevron.top(), "one top edge: {action:?}");
        assert_eq!(
            action.bottom(),
            chevron.bottom(),
            "one bottom edge: {action:?}"
        );
        assert_eq!(
            action.right(),
            chevron.left(),
            "the chevron continues the action: {action:?}"
        );
    }
}

/// A draft's Ready for review is a split too: the chevron continues the
/// action's edges and opens the menu that carries the rest of the verbs.
#[gpui::test]
fn a_draft_ready_for_review_split_is_one_control(cx: &mut TestAppContext) {
    let (store, _net_rx) =
        scratch_store(cx, "pull-draft-split", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    cx.update_entity(&store, |s: &mut Store, cx| {
        let mut pull = ready_pull(0);
        pull.is_draft = true;
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(pull);
        cx.notify();
    });
    draw(cx);

    let action = cx
        .debug_bounds("pull-ready")
        .expect("Ready for review draws");
    let chevron = cx
        .debug_bounds("pull-primary-menu")
        .expect("the chevron draws");
    assert_eq!(action.top(), chevron.top(), "one top edge: {action:?}");
    assert_eq!(
        action.bottom(),
        chevron.bottom(),
        "one bottom edge: {action:?}"
    );
    assert_eq!(
        action.right(),
        chevron.left(),
        "the chevron continues the action: {action:?}"
    );
    assert!(
        cx.debug_bounds("pull-approve").is_none(),
        "a draft has no Approve split"
    );

    click(cx, "pull-primary-menu");
    assert!(
        cx.debug_bounds("pull-menu-ready").is_some(),
        "the menu carries Ready for review"
    );
}

/// Below 900 px of pane the list and the pull request take turns: a row opens
/// the detail with Back, and Back and Escape both return to the list.
#[gpui::test]
fn a_narrow_pane_shows_one_column_and_back_returns(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "pull-stacked", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 2, 0, cx);
    let cx = open_window(&store, cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(760.)));
    draw(cx);
    click(cx, "detail-tab-pulls");
    draw(cx);

    assert!(cx.debug_bounds("pr-list").is_some(), "the list has the tab");
    assert!(
        cx.debug_bounds("pull-request").is_none(),
        "nothing is selected in a narrow pane"
    );

    click(cx, "PR-gh-1");
    draw(cx);
    assert!(cx.debug_bounds("pull-request").is_some());
    assert!(cx.debug_bounds("pr-list").is_none(), "the list steps aside");
    assert!(cx.debug_bounds("pull-back").is_some());

    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("pr-list").is_some(), "Escape goes back");
    assert!(cx.debug_bounds("pull-request").is_none());

    click(cx, "PR-gh-1");
    click(cx, "pull-back");
    draw(cx);
    assert!(cx.debug_bounds("pr-list").is_some(), "so does Back");
}

/// The pull request's own strip: Overview carries the policies, the description
/// and the comments; Files and Commits swap the body for their viewers.
#[gpui::test]
fn the_pull_request_tabs_swap_their_bodies(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "pull-tabs", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");

    let mut pull = ready_pull(0);
    pull.files = vec![warp_station_core::github::GitHubFilePatch {
        path: "src/main.rs".into(),
        status: "M".into(),
        additions: 2,
        deletions: 1,
        patch: String::new(),
    }];
    pull.commits = vec![warp_station_core::github::GitHubCommit {
        oid: "abc1234def".into(),
        headline: "Add the thing".into(),
        author: Some("engin".into()),
        committed_at: None,
    }];
    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(pull);
        cx.notify();
    });
    draw(cx);

    assert!(cx.debug_bounds("pull-policies").is_some(), "Overview first");
    assert!(cx.debug_bounds("pull-files").is_none());

    click(cx, "pull-tab-files");
    assert!(cx.debug_bounds("pull-files").is_some(), "the file rail");
    assert!(cx.debug_bounds("pull-file-0").is_some());
    assert!(cx.debug_bounds("pull-policies").is_none());

    click(cx, "pull-tab-commits");
    assert!(cx.debug_bounds("pull-commits").is_some(), "the commit list");
    assert!(cx.debug_bounds("pull-commit-0").is_some());
    assert!(cx.debug_bounds("pull-copy-sha").is_some());

    click(cx, "pull-tab-overview");
    assert!(cx.debug_bounds("pull-policies").is_some());
}

/// Every verb is one command: Approve, Mark as draft, and Abandon (which asks
/// first) all leave the view as a `GitHubPullAction`.
#[gpui::test]
fn the_pull_request_verbs_send_one_command(cx: &mut TestAppContext) {
    use warp_station_core::github::PullAction;

    let (store, net_rx) = scratch_store(cx, "pull-verbs", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(ready_pull(0));
        cx.notify();
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}

    click(cx, "pull-approve");
    assert_eq!(sent_actions(&net_rx), [PullAction::Approve]);
    settle(&store, PullAction::Approve, cx);

    // the primary's menu: draft, then abandon through its confirmation
    click(cx, "pull-primary-menu");
    assert!(cx.debug_bounds("pull-primary-menu").is_some());
    click(cx, "pull-menu-draft");
    assert_eq!(sent_actions(&net_rx), [PullAction::Draft], "Mark as draft");
    settle(&store, PullAction::Draft, cx);

    click(cx, "pull-primary-menu");
    click(cx, "pull-menu-abandon");
    assert!(
        cx.debug_bounds("abandon-dialog").is_some(),
        "Abandon asks first"
    );
    click(cx, "btn-danger-Abandon pull request");
    assert_eq!(sent_actions(&net_rx), [PullAction::Close]);
    assert!(
        cx.debug_bounds("abandon-dialog").is_none(),
        "the card closes with the answer"
    );
}

/// The head's menu hangs under the trigger that opened it, and a press
/// anywhere else takes it down. It used to open over the head, stay up until
/// Escape, and its trigger toggled it shut-then-open against the window's
/// outside press.
#[gpui::test]
fn the_pull_request_menu_hangs_under_its_trigger_and_closes(cx: &mut TestAppContext) {
    let (store, _net_rx) =
        scratch_store(cx, "pull-menu-place", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(ready_pull(0));
        cx.notify();
    });
    draw(cx);

    let trigger = cx
        .debug_bounds("pull-primary-menu")
        .expect("the chevron draws");
    click(cx, "pull-primary-menu");
    let card = cx
        .debug_bounds("pull-primary-card")
        .expect("the menu draws under its trigger");
    assert!(
        card.origin.y >= trigger.origin.y + trigger.size.height,
        "the card drops under the trigger: trigger {trigger:?}, card {card:?}"
    );
    assert_eq!(
        card.origin.x + card.size.width,
        trigger.origin.x + trigger.size.width,
        "the card's right edge follows the trigger's"
    );

    // a press elsewhere on the page takes it down
    let tab = cx.debug_bounds("pull-tab-overview").expect("a tab draws");
    cx.simulate_click(tab.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("pull-primary-card").is_none(),
        "an outside press closes the menu"
    );

    // the trigger still owns its own press: open, then close with it
    click(cx, "pull-primary-menu");
    assert!(cx.debug_bounds("pull-primary-card").is_some());
    click(cx, "pull-primary-menu");
    assert!(
        cx.debug_bounds("pull-primary-card").is_none(),
        "the trigger closes the menu it opened"
    );
}

/// New pull request opens the form in the detail column — not an overlay, and
/// not the browser — and Cancel gives the selection back.
#[gpui::test]
fn the_new_pull_request_form_opens_in_the_pane(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "new-pull", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");

    assert!(cx.debug_bounds("new-pull").is_some(), "the form draws");
    assert!(
        cx.debug_bounds("pull-request").is_none(),
        "it takes the detail column"
    );
    assert!(
        cx.debug_bounds("pr-list").is_some(),
        "the list stays beside it"
    );
    for field in [
        "new-pull-source",
        "new-pull-base",
        "new-pull-swap",
        "new-pull-title",
        "new-pull-description",
        "new-pull-reviewer",
        "new-pull-foot",
    ] {
        assert!(cx.debug_bounds(field).is_some(), "{field} draws");
    }
    let base = cx
        .debug_bounds("new-pull-base")
        .expect("the base picker draws");
    let swap = cx.debug_bounds("new-pull-swap").expect("the swap draws");
    assert!(
        swap.left() >= base.right(),
        "the swap sits after the base branch: base {base:?}, swap {swap:?}"
    );
    assert!(
        f32::from(swap.left() - base.right()) <= 24.,
        "the swap sits beside the pair, not at the pane's far edge: base {base:?}, swap {swap:?}"
    );
    assert!(
        cx.debug_bounds("new-pull-back").is_none(),
        "Back belongs to the narrow pane"
    );
    let create = cx
        .debug_bounds("new-pull-create")
        .expect("the create verb draws");
    let create_menu = cx
        .debug_bounds("new-pull-primary-menu")
        .expect("its chevron draws");
    assert_eq!(create.top(), create_menu.top(), "one top edge");
    assert_eq!(create.bottom(), create_menu.bottom(), "one bottom edge");
    assert_eq!(create.right(), create_menu.left(), "one control, not two");
    assert_eq!(
        store.read_with(cx, |s, _| s.new_pull.as_ref().map(|f| f.head.clone())),
        Some("main".into()),
        "the source starts on the checked out branch"
    );
    let description = cx
        .debug_bounds("new-pull-description")
        .expect("the description draws");
    assert!(
        (f32::from(description.size.height) - 120.).abs() <= 1.,
        "the description is a pinned four-line message box: {description:?}"
    );

    // the branch dropdowns hang under their triggers too
    let trigger = cx
        .debug_bounds("new-pull-source")
        .expect("the source trigger draws");
    click(cx, "new-pull-source");
    draw(cx);
    let panel = cx
        .debug_bounds("new-pull-branch-menu")
        .expect("the source panel draws");
    assert!(
        f32::from(panel.origin.y) >= f32::from(trigger.origin.y + trigger.size.height),
        "the source panel opens below its trigger (trigger bottom {}, panel top {})",
        f32::from(trigger.origin.y + trigger.size.height),
        f32::from(panel.origin.y)
    );
    cx.simulate_keystrokes("escape");
    draw(cx);

    click(cx, "new-pull-cancel");
    assert!(cx.debug_bounds("new-pull").is_none());
    assert!(
        cx.debug_bounds("pull-request").is_some(),
        "Cancel gives the selection back"
    );
}

/// A branch cut from `develop` opens its pull request against `develop`, not
/// against the repository's default branch.
#[gpui::test]
fn the_new_pull_form_starts_on_the_branch_the_head_was_created_from(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitBranchKind, GitBranchRef};

    let (store, _net_rx) = scratch_store(cx, "new-pull-base", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    let branches: Vec<GitBranchRef> = ["main", "develop", "release", "feature/dev"]
        .into_iter()
        .map(|name| GitBranchRef {
            name: name.into(),
            kind: GitBranchKind::Local,
        })
        .collect();
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.repos[0].git_branch_name = Some("feature/dev".into());
        s.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: None,
                branches,
                base_branch: Some("develop".into()),
                recent: Vec::new(),
                stashes: Vec::new(),
            },
            cx,
        );
    });
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");

    let pair = cx.read_entity(&store, |s, _| {
        s.new_pull
            .as_ref()
            .map(|form| (form.head.clone(), form.base.clone()))
    });
    assert_eq!(
        pair,
        Some(("feature/dev".into(), "develop".into())),
        "the form compares the head against the branch it was created from"
    );
}

/// The New pull request verb needs no snapshot URL: the form is written in the
/// pane, so `gh` alone makes it reachable.
#[gpui::test]
fn the_new_pull_verb_needs_no_snapshot_url(cx: &mut TestAppContext) {
    let (store, _net_rx) =
        scratch_store(cx, "new-pull-no-url", vec![entry("alpha", "/probe/alpha")]);
    // the repository resolved, but there is no page to link to
    cx.update_entity(&store, |s: &mut Store, _| {
        s.github_by_folder.insert(
            "/probe/alpha".into(),
            std::sync::Arc::new(warp_station_core::github::GitHubSnapshot {
                available: true,
                url: None,
                runs: Vec::new(),
                pulls: Vec::new(),
                issues: Vec::new(),
            }),
        );
    });
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");

    assert!(
        cx.debug_bounds("list-new").is_some(),
        "the verb does not wait for a URL"
    );
    click(cx, "list-new");
    assert!(
        cx.debug_bounds("new-pull").is_some(),
        "the in-pane form opens without gh"
    );
}

/// The branch row is two pills over the probed branches: a pill opens its menu,
/// a pick lands in the form, and the swap trades source and base.
#[gpui::test]
fn the_branch_pills_choose_the_pair(cx: &mut TestAppContext) {
    use warp_station_core::model::{GitBranchKind, GitBranchRef};

    let (store, _net_rx) =
        scratch_store(cx, "new-pull-pills", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    // the branch probe answers after the window has selected the repository
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.branches = ["main", "feat/x", "release"]
            .into_iter()
            .map(|name| GitBranchRef {
                name: name.into(),
                kind: GitBranchKind::Local,
            })
            .collect();
        cx.notify();
    });
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");

    assert!(cx.debug_bounds("new-pull-source").is_some());
    assert!(cx.debug_bounds("new-pull-base").is_some());

    click(cx, "new-pull-source");
    assert!(
        cx.debug_bounds("new-pull-branch-menu").is_some(),
        "a pill opens its menu"
    );
    let pill = cx
        .debug_bounds("new-pull-source")
        .expect("the source pill draws");
    let menu = cx
        .debug_bounds("new-pull-branch-menu")
        .expect("the menu draws under the pill");
    assert!(
        menu.size.width >= pill.size.width,
        "the menu is at least as wide as its pill (pill {}, menu {})",
        pill.size.width,
        menu.size.width
    );
    assert!(cx.debug_bounds("new-pull-branch-feat/x").is_some());
    click(cx, "new-pull-branch-feat/x");
    assert!(
        cx.debug_bounds("new-pull-branch-menu").is_none(),
        "a pick dismisses the menu"
    );
    assert_eq!(
        store.read_with(cx, |s, _| s.new_pull.as_ref().map(|f| f.head.clone())),
        Some("feat/x".into())
    );

    click(cx, "new-pull-base");
    click(cx, "new-pull-branch-release");
    assert_eq!(
        store.read_with(cx, |s, _| s.new_pull.as_ref().map(|f| f.base.clone())),
        Some("release".into())
    );

    click(cx, "new-pull-swap");
    assert_eq!(
        store.read_with(cx, |s, _| s
            .new_pull
            .as_ref()
            .map(|f| (f.head.clone(), f.base.clone()))),
        Some(("release".into(), "feat/x".into()))
    );
}

/// A pill opened before the branch probe answers says so instead of drawing an
/// empty card, and its own press takes the menu away again.
#[gpui::test]
fn an_unanswered_branch_probe_says_so(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "new-pull-no-branches",
        vec![entry("alpha", "/probe/alpha")],
    );
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");

    click(cx, "new-pull-source");
    assert!(cx.debug_bounds("new-pull-branch-menu").is_some());
    assert!(
        cx.debug_bounds("new-pull-branch-empty").is_some(),
        "the empty menu names its state"
    );

    click(cx, "new-pull-source");
    assert!(
        cx.debug_bounds("new-pull-branch-menu").is_none(),
        "the pill toggles its own menu"
    );
}

/// The form previews what the source branch would bring: files on Files,
/// commits on Commits, each tab counting its own.
#[gpui::test]
fn the_form_previews_the_branches(cx: &mut TestAppContext) {
    use warp_station_core::model::{CompareCommit, ComparePreview, GitChangedFile};

    let (store, _net_rx) =
        scratch_store(cx, "new-pull-preview", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");

    let patch = "diff --git a/src/main.rs b/src/main.rs\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n";
    let mut patches = std::collections::HashMap::new();
    patches.insert("src/main.rs".to_string(), patch.to_string());
    let preview = ComparePreview {
        files: vec![GitChangedFile {
            path: "src/main.rs".into(),
            status_code: "M".into(),
            additions: Some(4),
            deletions: Some(1),
        }],
        commits: vec![CompareCommit {
            hash: "abc1234def".into(),
            subject: "Add the thing".into(),
            author: Some("engin".into()),
            committed_at: None,
            files: 1,
        }],
        stats_truncated: false,
        patches,
    };
    cx.update_entity(&store, |s: &mut Store, cx| {
        if let Some(form) = s.new_pull.as_mut() {
            form.head = "feat/x".into();
            form.base = "main".into();
        }
        s.compare = Some(((("main".to_string()), "feat/x".to_string()), Some(preview)));
        cx.notify();
    });
    draw(cx);

    click(cx, "new-pull-tab-files");
    assert!(cx.debug_bounds("new-pull-files").is_some());
    assert!(cx.debug_bounds("new-pull-file").is_some(), "a file row");
    assert!(
        cx.debug_bounds("new-pull-file-diff-src/main.rs").is_some(),
        "the selected file's diff draws"
    );
    assert!(cx.debug_bounds("new-pull-overview").is_none());
    assert!(cx.debug_bounds("diff-copy-path").is_some());
    assert!(cx.debug_bounds("diff-find").is_some());
    assert!(
        cx.debug_bounds("diff-hunks").is_some(),
        "the preview diff head states its hunk count"
    );
    assert!(
        cx.debug_bounds("files-tree-toggle").is_none(),
        "the flat New PR Files rail has no tree toggle"
    );
    click(cx, "diff-copy-path");
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("src/main.rs"),
        "the preview diff head copies the selected file's path"
    );
    click(cx, "diff-find");
    cx.simulate_input("new");
    draw(cx);
    assert_eq!(
        find_counter(cx),
        "1 of 1",
        "the New PR preview searches its parsed rows"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("diff-find-count").is_none(),
        "Escape closes the find band first"
    );
    assert!(cx.debug_bounds("new-pull-files").is_some());

    // The Files diff expands over its rail and keeps the selected file;
    // Escape returns the rail, and a tab change collapses a second expansion.
    let collapsed_width = cx
        .debug_bounds("new-pull-file-diff-src/main.rs")
        .expect("the file diff head draws")
        .size
        .width;
    click(cx, "new-pull-file-expand-toggle");
    assert!(
        cx.debug_bounds("new-pull-file").is_none(),
        "the file rail steps aside"
    );
    let expanded_width = cx
        .debug_bounds("new-pull-file-diff-src/main.rs")
        .expect("the expanded file diff head draws")
        .size
        .width;
    assert!(
        expanded_width > collapsed_width,
        "the diff takes the rail's width: {expanded_width} vs {collapsed_width}"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-file").is_some(),
        "Escape restores the file rail"
    );
    click(cx, "new-pull-file-expand-toggle");
    assert!(cx.debug_bounds("new-pull-file").is_none());

    click(cx, "new-pull-tab-commits");
    assert!(cx.debug_bounds("new-pull-commits").is_some());
    assert!(cx.debug_bounds("new-pull-commit").is_some(), "a commit row");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::CommitDetailsLoaded {
                folder: "/probe/alpha".into(),
                details: Some(warp_station_core::model::GitCommitDetails {
                    hash: "abc1234def".into(),
                    files: vec![GitChangedFile {
                        path: "src/main.rs".into(),
                        status_code: "M".into(),
                        additions: Some(4),
                        deletions: Some(1),
                    }],
                    body: Some("The commit body".into()),
                    stats_truncated: false,
                }),
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-commit-detail").is_some(),
        "the selected commit's detail draws"
    );
    assert!(
        cx.debug_bounds("commit-subject").is_some(),
        "the History detail's commit head draws"
    );
    assert!(
        cx.debug_bounds("detail-copy-sha").is_some(),
        "the History detail's commit actions draw"
    );
    assert!(
        cx.debug_bounds("commit-files").is_some(),
        "the History detail's file rail draws"
    );
    assert!(
        cx.debug_bounds("commit-file-0").is_some(),
        "the commit's changed file row draws"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::CommitFilePatchLoaded {
                folder: "/probe/alpha".into(),
                hash: "abc1234def".into(),
                path: "src/main.rs".into(),
                patch: patch.to_string(),
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("commit-diff").is_some(),
        "the History detail's diff pane draws"
    );
    assert!(
        cx.debug_bounds("diff-hunks").is_some(),
        "the history diff header counts the patch's hunks"
    );

    // Expanding the embedded History detail hides the form's own commit list
    // and the detail's head/rail while keeping the same diff; Escape and a
    // tab change both restore the normal layout.
    assert!(
        cx.debug_bounds("new-pull-commit").is_some(),
        "the form's commit list draws before expanding"
    );
    click(cx, "diff-expand-toggle");
    assert!(
        cx.debug_bounds("new-pull-commit").is_none(),
        "the form's commit list steps aside"
    );
    assert!(cx.debug_bounds("commit-files").is_none());
    assert!(cx.debug_bounds("detail-copy-sha").is_none());
    assert!(cx.debug_bounds("commit-diff").is_some());
    assert!(cx.debug_bounds("diff-hunks").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("new-pull-commit").is_some());
    assert!(cx.debug_bounds("commit-files").is_some());
    assert!(cx.debug_bounds("detail-copy-sha").is_some());

    click(cx, "diff-expand-toggle");
    assert!(cx.debug_bounds("new-pull-commit").is_none());
    click(cx, "new-pull-tab-files");
    assert!(
        cx.debug_bounds("new-pull-file").is_some(),
        "the Files tab reopened collapsed"
    );
    click(cx, "new-pull-tab-commits");
    assert!(
        cx.debug_bounds("new-pull-commit").is_some() && cx.debug_bounds("commit-files").is_some(),
        "returning to Commits shows the normal layout"
    );

    click(cx, "new-pull-tab-overview");
    assert!(cx.debug_bounds("new-pull-overview").is_some());
}

/// The Description wand runs on the source branch against its base, and the
/// generated text lands in the open form's Description field.
#[gpui::test]
fn the_description_wand_runs_on_the_branch_pair(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;
    use warp_station::net::WandKind;

    let (store, net_rx) = scratch_store(cx, "new-pull-wand", vec![entry("alpha", "/probe/alpha")]);
    let home = PathBuf::from(std::env::var_os("HOME").expect("scratch home"));
    common::install_fake_warp_agent(&home);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.set_new_pull_branches("feat/x".into(), "main".into(), cx);
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}
    assert!(
        cx.debug_bounds("new-pull-description-wand").is_some(),
        "the wand draws in the Description box"
    );
    click(cx, "new-pull-description-wand");
    let mut started = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::Wand {
            kind,
            folder,
            pull_range,
            ..
        } = command
        {
            started = Some((kind, folder, pull_range));
        }
    }
    let (kind, folder, range) = started.expect("the click starts a wand run");
    assert_eq!(kind, WandKind::PullDescription);
    assert_eq!(folder, PathBuf::from("/probe/alpha"));
    assert_eq!(
        range,
        Some(("main".to_string(), "feat/x".to_string())),
        "the run names the form's base and source"
    );

    cx.update_entity(&store, |s: &mut Store, _| {
        s.new_pull_description_draft = Some("Generated description".into());
    });
    draw(cx);
    cx.read_entity(&store, |s, _| {
        assert!(
            s.new_pull_description_draft.is_none(),
            "the open form drains the draft into Description"
        );
    });
}

/// Create refuses a blank title and two of the same branch before it spends a
/// process, and says why on Overview.
#[gpui::test]
fn the_form_refuses_what_gh_would_refuse(cx: &mut TestAppContext) {
    let (store, net_rx) =
        scratch_store(cx, "new-pull-refuse", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");
    while net_rx.try_recv().is_ok() {}

    // the source and the base both start on main
    click(cx, "new-pull-create");
    assert!(
        cx.debug_bounds("new-pull-error").is_some(),
        "two of the same branch is refused"
    );
    assert!(sent_creates(&net_rx).is_empty(), "nothing is sent");

    cx.update_entity(&store, |s: &mut Store, cx| {
        if let Some(form) = s.new_pull.as_mut() {
            form.head = "feat/x".into();
        }
        cx.notify();
    });
    draw(cx);
    click(cx, "new-pull-create");
    assert!(
        sent_creates(&net_rx).is_empty(),
        "an empty title is refused"
    );
    assert!(cx.debug_bounds("new-pull-error").is_some());
}

/// The reviewer field completes from GitHub's assignable logins, and the
/// picked login rides the create request.
#[gpui::test]
fn the_reviewer_field_completes_from_the_people_list(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(
        cx,
        "new-pull-reviewer",
        vec![entry("alpha", "/probe/alpha")],
    );
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");
    // the form asked for the list; hand the answer over the way the net
    // thread does
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GithubAssigneesLoaded {
                folder: "/probe/alpha".into(),
                assignees: vec!["mert".into(), "zeynep".into()],
            },
            cx,
        );
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        if let Some(form) = s.new_pull.as_mut() {
            form.head = "feat/x".into();
            form.base = "main".into();
        }
        cx.notify();
    });
    draw(cx);

    click(cx, "new-pull-reviewer");
    cx.simulate_input("me");
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-reviewer-suggestion-0").is_some(),
        "the filtered list is up"
    );
    assert!(
        cx.debug_bounds("new-pull-reviewer-suggestion-1").is_none(),
        "only the matching login is offered"
    );
    // Escape closes the list; clearing the field brings every login back
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-reviewer-suggestions").is_none(),
        "Escape closes the list"
    );
    cx.simulate_keystrokes("ctrl-a backspace");
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-reviewer-suggestion-1").is_some(),
        "an empty query lists every login"
    );
    // Down moves the highlight and Enter takes it
    cx.simulate_keystrokes("down enter");
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-reviewer-suggestions").is_none(),
        "Enter takes the highlighted row"
    );

    click(cx, "new-pull-title");
    cx.simulate_keystrokes("p i c k  space r e v i e w e r");
    draw(cx);
    click(cx, "new-pull-create");
    let sent = sent_creates(&net_rx);
    assert_eq!(sent.len(), 1, "one create");
    assert_eq!(
        sent[0].reviewer.as_deref(),
        Some("zeynep"),
        "the keyboard-picked login rides the create"
    );
}

/// Create sends one request and the new pull request takes the pane, with the
/// list back on Open.
#[gpui::test]
fn creating_sends_one_request_and_selects_it(cx: &mut TestAppContext) {
    let (store, net_rx) =
        scratch_store(cx, "new-pull-create", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");
    cx.update_entity(&store, |s: &mut Store, cx| {
        if let Some(form) = s.new_pull.as_mut() {
            form.head = "feat/x".into();
            form.base = "main".into();
        }
        cx.notify();
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}

    click(cx, "new-pull-title");
    cx.simulate_keystrokes("a d d  space t h e  space t h i n g");
    draw(cx);
    click(cx, "new-pull-create");

    let sent = sent_creates(&net_rx);
    assert_eq!(sent.len(), 1, "one create");
    assert_eq!(sent[0].title, "add the thing");
    assert_eq!(sent[0].head, "feat/x");
    assert_eq!(sent[0].base, "main");
    assert!(!sent[0].draft);

    // gh's refusal comes back in the form, and the form stays open
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubPullCreated {
                folder: "/probe/alpha".into(),
                request: Box::new(sent[0].clone()),
                result: Err("no permission on the base".into()),
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-error").is_some(),
        "gh's words show"
    );

    // Create as draft rides the same verb
    click(cx, "new-pull-primary-menu");
    assert!(cx.debug_bounds("new-pull-menu").is_some());
    click(cx, "new-pull-menu-draft");
    let drafts = sent_creates(&net_rx);
    assert_eq!(drafts.len(), 1, "one more create");
    assert!(drafts[0].draft, "the menu's draft item drafts");

    // gh answers with the number it created
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubPullCreated {
                folder: "/probe/alpha".into(),
                request: Box::new(sent[0].clone()),
                result: Ok(7),
            },
            cx,
        );
    });
    draw(cx);

    assert!(cx.debug_bounds("new-pull").is_none(), "the form closes");
    assert!(
        cx.debug_bounds("pull-request").is_some(),
        "the new pull request shows"
    );
    assert_eq!(
        store.read_with(cx, |s, _| s.open_pull.as_ref().map(|o| o.item.number)),
        Some(7)
    );
    assert!(
        !store.read_with(cx, |s, _| s.pull_created),
        "the list drained the flag"
    );
}

/// Below 900 px of pane the form takes it whole, and Back and Escape return to
/// the list.
#[gpui::test]
fn the_form_takes_the_narrow_pane(cx: &mut TestAppContext) {
    let (store, _net_rx) =
        scratch_store(cx, "new-pull-narrow", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(760.)));
    draw(cx);
    click(cx, "detail-tab-pulls");
    draw(cx);
    click(cx, "list-new");
    draw(cx);

    assert!(cx.debug_bounds("new-pull").is_some());
    assert!(cx.debug_bounds("pr-list").is_none(), "the list steps aside");
    assert!(cx.debug_bounds("new-pull-back").is_some(), "Back is here");

    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull").is_none(),
        "Escape leaves the form"
    );
    assert!(cx.debug_bounds("pr-list").is_some());
}

/// The Issues tab is the same workbench: the 320 list, the selected issue's
/// detail beside it, one `gh issue view` for the row that is picked.
#[gpui::test]
fn the_issue_workbench_shows_the_selected_issue(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "issue-bench", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 2, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    while net_rx.try_recv().is_ok() {}
    click(cx, "detail-tab-issues");

    assert!(
        cx.debug_bounds("issue-list-column").is_some(),
        "the work list"
    );
    assert!(cx.debug_bounds("issue-list").is_some());
    assert!(
        cx.debug_bounds("issue-detail").is_some(),
        "the first row is the selection"
    );
    assert_eq!(
        store.read_with(cx, |s, _| s.open_issue.as_ref().map(|o| o.item.number)),
        Some(100)
    );
    assert_eq!(
        sent_issue_asks(&net_rx),
        [100],
        "one gh issue view for the selected row"
    );

    // the answer fills the detail: description, state strip, thread
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubIssueLoaded {
                folder: "/probe/alpha".into(),
                number: 100,
                issue: Some(Box::new(warp_station_core::github::GitHubIssue {
                    number: 100,
                    title: "item 100".into(),
                    url: "https://example.invalid/100".into(),
                    state: "OPEN".into(),
                    author: Some("engin".into()),
                    labels: vec!["bug".into()],
                    assignees: vec!["mert".into()],
                    created_at: None,
                    updated_at: None,
                    body: "What it does".into(),
                    comments: vec![warp_station_core::github::GitHubComment {
                        author: "mert".into(),
                        created_at: None,
                        body: "Same here".into(),
                    }],
                })),
            },
            cx,
        );
    });
    draw(cx);
    assert!(cx.debug_bounds("issue-description").is_some());
    assert!(cx.debug_bounds("issue-status").is_some());
    assert!(cx.debug_bounds("issue-open").is_some(), "the one primary");

    // a press picks that row, and asks for it
    click(cx, "Issue-gh-101");
    assert_eq!(
        store.read_with(cx, |s, _| s.open_issue.as_ref().map(|o| o.item.number)),
        Some(101)
    );
    assert_eq!(sent_issue_asks(&net_rx), [101]);
}

/// Below 900 px of pane the Issues tab is one column with Back, like the pull
/// request's.
#[gpui::test]
fn a_narrow_issue_pane_keeps_one_column_and_back(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "issue-narrow", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 2, cx);
    let cx = open_window(&store, cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(760.)));
    draw(cx);
    click(cx, "detail-tab-issues");
    draw(cx);

    assert!(
        cx.debug_bounds("issue-list").is_some(),
        "the list has the tab"
    );
    assert!(
        cx.debug_bounds("issue-detail").is_none(),
        "nothing is selected in a narrow pane"
    );

    click(cx, "Issue-gh-100");
    draw(cx);
    assert!(cx.debug_bounds("issue-detail").is_some());
    assert!(
        cx.debug_bounds("issue-list").is_none(),
        "the list steps aside"
    );
    assert!(
        cx.debug_bounds("issue-detail-back").is_some(),
        "Back is here"
    );

    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("issue-list").is_some(), "Escape goes back");
    assert!(cx.debug_bounds("issue-detail").is_none());
}

/// The Files rail is a column beside the diff on a wide detail, and a band
/// above it under 900 px of column — the workbench's column is `pane - 320`, so
/// a 1500 px window is already under it.
#[gpui::test]
fn the_files_rail_stacks_under_900(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "rail-stack", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");

    let mut pull = ready_pull(0);
    pull.files = vec![warp_station_core::github::GitHubFilePatch {
        path: "src/main.rs".into(),
        status: "M".into(),
        additions: 2,
        deletions: 1,
        patch: String::new(),
    }];
    pull.commits = vec![warp_station_core::github::GitHubCommit {
        oid: "abc1234def".into(),
        headline: "Add the thing".into(),
        author: Some("engin".into()),
        committed_at: None,
    }];
    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(pull);
        cx.notify();
    });
    draw(cx);
    click(cx, "pull-tab-files");

    // 1920 px: the pane is 1412 and the column 1092, so the rail is a column
    assert!(cx.debug_bounds("pull-files").is_some());
    assert!(
        cx.debug_bounds("pull-files-band").is_none(),
        "a wide column keeps the rail beside the diff"
    );

    // 1500 px: the pane is 992 and the column 672, so the rail is a band
    cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(960.)));
    draw(cx);
    let band = cx
        .debug_bounds("pull-files-band")
        .expect("a narrow column stacks the rail");
    assert!(
        band.size.width >= gpui::px(600.),
        "the band spans the whole 672 px column, not a 240 px rail: {}",
        band.size.width
    );
    assert_eq!(band.size.height, gpui::px(180.), "a bounded band");
    assert!(
        cx.debug_bounds("pull-files").is_some(),
        "its rows still draw"
    );

    // the commit's inner rail follows the same rule
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.pull_commit_files.insert(
            ("/probe/alpha".into(), "abc1234def".into()),
            Some(vec![warp_station_core::github::GitHubFilePatch {
                path: "src/main.rs".into(),
                status: "M".into(),
                additions: 2,
                deletions: 1,
                patch: String::new(),
            }]),
        );
        cx.notify();
    });
    click(cx, "pull-tab-commits");
    assert!(cx.debug_bounds("pull-commit-files-band").is_some());
}

/// The composer posts what was typed, and a landed comment empties it.
#[gpui::test]
fn the_comment_composer_posts_its_words(cx: &mut TestAppContext) {
    use warp_station_core::github::PullAction;

    let (store, net_rx) = scratch_store(cx, "pull-comment", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(ready_pull(0));
        cx.notify();
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}

    // the composer sits under the description, so the window has to be tall
    // enough for its bounds to be inside the overview's viewport
    cx.simulate_resize(gpui::size(gpui::px(1920.), gpui::px(1600.)));
    draw(cx);
    click(cx, "pull-comment-field");
    cx.simulate_keystrokes("n i c e");
    draw(cx);
    click(cx, "pull-comment");
    assert_eq!(
        sent_actions(&net_rx),
        [PullAction::Comment("nice".into())],
        "the composer sends its words"
    );

    settle(&store, PullAction::Comment(String::new()), cx);
    assert!(
        !store.read_with(cx, |s, _| s.pull_comment_sent),
        "the view drains the flag"
    );
}

/// Merging can't be undone: the first press arms, the second sends, and a
/// failing check leaves the button dead.
#[gpui::test]
fn the_merge_takes_two_presses_and_passing_checks(cx: &mut TestAppContext) {
    use warp_station_core::github::{CheckState, GitHubCheck};

    let (store, net_rx) = scratch_store(cx, "merge", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    click(cx, "PR-gh-0");

    let mut blocked = ready_pull(0);
    blocked.checks.push(GitHubCheck {
        name: "build".into(),
        state: CheckState::Failed,
        url: None,
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(blocked);
        cx.notify();
    });
    draw(cx);
    click(cx, "pull-checks-toggle");
    assert!(
        cx.debug_bounds("pull-checks").is_some(),
        "View checks opens the rows"
    );
    click(cx, "pull-merge");
    click(cx, "pull-merge");
    assert!(sent_merges(&net_rx).is_empty(), "a failed check blocks it");

    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(ready_pull(0));
        cx.notify();
    });
    draw(cx);
    click(cx, "pull-merge");
    assert!(sent_merges(&net_rx).is_empty(), "the first press only arms");
    click(cx, "pull-merge");
    assert_eq!(sent_merges(&net_rx), [0]);
    click(cx, "pull-merge");
    assert!(sent_merges(&net_rx).is_empty(), "one merge at a time");
}

/// The filter narrows as it is typed, says when nothing matches, and Clear
/// filter and Escape both bring the rows back. Its letters stay out of the
/// row keymap.
#[gpui::test]
fn the_issue_filter_narrows_the_rows(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "filter", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 2, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-issues");
    assert!(cx.debug_bounds("Issue-gh-100").is_some());
    assert!(cx.debug_bounds("Issue-gh-101").is_some());

    click(cx, "issue-filter");
    cx.simulate_keystrokes("1 0 1");
    draw(cx);
    assert!(cx.debug_bounds("Issue-gh-100").is_none());
    assert!(cx.debug_bounds("Issue-gh-101").is_some());

    cx.simulate_keystrokes("c");
    draw(cx);
    assert!(
        cx.debug_bounds("detail-tab-issues-panel").is_some(),
        "c stays in the field instead of opening Changes"
    );
    assert!(cx.debug_bounds("issue-clear-filter").is_some());

    click(cx, "issue-clear-filter");
    draw(cx);
    assert!(cx.debug_bounds("Issue-gh-100").is_some());

    click(cx, "issue-filter");
    cx.simulate_keystrokes("1 0 1");
    draw(cx);
    assert!(cx.debug_bounds("Issue-gh-100").is_none());
    cx.simulate_keystrokes("escape");
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("Issue-gh-100").is_some(),
        "Escape clears it"
    );
}

/// The design's Issues toolbar does not depend on the row count: an empty list
/// keeps Filter issues, Sort and the New verb when a create target is known.
/// Pull requests still carry no filter.
#[gpui::test]
fn the_issues_toolbar_survives_an_empty_list(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "empty-issues", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);

    click(cx, "detail-tab-issues");
    assert!(
        cx.debug_bounds("issue-filter").is_some(),
        "Filter issues stays on an empty list"
    );
    assert!(
        cx.debug_bounds("issue-sort").is_some(),
        "Sort stays on an empty list"
    );
    assert!(
        cx.debug_bounds("list-new").is_some(),
        "a known GitHub target keeps New issue"
    );
    assert!(
        cx.debug_bounds("issue-list").is_none(),
        "there are no rows to list"
    );
    click(cx, "issue-sort");
    assert!(
        cx.debug_bounds("issue-sort-menu").is_some(),
        "the sort menu opens over the empty state"
    );

    click(cx, "detail-tab-pulls");
    assert!(
        cx.debug_bounds("issue-filter").is_none(),
        "the design gives pull requests no filter"
    );
}

/// The menu marks the sort, a pick is remembered, and an outside press closes it.
#[gpui::test]
fn the_issue_sort_is_remembered(cx: &mut TestAppContext) {
    use warp_station_core::activity::IssueSort;

    let (store, _net_rx) = scratch_store(cx, "sort", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 2, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-issues");

    click(cx, "issue-sort");
    assert!(cx.debug_bounds("issue-sort-menu").is_some());
    click(cx, "issue-sort-comments");
    assert!(cx.debug_bounds("issue-sort-menu").is_none());
    assert_eq!(
        store.read_with(cx, |s, _| s.settings().repos.issue_sort),
        Some("comments".to_string())
    );
    assert_eq!(
        store.read_with(cx, |s, _| s.issue_sort()),
        IssueSort::Comments
    );

    click(cx, "issue-sort");
    click(cx, "detail-tab-issues");
    assert!(cx.debug_bounds("issue-sort-menu").is_none());
}

/// Closed asks once, shows its rows, and a closed pull request opens in the
/// pane like an open one — the state pill says which it is.
#[gpui::test]
fn the_closed_list_loads_when_it_is_asked_for(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "closed", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    while net_rx.try_recv().is_ok() {}

    click(cx, "pr-state-closed");
    draw(cx);
    let mut asked = 0;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::GitHubClosed { pull_requests, .. } = command {
            assert!(pull_requests);
            asked += 1;
        }
    }
    assert_eq!(asked, 1, "one ask however many frames draw");

    cx.update_entity(&store, |s: &mut Store, cx| {
        use warp_station_core::activity::{ActivityItem, ActivitySource};
        let rows: Vec<ActivityItem> = [github_item(7, true)]
            .iter()
            .map(ActivityItem::of_github)
            .collect();
        s.closed.insert(
            ("/probe/alpha".to_string(), true, ActivitySource::GitHub),
            std::sync::Arc::new(rows),
        );
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("PR-gh-7").is_some());
    assert!(cx.debug_bounds("PR-gh-0").is_none());

    click(cx, "PR-gh-7");
    assert!(
        cx.debug_bounds("pull-request").is_some(),
        "a closed row opens its own detail"
    );

    click(cx, "pr-state-open");
    assert!(cx.debug_bounds("PR-gh-0").is_some());
}

fn select(store: &gpui::Entity<Store>, folder: &str, cx: &mut gpui::VisualTestContext) {
    store.update(cx, |s: &mut Store, cx| s.select_repo(folder, cx));
    draw(cx);
}

/// A job belongs to its repository: moving away keeps it running and leaves the
/// other repository free, and the job's row, tab and button all say so.
#[gpui::test]
fn a_job_stays_with_its_repository(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(
        cx,
        "jobs",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    let cx = open_window(&store, cx);
    draw(cx);
    select(&store, "/probe/alpha", cx);
    store.update(cx, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/alpha", cx);
        s.show_repo_tab(None, cx);
        s.open_detail_tab(WorkspaceTab::Changes, cx);
    });
    draw(cx);
    select(&store, "/probe/alpha", cx);
    while net_rx.try_recv().is_ok() {}

    store.update(cx, |s: &mut Store, _| s.scanning = false);
    click(cx, "rail-Fetch");
    assert_eq!(store.read_with(cx, |s, _| s.running_job()), Some("fetch"));
    assert!(
        cx.debug_bounds("repo-row-job-0").is_some(),
        "the row says so"
    );
    assert!(
        cx.debug_bounds("repo-strip-job-0").is_some(),
        "so does the tab"
    );
    assert_eq!(
        store.read_with(cx, |s, _| s.activity()),
        Some("Fetching alpha".to_string())
    );

    click(cx, "rail-Fetch");
    let sent = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter(|command| matches!(command, NetCommand::Git { .. }))
        .count();
    assert_eq!(sent, 1, "one job per repository");

    select(&store, "/probe/beta", cx);
    assert!(!store.read_with(cx, |s, _| s.git_busy()), "beta is free");
    assert_eq!(
        store.read_with(cx, |s, _| s.git_jobs.get("/probe/alpha").copied()),
        Some("fetch"),
        "and alpha is still running"
    );
    click(cx, "rail-Fetch");
    assert_eq!(
        store.read_with(cx, |s, _| s.activity()),
        Some("2 running".to_string())
    );
}

/// A landed job holds its past tense for a moment and only on its own repo.
#[gpui::test]
fn a_landed_job_says_so_for_a_moment(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "landed",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.git_jobs.insert("/probe/alpha".into(), "pull");
        s.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "pull",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
    });
    assert_eq!(
        cx.read_entity(&store, |s, _| s.finished_job()),
        Some("pull")
    );
    assert!(!cx.read_entity(&store, |s, _| s.git_busy()));

    cx.update_entity(&store, |s: &mut Store, cx| s.select_repo("/probe/beta", cx));
    assert_eq!(cx.read_entity(&store, |s, _| s.finished_job()), None);

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&store, |s, _| s.finished_job()), None);
}

/// A failed job leaves no past tense behind: the toast says what went wrong.
#[gpui::test]
fn a_failed_job_shows_no_success(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "failed", vec![entry("alpha", "/probe/alpha")]);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.git_jobs.insert("/probe/alpha".into(), "push");
        s.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "push",
                error: Some("rejected".into()),
                ok: false,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
    });
    assert_eq!(cx.read_entity(&store, |s, _| s.finished_job()), None);
    assert!(!cx.read_entity(&store, |s, _| s.git_busy()));
}

/// The menu adds tags up, the button names what is on, and Any lets go.
#[gpui::test]
fn the_tag_menu_filters_the_list(cx: &mut TestAppContext) {
    let mut rust = entry("alpha", "/probe/alpha");
    rust.tags = vec!["rust".into()];
    let mut web = entry("beta", "/probe/beta");
    web.tags = vec!["web".into()];
    let (store, _net_rx) = scratch_store(cx, "tag-menu", vec![rust, web]);
    let cx = open_window(&store, cx);
    draw(cx);

    click(cx, "tag-button");
    assert!(cx.debug_bounds("tag-menu").is_some());
    click(cx, "tag-pick-rust");
    assert!(cx.debug_bounds("tag-menu").is_some(), "a pick stays open");
    assert!(cx.debug_bounds("repo-row-1").is_none(), "web left the list");

    click(cx, "tag-pick-web");
    assert!(cx.debug_bounds("repo-row-1").is_some(), "tags add up");

    click(cx, "tag-any");
    assert!(cx.debug_bounds("tag-menu").is_none());
    assert!(store.read_with(cx, |s, _| s.tag_filters.is_empty()));
}

/// The sort menu keeps the design's three orders readable as their own run,
/// with the app's data-shaped orders below a rule instead of mixed in.
#[gpui::test]
fn the_sort_menu_separates_the_designs_orders(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "sort-groups", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    draw(cx);

    click(cx, "sort-button");
    draw(cx);
    assert!(cx.debug_bounds("sort-menu").is_some());

    // The design's three, in the design's order.
    let design = ["Last activity", "Name", "Attention first"];
    let mut last = None;
    for label in design {
        let key = match label {
            "Last activity" => "sort-mode-Last activity",
            "Name" => "sort-mode-Name",
            _ => "sort-mode-Attention first",
        };
        let at = cx
            .debug_bounds(key)
            .unwrap_or_else(|| panic!("{key} renders"));
        if let Some(previous) = last {
            assert!(at.origin.y > previous, "{label} follows the one before it");
        }
        last = Some(at.origin.y);
    }
    // The app's own orders come after, and the first one sits below the rule.
    let app = cx
        .debug_bounds("sort-mode-Changes")
        .expect("the app's own order renders");
    let design_last = last.expect("the design's orders rendered");
    assert!(
        f32::from(app.origin.y) > f32::from(design_last) + 6.,
        "a rule separates the design's run from the app's: {} vs {}",
        app.origin.y,
        design_last
    );
}

/// A store with no tags has nothing to filter by, so the menu says so instead
/// of opening on a single "Any" row that can only close it again.
#[gpui::test]
fn the_tag_menu_explains_an_empty_store(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "tag-empty", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    draw(cx);

    click(cx, "tag-button");
    draw(cx);
    assert!(
        cx.debug_bounds("tag-menu").is_some(),
        "the button still opens its menu"
    );
    assert!(
        cx.debug_bounds("tag-empty").is_some(),
        "the menu names the empty state"
    );
    assert!(
        cx.debug_bounds("tag-any").is_none(),
        "a lone Any row is a menu that can only close itself"
    );

    // With a filter still on, Any is the way to let go of it and must stay.
    cx.update_entity(&store, |s, cx| {
        s.toggle_tag_filter("ghost", cx);
    });
    draw(cx);
    assert!(
        cx.debug_bounds("tag-any").is_some(),
        "Any stays reachable while a filter is on"
    );
}

/// Open tabs come back on restart, and one whose repo left the list doesn't.
#[gpui::test]
fn repo_tabs_come_back_after_a_restart(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(
        cx,
        "tabs-saved",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/beta", cx);
        s.open_repo_tab("/probe/alpha", cx);
    });
    let saved = cx.read_entity(&store, |s, _| s.settings().repos.repo_tabs.clone());
    assert_eq!(
        saved,
        Some(vec!["/probe/beta".to_string(), "/probe/alpha".to_string()])
    );

    // a second run over the same settings file, before its scan lands
    let scratch = scratch_path("tabs-saved");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
        );
        store.scanning = true;
        store.replace_repos(Vec::new());
        store
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.ensure_row_selected(cx);
        assert!(s.repo_tabs.is_empty(), "no repo has landed yet");

        s.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        s.ensure_row_selected(cx);
        assert_eq!(s.repo_tabs.len(), 1, "alpha lands");
        assert_eq!(
            s.settings().repos.repo_tabs.map(|tabs| tabs.len()),
            Some(2),
            "beta may still land"
        );

        s.scanning = false;
        s.ensure_row_selected(cx);
        assert_eq!(s.repo_tabs.len(), 1);
    });
    assert_eq!(
        cx.read_entity(&store, |s, _| s.settings().repos.repo_tabs),
        Some(vec!["/probe/alpha".to_string()]),
        "the scan settled and beta is gone"
    );
}

/// A drag on the list's edge moves it inside the bounds, and the width is kept.
#[gpui::test]
fn the_list_edge_drags_inside_its_bounds(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};

    let (store, _net_rx) = scratch_store(cx, "width", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    draw(cx);
    let before = cx
        .debug_bounds("repos-list-pane")
        .expect("the list")
        .size
        .width;
    let handle = cx.debug_bounds("list-resize").expect("the handle").center();

    let drag_to = |x: f32, cx: &mut gpui::VisualTestContext| {
        cx.simulate_event(MouseDownEvent {
            position: handle,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        let target = point(px(x), handle.y);
        for position in [point(handle.x + px(8.), handle.y), target, target] {
            cx.simulate_event(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            });
        }
        cx.simulate_event(MouseUpEvent {
            position: target,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        cx.run_until_parked();
        draw(cx);
    };

    let left = cx.debug_bounds("repos-list-pane").unwrap().origin.x;
    drag_to(f32::from(left) + 380., cx);
    let moved = cx.debug_bounds("repos-list-pane").unwrap().size.width;
    assert!(moved != before, "the drag moved it: {moved:?}");
    assert_eq!(moved, px(380.));
    assert_eq!(
        store.read_with(cx, |s, _| s.settings().repos.list_width),
        Some(380.)
    );

    let handle_now = cx.debug_bounds("list-resize").unwrap().center();
    assert!(handle_now.x < handle.x);
}

/// An integration that is off takes its GitHub tabs and its Overview card
/// along, and anything still asking for one of those tabs lands on Overview.
/// Pipelines is every repository's tab and brings its own empty state.
#[gpui::test]
fn the_integration_switches_take_their_tabs_along(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "tabs-off", vec![entry("alpha", "/probe/alpha")]);
    // GitHub data alone must not put a row on Overview while the switch is off
    seed_github(&store, "/probe/alpha", 1, 1, cx);
    cx.read_entity(&store, |s, _| {
        s.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = false;
        });
    });
    let cx = open_window(&store, cx);
    assert!(
        cx.debug_bounds("insp-github-open").is_none(),
        "the GitHub rows leave with the switch"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_detail_tab(WorkspaceTab::Issues, cx);
    });
    draw(cx);
    draw(cx);

    assert!(cx.debug_bounds("detail-tab-issues").is_none());
    assert!(cx.debug_bounds("detail-tab-pulls").is_none());
    assert!(
        cx.debug_bounds("detail-tab-pipelines").is_some(),
        "Pipelines is always a tab"
    );
    assert!(
        cx.debug_bounds("detail-tab-overview-panel").is_some(),
        "a tab that is gone falls back to Overview"
    );

    click(cx, "detail-tab-pipelines");
    draw(cx);
    assert!(
        cx.debug_bounds("detail-tab-pipelines-panel").is_some(),
        "the empty Pipelines tab opens like any other"
    );
}

#[gpui::test]
fn the_overview_links_open_their_tab(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "links", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 4, cx);
    let cx = open_window(&store, cx);
    let visit = |cx: &mut gpui::VisualTestContext, link: &'static str, panel: &'static str| {
        click(cx, link);
        draw(cx);
        assert!(cx.debug_bounds(panel).is_some(), "{link} opens {panel}");
        click(cx, "detail-tab-overview");
    };

    visit(cx, "insp-commit", "detail-tab-changes-panel");
    visit(cx, "insp-github-open", "detail-tab-issues-panel");
}

/// The head owns the filled primary, but the Overview's Open in card lists
/// every way in — the primary included, so VS Code is reachable from both.
#[gpui::test]
fn the_open_in_card_lists_the_primary_launcher_too(cx: &mut TestAppContext) {
    let (store, _net_rx) =
        scratch_store(cx, "open-in-primary", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);

    assert!(
        cx.debug_bounds("insp-primary").is_some(),
        "the head still carries the filled primary"
    );
    assert!(
        cx.debug_bounds("insp-launch-Open in VS Code").is_some(),
        "VS Code is also a tile in the Open in card"
    );
    for tile in [
        "insp-launch-Open folder",
        "insp-launch-Open terminal",
        "insp-launch-Notes for this repo",
    ] {
        assert!(cx.debug_bounds(tile).is_some(), "{tile} renders");
    }
}

/// With no issues the card's latest pull request opens the pull request
/// itself, not its list: the pane is the one detail surface.
#[gpui::test]
fn the_latest_pull_request_opens_its_detail(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "links-prs", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 2, 0, cx);
    let cx = open_window(&store, cx);

    assert!(cx.debug_bounds("insp-github-open").is_none());
    click(cx, "insp-open-pr");
    draw(cx);

    assert!(cx.debug_bounds("pull-request").is_some());
}

#[gpui::test]
fn the_uncommitted_row_reviews_in_changes(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "links-files", vec![entry("alpha", "/probe/alpha")]);
    cx.update_entity(&store, |s: &mut Store, _| {
        let status_files = (0..4)
            .map(|n| warp_station_core::model::GitChangedFile {
                path: format!("src/file{n}.rs"),
                status_code: ".M".into(),
                additions: None,
                deletions: None,
            })
            .collect();
        s.selected_repo = Some("/probe/alpha".into());
        s.set_changes(Some(warp_station_core::model::GitChangeSnapshot {
            status_files,
            ..Default::default()
        }));
        s.changes_loaded_for = Some("/probe/alpha".into());
    });
    let cx = open_window(&store, cx);

    click(cx, "insp-commit");
    draw(cx);

    assert!(cx.debug_bounds("detail-tab-changes-panel").is_some());
}

/// Azure only reaches Overview when its latest run failed; the row opens the
/// Pipelines tab, where the rest of the project lives.
#[gpui::test]
fn a_failed_azure_run_opens_its_pipelines(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "azure-rail", vec![entry("alpha", "/probe/alpha")]);
    let cx = open_window(&store, cx);
    assert!(cx.debug_bounds("insp-azure-row").is_none());

    let seed = |cx: &mut gpui::VisualTestContext, failed: bool| {
        cx.update_entity(&store, |s: &mut Store, cx| {
            let snapshot = warp_station_core::azure::AzureSnapshot {
                available: true,
                pipelines: vec![warp_station_core::azure::PipelineRun {
                    id: 7,
                    build_number: "20261102.3".into(),
                    definition_name: Some("Build and test".into()),
                    result: failed.then(|| "failed".to_string()),
                    status: Some("completed".into()),
                    ..Default::default()
                }],
                ..Default::default()
            };
            s.azure_by_folder
                .insert("/probe/alpha".to_string(), std::sync::Arc::new(snapshot));
            cx.notify();
        });
        draw(cx);
    };

    seed(cx, false);
    assert!(
        cx.debug_bounds("insp-azure-row").is_none(),
        "a green run leaves the card quiet"
    );

    seed(cx, true);
    assert!(cx.debug_bounds("insp-azure-row").is_some());
    click(cx, "insp-azure-open");
    assert!(cx.debug_bounds("detail-tab-pipelines-panel").is_some());
    assert!(
        cx.debug_bounds("pipeline-run-0").is_some(),
        "the Pipelines tab lists the recent runs"
    );
    assert!(
        cx.debug_bounds("refresh-button").is_some(),
        "the list head above the tab carries the one refresh"
    );
}

/// Nothing waiting says so, once, instead of an empty card.
#[gpui::test]
fn a_clean_tree_says_there_is_nothing_to_do(cx: &mut TestAppContext) {
    let mut repo = entry("alpha", "/probe/alpha");
    repo.git_modified_count = 0;
    repo.git_to_push_count = 0;
    let (store, _net_rx) = scratch_store(cx, "needs-clean", vec![repo]);
    let cx = open_window(&store, cx);

    assert!(cx.debug_bounds("insp-needs-clean").is_some());
    assert!(cx.debug_bounds("insp-uncommitted").is_none());
    assert!(cx.debug_bounds("insp-pull").is_none());
    assert!(cx.debug_bounds("insp-push").is_none());
}

/// The wand's draft renders in place, and only Save touches the file.
#[gpui::test]
fn a_readme_draft_saves_or_discards_from_its_tab(cx: &mut TestAppContext) {
    let repo_dir = std::env::temp_dir().join(format!(
        "warp-station-probe-split-readme-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&repo_dir).expect("scratch repo");
    let readme = repo_dir.join("README.md");
    std::fs::write(&readme, "# Old\n").expect("seed README");

    let folder = repo_dir.to_string_lossy().to_string();
    let (store, _net_rx) = scratch_store(cx, "readme", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);
    assert!(
        cx.debug_bounds("readme-card").is_some(),
        "the README card is on Overview"
    );
    assert!(
        cx.debug_bounds("readme-save").is_none(),
        "nothing to save without a draft"
    );

    let draft = |cx: &mut gpui::VisualTestContext, text: &str| {
        cx.update_entity(&store, |s: &mut Store, cx| {
            s.readme_draft = Some(text.to_string());
            cx.notify();
        });
        draw(cx);
    };

    draft(cx, "# Discarded");
    click(cx, "readme-discard");
    assert!(cx.read_entity(&store, |s, _| s.readme_draft.is_none()));
    assert_eq!(std::fs::read_to_string(&readme).unwrap(), "# Old\n");

    draft(cx, "# New");
    click(cx, "readme-save");
    assert_eq!(std::fs::read_to_string(&readme).unwrap(), "# New\n");
    assert!(
        cx.debug_bounds("readme-save").is_none(),
        "the draft is spent once saved"
    );

    let _ = std::fs::remove_dir_all(&repo_dir);
}

/// A press on the README card selects text; it must not take the window down.
#[gpui::test]
fn clicking_the_readme_card_keeps_the_window_alive(cx: &mut TestAppContext) {
    let repo_dir = std::env::temp_dir().join(format!(
        "warp-station-probe-split-readme-click-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&repo_dir).expect("scratch repo");
    std::fs::write(
        repo_dir.join("README.md"),
        "# Alpha\n\nSome words to select.\n",
    )
    .expect("seed README");

    let folder = repo_dir.to_string_lossy().to_string();
    let (store, _net_rx) = scratch_store(cx, "readme-click", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);

    let bounds = cx.debug_bounds("readme-pane").expect("the card draws");
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);

    assert!(
        cx.debug_bounds("readme-card").is_some(),
        "the card survives the press"
    );
    let _ = std::fs::remove_dir_all(&repo_dir);
}

#[gpui::test]
fn an_empty_list_says_why(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "empty", Vec::new());
    let cx = open_window(&store, cx);

    assert!(cx.debug_bounds("repos-empty").is_some());
}

/// Selecting the selected repo changes nothing: it must not throw away the
/// workspace the rail already loaded.
#[gpui::test]
fn selecting_the_selected_repo_keeps_its_workspace(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "reselect", vec![entry("alpha", "/probe/alpha")]);

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.changes_loaded_for = Some("/probe/alpha".into());
        s.select_repo("/probe/alpha", cx);
    });

    assert_eq!(
        cx.read_entity(&store, |s, _| s.changes_loaded_for.clone())
            .as_deref(),
        Some("/probe/alpha")
    );
}

/// A dialog is a layer on top of the split screen: the rail stays behind it,
/// and Escape closes it.
#[gpui::test]
fn dialogs_render_over_the_split_layout(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            scratch_service("split-dialogs_render_over_the_split_layout"),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    let button = cx
        .debug_bounds("add-repo-button")
        .expect("the toolbar offers Add repo");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    draw(cx);

    assert!(
        cx.debug_bounds("add-repo-overlay").is_some(),
        "the dialog opens"
    );
    assert!(
        cx.debug_bounds("repos-detail").is_some(),
        "the detail pane stays behind the dialog"
    );

    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("add-repo-overlay").is_none(),
        "Escape closes the dialog"
    );
}

// ---- repo tabs -------------------------------------------------------------

fn two_repos(cx: &mut TestAppContext) -> (gpui::Entity<Store>, &mut gpui::VisualTestContext) {
    let (store, net_rx) = scratch_store(
        cx,
        "repo-tabs",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    // the channel stays open for the whole probe
    std::mem::forget(net_rx);
    let cx = open_window(&store, cx);
    (store, cx)
}

fn three_repos(cx: &mut TestAppContext) -> (gpui::Entity<Store>, &mut gpui::VisualTestContext) {
    let (store, net_rx) = scratch_store(
        cx,
        "repo-tab-menu",
        vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
            entry("gamma", "/probe/gamma"),
        ],
    );
    // the channel stays open for the whole probe
    std::mem::forget(net_rx);
    let cx = open_window(&store, cx);
    (store, cx)
}

fn active_tab(store: &gpui::Entity<Store>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    cx.read_entity(store, |s, _| s.active_repo_tab.clone())
}

#[gpui::test]
fn opening_and_switching_repo_tabs_keeps_the_sidebar_open(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "the sidebar starts open"
    );

    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    assert_eq!(active_tab(&store, cx).as_deref(), Some("/probe/alpha"));
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "opening a repo tab must not close the sidebar"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/beta", cx);
        s.open_detail_tab(WorkspaceTab::History, cx);
        s.show_repo_tab(None, cx);
        s.show_repo_tab(Some("/probe/alpha".into()), cx);
    });
    draw(cx);
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "switching tabs, detail tabs and back stays on the user's open sidebar"
    );

    cx.simulate_resize(gpui::size(gpui::px(1050.), gpui::px(740.)));
    draw(cx);
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "a compact window on a wide detail tab keeps the user's open sidebar"
    );

    click(cx, "list-toggle");
    assert!(
        cx.debug_bounds("repos-list-pane").is_none(),
        "the explicit toggle still hides the sidebar"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/beta", cx);
        s.show_repo_tab(None, cx);
    });
    draw(cx);
    assert!(
        cx.debug_bounds("repos-list-pane").is_none(),
        "an explicit hide holds across tab changes too"
    );
}

#[gpui::test]
fn a_repo_opens_in_a_tab_with_the_list_kept_open(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    assert!(cx.debug_bounds("repos-list-pane").is_some());

    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    assert_eq!(active_tab(&store, cx).as_deref(), Some("/probe/alpha"));
    assert!(
        cx.debug_bounds("repo-strip-tab-0").is_some(),
        "the tab shows"
    );
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "the list stays open inside a repo tab"
    );
    assert!(
        cx.debug_bounds("refresh-button").is_some(),
        "so does the list head's refresh"
    );

    click(cx, "list-toggle");
    assert!(
        cx.debug_bounds("repos-list-pane").is_none(),
        "the explicit toggle hides the list inside the tab too"
    );
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 1);
}

/// A tab takes its own title's width: a long repo name is not squeezed into a
/// truncated label, and the widest it goes is the kit's strip-tab cap.
#[gpui::test]
fn a_repo_tab_is_as_wide_as_its_title(cx: &mut TestAppContext) {
    let short = "ui";
    let long = "pelican-monorepo-android-scribe";
    let longest = "warp-suite-desktop-applications-monorepo";
    let (store, net_rx) = scratch_store(
        cx,
        "tab-width",
        vec![
            entry(short, "/probe/short"),
            entry(long, "/probe/long"),
            entry(longest, "/probe/longest"),
        ],
    );
    // the channel stays open for the whole probe
    std::mem::forget(net_rx);
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/short", cx);
        s.open_repo_tab("/probe/long", cx);
        s.open_repo_tab("/probe/longest", cx);
    });
    draw(cx);

    let short = cx.debug_bounds("repo-strip-tab-0").expect("short tab");
    let long = cx.debug_bounds("repo-strip-tab-1").expect("long tab");
    let longest = cx.debug_bounds("repo-strip-tab-2").expect("longest tab");
    assert!(
        long.size.width > short.size.width,
        "the width follows the title: {short:?} {long:?}"
    );
    assert!(
        long.size.width > gpui::px(240.),
        "the tab grows past the old 240 px cap, got {:?}",
        long.size.width
    );
    assert!(
        longest.size.width <= gpui::px(320.),
        "and the strip-tab cap holds it: {:?}",
        longest.size.width
    );
}

#[gpui::test]
fn each_view_keeps_its_own_detail_tab(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    click(cx, "detail-tab-changes");
    click(cx, "repo-tab-home");
    assert!(
        cx.debug_bounds("detail-tab-overview-panel").is_some(),
        "Repositories stayed on Overview"
    );

    click(cx, "repo-strip-tab-0");
    assert!(
        cx.debug_bounds("detail-tab-changes-panel").is_some(),
        "the tab stayed on its Changes"
    );
    assert_eq!(selected(&store, cx).as_deref(), Some("/probe/alpha"));
}

#[gpui::test]
fn closing_the_active_tab_hands_over_to_its_neighbour(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/alpha", cx);
        s.open_repo_tab("/probe/beta", cx);
    });
    draw(cx);

    click(cx, "repo-strip-close-1");
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "the last tab hands over to the one before it"
    );
    click(cx, "repo-strip-close-0");
    assert_eq!(active_tab(&store, cx), None);
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "back on the list"
    );
}

#[gpui::test]
fn a_row_goes_to_its_tab_from_inside_a_tab_and_previews_otherwise(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/alpha", cx);
        s.open_repo_tab("/probe/beta", cx);
        s.pick_repo("/probe/alpha", cx);
    });
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "a repo with a tab goes there"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.close_repo_tab("/probe/beta", cx);
        s.pick_repo("/probe/beta", cx);
    });
    assert_eq!(active_tab(&store, cx), None, "one without previews");
    assert_eq!(selected(&store, cx).as_deref(), Some("/probe/beta"));
}

/// The explorer's gestures on a repo row: one press previews the repo in the
/// Repositories tab, a second press (a double click) keeps it in a tab of its
/// own, and the middle button opens a tab without a preview step.
#[gpui::test]
fn a_double_click_keeps_a_repo_and_the_middle_click_opens_its_tab(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    draw(cx);

    double_click(cx, "repo-row-1");
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/beta"),
        "the second press keeps the repo in its own tab"
    );
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 1);

    click(cx, "repo-tab-home");
    assert_eq!(active_tab(&store, cx), None, "back on the list");

    middle_click(cx, "repo-row-0");
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "the middle button opens a tab"
    );
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 2);
}

/// The same second press works from inside a tab: the first press previews
/// the repo back in the Repositories tab, the second keeps it.
#[gpui::test]
fn a_double_click_inside_a_tab_still_keeps_the_repo(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    assert_eq!(active_tab(&store, cx).as_deref(), Some("/probe/alpha"));

    double_click(cx, "repo-row-1");
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/beta"),
        "the second press keeps beta in its own tab"
    );
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 2);
}

#[gpui::test]
fn a_repo_leaving_the_list_takes_its_tab_along(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/alpha", cx);
        s.replace_repos(vec![entry("beta", "/probe/beta")]);
        s.ensure_row_selected(cx);
    });
    draw(cx);
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 0);
    assert_eq!(active_tab(&store, cx), None);
    assert_eq!(selected(&store, cx).as_deref(), Some("/probe/beta"));
}

#[gpui::test]
fn the_tab_keys_walk_the_strip(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "Ctrl+T opens the selected repo"
    );
    cx.simulate_keystrokes("ctrl-1");
    draw(cx);
    assert_eq!(active_tab(&store, cx), None, "Ctrl+1 is Repositories");
    cx.simulate_keystrokes("ctrl-tab");
    draw(cx);
    assert!(active_tab(&store, cx).is_some(), "Ctrl+Tab walks the strip");
    cx.simulate_keystrokes("ctrl-w");
    draw(cx);
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 0);
}

#[gpui::test]
fn the_list_toggle_is_one_choice_across_views_and_tabs(cx: &mut TestAppContext) {
    let (_store, cx) = two_repos(cx);
    click(cx, "list-toggle");
    assert!(cx.debug_bounds("repos-list-pane").is_none(), "hidden");
    click(cx, "list-toggle");
    assert!(cx.debug_bounds("repos-list-pane").is_some(), "shown");

    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "a tab keeps the open list"
    );
    click(cx, "list-toggle");
    assert!(
        cx.debug_bounds("repos-list-pane").is_none(),
        "and hides it inside the tab"
    );
    cx.simulate_keystrokes("ctrl-1");
    draw(cx);
    assert!(
        cx.debug_bounds("repos-list-pane").is_none(),
        "and the Repositories tab keeps that same hidden choice"
    );
}

/// The Repositories list toggle is a saved choice: a window reopened on the
/// same settings file shows the list the last window left, not the default.
#[gpui::test]
fn the_list_toggle_choice_survives_a_restart(cx: &mut TestAppContext) {
    let scratch = scratch_path("list-restart");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let store = reopened_store(cx, &scratch, vec![entry("alpha", "/probe/alpha")]);
    {
        let vcx = open_window(&store, cx);
        assert!(
            vcx.debug_bounds("repos-list-pane").is_some(),
            "the untouched default list is open"
        );
        click(vcx, "list-toggle");
        assert!(
            vcx.debug_bounds("repos-list-pane").is_none(),
            "the toggle hides it"
        );
    }
    assert_eq!(
        cx.read_entity(&store, |s, _| s.settings().repos.repo_list_open),
        Some(false),
        "the explicit hide is saved"
    );

    let store = reopened_store(cx, &scratch, vec![entry("alpha", "/probe/alpha")]);
    let vcx = open_window(&store, cx);
    assert!(
        vcx.debug_bounds("repos-list-pane").is_none(),
        "a restart on the same settings keeps the list hidden"
    );
    click(vcx, "list-toggle");
    assert!(vcx.debug_bounds("repos-list-pane").is_some());
}

/// A list the user closed inside a repo tab stays closed on restart, and its
/// next toggle applies everywhere rather than to a tab-only setting.
#[gpui::test]
fn the_list_choice_made_in_a_repo_tab_survives_a_restart(cx: &mut TestAppContext) {
    let scratch = scratch_path("repo-tab-list-restart");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let store = reopened_store(cx, &scratch, vec![entry("alpha", "/probe/alpha")]);
    {
        let vcx = open_window(&store, cx);
        vcx.simulate_keystrokes("ctrl-t");
        draw(vcx);
        assert_eq!(active_tab(&store, vcx).as_deref(), Some("/probe/alpha"));
        assert!(
            vcx.debug_bounds("repos-list-pane").is_some(),
            "a repo tab starts with the list open"
        );
        click(vcx, "list-toggle");
        assert!(
            vcx.debug_bounds("repos-list-pane").is_none(),
            "the toggle hides it inside the tab"
        );
    }
    assert!(
        cx.read_entity(&store, |s, _| s.settings().repos.repo_list_open) == Some(false),
        "the closed choice is saved"
    );

    let store = reopened_store(cx, &scratch, vec![entry("alpha", "/probe/alpha")]);
    let vcx = open_window(&store, cx);
    assert_eq!(
        active_tab(&store, vcx).as_deref(),
        Some("/probe/alpha"),
        "the repo tab comes back on screen"
    );
    assert!(
        vcx.debug_bounds("repos-list-pane").is_none(),
        "and the list left closed inside it stays closed"
    );
    click(vcx, "list-toggle");
    assert!(vcx.debug_bounds("repos-list-pane").is_some());
    vcx.simulate_keystrokes("ctrl-1");
    draw(vcx);
    assert!(
        vcx.debug_bounds("repos-list-pane").is_some(),
        "reopening it inside the tab reopens it on Repositories too"
    );
}

/// A compact window never hides the list on its own, on a wide detail tab or
/// anywhere else; only the user's toggle hides it there.
#[gpui::test]
fn a_compact_wide_tab_never_auto_hides_the_list(cx: &mut TestAppContext) {
    let (_store, cx) = two_repos(cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(760.)));
    draw(cx);
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "the Repositories list starts open"
    );
    click(cx, "detail-tab-changes");
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "a wide tab on a compact window keeps the list open"
    );
    click(cx, "detail-tab-overview");
    click(cx, "detail-tab-changes");
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "detail tab switches keep the open list"
    );
    click(cx, "list-toggle");
    assert!(
        cx.debug_bounds("repos-list-pane").is_none(),
        "the explicit toggle closes it on a compact wide tab"
    );
    click(cx, "detail-tab-overview");
    assert!(
        cx.debug_bounds("repos-list-pane").is_none(),
        "and an explicit hide also holds across detail tabs"
    );
}

/// An open list inside a repo tab survives a wide detail view and another
/// repo opening in its own tab, with no toggle press needed first.
#[gpui::test]
fn an_open_list_in_a_repo_tab_survives_a_compact_wide_tab(cx: &mut TestAppContext) {
    let (store, cx) = two_repos(cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(760.)));
    draw(cx);
    cx.simulate_keystrokes("ctrl-t");
    draw(cx);
    assert_eq!(active_tab(&store, cx).as_deref(), Some("/probe/alpha"));
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "a repo tab keeps the default open list on a compact window"
    );
    click(cx, "detail-tab-changes");
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "switching to a wide tab keeps the open list on a compact window"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/beta", cx);
    });
    draw(cx);
    assert_eq!(active_tab(&store, cx).as_deref(), Some("/probe/beta"));
    assert!(
        cx.debug_bounds("repos-list-pane").is_some(),
        "opening another repo as a tab keeps the open list"
    );
}

#[gpui::test]
fn the_rail_moves_between_sections(cx: &mut TestAppContext) {
    let (_store, cx) = two_repos(cx);
    click(cx, "rail-tools");
    assert!(cx.debug_bounds("tool-page").is_some(), "Tools");
    assert!(
        cx.debug_bounds("repo-tab-strip").is_none(),
        "the strip belongs to Repos"
    );
    click(cx, "rail-settings");
    assert!(cx.debug_bounds("settings-detail").is_some(), "Settings");
    click(cx, "rail-summary");
    assert!(cx.debug_bounds("summary-button").is_some(), "Summary");
    click(cx, "rail-repos");
    assert!(cx.debug_bounds("repos-list-pane").is_some(), "Repos");
}

/// The whole last-run arrangement comes back on a restart: the on-screen tab
/// with its resting detail view, the selected row, and the Archive toggle —
/// each while its repo is still waiting for the scan to name it.
#[gpui::test]
fn the_last_arrangement_restores_on_a_restart(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use warp_station_core::settings::RepoTabView;

    let (store, _net_rx) = scratch_store(
        cx,
        "arrange",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_repo_tab("/probe/beta", cx);
        s.open_detail_tab(WorkspaceTab::Changes, cx);
        s.show_repo_tab(Some("/probe/beta".into()), cx);
        s.toggle_show_archived(cx);
    });
    // The selected-row write is debounced (held arrow keys must not rewrite
    // the settings file per row); let the 300 ms timer land before reading.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    let saved = cx.read_entity(&store, |s, _| s.settings().repos.clone());
    assert_eq!(
        saved.open_tab.as_deref(),
        Some("/probe/beta"),
        "the open tab persisted"
    );
    assert_eq!(
        saved.selected_repo.as_deref(),
        Some("/probe/beta"),
        "the selection persisted"
    );
    assert_eq!(
        saved.show_archived,
        Some(true),
        "the archive toggle persisted"
    );
    assert_eq!(
        saved.tab_views,
        Some(vec![RepoTabView {
            folder: "/probe/beta".into(),
            tab: "Changes".into()
        }]),
        "the tab's resting view persisted"
    );

    // a second run over the same settings file, before its scan settles
    let scratch = scratch_path("arrange");
    let (net_tx, _net_rx2) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
        );
        store.scanning = true;
        store.replace_repos(Vec::new());
        store
    });
    assert!(
        cx.read_entity(&store, |s, _| s.show_archived),
        "the archive toggle reads before the scan lands"
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.ensure_row_selected(cx);
        assert!(s.active_repo_tab.is_none(), "nothing has landed yet");
        assert_eq!(s.selected_repo, None, "no row to stand in yet");

        s.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        s.ensure_row_selected(cx);
        assert_eq!(
            s.active_repo_tab.as_deref(),
            Some("/probe/beta"),
            "beta's tab comes back on screen"
        );
        assert_eq!(
            s.detail_tab,
            WorkspaceTab::Changes,
            "on the view it was left on"
        );
        assert_eq!(
            s.selected_repo.as_deref(),
            Some("/probe/beta"),
            "and the selection follows the tab"
        );
    });
}

/// Azure work items filter by their own keys, and the same Sort menu the
/// pull requests carry is on their toolbar.
#[gpui::test]
fn the_azure_work_items_filter_and_sort(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use warp_station_core::azure::{AzureItem, AzureSnapshot};

    let (store, _net_rx) = scratch_store(cx, "azure-filter", vec![entry("alpha", "/probe/alpha")]);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| {
            settings.repos.enable_azure_devops = true;
            settings.repos.azure_devops_pat = "pat".into();
        });
        s.azure_by_folder.insert(
            "/probe/alpha".to_string(),
            Arc::new(AzureSnapshot {
                available: true,
                work_items: vec![
                    AzureItem {
                        number: 3381,
                        title: "Battery drains while syncing".into(),
                        work_item_type: Some("Bug".into()),
                        ..Default::default()
                    },
                    AzureItem {
                        number: 3382,
                        title: "Sync the bridge".into(),
                        work_item_type: Some("Task".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
        );
        cx.notify();
    });
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-issues");
    assert!(cx.debug_bounds("Issue-az-3381").is_some());
    assert!(cx.debug_bounds("Issue-az-3382").is_some());

    click(cx, "issue-filter");
    cx.simulate_keystrokes("3 3 8 1");
    draw(cx);
    assert!(cx.debug_bounds("Issue-az-3381").is_some());
    assert!(
        cx.debug_bounds("Issue-az-3382").is_none(),
        "the other work item is filtered out"
    );

    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("Issue-az-3382").is_some());

    click(cx, "issue-sort");
    assert!(cx.debug_bounds("issue-sort-menu").is_some());
    click(cx, "issue-sort-comments");
    assert!(cx.debug_bounds("issue-sort-menu").is_none());
    assert_eq!(
        store.read_with(cx, |s, _| s.settings().repos.issue_sort),
        Some("comments".to_string())
    );
}

/// Both platforms' rows in one list: each carries its own reference shape and
/// its own source tag, and one list orders them for you.
#[gpui::test]
fn the_pull_requests_list_unions_the_platforms(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use warp_station_core::azure::{AzureItem, AzureSnapshot};

    let (store, _net_rx) = scratch_store(cx, "union", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 1, cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| {
            settings.repos.enable_azure_devops = true;
            settings.repos.azure_devops_pat = "pat".into();
        });
        let snapshot = AzureSnapshot {
            available: true,
            url: Some("https://dev.azure.com/o/p/_git/r".into()),
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                state: Some("active".into()),
                source_ref_name: Some("refs/heads/fix/bridge".into()),
                target_ref_name: Some("refs/heads/main".into()),
                ..Default::default()
            }],
            work_items: vec![AzureItem {
                number: 3381,
                title: "Battery drains while syncing".into(),
                state: Some("Active".into()),
                work_item_type: Some("Bug".into()),
                assigned_to: Some("engin".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        s.azure_by_folder
            .insert("/probe/alpha".to_string(), Arc::new(snapshot));
        cx.notify();
    });
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");

    assert!(cx.debug_bounds("PR-gh-0").is_some(), "the GitHub row");
    assert!(cx.debug_bounds("PR-az-214").is_some(), "the Azure row");
    // one platform alone is what the badge says; a merged list leaves each
    // row's own tag to say it
    let open_count = store.read_with(cx, |s: &Store, _| {
        let snapshot = s.github_by_folder.get("/probe/alpha").unwrap();
        let azure = s.azure_by_folder.get("/probe/alpha").unwrap();
        snapshot.pulls.len() + azure.pulls.len()
    });
    assert_eq!(open_count, 2);

    // the tab strip counts the union, and so does the row
    let (pulls, issues) = store.read_with(cx, |s: &Store, _| {
        let repo = &s.repos[0];
        (repo.pull_total(), repo.issue_total())
    });
    assert_eq!(
        (pulls, issues),
        (0, 0),
        "the counts come from the pass, not the seeded maps"
    );

    click(cx, "detail-tab-issues");
    assert!(
        cx.debug_bounds("Issue-gh-100").is_some(),
        "the GitHub issue"
    );
    assert!(
        cx.debug_bounds("Issue-az-3381").is_some(),
        "the Azure work item"
    );

    // an Azure pull request opens the Azure pane, not the GitHub one
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");
    draw(cx);
    assert!(
        cx.debug_bounds("azure-pull").is_some(),
        "the Azure pane took the column"
    );
    assert!(
        cx.debug_bounds("pull-title").is_none(),
        "the GitHub pane did not"
    );
}

/// Closed asks both platforms once, and a failing one keeps the other's rows
/// with a way to ask again.
#[gpui::test]
fn the_closed_list_asks_both_platforms(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use warp_station_core::azure::AzureSnapshot;

    let (store, net_rx) = scratch_store(cx, "closed-union", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| {
            settings.repos.enable_azure_devops = true;
            settings.repos.azure_devops_pat = "pat".into();
        });
        s.azure_by_folder.insert(
            "/probe/alpha".to_string(),
            Arc::new(AzureSnapshot {
                available: true,
                ..Default::default()
            }),
        );
        cx.notify();
    });
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    while net_rx.try_recv().is_ok() {}

    click(cx, "pr-state-closed");
    draw(cx);
    let mut github = 0;
    let mut azure = 0;
    while let Ok(command) = net_rx.try_recv() {
        match command {
            NetCommand::GitHubClosed { .. } => github += 1,
            NetCommand::AzureClosed { .. } => azure += 1,
            _ => {}
        }
    }
    assert_eq!(github, 1, "one ask per platform, however many frames draw");
    assert_eq!(azure, 1, "the Azure half is asked too");

    // GitHub answers; Azure fails. The row stays, and the note says which
    // platform did not, with Retry.
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubClosedLoaded {
                folder: "/probe/alpha".into(),
                pull_requests: true,
                items: Some(vec![github_item(7, true)]),
            },
            cx,
        );
        s.on_net_event(
            UiEvent::AzureClosedLoaded {
                folder: "/probe/alpha".into(),
                pull_requests: true,
                items: None,
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("PR-gh-7").is_some(),
        "the answered rows stay"
    );
    assert!(
        cx.debug_bounds("closed-retry-note").is_some(),
        "the failed half is named beside the rows"
    );
}

/// The Files rail joins the pane order: `→` from the pull request list lands
/// on it, `↓` steps its cursor, and `→` at the end never wraps.
#[gpui::test]
fn the_pane_keys_walk_into_the_pull_request_files_rail(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "pane-rail", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-pulls");
    // the row click gives the list the keyboard; it also re-asks for the
    // pull, so the answer is seeded after it
    click(cx, "PR-gh-0");

    let mut pull = ready_pull(0);
    pull.files = vec![
        warp_station_core::github::GitHubFilePatch {
            path: "src/a.rs".into(),
            status: "M".into(),
            additions: 2,
            deletions: 1,
            patch: String::new(),
        },
        warp_station_core::github::GitHubFilePatch {
            path: "src/b.rs".into(),
            status: "M".into(),
            additions: 1,
            deletions: 0,
            patch: String::new(),
        },
    ];
    cx.update_entity(&store, |s: &mut Store, cx| {
        std::sync::Arc::make_mut(s.open_pull.as_mut().unwrap()).pull = Some(pull);
        cx.notify();
    });
    draw(cx);
    click(cx, "pull-tab-files");
    draw(cx);
    assert!(
        cx.debug_bounds("pull-diff-src/a.rs").is_some(),
        "the rail starts on the first file"
    );

    // clicking the inner tab blurred the list, so the pane probe takes the
    // keyboard back from the list's head, not from a row (a row would re-ask
    // for the pull and drop the seeded files)
    let column = cx
        .debug_bounds("pr-list-column")
        .expect("the pull request list column renders");
    cx.simulate_click(
        gpui::point(
            column.origin.x + gpui::px(20.),
            column.origin.y + gpui::px(10.),
        ),
        gpui::Modifiers::default(),
    );
    draw(cx);

    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("down");
    draw(cx);
    assert!(
        cx.debug_bounds("pull-diff-src/b.rs").is_some(),
        "↓ stepped the rail to the second file"
    );

    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("down");
    draw(cx);
    assert!(
        cx.debug_bounds("pull-diff-src/b.rs").is_some(),
        "→ at the rail never wraps back into the pull request list"
    );

    // Shift+Tab is the backward pane move: the modifier guard must not
    // swallow it before the pane order can see it.
    assert!(
        cx.debug_bounds("pr-head-focused").is_none(),
        "the files rail owns the keys before the backward move"
    );
    cx.simulate_keystrokes("shift-tab");
    draw(cx);
    assert!(
        cx.debug_bounds("pr-head-focused").is_some(),
        "Shift+Tab walks the keys back to the pull request list"
    );
}

/// The strip's right-click card: Close (with the window's Ctrl W keycap),
/// Close other tabs and Close tabs to the right. A press on the scrim or
/// Escape takes the card down; every row closes the store's tab, so the
/// strip, the active tab and the persisted arrangement follow one close path.
#[gpui::test]
fn the_repo_tab_menu_closes_tabs_from_its_rows(cx: &mut TestAppContext) {
    let (store, cx) = three_repos(cx);
    store.update(cx, |s, cx| {
        s.open_repo_tab("/probe/alpha", cx);
        s.open_repo_tab("/probe/beta", cx);
        s.open_repo_tab("/probe/gamma", cx);
    });
    draw(cx);
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 3);

    // a right press opens the card at the pointer; Close prints the window's
    // real Ctrl W
    right_click(cx, "repo-strip-tab-1");
    assert!(
        cx.debug_bounds("repo-tab-menu").is_some(),
        "the tab card opens"
    );
    assert!(
        cx.debug_bounds("menu-key-Ctrl W").is_some(),
        "Close prints the target's Ctrl W keycap"
    );
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/gamma"),
        "the right press does not activate the tab it opened on"
    );

    // a press on the scrim, away from the card, takes it down
    let scrim = cx
        .debug_bounds("repo-page-menu-catcher")
        .expect("the card rides a scrim");
    cx.simulate_click(
        gpui::point(
            scrim.origin.x + gpui::px(60.),
            scrim.origin.y + gpui::px(4.),
        ),
        gpui::Modifiers::default(),
    );
    draw(cx);
    assert!(
        cx.debug_bounds("repo-tab-menu").is_none(),
        "the scrim closes the card"
    );
    assert_eq!(
        cx.read_entity(&store, |s, _| s.repo_tabs.len()),
        3,
        "a dismissal closes no tab"
    );

    // Escape closes it too
    right_click(cx, "repo-strip-tab-1");
    assert!(cx.debug_bounds("repo-tab-menu").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("repo-tab-menu").is_none(),
        "Escape closes the card"
    );

    // the close button is not the tab: its right press opens no card
    right_click(cx, "repo-strip-close-2");
    assert!(
        cx.debug_bounds("repo-tab-menu").is_none(),
        "a right press on the close button opens no card"
    );

    // Close: exactly the tab the card opened on, and the active neighbour
    // takes over
    right_click(cx, "repo-strip-tab-1");
    click(cx, "repo-tab-menu-close");
    assert_eq!(
        cx.read_entity(&store, |s, _| {
            s.repo_tabs
                .iter()
                .map(|tab| tab.folder.clone())
                .collect::<Vec<_>>()
        }),
        vec!["/probe/alpha".to_string(), "/probe/gamma".to_string()],
        "Close closes the tab under the card"
    );
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/gamma"),
        "closing a background tab leaves the active tab alone"
    );
    assert!(
        cx.debug_bounds("repo-tab-menu").is_none(),
        "an action closes the card"
    );

    // Close other tabs: the card's tab is the one left, and it is on screen
    right_click(cx, "repo-strip-tab-0");
    click(cx, "repo-tab-menu-close-others");
    assert_eq!(
        cx.read_entity(&store, |s, _| {
            s.repo_tabs
                .iter()
                .map(|tab| tab.folder.clone())
                .collect::<Vec<_>>()
        }),
        vec!["/probe/alpha".to_string()],
        "Close other tabs keeps the card's tab"
    );
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "the remaining tab is active"
    );

    // Close tabs to the right: the strip stops at the card's tab
    store.update(cx, |s, cx| {
        s.open_repo_tab("/probe/beta", cx);
        s.open_repo_tab("/probe/gamma", cx);
    });
    draw(cx);
    assert_eq!(cx.read_entity(&store, |s, _| s.repo_tabs.len()), 3);
    right_click(cx, "repo-strip-tab-0");
    click(cx, "repo-tab-menu-close-right");
    assert_eq!(
        cx.read_entity(&store, |s, _| {
            s.repo_tabs
                .iter()
                .map(|tab| tab.folder.clone())
                .collect::<Vec<_>>()
        }),
        vec!["/probe/alpha".to_string()],
        "Close tabs to the right leaves the card's tab and everything left of it"
    );
    assert_eq!(
        active_tab(&store, cx).as_deref(),
        Some("/probe/alpha"),
        "the card's tab is active after the run of closes"
    );
}

/// The list head's refresh button turns while the reads it started are out:
/// the workspace read settles the first half, the activity pass the second,
/// the scan the third, and only then does the icon come back. It is the
/// panel's one refresh: the Pull requests and Pipelines toolbars no longer
/// carry their own.
#[gpui::test]
fn the_refresh_button_spins_until_its_reads_settle(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "refresh-spin", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 1, 0, cx);
    use_a_located_gh(&store, cx);
    let cx = open_window(&store, cx);
    // the constructor's startup scan is not this probe's subject
    cx.update_entity(&store, |s, cx| {
        s.scanning = false;
        cx.notify();
    });
    draw(cx);
    click(cx, "detail-tab-pulls");
    assert!(
        cx.debug_bounds("refresh-button-busy").is_none(),
        "the idle button draws its icon"
    );

    click(cx, "refresh-button");
    assert!(
        cx.debug_bounds("refresh-button-busy").is_some(),
        "the button turns into its busy state"
    );

    // the workspace read lands; the activity pass is still out
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: None,
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: Vec::new(),
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("refresh-button-busy").is_some(),
        "the activity pass still holds the spinner"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![(
                    "/probe/alpha".into(),
                    warp_station_core::github::GitHubSnapshot::default(),
                )],
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("refresh-button-busy").is_some(),
        "the list scan still holds the spinner"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.scanning = false;
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("refresh-button-busy").is_none(),
        "all reads settled, so the icon is back"
    );
}

/// An idle repaint of the work list shares its converted rows and its visible
/// vector: a filter or sort change rebuilds only the visible vector, and only
/// a new snapshot rebuilds the converted rows.
#[gpui::test]
fn the_work_list_reuses_its_items_until_the_source_or_query_moves(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "list-cache", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 2, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-issues");
    draw(cx);

    let items = warp_station::ui::pr_issues::activity_item_builds();
    let visible = warp_station::ui::pr_issues::visible_item_builds();
    for _ in 0..3 {
        draw(cx);
    }
    assert_eq!(
        warp_station::ui::pr_issues::activity_item_builds(),
        items,
        "an idle repaint reuses the converted ActivityItems"
    );
    assert_eq!(
        warp_station::ui::pr_issues::visible_item_builds(),
        visible,
        "an idle repaint reuses the filtered/sorted visible vector"
    );

    click(cx, "issue-filter");
    cx.simulate_keystrokes("1 0 1");
    draw(cx);
    let after_query = warp_station::ui::pr_issues::visible_item_builds();
    assert!(
        after_query > visible,
        "a new term rebuilds the visible vector"
    );
    assert_eq!(
        warp_station::ui::pr_issues::activity_item_builds(),
        items,
        "a new term does not reconvert the snapshot rows"
    );

    click(cx, "issue-sort");
    click(cx, "issue-sort-comments");
    draw(cx);
    let after_sort = warp_station::ui::pr_issues::visible_item_builds();
    assert!(
        after_sort > after_query,
        "a new sort rebuilds the visible vector"
    );
    assert_eq!(
        warp_station::ui::pr_issues::activity_item_builds(),
        items,
        "a new sort does not reconvert the snapshot rows"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        let mut snapshot = s
            .github_by_folder
            .get("/probe/alpha")
            .unwrap()
            .as_ref()
            .clone();
        snapshot.issues.push(github_item(999, false));
        s.github_by_folder
            .insert("/probe/alpha".into(), std::sync::Arc::new(snapshot));
        cx.notify();
    });
    draw(cx);
    assert!(
        warp_station::ui::pr_issues::activity_item_builds() > items,
        "a new snapshot reconverts its rows"
    );
    assert!(
        warp_station::ui::pr_issues::visible_item_builds() > after_sort,
        "a new snapshot rebuilds the visible vector"
    );
}

/// A runs-only snapshot update mutates the store's snapshot in place: the
/// view's cache must not hold a strong reference that would force
/// `Arc::make_mut` to copy every issue/work item, and the unchanged issue
/// rows must not be reconverted.
#[gpui::test]
fn a_runs_only_update_does_not_clone_the_issue_snapshot(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "list-weak", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 2, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-issues");
    draw(cx);

    let before = cx.read_entity(&store, |s, _| {
        let snapshot = s.github_by_folder.get("/probe/alpha").expect("snapshot");
        (
            std::sync::Arc::as_ptr(snapshot) as usize,
            std::sync::Arc::strong_count(snapshot),
        )
    });
    assert_eq!(
        before.1, 1,
        "the rendered work list holds the snapshot only weakly"
    );
    let items = warp_station::ui::pr_issues::activity_item_builds();
    let visible = warp_station::ui::pr_issues::visible_item_builds();

    cx.update_entity(&store, |s: &mut Store, cx| {
        let snapshot = s
            .github_by_folder
            .get_mut("/probe/alpha")
            .expect("snapshot");
        std::sync::Arc::make_mut(snapshot).runs = Vec::new();
        cx.notify();
    });
    draw(cx);

    let after = cx.read_entity(&store, |s, _| {
        std::sync::Arc::as_ptr(s.github_by_folder.get("/probe/alpha").expect("snapshot")) as usize
    });
    assert_eq!(
        before.0, after,
        "a runs-only update mutates the snapshot in place"
    );
    assert_eq!(
        warp_station::ui::pr_issues::activity_item_builds(),
        items,
        "an unchanged issue list is not reconverted for a runs update"
    );
    assert_eq!(
        warp_station::ui::pr_issues::visible_item_builds(),
        visible,
        "an unchanged visible list is not rebuilt for a runs update"
    );
}

/// A large work list is virtualized: only the rows in the viewport are built,
/// and scrolling builds the next viewport instead of the whole list.
#[gpui::test]
fn a_large_work_list_builds_only_the_visible_rows(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "list-virtual", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 240, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-issues");
    draw(cx);

    assert!(
        cx.debug_bounds("Issue-gh-100").is_some(),
        "the first row draws"
    );
    assert!(
        cx.debug_bounds("Issue-gh-339").is_none(),
        "a row far below the viewport is not built"
    );
    let initial = warp_station::ui::pr_issues::activity_row_builds();
    assert!(
        initial < 80,
        "only the viewport rows are built, not all 240: built {initial}"
    );
    click(cx, "Issue-gh-100");
    let built = warp_station::ui::pr_issues::activity_row_builds();

    let row = cx.debug_bounds("Issue-gh-100").expect("the first row");
    let at = row.center();
    cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-2400.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    draw(cx);
    assert!(
        cx.debug_bounds("Issue-gh-100").is_none(),
        "the wheel scrolled the first row out of the viewport"
    );
    let after_scroll = warp_station::ui::pr_issues::activity_row_builds();
    let scrolled_builds = after_scroll.saturating_sub(built);
    assert!(
        scrolled_builds > 0,
        "scrolling builds the newly visible rows"
    );
    assert!(
        scrolled_builds < 240,
        "scrolling builds only the viewport, not the whole list: built {scrolled_builds}"
    );

    // End walks the keyboard cursor to the last row and brings it into view.
    cx.simulate_keystrokes("end");
    draw(cx);
    assert_eq!(
        store.read_with(cx, |s: &Store, _| {
            s.open_activity(false).map(|open| open.number)
        }),
        Some(339),
        "End selects the last issue in the virtualized list"
    );
    assert!(
        cx.debug_bounds("Issue-gh-339").is_some(),
        "the cursor's row is built after the list scrolls to it"
    );
}

/// A virtualized work-list row is laid out as its own root, so it has to
/// stretch to the column: otherwise its fill and its press target stop at its
/// content (the same defect the Changes lists fixed).
#[gpui::test]
fn the_work_list_rows_span_the_column_and_take_a_press_anywhere(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "list-width", vec![entry("alpha", "/probe/alpha")]);
    seed_github(&store, "/probe/alpha", 0, 2, cx);
    let cx = open_window(&store, cx);
    draw(cx);
    click(cx, "detail-tab-issues");

    let list = cx.debug_bounds("issue-list").expect("the list draws");
    for selector in ["Issue-gh-100", "Issue-gh-101"] {
        let row = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} draws"));
        assert_eq!(
            row.origin.x, list.origin.x,
            "{selector} starts at the list's edge"
        );
        assert_eq!(
            row.size.width, list.size.width,
            "{selector} spans the list, not its own content"
        );
    }

    // the first row is the automatic selection; a press on the second row's
    // empty right side still opens it
    let row = cx.debug_bounds("Issue-gh-101").expect("the second row");
    cx.simulate_click(
        gpui::point(
            list.origin.x + list.size.width - gpui::px(24.),
            row.center().y,
        ),
        gpui::Modifiers::default(),
    );
    draw(cx);
    assert_eq!(
        store.read_with(cx, |s: &Store, _| s
            .open_issue
            .as_ref()
            .map(|o| o.item.number)),
        Some(101),
        "a press on the row's right side opens it"
    );
}

/// Abort confirms only the repository it was armed on: switching the target
/// chip (or moving the session's generation) disarms it.
#[gpui::test]
fn the_merge_abort_confirm_does_not_follow_a_target_switch(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(
        cx,
        "merge-abort-target",
        vec![entry("alpha", "/probe/alpha"), entry("beta", "/probe/beta")],
    );
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.merge_ops
            .insert("/probe/alpha".into(), MergeOperation::Merge);
        s.merge_ops
            .insert("/probe/beta".into(), MergeOperation::Merge);
        s.selected_repo = Some("/probe/alpha".into());
        s.merge = Some(MergeSession {
            operation: Some(MergeOperation::Merge),
            files: Vec::new(),
        });
        s.merge_loaded_for = Some("/probe/alpha".into());
        s.merge_generation = 1;
        cx.notify();
    });
    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    assert!(
        cx.debug_bounds("merge-abort").is_some(),
        "the stopped merge draws both verbs"
    );

    // arm Abort on alpha, then switch the chip to beta
    click(cx, "merge-abort");
    click(cx, "merge-repo-chip");
    draw(cx);
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.merge_loading = false;
        s.merge = Some(MergeSession {
            operation: Some(MergeOperation::Merge),
            files: Vec::new(),
        });
        s.merge_loaded_for = Some("/probe/beta".into());
        cx.notify();
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}

    // one press is the arm, not the abort: the old target's arm must be gone
    click(cx, "merge-abort");
    let aborted = std::iter::from_fn(|| net_rx.try_recv().ok()).any(|command| {
        matches!(
            command,
            NetCommand::MergeAction {
                action: MergeActionKind::Abort,
                ..
            }
        )
    });
    assert!(!aborted, "the target switch disarmed Abort");

    // and a generation move disarms it on the same target too
    click(cx, "merge-abort");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.merge_generation = s.merge_generation.wrapping_add(1);
        s.merge = Some(MergeSession {
            operation: Some(MergeOperation::Merge),
            files: Vec::new(),
        });
        cx.notify();
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}
    click(cx, "merge-abort");
    let aborted = std::iter::from_fn(|| net_rx.try_recv().ok()).any(|command| {
        matches!(
            command,
            NetCommand::MergeAction {
                action: MergeActionKind::Abort,
                ..
            }
        )
    });
    assert!(!aborted, "a generation move disarmed Abort");
}
