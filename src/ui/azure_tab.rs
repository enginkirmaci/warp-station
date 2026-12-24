//! The Pipelines tab: the design's workbench. A 320 run list — GitHub Actions
//! and Azure Pipelines interleaved, newest first, each row tagged with the
//! source it came from — a hairline, then the selected run: its state, branch
//! and commit, start, duration and trigger, one card per stage with its jobs
//! and each job's tasks under it (a pipeline without stages shows its jobs as
//! the cards), and the tail of its log. Below 900 px of pane the two take
//! turns and Back returns to the list.
//!
//! The run detail is source-neutral: the row is an `ActivityRun`, and each
//! source answers with the same `RunDetail` — a timeline for Azure, one
//! `gh run view` for Actions. The project's Azure pull requests and work items
//! live under the runs in the same column: they are the only entry to an Azure
//! item, and a pull request opens its own detail in the pane.

use crate::store::{Pane, Store};
use crate::theme;
use crate::ui::diff_controls;
use crate::ui::pull_request::{plural, source_tag};
use crate::ui::{A11y, icon, resize, status_spinner};
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Entity, FocusHandle, FontWeight, MouseButton, Pixels, Point, Rgba,
    ScrollHandle, SharedString, Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use warp_station_core::activity::{
    ActivityRun, ActivitySource, RunDetail, RunJob, RunStage, duration_between,
};
use warp_station_core::azure::AzureSnapshot;
use warp_station_core::github::GitHubSnapshot;
use warpui_kit_core::actions::ActionSpec;
use warpui_kit_core::{list_nav, pane_nav, shell};

/// The pane width under which the runs column and the run's detail stop
/// sharing the pane.
const STACKED_PANE: f32 = 900.;
/// The stage cards and the log keep the work detail's measure.
const BODY_WIDTH: f32 = 920.;
/// The log rows one excerpt draws; the tail is where a failure is.
const LOG_ROWS: usize = 120;
/// The work-list width under which a run row drops its source tag so the
/// branch label keeps a readable share of the meta line. The list head still
/// names the sources that answered.
const RUN_SOURCE_MIN_W: f32 = 360.;

pub struct AzureView {
    pub store: Entity<Store>,
    /// The run list's keyboard focus, its offset and the runs it stepped last
    /// frame, in list order.
    list_focus: FocusHandle,
    list_scroll: ScrollHandle,
    runs: Vec<ActivityRun>,
    /// The inputs `runs` was built from: a render reuses the merged, sorted
    /// list while these match instead of rebuilding it every frame.
    runs_key: Option<RunListKey>,
    /// How many times the merged run list has been built; the probes pin the
    /// per-render cache with it.
    run_list_builds: u64,
    /// The panes on screen this frame: the run column registers itself while
    /// it is drawn, and the detail's rails register from their own views.
    pane_nav: Rc<pane_nav::PaneNav>,
    /// The run whose right-click card is up, and where the pointer opened it.
    run_menu: Option<RunRowMenu>,
    /// Each drawn run row's bounds from the last prepaint, keyed by source and
    /// id, so a key-opened card hangs off its row.
    run_bounds: Rc<RefCell<HashMap<RunRowKey, Bounds<Pixels>>>>,
}

/// The run's identity in the list: its platform and the platform's id.
type RunRowKey = (u8, u64);

fn run_key(run: &ActivityRun) -> RunRowKey {
    (
        match run.source {
            ActivitySource::GitHub => 0,
            ActivitySource::Azure => 1,
        },
        run.id,
    )
}

/// One run's right-click card while it is open.
#[derive(Clone)]
struct RunRowMenu {
    run: ActivityRun,
    at: Point<Pixels>,
}

/// One run row's verbs, described once: the row, its right-click card and
/// the shortcut sheet read the same specs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunVerb {
    Open,
    OpenExternal,
    CopyLink,
}

impl RunVerb {
    pub(crate) fn verbs(run: &ActivityRun) -> Vec<Self> {
        let mut verbs = vec![Self::Open];
        if run.url.as_deref().is_some_and(|url| !url.is_empty()) {
            verbs.push(Self::OpenExternal);
            verbs.push(Self::CopyLink);
        }
        verbs
    }

    pub(crate) fn spec(self, run: &ActivityRun) -> ActionSpec {
        let title = format!("{} {}", run.name, run.label);
        let platform = match run.source {
            ActivitySource::GitHub => "GitHub",
            ActivitySource::Azure => "Azure DevOps",
        };
        match self {
            Self::Open => ActionSpec::new("run-menu-open", "Open run")
                .effect(format!("Open {title} — its stages and log"))
                .icon("icons/icon-play.svg"),
            Self::OpenExternal => {
                ActionSpec::new("run-menu-open-external", format!("Open on {platform}"))
                    .effect(format!("Open {title} on {platform} in the browser"))
                    .icon(match run.source {
                        ActivitySource::GitHub => "icons/icon-github.svg",
                        ActivitySource::Azure => "icons/icon-azure-devops.svg",
                    })
            }
            Self::CopyLink => ActionSpec::new("run-menu-copy-link", "Copy link")
                .effect(format!("Copy the link to {title}"))
                .icon("icons/icon-copy.svg"),
        }
    }

    pub(crate) fn run(self, store: &Entity<Store>, run: &ActivityRun, cx: &mut gpui::App) {
        match self {
            Self::Open => store.update(cx, |store, cx| store.open_run(run.clone(), cx)),
            Self::OpenExternal => {
                let Some(url) = run.url.as_deref().filter(|url| !url.is_empty()) else {
                    return;
                };
                if let Err(err) = warp_station_core::terminal::open_url(url) {
                    store.update(cx, |store, cx| {
                        store.notify_error(format!("open failed: {err}"));
                        cx.notify();
                    });
                }
            }
            Self::CopyLink => {
                if let Some(url) = run.url.clone().filter(|url| !url.is_empty()) {
                    crate::ui::overview::copy_with_toast(url, "Link copied", store, cx);
                }
            }
        }
    }
}

