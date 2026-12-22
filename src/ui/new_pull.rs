//! The New pull request form: the Pull requests tab's detail column while a
//! pull request is being written. It is not an overlay — the work list stays
//! beside it on a wide pane, and on a narrow one the form takes the pane with
//! Back returning to the list. The header and the Create footer stay fixed; the
//! form body scrolls.
//!
//! The form keeps to Title, Description and an optional Reviewer. Files and
//! Commits are previews of what the source branch would bring, read from the
//! repository itself — no network, no push needed to see the shape.

use crate::store::{ReviewerCandidate, Store};
use crate::theme;
use crate::ui::changes::{ChangesView, CommitMeta};
use crate::ui::diff_controls;
use crate::ui::diff_features;
use crate::ui::pull_request::{menu_layer, short_sha, source_tag, split_button};
use crate::ui::{A11y, icon, status_spinner};
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Entity, FocusHandle, FontWeight, MouseButton, Pixels,
    SharedString, Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use std::cell::Cell;
use std::rc::Rc;
use warp_station_core::activity::ActivitySource;
use warp_station_core::azure::{PULL_DESCRIPTION_MAX_CHARS, PULL_TITLE_MAX_CHARS};
use warp_station_core::model::ComparePreview;
use warp_station_core::settings::DiffViewMode;
use warpui_kit_core::{field, shell};
use warpui_kit_diff::{DiffScrollHandles, render_diff_with_scroll};
use warpui_kit_picker::{
    FilteredPicker, OverlayAnchor, PanelChrome, PickerBody, PickerData, PickerIcons, PickerItem,
    PickerRow, PickerSpec, PickerTarget, Selection, TriggerScale,
};

/// The form body's measure: one comfortable column of fields.
const FORM_WIDTH: f32 = 760.;
/// The Files preview's changed-file rail width.
const FILES_RAIL_W: f32 = 280.;
/// The Commits preview's commit list width.
const COMMITS_LIST_W: f32 = 300.;

/// One branch pill's width: wide enough for a feature branch, narrow enough
/// that the pair and the swap fit one row.
const BRANCH_PILL_W: f32 = 220.;
/// The shared field picker's narrowest panel. The panel stops shrinking here,
/// so a row keeps more label room than the pill it hangs under.
const BRANCH_PANEL_MIN_W: f32 = 260.;

/// One diff column's inputs: its selector prefix, the selected path, the
/// patch (`None` while it loads), the scroll handles and the tooltip switch.
struct DiffPane<'a> {
    prefix: &'static str,
    path: &'a str,
    patch: Option<&'a str>,
    scroll: DiffScrollHandles,
    show_tooltips: bool,
}

/// The app's icon paths for the shared picker shell.
const PICKER_ICONS: PickerIcons = PickerIcons {
    check: "icons/icon-check.svg",
    chevron_down: "icons/icon-chevron-down.svg",
    trash: "icons/icon-trash.svg",
    refresh: "icons/icon-refresh.svg",
};

/// The form's own tabs. They are the pull request's three, before it exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewPullTab {
    #[default]
    Overview,
    Files,
    Commits,
}

type GateNeighbors = (Option<(usize, String)>, Option<(usize, String)>);

impl NewPullTab {
    pub const ALL: [NewPullTab; 3] = [NewPullTab::Overview, NewPullTab::Files, NewPullTab::Commits];

    pub fn label(self) -> &'static str {
        match self {
            NewPullTab::Overview => "Overview",
            NewPullTab::Files => "Files",
            NewPullTab::Commits => "Commits",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            NewPullTab::Overview => "overview",
            NewPullTab::Files => "files",
            NewPullTab::Commits => "commits",
        }
    }
}

pub struct NewPullView {
    store: Entity<Store>,
    tab: NewPullTab,
    title: Entity<InputState>,
    description: Entity<TextareaState>,
    reviewer: Entity<InputState>,
    /// The Source and Base branch pickers: the same branch dropdown the git
    /// toolbar uses, seated in the form's own slot.
    source_picker: Entity<FilteredPicker>,
    base_picker: Entity<FilteredPicker>,
    /// The Create split's menu.
    primary_menu: bool,
    /// The Create split's bounds, captured at prepaint so the menu hangs off
    /// the button that opened it.
    create_menu_trigger: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The form is the whole detail pane: the workbench's list is not beside it.
    pub stacked: bool,
    /// The reviewer field's completion list is up, and the row the keys pick.
    reviewer_open: bool,
    reviewer_index: usize,
    /// The form generation the fields were seeded for; a reopened form gets
    /// the prefill's subject/body, a later answer only fills empty fields.
    form_seq: Option<u64>,
    title_seeded: bool,
    body_seeded: bool,
    /// The Files and Commits previews share one selected index per list and
    /// the app-wide diff mode and wrap choice.
    file_ix: usize,
    commit_ix: usize,
    diff_view: DiffViewMode,
    diff_wrap: bool,
    file_scroll: DiffScrollHandles,
    /// The scroll gate for the Files preview diff, and the focus that lets
    /// `n`/`p` walk the same order the bar names.
    diff_gate: std::cell::RefCell<diff_controls::DiffGate>,
    /// Where the file picked by a gate step starts: the top when moving to
    /// the next file, the end when moving back to the previous one.
    scroll_landing: diff_controls::ScrollLanding,
    diff_focus: FocusHandle,
    /// The Files preview diff head's find session.
    diff_find: diff_features::DiffFind,
    /// The Files preview's paths in rail order, for the gate.
    file_paths: Vec<String>,
    /// The Files preview's diff fills the form tab: the file rail hides while
    /// the same diff state stays alive.
    files_diff_expanded: bool,
    /// The Files diff header's expand/restore focus, retained across the swap.
    files_expand_focus: FocusHandle,
    /// The detail tab and repository last observed: leaving either restores
    /// the normal layout in both the Files preview and the embedded detail.
    last_detail_tab: Option<crate::store::WorkspaceTab>,
    last_repo: Option<String>,
    /// The History tab's own detail view, embedded for the preview commit so
    /// it reads exactly like a commit in History.
    commit_detail: Entity<ChangesView>,
    /// The pair the preview indices belong to, so a branch change starts the
    /// lists over instead of keeping an index that named another commit.
    preview_pair: Option<(String, String)>,
}

/// Which side of the branch row a picker belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchSide {
    Source,
    Base,
}

