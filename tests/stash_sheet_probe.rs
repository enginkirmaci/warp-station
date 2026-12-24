//! The Stash sheet: store transport, rail/detail selection, composer and the
//! three verbs. The store-level tests pin the event guard and pruning rules;
//! the UI tests (added as the sheet grows) click the real Changes view.

use gpui::prelude::*;
use gpui::{TestAppContext, VisualTestContext};
use std::sync::Arc;
use warp_station::net::{GitAction, NetCommand, UiEvent};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::model::{
    GitChangeSnapshot, GitChangedFile, GitStashDetails, GitStashSummary, StashEntry,
};
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::SettingsService;

fn scratch_service(name: &str) -> Arc<SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-stash-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, "{}").expect("scratch settings");
    Arc::new(SettingsService::at(path))
}

fn stash(index: usize, hash: &str, message: &str) -> StashEntry {
    StashEntry {
        index,
        reference: format!("stash@{{{index}}}"),
        hash: hash.into(),
        message: message.into(),
        branch: Some("main".into()),
        when: chrono::Local::now(),
    }
}

const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HASH_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn selector(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn details_with_two_files(hash: &str) -> GitStashDetails {
    GitStashDetails {
        hash: hash.into(),
        files: vec![
            GitChangedFile {
                path: "src/a.rs".into(),
                status_code: "M".into(),
                additions: Some(2),
                deletions: Some(1),
            },
            GitChangedFile {
                path: "src/b.rs".into(),
                status_code: "A".into(),
                additions: Some(3),
                deletions: Some(0),
            },
        ],
        stats_truncated: false,
    }
}

fn summary(hash: &str, files: usize) -> GitStashSummary {
    GitStashSummary {
        hash: hash.into(),
        files,
        additions: 5,
        deletions: 1,
        stats_truncated: false,
    }
}

fn repo_entry(name: &str, path: &str) -> RepoEntry {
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

/// One staged file: enough for the commit card to draw and for the sheet's
/// composer to count something.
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

/// Two tracked paths and one untracked path. `status_files` is the unique set
/// the composer counts; the staged/unstaged groups may list a path twice.
fn dirty_with_untracked() -> GitChangeSnapshot {
    let tracked = GitChangedFile {
        path: "a.txt".into(),
        status_code: "M".into(),
        additions: Some(1),
        deletions: None,
    };
    let other_tracked = GitChangedFile {
        path: "b.txt".into(),
        status_code: "M".into(),
        additions: Some(2),
        deletions: None,
    };
    let untracked = GitChangedFile {
        path: "new.txt".into(),
        status_code: "?".into(),
        additions: Some(2),
        deletions: None,
    };
    GitChangeSnapshot {
        status_files: vec![tracked.clone(), other_tracked.clone(), untracked.clone()],
        staged_files: vec![tracked],
        unstaged_files: vec![other_tracked, untracked],
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect("the control draws");
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    draw(cx);
}

/// The accessible name of one drawn control, read off the element tree.
fn label_text(cx: &mut VisualTestContext, selector: &'static str) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} renders"));
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .find(|element| element.bounds() == bounds)
            .and_then(|element| element.label().or(element.value()).map(str::to_string))
            .unwrap_or_default()
    })
}

fn drain_net(net_rx: &async_channel::Receiver<NetCommand>) -> Vec<NetCommand> {
    let mut commands = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        commands.push(command);
    }
    commands
}

fn git_actions(commands: &[NetCommand]) -> Vec<GitAction> {
    commands
        .iter()
        .filter_map(|command| match command {
            NetCommand::Git { action, .. } => Some(action.clone()),
            _ => None,
        })
        .collect()
}

fn open_changes<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    stashes: Vec<StashEntry>,
    changes: Option<GitChangeSnapshot>,
    loaded: bool,
) -> (
    gpui::Entity<Store>,
    async_channel::Receiver<NetCommand>,
    &'a mut VisualTestContext,
) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service(name));
        store.group_by_root = false;
        store.replace_repos(vec![repo_entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = loaded.then(|| "/probe/alpha".to_string());
        store.set_changes(changes);
        store.stashes = stashes;
        store.stashes_generation = store.stashes_generation.wrapping_add(1);
        store
    });
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);
    (store, net_rx, cx)
}

fn finish_git(
    store: &gpui::Entity<Store>,
    cx: &mut VisualTestContext,
    label: &'static str,
    detail: Option<&str>,
) {
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label,
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: detail.map(str::to_string),
            },
            cx,
        );
    });
    draw(cx);
}

