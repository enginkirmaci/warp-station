//! Repository-level web links: what an "Open on GitHub / Azure DevOps" link
//! opens for the view the user is looking at, and the URL that page lives at.
//!
//! The resolver is pure: the app gathers the current view into a [`WebView`]
//! at click time, and every surface (the detail head, the repo menus and the
//! command palette) calls [`repo_url`]. Unresolved context falls back to the
//! repository root, never to a guessed page.

/// Which hosted web UI a link targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteHost {
    GitHub,
    AzureDevOps,
}

/// The detail tab whose context the link follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WebTab {
    #[default]
    Overview,
    Changes,
    History,
    Worktrees,
    PullRequests,
    Issues,
    Pipelines,
}

/// The checked-out revision branch-scoped targets follow.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Checkout {
    /// A checked-out branch that exists on the remote.
    Branch(String),
    /// A detached HEAD, named by its commit OID.
    Detached(String),
    /// No usable revision (an unpublished branch, an unborn branch, a repo
    /// whose status has not loaded yet, or a repo that is not on screen).
    #[default]
    Unknown,
}

/// A selected file in the Changes list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebFile {
    pub path: String,
    /// Whether HEAD's tree contains the path. Untracked, newly staged and
    /// deleted files do not, and a blob URL for them would 404.
    pub at_head: bool,
}

/// What the selected repository's detail is looking at, gathered at click time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebView {
    pub checkout: Checkout,
    pub tab: WebTab,
    /// The Changes tab's selected file, when one is selected.
    pub changed_file: Option<WebFile>,
    /// The History tab's drilled-in commit, when one is open.
    pub history_commit: Option<String>,
    /// The file selected on the drilled commit's rail.
    pub history_file: Option<String>,
    /// The open PR/issue/run's own web URL, when the active tab has one open.
    pub record_url: Option<String>,
}

/// The page a repo-level link opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebTarget {
    RepoRoot,
    BranchTree(String),
    BranchCommits(String),
    Commit(String),
    BranchBlob {
        branch: String,
        path: String,
    },
    CommitBlob {
        sha: String,
        path: String,
    },
    PullRequests,
    Issues,
    Pipelines,
    /// A record's own web URL (an open pull request, issue or run).
    Record(String),
}

impl WebView {
    /// Resolve what the button opens for this view. Never fails: context that
    /// does not resolve falls back to the repository root.
    pub fn target(&self) -> WebTarget {
        match self.tab {
            WebTab::Overview | WebTab::Worktrees => WebTarget::RepoRoot,
            WebTab::Changes => self.changes_target(),
            WebTab::History => self.history_target(),
            WebTab::PullRequests => self.record_or(WebTarget::PullRequests),
            WebTab::Issues => self.record_or(WebTarget::Issues),
            WebTab::Pipelines => self.record_or(WebTarget::Pipelines),
        }
    }

    fn changes_target(&self) -> WebTarget {
        let file = self
            .changed_file
            .as_ref()
            .filter(|file| !file.path.is_empty());
        match (&self.checkout, file) {
            (Checkout::Branch(branch), Some(file)) if !branch.is_empty() && file.at_head => {
                WebTarget::BranchBlob {
                    branch: branch.clone(),
                    path: file.path.clone(),
                }
            }
            (Checkout::Detached(sha), Some(file)) if !sha.is_empty() && file.at_head => {
                WebTarget::CommitBlob {
                    sha: sha.clone(),
                    path: file.path.clone(),
                }
            }
            _ => self.checkout_target(),
        }
    }

    fn checkout_target(&self) -> WebTarget {
        match &self.checkout {
            Checkout::Branch(branch) if !branch.is_empty() => WebTarget::BranchTree(branch.clone()),
            Checkout::Detached(sha) if !sha.is_empty() => WebTarget::Commit(sha.clone()),
            _ => WebTarget::RepoRoot,
        }
    }

    fn history_target(&self) -> WebTarget {
        if let Some(commit) = self.history_commit.as_deref().filter(|c| !c.is_empty()) {
            if let Some(path) = self.history_file.as_deref().filter(|p| !p.is_empty()) {
                WebTarget::CommitBlob {
                    sha: commit.to_string(),
                    path: path.to_string(),
                }
            } else {
                WebTarget::Commit(commit.to_string())
            }
        } else {
            match &self.checkout {
                Checkout::Branch(branch) if !branch.is_empty() => {
                    WebTarget::BranchCommits(branch.clone())
                }
                Checkout::Detached(sha) if !sha.is_empty() => WebTarget::Commit(sha.clone()),
                _ => WebTarget::RepoRoot,
            }
        }
    }

    fn record_or(&self, list: WebTarget) -> WebTarget {
        self.record_url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .map_or(list, |url| WebTarget::Record(url.to_string()))
    }
}

/// The web page for `view`, with the repository root as the fallback when the
/// host has no page for the resolved target.
pub fn repo_url(host: RemoteHost, repo_root: &str, view: &WebView) -> String {
    let root = repo_root.trim_end_matches('/');
    build_url(host, root, &view.target()).unwrap_or_else(|| root.to_string())
}

