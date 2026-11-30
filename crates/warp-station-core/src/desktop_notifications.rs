//! This app's notification vocabulary on top of
//! [`warpui_kit_platform::desktop_notify`], which owns the platform branches
//! and the routing gate.
//!
//! The module survives the move because Warp Station's settings speak a
//! vocabulary the family crate does not: `pipelines` is its own toggle (a
//! watched pipeline ending is not an action the person took) and
//! `fetch_summaries` is a retired key that must keep parsing. A re-export would
//! have pushed those two names into a shared crate that has no pipelines and
//! no retired fetch pass, so the mapping lives here and the rules stay there.

use crate::settings::NotificationsSettings;
use warpui_kit_platform::desktop_notify as family;

/// A notification's severity, as the app names it.
pub use family::Severity;

/// One ready-to-publish notification.
pub use family::DesktopNotice;

/// What a notice is about, in this app's settings vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    /// "Commit failed for alpha …" — the `errors` toggle.
    Errors,
    /// "Merged #12", "Password copied …" — the `action_confirmations` toggle.
    ActionConfirmations,
    /// "Pipeline kits #48 passed" — the `pipelines` toggle.
    PipelineResults,
}

impl Category {
    /// The family's category for this one, so its gate can count the row.
    ///
    /// `PipelineResults` and `Errors` both only need "is this switch on"; the
    /// family crate calls the watched-run row `BackgroundResults` because it
    /// has no pipelines of its own.
    fn family(self, settings: &NotificationsSettings) -> (family::Category, family::Gating) {
        let gating = family::Gating {
            enabled: settings.enabled,
            only_when_unfocused: settings.only_when_unfocused,
            errors: settings.errors,
            action_confirmations: settings.action_confirmations,
            background_results: settings.pipelines,
        };
        let category = match self {
            Category::Errors => family::Category::Errors,
            Category::ActionConfirmations => family::Category::ActionConfirmations,
            Category::PipelineResults => family::Category::BackgroundResults,
        };
        (category, gating)
    }
}

/// The dedup memory, one per service.
pub use family::Dedup;

/// Hands one notice to the platform. See [`family::publish`].
pub use family::publish;

/// The one gate every desktop copy walks through.
pub fn wants_desktop(
    category: Category,
    severity: Severity,
    text: &str,
    focused: Option<bool>,
    settings: &NotificationsSettings,
    dedup: &mut Dedup,
) -> Option<DesktopNotice> {
    let (category, gating) = category.family(settings);
    family::wants_desktop(
        "Warp Station",
        category,
        severity,
        text,
        focused,
        gating,
        dedup,
    )
}
