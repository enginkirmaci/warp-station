//! The Warp Station theme: the family palette, type and scale from
//! `warpui-kit-core`, re-exported under the app's `theme::` paths, plus the
//! app's layout constants.

// every shared font step and color const stays reachable as `theme::X`
pub use warpui_kit_core::fonts::*;
// the fixed semantic colors stay constants (they never follow the palette)
pub use warpui_kit_core::palette::{
    ADD, AHEAD, AMBER_BRIGHT, BEHIND, BRANCH, CHANGES, DANGER, DEL, DIFF_ADD_BG, DIFF_DEL_BG,
    GHOST_BORDER_HOVER, HOVER, ISSUE, ON_DANGER, PR, SCRIM, SUCCESS_BRIGHT, SUCCESS_DEEP, WARN,
    highlight_theme, tint,
};
// ---- gpui-kit theme mapping ------------------------------------------------

/// Map the family palette onto gpui-kit's shadcn-style theme tokens. Call after
/// [`gpui_kit::init`], before opening windows (`Theme::update` refreshes every
/// window, so a settings save can re-run it).
pub fn apply_kit_theme(cx: &mut gpui::App) {
    // the accent rides the live ramp, read at every retheme so a palette
    // switch moves the kit's primary controls with the rest of the app
    let accent = warpui_kit_core::palette::current_ramp().accent_colors();
    warpui_kit_core::apply_kit_theme(accent, &active_tokens(), surface(), cx);
}

// ---- layout ----------------------------------------------------------------
// Shared chrome sizes. Views and the window position their overlays from
// these, so a change here keeps menus and popups anchored.

/// Custom titlebar height at the live text size (window buttons + search
/// field live here). It is a function, not a constant, because the kit's
/// `shell::title_bar()` scales its own bar with `shell::scaled`; a constant
/// left Station's bar at 46 px while the family's grew.
pub fn titlebar_h() -> f32 {
    warpui_kit_core::shell::scaled(warpui_kit_core::shell::TITLE_BAR_HEIGHT)
}

/// The mark that opens an empty page — a README that does not exist yet. At 30
/// it reads as the page's illustration rather than as a label glyph, which is
/// why it is bigger than any icon step. It is a named layout constant, not
/// `icon_large() + 10.`: arithmetic on a ladder step drifts with the text
/// factor, and a constant keeps the one deliberate size out of the steps.
pub const EMPTY_MARK_ICON: f32 = 30.;

// ---- the live palette ------------------------------------------------------
// Every surface comes through here, so switching the palette in one settings
// page moves all of them. These were constants; they are functions now for
// exactly that reason, and the names stay the apps' own vocabulary — the
// readers themselves are the kit's, re-exported.

pub use warpui_kit_core::palette::{
    accent, accent_hover, accent_ink, accent_soft, border_light, hairline, line_strong, on_accent,
    panel, popup, raised, surface, text, text_dim, text_muted, well, window_chrome,
};

// the app's older spellings, one-liners over the readers above. A name earns
// its place only while a view calls it, and the name has to say what the
// reader returns: `blue_bright` and `overlay` were inlined at their call sites
// because they returned `accent_ink` and `popup`, and `search_border` went
// with its last caller.
pub fn background() -> gpui::Rgba {
    surface()
}
pub fn card() -> gpui::Rgba {
    panel()
}
pub fn chip() -> gpui::Rgba {
    raised()
}
pub fn ghost_bg() -> gpui::Rgba {
    panel()
}
pub fn ghost_border() -> gpui::Rgba {
    line_strong()
}
pub fn hover_bg() -> gpui::Rgba {
    raised()
}
pub fn key_border() -> gpui::Rgba {
    line_strong()
}
pub fn muted_icon() -> gpui::Rgba {
    text_muted()
}
pub fn row_line() -> gpui::Rgba {
    border_light()
}
pub fn rows_rule() -> gpui::Rgba {
    border_light()
}
pub fn search_bg() -> gpui::Rgba {
    well()
}
pub fn seg_active() -> gpui::Rgba {
    raised()
}
pub fn seg_active_fg() -> gpui::Rgba {
    text()
}
pub fn seg_bg() -> gpui::Rgba {
    well()
}
pub fn star_muted() -> gpui::Rgba {
    text_muted()
}
pub fn text_faint() -> gpui::Rgba {
    text_muted()
}
pub fn topbar_bg() -> gpui::Rgba {
    window_chrome()
}
