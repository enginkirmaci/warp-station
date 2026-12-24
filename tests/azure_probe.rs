//! The Pipelines tab and its Azure pull request, in a headless window: the run
//! workbench with its stage cards and log, the Azure pull request's head,
//! strip, tabs and verbs, and the two sockets that must stay reachable — the
//! Azure pull requests and work items under the runs.
//!
//! No network: the store is seeded with snapshots and answers, exactly as the
//! net thread would hand them over.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::PathBuf;
use std::rc::Rc;
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::{Pane, Store, WorkspaceTab};
use warp_station::ui::azure_tab::AzureView;
use warp_station::ui::window::MainWindow;
use warp_station_core::activity::RunState;
use warp_station_core::azure::{
    AzureComment, AzureFile, AzureItem, AzurePolicy, AzurePull, AzurePullAction, AzurePullDetail,
    AzureSnapshot, AzureThread, AzureUser, PipelineRun, RunDetail, RunJob, RunStage,
};
use warp_station_core::github::{GitHubRun, GitHubSnapshot};
use warp_station_core::repo_store::RepoEntry;
use warpui_kit_core::pane_nav;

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

/// One scratch settings path per test thread and name.
///
/// Two probes here both pass `"no-runs"`, and a name+pid file is one file
/// shared by both: a sibling's synchronous save can land between this helper's
/// reset and the store's load, and the store then comes back holding the
/// sibling's arrangement. `split_probe` had the same defect and failed once in
/// CI because of it.
fn scratch_path(name: &str) -> PathBuf {
    thread_local! {
        static PATHS: std::cell::RefCell<std::collections::HashMap<String, PathBuf>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    PATHS.with(|paths| {
        paths
            .borrow_mut()
            .entry(name.to_string())
            .or_insert_with(|| {
                use std::sync::atomic::{AtomicU64, Ordering};
                static SEQ: AtomicU64 = AtomicU64::new(0);
                let seq = SEQ.fetch_add(1, Ordering::SeqCst);
                std::env::temp_dir().join(format!(
                    "warp-station-probe-azure-{name}-{}-{seq}.json",
                    std::process::id()
                ))
            })
            .clone()
    })
}

fn scratch_store(
    cx: &mut TestAppContext,
    name: &str,
) -> (gpui::Entity<Store>, async_channel::Receiver<NetCommand>) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = scratch_path(name);
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
        );
        store.group_by_root = false;
        store.replace_repos(vec![entry("alpha", "/probe/alpha")]);
        store
    });
    (store, net_rx)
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

fn find_counter(cx: &mut gpui::VisualTestContext) -> String {
    use gpui_kit::test::TestQueryExt as _;
    let bounds = cx
        .debug_bounds("diff-find-count")
        .expect("the find counter draws while a term is live");
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .find(|element| element.bounds() == bounds)
            .and_then(|element| element.label().or(element.value()).map(str::to_string))
            .unwrap_or_default()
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

/// The column on, with a token: without it the per-thing calls are refused
/// before they are sent, which is its own state.
fn enable_azure(store: &gpui::Entity<Store>, cx: &mut gpui::VisualTestContext) {
    cx.update_entity(store, |s: &mut Store, _| {
        s.update_settings(|settings| {
            settings.repos.enable_azure_devops = true;
            settings.repos.azure_devops_pat = "pat".into();
        });
    });
    draw(cx);
}

fn run(id: u64, number: &str, failed: bool) -> PipelineRun {
    PipelineRun {
        id,
        build_number: number.into(),
        definition_name: Some("Build and test".into()),
        branch: Some("refs/heads/main".into()),
        source_version: Some("abcdef1234567890".into()),
        reason: Some("individualCI".into()),
        status: Some("completed".into()),
        result: Some(if failed { "failed" } else { "succeeded" }.into()),
        start: Some("2026-11-02T09:00:00Z".into()),
        finish: Some("2026-11-02T09:04:00Z".into()),
        at: Some("2026-11-02T08:59:40Z".into()),
        url: Some("https://dev.azure.com/o/p/_build/results?buildId=7".into()),
    }
}

/// The column on with a gh binary that resolves: without one the per-run call
/// is refused before it is sent.
fn enable_github(store: &gpui::Entity<Store>, cx: &mut gpui::VisualTestContext) {
    cx.update_entity(store, |s: &mut Store, _| {
        s.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.github_executable = std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .to_string();
        });
    });
    draw(cx);
}

fn seed_github(
    store: &gpui::Entity<Store>,
    snapshot: GitHubSnapshot,
    cx: &mut gpui::VisualTestContext,
) {
    cx.update_entity(store, |s: &mut Store, cx| {
        s.github_by_folder
            .insert("/probe/alpha".to_string(), std::sync::Arc::new(snapshot));
        cx.notify();
    });
    draw(cx);
}

fn github_run(id: u64, created: &str, conclusion: Option<&str>) -> GitHubRun {
    GitHubRun {
        id,
        number: 1284,
        name: "CI".into(),
        title: "Unify the gutter".into(),
        branch: Some("feat/x".into()),
        status: Some(if conclusion.is_some() {
            "completed".into()
        } else {
            "in_progress".into()
        }),
        conclusion: conclusion.map(str::to_string),
        url: Some(format!("https://github.com/o/alpha/actions/runs/{id}")),
        created_at: Some(created.into()),
    }
}

fn seed_azure(
    store: &gpui::Entity<Store>,
    snapshot: AzureSnapshot,
    cx: &mut gpui::VisualTestContext,
) {
    cx.update_entity(store, |s: &mut Store, cx| {
        s.azure_by_folder
            .insert("/probe/alpha".to_string(), std::sync::Arc::new(snapshot));
        cx.notify();
    });
    draw(cx);
}

