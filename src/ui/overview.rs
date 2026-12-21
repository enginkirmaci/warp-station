//! The Overview tab and the detail head above every tab: the repository's
//! identity with copyable name and branch, its one primary launch and the repo
//! menu up top, then what needs a person, where to open it, its status and what
//! GitHub says about it, as cards in two columns that stack when the pane gets
//! narrow.

use crate::net::GitAction;
use crate::store::{Store, WorkspaceTab};
use crate::theme;
use crate::ui::A11y;
use crate::ui::icon;
use crate::ui::launchers::{self, Launcher};
use crate::ui::readme::ReadmeView;
use crate::ui::repos::ReposPage;
use crate::ui::status_spinner;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Entity, Focusable as _, FontWeight, MouseButton, Pixels, Rgba,
    SharedString, Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::InputState;
use std::cell::Cell;
use std::rc::Rc;
use warp_station_core::rel_time;
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::web::RemoteHost;
use warpui_kit_core::actions::ActionSpec;
use warpui_kit_core::{motion, shell};

/// The head's two menu triggers, captured at prepaint so each menu drops from
/// the button that opened it. The pull-request head owns the same pair; this
/// is the Overview's copy of that mechanism, not a second model.
#[derive(Clone, Default)]
pub struct HeadTriggers {
    pub repo_menu: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    pub launch_menu: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
}

/// The open "⋯" menu: the repo it opened on, because a moved selection closes
/// it and it must never act on another one, and whether Remove took its first
/// click.
pub struct RepoMenu {
    pub folder: String,
    pub remove_armed: bool,
}

/// What the detail head needs beyond the repo.
pub struct HeadState {
    /// The open tab holds no action of its own, so the launch is the primary.
    pub filled: bool,
    pub launch_menu_open: bool,
    /// Bumped by each press on the star, so only a press makes it jump.
    pub star_press: Option<u64>,
    /// The head's menu triggers, captured at prepaint.
    pub triggers: HeadTriggers,
}

/// The Overview tab for the selected repo: what needs a person, where to open
/// it, then its status and what GitHub says about it, as cards in two columns
/// that stack when the pane gets narrow, with the README as a card below them.
pub fn render(
    store: &Store,
    entities: &Entity<Store>,
    page: &Entity<ReposPage>,
    tag_draft: Option<&Entity<InputState>>,
    readme: &Entity<ReadmeView>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let body = div()
        .id("overview")
        .debug_selector(|| "overview".into())
        .size_full()
        .overflow_y_scroll();
    let Some(repo) = store.selected_entry() else {
        return body.child(empty_state()).into_any_element();
    };
    let folder = repo.folder_path.to_string_lossy().to_string();
    let launchers = store.settings_with(|settings| launchers::launchers(settings, repo));
    let github = store.settings_with(|settings| settings.repos.enable_github);
    // The head owns the primary launch; the card lists every way in, the
    // primary included, so the editor always has a tile here too.
    let left = div()
        .flex_1()
        .min_w(px(320.))
        .flex()
        .flex_col()
        .gap_4()
        .child(needs_you_section(store, repo, github, entities))
        .child(open_in_section(&launchers, &folder, entities));
    let right = div()
        .flex_1()
        .min_w(px(320.))
        .flex()
        .flex_col()
        .gap_4()
        .child(status_section(
            repo, page, tag_draft, entities, &folder, store, window, cx,
        ))
        .child(details_section(store, repo, entities));
    body.child(
        div()
            .max_w(px(warpui_kit_core::shell::GRID_WIDTH))
            .p(px(warpui_kit_core::shell::DETAIL_PADDING))
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_4()
                    .child(left)
                    .child(right),
            )
            .child(readme.clone()),
    )
    .into_any_element()
}

pub(crate) fn empty_state() -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_muted())
        .child("No repositories yet")
        .into_any_element()
}

/// A square quiet button of the head.
fn head_icon(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    warpui_kit_core::controls::icon_button(id, label).debug_selector(move || id.into())
}

/// The head's top row: star, copyable name, copyable branch, then the verbs.
/// The open tab owns the one filled action, so Open in VS Code only fills on
/// Overview. Refresh is not repeated here; the list head owns it.
pub(crate) fn header(
    repo: &RepoEntry,
    launchers: &[Launcher],
    state: &HeadState,
    entities: &Entity<Store>,
    page: &Entity<ReposPage>,
    folder: &str,
) -> AnyElement {
    let triggers = &state.triggers;
    let favorite = repo.is_favorite();
    let star_press = state.star_press;
    let star_target = entities.clone();
    let star_folder = folder.to_string();
    let title_target = entities.clone();
    let title_name = repo.name.clone();
    let branch = repo.git_branch_name.clone();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(36.))
        .child(
            div()
                .id("insp-star")
                .debug_selector(|| "insp-star".into())
                .a11y_button(if favorite {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                })
                .cursor_pointer()
                .flex_shrink_0()
                .size(px(24.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .hover(|d| d.bg(theme::raised()))
                .on_click(move |_, _, cx| {
                    star_target.update(cx, |s, cx| s.toggle_favorite(&star_folder, cx));
                })
                .child(match star_press.filter(|_| favorite) {
                    Some(press) => motion::pop(
                        SharedString::from(format!("insp-star-pop-{press}")),
                        icon(
                            "icons/icon-star-filled.svg",
                            px(theme::icon_medium()),
                            theme::accent_ink(),
                        ),
                    ),
                    None => icon(
                        if favorite {
                            "icons/icon-star-filled.svg"
                        } else {
                            "icons/icon-star.svg"
                        },
                        px(theme::icon_medium()),
                        if favorite {
                            theme::accent_ink()
                        } else {
                            theme::star_muted()
                        },
                    )
                    .into_any_element(),
                }),
        )
        .child(
            div()
                .id("insp-title-copy")
                .debug_selector(|| "insp-title-copy".into())
                .a11y_button("Copy repository name")
                .tooltip(crate::ui::tooltip_text("Copy repository name"))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .flex_shrink(1.)
                .h(px(30.))
                .ml(px(-4.))
                .px(px(4.))
                .rounded(px(6.))
                .group("insp-title-copy")
                .hover(|d| d.bg(theme::raised()))
                .on_click(move |_, _, cx| {
                    copy_with_toast(
                        title_name.clone(),
                        "Repository name copied",
                        &title_target,
                        cx,
                    );
                })
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(theme::font_screen_title()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(repo.name.clone()),
                )
                .child(
                    icon(
                        "icons/icon-copy.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    )
                    .opacity(0.)
                    .group_hover("insp-title-copy", |d| d.opacity(1.)),
                ),
        )
        .child({
            let target = entities.clone();
            let copy_name = branch.clone();
            div()
                .id("insp-branch-copy")
                .debug_selector(|| "insp-branch-copy".into())
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(26.))
                .px(px(8.))
                .rounded(px(6.))
                .bg(theme::well())
                .flex_shrink_0()
                .group("insp-branch-copy")
                .when_some(branch, |chip, name| {
                    chip.a11y_button(format!("Copy branch name {name}"))
                        .tooltip(crate::ui::tooltip_text("Copy branch name"))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::raised()))
                        .on_click(move |_, _, cx| {
                            if let Some(name) = copy_name.clone() {
                                copy_with_toast(name, "Branch name copied", &target, cx);
                            }
                        })
                })
                .child(icon(
                    "icons/icon-source-branch.svg",
                    px(theme::icon_tiny()),
                    theme::BRANCH,
                ))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text_dim())
                        .child(SharedString::from(
                            repo.git_branch_name
                                .clone()
                                .unwrap_or_else(|| "detached".into()),
                        )),
                )
                .when(repo.git_branch_name.is_some(), |chip| {
                    chip.child(
                        icon(
                            "icons/icon-copy.svg",
                            px(theme::icon_tiny()),
                            theme::text_muted(),
                        )
                        .opacity(0.)
                        .group_hover("insp-branch-copy", |d| d.opacity(1.)),
                    )
                })
        })
        .child(div().flex_1().min_w_0())
        .children(
            launchers
                .first()
                .map(|primary| primary_action(primary, state.filled, folder, entities)),
        )
        .when(launchers.len() > 1, |row| {
            row.child(launch_toggle(state.filled, page, triggers))
        })
        .child(
            div()
                .flex_shrink_0()
                // the trigger's own bounds, so the menu drops from the button
                .on_prepaint({
                    let capture = triggers.repo_menu.clone();
                    move |bounds, _, _| capture.set(Some(bounds))
                })
                .child(
                    head_icon("insp-more", "Repository menu")
                        // keep the window's outside-click dismissal from seeing this
                        // press: it must toggle, not close-then-reopen
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click({
                            let target = page.clone();
                            let path = folder.to_string();
                            move |_, _, cx| {
                                target.update(cx, |this, cx| this.toggle_repo_menu(&path, cx));
                            }
                        })
                        .child(icon(
                            "icons/icon-ellipsis-vertical.svg",
                            px(theme::icon_small()),
                            theme::text_dim(),
                        )),
                ),
        )
        .into_any_element()
}