#[derive(Clone)]
struct RunListKey {
    folder: Option<String>,
    /// The run vectors' heap identity, not the snapshot allocation: keeping
    /// the snapshot alive (strongly or weakly) would make the store's
    /// runs-only `Arc::make_mut` clone the whole snapshot, and a runs update
    /// must still invalidate this list.
    azure_runs: Option<(usize, usize)>,
    github_runs: Option<(usize, usize)>,
    azure_available: bool,
    github_available: bool,
    branch: Option<String>,
    github_shown: bool,
    azure_shown: bool,
}

fn runs_identity<T>(runs: &[T]) -> (usize, usize) {
    (runs.as_ptr() as usize, runs.len())
}

impl AzureView {
    pub fn new(
        store: Entity<Store>,
        pane_nav: Rc<pane_nav::PaneNav>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            list_focus: cx.focus_handle(),
            list_scroll: ScrollHandle::default(),
            runs: Vec::new(),
            runs_key: None,
            run_list_builds: 0,
            pane_nav,
            run_menu: None,
            run_bounds: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    /// Rebuilds the merged run list only when one of its inputs changed: the
    /// selected folder, either platform's run vector, its availability, the
    /// branch focus, or which sources are shown.
    fn refresh_runs(
        &mut self,
        folder: Option<&str>,
        azure: Option<&Arc<AzureSnapshot>>,
        github: Option<&Arc<GitHubSnapshot>>,
        cx: &Context<Self>,
    ) {
        let store = self.store.read(cx);
        let branch = store.pipeline_branch.as_deref();
        let github_shown =
            folder.is_some_and(|folder| store.source_shown(folder, ActivitySource::GitHub));
        let azure_shown =
            folder.is_some_and(|folder| store.source_shown(folder, ActivitySource::Azure));
        let azure_runs = azure.map(|snapshot| runs_identity(&snapshot.pipelines));
        let github_runs = github.map(|snapshot| runs_identity(&snapshot.runs));
        let azure_available = azure.is_some_and(|snapshot| snapshot.available);
        let github_available = github.is_some_and(|snapshot| snapshot.available);
        let unchanged = self.runs_key.as_ref().is_some_and(|key| {
            key.folder.as_deref() == folder
                && key.branch.as_deref() == branch
                && key.github_shown == github_shown
                && key.azure_shown == azure_shown
                && key.azure_runs == azure_runs
                && key.github_runs == github_runs
                && key.azure_available == azure_available
                && key.github_available == github_available
        });
        if unchanged {
            return;
        }
        self.runs = folder.map_or_else(Vec::new, |folder| store.focused_runs(folder));
        self.runs_key = Some(RunListKey {
            folder: folder.map(str::to_string),
            azure_runs,
            github_runs,
            azure_available,
            github_available,
            branch: branch.map(str::to_string),
            github_shown,
            azure_shown,
        });
        self.run_list_builds += 1;
    }

    /// How many times the merged run list has been built, for the probes.
    pub fn run_list_builds(&self) -> u64 {
        self.run_list_builds
    }

    /// Whether the pane is too narrow for both columns.
    fn stacked(&self, cx: &Context<Self>) -> bool {
        self.store.read(cx).pane_width < STACKED_PANE
    }

    /// Escape: the selected run on a narrow pane. Returns whether it took the
    /// key.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.run_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.stacked(cx) && self.store.read(cx).open_run.is_some() {
            self.store.update(cx, |store, cx| store.close_run(cx));
            return true;
        }
        false
    }

    /// Whether a run's verb card is up, so the page's row keymap stays out.
    pub fn row_menu_open(&self) -> bool {
        self.run_menu.is_some()
    }

    /// Closes the run's card; returns whether one was up.
    pub fn dismiss_row_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.run_menu.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// A right press on a run row: where both columns show the run becomes
    /// the selection (the detail follows, as a left press does); a stacked
    /// pane stays on the list so the card it opens stays on screen.
    fn open_run_menu(
        &mut self,
        run: ActivityRun,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.stacked(cx) {
            self.store
                .update(cx, |store, cx| store.open_run(run.clone(), cx));
        }
        self.run_menu = Some(RunRowMenu { run, at });
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// The Menu key / `Shift+F10` on the focused run list: the selected run's
    /// card opens at its row.
    fn open_cursor_run_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(open) = self
            .store
            .read(cx)
            .open_run
            .as_ref()
            .map(|open| open.run.clone())
        else {
            return false;
        };
        let Some(run) = self
            .runs
            .iter()
            .find(|run| run.source == open.source && run.id == open.id)
            .cloned()
        else {
            return false;
        };
        let Some(at) = self
            .run_bounds
            .borrow()
            .get(&run_key(&run))
            .map(|bounds| bounds.origin)
        else {
            return false;
        };
        self.open_run_menu(run, at, window, cx);
        true
    }

    /// The run's verb card over the list: a header names the run, then the
    /// table's verbs. Running a row, a press outside or Escape closes it.
    fn render_run_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.run_menu.clone()?;
        let run = menu.run.clone();
        let still_there = self
            .runs
            .iter()
            .any(|row| row.source == run.source && row.id == run.id);
        if !still_there {
            self.run_menu = None;
            return None;
        }
        let mut card = crate::ui::pull_request::menu_shell("run-row-menu");
        card = card.child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(format!("{} {}", run.name, run.label)),
        );
        for verb in RunVerb::verbs(&run) {
            let spec = verb.spec(&run);
            let store = self.store.clone();
            let view = cx.entity();
            let run = run.clone();
            let id = spec.id;
            card = card.child(spec.menu_row(id, theme::font_control(), move |_, _, cx| {
                verb.run(&store, &run, cx);
                view.update(cx, |this, cx| {
                    this.dismiss_row_menu(cx);
                });
            }));
        }
        let close = {
            let view = cx.entity();
            move |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                view.update(cx, |this, cx| {
                    this.dismiss_row_menu(cx);
                });
            }
        };
        let catcher = div()
            .id("run-row-menu-catcher")
            .debug_selector(|| "run-row-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, close.clone())
            .on_mouse_down(MouseButton::Right, close)
            .child(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(menu.at)
                    .offset(gpui::point(px(6.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }
}

impl Render for AzureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let folder = self.store.read(cx).selected_repo.clone();
        let azure = folder
            .as_ref()
            .and_then(|f| self.store.read(cx).azure_by_folder.get(f).cloned());
        let github = folder
            .as_ref()
            .and_then(|f| self.store.read(cx).github_by_folder.get(f).cloned());
        let (azure_enabled, github_enabled) = self.store.read(cx).settings_with(|settings| {
            (
                settings.repos.enable_azure_devops,
                settings.repos.enable_github,
            )
        });
        // A probe that settles without an answer is not the same as a
        // repository without a remote: a bad PAT or a logged-out gh must be
        // named, so the empty state says which one to check.
        let (azure_remote, github_remote) = folder
            .as_deref()
            .map(|folder| {
                let azure_remote = self.store.read(cx).settings_with(|settings| {
                    warp_station_core::azure::remote_for(
                        std::path::Path::new(folder),
                        &settings.repos.azure_devops_url,
                    )
                    .is_some()
                });
                let github_remote = self
                    .store
                    .read(cx)
                    .selected_entry()
                    .is_some_and(|repo| repo.github_web_url.is_some());
                (azure_remote, github_remote)
            })
            .unwrap_or((false, false));
        let azure_ok = azure.as_ref().is_some_and(|snapshot| snapshot.available);
        let github_ok = github.as_ref().is_some_and(|snapshot| snapshot.available);
        if !azure_ok && !github_ok {
            return empty_state(if azure.is_none() && github.is_none() {
                // no source has answered yet: an enabled one is still on its
                // way, and a disabled pair has nothing to wait for
                if azure_enabled || github_enabled {
                    "No activity loaded yet — the pass fills after the scan settles.".into()
                } else {
                    "GitHub and Azure DevOps are both turned off — turn one on in Settings to see its runs."
                        .into()
                }
            } else {
                unavailable_note(
                    azure_enabled && azure_remote,
                    github_enabled && github_remote,
                )
            });
        }

        // one list, both sources, newest first; a merged pull request's branch
        // focus narrows the same assembly rather than a second one
        self.refresh_runs(folder.as_deref(), azure.as_ref(), github.as_ref(), cx);
        let runs = &self.runs;
        let toolbar = self.render_toolbar(runs.first(), cx);
        let body = self.render_workbench(
            runs,
            azure.as_deref().filter(|snapshot| snapshot.available),
            github_ok,
            window,
            cx,
        );
        let menu = self.render_run_menu(cx);
        div()
            .debug_selector(|| "azure-tab".into())
            .relative()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(body)
            .children(menu)
            .into_any_element()
    }
}

impl AzureView {
    /// The latest run's state of either source, where the other tabs put their
    /// toolbar. The refresh itself lives once in the head above every tab.
    fn render_toolbar(&self, latest: Option<&ActivityRun>, cx: &mut Context<Self>) -> AnyElement {
        let focus = self.store.read(cx).pipeline_branch.clone();
        let waiting = self.store.read(cx).pipeline_watch_active();
        let (glyph, color, word, busy) = match latest {
            None if focus.is_some() && waiting => (
                "icons/icon-spinner.svg",
                theme::BEHIND,
                format!(
                    "Waiting for a run on {}",
                    focus.as_deref().unwrap_or_default()
                ),
                true,
            ),
            None if focus.is_some() => (
                "icons/icon-clock.svg",
                theme::text_muted(),
                "No runs on this branch yet".to_string(),
                false,
            ),
            None => (
                "icons/icon-clock.svg",
                theme::text_muted(),
                "No runs yet".to_string(),
                false,
            ),
            Some(run) if run.is_running() => (
                "icons/icon-spinner.svg",
                theme::BEHIND,
                "Latest run in progress".to_string(),
                true,
            ),
            Some(run) if run.is_failed() => (
                "icons/icon-close.svg",
                theme::DANGER,
                "Latest run failed".to_string(),
                false,
            ),
            Some(run) if run.is_succeeded() => (
                "icons/icon-check.svg",
                theme::SUCCESS_BRIGHT,
                "Latest run succeeded".to_string(),
                false,
            ),
            Some(_) => (
                "icons/icon-clock.svg",
                theme::text_muted(),
                "Latest run queued".to_string(),
                false,
            ),
        };
        let source = latest.map(|run| run.source);
        let busy_label = if latest.is_none() && waiting {
            word.clone()
        } else {
            "Latest run in progress".to_string()
        };
        let latest = div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(theme::font_body()))
            .text_color(theme::text_dim())
            .child(if busy {
                div()
                    .id("azure-latest-status")
                    .role(gpui::Role::Status)
                    .aria_label(busy_label.clone())
                    .tooltip(crate::ui::tooltip_text(busy_label))
                    .flex()
                    .items_center()
                    .child(status_spinner(
                        "azure-latest-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_small()),
                        color,
                    ))
                    .into_any_element()
            } else {
                icon(glyph, px(theme::icon_small()), color).into_any_element()
            })
            .child(
                div()
                    .text_color(color)
                    .font_weight(FontWeight::MEDIUM)
                    .child(word),
            );

        div()
            .flex_shrink_0()
            .h(px(52.))
            .px(px(shell::DETAIL_PADDING))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme::hairline())
            .child(latest)
            .child(div().flex_1())
            .when_some(focus, |bar, branch| {
                let store = self.store.clone();
                let label = format!("on {branch}");
                bar.child(
                    div()
                        .id("pipelines-branch")
                        .debug_selector(|| "pipelines-branch".into())
                        .a11y_button(format!("Clear the branch focus: {branch}"))
                        .cursor_pointer()
                        .h(px(shell::CONTROL_HEIGHT))
                        .px_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .bg(theme::panel())
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_dim())
                        .hover(|s| s.bg(theme::raised()))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            store.update(cx, |store, cx| store.clear_pipeline_branch(cx));
                        }))
                        .child(icon(
                            "icons/icon-source-branch.svg",
                            px(theme::icon_tiny()),
                            theme::BRANCH,
                        ))
                        .child(label)
                        .child(icon(
                            "icons/icon-close.svg",
                            px(theme::icon_tiny()),
                            theme::text_muted(),
                        )),
                )
            })
            .children(source.map(|source| source_tag(source.label())))
            .into_any_element()
    }

    fn render_workbench(
        &self,
        runs: &[ActivityRun],
        azure: Option<&AzureSnapshot>,
        github_ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane_width = self.store.read(cx).pane_width;
        let stacked = pane_width < STACKED_PANE;
        // the run list's own width, dragged on its right edge
        let work_list = self.store.read(cx).pane_width(Pane::WorkList);
        let focus = self.store.read(cx).pipeline_branch.clone();
        let waiting = self.store.read(cx).pipeline_watch_active();
        // the first run is the selection where both columns show; the pane
        // never opens on an empty detail
        let has_open = self.store.read(cx).open_run.is_some();
        // a branch focus waiting for the merge-triggered run must not select an
        // older run on the same branch just because it is first
        let watching = self.store.read(cx).pipeline_watch_active();
        if !stacked && !has_open && !runs.is_empty() && !watching {
            let first = runs[0].clone();
            self.store.update(cx, |store, cx| store.open_run(first, cx));
        }
        let selected = self
            .store
            .read(cx)
            .open_run
            .as_ref()
            .map(|open| (open.run.source, open.run.id));
        let store = self.store.clone();
        let this = cx.entity();

        let mut rows = div().flex().flex_col();
        for (ix, run) in runs.iter().enumerate() {
            let show_source = work_list >= shell::scaled(RUN_SOURCE_MIN_W);
            rows = rows.child(self.render_run_row(
                ix,
                run,
                selected == Some((run.source, run.id)),
                &store,
                &this,
                show_source,
                cx,
            ));
        }
        if runs.is_empty() {
            rows = rows.child(match focus.as_deref() {
                Some(branch) => focused_empty_note(branch, waiting),
                None => no_runs_note(azure.is_some(), github_ok),
            });
        }
        let mut sources: Vec<&'static str> = Vec::new();
        if azure.is_some_and(|snapshot| !snapshot.pipelines.is_empty()) {
            sources.push(ActivitySource::Azure.label());
        }
        if github_ok {
            sources.push(ActivitySource::GitHub.label());
        }
        let focused = self.list_focus.is_focused(window);
        // a stacked pane showing the open run hides the list behind the
        // detail, so it is not a `←`/`→` stop then
        if !stacked || selected.is_none() {
            self.pane_nav.register(&self.list_focus);
        }
        let list = div()
            .id("azure-runs-column")
            .debug_selector(|| "azure-runs-column".into())
            .relative()
            .w(px(work_list))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::hairline())
            .bg(theme::surface())
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if this.handle_runs_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.list_focus.is_focused(window) {
                        window.focus(&this.list_focus, cx);
                    }
                }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(40.))
                    .px_4()
                    .border_b_1()
                    .border_color(if focused {
                        gpui::Hsla::from(theme::accent())
                    } else {
                        gpui::Hsla::from(theme::hairline())
                    })
                    .text_size(px(theme::font_meta()))
                    .text_color(if focused {
                        theme::text()
                    } else {
                        theme::text_dim()
                    })
                    .child(match (focus.as_deref(), runs.is_empty()) {
                        (Some(branch), true) => format!("No runs on {branch}"),
                        (Some(branch), false) => format!("{} on {branch}", runs.len()),
                        (None, true) => "No runs".to_string(),
                        (None, false) => format!("Recent {}", runs.len()),
                    })
                    .child(div().flex_1())
                    .children(sources.into_iter().map(source_tag)),
            )
            .child(
                div()
                    .id("azure-list")
                    .debug_selector(|| "azure-list".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .child(rows),
            )
            .children((!stacked).then(|| resize::handle(Pane::WorkList)));
        let detail = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.run_detail(window, cx));

        if stacked {
            if selected.is_some() {
                div()
                    .size_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(detail)
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(list)
                    .into_any_element()
            }
        } else {
            resize::row(
                &self.store,
                Pane::WorkList,
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(list)
                    .child(detail),
            )
            .into_any_element()
        }
    }

    /// The run list's keys: a pane move first, then the run cursor.
    fn handle_runs_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.run_menu.is_some() {
            if event.keystroke.key == "escape" {
                self.dismiss_row_menu(cx);
                cx.stop_propagation();
                return true;
            }
            return false;
        }
        // the ctx-menu key opens the selected run's card; Shift counts as a
        // modified key below, so it is answered first
        if list_nav::list_key(event) == Some(list_nav::ListKey::Menu)
            && self.open_cursor_run_menu(window, cx)
        {
            cx.stop_propagation();
            return true;
        }
        if let Some(dir) = pane_nav::direction(event) {
            return self.pane_nav.move_from(&self.list_focus, dir, window, cx);
        }
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let Some(key) = list_nav::list_key(event) else {
            return false;
        };
        if !key.moves() {
            return false;
        }
        let current = self.store.read(cx).open_run.as_ref().and_then(|open| {
            self.runs
                .iter()
                .position(|run| run.source == open.run.source && run.id == open.run.id)
        });
        let Some(next) = list_nav::step(current, self.runs.len(), key, list_nav::DEFAULT_PAGE)
        else {
            return false;
        };
        let run = self.runs[next].clone();
        self.store.update(cx, |store, cx| store.open_run(run, cx));
        self.list_scroll.scroll_to_item(next);
        true
    }

    /// One run row: state glyph, workflow or pipeline name and run number,
    /// branch and state word, then its age and the source it came from.
    #[expect(
        clippy::too_many_arguments,
        reason = "the row needs its index, run, cursor, stacked state and context"
    )]
    fn render_run_row(
        &self,
        ix: usize,
        run: &ActivityRun,
        selected: bool,
        store: &Entity<Store>,
        _this: &Entity<Self>,
        show_source: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (glyph, color) = run_glyph(run);
        let branch = run.display_branch();
        let menu_run = run.clone();
        let row_key = run_key(run);
        let row_bounds = self.run_bounds.clone();
        let age = run
            .at
            .as_deref()
            .and_then(warp_station_core::rel_time::format_rfc3339);
        let row_run = run.clone();
        let target = store.clone();
        let selector = format!("pipeline-run-{ix}");
        let title = format!("{} {}", run.name, run.label);
        div()
            .border_t_1()
            .border_color(theme::row_line())
            .child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_button(title.clone())
                    .tooltip(crate::ui::tooltip_text(title.clone()))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .min_h(px(58.))
                    .pl(px(13.))
                    .pr_2p5()
                    .py_2()
                    .border_l(px(3.))
                    .border_color(if selected {
                        gpui::Hsla::from(theme::accent())
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |d| d.bg(theme::raised()))
                    .when_run_tint(run.is_failed())
                    .hover(|d| d.bg(theme::panel()))
                    .on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.open_run(row_run.clone(), cx));
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_run_menu(menu_run.clone(), event.position, window, cx);
                        }),
                    )
                    .on_prepaint(move |bounds: Bounds<Pixels>, _, _| {
                        row_bounds.borrow_mut().insert(row_key, bounds);
                    })
                    .child(run_glyph_element(
                        &format!("pipeline-{ix}"),
                        &title,
                        glyph,
                        color,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(theme::font_name()))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(theme::font_meta()))
                                    .text_color(theme::text_muted())
                                    .when_some(branch, |d, branch| {
                                        d.child(div().flex_shrink_0().child(icon(
                                            "icons/icon-source-branch.svg",
                                            px(theme::icon_tiny()),
                                            theme::BRANCH,
                                        )))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "pipeline-branch-{ix}"
                                                )))
                                                .debug_selector({
                                                    let selector = format!("pipeline-branch-{ix}");
                                                    move || selector.clone()
                                                })
                                                // the branch keeps a readable floor and
                                                // absorbs what the row has left, instead
                                                // of being the one item that collapses
                                                .min_w(px(48.))
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .font_family(gpui::SharedString::from(
                                                    theme::code_font(),
                                                ))
                                                .text_size(px(theme::font_mono_meta()))
                                                .text_color(theme::text_dim())
                                                .child(branch),
                                        )
                                        .child(div().flex_shrink_0().child("·"))
                                    })
                                    .child(div().flex_shrink_0().child(run.state_word()))
                                    .when(show_source, |d| {
                                        d.child(div().flex_shrink_0().child("·"))
                                            .child(source_tag(run.source.label()))
                                    }),
                            ),
                    )
                    .children(age.map(|age| {
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_muted())
                            .child(age)
                    })),
            )
            .into_any_element()
    }

    /// The selected run's detail, or the empty state that says how to pick one.
    fn run_detail(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(open) = store.open_run.as_ref() else {
            return diff_controls::state(if self.stacked(cx) {
                "Select a run"
            } else {
                "Select a run from the list"
            });
        };
        let detail = open.detail.as_ref();
        // the detail's own call is fresher than the row's snapshot, and for
        // Actions it is the only place the commit and the trigger exist
        let run = effective(&open.run, detail);

        let mut title_row = div().flex().flex_row().flex_wrap().items_center().gap_2();
        if self.stacked(cx) {
            let store = self.store.clone();
            title_row = title_row.child(
                div()
                    .id("run-back")
                    .debug_selector(|| "run-back".into())
                    .a11y_button("Back to the runs")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(shell::CONTROL_HEIGHT))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(theme::raised()))
                    .on_click(move |_, _, cx| {
                        store.update(cx, |store, cx| {
                            store.close_run(cx);
                        });
                    })
                    .child(icon(
                        "icons/icon-arrow-left.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            );
        }
        title_row = title_row
            .child(
                div()
                    .min_w(px(220.))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(theme::font_screen_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(format!("{} {}", run.name, run.label)),
            )
            .child(state_pill(&run));
        let url = run.url.clone().unwrap_or_default();
        if !url.is_empty() {
            title_row = title_row.child(crate::ui::primary_button_icon(
                "run-open",
                "Open run",
                "icons/icon-azure-devops.svg",
                true,
                move |_, _, _| {
                    let _ = warp_station_core::terminal::open_url(&url);
                },
            ));
        }

        let branch = run.display_branch();
        let sub = div()
            .mt_2()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(14.))
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_dim())
            .when_some(branch, |d, branch| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(icon(
                            "icons/icon-source-branch.svg",
                            px(theme::icon_tiny()),
                            theme::BRANCH,
                        ))
                        .child(
                            div()
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_mono_meta()))
                                .text_color(theme::text_dim())
                                .child(branch),
                        ),
                )
            })
            .children(run.short_sha().map(|sha| {
                div()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child(sha)
            }))
            .child(source_tag(run.source.label()));

        let head = div()
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .pt_4()
            .pb(px(14.))
            .border_b_1()
            .border_color(theme::hairline())
            .flex()
            .flex_col()
            .child(title_row)
            .child(sub);

        let following = store.following_run(run.source, run.id);
        let strip = run_strip(&run, following);

        let body = div()
            .id("run-body")
            .debug_selector(|| "run-body".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(shell::DETAIL_PADDING))
            .child(
                div()
                    .max_w(px(BODY_WIDTH))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(match (detail, open.failed) {
                        (Some(detail), _) => stages_body(detail, run.source),
                        (None, true) => empty_note(
                            "Could not read the run",
                            "The source did not answer with its jobs.",
                        ),
                        (None, false) => diff_controls::state("Reading the run…"),
                    })
                    .children(detail.map(|detail| log_card(&detail.log, run.source))),
            );

        div()
            .debug_selector(|| "run-detail".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(head)
            .child(strip)
            .child(body)
            .into_any_element()
    }
}

