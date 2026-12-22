//! The merge editor inside the repository detail: one stopped operation at a
//! time — its unmerged files on the left, the Incoming and Current panes over
//! the Result. Each conflict line carries a pick box; the Result is composed
//! from the picks over the file's original marker text, so a pick never
//! depends on what the buffer already says. Save writes the composed text, and
//! the staging gate counts the conflicts nothing was picked for.

use crate::store::{Pane, Store};
use crate::theme;
use crate::ui::{icon, neutral_button, primary_button, resize, status_spinner, tooltip_text};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, MouseButton, Render, ScrollHandle,
    SharedString, Window, div, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{Editor, EditorState, RangeDecoration, RangeDecorationCollection};
use std::path::Path;
use std::rc::Rc;
use warp_station_core::git::merge::{
    BufferConflict, ConflictBlock, LineSpan, MergeFile, MergeOperation, MergeRow, MergeSession,
    MergeSide, WholeFileReason, align_side_lines, buffer_conflicts,
};
use warpui_kit_core::a11y::A11y;
use warpui_kit_core::controls::icon_button;
use warpui_kit_core::shell;
use warpui_kit_diff::{
    AlignedOptions, AlignedRow, AlignedSide, aligned_pane_head_for, aligned_pick_box,
    lang_from_path, render_aligned, row_height, visible_window,
};

/// The pick box's cell, left of each gutter in both panes; it matches the
/// kit's aligned view leading cell.
const PICK_W: f32 = 22.0;

/// Which pane a pick box belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Ours,
    Theirs,
}

/// One conflict's picks: a flag per line of each side. The Result is built
/// from them row by row, so both sides can contribute to one block.
#[derive(Clone)]
struct BlockPick {
    ours: Vec<bool>,
    theirs: Vec<bool>,
}

impl BlockPick {
    /// A fresh pick keeps the Current side: the branch's own lines are the
    /// starting point, and Incoming lines are what the user reaches for.
    fn fresh(block: &BufferConflict) -> Self {
        Self {
            ours: vec![true; block.ours_text.len()],
            theirs: vec![false; block.theirs_text.len()],
        }
    }

    fn flip(&mut self, side: Side, index: usize) {
        let list = match side {
            Side::Ours => &mut self.ours,
            Side::Theirs => &mut self.theirs,
        };
        if let Some(flag) = list.get_mut(index) {
            *flag = !*flag;
        }
    }

    fn picked(&self, side: Side, index: usize) -> bool {
        match side {
            Side::Ours => self.ours.get(index).copied().unwrap_or(false),
            Side::Theirs => self.theirs.get(index).copied().unwrap_or(false),
        }
    }

    fn count(&self) -> usize {
        self.ours.iter().filter(|on| **on).count() + self.theirs.iter().filter(|on| **on).count()
    }

    /// The sides of the picked lines, in the same order [`Self::chosen`]
    /// returns them: the Result's decoration bands follow this.
    fn chosen_sides(&self, block: &BufferConflict) -> Vec<Side> {
        let mut sides = Vec::new();
        for (ours, theirs) in align_side_lines(&block.ours_text, &block.theirs_text) {
            if ours.is_some_and(|index| self.picked(Side::Ours, index)) {
                sides.push(Side::Ours);
            }
            if theirs.is_some_and(|index| self.picked(Side::Theirs, index)) {
                sides.push(Side::Theirs);
            }
        }
        sides
    }

    /// The block's lines in visual row order: each row's picked Current line
    /// first, then its picked Incoming line.
    fn chosen(&self, block: &BufferConflict) -> Vec<String> {
        let mut lines = Vec::new();
        for (ours, theirs) in align_side_lines(&block.ours_text, &block.theirs_text) {
            if let Some(index) = ours.filter(|index| self.picked(Side::Ours, *index))
                && let Some(line) = block.ours_text.get(index)
            {
                lines.push(line.clone());
            }
            if let Some(index) = theirs.filter(|index| self.picked(Side::Theirs, *index))
                && let Some(line) = block.theirs_text.get(index)
            {
                lines.push(line.clone());
            }
        }
        lines
    }
}

pub struct MergePage {
    store: Entity<Store>,
    /// The session snapshot the page draws; refreshed when the store's
    /// generation moves, so the page does not clone the session per frame.
    session: Option<MergeSession>,
    generation: u64,
    /// The file picked in the conflict list.
    selected: usize,
    /// The selected file's rows and stage lines, cloned once per pick.
    shown: Option<ShownFile>,
    /// The Result for the selected file.
    result: Option<ResultPane>,
    /// A file switch was refused because the buffer has unsaved edits.
    switch_blocked: bool,
    /// The conflict strip's keys: Alt+Up/Down walk its blocks.
    panes_focus: FocusHandle,
    /// The block the strip highlights and the keys move.
    active_conflict: usize,
    /// The panes' vertical viewport, so conflict navigation can scroll it.
    panes_scroll: ScrollHandle,
    /// The panes' last offset, so the Result can follow a wheel on the panes
    /// without the mirror re-triggering itself.
    last_panes_y: f32,
    /// The optional base column: the ancestor lines a diff3/zdiff3 marker
    /// style carried, beside the two sides.
    show_base: bool,
    /// The file whose Result is being read on the background executor. The
    /// read is a filesystem call, so it must not run inside `draw`: the page
    /// asks once, keeps this key until the answer lands, and drops the answer
    /// if the user picked a different file meanwhile.
    seed_reading: Option<String>,
    /// A stamp check is out; a second one does not start until it answers.
    checking_external: bool,
    /// The target whose Abort took its first click; the second one throws that
    /// operation away. Keying it to the folder means a switch to another
    /// stopped repository can never confirm the old one's abort.
    abort_armed: Option<String>,
}

struct ShownFile {
    key: (u64, usize, String),
    rows: Rc<Vec<MergeRow>>,
    ours: Rc<Vec<String>>,
    theirs: Rc<Vec<String>>,
    result: Rc<Vec<String>>,
    blocks: Rc<Vec<ConflictBlock>>,
    base: Rc<Vec<String>>,
}

struct ResultPane {
    folder: String,
    path: String,
    editor: Entity<EditorState>,
    /// The worktree text the picks are applied to: the file with its markers.
    base: String,
    /// The conflicts `base` holds, in file order; the picks follow them.
    origin: Vec<BufferConflict>,
    picks: Vec<BlockPick>,
    /// The composed buffer as last read from the editor.
    text: String,
    /// The last composed text that was saved; dirty is a comparison.
    saved: String,
    /// One band per picked line in the Result, colored by the side it came
    /// from; re-set after every compose.
    decorations: Option<RangeDecorationCollection>,
    dirty: bool,
    unresolved: usize,
    error: Option<String>,
    /// The worktree file's stamp when the buffer last synced with it.
    stamp: Option<std::time::SystemTime>,
    /// When the page last looked for an outside edit.
    checked_at: std::time::Instant,
    /// The file changed on disk while the buffer had unsaved edits.
    external: bool,
}