#[gpui::test]
fn the_toolbar_stash_entry_shows_the_count_and_opens_the_sheet(cx: &mut TestAppContext) {
    let (_store, net_rx, cx) = open_changes(
        cx,
        "toolbar-stash",
        vec![stash(0, HASH_A, "first"), stash(1, HASH_B, "older")],
        Some(staged()),
        true,
    );
    assert!(
        cx.debug_bounds("rail-Stash").is_some(),
        "Stash is in the toolbar"
    );
    assert!(
        cx.debug_bounds("rail-badge-Stash").is_some(),
        "the parked count rides the button"
    );
    assert!(
        label_text(cx, "rail-Stash").contains("2 parked"),
        "the Stash entry's accessible name carries the parked count"
    );
    assert!(
        cx.debug_bounds("stash-band").is_none(),
        "the old band is gone"
    );
    assert!(cx.debug_bounds("stash-sheet").is_none());
    // the window's own startup reads are already on the wire; only what the
    // click adds belongs to this assertion
    let _ = drain_net(&net_rx);

    click(cx, "rail-Stash");
    assert!(
        cx.debug_bounds("stash-sheet").is_some(),
        "the Stash button opens the sheet"
    );
    assert!(cx.debug_bounds("stash-scrim").is_some());
    assert!(cx.debug_bounds("stash-close").is_some());
    assert!(
        !drain_net(&net_rx)
            .iter()
            .any(|command| matches!(command, NetCommand::Git { .. })),
        "opening the sheet reads on demand but runs no git verb"
    );

    click(cx, "stash-close");
    assert!(
        cx.debug_bounds("stash-sheet").is_none(),
        "the close button closes it"
    );

    click(cx, "rail-Stash");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("stash-sheet").is_none(),
        "Escape closes the sheet"
    );

    click(cx, "rail-Stash");
    let scrim = cx.debug_bounds("stash-scrim").expect("the scrim draws");
    cx.simulate_click(
        gpui::point(
            scrim.origin.x + gpui::px(8.),
            scrim.origin.y + gpui::px(80.),
        ),
        gpui::Modifiers::default(),
    );
    draw(cx);
    assert!(
        cx.debug_bounds("stash-sheet").is_none(),
        "a press on the scrim outside the sheet closes it"
    );
}

/// The sheet's width is a share of the pane, not a fixed 820 px: it spans 90%
/// of the pane at every window size.
#[gpui::test]
fn the_stash_sheet_always_covers_ninety_percent_of_the_pane(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = open_changes(
        cx,
        "sheet-ninety-percent",
        vec![stash(0, HASH_A, "first")],
        Some(staged()),
        true,
    );
    click(cx, "rail-Stash");

    for (width, height) in [(1100., 760.), (1500., 960.)] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height)));
        draw(cx);
        let layer = cx
            .debug_bounds("stash-scrim")
            .expect("the scrim fills the pane");
        let sheet = cx
            .debug_bounds("stash-sheet")
            .expect("the sheet draws over the pane");
        let ratio = f32::from(sheet.size.width) / f32::from(layer.size.width);
        assert!(
            (ratio - 0.9).abs() < 0.01,
            "at {width}px the sheet covers {ratio:.3} of the pane: sheet {sheet:?}, layer {layer:?}"
        );
        let layer_right = layer.origin.x + layer.size.width;
        let sheet_right = sheet.origin.x + sheet.size.width;
        assert!(
            (sheet_right - layer_right).abs() < gpui::px(0.5),
            "the sheet stays right-anchored: sheet {sheet:?}, layer {layer:?}"
        );
    }
}

#[gpui::test]
fn the_toolbar_stash_entry_is_present_before_a_snapshot_and_when_clean(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = open_changes(cx, "stash-no-snapshot", Vec::new(), None, false);
    assert!(
        cx.debug_bounds("rail-Stash").is_some(),
        "the Stash entry is there before the first ChangesLoaded"
    );
    assert!(
        cx.debug_bounds("rail-badge-Stash").is_none(),
        "zero parked entries show no count"
    );
    assert!(
        label_text(cx, "rail-Stash").contains("no parked"),
        "the empty entry says so in its accessible name"
    );
    click(cx, "rail-Stash");
    assert!(cx.debug_bounds("stash-sheet").is_some());

    let (_store, _net_rx, cx) = open_changes(
        cx,
        "stash-clean-tree",
        Vec::new(),
        Some(GitChangeSnapshot::default()),
        true,
    );
    assert!(
        cx.debug_bounds("rail-Stash").is_some(),
        "a clean tree still offers the sheet"
    );
    assert!(cx.debug_bounds("rail-badge-Stash").is_none());
    assert!(label_text(cx, "rail-Stash").contains("no parked"));
    assert!(cx.debug_bounds("stash-band").is_none());
}

#[gpui::test]
fn the_palette_open_stashes_command_selects_changes_and_opens_the_sheet(cx: &mut TestAppContext) {
    let (store, _net_rx, cx) = open_changes(
        cx,
        "stash-palette",
        vec![stash(0, HASH_A, "first")],
        Some(staged()),
        true,
    );
    store.update(cx, |store, cx| {
        store.select_detail_tab(WorkspaceTab::History, cx);
    });
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |store, _| store.active_detail_tab()),
        WorkspaceTab::History
    );

    cx.simulate_keystrokes("ctrl-p");
    cx.simulate_input("open stashes");
    draw(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |store, _| store.active_detail_tab()),
        WorkspaceTab::Changes,
        "the palette command selects Changes"
    );
    assert!(
        cx.debug_bounds("stash-sheet").is_some(),
        "and opens the Stash sheet"
    );
}

