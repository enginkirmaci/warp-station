//! The settings store: a versioned snake_case `settings.json` and the
//! single-owner service that persists the whole graph atomically.

use crate::paths::AppPaths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use warpui_kit_platform::config::Store;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub struct AppSettings {
    /// The retired NuGet Local activation/settings section. Only an input for
    /// a settings file that already carries it: the native `nuget-local`
    /// plugin owns the watch settings now, and a clean file does not gain it
    /// again on save. The tool plugin's first activation seeds its own store
    /// from this section and clears the consumed data fields here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nuget_local: Option<NugetLocalSettings>,
    #[serde(default)]
    pub repos: ReposSettings,
    /// The retired Clipboard Password section, kept only as a seeding input
    /// for the native `clipboard-password` plugin (and its legacy activation
    /// switch). Absent on a clean file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard_password: Option<ClipboardPasswordSettings>,
    /// The retired SnapIt section, kept only as a seeding input for the
    /// native `snapit` plugin. Absent on a clean file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapit: Option<SnapitSettings>,
    /// The retired Keep Awake section, kept only as a seeding input for the
    /// native `keep-awake` plugin. Absent on a clean file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_awake: Option<KeepAwakeSettings>,
    #[serde(default)]
    pub opencode: OpencodeSettings,
    #[serde(default)]
    pub deepseek: DeepseekSettings,
    #[serde(default)]
    pub warp_agent: WarpAgentSettings,
    #[serde(default)]
    pub warp_notes: WarpNotesSettings,
    /// The retired V1 Pomodoro activation section. It is only kept as an
    /// input for an existing settings file that already carries it; a clean
    /// file does not gain it again on save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pomodoro: Option<PomodoroSettings>,
    #[serde(default)]
    pub plugins: PluginsSettings,
    #[serde(default)]
    pub general: GeneralSettings,
    #[serde(default)]
    pub changes: ChangesSettings,
    #[serde(default)]
    pub files: FilesSettings,
    #[serde(default)]
    pub workflow: WorkflowSettings,
    #[serde(default)]
    pub notifications: NotificationsSettings,
    #[serde(default)]
    pub palette: PaletteSettings,
    #[serde(default)]
    pub layout: LayoutSettings,
}

/// The columns the user dragged, keyed by the column's own name and measured
/// in layout pixels. Additive and absence-tolerant: a missing section or key
/// reads the design's width, and a value outside the column's bounds is
/// clamped where it is read, never trusted.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case", default)]
pub struct LayoutSettings {
    /// List column widths keyed `work_list`, `files_rail`, `commits_list`,
    /// `commit_files`, `changes_files`, `history_list` or `commit_rail`. The
    /// page list (Summaries, Settings, Tools, About, the merge editor) keeps
    /// its older home in `repos.list_width`.
    pub pane_widths: BTreeMap<String, f32>,
}

/// The push → pull request → pipeline path. `auto_advance` is the master: with
/// it off the same steps are still offered as buttons, they just never move the
/// screen on their own. The two step switches are true by default so flipping
/// the master on does what its label says without a second visit here.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", default)]
pub struct WorkflowSettings {
    /// After a push or publish, open the Create pull request step; after a
    /// merge, open the Pipelines watch. Never creates or merges anything.
    pub auto_advance: bool,
    /// The post-push half of `auto_advance`.
    pub open_pull_request_after_push: bool,
    /// The post-merge half of `auto_advance`.
    pub open_pipelines_after_merge: bool,
    /// Keep polling the run the user is watching after the Pipelines tab is
    /// left, so the run-end toast finds them on another tab. This starts no
    /// poll of its own; it only continues one that is already armed.
    pub watch_in_background: bool,
    /// Follow every run the merge starts on the target branch, not only the
    /// newest. The gate settles into one "N of M passed" toast.
    pub watch_all_runs_on_branch: bool,
}

impl Default for WorkflowSettings {
    fn default() -> Self {
        Self {
            auto_advance: false,
            open_pull_request_after_push: true,
            open_pipelines_after_merge: true,
            watch_in_background: true,
            watch_all_runs_on_branch: false,
        }
    }
}

/// What a desktop notification may interrupt the desktop with. The section is
/// additive: absence reads as every default, mirroring toasts while Warp
/// Station is unfocused, with errors, action confirmations and pipeline
/// results allowed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", default)]
pub struct NotificationsSettings {
    /// The master switch: off silences the desktop channel entirely (the
    /// in-app toasts are unaffected).
    pub enabled: bool,
    /// Only copy the toasts to the desktop while no Warp Station window has
    /// focus — anything on screen is already visible in its own toast.
    pub only_when_unfocused: bool,
    /// Mirrors error toasts ("Commit failed for alpha: …").
    pub errors: bool,
    /// Mirrors confirmation toasts: merges, commits, agent handoffs,
    /// generation drafts, password copies.
    pub action_confirmations: bool,
    /// Mirrors a watched pipeline's end: passed, failed or skipped.
    pub pipelines: bool,
}

impl Default for NotificationsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            only_when_unfocused: true,
            errors: true,
            action_confirmations: true,
            pipelines: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct NugetLocalSettings {
    pub enable_nuget: bool,
    pub watch_folder: Option<String>,
    pub nuget_package_filter: String,
    pub file_copy_delay_ms: u32,
    pub count_reset_interval_seconds: u32,
}