impl MergePage {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            session: None,
            generation: 0,
            selected: 0,
            shown: None,
            result: None,
            switch_blocked: false,
            panes_focus: cx.focus_handle(),
            active_conflict: 0,
            panes_scroll: ScrollHandle::new(),
            last_panes_y: 0.,
            show_base: false,
            seed_reading: None,
            checking_external: false,
            abort_armed: None,
        }
    }

    fn pick_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.result.as_ref().is_some_and(|pane| pane.dirty) {
            self.switch_blocked = true;
            cx.notify();
            return;
        }
        self.switch_blocked = false;
        if self.selected == index {
            return;
        }
        self.selected = index;
        self.shown = None;
        self.result = None;
        // a seed read for the previous file is stale now: its answer is
        // dropped rather than landing on the file the user just picked
        self.seed_reading = None;
        self.active_conflict = 0;
        // the new file starts at its own top, not at the old one's offset
        self.panes_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.last_panes_y = 0.;
        cx.notify();
    }

    /// Alt+Up / Alt+Down walk the conflicts. The panes are the focused pane
    /// when these arrive; the Result editor keeps its own keys.
    fn handle_panes_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !event.keystroke.modifiers.alt || event.keystroke.modifiers.control {
            return false;
        }
        match event.keystroke.key.as_str() {
            "up" => {
                self.step_conflict(-1, window, cx);
                true
            }
            "down" => {
                self.step_conflict(1, window, cx);
                true
            }
            "b" => {
                self.show_base = !self.show_base;
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn step_conflict(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_ref() else {
            return;
        };
        let count = pane.origin.len();
        if count == 0 {
            return;
        }
        let current = self.active_conflict.min(count - 1) as i32;
        let next = (current + delta).clamp(0, count as i32 - 1) as usize;
        if next != self.active_conflict {
            self.active_conflict = next;
        }
        self.scroll_to_conflict(window, cx);
        cx.notify();
    }

    /// Brings the active conflict into view on both scroll surfaces: the
    /// aligned panes to the block's first row, the Result to the block's line
    /// in the composed text. The three surfaces share one position because
    /// this is the only place that moves them.
    fn scroll_to_conflict(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_ref() else {
            return;
        };
        let Some(shown) = self.shown.as_ref() else {
            return;
        };
        let index = self.active_conflict;
        if pane.origin.get(index).is_none() {
            return;
        }
        let row_h = row_height(theme::font_mono_meta());
        if let Some(row_index) = shown
            .rows
            .iter()
            .position(|row| row.block == Some(index as u32))
        {
            let x = self.panes_scroll.offset().x;
            let target = row_h * row_index as f32;
            self.panes_scroll.set_offset(gpui::point(x, target));
            self.last_panes_y = f32::from(target);
        }
        let line = composed_line(pane, index);
        let editor = pane.editor.clone();
        let line_h = editor.read(cx).line_height().unwrap_or(row_h);
        editor.update(cx, |state, cx| {
            state.set_scroll_offset(gpui::point(px(0.), -(line_h * line as f32)), cx);
        });
    }

    /// The Result follows the panes: a wheel over the panes moves the editor
    /// to the same line. The direction is deliberately one-way — the editor
    /// recentres itself whenever its text is re-composed, and mirroring that
    /// back would yank the panes to the top on every pick.
    fn sync_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_ref() else {
            return;
        };
        let row_h = f32::from(row_height(theme::font_mono_meta()));
        let line_h = f32::from(
            pane.editor
                .read(cx)
                .line_height()
                .unwrap_or_else(|| px(theme::font_mono_meta())),
        );
        if row_h <= 0. || line_h <= 0. {
            return;
        }
        let pane_y = (-f32::from(self.panes_scroll.offset().y)).max(0.);
        if (pane_y - self.last_panes_y).abs() <= 0.5 {
            return;
        }
        let target = (pane_y / row_h) * line_h;
        let editor = pane.editor.clone();
        editor.update(cx, |state, cx| {
            state.set_scroll_offset(gpui::point(px(0.), px(-target)), cx);
        });
        self.last_panes_y = pane_y;
    }

    /// Puts the Result back on the line the panes show after a compose reset
    /// the editor's own scroll: a pick must not move the reader's place.
    fn restore_result_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_ref() else {
            return;
        };
        let row_h = f32::from(row_height(theme::font_mono_meta()));
        let line_h = f32::from(
            pane.editor
                .read(cx)
                .line_height()
                .unwrap_or_else(|| px(theme::font_mono_meta())),
        );
        if row_h <= 0. || line_h <= 0. {
            return;
        }
        let pane_y = (-f32::from(self.panes_scroll.offset().y)).max(0.);
        let target = (pane_y / row_h) * line_h;
        let editor = pane.editor.clone();
        editor.update(cx, |state, cx| {
            state.set_scroll_offset(gpui::point(px(0.), px(-target)), cx);
        });
        self.last_panes_y = pane_y;
    }

    /// Clones the selected file's rows and stage lines once, not per frame.
    fn sync_shown(&mut self) {
        let file = self
            .session
            .as_ref()
            .and_then(|session| session.files.get(self.selected));
        let key = (
            self.generation,
            self.selected,
            file.map(|file| file.path().to_string()).unwrap_or_default(),
        );
        if self.shown.as_ref().is_some_and(|shown| shown.key == key) {
            return;
        }
        self.shown = match file {
            Some(MergeFile::Text(text)) => Some(ShownFile {
                key,
                rows: Rc::new(text.rows.clone()),
                ours: Rc::new(text.ours.clone()),
                theirs: Rc::new(text.theirs.clone()),
                result: Rc::new(text.result.clone()),
                blocks: Rc::new(text.blocks.clone()),
                base: Rc::new(text.base.clone()),
            }),
            _ => None,
        };
    }

    /// Seeds the Result from the worktree file, once per selected file. The
    /// picks start on the Current side and the composed text follows them.
    /// The session's result lines are the fallback when the file cannot be
    /// read (it was deleted under us mid-merge).
    ///
    /// The read runs on the background executor: a whole-file `read_to_string`
    /// inside `draw` holds the frame for as long as the disk takes, and the
    /// other reads in this app never run there. The page asks once per file,
    /// remembers the ask in `seed_reading`, and builds the pane from the
    /// answer when it lands.
    fn ensure_result(
        &mut self,
        folder: &str,
        path: &str,
        fallback: Rc<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // already seeded for this file, or its read is on its way: one ask
        if self
            .result
            .as_ref()
            .is_some_and(|pane| pane.folder == folder && pane.path == path)
        {
            return;
        }
        if self.seed_reading.as_deref() == Some(path) {
            return;
        }
        self.seed_reading = Some(path.to_string());
        let read = Path::new(folder).join(path);
        let folder_text = folder.to_string();
        let path_text = path.to_string();
        // the fallback is cloned into the task rather than borrowed: it comes
        // from the session snapshot, which belongs to the UI thread
        let fallback_lines = fallback.as_ref().clone();
        cx.spawn_in(window, async move |this, cx| {
            let (base, stamp) = cx
                .background_executor()
                .spawn(async move {
                    let base = std::fs::read_to_string(&read).unwrap_or_else(|_| {
                        let mut text = fallback_lines.join("\n");
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text
                    });
                    (base, file_stamp(&read))
                })
                .await;
            let _ = this.update_in(cx, |page, window, cx| {
                // the user may have picked another file while the read ran;
                // its own ask must win
                if page.seed_reading.as_deref() != Some(path_text.as_str()) {
                    return;
                }
                page.seed_reading = None;
                page.seed_result(&folder_text, &path_text, base, stamp, window, cx);
            });
        })
        .detach();
    }

    /// Builds the Result pane from a file read off the UI thread. The editor
    /// is created here because it needs the window; everything the read
    /// produced (the text and the file's stamp) is already in hand.
    fn seed_result(
        &mut self,
        folder: &str,
        path: &str,
        base: String,
        stamp: Option<std::time::SystemTime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = buffer_conflicts(&base);
        let picks: Vec<BlockPick> = origin.iter().map(BlockPick::fresh).collect();
        let text = compose(&base, &origin, &picks);
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(true)
                .folding(false)
                .auto_close(false)
                .smart_indent(false)
        });
        editor.update(cx, |state, cx| state.set_value(&text, window, cx));
        let decorations = editor.update(cx, |state, cx| {
            state
                .create_range_decorations_collection(result_decorations(&text, &origin, &picks), cx)
        });
        cx.observe(&editor, move |this, editor, cx| {
            let value = editor.read(cx).value().to_string();
            this.buffer_edited(value, cx);
        })
        .detach();
        let unresolved = count_unresolved(&origin, &picks);
        self.result = Some(ResultPane {
            folder: folder.to_string(),
            path: path.to_string(),
            editor,
            base,
            origin,
            picks,
            text: text.clone(),
            saved: text,
            dirty: false,
            unresolved,
            decorations: Some(decorations),
            error: None,
            stamp,
            checked_at: std::time::Instant::now(),
            external: false,
        });
    }

    /// Follows the worktree: a changed file reloads itself while the buffer is
    /// clean, and asks the user to Reload while it has unsaved edits. The
    /// check runs off the render thread — a stat and, when the file moved, a
    /// whole-file read — once a second while the page is drawn, and its answer
    /// is applied here.
    fn check_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_mut() else {
            return;
        };
        if self.checking_external || pane.checked_at.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        pane.checked_at = std::time::Instant::now();
        // a dirty buffer is only flagged: there is nothing to read for it
        if pane.dirty {
            let path = Path::new(&pane.folder).join(&pane.path);
            let known = pane.stamp;
            let folder_text = pane.folder.clone();
            let path_text = pane.path.clone();
            self.checking_external = true;
            cx.spawn_in(window, async move |this, cx| {
                let stamp = cx
                    .background_executor()
                    .spawn(async move { file_stamp(&path) })
                    .await;
                let _ = this.update_in(cx, |page, _, cx| {
                    page.checking_external = false;
                    if stamp.is_some() && stamp != known {
                        page.note_external(&folder_text, &path_text, cx);
                    }
                });
            })
            .detach();
            return;
        }
        let path = Path::new(&pane.folder).join(&pane.path);
        let known = pane.stamp;
        let folder_text = pane.folder.clone();
        let path_text = pane.path.clone();
        self.checking_external = true;
        cx.spawn_in(window, async move |this, cx| {
            let (stamp, base) = cx
                .background_executor()
                .spawn(async move {
                    let stamp = file_stamp(&path);
                    // only a file that actually moved is read
                    let base = match stamp {
                        Some(stamp) if Some(stamp) != known => std::fs::read_to_string(&path).ok(),
                        _ => None,
                    };
                    (stamp, base)
                })
                .await;
            let _ = this.update_in(cx, |page, window, cx| {
                page.checking_external = false;
                let Some(pane) = page.result.as_mut() else {
                    return;
                };
                // the answer belongs to the file the pane shows now
                if pane.folder != folder_text || pane.path != path_text {
                    return;
                }
                // no stamp (the file went away) or the same one: nothing moved
                if stamp.is_none() || stamp == pane.stamp {
                    return;
                }
                if pane.dirty {
                    pane.external = true;
                    cx.notify();
                    return;
                }
                let Some(base) = base else {
                    return;
                };
                page.adopt_external_base(base, window, cx);
            });
        })
        .detach();
    }

    /// Flags the open buffer as changed on disk: the state the Result bar's
    /// "Changed on disk — Reload to take it" reads.
    fn note_external(&mut self, folder: &str, path: &str, cx: &mut Context<Self>) {
        if let Some(pane) = self.result.as_mut()
            && pane.folder == folder
            && pane.path == path
        {
            pane.external = true;
            cx.notify();
        }
    }

    /// Replaces the open buffer with a clean read of the worktree file: the
    /// reload a changed file gets while it has no unsaved edits. It reuses
    /// [seed_pane], so the outside edit lands exactly as the Reload button's
    /// reload does — the editor is the existing one either way, so the
    /// reader's place and focus survive.
    fn adopt_external_base(&mut self, base: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_mut() else {
            return;
        };
        seed_pane(pane, base, window, cx);
        self.active_conflict = self
            .active_conflict
            .min(pane.origin.len().saturating_sub(1));
        cx.notify();
    }

    /// Follows the editor: typing makes the buffer dirty; the picks stay as
    /// the strip shows them until the user turns one.
    fn buffer_edited(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_mut() else {
            return;
        };
        if text == pane.text {
            return;
        }
        pane.dirty = text != pane.saved;
        pane.text = text;
        if let Some(decorations) = pane.decorations.as_ref() {
            decorations.set(Vec::new(), cx);
        }
        cx.notify();
    }

    /// Turns one line's pick and recomposes the Result from the picks. This is
    /// the only way a conflict is resolved: no side is written wholesale.
    fn toggle_line(
        &mut self,
        block: usize,
        side: Side,
        local: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = {
            let Some(pane) = self.result.as_mut() else {
                return;
            };
            let Some(pick) = pane.picks.get_mut(block) else {
                return;
            };
            pick.flip(side, local);
            let text = compose(&pane.base, &pane.origin, &pane.picks);
            let saved = pane.saved.clone();
            let editor = pane.editor.clone();
            let unresolved = count_unresolved(&pane.origin, &pane.picks);
            editor.update(cx, |state, cx| state.set_value(&text, window, cx));
            if let Some(decorations) = pane.decorations.as_ref() {
                decorations.set(result_decorations(&text, &pane.origin, &pane.picks), cx);
            }
            pane.text = text.clone();
            pane.dirty = text != saved;
            pane.unresolved = unresolved;
            pane.origin.len()
        };
        self.active_conflict = self.active_conflict.min(count.saturating_sub(1));
        self.restore_result_scroll(cx);
        cx.notify();
    }

    /// Writes the composed Result to the worktree through an atomic replace.
    ///
    /// The stamp is re-read immediately before the write: [check_external]
    /// only runs once a second and a dirty buffer is merely flagged, so a
    /// `git checkout`/rebase/editor save landing in that window used to be
    /// overwritten without a word. A moved stamp refuses the write instead:
    /// the buffer and its unsaved edits are kept, `error` says why, and the
    /// bar's Reload is the way to take the file the worktree now has.
    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let saved = {
            let Some(pane) = self.result.as_mut() else {
                return false;
            };
            let path = Path::new(&pane.folder).join(&pane.path);
            match file_stamp(&path) {
                // the stamp only has to match the one the buffer was read at;
                // a file that never existed (`None` both times) is a save
                stamp if stamp == pane.stamp => {
                    match warpui_kit_platform::io::write_atomically(&path, &pane.text) {
                        Ok(()) => {
                            pane.saved = pane.text.clone();
                            pane.dirty = false;
                            pane.error = None;
                            // the stamp of what was just published, so the
                            // next check compares against this write rather
                            // than the pre-save one
                            pane.stamp = file_stamp(&path);
                            pane.checked_at = std::time::Instant::now();
                            pane.external = false;
                            self.switch_blocked = false;
                            true
                        }
                        Err(error) => {
                            pane.error = Some(format!("Could not save: {error:#}"));
                            false
                        }
                    }
                }
                // the outside edit wins over the buffer: never write over it,
                // and say so instead of failing silently
                _ => {
                    pane.external = true;
                    pane.error = Some(if path.exists() {
                        "Not saved: the file changed on disk since it was read — Reload to take it"
                            .into()
                    } else {
                        "Not saved: the file is gone from disk — Reload to take the change".into()
                    });
                    false
                }
            }
        };
        cx.notify();
        saved
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.result.as_mut() else {
            return;
        };
        let path = Path::new(&pane.folder).join(&pane.path);
        match std::fs::read_to_string(&path) {
            Ok(base) => {
                seed_pane(pane, base, window, cx);
                self.active_conflict = self
                    .active_conflict
                    .min(pane.origin.len().saturating_sub(1));
                self.switch_blocked = false;
            }
            Err(error) => pane.error = Some(format!("Could not reload: {error}")),
        }
        cx.notify();
    }

    /// The session's count with the selected file's picks swapped in, so the
    /// header and the list follow the choices.
    fn unresolved_total(&self, session: &MergeSession) -> usize {
        let disk = session
            .files
            .get(self.selected)
            .and_then(|file| match file {
                MergeFile::Text(text) => Some(text.unresolved()),
                MergeFile::WholeFile(_) => None,
            });
        match (disk, self.result.as_ref()) {
            (Some(disk), Some(pane)) if self.pane_matches(pane) => {
                session.unresolved() - disk + pane.unresolved
            }
            _ => session.unresolved(),
        }
    }

    fn pane_matches(&self, pane: &ResultPane) -> bool {
        self.session
            .as_ref()
            .and_then(|session| session.files.get(self.selected))
            .is_some_and(|file| file.path() == pane.path)
    }
}

