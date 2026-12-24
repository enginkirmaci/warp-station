//! The command palette: Ctrl+P opens one field over the window, the term
//! narrows a static command list, the arrows walk it and Enter runs the row
//! under the cursor. Every row names a store or view method the app already
//! answers to, so each assertion here is a real side effect rather than a
//! drawn card.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::net::{GitAction, NetCommand};
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::git::merge::MergeOperation;
use warp_station_core::model::{GitChangeSnapshot, GitChangedFile, GitCommitInfo};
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

/// Scratch settings for one probe, keyed by the test's name, the pid and a
/// per-call counter so parallel probes never share a file and the developer's
/// `~/.warp` is never read.
fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-palette-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
) -> (
    gpui::Entity<Store>,
    async_channel::Receiver<NetCommand>,
    &'a mut gpui::VisualTestContext,
) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service(name));
        // pin the flat layout: the developer's live settings must never
        // re-shape the probe's rows
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let handle = store.clone();
    let (_window, vcx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(vcx);
    (store, net_rx, vcx)
}

/// [`open`] plus the window entity, for the probes that read what the card
/// drew rather than only where they can click.
fn open_with_window<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
) -> (
    gpui::Entity<Store>,
    gpui::Entity<MainWindow>,
    async_channel::Receiver<NetCommand>,
    &'a mut gpui::VisualTestContext,
) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service(name));
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let handle = store.clone();
    let (window, vcx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(vcx);
    (store, window, net_rx, vcx)
}

/// The ids of the rows the card last drew, in draw order.
fn drawn_row_ids(
    cx: &mut gpui::VisualTestContext,
    window: &gpui::Entity<MainWindow>,
) -> Vec<String> {
    cx.read_entity(window, |window, _| window.palette_row_ids.clone())
}

fn drain(net_rx: &async_channel::Receiver<NetCommand>) -> Vec<GitAction> {
    let mut actions = Vec::new();
    while let Ok(cmd) = net_rx.try_recv() {
        if let NetCommand::Git { action, .. } = cmd {
            actions.push(action);
        }
    }
    actions
}

/// How many rows the palette drew. `debug_bounds` wants a `'static` selector,
/// so each probe leaks the handful of names it asks about.
fn palette_rows(cx: &mut gpui::VisualTestContext) -> usize {
    let mut count = 0;
    for index in 0..64 {
        let selector: &'static str = Box::leak(format!("palette-row-{index}").into_boxed_str());
        let cursor: &'static str =
            Box::leak(format!("palette-row-cursor-{index}").into_boxed_str());
        if cx.debug_bounds(selector).is_some() || cx.debug_bounds(cursor).is_some() {
            count = index + 1;
        }
    }
    count
}

fn has_row(cx: &mut gpui::VisualTestContext, index: usize) -> bool {
    let row: &'static str = Box::leak(format!("palette-row-{index}").into_boxed_str());
    let cursor: &'static str = Box::leak(format!("palette-row-cursor-{index}").into_boxed_str());
    cx.debug_bounds(row).is_some() || cx.debug_bounds(cursor).is_some()
}

fn cursor_at(cx: &mut gpui::VisualTestContext, index: usize) -> bool {
    let cursor: &'static str = Box::leak(format!("palette-row-cursor-{index}").into_boxed_str());
    cx.debug_bounds(cursor).is_some()
}

fn type_term(cx: &mut gpui::VisualTestContext, term: &str) {
    cx.simulate_keystrokes("ctrl-p");
    cx.simulate_input(term);
    draw(cx);
}

/// Ctrl+P opens the card, and the field takes the keys: the term lands in it
/// and the list narrows, which a closed card could not do.
#[gpui::test]
fn ctrl_p_opens_the_palette_and_the_field_takes_the_keys(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = open(cx, "opens");

    assert!(
        cx.debug_bounds("palette").is_none(),
        "the card is closed at rest"
    );
    cx.simulate_keystrokes("ctrl-p");
    draw(cx);
    assert!(cx.debug_bounds("palette").is_some(), "Ctrl+P opens it");
    assert!(
        cx.debug_bounds("palette-input").is_some(),
        "the card carries its filter field"
    );
    let all = palette_rows(cx);
    assert!(all > 1, "an empty term offers the whole list: {all}");

    // a term that only the field can receive narrows the rows, so the field,
    // not the repo list, owns the keyboard
    cx.simulate_input("changes");
    draw(cx);
    let narrowed = palette_rows(cx);
    assert!(
        narrowed < all,
        "typing narrows the list ({narrowed} of {all})"
    );
}