impl Default for NugetLocalSettings {
    fn default() -> Self {
        Self {
            enable_nuget: true,
            watch_folder: None,
            nuget_package_filter: "*.nupkg".into(),
            file_copy_delay_ms: 2000,
            count_reset_interval_seconds: 60,
        }
    }
}

/// The Repositories tab's list toggle, persisted across restarts. `Auto`
/// keeps the compact default (open, except a wide detail tab on a compact
/// window closes it on its own); `Shown`/`Hidden` are the user's own choice
/// and override that default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoListState {
    #[default]
    Auto,
    Shown,
    Hidden,
}

// a hand-edited or newer value must not invalidate the whole settings file
impl<'de> Deserialize<'de> for RepoListState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "shown" => Self::Shown,
            "hidden" => Self::Hidden,
            _ => Self::Auto,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct ReposSettings {
    pub repo_scan_folders: Option<Vec<String>>,
    /// User tags keyed by repo folder. The cache never carries them, so a
    /// deleted cache cannot lose a favorite or an archived marker.
    #[serde(default)]
    pub repo_tags: BTreeMap<String, Vec<String>>,
    pub git_folder_pattern: String,
    pub solution_file_pattern: String,
    pub platform_folder_name: String,
    pub vscode_executable: String,
    pub vscode_profile: String,
    pub terminal_executable: String,
    pub ide_executable: String,
    pub opencode_executable: String,
    pub deepseek_executable: String,
    pub enable_terminal: bool,
    pub enable_vscode: bool,
    pub enable_visual_studio: bool,
    pub enable_github: bool,
    pub github_executable: String,
    pub enable_azure_devops: bool,
    pub azure_devops_pat: String,
    pub azure_devops_url: String,
    pub excluded_folders: Option<Vec<String>>,
    pub sort_mode: RepoSortMode,
    /// None = the mode's own default (Name ascending, the rest best-first).
    /// Files written before the field existed leave it absent, so absence
    /// stays meaningful.
    pub sort_ascending: Option<bool>,
    /// Collapsible folder groups in the repos table; None/false = the flat
    /// list. Absence-meaningful like sort_ascending.
    pub group_repos_by_root: Option<bool>,
    /// Folder levels above each repo the group headers count from (1 = the
    /// folder containing it, 2 = its parent); None = 1.
    /// Absence-meaningful like sort_ascending.
    pub group_root_depth: Option<u8>,
    /// Rescan the list when the app's window regains focus; absent reads as
    /// on, the requested default.
    pub auto_refresh_on_focus: bool,
    /// Tag newly added repositories with AI-extracted README tags. Off by
    /// default: the switch is the cost gate, not the folder/language tags,
    /// which the scan derives when the repository is added. Existing
    /// repositories are never re-tagged by a scan. Absence-meaningful like
    /// sort_ascending: a file written before the switch existed reads as off.
    pub auto_tag_with_ai: bool,
    /// Minutes between automatic scans while the window is focused; None = 0
    /// = off. Absence-meaningful like sort_ascending.
    pub auto_refresh_minutes: Option<u32>,
    /// Largest side (or result) a merge editor opens as a text merge; a
    /// bigger file stays a whole-file conflict. 2048 KiB by default.
    pub merge_max_kb: u32,
    /// Collapsed group keys (folder paths, or "other"); None = all
    /// expanded. Absence-meaningful like sort_ascending.
    pub collapsed_groups: Option<Vec<String>>,
    /// Cross-repo ripgrep search in the titlebar popup; None = enabled —
    /// the absence-tolerant opt-out, like sort_ascending.
    pub enable_code_search: Option<bool>,
    /// The ripgrep binary the code search runs through; None = "rg".
    pub code_search_executable: Option<String>,
    pub max_scan_depth: i32,
    pub branch_name_prefix: String,
    /// The Issues tab's sort: "updated", "newest", "oldest" or "comments"; None
    /// = updated.
    pub issue_sort: Option<String>,
    /// The repository tabs, left to right: folder paths. None = no tabs.
    pub repo_tabs: Option<Vec<String>>,
    /// The list pane's width in layout pixels; None = the shell's default.
    pub list_width: Option<f32>,
    /// The Repositories tab's list choice: `auto` keeps the compact default,
    /// `shown`/`hidden` are the user's own toggle and outlive a restart.
    /// An unknown or absent value reads `auto`.
    pub home_list: RepoListState,
    /// Whether the list was left open in a repo tab; the toggle persists it
    /// so a restart restores the same pane.
    pub list_in_tab: bool,
    /// The toolbar's Archive toggle; None = off. Absence-meaningful like
    /// sort_ascending.
    pub show_archived: Option<bool>,
    /// The repo row the list last showed; None = the first row stands in.
    pub selected_repo: Option<String>,
    /// The strip's on-screen tab (a repo folder); None = the Repositories tab.
    pub open_tab: Option<String>,
    /// Each repo tab's resting detail tab, matched to the strip by folder;
    /// None = every tab opens on Overview.
    pub tab_views: Option<Vec<RepoTabView>>,
    /// What the Repositories tab was showing when a repo tab took over;
    /// None = the defaults.
    pub home_view: Option<RepoTabView>,
}

/// One user-arranged view that survives a restart: a repo folder and the
/// detail tab it was left on. `tab` carries the WorkspaceTab label so the
/// file stays readable.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct RepoTabView {
    pub folder: String,
    pub tab: String,
}

