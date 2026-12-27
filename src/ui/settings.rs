//! The Settings page: the rail's sections grouped into families, each section a
//! run of labeled rows split into topics, seeded from the live settings when the
//! page opens. Every mutation autosaves: a keystroke or toggle schedules a
//! debounced commit that writes the whole graph atomically and live-applies (a
//! scan-related change also kicks a rescan), so no Save step exists. A switch
//! that arms other rows masters them: they stay on screen, indented, and dim
//! while it is off instead of disappearing. The AI section's harness radio
//! scopes the Model and Variant pickers to warp-agent's catalog, and it manages
//! the wand prompt templates.
//!
//! The filter field under the page title keeps the rows of every section whose
//! visible label contains the term, each block under its section's heading, and
//! says so quietly when nothing survives. It is a view over rows that are still
//! built from the same fields, so autosave and every row selector stay live
//! under it. It stays pointer-focusable and claims no chord: Ctrl+K and Ctrl+F
//! are the window's global search, and plain letters belong to the lists. Escape
//! clears a non-empty filter, and an empty one falls through to the window, which
//! leaves the section.

use crate::net::TemplateOp;
use crate::store::plugins::InstalledPlugin;
use crate::store::{Pane, Store};
use crate::theme;
use crate::ui::{A11y, resize};
use gpui::prelude::*;
use gpui::{App, Context, Entity, Focusable, FontWeight, SharedString, Window, div, px};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::{EditorState, InputEvent, InputState, TextareaState};
use gpui_kit::component::switch::Switch;
use std::cell::RefCell;
use std::rc::Rc;
use warp_station_core::paths;
use warp_station_core::plugin::PackageId;
use warp_station_core::settings::AppSettings;
use warpui_kit_core::prompt_template::{PromptTemplateAction, PromptTemplateManager};
use warpui_kit_core::settings as kit_settings;
use warpui_kit_markdown::{LIVE_LANGUAGE, live_highlighter_factory};
use warpui_kit_picker::{
    FilteredPicker, OverlayAnchor, PanelChrome, PickerBody, PickerData, PickerIcons, PickerItem,
    PickerRow, PickerSpec, PickerTarget, Selection, TriggerScale, model_name, model_provider,
};

/// The harness the AI card is showing. A tiny entity rather than a page field
/// because the pickers' data closures outlive a render and cannot read the
/// page entity that owns them.
struct HarnessScope {
    harness: String,
}

/// One list row of the section.
#[derive(Clone, Copy, PartialEq)]
enum Section {
    General,
    Appearance,
    Notifications,
    Scanning,
    RepositoryList,
    Workflow,
    ExternalTools,
    Ai,
    SuiteApps,
    Plugins,
    Platforms,
}

/// The sections in list order: value, family, row id, title, what it holds. A
/// family heading is drawn once, above its family's first section.
const SECTIONS: [(Section, &str, &str, &str, &str); 11] = [
    (
        Section::General,
        "Application",
        "settings-general",
        "General",
        "Startup and tooltips",
    ),
    (
        Section::Appearance,
        "Application",
        "settings-appearance",
        "Appearance",
        "Palette, text size and motion",
    ),
    (
        Section::Notifications,
        "Application",
        "settings-notifications",
        "Notifications",
        "Desktop toasts and what reaches them",
    ),
    (
        Section::Scanning,
        "Repositories",
        "settings-scanning",
        "Scanning",
        "Folders, exclusions and patterns",
    ),
    (
        Section::RepositoryList,
        "Repositories",
        "settings-list",
        "Repository list",
        "Grouping, tags and automatic refresh",
    ),
    (
        Section::Workflow,
        "Repositories",
        "settings-workflow",
        "Git and workflow",
        "Branch naming, flow and watching",
    ),
    (
        Section::ExternalTools,
        "Apps and tools",
        "settings-tools",
        "External tools",
        "Editors, terminal, search, CLIs and tools",
    ),
    (
        Section::Ai,
        "Apps and tools",
        "settings-ai",
        "AI",
        "Warp Agent runtime, models and prompt templates",
    ),
    (
        Section::SuiteApps,
        "Apps and tools",
        "settings-apps",
        "Suite apps",
        "Notes, Pomodoro and SnapIt",
    ),
    (
        Section::Plugins,
        "Apps and tools",
        "settings-plugins",
        "Plugins",
        "Add, enable and manage plugins",
    ),
    (
        Section::Platforms,
        "Apps and tools",
        "settings-platforms",
        "Platforms",
        "GitHub and Azure DevOps",
    ),
];

pub struct SettingsPage {
    pub store: Entity<Store>,
    /// The page's filter term: a view over the open section's rows, never a
    /// setting, so it neither autosaves nor survives a launch.
    filter: Entity<InputState>,
    // General
    show_tooltips: bool,
    start_minimized: bool,
    start_at_boot: bool,
    // Notifications (the desktop mirror)
    notify_enabled: bool,
    notify_only_unfocused: bool,
    notify_errors: bool,
    notify_actions: bool,
    notify_pipelines: bool,
    // Scanning
    scan_folders: Entity<TextareaState>,
    /// The scan roots the folders area was seeded with. A save compares the
    /// area against this to tell a user edit from a list another surface
    /// changed: the Add-Repositories, Clone and Remove actions persist roots
    /// while this page is alive, and writing the stale area back would erase
    /// them.
    scan_folders_seed: Vec<String>,
    excluded_folders: Entity<TextareaState>,
    git_folder_pattern: Entity<InputState>,
    solution_file_pattern: Entity<InputState>,
    platform_folder_name: Entity<InputState>,
    max_scan_depth: Entity<InputState>,
    group_by_root: bool,
    group_depth: usize,
    auto_refresh_on_focus: bool,
    auto_refresh_minutes: Entity<InputState>,
    /// Tag scanned repositories from their README with warp-agent; folder and
    /// language tags are derived regardless of this switch.
    auto_tag_with_ai: bool,
    // Git
    branch_name_prefix: Entity<InputState>,
    // Workflow
    flow_auto_advance: bool,
    flow_open_pull: bool,
    flow_open_pipelines: bool,
    flow_watch_background: bool,
    flow_watch_all: bool,
    // External tools
    vscode_executable: Entity<InputState>,
    vscode_profile: Entity<InputState>,
    terminal_executable: Entity<InputState>,
    ide_executable: Entity<InputState>,
    enable_code_search: bool,
    code_search_executable: Entity<InputState>,
    enable_terminal: bool,
    enable_vscode: bool,
    enable_visual_studio: bool,
    snapit_auto_start: bool,
    // Clipboard Password (the Tools page's gate and the system-wide hotkey)
    clipboard_password_enabled: bool,
    // OpenCode CLI (the repo row's launch button)
    enable_opencode: bool,
    opencode_executable: Entity<InputState>,
    // DeepSeek CLI (the repo row's launch button)
    enable_deepseek: bool,
    deepseek_executable: Entity<InputState>,
    // AI features (warp-agent). The harness is an entity so both pickers'
    // data closures can read the current radio pick without borrowing the
    // page entity (which owns them).
    warp_enabled: bool,
    harness_scope: Entity<HarnessScope>,
    model: Entity<InputState>,
    variant: Entity<InputState>,
    model_picker: Entity<FilteredPicker>,
    variant_picker: Entity<FilteredPicker>,
    // Notes (warp-notes)
    notes_store_path: Entity<InputState>,
    warp_notes_enabled: bool,
    // Pomodoro (warp-pomodoro)
    pomodoro_enabled: bool,
    // Plugins (installed packages from the shared registry)
    plugin_folder: Entity<InputState>,
    plugin_error: Option<String>,
    // The shared prompt-template manager: rows, badges and the embedded
    // markdown editor.
    template_manager: Entity<PromptTemplateManager>,
    /// The last `store.template_loaded` tuple fed to the manager.
    template_loaded_seen: Option<(String, String, bool)>,
    /// The manager editor session the page last mirrored (registry id).
    template_seed_session: Option<&'static str>,
    /// True once the current editor session was fed its settled body.
    template_seeded: bool,
    // Integrations
    enable_github: bool,
    github_executable: Entity<InputState>,
    enable_azure: bool,
    azure_pat: Entity<InputState>,
    azure_url: Entity<InputState>,
    saved_note: Option<std::time::Instant>,
    /// The pending debounced commit: a keystroke bumps it, and only the
    /// newest scheduled timer lands (see schedule_commit).
    commit_seq: u64,
    /// set by the header back button; MainWindow drains it and swaps pages
    section: Section,
}

/// Which background work a settings save must kick. Extracted so the policy is
/// testable without a window (audit B9): an unrelated edit (tooltips, a
/// palette, the branch prefix) must not start a full `gh`/Azure sweep, a model
/// reload or an autostart rewrite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SaveEffects {
    scan: bool,
    github: bool,
    azure: bool,
    models: bool,
    auto_refresh: bool,
    autostart: bool,
}

fn save_effects(before: &AppSettings, after: &AppSettings) -> SaveEffects {
    let scan = before.repos.repo_scan_folders != after.repos.repo_scan_folders
        || before.repos.excluded_folders != after.repos.excluded_folders
        || before.repos.git_folder_pattern != after.repos.git_folder_pattern
        || before.repos.solution_file_pattern != after.repos.solution_file_pattern
        || before.repos.platform_folder_name != after.repos.platform_folder_name
        || before.repos.max_scan_depth != after.repos.max_scan_depth;
    let github = before.repos.enable_github != after.repos.enable_github
        || before.repos.github_executable != after.repos.github_executable;
    let azure = before.repos.enable_azure_devops != after.repos.enable_azure_devops
        || before.repos.azure_devops_pat != after.repos.azure_devops_pat
        || before.repos.azure_devops_url != after.repos.azure_devops_url;
    let models = before.warp_agent.enable_warp_agent != after.warp_agent.enable_warp_agent
        || before.warp_agent.harness != after.warp_agent.harness
        || before.opencode.enable_opencode != after.opencode.enable_opencode
        || before.deepseek.enable_deepseek != after.deepseek.enable_deepseek;
    let auto_refresh = before.repos.auto_refresh_on_focus != after.repos.auto_refresh_on_focus
        || before.repos.auto_refresh_minutes != after.repos.auto_refresh_minutes;
    SaveEffects {
        scan,
        github,
        azure,
        models,
        auto_refresh,
        autostart: before.general.start_at_boot != after.general.start_at_boot,
    }
}

/// A folder-list area's lines: trimmed, blank lines dropped.
fn text_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Fold the folders area's edits into the live scan roots.
///
/// The Settings page is built once and its Scan folders area is seeded from
/// the roots at that moment; the Add-Repositories, Clone and Remove actions
/// persist roots while it is alive, and [`SettingsPage::sync_scan_folders`]
/// keeps the area showing them. The seed is still the baseline a save compares
/// against, so a save applies only what the user changed in the area: a seeded
/// root they deleted leaves, a root they typed joins, and roots another
/// surface added meanwhile stay.
fn merge_scan_folder_edits(seed: &[String], live: &[String], edited: &[String]) -> Vec<String> {
    if edited == seed {
        return live.to_vec();
    }
    let kept = |root: &String| {
        edited
            .iter()
            .any(|text| paths::same_folder_text(text, root))
    };
    let mut merged: Vec<String> = live
        .iter()
        .filter(|root| !seed.iter().any(|text| paths::same_folder_text(text, root)) || kept(root))
        .cloned()
        .collect();
    for root in edited {
        if !merged
            .iter()
            .any(|live| paths::same_folder_text(live, root))
        {
            merged.push(root.clone());
        }
    }
    merged
}

/// The roots the Scan folders area should adopt from the live settings.
///
/// The area is the user's while it holds the keyboard, and its text is the
/// user's once it differs from the seed: neither may be replaced under them. A
/// root another surface added while the area was untouched is the one change
/// this page can safely show, and showing it is what saves the user from
/// restarting the app to see the repository they just added.
fn scan_folders_to_adopt(
    seed: &[String],
    live: &[String],
    current: &[String],
    focused: bool,
) -> Option<Vec<String>> {
    if focused || live == seed || current != seed {
        return None;
    }
    Some(live.to_vec())
}

/// Whether the shared registry has an installed package for this app id. The
/// Suite apps activation rows are gated on it; an unreadable registry has no
/// verified installed package, so the rows stay closed.
fn app_package_installed(store: &Store, app_id: &str) -> bool {
    PackageId::app(app_id)
        .ok()
        .and_then(|id| store.package_snapshot().installed(&id))
        .is_some()
}

/// The visible name and metadata line of one installed plugin row: version,
/// required packages and, when activation is blocked, the Store's reason.
fn plugin_row_text(plugin: &InstalledPlugin) -> (String, String) {
    let label = plugin.name().to_string();
    let mut desc = format!("Version {}", plugin.version());
    if plugin.requires().is_empty() {
        desc.push_str(" · No required packages");
    } else {
        let requires = plugin
            .requires()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        desc.push_str(&format!(" · Requires {requires}"));
    }
    if let Some(reason) = plugin.reason() {
        desc.push_str(" · ");
        desc.push_str(reason);
    }
    (label, desc)
}