impl NewPullView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, store, cx| {
            let tab = store.read(cx).active_detail_tab();
            let repo = store.read(cx).selected_repo.clone();
            let left = this.last_detail_tab != Some(tab) || this.last_repo != repo;
            if left {
                this.last_detail_tab = Some(tab);
                this.last_repo = repo;
                this.files_diff_expanded = false;
                this.commit_detail.update(cx, |view, cx| {
                    view.collapse_diff(cx);
                });
            }
            cx.notify();
        })
        .detach();
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("What changed?"));
        let description =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("Describe the change…"));
        let reviewer =
            cx.new(|cx| InputState::new(window, cx).placeholder("Reviewer login, name or email"));
        // the Azure character counters and the Create state are read in this
        // view's render, so a keystroke in either field has to re-render it
        cx.subscribe(&title, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        cx.subscribe(&description, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        cx.subscribe(&reviewer, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.reviewer_open = true;
                this.reviewer_index = 0;
                cx.notify();
            }
            InputEvent::Focus => {
                this.reviewer_open = true;
                this.reviewer_index = 0;
                let store = this.store.clone();
                store.update(cx, |store, cx| store.load_new_pull_reviewers(cx));
                cx.notify();
            }
            InputEvent::Blur => {
                this.reviewer_open = false;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {}
        })
        .detach();
        let source_picker = build_branch_picker(&store, BranchSide::Source, window, cx);
        let base_picker = build_branch_picker(&store, BranchSide::Base, window, cx);
        let detail_store = store.clone();
        let commit_detail = cx.new(|cx| ChangesView::new(detail_store, window, cx));
        cx.observe(&commit_detail, |_, _, cx| cx.notify()).detach();
        let diff_find_field = cx.new(|cx| InputState::new(window, cx).placeholder("Find in diff"));
        cx.observe(&diff_find_field, |_, _, cx| cx.notify())
            .detach();
        let diff_find = diff_features::DiffFind::new(diff_find_field);
        let diff_view = store.read(cx).diff_view();
        let diff_wrap = store.read(cx).diff_wrap();
        let last_detail_tab = Some(store.read(cx).active_detail_tab());
        let last_repo = store.read(cx).selected_repo.clone();
        Self {
            store,
            tab: NewPullTab::Overview,
            title,
            description,
            reviewer,
            source_picker,
            base_picker,
            primary_menu: false,
            create_menu_trigger: Rc::new(Cell::new(None)),
            stacked: false,
            reviewer_open: false,
            reviewer_index: 0,
            form_seq: None,
            title_seeded: false,
            body_seeded: false,
            file_ix: 0,
            commit_ix: 0,
            diff_view,
            diff_wrap,
            file_scroll: DiffScrollHandles::default(),
            diff_gate: std::cell::RefCell::new(diff_controls::DiffGate::default()),
            scroll_landing: diff_controls::ScrollLanding::default(),
            diff_focus: cx.focus_handle(),
            diff_find,
            file_paths: Vec::new(),
            files_diff_expanded: false,
            files_expand_focus: cx.focus_handle(),
            last_detail_tab,
            last_repo,
            commit_detail,
            preview_pair: None,
        }
    }

    fn swap(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.store.read(cx).new_pull.clone() else {
            return;
        };
        self.store.update(cx, |store, cx| {
            store.set_new_pull_branches(form.base, form.head, cx)
        });
        cx.notify();
    }

    /// Restores the normal layout in both previews: the Files diff and the
    /// embedded History detail.
    fn collapse_diff_modes(&mut self, cx: &mut Context<Self>) {
        self.files_diff_expanded = false;
        self.commit_detail.update(cx, |view, cx| {
            view.collapse_diff(cx);
        });
    }

    fn open_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_find.open(window, cx);
        cx.notify();
    }

    fn close_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_find.close(window, cx);
        window.focus(&self.diff_focus, cx);
        cx.notify();
    }

    fn step_diff_find(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.diff_find.step(delta);
        cx.notify();
    }

    /// Create, or Create as draft. The form always answers on Overview, where
    /// the error is visible.
    fn create(&mut self, draft: bool, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().to_string();
        let body = self.description.read(cx).value().to_string();
        let reviewer = self.reviewer.read(cx).value().to_string();
        self.primary_menu = false;
        self.tab = NewPullTab::Overview;
        self.collapse_diff_modes(cx);
        self.store.update(cx, |store, cx| {
            store.create_pull(title, body, reviewer, draft, cx)
        });
        cx.notify();
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let mut dismissed = false;
        dismissed |= self.source_picker.update(cx, FilteredPicker::dismiss);
        dismissed |= self.base_picker.update(cx, FilteredPicker::dismiss);
        if dismissed {
            cx.notify();
            return true;
        }
        if self.files_diff_expanded {
            self.files_diff_expanded = false;
            cx.notify();
            return true;
        }
        if self
            .commit_detail
            .update(cx, |view, cx| view.collapse_diff(cx))
        {
            cx.notify();
            return true;
        }
        if self.primary_menu {
            self.primary_menu = false;
            cx.notify();
            return true;
        }
        false
    }
}

impl Render for NewPullView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        // a generated Description lands in the box the open form drains it
        // into; a form that was closed meanwhile drops the answer
        let generated = if self.store.read(cx).new_pull.is_some() {
            self.store
                .update(cx, |store, _| store.new_pull_description_draft.take())
        } else {
            None
        };
        if let Some(text) = generated {
            self.description
                .update(cx, |state, cx| state.set_value(&text, window, cx));
            self.body_seeded = true;
            cx.notify();
        }
        // the form's prefill is a read: seed the title and the body from the
        // workspace's tip commit when the net answer lands, never over text
        // the user already typed
        let form = self.store.read(cx).new_pull.clone();
        if let Some(form) = form.as_ref() {
            if self.form_seq != Some(form.seq) {
                self.form_seq = Some(form.seq);
                self.reviewer_open = false;
                self.reviewer_index = 0;
                self.store
                    .update(cx, |store, cx| store.load_new_pull_reviewers(cx));
                self.title_seeded = false;
                self.body_seeded = false;
                self.collapse_diff_modes(cx);
                self.diff_find.close(window, cx);
                self.title
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.description
                    .update(cx, |state, cx| state.set_value("", window, cx));
            }
            if !self.title_seeded
                && !form.prefill_title.trim().is_empty()
                && self.title.read(cx).value().trim().is_empty()
            {
                let title = form.prefill_title.clone();
                self.title
                    .update(cx, |state, cx| state.set_value(&title, window, cx));
                self.title_seeded = true;
            }
            if !self.body_seeded
                && !form.prefill_body.trim().is_empty()
                && self.description.read(cx).value().trim().is_empty()
            {
                let body = form.prefill_body.clone();
                self.description
                    .update(cx, |state, cx| state.set_value(&body, window, cx));
                self.body_seeded = true;
            }
        }
        let this = cx.entity();
        self.store.update(cx, |store, _| store.load_compare());

        let pair = self
            .store
            .read(cx)
            .new_pull
            .as_ref()
            .map(|form| (form.head.trim().to_string(), form.base.trim().to_string()))
            .unwrap_or_default();
        if self.preview_pair.as_ref() != Some(&pair) {
            self.preview_pair = Some(pair.clone());
            self.file_ix = 0;
            self.commit_ix = 0;
            self.collapse_diff_modes(cx);
            self.diff_find.close(window, cx);
        }
        if self.store.read(cx).new_pull.is_none() {
            self.collapse_diff_modes(cx);
            return div().into_any_element();
        }
        // the Commits tab's detail is the History tab's own view; render it
        // before the store read below holds the context
        let commit_detail = if self.tab == NewPullTab::Commits {
            self.commit_detail_element(window, cx)
        } else {
            None
        };

        let store = self.store.read(cx);
        let Some(form) = store.new_pull.clone() else {
            return div().into_any_element();
        };
        let pair_ready = !pair.0.is_empty() && !pair.1.is_empty() && pair.0 != pair.1;
        let preview = if !pair_ready {
            PreviewState::NoPair
        } else if !store.compare_answered() {
            PreviewState::Waiting
        } else {
            match store.compare_preview() {
                Some(preview) => PreviewState::Ready(preview),
                None => PreviewState::Nothing,
            }
        };
        let repo_name = store
            .selected_entry()
            .map(|repo| repo.name.clone())
            .unwrap_or_default();
        let creating = form.creating;
        let error = form.error.clone();
        let source = form.source;
        // Azure DevOps caps a pull request's title and description; the form
        // counts as the create body would see the values and says the limit
        // beside each field, so the failure is named before the call.
        let limits = (source == ActivitySource::Azure).then(|| {
            (
                self.title.read(cx).value().trim().chars().count(),
                self.description.read(cx).value().chars().count(),
            )
        });
        let over_limits = limits.is_some_and(|(title, description)| {
            title > PULL_TITLE_MAX_CHARS || description > PULL_DESCRIPTION_MAX_CHARS
        });
        let files = preview.counts().0;
        let commits = preview.counts().1;

        let body = match self.tab {
            NewPullTab::Overview => self.overview(&error, limits, window, cx),
            NewPullTab::Files => self.files_tab(&preview, window, cx, &this),
            NewPullTab::Commits => self.commits_tab(&preview, commit_detail, cx, &this),
        };

        let pane = div()
            .debug_selector(|| "new-pull".into())
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(self.head_row(&repo_name, source, &this))
            .child(self.branch_row(cx))
            .child(self.tab_strip(files, commits, &this))
            .child(body)
            .child(self.footer(creating, over_limits, &this))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.diff_find.is_focused(window, cx) {
                    this.close_diff_find(window, cx);
                    cx.stop_propagation();
                    return;
                }
                let expanded =
                    this.files_diff_expanded || this.commit_detail.read(cx).is_diff_expanded();
                if expanded {
                    this.collapse_diff_modes(cx);
                    cx.notify();
                    cx.stop_propagation();
                }
            }));
        pane.children(
            self.primary_menu
                .then(|| self.create_menu(creating, over_limits, &this)),
        )
        .into_any_element()
    }
}