impl Default for ReposSettings {
    fn default() -> Self {
        Self {
            repo_scan_folders: None,
            repo_tags: BTreeMap::new(),
            git_folder_pattern: "*.git".into(),
            solution_file_pattern: "*.sln,*.slnx".into(),
            platform_folder_name: "platform".into(),
            vscode_executable: "code".into(),
            vscode_profile: String::new(),
            terminal_executable: "wt".into(),
            ide_executable: String::new(),
            opencode_executable: "opencode".into(),
            deepseek_executable: "dsh".into(),
            enable_terminal: true,
            enable_vscode: true,
            enable_visual_studio: true,
            enable_github: true,
            github_executable: "gh".into(),
            enable_azure_devops: true,
            azure_devops_pat: String::new(),
            azure_devops_url: String::new(),
            excluded_folders: None,
            sort_mode: RepoSortMode::Name,
            sort_ascending: None,
            group_repos_by_root: None,
            group_root_depth: None,
            auto_refresh_on_focus: true,
            auto_tag_with_ai: false,
            auto_refresh_minutes: None,
            merge_max_kb: 2048,
            collapsed_groups: None,
            enable_code_search: None,
            code_search_executable: None,
            max_scan_depth: 3,
            branch_name_prefix: "users/enginkirmaci".into(),
            issue_sort: None,
            repo_tabs: None,
            list_width: None,
            home_list: RepoListState::Auto,
            list_in_tab: false,
            show_archived: None,
            selected_repo: None,
            open_tab: None,
            tab_views: None,
            home_view: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum RepoSortMode {
    /// Alphabetical by repo name (the historical default).
    #[default]
    Name = 0,
    /// Most recent commit first; repos without a known commit date last.
    LastActivity = 1,
    /// Most pending work first: changes, then to-push, then to-pull counts.
    Changes = 2,
    /// Most open GitHub pull requests + issues first (the GitHub column's
    /// combined read).
    GitHub = 3,
    /// Alphabetical by branch name; repos without a known branch last.
    Branch = 5,
    /// Repos with something waiting on the developer first, newest commit
    /// first on either side of that line.
    Attention = 6,
}

impl RepoSortMode {
    /// The order a column starts in: Name and Branch read naturally
    /// ascending, the other modes lead with their "best" row (newest / most
    /// changes / most remote activity), which is a descending read.
    pub fn default_ascending(self) -> bool {
        matches!(self, RepoSortMode::Name | RepoSortMode::Branch)
    }
}

// the settings file stores the enum as its number; a value outside the
// current variants falls back to Name
impl Serialize for RepoSortMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

impl<'de> Deserialize<'de> for RepoSortMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match u8::deserialize(deserializer)? {
            1 => RepoSortMode::LastActivity,
            2 => RepoSortMode::Changes,
            3 => RepoSortMode::GitHub,
            5 => RepoSortMode::Branch,
            6 => RepoSortMode::Attention,
            _ => RepoSortMode::Name,
        })
    }
}

/// The harness a fresh settings file selects. warp-agent reports the real
/// list over its door; this keeps the model choice usable before the first
/// reply.
pub const DEFAULT_HARNESS: &str = "opencode";

fn default_harness() -> String {
    DEFAULT_HARNESS.into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
#[derive(Default)]
pub struct OpencodeSettings {
    pub enable_opencode: bool,
    /// The one model every AI run uses (the wands, commit messages and the
    /// daily summary). The UI calls it "Model"; the file keeps the
    /// `default_model` spelling.
    #[serde(rename = "default_model")]
    pub model: String,
}

/// The DeepSeek CLI quick-launch: only arms the repo row's launch button —
/// the runs themselves happen in warp-agent, never in the dsh binary.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
#[derive(Default)]
pub struct DeepseekSettings {
    pub enable_deepseek: bool,
}

/// The warp-agent integration: Warp Station' AI surface runs in warp-agent over
/// its door, so these toggle the whole AI feature set. The binary path comes
/// from the suite's app registry (`~/.warp/apps.json`), never from settings.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct WarpAgentSettings {
    pub enable_warp_agent: bool,
    /// The warp-agent harness id ("opencode", "dsh", …). The door owns the
    /// list; an unknown id falls back to the default.
    #[serde(default = "default_harness")]
    pub harness: String,
    /// The variant for the selected model; None = the harness's default.
    pub variant: Option<String>,
}

impl WarpAgentSettings {
    /// The selected harness, never empty: the door treats an absent harness
    /// as "use warp-agent's default", but settings must always show a pick.
    pub fn selected_harness(&self) -> &str {
        let harness = self.harness.trim();
        if harness.is_empty() {
            DEFAULT_HARNESS
        } else {
            harness
        }
    }
}

impl Default for WarpAgentSettings {
    fn default() -> Self {
        Self {
            enable_warp_agent: true,
            harness: default_harness(),
            variant: None,
        }
    }
}

/// The warp-notes integration: the Notes surfaces launch the external app
/// over the shared ~/notes store, so these toggle the feature set. The binary
/// path comes from the suite's app registry (`~/.warp/apps.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct WarpNotesSettings {
    pub enable_warp_notes: bool,
}

impl Default for WarpNotesSettings {
    fn default() -> Self {
        Self {
            enable_warp_notes: true,
        }
    }
}