/// The row with the detail's fresher facts laid over it: the commit, the
/// trigger and the times only the detail's own call carries.
fn effective(run: &ActivityRun, detail: Option<&RunDetail>) -> ActivityRun {
    let mut run = run.clone();
    if let Some(detail) = detail {
        run.sha = detail.sha.clone().or(run.sha);
        run.trigger = detail.trigger.clone().or(run.trigger);
        run.start = detail.start.clone().or(run.start);
        run.finish = detail.finish.clone().or(run.finish);
    }
    run
}

/// A repository with no runs, in both sources' words: which one answered is
/// part of the message, so an unconnected source is never read as "nothing
/// ran".
fn no_runs_note(azure: bool, github: bool) -> AnyElement {
    let detail = match (azure, github) {
        (true, true) => "GitHub and Azure DevOps both answered with no runs.",
        (true, false) => "Azure DevOps answered; GitHub is not connected here.",
        (false, true) => "GitHub answered; Azure DevOps is not connected here.",
        (false, false) => "Neither source is connected here.",
    };
    div()
        .debug_selector(|| "runs-empty".into())
        .px_4()
        .py_3()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(theme::font_body()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_dim())
                .child("Nothing has run yet."),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(detail),
        )
        .into_any_element()
}

/// A branch focus with no row yet: the merge landed, the run it starts is not
/// in the list. Waiting is the normal state for the first seconds, not an
/// error; after the wait expires the note says how to get the whole list back.
fn focused_empty_note(branch: &str, waiting: bool) -> AnyElement {
    div()
        .debug_selector(|| "runs-empty-branch".into())
        .px_4()
        .py_3()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(theme::font_body()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_dim())
                .child(if waiting {
                    "Waiting for a run".to_string()
                } else {
                    "No run on this branch yet".to_string()
                }),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(if waiting {
                    format!("The pipeline this merge started has not appeared on {branch} yet.")
                } else {
                    format!("Nothing has run on {branch}. Clear the focus to see every branch.")
                }),
        )
        .into_any_element()
}