/// The primary's split half: every other launcher.
fn launch_toggle(filled: bool, page: &Entity<ReposPage>, triggers: &HeadTriggers) -> AnyElement {
    let target = page.clone();
    let (fill, hover, ink, edge) = if filled {
        (
            theme::accent(),
            theme::accent_hover(),
            theme::on_accent(),
            theme::accent(),
        )
    } else {
        (
            theme::panel(),
            theme::raised(),
            theme::text_dim(),
            theme::line_strong(),
        )
    };
    div()
        .flex_shrink_0()
        // the trigger's own bounds, so the menu drops from the split button
        .on_prepaint({
            let capture = triggers.launch_menu.clone();
            move |bounds, _, _| capture.set(Some(bounds))
        })
        .child(
            div()
                .id("insp-launch-menu")
                .debug_selector(|| "insp-launch-menu".into())
                .a11y_button("Other apps")
                .cursor_pointer()
                .flex_shrink_0()
                .ml(px(-10.))
                .w(px(30.))
                .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                .rounded_r(px(6.))
                .border_1()
                .border_l_0()
                .border_color(edge)
                .bg(fill)
                .flex()
                .items_center()
                .justify_center()
                .hover(move |d| d.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    target.update(cx, |this, cx| this.toggle_launch_menu(cx));
                })
                .child(icon(
                    "icons/icon-chevron-down.svg",
                    px(theme::icon_tiny()),
                    ink,
                )),
        )
        .into_any_element()
}

/// The split button's menu: every launcher with its key.
pub(crate) fn launch_menu(
    launchers: &[Launcher],
    folder: &str,
    entities: &Entity<Store>,
    page: &Entity<ReposPage>,
    triggers: &HeadTriggers,
) -> AnyElement {
    let mut menu = menu_panel("insp-launch-list");
    for launcher in launchers {
        let target = entities.clone();
        let close = page.clone();
        let path = folder.to_string();
        let launch = launcher.launch.clone();
        menu = menu.child(
            div()
                .id(SharedString::from(format!("launch-{}", launcher.label)))
                .a11y_menu_item(launcher.label)
                .cursor_pointer()
                .h(px(32.))
                .px_2()
                .rounded(px(6.))
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(theme::font_control()))
                .text_color(theme::text())
                .hover(|d| d.bg(theme::line_strong()))
                .on_click(move |_, _, cx| {
                    launch.run(&path, &target, cx);
                    close.update(cx, |this, cx| this.close_popups(cx));
                })
                .child(icon(
                    launcher.icon,
                    px(theme::icon_small()),
                    theme::text_dim(),
                ))
                .child(div().flex_1().child(launcher.label))
                .child(keycap(
                    format!("Shift {}", launcher.key),
                    theme::text_dim(),
                    theme::key_border(),
                )),
        );
    }
    menu_layer("insp-launch-catcher", menu, &triggers.launch_menu, page)
}

/// A head menu over a pane-sized catcher: the card hangs off the trigger's own
/// bounds (captured at prepaint), and a press anywhere else takes it down —
/// the pull-request head's `menu_layer`, so Station draws one menu model.
fn menu_layer(
    id: &'static str,
    menu: gpui::Stateful<gpui::Div>,
    trigger: &Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    page: &Entity<ReposPage>,
) -> AnyElement {
    let page = page.clone();
    crate::ui::pull_request::menu_layer(id, menu, trigger, move |_, _, cx| {
        page.update(cx, |this, cx| this.close_popups(cx));
    })
}

/// A menu's panel, hanging from the trigger that opened it.
fn menu_panel(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w(px(300.))
        .p(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::line_strong())
        .bg(theme::popup())
        .shadow_lg()
        // presses inside must not reach the pane under it, or the window's
        // outside-click dismissal before the row's own click lands
        .occlude()
        .flex()
        .flex_col()
        .gap(px(2.))
}

/// One repository verb, shared by the head's "⋯" card and the list row's
/// card so the two surfaces cannot drift. The label, icon and shortcut live
/// with the action; `keys` is the chord the window's handler and the
/// shortcut sheet answer, printed at the row's right edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RepoVerb {
    Refresh,
    CopyFolderPath,
    CopyGitHubUrl,
    CopyAzureUrl,
    OpenGitHub,
    OpenAzure,
    Favorite(bool),
    Archive(bool),
    OpenInTab,
    OpenChanges,
}

