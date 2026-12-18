//! The automatic repo tags' app-side wiring: a repository is tagged when it
//! first enters the list (a new scan result or the Add-Repositories dialog),
//! never by a later scan; the AI switch and warp-agent gate the README pass and
//! the Status card's AI tags action, and its result merges into the ordinary
//! tag list without duplicates.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use warp_station::net::{NetCommand, TagMode, UiEvent};
use warp_station::store::Store;
use warp_station::ui::settings::SettingsPage;
use warp_station::ui::window::MainWindow;
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::scan::ScannedRepo;
use warp_station_core::settings::SettingsService;
use warp_station_core::tags::{BatchRepoAssignment, BatchTagAnswer, BatchTagRepo};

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

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} missing"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn tag_command(
    rx: &async_channel::Receiver<NetCommand>,
) -> Option<(Vec<PathBuf>, TagMode, Vec<String>)> {
    let mut found = None;
    while let Ok(command) = rx.try_recv() {
        if let NetCommand::TagRepos {
            folders,
            mode,
            existing_tags,
            ..
        } = command
        {
            found = Some((folders, mode, existing_tags));
        }
    }
    found
}

fn batch_tag_command(
    rx: &async_channel::Receiver<NetCommand>,
) -> Option<(u64, Vec<BatchTagRepo>, Vec<String>)> {
    let mut found = None;
    while let Ok(command) = rx.try_recv() {
        if let NetCommand::TagReposBatch {
            run,
            repos,
            existing_tags,
            ..
        } = command
        {
            found = Some((run, repos, existing_tags));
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
    assert!(
        sent.1 == TagMode::Manual,
        "the Status card's run is a manual, forced README run"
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
                mode: TagMode::Manual,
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
                mode: TagMode::Manual,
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

/// Tags are assigned when a repository first enters the list: a scan's new
/// entry takes the scan's derived tags and, with the AI switch and warp-agent
/// on, queues one README pass for it. A rescan of a known repository changes
/// no tag and queues nothing; the Add-Repositories dialog's registration is a
/// first arrival too.
#[gpui_kit::gpui::test]
fn scan_tags_only_newly_added_repos(cx: &mut TestAppContext) {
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

    let sent = tag_command(&net_rx).expect("the first arrival queues the README pass");
    assert_eq!(sent.0, vec![PathBuf::from("/probe/alpha")]);
    assert!(
        sent.1 == TagMode::Auto,
        "the first-arrival pass is the cache-backed auto run"
    );
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].tags
            == vec!["probe".to_string(), "rust".to_string()]),
        "the new entry takes the scan's derived tags"
    );

    // a rescan of the same repository keeps its tags verbatim and queues no
    // second pass, even though the scan now reports another derived tag
    let scanned = vec![ScannedRepo {
        name: "alpha".into(),
        folder_path: PathBuf::from("/probe/alpha"),
        solution_path: None,
        tags: vec!["probe".into(), "rust".into(), "extra".into()],
    }];
    store.update(cx, |s, cx| {
        s.on_net_event(UiEvent::ScanSettled { scanned }, cx);
    });
    assert!(
        tag_command(&net_rx).is_none(),
        "a rescan of a known repository queues no AI pass"
    );
    assert!(
        cx.read_entity(&store, |s, _| s.repos[0].tags
            == vec!["probe".to_string(), "rust".to_string()]),
        "a rescan never adds, retags or drops a tag"
    );

    // the Add-Repositories dialog's registration is a first arrival: the new
    // repo is queued, the known alpha is not
    let beta = ScannedRepo {
        name: "beta".into(),
        folder_path: PathBuf::from("/probe/beta"),
        solution_path: None,
        tags: vec!["work".into(), "go".into()],
    };
    store.update(cx, |s, cx| {
        s.register_repos(std::slice::from_ref(&beta), cx);
    });
    let sent = tag_command(&net_rx).expect("the dialog's new repo queues its README pass");
    assert_eq!(sent.0, vec![PathBuf::from("/probe/beta")]);
    assert!(sent.1 == TagMode::Auto);
    assert!(
        cx.read_entity(&store, |s, _| s
            .repos
            .iter()
            .any(|repo| repo.name == "beta"
                && repo.tags == vec!["work".to_string(), "go".to_string()])),
        "the registered repo keeps the tags the dialog's scan derived"
    );

    // with the switch off, a newly scanned repo still gets its derived tags
    // but queues no AI pass
    store.update(cx, |s, _| {
        s.update_settings(|settings| settings.repos.auto_tag_with_ai = false)
    });
    while net_rx.try_recv().is_ok() {}
    let scanned = vec![
        ScannedRepo {
            name: "alpha".into(),
            folder_path: PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: vec!["scan-only".into()],
        },
        ScannedRepo {
            name: "beta".into(),
            folder_path: PathBuf::from("/probe/beta"),
            solution_path: None,
            tags: vec!["scan-only".into()],
        },
        ScannedRepo {
            name: "gamma".into(),
            folder_path: PathBuf::from("/probe/gamma"),
            solution_path: None,
            tags: vec!["lab".into(), "python".into()],
        },
    ];
    store.update(cx, |s, cx| {
        s.on_net_event(UiEvent::ScanSettled { scanned }, cx);
    });
    assert!(
        tag_command(&net_rx).is_none(),
        "the switch off keeps the AI pass silent for the new arrival"
    );
    assert!(
        cx.read_entity(&store, |s, _| {
            let gamma = s.repos.iter().find(|repo| repo.name == "gamma");
            let alpha = s.repos.iter().find(|repo| repo.name == "alpha");
            gamma.is_some_and(|repo| repo.tags == vec!["lab".to_string(), "python".to_string()])
                && alpha
                    .is_some_and(|repo| repo.tags == vec!["probe".to_string(), "rust".to_string()])
        }),
        "new repos still take their scan tags; known repos keep theirs"
    );
}

/// The Settings "Tag all repositories" flow: the button sends ONE batch run
/// for every repository with the app's current tag vocabulary, the table shows
/// the proposed tags (and the shared vocabulary), Apply replaces every
/// repository's tags (keeping favorites), and Cancel leaves them untouched.
#[gpui_kit::gpui::test]
fn settings_tag_all_shows_a_table_and_applies_on_approval(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = ScratchHome::new("auto-tags-bulk");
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
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.repos[0].tags = vec!["favorites".into(), "old".into(), "rust".into()];
        store.repos[1].tags = vec!["work".into(), "go".into()];
        store
    });
    while net_rx.try_recv().is_ok() {}
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-list");

    assert!(
        wcx.debug_bounds("settings-tag-all").is_some(),
        "the Tag all repositories action renders with the switch and warp-agent on"
    );
    click(&mut wcx, "settings-tag-all");

    let (run_id, repos, vocabulary) =
        batch_tag_command(&net_rx).expect("the button queues one batch run");
    assert_eq!(repos.len(), 2, "both repositories travel in the same batch");
    assert_eq!(repos[0].id, "r01");
    assert_eq!(repos[1].id, "r02");
    assert_eq!(repos[0].folder, "/probe/alpha");
    assert_eq!(repos[1].folder, "/probe/beta");
    assert_eq!(
        repos[0].current_tags,
        vec!["old".to_string(), "rust".to_string()]
    );
    assert_eq!(
        repos[0].derived_tags,
        vec!["probe".to_string()],
        "the derived tag comes from the repository's location"
    );
    assert!(
        repos.iter().all(|repo| repo.readme_path.is_none()),
        "the README path is found off the UI lane, in the net thread"
    );
    assert!(
        vocabulary.iter().any(|tag| tag == "rust")
            && vocabulary.iter().any(|tag| tag == "old")
            && vocabulary.iter().any(|tag| tag == "work")
            && vocabulary.iter().any(|tag| tag == "go"),
        "the prompt vocabulary carries every current tag: {vocabulary:?}"
    );
    assert!(
        !vocabulary.iter().any(|tag| tag == "favorites"),
        "system markers are not offered as reusable tags"
    );

    assert!(
        wcx.debug_bounds("tag-approval-table").is_some(),
        "the approval table renders while the batch is in flight"
    );
    assert!(wcx.debug_bounds("tag-approval-row-alpha").is_some());
    assert!(wcx.debug_bounds("tag-approval-row-beta").is_some());

    store.update(&mut wcx, |s, cx| {
        s.on_net_event(
            UiEvent::TagBatchDone {
                run: run_id,
                result: Ok(BatchTagAnswer {
                    vocabulary: vec!["shared".into(), "rust".into()],
                    repos: vec![
                        BatchRepoAssignment {
                            id: "r01".into(),
                            tags: vec!["notes".into(), "shared".into()],
                        },
                        BatchRepoAssignment {
                            id: "r02".into(),
                            tags: vec!["shared".into(), "cli".into()],
                        },
                    ],
                }),
            },
            cx,
        );
    });
    draw(&mut wcx);
    assert!(
        !wcx.read_entity(&store, |s, _| {
            s.bulk_tags.as_ref().is_some_and(|run| run.is_running())
        }),
        "the one batch answer settles the whole table"
    );
    assert_eq!(
        wcx.read_entity(&store, |s, _| s
            .bulk_tags
            .as_ref()
            .map(|r| r.vocabulary.clone())),
        Some(vec!["shared".to_string(), "rust".to_string()]),
        "the shared vocabulary is kept for the table"
    );
    assert!(
        wcx.debug_bounds("tag-approval-vocabulary").is_some(),
        "the shared vocabulary shows above the table"
    );
    assert!(
        wcx.read_entity(&store, |s, _| s.repos[0].tags
            == vec![
                "favorites".to_string(),
                "old".to_string(),
                "rust".to_string()
            ]),
        "nothing is written before Apply"
    );

    click(&mut wcx, "tag-approval-apply");
    let alpha = wcx.read_entity(&store, |s, _| s.repos[0].tags.clone());
    let beta = wcx.read_entity(&store, |s, _| s.repos[1].tags.clone());
    assert_eq!(
        alpha,
        vec![
            "probe".to_string(),
            "notes".to_string(),
            "shared".to_string(),
            "favorites".to_string()
        ],
        "Apply replaces every tag with the derived + AI set and keeps favorites"
    );
    assert_eq!(
        beta,
        vec!["probe".to_string(), "shared".to_string(), "cli".to_string()],
        "the old tags are gone and the new set is written"
    );
    assert!(
        wcx.read_entity(&store, |s, _| s.bulk_tags.is_none()),
        "the table closes after Apply"
    );
    assert!(wcx.debug_bounds("tag-approval-table").is_none());

    // a second proposal cancelled leaves the tags untouched
    click(&mut wcx, "settings-tag-all");
    let (second_id, _, _) = batch_tag_command(&net_rx).expect("a second batch run");
    store.update(&mut wcx, |s, cx| {
        s.on_net_event(
            UiEvent::TagBatchDone {
                run: second_id,
                result: Ok(BatchTagAnswer {
                    vocabulary: vec!["other".into()],
                    repos: vec![
                        BatchRepoAssignment {
                            id: "r01".into(),
                            tags: vec!["other".into()],
                        },
                        BatchRepoAssignment {
                            id: "r02".into(),
                            tags: vec!["other".into()],
                        },
                    ],
                }),
            },
            cx,
        );
    });
    draw(&mut wcx);
    click(&mut wcx, "tag-approval-cancel");
    assert_eq!(
        wcx.read_entity(&store, |s, _| s.repos[0].tags.clone()),
        alpha,
        "Cancel leaves the tags exactly as they were"
    );
    assert!(
        wcx.read_entity(&store, |s, _| s.bulk_tags.is_none()),
        "Cancel closes the table"
    );

    // with the AI switch off the action disappears
    let row = wcx
        .debug_bounds("settings-row-Tag repositories with AI")
        .expect("the AI tag switch row");
    wcx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    draw(&mut wcx);
    assert!(
        wcx.debug_bounds("settings-tag-all").is_none(),
        "the action is hidden while the AI tag switch is off"
    );
}