/// The retired V1 Pomodoro activation section. `plugins.enabled.pomodoro` is
/// the current activation choice; this old value is read only as its fallback
/// when an existing file carries it, and is no longer written to a clean file.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct PomodoroSettings {
    pub enable_pomodoro: bool,
}

impl Default for PomodoroSettings {
    fn default() -> Self {
        Self {
            enable_pomodoro: true,
        }
    }
}

/// Station's plugin activation map. Which plugins are *installed* comes from
/// the shared package registry (`~/.warp/packages.json`), never from this
/// file; this section only remembers the user's activation choices. Installer
/// never writes it. A missing key means inactive for a third-party plugin;
/// the first-party Pomodoro plugin is on until its switch is explicitly
/// turned off. Unknown keys (including the retired V1 `installed` list) are
/// preserved by the settings store's unknown-field carry-through.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case", default)]
pub struct PluginsSettings {
    /// Bare plugin id → activation. Explicit `true`/`false` entries survive
    /// package removal and are re-applied when the package returns.
    pub enabled: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
#[derive(Default)]
pub struct ClipboardPasswordSettings {
    pub encrypted_password: Option<String>,
    pub enable_clipboard_password: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
#[derive(Default)]
pub struct SnapitSettings {
    /// Spawns the SnapIt companion at app launch.
    pub auto_start: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
#[derive(Default)]
pub struct KeepAwakeSettings {
    /// Restores the keep-awake execution state at app launch.
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct GeneralSettings {
    pub start_minimized: bool,
    pub start_at_boot: bool,
    pub notes_store_path: String,
    pub show_tooltips: bool,
    /// "compact" | "normal" | "large" text-size variant; None = normal.
    pub text_size: Option<String>,
    /// Turns the family's motion off. The busy words stay.
    pub reduce_motion: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            start_minimized: false,
            start_at_boot: false,
            notes_store_path: String::new(),
            show_tooltips: true,
            text_size: None,
            reduce_motion: false,
        }
    }
}

/// The Changes pane's view state that outlives one window — today only the
/// diff layout. The section is additive: an absent key reads unified.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", default)]
pub struct ChangesSettings {
    pub diff_view: DiffViewMode,
    /// Wrap long diff rows instead of scrolling horizontally.
    pub diff_wrap: bool,
}

impl Default for ChangesSettings {
    fn default() -> Self {
        Self {
            diff_view: DiffViewMode::Unified,
            diff_wrap: false,
        }
    }
}

/// The command palette's memory: the commands a person actually uses, most
/// recent first. Only ids are kept, never labels, so renaming a command does
/// not lose its place in the list. The section is additive: an absent one
/// reads as no history at all, which is the palette's first-run state.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case", default)]
pub struct PaletteSettings {
    /// The stable ids of the commands run, newest first. Capped where it is
    /// written, so a long-lived settings file cannot grow without bound.
    pub recent: Vec<String>,
}

/// How the file lists lay their rows out. The section is additive: an absent
/// section reads the tree on, and every list follows the one switch.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", default)]
pub struct FilesSettings {
    /// Group changed files under their folders; off is the flat list.
    pub tree_view: bool,
}

impl Default for FilesSettings {
    fn default() -> Self {
        Self { tree_view: true }
    }
}

/// How the Changes diff lays its rows out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffViewMode {
    #[default]
    Unified,
    Split,
}

// a hand-edited or newer value must not invalidate the whole settings file
impl<'de> Deserialize<'de> for DiffViewMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "split" => Self::Split,
            _ => Self::Unified,
        })
    }
}

/// Single owner of the settings graph: reads hand out full clones, writes are
/// serialized and persisted atomically. An unreadable file falls back to
/// defaults instead of failing startup, and a file a newer build wrote stays
/// readable: the sections this build does not know are carried through the
/// next save instead of being dropped.
pub struct SettingsService {
    store: Store<AppSettings>,
    state: Mutex<AppSettings>,
}

impl SettingsService {
    pub fn open() -> Self {
        Self::at(AppPaths::settings_file())
    }

    pub fn at(path: PathBuf) -> Self {
        Self::load(path)
    }

    /// A read-only view for the net thread and the clipboard ping: it reads
    /// the same file without touching it.
    pub fn open_readonly() -> Self {
        Self::load(AppPaths::settings_file())
    }

    pub fn at_readonly(path: PathBuf) -> Self {
        Self::load(path)
    }

    fn load(path: PathBuf) -> Self {
        let store = Store::<AppSettings>::new(path.clone()).preserving_unknown();
        let settings = match store.load() {
            Ok(settings) => settings,
            Err(err) => {
                tracing::warn!("could not read {}: {err}", path.display());
                AppSettings::default()
            }
        };
        Self {
            store,
            state: Mutex::new(settings),
        }
    }

    pub fn get(&self) -> AppSettings {
        self.state.lock().unwrap().clone()
    }

    /// Read the current settings graph without cloning the whole document.
    /// Hot paths that only need one flag should use this instead of [`get`].
    pub fn with<R>(&self, read: impl FnOnce(&AppSettings) -> R) -> R {
        let guard = self.state.lock().unwrap();
        read(&guard)
    }

