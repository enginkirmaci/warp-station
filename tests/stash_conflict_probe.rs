//! A conflicting stash apply/pop opens the resolver instead of reporting a
//! clean apply: the toast names the conflict and the kept stash, the probe's
//! unmerged index opens a session without a stopped operation, and the resolver
//! hides Continue/Abort while the Changes rail lists the conflict.

use gpui::prelude::*;
use gpui::{Context, Entity, Render, TestAppContext, VisualTestContext, Window, div};
use std::path::PathBuf;
use std::sync::Arc;
use warp_station::net::{MergeActionKind, NetCommand, UiEvent};
use warp_station::notices::NoticeAction;
use warp_station::store::{NoticeKind, StashConflict, Store};
use warp_station::ui::changes::ChangesView;
use warp_station::ui::merge::MergePage;
use warp_station::ui::window::MainWindow;
use warp_station_core::git::merge::{
    ConflictBlock, LineSpan, MergeFile, MergeRow, MergeSession, TextMerge,
};
use warp_station_core::model::{GitChangeSnapshot, GitChangedFile};
use warp_station_core::repo_store::{RepoEntry, StatusProbe};
use warp_station_core::settings::SettingsService;

/// Points HOME at a scratch folder once, so no probe reads the developer's
/// real `~/.warp`.
fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home = std::env::temp_dir().join(format!(
            "warp-station-stash-conflict-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        // SAFETY: process-global env; every probe here calls this first.
        // USERPROFILE too: Windows resolves the data root from it first.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
        }
    });
}

fn scratch_service(name: &str) -> Arc<SettingsService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-stash-conflict-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    Arc::new(SettingsService::at(path))
}

fn repo_entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: PathBuf::from(path),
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

fn conflict_session(path: &str) -> MergeSession {
    MergeSession {
        operation: None,
        files: vec![MergeFile::Text(TextMerge {
            path: path.into(),
            ours: vec!["main".into()],
            theirs: vec!["stashed".into()],
            result: vec![
                "<<<<<<< HEAD".into(),
                "main".into(),
                "=======".into(),
                "stashed".into(),
                ">>>>>>> Stashed changes".into(),
            ],
            blocks: vec![ConflictBlock {
                result: LineSpan { start: 0, len: 5 },
                ours: Some(LineSpan { start: 0, len: 1 }),
                theirs: Some(LineSpan { start: 0, len: 1 }),
                ours_text: vec!["main".into()],
                theirs_text: vec!["stashed".into()],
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

fn conflict_probe(folder: &str, conflicts: bool) -> StatusProbe {
    StatusProbe {
        folder_path: folder.into(),
        conflicts,
        ..Default::default()
    }
}

fn changes(paths: &[&str]) -> GitChangeSnapshot {
    let unstaged: Vec<GitChangedFile> = paths
        .iter()
        .map(|path| GitChangedFile {
            path: (*path).to_string(),
            status_code: "U".into(),
            additions: Some(1),
            deletions: Some(0),
        })
        .collect();
    GitChangeSnapshot {
        status_files: unstaged.clone(),
        staged_files: Vec::new(),
        unstaged_files: unstaged,
        worktree_counts: Default::default(),
        cached_counts: Default::default(),
    }
}

fn drain_net(net_rx: &async_channel::Receiver<NetCommand>) -> Vec<NetCommand> {
    let mut commands = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        commands.push(command);
    }
    commands
}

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

fn open_merge_page(cx: &mut TestAppContext, store: Entity<Store>) -> &mut VisualTestContext {
    let (_handle, vcx) = cx.add_window_view(|_, cx| MergePage::new(store, cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| drop(window.draw(cx)));
    vcx.update(|window, cx| drop(window.draw(cx)));
    vcx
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
            .child(self.changes.clone().into_any_element())
    }
}

#[gpui_kit::gpui::test]
fn a_conflicting_stash_apply_opens_the_resolver_and_never_claims_success(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("apply"));
        store.replace_repos(vec![repo_entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let _ = drain_net(&net_rx);

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "stash apply",
                ok: false,
                error: Some("CONFLICT (content): Merge conflict in a.txt".into()),
                conflicts: vec!["a.txt".into()],
                commit_hash: None,
                detail: Some("stash@{0}".into()),
            },
            cx,
        );
    });
    let notices = store.read_with(cx, |store, _| store.notices.list().to_vec());
    assert!(
        notices.iter().any(|notice| notice.kind == NoticeKind::Error
            && notice.text.contains("stash@{0}")
            && notice.text.contains("a.txt")
            && notice.text.contains("still listed")),
        "the conflict toast names the file and the kept stash: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .all(|notice| !notice.text.starts_with("Applied stash@{0} in")),
        "no clean-apply success toast: {notices:?}"
    );
    assert!(
        store
            .read_with(cx, |store, _| store.git_finished.clone())
            .is_none(),
        "the verb did not land cleanly"
    );
    assert_eq!(
        store.read_with(cx, |store, _| {
            store
                .stash_conflict("/probe/alpha")
                .map(|stash| (stash.label, stash.reference.clone()))
        }),
        Some(("Stash apply", "stash@{0}".to_string()))
    );

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![conflict_probe("/probe/alpha", true)],
            },
            cx,
        );
    });
    assert!(
        store.read_with(cx, |store, _| store.merge_editor_open),
        "the probe-confirmed conflict opens the resolver"
    );
    assert_eq!(
        store.read_with(cx, |store, _| store.merge_loaded_for.clone()),
        Some("/probe/alpha".into())
    );
    assert!(
        drain_net(&net_rx)
            .iter()
            .any(|command| matches!(command, NetCommand::LoadMerge { folder, .. } if folder == std::path::Path::new("/probe/alpha"))),
        "the session load is requested"
    );

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::MergeLoaded {
                folder: "/probe/alpha".into(),
                session: Some(conflict_session("a.txt")),
            },
            cx,
        );
    });
    let vcx = open_merge_page(cx, store.clone());
    assert!(vcx.debug_bounds("merge-page").is_some());
    assert_eq!(label_text(vcx, "merge-title"), "Resolve conflicts");
    assert_eq!(label_text(vcx, "merge-source-label"), "Stash apply");
    assert!(
        label_text(vcx, "merge-stash-hint").contains("stash@{0} is still listed"),
        "the resolver says the stash was kept"
    );
    assert!(
        vcx.debug_bounds("merge-complete").is_none(),
        "an unmerged-only session has no Continue"
    );
    assert!(
        vcx.debug_bounds("merge-abort").is_none(),
        "an unmerged-only session has no Abort"
    );
    assert!(vcx.debug_bounds("merge-close").is_some());
}

