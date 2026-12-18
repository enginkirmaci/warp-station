//! The wand prompt builders and model cache. The runs themselves happen in
//! warp-agent over its door (see `warp.rs`); Warp Station only assembles the
//! prompts from local git state and remembers the model catalog between
//! sessions.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;
use warpui_kit_platform::config::Store;

/// Hard cap for one wand run.
pub const RUN_CAP: Duration = Duration::from_secs(150);

// ---- prompt templates (user file → seed-once → built-in) ----------------------

/// Appended to every filled prompt: the run must answer from the given
/// input, not explore the repository on its own. Never part of the stored
/// template body — the files hold the raw template only.
const NO_TOOLS_SUFFIX: &str = "\n\nThe input above is complete — do not use any tools; reply with the final answer text directly.";

/// One user-editable prompt template: the overriding file under the
/// assistant folder, the placeholders the builder fills in, and the built-in
/// default body.
pub struct PromptTemplate {
    pub id: &'static str,
    pub title: &'static str,
    pub file_name: &'static str,
    pub placeholders: &'static [&'static str],
    pub default: &'static str,
}

/// Every wand prompt template in Settings-listed order — the single source
/// of truth the three prompt builders load from.
pub const PROMPT_TEMPLATES: &[PromptTemplate] = &[
    PromptTemplate {
        id: "commit-message",
        title: "Commit message",
        file_name: "commit-message.md",
        placeholders: &["{file_list}", "{diff}", "{context}"],
        default: r#"You are a git commit message generator. Given a diff (and optional context), output ONE commit message following Conventional Commits.

FORMAT:
<type>(<scope>): <subject>

<body>

<footer>

RULES:
- type: feat, fix, refactor, perf, test, docs, style, chore, build, ci
- scope: optional, lowercase, the affected module/service/package (infer from changed file paths)
- subject: imperative mood ("add", not "added"/"adds"), lowercase start, no trailing period, max 72 chars
- body: optional, wrap at 100 chars, explain WHAT changed and WHY (not how) — omit if the subject is fully self-explanatory
- footer: only if there are breaking changes ("BREAKING CHANGE: ...") or issue refs ("Closes #123") supplied in context
- If the diff touches multiple unrelated concerns, pick the dominant one for the subject and note the rest briefly in the body
- Never invent file names, ticket numbers, or reasoning not supported by the diff
- Output ONLY the commit message text — no markdown fences, no explanation, no quotes around it

INPUT:
Changed files: {file_list}

Diff:
{diff}

Additional context (ticket/issue, manual notes — may be empty):
{context}
"#,
    },
    PromptTemplate {
        id: "readme",
        title: "README",
        file_name: "readme.md",
        placeholders: &["{repo_name}", "{file_tree}", "{context}"],
        default: r###"You are a README.md generator. Given a repository's name and file tree (plus optional context), write a concise, professional README.md for the project.

RULES:
- Start with a single "# <project name>" heading and a one-paragraph description
- Infer the project's purpose from the file tree; never invent features, commands, badges, or links the tree does not support
- Include "## Installation" and "## Usage" sections with fenced code blocks kept generic
- Write clear, simple English; keep the whole document under ~120 lines
- Output ONLY the README markdown — no wrapping code fences, no explanation

INPUT:
Project name: {repo_name}

File tree:
{file_tree}

Additional context (may be empty):
{context}
"###,
    },
    PromptTemplate {
        id: "daily-summary-all",
        title: "Daily summary",
        file_name: "daily-summary-all.md",
        placeholders: &["{date}", "{repos}"],
        default: r##"You are a daily work-summary writer. Given several repositories' commits and still-uncommitted changes from a single day, write one short markdown report that tells the developer what they did that day across their projects and where each effort left off.

FORMAT:
# Work summary, <date>

## What was done
(one bullet per repository that had commits, or per coherent group of related commits; start each bullet with the repository name in bold)

## Work in progress
(one bullet per repository with uncommitted changes — what is half-done right now; omit the section when there are none)

## Where you left off
(2-3 sentences per active repository, or one paragraph covering the day when the efforts intertwine)

## Suggested next steps
(2-5 concrete bullets that follow from the state above)

RULES:
- Ground every statement in the commit subjects and the changed-file lists — never invent work, decisions, or outcomes
- Group related commits into one bullet when they clearly belong together; never quote subjects verbatim
- Keep the whole report under ~60 lines; no tables, no horizontal rules
- Output ONLY the markdown report — no wrapping code fences, no explanation

INPUT:
Day: {date}

Repository activity:
{repos}
"##,
    },
    PromptTemplate {
        id: "pull-request-description",
        title: "Pull request description",
        file_name: "pull-request-description.md",
        placeholders: &[
            "{base}",
            "{head}",
            "{commits}",
            "{file_list}",
            "{diff}",
            "{context}",
        ],
        default: r#"You are a pull-request description writer. Given the branch comparison between a base and a head branch (commits, changed files, diff, and optional context), write a concise markdown pull-request description body.

FORMAT:
## Summary
(one short paragraph or 2-3 bullets explaining what changed and why)

## Notable changes
(bullets covering the main behavioral or structural changes; omit trivial churn)

RULES:
- Base the description strictly on the branch comparison input; never invent changes, motivations, ticket numbers, or testing not supported by it
- Explain what changed and why; mention notable changes and user-facing effects, not a file-by-file diff dump
- Use clear, simple English; keep the whole body under ~40 lines
- Do not include a title heading, metadata, or a "Testing" section unless the input supports it
- Output ONLY the markdown description body — no wrapping code fences, no explanation

INPUT:
Base branch: {base}
Head branch: {head}

Commits:
{commits}

Changed files:
{file_list}

Diff:
{diff}

Additional context (ticket/issue, manual notes — may be empty):
{context}
"#,
    },
    PromptTemplate {
        id: "repo-tags",
        title: "Repository tags",
        file_name: "repo-tags.md",
        placeholders: &["{repo_name}", "{repo_path}", "{existing_tags}", "{readme}"],
        default: r#"You are a repository tagger. Given a repository's name, path and README, return the tags that describe what the project is and does.

RULES:
- Output ONLY a JSON array of 5-8 short lowercase tags describing what the project is or does
- Each tag has 1-2 words, with hyphens instead of spaces
- Prefer tags from EXISTING TAGS when they describe this repository; reuse their exact spelling so the app's tag vocabulary stays consistent
- Add a new tag only when no existing tag fits; more than one new tag is allowed
- Never use generic words like "code", "project", "software", or "repository"
- Do not repeat the repo name as a tag
- Prefer concrete topics, tools, and purposes over implementation details
- Output ONLY the JSON array — no markdown fences, no explanation

INPUT:
Repository: {repo_name}
Path: {repo_path}
Existing tags in the app: {existing_tags}
README: {readme}
"#,
    },
    PromptTemplate {
        id: "repo-tags-batch",
        title: "Repository tags (batch)",
        file_name: "repo-tags-batch.md",
        placeholders: &["{repos}", "{existing_tags}"],
        default: r#"You are tagging every repository in a user's list in one pass so they share a consistent tag vocabulary.

RULES:
- Read each repository's README from the README path shown below; use your file-reading tools. If a row says (no README), tag it from its name, folder, derived tags and current tags only.
- First choose one shared vocabulary of 10-25 short lowercase tags for the whole list.
- Then assign 5-8 tags to every repository, preferring tags from that shared vocabulary; add a new tag only when none fits.
- Each tag has 1-2 words, with hyphens instead of spaces; never use generic words like "code", "project", "software", or "repository"; do not repeat the repo name as a tag.
- Prefer tags from EXISTING TAGS IN THE APP when they are accurate; reuse their exact spelling.
- Output ONLY one JSON object with this exact shape (use the ids from the REPOSITORIES block):
{"vocabulary": ["..."], "repos": {"r01": ["..."], "r02": ["..."]}}
- No markdown fences, no explanation.

REPOSITORIES (id | name | folder | README path | derived tags | current tags):
{repos}

EXISTING TAGS IN THE APP: {existing_tags}
"#,
    },
];