/// A family heading in the settings rail: the list's quiet step, drawn once
/// above the family's first section. Never a row — nothing is selected,
/// counted or pressed here.
fn family_heading(label: &'static str) -> gpui::AnyElement {
    div()
        .debug_selector(move || format!("settings-family-{label}"))
        .flex_shrink_0()
        .px_4()
        .pt_4()
        .pb_1()
        .text_size(px(theme::font_row_meta()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_dim())
        .child(label)
        .into_any_element()
}

/// A topic heading inside a section: the kit's `subhead`, addressable by a
/// probe. The section's first block runs under the section title; a heading
/// marks each topic after it.
fn topic(title: &'static str) -> gpui::AnyElement {
    div()
        .debug_selector(move || format!("settings-topic-{title}"))
        .child(kit_settings::subhead(title))
        .into_any_element()
}

/// A built row and the visible label the filter reads. The row is the real one:
/// its listener, control and `settings-row-*` selector are the page's, so a
/// surviving row behaves exactly as it does unfiltered.
struct FilteredRow {
    label: String,
    element: gpui::AnyElement,
}

impl FilteredRow {
    fn new(label: impl Into<String>, element: gpui::AnyElement) -> Self {
        Self {
            label: label.into(),
            element,
        }
    }
}

/// One section's run of rows, filtered as it is built.
///
/// The term only decides whether a built row joins the run; nothing here changes
/// the page's state. A topic leaves the run when no row under it survived, and
/// the first surviving row keeps the run's top rule, so a filtered section reads
/// as if it had always been that short. A switch whose child matched comes along
/// even without a match of its own: its fields are inert without it, and the
/// screen would ask the reader to flip something that is not there.
struct SectionRows {
    term: String,
    items: Vec<SectionItem>,
    /// A switch the term dropped, held until its own `children` run says whether
    /// any of the rows it masters survived.
    pending_master: Option<gpui::AnyElement>,
}

enum SectionItem {
    Topic(&'static str),
    Row(gpui::AnyElement),
}

impl SectionRows {
    fn new(term: &str) -> Self {
        Self {
            term: term.trim().to_lowercase(),
            items: Vec::new(),
            pending_master: None,
        }
    }

    /// Whether nothing survived yet: the `first` flag a kit row takes, and what
    /// the section body passes for it.
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether this row's visible label contains the term. A blank term keeps
    /// every row, so an unfiltered page draws exactly what it drew before.
    fn matches(&self, label: &str) -> bool {
        self.term.is_empty() || label.to_lowercase().contains(&self.term)
    }

    fn keep(&mut self, label: &str, element: gpui::AnyElement) {
        // anything between a master and its children ends that chance
        self.pending_master = None;
        if self.matches(label) {
            self.items.push(SectionItem::Row(element));
        }
    }

    /// A row that masters the block after it: kept on its own label, or held
    /// while the term decides whether its children survive.
    fn keep_master(&mut self, label: &str, element: gpui::AnyElement) {
        self.pending_master = None;
        if self.matches(label) {
            self.items.push(SectionItem::Row(element));
        } else {
            self.pending_master = Some(element);
        }
    }

    fn topic(&mut self, title: &'static str) {
        self.pending_master = None;
        self.items.push(SectionItem::Topic(title));
    }

    // ---- the kit's row vocabulary, with the label the filter reads ----------

    fn switch_row(
        &mut self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        selector: impl Into<SharedString>,
        checked: bool,
        first: bool,
        on_toggle: impl Fn(&bool, &mut Window, &mut gpui::App) + 'static,
    ) {
        self.keep_master(
            label,
            kit_settings::switch_row(id, label, selector, checked, first, on_toggle),
        );
    }

    // the kit's own seven parameters plus the run they join; the wrapper must
    // mirror that signature or every call site would change shape
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors `kit_settings::switch_row_with_desc` plus the run"
    )]
    fn switch_row_with_desc(
        &mut self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        selector: impl Into<SharedString>,
        desc: impl Into<SharedString>,
        checked: bool,
        first: bool,
        on_toggle: impl Fn(&bool, &mut Window, &mut gpui::App) + 'static,
    ) {
        self.keep_master(
            label,
            kit_settings::switch_row_with_desc(
                id, label, selector, desc, checked, first, on_toggle,
            ),
        );
    }

    fn row_with_desc(
        &mut self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        desc: impl Into<SharedString>,
        control: impl IntoElement,
        first: bool,
    ) {
        self.keep(
            label,
            kit_settings::row_with_desc(id, label, desc, control, first),
        );
    }

    fn stack_row(
        &mut self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        control: impl IntoElement,
        first: bool,
    ) {
        self.keep(label, kit_settings::stack_row(id, label, control, first));
    }

    /// The rows a switch masters, filtered by their labels and indented as one
    /// block. A dropped child leaves no indent behind, and a surviving child
    /// keeps the switch above it: its fields are inert without their master.
    fn children(&mut self, rows: Vec<FilteredRow>, master_off: bool) {
        let kept: Vec<gpui::AnyElement> = rows
            .into_iter()
            .filter(|row| self.matches(&row.label))
            .map(|row| row.element)
            .collect();
        // a dropped master with no surviving child stays dropped
        let master = self.pending_master.take();
        if kept.is_empty() {
            return;
        }
        if let Some(master) = master {
            self.items.push(SectionItem::Row(master));
        }
        for element in child_rows(kept, master_off) {
            self.items.push(SectionItem::Row(element));
        }
    }

    /// Keep a row a helper already labelled. The helper still builds its real
    /// control and selector; only the decision to draw it is the term's.
    fn filtered(&mut self, row: FilteredRow) {
        self.keep(&row.label, row.element);
    }

    /// The rows as the section draws them: a topic whose block lost every row
    /// does not draw, and neither does a trailing topic.
    fn finish(self) -> Vec<gpui::AnyElement> {
        let mut rows = Vec::with_capacity(self.items.len());
        let mut pending: Option<&'static str> = None;
        for item in self.items {
            match item {
                SectionItem::Topic(title) => pending = Some(title),
                SectionItem::Row(element) => {
                    if let Some(title) = pending.take() {
                        rows.push(topic(title));
                    }
                    rows.push(element);
                }
            }
        }
        rows
    }
}

/// The page's one quiet line instead of an empty filtered view.
fn no_match_line() -> gpui::AnyElement {
    div()
        .debug_selector(|| "settings-empty".into())
        .py_6()
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_muted())
        .child("No settings match")
        .into_any_element()
}

/// A section's heading over its surviving rows. The page shows one section at a
/// time, but a term may survive in several, so the results name where each block
/// came from.
fn section_heading(id: &'static str, title: &'static str) -> gpui::AnyElement {
    // the rail row's own id carries the prefix; the heading names the section
    let name = id.trim_start_matches("settings-").to_string();
    div()
        .debug_selector(move || format!("settings-head-{name}"))
        .child(kit_settings::subhead(title))
        .into_any_element()
}

/// The rows a switch masters: indented under it and dimmed while it is off,
/// never removed. A hidden setting cannot be found, and the section must not
/// change height when the switch flips.
fn child_rows(rows: Vec<gpui::AnyElement>, master_off: bool) -> Vec<gpui::AnyElement> {
    rows.into_iter()
        .map(|row| {
            div()
                .w_full()
                .min_w_0()
                .pl_4()
                .when(master_off, |line| line.opacity(0.55))
                .child(row)
                .into_any_element()
        })
        .collect()
}

/// The kit rows again, for the ones a switch masters: the section keeps writing
/// the call it always did, and the row carries the label the filter reads so one
/// dropped child cannot leave an indent behind.
mod labelled {
    use super::FilteredRow;
    use gpui::prelude::*;
    use gpui::{ElementId, SharedString, Window};

    pub fn switch_row(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selector: impl Into<SharedString>,
        checked: bool,
        first: bool,
        on_toggle: impl Fn(&bool, &mut Window, &mut gpui::App) + 'static,
    ) -> FilteredRow {
        let label: SharedString = label.into();
        FilteredRow::new(
            label.to_string(),
            super::kit_settings::switch_row(id, label, selector, checked, first, on_toggle),
        )
    }

    pub fn switch_row_with_desc(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selector: impl Into<SharedString>,
        desc: impl Into<SharedString>,
        checked: bool,
        first: bool,
        on_toggle: impl Fn(&bool, &mut Window, &mut gpui::App) + 'static,
    ) -> FilteredRow {
        let label: SharedString = label.into();
        FilteredRow::new(
            label.to_string(),
            super::kit_settings::switch_row_with_desc(
                id, label, selector, desc, checked, first, on_toggle,
            ),
        )
    }

    pub fn row(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        control: impl IntoElement,
        first: bool,
    ) -> FilteredRow {
        let label: SharedString = label.into();
        FilteredRow::new(
            label.to_string(),
            super::kit_settings::row(id, label, control, first),
        )
    }
}

impl SettingsPage {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = store.read(cx).settings();
        let repos = &settings.repos;
        let general = &settings.general;
        let line_list = |items: &Option<Vec<String>>| items.clone().unwrap_or_default().join("\n");

