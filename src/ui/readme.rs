//! The README view: the repo's README rendered through the suite's live
//! markdown engine in read-only mode (ui::markdown). The wand generates a
//! draft that renders in place with Save/Discard; Save writes README.md.

use crate::net::WandKind;
use crate::store::{Store, WorkspaceTab};
use crate::theme;
use crate::ui::A11y;
use crate::ui::icon;
use gpui::prelude::*;
use gpui::{Context, Entity, FontWeight, SharedString, Window, div, px, relative};
use std::path::PathBuf;
use warpui_kit_core::shell;
use warpui_kit_markdown::LiveEditorState;

use crate::ui::markdown as md;

pub struct ReadmeView {
    pub store: Entity<Store>,
    /// SharedString: every render hands the engine a refcount, never a full
    /// copy of the README.
    readme: Option<SharedString>,
    /// The read-only kit editor rendering `fed_text` (README or wand draft).
    editor: Option<Entity<LiveEditorState>>,
    fed_text: Option<SharedString>,
    /// The selected repo this view last saw. A change bumps `generation`, so
    /// an answer for the repo that was selected before cannot land.
    seen_selection: Option<String>,
    /// The repo whose README is loaded or whose background read is in flight.
    /// It keeps a store notification from starting the same read again.
    loaded_for: Option<String>,
    /// Bumped on every selection change (and on a local save), so a slow
    /// background read answering for an older selection is dropped.
    generation: u64,
}

impl ReadmeView {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, _, cx| this.follow_selection(cx))
            .detach();
        let mut view = Self {
            store,
            readme: None,
            editor: None,
            fed_text: None,
            seen_selection: None,
            loaded_for: None,
            generation: 0,
        };
        view.follow_selection(cx);
        view
    }

    /// Reads the README once per selected repo, off the UI thread. The card
    /// only draws on Overview, so a repo picked while another tab is up waits
    /// for Overview; the shown README stays until the new answer lands.
    fn follow_selection(&mut self, cx: &mut Context<Self>) {
        let (selected, overview) = {
            let state = self.store.read(cx);
            (
                state.selected_repo.clone(),
                state.active_detail_tab() == WorkspaceTab::Overview,
            )
        };
        if selected != self.seen_selection {
            self.seen_selection = selected.clone();
            self.generation = self.generation.wrapping_add(1);
            // the old answer, in flight or shown, is no longer for this repo
            self.loaded_for = None;
            if selected.is_none() {
                self.readme = None;
                cx.notify();
                return;
            }
        }
        if selected.is_none() || !overview || selected == self.loaded_for {
            return;
        }
        let folder = selected.expect("the empty selection returned above");
        self.loaded_for = Some(folder.clone());
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            // the read runs on the background executor: a slow disk must
            // never stall a selection change's frame
            let read_dir = folder.clone();
            let read = cx
                .background_executor()
                .spawn(async move { read_readme(&read_dir) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_read(generation, read, cx);
            });
        })
        .detach();
    }

    /// Applies a finished background read when its selection generation is
    /// still the current one; an answer for an older pick is dropped.
    fn apply_read(
        &mut self,
        generation: u64,
        read: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        self.readme = read.map(SharedString::from);
        cx.notify();
        true
    }
}

