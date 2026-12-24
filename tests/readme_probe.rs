//! Headless probes for the Overview's README card: its rendered document is
//! selectable text, and the window's Copy shortcut reaches that selection.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::{Path, PathBuf};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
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
        git_has_remote: false,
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

fn scratch_store(
    cx: &mut TestAppContext,
    name: &str,
    repos: Vec<RepoEntry>,
) -> gpui::Entity<Store> {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-probe-readme-{name}-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
        );
        store.group_by_root = false;
        store.replace_repos(repos);
        store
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

/// A repo whose README is short enough to sit inside the card untruncated.
fn readme_repo(name: &str) -> String {
    scratch_repo(
        name,
        Some("# Alpha\n\nthe readme has selectable words here\n"),
    )
}

/// A scratch repo with the given README (or none at all), emptied first so a
/// rerun does not inherit an old file.
fn scratch_repo(name: &str, readme: Option<&str>) -> String {
    let repo = std::env::temp_dir().join(format!(
        "warp-station-probe-readme-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("scratch repo");
    if let Some(text) = readme {
        std::fs::write(repo.join("README.md"), text).expect("scratch readme");
    }
    repo.to_string_lossy().to_string()
}

/// Drags from the first body line to the middle of it, inside the card.
fn drag_over_the_readme(cx: &mut gpui::VisualTestContext) {
    let pane = cx
        .debug_bounds("readme-pane")
        .expect("the README pane renders");
    let start = gpui::point(pane.origin.x + gpui::px(24.), pane.origin.y + gpui::px(55.));
    let end = gpui::point(
        pane.origin.x + gpui::px(400.),
        pane.origin.y + gpui::px(75.),
    );
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(
        end,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
}

#[gpui::test]
fn a_drag_over_the_readme_selects_text(cx: &mut TestAppContext) {
    let folder = readme_repo("drag");
    let store = scratch_store(cx, "drag", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);
    assert!(
        cx.debug_bounds("readme-card").is_some(),
        "the README card lives on Overview"
    );

    drag_over_the_readme(cx);

    let selected = cx.update(|_, cx| warpui_kit_markdown::read_only_selection_text(cx));
    assert!(
        selected
            .as_deref()
            .is_some_and(|text| text.contains("selectable words")),
        "a drag over the README selects its text: {selected:?}"
    );
}

/// The document surface takes no focus, so its own Copy action never runs:
/// the window's Ctrl+C hands the selection to the clipboard instead.
#[gpui::test]
fn ctrl_c_copies_the_readme_selection(cx: &mut TestAppContext) {
    let folder = readme_repo("copy");
    let store = scratch_store(cx, "copy", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);

    drag_over_the_readme(cx);
    cx.simulate_keystrokes("ctrl-c");

    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert!(
        copied
            .as_deref()
            .is_some_and(|text| text.contains("selectable words")),
        "Ctrl+C copies the README selection: {copied:?}"
    );
}

/// The README renders through the markdown engine's read-only editor, whose
/// menu owns the Copy row: the host's Ctrl+C (the window's handler) is printed
/// beside it, since the document surface itself takes no focus.
#[gpui::test]
fn the_readme_menu_prints_the_copy_key(cx: &mut TestAppContext) {
    let folder = readme_repo("menu");
    let store = scratch_store(cx, "menu", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);

    drag_over_the_readme(cx);
    let pane = cx
        .debug_bounds("readme-pane")
        .expect("the README pane renders");
    let at = gpui::point(
        pane.origin.x + gpui::px(120.),
        pane.origin.y + gpui::px(60.),
    );
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    draw(cx);
    assert!(
        cx.debug_bounds("menu-key-Ctrl C").is_some(),
        "the read-only editor's Copy row prints the window's Ctrl C"
    );
}

/// A relative image in the README resolves against the repository root: the
/// engine needs that folder as its image base or it falls back to showing the
/// source line instead of the picture.
#[gpui::test]
fn a_readme_relative_image_loads_from_the_repository_root(cx: &mut TestAppContext) {
    let folder = scratch_repo(
        "image",
        Some("# Alpha\n\n![screenshot](docs/screenshots/station.png)\n"),
    );
    let repo = Path::new(&folder);
    std::fs::create_dir_all(repo.join("docs/screenshots")).expect("scratch images folder");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/screenshots/station.png"),
        repo.join("docs/screenshots/station.png"),
    )
    .expect("copy the screenshot into the scratch repo");
    let store = scratch_store(cx, "image", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);
    // the asset arrives on a later frame; the loaded image grows the document
    draw(cx);
    draw(cx);

    let pane = cx
        .debug_bounds("readme-pane")
        .expect("the README pane renders");
    // the source line alone keeps the pane near its heading's height; the
    // picture is far taller than that at the card's width
    assert!(
        pane.size.height > gpui::px(200.),
        "the README image takes its row: {:?}",
        pane.size
    );
}

/// A repo switch reads in the background: before the answer lands the old
/// README stays up (no synchronous read, no empty flash), and a repo without
/// a README lands as the empty state.
#[gpui::test]
fn a_repo_switch_keeps_the_old_readme_until_the_background_answer(cx: &mut TestAppContext) {
    let alpha = scratch_repo("switch-alpha", Some("# Alpha\n\nalpha marker words\n"));
    let beta = scratch_repo("switch-beta", None);
    let store = scratch_store(
        cx,
        "switch",
        vec![entry("alpha", &alpha), entry("beta", &beta)],
    );
    let cx = open_window(&store, cx);
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("readme-card").is_some(),
        "the README card lives on Overview"
    );
    assert!(
        cx.debug_bounds("readme-empty").is_none(),
        "alpha's README is shown"
    );

    cx.update_entity(&store, |s, cx| s.select_repo(&beta, cx));
    // draw once more without letting the background read run: the selection
    // change itself must not block on the filesystem or clear the pane
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("readme-empty").is_none(),
        "the shown README stays up until the new answer lands"
    );

    draw(cx);
    assert!(
        cx.debug_bounds("readme-empty").is_some(),
        "a repo without a README lands as the empty state"
    );
}

