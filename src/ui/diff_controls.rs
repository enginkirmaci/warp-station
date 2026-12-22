//! The diff viewer's shared controls: the header's wrap, unified/split and
//! expand/restore toggles, the pinned horizontal bars under the body, the
//! Copy-menu wrapper and the one empty state. Changes, History and the pull
//! request's Files and Commits tabs all draw these, so the choice a user makes
//! in one of them holds in the rest — the mode and the wrap are settings, not
//! per-view state, while expand is a session-local layout flag on each view.

use crate::store::Store;
use crate::theme;
use crate::ui::{A11y, icon, with_tooltip};
use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, ScrollHandle, SharedString, div, px, relative};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::menu::ContextMenuExt as _;
use warp_station_core::settings::DiffViewMode;
use warpui_kit_core::controls::icon_button;
use warpui_kit_diff::DiffScrollHandles;

/// The kit's mode for the app's setting.
pub fn kit_mode(mode: DiffViewMode) -> warpui_kit_diff::DiffMode {
    match mode {
        DiffViewMode::Unified => warpui_kit_diff::DiffMode::Unified,
        DiffViewMode::Split => warpui_kit_diff::DiffMode::Split,
    }
}

/// The diff body's row pitch as a multiple of the detail font: one mono line
/// plus its leading. It mirrors the kit's own private `DIFF_LINE_HEIGHT`, so a
/// change there has to move this with it, or a find jump lands a row off.
pub const ROW_SCALE: f32 = 21.0 / 13.0;

/// The header's single icon button. The glyph names the other mode and the
/// tooltip says the action; a click flips the setting and hands the new value
/// back to the view that owns the layout.
pub fn view_toggle(
    prefix: &'static str,
    split: bool,
    store: Entity<Store>,
    on_pick: impl Fn(DiffViewMode, &mut App) + 'static,
    show_tooltips: bool,
) -> AnyElement {
    let label = if split {
        "Switch to unified view"
    } else {
        "Switch to split view"
    };
    let icon_path = if split {
        "icons/icon-diff-unified.svg"
    } else {
        "icons/icon-diff-split.svg"
    };
    let selector = format!("{prefix}-view-toggle");
    let button = div()
        .id(selector.clone())
        .debug_selector(move || selector.clone())
        .a11y_button(label)
        .cursor_pointer()
        .rounded_md()
        .p(px(5.))
        .flex()
        .items_center()
        .hover(|s| s.bg(theme::raised()))
        .on_click(move |_, _, cx| {
            let next = if split {
                DiffViewMode::Unified
            } else {
                DiffViewMode::Split
            };
            store.update(cx, |store, _| store.set_diff_view(next));
            on_pick(next, cx);
        })
        .child(icon(
            icon_path,
            px(theme::icon_small()),
            theme::text_muted(),
        ));
    crate::ui::with_tooltip(button, show_tooltips, label).into_any_element()
}

/// The header's word-wrap toggle. The icon button is active while rows wrap;
/// the choice is persisted with the layout.
pub fn wrap_toggle(
    prefix: &'static str,
    wrap: bool,
    store: Entity<Store>,
    on_pick: impl Fn(bool, &mut App) + 'static,
    show_tooltips: bool,
) -> AnyElement {
    let label = "Wrap long lines";
    let selector = format!("{prefix}-wrap-toggle");
    let button = div()
        .id(selector.clone())
        .debug_selector(move || selector.clone())
        .a11y_toggle(label, wrap)
        .cursor_pointer()
        .rounded_md()
        .p(px(5.))
        .flex()
        .items_center()
        .when(wrap, |d| d.bg(theme::raised()))
        .hover(|d| d.bg(theme::raised()))
        .on_click(move |_, _, cx| {
            let next = !wrap;
            store.update(cx, |store, _| store.set_diff_wrap(next));
            on_pick(next, cx);
        })
        .child(icon(
            "icons/icon-wrap.svg",
            px(theme::icon_small()),
            if wrap {
                theme::text()
            } else {
                theme::text_muted()
            },
        ));
    crate::ui::with_tooltip(button, show_tooltips, label).into_any_element()
}