/// The run's state glyph and its ink.
fn run_glyph(run: &ActivityRun) -> (&'static str, Rgba) {
    if run.is_running() {
        ("icons/icon-spinner.svg", theme::BEHIND)
    } else if run.is_failed() {
        ("icons/icon-close.svg", theme::DANGER)
    } else if run.is_succeeded() {
        ("icons/icon-check.svg", theme::SUCCESS_BRIGHT)
    } else {
        ("icons/icon-clock.svg", theme::text_muted())
    }
}

/// A run row's state glyph. A running one spins inside a `Status` node that
/// names it, as the step row does: motion alone is not a label, and a bare
/// spinner left assistive tech with nothing to read.
fn run_glyph_element(id: &str, name: &str, glyph: &'static str, color: Rgba) -> AnyElement {
    if glyph == "icons/icon-spinner.svg" {
        return div()
            .id(SharedString::from(format!("{id}-status")))
            .role(gpui::Role::Status)
            .aria_label(format!("Running {name}"))
            .tooltip(crate::ui::tooltip_text(format!("Running {name}")))
            .flex()
            .items_center()
            .child(status_spinner(
                SharedString::from(format!("{id}-spinner")),
                "icons/icon-spinner.svg",
                px(theme::icon_medium()),
                color,
            ))
            .into_any_element();
    }
    icon(glyph, px(theme::icon_medium()), color).into_any_element()
}