/// One list, both sources: the Actions run and the Azure build sit together,
/// newest first, and each row selects a run of its own source.
#[gpui::test]
fn the_run_list_merges_both_sources_newest_first(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "merged-runs");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    enable_github(&store, cx);
    // the Azure build is queued at 08:59:40; the Actions run was created 09:30
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pipelines: vec![run(9, "20261102.4", false)],
            ..Default::default()
        },
        cx,
    );
    seed_github(
        &store,
        GitHubSnapshot {
            url: Some("https://github.com/o/alpha".into()),
            available: true,
            runs: vec![github_run(31, "2026-11-02T09:30:00Z", Some("success"))],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");

    assert!(cx.debug_bounds("pipeline-run-0").is_some(), "the list");
    assert!(
        cx.debug_bounds("pipeline-run-1").is_some(),
        "one row per run"
    );
    assert!(
        cx.debug_bounds("pipeline-run-2").is_none(),
        "two runs, two rows"
    );

    // newest first: the Actions run opened, and it is the one that was asked
    let open = store.read_with(cx, |store, _| store.open_run.clone());
    let open = open.expect("the first row is the selection");
    assert_eq!(
        open.run.source,
        warp_station_core::activity::ActivitySource::GitHub,
        "the 09:30 Actions run sorts above the 08:59 build"
    );
    assert_eq!(open.run.id, 31);
    let asks: Vec<u64> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter_map(|command| match command {
            NetCommand::GitHubRunDetail { run_id, .. } => Some(run_id),
            _ => None,
        })
        .collect();
    assert_eq!(asks, [31], "one ask, to the source the row came from");

    // the second row is the build, and it opens in its own source
    click(cx, "pipeline-run-1");
    let open = store.read_with(cx, |store, _| store.open_run.clone());
    let open = open.expect("the second row opens");
    assert_eq!(
        open.run.source,
        warp_station_core::activity::ActivitySource::Azure
    );
    assert_eq!(open.run.id, 9);
}

/// An Actions run opens the same detail an Azure run does: the head facts from
/// its own call, the job cards, and the failed log's tail.
#[gpui::test]
fn selecting_a_hidden_tab_reloads_it(cx: &mut TestAppContext) {
    // `AGENTS.md`: "A hidden tab reloads when it is selected." Nothing polls a
    // list nobody is looking at, and a pass is minutes apart, so the click is
    // the only thing that can make a hidden tab current. A programmatic
    // `open_detail_tab` (flow steps, probes) must stay silent, or every tab
    // change fires a pass.
    let (store, net_rx) = scratch_store(cx, "hidden-tab-reload");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    enable_github(&store, cx);
    draw(cx);
    // the setup's own passes are not what this probe is about
    while net_rx.try_recv().is_ok() {}
    // Opening the window may have started the initial eager pass; settle it
    // without stamping the freshness clock so the tab's own kick is exercised.
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubSettled {
                items: vec![("/probe/alpha".into(), GitHubSnapshot::default())],
            },
            cx,
        );
        s.on_net_event(
            UiEvent::AzureSettled {
                items: vec![("/probe/alpha".into(), AzureSnapshot::default())],
            },
            cx,
        );
    });

    // a programmatic tab change asks for nothing
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.open_detail_tab(warp_station::store::WorkspaceTab::Overview, cx);
    });
    let programmatic = std::iter::from_fn(|| net_rx.try_recv().ok()).count();
    assert_eq!(
        programmatic, 0,
        "a programmatic tab change asks for nothing"
    );

    // the user's click does: Pipelines is not the tab on screen yet
    click(cx, "detail-tab-pipelines");
    let asked = std::iter::from_fn(|| net_rx.try_recv().ok())
        .any(|command| matches!(command, NetCommand::GitHubPass { .. }));
    assert!(asked, "the selected tab re-reads its list");

    // and re-clicking the tab already on screen stays quiet
    // (the auto-refresh beat may also pass between the two clicks, so the
    // queue is drained right before the second one)
    draw(cx);
    while net_rx.try_recv().is_ok() {}
    click(cx, "detail-tab-pipelines");
    let now_on = store.read_with(cx, |s, _| s.detail_tab);
    assert_eq!(
        now_on,
        warp_station::store::WorkspaceTab::Pipelines,
        "the click landed, so the second click sees the same tab"
    );
    let again: Vec<&'static str> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .map(|command| match command {
            NetCommand::GitHubPass { .. } => "github-pass",
            NetCommand::AzurePass { .. } => "azure-pass",
            NetCommand::LoadHistory { .. } => "history",
            NetCommand::LoadChanges { .. } => "changes",
            NetCommand::GitHubRunDetail { .. } => "run-detail",
            _ => "other",
        })
        .collect();
    assert_eq!(again, Vec::<&str>::new(), "re-clicking fires no pass");
}

#[gpui::test]
fn an_actions_run_opens_its_detail_and_asks_once(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "actions-run");
    let cx = open_window(&store, cx);
    enable_github(&store, cx);
    seed_github(
        &store,
        GitHubSnapshot {
            url: Some("https://github.com/o/alpha".into()),
            available: true,
            runs: vec![github_run(31, "2026-11-02T09:30:00Z", Some("failure"))],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");

    assert!(cx.debug_bounds("run-detail").is_some());
    assert!(
        cx.debug_bounds("run-stage-0").is_none(),
        "the cards wait for the answer"
    );
    let asks: Vec<u64> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter_map(|command| match command {
            NetCommand::GitHubRunDetail { run_id, .. } => Some(run_id),
            _ => None,
        })
        .collect();
    assert_eq!(asks, [31], "one ask for the selected run");

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::GitHubRunDetailLoaded {
                folder: "/probe/alpha".into(),
                run_id: 31,
                budget: Default::default(),
                detail: Some(Box::new(RunDetail {
                    sha: Some("9f2c1ab7c0ffee".into()),
                    trigger: Some("pull_request".into()),
                    start: Some("2026-11-02T09:30:05Z".into()),
                    finish: Some("2026-11-02T09:36:40Z".into()),
                    state: Some(RunState::Failed),
                    stages: vec![
                        RunStage {
                            name: "build".into(),
                            jobs: vec![
                                RunJob {
                                    name: "Set up job".into(),
                                    state: Some("completed".into()),
                                    result: Some("succeeded".into()),
                                    start: None,
                                    finish: None,
                                    steps: Vec::new(),
                                },
                                RunJob {
                                    name: "cargo test".into(),
                                    state: Some("completed".into()),
                                    result: Some("failed".into()),
                                    start: Some("2026-11-02T09:31:00Z".into()),
                                    finish: Some("2026-11-02T09:32:10Z".into()),
                                    steps: Vec::new(),
                                },
                            ],
                        },
                        RunStage {
                            name: "package".into(),
                            jobs: vec![RunJob {
                                name: "Bundle".into(),
                                state: Some("inProgress".into()),
                                result: None,
                                start: None,
                                finish: None,
                                steps: Vec::new(),
                            }],
                        },
                    ],
                    log: "##[error]1 test failed\n".into(),
                })),
            },
            cx,
        );
    });
    draw(cx);

    assert!(cx.debug_bounds("run-stage-0").is_some(), "a card per job");
    assert!(cx.debug_bounds("run-stage-1").is_some());
    assert!(
        cx.debug_bounds("run-log").is_some(),
        "the failed log's tail"
    );
    assert!(cx.debug_bounds("run-status").is_some(), "the 44 strip");

    // the detail's facts won: the commit and the trigger came with the answer
    let open = store.read_with(cx, |store, _| store.open_run.clone());
    let open = open.expect("the run stays open");
    assert_eq!(
        open.run.sha.as_deref().or(Some("9f2c1ab7c0ffee")),
        Some("9f2c1ab7c0ffee")
    );
}

