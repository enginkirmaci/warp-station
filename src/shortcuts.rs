//! The shortcut sheet's content: every key Warp Station answers to, grouped
//! by the surface that owns it.
//!
//! The rows live here once. The launcher rows are generated from
//! [`crate::ui::launchers::launchers`] so the `Shift` letter a menu keycap
//! shows and the one the sheet prints can never disagree; the fixed rows are
//! pinned by the tests against the keys the handlers match.

use crate::ui::changes::{ChangesTarget, ChangesVerb};
use crate::ui::launchers;
use crate::ui::overview::RepoVerb;
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::settings::AppSettings;
use warpui_kit_core::actions::ActionSpec;
use warpui_kit_core::shortcuts::Group;

fn row(
    keys: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
) -> (gpui::SharedString, gpui::SharedString) {
    (keys.into(), label.into())
}

/// The sheet rows a verb table contributes: each `ActionSpec` that names a
/// chord prints that chord with the verb's label. A verb with no chord has no
/// sheet row, so the sheet can never print a key the handlers do not bind.
fn spec_rows(
    specs: impl IntoIterator<Item = ActionSpec>,
) -> Vec<(gpui::SharedString, gpui::SharedString)> {
    specs
        .into_iter()
        .filter_map(|spec| spec.shortcut_row())
        .collect()
}

/// What the sheet describes before a repository is selected: the launchers
/// that need no repository state, and no solution path.
fn placeholder_repo() -> RepoEntry {
    RepoEntry {
        name: String::new(),
        folder_path: std::path::PathBuf::new(),
        solution_path: None,
        tags: Vec::new(),
        git_branch_name: None,
        git_modified_count: 0,
        git_to_push_count: 0,
        git_to_pull_count: 0,
        git_last_commit_at: None,
        git_last_fetch_at: None,
        git_has_remote: false,
        git_branch_published: false,
        git_status_loaded: false,
        git_worktree_count: 0,
        github_pr_count: 0,
        github_issue_count: 0,
        azure_pull_count: 0,
        github_web_url: None,
        azure_work_item_count: 0,
    }
}

