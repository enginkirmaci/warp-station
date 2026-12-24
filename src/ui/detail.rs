//! The detail pane: the one place a repository opens. A head with its identity
//! row, the branch shelf (selector, git verbs, PR shortcut and remote links),
//! a tab strip, and the open tab under it. What used to be a rail and a bottom
//! sheet are tabs here, so nothing ever floats over the list.

use crate::store::{Store, WorkspaceTab};
use crate::theme;
use crate::ui::azure_pull::AzurePullView;
use crate::ui::azure_tab::AzureView;
use crate::ui::changes::ChangesView;
use crate::ui::issue_detail::IssueDetailView;
use crate::ui::launchers;
use crate::ui::merge::MergePage;
use crate::ui::new_pull::NewPullView;
use crate::ui::overview::{self, HeadState, HeadTriggers, RepoMenu};
use crate::ui::pr_issues::ItemListView;
use crate::ui::pull_request::PullRequestView;
use crate::ui::readme::ReadmeView;
use crate::ui::repos::ReposPage;
use crate::ui::status_progress_line;
use crate::ui::worktrees::WorktreesView;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, FontWeight, SharedString, Window, div, px};
use gpui_kit::component::input::InputState;
use std::rc::Rc;
use warpui_kit_core::{motion, pane_nav::PaneNav, shell};

/// The tabs' views. They read the selected repo from the store, so one set
/// serves every repo and repo tab.
pub struct DetailViews {
    pub changes: Entity<ChangesView>,
    pub pulls: Entity<ItemListView>,
    pub issues: Entity<ItemListView>,
    pub pipelines: Entity<AzureView>,
    /// The Overview's README card.
    readme: Entity<ReadmeView>,
    /// The merge editor, shown over the body while a stopped operation is
    /// being resolved.
    pub merge: Entity<MergePage>,
    /// The repository's linked checkouts.
    pub worktrees: Entity<WorktreesView>,
}

impl DetailViews {
    pub fn new(
        store: &Entity<Store>,
        pane_nav: Rc<PaneNav>,
        window: &mut Window,
        cx: &mut Context<ReposPage>,
    ) -> Self {
        let pull = cx.new(|cx| PullRequestView::new(store.clone(), pane_nav.clone(), window, cx));
        let new_pull = cx.new(|cx| NewPullView::new(store.clone(), window, cx));
        let azure_pull =
            cx.new(|cx| AzurePullView::new(store.clone(), pane_nav.clone(), window, cx));
        let issue_detail = cx.new(|cx| IssueDetailView::new(store.clone(), cx));
        Self {
            changes: cx
                .new(|cx| ChangesView::with_pane_nav(store.clone(), pane_nav.clone(), window, cx)),
            pulls: cx.new(|cx| {
                ItemListView::new(
                    store.clone(),
                    pull.clone(),
                    azure_pull.clone(),
                    new_pull.clone(),
                    issue_detail.clone(),
                    true,
                    pane_nav.clone(),
                    window,
                    cx,
                )
            }),
            issues: cx.new(|cx| {
                ItemListView::new(
                    store.clone(),
                    pull.clone(),
                    azure_pull.clone(),
                    new_pull,
                    issue_detail,
                    false,
                    pane_nav.clone(),
                    window,
                    cx,
                )
            }),
            pipelines: cx.new(|cx| AzureView::new(store.clone(), pane_nav.clone(), cx)),
            readme: cx.new(|cx| ReadmeView::new(store.clone(), cx)),
            merge: cx.new(|cx| MergePage::new(store.clone(), cx)),
            worktrees: cx.new(|cx| WorktreesView::new(store.clone(), cx)),
        }
    }

    /// The open pull request's head menus, whichever list tab is showing.
    pub fn close_menus(&self, cx: &mut App) {
        self.pulls.update(cx, |view, cx| view.close_menus(cx));
        self.issues.update(cx, |view, cx| view.close_menus(cx));
    }

    /// Escape, for whichever list tab is showing: its pull request, then its
    /// menu, then its filter.
    pub fn dismiss_list(&self, tab: WorkspaceTab, cx: &mut App) -> bool {
        match tab {
            WorkspaceTab::PullRequests => self.pulls.update(cx, |view, cx| view.dismiss(cx)),
            WorkspaceTab::Issues => self.issues.update(cx, |view, cx| view.dismiss(cx)),
            WorkspaceTab::Pipelines => self.pipelines.update(cx, |view, cx| view.dismiss(cx)),
            _ => false,
        }
    }

    fn panel(&self, tab: WorkspaceTab) -> Option<AnyElement> {
        Some(match tab {
            WorkspaceTab::Overview => return None,
            WorkspaceTab::Changes | WorkspaceTab::History => {
                self.changes.clone().into_any_element()
            }
            WorkspaceTab::PullRequests => self.pulls.clone().into_any_element(),
            WorkspaceTab::Issues => self.issues.clone().into_any_element(),
            WorkspaceTab::Pipelines => self.pipelines.clone().into_any_element(),
            WorkspaceTab::Worktrees => self.worktrees.clone().into_any_element(),
        })
    }
}

/// The elements the Changes view contributes to the head's branch shelf: the
/// picker with its popup, the git verbs and PR shortcut, and the branch row's
/// context menu. Built by `ReposPage`, because the picker's state lives in
/// `ChangesView` while the row belongs to the head.
pub struct HeadControls {
    pub branch_picker: AnyElement,
    pub git_verbs: AnyElement,
    pub branch_menu: Option<AnyElement>,
}