impl RepoVerb {
    /// The row's stable debug selector.
    pub(crate) fn id(&self) -> &'static str {
        match self {
            Self::Refresh => "insp-menu-refresh",
            Self::CopyFolderPath => "insp-menu-copy-path",
            Self::CopyGitHubUrl => "insp-menu-copy-url",
            Self::CopyAzureUrl => "insp-menu-copy-azure-url",
            Self::OpenGitHub => "insp-menu-github",
            Self::OpenAzure => "insp-menu-azure",
            Self::Favorite(_) => "insp-menu-favorite",
            Self::Archive(_) => "insp-menu-archive",
            Self::OpenInTab => "repo-menu-open-tab",
            Self::OpenChanges => "repo-menu-open-changes",
        }
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Refresh => "Refresh repository",
            Self::CopyFolderPath => "Copy folder path",
            Self::CopyGitHubUrl => "Copy GitHub URL",
            Self::CopyAzureUrl => "Copy Azure DevOps URL",
            Self::OpenGitHub => "Open on GitHub",
            Self::OpenAzure => "Open on Azure DevOps",
            Self::Favorite(true) => "Remove from favorites",
            Self::Favorite(false) => "Add to favorites",
            Self::Archive(true) => "Restore",
            Self::Archive(false) => "Archive",
            Self::OpenInTab => "Open in tab",
            Self::OpenChanges => "Open Changes",
        }
    }

    pub(crate) fn icon(&self) -> &'static str {
        match self {
            Self::Refresh => "icons/icon-refresh.svg",
            Self::CopyFolderPath | Self::CopyGitHubUrl | Self::CopyAzureUrl => {
                "icons/icon-copy.svg"
            }
            Self::OpenGitHub | Self::OpenAzure => "icons/icon-open-in-new.svg",
            Self::Favorite(_) => "icons/icon-star.svg",
            Self::Archive(_) => "icons/icon-package.svg",
            Self::OpenInTab => "icons/icon-tab-plus.svg",
            Self::OpenChanges => "icons/icon-file-diff.svg",
        }
    }

    /// The shortcut this verb answers to, or `None` where the app binds none:
    /// a row must never print a key that does not exist.
    pub(crate) fn keys(&self) -> Option<&'static str> {
        match self {
            Self::Favorite(_) => Some("Alt F"),
            Self::Archive(_) => Some("Alt A"),
            Self::OpenInTab => Some("Enter"),
            Self::OpenChanges => Some("Alt C"),
            Self::Refresh
            | Self::CopyFolderPath
            | Self::CopyGitHubUrl
            | Self::CopyAzureUrl
            | Self::OpenGitHub
            | Self::OpenAzure => None,
        }
    }

    /// The verb's row in the shared action table: the label, glyph and chord
    /// the rail's menu, the head's menu and the palette all read.
    pub(crate) fn spec(&self) -> ActionSpec {
        let mut spec = ActionSpec::new(self.id(), self.label()).icon(self.icon());
        if let Some(keys) = self.keys() {
            spec = spec.keys(keys);
        }
        spec
    }

    /// Runs the verb on `folder`; the store owns every side effect.
    pub(crate) fn run(&self, entities: &Entity<Store>, folder: &str, cx: &mut gpui::App) {
        match self {
            Self::Refresh => entities.update(cx, |s, cx| s.refresh_panel(cx)),
            Self::CopyFolderPath => {
                copy_with_toast(folder.to_string(), "Folder path copied", entities, cx)
            }
            Self::CopyGitHubUrl => {
                crate::ui::web_links::copy(entities, folder, RemoteHost::GitHub, cx)
            }
            Self::CopyAzureUrl => {
                crate::ui::web_links::copy(entities, folder, RemoteHost::AzureDevOps, cx)
            }
            Self::OpenGitHub => {
                crate::ui::web_links::open(entities, folder, RemoteHost::GitHub, cx)
            }
            Self::OpenAzure => {
                crate::ui::web_links::open(entities, folder, RemoteHost::AzureDevOps, cx)
            }
            Self::Favorite(_) => entities.update(cx, |s, cx| s.toggle_favorite(folder, cx)),
            Self::Archive(_) => entities.update(cx, |s, cx| s.toggle_repo_archived(folder, cx)),
            Self::OpenInTab => entities.update(cx, |s, cx| s.open_repo_tab(folder, cx)),
            Self::OpenChanges => entities.update(cx, |s, cx| {
                s.select_repo(folder, cx);
                s.select_detail_tab(WorkspaceTab::Changes, cx);
            }),
        }
    }
}

/// The row for a shared verb. The card that owns it passes the close it wants
/// behind the action, so the head and the list close their own state.
pub(crate) fn verb_row(
    verb: RepoVerb,
    entities: &Entity<Store>,
    page: &Entity<ReposPage>,
    folder: &str,
    close: fn(&mut ReposPage, &mut gpui::Context<ReposPage>),
) -> AnyElement {
    let target = entities.clone();
    let path = folder.to_string();
    let card = page.clone();
    let id = verb.id();
    let icon_path = verb.icon();
    let label = verb.label();
    let keys = verb.keys();
    crate::ui::pull_request::menu_item_keyed(id, icon_path, label, keys, true, move |_, _, cx| {
        verb.run(&target, &path, cx);
        card.update(cx, close);
    })
}

/// The web URL a repository's card offers: the scanned entry's, else the live
/// snapshot's (`gh` names the page once it answers). One rule for both cards.
pub(crate) fn repo_web_url(store: &Store, repo: &RepoEntry) -> Option<String> {
    repo.github_web_url
        .clone()
        .or_else(|| store.selected_github_url())
}

/// The Azure DevOps page for a repository: the snapshot's link when the pass
/// named it, otherwise the coordinates of its origin remote. `None` when the
/// repository has no Azure remote.
pub(crate) fn repo_azure_url(store: &Store, repo: &RepoEntry) -> Option<String> {
    let folder = repo.folder_path.to_string_lossy();
    if let Some(url) = store
        .azure_by_folder
        .get(folder.as_ref())
        .and_then(|snapshot| snapshot.url.clone())
    {
        return Some(url);
    }
    let custom_base = store.settings_with(|settings| settings.repos.azure_devops_url.clone());
    let remote = warp_station_core::azure::remote_for(&repo.folder_path, &custom_base)?;
    Some(format!(
        "{}/{}/_git/{}",
        remote.base_url.trim_end_matches('/'),
        remote.project,
        remote.repository
    ))
}

