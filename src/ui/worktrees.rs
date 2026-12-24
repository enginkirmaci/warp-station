//! The Worktrees tab: the repository's linked checkouts, what state each is in,
//! and the things a person does from here — start a chat inside one, hand its
//! folder to the file manager, or remove the checkout. The list comes from the
//! kit through the net thread, so the tab never runs git itself.
//!
//! Each row's verbs are described once in [`WorktreeVerb`]'s table: the card's
//! buttons and the row's right-click menu both draw from it, so a verb cannot
//! sit on one surface with a different label or a key the other does not
//! answer.

use crate::store::Store;
use crate::theme;
use crate::ui::{A11y, danger_button, icon, neutral_button, status_spinner};
use chrono::{DateTime, Local, Utc};
use gpui::prelude::*;
use gpui::{
    Bounds, Context, Entity, FocusHandle, FontWeight, MouseButton, Pixels, Point, SharedString,
    Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::SystemTime;
use warp_station_core::model::WorktreeRow;
use warpui_kit_core::actions::{ActionSpec, Reversibility};
use warpui_kit_core::list_nav;
use warpui_kit_core::shell;

pub struct WorktreesView {
    store: Entity<Store>,
    /// The row whose right-click menu is up, and where the pointer opened it.
    row_menu: Option<RowMenu>,
    /// The list's keyboard owner: focused on a click in the tab or when a
    /// right press opens a card, so the arrows walk the rows and
    /// `Shift+F10`/the Menu key opens the cursor row's card.
    list_focus: FocusHandle,
    /// The row the keyboard cursor is on, by checkout path.
    row_cursor: Option<String>,
    /// Each row's bounds from the last prepaint, in listing order, so the
    /// keyboard-opened card hangs off its row instead of the pointer.
    row_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
}

/// One row's context menu while it is open.
#[derive(Clone)]
struct RowMenu {
    path: String,
    at: Point<Pixels>,
}

/// One worktree row's verbs, described once. The card's buttons, the row's
/// right-click menu, the palette and the shortcut sheet all read this table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeVerb {
    ChatHere,
    OpenFolder,
    Remove,
}

impl WorktreeVerb {
    pub(crate) const ALL: [Self; 3] = [Self::ChatHere, Self::OpenFolder, Self::Remove];

    /// The verb's row in the shared action table.
    pub(crate) fn spec(self, row: &WorktreeRow) -> ActionSpec {
        let branch = row.branch.clone();
        match self {
            Self::ChatHere => ActionSpec::new("worktree-menu-chat", "Chat here")
                .effect(format!("Start a Warp Agent chat in {branch}"))
                .icon("icons/icon-agent-sparkle.svg"),
            Self::OpenFolder => ActionSpec::new("worktree-menu-folder", "Open folder")
                .effect(format!("Open the {branch} checkout in the file manager"))
                .icon("icons/icon-folder.svg"),
            // Git refuses a checkout that holds changes, so the ordinary
            // Remove loses nothing; "Remove anyway" is the force confirm's
            // own, irreversible verb.
            Self::Remove => ActionSpec::new("worktree-menu-remove", "Remove")
                .effect(format!(
                    "Remove the {branch} checkout from disk; a dirty one is refused"
                ))
                .icon("icons/icon-trash.svg")
                .destructive()
                .reversibility(Reversibility::Safe),
        }
    }

    /// The card button's element id: per row, because two cards can be on
    /// screen together.
    fn button_id(self, path: &str) -> SharedString {
        match self {
            Self::ChatHere => SharedString::from(format!("worktree-chat:{path}")),
            Self::OpenFolder => SharedString::from(format!("worktree-folder:{path}")),
            Self::Remove => SharedString::from(format!("worktree-remove:{path}")),
        }
    }

    /// Runs the verb on the checkout; the store owns every side effect.
    pub(crate) fn run(self, store: &Entity<Store>, path: &str, cx: &mut gpui::App) {
        let path = path.to_string();
        match self {
            Self::ChatHere => store.update(cx, |s, cx| s.worktree_new_chat(path, cx)),
            Self::OpenFolder => store.update(cx, |s, cx| s.worktree_open_folder(path, cx)),
            Self::Remove => store.update(cx, |s, cx| s.remove_worktree(path, false, cx)),
        }
    }
}