/// The page's state the pane draws: the inline tag editor, the head's menus and
/// the elements the branch shelf mounts.
pub struct DetailProps<'a> {
    pub tag_draft: Option<&'a Entity<InputState>>,
    pub repo_menu: Option<&'a RepoMenu>,
    pub launch_menu_open: bool,
    /// The head's menu triggers, captured at prepaint.
    pub triggers: &'a HeadTriggers,
    /// The branch shelf's parts from the Changes view.
    pub head: HeadControls,
}

pub fn render(
    store: &Store,
    entities: &Entity<Store>,
    page: &Entity<ReposPage>,
    views: &DetailViews,
    props: DetailProps,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let pane = shell::detail_pane()
        .debug_selector(|| "repos-detail".into())
        .relative();
    let Some(repo) = store.selected_entry() else {
        return pane.child(overview::empty_state()).into_any_element();
    };

    let folder = repo.folder_path.to_string_lossy().to_string();
    let (launchers, enable_github, enable_azure) = store.settings_with(|settings| {
        (
            launchers::launchers(settings, repo),
            settings.repos.enable_github,
            settings.repos.enable_azure_devops,
        )
    });
    let active = store.active_detail_tab();
    let DetailProps {
        tag_draft,
        repo_menu,
        launch_menu_open,
        triggers,
        head:
            HeadControls {
                branch_picker,
                git_verbs,
                branch_menu,
            },
    } = props;
    let head_state = HeadState {
        filled: matches!(active, WorkspaceTab::Overview),
        launch_menu_open,
        star_press: store
            .star_pressed
            .as_ref()
            .filter(|(pressed, _)| *pressed == folder)
            .map(|(_, presses)| *presses),
        triggers: triggers.clone(),
    };

    // a narrow pane wraps the strip instead of pushing its last tabs past the
    // window edge, where they would stop being clickable
    let mut strip = div().flex().flex_row().flex_wrap().mt_2().ml(px(-12.));
    let changes_for_tabs = views.changes.clone();
    for tab in store.detail_tabs() {
        let count = match tab {
            WorkspaceTab::Changes => Some(repo.git_modified_count),
            WorkspaceTab::PullRequests => Some(repo.pull_total()),
            WorkspaceTab::Issues => Some(repo.issue_total()),
            // the listing carries paths and labels even while the tab is
            // hidden, so the strip can count the linked checkouts without
            // opening the tab
            WorkspaceTab::Worktrees => store
                .worktree_load(&folder)
                .map(|load| load.rows.len() as u32),
            _ => None,
        };
        let target = entities.clone();
        let changes_for_tab = changes_for_tabs.clone();
        let selector = tab.selector();
        strip = strip.child(
            shell::detail_tab(selector, tab.label(), tab == active)
                .debug_selector(move || selector.into())
                .on_click(move |_, _, cx| {
                    target.update(cx, |s, cx| s.select_detail_tab(tab, cx));
                    if tab != WorkspaceTab::Changes {
                        changes_for_tab.update(cx, |view, cx| view.close_stash_sheet(cx));
                    }
                })
                .children(count.filter(|count| *count > 0).map(|count| {
                    let count_selector = format!("{selector}-count");
                    div()
                        .debug_selector(move || count_selector.clone())
                        .text_size(px(theme::font_meta()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text_muted())
                        .child(format!("{count}"))
                })),
        );
    }

    // the branch shelf: the selector, its copy affordance, the sync verbs and
    // the PR shortcut, then the remote links at the right end. It stays on
    // every tab, so the branch's verbs never depend on the open tab's body.
    let shelf = div()
        .mt_2()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .min_h(px(36.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .flex_shrink_0()
                .child(branch_picker)
                .children(overview::branch_copy_button(repo, entities)),
        )
        .child(git_verbs)
        .child(div().flex_1())
        .children(overview::remote_links(
            enable_github && overview::repo_web_url(store, repo).is_some(),
            enable_azure && overview::repo_azure_url(store, repo).is_some(),
            entities,
            &folder,
        ));

    let head = div()
        .relative()
        .flex_shrink_0()
        .px(px(shell::DETAIL_PADDING))
        .pt_4()
        .border_b_1()
        .border_color(theme::hairline())
        .child(overview::header(
            repo,
            &launchers,
            &head_state,
            entities,
            page,
            &folder,
        ))
        .child(shelf)
        .child(strip)
        .when(store.git_jobs.contains_key(&folder), |head| {
            head.child(status_progress_line("detail-progress", theme::accent()))
        });

    // the merge editor is a mode of the detail, not a tab: it opens from the
    // conflict banner and leaves when a tab is picked
    let merge_open =
        store.merge_editor_open && store.merge_target().as_deref() == Some(folder.as_str());
    let body = div()
        .debug_selector(move || format!("{}-panel", active.selector()))
        .flex_1()
        .min_h_0()
        .child(if merge_open {
            views.merge.clone().into_any_element()
        } else {
            match views.panel(active) {
                Some(panel) => panel,
                None => {
                    overview::render(store, entities, page, tag_draft, &views.readme, window, cx)
                }
            }
        });
    // keyed on what is shown, so a redraw never replays it
    let view = SharedString::from(format!("detail-enter-{folder}-{}", active.selector()));

    // the branch's flow opens the pane, above the repo name, so every tab
    // reads the same path and the name keeps the tab row's rhythm below it
    pane.children(crate::ui::flow_strip::render(entities, cx))
        .child(head)
        .child(motion::enter(view, body))
        // the branch row's context menu rides the pane, so it opens over the
        // selector from any tab
        .children(branch_menu)
        // last, so they paint over the tabs they hang above
        .when(head_state.launch_menu_open, |pane| {
            pane.child(overview::launch_menu(
                &launchers, &folder, entities, page, triggers,
            ))
        })
        .children(
            repo_menu.map(|menu| {
                overview::popup_menu(repo, menu, store, entities, page, &folder, triggers)
            }),
        )
        .into_any_element()
}
