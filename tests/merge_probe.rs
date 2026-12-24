//! The Merge section draws its header, conflict list and aligned source panes
//! from an injected session; a real session comes from the core read model,
//! so this probe keeps the page honest about the shape it consumes.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};
use warp_station::net::{MergeActionKind, UiEvent};
use warp_station::store::Store;
use warp_station::ui::merge::MergePage;
use warp_station_core::git::merge::{
    ConflictBlock, LineSpan, MergeFile, MergeOperation, MergeRow, MergeSession, TextMerge,
    WholeFileConflict, WholeFileReason,
};
use warp_station_core::repo_store::{RepoEntry, StatusProbe};

/// Points HOME at a scratch folder once, so no probe reads or writes the
/// developer's real `~/.warp`.
fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home =
            std::env::temp_dir().join(format!("warp-station-merge-probe-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        // SAFETY: process-global env; every probe here calls this first.
        // USERPROFILE too: Windows resolves the data root from it first.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
        };
    });
}

/// Scratch settings for one probe, keyed like the other page probes so
/// parallel tests never share a file.
fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-merge-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

/// One conflicted file in the shape the core reader returns for a plain merge.
fn session() -> MergeSession {
    MergeSession {
        operation: Some(MergeOperation::Merge),
        files: vec![MergeFile::Text(TextMerge {
            path: "a.txt".into(),
            ours: vec!["main".into()],
            theirs: vec!["feature".into()],
            result: vec![
                "<<<<<<< HEAD".into(),
                "main".into(),
                "=======".into(),
                "feature".into(),
                ">>>>>>> feature".into(),
            ],
            blocks: vec![ConflictBlock {
                result: LineSpan { start: 0, len: 5 },
                ours: Some(LineSpan { start: 0, len: 1 }),
                theirs: Some(LineSpan { start: 0, len: 1 }),
                ours_text: vec!["main".into()],
                theirs_text: vec!["feature".into()],
                base_text: Vec::new(),
            }],
            rows: vec![MergeRow {
                ours: Some(0),
                theirs: Some(0),
                base: None,
                block: Some(0),
            }],
            base: Vec::new(),
        })],
    }
}

/// The same conflict with the base section a diff3 marker style carries: the
/// ancestor column has something to show, so the page offers its toggle.
fn diff3_session() -> MergeSession {
    MergeSession {
        operation: Some(MergeOperation::Merge),
        files: vec![MergeFile::Text(TextMerge {
            path: "a.txt".into(),
            ours: vec!["main".into()],
            theirs: vec!["feature".into()],
            result: vec![
                "<<<<<<< HEAD".into(),
                "main".into(),
                "||||||| merged common".into(),
                "base".into(),
                "=======".into(),
                "feature".into(),
                ">>>>>>> feature".into(),
            ],
            blocks: vec![ConflictBlock {
                result: LineSpan { start: 0, len: 7 },
                ours: Some(LineSpan { start: 0, len: 1 }),
                theirs: Some(LineSpan { start: 0, len: 1 }),
                ours_text: vec!["main".into()],
                theirs_text: vec!["feature".into()],
                base_text: vec!["base".into()],
            }],
            rows: vec![MergeRow {
                ours: Some(0),
                theirs: Some(0),
                base: Some(0),
                block: Some(0),
            }],
            base: vec!["base".into()],
        })],
    }
}

#[gpui_kit::gpui::test]
fn the_merge_page_draws_its_files_and_panes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("draw")));
    cx.update_entity(&store, |store: &mut Store, _| {
        let folder = "/tmp/merge-probe".to_string();
        store
            .merge_ops
            .insert(folder.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder);
        store.merge_generation = 1;
    });

    let (_handle, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(cx.debug_bounds("merge-page").is_some(), "the page draws");
    assert!(
        cx.debug_bounds("merge-header").is_some(),
        "the header draws"
    );
    assert!(
        cx.debug_bounds("merge-file-row").is_some(),
        "the conflict row draws"
    );
    assert!(
        cx.debug_bounds("merge-panes").is_some(),
        "the two source panes draw"
    );
    assert!(
        cx.debug_bounds("aligned-head").is_some(),
        "the kit's pane head draws the column labels"
    );
    assert!(
        cx.debug_bounds("aligned-panes").is_some(),
        "the diff kit's aligned body draws the rows"
    );
    assert!(
        cx.debug_bounds("merge-base").is_none(),
        "a default-style conflict has no ancestor to show"
    );
}