#[gpui::test]
fn leaving_the_changes_tab_closes_the_stash_sheet(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = open_changes(
        cx,
        "stash-tab-switch",
        vec![stash(0, HASH_A, "newer")],
        Some(staged()),
        true,
    );
    let _ = drain_net(&_net_rx);
    click(cx, "rail-Stash");
    assert!(cx.debug_bounds("stash-sheet").is_some());
    click(cx, "detail-tab-overview");
    draw(cx);
    click(cx, "detail-tab-changes");
    draw(cx);
    assert!(
        cx.debug_bounds("stash-sheet").is_none(),
        "the sheet does not come back with the Changes tab"
    );
}

#[gpui::test]
fn the_sheet_lists_stashes_and_browses_one_files_tree_and_diff(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-browse",
        vec![stash(0, HASH_A, "newer"), stash(1, HASH_B, "older")],
        Some(staged()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let commands = drain_net(&net_rx);
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, NetCommand::GetStashSummaries { .. })),
        "opening asks for the rail summaries"
    );
    assert!(
        commands.iter().any(
            |command| matches!(command, NetCommand::GetStashDetails { hash, .. } if hash == HASH_A)
        ),
        "and for the first stash's detail"
    );
    let row_a = selector(format!("stash-row-{HASH_A}"));
    let row_b = selector(format!("stash-row-{HASH_B}"));
    assert!(cx.debug_bounds(row_a).is_some(), "the rail lists A");
    assert!(cx.debug_bounds(row_b).is_some(), "the rail lists B");

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashSummariesLoaded {
                folder: "/probe/alpha".into(),
                summaries: vec![summary(HASH_A, 2), summary(HASH_B, 1)],
            },
            cx,
        );
    });
    draw(cx);
    let _ = drain_net(&net_rx);

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                details: Some(details_with_two_files(HASH_A)),
            },
            cx,
        );
    });
    draw(cx);
    let commands = drain_net(&net_rx);
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::GetStashFilePatch { hash, path, .. }
                if hash == HASH_A && path == "src/a.rs"
        )),
        "the selected file's patch is asked once"
    );
    assert!(cx.debug_bounds("stash-files").is_some());
    assert!(
        cx.debug_bounds("stash-folder-src").is_some(),
        "the app-wide tree switch draws the stash's folders"
    );
    assert!(cx.debug_bounds("stash-file-0").is_some());
    assert!(cx.debug_bounds("stash-file-1").is_some());

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashFilePatchLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                path: "src/a.rs".into(),
                patch: "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n line\n-old\n+new\n".into(),
            },
            cx,
        );
    });
    draw(cx);
    let _ = drain_net(&net_rx);
    assert!(cx.debug_bounds("stash-diff").is_some());
    assert!(
        cx.debug_bounds("diff-added").is_some() && cx.debug_bounds("diff-removed").is_some(),
        "the stash patch reaches the shared diff pane"
    );

    // The stash diff expands over the sheet's rail and its own Files band;
    // Escape restores both without closing the sheet, and the icon restores
    // them on a second round trip.
    let collapsed_width = cx
        .debug_bounds("stash-diff")
        .expect("the stash diff pane draws")
        .size
        .width;
    click(cx, "diff-expand-toggle");
    assert!(
        cx.debug_bounds("stash-files").is_none(),
        "the detail's file band steps aside"
    );
    assert!(
        cx.debug_bounds(row_b).is_none(),
        "the sheet's stash rail steps aside"
    );
    let expanded_width = cx
        .debug_bounds("stash-diff")
        .expect("the expanded stash diff pane draws")
        .size
        .width;
    assert!(
        expanded_width > collapsed_width,
        "the diff takes the rail's width: {expanded_width} vs {collapsed_width}"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("stash-sheet").is_some(),
        "Escape restores the layout without closing the sheet"
    );
    assert!(cx.debug_bounds("stash-files").is_some());
    assert!(cx.debug_bounds(row_b).is_some());

    click(cx, "diff-expand-toggle");
    assert!(cx.debug_bounds("stash-files").is_none());
    click(cx, "diff-expand-toggle");
    assert!(
        cx.debug_bounds("stash-files").is_some(),
        "the icon restores the band again"
    );

    // The folder folds in the sheet's own tree; the selection stays on a.rs.
    click(cx, "stash-folder-src");
    assert!(cx.debug_bounds("stash-folder-src").is_some());
    assert!(
        cx.debug_bounds("stash-file-0").is_none(),
        "folding hides the child file rows"
    );
    click(cx, "stash-folder-src");
    assert!(cx.debug_bounds("stash-file-0").is_some());

    // Selecting another file asks for that path's patch.
    click(cx, "stash-file-1");
    let commands = drain_net(&net_rx);
    assert!(
        commands.iter().any(|command| matches!(
            command,
            NetCommand::GetStashFilePatch { hash, path, .. }
                if hash == HASH_A && path == "src/b.rs"
        )),
        "the second file loads its own patch"
    );

    // Selecting the other stash asks for B by id and does not keep A's files.
    click(cx, row_b);
    let commands = drain_net(&net_rx);
    assert!(
        commands.iter().any(
            |command| matches!(command, NetCommand::GetStashDetails { hash, .. } if hash == HASH_B)
        ),
        "B's detail is requested by its OID"
    );
    assert!(
        cx.debug_bounds("stash-files").is_none(),
        "A's file band must not linger while B loads"
    );
}

