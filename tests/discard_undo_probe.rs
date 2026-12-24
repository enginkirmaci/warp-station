//! A discard's success toast carries its Undo: the pre-state capture rides
//! the discard's GitDone, the toast's press says "Undo" rather than "Open
//! run", and the press sends the restore through the repository's git lane.

use gpui::TestAppContext;
use gpui::prelude::*;
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::Store;
use warp_station::ui::window::MainWindow;
use warp_station_core::git::cli::{CapturedFile, CapturedWorktree, DiscardCapture};
use warp_station_core::repo_store::RepoEntry;

fn entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: std::path::PathBuf::from(path),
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

#[gpui::test]
fn a_discard_toast_offers_undo_and_its_press_sends_the_restore(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let capture = DiscardCapture {
        files: vec![CapturedFile {
            path: "src/lib.rs".into(),
            worktree: Some(CapturedWorktree::File {
                bytes: b"fn main() {}\n".to_vec(),
                executable: false,
            }),
            index: None,
        }],
    };
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::DiscardCaptured {
                folder: "/probe/alpha".into(),
                capture: capture.clone(),
            },
            cx,
        );
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "discard",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
    });
    let (toast_id, action) = store.read_with(cx, |store, _| {
        let notice = store
            .notices
            .list()
            .iter()
            .rev()
            .find(|notice| notice.text.contains("Discarded"))
            .expect("the discard success toast lands");
        (notice.id, notice.action.clone())
    });
    assert!(
        matches!(
            action,
            Some(warp_station::notices::NoticeAction::UndoDiscard { .. })
        ),
        "the discard toast carries Undo, not a plain success: {action:?}"
    );

    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let selector: &'static str = Box::leak(format!("toast-undo-{toast_id}").into_boxed_str());
    let open_selector: &'static str = Box::leak(format!("toast-open-{toast_id}").into_boxed_str());
    let undo = cx
        .debug_bounds(selector)
        .expect("the Undo press draws on the toast");
    assert!(
        cx.debug_bounds(open_selector).is_none(),
        "the Undo press is not the pipeline's Open run"
    );
    // the selection's own loads may still be queued on the channel: the
    // Undo's restore is what matters here
    while net_rx.try_recv().is_ok() {}
    cx.simulate_click(undo.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    let mut restored = None;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::RestoreDiscard { folder, capture } = command {
            restored = Some((folder, capture));
        }
    }
    let (folder, restored) = restored.expect("the Undo press sends the restore");
    assert_eq!(folder, std::path::PathBuf::from("/probe/alpha"));
    assert_eq!(restored.files.len(), 1);
    assert_eq!(restored.files[0].path, "src/lib.rs");
    store.read_with(cx, |store, _| {
        assert!(
            store
                .notices
                .list()
                .iter()
                .all(|notice| notice.id != toast_id),
            "the pressed toast leaves the stack"
        );
        assert!(
            store
                .notices
                .list()
                .iter()
                .any(|notice| notice.text.contains("Putting the discarded changes back")),
            "the restore announces itself while the net thread works"
        );
    });
}

/// A discard that failed must not leave a stale capture for the next
/// success's toast to take.
#[gpui::test]
fn a_failed_discard_does_not_leave_a_capture_behind(cx: &mut TestAppContext) {
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| {
        let mut store = Store::new(cx, net_tx);
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store.select_repo("/probe/alpha", cx);
        store
    });
    let capture = DiscardCapture {
        files: vec![CapturedFile {
            path: "src/lib.rs".into(),
            worktree: None,
            index: None,
        }],
    };
    store.update(cx, |store, cx| {
        store.on_net_event(
            UiEvent::DiscardCaptured {
                folder: "/probe/alpha".into(),
                capture,
            },
            cx,
        );
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "discard",
                error: Some("fatal: refused".into()),
                ok: false,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
        // a later unrelated success must not grow an Undo from that capture
        store.on_net_event(
            UiEvent::GitDone {
                folder: "/probe/alpha".into(),
                label: "fetch",
                error: None,
                ok: true,
                conflicts: Vec::new(),
                commit_hash: None,
                detail: None,
            },
            cx,
        );
    });
    store.read_with(cx, |store, _| {
        assert!(
            store.notices.list().iter().all(|notice| !matches!(
                notice.action,
                Some(warp_station::notices::NoticeAction::UndoDiscard { .. })
            )),
            "no toast offers an Undo from the failed discard"
        );
    });
}