impl NewPullView {
    // ---- head -------------------------------------------------------------

    fn head_row(&self, repo_name: &str, source: ActivitySource, this: &Entity<Self>) -> AnyElement {
        let mut title_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w(px(220.))
                    .flex_1()
                    .text_size(px(theme::font_screen_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child("New pull request"),
            )
            .child(source_tag(source.label()));
        if self.stacked {
            let store = self.store.clone();
            let this = this.clone();
            title_row = title_row.child(
                div()
                    .id("new-pull-back")
                    .debug_selector(|| "new-pull-back".into())
                    .a11y_button("Back to pull requests")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(shell::CONTROL_HEIGHT))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(theme::raised()))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| {
                            this.primary_menu = false;
                            cx.notify();
                        });
                        store.update(cx, |store, cx| store.close_new_pull(cx));
                    })
                    .child(icon(
                        "icons/icon-arrow-left.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            );
        }

        div()
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .pt_4()
            .pb(px(14.))
            .flex()
            .flex_col()
            .child(title_row)
            .child(
                div()
                    .mt_2()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(format!("Open a pull request in {repo_name}.")),
            )
            .into_any_element()
    }

    // ---- branches ---------------------------------------------------------

    fn branch_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();
        let swap = this.clone();
        div()
            .debug_selector(|| "new-pull-branches".into())
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .pb(px(16.))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().w(px(BRANCH_PILL_W)).child(self.source_picker.clone()))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child("into"),
            )
            .child(div().w(px(BRANCH_PILL_W)).child(self.base_picker.clone()))
            // the swap belongs to the pair it swaps: right after the base
            // picker, not pushed to the pane's far edge
            .child(
                div()
                    .id("new-pull-swap")
                    .debug_selector(|| "new-pull-swap".into())
                    .a11y_button("Swap source and base")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(shell::CONTROL_HEIGHT))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(theme::raised()))
                    .on_click(move |_, _, cx| {
                        swap.update(cx, |view, cx| view.swap(cx));
                    })
                    .child(icon(
                        "icons/icon-swap.svg",
                        px(theme::icon_small()),
                        theme::text_muted(),
                    )),
            )
            .into_any_element()
    }

    // ---- tabs -------------------------------------------------------------

    fn tab_strip(&self, files: usize, commits: usize, this: &Entity<Self>) -> AnyElement {
        let mut strip = div()
            .debug_selector(|| "new-pull-tabs".into())
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .flex()
            .flex_row()
            .border_t_1()
            .border_b_1()
            .border_color(theme::hairline());
        for tab in NewPullTab::ALL {
            let count = match tab {
                NewPullTab::Files => files,
                NewPullTab::Commits => commits,
                NewPullTab::Overview => 0,
            };
            let selector = format!("new-pull-tab-{}", tab.key());
            let this = this.clone();
            strip = strip.child(
                shell::detail_tab(selector.clone(), tab.label(), self.tab == tab)
                    .debug_selector(move || selector.clone())
                    .on_click(move |_, _, cx| {
                        this.update(cx, |view, cx| {
                            view.tab = tab;
                            view.collapse_diff_modes(cx);
                            view.primary_menu = false;
                            cx.notify();
                        });
                    })
                    .children((count > 0).then(|| {
                        div()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_muted())
                            .child(format!("{count}"))
                    })),
            );
        }
        strip.into_any_element()
    }

    // ---- Overview ---------------------------------------------------------

    fn overview(
        &mut self,
        error: &Option<String>,
        limits: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ai_available = self.store.read(cx).wand_available();
        let (wand_active, wand_queued_here) = {
            let state = self.store.read(cx);
            (
                state.wand_busy == Some(crate::net::WandKind::PullDescription)
                    && state.wand_repo.as_deref() == state.selected_repo.as_deref(),
                state.selected_repo.as_deref().is_some_and(|folder| {
                    state.wand_queued(crate::net::WandKind::PullDescription, folder)
                }),
            )
        };
        let (base, head) = self
            .store
            .read(cx)
            .new_pull
            .as_ref()
            .map(|form| (form.base.clone(), form.head.clone()))
            .unwrap_or_default();
        // the design's four-line message box, pinned: the area's own
        // auto-height resolves its `h_full` editor to one row, which
        // showed the first line and left the rest empty. A definite
        // height gives the editor all four rows; a longer value
        // scrolls inside the box and the Overview scrolls as a whole.
        let mut description_box = div().relative().w_full().child(
            field::area("new-pull-description", &self.description, window, cx)
                .h(px(120.))
                .min_h(px(0.)),
        );
        if ai_available {
            if wand_active {
                description_box = description_box.child(
                    div()
                        .id("new-pull-description-wand-busy")
                        .absolute()
                        .bottom_1()
                        .right_2()
                        .p_1()
                        .flex()
                        .items_center()
                        .child(status_spinner(
                            "new-pull-description-spinner",
                            "icons/icon-spinner.svg",
                            px(theme::icon_small()),
                            theme::accent_ink(),
                        )),
                );
            } else if wand_queued_here {
                description_box = description_box.child(
                    div()
                        .id("new-pull-description-wand-queued")
                        .debug_selector(|| "new-pull-description-wand-queued".into())
                        .absolute()
                        .bottom_1()
                        .right_2()
                        .px_1p5()
                        .py_1()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_dim())
                        .child("Queued…"),
                );
            } else {
                let store = self.store.clone();
                let base = base.clone();
                let head = head.clone();
                description_box = description_box.child(
                    div()
                        .id("new-pull-description-wand")
                        .debug_selector(|| "new-pull-description-wand".into())
                        .a11y_button("Generate the pull request description with AI")
                        .tooltip(crate::ui::tooltip_text(
                            "Draft the description with AI".to_string(),
                        ))
                        .absolute()
                        .bottom_1()
                        .right_2()
                        .cursor_pointer()
                        .rounded_md()
                        .p_1()
                        .flex()
                        .items_center()
                        .hover(|s| s.bg(theme::hover_bg()))
                        .on_click(move |_, _, cx| {
                            let base = base.clone();
                            let head = head.clone();
                            store.update(cx, |store, cx| {
                                store.run_pull_description_wand(base, head, cx)
                            });
                        })
                        .child(icon(
                            "icons/icon-wand.svg",
                            px(theme::icon_small()),
                            theme::text_muted(),
                        )),
                );
            }
        }
        let fields = div()
            .w_full()
            .max_w(px(FORM_WIDTH))
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(error.as_ref().map(|error| {
                div()
                    .debug_selector(|| "new-pull-error".into())
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::DANGER)
                    .bg(theme::tint(theme::DANGER))
                    .px_3()
                    .py_2()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::DANGER)
                    .child(error.clone())
            }))
            .child(labeled_field(
                "Title (required)",
                limits.map(|(title, _)| {
                    limit_note("new-pull-title-limit", title, PULL_TITLE_MAX_CHARS)
                }),
                field::text("new-pull-title", &self.title, window, cx),
            ))
            .child(labeled_field(
                "Description",
                limits.map(|(_, description)| {
                    limit_note(
                        "new-pull-description-limit",
                        description,
                        PULL_DESCRIPTION_MAX_CHARS,
                    )
                }),
                description_box,
            ))
            .child(labeled_field(
                "Reviewer (optional)",
                None,
                self.reviewer_field(window, cx),
            ));
        div()
            .id("new-pull-overview")
            .debug_selector(|| "new-pull-overview".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(shell::DETAIL_PADDING))
            .py(px(18.))
            .child(fields)
            .into_any_element()
    }

    /// The reviewer field and, while it has the keys and a candidate exists,
    /// the completion list under it: Up/Down move, Enter takes, Esc closes; a
    /// press takes the row under the pointer.
    fn reviewer_field(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let matches = self.reviewer_matches(cx);
        let open = self.reviewer_open && !matches.is_empty();
        let selected = self.reviewer_index.min(matches.len().saturating_sub(1));
        let mut column = div()
            .id("new-pull-reviewer-wrap")
            .flex()
            .flex_col()
            .child(field::text("new-pull-reviewer", &self.reviewer, window, cx));
        if open {
            let mut card = div()
                .id("new-pull-reviewer-suggestions")
                .debug_selector(|| "new-pull-reviewer-suggestions".into())
                .mt_1()
                .overflow_hidden()
                .rounded(px(8.))
                .border_1()
                .border_color(theme::line_strong())
                .bg(theme::popup())
                .flex()
                .flex_col()
                .p_1();
            for (index, candidate) in matches.iter().enumerate() {
                card = card.child(self.reviewer_suggestion_row(index, candidate, selected, cx));
            }
            column = column.child(card);
        }
        column.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
            if !this.reviewer_open {
                return;
            }
            let matches = this.reviewer_matches(cx);
            if matches.is_empty() {
                return;
            }
            let last = matches.len() - 1;
            match event.keystroke.key.to_lowercase().as_str() {
                "down" => {
                    this.reviewer_index = (this.reviewer_index + 1).min(last);
                    cx.stop_propagation();
                    cx.notify();
                }
                "up" => {
                    this.reviewer_index = this.reviewer_index.min(last).saturating_sub(1);
                    cx.stop_propagation();
                    cx.notify();
                }
                "enter" => {
                    let value = matches[this.reviewer_index.min(last)].value.clone();
                    this.pick_reviewer(value, window, cx);
                    cx.stop_propagation();
                }
                "escape" => {
                    this.reviewer_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {}
            }
        }))
    }

    fn reviewer_matches(&self, cx: &gpui::App) -> Vec<ReviewerCandidate> {
        let query = self.reviewer.read(cx).value().trim().to_lowercase();
        self.store
            .read(cx)
            .new_pull_reviewers()
            .into_iter()
            .filter(|candidate| {
                query.is_empty()
                    || candidate.label.to_lowercase().contains(&query)
                    || candidate.value.to_lowercase().contains(&query)
                    || candidate.hint.to_lowercase().contains(&query)
            })
            .take(8)
            .collect()
    }

    fn pick_reviewer(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.reviewer.update(cx, |state, cx| {
            state.set_value(value, window, cx);
            state.focus(window, cx);
        });
        self.reviewer_open = false;
        self.reviewer_index = 0;
        cx.notify();
    }

    fn reviewer_suggestion_row(
        &self,
        index: usize,
        candidate: &ReviewerCandidate,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = candidate.value.clone();
        let label = candidate.label.clone();
        let hint = candidate.hint.clone();
        div()
            .id(SharedString::from(format!("new-pull-reviewer-row-{index}")))
            .debug_selector(move || format!("new-pull-reviewer-suggestion-{index}"))
            .a11y_button(format!("Use reviewer {label}"))
            .cursor_pointer()
            .h(px(32.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .when(index == selected, |row| row.bg(theme::raised()))
            .when(index != selected, |row| row.hover(|s| s.bg(theme::HOVER)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.pick_reviewer(value.clone(), window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text())
                    .child(label),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_faint())
                    .child(hint),
            )
            .into_any_element()
    }

    // ---- previews ---------------------------------------------------------

    /// The previous and next file of the Files preview in rail order, as
    /// `(index, path)` pairs.
    fn gate_neighbors(&self) -> GateNeighbors {
        let len = self.file_paths.len();
        if len == 0 {
            return (None, None);
        }
        let current = self.file_ix.min(len - 1);
        (
            current
                .checked_sub(1)
                .map(|index| (index, self.file_paths[index].clone())),
            (current + 1 < len).then(|| (current + 1, self.file_paths[current + 1].clone())),
        )
    }

    /// One wheel event over the Files preview diff: fill or turn over.
    fn gate_scroll(&mut self, delta: f32, line_height: f32, cx: &mut Context<Self>) {
        let (prev, next) = self.gate_neighbors();
        let step = self.diff_gate.borrow_mut().on_scroll(
            &self.file_scroll,
            self.diff_wrap,
            delta,
            line_height,
            prev.is_some(),
            next.is_some(),
        );
        match step {
            diff_controls::GateStep::Idle => {}
            diff_controls::GateStep::Arming => {
                let generation = self.diff_gate.borrow().arm_generation();
                diff_controls::arm_gate_rest(cx, move |this: &mut Self| {
                    this.diff_gate.borrow_mut().expire_arm(generation)
                });
            }
            diff_controls::GateStep::Filling(..) => {
                cx.notify();
            }
            diff_controls::GateStep::Completed(direction) => {
                self.gate_complete(direction, cx);
            }
        }
    }

    /// Selects the neighbour the gate names and plans to open its diff at
    /// the top (next file) or the end (previous).
    fn gate_complete(
        &mut self,
        direction: diff_controls::GateDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        let (prev, next) = self.gate_neighbors();
        let target = match direction {
            diff_controls::GateDirection::Next => next,
            diff_controls::GateDirection::Prev => prev,
        };
        let Some((index, path)) = target else {
            self.diff_gate.borrow_mut().reset();
            cx.notify();
            return false;
        };
        self.file_ix = index;
        self.diff_gate.borrow_mut().reset();
        self.scroll_landing.plan(direction, path);
        cx.notify();
        true
    }

    /// `n`/`p` on the focused Files preview diff.
    fn gate_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let direction = match key {
            "n" => diff_controls::GateDirection::Next,
            "p" => diff_controls::GateDirection::Prev,
            _ => return false,
        };
        self.gate_complete(direction, cx)
    }

    /// The Files preview: the changed files on a rail beside the selected
    /// file's diff, drawn by the shared DiffView like the pull request's own
    /// Files tab.
    fn files_tab(
        &mut self,
        state: &PreviewState<'_>,
        window: &mut Window,
        cx: &gpui::App,
        this: &Entity<Self>,
    ) -> AnyElement {
        let preview = match state {
            PreviewState::Ready(preview) => preview,
            PreviewState::NoPair => {
                self.diff_gate.borrow_mut().reset();
                return plain_state(
                    "Pick two branches",
                    "The preview compares Source against Base.",
                );
            }
            PreviewState::Waiting => {
                self.diff_gate.borrow_mut().reset();
                return plain_state("Reading the branches…", "");
            }
            PreviewState::Nothing => {
                self.diff_gate.borrow_mut().reset();
                return plain_state("Nothing to compare", "These branches bring no changes.");
            }
        };
        if preview.files.is_empty() {
            self.diff_gate.borrow_mut().reset();
            return plain_state(
                "No files changed",
                "This branch has no changes against the base yet.",
            );
        }
        self.file_paths = preview.files.iter().map(|file| file.path.clone()).collect();
        let ix = self.file_ix.min(preview.files.len() - 1);
        self.file_ix = ix;
        let show_tooltips = self
            .store
            .read(cx)
            .settings_with(|settings| settings.general.show_tooltips);
        let this = this.clone();
        let mut rail = div()
            .id("new-pull-file-rail")
            .debug_selector(|| "new-pull-file".into())
            .flex_shrink_0()
            .w(px(FILES_RAIL_W))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::hairline())
            .bg(theme::surface())
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(34.))
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme::hairline())
                    .text_size(px(theme::font_meta()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_dim())
                    .child("Files")
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_muted())
                            .child(format!("{}", preview.files.len())),
                    ),
            );
        let mut rows = div()
            .id("new-pull-files-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .py_1();
        for (index, file) in preview.files.iter().enumerate() {
            let selected = index == ix;
            let this = this.clone();
            let selector = format!("new-pull-file-{index}");
            let (dir, name) = split_path(&file.path);
            rows = rows.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_button(file.path.clone())
                    .cursor_pointer()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .h(px(34.))
                    .pl(px(13.))
                    .pr_2()
                    .border_l(px(3.))
                    .border_color(if selected {
                        gpui::Hsla::from(theme::accent())
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |d| d.bg(theme::raised()))
                    .hover(|d| d.bg(theme::panel()))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |view, cx| {
                            view.file_ix = index;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(14.))
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(diff_controls::status_color(&file.status_code))
                            .child(file.status_code.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text())
                            .child(
                                div()
                                    .flex_shrink(1.)
                                    .min_w(px(0.))
                                    .text_color(theme::text_muted())
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(dir),
                            )
                            .child(div().flex_shrink_0().child(name)),
                    )
                    .when(
                        file.additions.is_some() || file.deletions.is_some(),
                        |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .gap_1p5()
                                    .font_family(theme::code_font())
                                    .text_size(px(theme::font_mono_meta()))
                                    .when_some(file.additions, |row, added| {
                                        row.child(
                                            div()
                                                .text_color(theme::SUCCESS_BRIGHT)
                                                .child(format!("+{added}")),
                                        )
                                    })
                                    .when_some(file.deletions, |row, deleted| {
                                        row.child(
                                            div()
                                                .text_color(theme::DANGER)
                                                .child(format!("−{deleted}")),
                                        )
                                    }),
                            )
                        },
                    ),
            );
        }
        rail = rail.child(rows);

        let file = &preview.files[ix];
        let path = file.path.clone();
        let patch = preview.patch_for(&path);
        let scroll = self.file_scroll.clone();
        let pane = self.diff_view_pane(
            DiffPane {
                prefix: "new-pull-file",
                path: &path,
                patch,
                scroll,
                show_tooltips,
            },
            window,
            cx,
            &this,
        );
        let mut frame = div()
            .id("new-pull-files-pane")
            .debug_selector(|| "new-pull-files".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row();
        if !self.files_diff_expanded {
            frame = frame.child(rail);
        }
        frame.child(pane).into_any_element()
    }

    /// The commit detail rendered by the History tab's own view. The History
    /// list has not loaded these preview commits, so the subject, author and
    /// age ride along from the comparison.
    fn commit_detail_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (ix, hash, meta) = {
            let store = self.store.read(cx);
            let preview = store.compare_preview()?;
            let ix = self.commit_ix.min(preview.commits.len().checked_sub(1)?);
            let commit = &preview.commits[ix];
            let meta = CommitMeta {
                subject: commit.subject.clone(),
                author: commit.author.clone().unwrap_or_else(|| "Unknown".into()),
                rel: commit
                    .committed_at
                    .as_deref()
                    .and_then(warp_station_core::rel_time::format_rfc3339)
                    .unwrap_or_default(),
            };
            (ix, commit.hash.clone(), meta)
        };
        self.commit_ix = ix;
        Some(self.commit_detail.update(cx, |view, cx| {
            view.render_standalone_commit_detail(&hash, Some(meta), window, cx)
        }))
    }

    /// The Commits preview: the branch's commits on a History-style list beside
    /// the selected commit, whose detail is the History tab's own view.
    fn commits_tab(
        &mut self,
        state: &PreviewState<'_>,
        detail: Option<AnyElement>,
        cx: &gpui::App,
        this: &Entity<Self>,
    ) -> AnyElement {
        let preview = match state {
            PreviewState::Ready(preview) => preview,
            PreviewState::NoPair => {
                return plain_state(
                    "Pick two branches",
                    "The preview compares Source against Base.",
                );
            }
            PreviewState::Waiting => return plain_state("Reading the branches…", ""),
            PreviewState::Nothing => {
                return plain_state("Nothing to compare", "These branches bring no changes.");
            }
        };
        if preview.commits.is_empty() {
            return plain_state("No commits yet", "Commits on this branch will show here.");
        }
        let detail_expanded = self.commit_detail.read(cx).is_diff_expanded();
        let ix = self.commit_ix.min(preview.commits.len() - 1);
        self.commit_ix = ix;
        let this = this.clone();
        let mut commit_list = div()
            .id("new-pull-commits-list")
            .debug_selector(|| "new-pull-commit".into())
            .flex_shrink_0()
            .w(px(COMMITS_LIST_W))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::hairline())
            .bg(theme::surface())
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(36.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme::hairline())
                    .text_size(px(theme::font_meta()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_dim())
                    .child("Commits")
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_muted())
                            .child(format!("{}", preview.commits.len())),
                    ),
            );
        let mut rows = div()
            .id("new-pull-commit-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        let mut day = String::new();
        for (index, entry) in preview.commits.iter().enumerate() {
            let label = commit_day_label(entry.committed_at.as_deref());
            if label != day {
                day = label.clone();
                rows = rows.child(
                    div()
                        .flex_shrink_0()
                        .h(px(26.))
                        .px_4()
                        .flex()
                        .items_end()
                        .pb_0p5()
                        .text_size(px(theme::font_sub()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_dim())
                        .child(label),
                );
            }
            let selected = index == ix;
            let this = this.clone();
            let selector = format!("new-pull-commit-{index}");
            let age = entry
                .committed_at
                .as_deref()
                .and_then(warp_station_core::rel_time::format_rfc3339)
                .unwrap_or_default();
            let who = entry.author.clone().unwrap_or_else(|| "Unknown".into());
            let initials = commit_initials(entry.author.as_deref());
            rows = rows.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_button(format!("{} — {}, {}", entry.subject, who, age))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .w_full()
                    .h(px(58.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .on_click(move |_, _, cx| {
                        this.update(cx, |view, cx| {
                            view.commit_ix = index;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap_0p5()
                            .pl(px(13.))
                            .pr_3()
                            .border_l_3()
                            .border_color(if selected {
                                theme::accent()
                            } else {
                                theme::surface()
                            })
                            .when(selected, |d| d.bg(theme::raised()))
                            .when(!selected, |d| d.hover(|s| s.bg(theme::panel())))
                            .child(
                                div()
                                    .text_size(px(theme::font_body()))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(entry.subject.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .rounded_full()
                                            .bg(theme::chip())
                                            .w(px(20.))
                                            .h(px(20.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(theme::font_micro()))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text_muted())
                                            .child(initials),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(theme::font_meta()))
                                            .text_color(theme::text_dim())
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(format!("{who} · {age}")),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(theme::code_font())
                                            .text_size(px(theme::font_meta()))
                                            .text_color(theme::text_muted())
                                            .child(short_sha(&entry.hash)),
                                    ),
                            ),
                    ),
            );
        }
        commit_list = commit_list.child(rows);

        let detail_area = div()
            .debug_selector(|| "new-pull-commit-detail".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .children(detail);
        let mut pane = div()
            .id("new-pull-commits-pane")
            .debug_selector(|| "new-pull-commits".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row();
        if !detail_expanded {
            pane = pane.child(commit_list);
        }
        pane.child(detail_area).into_any_element()
    }

    /// One diff column: the file header with the shared wrap/mode/expand
    /// toggles over the kit's DiffView. `None` is a patch still on its way.
    fn diff_view_pane(
        &mut self,
        pane: DiffPane<'_>,
        window: &mut Window,
        cx: &gpui::App,
        this: &Entity<Self>,
    ) -> AnyElement {
        let DiffPane {
            prefix,
            path,
            patch,
            scroll,
            show_tooltips,
        } = pane;
        let split = self.diff_view == DiffViewMode::Split;
        let has_patch = patch.is_some_and(|patch| patch.contains("\n@@"));
        let find_key = format!("new-pull|{path}");
        let find_render = self.diff_find.prepare(
            cx,
            diff_features::FindInput {
                key: &find_key,
                patch: patch.filter(|patch| !patch.is_empty()),
                split,
                wrap: self.diff_wrap,
                handles: &scroll,
            },
        );
        let counts = diff_features::DiffCounts::from_document(find_render.document.as_deref());
        let this_focus = this.clone();
        let mut wrapper = div()
            .id(format!("{prefix}-diff-scroll"))
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .track_focus(&self.diff_focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                this_focus.update(cx, |view, cx| {
                    window.focus(&view.diff_focus, cx);
                });
            });
        let body = if has_patch {
            let patch = patch.unwrap_or_default();
            let content_key = format!("{prefix}|{path}");
            self.diff_gate.borrow_mut().sync(
                &self.file_scroll,
                self.diff_wrap,
                &content_key,
                f32::from(window.line_height()),
            );
            let (gate_prev, gate_next) = self.gate_neighbors();
            let gate = diff_controls::gate_overlay(
                &mut self.diff_gate.borrow_mut(),
                gate_prev.as_ref().map(|(_, path)| path.as_str()),
                gate_next.as_ref().map(|(_, path)| path.as_str()),
            );
            let this_scroll = this.clone();
            wrapper = wrapper
                .on_scroll(move |event: &gpui::ScrollEvent, window, cx| {
                    let delta = diff_controls::scroll_delta_y(event, window);
                    let line_height = f32::from(window.line_height());
                    this_scroll.update(cx, |view, cx| {
                        view.gate_scroll(delta, line_height, cx);
                    });
                })
                .child(diff_controls::attach_filling(
                    gpui::ElementId::Name(format!("{prefix}-diff-menu").into()),
                    render_diff_with_scroll(
                        patch,
                        Some(path),
                        warpui_kit_diff::DiffOptions {
                            mode: diff_controls::kit_mode(self.diff_view),
                            wrap: self.diff_wrap,
                            search: (!find_render.query.is_empty())
                                .then(|| find_render.query.clone().into()),
                        },
                        &scroll,
                        theme::font_mono_meta(),
                        window,
                        cx,
                    ),
                    warpui_kit_core::text_menu::focus(cx),
                ))
                .children(gate);
            if let Some(direction) = self.scroll_landing.take_for(path) {
                diff_controls::land_scroll(&self.file_scroll, direction);
            }
            wrapper.into_any_element()
        } else {
            self.diff_gate.borrow_mut().reset();
            wrapper
                .child(diff_controls::state(if patch.is_none() {
                    "Loading the patch…"
                } else {
                    "No textual changes"
                }))
                .into_any_element()
        };
        let this_wrap = this.clone();
        let this_view = this.clone();
        let this_expand = this.clone();
        let store = self.store.clone();
        let controls = diff_controls::wrap_toggle(
            prefix,
            self.diff_wrap,
            store.clone(),
            move |next, cx| {
                this_wrap.update(cx, |view, cx| {
                    view.diff_wrap = next;
                    cx.notify();
                });
            },
            show_tooltips,
        );
        let view_toggle = diff_controls::view_toggle(
            prefix,
            split,
            store,
            move |next, cx| {
                this_view.update(cx, |view, cx| {
                    view.diff_view = next;
                    cx.notify();
                });
            },
            show_tooltips,
        );
        let expand_toggle = diff_controls::expand_toggle(
            prefix,
            self.files_diff_expanded,
            self.files_expand_focus.clone(),
            move |next, cx| {
                this_expand.update(cx, |view, cx| {
                    view.files_diff_expanded = next;
                    cx.notify();
                });
            },
            show_tooltips,
        );
        let copy_path = diff_features::copy_path_button(path, self.store.clone());
        let open_editor = self
            .store
            .read(cx)
            .selected_repo
            .as_deref()
            .and_then(|folder| diff_features::editor_target(folder, path))
            .map(|file| diff_features::open_editor_button(file, self.store.clone(), show_tooltips));
        let find_button = {
            let this = this.clone();
            diff_features::find_button(
                move |_, window, cx| {
                    this.update(cx, |view, cx| view.open_diff_find(window, cx));
                },
                show_tooltips,
            )
        };
        let find_bar = self.diff_find.is_open().then(|| {
            let close_view = this.clone();
            let step_view = this.clone();
            let enter_view = this.clone();
            diff_features::find_band(
                diff_features::FindBand {
                    find: &self.diff_find,
                    render: &find_render,
                    window,
                    cx,
                    show_tooltips,
                },
                diff_features::FindCallbacks {
                    on_clear: Box::new(move |_, window, cx| {
                        close_view.update(cx, |view, cx| view.close_diff_find(window, cx));
                    }),
                    on_step: Box::new(move |delta, _, _, cx| {
                        step_view.update(cx, |view, cx| view.step_diff_find(delta, cx));
                    }),
                    on_enter: Box::new(move |back, _, cx| {
                        enter_view.update(cx, |view, cx| {
                            view.step_diff_find(if back { -1 } else { 1 }, cx);
                        });
                    }),
                },
            )
        });
        let selector = format!("{prefix}-diff-{path}");
        let path = path.to_string();
        let this_key = this.clone();
        let mut column = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::well())
            .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                this_key.update(cx, |view, cx| {
                    if !event.keystroke.modifiers.modified()
                        && view.diff_focus.is_focused(window)
                        && view.gate_key(event.keystroke.key.as_str(), cx)
                    {
                        cx.stop_propagation();
                    }
                });
            })
            .child(
                div()
                    .debug_selector(move || selector.clone())
                    .flex_shrink_0()
                    .h(px(44.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .bg(theme::panel())
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text())
                            .child(path),
                    )
                    .child(diff_features::counts_element(counts))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(copy_path)
                            .children(open_editor)
                            .child(find_button)
                            .child(controls)
                            .child(view_toggle)
                            .child(expand_toggle),
                    ),
            )
            .children(find_bar)
            .child(body);
        if has_patch && !self.diff_wrap {
            column = column.child(diff_controls::scrollbars(prefix, &scroll));
        }
        column.into_any_element()
    }

    // ---- footer -----------------------------------------------------------

    fn footer(&self, creating: bool, over_limits: bool, this: &Entity<Self>) -> AnyElement {
        let cancel = {
            let store = self.store.clone();
            let this = this.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |this, cx| {
                    this.primary_menu = false;
                    cx.notify();
                });
                store.update(cx, |store, cx| store.close_new_pull(cx));
            }
        };
        let label = if creating {
            "Creating…"
        } else {
            "Create pull request"
        };
        let create = {
            let this = this.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |view, cx| view.create(false, cx));
            }
        };
        let menu = {
            let this = this.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |view, cx| {
                    view.primary_menu = !view.primary_menu;
                    cx.notify();
                });
            }
        };
        let trigger = self.create_menu_trigger.clone();
        let primary = if creating {
            div()
                .id("new-pull-create")
                .debug_selector(|| "new-pull-create".into())
                .a11y_button(label)
                .tooltip(crate::ui::tooltip_text("Creating the pull request"))
                .flex_shrink_0()
                .h(warpui_kit_core::shell::control_height())
                .px_3()
                .rounded(px(6.))
                .bg(theme::raised())
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(theme::font_control()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_muted())
                .child(status_spinner(
                    "new-pull-spinner",
                    "icons/icon-spinner.svg",
                    px(theme::icon_small()),
                    theme::text_muted(),
                ))
                .child(label)
                .into_any_element()
        } else {
            // the design's one primary, square where the chevron continues it
            crate::ui::primary_button_split("new-pull-create", label, !over_limits, create)
        };

        div()
            .debug_selector(|| "new-pull-foot".into())
            .flex_shrink_0()
            .px(px(shell::DETAIL_PADDING))
            .py(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(div().flex_1())
            .child(crate::ui::neutral_button(
                "new-pull-cancel",
                "Cancel",
                !creating,
                cancel,
            ))
            .child(
                div()
                    .on_prepaint(move |bounds, _, _| trigger.set(Some(bounds)))
                    .child(if creating {
                        primary
                    } else {
                        split_button("new-pull-primary", primary, true, menu)
                    }),
            )
            .into_any_element()
    }

    fn create_menu(&self, creating: bool, over_limits: bool, this: &Entity<Self>) -> AnyElement {
        let mut menu = crate::ui::pull_request::menu_shell("new-pull-menu");
        let create = {
            let this = this.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |view, cx| view.create(false, cx));
            }
        };
        let draft = {
            let this = this.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |view, cx| view.create(true, cx));
            }
        };
        menu = menu
            .child(crate::ui::pull_request::menu_item(
                "new-pull-menu-create",
                "icons/icon-git-pull-request.svg",
                "Create pull request",
                !creating && !over_limits,
                create,
            ))
            .child(crate::ui::pull_request::menu_item(
                "new-pull-menu-draft",
                "icons/file-text.svg",
                "Create as draft",
                !creating && !over_limits,
                draft,
            ));
        let trigger = self.create_menu_trigger.clone();
        let close = this.clone();
        menu_layer("new-pull-menu-layer", menu, &trigger, move |_, _, cx| {
            close.update(cx, |view, cx| {
                view.primary_menu = false;
                cx.notify();
            });
        })
    }
}