#[gpui::test]
fn stash_selection_is_keyed_by_oid_across_a_list_shift(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-shift",
        vec![stash(0, HASH_A, "newer"), stash(1, HASH_B, "older")],
        Some(staged()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                details: Some(details_with_two_files(HASH_A)),
            },
            cx,
        );
    });
    draw(cx);
    let _ = drain_net(&net_rx);
    assert!(cx.debug_bounds("stash-files").is_some());

    // A new stash lands on top; A moves down to index 1 and must stay selected
    // by its id, with its already-loaded detail still on screen.
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: Some(staged()),
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: vec![stash(0, HASH_C, "newest"), stash(1, HASH_A, "newer")],
            },
            cx,
        );
    });
    draw(cx);
    let _ = drain_net(&net_rx);
    assert!(
        cx.debug_bounds("stash-files").is_some(),
        "A's detail survives the shift"
    );
    assert!(
        cx.debug_bounds(selector(format!("stash-row-{HASH_A}")))
            .is_some()
    );
    assert!(
        cx.debug_bounds(selector(format!("stash-row-{HASH_C}")))
            .is_some()
    );

    // A leaves the list: the selection lands on the same (now clamped) index,
    // C, and A's files must not be shown while C's detail loads.
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: Some(staged()),
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: vec![stash(0, HASH_C, "newest")],
            },
            cx,
        );
    });
    draw(cx);
    let commands = drain_net(&net_rx);
    assert!(
        commands.iter().any(
            |command| matches!(command, NetCommand::GetStashDetails { hash, .. } if hash == HASH_C)
        ),
        "the fallback entry is loaded by its OID"
    );
    assert!(
        cx.debug_bounds("stash-files").is_none(),
        "the removed entry's detail is dropped"
    );
    assert!(
        cx.debug_bounds(selector(format!("stash-row-{HASH_A}")))
            .is_none(),
        "the removed entry leaves the rail"
    );
}

#[gpui::test]
fn stash_files_follow_the_shared_tree_switch(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-tree-switch",
        vec![stash(0, HASH_A, "newer")],
        Some(staged()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                details: Some(details_with_two_files(HASH_A)),
            },
            cx,
        );
    });
    draw(cx);
    let _ = drain_net(&net_rx);
    assert!(cx.debug_bounds("stash-folder-src").is_some());
    let toggle = cx
        .debug_bounds("files-tree-toggle")
        .expect("the stash Files head carries the tree toggle");
    let diff = cx.debug_bounds("stash-diff").expect("the stash diff draws");
    assert!(
        toggle.origin.y < diff.origin.y,
        "the tree toggle sits in the stash Files head, not the diff header"
    );

    store.update(cx, |store, _| store.set_tree_view(false));
    draw(cx);
    assert!(
        cx.debug_bounds("stash-folder-src").is_none(),
        "turning the app-wide switch off removes the stash folders"
    );
    assert!(cx.debug_bounds("stash-file-0").is_some());
    assert!(cx.debug_bounds("stash-file-1").is_some());

    store.update(cx, |store, _| store.set_tree_view(true));
    draw(cx);
    assert!(
        cx.debug_bounds("stash-folder-src").is_some(),
        "turning it back on restores the tree without a sheet-specific toggle"
    );
}

#[gpui::test]
fn closing_the_sheet_clears_a_find_opened_on_a_stash(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-find-reset",
        vec![stash(0, HASH_A, "newer")],
        Some(staged()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                details: Some(details_with_two_files(HASH_A)),
            },
            cx,
        );
        store.on_net_event(
            UiEvent::StashFilePatchLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                path: "src/a.rs".into(),
                patch: "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n line\n-old\n+new\n".into(),
            },
            cx,
        );
    });
    draw(cx);
    let _ = drain_net(&net_rx);
    assert!(cx.debug_bounds("diff-find").is_some());
    click(cx, "diff-find");
    assert!(
        cx.debug_bounds("diff-find-bar").is_some(),
        "the shared diff pane opens find on the stash patch"
    );
    click(cx, "stash-close");
    assert!(cx.debug_bounds("stash-sheet").is_none());
    assert!(
        cx.debug_bounds("diff-find-bar").is_none(),
        "the working-tree diff must not inherit the stash pane's find"
    );
}