impl Render for ReadmeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let folder = self.store.read(cx).selected_repo.clone();
        let draft = self.store.read(cx).readme_draft.clone();
        let (wand_active, wand_queued_here) = {
            let state = self.store.read(cx);
            (
                state.wand_busy == Some(WandKind::Readme)
                    && state.wand_repo.as_deref() == state.selected_repo.as_deref(),
                state
                    .selected_repo
                    .as_deref()
                    .is_some_and(|folder| state.wand_queued(WandKind::Readme, folder)),
            )
        };
        let ai_available = self.store.read(cx).wand_available();
        let has_draft = draft.is_some();
        let shown: Option<SharedString> = draft
            .as_ref()
            .map(|d| SharedString::from(d.as_str()))
            .or_else(|| self.readme.clone());

        // feed the read-only editor: created on first content, re-fed when
        // the README or the draft changed (set_value forgets undo and resets
        // scroll — right for a whole-document swap)
        match &shown {
            Some(text) if self.fed_text.as_ref() == Some(text) => {}
            Some(text) => {
                match &self.editor {
                    Some(editor) => md::feed(editor, text.clone(), window, cx),
                    None => self.editor = Some(md::attach(text.clone(), window, cx)),
                }
                self.fed_text = Some(text.clone());
            }
            None => {
                self.editor = None;
                self.fed_text = None;
            }
        }

        // the README's relative image paths resolve against its repository
        // root; a selection change re-points the editor before it draws
        if let Some(editor) = &self.editor {
            md::set_base_dir(editor, folder.as_deref().map(PathBuf::from), cx);
        }

        let actions = div()
            .id("readme-actions")
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap_2()
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(if has_draft {
                        "README.md (unsaved)"
                    } else {
                        "README.md"
                    }),
            )
            .when(has_draft, |row| {
                let folder_save = folder.clone();
                row.child(
                    div()
                        .id("readme-discard")
                        .debug_selector(|| "readme-discard".into())
                        .a11y_button("Discard README draft")
                        .cursor_pointer()
                        .h(warpui_kit_core::shell::control_height())
                        .rounded(px(6.))
                        .px_3()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text_dim())
                        .border_1()
                        .border_color(theme::line_strong())
                        .hover(|s| s.bg(theme::hover_bg()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s: &mut Store, cx| {
                                s.readme_draft = None;
                                cx.notify();
                            });
                        }))
                        .child(icon(
                            "icons/icon-undo.svg",
                            px(theme::icon_small()),
                            theme::text_dim(),
                        ))
                        .child("Discard"),
                )
                .child(
                    div()
                        .id("readme-save")
                        .debug_selector(|| "readme-save".into())
                        .a11y_button("Save README")
                        .cursor_pointer()
                        .h(warpui_kit_core::shell::control_height())
                        .rounded(px(6.))
                        .px_3()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(theme::accent())
                        .text_color(theme::on_accent())
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(folder) = folder_save.clone() else {
                                return;
                            };
                            // keep the draft in the store until the write has
                            // landed: a failed save must not throw away the
                            // generated text the person was about to keep
                            let draft = this.store.read(cx).readme_draft.clone();
                            if let Some(draft) = draft {
                                let path = std::path::Path::new(&folder).join("README.md");
                                match std::fs::write(&path, format!("{draft}\n")) {
                                    Ok(()) => {
                                        this.store
                                            .update(cx, |s: &mut Store, _| s.readme_draft = None);
                                        this.readme = Some(draft.into());
                                        // a read that started before the save
                                        // must not put the old text back
                                        this.generation = this.generation.wrapping_add(1);
                                        tracing::info!("saved {}", path.display());
                                    }
                                    Err(err) => {
                                        tracing::warn!("README save failed: {err}");
                                        this.store.update(cx, |s: &mut Store, cx| {
                                            s.notify_error("Could not save README.md");
                                            cx.notify();
                                        });
                                    }
                                }
                            }
                            cx.notify();
                        }))
                        .child(icon(
                            "icons/icon-save.svg",
                            px(theme::icon_small()),
                            theme::on_accent(),
                        ))
                        .child("Save README"),
                )
            })
            .when(
                !wand_active && !wand_queued_here && shown.is_some() && ai_available,
                |row| {
                    row.child({
                        let store = self.store.clone();
                        div()
                            .id("readme-wand")
                            .a11y_button("Draft README with OpenCode")
                            .cursor_pointer()
                            .rounded_md()
                            .p_1()
                            .flex()
                            .items_center()
                            .hover(|s| s.bg(theme::hover_bg()))
                            .on_click(move |_, _, cx| {
                                store.update(cx, |s, cx| s.run_wand(WandKind::Readme, false, cx));
                            })
                            .child(icon(
                                "icons/icon-wand.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            ))
                    })
                },
            )
            .when(wand_active, |row| {
                row.child(div().rounded_md().p_1().flex().items_center().child(icon(
                    "icons/icon-wand.svg",
                    px(theme::icon_small()),
                    theme::accent_ink(),
                )))
            })
            .when(wand_queued_here, |row| {
                let store = self.store.clone();
                let folder = folder.clone().unwrap_or_default();
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_dim())
                        .child(icon(
                            "icons/icon-wand.svg",
                            px(theme::icon_small()),
                            theme::text_dim(),
                        ))
                        .child("queued")
                        // one request leaves the queue; the live run and the
                        // rest of the queue stay
                        .child(
                            div()
                                .id("readme-dequeue")
                                .debug_selector(|| "readme-dequeue".into())
                                .a11y_button("Cancel queued README draft")
                                .cursor_pointer()
                                .ml_1p5()
                                .px_1p5()
                                .rounded(px(4.))
                                .hover(|s| s.bg(theme::hover_bg()).text_color(theme::text()))
                                .on_click(move |_, _, cx| {
                                    store.update(cx, |s, cx| {
                                        s.dequeue_wand(WandKind::Readme, &folder, cx)
                                    })
                                })
                                .child("Cancel"),
                        ),
                )
            });

        let store_for_empty = self.store.clone();
        // the feed above creates the editor for every `Some(shown)` and drops
        // it for `None`; a missing one with content to draw means there is
        // nothing to render, so the empty column is the honest state
        let editor = self.editor.as_ref();
        let pane = div()
            .id("readme-pane")
            .debug_selector(|| "readme-pane".into())
            .min_w_0()
            // the markdown engine owns its own reading margins; the card is
            // already the measure, so no second inset or width cap here
            .pb_2()
            .when_some(editor, |pane, editor| {
                pane.child(md::render_read_only_card(editor, cx))
            })
            .when(editor.is_none(), |pane| {
                pane.child(
                    div()
                        .debug_selector(|| "readme-empty".into())
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .px_4()
                        .py_8()
                        .child(icon(
                            "icons/icon-note.svg",
                            px(theme::EMPTY_MARK_ICON),
                            theme::text_faint(),
                        ))
                        .child(
                            div()
                                .text_size(px(theme::font_heading()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_dim())
                                .child("No README yet"),
                        )
                        .child(
                            div()
                                .text_size(px(theme::font_name()))
                                .line_height(relative(25. / 15.))
                                .text_color(theme::text_faint())
                                .child("Create a README.md in the repository root to see it here."),
                        )
                        .when(
                            ai_available && !wand_active && !wand_queued_here,
                            |column| {
                                column.child(
                                    div()
                                        .id("readme-empty-wand")
                                        .a11y_button("Draft README with OpenCode")
                                        .cursor_pointer()
                                        .h(warpui_kit_core::shell::control_height())
                                        .rounded(px(6.))
                                        .px_3()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .bg(theme::accent())
                                        .text_size(px(theme::font_control()))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::on_accent())
                                        .hover(|s| s.bg(theme::accent_hover()))
                                        .on_click(move |_, _, cx| {
                                            store_for_empty.update(cx, |s, cx| {
                                                s.run_wand(WandKind::Readme, false, cx)
                                            });
                                        })
                                        .child(icon(
                                            "icons/icon-wand.svg",
                                            px(theme::icon_small()),
                                            theme::on_accent(),
                                        ))
                                        .child("Draft with OpenCode"),
                                )
                            },
                        ),
                )
            });

        // the design's one card; its head carries the wand's actions
        shell::card()
            .debug_selector(|| "readme-card".into())
            .w_full()
            .child(shell::card_head("README").child(actions))
            .child(pane)
    }
}

