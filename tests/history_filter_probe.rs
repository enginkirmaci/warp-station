//! The History tab's Filter commits box: the term narrows the loaded commits by
//! subject, author or short hash, the day headers follow the surviving set, a
//! term that matches nothing says so, and a repository switch takes the term
//! away.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::net::NetCommand;
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::window::MainWindow;
use warp_station_core::model::GitCommitInfo;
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

fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-history-filter-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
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

fn drawn(cx: &mut gpui::VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

/// One commit at a day the header can name, so the grouping assertions do not
/// depend on the machine's date.
fn commit(hash: &str, subject: &str, author: &str, days_ago: i64) -> GitCommitInfo {
    GitCommitInfo {
        hash: hash.into(),
        subject: subject.into(),
        author: Some(author.into()),
        date: chrono::Local::now() - chrono::Duration::days(days_ago),
    }
}

fn alpha_history() -> Vec<GitCommitInfo> {
    vec![
        commit("aaaaaaa1111", "add history filter", "Ada Lovelace", 0),
        commit("bbbbbbb2222", "fix toolbar layout", "Grace Hopper", 0),
        commit("ccccccc3333", "rework day grouping", "Ada Lovelace", 1),
    ]
}

/// The filter field's live text, read off the accessibility tree. The window's
/// titlebar search is the other text input, so the box's own bounds pick it.
fn filter_text(cx: &mut gpui::VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let field = cx
        .debug_bounds("history-filter-field")
        .expect("the filter box draws");
    cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::TextInput)
            .into_iter()
            .find(|element| element.bounds().contains(&field.center()))
            .and_then(|element| element.value().map(|value| value.to_string()))
            .unwrap_or_default()
    })
}

/// One seeded window: the store, the wire the view writes to, and the context.
fn seeded<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
) -> (
    gpui::Entity<Store>,
    async_channel::Receiver<NetCommand>,
    &'a mut gpui::VisualTestContext,
) {
    seeded_with(cx, name, alpha_history())
}

/// The same window over a chosen commit list.
fn seeded_with<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    commits: Vec<GitCommitInfo>,
) -> (
    gpui::Entity<Store>,
    async_channel::Receiver<NetCommand>,
    &'a mut gpui::VisualTestContext,
) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service(name)).without_flow_cache();
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        // a settled pass, not a bare seed: the list says "Loading history…"
        // until an answer lands, and this probe runs no net thread
        store.on_net_event(
            warp_station::net::UiEvent::HistoryLoaded {
                folder: "/probe/alpha".into(),
                commits,
                unpushed: None,
            },
            cx,
        );
        store.open_detail_tab(WorkspaceTab::History, cx);
        store
    });
    let handle = store.clone();
    let (window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    let _ = window;
    draw(cx);
    (store, net_rx, cx)
}

/// `/` on the focused list reaches the box, and a subject term leaves one
/// commit drawn — the one whose row still drills to its own hash.
#[gpui::test]
fn a_subject_term_narrows_the_rows_and_keeps_the_commit_drillable(cx: &mut TestAppContext) {
    let (_store, net_rx, cx) = seeded(cx, "subject");
    // a press on a row gives the history list the keys
    click(cx, "commit-aaaaaaa");
    assert!(drawn(cx, "history-filter"), "the filter box draws");

    cx.simulate_keystrokes("/");
    draw(cx);
    cx.simulate_input("grouping");
    draw(cx);
    assert_eq!(filter_text(cx), "grouping", "the term is in the box");

    assert!(
        drawn(cx, "commit-ccccccc"),
        "the subject's own commit survives"
    );
    assert!(
        !drawn(cx, "commit-aaaaaaa") && !drawn(cx, "commit-bbbbbbb"),
        "every other commit is filtered out"
    );
    assert!(
        drawn(cx, "history-day-Yesterday"),
        "the surviving commit keeps its day header"
    );
    assert!(
        !drawn(cx, "history-day-Today"),
        "a day with no matching commit draws no header"
    );

    // the filtered row drills the same commit: the wire names its hash
    while net_rx.try_recv().is_ok() {}
    click(cx, "commit-ccccccc");
    let drilled = std::iter::from_fn(|| net_rx.try_recv().ok()).find_map(|command| match command {
        NetCommand::GetCommitDetails { hash, .. } => Some(hash),
        _ => None,
    });
    assert_eq!(
        drilled.as_deref(),
        Some("ccccccc3333"),
        "the surviving row drills its own commit"
    );
    assert!(
        drawn(cx, "history-detail"),
        "the drill-down still opens its detail"
    );
}