#[gpui_kit::gpui::test]
fn a_restarted_clean_state_conflict_still_opens_as_generic_unmerged(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("restart"));
        store.replace_repos(vec![repo_entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let _ = drain_net(&net_rx);

    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![conflict_probe("/probe/alpha", true)],
            },
            cx,
        );
        store.ensure_merge_loaded(cx);
    });
    assert!(
        store.read_with(cx, |store, _| store
            .stash_conflict("/probe/alpha")
            .is_none()),
        "a restart has no in-memory stash label"
    );
    assert_eq!(
        store.read_with(cx, |store, _| store.conflict_label("/probe/alpha")),
        "Unmerged changes"
    );
    assert!(
        drain_net(&net_rx)
            .iter()
            .any(|command| matches!(command, NetCommand::LoadMerge { folder, .. } if folder == std::path::Path::new("/probe/alpha"))),
        "the unmerged index loads a session with no stopped operation"
    );
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::MergeLoaded {
                folder: "/probe/alpha".into(),
                session: Some(conflict_session("a.txt")),
            },
            cx,
        );
    });
    let vcx = open_merge_page(cx, store.clone());
    assert_eq!(label_text(vcx, "merge-title"), "Resolve conflicts");
    assert_eq!(label_text(vcx, "merge-source-label"), "Unmerged changes");
    assert!(vcx.debug_bounds("merge-stash-hint").is_none());
    assert!(vcx.debug_bounds("merge-complete").is_none());
    assert!(vcx.debug_bounds("merge-abort").is_none());

    // staging the last path ends the session: the probe clears the conflict
    // and the transient load drops the now-empty session
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::MergeActionDone {
                folder: "/probe/alpha".into(),
                path: "a.txt".into(),
                error: None,
                action: MergeActionKind::Stage,
                operation: None,
            },
            cx,
        );
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![conflict_probe("/probe/alpha", false)],
            },
            cx,
        );
        store.on_net_event(
            UiEvent::MergeLoaded {
                folder: "/probe/alpha".into(),
                session: None,
            },
            cx,
        );
    });
    assert!(
        !store.read_with(cx, |store, _| store.merge_editor_open),
        "the resolver closes when no unmerged path remains"
    );
    assert!(store.read_with(cx, |store, _| store.merge.is_none()));
    assert!(store.read_with(cx, |store, _| !store.resolver_present("/probe/alpha")));
}