/// The header's expand/restore button: the same diff, drawn across the active
/// tab with its sibling lists hidden. The view owns the layout and Escape; the
/// focus stays on this handle across the swap so the keyboard keeps its place.
pub fn expand_toggle(
    prefix: &'static str,
    expanded: bool,
    focus: gpui::FocusHandle,
    on_pick: impl Fn(bool, &mut App) + Clone + 'static,
    show_tooltips: bool,
) -> AnyElement {
    let label = if expanded {
        "Restore diff"
    } else {
        "Expand diff"
    };
    let icon_path = if expanded {
        "icons/icon-window-full-screen-off.svg"
    } else {
        "icons/icon-window-full-screen.svg"
    };
    let selector = format!("{prefix}-expand-toggle");
    let on_pick_click = on_pick.clone();
    let on_pick_key = on_pick;
    let focus_for_click = focus.clone();
    let focus_for_key = focus.clone();
    let button = div()
        .id(selector.clone())
        .debug_selector(move || selector.clone())
        .a11y_button(label)
        .track_focus(&focus)
        .cursor_pointer()
        .rounded_md()
        .p(px(5.))
        .flex()
        .items_center()
        .when(expanded, |d| d.bg(theme::raised()))
        .hover(|d| d.bg(theme::raised()))
        .on_click(move |_, window, cx| {
            window.focus(&focus_for_click, cx);
            on_pick_click(!expanded, cx);
        })
        .on_key_down(move |event, window, cx| {
            if !matches!(event.keystroke.key.as_str(), "enter" | "space") {
                return;
            }
            window.focus(&focus_for_key, cx);
            on_pick_key(!expanded, cx);
            cx.stop_propagation();
        })
        .child(icon(
            icon_path,
            px(theme::icon_small()),
            theme::text_muted(),
        ));
    with_tooltip(button, show_tooltips, label).into_any_element()
}

/// Pinned horizontal bars under the diff body. The kit tracks each viewport
/// with the matching handle; the bars live here, outside the vertical
/// scroller, so they stay visible while the diff scrolls.
pub fn scrollbars(prefix: &'static str, handles: &DiffScrollHandles) -> AnyElement {
    let split = handles.effective_mode() == warpui_kit_diff::DiffMode::Split;
    let bar = |handle: &ScrollHandle, id: String| {
        let selector = id.clone();
        div()
            .debug_selector(move || selector.clone())
            .flex_1()
            .min_w_0()
            .relative()
            .child(
                Scrollbar::horizontal(handle)
                    .id(id)
                    .mode(ScrollbarMode::Always)
                    .viewport_from_layout(),
            )
    };
    let mut footer = div()
        .debug_selector(move || format!("{prefix}-scrollbars"))
        .flex_shrink_0()
        .h(px(16.))
        .px_1()
        .flex()
        .flex_row()
        .bg(theme::well());
    footer = if split {
        footer
            .child(bar(&handles.left, format!("{prefix}-scrollbar-left")))
            .child(div().flex_shrink_0().w(px(1.)).bg(theme::hairline()))
            .child(bar(&handles.right, format!("{prefix}-scrollbar-right")))
    } else {
        footer.child(bar(&handles.unified, format!("{prefix}-scrollbar-unified")))
    };
    footer.into_any_element()
}