/// One host's link group: the open verb, a hairline and the copy icon. The
/// copy icon and hairline sit in the layout at all times and appear only while
/// the group is hovered; the group's hover area covers them, so moving the
/// pointer from the label to the icon never hides it. Every state keeps the
/// row from shifting.
fn remote_link(host: RemoteHost, entities: &Entity<Store>, folder: &str) -> AnyElement {
    let (open_id, copy_id, label, copy_label, group) = match host {
        RemoteHost::GitHub => (
            "detail-open-github",
            "detail-copy-github",
            "Open on GitHub",
            "Copy GitHub link",
            "detail-github-link",
        ),
        RemoteHost::AzureDevOps => (
            "detail-open-azure",
            "detail-copy-azure",
            "Open on Azure DevOps",
            "Copy Azure DevOps link",
            "detail-azure-link",
        ),
    };
    let open_target = entities.clone();
    let open_folder = folder.to_string();
    let copy_target = entities.clone();
    let copy_folder = folder.to_string();
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .group(group)
        .child(
            div()
                .id(open_id)
                .debug_selector(move || open_id.into())
                .a11y_button(label)
                .tooltip(crate::ui::tooltip_text(label))
                .cursor_pointer()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(26.))
                .px(px(8.))
                .rounded(px(6.))
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .hover(|d| d.bg(theme::raised()).text_color(theme::text()))
                .on_click(move |_, _, cx| {
                    crate::ui::web_links::open(&open_target, &open_folder, host, cx);
                })
                .child(icon(
                    "icons/icon-open-in-new.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ))
                .child(label),
        )
        .child(
            div()
                .w(px(1.))
                .h(px(12.))
                .bg(theme::hairline())
                .opacity(0.)
                .group_hover(group, |d| d.opacity(1.)),
        )
        .child(
            div()
                .id(copy_id)
                .debug_selector(move || copy_id.into())
                .a11y_button(copy_label)
                .tooltip(crate::ui::tooltip_text(copy_label))
                .cursor_pointer()
                .flex_shrink_0()
                .size(px(24.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover(group, |d| d.opacity(1.))
                .hover(|d| d.bg(theme::raised()))
                .on_click(move |_, _, cx| {
                    crate::ui::web_links::copy(&copy_target, &copy_folder, host, cx);
                })
                .child(icon(
                    "icons/icon-copy.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                )),
        )
        .into_any_element()
}

/// The enabled remote links at the right end of the detail head's summary
/// line. GitHub needs the integration on and the repo's web URL; Azure DevOps
/// needs its integration on and an Azure remote. The URLs passed here only
/// decide whether a host has a link; the click resolves the page itself.
pub(crate) fn remote_links(
    github: bool,
    azure: bool,
    entities: &Entity<Store>,
    folder: &str,
) -> Option<AnyElement> {
    if !github && !azure {
        return None;
    }
    let mut row = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(4.))
        .ml_auto();
    if github {
        row = row.child(remote_link(RemoteHost::GitHub, entities, folder));
    }
    if azure {
        row = row.child(remote_link(RemoteHost::AzureDevOps, entities, folder));
    }
    Some(row.into_any_element())
}

/// The header's "⋯" menu: the repo verbs, in a popup hanging from the header.
pub(crate) fn popup_menu(
    repo: &RepoEntry,
    state: &RepoMenu,
    store: &Store,
    entities: &Entity<Store>,
    page: &Entity<ReposPage>,
    folder: &str,
    triggers: &HeadTriggers,
) -> AnyElement {
    let archived = repo.is_archived();
    let favorite = repo.is_favorite();
    let (enable_github, enable_azure) = store.settings_with(|settings| {
        (
            settings.repos.enable_github,
            settings.repos.enable_azure_devops,
        )
    });
    let github = enable_github && repo_web_url(store, repo).is_some();
    let azure = enable_azure && repo_azure_url(store, repo).is_some();
    let mut menu = menu_panel("insp-repo-menu");

    menu = menu.child(verb_row(
        RepoVerb::CopyFolderPath,
        entities,
        page,
        folder,
        ReposPage::close_repo_menu,
    ));
    // a GitHub snapshot names the page once `gh` answers; the scanned entry's
    // own URL fills the gap a repo without `gh` would otherwise fall into
    if github {
        menu = menu.child(verb_row(
            RepoVerb::CopyGitHubUrl,
            entities,
            page,
            folder,
            ReposPage::close_repo_menu,
        ));
        menu = menu.child(verb_row(
            RepoVerb::OpenGitHub,
            entities,
            page,
            folder,
            ReposPage::close_repo_menu,
        ));
    }
    if azure {
        menu = menu.child(verb_row(
            RepoVerb::CopyAzureUrl,
            entities,
            page,
            folder,
            ReposPage::close_repo_menu,
        ));
        menu = menu.child(verb_row(
            RepoVerb::OpenAzure,
            entities,
            page,
            folder,
            ReposPage::close_repo_menu,
        ));
    }
    menu = menu.child(div().h(px(1.)).mx(px(4.)).my(px(2.)).bg(theme::hairline()));
    menu = menu.child(verb_row(
        RepoVerb::Favorite(favorite),
        entities,
        page,
        folder,
        ReposPage::close_repo_menu,
    ));
    menu = menu.child(verb_row(
        RepoVerb::Archive(archived),
        entities,
        page,
        folder,
        ReposPage::close_repo_menu,
    ));
    let menu = menu.child(remove_row(state.remove_armed, entities, page));
    menu_layer("insp-repo-catcher", menu, &triggers.repo_menu, page)
}

/// Destructive, so it takes two clicks: the first arms the row, the second
/// removes. `arm` and `close` are the owning card's own state transitions, so
/// the head's menu and the list row's card share one row.
pub(crate) fn remove_row_with(
    armed: bool,
    entities: &Entity<Store>,
    arm: impl Fn(&mut gpui::App) + 'static,
    close: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let target = entities.clone();
    div()
        .id("insp-menu-remove")
        .debug_selector(|| "insp-menu-remove".into())
        .a11y_button(if armed {
            "Confirm remove from repositories"
        } else {
            "Remove from repositories"
        })
        .cursor_pointer()
        .rounded(px(6.))
        .px_2()
        // the resting row is one 32 px line; the armed one carries its second
        // line and takes its height from the content
        .when(!armed, |row| row.h(px(32.)))
        .when(armed, |row| row.py_1p5())
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(theme::font_control()))
        .text_color(theme::DANGER)
        .when(armed, |row| row.bg(theme::tint(theme::DANGER)))
        .hover(|d| d.bg(theme::tint(theme::DANGER)))
        .on_click(move |_, _, cx| {
            if armed {
                target.update(cx, |s, cx| s.remove_from_repositories(cx));
                close(cx);
            } else {
                arm(cx);
            }
        })
        .child(icon(
            "icons/icon-trash.svg",
            px(theme::icon_small()),
            theme::DANGER,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(if armed {
                    "Remove from repositories?"
                } else {
                    "Remove from repositories"
                })
                .when(armed, |row| {
                    row.child(
                        div()
                            .text_size(px(theme::font_mono_meta()))
                            .child("Click again to confirm"),
                    )
                }),
        )
        .into_any_element()
}

/// The head's card row: remove takes two clicks and closes the head card.
fn remove_row(armed: bool, entities: &Entity<Store>, page: &Entity<ReposPage>) -> AnyElement {
    let arm_page = page.clone();
    let close_page = page.clone();
    remove_row_with(
        armed,
        entities,
        move |cx| arm_page.update(cx, |this, cx| this.arm_repo_remove(cx)),
        move |cx| close_page.update(cx, |this, cx| this.close_repo_menu(cx)),
    )
}

/// Copies `text` and confirms it with a toast.
pub(crate) fn copy_with_toast(
    text: String,
    toast: &'static str,
    store: &Entity<Store>,
    cx: &mut App,
) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    store.update(cx, |s, cx| {
        s.notify_success(toast);
        cx.notify();
    });
}

/// `~/developments/foo` rather than the absolute path: the home prefix carries
/// no information.
pub(crate) fn display_path(repo: &RepoEntry) -> String {
    let path = repo.folder_path.to_string_lossy().to_string();
    for key in ["HOME", "USERPROFILE"] {
        let Some(home) = std::env::var_os(key) else {
            continue;
        };
        let home = home.to_string_lossy();
        if let Some(rest) = path.strip_prefix(home.as_ref()) {
            return format!("~{rest}");
        }
    }
    path
}

/// What the tag row needs besides the repo: the page's inline editor, the
/// store, and whether the AI tags action is available or already running.
struct TagRow<'a> {
    page: &'a Entity<ReposPage>,
    tag_draft: Option<&'a Entity<InputState>>,
    entities: &'a Entity<Store>,
    folder: &'a str,
    ai_tags: bool,
    ai_busy: bool,
}

fn tag_row(repo: &RepoEntry, target: &TagRow, window: &Window, cx: &App) -> AnyElement {
    let mut row = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(6.))
        .min_h(px(24.));
    for tag in repo.tags.iter().filter(|tag| !is_system_tag(tag)) {
        row = row.child(tag_chip(tag, target.entities, target.folder));
    }
    if let Some(input) = target.tag_draft {
        // the prototype's compact tag box: `.field`, 26 high and 120 wide
        let handle = input.read(cx).focus_handle(cx);
        row = row.child(
            div().w(px(120.)).child(
                warpui_kit_core::field::boxed(
                    "tag-draft-field",
                    &handle,
                    window,
                    px(warpui_kit_core::shell::scaled(26.)),
                )
                .child(warpui_kit_core::field::input(input)),
            ),
        );
    } else {
        let page = target.page.clone();
        row = row.child(
            div()
                .id("insp-add-tag")
                .debug_selector(|| "insp-add-tag".into())
                .a11y_button("Add tag")
                .cursor_pointer()
                .h(px(24.))
                .flex()
                .items_center()
                .text_size(px(theme::font_control()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::accent_ink())
                .on_click(move |_, _, cx| {
                    page.update(cx, |this, cx| this.begin_tag_edit(cx));
                })
                .child("Add tag"),
        );
        if target.ai_tags {
            let store = target.entities.clone();
            let folder = target.folder.to_string();
            let busy = target.ai_busy;
            row = row.child(
                div()
                    .id("insp-ai-tags")
                    .debug_selector(|| "insp-ai-tags".into())
                    .a11y_button(if busy {
                        "Tagging with AI"
                    } else {
                        "Tag with AI"
                    })
                    .tooltip(crate::ui::tooltip_text(
                        "Read the README and add tags with the Warp Agent runtime",
                    ))
                    .cursor_pointer()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if busy {
                        theme::text_muted()
                    } else {
                        theme::accent_ink()
                    })
                    .when(busy, |button| {
                        button.child(status_spinner(
                            SharedString::from("insp-ai-tags-spin"),
                            "icons/icon-spinner.svg",
                            px(theme::icon_tiny()),
                            theme::text_muted(),
                        ))
                    })
                    .when(!busy, |button| {
                        button.child(icon(
                            "icons/icon-wand.svg",
                            px(theme::icon_tiny()),
                            theme::accent_ink(),
                        ))
                    })
                    .on_click(move |_, _, cx| {
                        if busy {
                            return;
                        }
                        store.update(cx, |s, cx| s.generate_repo_tags(&folder, cx));
                    })
                    .child(if busy { "Tagging…" } else { "Tag with AI" }),
            );
        }
    }
    row.into_any_element()
}

/// A user tag. The × stays quiet until the chip is hovered, but its target
/// runs the full chip height.
fn tag_chip(tag: &str, entities: &Entity<Store>, folder: &str) -> AnyElement {
    let target = entities.clone();
    let path = folder.to_string();
    let name = tag.to_string();
    let selector = format!("insp-tag-remove-{tag}");
    div()
        .group("insp-tag")
        .h(px(24.))
        .pl(px(8.))
        .flex()
        .items_center()
        .rounded_full()
        .bg(theme::raised())
        .text_size(px(theme::font_row_meta()))
        .text_color(theme::text_dim())
        .child(SharedString::from(tag.to_string()))
        .child(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .a11y_button(format!("Remove tag {tag}"))
                .cursor_pointer()
                .w(px(18.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::text_muted())
                .opacity(0.45)
                .group_hover("insp-tag", |d| d.opacity(1.))
                .hover(|d| d.text_color(theme::text()))
                .on_click(move |_, _, cx| {
                    target.update(cx, |s, cx| s.toggle_repo_tag(&path, &name, cx));
                })
                .child("×"),
        )
        .into_any_element()
}

/// `favorites` and `archived` are derived flags, not user tags — showing them
/// as removable chips would invite removing them.
fn is_system_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case(warp_station_core::repo_store::FAVORITES_TAG)
        || tag.eq_ignore_ascii_case(warp_station_core::repo_store::ARCHIVED_TAG)
}

/// One label and value of a card.
fn fact(label: &'static str, value: impl IntoElement) -> gpui::Div {
    div()
        .mx_4()
        .min_h(px(34.))
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .w(px(112.))
                .flex_shrink_0()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

/// Branch, how far it is from the remote, HEAD and the tags. The syncing
/// verbs live in Needs you, where the counts that ask for them are.
// the tag editor is an input box, so the section needs the window and the app
// as well as its own data; every one of them is used
#[allow(clippy::too_many_arguments)]
fn status_section(
    repo: &RepoEntry,
    page: &Entity<ReposPage>,
    tag_draft: Option<&Entity<InputState>>,
    entities: &Entity<Store>,
    folder: &str,
    store: &Store,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let branch = repo
        .git_branch_name
        .clone()
        .unwrap_or_else(|| "detached".into());
    let ahead = repo.git_to_push_count;
    let behind = repo.git_to_pull_count;
    let fetched = repo
        .git_last_fetch_at
        .map(rel_time::format)
        .unwrap_or_else(|| "never fetched".into());

    let branch_line = div()
        .id("insp-branch")
        .debug_selector(|| "insp-branch".into())
        .flex()
        .items_center()
        .gap(px(5.))
        .min_w_0()
        .h(px(26.))
        .px(px(6.))
        .ml(px(-6.))
        .rounded(px(5.))
        .font_family(theme::code_font())
        .text_size(px(theme::font_mono_meta()))
        .text_color(theme::text_dim())
        .group("insp-branch")
        .when_some(repo.git_branch_name.clone(), |line, name| {
            let target = entities.clone();
            line.a11y_button(format!("Copy branch name {name}"))
                .tooltip(crate::ui::tooltip_text("Copy branch name"))
                .cursor_pointer()
                .hover(|d| d.bg(theme::raised()).text_color(theme::text()))
                .on_click(move |_, _, cx| {
                    copy_with_toast(name.clone(), "Branch name copied", &target, cx);
                })
        })
        .child(icon(
            "icons/icon-source-branch.svg",
            px(theme::icon_tiny()),
            theme::BRANCH,
        ))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(SharedString::from(branch)),
        )
        .when(repo.git_branch_name.is_some(), |line| {
            line.child(
                icon(
                    "icons/icon-copy.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                )
                .opacity(0.)
                .group_hover("insp-branch", |d| d.opacity(1.)),
            )
        });

    let sync_state = |path: &'static str, count: u32, word: &'static str, tint: Rgba| {
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(theme::font_meta()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(tint)
            .child(icon(path, px(theme::icon_tiny()), tint))
            .child(format!("{count} {word}"))
    };
    let sync = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .when(!repo.git_has_remote, |row| {
            row.child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child("No remote"),
            )
        })
        .when(repo.git_has_remote && !repo.git_branch_published, |row| {
            row.child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child("Not published"),
            )
        })
        .when(repo.git_has_remote && repo.git_branch_published, |row| {
            row.when(behind > 0, |row| {
                row.child(sync_state(
                    "icons/icon-arrow-down.svg",
                    behind,
                    "to pull",
                    theme::BEHIND,
                ))
            })
            .when(ahead > 0, |row| {
                row.child(sync_state(
                    "icons/icon-arrow-up.svg",
                    ahead,
                    "to push",
                    theme::AHEAD,
                ))
            })
            .when(ahead == 0 && behind == 0, |row| {
                row.child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::SUCCESS_BRIGHT)
                        .child("in sync"),
                )
            })
        })
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(format!("fetched {fetched}")),
        );

    // HEAD's subject once the changes pass has answered; the probe's cached
    // commit time is the honest fallback before that. A press opens History at
    // the commit when its hash is known, otherwise on the newest commit.
    let head_commit = store
        .recent_commits
        .first()
        .map(|commit| commit.hash.clone());
    let last_commit = store
        .recent_commits
        .first()
        .map(|commit| commit.subject.clone())
        .or_else(|| repo.git_last_commit_at.map(rel_time::format))
        .unwrap_or_else(|| "—".into());
    let history_target = entities.clone();
    let history_page = page.clone();
    let hash = head_commit;
    let last_commit_line = div()
        .id("insp-last-commit")
        .debug_selector(|| "insp-last-commit".into())
        .a11y_button("Open last commit in History")
        .tooltip(crate::ui::tooltip_text("Open last commit in History"))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(5.))
        .min_w_0()
        .rounded(px(5.))
        .group("insp-last-commit")
        .hover(|d| d.bg(theme::raised()))
        .on_click(move |_, _, cx| {
            history_target.update(cx, |s, cx| s.select_detail_tab(WorkspaceTab::History, cx));
            history_page.update(cx, |page, cx| {
                page.views.changes.update(cx, |view, cx| {
                    view.open_history(cx);
                    if let Some(hash) = hash.as_deref() {
                        view.drill_commit(hash, cx);
                    }
                });
            });
        })
        .child(
            div()
                .min_w_0()
                .text_size(px(theme::font_body()))
                .text_color(theme::text())
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(last_commit),
        )
        .child(
            icon(
                "icons/icon-chevron-right.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            )
            .opacity(0.)
            .group_hover("insp-last-commit", |d| d.opacity(1.)),
        );

    let ai_tags =
        store.settings_with(|settings| settings.repos.auto_tag_with_ai) && store.wand_available();
    let tags = TagRow {
        page,
        tag_draft,
        entities,
        folder,
        ai_tags,
        ai_busy: store.repo_tags_busy(folder),
    };

    shell::card()
        .pb_2()
        .child(shell::card_head("Status"))
        .child(fact("Branch", branch_line))
        .child(fact("Sync", sync))
        .child(fact("Last commit", last_commit_line))
        .child(fact("Tags", tag_row(repo, &tags, window, cx)))
        .into_any_element()
}