#[gpui_kit::gpui::test]
fn opening_the_editor_claims_the_detail(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("open")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        let folder = "/probe/alpha".to_string();
        store
            .merge_ops
            .insert(folder.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder);
        store.merge_generation = 1;
        cx.notify();
    });
    assert!(
        cx.update_entity(&store, |store: &mut Store, cx| {
            store.open_merge_editor(cx);
            store.merge_editor_open
        }),
        "the detail switcher opens the merge editor"
    );
    assert!(
        cx.update_entity(&store, |store: &mut Store, _| {
            store.merge_file_for("a.txt").is_some()
        }),
        "Changes can tell a conflicted path from an untracked one"
    );
    cx.update_entity(&store, |store: &mut Store, cx| store.close_merge_editor(cx));
    assert!(
        !cx.update_entity(&store, |store: &mut Store, _| store.merge_editor_open),
        "Close leaves the editor"
    );
}

/// The Result is seeded off the render thread: the page asks for the worktree
/// file once per selected file, the answer lands as the pane, and a second draw
/// does not read again. A clean buffer follows the file when it changes on
/// disk, while a dirty one only says so and keeps the edits.
#[gpui_kit::gpui::test]
fn the_result_seeds_and_reloads_off_the_render_thread(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = std::env::temp_dir().join(format!(
        "warp-station-merge-probe-external-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("the fixture directory creates");
    let worktree = folder.join("a.txt");
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\nfeature\n>>>>>>> feature\n",
    )
    .expect("the fixture file writes");
    let folder_text = folder.to_string_lossy().to_string();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("external")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        store
            .merge_ops
            .insert(folder_text.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder_text.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder_text.clone());
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    // the seed read is a task, not a call inside draw: the pane appears with
    // its answer, and the pick boxes are the pane
    assert!(
        cx.debug_bounds("merge-pick-0-theirs-0").is_some(),
        "the background seed lands the Result pane"
    );

    // a draw of the same file does not re-seed: the pick the user took stays
    click(cx, "merge-pick-0-theirs-0");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("merge-pick-0-theirs-0").is_some(),
        "a redraw keeps the composed buffer instead of seeding it again"
    );
    click(cx, "merge-save");
    assert_eq!(
        std::fs::read_to_string(&worktree).expect("the result writes"),
        "main\nfeature\n",
        "the composed picks were saved, not a freshly seeded default"
    );

    // the file changes under a clean buffer: the check reloads it
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\nother\n>>>>>>> feature\n",
    )
    .expect("the file changes on disk");
    // the check runs at most once a second, and its clock is wall time; a
    // second of real waiting is what a person sees between two frames
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // the frame that starts the check, then the frame its answer lands for
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    click(cx, "merge-pick-0-theirs-0");
    click(cx, "merge-save");
    assert_eq!(
        std::fs::read_to_string(&worktree).expect("the result writes"),
        "main\nother\n",
        "a clean buffer took the file the worktree now has"
    );

    // a dirty buffer is only flagged: the edits stay and the file is not read
    // over them
    click(cx, "merge-pick-0-ours-0");
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\ntheirs-again\n>>>>>>> feature\n",
    )
    .expect("the file changes again");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // one frame starts the check, the next lands its answer: the check is a
    // task, not a call inside draw
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("merge-external").is_some(),
        "a dirty buffer says the file changed instead of reloading it"
    );
    // the save re-stats and refuses: the outside edit is what stays on disk,
    // the buffer the user still has is kept, and the bar says why. Until the
    // re-stat guard, this write silently replaced the change that landed in
    // the check's one-second window — the bug this probe now pins.
    click(cx, "merge-save");
    let saved = std::fs::read_to_string(&worktree).expect("the refused save wrote nothing");
    assert!(
        saved.contains("theirs-again"),
        "the outside change survives a refused save: {saved:?}"
    );
    assert!(
        cx.debug_bounds("merge-save-error").is_some(),
        "the refusal says why the buffer was not written"
    );
    assert!(
        cx.debug_bounds("merge-dirty").is_some(),
        "a refused save keeps the buffer dirty instead of claiming it landed"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

/// The two verbs that end the operation: Complete is the dirty-gated primary,
/// Abort is armed. A session with no files is a stopped merge whose paths are
/// all staged, so the page must still draw with both verbs reachable.
#[gpui_kit::gpui::test]
fn a_staged_operation_keeps_its_complete_and_abort_verbs(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("staged")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        let folder = "/tmp/merge-probe-staged".to_string();
        store
            .merge_ops
            .insert(folder.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder.clone());
        store.merge = Some(MergeSession {
            operation: Some(MergeOperation::Merge),
            files: Vec::new(),
        });
        store.merge_loaded_for = Some(folder);
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    assert!(
        cx.debug_bounds("merge-resolved").is_some(),
        "the body says every path is staged"
    );
    assert!(
        cx.debug_bounds("merge-complete").is_some(),
        "Complete stays reachable after the last path is staged"
    );
    assert!(
        cx.debug_bounds("merge-abort").is_some(),
        "Abort stays reachable after the last path is staged"
    );

    // Complete sends the whole-operation verb with no path: there is none
    click(cx, "merge-complete");
    let sent: Vec<MergeActionKind> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter_map(|command| match command {
            warp_station::net::NetCommand::MergeAction { action, path, .. } => {
                assert!(path.is_empty(), "a whole-operation verb names no path");
                Some(action)
            }
            _ => None,
        })
        .collect();
    assert_eq!(sent, vec![MergeActionKind::Continue]);

    // Abort takes two clicks: the first only arms, and the second is the one
    // that sends the verb
    click(cx, "merge-abort");
    assert!(
        cx.debug_bounds("merge-abort").is_some(),
        "the first press arms instead of acting"
    );
    click(cx, "merge-abort");
    let sent: Vec<MergeActionKind> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter_map(|command| match command {
            warp_station::net::NetCommand::MergeAction { action, .. } => Some(action),
            _ => None,
        })
        .collect();
    assert_eq!(sent, vec![MergeActionKind::Abort]);
}

/// Complete is gated by the index, not by the picks: taking every line of a
/// conflict leaves git still stopped, and only Staging the file empties the
/// page's session. The probe proves the gate follows the session, so a page
/// that drew before a stage landed cannot offer the verb git would refuse.
#[gpui_kit::gpui::test]
fn complete_waits_for_every_path_to_be_staged(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("complete-gate")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        let folder = "/tmp/merge-probe-complete-gate".to_string();
        store
            .merge_ops
            .insert(folder.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder);
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    click(cx, "merge-complete");
    assert!(
        !std::iter::from_fn(|| net_rx.try_recv().ok())
            .any(|command| matches!(command, warp_station::net::NetCommand::MergeAction { .. })),
        "a conflict still in the index does not complete the merge"
    );

    // the net thread's own answer carries the staged session: no rows left
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::MergeLoaded {
                folder: "/tmp/merge-probe-complete-gate".into(),
                session: Some(MergeSession {
                    operation: Some(MergeOperation::Merge),
                    files: Vec::new(),
                }),
            },
            cx,
        );
    });
    draw(cx);
    click(cx, "merge-complete");
    assert!(
        std::iter::from_fn(|| net_rx.try_recv().ok()).any(|command| matches!(
            command,
            warp_station::net::NetCommand::MergeAction {
                action: MergeActionKind::Continue,
                ..
            }
        )),
        "an emptied session completes it"
    );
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