        fn field(
            window: &mut Window,
            cx: &mut Context<SettingsPage>,
            value: &str,
        ) -> Entity<InputState> {
            let initial = if value.is_empty() {
                String::new()
            } else {
                value.to_string()
            };
            cx.new(|cx| InputState::new(window, cx).default_value(initial))
        }
        /// A credential field: the same input as [field], drawn as dots so a
        /// personal access token is never shoulder-surfable, screen-shareable
        /// or readable off a photo of the settings page. The Clipboard
        /// password field beside it does the same (`.masked(true)`).
        fn secret(
            window: &mut Window,
            cx: &mut Context<SettingsPage>,
            value: &str,
        ) -> Entity<InputState> {
            let initial = if value.is_empty() {
                String::new()
            } else {
                value.to_string()
            };
            cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .default_value(initial)
            })
        }
        fn area(
            window: &mut Window,
            cx: &mut Context<SettingsPage>,
            value: &str,
        ) -> Entity<TextareaState> {
            cx.new(|cx| TextareaState::new(window, cx).default_value(value.to_string()))
        }

        // the prompt-template editor mirrors the Notes live editor: markdown
        // live highlighting with caret-driven marker fading
        let template_caret = Rc::new(RefCell::new(Some(0..0)));
        let highlighter_caret = template_caret.clone();
        let template_editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(LIVE_LANGUAGE)
                .line_number(false)
                .folding(false)
                .auto_close(false)
                .smart_indent(false)
                .placeholder("loading…");
            state.set_highlighter_factory(live_highlighter_factory(highlighter_caret), cx);
            state
        });
        let observe_caret = template_caret.clone();
        cx.observe(&template_editor, move |_, editor, cx| {
            *observe_caret.borrow_mut() = Some(editor.read(cx).selected_range());
        })
        .detach();
        // The shared manager owns the rows/editor presentation; the app
        // supplies the template set, the markdown editor and the action
        // mapping. Read/Write/Reset go through the store's TemplateIo
        // channel; Open seeds a missing file before handing it to the system.
        let action_store = store.clone();
        let template_manager = cx.new(|cx| {
            PromptTemplateManager::new(
                warp_station_core::opencode::PROMPT_TEMPLATES,
                template_editor.clone(),
                move |action, _window, cx| match action {
                    PromptTemplateAction::Read(id) => {
                        action_store.update(cx, |s, _| s.template_io(id, TemplateOp::Read));
                    }
                    PromptTemplateAction::Write { id, content } => {
                        action_store
                            .update(cx, |s, _| s.template_io(id, TemplateOp::Write(content)));
                        let title = warp_station_core::opencode::PROMPT_TEMPLATES
                            .iter()
                            .find(|t| t.id == id)
                            .map(|t| t.title)
                            .unwrap_or(id);
                        action_store.update(cx, |s, cx| {
                            s.notify_success(format!("{title} template saved"));
                            cx.notify();
                        });
                    }
                    PromptTemplateAction::Reset(id) => {
                        action_store.update(cx, |s, _| s.template_io(id, TemplateOp::Reset));
                    }
                    PromptTemplateAction::Open(id) => {
                        // never hand the system editor a file that does not exist
                        if let Some(template) = warp_station_core::opencode::PROMPT_TEMPLATES
                            .iter()
                            .find(|t| t.id == id)
                            && warp_station_core::opencode::read_template(id).is_none()
                        {
                            let _ =
                                warp_station_core::opencode::write_template(id, template.default);
                        }
                        if let Some(path) = warp_station_core::opencode::template_path(id) {
                            let _ =
                                warp_station_core::terminal::open_folder(&path.to_string_lossy());
                        }
                    }
                },
                cx,
            )
        });
        // Seed the initial customized badges once, from disk, instead of
        // reading every row's file on every render.
        for template in warp_station_core::opencode::PROMPT_TEMPLATES {
            let customized = warp_station_core::opencode::is_customized(template.id);
            template_manager.update(cx, |manager, cx| {
                manager.set_customized(template.id, customized, cx)
            });
        }
        // the manager owns the editor session; mirror its changes into the
        // page so a redraw feeds it the settled body
        cx.observe(&template_manager, |_, _, cx| cx.notify())
            .detach();
        // settled TemplateIo ops land on the store; the template rows and
        // the open editor redraw from them
        cx.observe(&store, |_, _, cx| cx.notify()).detach();

        let harness_scope = cx.new(|_| HarnessScope {
            harness: settings.warp_agent.selected_harness().to_string(),
        });
        let model = field(window, cx, &settings.opencode.model);
        let variant = field(
            window,
            cx,
            &settings.warp_agent.variant.clone().unwrap_or_default(),
        );
        let model_picker = model_picker(&harness_scope, &model, &variant, &store, window, cx);
        let variant_picker = variant_picker(&harness_scope, &model, &variant, &store, window, cx);
        let selected_harness = settings.warp_agent.selected_harness().to_string();
        let scan_folders_text = line_list(&repos.repo_scan_folders);
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter settings"));

        let page = Self {
            store: store.clone(),
            filter,
            notes_store_path: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(general.notes_store_path.clone())
                    .placeholder(
                        warp_station_core::notes::resolve_store_root("")
                            .to_string_lossy()
                            .to_string(),
                    )
            }),
            show_tooltips: general.show_tooltips,
            start_minimized: general.start_minimized,
            start_at_boot: general.start_at_boot,
            notify_enabled: settings.notifications.enabled,
            notify_only_unfocused: settings.notifications.only_when_unfocused,
            notify_errors: settings.notifications.errors,
            notify_actions: settings.notifications.action_confirmations,
            notify_pipelines: settings.notifications.pipelines,
            scan_folders: area(window, cx, &scan_folders_text),
            scan_folders_seed: text_lines(&scan_folders_text),
            excluded_folders: area(window, cx, &line_list(&repos.excluded_folders)),
            git_folder_pattern: field(window, cx, &repos.git_folder_pattern),
            solution_file_pattern: field(window, cx, &repos.solution_file_pattern),
            platform_folder_name: field(window, cx, &repos.platform_folder_name),
            max_scan_depth: field(window, cx, &repos.max_scan_depth.to_string()),
            group_by_root: repos.group_repos_by_root.unwrap_or(false),
            group_depth: repos.group_root_depth.unwrap_or(1).clamp(1, 4) as usize,
            auto_refresh_on_focus: repos.auto_refresh_on_focus,
            auto_refresh_minutes: field(
                window,
                cx,
                &repos
                    .auto_refresh_minutes
                    .map(|minutes| minutes.to_string())
                    .unwrap_or_default(),
            ),
            auto_tag_with_ai: repos.auto_tag_with_ai,
            branch_name_prefix: field(window, cx, &repos.branch_name_prefix),
            flow_auto_advance: settings.workflow.auto_advance,
            flow_open_pull: settings.workflow.open_pull_request_after_push,
            flow_open_pipelines: settings.workflow.open_pipelines_after_merge,
            flow_watch_background: settings.workflow.watch_in_background,
            flow_watch_all: settings.workflow.watch_all_runs_on_branch,
            vscode_executable: field(window, cx, &repos.vscode_executable),
            vscode_profile: field(window, cx, &repos.vscode_profile),
            terminal_executable: field(window, cx, &repos.terminal_executable),
            ide_executable: field(window, cx, &repos.ide_executable),
            opencode_executable: field(window, cx, &repos.opencode_executable),
            deepseek_executable: field(window, cx, &repos.deepseek_executable),
            enable_code_search: repos.enable_code_search.unwrap_or(true),
            code_search_executable: field(
                window,
                cx,
                &repos
                    .code_search_executable
                    .clone()
                    .unwrap_or_else(|| "rg".into()),
            ),
            enable_terminal: repos.enable_terminal,
            enable_vscode: repos.enable_vscode,
            enable_visual_studio: repos.enable_visual_studio,
            snapit_auto_start: settings.snapit.auto_start,
            clipboard_password_enabled: settings.clipboard_password.enable_clipboard_password,
            enable_opencode: settings.opencode.enable_opencode,
            enable_deepseek: settings.deepseek.enable_deepseek,
            warp_enabled: settings.warp_agent.enable_warp_agent,
            harness_scope,
            model,
            variant,
            model_picker,
            variant_picker,
            warp_notes_enabled: settings.warp_notes.enable_warp_notes,
            pomodoro_enabled: settings.pomodoro.enable_pomodoro,
            plugin_folder: cx
                .new(|cx| InputState::new(window, cx).placeholder("Folder containing plugin.json")),
            plugin_error: None,
            template_manager,
            template_loaded_seen: None,
            template_seed_session: None,
            template_seeded: false,
            enable_github: repos.enable_github,
            github_executable: field(window, cx, &repos.github_executable),
            enable_azure: repos.enable_azure_devops,
            azure_pat: secret(window, cx, &repos.azure_devops_pat),
            azure_url: field(window, cx, &repos.azure_devops_url),
            saved_note: None,
            commit_seq: 0,
            section: Section::General,
        };
        // The page has no Save button: every text field schedules the
        // debounced commit on a keystroke (a picker pick writes through
        // set_value, which stays silent, so those hooks live in the pick
        // callbacks), and the toggles schedule one as they flip.
        for field in [
            &page.notes_store_path,
            &page.git_folder_pattern,
            &page.solution_file_pattern,
            &page.platform_folder_name,
            &page.max_scan_depth,
            &page.auto_refresh_minutes,
            &page.branch_name_prefix,
            &page.vscode_executable,
            &page.vscode_profile,
            &page.terminal_executable,
            &page.ide_executable,
            &page.opencode_executable,
            &page.deepseek_executable,
            &page.code_search_executable,
            &page.model,
            &page.variant,
            &page.github_executable,
            &page.azure_pat,
            &page.azure_url,
        ] {
            cx.subscribe(field, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_commit(cx);
                }
            })
            .detach();
        }
        for area in [&page.scan_folders, &page.excluded_folders] {
            cx.subscribe(area, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_commit(cx);
                }
            })
            .detach();
        }
        // The Add plugin path is an action input, not a setting: typing only
        // redraws the Add button's enabled state, never autosaves.
        cx.subscribe(&page.plugin_folder, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        store.update(cx, |s, cx| {
            s.load_models_for(selected_harness, false, cx);
            s.load_harnesses(cx);
        });
        // the filter is a view: a keystroke redraws the open section's rows and
        // never joins the autosave subscribers
        cx.subscribe(&page.filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        page
    }

    fn value(field: &Entity<InputState>, cx: &Context<Self>) -> String {
        field.read(cx).value().to_string()
    }

    /// The list column's filter: the family's `field` under the page title, with
    /// an x to clear it. Pointer focus is the whole gesture — a chord would
    /// either collide with the window's global search (Ctrl+K, Ctrl+F) or take a
    /// plain letter from the repo list's keymap.
    ///
    /// Escape clears a non-empty term and stops there; on an empty term it falls
    /// through to the window, whose handler still leaves the section. A field
    /// that swallowed both would strand the page.
    fn filter_field(&self, empty: bool, window: &Window, cx: &Context<Self>) -> gpui::AnyElement {
        let field = &self.filter;
        div()
            .flex_shrink_0()
            .w_full()
            .px_4()
            .pb_3()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(warpui_kit_core::field::text(
                "settings-filter",
                field,
                window,
                cx,
            )))
            .when(!empty, |row| {
                row.child(
                    div()
                        .id("settings-filter-clear")
                        .debug_selector(|| "settings-filter-clear".into())
                        .a11y_button("Clear the settings filter")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .size(warpui_kit_core::shell::control_height())
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .text_color(theme::text_dim())
                        .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                        .child(crate::ui::icon(
                            "icons/icon-close.svg",
                            px(theme::icon_small()),
                            theme::text_dim(),
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_filter(window, cx);
                        })),
                )
            })
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                // an empty filter is not this field's to consume: the window's
                // Escape leaves the section, and stopping it here would trap the
                // page
                if this.filter.read(cx).value().trim().is_empty() {
                    return;
                }
                this.clear_filter(window, cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    /// Empty the filter and hand the keys back to the page. Set through the
    /// state so the redraw rides the same subscription a keystroke uses; the
    /// term is no setting, so nothing here reaches the store.
    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn lines(field: &Entity<TextareaState>, cx: &Context<Self>) -> Vec<String> {
        field
            .read(cx)
            .value()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// The Scan folders area's text as drawn, for the probe that proves the
    /// area follows a root another surface added while the page was open.
    pub fn scan_folders_text(&self, cx: &App) -> String {
        self.scan_folders.read(cx).value().to_string()
    }

    /// Keep the Scan folders area in step with the live roots.
    ///
    /// The page is built before the repositories are added: the Add-Repositories
    /// dialog, a Clone and a Remove all persist roots while it is alive, and the
    /// area used to keep showing the list from launch until the app restarted.
    /// Fold the live roots in here instead, but only while the area is not
    /// being edited — a caret mid-line and a half-typed path are the user's.
    /// Runs from `render`, because seeding an input needs a `Window` and the
    /// store observer has none.
    fn sync_scan_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self
            .scan_folders
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let current = Self::lines(&self.scan_folders, cx);
        let live = self
            .store
            .read(cx)
            .settings_with(|settings| settings.repos.repo_scan_folders.clone().unwrap_or_default());
        let Some(roots) = scan_folders_to_adopt(&self.scan_folders_seed, &live, &current, focused)
        else {
            return;
        };
        let text = roots.join("\n");
        self.scan_folders
            .update(cx, |state, cx| state.set_value(text.as_str(), window, cx));
        // the text just drawn is the baseline the next save compares against
        self.scan_folders_seed = roots;
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        // the folders area is a snapshot from page construction; fold only
        // its edits into the live roots so an Add/Clone/Remove that persisted
        // a root meanwhile survives this save
        let edited_roots = Self::lines(&self.scan_folders, cx);
        let live_roots = self
            .store
            .read(cx)
            .settings_with(|settings| settings.repos.repo_scan_folders.clone().unwrap_or_default());
        let scan_folders =
            merge_scan_folder_edits(&self.scan_folders_seed, &live_roots, &edited_roots);
        let excluded = Self::lines(&self.excluded_folders, cx);
        // the one depth the list scan and the Add-Repositories dialog share;
        // clamped here so a typed 40 cannot make every refresh walk a tree
        let max_scan_depth = Self::value(&self.max_scan_depth, cx)
            .trim()
            .parse::<i32>()
            .unwrap_or(3)
            .clamp(1, warp_station_core::scan::MAX_SCAN_DEPTH);
        let auto_refresh_on_focus = self.auto_refresh_on_focus;
        let auto_refresh_minutes = Self::value(&self.auto_refresh_minutes, cx)
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|minutes| *minutes > 0)
            .map(|minutes| minutes.min(24 * 60));
        let harness = self.harness_scope.read(cx).harness.clone();
        let (notes_path, git_pattern, solution_pattern, platform) = (
            Self::value(&self.notes_store_path, cx),
            Self::value(&self.git_folder_pattern, cx),
            Self::value(&self.solution_file_pattern, cx),
            Self::value(&self.platform_folder_name, cx),
        );
        let (vscode_exe, vscode_profile, terminal_exe) = (
            Self::value(&self.vscode_executable, cx),
            Self::value(&self.vscode_profile, cx),
            Self::value(&self.terminal_executable, cx),
        );
        let (ide_exe, opencode_exe, deepseek_exe) = (
            Self::value(&self.ide_executable, cx),
            Self::value(&self.opencode_executable, cx),
            Self::value(&self.deepseek_executable, cx),
        );
        let (model, github_exe) = (
            Self::value(&self.model, cx),
            Self::value(&self.github_executable, cx),
        );
        let (azure_pat, azure_url) = (
            Self::value(&self.azure_pat, cx),
            Self::value(&self.azure_url, cx),
        );
        let flags = (
            self.show_tooltips,
            self.start_minimized,
            self.start_at_boot,
            self.enable_terminal,
            self.enable_vscode,
            self.enable_visual_studio,
            self.enable_opencode,
            self.enable_github,
            self.enable_azure,
            self.enable_deepseek,
        );
        let notifications = (
            self.notify_enabled,
            self.notify_only_unfocused,
            self.notify_errors,
            self.notify_actions,
            self.notify_pipelines,
        );
        let workflow = (
            self.flow_auto_advance,
            self.flow_open_pull,
            self.flow_open_pipelines,
            self.flow_watch_background,
            self.flow_watch_all,
        );
        let snapit_auto_start = self.snapit_auto_start;
        let clipboard_password_enabled = self.clipboard_password_enabled;
        let warp_enabled = self.warp_enabled;
        let variant = Self::value(&self.variant, cx);
        let warp_notes_enabled = self.warp_notes_enabled;
        let pomodoro_enabled = self.pomodoro_enabled;
        let branch_prefix = Self::value(&self.branch_name_prefix, cx);
        let group_by_root = self.group_by_root;
        let group_depth = self.group_depth;
        let auto_tag_with_ai = self.auto_tag_with_ai;
        let code_search_enabled = self.enable_code_search;
        let code_search_exe = Self::value(&self.code_search_executable, cx);

        // one snapshot for the whole save: the effects below compare it with
        // the settled settings after the write
        let before = self.store.read(cx).settings();
        let autostart_changed = before.general.start_at_boot != self.start_at_boot;

        self.store.update(cx, |store, cx| {
            store.update_settings(|s| {
                s.general.notes_store_path = notes_path;
                s.general.show_tooltips = flags.0;
                s.general.start_minimized = flags.1;
                s.general.start_at_boot = flags.2;
                s.repos.repo_scan_folders = if scan_folders.is_empty() {
                    None
                } else {
                    Some(scan_folders.clone())
                };
                s.repos.excluded_folders = if excluded.is_empty() {
                    None
                } else {
                    Some(excluded.clone())
                };
                s.repos.git_folder_pattern = git_pattern;
                s.repos.solution_file_pattern = solution_pattern;
                s.repos.platform_folder_name = platform;
                s.repos.max_scan_depth = max_scan_depth;
                s.repos.branch_name_prefix = branch_prefix;
                s.repos.group_repos_by_root = Some(group_by_root);
                s.repos.group_root_depth = Some(group_depth as u8);
                s.repos.auto_refresh_on_focus = auto_refresh_on_focus;
                s.repos.auto_refresh_minutes = auto_refresh_minutes;
                s.repos.auto_tag_with_ai = auto_tag_with_ai;
                // enabled stays absent: absence IS the enabled state, so the
                // only meaningful write is the opt-out
                s.repos.enable_code_search = (!code_search_enabled).then_some(false);
                s.repos.code_search_executable =
                    (!code_search_exe.trim().is_empty()).then_some(code_search_exe);
                s.repos.vscode_executable = vscode_exe;
                s.repos.vscode_profile = vscode_profile;
                s.repos.terminal_executable = terminal_exe;
                s.repos.ide_executable = ide_exe;
                s.repos.opencode_executable = opencode_exe;
                s.repos.deepseek_executable = deepseek_exe;
                s.repos.enable_terminal = flags.3;
                s.repos.enable_vscode = flags.4;
                s.repos.enable_visual_studio = flags.5;
                s.opencode.enable_opencode = flags.6;
                s.deepseek.enable_deepseek = flags.9;
                s.warp_agent.enable_warp_agent = warp_enabled;
                s.warp_agent.harness = harness;
                s.warp_agent.variant = (!variant.trim().is_empty()).then_some(variant);
                s.warp_notes.enable_warp_notes = warp_notes_enabled;
                s.pomodoro.enable_pomodoro = pomodoro_enabled;
                s.opencode.model = model;
                s.repos.enable_github = flags.7;
                s.repos.github_executable = github_exe;
                s.repos.enable_azure_devops = flags.8;
                s.repos.azure_devops_pat = azure_pat;
                s.repos.azure_devops_url = azure_url;
                s.snapit.auto_start = snapit_auto_start;
                s.clipboard_password.enable_clipboard_password = clipboard_password_enabled;
                s.notifications.enabled = notifications.0;
                s.notifications.only_when_unfocused = notifications.1;
                s.notifications.errors = notifications.2;
                s.notifications.action_confirmations = notifications.3;
                s.notifications.pipelines = notifications.4;
                s.workflow.auto_advance = workflow.0;
                s.workflow.open_pull_request_after_push = workflow.1;
                s.workflow.open_pipelines_after_merge = workflow.2;
                s.workflow.watch_in_background = workflow.3;
                s.workflow.watch_all_runs_on_branch = workflow.4;
            });
            // grouping only reshapes the list: re-project, never rescan —
            // the repos and their folders did not change
            store.set_group_by_root(group_by_root);
            store.set_group_depth(group_depth);
            // A save only kicks the work its fields actually affect: a
            // tooltip or branch-prefix edit must not sweep every repo with gh
            // or reload the model catalog (audit B9).
            let after = store.settings();
            let effects = save_effects(&before, &after);
            if effects.scan {
                store.kick_scan(&after);
            }
            if effects.github || effects.azure {
                let folders: Vec<std::path::PathBuf> = store
                    .repos
                    .iter()
                    .filter(|repo| !repo.is_archived())
                    .map(|r| r.folder_path.clone())
                    .collect();
                if effects.github {
                    store.kick_github_pass(&folders);
                }
                if effects.azure {
                    store.kick_azure_pass(&folders);
                }
            }
            if effects.models {
                store.load_models_for(after.warp_agent.harness.clone(), false, cx);
            }
            if effects.auto_refresh {
                store.refresh_auto_schedule();
            }
            cx.notify();
        });
        // the area's text is the baseline for the next save: a root another
        // surface added meanwhile is not in it, and must not read as a user
        // deletion on the next keystroke
        self.scan_folders_seed = edited_roots;
        // a tool installed or moved while the app runs resolves right away
        warp_station_core::exe::invalidate();
        // the boot registration follows the saved flag, but only a change to
        // it rewrites the OS entry
        if autostart_changed {
            warp_station_core::autostart::reconcile(self.start_at_boot);
        }
        // so does the execution state; a failure leaves the chip as the truth
        self.saved_note = Some(std::time::Instant::now());
        cx.notify();
    }

    /// One commit a beat after the last keystroke: save() re-reads the whole
    /// page on every schedule but only the newest timer lands, so typing
    /// costs one settings write and the page never asks for a Save press.
    /// The toggles and pickers commit at once — they are discrete actions.
    fn schedule_commit(&mut self, cx: &mut Context<Self>) {
        self.commit_seq += 1;
        let seq = self.commit_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.commit_seq == seq {
                    this.save(cx);
                }
            });
        })
        .detach();
    }
}