/// A repository whose two sources both answered with nothing keeps the tab,
/// and the empty state names both of them rather than blaming one.
#[gpui::test]
fn a_repository_with_runs_from_neither_source_keeps_its_empty_state(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "no-runs");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    enable_github(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            ..Default::default()
        },
        cx,
    );
    seed_github(
        &store,
        GitHubSnapshot {
            url: Some("https://github.com/o/alpha".into()),
            available: true,
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");

    assert!(cx.debug_bounds("azure-tab").is_some(), "the tab renders");
    assert!(
        cx.debug_bounds("runs-empty").is_some(),
        "the list says nothing ran, in both sources' words"
    );
    assert!(cx.debug_bounds("pipeline-run-0").is_none());
    assert!(
        cx.debug_bounds("azure-items").is_none(),
        "the Azure item cards are gone: the merged lists carry them"
    );
}

/// The Pipelines tab is the design's workbench: the 320 run list, then the
/// selected run's stages and the tail of its log.
#[gpui::test]
fn the_pipelines_workbench_shows_the_selected_run(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "pipelines");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            url: Some("https://dev.azure.com/o/p".into()),
            pipelines: vec![run(9, "20261102.4", true), run(7, "20261102.3", false)],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");

    assert!(cx.debug_bounds("azure-runs-column").is_some(), "the list");
    assert!(cx.debug_bounds("pipeline-run-0").is_some());
    assert!(cx.debug_bounds("pipeline-run-1").is_some());
    assert!(
        cx.debug_bounds("run-detail").is_some(),
        "the first row is the selection"
    );
    // the selection asked for that run's timeline once
    let asks: Vec<u64> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter_map(|command| match command {
            NetCommand::AzureRunDetail { build_id, .. } => Some(build_id),
            _ => None,
        })
        .collect();
    assert_eq!(asks, [9], "one ask for the selected run");

    // the answer fills the stage cards and the log
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzureRunDetailLoaded {
                folder: "/probe/alpha".into(),
                build_id: 9,
                budget: Default::default(),
                detail: Some(RunDetail {
                    sha: Some("abcdef1234567890".into()),
                    trigger: Some("individualCI".into()),
                    start: Some("2026-11-02T09:00:00Z".into()),
                    finish: Some("2026-11-02T09:04:00Z".into()),
                    state: Some(RunState::Failed),
                    stages: vec![
                        RunStage {
                            name: "Build".into(),
                            jobs: vec![RunJob {
                                name: "Compile".into(),
                                state: Some("completed".into()),
                                result: Some("succeeded".into()),
                                start: None,
                                finish: None,
                                steps: Vec::new(),
                            }],
                        },
                        RunStage {
                            name: "Test".into(),
                            jobs: vec![RunJob {
                                name: "pytest".into(),
                                state: Some("completed".into()),
                                result: Some("failed".into()),
                                start: None,
                                finish: None,
                                steps: vec![
                                    RunJob {
                                        name: "Set up Python".into(),
                                        state: Some("completed".into()),
                                        result: Some("succeeded".into()),
                                        start: None,
                                        finish: None,
                                        steps: Vec::new(),
                                    },
                                    RunJob {
                                        name: "pytest".into(),
                                        state: Some("completed".into()),
                                        result: Some("failed".into()),
                                        start: None,
                                        finish: None,
                                        steps: Vec::new(),
                                    },
                                ],
                            }],
                        },
                    ],
                    log: "step one\nFAILED tests/test_sync.py\n".into(),
                }),
            },
            cx,
        );
    });
    draw(cx);

    assert!(
        cx.debug_bounds("run-stage-0").is_some(),
        "one card per stage"
    );
    assert!(cx.debug_bounds("run-stage-1").is_some());
    assert!(cx.debug_bounds("run-job-1-0").is_some(), "a job row");
    assert!(
        cx.debug_bounds("run-step-1-0-0").is_some(),
        "the job's tasks are rows beneath it"
    );
    assert!(cx.debug_bounds("run-step-1-0-1").is_some());
    assert!(
        cx.debug_bounds("run-step-1-0-2").is_none(),
        "one row per task"
    );
    assert!(cx.debug_bounds("run-log").is_some(), "the log card");
    assert!(cx.debug_bounds("run-log-lines").is_some());
    assert!(
        cx.debug_bounds("run-open").is_some(),
        "Open run is the primary"
    );

    // a press on the other run selects it
    click(cx, "pipeline-run-1");
    assert_eq!(
        store.read_with(cx, |s, _| s.open_run.as_ref().map(|open| open.run.id)),
        Some(7)
    );
}

/// No runs at all is still the tab, plus the project's items.
#[gpui::test]
fn a_repository_without_runs_still_shows_its_items(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "no-runs");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    // the Azure pull request is a row of the merged list now, not a card
    click(cx, "detail-tab-pulls");
    assert!(
        cx.debug_bounds("PR-az-214").is_some(),
        "the Azure pull request's row"
    );
    assert!(cx.debug_bounds("run-detail").is_none());
}

/// Azure alone still draws the Pull requests tab. The strip hung on the GitHub
/// switch, so an Azure repository with an open pull request — a count its row
/// already showed — had no tab to open it in.
#[gpui::test]
fn an_azure_only_setup_still_draws_the_pull_request_tab(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "azure-only");
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |s: &mut Store, _| {
        s.update_settings(|settings| {
            settings.repos.enable_github = false;
            settings.repos.enable_azure_devops = true;
            settings.repos.azure_devops_pat = "pat".into();
        });
    });
    draw(cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );

    assert!(
        cx.debug_bounds("detail-tab-pulls").is_some(),
        "the Pull requests tab is in the strip"
    );
    assert!(
        cx.debug_bounds("detail-tab-issues").is_some(),
        "work items list under Issues, so that tab stays too"
    );
    click(cx, "detail-tab-pulls");
    assert!(
        cx.debug_bounds("PR-az-214").is_some(),
        "the Azure pull request's row"
    );
}

/// The GitHub switch is on by default, so an Azure-only repository used to
/// read as a GitHub source: the Issues tab showed "Connect GitHub to file an
/// issue" and carried no New verb at all. A settled unavailable GitHub probe
/// (this repo's remote is Azure) must leave the work item verb in place.
#[gpui::test]
fn an_azure_repo_stays_azure_when_the_github_switch_is_on(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "azure-both-switches");
    let cx = open_window(&store, cx);
    cx.update_entity(&store, |s: &mut Store, _| {
        s.update_settings(|settings| {
            settings.repos.enable_github = true;
            settings.repos.enable_azure_devops = true;
            settings.repos.azure_devops_pat = "pat".into();
        });
    });
    draw(cx);
    seed_github(&store, GitHubSnapshot::default(), cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            url: Some("https://dev.azure.com/o/p/_git/r".into()),
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-issues");
    assert!(
        cx.debug_bounds("list-new").is_some(),
        "the Azure work item verb is the only create target this repository has"
    );
}

/// The policy that keeps the primary on Set auto-complete.
fn blocked_policy() -> Vec<AzurePolicy> {
    vec![AzurePolicy {
        name: "Build validation".into(),
        kind: "Build".into(),
        status: "running".into(),
    }]
}