/// The first launcher, the default editor unless the settings turned it off:
/// the head's split button, filled when the open tab has no action of its own.
fn primary_action(
    launcher: &Launcher,
    filled: bool,
    folder: &str,
    entities: &Entity<Store>,
) -> AnyElement {
    let target = entities.clone();
    let path = folder.to_string();
    let launch = launcher.launch.clone();
    let (fill, hover, ink, edge) = if filled {
        (
            theme::accent(),
            theme::accent_hover(),
            theme::on_accent(),
            theme::accent(),
        )
    } else {
        (
            theme::panel(),
            theme::raised(),
            theme::text(),
            theme::line_strong(),
        )
    };
    div()
        .id("insp-primary")
        .debug_selector(|| "insp-primary".into())
        .a11y_button(launcher.label)
        .cursor_pointer()
        .flex_shrink_0()
        .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
        .px_3()
        .rounded_l(px(6.))
        .border_1()
        .border_color(edge)
        .bg(fill)
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(theme::font_control()))
        // the fill marks the primary; the label weight stays the family's one
        // button weight, so a filled twin never reads larger than its neighbor
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .hover(move |el| el.bg(hover))
        .on_click(move |_, _, cx| launch.run(&path, &target, cx))
        .child(icon(launcher.icon, px(theme::icon_small()), ink))
        .child(launcher.label)
        .into_any_element()
}