impl SettingsPage {
    /// Mirrors the shared manager's editor session and feeds it the settled
    /// template body from the store once per change. `set_loaded` only queues
    /// the body; the manager's own render seeds the editor because
    /// `EditorState::set_value` needs a `Window`.
    fn sync_template_editor(&mut self, cx: &mut Context<Self>) {
        let editing = self.template_manager.read(cx).editing();
        if self.template_seed_session != editing {
            self.template_seed_session = editing;
            self.template_seeded = false;
        }
        let Some((id, content, customized)) = self.store.read(cx).template_loaded.clone() else {
            return;
        };
        let Some(template) = warp_station_core::opencode::PROMPT_TEMPLATES
            .iter()
            .find(|t| t.id == id)
        else {
            return;
        };
        let same = self.template_loaded_seen.as_ref().is_some_and(
            |(seen_id, seen_content, seen_customized)| {
                *seen_id == id && *seen_content == content && *seen_customized == customized
            },
        );
        let need_seed = editing == Some(template.id) && !self.template_seeded;
        if same && !need_seed {
            return;
        }
        let template_id = template.id;
        self.template_loaded_seen = Some((id, content.clone(), customized));
        self.template_manager.update(cx, |manager, cx| {
            manager.set_loaded(template_id, content, customized, cx);
        });
        if need_seed {
            self.template_seeded = true;
        }
    }
}

impl SettingsPage {
    /// The Add plugin block: path field, Browse… and Add, with the inline
    /// result of the last add or activation attempt. The folder path is an
    /// action input, not a setting; only the picker or the Add action reads it.
    fn add_plugin_row(&self, first: bool, window: &Window, cx: &mut Context<Self>) -> FilteredRow {
        let can_add = !Self::value(&self.plugin_folder, cx).trim().is_empty();
        let field = div()
            .debug_selector(|| "settings-field-Plugin folder".into())
            .flex_1()
            .min_w_0()
            .child(warpui_kit_core::field::custom(
                "settings-field-plugin-folder",
                &self.plugin_folder,
                window,
                cx,
                |input| {
                    input
                        .aria_label("Plugin folder")
                        .font_family(SharedString::from(theme::code_font()))
                        .text_size(px(theme::font_mono_meta()))
                },
            ));
        let browse = div()
            .id("plugin-browse")
            .debug_selector(|| "plugin-browse".into())
            .a11y_button("Browse for a plugin folder")
            .cursor_pointer()
            .flex_shrink_0()
            .h(warpui_kit_core::shell::control_height())
            .px_3()
            .rounded(px(6.))
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::panel())
            .flex()
            .items_center()
            .text_size(px(theme::font_control()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text())
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|_this, _, window, cx| {
                let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Select plugin folder".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    let folder = match picked.await {
                        Ok(Ok(Some(paths))) => paths.into_iter().next(),
                        Ok(Ok(None)) => None,
                        Ok(Err(error)) => {
                            tracing::warn!("plugin folder picker failed: {error}");
                            None
                        }
                        Err(_) => None,
                    };
                    let Some(folder) = folder else {
                        return;
                    };
                    let text = folder.to_string_lossy().to_string();
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.plugin_folder.update(cx, |state, cx| {
                            state.set_value(text.as_str(), window, cx);
                        });
                        this.plugin_error = None;
                        cx.notify();
                    });
                })
                .detach();
            }))
            .child("Browse…");
        let add = div()
            .id("plugin-add")
            .debug_selector(|| "plugin-add".into())
            .a11y_button("Add plugin")
            .flex_shrink_0()
            .h(warpui_kit_core::shell::control_height())
            .px_3()
            .rounded(px(6.))
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::panel())
            .flex()
            .items_center()
            .text_size(px(theme::font_control()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if can_add {
                theme::text()
            } else {
                theme::text_muted()
            })
            .when(can_add, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::raised()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_plugin_from_field(window, cx);
                    }))
            })
            .child("Add");
        let mut column = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(field)
                    .child(browse)
                    .child(add),
            )
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(
                        "Choose a folder containing plugin.json; its package is copied under Station's plugins folder and activated.",
                    ),
            );
        if let Some(error) = &self.plugin_error {
            column = column.child(
                div()
                    .id("settings-plugin-error-label")
                    .debug_selector(|| "settings-plugin-error".into())
                    .aria_label(format!("Plugin error: {error}"))
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::DANGER)
                    .child(error.clone())
                    .test_support(),
            );
        }
        FilteredRow::new(
            "Add plugin",
            kit_settings::stack_row("settings-row-Add plugin", "Add plugin", column, first),
        )
    }

    /// Validate the path and add the local plugin through the Store, clearing
    /// the field and the inline error on success and keeping the path plus the
    /// Store's reason on failure.
    fn add_plugin_from_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = Self::value(&self.plugin_folder, cx).trim().to_string();
        if folder.is_empty() {
            self.plugin_error = Some("Choose a folder containing plugin.json".into());
            cx.notify();
            return;
        }
        let added = self.store.update(cx, |store, cx| {
            let added = store.add_local_plugin(std::path::Path::new(&folder));
            cx.notify();
            added
        });
        match added {
            Ok(_) => {
                self.plugin_folder.update(cx, |state, cx| {
                    state.set_value("", window, cx);
                });
                self.plugin_error = None;
            }
            Err(error) => self.plugin_error = Some(error),
        }
        cx.notify();
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        // a repository added or removed while this page was open reaches the
        // Scan folders area here; the store observer can only ask for a redraw
        self.sync_scan_folders(window, cx);
        // feed the shared manager the settled template state once per change;
        // it seeds the open editor on its next render (set_value needs a
        // Window, which the store observer does not carry)
        self.sync_template_editor(cx);
        let just_saved = self
            .saved_note
            .map(|at| at.elapsed() < std::time::Duration::from_secs(2))
            .unwrap_or(false);
        let section = self.section;
        let term = self.filter.read(cx).value().to_string();
        let mut rows = div().flex().flex_col().pt_1();
        let mut family = "";
        for (item, item_family, id, title, hint) in SECTIONS {
            if item_family != family {
                family = item_family;
                rows = rows.child(family_heading(item_family));
            }
            rows = rows.child(
                warpui_kit_core::shell::list_row(id, item == section)
                    .debug_selector(move || id.into())
                    .a11y_tab(title, item == section)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = item;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(theme::font_name()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .mt_0p5()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_dim())
                            .child(hint),
                    ),
            );
        }
        let list = warpui_kit_core::shell::list_pane(self.store.read(cx).list_width())
            .relative()
            .child(
                div()
                    .flex_shrink_0()
                    .px_4()
                    .pt_3p5()
                    .pb_2()
                    .text_size(px(theme::font_list_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Settings"),
            )
            // the filter sits above the rail scroll so its term never scrolls
            // out of reach, and every section stays clickable while a term is on
            // (a blank rail row still switches the page under the results)
            .child(self.filter_field(term.is_empty(), window, cx))
            .child(div().flex_shrink_0().h(px(1.)).bg(theme::hairline()))
            // ten sections and three family headings do not fit a short
            // window; the selected section must stay reachable instead of
            // being clipped by the pane
            .child(
                div()
                    .id("settings-sections-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(rows),
            );

        // a live term searches the whole page, so the head cannot claim the
        // selected section's hint for blocks that came from the others
        let (title, hint) = if term.trim().is_empty() {
            SECTIONS
                .iter()
                .find(|entry| entry.0 == section)
                .map_or(("Settings", ""), |entry| (entry.3, entry.4))
        } else {
            ("Settings", "What this search keeps")
        };
        let head = div()
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px(px(warpui_kit_core::shell::DETAIL_PADDING))
            .py_4()
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                // the title column takes what is left and never more: without
                // `overflow_hidden` a long hint sets its intrinsic width, the
                // row grows past the pane, and Save runs off the window edge
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(title),
                    )
                    .child(
                        div()
                            .mt_0p5()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_dim())
                            .whitespace_normal()
                            .child(hint),
                    ),
            )
            .when(just_saved, |row| {
                row.child(
                    div()
                        .text_size(px(theme::font_body()))
                        .text_color(theme::SUCCESS_BRIGHT)
                        .child("saved ✓"),
                )
            })
            // Appearance applies at once and has nothing to save, so its head
            // carries no actions (the prototype: `plain = k === 'appearance'`
            // drops the Data folder button; the Save button is gone — every
            // mutation commits itself)
            .when(section != Section::Appearance, |row| {
                row.child(
                    div()
                        .id("settings-open-folder")
                        .debug_selector(|| "settings-open-folder".into())
                        .a11y_button("Open data folder")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .h(warpui_kit_core::shell::control_height())
                        .px_3()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .bg(theme::panel())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .hover(|s| s.bg(theme::raised()))
                        .on_click(|_, _, _| {
                            // this app's own data, not the whole suite root
                            let folder = warp_station_core::paths::AppPaths::app_dir();
                            let _ = std::fs::create_dir_all(&folder);
                            let _ =
                                warp_station_core::terminal::open_folder(&folder.to_string_lossy());
                        })
                        .child(crate::ui::icon(
                            "icons/icon-folder.svg",
                            px(theme::icon_small()),
                            theme::text_dim(),
                        ))
                        .child("Data folder"),
                )
            });

        let rows = if term.trim().is_empty() {
            self.section_rows(section, "", window, cx)
        } else {
            // a term searches the whole page, not only the open section: a
            // person looking for a setting does not know which section holds it
            let mut found: Vec<gpui::AnyElement> = Vec::new();
            for (item, _, id, title, _) in SECTIONS {
                let rows = self.section_rows(item, &term, window, cx);
                if rows.is_empty() {
                    continue;
                }
                found.push(section_heading(id, title));
                found.extend(rows);
            }
            if found.is_empty() {
                found.push(no_match_line());
            }
            found
        };

        resize::row(
            &self.store,
            Pane::PageList,
            warpui_kit_core::shell::panes()
                .child(list.child(resize::handle(Pane::PageList)))
                .child(
                    warpui_kit_core::shell::detail_pane()
                        .debug_selector(|| "settings-detail".into())
                        .child(head)
                        .child(
                            div()
                                .id("settings-scroll")
                                .flex_1()
                                // the card column measures against the pane, not
                                // against its own widest child: without these the
                                // Git card ran to the window edge
                                .w_full()
                                .min_w_0()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p(px(warpui_kit_core::shell::DETAIL_PADDING))
                                .child(
                                    // the design's `.measure`: running content reads
                                    // at 760, and the page is rows, not cards
                                    div()
                                        .w_full()
                                        .max_w(px(warpui_kit_core::shell::READING_WIDTH))
                                        .child(kit_settings::rows(rows)),
                                ),
                        ),
                ),
        )
    }
}