/// A labelled box: the design's `label > span` pair above a field. `note` sits
/// at the label's right edge — the Azure character count, when there is one.
fn labeled_field(
    label: &'static str,
    note: Option<AnyElement>,
    field: impl IntoElement,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_dim())
                        .child(label),
                )
                .child(div().flex_1())
                .children(note),
        )
        .child(field)
        .into_any_element()
}

/// The Azure limit beside a field's label: the count and the cap, in the
/// danger ink once the value is past it.
fn limit_note(selector: &'static str, count: usize, max: usize) -> AnyElement {
    let over = count > max;
    div()
        .debug_selector(move || selector.into())
        .text_size(px(theme::font_meta()))
        .font_family(SharedString::from(theme::code_font()))
        .text_color(if over {
            theme::DANGER
        } else {
            theme::text_faint()
        })
        .child(format!("{count} / {max} characters"))
        .into_any_element()
}

/// What the preview can say: the branch pair is not a pair yet, the compare is
/// still out, it found nothing, or it has rows.
enum PreviewState<'a> {
    NoPair,
    Waiting,
    Nothing,
    Ready(&'a ComparePreview),
}

impl PreviewState<'_> {
    /// The counts the tab labels carry, when there are any.
    fn counts(&self) -> (usize, usize) {
        match self {
            PreviewState::Ready(preview) => (preview.files.len(), preview.commits.len()),
            _ => (0, 0),
        }
    }
}