#[gpui::test]
fn stash_actions_use_the_live_reference_and_arm_drop_once(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-actions",
        vec![stash(0, HASH_A, "newer"), stash(1, HASH_B, "older")],
        Some(staged()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);

    // The sheet's row still names A, while an external shift has moved its
    // live reflog name. The verb must resolve the reference at the click.
    store.update(cx, |store, _| {
        store.stashes[0].reference = "stash@{4}".into();
    });
    draw(cx);
    click(cx, "stash-restore");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPop { hash, reference }]
                if hash == HASH_A && reference == "stash@{4}"
        ),
        "Restore sends A's id and its current reference"
    );

    // One git job at a time: the other verbs stay drawn but do nothing.
    click(cx, "stash-apply");
    assert!(
        git_actions(&drain_net(&net_rx)).is_empty(),
        "a running verb disables the sibling actions"
    );
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "stash pop",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: Some("stash@{4}".into()),
            },
            cx,
        );
    });
    draw(cx);

    click(cx, "stash-apply");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashApply { hash, reference }]
                if hash == HASH_A && reference == "stash@{4}"
        ),
        "Apply sends the same id and the live reference"
    );
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "stash apply",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: Some("stash@{4}".into()),
            },
            cx,
        );
    });
    draw(cx);

    // Drop's first press only arms; selecting another row clears that arm.
    click(cx, "stash-drop");
    assert!(
        git_actions(&drain_net(&net_rx)).is_empty(),
        "the first Drop press only arms"
    );
    let row_b = selector(format!("stash-row-{HASH_B}"));
    click(cx, row_b);
    let _ = drain_net(&net_rx);
    let row_a = selector(format!("stash-row-{HASH_A}"));
    click(cx, row_a);
    let _ = drain_net(&net_rx);
    click(cx, "stash-drop");
    assert!(
        git_actions(&drain_net(&net_rx)).is_empty(),
        "the old arm did not survive the selection change"
    );
    click(cx, "stash-drop");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashDrop { hash, reference }]
                if hash == HASH_A && reference == "stash@{4}"
        ),
        "the second Drop press drops A by id and live reference"
    );
}

#[gpui::test]
fn composer_sends_the_message_and_untracked_choice(cx: &mut TestAppContext) {
    let (_store, net_rx, cx) = open_changes(
        cx,
        "stash-composer",
        Vec::new(),
        Some(dirty_with_untracked()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    assert!(
        cx.debug_bounds("stash-new").is_some(),
        "the sheet header offers New stash"
    );
    click(cx, "stash-new");
    assert!(cx.debug_bounds("stash-message-field").is_some());
    assert!(cx.debug_bounds("stash-cancel").is_some());
    assert!(cx.debug_bounds("stash-submit").is_some());
    assert!(
        cx.debug_bounds("stash-untracked").is_some(),
        "untracked files bring the Include untracked switch"
    );
    assert_eq!(
        label_text(cx, "stash-composer-hint"),
        "3 changed files on main · 2 modified, 1 untracked",
        "three unique paths are counted, not the four staged/unstaged side entries"
    );
    assert_eq!(
        label_text(cx, "stash-untracked"),
        "Include untracked (1)",
        "the switch counts the untracked files it would add"
    );

    click(cx, "stash-message-field");
    cx.simulate_input("park it");
    draw(cx);
    click(cx, "stash-submit");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPush {
                message,
                include_untracked,
                staged_only
            }] if message == "park it" && *include_untracked && !*staged_only
        ),
        "the first push sends the typed message with untracked on by default"
    );
    assert!(
        cx.debug_bounds("stash-message-field").is_none(),
        "the composer closes after sending"
    );
    assert!(cx.debug_bounds("stash-sheet").is_some());

    // A new attempt starts with an empty box; switching untracked off must
    // reach the action as `include_untracked: false`.
    store_done(&_store, cx);
    click(cx, "stash-new");
    click(cx, "stash-untracked");
    assert_eq!(
        label_text(cx, "stash-composer-hint"),
        "2 of 3 changed files will be stashed · 1 untracked will stay in the working tree",
        "switching untracked off drops it from the count"
    );
    click(cx, "stash-submit");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPush {
                message,
                include_untracked,
                staged_only
            }] if message.is_empty() && !*include_untracked && !*staged_only
        ),
        "the toggle reaches the push as include_untracked=false"
    );
}