impl WorktreesView {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        // the store owns the rows; the view only redraws when they move
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            row_menu: None,
            list_focus: cx.focus_handle(),
            row_cursor: None,
            row_bounds: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl Render for WorktreesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let load = {
            let store = self.store.read(cx);
            let Some(folder) = store.selected_repo.clone() else {
                return div()
                    .p(px(shell::DETAIL_PADDING))
                    .text_color(theme::text_muted())
                    .child("No repository selected")
                    .into_any_element();
            };
            store.worktree_load(&folder).cloned().unwrap_or_default()
        };

        let mut page = div()
            .debug_selector(|| "worktrees-page".into())
            .id("worktrees-page")
            .flex()
            .flex_col()
            .gap_3()
            .p(px(shell::DETAIL_PADDING))
            .overflow_y_scroll()
            .w_full();

        // the head: what the tab is, how many there are, and a re-read
        let count = load.rows.len();
        page = page.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(theme::font_name()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child("Worktrees"),
                        )
                        .child(
                            div()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text_muted())
                                .child(if count == 1 {
                                    SharedString::from("1 linked checkout")
                                } else {
                                    SharedString::from(format!("{count} linked checkouts"))
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child({
                            let store = self.store.clone();
                            quiet_verb(
                                SharedString::from("worktrees-refresh"),
                                SharedString::from("Refresh"),
                                "icons/icon-refresh.svg",
                                theme::text_muted(),
                                SharedString::from("Refresh the worktree list"),
                                !load.loading,
                                move |_, _, cx| {
                                    store.update(cx, |store, cx| store.load_worktrees(cx));
                                },
                            )
                        })
                        .child({
                            let store = self.store.clone();
                            quiet_verb(
                                SharedString::from("worktrees-prune"),
                                SharedString::from("Prune"),
                                "icons/icon-trash.svg",
                                theme::text_muted(),
                                SharedString::from("Prune missing worktrees"),
                                !load.loading,
                                move |_, _, cx| {
                                    store.update(cx, |store, cx| store.prune_worktrees(cx));
                                },
                            )
                        }),
                ),
        );

        if load.loading && load.rows.is_empty() {
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(status_spinner(
                        "worktrees-loading",
                        "icons/icon-spinner.svg",
                        px(theme::icon_small()),
                        theme::text_muted(),
                    ))
                    .child("Reading worktrees"),
            );
        }

        if let Some(error) = &load.error {
            page = page.child(
                div()
                    .debug_selector(|| "worktrees-error".into())
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::panel())
                    .p_3()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(SharedString::from(format!(
                        "Could not read the worktrees: {error}"
                    ))),
            );
        }

        if !load.loading && load.error.is_none() && load.rows.is_empty() {
            page = page.child(
                div()
                    .debug_selector(|| "worktrees-empty".into())
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::panel())
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text())
                            .child("No worktrees yet"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_muted())
                            .child(
                                "Start a chat with the worktree toggle on in Warp Agent and \
                                 its checkout appears here.",
                            ),
                    ),
            );
        }

        // the bounds captured at the last prepaint line up with the rows in
        // this frame; a key-opened card reads its row's origin from here
        {
            let mut bounds = self.row_bounds.borrow_mut();
            bounds.clear();
            bounds.resize(load.rows.len(), None);
        }
        if !load.rows.is_empty() {
            // one surface, hairline-separated rows: the list stays a list
            // rather than a stack of boxes
            let mut list = div()
                .debug_selector(|| "worktree-list".into())
                .flex()
                .flex_col()
                .rounded(px(10.))
                .border_1()
                .border_color(theme::hairline())
                .bg(theme::panel())
                .overflow_hidden();
            for (ix, row) in load.rows.iter().enumerate() {
                // a refused removal turns that row into its own confirm
                let removal = self
                    .store
                    .read(cx)
                    .worktree_removal_error(&row.path)
                    .map(str::to_string);
                list = list.child(self.render_row(row, removal, ix, cx));
            }
            page = page.child(list);
        }
        let menu = self.render_row_menu(cx);
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.handle_list_key(event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.list_focus, cx);
                }),
            )
            .child(div().flex_1().min_h_0().child(page))
            .children(menu)
            .into_any_element()
    }
}