/// The 44 status strip: the state, when it started, how long it took, what
/// started it, and whether the pane is following it — the facts the head has
/// no room for.
fn run_strip(run: &ActivityRun, following: bool) -> AnyElement {
    let (glyph, color) = run_glyph(run);
    let mut facts = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_color(color)
                .child(if run.is_running() {
                    div()
                        .id("run-strip-status")
                        .role(gpui::Role::Status)
                        .aria_label("Run in progress")
                        .tooltip(crate::ui::tooltip_text("Run in progress"))
                        .flex()
                        .items_center()
                        .child(status_spinner(
                            "run-strip-spinner",
                            "icons/icon-spinner.svg",
                            px(theme::icon_tiny()),
                            color,
                        ))
                        .into_any_element()
                } else {
                    icon(glyph, px(theme::icon_tiny()), color).into_any_element()
                })
                .child(run.state_word()),
        );
    if let Some(started) = run
        .start
        .as_deref()
        .and_then(warp_station_core::rel_time::format_rfc3339)
    {
        facts = facts.child(format!("Started {started}"));
    }
    if let Some(duration) = duration_between(run.start.as_deref(), run.finish.as_deref()) {
        facts = facts.child(format!("Duration {duration}"));
    }
    if let Some(trigger) = run.trigger_word() {
        facts = facts.child(format!("Trigger {trigger}"));
    }
    if following {
        // the word says why the cards move on their own; the spinner above is
        // the run's, so this one stays a fact
        facts = facts.child(
            div()
                .id("run-following")
                .debug_selector(|| "run-following".into())
                .role(gpui::Role::Status)
                .aria_label("Following this run")
                .text_color(theme::text_muted())
                .child("Following"),
        );
    }
    div()
        .debug_selector(|| "run-status".into())
        .flex_shrink_0()
        .min_h(px(44.))
        .py(px(6.))
        .px(px(shell::DETAIL_PADDING))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(16.))
        .bg(theme::surface())
        .border_b_1()
        .border_color(theme::hairline())
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_dim())
        .child(facts)
        .child(div().flex_1())
        .child(source_tag(run.source.label()))
        .into_any_element()
}