/// The `repo-tags` default before the repository path and the app's tag
/// vocabulary were added. A stored copy of exactly this body is migrated to
/// the new default on first use, so the user sees the new rules and does not
/// get a false "customized" badge.
const OLD_REPO_TAGS_DEFAULT: &str = r#"You are a repository tagger. Given a repository's name and README, return the tags that describe what the project is and does.

RULES:
- Output ONLY a JSON array of 2-5 short lowercase tags describing what the project is or does
- Each tag has 1-2 words, with hyphens instead of spaces
- Never use generic words like "code", "project", "software", or "repository"
- Do not repeat the repo name as a tag
- Prefer concrete topics, tools, and purposes over implementation details
- Output ONLY the JSON array — no markdown fences, no explanation

INPUT:
Repository: {repo_name}
README: {readme}
"#;

fn template_by_id(id: &str) -> Option<&'static PromptTemplate> {
    PROMPT_TEMPLATES.iter().find(|t| t.id == id)
}

/// The template's file under the assistant folder; None for unknown ids.
pub fn template_path(id: &str) -> Option<std::path::PathBuf> {
    template_by_id(id).map(|t| crate::paths::AppPaths::assistant_dir().join(t.file_name))
}

/// The stored raw template body; None for unknown ids or read failures.
pub fn read_template(id: &str) -> Option<String> {
    let path = template_path(id)?;
    let content = std::fs::read_to_string(&path).ok()?;
    // The superseded repo-tags default had no path/vocabulary slots: rewrite
    // it to the current default so the stored body matches what a fresh
    // install gets. A genuinely customized body is left alone.
    if id == "repo-tags"
        && content == OLD_REPO_TAGS_DEFAULT
        && let Some(tpl) = template_by_id(id)
        && std::fs::write(&path, tpl.default).is_ok()
    {
        return Some(tpl.default.to_string());
    }
    Some(content)
}