#[gpui_kit::gpui::test]
fn picking_lines_composes_the_result_and_saves(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = std::env::temp_dir().join(format!(
        "warp-station-merge-probe-take-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("the fixture directory creates");
    let worktree = folder.join("a.txt");
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\nfeature\n>>>>>>> feature\n",
    )
    .expect("the fixture file writes");
    let folder_text = folder.to_string_lossy().to_string();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("take")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        store
            .merge_ops
            .insert(folder_text.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder_text.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder_text.clone());
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    // the Current line starts picked: adding Incoming composes both, in row
    // order, with Current first
    click(cx, "merge-pick-0-theirs-0");
    click(cx, "merge-save");
    let saved = std::fs::read_to_string(&worktree).expect("the result writes");
    assert_eq!(saved, "main\nfeature\n");
    // dropping the Current pick leaves only the Incoming line
    click(cx, "merge-pick-0-ours-0");
    click(cx, "merge-save");
    let saved = std::fs::read_to_string(&worktree).expect("the result writes");
    assert_eq!(saved, "feature\n");
    let _ = std::fs::remove_dir_all(&folder);
}

#[gpui_kit::gpui::test]
fn the_base_column_toggles_behind_its_button(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("base")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        let folder = "/tmp/merge-probe-base".to_string();
        store
            .merge_ops
            .insert(folder.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder.clone());
        store.merge = Some(diff3_session());
        store.merge_loaded_for = Some(folder);
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    assert!(
        cx.debug_bounds("aligned-base").is_none(),
        "the ancestor column stays hidden until it is asked for"
    );
    assert!(
        cx.debug_bounds("merge-base").is_some(),
        "a file with base sections offers the toggle"
    );
    click(cx, "merge-base");
    assert!(
        cx.debug_bounds("aligned-base").is_some(),
        "the toggle draws the ancestor column beside the sides"
    );
}

#[gpui_kit::gpui::test]
fn a_whole_file_conflict_offers_both_sides(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = "/tmp/merge-probe-whole".to_string();
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("whole")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        store
            .merge_ops
            .insert(folder.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder.clone());
        store.merge = Some(MergeSession {
            operation: Some(MergeOperation::Merge),
            files: vec![MergeFile::WholeFile(WholeFileConflict {
                path: "logo.png".into(),
                reason: WholeFileReason::Binary,
                ours_present: true,
                theirs_present: true,
            })],
        });
        store.merge_loaded_for = Some(folder);
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    assert!(
        cx.debug_bounds("merge-whole-ours").is_some(),
        "the ours take draws"
    );
    assert!(
        cx.debug_bounds("merge-whole-theirs").is_some(),
        "the theirs take draws"
    );
    assert!(
        cx.debug_bounds("merge-panes").is_none(),
        "a binary conflict has no text panes"
    );
}

#[gpui_kit::gpui::test]
fn a_finished_operation_says_it_ended(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = "/tmp/merge-probe-resolved".to_string();
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("resolved")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        store
            .merge_ops
            .insert(folder.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder.clone());
        store.merge = None;
        store.merge_loaded_for = Some(folder);
        store.merge_loading = false;
        store.merge_generation = 2;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    assert!(
        cx.debug_bounds("merge-ended").is_some(),
        "a sessionless answer means the operation ended"
    );
}

fn entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: path.into(),
        solution_path: None,
        tags: Vec::new(),
        git_branch_name: None,
        git_modified_count: 0,
        git_to_push_count: 0,
        git_to_pull_count: 0,
        git_last_commit_at: None,
        git_last_fetch_at: None,
        git_has_remote: false,
        git_branch_published: false,
        git_status_loaded: false,
        git_worktree_count: 0,
        github_pr_count: 0,
        github_issue_count: 0,
        azure_pull_count: 0,
        github_web_url: None,
        azure_work_item_count: 0,
    }
}