impl Render for MergePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.store
            .update(cx, |store, cx| store.ensure_merge_loaded(cx));
        let (repos, target, generation) = {
            let store = self.store.read(cx);
            (
                store.merge_repos(),
                store.merge_target(),
                store.merge_generation,
            )
        };
        if generation != self.generation {
            self.generation = generation;
            self.session = self.store.read(cx).merge.clone();
            self.selected = 0;
            self.shown = None;
            self.result = None;
            self.seed_reading = None;
            self.checking_external = false;
            self.switch_blocked = false;
            self.active_conflict = 0;
            self.abort_armed = None;
        }
        let Some(target) = target else {
            return div().size_full().into_any_element();
        };
        if self.session.is_none() {
            let store = self.store.read(cx);
            let still_loading =
                store.merge_loading || store.merge_loaded_for.as_deref() != Some(target.as_str());
            return if still_loading {
                loading(&target)
            } else {
                resolved(&target)
            }
            .into_any_element();
        }
        self.sync_shown();
        let Some(session) = self.session.as_ref() else {
            return loading(&target).into_any_element();
        };

        // every path is staged: the operation is still stopped and only
        // Complete or Abort ends it, so the page keeps its head and swaps the
        // panes for the sentence that says what is left
        if session.files.is_empty() {
            let unresolved = 0;
            let header = self.header(&target, &repos, session, unresolved, cx);
            return div()
                .id("merge-page")
                .debug_selector(|| "merge-page".into())
                .size_full()
                .flex()
                .flex_col()
                .min_h_0()
                .child(header)
                .child(resolved_body(session))
                .into_any_element();
        }
        let labels = session.side_labels();
        let text_file = match session.files.get(self.selected) {
            Some(MergeFile::Text(text)) => {
                Some((text.path.clone(), text.ours.len(), text.theirs.len()))
            }
            _ => None,
        };
        let whole = match session.files.get(self.selected) {
            Some(MergeFile::WholeFile(whole)) => Some((whole.path.clone(), whole.reason)),
            _ => None,
        };
        let detail = self.detail(&target, labels, text_file, whole, window, cx);
        // after the detail seeded the pane: its picks decide the counts the
        // header and the file list show on this same frame
        let Some(session) = self.session.as_ref() else {
            return empty_detail("Reading the conflict…");
        };
        let unresolved = self.unresolved_total(session);
        let header = self.header(&target, &repos, session, unresolved, cx);
        let list = self.file_list(session, cx);
        div()
            .id("merge-page")
            .debug_selector(|| "merge-page".into())
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(header)
            .child(resize::row(
                &self.store,
                Pane::PageList,
                shell::panes().child(list).child(detail),
            ))
            .into_any_element()
    }
}