fn state_pill(run: &ActivityRun) -> AnyElement {
    let (glyph, color) = run_glyph(run);
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .h(px(24.))
        .px_2()
        .rounded_full()
        .bg(theme::tint(color))
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(if run.is_running() {
            status_spinner(
                SharedString::from(format!(
                    "run-state-spinner-{}-{}",
                    run.source.label(),
                    run.id
                )),
                "icons/icon-spinner.svg",
                px(theme::icon_tiny()),
                color,
            )
        } else {
            icon(glyph, px(theme::icon_tiny()), color).into_any_element()
        })
        .child(run.state_word())
        .into_any_element()
}

/// One card per stage, its jobs under it. A failed job takes the removed-line
/// tint, a running one a spinner, a queued or skipped one a clock.
fn stages_body(detail: &RunDetail, source: ActivitySource) -> AnyElement {
    if detail.stages.is_empty() {
        return empty_note(
            "No stages reported",
            match source {
                ActivitySource::Azure => "Azure DevOps answered with an empty timeline.",
                ActivitySource::GitHub => "GitHub answered with no jobs for this run.",
            },
        );
    }
    let mut column = div().flex().flex_col().gap_4();
    for (ix, stage) in detail.stages.iter().enumerate() {
        column = column.child(stage_card(ix, stage));
    }
    column.into_any_element()
}