impl WorktreesView {
    /// A right press on a card (or `Shift+F10`/Menu on the cursor row): its
    /// verb menu opens at the given point. The card stays where it is —
    /// unlike the rail's rows, no row has to become the selection for the
    /// menu to know what it acts on.
    fn open_row_menu(
        &mut self,
        path: &str,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.row_cursor = Some(path.to_string());
        self.row_menu = Some(RowMenu {
            path: path.to_string(),
            at,
        });
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// Closes the row's card; returns whether one was up, so the page's Escape
    /// chain can fall through to its own layers.
    pub fn dismiss_row_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.row_menu.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// Whether the row card is up, so the window's row keymap stays out of it.
    pub fn menu_open(&self) -> bool {
        self.row_menu.is_some()
    }

    /// The card list's keys: the arrows walk a cursor over the rows, the
    /// Menu key / `Shift+F10` opens the cursor row's verb card (at the row,
    /// not the pointer), and Escape takes an open card down first. Keys are
    /// answered only while the list is focused.
    fn handle_list_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.row_menu.is_some() {
            if event.keystroke.key == "escape" {
                self.dismiss_row_menu(cx);
                cx.stop_propagation();
                return true;
            }
            return false;
        }
        let Some(key) = list_nav::list_key(event) else {
            return false;
        };
        let rows: Vec<String> = {
            let store = self.store.read(cx);
            let Some(folder) = store.selected_repo.clone() else {
                return false;
            };
            store
                .worktree_load(&folder)
                .map(|load| load.rows.iter().map(|row| row.path.clone()).collect())
                .unwrap_or_default()
        };
        if rows.is_empty() {
            return false;
        }
        let current = self
            .row_cursor
            .as_ref()
            .and_then(|cursor| rows.iter().position(|path| path == cursor));
        let next = match key {
            list_nav::ListKey::Menu => {
                let ix = current.unwrap_or(0);
                let at = self
                    .row_bounds
                    .borrow()
                    .get(ix)
                    .and_then(|bounds| *bounds)
                    .map(|bounds| bounds.origin)
                    .unwrap_or_default();
                self.open_row_menu(&rows[ix], at, window, cx);
                return true;
            }
            list_nav::ListKey::Enter => {
                // the card's primary verb, as the row's first button is
                return false;
            }
            _ => list_nav::step(current, rows.len(), key, list_nav::DEFAULT_PAGE),
        };
        if let Some(ix) = next {
            self.row_cursor = Some(rows[ix].clone());
            cx.notify();
            cx.stop_propagation();
            true
        } else {
            false
        }
    }