/// Every way to open the repo, keys included — the head's primary too.
fn open_in_section(launchers: &[Launcher], folder: &str, entities: &Entity<Store>) -> AnyElement {
    let mut grid = div().mx_4().my_3().flex().flex_wrap().gap_2();
    for launcher in launchers {
        let target = entities.clone();
        let path = folder.to_string();
        let launch = launcher.launch.clone();
        let selector = format!("insp-launch-{}", launcher.label);
        // The compact label must fit beside its keycap; the full name stays
        // on the tooltip and the accessible name.
        let short = if launcher.short == "Warp Agent" {
            "Agent"
        } else {
            launcher.short
        };
        grid = grid.child(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .a11y_button(launcher.label)
                .cursor_pointer()
                .flex_1()
                .min_w(px(150.))
                .h(px(warpui_kit_core::shell::CONTROL_HEIGHT))
                .px_2p5()
                .rounded(px(6.))
                .border_1()
                .border_color(theme::line_strong())
                .bg(theme::panel())
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(theme::font_control()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .hover(|el| el.bg(theme::raised()))
                .tooltip(crate::ui::tooltip_text(launcher.label))
                .on_click(move |_, _, cx| launch.run(&path, &target, cx))
                .child(icon(
                    launcher.icon,
                    px(theme::icon_small()),
                    theme::text_dim(),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(short),
                )
                .child(keycap(
                    format!("Shift {}", launcher.key),
                    theme::text_dim(),
                    theme::key_border(),
                )),
        );
    }
    shell::card()
        .pb_2()
        .child(shell::card_head("Open in"))
        .child(grid)
        .into_any_element()
}

/// A click handler for a control in a card.
type Action = Box<dyn Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)>;

/// Goes to `tab`.
fn open_tab(entities: &Entity<Store>, tab: WorkspaceTab) -> Action {
    let target = entities.clone();
    Box::new(move |_, _, cx| target.update(cx, |s, cx| s.select_detail_tab(tab, cx)))
}

/// The Overview's first card: one row per thing that wants a person, and
/// nothing else. A tree that is clean and in sync says so instead.
///
/// The counts come from the repo entry immediately; the file split and the
/// latest GitHub item need the passes' answers, so a count row stands in until
/// they land rather than claiming the list is empty.
fn needs_you_section(
    store: &Store,
    repo: &RepoEntry,
    github: bool,
    entities: &Entity<Store>,
) -> AnyElement {
    let folder = repo.folder_path.to_string_lossy();
    let loaded = store.changes_loaded_for.as_deref() == Some(folder.as_ref());
    // the card only names the two totals: reading them off the snapshot's
    // sides keeps a 10k-file tree from cloning every row on each repaint
    let (unstaged, staged) = if loaded {
        store
            .changes()
            .map(|snapshot| (snapshot.unstaged_files.len(), snapshot.staged_files.len()))
            .unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    let snapshot = github
        .then(|| store.github_by_folder.get(folder.as_ref()))
        .flatten();
    let azure = store
        .azure_by_folder
        .get(folder.as_ref())
        .filter(|snapshot| snapshot.available);
    let job = store.git_jobs.get(folder.as_ref()).copied();
    let finished = store.finished_job();
    let branch = repo.git_branch_name.clone().unwrap_or_default();

    let mut rows = div().flex().flex_col();
    let mut any = false;
    let next = |row: AnyElement, any: &mut bool| {
        let first = !*any;
        *any = true;
        div()
            .when(!first, |row| {
                row.border_t_1().border_color(theme::border_light())
            })
            .child(row)
    };

    if repo.git_modified_count > 0 {
        let sub = if loaded {
            format!("{staged} staged · {unstaged} unstaged")
        } else {
            "Review the working tree".to_string()
        };
        rows = rows.child(next(
            needy_row(
                "insp-uncommitted",
                "icons/icon-file-diff.svg",
                theme::CHANGES,
                format!(
                    "{} uncommitted {}",
                    repo.git_modified_count,
                    count_word(repo.git_modified_count, "file", "files")
                ),
                sub,
                needy_link(
                    "insp-commit",
                    "Review",
                    open_tab(entities, WorkspaceTab::Changes),
                ),
            ),
            &mut any,
        ));
    }
    if repo.git_to_pull_count > 0 {
        let sub = match repo.git_last_fetch_at {
            Some(at) => format!("Fetched {}", rel_time::format(at)),
            None => format!("{branch} has commits the local branch does not"),
        };
        rows = rows.child(next(
            needy_row(
                "insp-behind",
                "icons/icon-arrow-down.svg",
                theme::BEHIND,
                format!(
                    "{} {} to pull",
                    repo.git_to_pull_count,
                    count_word(repo.git_to_pull_count, "commit", "commits")
                ),
                sub,
                needy_job_button(
                    "insp-pull",
                    "Pull",
                    GitAction::Pull,
                    "pull",
                    entities,
                    job,
                    finished,
                ),
            ),
            &mut any,
        ));
    }
    if repo.git_to_push_count > 0 {
        rows = rows.child(next(
            needy_row(
                "insp-ahead",
                "icons/icon-arrow-up.svg",
                theme::AHEAD,
                format!(
                    "{} {} to push",
                    repo.git_to_push_count,
                    count_word(repo.git_to_push_count, "commit", "commits")
                ),
                "Not on the remote yet".to_string(),
                needy_job_button(
                    "insp-push",
                    "Push",
                    GitAction::Push,
                    "push",
                    entities,
                    job,
                    finished,
                ),
            ),
            &mut any,
        ));
    }
    if let Some(pull) = snapshot.and_then(|snapshot| snapshot.pulls.first()) {
        let mut bits = Vec::new();
        match (pull.head_ref_name.as_deref(), pull.base_ref_name.as_deref()) {
            (Some(head), Some(base)) if !head.is_empty() && !base.is_empty() => {
                bits.push(format!("{head} → {base}"));
            }
            _ => {}
        }
        if let Some(age) = pull
            .updated_at
            .as_deref()
            .and_then(rel_time::format_rfc3339)
        {
            bits.push(format!("updated {age}"));
        }
        let item = pull.clone();
        let target = entities.clone();
        rows = rows.child(next(
            needy_row(
                &format!("insp-pr-{}", pull.number),
                "icons/icon-git-pull-request.svg",
                theme::PR,
                format!("#{} {}", pull.number, pull.title),
                bits.join(" · "),
                needy_link("insp-open-pr", "Open", {
                    Box::new(move |_, _, cx| {
                        target.update(cx, |s, cx| s.open_pull_request(item.clone(), cx));
                    })
                }),
            ),
            &mut any,
        ));
    } else if let Some(pull) = azure.and_then(|snapshot| snapshot.pulls.first()) {
        let mut bits: Vec<String> = Vec::new();
        if let (Some(head), Some(base)) = (
            pull.source_ref_name.as_deref(),
            pull.target_ref_name.as_deref(),
        ) {
            bits.push(format!(
                "{} → {}",
                head.trim_start_matches("refs/heads/"),
                base.trim_start_matches("refs/heads/")
            ));
        }
        if let Some(state) = pull.state.clone() {
            bits.push(state);
        }
        let item = pull.clone();
        let target = entities.clone();
        rows = rows.child(next(
            needy_row(
                &format!("insp-azure-pr-{}", pull.number),
                "icons/icon-git-pull-request.svg",
                theme::PR,
                format!("!{} {}", pull.number, pull.title),
                bits.join(" · "),
                needy_link("insp-open-azure-pr", "Open", {
                    Box::new(move |_, _, cx| {
                        target.update(cx, |s, cx| s.open_azure_pull(item.clone(), cx));
                    })
                }),
            ),
            &mut any,
        ));
    } else if (github || azure.is_some()) && repo.pull_total() > 0 {
        rows = rows.child(next(
            needy_row(
                "insp-pulls-unloaded",
                "icons/icon-git-pull-request.svg",
                theme::PR,
                format!(
                    "{} open {}",
                    repo.pull_total(),
                    count_word(repo.pull_total(), "pull request", "pull requests")
                ),
                "Waiting for the activity pass".to_string(),
                needy_link(
                    "insp-open-prs",
                    "Open",
                    open_tab(entities, WorkspaceTab::PullRequests),
                ),
            ),
            &mut any,
        ));
    }
    if let Some(issue) = snapshot.and_then(|snapshot| snapshot.issues.first()) {
        let mut bits = issue.labels.clone();
        if let Some(age) = issue
            .updated_at
            .as_deref()
            .and_then(rel_time::format_rfc3339)
        {
            bits.push(age);
        }
        rows = rows.child(next(
            needy_row(
                &format!("insp-issue-{}", issue.number),
                "icons/icon-circle-dot.svg",
                theme::ISSUE,
                format!("#{} {}", issue.number, issue.title),
                bits.join(" · "),
                needy_link(
                    "insp-github-open",
                    "Open",
                    open_tab(entities, WorkspaceTab::Issues),
                ),
            ),
            &mut any,
        ));
    } else if let Some(item) = azure.and_then(|snapshot| snapshot.work_items.first()) {
        let mut bits: Vec<String> = Vec::new();
        if let Some(kind) = item.work_item_type.clone() {
            bits.push(kind);
        }
        if let Some(state) = item.state.clone() {
            bits.push(state);
        }
        let url = item.url.clone();
        rows = rows.child(next(
            needy_row(
                &format!("insp-azure-wi-{}", item.number),
                "icons/icon-circle-dot.svg",
                theme::ISSUE,
                format!("#{} {}", item.number, item.title),
                bits.join(" · "),
                needy_link("insp-open-azure-wi", "Open", {
                    Box::new(move |_, _, _| {
                        if !url.is_empty() {
                            let _ = warp_station_core::terminal::open_url(&url);
                        }
                    })
                }),
            ),
            &mut any,
        ));
    } else if (github || azure.is_some()) && repo.issue_total() > 0 {
        rows = rows.child(next(
            needy_row(
                "insp-issues-unloaded",
                "icons/icon-circle-dot.svg",
                theme::ISSUE,
                format!(
                    "{} open {}",
                    repo.issue_total(),
                    count_word(repo.issue_total(), "issue", "issues")
                ),
                "Waiting for the activity pass".to_string(),
                needy_link(
                    "insp-open-issues",
                    "Open",
                    open_tab(entities, WorkspaceTab::Issues),
                ),
            ),
            &mut any,
        ));
    }
    if let Some(snapshot) = azure.filter(|snapshot| snapshot.pipeline_failed())
        && let Some(run) = snapshot.pipelines.first()
    {
        let sub = [run.definition_name.clone(), Some(run.build_number.clone())]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        rows = rows.child(next(
            needy_row(
                "insp-azure-row",
                "icons/icon-close.svg",
                theme::DANGER,
                "Latest run failed".to_string(),
                sub,
                needy_link(
                    "insp-azure-open",
                    "Open",
                    open_tab(entities, WorkspaceTab::Pipelines),
                ),
            ),
            &mut any,
        ));
    }

    if !any {
        rows = rows.child(
            div()
                .debug_selector(|| "insp-needs-clean".into())
                .mx_4()
                .py_3()
                .flex()
                .items_center()
                .gap_3()
                .child(icon(
                    "icons/icon-check.svg",
                    px(theme::icon_small()),
                    theme::SUCCESS_BRIGHT,
                ))
                // flex_1 + min_w_0 like needy_row's column: without them the
                // text is a flex item with min-width auto, never shrinks, and
                // clips mid-word at the card edge (wide-font machines)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(theme::font_body()))
                        .text_color(theme::text_dim())
                        .child("Working tree clean and in sync. Nothing to do here."),
                ),
        );
    }

    shell::card()
        .pb_2()
        .child(shell::card_head("Needs you"))
        .child(rows)
        .into_any_element()
}

/// One Needs-you row: the entity's glyph, what it is and why, then its verb.
fn needy_row(
    id: &str,
    icon_path: &'static str,
    tint: Rgba,
    title: String,
    sub: String,
    action: AnyElement,
) -> AnyElement {
    let selector = id.to_string();
    div()
        .debug_selector(move || selector.clone())
        .mx_4()
        .py_2()
        .min_h(px(46.))
        .flex()
        .items_center()
        .gap_3()
        .child(icon(icon_path, px(theme::icon_small()), tint))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(theme::font_body()))
                        .text_color(theme::text())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(title),
                )
                .when(!sub.is_empty(), |column| {
                    column.child(
                        div()
                            .min_w_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(sub),
                    )
                }),
        )
        .child(action)
        .into_any_element()
}

