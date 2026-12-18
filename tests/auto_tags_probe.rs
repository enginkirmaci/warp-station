//! The automatic repo tags' app-side wiring: a scan settle queues the
//! background README pass only when the AI switch and warp-agent are both on,
//! the Status card's AI tags action is hidden by the same gate, and its result
//! merges into the ordinary tag list without duplicates.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::Store;
use warp_station::ui::window::MainWindow;
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::scan::ScannedRepo;
use warp_station_core::settings::SettingsService;

/// Serializes the HOME-swapping probes in this binary.
static HOME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A scratch HOME with the suite registry naming the test binary as
/// warp-agent, so the AI gate opens without a real warp-agent install.
struct ScratchHome {
    home: PathBuf,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ScratchHome {
    fn new(tag: &str) -> Self {
        let home =
            std::env::temp_dir().join(format!("warp-station-{tag}-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        let keys: &[&str] = if cfg!(windows) {
            &["HOME", "USERPROFILE", "XDG_CONFIG_HOME"]
        } else {
            &["HOME", "XDG_CONFIG_HOME"]
        };
        let saved = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        // SAFETY: process-global env; serialized by HOME_ENV_LOCK.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        }
        let registry = home.join(".warp").join("apps.json");
        std::fs::write(
            &registry,
            serde_json::json!({
                "schema_version": 1,
                "apps": { "warp-agent": std::env::current_exe().expect("test binary path") }
            })
            .to_string(),
        )
        .expect("scratch registry");
        Self { home, saved }
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            // SAFETY: restoring the process-global env we replaced in `new`.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn service(home: &std::path::Path, json: &str) -> std::sync::Arc<SettingsService> {
    let path = home.join(".warp").join("settings.json");
    std::fs::write(&path, json).expect("scratch settings");
    std::sync::Arc::new(SettingsService::at(path))
}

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
        git_branch_published: false,
        git_status_loaded: true,
        github_web_url: None,
        github_pr_count: 0,
        github_issue_count: 0,
        azure_pull_count: 0,
        azure_work_item_count: 0,
    }
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn tag_command(rx: &async_channel::Receiver<NetCommand>) -> Option<(Vec<PathBuf>, bool, bool)> {
    let mut found = None;
    while let Ok(command) = rx.try_recv() {
        if let NetCommand::TagRepos {
            folders,
            force,
            manual,
            ..
        } = command
        {
            found = Some((folders, force, manual));
        }
    }
    found
}

/// The Status card's AI tags action: hidden while the switch or warp-agent is
/// off, one click sends one forced manual run for the selected repo, and the
/// result merges into the ordinary tags and clears the busy label.
#[gpui_kit::gpui::test]
fn status_card_ai_tags_action_gates_and_merges(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = ScratchHome::new("auto-tags-card");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            service(
                &home.home,
                r#"{"schema_version":1,"repos":{"auto_tag_with_ai":true}}"#,
            ),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store
    });
    while net_rx.try_recv().is_ok() {}
    let handle = store.clone();
    let (_window, cx) = cx.add_window_view(|window, cx| MainWindow::new(handle, window, cx));
    draw(cx);

    assert!(
        cx.debug_bounds("insp-ai-tags").is_some(),
        "the AI tags action renders when the switch and warp-agent are on"
    );

    let target = cx.debug_bounds("insp-ai-tags").expect("AI tags action");
    cx.simulate_click(target.center(), gpui::Modifiers::default());
    draw(cx);

    let sent = tag_command(&net_rx).expect("the click queues one tag run");
    assert_eq!(sent.0, vec![PathBuf::from("/probe/alpha")]);
    assert!(sent.1, "the Status card forces a fresh README run");
    assert!(
        sent.2,
        "the run is marked manual for the busy label and toast"
    );
    assert!(
        cx.read_entity(&store, |s, _| s.repo_tags_busy("/probe/alpha")),
        "the action reads busy while its run is in flight"
    );

    // a second click while busy must not queue a duplicate run
    let target = cx.debug_bounds("insp-ai-tags").expect("AI tags action");
    cx.simulate_click(target.center(), gpui::Modifiers::default());
    draw(cx);
    assert!(
        tag_command(&net_rx).is_none(),
        "a second click while busy queues nothing"
    );

