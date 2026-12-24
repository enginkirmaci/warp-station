//! Worktrees of a repository: the kit owns the rules (where they live, how a
//! branch becomes a folder, the local exclude entry), and this module gives
//! the app the one shape its tab speaks — a folder in, rows out — while the git
//! calls stay off the UI thread.

use crate::git::read;
use crate::model::WorktreeRow;
use std::path::Path;
use std::time::SystemTime;

/// The checkout folder's birth time. Git keeps none, so the folder's own
/// creation stamp is the only source; a folder that is gone or a filesystem
/// that reports no birth time gives `None` and the row simply omits the date.
fn created_at(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.created().ok())
}

fn entries(folder: &Path) -> Result<Vec<warpui_kit_worktree::Worktree>, String> {
    warpui_kit_worktree::list(folder)
        .map(|entries| entries.into_iter().filter(|entry| !entry.main).collect())
        .map_err(|err| format!("{err:#}"))
}

/// The repository's linked worktrees, its own checkout excluded, each with its
/// uncommitted count and its distance from upstream. This probes every
/// checkout; the hidden-tab listing uses [`listing`] instead.
pub fn rows(folder: &Path) -> Result<Vec<WorktreeRow>, String> {
    Ok(entries(folder)?
        .into_iter()
        .map(|entry| {
            // the same probe the repository row runs, so a worktree's numbers
            // read the same way its repository's do
            let probe = read::probe(&entry.path);
            WorktreeRow {
                path: entry.path.to_string_lossy().to_string(),
                branch: entry.label(),
                dirty: probe.as_ref().map_or(0, |probe| probe.modified_count),
                ahead: probe.as_ref().map_or(0, |probe| probe.ahead_count),
                behind: probe.as_ref().map_or(0, |probe| probe.behind_count),
                created: created_at(&entry.path),
                missing: entry.prunable,
            }
        })
        .collect())
}

/// The cheap worktree listing: paths and labels only, no status or
/// ahead/behind probe per checkout. Used while the Worktrees tab is hidden;
/// opening the tab asks for [`rows`] instead.
pub fn listing(folder: &Path) -> Result<Vec<WorktreeRow>, String> {
    Ok(entries(folder)?
        .into_iter()
        .map(|entry| WorktreeRow {
            path: entry.path.to_string_lossy().to_string(),
            branch: entry.label(),
            dirty: 0,
            ahead: 0,
            behind: 0,
            created: created_at(&entry.path),
            missing: entry.prunable,
        })
        .collect())
}

/// Removes one checkout's folder and its entry. A dirty worktree refuses until
/// `force` is set; its branch always survives, and a chat that lived there is
/// not touched.
pub fn remove(folder: &Path, path: &Path, force: bool) -> Result<(), String> {
    warpui_kit_worktree::remove(folder, path, force).map_err(|err| format!("{err:#}"))
}

/// Drops the entries whose folders are gone, and reports how many went.
pub fn prune(folder: &Path) -> Result<usize, String> {
    warpui_kit_worktree::prune(folder).map_err(|err| format!("{err:#}"))
}