    /// The row's verb card from the same table the buttons read: header names
    /// the checkout, then the rows in their table order. A press outside,
    /// Escape or a row closes it.
    fn render_row_menu(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.row_menu.clone()?;
        let row = {
            let store = self.store.read(cx);
            let folder = store.selected_repo.clone()?;
            store
                .worktree_load(&folder)
                .and_then(|load| load.rows.iter().find(|row| row.path == menu.path).cloned())
        };
        let Some(row) = row else {
            // the checkout left the listing under the card (a reload, a repo
            // switch): take it down instead of acting on a row that is gone
            self.row_menu = None;
            return None;
        };

        let at = menu.at;
        let mut card = crate::ui::pull_request::menu_shell("worktree-row-menu");
        card = card.child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(menu.path.clone()),
        );
        // a missing checkout keeps only the verb that can still act on it
        for verb in WorktreeVerb::ALL
            .into_iter()
            .filter(|verb| !row.missing || *verb == WorktreeVerb::Remove)
        {
            let spec = verb.spec(&row);
            let store = self.store.clone();
            let view = cx.entity();
            let path = menu.path.clone();
            card = card.child(
                spec.menu_row(spec.id, theme::font_control(), move |_, _, cx| {
                    verb.run(&store, &path, cx);
                    view.update(cx, |this, cx| {
                        this.dismiss_row_menu(cx);
                    });
                }),
            );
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
            .id("worktree-row-menu-catcher")
            .debug_selector(|| "worktree-row-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, close.clone())
            .on_mouse_down(MouseButton::Right, close)
            .child(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(at)
                    .offset(gpui::point(px(6.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        // deferred, over the cards it was opened on
        Some(gpui::deferred(catcher).with_priority(1).into_any_element())
    }

    /// One checkout: a quiet list row with its mark, branch, state, path,
    /// creation date and verbs. A removal git refused adds the explicit force
    /// confirm under the row. A missing checkout (git's prunable) dims, keeps
    /// only Remove, and has no date to show.
    fn render_row(
        &self,
        row: &WorktreeRow,
        removal: Option<String>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let store = self.store.clone();
        let path = row.path.clone();
        let menu_path = path.clone();
        let cursor = self.row_cursor.as_deref() == Some(row.path.as_str());
        let row_bounds = self.row_bounds.clone();
        let missing = row.missing;

        let mut chips = div().flex().items_center().gap(px(6.)).flex_none();
        if missing {
            let selector = {
                let path = path.clone();
                move || format!("worktree-missing:{path}")
            };
            chips = chips.child(
                self.chip(SharedString::from("missing"), theme::WARN, None)
                    .debug_selector(selector),
            );
        } else {
            if row.dirty > 0 {
                chips = chips.child(self.chip(
                    SharedString::from(format!("{} changed", row.dirty)),
                    theme::CHANGES,
                    None,
                ));
            }
            if row.ahead > 0 {
                chips = chips.child(self.chip(
                    SharedString::from(format!("{}↑", row.ahead)),
                    theme::AHEAD,
                    None,
                ));
            }
            if row.behind > 0 {
                chips = chips.child(self.chip(
                    SharedString::from(format!("{}↓", row.behind)),
                    theme::BEHIND,
                    None,
                ));
            }
            if row.dirty == 0 && row.ahead == 0 && row.behind == 0 {
                chips = chips.child(self.chip(
                    SharedString::from("clean"),
                    theme::SUCCESS_BRIGHT,
                    Some("icons/icon-check.svg"),
                ));
            }
        }

        let meta: Option<gpui::AnyElement> = if missing {
            Some(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::WARN)
                    .child(icon(
                        "icons/icon-alert.svg",
                        px(theme::icon_tiny()),
                        theme::WARN,
                    ))
                    .child("folder not found")
                    .into_any_element(),
            )
        } else {
            created_meta(row.created, &path).map(|meta| meta.into_any_element())
        };

        let meta_line = div()
            .flex()
            .items_center()
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(if missing {
                        theme::text_muted()
                    } else {
                        theme::text_dim()
                    })
                    .child(SharedString::from(row.path.clone())),
            )
            .when_some(meta, |line, meta| {
                line.child(
                    div()
                        .flex_shrink_0()
                        .mx(px(7.))
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child("·"),
                )
                .child(meta)
            });

        let title = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_name()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if missing {
                        theme::text_muted()
                    } else {
                        theme::text()
                    })
                    .child(SharedString::from(row.branch.clone())),
            )
            .child(chips);

        let tile = div()
            .flex_shrink_0()
            .size(px(32.))
            .rounded(px(8.))
            .bg(theme::raised())
            .flex()
            .items_center()
            .justify_center()
            .child(icon(
                if missing {
                    "icons/icon-alert.svg"
                } else {
                    "icons/icon-worktree.svg"
                },
                px(theme::icon_small()),
                if missing { theme::WARN } else { theme::BRANCH },
            ));

        let actions = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .flex_none()
            .children(
                WorktreeVerb::ALL
                    .into_iter()
                    .filter(|verb| !missing || *verb == WorktreeVerb::Remove)
                    .map(|verb| {
                        // the buttons draw their labels from the same table as
                        // the right-click rows
                        let spec = verb.spec(row);
                        let label = spec.label.clone();
                        let id = verb.button_id(&path);
                        let target = store.clone();
                        let folder = path.clone();
                        let (glyph, ink) = match verb {
                            WorktreeVerb::ChatHere => {
                                ("icons/icon-agent-sparkle.svg", theme::accent_ink())
                            }
                            WorktreeVerb::OpenFolder => {
                                ("icons/icon-folder.svg", theme::text_dim())
                            }
                            WorktreeVerb::Remove => ("icons/icon-trash.svg", theme::DANGER),
                        };
                        quiet_verb(id, label, glyph, ink, spec.hint(), true, move |_, _, cx| {
                            verb.run(&target, &folder, cx);
                        })
                    }),
            );

        let row_line = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(14.))
            .py(px(12.))
            .min_h(px(64.))
            .bg(if missing {
                theme::surface()
            } else {
                theme::panel()
            })
            .when(cursor, |line| line.bg(theme::raised()))
            .when(cursor, |line| {
                line.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(theme::accent()),
                )
            })
            .on_prepaint(move |bounds, _, _| {
                if let Some(slot) = row_bounds.borrow_mut().get_mut(ix) {
                    *slot = Some(bounds);
                }
            })
            // a right press opens the verb card at the pointer
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_row_menu(&menu_path, event.position, window, cx);
                }),
            )
            .child(tile)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(title)
                    .child(meta_line),
            )
            .child(actions);

        div()
            .debug_selector(|| "worktree-row".into())
            .when(ix > 0, |row| {
                row.border_t_1().border_color(theme::hairline())
            })
            .flex()
            .flex_col()
            .child(row_line)
            .when_some(removal, |row, error| {
                let folder = path.clone();
                let force_store = store.clone();
                let cancel_store = store.clone();
                row.child(
                    div()
                        .debug_selector(|| "worktree-removal-confirm".into())
                        .mx(px(14.))
                        .mb(px(12.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::hairline())
                        .p_2()
                        .child(
                            div()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::WARN)
                                .child(SharedString::from(format!("Not removed: {error}"))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(danger_button(
                                    // one confirm exists at a time, so the id is static
                                    "worktree-force",
                                    "Remove anyway",
                                    move |_, _, cx| {
                                        force_store.update(cx, |store, cx| {
                                            store.remove_worktree(folder.clone(), true, cx);
                                        });
                                    },
                                ))
                                .child(neutral_button(
                                    "worktree-removal-cancel",
                                    "Cancel",
                                    true,
                                    move |_, _, cx| {
                                        cancel_store.update(cx, |store, cx| {
                                            store.dismiss_worktree_removal(cx);
                                        });
                                    },
                                )),
                        ),
                )
            })
            .into_any_element()
    }

    fn chip(
        &self,
        label: SharedString,
        color: gpui::Rgba,
        icon_path: Option<&'static str>,
    ) -> gpui::Div {
        let mut chip = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(theme::chip())
            .text_size(px(theme::font_meta()))
            .text_color(color);
        if let Some(path) = icon_path {
            chip = chip.child(icon(path, px(theme::icon_tiny()), color));
        }
        chip.child(label)
    }
}