/// Writes the raw template body (no suffix, no placeholder filling). The
/// assistant folder exists from seeding but is (re)created defensively.
pub fn write_template(id: &str, content: &str) -> Result<(), String> {
    let path = template_path(id).ok_or_else(|| format!("unknown template id: {id}"))?;
    std::fs::create_dir_all(crate::paths::AppPaths::assistant_dir())
        .and_then(|_| std::fs::write(&path, content))
        .map_err(|err| format!("{err}"))
}

/// Restores the built-in default body.
pub fn reset_template(id: &str) -> Result<(), String> {
    let default = template_by_id(id)
        .ok_or_else(|| format!("unknown template id: {id}"))?
        .default;
    write_template(id, default)
}

/// True when the stored body differs from the built-in default; a missing
/// file is not customized.
pub fn is_customized(id: &str) -> bool {
    template_by_id(id)
        .zip(read_template(id))
        .is_some_and(|(t, content)| content != t.default)
}

/// The seed-once read behind the builders: the user file when present, else
/// the default written out for next time.
fn load_template(id: &str) -> String {
    let Some(tpl) = template_by_id(id) else {
        return String::new();
    };
    let path = crate::paths::AppPaths::assistant_dir().join(tpl.file_name);
    if let Some(text) = read_template(id) {
        return text;
    }
    let _ = std::fs::create_dir_all(crate::paths::AppPaths::assistant_dir());
    if std::fs::write(&path, tpl.default).is_ok() {
        return tpl.default.to_string();
    }
    tpl.default.to_string()
}

