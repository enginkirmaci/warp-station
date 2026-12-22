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
use crate::ui::{danger_button, danger_ink_button, neutral_button, primary_button, status_spinner};
use gpui::prelude::*;
use gpui::{
    Bounds, Context, Entity, FocusHandle, FontWeight, MouseButton, Pixels, Point, SharedString,
    Window, div, px,
};
use gpui_kit::base::ElementExt as _;
use std::cell::RefCell;
use std::rc::Rc;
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
                        .gap_2()
                        .child({
                            let store = self.store.clone();
                            neutral_button(
                                "worktrees-refresh",
                                "Refresh",
                                !load.loading,
                                move |_, _, cx| {
                                    store.update(cx, |store, cx| store.load_worktrees(cx));
                                },
                            )
                        })
                        .child({
                            let store = self.store.clone();
                            neutral_button(
                                "worktrees-prune",
                                "Prune",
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
        for (ix, row) in load.rows.iter().enumerate() {
            // a refused removal turns that row into its own confirm
            let removal = self
                .store
                .read(cx)
                .worktree_removal_error(&row.path)
                .map(str::to_string);
            page = page.child(self.render_row(row, removal, ix, cx));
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
        for verb in WorktreeVerb::ALL {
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

    /// One checkout: its branch, its numbers, its path and its verbs. A
    /// removal git refused adds the explicit force confirm to the same card.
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
        let dirty = if row.dirty > 0 {
            Some(SharedString::from(format!("{} changed", row.dirty)))
        } else {
            None
        };
        let drift = if row.ahead > 0 || row.behind > 0 {
            Some(SharedString::from(format!(
                "{}↑ {}↓",
                row.ahead, row.behind
            )))
        } else {
            None
        };
        div()
            .debug_selector(|| "worktree-row".into())
            .rounded(px(8.))
            .border_1()
            .border_color(if cursor {
                theme::accent()
            } else {
                theme::hairline()
            })
            .bg(theme::panel())
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(theme::font_name()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .truncate()
                            .child(SharedString::from(row.branch.clone())),
                    )
                    .children(dirty.clone().map(|chip| self.chip(chip, theme::WARN)))
                    .children(
                        drift
                            .clone()
                            .map(|chip| self.chip(chip, theme::text_muted())),
                    ),
            )
            .child(
                div()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_dim())
                    .truncate()
                    .child(SharedString::from(row.path.clone())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(WorktreeVerb::ALL.into_iter().map(|verb| {
                        // the buttons draw their labels from the same table as
                        // the right-click rows
                        let label = verb.spec(row).label;
                        let id = verb.button_id(&path);
                        let target = store.clone();
                        let folder = path.clone();
                        let on_click =
                            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                                verb.run(&target, &folder, cx);
                            };
                        match verb {
                            WorktreeVerb::ChatHere => primary_button(id, label, true, on_click),
                            WorktreeVerb::OpenFolder => neutral_button(id, label, true, on_click),
                            WorktreeVerb::Remove => danger_ink_button(id, label, on_click),
                        }
                    })),
            )
            .when_some(removal, |card, error| {
                let folder = path.clone();
                let force_store = store.clone();
                let cancel_store = store.clone();
                card.child(
                    div()
                        .debug_selector(|| "worktree-removal-confirm".into())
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

    fn chip(&self, label: SharedString, color: gpui::Rgba) -> gpui::Div {
        div()
            .flex_shrink_0()
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(theme::chip())
            .text_size(px(theme::font_meta()))
            .text_color(color)
            .child(label)
    }
}