/// A term that names nothing draws the empty line instead of rows.
#[gpui::test]
fn a_term_matching_nothing_draws_the_empty_state(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = open(cx, "empty");

    type_term(cx, "no command answers this");
    assert!(
        cx.debug_bounds("palette-empty").is_some(),
        "a term with no match draws the one quiet line"
    );
    assert_eq!(palette_rows(cx), 0, "the empty line replaces the rows");
    assert!(
        cx.debug_bounds("palette-input").is_some(),
        "the field stays up so the term can be corrected"
    );
}

/// The arrows walk the drawn rows (clamping at the ends) and Enter runs the
/// row the cursor sits on — here a detail tab the store records.
#[gpui::test]
fn the_arrows_move_the_cursor_and_enter_runs_the_row(cx: &mut TestAppContext) {
    let (store, net_rx, cx) = open(cx, "arrows");

    type_term(cx, "show the ");
    assert!(cursor_at(cx, 0), "the cursor starts on the first drawn row");
    // Overview is the tab already on screen, so it is not offered
    assert_eq!(
        cx.read_entity(&store, |s, _| s.detail_tab),
        WorkspaceTab::Overview
    );

    cx.simulate_keystrokes("up");
    draw(cx);
    assert!(cursor_at(cx, 0), "↑ at the first row stays put");

    cx.simulate_keystrokes("down");
    draw(cx);
    assert!(cursor_at(cx, 1), "↓ steps the cursor to the second row");
    assert_eq!(
        cx.read_entity(&store, |s, _| s.detail_tab),
        WorkspaceTab::Overview,
        "moving the cursor runs nothing"
    );

    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.detail_tab),
        WorkspaceTab::History,
        "Enter opens the tab the cursor sits on"
    );
    assert!(
        cx.debug_bounds("palette").is_none(),
        "running a row closes the card"
    );
    assert!(
        drain(&net_rx).is_empty(),
        "opening a tab sends no git command"
    );
}

/// A git row runs the store's own verb, which is observable as the command it
/// sends on the net channel.
#[gpui::test]
fn enter_on_a_git_row_sends_that_command(cx: &mut TestAppContext) {
    let (_store, net_rx, cx) = open(cx, "git-row");

    type_term(cx, "fetch from the remote");
    assert!(has_row(cx, 0), "a repository with a remote offers fetch");
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(
        matches!(drain(&net_rx).as_slice(), [GitAction::Fetch]),
        "the row runs the same verb the Changes toolbar runs"
    );
}

/// Escape closes the card and hands the keyboard back to the window root, so
/// the repo list answers its keys again and a stray letter does not reopen it.
#[gpui::test]
fn escape_closes_the_palette_and_gives_the_keys_back(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = open(cx, "escape");

    type_term(cx, "show");
    assert!(cx.debug_bounds("palette").is_some());

    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("palette").is_none(),
        "Escape closes the card"
    );
    assert!(
        cx.debug_bounds("palette-input").is_none(),
        "the field leaves with it, so it cannot keep the focus"
    );

    // a focused field would swallow the plain keys; the root takes them again
    cx.simulate_keystrokes("down");
    draw(cx);
    assert!(
        cx.debug_bounds("palette").is_none(),
        "a bare key does not reopen the card"
    );
}

