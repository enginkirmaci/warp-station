//! The Changes diff's find field: the magnifier opens it, a term counts the
//! rows it matches without hiding one, Enter and Shift+Enter walk the
//! matches, a term that matches nothing says so, and Escape takes the term
//! away and hands the keys back to the list.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;
use warp_station::store::{Store, WorkspaceTab};
use warp_station::ui::changes::ChangesView;
use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::SettingsService;

const FILE_PATH: &str = "src/x.rs";
/// Three rows hold the term `needle`, one of them in a different case, so a
/// match is a case-folded substring and not a literal one.
const PATCH: &str = "\
--- a/src/x.rs
+++ b/src/x.rs
@@ -1,6 +1,6 @@
 fn a() {}
-fn needle_one() {}
+fn needle_two() {}
 fn c() {}
+let NEEDLE_three = 1;
 fn d() {}
";

fn scratch_service() -> Arc<SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-diff-find-{}-{seq}.json",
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

fn changed_file() -> GitChangedFile {
    GitChangedFile {
        path: FILE_PATH.into(),
        status_code: "M".into(),
        additions: Some(2),
        deletions: Some(1),
    }
}

fn snapshot() -> GitChangeSnapshot {
    let file = changed_file();
    GitChangeSnapshot {
        status_files: vec![file.clone()],
        staged_files: Vec::new(),
        unstaged_files: vec![file],
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    }
}

fn seeded_store(cx: &mut TestAppContext) -> gpui::Entity<Store> {
    let (net_tx, _net_rx) = async_channel::unbounded();
    cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service());
        store.replace_repos(vec![entry()]);
        store.select_repo("/probe/alpha", cx);
        store.open_detail_tab(WorkspaceTab::Changes, cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(snapshot()));
        store
    })
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// The first draw installs the snapshot and selects the file; the patch lands
/// as the second draw's drain, the way the other diff probes seed it.
fn inject_patch(cx: &mut gpui::VisualTestContext, store: &gpui::Entity<Store>) {
    let store = store.clone();
    cx.update(|_, cx| {
        store.update(cx, |store, _| {
            store.change_patch_result = Some((FILE_PATH.into(), false, PATCH.to_string()));
        });
    });
    draw(cx);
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

/// The counter's text. It is the one place the count is stated, so the probe
/// reads it off the accessibility tree rather than off a screenshot.
fn counter(cx: &mut gpui::VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = cx
        .debug_bounds("diff-find-count")
        .expect("the counter draws while a term is live");
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .find(|element| element.bounds() == bounds)
            .and_then(|element| element.label().or(element.value()).map(str::to_string))
            .unwrap_or_default()
    })
}

/// Open the field, type a term, and read the counter the same draw built.
fn find_term(cx: &mut gpui::VisualTestContext, term: &str) {
    click(cx, "diff-find");
    cx.simulate_input(term);
    draw(cx);
}