impl MergePage {
    fn header(
        &self,
        target: &str,
        repos: &[(String, String)],
        session: &MergeSession,
        unresolved: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (source_label, stash_hint) = if session.operation.is_none() {
            let store = self.store.read(cx);
            (
                Some(store.conflict_label(target)),
                store
                    .stash_conflict(target)
                    .map(|stash| format!("{} is still listed", stash.reference)),
            )
        } else {
            (None, None)
        };
        let title = if session.operation.is_some() {
            "Merge"
        } else {
            "Resolve conflicts"
        };
        let mut row = div()
            .id("merge-header")
            .debug_selector(|| "merge-header".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .h(px(46.))
            .flex_none()
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .id("merge-title")
                    .debug_selector(|| "merge-title".into())
                    .role(gpui::Role::Label)
                    .aria_label(title)
                    .test_support()
                    .text_size(px(theme::font_body()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(repo_name(target)),
            );
        // the page is already named Merge for a merge; the chip gives the
        // other operations their own name and the unmerged-only resolver its
        // source ("Stash apply", "Stash pop", or the generic label)
        if let Some(operation) = session.operation
            && operation != MergeOperation::Merge
        {
            row = row.child(
                div()
                    .id("merge-operation-chip")
                    .debug_selector(|| "merge-operation-chip".into())
                    .role(gpui::Role::Label)
                    .aria_label(operation.title())
                    .test_support()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(operation.title()),
            );
        }
        if let Some(label) = source_label {
            row = row.child(
                div()
                    .id("merge-source-label")
                    .debug_selector(|| "merge-source-label".into())
                    .role(gpui::Role::Label)
                    .aria_label(label.clone())
                    .test_support()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(label),
            );
        }
        if let Some(hint) = stash_hint {
            row = row.child(
                div()
                    .id("merge-stash-hint")
                    .debug_selector(|| "merge-stash-hint".into())
                    .role(gpui::Role::Label)
                    .aria_label(hint.clone())
                    .test_support()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_muted())
                    .child(hint),
            );
        }
        if unresolved > 0 {
            row = row.child(
                div()
                    .px_2()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .rounded(px(10.))
                    .bg(theme::tint(theme::WARN))
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text())
                    .child(format!("{unresolved} unresolved")),
            );
        }
        row = row.child(div().flex_1());
        if repos.len() > 1 {
            for (folder, operation) in repos {
                let folder = folder.clone();
                let picked = folder.clone();
                let selected = folder == target;
                row = row.child(
                    div()
                        .id(SharedString::from(format!("merge-repo-{folder}")))
                        .debug_selector(|| "merge-repo-chip".into())
                        .cursor_pointer()
                        .px_2()
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .rounded(px(10.))
                        .text_size(px(theme::font_micro()))
                        .when(selected, |chip| {
                            chip.bg(theme::tint(theme::accent()))
                                .text_color(theme::text())
                        })
                        .when(!selected, |chip| {
                            chip.bg(theme::panel()).text_color(theme::text_dim())
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.result.as_ref().is_some_and(|pane| pane.dirty) {
                                this.switch_blocked = true;
                                cx.notify();
                                return;
                            }
                            this.selected = 0;
                            this.shown = None;
                            this.result = None;
                            this.abort_armed = None;
                            this.store.update(cx, |store, cx| {
                                store.select_merge_folder(picked.clone(), cx);
                            });
                        }))
                        .child(format!("{} · {}", repo_name(&folder), operation)),
                );
            }
        }
        row = row.child(Self::close_button(cx));
        // Continue/Abort exist only for git's stopped operations; an
        // unmerged-only session ends when its last path is staged.
        if let Some(operation) = session.operation {
            row = row
                .child(self.abort_button(target, operation, cx))
                .child(self.complete_button(target, session, operation, cx));
        }
        row.into_any_element()
    }

    /// The one verb that ends the operation successfully. Its gate is the
    /// index, not the picks: a conflict whose lines are all taken in the editor
    /// is still unmerged until its file is staged, and git refuses to commit
    /// over an unmerged path. The session lists an unmerged path until that
    /// stage lands, so "no rows left" is exactly git's own condition.
    fn complete_button(
        &self,
        target: &str,
        session: &MergeSession,
        operation: MergeOperation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = session.files.is_empty();
        let folder = target.to_string();
        let entity = cx.entity();
        primary_button(
            "merge-complete",
            operation.complete_label(),
            enabled,
            move |_, _, cx| {
                let folder = folder.clone();
                entity.update(cx, |this, cx| {
                    this.abort_armed = None;
                    this.store
                        .update(cx, |store, cx| store.continue_merge(folder, cx));
                });
            },
        )
    }

    /// The destructive one: two clicks, like every other discard in the app,
    /// and the tooltip says what comes back.
    fn abort_button(
        &self,
        target: &str,
        operation: MergeOperation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let armed = self.abort_armed.as_deref() == Some(target);
        let label = if armed {
            "Confirm abort"
        } else {
            operation.abort_label()
        };
        let folder = target.to_string();
        let mut button = div()
            .id("merge-abort")
            .debug_selector(|| "merge-abort".into())
            .a11y_button(label)
            .cursor_pointer()
            .flex_shrink_0()
            .flex()
            .items_center()
            .h(shell::control_height())
            .px_3()
            .rounded(px(6.))
            .border_1()
            .border_color(if armed {
                theme::DANGER
            } else {
                theme::line_strong()
            })
            .text_size(px(theme::font_control()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if armed { theme::DANGER } else { theme::text() })
            .hover(|s| s.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.abort_armed.as_deref() == Some(folder.as_str()) {
                    this.abort_armed = None;
                    let folder = folder.clone();
                    this.store
                        .update(cx, |store, cx| store.abort_merge(folder, cx));
                } else {
                    this.abort_armed = Some(folder.clone());
                    cx.notify();
                }
            }))
            .child(label);
        if !armed {
            button = button.tooltip(tooltip_text(operation.abort_gives_back().to_string()));
        }
        button.into_any_element()
    }

    /// Leaves the editor without touching the operation: a view change, so it
    /// stays plain. The rail and the Changes banner bring the page back.
    fn close_button(cx: &mut Context<Self>) -> AnyElement {
        let close_entity = cx.entity();
        neutral_button("merge-close", "Close", true, move |_, _, cx| {
            close_entity.update(cx, |this, cx| {
                this.store
                    .update(cx, |store, cx| store.close_merge_editor(cx));
            });
        })
    }

    fn file_list(&self, session: &MergeSession, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div()
            .id("merge-files")
            .debug_selector(|| "merge-files".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for (index, file) in session.files.iter().enumerate() {
            rows = rows.child(self.file_row(index, file, cx));
        }
        shell::list_pane(self.store.read(cx).list_width())
            .relative()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .h(px(34.))
                    .flex_none()
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_muted())
                            .child("UNMERGED FILES"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(session.files.len().to_string()),
                    ),
            )
            .child(rows)
            .child(resize::handle(Pane::PageList))
            .into_any_element()
    }

    fn file_row(&self, index: usize, file: &MergeFile, cx: &mut Context<Self>) -> AnyElement {
        let selected = index == self.selected;
        let (detail, attention) = match file {
            MergeFile::Text(text) => {
                let unresolved = if selected {
                    self.result
                        .as_ref()
                        .map(|pane| pane.unresolved)
                        .unwrap_or_else(|| text.unresolved())
                } else {
                    text.unresolved()
                };
                (format!("{unresolved} unresolved"), unresolved > 0)
            }
            MergeFile::WholeFile(whole) => (whole.reason.label().to_string(), true),
        };
        let aria = format!("{}, {detail}", file_name(file.path()));
        shell::list_row(SharedString::from(format!("merge-file-{index}")), selected)
            .debug_selector(|| "merge-file-row".into())
            .a11y_button(aria)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text())
                    .child(file_name(file.path())),
            )
            .child(
                div()
                    .text_size(px(theme::font_micro()))
                    .when(attention, |line| line.text_color(theme::WARN))
                    .when(!attention, |line| line.text_color(theme::text_muted()))
                    .child(detail),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.pick_file(index, cx)))
            .into_any_element()
    }

    fn detail(
        &mut self,
        target: &str,
        labels: (&'static str, &'static str),
        text_file: Option<(String, usize, usize)>,
        whole: Option<(String, WholeFileReason)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some((path, ours_lines, theirs_lines)) = text_file {
            let fallback = self
                .shown
                .as_ref()
                .map(|shown| shown.result.clone())
                .unwrap_or_default();
            self.ensure_result(target, &path, fallback, window, cx);
            self.check_external(window, cx);
            self.sync_scroll(cx);
            let panes = self.source_panes(labels, &path, ours_lines, theirs_lines, window, cx);
            let result = self.result_section(cx);
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                // the wrapper has to be a flex column or the list inside gets
                // no bounded height and renders no rows at all
                .child(div().flex().flex_col().flex_1().min_h_0().child(panes))
                .child(div().h(px(1.)).flex_none().bg(theme::hairline()))
                .child(div().flex_1().min_h_0().flex().flex_col().child(result))
                .into_any_element();
        }
        if let Some((path, reason)) = whole {
            let entity = cx.entity();
            let ours_entity = entity.clone();
            let theirs_entity = entity.clone();
            let ours_folder = target.to_string();
            let theirs_folder = target.to_string();
            let ours_path = path.clone();
            let theirs_path = path.clone();
            let ours = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                let folder = ours_folder.clone();
                let path = ours_path.clone();
                ours_entity.update(cx, |this, cx| {
                    this.store.update(cx, |store, cx| {
                        store.take_merge_side(folder, path, MergeSide::Ours, cx)
                    });
                });
            };
            let theirs = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                let folder = theirs_folder.clone();
                let path = theirs_path.clone();
                theirs_entity.update(cx, |this, cx| {
                    this.store.update(cx, |store, cx| {
                        store.take_merge_side(folder, path, MergeSide::Theirs, cx)
                    });
                });
            };
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(file_name(&path)),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(reason.label()),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(neutral_button(
                            "merge-whole-ours",
                            format!("Take {}", labels.0),
                            true,
                            ours,
                        ))
                        .child(neutral_button(
                            "merge-whole-theirs",
                            format!("Take {}", labels.1),
                            true,
                            theirs,
                        )),
                )
                .into_any_element();
        }
        empty_detail("No file selected")
    }

    fn source_panes(
        &mut self,
        labels: (&'static str, &'static str),
        path: &str,
        ours_lines: usize,
        theirs_lines: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(shown) = self.shown.as_ref() else {
            return empty_detail("Reading the conflict…");
        };
        let rows = shown.rows.clone();
        let ours = shown.ours.clone();
        let theirs = shown.theirs.clone();
        let base_lines = shown.base.clone();
        let blocks = shown.blocks.clone();
        let picks = self
            .result
            .as_ref()
            .map(|pane| pane.picks.clone())
            .unwrap_or_default();
        // the kit draws the aligned columns; the pick boxes are its opt-in
        // leading cells, so nothing else in the kit grows a control column
        // the lead cells are built by the kit after this call returns nothing,
        // so the closure owns what it needs and reaches the page through its
        // entity rather than borrowing the render context
        let entity = cx.entity();
        let mut lead = {
            let blocks = blocks.clone();
            let picks = picks.clone();
            move |side: AlignedSide, line: Option<u32>| -> Option<AnyElement> {
                let (block, pick_side, local) = map_pick_line(&blocks, side, line?)?;
                let checked = picks
                    .get(block)
                    .is_some_and(|pick| pick.picked(pick_side, local));
                let side_name = match pick_side {
                    Side::Ours => "ours",
                    Side::Theirs => "theirs",
                };
                let selector = format!("merge-pick-{block}-{side_name}-{local}");
                let label = format!(
                    "Take {} line {} for conflict {}",
                    match pick_side {
                        Side::Ours => "Current",
                        Side::Theirs => "Incoming",
                    },
                    line.unwrap_or(local as u32 + 1),
                    block + 1
                );
                let pick_entity = entity.clone();
                Some(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector.clone())
                        .a11y_toggle(label, checked)
                        .w(px(PICK_W))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(
                            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                                pick_entity.update(cx, |this, cx| {
                                    this.toggle_line(block, pick_side, local, window, cx)
                                });
                            },
                        )
                        .child(aligned_pick_box(checked))
                        .into_any_element(),
                )
            }
        };
        // only the rows the panes' viewport can show: a 10k-line file draws
        // a few dozen divs, and the padding keeps the scrollbar honest
        // gpui's offset grows negative as the body scrolls down; the window
        // wants the scrolled distance
        let scrolled = (-f32::from(self.panes_scroll.offset().y)).max(0.);
        let (start, end) = visible_window(
            rows.len(),
            scrolled,
            f32::from(self.panes_scroll.bounds().size.height),
            f32::from(row_height(theme::font_mono_meta())),
        );
        let aligned: Vec<AlignedRow> = rows[start..end]
            .iter()
            .map(|row| AlignedRow {
                left: row.ours.and_then(|index| {
                    ours.get(index as usize)
                        .map(|text| (index + 1, text.as_str()))
                }),
                right: row.theirs.and_then(|index| {
                    theirs
                        .get(index as usize)
                        .map(|text| (index + 1, text.as_str()))
                }),
                base: row.base.and_then(|index| {
                    base_lines
                        .get(index as usize)
                        .map(|text| (index + 1, text.as_str()))
                }),
                changed: row.block.is_some(),
            })
            .collect();
        let lead_ref: &mut dyn FnMut(AlignedSide, Option<u32>) -> Option<AnyElement> = &mut lead;
        // token colors and the ancestor column are this screen's opt-ins on
        // the kit's toggles; every other diff surface keeps the plain view
        let mut options = AlignedOptions::new(theme::font_mono_meta());
        options.lead = Some(lead_ref);
        options.padding = (start, rows.len() - end);
        options.syntax = lang_from_path(path);
        options.base = self.show_base;
        let body = render_aligned(&aligned, options, window, cx);
        let mut head = vec![(labels.0, ours_lines)];
        if self.show_base {
            head.push(("Base", base_lines.len()));
        }
        head.push((labels.1, theirs_lines));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(aligned_pane_head_for(&head, true, theme::font_mono_meta()))
            .child(
                div()
                    .id("merge-panes-scroll")
                    .debug_selector(|| "merge-panes".into())
                    .role(gpui::Role::Group)
                    .aria_label("Merge source panes, Current and Incoming")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.panes_scroll)
                    .track_focus(&self.panes_focus)
                    .on_key_down(cx.listener(|this, event, window, cx| {
                        if this.handle_panes_key(event, window, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            if !this.panes_focus.is_focused(window) {
                                window.focus(&this.panes_focus, cx);
                            }
                        }),
                    )
                    .child(body),
            )
            .into_any_element()
    }

    fn result_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(pane) = self.result.as_ref() else {
            return empty_detail("Reading the result…");
        };
        let entity = cx.entity();
        let save_entity = entity.clone();
        let reload_entity = entity.clone();
        let unresolved = pane.unresolved;

        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(34.))
            .flex_none()
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child("RESULT"),
            );
        if unresolved > 0 {
            bar = bar.child(
                div()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::WARN)
                    .child(format!("{unresolved} unresolved")),
            );
        } else {
            bar = bar.child(
                div()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::SUCCESS_BRIGHT)
                    .child("Resolved"),
            );
        }
        if self.switch_blocked {
            bar = bar.child(
                div()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::WARN)
                    .child("Unsaved edits — Save or Reload before switching files"),
            );
        }
        if let Some(error) = pane.error.as_ref() {
            bar = bar.child(
                div()
                    // the refusal names itself: a probe (and a person) can
                    // tell "not saved" from the file's own write error
                    .debug_selector(|| "merge-save-error".into())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        if pane.dirty {
            bar = bar.child(
                div()
                    .debug_selector(|| "merge-dirty".into())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::WARN)
                    .child("Unsaved"),
            );
        }
        if pane.external {
            bar = bar.child(
                div()
                    .debug_selector(|| "merge-external".into())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::WARN)
                    .child("Changed on disk — Reload to take it"),
            );
        }
        // the keys row: `?` opens the sheet that lists them all
        bar = bar.child(
            div()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_dim())
                .child("Alt+↑/↓ conflicts · Alt+B base column · ? all keys"),
        );
        let has_base = self
            .shown
            .as_ref()
            .is_some_and(|shown| !shown.base.is_empty());
        let prev_entity = entity.clone();
        let next_entity = entity.clone();
        bar = bar.child(div().flex_1());
        // the ancestor column only exists where the marker style carried one
        if has_base {
            let base_entity = entity.clone();
            let base_on = self.show_base;
            bar = bar.child(
                icon_button(
                    "merge-base",
                    if base_on {
                        "Hide the base column"
                    } else {
                        "Show the base column"
                    },
                )
                .debug_selector(|| "merge-base".into())
                .on_click(move |_, _, cx| {
                    base_entity.update(cx, |this, cx| {
                        this.show_base = !this.show_base;
                        cx.notify();
                    });
                })
                .child(icon(
                    "icons/icon-diff-split.svg",
                    px(theme::icon_small()),
                    if base_on {
                        theme::accent()
                    } else {
                        theme::text_dim()
                    },
                )),
            );
        }
        bar = bar
            .child(
                icon_button("merge-prev", "Previous conflict")
                    .debug_selector(|| "merge-prev".into())
                    .on_click(move |_, window, cx| {
                        prev_entity.update(cx, |this, cx| this.step_conflict(-1, window, cx));
                    })
                    .child(icon(
                        "icons/icon-arrow-up.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            )
            .child(
                icon_button("merge-next", "Next conflict")
                    .debug_selector(|| "merge-next".into())
                    .on_click(move |_, window, cx| {
                        next_entity.update(cx, |this, cx| this.step_conflict(1, window, cx));
                    })
                    .child(icon(
                        "icons/icon-arrow-down.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            )
            .child(
                icon_button("merge-reload", "Reload the worktree file")
                    .debug_selector(|| "merge-reload".into())
                    .on_click(move |_, window, cx| {
                        reload_entity.update(cx, |this, cx| this.reload(window, cx))
                    })
                    .child(icon(
                        "icons/icon-refresh.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            )
            .child(
                icon_button("merge-save", "Save the result")
                    .debug_selector(|| "merge-save".into())
                    .on_click(move |_, _, cx| {
                        save_entity.update(cx, |this, cx| {
                            this.save(cx);
                        });
                    })
                    .child(icon(
                        "icons/icon-save.svg",
                        px(theme::icon_small()),
                        theme::text_dim(),
                    )),
            );
        let stage_entity = entity.clone();
        let stage_folder = pane.folder.clone();
        let stage_path = pane.path.clone();
        let stage_name = repo_name(&pane.folder);
        let can_stage = unresolved == 0 && pane.error.is_none();
        bar = bar.child(primary_button(
            "merge-stage",
            "Stage",
            can_stage,
            move |_, _, cx| {
                let folder = stage_folder.clone();
                let path = stage_path.clone();
                let name = stage_name.clone();
                stage_entity.update(cx, |this, cx| {
                    // a refused save still staged the *index*: the worktree
                    // text on screen never reached disk, so the stage would
                    // have committed whatever the outside change left there.
                    // The refusal keeps its own error on the bar; this only
                    // names the verb that did not run.
                    if this.save(cx) {
                        this.store
                            .update(cx, |store, cx| store.stage_merge_file(folder, path, cx));
                    } else {
                        this.store.update(cx, |store, cx| {
                            store.notify_error(format!(
                                "Not staged: saving {path} in {name} was refused — Reload, then stage"
                            ));
                            cx.notify();
                        });
                    }
                });
            },
        ));

        let editor = Editor::new(&pane.editor)
            .bordered(false)
            .appearance(false)
            .h_full()
            .aria_label("Merge result")
            .font_family(SharedString::from(theme::code_font()))
            .text_size(px(theme::font_mono_meta()));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(bar)
            .child(div().flex_1().min_h_0().child(editor))
            .into_any_element()
    }
}

/// The line one conflict starts at in the composed text: the block's own
/// start, shifted by the lines the earlier blocks gave back or took.
fn composed_line(pane: &ResultPane, index: usize) -> usize {
    let mut cursor = 0usize;
    let mut line = 0usize;
    for (block_index, block) in pane.origin.iter().enumerate() {
        let start = block.result.start as usize;
        line += start.saturating_sub(cursor);
        cursor = start + block.result.len as usize;
        if block_index == index {
            return line;
        }
        line += pane
            .picks
            .get(block_index)
            .map(BlockPick::count)
            .unwrap_or(0);
    }
    line
}

/// One band per picked line in the composed text, in the side's color: the
/// Result shows where every line it holds came from, like the panes.
fn result_decorations(
    text: &str,
    origin: &[BufferConflict],
    picks: &[BlockPick],
) -> Vec<RangeDecoration> {
    let mut bands = Vec::new();
    let mut cursor = 0usize;
    let mut line = 0usize;
    for (block, pick) in origin.iter().zip(picks) {
        let start = block.result.start as usize;
        line += start.saturating_sub(cursor);
        cursor = start + block.result.len as usize;
        for side in pick.chosen_sides(block) {
            if let Some(range) = line_byte_range(
                text,
                LineSpan {
                    start: line as u32,
                    len: 1,
                },
            ) {
                let color = match side {
                    Side::Ours => AlignedSide::Left.wash(),
                    Side::Theirs => AlignedSide::Right.wash(),
                };
                bands.push(RangeDecoration::new(range).with_color(color));
            }
            line += 1;
        }
    }
    bands
}

/// The byte range one line span covers, its newlines included.
fn line_byte_range(text: &str, span: LineSpan) -> Option<std::ops::Range<usize>> {
    let mut ends = Vec::new();
    let mut at = 0;
    for piece in text.split_inclusive('\n') {
        at += piece.len();
        ends.push(at);
    }
    let start_line = span.start as usize;
    if ends.is_empty() || start_line >= ends.len() {
        return None;
    }
    let start = if start_line == 0 {
        0
    } else {
        ends[start_line - 1]
    };
    let end_line = (start_line + span.len as usize).min(ends.len());
    if end_line == 0 {
        return None;
    }
    let end = ends[end_line - 1];
    (end > start).then_some(start..end)
}

/// The pick a line number maps to: the aligned row carries a file line, the
/// picks are keyed by block and the block's own line index.
fn map_pick_line(
    blocks: &[ConflictBlock],
    side: AlignedSide,
    line: u32,
) -> Option<(usize, Side, usize)> {
    let zero = line.saturating_sub(1) as usize;
    for (index, block) in blocks.iter().enumerate() {
        let span = match side {
            AlignedSide::Left => block.ours,
            AlignedSide::Right => block.theirs,
        };
        let Some(span) = span else {
            continue;
        };
        let start = span.start as usize;
        if zero >= start && zero < start + span.len as usize {
            let pick_side = match side {
                AlignedSide::Left => Side::Ours,
                AlignedSide::Right => Side::Theirs,
            };
            return Some((index, pick_side, zero - start));
        }
    }
    None
}

/// Rebuilds a pane's picks from a new marker text: the picks, the composed
/// buffer and the editor all follow it.
fn seed_pane(pane: &mut ResultPane, base: String, window: &mut Window, cx: &mut gpui::App) {
    let origin = buffer_conflicts(&base);
    let picks: Vec<BlockPick> = origin.iter().map(BlockPick::fresh).collect();
    let text = compose(&base, &origin, &picks);
    let editor = pane.editor.clone();
    editor.update(cx, |state, cx| state.set_value(&text, window, cx));
    if let Some(decorations) = pane.decorations.as_ref() {
        decorations.set(result_decorations(&text, &origin, &picks), cx);
    }
    pane.base = base;
    pane.origin = origin;
    pane.picks = picks;
    pane.text = text.clone();
    pane.saved = text;
    pane.dirty = false;
    pane.unresolved = count_unresolved(&pane.origin, &pane.picks);
    pane.error = None;
    pane.stamp = file_stamp(&Path::new(&pane.folder).join(&pane.path));
    pane.checked_at = std::time::Instant::now();
    pane.external = false;
}

/// The composed text: each conflict block replaced by its picked lines, from
/// the end so the earlier spans stay valid.
fn compose(base: &str, origin: &[BufferConflict], picks: &[BlockPick]) -> String {
    let mut out = base.to_string();
    for (block, pick) in origin.iter().zip(picks.iter()).rev() {
        out = splice_lines(&out, block.result, &pick.chosen(block));
    }
    out
}

/// How many conflicts have no picked line at all: the staging gate.
fn count_unresolved(origin: &[BufferConflict], picks: &[BlockPick]) -> usize {
    origin
        .iter()
        .zip(picks)
        .filter(|(_, pick)| pick.count() == 0)
        .count()
}

/// Replaces one line span in a text with the given lines, keeping the file's
/// line ending and whether it ended with one.
fn splice_lines(text: &str, span: LineSpan, replacement: &[String]) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let trailing = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let start = (span.start as usize).min(lines.len());
    let end = (span.start as usize + span.len as usize).min(lines.len());
    lines.splice(start..end, replacement.iter().cloned());
    let mut next = lines.join(eol);
    if trailing {
        next.push_str(eol);
    }
    next
}

fn loading(target: &str) -> AnyElement {
    div()
        .id("merge-page")
        .debug_selector(|| "merge-page".into())
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .h(px(46.))
                .border_b_1()
                .border_color(theme::hairline())
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child("Resolve conflicts"),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(repo_name(target)),
                ),
        )
        .child(
            div()
                .debug_selector(|| "merge-loading".into())
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .child(status_spinner(
                    "merge-loading",
                    "icons/icon-spinner.svg",
                    px(theme::icon_small()),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child("Reading the stopped operation…"),
                ),
        )
        .into_any_element()
}

/// The body of a stopped operation with nothing left to resolve: the head
/// above it carries the two verbs that end it, so this only has to say why the
/// panes are gone and what pressing Complete would make.
fn resolved_body(session: &MergeSession) -> AnyElement {
    div()
        .debug_selector(|| "merge-resolved".into())
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1p5()
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("Every path is staged"),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(match session.operation {
                    Some(operation) => format!(
                        "{} ends the operation; the result is already in the index.",
                        operation.complete_label()
                    ),
                    None => "The conflicts are resolved.".to_string(),
                }),
        )
        .into_any_element()
}

/// The stop between a finished operation and the editor leaving. A session
/// that answers with nothing means git reports no stopped operation any more —
/// Complete landed, or another process ended it — and the probe that closes
/// the page is still on its way, so this only bridges the frame.
fn resolved(target: &str) -> AnyElement {
    div()
        .id("merge-page")
        .debug_selector(|| "merge-page".into())
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .h(px(46.))
                .border_b_1()
                .border_color(theme::hairline())
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child("Resolve conflicts"),
                )
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child(repo_name(target)),
                ),
        )
        .child(
            div()
                .debug_selector(|| "merge-ended".into())
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .text_color(theme::text_muted())
                        .child("This operation has ended."),
                ),
        )
        .into_any_element()
}

fn empty_detail(text: &str) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_muted())
        .child(text.to_string())
        .into_any_element()
}

fn repo_name(folder: &str) -> String {
    Path::new(folder)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| folder.to_string())
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// A file's last write time: the page's signal that another editor touched
/// the worktree under it.
fn file_stamp(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

#[cfg(test)]
mod window_tests {
    use super::visible_window;

    #[test]
    fn the_window_follows_the_scroll_offset() {
        assert_eq!(visible_window(0, 0., 210., 21.), (0, 0));
        assert_eq!(visible_window(1000, 0., 210., 21.), (0, 19));
        assert_eq!(visible_window(1000, 420., 210., 21.), (12, 39));
        // near the end the window stays inside the row count
        assert_eq!(visible_window(1000, 20_000., 210., 21.), (944, 971));
        assert_eq!(visible_window(1000, 20_000., 210., 21.).1, 971);
    }

    #[test]
    fn a_first_frame_before_layout_draws_the_fallback() {
        assert_eq!(visible_window(1000, 0., 0., 21.), (0, 208));
        assert_eq!(visible_window(50, 0., 0., 21.), (0, 50));
    }
}