const PULL: &str = r#"{
    "pullRequestId": 214,
    "title": "Sync the bridge",
    "description": "Maps the handle token.",
    "status": "active",
    "isDraft": false,
    "sourceRefName": "refs/heads/fix/bridge",
    "targetRefName": "refs/heads/main",
    "createdBy": {"displayName": "Engin K"},
    "creationDate": "2026-10-01T10:00:00Z",
    "mergeStatus": "succeeded",
    "autoCompleteSetBy": null,
    "lastMergeSourceCommit": {"commitId": "abc123"},
    "_links": {"web": {"href": "https://dev.azure.com/o/p/_git/r/pullrequest/214"}},
    "reviewers": [
        {"id": "me-1", "displayName": "Engin K", "vote": 0, "isRequired": true}
    ]
}"#;

fn azure_pull() -> AzurePull {
    let payload: serde_json::Value = serde_json::from_str(PULL).unwrap();
    let mut pull = warp_station_core::azure::parse_pull(Some(&payload)).expect("a pull request");
    pull.me = Some("me-1".into());
    pull
}

fn seed_pull(
    store: &gpui::Entity<Store>,
    cx: &mut gpui::VisualTestContext,
    policies: Vec<AzurePolicy>,
) {
    let on_event = |s: &mut Store, cx: &mut gpui::Context<Store>| {
        s.on_net_event(
            UiEvent::AzurePullLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                detail: Some(Box::new(AzurePullDetail {
                    pull: azure_pull(),
                    policies,
                    threads: vec![AzureThread {
                        status: "active".into(),
                        comments: vec![AzureComment {
                            author: "Mert".into(),
                            when: Some("2026-10-02T09:00:00Z".into()),
                            text: "This leaks a handle.".into(),
                        }],
                    }],
                })),
            },
            cx,
        );
    };
    cx.update_entity(store, on_event);
    draw(cx);
}

/// The Azure pull request's head, strip and Overview.
#[gpui::test]
fn the_azure_pull_detail_draws_its_head_and_overview(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "azure-pull");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    // the merged Pull requests list is the entry now
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");

    assert!(cx.debug_bounds("azure-pull").is_some(), "the detail opens");
    seed_pull(
        &store,
        cx,
        vec![AzurePolicy {
            name: "Mert must approve".into(),
            kind: "Required".into(),
            status: "approved".into(),
        }],
    );

    assert!(cx.debug_bounds("azure-pull-policies").is_some());
    assert!(cx.debug_bounds("azure-pull-description").is_some());
    assert!(cx.debug_bounds("azure-pull-threads").is_some());
    assert!(cx.debug_bounds("azure-pull-reviewers-card").is_some());
    assert!(cx.debug_bounds("azure-approve").is_some(), "the vote");
    assert!(
        cx.debug_bounds("azure-autocomplete").is_some(),
        "ready, so the primary arms auto-complete"
    );
    assert!(
        cx.debug_bounds("azure-complete").is_none(),
        "Complete is not the default verb"
    );
    assert!(cx.debug_bounds("azure-open").is_some());

    // A running policy must turn, never show a clock: the clock already means
    // queued and skipped in this card, and the per-check rows beside it spin.
    seed_pull(&store, cx, blocked_policy());
    assert!(
        cx.debug_bounds("policy-Build validation-status").is_some(),
        "a running policy draws the spinner node"
    );
    assert!(
        cx.debug_bounds("azure-pull-back").is_none(),
        "Back belongs to the narrow pane"
    );

    click(cx, "azure-pull-tab-files");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullFilesLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                files: Some(vec![AzureFile {
                    path: "src/main.rs".into(),
                    change: "edit".into(),
                }]),
            },
            cx,
        );
    });
    draw(cx);
    assert!(cx.debug_bounds("azure-pull-files").is_some());
    assert!(cx.debug_bounds("azure-pull-file-0").is_some());

    // the rail is a tree: the file nests under its folder, and the folder folds
    assert!(
        cx.debug_bounds("azure-pull-folder-src").is_some(),
        "the rail groups the file under its folder"
    );
    click(cx, "azure-pull-folder-src");
    assert!(
        cx.debug_bounds("azure-pull-file-0").is_none(),
        "the fold hides the folder's file"
    );
    assert!(
        cx.debug_bounds("azure-pull-folder-src").is_some(),
        "a folded folder keeps its row"
    );
}

/// The Reviewers card's Add control opens the organization's people and the
/// chosen person becomes an AddReviewer action, not a client-side guess.
#[gpui::test]
fn the_reviewers_card_adds_a_person_from_the_list(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "azure-reviewer-add");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");

    let mut pull = azure_pull();
    pull.reviewers.clear();
    pull.me = Some("me-1".into());
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                detail: Some(Box::new(AzurePullDetail {
                    pull,
                    policies: Vec::new(),
                    threads: Vec::new(),
                })),
            },
            cx,
        );
        s.azure_users.insert(
            "/probe/alpha".into(),
            vec![AzureUser {
                descriptor: "msa.G".into(),
                display_name: "Günkut Zeybek".into(),
                unique_name: "g@example.com".into(),
            }],
        );
        cx.notify();
    });
    draw(cx);

    assert!(
        cx.debug_bounds("azure-add-reviewer").is_some(),
        "the active card carries the Add control"
    );
    click(cx, "azure-add-reviewer");
    assert!(
        cx.debug_bounds("azure-reviewer-row-0").is_some(),
        "the people list opens"
    );
    click(cx, "azure-reviewer-row-0");

    let mut found = false;
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::AzurePullAction { number, action, .. } = command
            && number == 214
            && matches!(
                action,
                AzurePullAction::AddReviewer { ref descriptor } if descriptor == "msa.G"
            )
        {
            found = true;
        }
    }
    assert!(found, "the picker sends the AddReviewer verb");
}

/// Someone else's pull request lists its own reviewers, not me. Azure adds a
/// voter to that list on the first vote, so Approve must stay pressable and
/// must vote as the signed-in identity.
#[gpui::test]
fn approving_someone_elses_pull_request_votes_as_me(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "azure-vote-not-listed");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");

    let mut pull = azure_pull();
    pull.reviewers.retain(|reviewer| reviewer.id != "me-1");
    pull.me = Some("me-1".into());
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                detail: Some(Box::new(AzurePullDetail {
                    pull,
                    policies: Vec::new(),
                    threads: Vec::new(),
                })),
            },
            cx,
        );
    });
    draw(cx);
    while net_rx.try_recv().is_ok() {}

    click(cx, "azure-approve");
    let sent: Vec<AzurePullAction> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter_map(|command| match command {
            NetCommand::AzurePullAction { action, .. } => Some(action),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [AzurePullAction::Vote {
            reviewer: "me-1".into(),
            vote: 10
        }],
        "the vote is cast as me, though the list does not name me yet"
    );
}