impl SettingsPage {
    /// One section's rows: the design's flat `.setting` list, not cards.
    ///
    /// `DESIGN.md`: "one row per setting, label left and control right, 60
    /// high". The prototype draws the whole page as one `.measure` column of
    /// rows with a `line-soft` rule between them, so a section returns rows and
    /// never a card. A section's first block runs under its title; `topic`
    /// marks each block after it, and `child_rows` indents what a switch arms.
    fn section_rows(
        &mut self,
        section: Section,
        term: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut rows = SectionRows::new(term);
        match section {
            Section::General => {
                // how the window comes up, and the one hover affordance
                rows.switch_row(
                    "set-start-at-boot",
                    "Start at boot",
                    "settings-row-Start at boot".to_string(),
                    self.start_at_boot,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.start_at_boot = !this.start_at_boot;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.switch_row(
                    "set-start-minimized",
                    "Start minimized",
                    "settings-row-Start minimized".to_string(),
                    self.start_minimized,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.start_minimized = !this.start_minimized;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.switch_row(
                    "set-tooltips",
                    "Show tooltips",
                    "settings-row-Show tooltips".to_string(),
                    self.show_tooltips,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.show_tooltips = !this.show_tooltips;
                        this.save(cx);
                        cx.notify();
                    }),
                );
            }
            Section::Appearance => {
                // the shared suite values apply at once; motion is this app's
                rows.row_with_desc(
                    "settings-row-Palette".to_string(),
                    "Palette",
                    "Shared by every app in the suite",
                    warpui_kit_core::palette_control(),
                    rows.is_empty(),
                );
                rows.row_with_desc(
                    "settings-row-Text size".to_string(),
                    "Text size",
                    "Also shared by every app",
                    warpui_kit_core::text_size_control(),
                    rows.is_empty(),
                );
                rows.topic("Motion");
                let reduced = self
                    .store
                    .read(cx)
                    .settings_with(|settings| settings.general.reduce_motion);
                let store = self.store.clone();
                rows.switch_row_with_desc(
                    "set-reduce-motion",
                    "Reduce motion",
                    "settings-row-Reduce motion".to_string(),
                    "Turns off transitions and keeps spinners still. Busy labels stay",
                    reduced,
                    false,
                    move |_, _, cx| {
                        store.update(cx, |s, cx| {
                            s.set_reduce_motion(!reduced, cx);
                        });
                        cx.refresh_windows();
                    },
                );
            }
            Section::Notifications => {
                // the desktop mirror's master switch; what it arms stays on
                // screen and dims while it is off
                rows.switch_row_with_desc(
                    "set-notify-enabled",
                    "Desktop notifications",
                    "settings-row-Desktop notifications".to_string(),
                    "Mirrors the app's toasts to the desktop; the rows below only apply while this is on",
                    self.notify_enabled,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.notify_enabled = !this.notify_enabled;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![labelled::switch_row_with_desc(
                        "set-notify-unfocused",
                        "Only while unfocused",
                        "settings-row-Only while unfocused".to_string(),
                        "Nothing reaches the desktop while a Warp Station window has focus.",
                        self.notify_only_unfocused,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.notify_only_unfocused = !this.notify_only_unfocused;
                            this.save(cx);
                            cx.notify();
                        }),
                    )],
                    !self.notify_enabled,
                );
                rows.topic("What to hear about");
                rows.children(
                    vec![
                        labelled::switch_row(
                            "set-notify-errors",
                            "Errors",
                            "settings-row-Errors".to_string(),
                            self.notify_errors,
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.notify_errors = !this.notify_errors;
                                this.save(cx);
                                cx.notify();
                            }),
                        ),
                        labelled::switch_row_with_desc(
                            "set-notify-actions",
                            "Action confirmations",
                            "settings-row-Action confirmations".to_string(),
                            "Merges, commits, agent handoffs, generation drafts, password copies",
                            self.notify_actions,
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.notify_actions = !this.notify_actions;
                                this.save(cx);
                                cx.notify();
                            }),
                        ),
                        labelled::switch_row_with_desc(
                            "set-notify-pipelines",
                            "Pipeline results",
                            "settings-row-Pipeline results".to_string(),
                            "A watched run's pass, failure or skip",
                            self.notify_pipelines,
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.notify_pipelines = !this.notify_pipelines;
                                this.save(cx);
                                cx.notify();
                            }),
                        ),
                    ],
                    !self.notify_enabled,
                );
            }
            Section::Scanning => {
                // what the walker looks at, then what it counts as a repository
                rows.stack_row(
                    "settings-row-Scan folders".to_string(),
                    "Scan folders",
                    warpui_kit_core::field::mono_area(
                        "field-scan-folders",
                        &self.scan_folders,
                        window,
                        cx,
                    )
                    .h(px(96.)),
                    rows.is_empty(),
                );
                rows.stack_row(
                    "settings-row-Excluded folders".to_string(),
                    "Excluded folders",
                    warpui_kit_core::field::mono_area(
                        "field-excluded-folders",
                        &self.excluded_folders,
                        window,
                        cx,
                    )
                    .h(px(64.)),
                    rows.is_empty(),
                );
                rows.topic("What counts as a repository");
                rows.filtered(field_row(
                    "Git folder pattern",
                    &self.git_folder_pattern,
                    false,
                    window,
                    cx,
                ));
                rows.filtered(field_row(
                    "Solution file pattern",
                    &self.solution_file_pattern,
                    false,
                    window,
                    cx,
                ));
                rows.filtered(field_row(
                    "Platform folder name",
                    &self.platform_folder_name,
                    false,
                    window,
                    cx,
                ));
                rows.filtered(field_row(
                    "Max scan depth",
                    &self.max_scan_depth,
                    false,
                    window,
                    cx,
                ));
            }
            Section::RepositoryList => {
                // how the list is arranged, and when it refreshes itself
                rows.switch_row(
                    "set-group-by-root",
                    "Group repos by folder",
                    "settings-row-Group repos by folder".to_string(),
                    self.group_by_root,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.group_by_root = !this.group_by_root;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(vec![group_depth_row(self, cx, false)], !self.group_by_root);
                rows.topic("Refresh");
                rows.switch_row_with_desc(
                    "set-auto-refresh-focus",
                    "Refresh on focus",
                    "settings-row-Refresh on focus".to_string(),
                    "Rescan the repo list when the window regains focus",
                    self.auto_refresh_on_focus,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.auto_refresh_on_focus = !this.auto_refresh_on_focus;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.filtered(auto_refresh_minutes_row(self, window, cx, false));
                rows.topic("Tags");
                rows.switch_row_with_desc(
                    "set-auto-tag-ai",
                    "Tag repositories with AI",
                    "settings-row-Tag repositories with AI".to_string(),
                    "When a repository is added, tag it from its README with the Warp Agent runtime; folder and language tags are assigned at the same time",
                    self.auto_tag_with_ai,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.auto_tag_with_ai = !this.auto_tag_with_ai;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                // The bulk retag action: offered while the AI switch is on
                // and warp-agent can run. Its approval table stays on screen
                // until applied or dismissed.
                if self.auto_tag_with_ai && self.store.read(cx).wand_available() {
                    let running = self
                        .store
                        .read(cx)
                        .bulk_tags
                        .as_ref()
                        .is_some_and(|run| run.pending > 0);
                    let store = self.store.clone();
                    let label = if running {
                        "Tagging…"
                    } else {
                        "Tag all repositories"
                    };
                    let control = div()
                        .id("settings-tag-all")
                        .debug_selector(|| "settings-tag-all".into())
                        .a11y_button(label)
                        .cursor_pointer()
                        .flex_shrink_0()
                        .h(warpui_kit_core::shell::control_height())
                        .px_3()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .bg(theme::panel())
                        .flex()
                        .items_center()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if running {
                            theme::text_muted()
                        } else {
                            theme::text()
                        })
                        .hover(|style| style.bg(theme::raised()))
                        .on_click(move |_, _, cx| {
                            store.update(cx, |s, cx| s.start_bulk_repo_tags(cx));
                        })
                        .child(label);
                    rows.row_with_desc(
                        "settings-row-Tag all repositories",
                        "Tag all repositories",
                        "Read every repository's README with the Warp Agent runtime and propose new tags; all tags are replaced once you approve the table below",
                        control,
                        false,
                    );
                }
                if self.store.read(cx).bulk_tags.is_some() {
                    let table = self.tag_approval_table(cx);
                    rows.filtered(FilteredRow::new("Tag all repositories", table));
                }
            }
            Section::Workflow => {
                // the branch name, then what the app does with the branch
                rows.filtered(field_row(
                    "Branch name prefix",
                    &self.branch_name_prefix,
                    rows.is_empty(),
                    window,
                    cx,
                ));
                rows.topic("Flow");
                rows.switch_row_with_desc(
                    "set-flow-auto",
                    "Automate the flow",
                    "settings-row-Automate the flow".to_string(),
                    "After a push, open the pull-request step; after a merge, open the pipeline. The two steps below only run while this is on",
                    self.flow_auto_advance,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.flow_auto_advance = !this.flow_auto_advance;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![
                        labelled::switch_row_with_desc(
                            "set-flow-push",
                            "Open the PR step after push",
                            "settings-row-Open the PR step after push".to_string(),
                            "The pushed branch's Create pull request step opens by itself in the pane",
                            self.flow_open_pull,
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.flow_open_pull = !this.flow_open_pull;
                                this.save(cx);
                                cx.notify();
                            }),
                        ),
                        labelled::switch_row_with_desc(
                            "set-flow-merge",
                            "Open Pipelines after merge",
                            "settings-row-Open Pipelines after merge".to_string(),
                            "The merged pull request's pipeline opens on its target branch",
                            self.flow_open_pipelines,
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.flow_open_pipelines = !this.flow_open_pipelines;
                                this.save(cx);
                                cx.notify();
                            }),
                        ),
                    ],
                    !self.flow_auto_advance,
                );
                rows.topic("Watching");
                rows.switch_row_with_desc(
                    "set-flow-watch",
                    "Keep watching in the background",
                    "settings-row-Keep watching in the background".to_string(),
                    "A watched run keeps polling after you leave Pipelines, so its toast finds you on any tab",
                    self.flow_watch_background,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.flow_watch_background = !this.flow_watch_background;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.switch_row_with_desc(
                    "set-flow-watch-all",
                    "Watch every run on the branch",
                    "settings-row-Watch every run on the branch".to_string(),
                    "A merge that starts several workflows reports one gate result (2 of 3 passed)",
                    self.flow_watch_all,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.flow_watch_all = !this.flow_watch_all;
                        this.save(cx);
                        cx.notify();
                    }),
                );
            }
            Section::ExternalTools => {
                // one block per tool: its switch, then the fields it arms
                rows.switch_row(
                    "set-vscode",
                    "Enable VS Code",
                    "settings-row-Enable VS Code".to_string(),
                    self.enable_vscode,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.enable_vscode = !this.enable_vscode;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![
                        field_row(
                            "VS Code executable",
                            &self.vscode_executable,
                            false,
                            window,
                            cx,
                        ),
                        field_row("VS Code profile", &self.vscode_profile, false, window, cx),
                    ],
                    !self.enable_vscode,
                );
                // Visual Studio opens a solution, and that launcher is
                // Windows-only, so its block is too
                if cfg!(windows) {
                    rows.switch_row(
                        "set-vs",
                        "Enable Visual Studio",
                        "settings-row-Enable Visual Studio".to_string(),
                        self.enable_visual_studio,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.enable_visual_studio = !this.enable_visual_studio;
                            this.save(cx);
                            cx.notify();
                        }),
                    );
                    rows.children(
                        vec![field_row(
                            "Visual Studio executable",
                            &self.ide_executable,
                            false,
                            window,
                            cx,
                        )],
                        !self.enable_visual_studio,
                    );
                }
                rows.topic("Terminal");
                rows.switch_row(
                    "set-terminal",
                    "Enable Terminal",
                    "settings-row-Enable Terminal".to_string(),
                    self.enable_terminal,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.enable_terminal = !this.enable_terminal;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![field_row(
                        "Terminal executable",
                        &self.terminal_executable,
                        false,
                        window,
                        cx,
                    )],
                    !self.enable_terminal,
                );
                rows.topic("Code search");
                rows.switch_row(
                    "set-code-search",
                    "Cross-repo code search",
                    "settings-row-Cross-repo code search".to_string(),
                    self.enable_code_search,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.enable_code_search = !this.enable_code_search;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![field_row(
                        "ripgrep executable",
                        &self.code_search_executable,
                        false,
                        window,
                        cx,
                    )],
                    !self.enable_code_search,
                );
                rows.topic("CLI launchers");
                rows.switch_row(
                    "set-opencode",
                    "Enable OpenCode",
                    "settings-row-Enable OpenCode".to_string(),
                    self.enable_opencode,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.enable_opencode = !this.enable_opencode;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![field_row(
                        "OpenCode executable",
                        &self.opencode_executable,
                        false,
                        window,
                        cx,
                    )],
                    !self.enable_opencode,
                );
                rows.switch_row(
                    "set-deepseek",
                    "Enable DeepSeek",
                    "settings-row-Enable DeepSeek".to_string(),
                    self.enable_deepseek,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.enable_deepseek = !this.enable_deepseek;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![field_row(
                        "DeepSeek executable",
                        &self.deepseek_executable,
                        false,
                        window,
                        cx,
                    )],
                    !self.enable_deepseek,
                );
                rows.topic("Station tools");
                rows.switch_row_with_desc(
                    "set-clipboard-password",
                    "Enable Clipboard Password",
                    "settings-row-Enable Clipboard Password".to_string(),
                    "Adds the Clipboard Password page under Tools and arms Ctrl+Shift+V; the system-wide grab follows at the next launch",
                    self.clipboard_password_enabled,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.clipboard_password_enabled = !this.clipboard_password_enabled;
                        this.save(cx);
                        cx.notify();
                    }),
                );
            }
            Section::Ai => {
                // the assistant, the defaults its catalog seeds, and the wand
                // prompt templates it runs
                rows.switch_row(
                    "set-warp-agent",
                    "Enable Warp Agent",
                    "settings-row-Enable warp-agent".to_string(),
                    self.warp_enabled,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.warp_enabled = !this.warp_enabled;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.topic("Defaults");
                rows.children(
                    vec![
                        self.harness_row(cx, false),
                        labelled::row(
                            "settings-row-Model".to_string(),
                            "Model",
                            div()
                                .w(px(320.))
                                .flex_shrink_0()
                                .child(self.model_picker.clone()),
                            false,
                        ),
                        labelled::row(
                            "settings-row-Variant".to_string(),
                            "Variant",
                            div()
                                .w(px(240.))
                                .flex_shrink_0()
                                .child(self.variant_picker.clone()),
                            false,
                        ),
                    ],
                    !self.warp_enabled,
                );
                rows.topic("Prompt templates");
                rows.filtered(FilteredRow::new(
                    "Prompt templates",
                    self.templates_section(),
                ));
            }
            Section::SuiteApps => {
                // The suite's siblings are activation of installed app
                // packages: a row exists only while its app package is
                // installed, and its saved preference survives an uninstall so
                // the reinstall restores it. Pomodoro's row stays until Task 15
                // moves it to the first-party plugin package.
                let (notes_installed, pomodoro_installed, snapit_installed) = {
                    let store = self.store.read(cx);
                    (
                        app_package_installed(store, "warp-notes"),
                        app_package_installed(store, "warp-pomodoro"),
                        app_package_installed(store, "warp-snapit"),
                    )
                };
                if notes_installed {
                    rows.switch_row(
                        "set-notes",
                        "Enable warp-notes",
                        "settings-row-Enable warp-notes".to_string(),
                        self.warp_notes_enabled,
                        rows.is_empty(),
                        cx.listener(|this, _, _, cx| {
                            this.warp_notes_enabled = !this.warp_notes_enabled;
                            this.save(cx);
                            cx.notify();
                        }),
                    );
                    rows.children(
                        vec![field_row(
                            "Notes store path",
                            &self.notes_store_path,
                            false,
                            window,
                            cx,
                        )],
                        !self.warp_notes_enabled,
                    );
                }
                if pomodoro_installed {
                    rows.switch_row(
                        "set-pomodoro",
                        "Enable Pomodoro",
                        "settings-row-Enable Pomodoro".to_string(),
                        self.pomodoro_enabled,
                        rows.is_empty(),
                        cx.listener(|this, _, _, cx| {
                            this.pomodoro_enabled = !this.pomodoro_enabled;
                            this.save(cx);
                            cx.notify();
                        }),
                    );
                }
                if cfg!(windows) && snapit_installed {
                    rows.switch_row(
                        "set-snapit",
                        "Start SnapIt automatically",
                        "settings-row-Start SnapIt automatically".to_string(),
                        self.snapit_auto_start,
                        rows.is_empty(),
                        cx.listener(|this, _, _, cx| {
                            this.snapit_auto_start = !this.snapit_auto_start;
                            this.save(cx);
                            cx.notify();
                        }),
                    );
                }
            }
            Section::Plugins => {
                let (registry_error, plugins) = {
                    let store = self.store.read(cx);
                    (
                        store.plugin_registry_state().error().map(str::to_string),
                        store.installed_plugins().to_vec(),
                    )
                };
                if let Some(message) = registry_error {
                    rows.row_with_desc(
                        "settings-plugins-unreadable",
                        "Plugins unavailable",
                        format!(
                            "The package registry could not be read; plugin activation is closed until it is repaired: {message}"
                        ),
                        div(),
                        rows.is_empty(),
                    );
                } else if plugins.is_empty() {
                    rows.row_with_desc(
                        "settings-plugins-empty",
                        "No plugins installed",
                        "Install a plugin package with Warp Installer, or add a local plugin below",
                        div(),
                        rows.is_empty(),
                    );
                } else {
                    for plugin in &plugins {
                        let first = rows.is_empty();
                        let plugin_id = plugin.id().to_string();
                        let selector_id = plugin_id.clone();
                        let toggle_id = plugin_id;
                        let name = plugin.name().to_string();
                        let (label, desc) = plugin_row_text(plugin);
                        let blocked = plugin.reason().is_some();
                        let checked = plugin.enabled;
                        let switch =
                            Switch::new(SharedString::from(format!("plugin-toggle-{toggle_id}")))
                                .checked(checked)
                                .disabled(blocked && !checked)
                                .accessibility_label(format!("Enable {name}"))
                                .on_click(cx.listener(move |this, enabled, _window, cx| {
                                    let plugin_id = toggle_id.clone();
                                    let result = this.store.update(cx, |store, cx| {
                                        let result = store.set_plugin_enabled(&plugin_id, *enabled);
                                        cx.notify();
                                        result
                                    });
                                    this.plugin_error = result.err();
                                    cx.notify();
                                }));
                        let switch_box = div()
                            .debug_selector({
                                let name = name.clone();
                                move || format!("switch-Enable {name}")
                            })
                            .flex_shrink_0()
                            .child(switch)
                            .into_any_element();
                        rows.filtered(FilteredRow::new(
                            label.clone(),
                            kit_settings::row_with_desc(
                                SharedString::from(format!("settings-row-plugin-{selector_id}")),
                                label,
                                desc,
                                switch_box,
                                first,
                            ),
                        ));
                    }
                }
                let first = rows.is_empty();
                rows.filtered(self.add_plugin_row(first, window, cx));
            }
            Section::Platforms => {
                // the two hosts Station reads a repository's work from
                rows.switch_row(
                    "set-github",
                    "Enable GitHub",
                    "settings-row-Enable GitHub".to_string(),
                    self.enable_github,
                    rows.is_empty(),
                    cx.listener(|this, _, _, cx| {
                        this.enable_github = !this.enable_github;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![field_row(
                        "GitHub CLI executable",
                        &self.github_executable,
                        false,
                        window,
                        cx,
                    )],
                    !self.enable_github,
                );
                rows.switch_row(
                    "set-azure",
                    "Enable Azure DevOps",
                    "settings-row-Enable Azure DevOps".to_string(),
                    self.enable_azure,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.enable_azure = !this.enable_azure;
                        this.save(cx);
                        cx.notify();
                    }),
                );
                rows.children(
                    vec![
                        field_row("Azure DevOps PAT", &self.azure_pat, false, window, cx),
                        field_row(
                            "Azure DevOps server URL",
                            &self.azure_url,
                            false,
                            window,
                            cx,
                        ),
                    ],
                    !self.enable_azure,
                );
            }
        }
        rows.finish()
    }
}

