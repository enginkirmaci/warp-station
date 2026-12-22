//! Diff-header features shared by the pull-request previews and the
//! repository diff views: the tree/flat switch, copy-path and open-in-editor
//! buttons, hunk/line counts, and the find session.
//!
//! The previews keep their own patch sources (GitHub file rows, Azure files,
//! compare previews), so they cannot use the whole ChangesView pane. They can
//! still draw the same controls and search the same parsed document shape.

use crate::store::Store;
use crate::theme;
use crate::ui::diff_controls;
use crate::ui::{A11y, icon, with_tooltip};
use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, Focusable as _, Window, div, px};
use gpui_kit::component::input::InputState;
use warpui_kit_diff::{DiffDocument, DiffScrollHandles};

/// A patch's identity for the find session: its length and a 64-bit hash.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PatchId {
    len: usize,
    hash: u64,
}

impl PatchId {
    fn of(patch: &str) -> Self {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        patch.hash(&mut hasher);
        Self {
            len: patch.len(),
            hash: hasher.finish(),
        }
    }
}

fn same_document(
    left: Option<&std::rc::Rc<DiffDocument>>,
    right: Option<&std::rc::Rc<DiffDocument>>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => std::rc::Rc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}

struct DocumentCache {
    key: String,
    patch: PatchId,
    split: bool,
    document: std::rc::Rc<DiffDocument>,
}

struct FindCache {
    document: Option<std::rc::Rc<DiffDocument>>,
    split: bool,
    rows: std::rc::Rc<Vec<String>>,
    query: String,
    matches: std::rc::Rc<Vec<usize>>,
}

/// What one render needs from a [`DiffFind`]: the live term, the match state
/// for the counter and the parsed document the head's counts read.
pub struct DiffFindRender {
    pub query: String,
    pub count: usize,
    pub cursor: usize,
    pub document: Option<std::rc::Rc<DiffDocument>>,
}

/// The previews' find session. It reads the field each render, parses a patch
/// at most once per (key, layout, patch fingerprint), and caches the rows and
/// matches like the ChangesView find does.
pub struct DiffFind {
    field: Entity<InputState>,
    open: std::cell::Cell<bool>,
    last_query: std::cell::RefCell<String>,
    document: std::cell::RefCell<Option<DocumentCache>>,
    find: std::cell::RefCell<Option<FindCache>>,
    cursor: std::cell::Cell<usize>,
    reveal: std::cell::Cell<bool>,
    count: std::cell::Cell<usize>,
}

/// The inputs one [`DiffFind::prepare`] call reads.
pub struct FindInput<'a> {
    pub key: &'a str,
    pub patch: Option<&'a str>,
    pub split: bool,
    pub wrap: bool,
    pub handles: &'a DiffScrollHandles,
}

impl DiffFind {
    pub fn new(field: Entity<InputState>) -> Self {
        Self {
            field,
            open: std::cell::Cell::new(false),
            last_query: std::cell::RefCell::new(String::new()),
            document: std::cell::RefCell::new(None),
            find: std::cell::RefCell::new(None),
            cursor: std::cell::Cell::new(0),
            reveal: std::cell::Cell::new(false),
            count: std::cell::Cell::new(0),
        }
    }