/// The rows a diff body draws, in draw order, as the text a find term is
/// matched against. The counter and the jump target must name the row the
/// body paints, so this walks the same document the renderer does rather
/// than the patch's raw lines: file headers and state lines take rows, and a
/// split body pairs two rows into one. Metadata and hunk headers draw no row,
/// so they are left out here too.
pub fn find_rows(document: &warpui_kit_diff::DiffDocument, split: bool) -> Vec<String> {
    let split_file = split.then(|| document.split_file()).flatten();
    if let Some(file) = split_file {
        let mut rows = Vec::new();
        for hunk in &file.hunks {
            for pair in hunk.split_rows() {
                let mut text = String::new();
                if let Some(index) = pair.left {
                    text.push_str(&hunk.rows[index].text);
                }
                if let Some(index) = pair.right {
                    text.push('\n');
                    text.push_str(&hunk.rows[index].text);
                }
                rows.push(text);
            }
        }
        return rows;
    }
    let mut rows = Vec::new();
    for file in &document.files {
        if document.files.len() > 1 {
            rows.push(file.path().unwrap_or_default().to_string());
        }
        if file.binary {
            rows.push("Binary file — no textual diff".into());
            continue;
        }
        if file.hunks.is_empty() {
            rows.push("No textual changes".into());
            continue;
        }
        for hunk in &file.hunks {
            for row in &hunk.rows {
                rows.push(row.text.clone());
            }
        }
        if file.truncated {
            rows.push("Patch truncated at 64 KB".into());
        }
    }
    rows
}

/// What a find bar states about the term it is showing: the term itself, how
/// many rows it matches and which of them is current. The three travel
/// together, so the band can never draw a counter for another term than the
/// one in its field.
pub struct FindState<'a> {
    pub query: &'a str,
    pub count: usize,
    pub cursor: usize,
}