/// Fills the template in one pass. A value that itself contains another
/// placeholder (a diff containing `{context}`, say) stays literal because
/// inserted text is never rescanned.
fn fill_placeholders(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while !rest.is_empty() {
        let next = values
            .iter()
            .filter_map(|(placeholder, value)| {
                rest.find(placeholder)
                    .map(|position| (position, *placeholder, *value))
            })
            .min_by_key(|(position, _, _)| *position);
        match next {
            Some((position, placeholder, value)) => {
                out.push_str(&rest[..position]);
                out.push_str(value);
                rest = &rest[position + placeholder.len()..];
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

/// The commit-message wand's filled prompt (Conventional Commits generator).
pub fn commit_message_prompt(file_list: &str, diff: &str, context: &str) -> String {
    fill_placeholders(
        &load_template("commit-message"),
        &[
            ("{file_list}", file_list),
            ("{diff}", diff),
            ("{context}", context),
        ],
    ) + NO_TOOLS_SUFFIX
}

/// The README wand's filled prompt.
pub fn readme_prompt(repo_name: &str, file_tree: &str, context: &str) -> String {
    fill_placeholders(
        &load_template("readme"),
        &[
            ("{repo_name}", repo_name),
            ("{file_tree}", file_tree),
            ("{context}", context),
        ],
    ) + NO_TOOLS_SUFFIX
}

/// The daily-summary wand's filled prompt.
pub fn daily_summary_prompt(date_label: &str, repositories_block: &str) -> String {
    fill_placeholders(
        &load_template("daily-summary-all"),
        &[("{date}", date_label), ("{repos}", repositories_block)],
    ) + NO_TOOLS_SUFFIX
}

/// The pull-request-description wand's filled prompt.
pub fn pull_request_prompt(
    base: &str,
    head: &str,
    commits: &str,
    file_list: &str,
    diff: &str,
    context: &str,
) -> String {
    fill_placeholders(
        &load_template("pull-request-description"),
        &[
            ("{base}", base),
            ("{head}", head),
            ("{commits}", commits),
            ("{file_list}", file_list),
            ("{diff}", diff),
            ("{context}", context),
        ],
    ) + NO_TOOLS_SUFFIX
}

/// The repo-tags wand's filled prompt (README-derived repository tags): the
/// repository's name and path, the app's current tag vocabulary to reuse, and
/// the README. A template stored before the path/vocabulary slots existed has
/// no place for them, so that context is appended after the filled body.
pub fn repo_tags_prompt(
    repo_name: &str,
    repo_path: &str,
    readme: &str,
    existing_tags: &str,
) -> String {
    let template = load_template("repo-tags");
    let mut prompt = fill_placeholders(
        &template,
        &[
            ("{repo_name}", repo_name),
            ("{repo_path}", repo_path),
            ("{existing_tags}", existing_tags),
            ("{readme}", readme),
        ],
    );
    if !template.contains("{existing_tags}") || !template.contains("{repo_path}") {
        prompt.push_str(&format!(
            "\n\nADDITIONAL CONTEXT:\nRepository path: {repo_path}\nExisting tags in the app: {existing_tags}\nPrefer reusing existing tags when they describe this repository; add new tags only when none fits. Return 5 to 8 tags in total."
        ));
    }
    prompt + NO_TOOLS_SUFFIX
}

/// The all-repositories batch prompt: the repository lines carry README
/// paths (never their content), the agent opens the files itself, and the
/// answer is one shared vocabulary plus per-repository assignments. Unlike
/// [repo_tags_prompt] it deliberately leaves the agent's tools available.
pub fn repo_tags_batch_prompt(repos: &str, existing_tags: &str) -> String {
    fill_placeholders(
        &load_template("repo-tags-batch"),
        &[("{repos}", repos), ("{existing_tags}", existing_tags)],
    )
}

/// The README prompt's file tree: a recursive listing capped at
/// `max_lines`, skipping the noise directories.
pub fn file_tree(folder: &Path, max_lines: usize) -> String {
    fn walk(dir: &Path, prefix: &str, skip: bool, lines: &mut Vec<String>, max: usize) {
        if skip || lines.len() >= max {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut names: Vec<(String, bool)> = entries
            .flatten()
            .map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                (name, is_dir)
            })
            .filter(|(name, _)| {
                !name.starts_with('.')
                    && !matches!(
                        name.as_str(),
                        "node_modules" | "target" | "bin" | "obj" | "dist" | "build" | "packages"
                    )
            })
            .collect();
        names.sort();
        for (name, is_dir) in names {
            if lines.len() >= max {
                return;
            }
            lines.push(format!("{prefix}{name}{}", if is_dir { "/" } else { "" }));
            if is_dir {
                walk(&dir.join(&name), &format!("{prefix}  "), false, lines, max);
            }
        }
    }
    let mut lines = Vec::new();
    walk(folder, "", false, &mut lines, max_lines);
    lines.join("\n")
}

// ---- the daily-summary repositories block --------------------------------------

/// The summary prompt's repository activity block (12 repos, 20 commits, 80
/// files, 4000 chars per repo).
pub fn format_repositories_block(activities: &[(String, crate::model::GitDayActivity)]) -> String {
    const MAX_REPOS: usize = 12;
    const MAX_COMMITS: usize = 20;
    const MAX_FILES: usize = 80;
    const MAX_WORKING_CHARS: usize = 4000;

    let mut out = String::new();
    for (repo_name, activity) in activities.iter().take(MAX_REPOS) {
        out.push_str("## ");
        out.push_str(repo_name);
        if let Some(branch) = &activity.branch_name {
            out.push_str(&format!(" (branch {branch})"));
        }
        out.push_str("\nCommits:\n");
        if activity.commits.is_empty() {
            out.push_str("(no commits that day)\n");
        } else {
            for commit in activity.commits.iter().take(MAX_COMMITS) {
                let (additions, deletions): (u32, u32) = commit
                    .files
                    .iter()
                    .filter(|f| f.additions.is_some() || f.deletions.is_some())
                    .fold((0, 0), |(a, d), f| {
                        (a + f.additions.unwrap_or(0), d + f.deletions.unwrap_or(0))
                    });
                let counts = if commit.files.is_empty() {
                    String::new()
                } else {
                    format!(
                        " — {} file(s), +{additions}/−{deletions}",
                        commit.files.len()
                    )
                };
                out.push_str(&format!(
                    "- {} {} {}{}\n",
                    &commit.hash[..7.min(commit.hash.len())],
                    commit.when.format("%H:%M"),
                    commit.subject.replace('\n', " "),
                    counts,
                ));
            }
            if activity.commits.len() > MAX_COMMITS {
                out.push_str(&format!(
                    "… and {} more commits\n",
                    activity.commits.len() - MAX_COMMITS
                ));
            }
        }
        out.push_str("Uncommitted changes:\n");
        if activity.uncommitted_files.is_empty() {
            out.push_str("(working tree clean — nothing uncommitted)\n");
        } else {
            let mut working = String::new();
            for file in activity.uncommitted_files.iter().take(MAX_FILES) {
                let counts = match (file.additions, file.deletions) {
                    (Some(a), Some(d)) => format!(" (+{a}/−{d})"),
                    (Some(a), None) => format!(" (+{a})"),
                    (None, Some(d)) => format!(" (−{d})"),
                    (None, None) => String::new(),
                };
                working.push_str(&format!(
                    "- {}  {}{}\n",
                    file.display_status_code(),
                    file.path,
                    counts
                ));
                if working.len() > MAX_WORKING_CHARS {
                    working.push_str("… (truncated)\n");
                    break;
                }
            }
            if activity.uncommitted_files.len() > MAX_FILES {
                working.push_str(&format!(
                    "… and {} more files\n",
                    activity.uncommitted_files.len() - MAX_FILES
                ));
            }
            out.push_str(working.trim_end_matches('\n'));
            out.push('\n');
        }
        out.push('\n');
    }
    if activities.len() > MAX_REPOS {
        out.push_str(&format!(
            "(… and {} more active repositories omitted)\n",
            activities.len() - MAX_REPOS
        ));
    }
    out.trim_end().to_string()
}

// ---- model catalog (the door is the source; the data root keeps the cache) ---

fn models_cache_path() -> std::path::PathBuf {
    crate::paths::AppPaths::models_cache_file()
}

/// One harness as warp-agent reports it. The door owns this list; these
/// defaults keep the radio usable before its first answer (or with no cache).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogHarness {
    pub id: String,
    pub label: String,
}

/// One model in the door's catalog. The harness matters because the two
/// catalogs overlap on names, and the variants are what the Variant picker
/// lists for that exact harness/model pair.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModel {
    #[serde(rename = "key")]
    pub key: String,
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    pub context_limit: i64,
}

/// The whole catalog a settings card needs: the harness options plus every
/// harness-qualified model.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCatalog {
    #[serde(default)]
    pub harnesses: Vec<CatalogHarness>,
    #[serde(default)]
    pub models: Vec<CatalogModel>,
}