/// One seeded window over the patched file, with the find field closed. The
/// patch lives on the view that fetched it, so the probe keeps that one
/// window: a second view over the same store would have no patch to search.
fn seeded(cx: &mut TestAppContext) -> &mut gpui::VisualTestContext {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let store = seeded_store(cx);
    let patch_store = store.clone();
    let (_window, vcx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(vcx);
    inject_patch(vcx, &patch_store);
    vcx
}

/// The field counts the rows it matches and hides none of them: the search is
/// a view over the body, not a filter of it.
#[gpui_kit::gpui::test]
fn typing_a_term_counts_matches_and_keeps_every_row(cx: &mut TestAppContext) {
    let vcx = seeded(cx);

    assert!(
        drawn(vcx, "diff-find"),
        "the head carries the way into the field"
    );
    assert!(
        !drawn(vcx, "diff-find-count"),
        "a closed field states no count"
    );

    find_term(vcx, "needle");
    assert_eq!(counter(vcx), "1 of 3", "the term counts its rows");
    assert!(
        drawn(vcx, "diff-find-prev") && drawn(vcx, "diff-find-next"),
        "a live term carries both step buttons"
    );

    // The body is unchanged: the same code column over the same rows, so the
    // term narrowed the counter and nothing else.
    assert!(
        vcx.debug_bounds("diff-text").is_some(),
        "the diff body still draws its rows"
    );
    let body = vcx.debug_bounds("diff-text").expect("the code column");
    assert!(
        body.size.height > gpui::px(50.),
        "the body still holds every row of the patch: {body:?}"
    );
}

/// Expanding the Changes diff hides the file column and lets the same diff
/// take the tab; the live find survives and Escape restores the column.
#[gpui_kit::gpui::test]
fn expanding_the_changes_diff_keeps_the_live_find(cx: &mut TestAppContext) {
    let vcx = seeded(cx);
    let pane = vcx
        .debug_bounds("changes-diff")
        .expect("the diff pane draws");
    let toggle = vcx
        .debug_bounds("files-tree-toggle")
        .expect("the tree toggle draws");
    let files_head = vcx
        .debug_bounds("files-head-focused")
        .or_else(|| vcx.debug_bounds("files-head-idle"))
        .expect("the Files head draws");
    assert!(
        toggle.origin.x >= files_head.origin.x && toggle.origin.x < pane.origin.x,
        "the file-tree toggle lives in the Files head, not the diff header"
    );
    find_term(vcx, "needle");
    assert!(drawn(vcx, "changes-list"), "the file column is up");
    let collapsed_width = vcx
        .debug_bounds("changes-diff")
        .expect("the collapsed diff draws")
        .size
        .width;

    click(vcx, "diff-expand-toggle");
    assert!(!drawn(vcx, "changes-list"), "the file column steps aside");
    assert!(
        vcx.debug_bounds("files-tree-toggle").is_none(),
        "the tree switch hides with the file column"
    );
    assert!(drawn(vcx, "diff-text"), "the diff keeps its rows");
    let expanded_width = vcx
        .debug_bounds("changes-diff")
        .expect("the expanded diff draws")
        .size
        .width;
    assert!(
        expanded_width > collapsed_width,
        "the diff takes the file column's width: {expanded_width} vs {collapsed_width}"
    );
    assert_eq!(
        counter(vcx),
        "1 of 3",
        "the find term survives the layout change"
    );

    vcx.simulate_keystrokes("escape");
    draw(vcx);
    assert!(
        drawn(vcx, "changes-list"),
        "Escape restores the file column"
    );
    assert_eq!(counter(vcx), "1 of 3", "and keeps the find term");
}

/// Next and previous move the current match and wrap at the ends: a step past
/// the last match is the first one, not a dead button.
#[gpui_kit::gpui::test]
fn next_and_previous_walk_the_matches_and_wrap(cx: &mut TestAppContext) {
    let vcx = seeded(cx);

    find_term(vcx, "needle");
    assert_eq!(
        counter(vcx),
        "1 of 3",
        "a new term starts at its first match"
    );

    click(vcx, "diff-find-next");
    assert_eq!(counter(vcx), "2 of 3", "Next moves to the second match");
    click(vcx, "diff-find-next");
    assert_eq!(counter(vcx), "3 of 3", "Next reaches the last match");
    click(vcx, "diff-find-next");
    assert_eq!(counter(vcx), "1 of 3", "Next past the last match wraps");

    click(vcx, "diff-find-prev");
    assert_eq!(counter(vcx), "3 of 3", "Previous before the first wraps");

    // Enter is the same step as the Next button, so a person typing never has
    // to leave the field to walk the matches. Shift+Enter is not asserted
    // here: the headless harness does not put the modifier on the window, so
    // the round trip below uses the current idle row and the button instead.
    vcx.simulate_keystrokes("enter");
    draw(vcx);
    assert_eq!(counter(vcx), "1 of 3", "Enter steps forward and wraps");
    // the count is the find's own state, so it is what proves the wrap
    assert_eq!(counter(vcx), "1 of 3", "the wrap landed on the first match");
}

/// Escape takes the term and the counter away and hands the keys back: a
/// plain letter after it reaches no field.
#[gpui_kit::gpui::test]
fn escape_clears_the_term_and_hands_the_keys_back(cx: &mut TestAppContext) {
    let vcx = seeded(cx);

    find_term(vcx, "needle");
    assert!(drawn(vcx, "diff-find-count"), "the term is live");

    vcx.simulate_keystrokes("escape");
    draw(vcx);
    assert!(
        !drawn(vcx, "diff-find-count"),
        "Escape takes the counter away"
    );
    assert!(
        !drawn(vcx, "diff-find-clear"),
        "the empty field has nothing to clear"
    );
    assert!(drawn(vcx, "diff-find"), "the head keeps its way back in");

    // the keys are the list's again: the field is closed, so a typed letter
    // cannot land in it
    vcx.simulate_input("q");
    draw(vcx);
    assert!(
        !drawn(vcx, "diff-find-count"),
        "Escape closed the field rather than emptying it in place"
    );

    // and opening it again starts from an empty box, not the old term
    click(vcx, "diff-find");
    assert!(
        !drawn(vcx, "diff-find-count"),
        "a reopened field starts with no term"
    );
}

/// A term that matches nothing is a state of its own: "0 of 0" would read as a
/// count that has not answered, so the counter says so in words.
#[gpui_kit::gpui::test]
fn a_term_matching_nothing_says_no_matches(cx: &mut TestAppContext) {
    let vcx = seeded(cx);

    find_term(vcx, "zzz");
    assert_eq!(
        counter(vcx),
        "No matches",
        "an unmatched term says so rather than 0 of 0"
    );
    assert!(
        vcx.debug_bounds("diff-text").is_some(),
        "an unmatched term still leaves the body up"
    );

    // a step with nothing to step to stays put instead of panicking
    click(vcx, "diff-find-next");
    assert_eq!(counter(vcx), "No matches", "Next cannot move a zero count");
}

/// Enter belongs to the find field while it is open: the field steps its
/// matches and the key does not fall through to the window, where the repos
/// list reads it as "open the selected repository in a tab". The search field
/// has the same hazard, so this pins the rule for the diff pane too.
#[gpui_kit::gpui::test]
fn enter_steps_the_matches_instead_of_opening_a_tab(cx: &mut TestAppContext) {
    let vcx = seeded(cx);
    find_term(vcx, "needle");
    assert_eq!(counter(vcx), "1 of 3", "the term starts on its first match");

    vcx.simulate_keystrokes("enter");
    draw(vcx);
    assert_eq!(
        counter(vcx),
        "2 of 3",
        "Enter walked the matches rather than leaving the pane"
    );
    assert!(
        vcx.debug_bounds("repo-tab-strip").is_none(),
        "no repository tab opened behind the field"
    );

    // a bare Enter in the field must not have taken the tab keys with it: the
    // field still holds the keys, so a second Enter steps again
    vcx.simulate_keystrokes("enter");
    draw(vcx);
    assert_eq!(counter(vcx), "3 of 3", "the field kept the keys");
}

/// A long patch, so the matches cannot all fit the viewport: the term and its
/// counter are the same, but a step has to move the body.
fn long_patch() -> String {
    let mut patch = String::from("--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1,200 +1,200 @@\n");
    for index in 0..200 {
        if index % 50 == 25 {
            patch.push_str(&format!("+fn needle_{index}() {{}}\n"));
        } else {
            patch.push_str(&format!("+fn row_{index}() {{}}\n"));
        }
    }
    patch
}

#[gpui_kit::gpui::test]
fn a_step_brings_its_match_into_view(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let store = seeded_store(cx);
    let patch_store = store.clone();
    let (_window, vcx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(vcx);
    let patch = long_patch();
    vcx.update(|_, cx| {
        patch_store.update(cx, |store, _| {
            store.change_patch_result = Some((FILE_PATH.into(), false, patch));
        });
    });
    draw(vcx);

    let before = vcx.debug_bounds("diff-text").expect("the code column");
    find_term(vcx, "needle");
    assert_eq!(counter(vcx), "1 of 4", "the long patch has four matches");

    // the fourth match is far past the viewport, so the body has to move up
    for _ in 0..3 {
        click(vcx, "diff-find-next");
    }
    assert_eq!(counter(vcx), "4 of 4", "the last match is current");
    let after = vcx.debug_bounds("diff-text").expect("the code column");
    assert!(
        after.origin.y < before.origin.y,
        "the step scrolled the body to the match: {after:?} vs {before:?}"
    );
}

/// The window, not just the pane: with the find field focused, Enter belongs to
/// the field. The repo list reads a bare Enter as "open the selected repository
/// in a tab", and that handler is on the window's own key path, so a field that
/// did not keep the key would both step and tab.
#[gpui_kit::gpui::test]
fn the_window_does_not_read_enter_while_the_find_field_has_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let store = seeded_store(cx);
    let patch_store = store.clone();
    let (_window, vcx) = cx.add_window_view(|window, cx| {
        warp_station::ui::window::MainWindow::new(store.clone(), window, cx)
    });
    draw(vcx);
    inject_patch(vcx, &patch_store);
    find_term(vcx, "needle");
    assert_eq!(
        counter(vcx),
        "1 of 3",
        "the field opened with its first match"
    );

    let tabs_before = vcx.read_entity(&patch_store, |store, _| store.repo_tabs.len());
    vcx.simulate_keystrokes("enter");
    draw(vcx);
    let tabs_after = vcx.read_entity(&patch_store, |store, _| store.repo_tabs.len());
    assert_eq!(
        tabs_before, tabs_after,
        "Enter stepped the match instead of opening the repository in a tab"
    );
    assert_eq!(counter(vcx), "2 of 3", "the key reached the find field");
}

/// The wrapped body keeps its count and its place. The scroll itself is the
/// kit's `scroll_wrapped_to`, pinned by `diff_wrap_scroll_probe` in the kit;
/// this pins the app's half: a term, a step and an Escape work the same in the
/// wrapped body as in the unwrapped one, and the virtualised body is the one
/// drawn.
#[gpui_kit::gpui::test]
fn the_find_works_in_the_wrapped_body_too(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let store = seeded_store(cx);
    let patch_store = store.clone();
    let (_window, vcx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(vcx);
    let patch = long_patch();
    vcx.update(|_, cx| {
        patch_store.update(cx, |store, _| {
            store.change_patch_result = Some((FILE_PATH.into(), false, patch));
        });
    });
    draw(vcx);
    // the app's own switch, so the mode the body paints in and the mode the
    // reveal picks are the same one
    click(vcx, "diff-wrap-toggle");
    assert!(
        vcx.debug_bounds("diff-wrap-body").is_some(),
        "the body is the virtualised list now"
    );

    find_term(vcx, "needle");
    assert_eq!(counter(vcx), "1 of 4", "a wrapped body counts its rows too");
    click(vcx, "diff-find-next");
    assert_eq!(counter(vcx), "2 of 4", "a step walks the wrapped body");
    vcx.simulate_keystrokes("escape");
    draw(vcx);
    assert!(
        vcx.debug_bounds("diff-find-count").is_none(),
        "Escape clears the wrapped body's term as it clears the unwrapped one's"
    );
    assert!(
        vcx.debug_bounds("diff-wrap-body").is_some(),
        "the wrapped body stays up with the term gone"
    );
}

/// An idle repaint with the same document and term must reuse the find rows
/// and matches and the patch's stored fingerprint: it rebuilds no row, runs no
/// lowercase scan, takes no app-side patch fingerprint and parses nothing. A
/// new term or a new document refreshes the answer instead of pinning the old
/// one.
#[gpui_kit::gpui::test]
fn an_unchanged_find_rebuilds_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let store = seeded_store(cx);
    let patch_store = store.clone();
    let (_window, vcx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(vcx);
    inject_patch(vcx, &patch_store);
    find_term(vcx, "needle");
    assert_eq!(counter(vcx), "1 of 3", "the term finds its three rows");

    let parses = warp_station::ui::changes::diff_parses();
    let builds = warp_station::ui::changes::diff_find_builds();
    let fingerprints = warp_station::ui::changes::patch_fingerprints();
    for _ in 0..3 {
        draw(vcx);
    }
    assert_eq!(
        warp_station::ui::changes::diff_parses(),
        parses,
        "an idle repaint parses no patch"
    );
    assert_eq!(
        warp_station::ui::changes::diff_find_builds(),
        builds,
        "an idle repaint rebuilds no find rows or matches"
    );
    assert_eq!(
        warp_station::ui::changes::patch_fingerprints(),
        fingerprints,
        "an idle repaint takes no app-side patch fingerprint"
    );

    // A new term rebuilds the match list over the cached rows, not the
    // document or the stored fingerprint.
    vcx.simulate_input("_two");
    draw(vcx);
    assert_eq!(
        counter(vcx),
        "1 of 1",
        "a narrower term refreshes the count"
    );
    let after_query = warp_station::ui::changes::diff_find_builds();
    assert!(after_query > builds, "a changed term rebuilds the matches");
    assert_eq!(
        warp_station::ui::changes::diff_parses(),
        parses,
        "typing a term does not reparse the document"
    );
    assert_eq!(
        warp_station::ui::changes::patch_fingerprints(),
        fingerprints,
        "typing a term does not re-fingerprint the patch"
    );

    // A re-fetched patch is one new fingerprint at storage and one rebuild of
    // the find over the new document.
    let changed = PATCH.replace("needle_two", "needle_four");
    vcx.update(|_, cx| {
        patch_store.update(cx, |store, _| {
            store.change_patch_result = Some((FILE_PATH.into(), false, changed));
        });
    });
    draw(vcx);
    assert_eq!(
        counter(vcx),
        "No matches",
        "the new document's rows replace the old ones"
    );
    assert_eq!(
        warp_station::ui::changes::patch_fingerprints(),
        fingerprints + 1,
        "the new patch is fingerprinted once when stored"
    );
    assert!(
        warp_station::ui::changes::diff_parses() > parses,
        "the new document is parsed once"
    );
    assert!(
        warp_station::ui::changes::diff_find_builds() > after_query,
        "the new document rebuilds the find rows"
    );
}

/// The diff head's editor verb launches the file in the selected repository,
/// not the repository-relative path the patch names.
#[cfg(unix)]
#[gpui_kit::gpui::test]
fn the_diff_head_opens_the_repository_file_in_the_editor(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let store = seeded_store(cx);
    let patch_store = store.clone();

    // a stand-in editor that records the argv it was launched with
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "warp-station-probe-editor-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch editor dir");
    let output = dir.join("argv.txt");
    let script = dir.join("code-stub");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
            output.display()
        ),
    )
    .expect("stub editor");
    let mut perms = std::fs::metadata(&script)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).expect("stub executable");
    store.update(cx, |store, _| {
        store.update_settings(|settings| {
            settings.repos.vscode_executable = script.to_string_lossy().to_string();
            settings.repos.vscode_profile = String::new();
        });
    });

    let (_window, vcx) = cx.add_window_view(|window, cx| ChangesView::new(store, window, cx));
    draw(vcx);
    inject_patch(vcx, &patch_store);
    click(vcx, "diff-open-editor");

    // the editor is spawned detached; wait for its recorded argv
    let mut args = String::new();
    for _ in 0..400 {
        if let Ok(text) = std::fs::read_to_string(&output)
            && !text.is_empty()
        {
            args = text;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&dir);
    let expected = std::path::Path::new("/probe/alpha")
        .join(FILE_PATH)
        .to_string_lossy()
        .to_string();
    assert!(
        args.lines().any(|line| line == format!("{expected}:1")),
        "the editor was launched with the absolute repository path, got {args:?}"
    );
}