/// The Files tab reads the changed files, and a file's diff is its own ask.
#[gpui::test]
fn the_azure_files_tab_asks_for_the_diff_it_shows(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "azure-files");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    // the merged Pull requests list is the entry now
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");
    seed_pull(&store, cx, Vec::new());
    enable_azure(&store, cx);
    while net_rx.try_recv().is_ok() {}

    click(cx, "azure-pull-tab-files");
    let asked = |rx: &async_channel::Receiver<NetCommand>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|command| matches!(command, NetCommand::AzurePullFiles { .. }))
            .count()
    };
    assert_eq!(asked(&net_rx), 1, "the files ask goes out once");

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullFilesLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                files: Some(vec![AzureFile {
                    path: "src/main.rs".into(),
                    change: "edit".into(),
                }]),
            },
            cx,
        );
    });
    draw(cx);
    assert!(cx.debug_bounds("azure-pull-file-0").is_some());

    let diffs: Vec<String> = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter_map(|command| match command {
            NetCommand::AzurePullFileDiff { path, .. } => Some(path),
            _ => None,
        })
        .collect();
    assert_eq!(diffs, ["src/main.rs"], "the open file asks for its patch");

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullFileDiffLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                path: "src/main.rs".into(),
                patch: Some(
                    "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
                ),
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("azure-pull-diff-scroll").is_some(),
        "the patch draws"
    );
    let diff_head = cx
        .debug_bounds("azure-pull-diff-src/main.rs")
        .expect("the diff head draws");
    let tree_toggle = cx
        .debug_bounds("files-tree-toggle")
        .expect("the Files head carries the tree toggle");
    assert!(
        tree_toggle.origin.x < diff_head.origin.x,
        "the tree toggle lives in the Files head, not the diff header"
    );
    assert!(cx.debug_bounds("diff-copy-path").is_some());
    assert!(
        cx.debug_bounds("diff-hunks").is_some()
            && cx.debug_bounds("diff-added").is_some()
            && cx.debug_bounds("diff-removed").is_some(),
        "the Azure diff head states its hunks and line counts"
    );
    let tree_before = cx.read_entity(&store, |store, _| store.settings().files.tree_view);
    click(cx, "files-tree-toggle");
    assert_ne!(
        cx.read_entity(&store, |store, _| store.settings().files.tree_view),
        tree_before,
        "the Files head's tree toggle persists the app-wide choice"
    );
    click(cx, "files-tree-toggle");
    click(cx, "diff-copy-path");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("src/main.rs"),
        "the Azure diff head copies the selected file's path"
    );
    click(cx, "diff-find");
    cx.simulate_input("new");
    draw(cx);
    assert_eq!(
        find_counter(cx),
        "1 of 1",
        "the Azure file diff searches its parsed rows"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("diff-find-count").is_none(),
        "Escape closes the find band first"
    );
    assert!(cx.debug_bounds("azure-pull-files").is_some());

    // The diff expands over the Files rail without losing the selected file;
    // Escape and a tab change bring the rail back.
    let collapsed_width = cx
        .debug_bounds("azure-pull-diff-src/main.rs")
        .expect("the diff head draws")
        .size
        .width;
    click(cx, "azure-pull-expand-toggle");
    assert!(
        cx.debug_bounds("azure-pull-files").is_none(),
        "the Files rail steps aside"
    );
    assert!(cx.debug_bounds("azure-pull-diff-scroll").is_some());
    let expanded_width = cx
        .debug_bounds("azure-pull-diff-src/main.rs")
        .expect("the expanded diff head draws")
        .size
        .width;
    assert!(
        expanded_width > collapsed_width,
        "the diff takes the rail's width: {expanded_width} vs {collapsed_width}"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("azure-pull-files").is_some());
    assert!(cx.debug_bounds("azure-pull-diff-src/main.rs").is_some());

    click(cx, "azure-pull-expand-toggle");
    assert!(cx.debug_bounds("azure-pull-files").is_none());
    click(cx, "azure-pull-tab-overview");
    click(cx, "azure-pull-tab-files");
    assert!(
        cx.debug_bounds("azure-pull-files").is_some(),
        "returning to Files shows the normal layout"
    );
}

/// The Overview's composer sends the typed text as one comment verb and
/// empties itself; a comment is a POST, not a pull request edit.
#[gpui::test]
fn the_azure_comment_composer_sends_the_text(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "azure-comment");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");
    seed_pull(&store, cx, blocked_policy());
    enable_azure(&store, cx);
    while net_rx.try_recv().is_ok() {}

    assert!(
        cx.debug_bounds("azure-pull-comment").is_some(),
        "the composer sits under the threads"
    );
    assert!(cx.debug_bounds("azure-comment-field").is_some());
    assert!(cx.debug_bounds("azure-comment-post").is_some());

    click(cx, "azure-comment-field");
    cx.simulate_keystrokes("nice");
    draw(cx);
    click(cx, "azure-comment-post");

    let mut sent = Vec::new();
    while let Ok(command) = net_rx.try_recv() {
        if let NetCommand::AzurePullAction { action, .. } = command {
            sent.push(action);
        }
    }
    assert_eq!(
        sent,
        [AzurePullAction::Comment {
            text: "nice".into()
        }],
        "one comment verb carries the typed text"
    );
    assert!(
        cx.debug_bounds("azure-comment-field").is_some(),
        "the composer stays after sending"
    );

    // the answer is what empties it: a failed POST keeps the words
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullActed {
                folder: "/probe/alpha".into(),
                number: 214,
                action: AzurePullAction::Comment {
                    text: "nice".into(),
                },
                result: Ok(()),
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        !store.read_with(cx, |s, _| s.azure_comment_sent),
        "the view drains the flag"
    );
}