/// Author and short hash are the filter's other two fields.
#[gpui::test]
fn author_and_short_hash_terms_match_too(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = seeded(cx, "author-hash");
    click(cx, "commit-aaaaaaa");

    cx.simulate_keystrokes("/");
    draw(cx);
    cx.simulate_input("hopper");
    draw(cx);
    assert!(
        drawn(cx, "commit-bbbbbbb"),
        "an author term matches its commit"
    );
    assert!(
        !drawn(cx, "commit-aaaaaaa") && !drawn(cx, "commit-ccccccc"),
        "and only that one"
    );

    // Escape in the field clears the term and puts the keys back on the list,
    // so a bare ↓ walks the commits again instead of the box's caret
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(filter_text(cx), "", "Escape empties the box");
    assert!(
        drawn(cx, "commit-aaaaaaa") && drawn(cx, "commit-ccccccc"),
        "clearing brings the rows back"
    );
    // the keys are the list's again: a plain letter reaches no field, so the
    // box stays empty where typing would have appended
    cx.simulate_input("q");
    draw(cx);
    assert_eq!(
        filter_text(cx),
        "",
        "Escape hands the keys back to the list"
    );

    cx.simulate_keystrokes("/");
    draw(cx);
    cx.simulate_input("ccccccc");
    draw(cx);
    assert!(
        drawn(cx, "commit-ccccccc"),
        "a short-hash term matches its commit"
    );
    assert!(
        !drawn(cx, "commit-aaaaaaa") && !drawn(cx, "commit-bbbbbbb"),
        "and only that one"
    );
}

/// A term that matches nothing is a third state: not "Loading history…" and not
/// an empty repository.
#[gpui::test]
fn a_term_matching_nothing_draws_the_no_match_line(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = seeded(cx, "no-match");
    click(cx, "commit-aaaaaaa");

    cx.simulate_keystrokes("/");
    draw(cx);
    cx.simulate_input("zzz");
    draw(cx);

    assert!(
        drawn(cx, "history-no-match"),
        "the list says nothing matches"
    );
    assert!(
        !drawn(cx, "commit-aaaaaaa")
            && !drawn(cx, "commit-bbbbbbb")
            && !drawn(cx, "commit-ccccccc"),
        "no commit row is drawn"
    );
    assert!(
        !drawn(cx, "history-loading") && !drawn(cx, "history-empty"),
        "a filtered list is neither loading nor an empty repository"
    );

    // the line's own verb is the way back
    click(cx, "history-clear-filter");
    assert_eq!(filter_text(cx), "", "Clear filter empties the box");
    assert!(drawn(cx, "commit-aaaaaaa"), "and the commits come back");
}

/// Clearing restores every commit and every day header, not just the rows the
/// bare list would show.
#[gpui::test]
fn clearing_restores_every_commit_and_its_day_header(cx: &mut TestAppContext) {
    let (_store, _net_rx, cx) = seeded(cx, "clear");
    click(cx, "commit-aaaaaaa");

    cx.simulate_keystrokes("/");
    draw(cx);
    cx.simulate_input("grouping");
    draw(cx);
    assert!(!drawn(cx, "commit-aaaaaaa"), "the term narrowed it");

    // the box's own x clears, and the head is rebuilt for the full set
    click(cx, "history-filter-clear");
    assert_eq!(filter_text(cx), "", "the x empties the box");
    for hash in ["commit-aaaaaaa", "commit-bbbbbbb", "commit-ccccccc"] {
        assert!(drawn(cx, hash), "{hash} is back");
    }
    assert!(
        drawn(cx, "history-day-Today") && drawn(cx, "history-day-Yesterday"),
        "both day headers are back"
    );
}