#[gpui_kit::gpui::test]
fn a_conflict_in_another_repo_toasts_an_open_action_and_keeps_the_current_repo(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("other-repo"));
        store.replace_repos(vec![
            repo_entry("alpha", "/probe/alpha"),
            repo_entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/beta".into(),
                label: "stash pop",
                ok: false,
                error: Some("CONFLICT (content): Merge conflict in src/a.rs".into()),
                conflicts: vec!["src/a.rs".into(), "b.txt".into()],
                commit_hash: None,
                detail: Some("stash@{3}".into()),
            },
            cx,
        );
    });
    let (action, text) = store.read_with(cx, |store, _| {
        let notice = store
            .notices
            .list()
            .iter()
            .find(|notice| notice.kind == NoticeKind::Error)
            .expect("the conflict toast");
        (notice.action.clone(), notice.text.clone())
    });
    assert!(
        text.contains("Restored stash@{3} with 2 conflicts")
            && text.contains("src/a.rs, b.txt")
            && text.contains("still listed"),
        "the toast names both files and the kept stash: {text}"
    );
    assert!(
        matches!(
            action,
            Some(NoticeAction::OpenConflicts { ref folder }) if folder == "/probe/beta"
        ),
        "another repo's conflict offers the resolver action: {action:?}"
    );
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![conflict_probe("/probe/beta", true)],
            },
            cx,
        );
    });
    assert_eq!(
        store.read_with(cx, |store, _| store.selected_repo.clone()),
        Some("/probe/alpha".into()),
        "the background conflict does not switch the repo"
    );
    assert!(!store.read_with(cx, |store, _| store.merge_editor_open));
    assert_eq!(
        store.read_with(cx, |store, _| {
            store.stash_conflict("/probe/beta").map(|stash| stash.label)
        }),
        Some("Stash pop")
    );

    store.update(cx, |store, cx| {
        store.open_notice_action(
            NoticeAction::OpenConflicts {
                folder: "/probe/beta".into(),
            },
            cx,
        );
    });
    assert_eq!(
        store.read_with(cx, |store, _| store.selected_repo.clone()),
        Some("/probe/beta".into())
    );
    assert!(store.read_with(cx, |store, _| store.merge_editor_open));
    assert_eq!(
        store.read_with(cx, |store, _| store.merge_loaded_for.clone()),
        Some("/probe/beta".into())
    );
    assert_eq!(
        store.read_with(cx, |store, _| store.conflict_label("/probe/beta")),
        "Stash pop"
    );
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::MergeLoaded {
                folder: "/probe/beta".into(),
                session: Some(conflict_session("src/a.rs")),
            },
            cx,
        );
    });
    let vcx = open_merge_page(cx, store.clone());
    assert_eq!(label_text(vcx, "merge-title"), "Resolve conflicts");
    assert_eq!(label_text(vcx, "merge-source-label"), "Stash pop");
    assert!(vcx.debug_bounds("merge-complete").is_none());
    assert!(vcx.debug_bounds("merge-abort").is_none());
}