impl ModelCatalog {
    /// The door's harness list, or the built-in fallback when the catalog has
    /// no harnesses.
    pub fn harnesses_or_default(&self) -> Vec<CatalogHarness> {
        if self.harnesses.is_empty() {
            default_harnesses()
        } else {
            self.harnesses.clone()
        }
    }

    /// The variants for one harness/model pair; empty when the catalog does
    /// not know the model (or the harness reports none).
    pub fn variants_for(&self, harness: &str, model: &str) -> Vec<String> {
        self.models
            .iter()
            .find(|entry| entry.harness == harness && entry.key.eq_ignore_ascii_case(model.trim()))
            .map(|entry| entry.variants.clone())
            .unwrap_or_default()
    }
}

/// warp-agent's current harnesses, used only until its door answers. Kept in
/// the same order and under the same ids the door reports.
pub fn default_harnesses() -> Vec<CatalogHarness> {
    vec![
        CatalogHarness {
            id: "opencode".into(),
            label: "opencode".into(),
        },
        CatalogHarness {
            id: "dsh".into(),
            label: "DeepSeek (dsh)".into(),
        },
    ]
}

/// The catalog cached between sessions. A missing or unreadable file reads
/// as empty — the pickers then show the empty-state message until the door
/// answers.
pub fn cached_catalog() -> ModelCatalog {
    let path = models_cache_path();
    let store = Store::<ModelCatalog>::new(path.clone());
    match store.load() {
        Ok(mut catalog) => {
            normalize_catalog(&mut catalog);
            catalog
        }
        Err(err) => {
            tracing::warn!("model cache is unreadable ({err}); starting empty");
            ModelCatalog::default()
        }
    }
}