/// The term belongs to the repository it was typed in: a switch takes it away,
/// and the new repository's commits draw unfiltered.
#[gpui::test]
fn a_repo_switch_clears_the_filter(cx: &mut TestAppContext) {
    let (store, _net_rx, cx) = seeded(cx, "repo-switch");
    click(cx, "commit-aaaaaaa");
    cx.simulate_keystrokes("/");
    draw(cx);
    cx.simulate_input("grouping");
    draw(cx);
    assert_eq!(filter_text(cx), "grouping", "the term is in the box");
    assert!(
        !drawn(cx, "commit-aaaaaaa"),
        "the term is narrowing the list"
    );

    cx.update_entity(&store, |store, cx| {
        store.select_repo("/probe/beta", cx);
        store.changes_loaded_for = Some("/probe/beta".into());
        store.on_net_event(
            warp_station::net::UiEvent::HistoryLoaded {
                folder: "/probe/beta".into(),
                commits: vec![
                    commit("ddddddd4444", "beta first commit", "Beta Author", 0),
                    commit("eeeeeee5555", "beta second commit", "Beta Author", 1),
                ],
                unpushed: None,
            },
            cx,
        );
    });
    draw(cx);
    draw(cx);

    assert_eq!(filter_text(cx), "", "the new repository opens no term");
    assert!(
        drawn(cx, "commit-ddddddd") && drawn(cx, "commit-eeeeeee"),
        "every commit of the new repository draws"
    );
    assert!(
        !drawn(cx, "history-no-match"),
        "the old term cannot hide the new repository's commits"
    );
}

/// Two filters can leave the same number of items while moving the day
/// headers to different positions. The measured list caches one height per
/// item, so the new layout needs a fresh list rather than the old heights.
#[gpui::test]
fn a_filter_change_rebuilds_the_measured_list_when_the_row_count_stays(cx: &mut TestAppContext) {
    let commits = vec![
        commit("aaaaaaa1111", "alpha one", "Ada Lovelace", 0),
        commit("bbbbbbb2222", "alpha two", "Ada Lovelace", 0),
        commit("ccccccc3333", "beta one", "Grace Hopper", 0),
        commit("ddddddd4444", "beta two", "Grace Hopper", 1),
        commit("eeeeeee5555", "beta three", "Grace Hopper", 1),
        commit("fffffff6666", "alpha three", "Ada Lovelace", 1),
    ];
    let (_store, _net_rx, cx) = seeded_with(cx, "same-count", commits);
    click(cx, "commit-aaaaaaa");
    cx.simulate_keystrokes("/");
    draw(cx);
    cx.simulate_input("alpha");
    draw(cx);
    assert!(
        drawn(cx, "commit-aaaaaaa") && drawn(cx, "commit-bbbbbbb") && drawn(cx, "commit-fffffff"),
        "the alpha term keeps its three commits"
    );
    assert!(!drawn(cx, "commit-ccccccc"), "and hides the beta commits");
    let before = warp_station::ui::changes::history_list_builds();

    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("beta");
    draw(cx);
    assert!(
        drawn(cx, "commit-ccccccc") && drawn(cx, "commit-ddddddd") && drawn(cx, "commit-eeeeeee"),
        "the beta term keeps its three commits"
    );
    assert!(!drawn(cx, "commit-aaaaaaa"), "and hides the alpha commits");

    let after = warp_station::ui::changes::history_list_builds();
    assert!(
        after > before,
        "both filters show five rows, so the second layout needs a new measured list"
    );
}