/// The composer offers the whole tree or just the index: Staged only parks the
/// staged files, leaves the unstaged and untracked ones in the tree, and a
/// fresh attempt resets to All changes.
#[gpui::test]
fn composer_can_stash_only_the_index(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-staged-scope",
        Vec::new(),
        Some(dirty_with_untracked()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    click(cx, "stash-new");

    assert!(
        cx.debug_bounds("stash-scope-all").is_some()
            && cx.debug_bounds("stash-scope-staged").is_some(),
        "the composer offers both stash scopes"
    );
    assert!(
        cx.debug_bounds("stash-untracked").is_some(),
        "All changes still offers the untracked switch"
    );

    click(cx, "stash-scope-staged");
    assert_eq!(
        label_text(cx, "stash-composer-hint"),
        "1 staged file will be stashed · unstaged and untracked changes stay in the working tree",
        "the staged count drives the hint"
    );
    assert!(
        cx.debug_bounds("stash-untracked").is_none(),
        "untracked files cannot join a staged-only stash"
    );

    click(cx, "stash-message-field");
    cx.simulate_input("index only");
    draw(cx);
    click(cx, "stash-submit");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPush {
                message,
                include_untracked,
                staged_only
            }] if message == "index only" && !*include_untracked && *staged_only
        ),
        "the staged scope reaches git as --staged without -u"
    );

    store_done(&store, cx);
    click(cx, "stash-new");
    assert_eq!(
        label_text(cx, "stash-composer-hint"),
        "3 changed files on main · 2 modified, 1 untracked",
        "a new attempt resets to All changes"
    );
    assert!(
        cx.debug_bounds("stash-untracked").is_some(),
        "the untracked switch is back with All changes"
    );
}

fn store_done(store: &gpui::Entity<Store>, cx: &mut VisualTestContext) {
    finish_git(store, cx, "stash", None);
}

#[gpui::test]
fn composer_enter_sends_and_escape_or_cancel_keeps_the_sheet(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-composer-keys",
        Vec::new(),
        Some(dirty_with_untracked()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    click(cx, "stash-new");
    click(cx, "stash-message-field");
    cx.simulate_input("via enter");
    draw(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPush {
                message,
                include_untracked,
                staged_only
            }] if message == "via enter" && *include_untracked && !*staged_only
        ),
        "Enter in the message field sends the same push as the button"
    );
    assert!(cx.debug_bounds("stash-message-field").is_none());
    finish_git(&store, cx, "stash", None);

    // Escape belongs to the composer first: it closes only the composer.
    click(cx, "stash-new");
    click(cx, "stash-message-field");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("stash-message-field").is_none(),
        "Escape closes the composer"
    );
    assert!(
        cx.debug_bounds("stash-sheet").is_some(),
        "Escape leaves the sheet open"
    );
    let _ = drain_net(&net_rx);

    click(cx, "stash-new");
    assert!(cx.debug_bounds("stash-message-field").is_some());
    click(cx, "stash-cancel");
    assert!(
        cx.debug_bounds("stash-message-field").is_none(),
        "Cancel closes the composer"
    );
    assert!(cx.debug_bounds("stash-sheet").is_some());
    assert!(
        git_actions(&drain_net(&net_rx)).is_empty(),
        "closing the composer sends nothing"
    );
}

#[gpui::test]
fn composer_is_disabled_for_a_clean_tree_or_untracked_only_when_toggled_off(
    cx: &mut TestAppContext,
) {
    let (_store, net_rx, cx) = open_changes(
        cx,
        "stash-composer-clean",
        Vec::new(),
        Some(GitChangeSnapshot::default()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    click(cx, "stash-new");
    assert!(cx.debug_bounds("stash-message-field").is_some());
    assert!(
        cx.debug_bounds("stash-untracked").is_none(),
        "no untracked files means no Include untracked switch"
    );
    assert_eq!(
        label_text(cx, "stash-composer-hint"),
        "Working tree is clean — nothing to stash."
    );
    click(cx, "stash-message-field");
    cx.simulate_input("nothing to park");
    draw(cx);
    click(cx, "stash-submit");
    assert!(
        git_actions(&drain_net(&net_rx)).is_empty(),
        "a clean tree cannot send a stash"
    );
    assert!(
        cx.debug_bounds("stash-message-field").is_some(),
        "the disabled composer stays open for correction"
    );

    let untracked = GitChangedFile {
        path: "new.txt".into(),
        status_code: "?".into(),
        additions: Some(1),
        deletions: None,
    };
    let only_untracked = GitChangeSnapshot {
        status_files: vec![untracked.clone()],
        staged_files: Vec::new(),
        unstaged_files: vec![untracked],
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    };
    let (_store, net_rx, cx) = open_changes(
        cx,
        "stash-composer-only-untracked",
        Vec::new(),
        Some(only_untracked),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    click(cx, "stash-new");
    click(cx, "stash-untracked");
    assert_eq!(
        label_text(cx, "stash-composer-hint"),
        "Only untracked files — include them to stash.",
        "the only file is untracked and excluded"
    );
    click(cx, "stash-submit");
    assert!(
        git_actions(&drain_net(&net_rx)).is_empty(),
        "untracked-only with the switch off has nothing to stash"
    );
    assert!(cx.debug_bounds("stash-message-field").is_some());
    click(cx, "stash-untracked");
    assert_eq!(
        label_text(cx, "stash-composer-hint"),
        "1 changed file on main · 0 modified, 1 untracked"
    );
    click(cx, "stash-submit");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPush { include_untracked, .. }] if *include_untracked
        ),
        "turning the switch on makes the untracked file stashable"
    );
}