    store.update(cx, |s, cx| {
        s.on_net_event(
            UiEvent::RepoTagsDone {
                folder: "/probe/alpha".into(),
                tags: vec!["notes".into(), "pomodoro".into()],
                error: None,
                manual: true,
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].tags.iter().any(|t| t == "notes")
            && s.repos[0].tags.iter().any(|t| t == "pomodoro")),
        "the AI tags join the ordinary tag list"
    );
    assert!(
        !cx.read_entity(&store, |s, _| s.repo_tags_busy("/probe/alpha")),
        "the busy label clears when the run settles"
    );

    // merge-only: a later answer adds the missing tag and never removes one
    store.update(cx, |s, cx| {
        s.on_net_event(
            UiEvent::RepoTagsDone {
                folder: "/probe/alpha".into(),
                tags: vec!["notes".into(), "rust".into()],
                error: None,
                manual: true,
            },
            cx,
        );
    });
    draw(cx);
    let tags = cx.read_entity(&store, |s, _| s.repos[0].tags.clone());
    assert_eq!(
        tags.iter().filter(|tag| *tag == "notes").count(),
        1,
        "a repeated tag is not duplicated"
    );
    assert!(tags.iter().any(|tag| tag == "pomodoro"), "old tags stay");
    assert!(tags.iter().any(|tag| tag == "rust"), "new tags land");

    // the switch off hides the action that the gate now refuses
    store.update(cx, |s, _| {
        s.update_settings(|settings| settings.repos.auto_tag_with_ai = false)
    });
    draw(cx);
    assert!(
        cx.debug_bounds("insp-ai-tags").is_none(),
        "turning the AI tag switch off hides the action"
    );

    // warp-agent off hides it even while the tag switch is on
    store.update(cx, |s, _| {
        s.update_settings(|settings| {
            settings.repos.auto_tag_with_ai = true;
            settings.warp_agent.enable_warp_agent = false;
        })
    });
    draw(cx);
    assert!(
        cx.debug_bounds("insp-ai-tags").is_none(),
        "a disabled warp-agent hides the action"
    );
}

/// A scan settle queues the automatic README pass for live repositories only
/// while the AI switch and warp-agent are both on; the cache-backed batch is
/// not forced.
#[gpui_kit::gpui::test]
fn scan_settle_queues_the_background_ai_tag_pass(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = ScratchHome::new("auto-tags-scan");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            service(
                &home.home,
                r#"{"schema_version":1,"repos":{"auto_tag_with_ai":true}}"#,
            ),
        );
        store.group_by_root = false;
        store
    });
    while net_rx.try_recv().is_ok() {}

    let scanned = vec![ScannedRepo {
        name: "alpha".into(),
        folder_path: PathBuf::from("/probe/alpha"),
        solution_path: None,
        tags: vec!["probe".into(), "rust".into()],
    }];
    store.update(cx, |s, cx| {
        s.on_net_event(UiEvent::ScanSettled { scanned }, cx);
    });

    let sent = tag_command(&net_rx).expect("the settle queues the background pass");
    assert_eq!(sent.0, vec![PathBuf::from("/probe/alpha")]);
    assert!(!sent.1, "the scan pass uses the README hash cache");
    assert!(!sent.2, "the scan pass is not a manual Status-card run");
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0]
            .tags
            .iter()
            .any(|tag| tag == "rust")),
        "the scan's derived tags are on the entry before the AI pass"
    );

    // with the switch off, another settle queues no AI pass
    store.update(cx, |s, _| {
        s.update_settings(|settings| settings.repos.auto_tag_with_ai = false)
    });
    while net_rx.try_recv().is_ok() {}
    let scanned = vec![ScannedRepo {
        name: "alpha".into(),
        folder_path: PathBuf::from("/probe/alpha"),
        solution_path: None,
        tags: vec!["probe".into(), "rust".into()],
    }];
    store.update(cx, |s, cx| {
        s.on_net_event(UiEvent::ScanSettled { scanned }, cx);
    });
    assert!(
        tag_command(&net_rx).is_none(),
        "the switch off keeps the background AI pass silent"
    );
}