impl SettingsPage {
    // ---- bulk repository tags ---------------------------------------------

    /// The approval table for "Tag all repositories": one row per repository
    /// with its current tags and the proposed set (derived + AI), plus Apply
    /// and Cancel. Nothing is written until Apply.
    fn tag_approval_table(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(run) = self.store.read(cx).bulk_tags.clone() else {
            return div().into_any_element();
        };
        let total = run.items.len();
        let running = run.pending > 0;

        let mut apply = div();
        if !running {
            apply = apply
                .bg(theme::accent())
                .border_color(theme::accent())
                .text_color(theme::on_accent());
        } else {
            apply = apply
                .bg(theme::panel())
                .border_color(theme::hairline())
                .text_color(theme::text_muted());
        }
        let apply_store = self.store.clone();
        let apply = apply
            .id("tag-approval-apply")
            .debug_selector(|| "tag-approval-apply".into())
            .a11y_button("Apply tags")
            .cursor_pointer()
            .flex_shrink_0()
            .h(warpui_kit_core::shell::control_height())
            .px_3()
            .rounded(px(6.))
            .border_1()
            .flex()
            .items_center()
            .text_size(px(theme::font_control()))
            .font_weight(FontWeight::MEDIUM)
            .when(!running, |button| button.hover(|style| style.opacity(0.9)))
            .on_click(move |_, _, cx| {
                if !running {
                    apply_store.update(cx, |s, cx| s.apply_bulk_repo_tags(cx));
                }
            })
            .child("Apply tags");

        let cancel_store = self.store.clone();
        let cancel = div()
            .id("tag-approval-cancel")
            .debug_selector(|| "tag-approval-cancel".into())
            .a11y_button("Cancel")
            .cursor_pointer()
            .flex_shrink_0()
            .h(warpui_kit_core::shell::control_height())
            .px_3()
            .rounded(px(6.))
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::panel())
            .flex()
            .items_center()
            .text_size(px(theme::font_control()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text())
            .hover(|style| style.bg(theme::raised()))
            .on_click(move |_, _, cx| {
                cancel_store.update(cx, |s, cx| s.cancel_bulk_repo_tags(cx));
            })
            .child("Cancel");

        let mut table = div()
            .id("tag-approval-table")
            .debug_selector(|| "tag-approval-table".into())
            .mt_1()
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_dim())
                            .child(if running {
                                "Tagging… the Warp Agent runtime is reading the repositories in one pass"
                                    .to_string()
                            } else {
                                format!("{total} repositories — review the proposed tags before applying")
                            }),
                    )
                    .child(cancel)
                    .child(apply),
            );
        if !run.vocabulary.is_empty() {
            table = table.child(
                div()
                    .debug_selector(|| "tag-approval-vocabulary".into())
                    .px_3()
                    .pb_2()
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(format!("Shared vocabulary: {}", run.vocabulary.join(", "))),
            );
        }

        let head_cell = |label: &'static str| {
            div()
                .text_size(px(theme::font_row_meta()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_dim())
                .child(label)
        };
        table = table.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .border_t_1()
                .border_color(theme::hairline())
                .child(
                    div()
                        .w(px(200.))
                        .flex_shrink_0()
                        .child(head_cell("Repository")),
                )
                .child(div().flex_1().min_w_0().child(head_cell("Current tags")))
                .child(div().flex_1().min_w_0().child(head_cell("New tags"))),
        );

        for (index, item) in run.items.iter().enumerate() {
            let proposed = item.proposed();
            let current = if item.current.is_empty() {
                "—".to_string()
            } else {
                item.current.join(", ")
            };
            let new_tags = if item.done {
                if proposed.is_empty() {
                    "—".to_string()
                } else {
                    proposed.join(", ")
                }
            } else {
                "waiting for the batch answer…".to_string()
            };
            let row_id = format!("tag-approval-row-{}", item.name);
            let selector = row_id.clone();
            let mut new_cell = div().flex_1().min_w_0().flex().flex_col().gap_0p5().child(
                div()
                    .text_size(px(theme::font_meta()))
                    .text_color(if item.done && item.error.is_none() {
                        theme::text()
                    } else {
                        theme::text_dim()
                    })
                    .child(new_tags),
            );
            if let Some(error) = &item.error {
                new_cell = new_cell.child(
                    div()
                        .text_size(px(theme::font_row_meta()))
                        .text_color(theme::DANGER)
                        .child(format!("AI failed — keeps current tags ({error})")),
                );
            }
            table = table.child(
                div()
                    .id(SharedString::from(row_id))
                    .debug_selector(move || selector.clone())
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .when(index > 0, |row| {
                        row.border_t_1().border_color(theme::hairline())
                    })
                    .child(
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(theme::font_body()))
                                    .text_color(theme::text())
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(theme::font_row_meta()))
                                    .text_color(theme::text_faint())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(item.folder.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_dim())
                            .child(current),
                    )
                    .child(new_cell),
            );
        }
        table.into_any_element()
    }

    // ---- prompt templates -------------------------------------------------

    /// The card's template manager: the shared kit renders the rows, badges
    /// and the embedded editor from the state this page feeds it.
    fn templates_section(&self) -> gpui::AnyElement {
        self.template_manager.clone().into_any_element()
    }
}