    pub fn field(&self) -> &Entity<InputState> {
        &self.field
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    pub fn open(&self, window: &mut Window, cx: &mut App) {
        self.open.set(true);
        self.field.update(cx, |field, cx| field.focus(window, cx));
    }

    pub fn close(&self, window: &mut Window, cx: &mut App) {
        self.open.set(false);
        self.last_query.borrow_mut().clear();
        *self.find.borrow_mut() = None;
        self.cursor.set(0);
        self.reveal.set(false);
        self.count.set(0);
        self.field
            .update(cx, |field, cx| field.set_value("", window, cx));
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.field.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn step(&self, delta: i32) {
        let count = self.count.get();
        if count == 0 {
            return;
        }
        let current = self.cursor.get().min(count - 1) as i32;
        let next = (current + delta).rem_euclid(count as i32) as usize;
        self.cursor.set(next);
        self.reveal.set(true);
    }

    fn document_for(
        &self,
        key: &str,
        patch: Option<&str>,
        split: bool,
    ) -> Option<std::rc::Rc<DiffDocument>> {
        let patch = patch.filter(|patch| !patch.is_empty())?;
        let id = PatchId::of(patch);
        {
            let cache = self.document.borrow();
            if let Some(cached) = cache.as_ref()
                && cached.key == key
                && cached.patch == id
                && cached.split == split
            {
                return Some(cached.document.clone());
            }
        }
        let document = std::rc::Rc::new(DiffDocument::parse(patch));
        *self.document.borrow_mut() = Some(DocumentCache {
            key: key.to_string(),
            patch: id,
            split,
            document: document.clone(),
        });
        Some(document)
    }

    fn matches_for(
        &self,
        document: Option<&std::rc::Rc<DiffDocument>>,
        split: bool,
        query: &str,
    ) -> std::rc::Rc<Vec<usize>> {
        let mut cache = self.find.borrow_mut();
        if let Some(cached) = cache.as_mut()
            && cached.split == split
            && same_document(cached.document.as_ref(), document)
        {
            if cached.query == query {
                return cached.matches.clone();
            }
            let rows = cached.rows.clone();
            let matches = std::rc::Rc::new(diff_controls::find_matches(&rows, query));
            cached.query = query.to_string();
            cached.matches = matches.clone();
            return matches;
        }
        let rows = std::rc::Rc::new(
            document
                .map(|document| diff_controls::find_rows(document, split))
                .unwrap_or_default(),
        );
        let matches = std::rc::Rc::new(diff_controls::find_matches(&rows, query));
        *cache = Some(FindCache {
            document: document.cloned(),
            split,
            rows,
            query: query.to_string(),
            matches: matches.clone(),
        });
        matches
    }

    pub fn prepare(&self, cx: &App, input: FindInput<'_>) -> DiffFindRender {
        let query = self.field.read(cx).value().to_string();
        let query_changed = {
            let mut last = self.last_query.borrow_mut();
            if *last == query {
                false
            } else {
                *last = query.clone();
                true
            }
        };
        if query_changed {
            self.cursor.set(0);
            self.reveal.set(true);
        }
        let previous_document = self
            .find
            .borrow()
            .as_ref()
            .and_then(|cached| cached.document.clone());
        let document = self.document_for(input.key, input.patch, input.split);
        if !same_document(previous_document.as_ref(), document.as_ref()) && !query.is_empty() {
            self.cursor.set(0);
            self.reveal.set(true);
        }
        let effective_split = input.split
            && document
                .as_deref()
                .is_some_and(|document| document.split_file().is_some());
        let matches = if query.is_empty() {
            *self.find.borrow_mut() = None;
            self.count.set(0);
            None
        } else {
            Some(self.matches_for(document.as_ref(), effective_split, &query))
        };
        let count = matches.as_ref().map_or(0, |matches| matches.len());
        let cursor = if count == 0 {
            0
        } else {
            self.cursor.get().min(count - 1)
        };
        self.cursor.set(cursor);
        self.count.set(count);
        if self.reveal.replace(false)
            && let Some(row) = matches.as_ref().and_then(|matches| matches.get(cursor))
        {
            diff_controls::reveal_row(
                input.handles,
                input.wrap,
                *row,
                px(theme::font_mono_meta() * diff_controls::ROW_SCALE),
            );
        }
        DiffFindRender {
            query,
            count,
            cursor,
            document,
        }
    }
}

/// The head's hunk and line counts, read from the same parsed document the
/// find and body use. A truncated patch has no honest totals, so it states
/// none.
#[derive(Clone, Copy)]
pub struct DiffCounts {
    pub added: u32,
    pub removed: u32,
    pub hunks: usize,
}

impl DiffCounts {
    pub fn from_document(document: Option<&DiffDocument>) -> Option<Self> {
        let document = document.filter(|document| !document.truncated)?;
        let hunks = document
            .files
            .iter()
            .map(|file| file.hunks.len())
            .sum::<usize>();
        let (added, removed) = document
            .files
            .iter()
            .fold((0u32, 0u32), |(added, removed), file| {
                (added + file.added, removed + file.removed)
            });
        Some(Self {
            added,
            removed,
            hunks,
        })
    }
}

/// The counts beside a diff path. The selectors match the repository diff
/// header so the probes and the reader see one vocabulary everywhere.
pub fn counts_element(counts: Option<DiffCounts>) -> AnyElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .text_color(theme::text_muted())
        .children(counts.map(|counts| {
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .text_color(theme::text_muted())
                .children((counts.hunks > 0).then(|| {
                    div()
                        .debug_selector(|| "diff-hunks".to_string())
                        .child(if counts.hunks == 1 {
                            "1 hunk".to_string()
                        } else {
                            format!("{} hunks", counts.hunks)
                        })
                }))
                .children((counts.added > 0).then(|| {
                    div()
                        .debug_selector(|| "diff-added".to_string())
                        .text_color(theme::SUCCESS_BRIGHT)
                        .child(format!("+{}", counts.added))
                }))
                .children((counts.removed > 0).then(|| {
                    div()
                        .debug_selector(|| "diff-removed".to_string())
                        .text_color(theme::DANGER)
                        .child(format!("−{}", counts.removed))
                }))
        }))
        .into_any_element()
}

/// The path copy button, shared by every diff head.
pub fn copy_path_button(path: &str, store: Entity<Store>) -> AnyElement {
    let path = path.to_string();
    div()
        .id("diff-copy-path")
        .debug_selector(|| "diff-copy-path".into())
        .a11y_button("Copy file path")
        .cursor_pointer()
        .rounded_md()
        .p(px(5.))
        .flex()
        .items_center()
        .hover(|d| d.bg(theme::raised()))
        .on_click(move |_, _, cx: &mut App| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone()));
            store.update(cx, |store, cx| {
                store.notify_success("Path copied");
                cx.notify();
            });
        })
        .child(icon(
            "icons/icon-copy.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .into_any_element()
}

/// The absolute worktree path for a PR/compare file, when that file exists
/// locally. A remote-only path has no editor target and keeps no button.
pub fn editor_target(folder: &str, path: &str) -> Option<String> {
    if folder.is_empty() || path.is_empty() {
        return None;
    }
    let target = std::path::Path::new(folder).join(path);
    target
        .is_file()
        .then(|| target.to_string_lossy().to_string())
}

/// The diff head's way into the local editor for a file that exists in the
/// selected worktree. The target is absolute, never the repo-relative path.
pub fn open_editor_button(file: String, store: Entity<Store>, show_tooltips: bool) -> AnyElement {
    let button = div()
        .id("diff-open-editor")
        .debug_selector(|| "diff-open-editor".into())
        .a11y_button("Open in editor")
        .cursor_pointer()
        .rounded_md()
        .p(px(5.))
        .flex()
        .items_center()
        .hover(|d| d.bg(theme::raised()))
        .on_click(move |_, _, cx: &mut App| {
            let plan = store.read(cx).settings_with(|settings| {
                warp_station_core::terminal::plan_code_open(
                    &file,
                    1,
                    &settings.repos.vscode_executable,
                    &settings.repos.vscode_profile,
                )
            });
            if let Err(err) = warp_station_core::terminal::open_code_plan(&plan) {
                store.update(cx, |store, cx| {
                    store.notify_error(format!("open failed: {err}"));
                    cx.notify();
                });
            }
        })
        .child(icon(
            "icons/icon-code.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ));
    with_tooltip(button, show_tooltips, "Open in editor").into_any_element()
}

/// The shared tree/flat view switch. It persists the app-wide choice and
/// hands the next value to the owning view for its local mirror and repaint.
pub fn tree_toggle(
    tree: bool,
    store: Entity<Store>,
    on_pick: impl Fn(bool, &mut App) + 'static,
    show_tooltips: bool,
) -> AnyElement {
    let button = div()
        .id("files-tree-toggle")
        .debug_selector(|| "files-tree-toggle".into())
        .a11y_toggle("Tree view", tree)
        .cursor_pointer()
        .rounded_md()
        .p(px(5.))
        .flex()
        .items_center()
        .when(tree, |d| d.bg(theme::raised()))
        .hover(|d| d.bg(theme::raised()))
        .on_click(move |_, _, cx| {
            let next = !tree;
            store.update(cx, |store, _| store.set_tree_view(next));
            on_pick(next, cx);
        })
        .child(icon(
            if tree {
                "icons/icon-folder.svg"
            } else {
                "icons/icon-list-bullet.svg"
            },
            px(theme::icon_small()),
            if tree {
                theme::text()
            } else {
                theme::text_muted()
            },
        ));
    with_tooltip(button, show_tooltips, "Tree view").into_any_element()
}

/// The magnifier that opens the find band. The view owns the field's focus and
/// the band; this only draws the head button.
pub fn find_button(
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    show_tooltips: bool,
) -> AnyElement {
    let button = div()
        .id("diff-find")
        .debug_selector(|| "diff-find".into())
        .a11y_button("Find in diff")
        .cursor_pointer()
        .flex_shrink_0()
        .size(px(26.))
        .rounded_md()
        .flex()
        .items_center()
        .justify_center()
        .hover(|s| s.bg(theme::raised()))
        .on_click(on_click)
        .child(icon(
            "icons/icon-search.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ));
    with_tooltip(button, show_tooltips, "Find in diff").into_any_element()
}

/// The find band's shared inputs: the live session, this frame's match state
/// and the view's render context.
pub struct FindBand<'a> {
    pub find: &'a DiffFind,
    pub render: &'a DiffFindRender,
    pub window: &'a Window,
    pub cx: &'a App,
    pub show_tooltips: bool,
}

type FindClear = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;
type FindStep = Box<dyn Fn(i32, &gpui::ClickEvent, &mut Window, &mut App)>;
type FindEnter = Box<dyn Fn(bool, &mut Window, &mut App)>;

/// The three actions the find field reports: clear, step a match and submit.
pub struct FindCallbacks {
    pub on_clear: FindClear,
    pub on_step: FindStep,
    pub on_enter: FindEnter,
}

/// The band under a diff head, showing the field, its counter and the two
/// step buttons. It stays visible while the pane is searched, like the
/// repository diff's find band.
pub fn find_band(band: FindBand<'_>, callbacks: FindCallbacks) -> AnyElement {
    div()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .bg(theme::panel())
        .border_b_1()
        .border_color(theme::hairline())
        .font_family(theme::code_font())
        .text_size(px(theme::font_mono_meta()))
        .text_color(theme::text())
        .child(diff_controls::find_bar(
            band.find.field(),
            diff_controls::FindState {
                query: &band.render.query,
                count: band.render.count,
                cursor: band.render.cursor,
            },
            band.window,
            band.cx,
            band.show_tooltips,
            callbacks.on_clear,
            callbacks.on_step,
            callbacks.on_enter,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::editor_target;

    #[test]
    fn editor_target_requires_an_existing_local_file() {
        let folder = std::env::temp_dir().join(format!(
            "warp-station-diff-editor-target-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("src")).expect("scratch folder");
        let folder_text = folder.to_string_lossy().to_string();

        assert!(
            editor_target(&folder_text, "src/a.rs").is_none(),
            "a missing worktree file has no editor target"
        );

        std::fs::write(folder.join("src/a.rs"), "fn a() {}\n").expect("scratch file");
        let target = editor_target(&folder_text, "src/a.rs").expect("existing file has a target");
        assert_eq!(
            std::path::PathBuf::from(target),
            folder.join("src/a.rs"),
            "the target is the absolute worktree path"
        );
        assert!(editor_target(&folder_text, "src/missing.rs").is_none());

        let _ = std::fs::remove_dir_all(&folder);
    }
}
