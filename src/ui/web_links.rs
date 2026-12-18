//! The context-aware repository web links: one resolver for the detail head,
//! the repo menus and the command palette, so every surface opens and copies
//! the same page. The target is resolved at click time from the store's copy
//! of the view context; nothing is baked into a rendered verb.

use crate::store::{Store, WorkspaceTab};
use crate::ui::overview::{copy_with_toast, repo_azure_url, repo_web_url};
use gpui::{App, Entity};
use warp_station_core::git::read;
use warp_station_core::repo_store::RepoEntry;
use warp_station_core::terminal;
use warp_station_core::web::{self, Checkout, RemoteHost, WebFile, WebTab, WebView};

/// The URL the repo-level link or its copy icon would open right now.
pub(crate) fn resolve(store: &Store, folder: &str, host: RemoteHost) -> Option<String> {
    let repo = store
        .repos
        .iter()
        .find(|repo| repo.folder_path.to_string_lossy() == folder)?;
    let base = match host {
        RemoteHost::GitHub => repo_web_url(store, repo),
        RemoteHost::AzureDevOps => repo_azure_url(store, repo),
    }?;
    Some(web::repo_url(host, &base, &view(store, folder, repo)))
}

/// Opens the resolved page in the browser.
pub(crate) fn open(entities: &Entity<Store>, folder: &str, host: RemoteHost, cx: &mut App) {
    let Some(url) = resolve(entities.read(cx), folder, host) else {
        return;
    };
    if let Err(err) = terminal::open_url(&url) {
        entities.update(cx, |store, _| store.notify_error(err));
    }
}

/// Copies the resolved page, confirming with a toast.
pub(crate) fn copy(entities: &Entity<Store>, folder: &str, host: RemoteHost, cx: &mut App) {
    let Some(url) = resolve(entities.read(cx), folder, host) else {
        return;
    };
    let toast = match host {
        RemoteHost::GitHub => "GitHub link copied",
        RemoteHost::AzureDevOps => "Azure DevOps link copied",
    };
    copy_with_toast(url, toast, entities, cx);
}

/// The click-time view context for `folder`. The selected repo follows its
/// open tab and selection; every other repo in the palette or row menu only
/// knows its own branch.
fn view(store: &Store, folder: &str, repo: &RepoEntry) -> WebView {
    let selected = store.selected_repo.as_deref() == Some(folder);
    let checkout = checkout_for(repo, selected);
    if !selected {
        // `Changes` without a file resolves to the repo's branch tree, or to
        // the root when the branch is unknown/detached.
        return WebView {
            checkout,
            tab: WebTab::Changes,
            ..Default::default()
        };
    }
    let tab = match store.active_detail_tab() {
        WorkspaceTab::Overview => WebTab::Overview,
        WorkspaceTab::Changes => WebTab::Changes,
        WorkspaceTab::History => WebTab::History,
        WorkspaceTab::Worktrees => WebTab::Worktrees,
        WorkspaceTab::PullRequests => WebTab::PullRequests,
        WorkspaceTab::Issues => WebTab::Issues,
        WorkspaceTab::Pipelines => WebTab::Pipelines,
    };
    let changed_file = (tab == WebTab::Changes)
        .then(|| store.web_changes_file.clone())
        .flatten()
        .map(|path| WebFile {
            at_head: read::head_contains(&repo.folder_path, &path),
            path,
        });
    let (history_commit, history_file) = if tab == WebTab::History
        && let Some(commit) = store.web_history_commit.clone()
        && commit_on_remote(store, repo, &commit)
    {
        (Some(commit), store.web_history_file.clone())
    } else {
        (None, None)
    };
    let record_url = match tab {
        WebTab::PullRequests => store.open_activity(true).map(|item| item.url),
        WebTab::Issues => store.open_activity(false).map(|item| item.url),
        WebTab::Pipelines => store
            .open_run
            .as_ref()
            .filter(|open| open.folder == folder)
            .and_then(|open| open.run.url.clone()),
        _ => None,
    };
    WebView {
        checkout,
        tab,
        changed_file,
        history_commit,
        history_file,
        record_url,
    }
}

/// Whether a commit has a page on the host. The History pass's unpushed set
/// already drives the row arrows, so the link agrees with what the list marks;
/// when that pass has not answered, ask git directly.
fn commit_on_remote(store: &Store, repo: &RepoEntry, hash: &str) -> bool {
    match store.unpushed.as_ref() {
        Some(unpushed) => !unpushed.contains(hash),
        None => read::commit_pushed(&repo.folder_path, hash),
    }
}

/// The checked-out revision. A branch only counts when the status pass says
/// its remote counterpart exists; detached HEAD uses the local commit OID only
/// when the remote knows that commit. A local-only commit has no web page, so
/// the caller falls back to the branch history (or the repo root) instead of
/// building a URL that 404s.
fn checkout_for(repo: &RepoEntry, selected: bool) -> Checkout {
    match repo.git_branch_name.as_deref() {
        Some("(detached)") if selected => match read::head_oid(&repo.folder_path) {
            Some(oid) => {
                let sha = oid.to_string();
                if read::commit_pushed(&repo.folder_path, &sha) {
                    Checkout::Detached(sha)
                } else {
                    Checkout::Unknown
                }
            }
            None => Checkout::Unknown,
        },
        Some(name) if repo.git_branch_published && !name.is_empty() => {
            Checkout::Branch(name.to_string())
        }
        _ => Checkout::Unknown,
    }
}