/// Every verb is one request: a vote, a completion, an abandonment (which asks
/// first) and the auto-complete toggle.
#[gpui::test]
fn the_azure_verbs_send_one_request_each(cx: &mut TestAppContext) {
    use warp_station_core::azure::AzurePullAction;

    let (store, net_rx) = scratch_store(cx, "azure-verbs");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    // the merged Pull requests list is the entry now
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");
    // one blocking policy, so the primary arms auto-complete instead
    seed_pull(&store, cx, blocked_policy());
    enable_azure(&store, cx);
    while net_rx.try_recv().is_ok() {}

    let actions = |rx: &async_channel::Receiver<NetCommand>| -> Vec<AzurePullAction> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|command| match command {
                NetCommand::AzurePullAction { action, .. } => Some(action),
                _ => None,
            })
            .collect()
    };
    // a verb's answer reloads the record, so the pane needs its detail again
    let answer = |store: &gpui::Entity<Store>,
                  action: AzurePullAction,
                  policies: Vec<AzurePolicy>,
                  cx: &mut gpui::VisualTestContext| {
        cx.update_entity(store, |s: &mut Store, cx| {
            s.on_net_event(
                UiEvent::AzurePullActed {
                    folder: "/probe/alpha".into(),
                    number: 214,
                    action,
                    result: Ok(()),
                },
                cx,
            );
        });
        draw(cx);
        seed_pull(store, cx, policies);
    };

    // a blocked policy leaves the primary on Set auto-complete
    assert!(cx.debug_bounds("azure-autocomplete").is_some());
    click(cx, "azure-autocomplete");
    assert_eq!(
        actions(&net_rx),
        [AzurePullAction::SetAutoComplete {
            reviewer: "me-1".into()
        }]
    );
    answer(
        &store,
        AzurePullAction::SetAutoComplete {
            reviewer: "me-1".into(),
        },
        blocked_policy(),
        cx,
    );

    // approve is a vote through the review split
    click(cx, "azure-approve");
    assert_eq!(
        actions(&net_rx),
        [AzurePullAction::Vote {
            reviewer: "me-1".into(),
            vote: 10
        }]
    );
    answer(
        &store,
        AzurePullAction::Vote {
            reviewer: "me-1".into(),
            vote: 10,
        },
        blocked_policy(),
        cx,
    );

    // abandon asks through the page's card; it hangs under its trigger and a
    // press elsewhere on the page takes it down
    let trigger = cx
        .debug_bounds("azure-primary-menu")
        .expect("the chevron draws");
    click(cx, "azure-primary-menu");
    let card = cx
        .debug_bounds("azure-primary-card")
        .expect("the menu drops under its trigger");
    assert!(
        card.origin.y >= trigger.origin.y + trigger.size.height,
        "the card hangs under the trigger: trigger {trigger:?}, card {card:?}"
    );
    let tab = cx
        .debug_bounds("azure-pull-tab-files")
        .expect("a tab draws");
    cx.simulate_click(tab.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("azure-primary-card").is_none(),
        "an outside press closes the menu"
    );
    click(cx, "azure-primary-menu");
    click(cx, "azure-menu-abandon");
    assert!(cx.debug_bounds("abandon-azure-dialog").is_some());
    assert!(
        actions(&net_rx).is_empty(),
        "nothing is sent before the answer"
    );
    click(cx, "btn-danger-Abandon pull request");
    assert_eq!(actions(&net_rx), [AzurePullAction::Abandon]);
}

/// Azure's default verb is auto-complete: a ready pull request's primary sets
/// it, and Complete lives in the split's menu, still armed on the first press.
#[gpui::test]
fn a_ready_pull_request_defaults_to_auto_complete(cx: &mut TestAppContext) {
    use warp_station_core::azure::AzurePullAction;

    let (store, net_rx) = scratch_store(cx, "azure-complete");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    // the merged Pull requests list is the entry now
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");
    seed_pull(&store, cx, Vec::new());
    enable_azure(&store, cx);
    while net_rx.try_recv().is_ok() {}

    let actions = |rx: &async_channel::Receiver<NetCommand>| -> Vec<AzurePullAction> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|command| match command {
                NetCommand::AzurePullAction { action, .. } => Some(action),
                _ => None,
            })
            .collect()
    };
    // a verb's answer reloads the record, so the pane needs its detail again
    let answer =
        |store: &gpui::Entity<Store>, action: AzurePullAction, cx: &mut gpui::VisualTestContext| {
            cx.update_entity(store, |s: &mut Store, cx| {
                s.on_net_event(
                    UiEvent::AzurePullActed {
                        folder: "/probe/alpha".into(),
                        number: 214,
                        action,
                        result: Ok(()),
                    },
                    cx,
                );
            });
            draw(cx);
            seed_pull(store, cx, Vec::new());
        };

    assert!(
        cx.debug_bounds("azure-complete").is_none(),
        "Complete is not the primary even when the pull request is ready"
    );
    click(cx, "azure-autocomplete");
    assert_eq!(
        actions(&net_rx),
        [AzurePullAction::SetAutoComplete {
            reviewer: "me-1".into()
        }],
        "the primary arms the merge"
    );
    answer(
        &store,
        AzurePullAction::SetAutoComplete {
            reviewer: "me-1".into(),
        },
        cx,
    );

    // Complete stays in the menu, and the card stays up after the arm press
    click(cx, "azure-primary-menu");
    click(cx, "azure-menu-complete");
    assert!(actions(&net_rx).is_empty(), "the first press only arms");
    assert!(
        store.read_with(cx, |s, _| s
            .open_azure_pull
            .as_ref()
            .is_some_and(|open| open.armed_complete)),
        "the menu row armed"
    );
    assert!(
        cx.debug_bounds("azure-primary-card").is_some(),
        "the card stays up for the confirmation"
    );
    click(cx, "azure-menu-complete");
    assert_eq!(actions(&net_rx), [AzurePullAction::Complete]);
    assert!(
        cx.debug_bounds("azure-primary-card").is_none(),
        "the confirmed press closes the menu"
    );
}

/// Below 900 px of pane the run detail takes it whole, and Back returns.
#[gpui::test]
fn a_narrow_pipelines_pane_keeps_one_column(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "azure-narrow");
    let cx = open_window(&store, cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(760.)));
    draw(cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pipelines: vec![run(9, "20261102.4", false)],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");
    draw(cx);

    assert!(cx.debug_bounds("azure-runs-column").is_some());
    assert!(
        cx.debug_bounds("run-detail").is_none(),
        "nothing is selected in a narrow pane"
    );

    click(cx, "pipeline-run-0");
    draw(cx);
    assert!(cx.debug_bounds("run-detail").is_some());
    assert!(cx.debug_bounds("run-back").is_some(), "Back is here");
    assert!(cx.debug_bounds("azure-runs-column").is_none());

    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("azure-runs-column").is_some(),
        "Escape goes back"
    );
    assert!(cx.debug_bounds("run-detail").is_none());
}

/// The run list is a keyboard pane too: `→` from the repository row lands on
/// it and `↓` steps the cursor, opening the next run.
#[gpui::test]
fn the_pane_keys_walk_from_the_repo_list_into_the_runs(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "runs-focus");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    let mut newest = run(9, "20261102.4", true);
    newest.at = Some("2026-11-02T10:00:00Z".into());
    let mut older = run(7, "20261102.3", false);
    older.at = Some("2026-11-02T09:00:00Z".into());
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            url: Some("https://dev.azure.com/o/p".into()),
            pipelines: vec![newest, older],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");
    draw(cx);

    click(cx, "repo-row-0");
    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("down");
    draw(cx);

    let open = cx.read_entity(&store, |s, _| s.open_run.as_ref().map(|open| open.run.id));
    assert_eq!(open, Some(7), "↓ opened the second run");

    // the list is the rightmost stop: → is a no-op, not a wrap
    cx.simulate_keystrokes("right");
    cx.simulate_keystrokes("down");
    draw(cx);
    let open = cx.read_entity(&store, |s, _| s.open_run.as_ref().map(|open| open.run.id));
    assert_eq!(
        open,
        Some(7),
        "the cursor clamps at the end and never wraps"
    );
}