fn plain_state(title: &'static str, detail: &'static str) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(empty_state(title, detail))
        .into_any_element()
}

fn empty_state(title: &'static str, detail: &'static str) -> AnyElement {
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

/// The day label a preview commit sits under, matching the History list's
/// "Today" / "Yesterday" / "Dec 18" headings.
fn commit_day_label(iso: Option<&str>) -> String {
    let Some(at) = iso
        .and_then(|iso| chrono::DateTime::parse_from_rfc3339(iso).ok())
        .map(|at| at.with_timezone(&chrono::Local))
    else {
        return "Earlier".to_string();
    };
    let today = chrono::Local::now().date_naive();
    let day = at.date_naive();
    if day == today {
        "Today".to_string()
    } else if today.pred_opt() == Some(day) {
        "Yesterday".to_string()
    } else {
        day.format("%b %e").to_string()
    }
}

/// The avatar initials a History row shows for the commit's author.
fn commit_initials(author: Option<&str>) -> String {
    let Some(author) = author.filter(|author| !author.trim().is_empty()) else {
        return "?".to_string();
    };
    let parts: Vec<&str> = author.split_whitespace().collect();
    match parts.as_slice() {
        [only] => only
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string(),
        [first, .., last] => format!(
            "{}{}",
            first.chars().next().unwrap_or('?').to_uppercase(),
            last.chars().next().unwrap_or('?').to_uppercase()
        ),
        [] => "?".to_string(),
    }
}

fn split_path(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name.to_string()),
        None => (String::new(), path.to_string()),
    }
}