/// The whole sheet for this settings/repository pair. A repository is
/// optional: the dialog opens from any section, and a placeholder keeps the
/// launcher chords listed before a row is picked.
pub fn groups(settings: &AppSettings, repo: Option<&RepoEntry>) -> Vec<Group> {
    let window = Group::new(
        "Window",
        vec![
            row("Ctrl K", "Focus the search field"),
            row("Ctrl P", "Open the command palette"),
            row("↑ / ↓", "Walk the search results"),
            row("Enter", "Open the highlighted search result"),
            row("Ctrl Enter", "Open a repository hit in its own tab"),
            row("? / Ctrl /", "Show this shortcut sheet"),
            row("Ctrl \\", "Show or hide the repository list"),
            row(
                "Esc",
                "Close the topmost layer, then leave the section, then clear the search",
            ),
            row("Ctrl Shift V", "Copy the stored Clipboard Password"),
            row("Ctrl C", "Copy the selected read-only text"),
        ],
    );
    let tabs = Group::new(
        "Repository tabs",
        vec![
            row(
                "Ctrl T / Ctrl Enter",
                "Open the selected repository in a tab",
            ),
            row("Ctrl W", "Close the active tab"),
            row("Ctrl Tab", "Next tab"),
            row("Ctrl Shift Tab", "Previous tab"),
            row("Ctrl 1…9", "Jump to a tab"),
        ],
    );
    let lists = Group::new(
        "Lists (any focused list)",
        vec![
            row("↑ / ↓", "Move the cursor"),
            row("Home / End", "First / last row"),
            row("PageUp / PageDown", "Move a page"),
            row("← / →", "Focus the list on the left / right"),
            row("Tab / Shift Tab", "Same, when a list is on that side"),
        ],
    );
    let merge = Group::new(
        "Merge editor",
        vec![
            row("Alt ↑ / Alt ↓", "Previous / next conflict"),
            row("Alt B", "Show or hide the base column"),
            row("Stage", "Stage the resolved file"),
            row(
                "Complete / Abort",
                "Finish the operation, or throw it away (abort confirms)",
            ),
        ],
    );
    // The rail's verbs are the source: their chords and labels are the same
    // ActionSpec rows the row menus and the palette read.
    let mut repository_rows = spec_rows([
        RepoVerb::OpenInTab.spec(),
        RepoVerb::Favorite(false).spec(),
        RepoVerb::Archive(false).spec(),
        RepoVerb::OpenChanges.spec(),
    ]);
    // The launcher rows are the same list the menu draws. Before a repository
    // is picked the sheet still describes the chords, using a placeholder with
    // no solution (Visual Studio needs one, so it stays out).
    let sheet_repo = repo.cloned().unwrap_or_else(placeholder_repo);
    for launcher in launchers::launchers(settings, &sheet_repo) {
        repository_rows.push(row(
            format!("Shift {}", launcher.key),
            launcher.label.to_string(),
        ));
    }
    let repositories = Group::new("Repositories", repository_rows);
    // The row verbs come from the Changes table (Space and O); the commit
    // chord and the chordless diff find are added around them.
    let sheet_file = ChangesTarget::file("", false);
    let mut change_rows = vec![row(
        "Ctrl Enter",
        "Commit the staged changes, from the message box",
    )];
    change_rows.extend(spec_rows([
        ChangesVerb::ToggleStage.spec(&sheet_file),
        ChangesVerb::OpenInEditor.spec(&sheet_file),
    ]));
    // the diff's find has no chord: a magnifier in its head bar is the only
    // way in, so the sheet is where it is discoverable at all
    change_rows.push(row(
        "Find in diff",
        "The magnifier in the diff head bar · Enter next, Shift Enter previous",
    ));
    let changes = Group::new("Changes", change_rows);
    // The History tab's own keys: the list is a different workspace from the
    // file list above it, and its filter is the one verb the tab adds.
    let history = Group::new(
        "History",
        vec![
            row("/", "Filter the loaded commits"),
            row("Esc", "Clear the filter, then return the keys to the list"),
        ],
    );
    vec![window, tabs, lists, merge, repositories, changes, history]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;

    fn repo() -> RepoEntry {
        RepoEntry {
            name: "alpha".into(),
            folder_path: PathBuf::from("/probe/alpha"),
            solution_path: None,
            tags: Vec::new(),
            git_branch_name: None,
            git_modified_count: 0,
            git_to_push_count: 0,
            git_to_pull_count: 0,
            git_last_commit_at: None,
            git_last_fetch_at: None,
            git_has_remote: true,
            git_branch_published: true,
            git_status_loaded: true,
            git_worktree_count: 0,
            github_pr_count: 0,
            github_issue_count: 0,
            azure_pull_count: 0,
            github_web_url: None,
            azure_work_item_count: 0,
        }
    }

    fn all_enabled() -> AppSettings {
        let mut settings = AppSettings::default();
        settings.repos.enable_vscode = true;
        settings.repos.enable_terminal = true;
        settings.opencode.enable_opencode = true;
        settings.deepseek.enable_deepseek = true;
        settings.warp_agent.enable_warp_agent = true;
        settings.warp_notes.enable_warp_notes = true;
        settings
    }

    fn keys(groups: &[Group], title: &str) -> Vec<String> {
        groups
            .iter()
            .find(|group| group.title.as_ref() == title)
            .map(|group| {
                group
                    .rows
                    .iter()
                    .map(|(keys, _)| keys.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn every_launcher_is_listed_with_its_shift_key() {
        let groups = groups(&all_enabled(), Some(&repo()));
        let repositories = keys(&groups, "Repositories");
        let launchers = launchers::launchers(&all_enabled(), &repo());
        for launcher in &launchers {
            assert!(
                repositories
                    .iter()
                    .any(|key| key == &format!("Shift {}", launcher.key)),
                "{} is listed",
                launcher.label
            );
        }
        assert_eq!(repositories.len(), 4 + launchers.len());
    }

    #[test]
    fn the_fixed_repository_keys_are_listed() {
        let repositories = keys(&groups(&all_enabled(), Some(&repo())), "Repositories");
        for key in ["Enter", "Alt F", "Alt A", "Alt C"] {
            assert!(repositories.iter().any(|row| row == key), "{key}");
        }
    }

    /// The merge editor's two ending verbs are on the sheet: they are the only
    /// way out of a stopped operation and have no chord of their own.
    #[test]
    fn the_merge_editor_lists_both_ending_verbs() {
        let merge = keys(&groups(&all_enabled(), Some(&repo())), "Merge editor");
        for key in ["Alt ↑ / Alt ↓", "Alt B", "Stage", "Complete / Abort"] {
            assert!(merge.iter().any(|row| row == key), "{key}");
        }
    }

    /// Every verb table row that names a chord is on the sheet with that
    /// chord and label: the sheet is generated from the same `ActionSpec`
    /// rows the menus read, so a chord cannot exist in a menu and be missing
    /// here. The object tables today bind no chords, so these are complete.
    #[test]
    fn every_chord_bearing_table_row_appears_on_the_sheet() {
        let groups = groups(&all_enabled(), Some(&repo()));
        let file = ChangesTarget::file("src/lib.rs", false);
        let specs = [
            RepoVerb::OpenInTab.spec(),
            RepoVerb::Favorite(false).spec(),
            RepoVerb::Archive(false).spec(),
            RepoVerb::OpenChanges.spec(),
            ChangesVerb::ToggleStage.spec(&file),
            ChangesVerb::OpenInEditor.spec(&file),
        ];
        for spec in specs {
            let (keys, label) = spec.shortcut_row().expect("the table row names a chord");
            let found = groups
                .iter()
                .flat_map(|group| group.rows.iter())
                .any(|(k, l)| *k == keys && *l == label);
            assert!(
                found,
                "{keys} ({label}) is on the sheet: {:?}",
                groups
                    .iter()
                    .map(|g| (g.title.to_string(), g.rows.len()))
                    .collect::<Vec<_>>()
            );
        }
    }

    /// The diff pane's find has no chord, so the sheet is the only place a
    /// reader can learn it exists; the row must stay in the Changes group.
    #[test]
    fn the_changes_group_lists_the_diff_find() {
        let changes = keys(&groups(&all_enabled(), Some(&repo())), "Changes");
        assert!(
            changes.iter().any(|key| key == "Find in diff"),
            "{changes:?}"
        );
    }

    #[test]
    fn no_group_repeats_a_key() {
        let groups = groups(&all_enabled(), Some(&repo()));
        for group in &groups {
            let mut seen = HashSet::new();
            for (keys, _) in &group.rows {
                assert!(
                    seen.insert(keys.to_string()),
                    "{} repeats {keys}",
                    group.title
                );
            }
        }
    }

    #[test]
    fn without_a_repository_the_chords_are_still_listed() {
        let groups = groups(&all_enabled(), None);
        let repositories = keys(&groups, "Repositories");
        assert!(
            repositories.iter().any(|key| key == "Shift C"),
            "VS Code is described before a row is picked"
        );
        assert!(
            !repositories.iter().any(|key| key == "Shift V"),
            "Visual Studio needs a solution, so it stays out"
        );
    }
}