/// A merge action re-probes one repository; that partial pass must not drop
/// the other repositories' stopped-operation flags.
#[gpui_kit::gpui::test]
fn a_single_repo_probe_keeps_the_other_flags(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("partial")));
    cx.update_entity(&store, |store: &mut Store, _| {
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store
            .merge_ops
            .insert("/probe/alpha".to_string(), MergeOperation::Merge);
        store
            .merge_ops
            .insert("/probe/beta".to_string(), MergeOperation::Rebase);
    });
    cx.update_entity(&store, |store: &mut Store, cx| {
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![StatusProbe {
                    folder_path: "/probe/alpha".into(),
                    merge: Some(MergeOperation::Merge),
                    ..Default::default()
                }],
            },
            cx,
        );
    });
    let ops = cx.update_entity(&store, |store: &mut Store, _| store.merge_ops.clone());
    assert_eq!(
        ops.get("/probe/beta"),
        Some(&MergeOperation::Rebase),
        "beta's flag survives alpha's partial probe"
    );
}

#[gpui_kit::gpui::test]
fn the_panes_own_the_conflict_keys(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = std::env::temp_dir().join(format!(
        "warp-station-merge-probe-keys-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("the fixture directory creates");
    std::fs::write(
        folder.join("a.txt"),
        "<<<<<<< HEAD\nmain\n=======\nfeature\n>>>>>>> feature\n<<<<<<< HEAD\ntwo\n=======\ntheirs\n>>>>>>> feature\n",
    )
    .expect("the fixture file writes");
    let folder_text = folder.to_string_lossy().to_string();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("keys")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        store
            .merge_ops
            .insert(folder_text.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder_text.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder_text.clone());
        store.merge_generation = 1;
        cx.notify();
    });
    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);

    // the panes own the Alt+Up/Down walk now: clicking them focuses the pane
    let panes = cx.debug_bounds("merge-panes").expect("the panes draw");
    cx.simulate_click(panes.center(), gpui::Modifiers::default());
    draw(cx);
    cx.simulate_keystrokes("alt-down");
    draw(cx);
    cx.simulate_keystrokes("alt-up");
    draw(cx);
    assert!(
        cx.debug_bounds("merge-page").is_some(),
        "the page survives the conflict keys"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// A save re-stats the file immediately before publishing. An outside write
/// that lands between the seed read and the save (a `git checkout`, a rebase,
/// another editor) makes the stamp move, and the save must refuse rather than
/// overwrite it. Before this guard the only check was the once-a-second
/// `check_external`, which flagged a dirty buffer but never blocked the write.
#[gpui_kit::gpui::test]
fn an_external_change_refuses_the_save_and_keeps_the_buffer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = std::env::temp_dir().join(format!(
        "warp-station-merge-probe-refuse-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("the fixture directory creates");
    let worktree = folder.join("a.txt");
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\nfeature\n>>>>>>> feature\n",
    )
    .expect("the fixture file writes");
    let folder_text = folder.to_string_lossy().to_string();

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("refuse")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        store
            .merge_ops
            .insert(folder_text.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder_text.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder_text.clone());
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    // the buffer is composed and dirty, and the worktree moved under it —
    // with no second of wall time for the page's own check to catch it, so
    // only the save's own re-stat can see the change
    click(cx, "merge-pick-0-theirs-0");
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\noutside\n>>>>>>> feature\n",
    )
    .expect("the outside edit lands");
    click(cx, "merge-save");

    let on_disk = std::fs::read_to_string(&worktree).expect("the file survives");
    assert!(
        on_disk.contains("outside"),
        "the refused save wrote nothing: {on_disk:?}"
    );
    assert!(
        cx.debug_bounds("merge-save-error").is_some(),
        "the refusal is surfaced on the Result bar"
    );
    assert!(
        cx.debug_bounds("merge-dirty").is_some(),
        "the buffer the person typed is kept and stays dirty"
    );

    // Reload takes the outside change, and only then does a save land
    click(cx, "merge-reload");
    let reloaded = cx.debug_bounds("merge-dirty");
    assert!(
        reloaded.is_none(),
        "the reload dropped the unsaved buffer for the file on disk"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The stage verb runs the save first and used to stage regardless of its
/// answer, so a refused write still staged the *index*: whatever the outside
/// change left in the worktree is what got staged, under a bar saying the save
/// failed. A refused save must not fire the command at all.
#[gpui_kit::gpui::test]
fn a_refused_save_does_not_stage(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);

    let folder = std::env::temp_dir().join(format!(
        "warp-station-merge-probe-stage-refused-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("the fixture directory creates");
    let worktree = folder.join("a.txt");
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\nfeature\n>>>>>>> feature\n",
    )
    .expect("the fixture file writes");
    let folder_text = folder.to_string_lossy().to_string();

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| Store::with_settings(net_tx, scratch_service("stage-refused")));
    cx.update_entity(&store, |store: &mut Store, cx| {
        store
            .merge_ops
            .insert(folder_text.clone(), MergeOperation::Merge);
        store.selected_repo = Some(folder_text.clone());
        store.merge = Some(session());
        store.merge_loaded_for = Some(folder_text.clone());
        store.merge_generation = 1;
        cx.notify();
    });

    let (_window, cx) = cx.add_window_view(|_window, cx| MergePage::new(store.clone(), cx));
    draw(cx);
    // every block is resolved (the Current side starts picked), so Stage is
    // live; the worktree then moves under the buffer
    std::fs::write(
        &worktree,
        "<<<<<<< HEAD\nmain\n=======\noutside\n>>>>>>> feature\n",
    )
    .expect("the outside edit lands");
    click(cx, "merge-pick-0-theirs-0");
    draw(cx);
    // drop everything the setup queued so the assertion sees only the stage
    while net_rx.try_recv().is_ok() {}
    click(cx, "merge-stage");

    assert!(
        !std::iter::from_fn(|| net_rx.try_recv().ok()).any(|command| matches!(
            command,
            warp_station::net::NetCommand::MergeAction {
                action: MergeActionKind::Stage,
                ..
            }
        )),
        "a refused save must not stage the index"
    );
    assert!(
        cx.debug_bounds("merge-save-error").is_some(),
        "the refusal is still what the bar says"
    );
    let _ = std::fs::remove_dir_all(&folder);
}