/// The diff head's find controls: a field that counts the rows matching its
/// term without narrowing the patch, the counter beside it and the two
/// buttons that walk the matches. The field is a view over the body, never a
/// filter, so the body keeps every row.
#[expect(
    clippy::too_many_arguments,
    reason = "the bar carries the field, its state and the two callbacks that drive it"
)]
pub fn find_bar(
    field: &Entity<gpui_kit::component::input::InputState>,
    state: FindState<'_>,
    window: &gpui::Window,
    cx: &App,
    show_tooltips: bool,
    on_clear: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    on_step: impl Fn(i32, &gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    // Enter and Shift+Enter. The field's own binding consumes both before any
    // `on_key_down` above it sees them, so the capture phase is the only seam —
    // without it the key falls through to the window, which reads a bare Enter
    // as "open the selected repository in a tab".
    on_enter: impl Fn(bool, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let FindState {
        query,
        count,
        cursor,
    } = state;
    let typed = !query.is_empty();
    let step = std::rc::Rc::new(on_step);
    let enter = std::rc::Rc::new(on_enter);
    let clear = typed.then(|| {
        div()
            .id("diff-find-clear")
            .debug_selector(|| "diff-find-clear".into())
            .a11y_button("Clear the diff search")
            .cursor_pointer()
            .flex_shrink_0()
            .rounded_md()
            .p_0p5()
            .hover(|s| s.bg(theme::raised()))
            .on_click(on_clear)
            .child(icon(
                "icons/icon-close.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            ))
    });
    // a term that matches nothing is a state of its own: "0 of 0" would read
    // as a count that has not answered yet
    let counter = typed.then(|| {
        let text = if count == 0 {
            "No matches".to_string()
        } else {
            format!("{} of {}", cursor + 1, count)
        };
        div()
            .id("diff-find-count")
            .debug_selector(|| "diff-find-count".into())
            // the count is a label, not a control: assistive tech reads the
            // same sentence the band paints
            .role(gpui::Role::Label)
            .aria_label(text.clone())
            // the count is the find's only state a probe can read, and the
            // headless harness only sees elements that ask to be observed;
            // this is inert in a normal build
            .test_support()
            .flex_shrink_0()
            .text_color(if count == 0 {
                theme::text_muted()
            } else {
                theme::text()
            })
            .child(text)
    });
    let prev = icon_button("diff-find-prev", "Previous match")
        .debug_selector(|| "diff-find-prev".into())
        .on_click({
            let step = step.clone();
            move |event, window, cx| step(-1, event, window, cx)
        })
        .child(icon(
            "icons/icon-arrow-up.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ));
    let next = icon_button("diff-find-next", "Next match")
        .debug_selector(|| "diff-find-next".into())
        .on_click({
            let step = step.clone();
            move |event, window, cx| step(1, event, window, cx)
        })
        .child(icon(
            "icons/icon-arrow-down.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ));
    div()
        .debug_selector(|| "diff-find-bar".into())
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .w(px(280.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .capture_action({
                    let enter = enter.clone();
                    // the action carries no modifiers, so Shift comes off the
                    // window: it is the one modifier that changes what Enter
                    // means here, and reading it beats a second action the kit
                    // does not define
                    move |_: &gpui_kit::component::input::Enter,
                          window: &mut gpui::Window,
                          cx: &mut gpui::App| {
                        enter(window.modifiers().shift, window, cx);
                        cx.stop_propagation();
                    }
                })
                .child(
                    warpui_kit_core::field::custom("diff-find-field", field, window, cx, |input| {
                        input
                    })
                    .children(clear),
                ),
        )
        .children(counter)
        .child(with_tooltip(prev, show_tooltips, "Previous match"))
        .child(with_tooltip(next, show_tooltips, "Next match"))
        .into_any_element()
}

/// Wraps a full-pane selectable surface in the Copy menu. `text_menu::attach`
/// sizes to its content, which is right for a text block in flow but collapses
/// a surface that owns a scroller; this wrapper grows in the pane's flex
/// column and gives the scroller a definite height.
pub fn attach_filling(
    id: gpui::ElementId,
    content: AnyElement,
    focus: Option<gpui::FocusHandle>,
) -> AnyElement {
    let wrapper = div()
        .id(id)
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(content);
    match focus {
        Some(focus) => wrapper
            .context_menu(warpui_kit_core::text_menu::menu(
                focus,
                Some("Ctrl C".into()),
            ))
            .into_any_element(),
        None => wrapper.into_any_element(),
    }
}

/// A body with nothing to draw says why, in the pane's quiet ink.
pub fn state(text: &str) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .text_size(px(theme::font_body()))
        .text_color(theme::text_muted())
        .child(text.to_string())
        .into_any_element()
}

/// The letter a changed file's rail shows, in the colour the family gives it.
pub fn status_color(code: &str) -> gpui::Rgba {
    match code {
        "A" => theme::SUCCESS_BRIGHT,
        "D" => theme::DANGER,
        "R" => theme::accent_ink(),
        _ => theme::AMBER_BRIGHT,
    }
}

/// The match offsets of one find term over the body's rows: the row indices
/// whose text contains the term, case folded both ways. Empty term means no
/// search at all, so the caller draws no counter and no step buttons.
pub fn find_matches(rows: &[String], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    let term = query.to_lowercase();
    rows.iter()
        .enumerate()
        .filter(|(_, text)| text.to_lowercase().contains(&term))
        .map(|(index, _)| index)
        .collect()
}

/// Scrolls the diff body so `row` comes into view. The two bodies are two
/// different scrollers, so the two cases are two calls rather than one.
///
/// The unwrapped body is the kit's vertical `ScrollHandle`, whose offset grows
/// negative as the body scrolls down; `max_offset` is the range the frame
/// clamped to last time, so the target is clamped by it rather than fighting
/// it. The row lands in the middle of the viewport, so it reads with its
/// neighbours above and below rather than pinned to an edge.
///
/// The wrapped body virtualises its rows with a list that owns its offset
/// privately: `scroll_wrapped_to` is that list's one door, and it answers
/// whether it moved. A wrapped body that has not been drawn yet has no list,
/// so the unwrapped handle is left alone rather than moved to a stale place.
pub fn reveal_row(
    handles: &DiffScrollHandles,
    wrap: bool,
    row: usize,
    row_h: gpui::Pixels,
) -> bool {
    if wrap {
        return handles.scroll_wrapped_to(row);
    }
    let handle = &handles.vertical;
    let viewport = handle.bounds().size.height;
    let max = handle.max_offset().y;
    let centred = row as f32 * f32::from(row_h) - f32::from(viewport) / 2. + f32::from(row_h) / 2.;
    let target = px(-centred.max(0.)).min(px(0.)).max(-max);
    handle.set_offset(gpui::point(px(0.), target));
    true
}

/// How far past a diff body's edge the wheel has to travel before the gate
/// turns over: three mouse-wheel notches. Both Linux backends send one notch
/// as three lines, so the threshold is nine lines; the pixel distance follows
/// the window's line height (the same height the body's own scroll handler
/// uses), so the count stays three notches at any text size. The bar fills
/// over this distance, so the jump never happens on the tick that merely
/// reaches the end of the body.
pub const GATE_THRESHOLD_LINES: f32 = 9.;

/// How long the wheel must rest at an edge before a following push may start
/// filling the bar. A trackpad flick delivers events every frame while its
/// momentum lasts; the rest is what separates a deliberate second push from
/// that momentum, so a flick that reaches the end cannot roll straight into
/// the next file. Mouse-wheel clicks, which arrive well apart, arm the gate
/// between clicks.
pub const GATE_ARM: std::time::Duration = std::time::Duration::from_millis(80);

/// Which neighbouring file the gate is filling towards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateDirection {
    Next,
    Prev,
}

/// What one wheel event did to the gate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GateStep {
    /// Not at an edge, no vertical travel, or no neighbour in that direction.
    Idle,
    /// The wheel is at the edge but has not rested yet; a push that follows
    /// after the rest starts the fill. No bar is drawn yet.
    Arming,
    /// The bar is showing at this fraction of the threshold (0..1).
    Filling(GateDirection, f32),
    /// The threshold is reached; the caller should select the neighbour.
    Completed(GateDirection),
}

/// Where the body a gate step selected starts: the top when moving forward to
/// the next file, the end when moving back to the previous file. The step
/// plans it as soon as it selects the file; the render that first builds the
/// file's patch applies it, because the new body's scroll range (and wrapped
/// list) is only known then. A plan survives while the target's patch loads
/// and is dropped when another body is built first.
#[derive(Default)]
pub struct ScrollLanding {
    planned: std::cell::RefCell<Option<(GateDirection, String)>>,
}

impl ScrollLanding {
    /// Plans the landing for the body identified by `key`.
    pub fn plan(&self, direction: GateDirection, key: String) {
        *self.planned.borrow_mut() = Some((direction, key));
    }

    /// Drops any plan (a reset or a selection that is not a gate step).
    pub fn clear(&self) {
        *self.planned.borrow_mut() = None;
    }

    /// Consumes the plan when the body just built for `key` is its target. A
    /// plan for another body is dropped: it was superseded before the target
    /// patch arrived.
    pub fn take_for(&self, key: &str) -> Option<GateDirection> {
        let mut planned = self.planned.borrow_mut();
        match planned.as_ref() {
            Some((direction, target)) if target == key => {
                let direction = *direction;
                *planned = None;
                Some(direction)
            }
            Some(_) => {
                *planned = None;
                None
            }
            None => None,
        }
    }
}

/// Puts a newly built body at the edge its direction continues from: the
/// top when the gate moved forward to the next file, the end when it moved
/// back to the previous file. The wrapped body owns its list offset, so it
/// is asked directly; the unwrapped vertical handle is sent far past the
/// end and left for the layout clamp to land on the bottom. The horizontal
/// handles return to the left edge in either case.
pub fn land_scroll(handles: &DiffScrollHandles, direction: GateDirection) {
    for handle in [&handles.unified, &handles.left, &handles.right] {
        handle.set_offset(gpui::point(px(0.), px(0.)));
    }
    match direction {
        GateDirection::Next => {
            handles.vertical.set_offset(gpui::point(px(0.), px(0.)));
            let _ = handles.scroll_wrapped_to(0);
        }
        GateDirection::Prev => {
            handles
                .vertical
                .set_offset(gpui::point(px(0.), px(-1_000_000.)));
            let _ = handles.scroll_wrapped_to_end();
        }
    }
}

/// The scroll gate's state: a direction, the distance accumulated past that
/// edge, the line height the threshold follows, and whether the wheel has
/// rested there. The bar is a loading bar: the wheel fills it, and a turn
/// back the other way empties it.
///
/// The wrapped body clamps its own offset inside its list's scroll handler, so
/// the app cannot read how much of an event overflowed the edge afterwards.
/// For that body the gate tracks whether the previous event already sat on the
/// edge; the unwrapped `ScrollHandle` is not clamped until layout, so its
/// overflow is read exactly and the handle is put back on the edge at once.
#[derive(Default)]
pub struct DiffGate {
    direction: Option<GateDirection>,
    progress: f32,
    /// The window's line height in pixels, updated before every frame and
    /// wheel event so the nine-line threshold follows it.
    line_height: f32,
    content: String,
    wrapped: bool,
    at_bottom: bool,
    at_top: bool,
    /// Whether the wheel has rested at an edge since the last push away. A
    /// fill only counts pushes after that rest.
    armed: bool,
    arm_generation: u64,
}

impl DiffGate {
    /// Drops any running fill and the armed edge.
    pub fn reset(&mut self) {
        self.clear_fill();
        self.armed = false;
        self.arm_generation = self.arm_generation.wrapping_add(1);
    }

    fn clear_fill(&mut self) {
        self.direction = None;
        self.progress = 0.;
    }

    /// Forgets a partly filled bar (a scroll back from the edge, or no
    /// neighbour in the direction). An idle gate is left untouched.
    pub fn cancel(&mut self) {
        if self.direction.is_some() || self.progress > 0. {
            self.clear_fill();
        }
    }

    /// The newest arm request's generation. A rest timer armed with it arms
    /// the gate only if no later wheel event replaced it.
    pub fn arm_generation(&self) -> u64 {
        self.arm_generation
    }

    /// Arms the gate when the rest timer fires and the wheel has not moved
    /// since. The next push at the edge then starts the fill. Answers whether
    /// the gate changed.
    pub fn expire_arm(&mut self, generation: u64) -> bool {
        if self.arm_generation == generation && !self.armed && (self.at_bottom || self.at_top) {
            self.armed = true;
            true
        } else {
            false
        }
    }

    pub fn direction(&self) -> Option<GateDirection> {
        self.direction
    }

    /// The overflow in pixels that turns the gate over at the current line
    /// height.
    fn threshold(&self) -> f32 {
        GATE_THRESHOLD_LINES * self.line_height
    }

    /// The fill as a fraction of the threshold, clamped to 0..1.
    pub fn progress(&self) -> f32 {
        let threshold = self.threshold();
        if threshold <= 0. {
            0.
        } else {
            (self.progress / threshold).clamp(0., 1.)
        }
    }

    /// Refreshes the edge state before a frame is drawn and resets the fill
    /// when the body now shows different content (another file or patch).
    pub fn sync(
        &mut self,
        handles: &DiffScrollHandles,
        wrap: bool,
        content: &str,
        line_height: f32,
    ) {
        self.line_height = line_height;
        if self.content != content || self.wrapped != wrap {
            self.content.clear();
            self.content.push_str(content);
            self.wrapped = wrap;
            self.reset();
        }
        if wrap {
            match handles.wrapped_scroll() {
                Some((offset, max)) => {
                    let top = (-offset).max(px(0.)).min(max);
                    self.at_bottom = top >= max - px(0.5);
                    self.at_top = top <= px(0.5);
                }
                None => {
                    self.at_bottom = false;
                    self.at_top = false;
                }
            }
        } else {
            let offset = handles.vertical.offset().y;
            let max = handles.vertical.max_offset().y;
            let top = (-offset).max(px(0.)).min(max);
            self.at_bottom = top >= max - px(0.5);
            self.at_top = top <= px(0.5);
        }
        if !self.at_bottom && !self.at_top {
            self.armed = false;
        }
    }

    /// Feeds one vertical wheel event, after the body's own scroll handler has
    /// run (bubble order). `delta_y` is the event's pixel delta: negative moves
    /// the content up (scrolling down), positive moves it down. `line_height`
    /// is the window's line height, the same one that delta was converted at.
    ///
    /// `can_prev`/`can_next` say whether a neighbour exists in each direction;
    /// at the first or last file the gate does not start at all, rather than
    /// filling a bar that would go nowhere.
    pub fn on_scroll(
        &mut self,
        handles: &DiffScrollHandles,
        wrap: bool,
        delta_y: f32,
        line_height: f32,
        can_prev: bool,
        can_next: bool,
    ) -> GateStep {
        self.line_height = line_height;
        if delta_y == 0. {
            return GateStep::Idle;
        }
        let (overflow, direction) = if delta_y < 0. {
            (
                self.overflow_down(handles, wrap, -delta_y),
                GateDirection::Next,
            )
        } else {
            (
                self.overflow_up(handles, wrap, delta_y),
                GateDirection::Prev,
            )
        };
        let allowed = match direction {
            GateDirection::Next => can_next,
            GateDirection::Prev => can_prev,
        };
        if !allowed {
            self.cancel();
            return GateStep::Idle;
        }
        let at_edge = match direction {
            GateDirection::Next => self.at_bottom,
            GateDirection::Prev => self.at_top,
        };
        if overflow <= 0. {
            self.cancel();
            if at_edge {
                // The push reached the edge (or sat on it); a rest after it
                // arms the next push.
                self.arm_generation = self.arm_generation.wrapping_add(1);
                return GateStep::Arming;
            }
            self.armed = false;
            return GateStep::Idle;
        }
        if !self.armed {
            // This push reached the edge and overran it; it is not counted
            // until the wheel has rested, so a flick's momentum cannot fill
            // the bar by itself.
            self.arm_generation = self.arm_generation.wrapping_add(1);
            return GateStep::Arming;
        }
        if self.direction != Some(direction) {
            self.direction = Some(direction);
            self.progress = 0.;
        }
        self.progress += overflow;
        let threshold = self.threshold();
        if self.progress >= threshold {
            self.direction = None;
            self.progress = 0.;
            self.armed = false;
            self.arm_generation = self.arm_generation.wrapping_add(1);
            return GateStep::Completed(direction);
        }
        GateStep::Filling(
            direction,
            if threshold > 0. {
                self.progress / threshold
            } else {
                0.
            },
        )
    }

    /// The distance a downward event went past the bottom edge, putting the
    /// unwrapped handle back on that edge so the next event cannot count the
    /// same overflow twice before layout clamps it.
    fn overflow_down(&mut self, handles: &DiffScrollHandles, wrap: bool, travel: f32) -> f32 {
        if wrap {
            let (at_bottom, at_top) = self.wrapped_edges(handles);
            let already = self.at_bottom;
            self.at_bottom = at_bottom;
            self.at_top = at_top;
            if at_bottom && already { travel } else { 0. }
        } else {
            let handle = &handles.vertical;
            let offset = handle.offset();
            let max = handle.max_offset().y;
            let overflow = (-offset.y - max).max(px(0.));
            let clamped = offset.y.max(-max).min(px(0.));
            if clamped != offset.y {
                handle.set_offset(gpui::point(offset.x, clamped));
            }
            let top = (-clamped).max(px(0.)).min(max);
            self.at_bottom = top >= max - px(0.5);
            self.at_top = top <= px(0.5);
            f32::from(overflow)
        }
    }

    /// The distance an upward event went past the top edge, putting the
    /// unwrapped handle back on that edge.
    fn overflow_up(&mut self, handles: &DiffScrollHandles, wrap: bool, travel: f32) -> f32 {
        if wrap {
            let (at_bottom, at_top) = self.wrapped_edges(handles);
            let already = self.at_top;
            self.at_bottom = at_bottom;
            self.at_top = at_top;
            if at_top && already { travel } else { 0. }
        } else {
            let handle = &handles.vertical;
            let offset = handle.offset();
            let max = handle.max_offset().y;
            let overflow = offset.y.max(px(0.));
            let clamped = offset.y.max(-max).min(px(0.));
            if clamped != offset.y {
                handle.set_offset(gpui::point(offset.x, clamped));
            }
            let top = (-clamped).max(px(0.)).min(max);
            self.at_bottom = top >= max - px(0.5);
            self.at_top = top <= px(0.5);
            f32::from(overflow)
        }
    }

    /// The wrapped body's edges right after its list handler ran. `None` (the
    /// list has not been built yet) reads as not on either edge.
    fn wrapped_edges(&self, handles: &DiffScrollHandles) -> (bool, bool) {
        match handles.wrapped_scroll() {
            Some((offset, max)) => {
                let top = (-offset).max(px(0.)).min(max);
                (top >= max - px(0.5), top <= px(0.5))
            }
            None => (false, false),
        }
    }
}

/// The vertical pixel delta of one scroll event. Negative scrolls down, the
/// same convention as the body's own offset.
pub fn scroll_delta_y(event: &gpui::ScrollEvent, window: &gpui::Window) -> f32 {
    f32::from(event.delta.pixel_delta(window.line_height()).y)
}

/// Arms the rest timer for the gate's newest arm request. The timer is cheap
/// and the generation check makes all but the last one a no-op, so every
/// edge push can arm its own.
pub fn arm_gate_rest<T: 'static>(
    cx: &mut gpui::Context<T>,
    expire: impl Fn(&mut T) -> bool + 'static,
) {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(GATE_ARM).await;
        let _ = this.update(cx, |this, _| {
            expire(this);
        });
    })
    .detach();
}

/// The gate's loading bar, when it has a direction and a neighbour to name.
/// The label says exactly where the jump will land; the bar shows how far the
/// wheel has pushed. No animation: the fill is stepped by the wheel, so
/// reduced motion keeps the whole indicator.
pub fn gate_overlay(
    gate: &mut DiffGate,
    prev: Option<&str>,
    next: Option<&str>,
) -> Option<AnyElement> {
    let direction = gate.direction()?;
    let label = match direction {
        GateDirection::Next => next,
        GateDirection::Prev => prev,
    };
    let Some(label) = label else {
        gate.cancel();
        return None;
    };
    let verb = match direction {
        GateDirection::Next => "Next",
        GateDirection::Prev => "Previous",
    };
    // the visible band stays short (Next / Prev); the spoken label keeps the
    // full word so a screen reader reads "Previous file: …"
    let shown = match direction {
        GateDirection::Next => "Next",
        GateDirection::Prev => "Prev",
    };
    let spoken = format!("{verb} file: {label}");
    let progress = gate.progress();
    let selector = format!("diff-scroll-gate-{verb}");
    Some(
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(|| "diff-scroll-gate".into())
            .absolute()
            .left_0()
            .right_0()
            .when(direction == GateDirection::Next, |bar| {
                bar.bottom_0().border_t_1()
            })
            .when(direction == GateDirection::Prev, |bar| {
                bar.top_0().border_b_1()
            })
            .h(px(26.))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .bg(theme::panel())
            .border_color(theme::hairline())
            .font_family(theme::code_font())
            .text_size(px(theme::font_mono_meta()))
            .text_color(theme::text_muted())
            .role(gpui::Role::Label)
            .aria_label(spoken)
            .test_support()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(format!("{shown}: {label}")),
            )
            .child(
                div()
                    .debug_selector(|| "diff-scroll-gate-bar".into())
                    .flex_shrink_0()
                    .w(px(120.))
                    .h(px(4.))
                    .rounded_full()
                    .bg(theme::hairline())
                    .child(
                        div()
                            .debug_selector(|| "diff-scroll-gate-fill".into())
                            .h_full()
                            .w(relative(progress))
                            .rounded_full()
                            .bg(theme::accent()),
                    ),
            )
            .into_any_element(),
    )
}