/// A README that exists but cannot be read (here a directory in its place)
/// is the same empty state as a missing one.
#[gpui::test]
fn an_unreadable_readme_shows_the_empty_state(cx: &mut TestAppContext) {
    let folder = scratch_repo("unreadable", None);
    std::fs::create_dir_all(std::path::Path::new(&folder).join("README.md"))
        .expect("a directory named README.md");
    let store = scratch_store(cx, "unreadable", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("readme-empty").is_some(),
        "an unreadable README reads as the empty state"
    );
}

/// A failed save must not consume the generated draft: the write is the only
/// thing that may clear it.
#[gpui::test]
fn a_failed_save_keeps_the_generated_draft(cx: &mut TestAppContext) {
    let folder = scratch_repo("save-fail", None);
    // a directory in README.md's place makes the write fail after the draft
    // is on screen, the way a read-only repository or a full disk would
    std::fs::create_dir_all(std::path::Path::new(&folder).join("README.md"))
        .expect("a directory named README.md");
    let store = scratch_store(cx, "save-fail", vec![entry("alpha", &folder)]);
    let cx = open_window(&store, cx);
    draw(cx);
    draw(cx);

    let draft = "# Draft\n\nthe words to keep\n";
    cx.update_entity(&store, |s, cx| {
        s.readme_draft = Some(draft.to_string());
        cx.notify();
    });
    draw(cx);
    let save = cx
        .debug_bounds("readme-save")
        .expect("the draft's Save control draws");
    cx.simulate_click(save.center(), gpui::Modifiers::default());
    draw(cx);

    let kept = cx.read_entity(&store, |s, _| s.readme_draft.clone());
    assert_eq!(
        kept.as_deref(),
        Some(draft),
        "a failed write keeps the generated draft in the store"
    );
}

/// Picking repos faster than their reads answer: every earlier read is
/// superseded, and the last selection's answer is the one shown.
#[gpui::test]
fn rapid_selection_changes_land_on_the_last_selection(cx: &mut TestAppContext) {
    let alpha = scratch_repo("rapid-alpha", Some("# Alpha\n\nalpha marker words\n"));
    let beta = scratch_repo("rapid-beta", None);
    let gamma = scratch_repo("rapid-gamma", Some("# Gamma\n\ngamma marker words\n"));
    let store = scratch_store(
        cx,
        "rapid",
        vec![
            entry("alpha", &alpha),
            entry("beta", &beta),
            entry("gamma", &gamma),
        ],
    );
    let cx = open_window(&store, cx);
    draw(cx);
    draw(cx);

    // no pump between the picks: the older reads answer stale generations
    cx.update_entity(&store, |s, cx| {
        s.select_repo(&beta, cx);
        s.select_repo(&gamma, cx);
        s.select_repo(&beta, cx);
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("readme-empty").is_some(),
        "the last pick (beta, no README) wins"
    );

    cx.update_entity(&store, |s, cx| {
        s.select_repo(&alpha, cx);
        s.select_repo(&gamma, cx);
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("readme-empty").is_none(),
        "the last pick (gamma) wins"
    );
}

/// The card only reads on Overview: a repo picked while another tab is up
/// waits for Overview instead of reading a card nobody sees.
#[gpui::test]
fn a_repo_picked_off_overview_reads_when_overview_opens(cx: &mut TestAppContext) {
    let alpha = scratch_repo("deferred-alpha", Some("# Alpha\n\nalpha marker words\n"));
    let beta = scratch_repo("deferred-beta", None);
    let store = scratch_store(
        cx,
        "deferred",
        vec![entry("alpha", &alpha), entry("beta", &beta)],
    );
    let cx = open_window(&store, cx);
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("readme-empty").is_none());

    cx.update_entity(&store, |s, cx| {
        s.select_detail_tab(WorkspaceTab::Changes, cx)
    });
    draw(cx);
    // pick beta off Overview, then let any eager read run
    cx.update_entity(&store, |s, cx| s.select_repo(&beta, cx));
    draw(cx);
    // write the README after that read would have run: only a read deferred
    // until Overview sees it
    std::fs::write(
        std::path::Path::new(&beta).join("README.md"),
        "# Beta\n\nbeta marker words\n",
    )
    .expect("late README");
    cx.update_entity(&store, |s, cx| {
        s.select_detail_tab(WorkspaceTab::Overview, cx)
    });
    draw(cx);
    draw(cx);
    assert!(
        cx.debug_bounds("readme-empty").is_none(),
        "opening Overview reads the repo picked while it was hidden"
    );
}