fn read_readme(folder: &str) -> Option<String> {
    for name in [
        "README.md",
        "readme.md",
        "Readme.md",
        "README.markdown",
        "README",
    ] {
        if let Ok(text) = std::fs::read_to_string(std::path::Path::new(folder).join(name)) {
            return Some(text);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    /// A late answer from an older selection must not overwrite the README
    /// that is shown for the current one.
    #[gpui::test]
    fn a_stale_read_answer_is_dropped(cx: &mut TestAppContext) {
        let scratch = std::env::temp_dir().join(format!(
            "warp-station-unit-readme-{}.json",
            std::process::id()
        ));
        std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
        let (net_tx, _net_rx) = async_channel::unbounded();
        let store = cx.new(|_| {
            Store::with_settings(
                net_tx,
                std::sync::Arc::new(warp_station_core::settings::SettingsService::at(scratch)),
            )
        });
        let view = cx.new(|cx| ReadmeView::new(store, cx));
        let current = cx.read_entity(&view, |view, _| view.generation);
        cx.update_entity(&view, |view, cx| {
            view.readme = Some(SharedString::from("shown"));
            assert!(
                !view.apply_read(current.wrapping_add(1), Some("stale".into()), cx),
                "an answer from another generation is not current"
            );
            assert!(
                !view.apply_read(current.wrapping_sub(1), Some("stale".into()), cx),
                "an older generation's answer is dropped"
            );
            assert_eq!(
                view.readme.as_deref(),
                Some("shown"),
                "the shown README stays"
            );
            assert!(view.apply_read(current, Some("fresh".into()), cx));
            assert_eq!(view.readme.as_deref(), Some("fresh"));
        });
    }
}