/// The URL for one target on `host`. `repo_root` is the repository's web root
/// (`https://github.com/owner/repo`, `https://dev.azure.com/org/proj/_git/repo`).
/// `None` means the host has no page this base can name; callers fall back to
/// the repository root.
pub fn build_url(host: RemoteHost, repo_root: &str, target: &WebTarget) -> Option<String> {
    let base = repo_root.trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    if let WebTarget::Record(url) = target {
        let url = url.trim();
        return (!url.is_empty()).then(|| url.to_string());
    }
    let url = match host {
        RemoteHost::GitHub => match target {
            WebTarget::RepoRoot => base.to_string(),
            WebTarget::BranchTree(branch) => {
                format!("{base}/tree/{}", encode_path(non_empty(branch)?))
            }
            WebTarget::BranchCommits(branch) => {
                format!("{base}/commits/{}", encode_path(non_empty(branch)?))
            }
            WebTarget::Commit(sha) => format!("{base}/commit/{}", encode_path(non_empty(sha)?)),
            WebTarget::BranchBlob { branch, path } => format!(
                "{base}/blob/{}/{}",
                encode_path(non_empty(branch)?),
                encode_path(trim_path(path)?)
            ),
            WebTarget::CommitBlob { sha, path } => format!(
                "{base}/blob/{}/{}",
                encode_path(non_empty(sha)?),
                encode_path(trim_path(path)?)
            ),
            WebTarget::PullRequests => format!("{base}/pulls"),
            WebTarget::Issues => format!("{base}/issues"),
            WebTarget::Pipelines => format!("{base}/actions"),
            WebTarget::Record(_) => unreachable!("record URLs return above"),
        },
        RemoteHost::AzureDevOps => match target {
            WebTarget::RepoRoot => base.to_string(),
            WebTarget::BranchTree(branch) => {
                format!("{base}?version=GB{}", encode_component(non_empty(branch)?))
            }
            WebTarget::BranchCommits(branch) => format!(
                "{base}/commits?version=GB{}",
                encode_component(non_empty(branch)?)
            ),
            WebTarget::Commit(sha) => format!("{base}/commit/{}", encode_path(non_empty(sha)?)),
            WebTarget::BranchBlob { branch, path } => format!(
                "{base}?path=/{}&version=GB{}",
                encode_path(trim_path(path)?),
                encode_component(non_empty(branch)?)
            ),
            WebTarget::CommitBlob { sha, path } => format!(
                "{base}?path=/{}&version=GC{}",
                encode_path(trim_path(path)?),
                encode_component(non_empty(sha)?)
            ),
            WebTarget::PullRequests => format!("{base}/pullrequests"),
            WebTarget::Issues => format!("{}/_workitems", azure_project_url(base)?),
            WebTarget::Pipelines => format!("{}/_build", azure_project_url(base)?),
            WebTarget::Record(_) => unreachable!("record URLs return above"),
        },
    };
    Some(url)
}

/// The project-level hub URL Azure puts the repo's Boards and Pipelines under:
/// everything before `/_git/` in `https://dev.azure.com/org/proj/_git/repo`.
fn azure_project_url(base: &str) -> Option<&str> {
    let (project, _) = base.split_once("/_git/")?;
    (!project.is_empty()).then_some(project)
}

fn non_empty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

/// A repository-relative path without its leading slashes, and non-empty.
fn trim_path(path: &str) -> Option<&str> {
    let path = path.trim_start_matches('/');
    (!path.is_empty()).then_some(path)
}

/// Percent-encode everything except RFC 3986 unreserved characters; `/` is
/// encoded too. Used for query values such as Azure's `GB{branch}`.
fn encode_component(value: &str) -> String {
    encode(value, false)
}

/// Percent-encode every path segment while keeping `/` as the separator.
/// Branch names keep their slashes on GitHub (`feat/x`) and file paths keep
/// their directories; reserved characters such as `#` or `%` are escaped.
fn encode_path(value: &str) -> String {
    encode(value, true)
}