fn stage_card(ix: usize, stage: &RunStage) -> AnyElement {
    let failed = stage.failed();
    let running = stage.jobs.iter().any(|job| job.is_running());
    let (glyph, color) = if failed > 0 {
        ("icons/icon-close.svg", theme::DANGER)
    } else if running {
        ("icons/icon-spinner.svg", theme::BEHIND)
    } else if !stage.jobs.is_empty() && stage.done() == stage.jobs.len() {
        ("icons/icon-check.svg", theme::SUCCESS_BRIGHT)
    } else {
        ("icons/icon-clock.svg", theme::text_muted())
    };
    let mut card = div()
        .debug_selector(move || format!("run-stage-{ix}"))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(44.))
                .px_4()
                .child(if glyph == "icons/icon-spinner.svg" {
                    div()
                        .id(SharedString::from(format!("run-stage-status-{ix}")))
                        .role(gpui::Role::Status)
                        .aria_label(format!("Running stage {}", stage.name))
                        .tooltip(crate::ui::tooltip_text(format!(
                            "Running stage {}",
                            stage.name
                        )))
                        .flex()
                        .items_center()
                        .child(status_spinner(
                            SharedString::from(format!("run-stage-spin-{ix}")),
                            "icons/icon-spinner.svg",
                            px(theme::icon_small()),
                            color,
                        ))
                        .into_any_element()
                } else {
                    icon(glyph, px(theme::icon_small()), color).into_any_element()
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(theme::font_name()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(stage.name.clone()),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(format!(
                            "{}/{} job{}",
                            stage.done(),
                            stage.jobs.len(),
                            plural(stage.jobs.len())
                        )),
                ),
        );
    for (job_ix, job) in stage.jobs.iter().enumerate() {
        card = card.child(job_row(ix, job_ix, job));
        for (step_ix, step) in job.steps.iter().enumerate() {
            card = card.child(step_row(ix, job_ix, step_ix, step));
        }
    }
    card.into_any_element()
}

/// One task under its job: indented, a size down, so the job stays the row and
/// the steps read as what is inside it.
fn step_row(stage_ix: usize, job_ix: usize, step_ix: usize, step: &RunJob) -> AnyElement {
    let (glyph, color) = if step.is_failed() {
        ("icons/icon-close.svg", theme::DANGER)
    } else if step.is_running() {
        ("icons/icon-spinner.svg", theme::BEHIND)
    } else if step.is_done() {
        ("icons/icon-check.svg", theme::SUCCESS_BRIGHT)
    } else {
        ("icons/icon-clock.svg", theme::text_muted())
    };
    let time = step.duration().unwrap_or_default();
    let selector = format!("run-step-{stage_ix}-{job_ix}-{step_ix}");
    let spinner_id = selector.clone();
    let status_id = format!("{selector}-status");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .min_h(px(30.))
        .pl(px(46.))
        .pr_4()
        .flex()
        .items_center()
        .gap_2p5()
        .text_size(px(theme::font_meta()))
        .text_color(if step.is_failed() {
            theme::DANGER
        } else {
            theme::text_dim()
        })
        .child(if glyph == "icons/icon-spinner.svg" {
            div()
                .id(SharedString::from(status_id))
                .role(gpui::Role::Status)
                .aria_label(format!("Running step {}", step.name))
                .tooltip(crate::ui::tooltip_text(format!(
                    "Running step {}",
                    step.name
                )))
                .flex()
                .items_center()
                .child(status_spinner(
                    SharedString::from(spinner_id),
                    "icons/icon-spinner.svg",
                    px(theme::icon_tiny()),
                    color,
                ))
                .into_any_element()
        } else {
            icon(glyph, px(theme::icon_tiny()), color).into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(step.name.clone()),
        )
        .when(!time.is_empty(), |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child(time),
            )
        })
        .into_any_element()
}