/// A row that cannot act is not drawn: completing an operation needs one
/// stopped, and pushing needs commits ahead of the remote. Abort is absent
/// from the list on purpose: the palette has no way to arm a destructive verb,
/// so the two-clicked button on the Merge page stays the only one.
#[gpui::test]
fn a_context_gated_row_appears_only_when_it_can_run(cx: &mut TestAppContext) {
    let (store, _net_rx, cx) = open(cx, "gated");

    type_term(cx, "complete");
    assert!(
        cx.debug_bounds("palette-empty").is_some(),
        "nothing is stopped, so Complete is not offered"
    );

    // the rail's flag is what the Merge page itself reads
    store.update(cx, |s, _| {
        s.merge_ops
            .insert("/probe/alpha".into(), MergeOperation::Merge);
    });
    draw(cx);
    assert!(has_row(cx, 0), "a stopped operation offers its ending verb");
    assert!(
        cx.debug_bounds("palette-empty").is_none(),
        "the empty line leaves with the row that arrived"
    );
    // abort stays off the list: a one-press destructive row would skip the
    // arm the Merge page's own button asks for
    cx.simulate_keystrokes("escape");
    draw(cx);
    type_term(cx, "abort");
    assert!(
        cx.debug_bounds("palette-empty").is_some(),
        "abort is not offered"
    );

    // the same gate on a git verb: a branch level with its remote pushes
    // nothing, so Push is absent until the probe reports commits ahead
    cx.simulate_keystrokes("escape");
    draw(cx);
    type_term(cx, "push the local");
    assert_eq!(palette_rows(cx), 0, "nothing ahead offers no push");

    cx.simulate_keystrokes("escape");
    draw(cx);
    store.update(cx, |s, _| {
        if let Some(repo) = s.repos.first_mut() {
            repo.git_to_push_count = 2;
        }
        s.set_changes(Some(GitChangeSnapshot {
            status_files: Vec::new(),
            staged_files: vec![GitChangedFile {
                path: "a.txt".into(),
                status_code: "M".into(),
                additions: Some(1),
                deletions: None,
            }],
            unstaged_files: Vec::new(),
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        s.recent_commits = vec![GitCommitInfo {
            hash: "abc1234def".into(),
            subject: "the tip".into(),
            author: Some("Someone".into()),
            date: chrono::Local::now(),
        }];
    });
    draw(cx);
    type_term(cx, "push the local");
    assert!(has_row(cx, 0), "commits ahead offer push");
}

/// A row that hands the keyboard somewhere else keeps it: "Focus the search
/// field" closes the card first, so the field the row focuses is not handed
/// back to the window root by the close that follows.
#[gpui::test]
fn the_search_row_leaves_the_field_focused(cx: &mut TestAppContext) {
    let (store, _net_rx, cx) = open(cx, "focus-row");

    type_term(cx, "focus the search");
    assert!(has_row(cx, 0), "the row is offered");
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(
        cx.debug_bounds("palette").is_none(),
        "the card leaves with the row"
    );

    // the search field owns the keyboard now: the term lands in it, and its
    // debounced search answers, which a field without the focus could not do
    cx.simulate_input("alpha");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.global_search.len()),
        1,
        "the focused field is the search's, and it is taking the typing"
    );
}

/// The rows a person actually runs lead the list: running a command puts it
/// first next time, and the order is the settings' own list, newest first.
#[gpui::test]
fn a_command_that_ran_leads_the_next_open(cx: &mut TestAppContext) {
    let (store, window, _net_rx, cx) = open_with_window(cx, "recent");

    // the card's first open, through the same helper the other probes use: the
    // field takes the keys and the term narrows the list to one row
    type_term(cx, "need attention");
    assert_eq!(palette_rows(cx), 1, "the term narrowed the list");
    assert_eq!(
        drawn_row_ids(cx, &window),
        vec!["only_the_repositories_that_need_attention"],
        "the term narrowed the list to the row it matched"
    );
    cx.simulate_keystrokes("enter");
    draw(cx);
    let saved = store.read_with(cx, |store, _| store.settings().palette.recent.clone());
    assert_eq!(
        saved,
        ["only_the_repositories_that_need_attention"],
        "the run command was recorded"
    );

    // the next open leads with it, with no term typed
    cx.simulate_keystrokes("ctrl-p");
    draw(cx);
    assert_eq!(
        drawn_row_ids(cx, &window).first().map(String::as_str),
        Some("only_the_repositories_that_need_attention"),
        "the command that ran is the first row next time"
    );
}

/// An empty history keeps the source order: the list is the vocabulary, not a
/// ranking, until something has actually run.
#[gpui::test]
fn an_empty_history_keeps_the_source_order(cx: &mut TestAppContext) {
    let (_store, window, _net_rx, cx) = open_with_window(cx, "recent-empty");
    type_term(cx, "");
    assert_eq!(
        drawn_row_ids(cx, &window).first().map(String::as_str),
        Some("focus_the_search_field"),
        "nothing has run, so the first source row leads"
    );
}

/// A term still searches the whole list: the history reorders the empty-term
/// view and never hides a row from a search.
#[gpui::test]
fn a_search_ignores_the_history_order(cx: &mut TestAppContext) {
    let (store, window, _net_rx, cx) = open_with_window(cx, "recent-search");
    store.update(cx, |store, _| {
        store.update_settings(|settings| {
            settings.palette.recent = vec!["only_the_repositories_that_need_attention".into()];
        });
    });
    draw(cx);

    type_term(cx, "notes");
    assert_eq!(
        drawn_row_ids(cx, &window),
        vec!["open_notes"],
        "a search answers what it matched, not what ran last"
    );
}

/// The tail falls off: the history is a shortcut, not a log.
#[gpui::test]
fn the_history_keeps_only_the_last_ten(cx: &mut TestAppContext) {
    let (store, _window, _net_rx, cx) = open_with_window(cx, "recent-limit");
    for n in 0..14 {
        store.update(cx, |store, cx| {
            store.note_palette_command(&format!("command_{n}"), cx)
        });
    }
    let kept = store.read_with(cx, |store, _| store.settings().palette.recent.clone());
    assert_eq!(kept.len(), 10, "the history is capped");
    assert_eq!(kept[0], "command_13", "the newest is first");
    assert_eq!(
        kept[9], "command_4",
        "the oldest kept is the tenth from the end"
    );
}

/// The palette knows the loaded objects and their verbs through the same
/// tables their row menus read: a changed file offers Stage, a branch offers
/// Checkout, a settled worktree offers Chat here, and loaded pulls and runs
/// carry their Open rows. Opening the palette and its object rows sends no
/// net command; only running a row does.
#[gpui::test]
fn the_palette_knows_loaded_objects_and_their_verbs(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use warp_station::net::UiEvent;
    use warp_station_core::azure::PipelineRun;
    use warp_station_core::github::{GitHubItem, GitHubRun, GitHubSnapshot};
    use warp_station_core::model::{GitBranchKind, GitBranchRef, GitChangedFile, WorktreeRow};

    let (store, window, net_rx, cx) = open_with_window(cx, "objects");
    let file = GitChangedFile {
        path: "src/lib.rs".into(),
        status_code: "M".into(),
        additions: Some(1),
        deletions: None,
    };
    store.update(cx, |store, cx| {
        store.branches = vec![GitBranchRef {
            name: "feature/x".into(),
            kind: GitBranchKind::Local,
        }];
        store.on_net_event(
            UiEvent::WorktreesLoaded {
                folder: "/probe/alpha".into(),
                result: Ok(vec![WorktreeRow {
                    path: "/probe/alpha/.worktrees/agent-one".into(),
                    branch: "agent/one".into(),
                    dirty: 0,
                    ahead: 0,
                    behind: 0,
                    created: None,
                    missing: false,
                }]),
            },
            cx,
        );
        store.set_changes(Some(GitChangeSnapshot {
            status_files: vec![file.clone()],
            staged_files: Vec::new(),
            unstaged_files: vec![file],
            worktree_counts: Default::default(),
            cached_counts: Default::default(),
        }));
        store.github_by_folder.insert(
            "/probe/alpha".into(),
            Arc::new(GitHubSnapshot {
                url: Some("https://github.com/probe/alpha".into()),
                pulls: vec![GitHubItem {
                    number: 7,
                    title: "Tree the rail".into(),
                    url: "https://example.test/pr/7".into(),
                    is_pull_request: true,
                    state: Some("OPEN".into()),
                    ..Default::default()
                }],
                issues: Vec::new(),
                runs: vec![GitHubRun {
                    id: 31,
                    number: 1,
                    name: "CI".into(),
                    title: "CI run".into(),
                    branch: Some("main".into()),
                    status: Some("completed".into()),
                    conclusion: Some("success".into()),
                    url: Some("https://example.test/run/31".into()),
                    created_at: None,
                }],
                available: true,
            }),
        );
        store.azure_by_folder.insert(
            "/probe/alpha".into(),
            Arc::new(warp_station_core::azure::AzureSnapshot {
                available: true,
                pipelines: vec![PipelineRun {
                    id: 9,
                    build_number: "20261102.4".into(),
                    definition_name: Some("Build".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        cx.notify();
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}

    type_term(cx, "stage src/lib.rs");
    let ids = drawn_row_ids(cx, &window);
    assert!(
        ids.iter()
            .any(|id| id.starts_with("changes-menu-stage|u|src/lib.rs")),
        "the changed file's Stage row is offered: {ids:?}"
    );
    assert!(
        cx.debug_bounds("palette").is_some(),
        "the card stays up for the typed term"
    );
    assert!(
        net_rx.try_recv().is_err(),
        "reading the loaded state asks the net for nothing"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);

    for (term, id) in [
        ("checkout feature/x", "branch-menu-checkout|feature/x"),
        (
            "agent/one chat here",
            "worktree-menu-chat|/probe/alpha/.worktrees/agent-one",
        ),
    ] {
        type_term(cx, term);
        let ids = drawn_row_ids(cx, &window);
        assert!(
            ids.iter().any(|row| row == id),
            "{term} offers {id}: {ids:?}"
        );
        cx.simulate_keystrokes("escape");
        draw(cx);
    }

    type_term(cx, "tree the rail");
    let ids = drawn_row_ids(cx, &window);
    assert!(
        ids.iter()
            .any(|id| id.starts_with("activity-menu-open|gh|pr|7")),
        "the loaded pull request is offered: {ids:?}"
    );
    assert!(
        ids.iter()
            .all(|id| !id.starts_with("activity-menu-open-external|az")),
        "only loaded objects are offered"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);

    type_term(cx, "build 20261102.4");
    let ids = drawn_row_ids(cx, &window);
    assert!(
        ids.iter().any(|id| id.starts_with("run-menu-open|az|9")),
        "the loaded pipeline run is offered: {ids:?}"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);

    // the object's verb runs the same command its row menu would
    type_term(cx, "stage src/lib.rs");
    cx.simulate_keystrokes("enter");
    draw(cx);
    let actions = drain(&net_rx);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, GitAction::Stage(path) if path == "src/lib.rs")),
        "Enter ran the changed file's Stage row: {actions:?}"
    );
}