/// The shared branch dropdown, seated in the form: the trigger is the pill and
/// the panel floats under it.
fn build_branch_picker(
    store: &Entity<Store>,
    side: BranchSide,
    window: &mut Window,
    cx: &mut Context<NewPullView>,
) -> Entity<FilteredPicker> {
    let (trigger_label, trigger_id, panel_id) = match side {
        BranchSide::Source => ("Source branch", "new-pull-source", "new-pull-branch-menu"),
        BranchSide::Base => ("Base branch", "new-pull-base", "new-pull-branch-menu-base"),
    };
    let spec = PickerSpec {
        key: trigger_label,
        trigger_label,
        filter_placeholder: "Filter branches",
        icons: PICKER_ICONS,
        trigger_icon: Some("icons/icon-source-branch.svg"),
        provider_badge: false,
        refresh: false,
        refresh_label: "",
        stop_trigger_mousedown: true,
        visible_rows: 8,
        selected_accent: true,
        overlay: true,
        anchor: OverlayAnchor::Field,
        trigger_scale: TriggerScale::Compact,
        trigger_rounded_lg: false,
        trigger_min_h: Some(shell::CONTROL_HEIGHT),
        panel_chrome: PanelChrome::Menus,
        trigger_id: Some(trigger_id),
        panel_id: Some(panel_id),
        filter_selector: Some("new-pull-branch-filter"),
        list_id: Some("new-pull-branch-list"),
    };
    let pick_store = store.clone();
    let picker = cx.new(|cx| {
        // the real source goes in at construction; nothing can ask the picker
        // for rows before this builder returns, so no placeholder exists
        let data_store = store.clone();
        FilteredPicker::new(
            spec,
            PickerTarget::Callback(Box::new(move |value, _window, cx| {
                let Some(form) = pick_store.read(cx).new_pull.clone() else {
                    return;
                };
                let (head, base) = match side {
                    BranchSide::Source => (value.to_string(), form.base),
                    BranchSide::Base => (form.head, value.to_string()),
                };
                pick_store.update(cx, |store, cx| store.set_new_pull_branches(head, base, cx));
            })),
            Box::new(move |filter: &str, window: &Window, cx: &gpui::App| {
                branch_picker_data(&data_store, side, filter, window, cx)
            }),
            window,
            cx,
        )
    });
    picker.update(cx, |picker, cx| {
        picker.observe_entity(store, cx);
    });
    picker
}