/// One batch answer can be missing a repository (or fail outright): the missing
/// row keeps its current tags when the table is approved, while the rows that
/// answered are still applied. A failed batch keeps every row's current tags.
#[gpui_kit::gpui::test]
fn bulk_tag_failure_keeps_the_current_tags(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = ScratchHome::new("auto-tags-bulk-fail");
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
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
        store.repos[0].tags = vec!["favorites".into(), "old".into()];
        store.repos[1].tags = vec!["old".into()];
        store
    });
    while net_rx.try_recv().is_ok() {}

    store.update(cx, |s, cx| s.start_bulk_repo_tags(cx));
    let (run_id, _, _) = batch_tag_command(&net_rx).expect("the batch run is queued");
    store.update(cx, |s, cx| {
        s.on_net_event(
            UiEvent::TagBatchDone {
                run: run_id,
                result: Ok(BatchTagAnswer {
                    vocabulary: vec!["cli".into()],
                    repos: vec![BatchRepoAssignment {
                        id: "r02".into(),
                        tags: vec!["cli".into()],
                    }],
                }),
            },
            cx,
        );
    });
    store.update(cx, |s, cx| s.apply_bulk_repo_tags(cx));
    assert_eq!(
        cx.read_entity(&store, |s, _| s.repos[0].tags.clone()),
        vec!["favorites".to_string(), "old".to_string()],
        "a row missing from the batch keeps its current tags"
    );
    assert_eq!(
        cx.read_entity(&store, |s, _| s.repos[1].tags.clone()),
        vec!["probe".to_string(), "cli".to_string()],
        "the rows that answered are still applied"
    );

    // a failed batch (after the net thread's retry) keeps every row's tags
    store.update(cx, |s, cx| s.start_bulk_repo_tags(cx));
    let (failed_id, _, _) = batch_tag_command(&net_rx).expect("the second batch run is queued");
    store.update(cx, |s, cx| {
        s.on_net_event(
            UiEvent::TagBatchDone {
                run: failed_id,
                result: Err("the batch answer could not be parsed".into()),
            },
            cx,
        );
    });
    store.update(cx, |s, cx| s.apply_bulk_repo_tags(cx));
    assert_eq!(
        cx.read_entity(&store, |s, _| s.repos[0].tags.clone()),
        vec!["favorites".to_string(), "old".to_string()],
        "a failed batch keeps the first repository's tags"
    );
    assert_eq!(
        cx.read_entity(&store, |s, _| s.repos[1].tags.clone()),
        vec!["probe".to_string(), "cli".to_string()],
        "a failed batch keeps the second repository's tags"
    );
}