#[gpui::test]
fn a_successful_push_selects_the_newest_stash(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-composer-newest",
        vec![stash(0, HASH_A, "older")],
        Some(dirty_with_untracked()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    click(cx, "stash-new");
    click(cx, "stash-message-field");
    cx.simulate_input("brand new");
    draw(cx);
    click(cx, "stash-submit");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPush { message, .. }] if message == "brand new"
        ),
        "the push is on the wire"
    );
    finish_git(&store, cx, "stash", None);

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: Some(dirty_with_untracked()),
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: vec![stash(0, HASH_C, "brand new"), stash(1, HASH_A, "older")],
            },
            cx,
        );
    });
    draw(cx);
    let commands = drain_net(&net_rx);
    assert!(
        commands.iter().any(
            |command| matches!(command, NetCommand::GetStashDetails { hash, .. } if hash == HASH_C)
        ),
        "the new top entry, not the old selection, is loaded after the refresh"
    );
    let _ = selector(format!("stash-row-{HASH_C}"));
    assert!(
        cx.debug_bounds(selector(format!("stash-row-{HASH_C}")))
            .is_some(),
        "the new stash is on the rail"
    );
    assert!(
        label_text(cx, "rail-Stash").contains("2 parked"),
        "the toolbar count follows the refreshed list"
    );
    assert!(
        cx.debug_bounds("stash-new").is_some(),
        "the sheet stays open"
    );
}

#[gpui::test]
fn end_to_end_push_browse_and_apply(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open_changes(
        cx,
        "stash-e2e",
        vec![stash(0, HASH_A, "older")],
        Some(dirty_with_untracked()),
        true,
    );
    let _ = drain_net(&net_rx);
    click(cx, "rail-Stash");
    let _ = drain_net(&net_rx);
    assert!(label_text(cx, "rail-Stash").contains("1 parked"));

    // New stash from the composer, with untracked on by default.
    click(cx, "stash-new");
    click(cx, "stash-message-field");
    cx.simulate_input("e2e stash");
    draw(cx);
    click(cx, "stash-submit");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashPush {
                message,
                include_untracked,
                staged_only
            }] if message == "e2e stash" && *include_untracked && !*staged_only
        ),
        "the composer sends the push"
    );
    finish_git(&store, cx, "stash", None);

    // The successful push's reload carries the new entry; it becomes the
    // selection and its detail + first patch load on demand.
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: Some(dirty_with_untracked()),
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: vec![stash(0, HASH_C, "e2e stash"), stash(1, HASH_A, "older")],
            },
            cx,
        );
    });
    draw(cx);
    let commands = drain_net(&net_rx);
    assert!(commands.iter().any(
        |command| matches!(command, NetCommand::GetStashDetails { hash, .. } if hash == HASH_C)
    ));
    assert!(label_text(cx, "rail-Stash").contains("2 parked"));

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_C.into(),
                details: Some(details_with_two_files(HASH_C)),
            },
            cx,
        );
    });
    draw(cx);
    let commands = drain_net(&net_rx);
    assert!(commands.iter().any(|command| matches!(
        command,
        NetCommand::GetStashFilePatch { hash, path, .. }
            if hash == HASH_C && path == "src/a.rs"
    )));
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StashFilePatchLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_C.into(),
                path: "src/a.rs".into(),
                patch: "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n line\n-old\n+new\n".into(),
            },
            cx,
        );
    });
    draw(cx);
    let _ = drain_net(&net_rx);
    assert!(cx.debug_bounds("stash-diff").is_some());
    assert!(cx.debug_bounds("diff-added").is_some());

    // Apply uses the OID and the live reference; the entry stays, so the
    // toolbar count is still two after the verb settles.
    click(cx, "stash-apply");
    assert!(
        matches!(
            git_actions(&drain_net(&net_rx)).as_slice(),
            [GitAction::StashApply { hash, reference }]
                if hash == HASH_C && reference == "stash@{0}"
        ),
        "Apply sends the new stash with its live reference"
    );
    finish_git(&store, cx, "stash apply", Some("stash@{0}"));
    assert!(
        label_text(cx, "rail-Stash").contains("2 parked"),
        "Apply keeps the entry in the count"
    );
    assert!(cx.debug_bounds("stash-sheet").is_some());
}