#[gpui_kit::gpui::test]
fn a_stash_blocked_by_an_untracked_file_reports_an_error_without_a_resolver(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("untracked"));
        store.replace_repos(vec![repo_entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "stash apply",
                ok: false,
                error: Some("error: could not restore untracked files from stash".into()),
                conflicts: Vec::new(),
                commit_hash: None,
                detail: Some("stash@{0}".into()),
            },
            cx,
        );
    });
    let notices = store.read_with(cx, |store, _| store.notices.list().to_vec());
    assert!(
        notices.iter().any(|notice| notice.kind == NoticeKind::Error
            && notice.text.contains("Stash apply failed for alpha")
            && notice.text.contains("untracked files")),
        "the refusal surfaces as an honest error: {notices:?}"
    );
    assert!(
        notices.iter().all(|notice| notice.action.is_none()),
        "there is no conflict session to offer"
    );
    assert!(
        store.read_with(cx, |store, _| store
            .stash_conflict("/probe/alpha")
            .is_none()),
        "no stash conflict label is created without unmerged paths"
    );
    assert!(!store.read_with(cx, |store, _| store.merge_editor_open));
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![conflict_probe("/probe/alpha", false)],
            },
            cx,
        );
    });
    assert!(!store.read_with(cx, |store, _| store.merge_editor_open));
}

#[gpui_kit::gpui::test]
fn the_conflict_toast_action_opens_the_resolver_in_the_repository(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("toast-click"));
        store.replace_repos(vec![
            repo_entry("alpha", "/probe/alpha"),
            repo_entry("beta", "/probe/beta"),
        ]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/beta".into(),
                label: "stash apply",
                ok: false,
                error: Some("CONFLICT (content): Merge conflict in a.txt".into()),
                conflicts: vec!["a.txt".into()],
                commit_hash: None,
                detail: Some("stash@{0}".into()),
            },
            cx,
        );
        store.on_net_event(
            UiEvent::StatusSettled {
                probes: vec![conflict_probe("/probe/beta", true)],
            },
            cx,
        );
    });
    let toast_id = store.read_with(cx, |store, _| {
        store
            .notices
            .list()
            .iter()
            .find(|notice| notice.kind == NoticeKind::Error)
            .expect("the conflict toast")
            .id
    });

    let (_window, vcx) =
        cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| drop(window.draw(cx)));
    let selector: &'static str = Box::leak(format!("toast-conflicts-{toast_id}").into_boxed_str());
    let open = vcx
        .debug_bounds(selector)
        .expect("the conflict toast offers its action");
    vcx.simulate_click(open.center(), gpui::Modifiers::default());
    vcx.run_until_parked();

    assert_eq!(
        store.read_with(cx, |store, _| store.selected_repo.clone()),
        Some("/probe/beta".into()),
        "pressing the toast selects the conflicted repository"
    );
    assert!(
        store.read_with(cx, |store, _| store.merge_editor_open),
        "the resolver opens on that repository"
    );
    assert_eq!(
        store.read_with(cx, |store, _| store.merge_loaded_for.clone()),
        Some("/probe/beta".into())
    );
    store.read_with(cx, |store, _| {
        assert!(
            store
                .notices
                .list()
                .iter()
                .all(|notice| notice.id != toast_id),
            "the pressed toast leaves the stack"
        );
    });
}

#[gpui_kit::gpui::test]
fn changes_lists_a_stash_conflict_without_a_stopped_operation(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    scratch_home();
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("changes"));
        store.replace_repos(vec![repo_entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store.changes_loaded_for = Some("/probe/alpha".into());
        store.set_changes(Some(changes(&["a.txt"])));
        store.conflict_repos.insert("/probe/alpha".into());
        store.stash_conflicts.insert(
            "/probe/alpha".into(),
            StashConflict {
                label: "Stash apply",
                reference: "stash@{0}".into(),
            },
        );
        store.merge_loaded_for = Some("/probe/alpha".into());
        store.merge = Some(conflict_session("a.txt"));
        store.merge_generation = 1;
        store
    });
    let (_host, vcx) = cx.add_window_view(|window, cx| {
        let changes = cx.new(|cx| ChangesView::new(store.clone(), window, cx));
        Host { changes }
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| drop(window.draw(cx)));
    vcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        vcx.debug_bounds("changes-merge").is_some(),
        "the Conflicts rail draws for a clean-state conflict"
    );
    assert!(
        vcx.debug_bounds("changes-merge-0").is_some(),
        "the unmerged path is listed"
    );
    assert!(
        label_text(vcx, "merge-head-idle-label").contains("Conflicts"),
        "the rail is named Conflicts, not Merge Changes: {:?}",
        label_text(vcx, "merge-head-idle-label")
    );
    assert!(
        vcx.debug_bounds("changes-merge-state-a.txt").is_some(),
        "the selected conflict shows the resolve state"
    );
}