    /// Apply `mutate` to a clone of the current settings and persist the whole
    /// graph as one transition, so concurrent section updates stack instead of
    /// racing.
    ///
    /// The in-memory graph changes only after the save succeeds: a caller that
    /// gets an error from a failed write must still see (and be able to roll
    /// back against) the previous state instead of reporting success on
    /// unsaved settings.
    pub fn update(&self, mutate: impl FnOnce(&mut AppSettings)) -> anyhow::Result<AppSettings> {
        let mut guard = self.state.lock().unwrap();
        let mut next = guard.clone();
        mutate(&mut next);
        self.store.save(&next)?;
        *guard = next.clone();
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "warp-station-settings-{name}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    #[test]
    fn reads_the_current_file_shape() {
        let path = scratch("current-shape");
        let text = r#"{
            "schema_version": 1,
            "repos": {"repo_scan_folders": ["/a", "/b"], "sort_mode": 2, "max_scan_depth": 5,
                      "enable_github": true, "azure_devops_pat": "pat"},
            "general": {"show_tooltips": false},
            "opencode": {"enable_opencode": true, "default_model": "x"}
        }"#;
        std::fs::write(&path, text).unwrap();

        let s = SettingsService::at(path.clone()).get();
        assert_eq!(
            s.repos.repo_scan_folders.as_deref(),
            Some(&["/a".to_string(), "/b".to_string()][..])
        );
        assert_eq!(s.repos.sort_mode, RepoSortMode::Changes);
        assert_eq!(s.repos.max_scan_depth, 5);
        assert!(!s.general.show_tooltips);
        assert!(s.opencode.enable_opencode);
        assert_eq!(s.opencode.model, "x");
        assert_eq!(s.warp_agent.selected_harness(), DEFAULT_HARNESS);
        assert_eq!(s.warp_agent.variant, None);
        assert!(s.nuget_local.is_none());
        assert!(s.keep_awake.is_none());
        assert_eq!(s.repos.branch_name_prefix, "users/enginkirmaci");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "loading a current document does not rewrite it"
        );

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn unsupported_settings_documents_fall_back_to_defaults_untouched() {
        for (name, doc) in [
            ("pre-versioning", r#"{"Repos": {"EnableGitHub": false}}"#),
            (
                "older-version",
                r#"{"schema_version":0,"repos":{"enable_github":false}}"#,
            ),
            ("not-an-object", r#"["settings"]"#),
        ] {
            let path = scratch(name);
            std::fs::write(&path, doc).unwrap();

            let service = SettingsService::at(path.clone());
            assert!(service.get().repos.enable_github, "{name}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                doc,
                "{name} document must be left untouched"
            );

            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[test]
    fn absent_sections_get_the_workflow_defaults() {
        // a settings file written before the section existed parses as every
        // default: the master off, the two steps ready, watching on
        let s: AppSettings = serde_json::from_str("{}").expect("an empty settings object");
        assert_eq!(s.workflow, WorkflowSettings::default());
        assert!(!s.workflow.auto_advance);
        assert!(s.workflow.open_pull_request_after_push);
        assert!(s.workflow.open_pipelines_after_merge);
        assert!(s.workflow.watch_in_background);
        assert!(!s.workflow.watch_all_runs_on_branch);
        assert!(s.notifications.pipelines);
    }

    #[test]
    fn workflow_keys_round_trip() {
        let mut s = AppSettings::default();
        s.workflow.auto_advance = true;
        s.workflow.watch_in_background = true;
        s.notifications.pipelines = false;
        let json = serde_json::to_string(&s).expect("serialize");
        let back: AppSettings = serde_json::from_str(&json).expect("parse back");
        assert_eq!(back.workflow, s.workflow);
        assert!(!back.notifications.pipelines);
    }

    #[test]
    fn absent_layout_reads_empty_and_the_dragged_widths_round_trip() {
        // a file without the section reads as no dragged column, so every
        // list keeps the design's width
        let absent: AppSettings = serde_json::from_str("{}").expect("an empty settings object");
        assert!(absent.layout.pane_widths.is_empty());

        let mut s = AppSettings::default();
        s.layout.pane_widths.insert("files_rail".into(), 320.);
        let json = serde_json::to_string(&s).expect("serialize");
        let back: AppSettings = serde_json::from_str(&json).expect("parse back");
        assert_eq!(back.layout.pane_widths["files_rail"], 320.);
    }

    #[test]
    fn sort_modes_survive_the_settings_file() {
        for mode in [
            RepoSortMode::Name,
            RepoSortMode::LastActivity,
            RepoSortMode::Changes,
            RepoSortMode::GitHub,
            RepoSortMode::Branch,
            RepoSortMode::Attention,
        ] {
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<RepoSortMode>(&json).unwrap(), mode);
        }
    }

    #[test]
    fn round_trips_snake_case() {
        let s = AppSettings::default();
        let json = serde_json::to_string_pretty(&s).unwrap();
        assert!(json.contains("\"repo_scan_folders\""));
        assert!(json.contains("\"max_scan_depth\""));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repos.sort_mode, s.repos.sort_mode);
    }

    /// The palette's history is additive: a file without the section reads an
    /// empty list, and the ids survive a load and a save unchanged.
    #[test]
    fn palette_history_round_trips_and_absent_means_empty() {
        let missing: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(
            missing.palette.recent.is_empty(),
            "a file without the palette section has no history"
        );

        let written: AppSettings =
            serde_json::from_str(r#"{"palette":{"recent":["next_tab","open_notes"]}}"#).unwrap();
        assert_eq!(written.palette.recent, ["next_tab", "open_notes"]);

        let json = serde_json::to_string(&written).unwrap();
        assert!(
            json.contains(r#""recent":["next_tab","open_notes"]"#),
            "{json}"
        );
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.palette.recent, written.palette.recent);
    }

    #[test]
    fn diff_view_reads_and_falls_back() {
        let split: AppSettings =
            serde_json::from_str(r#"{"changes":{"diff_view":"split"}}"#).unwrap();
        assert_eq!(split.changes.diff_view, DiffViewMode::Split);

        let missing: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.changes.diff_view, DiffViewMode::Unified);
        assert!(!missing.changes.diff_wrap);

        let wrapped: AppSettings =
            serde_json::from_str(r#"{"changes":{"diff_wrap":true}}"#).unwrap();
        assert!(wrapped.changes.diff_wrap);

        let unknown: AppSettings =
            serde_json::from_str(r#"{"changes":{"diff_view":"sideways"}}"#).unwrap();
        assert_eq!(
            unknown.changes.diff_view,
            DiffViewMode::Unified,
            "a stale string falls back instead of failing the page"
        );

        let json = serde_json::to_string(&split).unwrap();
        assert!(json.contains(r#""diff_view":"split""#), "{json}");
        assert!(json.contains(r#""diff_wrap":false"#), "{json}");
    }

    #[test]
    fn group_repos_keys_round_trip_and_absent_means_flat() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.repos.group_repos_by_root, None);
        assert_eq!(absent.repos.group_root_depth, None);
        assert_eq!(absent.repos.collapsed_groups, None);

        let on: AppSettings = serde_json::from_str(
            r#"{"repos": {"group_repos_by_root": true, "group_root_depth": 2, "collapsed_groups": ["/work/rust", "other"]}}"#,
        )
        .unwrap();
        assert_eq!(on.repos.group_repos_by_root, Some(true));
        assert_eq!(on.repos.group_root_depth, Some(2));
        assert_eq!(
            on.repos.collapsed_groups,
            Some(vec!["/work/rust".to_string(), "other".to_string()])
        );
        let json = serde_json::to_string_pretty(&on).unwrap();
        assert!(json.contains("\"group_repos_by_root\": true"));
        assert!(json.contains("\"group_root_depth\": 2"));
        assert!(json.contains("\"collapsed_groups\""));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repos, on.repos);
    }

    #[test]
    fn code_search_keys_round_trip_and_absent_means_enabled() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.repos.enable_code_search, None);
        assert_ne!(absent.repos.enable_code_search, Some(false));
        assert_eq!(absent.repos.code_search_executable.as_deref(), None);

        let off: AppSettings = serde_json::from_str(
            r#"{"repos": {"enable_code_search": false, "code_search_executable": "rgz"}}"#,
        )
        .unwrap();
        assert_eq!(off.repos.enable_code_search, Some(false));
        assert_eq!(off.repos.code_search_executable.as_deref(), Some("rgz"));
        let json = serde_json::to_string_pretty(&off).unwrap();
        assert!(json.contains("\"enable_code_search\": false"));
        assert!(json.contains("\"code_search_executable\": \"rgz\""));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repos.enable_code_search, Some(false));
        assert_eq!(back.repos.code_search_executable.as_deref(), Some("rgz"));
    }

    #[test]
    fn snapit_legacy_section_round_trips_and_absent_is_none() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(absent.snapit.is_none());
        let clean = serde_json::to_string_pretty(&absent).unwrap();
        assert!(
            !clean.contains("\"snapit\""),
            "a clean file does not gain the retired section"
        );
        let custom: AppSettings =
            serde_json::from_str(r#"{"snapit": {"auto_start": true}}"#).unwrap();
        assert!(custom.snapit.as_ref().is_some_and(|s| s.auto_start));
        let json = serde_json::to_string_pretty(&custom).unwrap();
        assert!(json.contains("\"snapit\""));
        assert!(json.contains("\"auto_start\": true"));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert!(back.snapit.is_some_and(|s| s.auto_start));
    }

    #[test]
    fn deepseek_keys_round_trip_and_absent_means_off() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!absent.deepseek.enable_deepseek);
        assert_eq!(absent.repos.deepseek_executable, "dsh");
        let on: AppSettings = serde_json::from_str(
            r#"{"deepseek": {"enable_deepseek": true}, "repos": {"deepseek_executable": "dshz"}}"#,
        )
        .unwrap();
        assert!(on.deepseek.enable_deepseek);
        assert_eq!(on.repos.deepseek_executable, "dshz");
        let json = serde_json::to_string_pretty(&on).unwrap();
        assert!(json.contains("\"enable_deepseek\": true"));
        assert!(json.contains("\"deepseek_executable\": \"dshz\""));
    }

    #[test]
    fn warp_agent_defaults_on() {
        let s: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(s.warp_agent.enable_warp_agent);
        assert_eq!(s.warp_agent.selected_harness(), DEFAULT_HARNESS);
        assert_eq!(s.warp_agent.variant, None);

        let configured: AppSettings =
            serde_json::from_str(r#"{"warp_agent": {"harness": "dsh", "variant": "max"}}"#)
                .unwrap();
        assert_eq!(configured.warp_agent.selected_harness(), "dsh");
        assert_eq!(configured.warp_agent.variant.as_deref(), Some("max"));

        let off: AppSettings =
            serde_json::from_str(r#"{"warp_agent": {"enable_warp_agent": false}}"#).unwrap();
        assert!(!off.warp_agent.enable_warp_agent);
    }

    #[test]
    fn legacy_pomodoro_section_is_optional_and_round_trips() {
        let s: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(s.pomodoro.is_none());
        assert!(
            !serde_json::to_string(&s).unwrap().contains("\"pomodoro\""),
            "a clean settings value must not gain the retired section"
        );

        let off: AppSettings =
            serde_json::from_str(r#"{"pomodoro": {"enable_pomodoro": false}}"#).unwrap();
        assert!(!off.pomodoro.as_ref().unwrap().enable_pomodoro);

        let json = serde_json::to_string_pretty(&off).unwrap();
        assert!(json.contains("\"enable_pomodoro\": false"), "{json}");
        assert!(!json.contains("\"executable\""), "{json}");
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert!(!back.pomodoro.as_ref().unwrap().enable_pomodoro);
    }

    #[test]
    fn plugins_activation_map_round_trips_and_absent_means_empty() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(absent.plugins.enabled.is_empty());

        let configured: AppSettings = serde_json::from_str(
            r#"{"plugins":{"enabled":{"focus-timer":true,"pomodoro":false}}}"#,
        )
        .unwrap();
        assert_eq!(configured.plugins.enabled.get("focus-timer"), Some(&true));
        assert_eq!(configured.plugins.enabled.get("pomodoro"), Some(&false));

        let json = serde_json::to_string(&configured).unwrap();
        assert!(
            json.contains(r#""plugins":{"enabled":{"focus-timer":true,"pomodoro":false}}"#),
            "{json}"
        );
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.plugins, configured.plugins);
    }

    #[test]
    fn plugins_activation_writes_keep_unknown_keys_and_the_old_pomodoro_flag() {
        let path = scratch("plugins-section");
        std::fs::write(
            &path,
            r#"{
                "schema_version": 1,
                "pomodoro": {"enable_pomodoro": false, "later_pomodoro": 7},
                "plugins": {"installed": ["legacy-plugin"], "later_flag": true}
            }"#,
        )
        .unwrap();
        let service = SettingsService::at(path.clone());
        assert!(
            !service
                .get()
                .pomodoro
                .as_ref()
                .expect("the old section is present")
                .enable_pomodoro
        );
        assert!(service.get().plugins.enabled.is_empty());

        service
            .update(|settings| {
                settings.plugins.enabled.insert("example".into(), true);
            })
            .expect("save activation");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["plugins"]["enabled"]["example"], true);
        assert_eq!(saved["plugins"]["later_flag"], true);
        assert_eq!(
            saved["plugins"]["installed"][0], "legacy-plugin",
            "the retired V1 list is carried through, never consulted"
        );
        assert_eq!(saved["pomodoro"]["enable_pomodoro"], false);
        assert_eq!(saved["pomodoro"]["later_pomodoro"], 7);
        assert_eq!(saved["schema_version"], 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_absent_legacy_pomodoro_section_stays_absent_after_a_save() {
        let path = scratch("legacy-pomodoro-absent");
        std::fs::write(&path, r#"{"schema_version": 1, "plugins": {}}"#).unwrap();
        let service = SettingsService::at(path.clone());
        assert!(service.get().pomodoro.is_none());

        service
            .update(|settings| {
                settings.plugins.enabled.insert("example".into(), true);
            })
            .expect("save activation");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["plugins"]["enabled"]["example"], true);
        assert!(
            saved.get("pomodoro").is_none(),
            "saving other settings must not recreate the retired section: {saved}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn warp_notes_defaults_on() {
        let s: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(s.warp_notes.enable_warp_notes);

        let off: AppSettings =
            serde_json::from_str(r#"{"warp_notes": {"enable_warp_notes": false}}"#).unwrap();
        assert!(!off.warp_notes.enable_warp_notes);

        let json = serde_json::to_string_pretty(&off).unwrap();
        assert!(json.contains("\"enable_warp_notes\": false"), "{json}");
    }

    #[test]
    fn ui_state_keys_round_trip_and_absent_means_defaults() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.repos.show_archived, None);
        assert_eq!(absent.repos.selected_repo, None);
        assert_eq!(absent.repos.open_tab, None);
        assert_eq!(absent.repos.tab_views, None);
        assert_eq!(absent.repos.home_view, None);

        let arranged: AppSettings = serde_json::from_str(
            r#"{
                "repos": {
                    "show_archived": true,
                    "selected_repo": "/work/alpha",
                    "open_tab": "/work/beta",
                    "tab_views": [{"folder": "/work/beta", "tab": "Changes"}],
                    "home_view": {"folder": "/work/alpha", "tab": "History"}
                }
            }"#,
        )
        .unwrap();
        assert_eq!(arranged.repos.show_archived, Some(true));
        assert_eq!(arranged.repos.selected_repo.as_deref(), Some("/work/alpha"));
        assert_eq!(arranged.repos.open_tab.as_deref(), Some("/work/beta"));
        assert_eq!(arranged.repos.tab_views.as_ref().map(|v| v.len()), Some(1));
        assert_eq!(
            arranged.repos.home_view.as_ref().map(|v| v.tab.as_str()),
            Some("History")
        );

        let json = serde_json::to_string_pretty(&arranged).unwrap();
        assert!(json.contains("\"show_archived\": true"));
        assert!(json.contains("\"selected_repo\": \"/work/alpha\""));
        assert!(json.contains("\"open_tab\""));
        assert!(json.contains("\"tab_views\""));
        assert!(json.contains("\"home_view\""));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repos, arranged.repos);
    }

    #[test]
    fn notifications_round_trip_and_absent_means_on_unfocused() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(absent.notifications.enabled);
        assert!(absent.notifications.only_when_unfocused);
        assert!(absent.notifications.errors);
        assert!(absent.notifications.action_confirmations);
        assert!(absent.notifications.pipelines);

        let tuned: AppSettings = serde_json::from_str(
            r#"{"notifications": {"enabled": false, "only_when_unfocused": false,
                "errors": false, "action_confirmations": false}}"#,
        )
        .unwrap();
        assert!(!tuned.notifications.enabled);
        assert!(!tuned.notifications.only_when_unfocused);
        assert!(!tuned.notifications.errors);
        assert!(!tuned.notifications.action_confirmations);

        let json = serde_json::to_string_pretty(&tuned).unwrap();
        assert!(json.contains("\"notifications\""));
        assert!(json.contains("\"only_when_unfocused\": false"));
        assert!(!json.contains("fetch_summaries"), "{json}");
    }

    #[test]
    fn auto_refresh_keys_round_trip_and_absent_means_on() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(
            absent.repos.auto_refresh_on_focus,
            "an absent focus switch means the requested on default"
        );
        assert_eq!(
            absent.repos.auto_refresh_minutes, None,
            "the periodic scan is off until it gets a minute value"
        );

        let tuned: AppSettings = serde_json::from_str(
            r#"{"repos": {"auto_refresh_on_focus": false, "auto_refresh_minutes": 15}}"#,
        )
        .unwrap();
        assert!(!tuned.repos.auto_refresh_on_focus);
        assert_eq!(tuned.repos.auto_refresh_minutes, Some(15));

        let json = serde_json::to_string_pretty(&tuned).unwrap();
        assert!(json.contains("\"auto_refresh_on_focus\": false"));
        assert!(json.contains("\"auto_refresh_minutes\": 15"));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repos.auto_refresh_minutes, Some(15));
    }

    #[test]
    fn repo_list_state_round_trips_and_absent_means_auto() {
        let absent: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.repos.home_list, RepoListState::Auto);
        assert!(!absent.repos.list_in_tab);

        let tuned: AppSettings =
            serde_json::from_str(r#"{"repos": {"home_list": "hidden", "list_in_tab": true}}"#)
                .unwrap();
        assert_eq!(tuned.repos.home_list, RepoListState::Hidden);
        assert!(tuned.repos.list_in_tab);

        let json = serde_json::to_string_pretty(&tuned).unwrap();
        assert!(json.contains("\"home_list\": \"hidden\""), "{json}");
        assert!(json.contains("\"list_in_tab\": true"), "{json}");
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repos, tuned.repos);

        let unknown: AppSettings =
            serde_json::from_str(r#"{"repos": {"home_list": "sideways"}}"#).unwrap();
        assert_eq!(
            unknown.repos.home_list,
            RepoListState::Auto,
            "a stale string falls back to auto instead of failing the file"
        );
    }

    #[test]
    fn the_files_section_defaults_the_tree_on_and_round_trips() {
        let path = scratch("files-section");
        std::fs::write(&path, r#"{"schema_version":1}"#).unwrap();
        let service = SettingsService::at(path.clone());
        assert!(
            service.get().files.tree_view,
            "an absent section reads the tree on"
        );

        service
            .update(|settings| settings.files.tree_view = false)
            .expect("save the flat choice");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["files"]["tree_view"], false);
        assert_eq!(
            saved["schema_version"], 1,
            "an additive key keeps the version"
        );

        assert!(
            !SettingsService::at(path.clone()).get().files.tree_view,
            "the flat choice round-trips"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_newer_settings_file_loads_and_keeps_its_unknown_keys() {
        // written by a build that knows more sections than this one: the
        // keys this build shares load, and its next save carries the rest
        // instead of dropping to defaults and overwriting the file
        let path = scratch("newer-build");
        std::fs::write(
            &path,
            r#"{
                "schema_version": 1,
                "repos": {
                    "repo_scan_folders": ["/a"],
                    "merge_max_kb": 4096,
                    "later_flag": true
                },
                "general": {"text_size": "large"},
                "workflow": {"auto_advance": true, "later_step": "x"}
            }"#,
        )
        .unwrap();

        let service = SettingsService::at(path.clone());
        assert_eq!(
            service.get().repos.repo_scan_folders.as_deref(),
            Some(&["/a".to_string()][..]),
            "the shared keys still read"
        );
        assert_eq!(service.get().general.text_size.as_deref(), Some("large"));

        service
            .update(|settings| settings.files.tree_view = false)
            .expect("save a key this build knows");

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["repos"]["merge_max_kb"], 4096);
        assert_eq!(saved["repos"]["later_flag"], true);
        assert_eq!(saved["workflow"]["later_step"], "x");
        assert_eq!(saved["repos"]["repo_scan_folders"][0], "/a");
        assert_eq!(saved["files"]["tree_view"], false);
        assert_eq!(saved["schema_version"], 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