fn encode(value: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if keep_slash && byte == b'/' {
            out.push('/');
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GITHUB: &str = "https://github.com/o/r";
    const AZURE: &str = "https://dev.azure.com/o/p/_git/r";
    const SHA: &str = "abc1234def567890abc1234def567890abc1234d";

    fn view(checkout: Checkout, tab: WebTab) -> WebView {
        WebView {
            checkout,
            tab,
            ..Default::default()
        }
    }

    fn branch(name: &str) -> Checkout {
        Checkout::Branch(name.to_string())
    }

    #[test]
    fn overview_and_worktrees_open_the_repository_root() {
        for tab in [WebTab::Overview, WebTab::Worktrees] {
            let v = view(branch("feat/x"), tab);
            assert_eq!(v.target(), WebTarget::RepoRoot);
            assert_eq!(repo_url(RemoteHost::GitHub, GITHUB, &v), GITHUB);
            assert_eq!(repo_url(RemoteHost::AzureDevOps, AZURE, &v), AZURE);
        }
    }

    #[test]
    fn changes_follows_the_branch_and_selected_file() {
        let mut v = view(branch("feat/x"), WebTab::Changes);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/tree/feat/x")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}?version=GBfeat%2Fx")
        );

        v.changed_file = Some(WebFile {
            path: "src/foo bar.rs".into(),
            at_head: true,
        });
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/blob/feat/x/src/foo%20bar.rs")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}?path=/src/foo%20bar.rs&version=GBfeat%2Fx")
        );
    }

    #[test]
    fn a_file_not_in_head_falls_back_to_the_branch_tree() {
        let mut v = view(branch("main"), WebTab::Changes);
        v.changed_file = Some(WebFile {
            path: "new file.txt".into(),
            at_head: false,
        });
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/tree/main")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}?version=GBmain")
        );
    }

    #[test]
    fn history_list_drills_and_files_have_their_own_pages() {
        let mut v = view(branch("feat/x"), WebTab::History);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/commits/feat/x")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}/commits?version=GBfeat%2Fx")
        );

        v.history_commit = Some(SHA.into());
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/commit/{SHA}")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}/commit/{SHA}")
        );

        v.history_file = Some("src/lib.rs".into());
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/blob/{SHA}/src/lib.rs")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}?path=/src/lib.rs&version=GC{SHA}")
        );
    }

    #[test]
    fn detached_head_opens_the_commit_and_its_file() {
        let mut v = view(Checkout::Detached(SHA.into()), WebTab::Changes);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/commit/{SHA}")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}/commit/{SHA}")
        );

        v.changed_file = Some(WebFile {
            path: "README.md".into(),
            at_head: true,
        });
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/blob/{SHA}/README.md")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}?path=/README.md&version=GC{SHA}")
        );
    }

    #[test]
    fn unknown_checkout_falls_back_to_the_root() {
        for tab in [WebTab::Overview, WebTab::Changes, WebTab::History] {
            let v = view(Checkout::Unknown, tab);
            assert_eq!(repo_url(RemoteHost::GitHub, GITHUB, &v), GITHUB);
            assert_eq!(repo_url(RemoteHost::AzureDevOps, AZURE, &v), AZURE);
        }
    }

    #[test]
    fn branch_names_keep_slashes_and_escape_reserved_characters() {
        let v = view(branch("feature/ui#123"), WebTab::Changes);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/tree/feature/ui%23123")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}?version=GBfeature%2Fui%23123")
        );
    }

    #[test]
    fn changed_file_paths_escape_each_segment_but_keep_directories() {
        let mut v = view(branch("main"), WebTab::Changes);
        v.changed_file = Some(WebFile {
            path: "/dir/a#b/c.rs".into(),
            at_head: true,
        });
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/blob/main/dir/a%23b/c.rs")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}?path=/dir/a%23b/c.rs&version=GBmain")
        );
    }

    #[test]
    fn open_records_use_their_own_url_and_empty_lists_fall_back_to_hub_pages() {
        let mut v = view(branch("main"), WebTab::PullRequests);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/pulls")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            format!("{AZURE}/pullrequests")
        );

        v.record_url = Some("https://github.com/o/r/pull/7".into());
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            "https://github.com/o/r/pull/7"
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &v),
            "https://github.com/o/r/pull/7"
        );

        let issues = view(branch("main"), WebTab::Issues);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &issues),
            format!("{GITHUB}/issues")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &issues),
            "https://dev.azure.com/o/p/_workitems"
        );

        let pipelines = view(branch("main"), WebTab::Pipelines);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &pipelines),
            format!("{GITHUB}/actions")
        );
        assert_eq!(
            repo_url(RemoteHost::AzureDevOps, AZURE, &pipelines),
            "https://dev.azure.com/o/p/_build"
        );
    }

    #[test]
    fn an_empty_record_url_uses_the_list_page() {
        let mut v = view(branch("main"), WebTab::Issues);
        v.record_url = Some("   ".into());
        assert_eq!(v.target(), WebTarget::Issues);
        assert_eq!(
            repo_url(RemoteHost::GitHub, GITHUB, &v),
            format!("{GITHUB}/issues")
        );
    }

    #[test]
    fn azure_project_hubs_stay_within_the_project_and_fall_back_when_missing() {
        let issues = view(branch("main"), WebTab::Issues);
        assert_eq!(
            repo_url(
                RemoteHost::AzureDevOps,
                "https://org.visualstudio.com/proj/_git/r",
                &issues
            ),
            "https://org.visualstudio.com/proj/_workitems"
        );
        assert_eq!(
            repo_url(
                RemoteHost::AzureDevOps,
                "https://example.invalid/repo",
                &issues
            ),
            "https://example.invalid/repo"
        );
    }

    #[test]
    fn a_trailing_slash_on_the_repo_root_is_not_doubled() {
        let v = view(branch("main"), WebTab::Changes);
        assert_eq!(
            repo_url(RemoteHost::GitHub, "https://github.com/o/r/", &v),
            "https://github.com/o/r/tree/main"
        );
    }
}