fn field_row(
    label_text: &str,
    field: &Entity<InputState>,
    first: bool,
    window: &Window,
    cx: &App,
) -> FilteredRow {
    // a stable per-row selector so probes can reach the field through its row
    let selector = format!("settings-field-{label_text}");
    let control = div()
        .debug_selector(move || selector.clone())
        // the design's `.setting .field`: 340 wide, never past 46% of the
        // measure, so the control shrinks with the pane
        .w(px(340.))
        .max_w(px(0.46 * warpui_kit_core::shell::READING_WIDTH))
        .min_w_0()
        .child(warpui_kit_core::field::custom(
            "settings-field",
            field,
            window,
            cx,
            move |input| {
                input
                    .aria_label(label_text)
                    .font_family(SharedString::from(theme::code_font()))
                    .text_size(px(theme::font_mono_meta()))
            },
        ));
    FilteredRow::new(
        label_text,
        kit_settings::row(
            format!("settings-field-row-{label_text}"),
            label_text,
            control,
            first,
        ),
    )
}

/// The automatic refresh interval: a minutes field under its own description.
/// 0 or an empty field means off; the save clamps it to a day.
fn auto_refresh_minutes_row(
    this: &SettingsPage,
    window: &Window,
    cx: &App,
    first: bool,
) -> FilteredRow {
    let control = div()
        .debug_selector(|| "settings-field-Auto-refresh every".into())
        .w(px(160.))
        .min_w_0()
        .child(warpui_kit_core::field::custom(
            "settings-field-auto-refresh",
            &this.auto_refresh_minutes,
            window,
            cx,
            |input| {
                input
                    .aria_label("Auto-refresh every (minutes)")
                    .font_family(SharedString::from(theme::code_font()))
                    .text_size(px(theme::font_mono_meta()))
            },
        ));
    FilteredRow::new(
        "Auto-refresh every",
        kit_settings::row_with_desc(
            "settings-row-Auto-refresh every",
            "Auto-refresh every",
            "Minutes between scans while the window is focused; 0 = off",
            control,
            first,
        ),
    )
}

/// The group-depth picker: 1/2/3/4 as the design's segmented control. Only
/// rendered while grouping is on.
fn group_depth_row(
    this: &SettingsPage,
    cx: &mut Context<SettingsPage>,
    first: bool,
) -> FilteredRow {
    let options = (1..=4usize)
        .map(|level| {
            kit_settings::Choice::new(
                level.to_string(),
                level.to_string(),
                this.group_depth == level,
            )
        })
        .collect();
    let entity = cx.entity();
    let control =
        kit_settings::segmented("group-depth", options, move |key, _, cx: &mut gpui::App| {
            let level = key.parse::<usize>().unwrap_or(1);
            entity.update(cx, |this, cx| {
                this.group_depth = level;
                this.save(cx);
                cx.notify();
            });
        });
    FilteredRow::new(
        "Group depth",
        kit_settings::row_with_desc(
            "group-depth-row",
            "Group depth",
            "1 names the folder containing each repo; 2 its parent, and so on",
            control,
            first,
        ),
    )
}

impl SettingsPage {
    /// Switches the AI card's harness. The model belongs to the harness, so a
    /// switch clears the model and variant picks; the door then loads the new
    /// harness's catalog.
    fn pick_harness(&mut self, harness: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.harness_scope.read(cx).harness == harness {
            return;
        }
        self.harness_scope.update(cx, |scope, cx| {
            scope.harness = harness.clone();
            cx.notify();
        });
        self.model
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.variant
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.store
            .update(cx, |store, cx| store.load_models_for(harness, false, cx));
        self.schedule_commit(cx);
        cx.notify();
    }

    /// The harness picker: the design's `.seg` over whatever harnesses the
    /// door reports (the prototype draws Harness as a segmented control, not a
    /// radio list).
    fn harness_row(&self, cx: &mut Context<Self>, first: bool) -> FilteredRow {
        let harnesses = self.store.read(cx).harnesses.clone();
        let states = self.store.read(cx).harness_states.clone();
        let selected = self.harness_scope.read(cx).harness.clone();
        let choices = harnesses
            .iter()
            .map(|harness| {
                let state = states.iter().find(|state| state.id == harness.id);
                let label = match state {
                    Some(state) if !state.available && !state.state.is_empty() => {
                        format!("{} ({})", harness.label, state.state)
                    }
                    _ => harness.label.clone(),
                };
                kit_settings::Choice::new(harness.id.clone(), label, harness.id == selected)
            })
            .collect();
        let entity = cx.entity();
        let control = kit_settings::segmented(
            "warp-harness",
            choices,
            move |key, window, cx: &mut gpui::App| {
                entity.update(cx, |this, cx| {
                    this.pick_harness(key.to_string(), window, cx);
                });
            },
        );
        FilteredRow::new(
            "Harness",
            kit_settings::row("settings-row-Harness", "Harness", control, first),
        )
    }
}

/// The app's icon paths for the shared picker shell.
const PICKER_ICONS: PickerIcons = PickerIcons {
    check: "icons/icon-check.svg",
    chevron_down: "icons/icon-chevron-down.svg",
    trash: "icons/icon-trash.svg",
    refresh: "icons/icon-refresh.svg",
};

/// The compact settings-slot picker look shared by Model and Variant.
fn picker_spec(
    key: &'static str,
    trigger_label: &'static str,
    filter_placeholder: &'static str,
    provider_badge: bool,
    refresh: bool,
    refresh_label: &'static str,
) -> PickerSpec {
    PickerSpec {
        key,
        trigger_label,
        filter_placeholder,
        icons: PICKER_ICONS,
        trigger_icon: None,
        provider_badge,
        refresh,
        refresh_label,
        stop_trigger_mousedown: false,
        visible_rows: 10,
        selected_accent: false,
        // a settings slot floats: the list is taller than the card and must
        // cover the rows under it, not stretch the form around itself
        overlay: true,
        anchor: OverlayAnchor::Field,
        trigger_scale: TriggerScale::Compact,
        trigger_rounded_lg: false,
        trigger_min_h: None,
        panel_chrome: PanelChrome::Menus,
        trigger_id: None,
        panel_id: None,
        filter_selector: None,
        list_id: None,
    }
}

/// The Model picker: writes the pick into `field`, clears the variant (it
/// belongs to the old model), and lists only the selected harness's models.
fn model_picker(
    scope: &Entity<HarnessScope>,
    field: &Entity<InputState>,
    variant_field: &Entity<InputState>,
    store: &Entity<Store>,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) -> Entity<FilteredPicker> {
    let spec = picker_spec(
        "Model",
        "Model",
        "Filter models",
        true,
        true,
        "Refresh models",
    );
    let refresh_store = store.clone();
    let refresh_scope = scope.clone();
    // a pick lands through set_value, which emits no Change event: the
    // callback schedules the page's autosave commit itself
    let page = cx.entity();
    cx.new(|cx| {
        let data = {
            let scope = scope.clone();
            let field = field.clone();
            let store = store.clone();
            Box::new(move |filter: &str, window: &gpui::Window, cx: &gpui::App| {
                model_data(&scope, &field, &store, filter, window, cx)
            }) as Box<dyn Fn(&str, &gpui::Window, &gpui::App) -> PickerData>
        };
        let target = PickerTarget::Callback(Box::new({
            let field = field.clone();
            let variant_field = variant_field.clone();
            let page = page.clone();
            move |value, window, cx| {
                field.update(cx, |state, cx| state.set_value(value, window, cx));
                variant_field.update(cx, |state, cx| state.set_value("", window, cx));
                page.update(cx, |this, cx| this.save(cx));
            }
        }));
        let mut picker = FilteredPicker::new(spec, target, data, window, cx);
        picker.set_on_refresh(Box::new(move |cx| {
            let harness = refresh_scope.read(cx).harness.clone();
            refresh_store.update(cx, |store, cx| store.load_models_for(harness, true, cx));
        }));
        picker.observe_entity(store, cx);
        picker.observe_entity(field, cx);
        picker.observe_entity(scope, cx);
        picker
    })
}