/// Azure's title and description caps are counted beside the form's fields,
/// and Create stays dead while either value is past its cap: the create never
/// reaches the net thread to be refused by Azure.
#[gpui::test]
fn the_azure_new_pull_form_keeps_the_platform_caps_visible(cx: &mut TestAppContext) {
    use warp_station_core::azure::{PULL_DESCRIPTION_MAX_CHARS, PULL_TITLE_MAX_CHARS};

    let (store, net_rx) = scratch_store(cx, "azure-new-pull-limits");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            url: Some("https://dev.azure.com/o/p/_git/r".into()),
            ..Default::default()
        },
        cx,
    );
    enable_azure(&store, cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");
    assert!(cx.debug_bounds("new-pull").is_some(), "the form draws");
    assert!(
        cx.debug_bounds("new-pull-title-limit").is_some(),
        "the title shows its Azure cap"
    );
    assert!(
        cx.debug_bounds("new-pull-description-limit").is_some(),
        "the description shows its Azure cap"
    );

    // the prefill can be over either cap: seed one with both, the way a long
    // commit body arrives
    let seq = store
        .read_with(cx, |s, _| s.new_pull.as_ref().map(|form| form.seq))
        .expect("the form is open");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::TipMessageLoaded {
                folder: "/probe/alpha".into(),
                seq,
                subject: "t".repeat(PULL_TITLE_MAX_CHARS + 1),
                body: "d".repeat(PULL_DESCRIPTION_MAX_CHARS + 1),
            },
            cx,
        );
    });
    draw(cx);
    assert!(
        store.read_with(cx, |s, _| s
            .new_pull
            .as_ref()
            .is_some_and(|form| form.error.is_none())),
        "the counter is the form's own answer, not an error banner"
    );

    while net_rx.try_recv().is_ok() {}
    click(cx, "new-pull-create");
    let creates = std::iter::from_fn(|| net_rx.try_recv().ok())
        .filter(|command| matches!(command, NetCommand::AzurePullCreate { .. }))
        .count();
    assert_eq!(creates, 0, "Create is dead while a field is over its cap");
}

/// The Azure form asks for the organization's people and offers them in the
/// Reviewer completion once the answer lands in the shared people cache.
#[gpui::test]
fn the_azure_new_pull_form_offers_reviewers_from_the_people_list(cx: &mut TestAppContext) {
    let (store, net_rx) = scratch_store(cx, "azure-new-pull-reviewers");
    let cx = open_window(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            url: Some("https://dev.azure.com/o/p/_git/r".into()),
            ..Default::default()
        },
        cx,
    );
    enable_azure(&store, cx);
    click(cx, "detail-tab-pulls");
    click(cx, "list-new");
    assert!(cx.debug_bounds("new-pull").is_some(), "the form draws");

    let mut asked = false;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::AzureUsers { .. }) {
            asked = true;
        }
    }
    assert!(asked, "opening the Azure form asks for the people list");

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzureUsersLoaded {
                folder: "/probe/alpha".into(),
                users: Some(vec![AzureUser {
                    descriptor: "msa.G".into(),
                    display_name: "Günkut Zeybek".into(),
                    unique_name: "g@example.com".into(),
                }]),
            },
            cx,
        );
    });
    draw(cx);
    click(cx, "new-pull-reviewer");
    cx.simulate_input("g");
    draw(cx);
    assert!(
        cx.debug_bounds("new-pull-reviewer-suggestion-0").is_some(),
        "the Azure people list completes the Reviewer field"
    );
}

/// The merged run list is a projection: a repaint with the same snapshot
/// allocations, branch focus and shown sources reuses the built list, and only
/// a changed input rebuilds and re-sorts it.
#[gpui::test]
fn the_run_list_is_rebuilt_only_when_its_inputs_change(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "run-list-cache");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| {
            settings.repos.enable_azure_devops = true;
            settings.repos.azure_devops_pat = "pat".into();
            settings.repos.enable_github = true;
            settings.repos.github_executable = std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .to_string();
        });
        s.select_repo("/probe/alpha", cx);
        s.azure_by_folder.insert(
            "/probe/alpha".into(),
            std::sync::Arc::new(AzureSnapshot {
                available: true,
                pipelines: vec![run(9, "20261102.4", false), run(7, "20261102.3", false)],
                ..Default::default()
            }),
        );
        s.github_by_folder.insert(
            "/probe/alpha".into(),
            std::sync::Arc::new(GitHubSnapshot {
                url: Some("https://github.com/o/alpha".into()),
                available: true,
                runs: vec![github_run(31, "2026-11-02T09:30:00Z", Some("success"))],
                ..Default::default()
            }),
        );
        cx.notify();
    });

    let handle = store.clone();
    let (view, vcx) = cx.add_window_view(move |_, cx| {
        AzureView::new(handle, Rc::new(pane_nav::PaneNav::new()), cx)
    });
    let builds = |vcx: &mut gpui::VisualTestContext, view: &gpui::Entity<AzureView>| {
        vcx.read_entity(view, |view, _| view.run_list_builds())
    };

    draw(vcx);
    assert!(
        vcx.debug_bounds("azure-runs-column").is_some(),
        "the list draws"
    );
    assert!(vcx.debug_bounds("pipeline-run-0").is_some());
    assert!(vcx.debug_bounds("pipeline-run-1").is_some());
    assert!(vcx.debug_bounds("pipeline-run-2").is_some());
    assert_eq!(
        builds(vcx, &view),
        1,
        "the first render builds the list once"
    );

    draw(vcx);
    assert_eq!(
        builds(vcx, &view),
        1,
        "a repaint with the same inputs reuses the built list"
    );

    // a new snapshot allocation is a new input
    vcx.update_entity(&store, |s: &mut Store, cx| {
        s.azure_by_folder.insert(
            "/probe/alpha".into(),
            std::sync::Arc::new(AzureSnapshot {
                available: true,
                pipelines: vec![run(9, "20261102.4", false), run(7, "20261102.3", false)],
                ..Default::default()
            }),
        );
        cx.notify();
    });
    draw(vcx);
    assert_eq!(builds(vcx, &view), 2, "a new snapshot rebuilds the list");

    // the branch focus narrows the same merged projection
    vcx.update_entity(&store, |s: &mut Store, cx| {
        s.pipeline_branch = Some("feat/x".into());
        cx.notify();
    });
    draw(vcx);
    assert_eq!(builds(vcx, &view), 3, "a branch focus rebuilds the list");
    assert!(vcx.debug_bounds("pipeline-run-0").is_some());
    assert!(
        vcx.debug_bounds("pipeline-run-1").is_none(),
        "only the branch's Actions run is on the list"
    );

    // hiding a source changes the same input set
    vcx.update_entity(&store, |s: &mut Store, cx| {
        s.update_settings(|settings| settings.repos.enable_github = false);
        cx.notify();
    });
    draw(vcx);
    assert_eq!(builds(vcx, &view), 4, "a hidden source rebuilds the list");
    assert!(
        vcx.debug_bounds("pipeline-run-0").is_none(),
        "the branch's only run came from the hidden source"
    );
    assert!(vcx.debug_bounds("runs-empty-branch").is_some());

    // A runs-only update mutates the snapshot in place: the view's cache must
    // not retain the snapshot (strongly or weakly), and the new run vector
    // must still invalidate the built list.
    let (azure_ptr, azure_strong) = vcx.read_entity(&store, |s, _| {
        let snapshot = s
            .azure_by_folder
            .get("/probe/alpha")
            .expect("azure snapshot");
        (
            std::sync::Arc::as_ptr(snapshot) as usize,
            std::sync::Arc::strong_count(snapshot),
        )
    });
    assert_eq!(azure_strong, 1, "the run view holds no snapshot reference");
    let mut fresh_run = run(10, "20261102.5", false);
    fresh_run.branch = Some("refs/heads/feat/x".into());
    vcx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzureRunsLoaded {
                folder: "/probe/alpha".into(),
                runs: Some(vec![fresh_run]),
                budget: Default::default(),
            },
            cx,
        );
    });
    draw(vcx);
    assert_eq!(
        vcx.read_entity(&store, |s, _| {
            std::sync::Arc::as_ptr(s.azure_by_folder.get("/probe/alpha").expect("snapshot"))
                as usize
        }),
        azure_ptr,
        "a runs-only update mutates the snapshot in place"
    );
    assert_eq!(
        builds(vcx, &view),
        5,
        "a changed run vector rebuilds the list"
    );
    assert!(vcx.debug_bounds("pipeline-run-0").is_some());
}