/// One render's worth of the branch list: locals first, the inert "Remote"
/// group label before the first remote, and the current side's branch ticked.
fn branch_picker_data(
    store: &Entity<Store>,
    side: BranchSide,
    filter: &str,
    window: &Window,
    cx: &gpui::App,
) -> PickerData {
    let store_read = store.read(cx);
    let form = store_read.new_pull.clone();
    let current = form
        .as_ref()
        .map(|form| match side {
            BranchSide::Source => form.head.clone(),
            BranchSide::Base => form.base.clone(),
        })
        .unwrap_or_default();
    let filter = filter.to_lowercase();
    let mut rows = Vec::new();
    let mut remotes_labeled = false;
    for branch in &store_read.branches {
        if !filter.is_empty() && !branch.name.to_lowercase().contains(&filter) {
            continue;
        }
        let is_remote = branch.kind == warp_station_core::model::GitBranchKind::Remote;
        if is_remote && !remotes_labeled {
            remotes_labeled = true;
            rows.push(PickerRow::Group {
                id: "new-pull-branch-group-remote".into(),
                label: "Remote".into(),
                selector: Some("new-pull-branch-group-remote".into()),
            });
        }
        rows.push(PickerRow::Item(PickerItem {
            id: format!("new-pull-branch-{}", branch.name),
            selector: format!("new-pull-branch-{}", branch.name),
            value: branch.name.clone(),
            label: crate::ui::branch_label(
                &branch.name,
                crate::ui::branch_row_label_width(BRANCH_PANEL_MIN_W),
                window,
            ),
            selected: branch.name == current,
            muted: is_remote,
            trailing_delete: None,
        }));
    }
    if rows.is_empty() {
        rows.push(PickerRow::Item(PickerItem {
            id: "new-pull-branch-empty".into(),
            selector: "new-pull-branch-empty".into(),
            value: String::new(),
            label: "No branches yet".into(),
            selected: false,
            muted: true,
            trailing_delete: None,
        }));
    }
    PickerData {
        body: PickerBody::Rows(rows),
        selected: Selection {
            value: current.clone(),
            label: if current.is_empty() {
                "Select a branch".to_string()
            } else {
                crate::ui::branch_label(
                    &current,
                    crate::ui::branch_trigger_label_width(BRANCH_PILL_W),
                    window,
                )
            },
            badge: None,
        },
        footer: None,
        fonts: theme::active_tokens(),
        accent: theme::accent_ink(),
        show_tooltips: store_read.settings_with(|settings| settings.general.show_tooltips),
        refreshing: false,
    }
}