/// The row's quiet verb: Review, Open.
fn needy_link(id: &'static str, label: &'static str, on_click: Action) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .a11y_button(label)
        .cursor_pointer()
        .flex_shrink_0()
        .h(px(26.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(px(6.))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::accent_ink())
        .hover(|el| el.bg(theme::raised()).text_color(theme::accent_hover()))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// The row's git verb: a button that says what it is doing while the job runs
/// and what it did for a moment after.
fn needy_job_button(
    id: &'static str,
    idle: &'static str,
    action: GitAction,
    job_label: &'static str,
    entities: &Entity<Store>,
    job: Option<&'static str>,
    finished: Option<&'static str>,
) -> AnyElement {
    let running = job == Some(job_label);
    let busy = job.is_some() && !running;
    let done = job.is_none() && finished == Some(job_label);
    let label = if running {
        crate::net::git_working_word(job_label)
    } else if done {
        crate::net::git_done_word(job_label)
    } else {
        idle
    };
    let target = entities.clone();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .a11y_button(label)
        .flex_shrink_0()
        .h(px(30.))
        .px_2p5()
        .rounded(px(6.))
        .border_1()
        .border_color(if done {
            theme::tint(theme::SUCCESS_BRIGHT)
        } else {
            theme::line_strong().into()
        })
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .when(running, |d| {
            d.bg(theme::panel())
                .text_color(theme::text_muted())
                .tooltip(crate::ui::tooltip_text(label))
                .child(status_spinner(
                    SharedString::from(format!("{id}-spin")),
                    "icons/icon-spinner.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ))
        })
        .when(done, |d| {
            d.bg(theme::panel())
                .text_color(theme::SUCCESS_BRIGHT)
                .child(icon(
                    "icons/icon-check.svg",
                    px(theme::icon_tiny()),
                    theme::SUCCESS_BRIGHT,
                ))
        })
        .when(!running && !done, |d| {
            d.bg(theme::panel())
                .text_color(theme::text())
                .when(!busy, |d| {
                    d.cursor_pointer()
                        .hover(|el| el.bg(theme::raised()))
                        .on_click(move |_, _, cx| {
                            target.update(cx, |s, cx| s.run_git(action.clone(), cx));
                        })
                })
        })
        .child(label)
        .into_any_element()
}

/// "1 commit" / "2 commits".
fn count_word(count: u32, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}
/// What GitHub says about the repo, led by the folder path: every repo has one
/// and it copies on click. Absent GitHub facts leave the path row alone.
fn details_section(store: &Store, repo: &RepoEntry, entities: &Entity<Store>) -> AnyElement {
    let copy_target = entities.clone();
    let copy_path = repo.folder_path.to_string_lossy().to_string();
    let shown_path = display_path(repo);
    let folder_value = div().w_full().min_w_0().child(
        div()
            .id("insp-folder-path")
            .debug_selector(|| "insp-folder-path".into())
            .a11y_button("Copy folder path")
            .tooltip(crate::ui::tooltip_text("Copy folder path"))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(5.))
            .w_full()
            .min_w_0()
            .h(px(26.))
            .ml(px(-6.))
            .px(px(6.))
            .rounded(px(5.))
            .group("insp-folder-path")
            .hover(|d| d.bg(theme::raised()).text_color(theme::text()))
            .on_click(move |_, _, cx| {
                copy_with_toast(copy_path.clone(), "Folder path copied", &copy_target, cx);
            })
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_dim())
                    .child(shown_path),
            )
            .child(
                icon(
                    "icons/icon-copy.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                )
                .opacity(0.)
                .group_hover("insp-folder-path", |d| d.opacity(1.)),
            ),
    );
    let mut grid = div()
        .flex()
        .flex_col()
        .child(fact("Folder path", folder_value));
    let details = store.github_details.as_ref();
    if let Some(details) = details {
        let facts = [
            ("Owner", details.owner.clone()),
            ("Language", details.primary_language.clone()),
            ("License", details.license.clone()),
            ("Default", details.default_branch.clone()),
            ("Created", details.created_at.as_deref().map(format_created)),
        ];
        for (label, value) in facts {
            let Some(value) = value else { continue };
            grid = grid.child(fact(
                label,
                div()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(value),
            ));
        }
    }

    let mut card = shell::card()
        .pb_2()
        .debug_selector(|| "insp-details".into())
        .child(shell::card_head("Details"))
        .child(grid);
    if let Some(details) = details
        && !details.topics.is_empty()
    {
        card = card.child(div().mx_4().flex().flex_wrap().gap(px(6.)).pt_1().children(
            details.topics.iter().map(|topic| {
                div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(theme::raised())
                    .text_size(px(theme::font_row_meta()))
                    .text_color(theme::text_dim())
                    .child(SharedString::from(topic.clone()))
            }),
        ));
    }
    card.into_any_element()
}

/// gh returns ISO timestamps; the details show "27 Nov 2023".
fn format_created(iso: &str) -> String {
    // `get` returns None when byte 10 is not a char boundary, so a non-ASCII
    // timestamp falls back to the reported text instead of panicking.
    iso.get(..10)
        .and_then(|head| chrono::NaiveDate::parse_from_str(head, "%Y-%m-%d").ok())
        .map(|d| d.format("%-d %b %Y").to_string())
        .unwrap_or_else(|| iso.to_string())
}

fn keycap(label: impl Into<SharedString>, color: Rgba, border: Rgba) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(20.))
        .min_w(px(20.))
        .px_1()
        .rounded(px(4.))
        .border_1()
        .border_color(border)
        .font_family(theme::code_font())
        .text_size(px(theme::font_micro()))
        .text_color(color)
        .child(label.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::format_created;

    #[test]
    fn a_timestamp_that_is_not_ascii_does_not_slice_inside_a_character() {
        assert_eq!(format_created("2023-11-27T10:00:00Z"), "27 Nov 2023");
        // byte 10 lands inside the two-byte `é`; the old slicing panicked
        let odd = "2023-11-2é";
        assert_eq!(format_created(odd), odd);
        assert_eq!(format_created("short"), "short");
        assert_eq!(format_created(""), "");
    }
}