fn normalize_catalog(catalog: &mut ModelCatalog) {
    if catalog.harnesses.is_empty() {
        catalog.harnesses = default_harnesses();
    }
    for model in &mut catalog.models {
        if model.harness.trim().is_empty() {
            model.harness = "opencode".into();
        }
    }
}

/// The cached slice for one harness, used when the door is closed.
pub fn cached_harness_catalog(harness: &str) -> ModelCatalog {
    let mut catalog = cached_catalog();
    catalog.models.retain(|model| model.harness == harness);
    catalog
}

/// Persists one harness's fresh catalog beside the other harness's entries.
/// Only a non-empty model list is written, so a transient failure never
/// clobbers a good cache.
pub fn store_harness_catalog(harness: &str, incoming: &ModelCatalog) {
    if incoming.models.is_empty() {
        return;
    }
    let mut catalog = cached_catalog();
    if !incoming.harnesses.is_empty() {
        catalog.harnesses = incoming.harnesses.clone();
    }
    catalog.models.retain(|model| model.harness != harness);
    for model in &incoming.models {
        let key = model.key.trim();
        if key.is_empty() || key.starts_with('(') {
            continue;
        }
        if catalog
            .models
            .iter()
            .any(|known| known.harness == harness && known.key.eq_ignore_ascii_case(key))
        {
            continue;
        }
        let mut entry = model.clone();
        entry.key = key.to_string();
        entry.harness = if entry.harness.trim().is_empty() {
            harness.to_string()
        } else {
            entry.harness
        };
        catalog.models.push(entry);
    }
    let _ = Store::<ModelCatalog>::new(models_cache_path()).save(&catalog);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_resolve_per_harness_and_model() {
        let mut catalog: ModelCatalog = serde_json::from_str(
            r#"{
                "harnesses": [{"id": "dsh", "label": "DeepSeek (dsh)"}],
                "models": [
                    {"key": "zai/glm", "harness": "opencode", "variants": ["low", "high"]},
                    {"key": "zai/glm", "harness": "dsh", "variants": ["max"]}
                ]
            }"#,
        )
        .unwrap();
        normalize_catalog(&mut catalog);
        assert_eq!(catalog.variants_for("opencode", "zai/glm"), ["low", "high"]);
        assert_eq!(catalog.variants_for("dsh", "zai/glm"), ["max"]);
        assert!(catalog.variants_for("opencode", "unknown/model").is_empty());
        assert_eq!(catalog.harnesses.len(), 1);
        assert_eq!(catalog.harnesses[0].id, "dsh");
    }

    #[test]
    fn templates_fill_placeholders() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // the builders seed their template files on first load — keep that
        // off the real ~/.warp
        let home = tempfile::tempdir().expect("scratch home");
        // SAFETY: process-global env, held only for this test's body; the
        // lock keeps the sibling builder test from reading this HOME
        let original = std::env::var("HOME").ok();
        unsafe { std::env::set_var("HOME", home.path()) };

        let prompt = commit_message_prompt("a.cs", "@@ -1 +1 @@", "tone: stuff");
        assert!(prompt.contains("Changed files: a.cs"));
        assert!(prompt.contains("@@ -1 +1 @@"));
        assert!(prompt.contains("tone: stuff"));
        // a placeholder-looking token in the data stays literal
        let injected =
            commit_message_prompt("a.cs", "let template = \"{context}\";", "tone: stuff");
        assert!(
            injected.contains("let template = \"{context}\";"),
            "the diff must not be rewritten by a later replacement"
        );
        assert_eq!(
            injected.matches("tone: stuff").count(),
            1,
            "the context lands only at the template's own slot"
        );
        // every wand ends with the no-tools guard: the run must answer from
        // the assembled input
        assert!(prompt.ends_with(NO_TOOLS_SUFFIX));

        let readme = readme_prompt("proj", "src/\n  main.rs", "");
        assert!(readme.contains("Project name: proj"));
        assert!(readme.contains("src/"));
        assert!(readme.ends_with(NO_TOOLS_SUFFIX));

        let summary = daily_summary_prompt("Oct 8", "- **repo**: things");
        assert!(summary.contains("Day: Oct 8"));
        assert!(summary.ends_with(NO_TOOLS_SUFFIX));

        let pr = pull_request_prompt(
            "main",
            "feature/pr",
            "abc123 add thing",
            "src/lib.rs",
            "let template = \"{context}\";",
            "tone: terse",
        );
        assert!(pr.contains("Base branch: main"));
        assert!(pr.contains("Head branch: feature/pr"));
        assert!(pr.contains("abc123 add thing"));
        assert!(pr.contains("src/lib.rs"));
        // a placeholder-looking token in the diff stays literal, and the
        // context lands only at the template's own slot
        assert!(
            pr.contains("let template = \"{context}\";"),
            "the diff must not be rewritten by a later replacement"
        );
        assert_eq!(pr.matches("tone: terse").count(), 1);
        assert!(pr.ends_with(NO_TOOLS_SUFFIX));

        match original {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }

    #[test]
    fn placeholder_fill_is_one_pass() {
        let filled = fill_placeholders(
            "files: {file_list}\ndiff: {diff}\ncontext: {context}",
            &[
                ("{file_list}", "a.rs"),
                ("{diff}", "format!(\"{context}\") // {file_list}"),
                ("{context}", "tone"),
            ],
        );
        assert!(filled.contains("format!(\"{context}\") // {file_list}"));
        assert!(filled.ends_with("context: tone"));
        assert_eq!(filled.matches("tone").count(), 1);
    }

    #[test]
    fn registry_lists_the_builder_templates() {
        assert_eq!(
            PROMPT_TEMPLATES.iter().map(|t| t.id).collect::<Vec<_>>(),
            [
                "commit-message",
                "readme",
                "daily-summary-all",
                "pull-request-description",
                "repo-tags",
                "repo-tags-batch"
            ]
        );
        // the registry's files are exactly the ones the builders load
        assert!(template_path("commit-message").is_some_and(|p| p.ends_with("commit-message.md")));
        assert!(template_path("readme").is_some_and(|p| p.ends_with("readme.md")));
        assert!(
            template_path("daily-summary-all").is_some_and(|p| p.ends_with("daily-summary-all.md"))
        );
        assert!(
            template_path("pull-request-description")
                .is_some_and(|p| p.ends_with("pull-request-description.md"))
        );
        assert!(template_path("repo-tags").is_some_and(|p| p.ends_with("repo-tags.md")));
        assert!(
            template_path("repo-tags-batch").is_some_and(|p| p.ends_with("repo-tags-batch.md"))
        );
        assert!(template_path("unknown").is_none());
        let pr = template_by_id("pull-request-description").expect("PR template registered");
        assert_eq!(pr.title, "Pull request description");
        assert_eq!(pr.file_name, "pull-request-description.md");
        assert_eq!(
            pr.placeholders,
            [
                "{base}",
                "{head}",
                "{commits}",
                "{file_list}",
                "{diff}",
                "{context}"
            ]
            .as_slice()
        );
        let tags = template_by_id("repo-tags").expect("repo tags template registered");
        assert_eq!(tags.title, "Repository tags");
        assert_eq!(tags.file_name, "repo-tags.md");
        assert_eq!(
            tags.placeholders,
            ["{repo_name}", "{repo_path}", "{existing_tags}", "{readme}"].as_slice()
        );
        let batch = template_by_id("repo-tags-batch").expect("batch repo tags registered");
        assert_eq!(batch.title, "Repository tags (batch)");
        assert_eq!(batch.file_name, "repo-tags-batch.md");
        assert_eq!(
            batch.placeholders,
            ["{repos}", "{existing_tags}"].as_slice()
        );
        // every default documents its own placeholders
        for template in PROMPT_TEMPLATES {
            assert!(
                !template.placeholders.is_empty(),
                "{} lists placeholders",
                template.id
            );
            for placeholder in template.placeholders {
                assert!(
                    template.default.contains(placeholder),
                    "{} default misses {placeholder}",
                    template.id
                );
            }
        }
    }

    #[test]
    fn repo_tags_builder_fills_readme_and_guards_tools() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().expect("scratch home");
        // SAFETY: process-global env, held only for this test's body; the
        // lock keeps the sibling builder tests from reading this HOME
        let original = std::env::var("HOME").ok();
        unsafe { std::env::set_var("HOME", home.path()) };

        let prompt = repo_tags_prompt(
            "my-app",
            "~/Developments/my-app",
            "A CLI for static sites. {repo_name}",
            "cli, static-sites, rust",
        );
        assert!(prompt.contains("Repository: my-app"));
        assert!(prompt.contains("Path: ~/Developments/my-app"));
        assert!(prompt.contains("Existing tags in the app: cli, static-sites, rust"));
        assert!(prompt.contains("README: A CLI for static sites. {repo_name}"));
        assert_eq!(
            prompt.matches("{repo_name}").count(),
            1,
            "a placeholder-looking token in the README stays literal"
        );
        assert!(prompt.ends_with(NO_TOOLS_SUFFIX));

        match original {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }

    #[test]
    fn an_old_stored_repo_tags_template_still_gets_path_and_vocabulary() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().expect("scratch home");
        // SAFETY: process-global env, held only for this test's body; the
        // lock keeps the sibling builder tests from reading this HOME
        let original = std::env::var("HOME").ok();
        unsafe { std::env::set_var("HOME", home.path()) };

        write_template("repo-tags", "Old body for {repo_name}:\n{readme}")
            .expect("write old template");
        let prompt = repo_tags_prompt(
            "my-app",
            "~/Developments/my-app",
            "README body",
            "cli, static-sites",
        );
        assert!(prompt.contains("Old body for my-app"));
        assert!(prompt.contains("README body"));
        assert!(prompt.contains("Repository path: ~/Developments/my-app"));
        assert!(prompt.contains("Existing tags in the app: cli, static-sites"));
        assert!(prompt.ends_with(NO_TOOLS_SUFFIX));

        match original {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }

    #[test]
    fn the_old_repo_tags_default_migrates_to_the_new_one() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().expect("scratch home");
        // SAFETY: process-global env, held only for this test's body; the
        // lock keeps the sibling builder tests from reading this HOME
        let original = std::env::var("HOME").ok();
        unsafe { std::env::set_var("HOME", home.path()) };

        write_template("repo-tags", OLD_REPO_TAGS_DEFAULT).expect("write old default");
        assert!(
            !is_customized("repo-tags"),
            "the superseded default is not a user customization"
        );
        let prompt = repo_tags_prompt("my-app", "~/x/my-app", "readme", "cli");
        let stored = read_template("repo-tags").expect("migrated template");
        assert_eq!(
            stored,
            template_by_id("repo-tags").expect("template").default,
            "the old default is rewritten to the new one"
        );
        assert!(prompt.contains("Existing tags in the app: cli"));
        assert!(!is_customized("repo-tags"));

        match original {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }

    #[test]
    fn repo_tags_batch_builder_gives_paths_and_keeps_tools_available() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().expect("scratch home");
        // SAFETY: process-global env, held only for this test's body; the
        // lock keeps the sibling builder tests from reading this HOME
        let original = std::env::var("HOME").ok();
        unsafe { std::env::set_var("HOME", home.path()) };

        let lines = "r01 | alpha | /x/alpha | /x/alpha/README.md | rust | old";
        let prompt = repo_tags_batch_prompt(lines, "cli, rust");
        assert!(prompt.contains(lines));
        assert!(prompt.contains("EXISTING TAGS IN THE APP: cli, rust"));
        assert!(
            prompt.to_lowercase().contains("read"),
            "the prompt tells the agent to read the README paths"
        );
        assert!(
            !prompt.contains("do not use any tools"),
            "the batch run needs the agent's file-reading tools"
        );
        assert!(!prompt.ends_with(NO_TOOLS_SUFFIX));

        match original {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }

    #[test]
    fn write_then_reset_round_trips_customization() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().expect("scratch home");
        // SAFETY: process-global env, held only for this test's body; the
        // lock keeps the sibling builder test from reading this HOME
        let original = std::env::var("HOME").ok();
        unsafe { std::env::set_var("HOME", home.path()) };

        assert!(!is_customized("readme"), "nothing written yet");
        write_template("readme", "custom body {repo_name}").expect("write");
        assert_eq!(
            read_template("readme").as_deref(),
            Some("custom body {repo_name}")
        );
        assert!(is_customized("readme"));
        reset_template("readme").expect("reset");
        assert!(!is_customized("readme"));
        assert_eq!(
            read_template("readme").as_deref(),
            template_by_id("readme").map(|t| t.default)
        );
        // unknown ids never touch the disk
        assert!(write_template("unknown", "x").is_err());
        assert!(reset_template("unknown").is_err());
        assert!(!is_customized("unknown"));

        match original {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}