/// The Variant picker: the selected model's variants (as reported by the
/// harness), written straight into the hidden variant field.
fn variant_picker(
    scope: &Entity<HarnessScope>,
    field: &Entity<InputState>,
    variant_field: &Entity<InputState>,
    store: &Entity<Store>,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) -> Entity<FilteredPicker> {
    let spec = picker_spec("Variant", "Variant", "Filter variants", false, false, "");
    // the pick lands through set_value (no Change event), so this picker
    // writes and schedules the page's autosave commit in one callback
    let page = cx.entity();
    cx.new(|cx| {
        let data = {
            let scope = scope.clone();
            let field = field.clone();
            let variant_field = variant_field.clone();
            let store = store.clone();
            Box::new(move |filter: &str, window: &gpui::Window, cx: &gpui::App| {
                variant_data(&scope, &field, &variant_field, &store, filter, window, cx)
            }) as Box<dyn Fn(&str, &gpui::Window, &gpui::App) -> PickerData>
        };
        let mut picker = FilteredPicker::new(
            spec,
            PickerTarget::Callback(Box::new({
                let variant_field = variant_field.clone();
                let page = page.clone();
                move |value, window, cx| {
                    variant_field.update(cx, |state, cx| state.set_value(value, window, cx));
                    page.update(cx, |this, cx| this.save(cx));
                }
            })),
            data,
            window,
            cx,
        );
        picker.observe_entity(store, cx);
        picker.observe_entity(field, cx);
        picker.observe_entity(variant_field, cx);
        picker.observe_entity(scope, cx);
        picker
    })
}

/// One render's worth of the harness's model catalog: the server-default
/// row, provider groups and the filtered, deduped models.
fn model_data(
    scope: &Entity<HarnessScope>,
    field: &Entity<InputState>,
    store: &Entity<Store>,
    filter: &str,
    _window: &gpui::Window,
    cx: &gpui::App,
) -> PickerData {
    let harness = scope.read(cx).harness.clone();
    let refreshing = store.read(cx).models_refresh_requested.as_deref() == Some(harness.as_str());
    let selected = field.read(cx).value().trim().to_string();
    let filter = filter.to_lowercase();
    let mut models: Vec<String> = store
        .read(cx)
        .catalog
        .models
        .iter()
        .filter(|entry| entry.harness == harness)
        .map(|entry| entry.key.clone())
        .filter(|model| {
            !model.is_empty()
                && !model.starts_with('(')
                && (filter.is_empty() || model.to_lowercase().contains(&filter))
        })
        .collect();
    // one lowercase allocation per model, not per comparison
    models.sort_by_cached_key(|model| (model_provider(model).to_lowercase(), model.to_lowercase()));
    models.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

    let mut rows = Vec::with_capacity(models.len() + 4);
    rows.push(PickerRow::Item(PickerItem {
        id: "model-row-default".into(),
        selector: "model-row-default".into(),
        value: String::new(),
        label: "Default".to_string(),
        selected: selected.is_empty(),
        muted: false,
        trailing_delete: None,
    }));
    if models.is_empty() {
        rows.push(PickerRow::Message {
            id: "model-message".into(),
            label: "No models for this harness. Start warp-agent-cli, then refresh.".to_string(),
        });
    } else {
        let mut last_provider = String::new();
        for model in models {
            let provider = model_provider(&model).to_string();
            if !provider.is_empty() && provider != last_provider {
                rows.push(PickerRow::Group {
                    id: format!("model-provider-{provider}"),
                    label: provider.to_uppercase(),
                    selector: None,
                });
                last_provider = provider;
            }
            rows.push(PickerRow::Item(PickerItem {
                id: format!("model-row-{model}"),
                selector: format!("model-row-{model}"),
                value: model.clone(),
                label: model_name(&model).to_string(),
                selected: model.eq_ignore_ascii_case(&selected),
                muted: false,
                trailing_delete: None,
            }));
        }
    }

    PickerData {
        body: PickerBody::Rows(rows),
        selected: Selection {
            badge: (!model_provider(&selected).is_empty())
                .then(|| model_provider(&selected).to_string()),
            label: if selected.is_empty() {
                "Default".to_string()
            } else {
                model_name(&selected).to_string()
            },
            value: selected,
        },
        footer: None,
        fonts: theme::active_tokens(),
        accent: theme::accent_ink(),
        show_tooltips: store
            .read(cx)
            .settings_with(|settings| settings.general.show_tooltips),
        refreshing,
    }
}

/// The selected model's variants for the current harness. An empty model
/// explains itself; a model without variants says so instead of showing an
/// empty list.
fn variant_data(
    scope: &Entity<HarnessScope>,
    field: &Entity<InputState>,
    variant_field: &Entity<InputState>,
    store: &Entity<Store>,
    filter: &str,
    _window: &gpui::Window,
    cx: &gpui::App,
) -> PickerData {
    let harness = scope.read(cx).harness.clone();
    let model = field.read(cx).value().trim().to_string();
    let selected = variant_field.read(cx).value().trim().to_string();
    let filter = filter.to_lowercase();
    let variants: Vec<String> = store
        .read(cx)
        .catalog
        .variants_for(&harness, &model)
        .into_iter()
        .filter(|variant| filter.is_empty() || variant.to_lowercase().contains(&filter))
        .collect();

    let mut rows = Vec::with_capacity(variants.len() + 2);
    rows.push(PickerRow::Item(PickerItem {
        id: "variant-row-default".into(),
        selector: "variant-row-default".into(),
        value: String::new(),
        label: "Default".to_string(),
        selected: selected.is_empty(),
        muted: false,
        trailing_delete: None,
    }));
    if model.is_empty() {
        rows.push(PickerRow::Message {
            id: "variant-message-pick-model".into(),
            label: "Pick a model to see its variants.".to_string(),
        });
    } else if variants.is_empty() {
        rows.push(PickerRow::Message {
            id: "variant-message-empty".into(),
            label: "This model reports no variants.".to_string(),
        });
    } else {
        for variant in variants {
            rows.push(PickerRow::Item(PickerItem {
                id: format!("variant-row-{variant}"),
                selector: format!("variant-row-{variant}"),
                value: variant.clone(),
                label: variant.clone(),
                selected: variant.eq_ignore_ascii_case(&selected),
                muted: false,
                trailing_delete: None,
            }));
        }
    }

    PickerData {
        body: PickerBody::Rows(rows),
        selected: Selection {
            badge: None,
            label: if selected.is_empty() {
                "Default".to_string()
            } else {
                selected.clone()
            },
            value: selected,
        },
        footer: None,
        fonts: theme::active_tokens(),
        accent: theme::accent_ink(),
        show_tooltips: store
            .read(cx)
            .settings_with(|settings| settings.general.show_tooltips),
        refreshing: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unrelated save (the branch prefix, tooltips, text size) must not
    /// kick a scan, an activity sweep, a model reload or an autostart rewrite.
    #[test]
    fn unrelated_saves_kick_nothing() {
        let before = AppSettings::default();
        let mut after = before.clone();
        after.repos.branch_name_prefix = "feat/".into();
        after.general.show_tooltips = false;
        after.repos.auto_tag_with_ai = true;
        assert_eq!(save_effects(&before, &after), SaveEffects::default());
    }

    #[test]
    fn each_setting_kicks_only_its_own_work() {
        let before = AppSettings::default();

        let mut scan = before.clone();
        scan.repos.repo_scan_folders = Some(vec!["/work".into()]);
        assert_eq!(
            save_effects(&before, &scan),
            SaveEffects {
                scan: true,
                ..SaveEffects::default()
            }
        );

        let mut github = before.clone();
        github.repos.github_executable = "gh-custom".into();
        assert_eq!(
            save_effects(&before, &github),
            SaveEffects {
                github: true,
                ..SaveEffects::default()
            }
        );

        let mut azure = before.clone();
        azure.repos.azure_devops_pat = "token".into();
        assert_eq!(
            save_effects(&before, &azure),
            SaveEffects {
                azure: true,
                ..SaveEffects::default()
            }
        );

        let mut models = before.clone();
        models.warp_agent.harness = "dsh".into();
        assert_eq!(
            save_effects(&before, &models),
            SaveEffects {
                models: true,
                ..SaveEffects::default()
            }
        );

        let mut boot = before.clone();
        boot.general.start_at_boot = true;
        assert_eq!(
            save_effects(&before, &boot),
            SaveEffects {
                autostart: true,
                ..SaveEffects::default()
            }
        );
    }

    /// The scan pattern and exclusion inputs are scan effects too; the old
    /// save path only watched the folder list.
    #[test]
    fn scan_inputs_rescan() {
        let before = AppSettings::default();
        let mut after = before.clone();
        after.repos.git_folder_pattern = "*.repo".into();
        after.repos.excluded_folders = Some(vec!["vendor".into()]);
        let effects = save_effects(&before, &after);
        assert!(effects.scan);
        assert!(!effects.github && !effects.azure && !effects.models && !effects.autostart);
    }

    /// An untouched folders area writes nothing over the live roots: the Add
    /// dialog (and Clone/Remove) persisted its root after this page was built.
    #[test]
    fn an_untouched_folders_area_keeps_roots_added_elsewhere() {
        let seed = vec!["/roots/a".to_string()];
        let live = vec!["/roots/a".to_string(), "/roots/added".to_string()];
        assert_eq!(merge_scan_folder_edits(&seed, &live, &seed), live);
    }

    /// A typed root joins the live list, and a seeded root deleted from the
    /// area still leaves it.
    #[test]
    fn folders_area_edits_apply_on_top_of_live_roots() {
        let seed = vec!["/roots/a".to_string()];
        let live = vec!["/roots/a".to_string(), "/roots/added".to_string()];
        let edited = vec!["/roots/a".to_string(), "/roots/typed".to_string()];
        assert_eq!(
            merge_scan_folder_edits(&seed, &live, &edited),
            vec![
                "/roots/a".to_string(),
                "/roots/added".to_string(),
                "/roots/typed".to_string()
            ]
        );

        let seed = vec!["/roots/a".to_string(), "/roots/b".to_string()];
        let live = vec![
            "/roots/a".to_string(),
            "/roots/b".to_string(),
            "/roots/added".to_string(),
        ];
        let edited = vec!["/roots/b".to_string()];
        assert_eq!(
            merge_scan_folder_edits(&seed, &live, &edited),
            vec!["/roots/b".to_string(), "/roots/added".to_string()]
        );
    }

    /// The area follows a root another surface added while it was untouched:
    /// this is the "the settings list is empty until I restart" report.
    #[test]
    fn an_untouched_folders_area_adopts_a_root_added_elsewhere() {
        let seed = vec!["/roots/a".to_string()];
        let live = vec!["/roots/a".to_string(), "/roots/added".to_string()];
        assert_eq!(
            scan_folders_to_adopt(&seed, &live, &seed, false),
            Some(live)
        );
    }

    /// Neither a caret in the area nor a half-typed line is overwritten, and
    /// an unchanged live list asks for no rewrite at all.
    #[test]
    fn the_folders_area_never_rewrites_text_under_the_user() {
        let seed = vec!["/roots/a".to_string()];
        let live = vec!["/roots/a".to_string(), "/roots/added".to_string()];
        // focused: the user owns the text even before it differs
        assert_eq!(scan_folders_to_adopt(&seed, &live, &seed, true), None);
        // edited but not yet saved: the typed line stays
        let edited = vec!["/roots/a".to_string(), "/roots/typed".to_string()];
        assert_eq!(scan_folders_to_adopt(&seed, &live, &edited, false), None);
        // nothing new to show
        assert_eq!(scan_folders_to_adopt(&seed, &seed, &seed, false), None);
    }

    /// A plugin row carries its name, version, required packages and the
    /// Store's blocked reason in the visible metadata line.
    #[test]
    fn a_plugin_row_shows_version_requires_and_the_blocked_reason() {
        use warp_station_core::plugin::{PluginActivation, PluginPackage};

        let package = PluginPackage {
            package_id: PackageId::plugin("focus-timer").expect("plugin id"),
            plugin_id: "focus-timer".into(),
            name: "Focus Timer".into(),
            description: String::new(),
            version: "1.2.3".into(),
            requires: vec![
                PackageId::parse("app:warp-pomodoro").expect("app requirement"),
                PackageId::parse("plugin:base").expect("plugin requirement"),
            ],
            package_dir: std::path::PathBuf::from("/tmp/plugins/focus-timer"),
            data_dir: std::path::PathBuf::from("/tmp/plugin-data/focus-timer"),
            executable: None,
            app_backed: false,
            window: false,
            error: None,
        };
        let view = InstalledPlugin {
            package,
            enabled: false,
            activation: PluginActivation::Blocked {
                reason: "requires missing package(s): app:missing".into(),
            },
        };
        let (label, desc) = plugin_row_text(&view);
        assert_eq!(label, "Focus Timer");
        assert!(desc.contains("Version 1.2.3"), "{desc}");
        assert!(
            desc.contains("Requires app:warp-pomodoro, plugin:base"),
            "{desc}"
        );
        assert!(
            desc.contains("requires missing package(s): app:missing"),
            "the Store's reason is part of the row: {desc}"
        );
    }
}