fn job_row(stage_ix: usize, job_ix: usize, job: &RunJob) -> AnyElement {
    let (glyph, color) = if job.is_failed() {
        ("icons/icon-close.svg", theme::DANGER)
    } else if job.is_running() {
        ("icons/icon-spinner.svg", theme::BEHIND)
    } else if job.is_done() {
        ("icons/icon-check.svg", theme::SUCCESS_BRIGHT)
    } else {
        ("icons/icon-clock.svg", theme::text_muted())
    };
    let time = job.duration().unwrap_or_default();
    let selector = format!("run-job-{stage_ix}-{job_ix}");
    let spinner_id = selector.clone();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .a11y_button(job.name.clone())
        .tooltip(crate::ui::tooltip_text(job.name.clone()))
        .min_h(px(40.))
        .px_4()
        .flex()
        .items_center()
        .gap_2p5()
        .border_t_1()
        .border_color(theme::row_line())
        .when(job.is_failed(), |d| d.bg(theme::DIFF_DEL_BG))
        .text_size(px(theme::font_body()))
        .text_color(theme::text())
        .child(if glyph == "icons/icon-spinner.svg" {
            status_spinner(
                SharedString::from(spinner_id),
                "icons/icon-spinner.svg",
                px(theme::icon_small()),
                color,
            )
            .into_any_element()
        } else {
            icon(glyph, px(theme::icon_small()), color).into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(job.name.clone()),
        )
        .when(!time.is_empty(), |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child(time),
            )
        })
        .into_any_element()
}

/// The run's closing log, tinted where it says something went wrong.
fn log_card(log: &str, source: ActivitySource) -> AnyElement {
    let card = div()
        .debug_selector(|| "run-log".into())
        .rounded(px(8.))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(44.))
                .px_4()
                .border_b_1()
                .border_color(theme::row_line())
                .child(
                    div()
                        .flex_1()
                        .text_size(px(theme::font_name()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child("Log"),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(source.label()),
                ),
        );
    if log.trim().is_empty() {
        return card
            .child(
                div()
                    .px_4()
                    .py_3()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child("No log for this run"),
            )
            .into_any_element();
    }
    let mut lines = div()
        .id("run-log-lines")
        .debug_selector(|| "run-log-lines".into())
        .max_h(px(320.))
        .overflow_y_scroll()
        .p_3()
        .flex()
        .flex_col()
        .bg(theme::well())
        .font_family(theme::code_font())
        .text_size(px(theme::font_mono_meta()));
    if log.trim().is_empty() {
        // a run with nothing to report: an Azure build without log entries,
        // or an Actions run whose steps all passed
        lines = lines.child(
            div()
                .text_color(theme::text_muted())
                .child("Nothing logged for this run"),
        );
    }
    for line in log
        .lines()
        .rev()
        .take(LOG_ROWS)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let color = log_line_color(line);
        lines = lines.child(div().whitespace_nowrap().text_color(color).child(
            if line.is_empty() {
                " ".to_string()
            } else {
                line.to_string()
            },
        ));
    }
    card.child(lines).into_any_element()
}

/// A log line's ink: failures read first, a closing success a step quieter.
fn log_line_color(line: &str) -> Rgba {
    let lower = line.to_ascii_lowercase();
    if lower.contains("error")
        || lower.contains("##[error]")
        || lower.contains("failed")
        || lower.contains("fatal")
    {
        theme::DANGER
    } else if lower.contains("succeeded") || lower.contains("completed successfully") {
        theme::SUCCESS_BRIGHT
    } else {
        theme::text_dim()
    }
}

/// A failed run's row keeps the removed-line tint, as the design asks.
trait TintedRow: Sized {
    fn when_run_tint(self, failed: bool) -> Self;
}

impl TintedRow for gpui::Stateful<gpui::Div> {
    fn when_run_tint(self, failed: bool) -> Self {
        if failed {
            self.bg(theme::DIFF_DEL_BG)
        } else {
            self
        }
    }
}

fn empty_note(title: &'static str, detail: &'static str) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1p5()
        .p_6()
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(detail),
        )
        .into_any_element()
}

fn empty_state(text: String) -> gpui::AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .text_size(px(theme::font_heading()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text())
        .text_align(gpui::TextAlign::Center)
        .child(text)
        .into_any_element()
}

/// The Pipelines empty state when every enabled probe settled without an
/// answer. Only a repository with no enabled remote at all may say so; a bad
/// token or a logged-out gh has a remote and needs to be named instead.
fn unavailable_note(azure: bool, github: bool) -> String {
    match (azure, github) {
        (true, true) => {
            "GitHub and Azure DevOps did not answer — check the integrations in Settings, then Refresh."
                .into()
        }
        (true, false) => {
            "Azure DevOps did not answer — check the token in Settings, then Refresh.".into()
        }
        (false, true) => "GitHub did not answer — check the gh login, then Refresh.".into(),
        (false, false) => "This repository has no GitHub or Azure DevOps remote.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::unavailable_note;

    /// A settled-but-unavailable probe used to read "This repository has no
    /// GitHub or Azure DevOps remote" even when the remote was there and the
    /// token was the problem.
    #[test]
    fn a_failed_probe_names_the_integration_it_requires() {
        assert_eq!(
            unavailable_note(true, false),
            "Azure DevOps did not answer — check the token in Settings, then Refresh."
        );
        assert_eq!(
            unavailable_note(false, true),
            "GitHub did not answer — check the gh login, then Refresh."
        );
        assert_eq!(
            unavailable_note(true, true),
            "GitHub and Azure DevOps did not answer — check the integrations in Settings, then Refresh."
        );
        assert_eq!(
            unavailable_note(false, false),
            "This repository has no GitHub or Azure DevOps remote."
        );
    }
}