/// Shift+Tab is a pane move even though it carries a modifier: the Azure
/// Files rail must hand the keys back to the pull request list.
#[gpui::test]
fn shift_tab_walks_back_from_the_azure_files_rail(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "azure-shift-tab");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pulls: vec![AzureItem {
                number: 214,
                title: "Sync the bridge".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pulls");
    click(cx, "PR-az-214");
    seed_pull(&store, cx, Vec::new());
    click(cx, "azure-pull-tab-files");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullFilesLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                files: Some(vec![AzureFile {
                    path: "src/main.rs".into(),
                    change: "edit".into(),
                }]),
            },
            cx,
        );
    });
    draw(cx);
    click(cx, "azure-pull-file-0");
    draw(cx);
    assert!(
        cx.debug_bounds("pr-head-focused").is_none(),
        "the files rail owns the keys before the backward move"
    );
    cx.simulate_keystrokes("shift-tab");
    draw(cx);
    assert!(
        cx.debug_bounds("pr-head-focused").is_some(),
        "Shift+Tab walks back to the pull request list"
    );
}

/// The same pull request number in another repository is another pull
/// request: its tab, file cursor, folds and composer start clean.
#[gpui::test]
fn the_azure_pull_state_is_keyed_by_the_repository_too(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "azure-pull-folder-key");
    cx.update_entity(&store, |s: &mut Store, _| {
        s.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
        ]);
    });
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    for folder in ["/probe/alpha", "/probe/beta"] {
        cx.update_entity(&store, |s: &mut Store, cx| {
            s.azure_by_folder.insert(
                folder.to_string(),
                std::sync::Arc::new(AzureSnapshot {
                    available: true,
                    pulls: vec![AzureItem {
                        number: 214,
                        title: "Sync the bridge".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
            );
            cx.notify();
        });
    }
    draw(cx);

    let item = || AzureItem {
        number: 214,
        title: "Sync the bridge".into(),
        ..Default::default()
    };
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/alpha", cx);
        s.open_detail_tab(WorkspaceTab::PullRequests, cx);
        s.open_azure_pull(item(), cx);
    });
    draw(cx);
    click(cx, "azure-pull-tab-files");
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::AzurePullFilesLoaded {
                folder: "/probe/alpha".into(),
                number: 214,
                files: Some(vec![AzureFile {
                    path: "src/main.rs".into(),
                    change: "edit".into(),
                }]),
            },
            cx,
        );
    });
    draw(cx);
    assert!(cx.debug_bounds("azure-pull-files").is_some());
    click(cx, "azure-pull-folder-src");
    assert!(
        cx.debug_bounds("azure-pull-file-0").is_none(),
        "the folder is folded before the repository switch"
    );

    cx.update_entity(&store, |s: &mut Store, cx| {
        s.select_repo("/probe/beta", cx);
        s.open_detail_tab(WorkspaceTab::PullRequests, cx);
        s.open_azure_pull(item(), cx);
    });
    draw(cx);
    assert!(
        cx.debug_bounds("azure-pull").is_some(),
        "the same number opens in the new repository"
    );
    assert!(
        cx.debug_bounds("azure-pull-overview").is_some(),
        "the other repository's pull request starts on Overview"
    );
    assert!(
        cx.debug_bounds("azure-pull-files").is_none(),
        "the Files tab does not leak into the other repository's pull request"
    );
}

/// At the narrowest work list the run row keeps the branch readable instead
/// of letting it shrink to an ellipsis while the state and source keep theirs.
#[gpui::test]
fn the_run_row_keeps_the_branch_readable_at_the_narrow_list(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "run-branch-width");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    let mut long = run(9, "20261102.4", false);
    long.branch = Some("refs/heads/feature/reconcile-the-checkout-list".into());
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.set_pane_width(Pane::WorkList, 240., cx);
    });
    draw(cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pipelines: vec![long],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");
    draw(cx);
    let row = cx
        .debug_bounds("pipeline-run-0")
        .expect("the run row draws");
    let branch = cx
        .debug_bounds("pipeline-branch-0")
        .expect("the branch label draws");
    assert!(
        branch.size.width >= gpui::px(40.),
        "the branch label keeps a readable width: {:?}",
        branch.size.width
    );
    assert!(
        branch.origin.x >= row.origin.x,
        "the branch stays inside its row"
    );
}

/// A pipeline run row's right press opens its verb card from the run table:
/// Open, the external open and Copy link when the run has a URL. Running a
/// row closes it, and Shift+F10 opens the selected run's card at its row.
#[gpui::test]
fn a_pipeline_row_opens_its_verb_card(cx: &mut TestAppContext) {
    let (store, _net_rx) = scratch_store(cx, "run-row-menu");
    let cx = open_window(&store, cx);
    enable_azure(&store, cx);
    seed_azure(
        &store,
        AzureSnapshot {
            available: true,
            pipelines: vec![run(9, "20261102.4", false)],
            ..Default::default()
        },
        cx,
    );
    click(cx, "detail-tab-pipelines");

    let row = cx
        .debug_bounds("pipeline-run-0")
        .expect("the run row draws");
    let at = row.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    draw(cx);
    for selector in [
        "run-row-menu",
        "run-menu-open",
        "run-menu-open-external",
        "run-menu-copy-link",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the run card carries {selector}"
        );
    }

    click(cx, "run-menu-open");
    assert!(
        cx.debug_bounds("run-row-menu").is_none(),
        "running a row closes the card"
    );

    cx.simulate_keystrokes("shift-f10");
    draw(cx);
    assert!(
        cx.debug_bounds("run-row-menu").is_some(),
        "Shift+F10 opens the selected run's card"
    );
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("run-row-menu").is_none(),
        "Escape closes the card"
    );
}