#[gpui::test]
fn stash_events_guard_their_folder_and_oid_and_prune_on_reload(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_| {
        let mut store = Store::with_settings(net_tx, scratch_service("events"));
        store.selected_repo = Some("/probe/alpha".into());
        store
    });
    let first = vec![stash(0, HASH_A, "first"), stash(1, HASH_B, "older")];
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: None,
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: first,
            },
            cx,
        );
    });
    let generation = cx.read_entity(&store, |store, _| store.stashes_generation);

    let summary = GitStashSummary {
        hash: HASH_A.into(),
        files: 2,
        additions: 5,
        deletions: 1,
        stats_truncated: false,
    };
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::StashSummariesLoaded {
                folder: "/probe/alpha".into(),
                summaries: vec![summary.clone()],
            },
            cx,
        );
        // another repository's answer must not land in this one
        store.on_net_event(
            UiEvent::StashSummariesLoaded {
                folder: "/probe/beta".into(),
                summaries: vec![GitStashSummary {
                    hash: HASH_B.into(),
                    files: 99,
                    additions: 99,
                    deletions: 99,
                    stats_truncated: false,
                }],
            },
            cx,
        );
    });
    {
        let (map, _) = cx.read_entity(&store, |store, _| {
            (store.stash_summaries.clone(), store.stashes_generation)
        });
        assert_eq!(map.len(), 1, "the wrong-folder summary was ignored");
        assert_eq!(map.get(HASH_A).map(|s| s.files), Some(2));
    }

    // A detail answer settles even when it is None: the sheet can stop
    // loading. An answer for an id the list does not carry is ignored.
    let details = GitStashDetails {
        hash: HASH_A.into(),
        files: vec![GitChangedFile {
            path: "a.txt".into(),
            status_code: "M".into(),
            additions: Some(1),
            deletions: Some(0),
        }],
        stats_truncated: false,
    };
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                details: Some(details),
            },
            cx,
        );
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: "cccccccccccccccccccccccccccccccccccccccc".into(),
                details: None,
            },
            cx,
        );
        store.on_net_event(
            UiEvent::StashFilePatchLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_A.into(),
                path: "a.txt".into(),
                patch: "diff --git a/a.txt b/a.txt".into(),
            },
            cx,
        );
        store.on_net_event(
            UiEvent::StashFilePatchLoaded {
                folder: "/probe/alpha".into(),
                hash: "cccccccccccccccccccccccccccccccccccccccc".into(),
                path: "a.txt".into(),
                patch: "stale".into(),
            },
            cx,
        );
    });
    {
        let (for_oid, detail_files, patches) = cx.read_entity(&store, |store, _| {
            (
                store.stash_details_for.clone(),
                store
                    .stash_details
                    .as_ref()
                    .map(|details| details.files.len()),
                store.stash_file_patches.clone(),
            )
        });
        assert_eq!(for_oid.as_deref(), Some(HASH_A));
        assert_eq!(detail_files, Some(1));
        assert_eq!(patches.len(), 1, "the unknown-OID patch was ignored");
        assert!(patches[0].0.starts_with(HASH_A));
    }

    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::StashDetailsLoaded {
                folder: "/probe/alpha".into(),
                hash: HASH_B.into(),
                details: None,
            },
            cx,
        );
    });
    {
        let (for_oid, details) = cx.read_entity(&store, |store, _| {
            (
                store.stash_details_for.clone(),
                store.stash_details.is_some(),
            )
        });
        assert_eq!(
            for_oid.as_deref(),
            Some(HASH_B),
            "a settled failure is recorded"
        );
        assert!(!details, "and carries no stale details");
    }

    // Reload with only B: A's summary, queued patch and detail (for B now)
    // survive according to their ids; A's cached answer is dropped.
    cx.update_entity(&store, |store, cx| {
        store.on_net_event(
            UiEvent::ChangesLoaded {
                folder: "/probe/alpha".into(),
                snapshot: None,
                branches: Vec::new(),
                base_branch: None,
                recent: Vec::new(),
                stashes: vec![stash(0, HASH_B, "older")],
            },
            cx,
        );
    });
    {
        let (generation_after, summaries, patches, for_oid, stashes) =
            cx.read_entity(&store, |store, _| {
                (
                    store.stashes_generation,
                    store.stash_summaries.len(),
                    store.stash_file_patches.len(),
                    store.stash_details_for.clone(),
                    store.stashes.len(),
                )
            });
        assert_eq!(
            generation_after,
            generation + 1,
            "the reload bumps the generation"
        );
        assert_eq!(summaries, 0, "A's summary left with A");
        assert_eq!(patches, 0, "A's queued patch left with A");
        assert_eq!(stashes, 1);
        assert_eq!(
            for_oid.as_deref(),
            Some(HASH_B),
            "B's settled answer is kept while B remains"
        );
    }

    // A repo switch clears the whole stash workspace slice.
    cx.update_entity(&store, |store, cx| store.clear_selection(cx));
    {
        let (stashes, generation_after, summaries, details, patches) =
            cx.read_entity(&store, |store, _| {
                (
                    store.stashes.len(),
                    store.stashes_generation,
                    store.stash_summaries.len(),
                    store.stash_details.is_some(),
                    store.stash_file_patches.len(),
                )
            });
        assert_eq!(stashes, 0);
        assert_eq!(summaries, 0);
        assert!(!details);
        assert_eq!(patches, 0);
        assert!(
            generation_after > generation,
            "clearing counts as a list change"
        );
    }
}