/// One quiet verb: icon + label, no border, hover lifts it. Used for the head's
/// Refresh/Prune and each row's actions, so a row never turns into a stack of
/// boxes.
fn quiet_verb(
    id: SharedString,
    label: SharedString,
    icon_path: &'static str,
    ink: gpui::Rgba,
    hint: SharedString,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .a11y_button(label.clone())
        .tooltip(crate::ui::tooltip_text(hint))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1p5()
        .h(warpui_kit_core::shell::control_height())
        .px_2()
        .rounded(px(6.))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .when(enabled, |verb| {
            verb.cursor_pointer()
                .hover(|d| d.bg(theme::raised()))
                .on_click(on_click)
        })
        .when(!enabled, |verb| verb.opacity(0.45))
        .child(icon(icon_path, px(theme::icon_small()), ink))
        .child(label)
        .into_any_element()
}

/// The creation stamp as the row shows it: the relative time, with the exact
/// date in the tooltip. The date comes from the checkout folder's birth time,
/// because git records none; a folder that is gone or a filesystem without a
/// birth time gives no element.
fn created_meta(created: Option<SystemTime>, path: &str) -> Option<gpui::Stateful<gpui::Div>> {
    let created = created?;
    let (relative, tooltip) = created_labels(created);
    let selector = format!("worktree-created:{path}");
    Some(
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted())
            .tooltip(crate::ui::tooltip_text(tooltip))
            .child(icon(
                "icons/icon-clock.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            ))
            .child(SharedString::from(relative)),
    )
}

/// The date pair the row prints: the relative label and the exact tooltip.
fn created_labels(created: SystemTime) -> (String, String) {
    let at = DateTime::<Utc>::from(created).with_timezone(&Local);
    let exact = at.format("%Y-%m-%d %H:%M").to_string();
    let relative = warp_station_core::rel_time::format(at);
    (format!("created {relative}"), format!("Created {exact}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn created_labels_keep_the_relative_word_and_the_exact_tooltip() {
        let created = SystemTime::now() - Duration::from_secs(3 * 60 * 60 + 120);
        let (relative, tooltip) = created_labels(created);
        assert!(
            relative.starts_with("created ") && relative.ends_with("h ago"),
            "the row reads as a relative creation time: {relative}"
        );
        assert!(
            tooltip.starts_with("Created ") && tooltip.len() == "Created 2026-12-25 01:56".len(),
            "the tooltip carries the exact local date: {tooltip}"
        );
    }
}
