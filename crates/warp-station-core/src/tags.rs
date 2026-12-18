//! Automatic repository tags: README reads and content hashes, offline
//! language detection, derived root/folder/language tags, tag normalization,
//! tolerant AI-answer parsing, merge-only addition, and the README-hash cache
//! the AI tagger keeps beside the other regenerable caches.

use crate::repo_store::{ARCHIVED_TAG, FAVORITES_TAG};
use crate::scan::PLATFORM_TAG;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use warpui_kit_platform::config::Store;

/// Most README bytes read; a longer file is cut on a character boundary.
pub const README_MAX_BYTES: usize = 16_000;

/// Most tags accepted from one AI answer.
pub const MAX_AI_TAGS: usize = 8;

/// Most entries accepted in a batch answer's shared vocabulary.
pub const MAX_BATCH_VOCABULARY: usize = 64;

/// Longest normalized tag, in characters.
const MAX_TAG_CHARS: usize = 32;

/// A repository README: the capped decoded text and the stable content hash
/// the AI tag cache keys on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Readme {
    pub text: String,
    pub hash: String,
}

/// One repository in the all-repositories batch prompt. The model sees the
/// short id, the path and the README path (which it opens itself); the store
/// keeps the id → folder mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchTagRepo {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub readme_path: Option<String>,
    pub derived_tags: Vec<String>,
    pub current_tags: Vec<String>,
}

/// One repository's assignment in the parsed batch answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRepoAssignment {
    pub id: String,
    pub tags: Vec<String>,
}

/// The parsed answer of the all-repositories batch prompt: the shared
/// vocabulary and the per-repository assignments, sorted by id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchTagAnswer {
    pub vocabulary: Vec<String>,
    pub repos: Vec<BatchRepoAssignment>,
}

/// A root entry, with its lowercased name for case-insensitive matching.
struct RootEntry {
    lower: String,
    path: PathBuf,
}

fn root_entries(folder: &Path) -> Vec<RootEntry> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut root: Vec<RootEntry> = entries
        .flatten()
        .map(|entry| RootEntry {
            lower: entry.file_name().to_string_lossy().to_lowercase(),
            path: entry.path(),
        })
        .collect();
    root.sort_by(|a, b| a.lower.cmp(&b.lower).then_with(|| a.path.cmp(&b.path)));
    root
}

fn has_root_file(entries: &[RootEntry], name: &str) -> bool {
    entries
        .iter()
        .any(|entry| entry.lower == name && entry.path.is_file())
}

fn has_root_extension(entries: &[RootEntry], extensions: &[&str]) -> bool {
    entries.iter().any(|entry| {
        entry.path.is_file()
            && Path::new(&entry.lower)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| extensions.contains(&ext))
    })
}

fn has_root_or_src_extension(folder: &Path, entries: &[RootEntry], extensions: &[&str]) -> bool {
    if has_root_extension(entries, extensions) {
        return true;
    }
    let src = folder.join("src");
    if !src.is_dir() {
        return false;
    }
    has_root_extension(&root_entries(&src), extensions)
}

/// Root README files only, case-insensitive names, in priority order:
/// `readme.md`, `readme.markdown`, `readme.rst`, `readme.txt`, `readme`.
const README_PRIORITY: &[&str] = &[
    "readme.md",
    "readme.markdown",
    "readme.rst",
    "readme.txt",
    "readme",
];

/// The root README path the scan gives the batch prompt, in the same
/// priority order [read_readme] reads.
pub fn readme_path(folder: &Path) -> Option<PathBuf> {
    let entries = root_entries(folder);
    README_PRIORITY.iter().find_map(|wanted| {
        entries
            .iter()
            .find(|entry| entry.lower == *wanted && entry.path.is_file())
            .map(|entry| entry.path.clone())
    })
}

/// Reads the root README, capped at [`README_MAX_BYTES`] on a character
/// boundary, decoded lossily, and hashed with a stable FNV-1a 64-bit hex.
pub fn read_readme(folder: &Path) -> Option<Readme> {
    let path = readme_path(folder)?;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take((README_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    let mut end = bytes.len().min(README_MAX_BYTES);
    if bytes.len() > README_MAX_BYTES {
        // bytes[end] is the first byte left out; a continuation byte means end
        // sits inside a character, so walk back to that character's lead byte.
        while end > 0 && (bytes[end] & 0xC0) == 0x80 {
            end -= 1;
        }
    }
    let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
    Some(Readme {
        hash: fnv1a_64_hex(&text),
        text,
    })
}

fn fnv1a_64_hex(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Offline language detection from the repository's root manifests and
/// markers. First marker match wins; when no marker matches, root source
/// files decide if one language is strictly dominant with at least two files.
pub fn language_tag(folder: &Path) -> Option<String> {
    let entries = root_entries(folder);
    if has_root_file(&entries, "cargo.toml") {
        return Some("rust".into());
    }
    if has_root_extension(&entries, &["csproj", "sln", "slnx"]) {
        return Some("csharp".into());
    }
    if has_root_file(&entries, "go.mod") {
        return Some("go".into());
    }
    if [
        "pyproject.toml",
        "requirements.txt",
        "setup.py",
        "setup.cfg",
        "pipfile",
    ]
    .iter()
    .any(|name| has_root_file(&entries, name))
    {
        return Some("python".into());
    }
    if has_root_file(&entries, "package.json") {
        let typescript = has_root_file(&entries, "tsconfig.json")
            || has_root_or_src_extension(folder, &entries, &["ts", "tsx"]);
        return Some(
            if typescript {
                "typescript"
            } else {
                "javascript"
            }
            .into(),
        );
    }
    if has_root_file(&entries, "pom.xml") {
        return Some("java".into());
    }
    if has_root_file(&entries, "build.gradle") || has_root_file(&entries, "build.gradle.kts") {
        let kotlin = has_root_or_src_extension(folder, &entries, &["kt"]);
        return Some(if kotlin { "kotlin" } else { "java" }.into());
    }
    if has_root_file(&entries, "gemfile") {
        return Some("ruby".into());
    }
    if has_root_file(&entries, "mix.exs") {
        return Some("elixir".into());
    }
    if has_root_file(&entries, "composer.json") {
        return Some("php".into());
    }
    if has_root_file(&entries, "pubspec.yaml") {
        return Some("dart".into());
    }
    if has_root_file(&entries, "cmakelists.txt") {
        return Some("cpp".into());
    }
    if has_root_file(&entries, "package.swift")
        || entries
            .iter()
            .any(|entry| entry.lower.ends_with(".xcodeproj"))
    {
        return Some("swift".into());
    }
    if has_root_file(&entries, "build.zig") {
        return Some("zig".into());
    }
    fallback_language(&entries)
}

fn fallback_language(entries: &[RootEntry]) -> Option<String> {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for entry in entries {
        if !entry.path.is_file() {
            continue;
        }
        let Some(extension) = Path::new(&entry.lower)
            .extension()
            .and_then(|ext| ext.to_str())
        else {
            continue;
        };
        let Some(language) = source_language(extension) else {
            continue;
        };
        *counts.entry(language).or_default() += 1;
    }
    let max = counts.values().copied().max()?;
    if max < 2 {
        return None;
    }
    let mut leaders = counts.iter().filter(|(_, count)| **count == max);
    let (language, _) = leaders.next()?;
    if leaders.next().is_some() {
        return None;
    }
    Some(language.to_string())
}

fn source_language(extension: &str) -> Option<&'static str> {
    match extension {
        "rs" => Some("rust"),
        "cs" => Some("csharp"),
        "go" => Some("go"),
        "py" => Some("python"),
        "ts" | "tsx" => Some("typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "java" => Some("java"),
        "kt" | "kts" => Some("kotlin"),
        "rb" => Some("ruby"),
        "ex" | "exs" => Some("elixir"),
        "php" => Some("php"),
        "dart" => Some("dart"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Some("cpp"),
        "swift" => Some("swift"),
        "zig" => Some("zig"),
        _ => None,
    }
}

/// Tags derived from a repository's location and language, in order: scan
/// root, immediate parent folder, language. Reserved tags, duplicates and the
/// repository's own folder name are dropped.
pub fn derived_tags(repo: &Path, scan_root: Option<&Path>) -> Vec<String> {
    let repo_tag = repo
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .and_then(|name| normalize_tag(&name));
    let mut candidates: Vec<String> = Vec::new();

    if let Some(root) = scan_root
        && repo.starts_with(root)
        && repo != root
        && let Some(name) = root.file_name()
    {
        candidates.push(name.to_string_lossy().to_string());
    }
    if let Some(parent) = repo.parent()
        && let Some(name) = parent.file_name()
    {
        candidates.push(name.to_string_lossy().to_string());
    }
    if let Some(language) = language_tag(repo) {
        candidates.push(language);
    }

    let mut tags: Vec<String> = Vec::new();
    for candidate in candidates {
        let Some(tag) = normalize_tag(&candidate) else {
            continue;
        };
        if is_reserved_tag(&tag) {
            continue;
        }
        if repo_tag
            .as_deref()
            .is_some_and(|own| tag.eq_ignore_ascii_case(own))
        {
            continue;
        }
        if tags.iter().any(|known| known.eq_ignore_ascii_case(&tag)) {
            continue;
        }
        tags.push(tag);
    }
    tags
}

fn trim_tag_edges(value: &str) -> &str {
    value.trim_matches(|ch: char| ch == '-' || ch == '_')
}

/// Normalizes one tag: lowercase, whitespace to hyphens, keep unicode
/// alphanumerics plus `-` and `_`, collapse hyphen runs, trim the edges, and
/// cap at 32 characters on a character boundary. Empty results are `None`.
pub fn normalize_tag(raw: &str) -> Option<String> {
    let mut collapsed = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.to_lowercase().chars() {
        let mapped = if ch.is_whitespace() {
            Some('-')
        } else if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            Some(ch)
        } else {
            None
        };
        let Some(mapped) = mapped else {
            continue;
        };
        if mapped == '-' {
            if last_dash {
                continue;
            }
            last_dash = true;
        } else {
            last_dash = false;
        }
        collapsed.push(mapped);
    }
    let trimmed = trim_tag_edges(&collapsed);
    let capped: String = trimmed.chars().take(MAX_TAG_CHARS).collect();
    let final_tag = trim_tag_edges(&capped);
    if final_tag.is_empty() {
        None
    } else {
        Some(final_tag.to_string())
    }
}

/// Tags the app manages itself and a repo may not derive or receive from AI.
pub fn is_reserved_tag(tag: &str) -> bool {
    [FAVORITES_TAG, ARCHIVED_TAG, PLATFORM_TAG]
        .iter()
        .any(|reserved| tag.eq_ignore_ascii_case(reserved))
}

/// The app's current tag vocabulary as one prompt line: the distinct
/// non-reserved tags, in the order given, comma-separated. An empty
/// vocabulary reads as `(none yet)` so the prompt always names the slot.
pub fn format_tag_vocabulary(tags: &[String]) -> String {
    let mut seen: Vec<String> = Vec::new();
    for tag in tags {
        let trimmed = tag.trim();
        if trimmed.is_empty() || is_reserved_tag(trimmed) {
            continue;
        }
        if !seen.iter().any(|known| known.eq_ignore_ascii_case(trimmed)) {
            seen.push(trimmed.to_string());
        }
    }
    if seen.is_empty() {
        "(none yet)".to_string()
    } else {
        seen.join(", ")
    }
}

fn joined_tags_or_none(tags: &[String]) -> String {
    if tags.is_empty() {
        "(none)".to_string()
    } else {
        tags.join(", ")
    }
}

/// The `{repos}` block of the all-repositories batch prompt: one line per
/// repository, `id | name | folder | README path | derived tags | current tags`.
/// The prompt carries the README path, never its content; the agent reads it.
pub fn batch_repo_lines(repos: &[BatchTagRepo]) -> String {
    repos
        .iter()
        .map(|repo| {
            format!(
                "{} | {} | {} | {} | {} | {}",
                repo.id,
                repo.name,
                repo.folder,
                repo.readme_path.as_deref().unwrap_or("(no README)"),
                joined_tags_or_none(&repo.derived_tags),
                joined_tags_or_none(&repo.current_tags),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The first JSON array of strings anywhere in the answer, if there is one.
fn first_json_string_array(answer: &str) -> Option<Vec<String>> {
    for (index, ch) in answer.char_indices() {
        if ch != '[' {
            continue;
        }
        let mut stream =
            serde_json::Deserializer::from_str(&answer[index..]).into_iter::<Vec<String>>();
        if let Some(Ok(values)) = stream.next() {
            return Some(values);
        }
    }
    None
}

/// The first JSON object anywhere in the answer that carries a `repos` key.
fn first_json_object_with_repos(answer: &str) -> Option<serde_json::Value> {
    for (index, ch) in answer.char_indices() {
        if ch != '{' {
            continue;
        }
        let mut stream =
            serde_json::Deserializer::from_str(&answer[index..]).into_iter::<serde_json::Value>();
        if let Some(Ok(value)) = stream.next()
            && value.get("repos").is_some()
        {
            return Some(value);
        }
    }
    None
}

fn string_items(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn strip_numbering(token: &str) -> Option<&str> {
    let digits = token
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let rest = &token[digits..];
    let mut chars = rest.chars();
    match chars.next()? {
        '.' | ')' | ':' => Some(chars.as_str()),
        _ => None,
    }
}

fn clean_answer_token(raw: &str) -> String {
    let mut token = raw.trim();
    for _ in 0..4 {
        let before = token;
        token = token.trim();
        token = token.trim_start_matches(|ch: char| {
            matches!(ch, '-' | '*' | '•' | '·' | '+' | '"' | '\'' | '`')
        });
        token = token.trim();
        if let Some(rest) = strip_numbering(token) {
            token = rest.trim();
        }
        token = token.trim_end_matches(['"', '\'', '`']).trim();
        if token == before {
            break;
        }
    }
    token.to_string()
}

fn collect_tags(raw: impl IntoIterator<Item = String>) -> Vec<String> {
    collect_tags_limited(raw, MAX_AI_TAGS)
}

fn collect_tags_limited(raw: impl IntoIterator<Item = String>, limit: usize) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for token in raw {
        if tags.len() >= limit {
            break;
        }
        let Some(tag) = normalize_tag(&token) else {
            continue;
        };
        if is_reserved_tag(&tag) {
            continue;
        }
        if tags.iter().any(|known| known.eq_ignore_ascii_case(&tag)) {
            continue;
        }
        tags.push(tag);
    }
    tags
}

/// Parses the all-repositories batch answer: the first JSON object carrying a
/// `repos` key, with a `vocabulary` string array and either
/// `repos: { id: [tags] }` or `repos: [{ id, tags }]`. Assignments are sorted
/// by id; tags are normalized, deduplicated, reserved-skipped and capped like
/// any other AI answer. None means the answer was not usable and the caller
/// should retry once.
pub fn parse_batch_tags(answer: &str) -> Option<BatchTagAnswer> {
    let object = first_json_object_with_repos(answer)?;
    let vocabulary = object
        .get("vocabulary")
        .map(string_items)
        .map(|raw| collect_tags_limited(raw, MAX_BATCH_VOCABULARY))
        .unwrap_or_default();
    let mut by_id: BTreeMap<String, Vec<String>> = BTreeMap::new();
    match object.get("repos")? {
        serde_json::Value::Object(map) => {
            for (id, tags) in map {
                let id = id.trim();
                if id.is_empty() {
                    continue;
                }
                by_id
                    .entry(id.to_string())
                    .or_default()
                    .extend(collect_tags(string_items(tags)));
            }
        }
        serde_json::Value::Array(entries) => {
            for entry in entries {
                let Some(id) = entry
                    .get("id")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                else {
                    continue;
                };
                let tags = entry.get("tags").map(string_items).unwrap_or_default();
                by_id
                    .entry(id.to_string())
                    .or_default()
                    .extend(collect_tags(tags));
            }
        }
        _ => return None,
    }
    let repos = by_id
        .into_iter()
        .map(|(id, tags)| {
            let mut unique: Vec<String> = Vec::new();
            for tag in tags {
                if !unique.iter().any(|known| known.eq_ignore_ascii_case(&tag)) {
                    unique.push(tag);
                }
            }
            unique.truncate(MAX_AI_TAGS);
            BatchRepoAssignment { id, tags: unique }
        })
        .collect();
    Some(BatchTagAnswer { vocabulary, repos })
}

/// Parses an AI answer into at most [`MAX_AI_TAGS`] normalized tags. A JSON
/// array of strings is preferred anywhere in the text; otherwise lines and
/// commas are split and bullets, numbering, quotes and backticks stripped.
pub fn parse_ai_tags(answer: &str) -> Vec<String> {
    if let Some(values) = first_json_string_array(answer) {
        return collect_tags(values);
    }
    let mut raw_tokens: Vec<String> = Vec::new();
    for line in answer.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.starts_with("```") || trimmed_line.starts_with("~~~") {
            continue;
        }
        for part in trimmed_line.split(',') {
            let token = clean_answer_token(part);
            if !token.is_empty() {
                raw_tokens.push(token);
            }
        }
    }
    collect_tags(raw_tokens)
}

/// Appends tags that are not already present case-insensitively, skipping
/// empty and reserved ones. Existing tags are never removed; returns how many
/// tags were added.
pub fn merge_tags(existing: &mut Vec<String>, new: &[String]) -> usize {
    let mut added = 0;
    for tag in new {
        if tag.trim().is_empty() || is_reserved_tag(tag) {
            continue;
        }
        if existing.iter().any(|known| known.eq_ignore_ascii_case(tag)) {
            continue;
        }
        existing.push(tag.clone());
        added += 1;
    }
    added
}

/// One repository's AI tag cache record: the README hash its tags came from.
/// The tags themselves live in settings (`repos.repo_tags`), never here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct AiTagCacheEntry {
    pub readme_hash: String,
}

/// The README content-hash cache for AI-derived tags, keyed by repo folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct AiTagCache {
    pub repos: BTreeMap<String, AiTagCacheEntry>,
}

/// Loads the AI tag cache. A missing or corrupt file reads as empty; a corrupt
/// one logs a warning. The file is regenerable, so a failure never blocks work.
pub fn load_ai_tag_cache(path: &Path) -> AiTagCache {
    Store::<AiTagCache>::new(path.to_path_buf())
        .load()
        .unwrap_or_else(|err| {
            tracing::warn!("could not read {}: {err}", path.display());
            AiTagCache::default()
        })
}

/// Writes the AI tag cache, creating the parent folder first.
pub fn save_ai_tag_cache(path: &Path, cache: &AiTagCache) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| format!("{err}"))?;
    }
    Store::<AiTagCache>::new(path.to_path_buf())
        .save(cache)
        .map_err(|err| format!("{err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn read_readme_picks_priority_names_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("README.rst"), "rst");
        write(&dir.path().join("ReadMe.MARKDOWN"), "markdown");
        write(&dir.path().join("readme.txt"), "txt");
        let readme = read_readme(dir.path()).expect("a README");
        assert_eq!(readme.text, "markdown");
        assert_eq!(readme.hash, fnv1a_64_hex("markdown"));
        assert_eq!(readme.hash.len(), 16);
        assert!(readme.hash.chars().all(|ch| ch.is_ascii_hexdigit()));

        write(&dir.path().join("README.md"), "md wins");
        let readme = read_readme(dir.path()).expect("a README");
        assert_eq!(readme.text, "md wins");
        assert_eq!(readme.hash, fnv1a_64_hex("md wins"));
    }

    #[test]
    fn read_readme_falls_back_to_txt_then_extensionless() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("README"), "plain");
        assert_eq!(read_readme(dir.path()).unwrap().text, "plain");
        write(&dir.path().join("README.txt"), "text");
        assert_eq!(read_readme(dir.path()).unwrap().text, "text");
        std::fs::remove_file(dir.path().join("README.txt")).unwrap();
        std::fs::remove_file(dir.path().join("README")).unwrap();
        assert!(read_readme(dir.path()).is_none());
        // a directory called README.md is not a README file
        std::fs::create_dir_all(dir.path().join("README.md")).unwrap();
        assert!(read_readme(dir.path()).is_none());
    }

    #[test]
    fn read_readme_hashes_the_capped_decoded_text() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!("a{}", "é".repeat(9_000));
        write(&dir.path().join("README.md"), &text);
        let readme = read_readme(dir.path()).expect("a README");
        assert_eq!(readme.text.len(), README_MAX_BYTES - 1);
        assert!(readme.text.is_char_boundary(readme.text.len()));
        assert!(text.starts_with(&readme.text));
        assert_eq!(readme.hash, fnv1a_64_hex(&readme.text));

        let ascii = tempfile::tempdir().unwrap();
        write(
            &ascii.path().join("README.md"),
            &"x".repeat(README_MAX_BYTES + 100),
        );
        let readme = read_readme(ascii.path()).expect("a README");
        assert_eq!(readme.text.len(), README_MAX_BYTES);

        let empty = tempfile::tempdir().unwrap();
        write(&empty.path().join("README.md"), "");
        let readme = read_readme(empty.path()).expect("a README");
        assert_eq!(readme.text, "");
        assert_eq!(readme.hash, "cbf29ce484222325");
        assert_eq!(fnv1a_64_hex("hello"), "a430d84680aabd0b");
    }

    #[test]
    fn language_tag_reads_root_markers_in_priority_order() {
        let cases: &[(&str, &[&str], &str)] = &[
            ("rust", &["Cargo.toml"], "rust"),
            ("csharp csproj", &["App.csproj"], "csharp"),
            ("csharp solution", &["App.sln"], "csharp"),
            ("csharp slnx", &["App.slnx"], "csharp"),
            ("go", &["go.mod"], "go"),
            ("python pyproject", &["pyproject.toml"], "python"),
            ("python requirements", &["requirements.txt"], "python"),
            ("python setup", &["setup.py"], "python"),
            ("python setup.cfg", &["setup.cfg"], "python"),
            ("python pipfile", &["Pipfile"], "python"),
            ("javascript", &["package.json"], "javascript"),
            (
                "typescript tsconfig",
                &["package.json", "tsconfig.json"],
                "typescript",
            ),
            (
                "typescript root ts",
                &["package.json", "index.ts"],
                "typescript",
            ),
            (
                "typescript src tsx",
                &["package.json", "src/app.tsx"],
                "typescript",
            ),
            ("java maven", &["pom.xml"], "java"),
            ("java gradle", &["build.gradle"], "java"),
            (
                "kotlin gradle",
                &["build.gradle.kts", "src/Main.kt"],
                "kotlin",
            ),
            ("ruby", &["Gemfile"], "ruby"),
            ("elixir", &["mix.exs"], "elixir"),
            ("php", &["composer.json"], "php"),
            ("dart", &["pubspec.yaml"], "dart"),
            ("cpp", &["CMakeLists.txt"], "cpp"),
            ("swift package", &["Package.swift"], "swift"),
            (
                "swift xcodeproj",
                &["App.xcodeproj/project.pbxproj"],
                "swift",
            ),
            ("zig", &["build.zig"], "zig"),
        ];
        for (name, files, expected) in cases {
            let dir = tempfile::tempdir().unwrap();
            for file in *files {
                write(&dir.path().join(file), "");
            }
            assert_eq!(
                language_tag(dir.path()).as_deref(),
                Some(*expected),
                "case {name}"
            );
        }

        let priority = tempfile::tempdir().unwrap();
        write(&priority.path().join("package.json"), "{}");
        write(&priority.path().join("Cargo.toml"), "");
        assert_eq!(
            language_tag(priority.path()).as_deref(),
            Some("rust"),
            "first marker match wins"
        );
    }

    #[test]
    fn language_tag_falls_back_to_dominant_root_source_extensions() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("main.rs"), "");
        assert_eq!(language_tag(dir.path()), None, "one file is not enough");
        write(&dir.path().join("lib.rs"), "");
        assert_eq!(language_tag(dir.path()).as_deref(), Some("rust"));
        write(&dir.path().join("tool.py"), "");
        assert_eq!(language_tag(dir.path()).as_deref(), Some("rust"));
        write(&dir.path().join("script.py"), "");
        assert_eq!(language_tag(dir.path()), None, "a tie is not dominant");

        let nested = tempfile::tempdir().unwrap();
        write(&nested.path().join("main.rs"), "");
        write(&nested.path().join("lib.rs"), "");
        write(&nested.path().join("src/a.py"), "");
        write(&nested.path().join("src/b.py"), "");
        write(&nested.path().join("src/c.py"), "");
        assert_eq!(
            language_tag(nested.path()).as_deref(),
            Some("rust"),
            "only root files count in the fallback"
        );

        let marker_in_subdir = tempfile::tempdir().unwrap();
        write(&marker_in_subdir.path().join("src/Cargo.toml"), "");
        assert_eq!(
            language_tag(marker_in_subdir.path()),
            None,
            "markers must sit in the repository root"
        );
    }

    #[test]
    fn derived_tags_order_root_folder_language() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let repo = root.join("group").join("app");
        write(&repo.join("Cargo.toml"), "[package]\nname = \"app\"\n");
        assert_eq!(
            derived_tags(&repo, Some(&root)),
            vec!["work".to_string(), "group".to_string(), "rust".to_string()]
        );
    }

    #[test]
    fn derived_tags_skip_the_root_when_it_is_the_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("work").join("app");
        write(&repo.join("Cargo.toml"), "");
        assert_eq!(
            derived_tags(&repo, Some(&repo)),
            vec!["work".to_string(), "rust".to_string()]
        );
    }

    #[test]
    fn derived_tags_never_repeat_the_repo_name_or_reserved_tags() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        // folder tag equals the repo name: skip it
        let nested = root.join("app").join("app");
        write(&nested.join("Cargo.toml"), "");
        assert_eq!(
            derived_tags(&nested, Some(&root)),
            vec!["work".to_string(), "rust".to_string()]
        );
        // language tag equals the repo name: skip it too
        let rust_repo = root.join("rust");
        write(&rust_repo.join("Cargo.toml"), "");
        assert_eq!(
            derived_tags(&rust_repo, Some(&root)),
            vec!["work".to_string()]
        );
        // reserved root and folder names are dropped
        let favorites = tmp.path().join("favorites");
        let reserved_repo = favorites.join("Group").join("platform");
        write(&reserved_repo.join("Cargo.toml"), "");
        assert_eq!(
            derived_tags(&reserved_repo, Some(&favorites)),
            vec!["group".to_string(), "rust".to_string()]
        );
        // root and folder tags folding to the same case-sensitive value dedupe
        let case_root = tmp.path().join("Work");
        let case_repo = case_root.join("work").join("app");
        std::fs::create_dir_all(&case_repo).unwrap();
        assert_eq!(
            derived_tags(&case_repo, Some(&case_root)),
            vec!["work".to_string()]
        );
        // the repo's own folder name never becomes a root or folder tag
        let same = tmp.path().join("same").join("same");
        std::fs::create_dir_all(&same).unwrap();
        assert!(derived_tags(&same, Some(&tmp.path().join("same"))).is_empty());
    }

    #[test]
    fn derived_tags_ignore_a_scan_root_that_is_not_an_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("alpha").join("app");
        std::fs::create_dir_all(&repo).unwrap();
        let other = tmp.path().join("beta");
        assert_eq!(derived_tags(&repo, Some(&other)), vec!["alpha".to_string()]);
        assert_eq!(derived_tags(&repo, None), vec!["alpha".to_string()]);
    }

    #[test]
    fn normalize_tag_folds_whitespace_unicode_and_edges() {
        assert_eq!(normalize_tag("  Rust CLI  ").as_deref(), Some("rust-cli"));
        assert_eq!(normalize_tag("a---b").as_deref(), Some("a-b"));
        assert_eq!(
            normalize_tag("--Hello__World--").as_deref(),
            Some("hello__world")
        );
        assert_eq!(
            normalize_tag("Café Ünicode").as_deref(),
            Some("café-ünicode")
        );
        assert_eq!(normalize_tag("AI / ML").as_deref(), Some("ai-ml"));
        assert_eq!(normalize_tag("C++").as_deref(), Some("c"));
        assert_eq!(normalize_tag(""), None);
        assert_eq!(normalize_tag("   "), None);
        assert_eq!(normalize_tag("!!!"), None);
        assert_eq!(normalize_tag("---"), None);

        let long = "a".repeat(40);
        assert_eq!(normalize_tag(&long).unwrap().chars().count(), 32);
        let unicode = "é".repeat(40);
        assert_eq!(normalize_tag(&unicode).unwrap().chars().count(), 32);
        // cutting at 32 characters must not leave an edge hyphen behind
        let capped_edge = format!("{}-tail", "a".repeat(31));
        assert_eq!(
            normalize_tag(&capped_edge).as_deref(),
            Some("a".repeat(31).as_str())
        );
    }

    #[test]
    fn reserved_tags_are_the_app_managed_ones() {
        assert!(is_reserved_tag("favorites"));
        assert!(is_reserved_tag("Favorites"));
        assert!(is_reserved_tag("archived"));
        assert!(is_reserved_tag("platform"));
        assert!(is_reserved_tag("PLATFORM"));
        assert!(!is_reserved_tag("rust"));
        assert!(!is_reserved_tag("platforms"));
    }

    #[test]
    fn parse_ai_tags_prefers_the_first_json_string_array() {
        let answer = "Here are the tags:\n```json\n[\"Rust CLI\", \"Static Sites\", \"favorites\", \"rust-cli\", \"markdown\"]\n```\nThanks!";
        assert_eq!(
            parse_ai_tags(answer),
            vec!["rust-cli", "static-sites", "markdown"]
        );
        let mixed = "numbers [1, 2] then tags [\"cli\", \"markdown\"]";
        assert_eq!(parse_ai_tags(mixed), vec!["cli", "markdown"]);
        let object = "{\"tags\": [\"cli\", \"ai\"]}";
        assert_eq!(parse_ai_tags(object), vec!["cli", "ai"]);
        assert!(parse_ai_tags("[\"none\"?] []").is_empty());
    }

    #[test]
    fn parse_ai_tags_normalizes_skips_reserved_and_caps_at_eight() {
        let answer = r#"["Rust", "rust", "favorites", "code", "cli", "static-site", "markdown", "ai", "gpui", "desktop-app", "tray-app"]"#;
        assert_eq!(
            parse_ai_tags(answer),
            vec![
                "rust",
                "code",
                "cli",
                "static-site",
                "markdown",
                "ai",
                "gpui",
                "desktop-app"
            ]
        );
    }

    #[test]
    fn format_tag_vocabulary_dedupes_and_skips_reserved() {
        assert_eq!(
            format_tag_vocabulary(&[
                "Rust".into(),
                "cli".into(),
                "rust".into(),
                "favorites".into(),
                "platform".into(),
                " ".into(),
                "static-site".into()
            ]),
            "Rust, cli, static-site"
        );
        assert_eq!(format_tag_vocabulary(&[]), "(none yet)");
        assert_eq!(
            format_tag_vocabulary(&["archived".into(), "favorites".into()]),
            "(none yet)"
        );
    }

    #[test]
    fn parse_ai_tags_falls_back_to_tolerant_lists() {
        let answer =
            "```\n- Rust\n* CLI tools\n2. Static Site\n3) `markdown`\n\"AI\"\n- favorites\n```";
        assert_eq!(
            parse_ai_tags(answer),
            vec!["rust", "cli-tools", "static-site", "markdown", "ai"]
        );
        assert_eq!(
            parse_ai_tags("rust, cli, static site, , favorites"),
            vec!["rust", "cli", "static-site"]
        );
        assert!(parse_ai_tags("   ").is_empty());
    }

    #[test]
    fn merge_tags_appends_missing_nonreserved_tags_only() {
        let mut existing = vec![
            "favorites".to_string(),
            "manual".to_string(),
            "Rust".to_string(),
        ];
        let added = merge_tags(
            &mut existing,
            &[
                "rust".into(),
                "cli".into(),
                "".into(),
                "   ".into(),
                "Favorites".into(),
                "archived".into(),
                "platform".into(),
                "CLI".into(),
                "new-tag".into(),
            ],
        );
        assert_eq!(added, 2);
        assert_eq!(
            existing,
            vec!["favorites", "manual", "Rust", "cli", "new-tag"]
        );
    }

    #[test]
    fn ai_tag_cache_round_trips_and_creates_parent_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep").join("cache").join("ai_tags.json");
        let mut cache = AiTagCache::default();
        cache.repos.insert(
            "/repos/app".to_string(),
            AiTagCacheEntry {
                readme_hash: "0123456789abcdef".to_string(),
            },
        );
        save_ai_tag_cache(&path, &cache).expect("save");
        assert!(path.is_file());
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"schema_version\""));
        assert!(raw.contains("\"readme_hash\""));
        let loaded = load_ai_tag_cache(&path);
        assert_eq!(loaded, cache);
        assert_eq!(
            loaded
                .repos
                .get("/repos/app")
                .map(|entry| entry.readme_hash.as_str()),
            Some("0123456789abcdef")
        );
    }

    #[test]
    fn missing_or_corrupt_ai_tag_cache_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("cache").join("ai_tags.json");
        let loaded = load_ai_tag_cache(&missing);
        assert!(loaded.repos.is_empty());
        assert!(!missing.exists(), "a load never creates the cache file");

        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, "{definitely not json").unwrap();
        assert!(load_ai_tag_cache(&corrupt).repos.is_empty());
        assert_eq!(
            std::fs::read_to_string(&corrupt).unwrap(),
            "{definitely not json"
        );

        let unversioned = dir.path().join("old.json");
        std::fs::write(&unversioned, r#"{"repos":{}}"#).unwrap();
        assert!(load_ai_tag_cache(&unversioned).repos.is_empty());
        assert_eq!(
            std::fs::read_to_string(&unversioned).unwrap(),
            r#"{"repos":{}}"#
        );
    }

    #[test]
    fn save_ai_tag_cache_reports_a_failed_write() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "not a directory").unwrap();
        assert!(save_ai_tag_cache(&blocker.join("ai_tags.json"), &AiTagCache::default()).is_err());
    }

    #[test]
    fn readme_path_finds_the_same_file_read_readme_opens() {
        let dir = tempfile::tempdir().unwrap();
        assert!(readme_path(dir.path()).is_none());
        let readme = dir.path().join("README.TXT");
        std::fs::write(&readme, "hello").unwrap();
        assert_eq!(readme_path(dir.path()), Some(readme));
    }

    #[test]
    fn batch_repo_lines_name_paths_and_tags_in_a_stable_format() {
        let repos = vec![
            BatchTagRepo {
                id: "r01".into(),
                name: "alpha".into(),
                folder: "/x/alpha".into(),
                readme_path: Some("/x/alpha/README.md".into()),
                derived_tags: vec!["rust".into(), "cli".into()],
                current_tags: vec!["old".into()],
            },
            BatchTagRepo {
                id: "r02".into(),
                name: "beta".into(),
                folder: "/x/beta".into(),
                readme_path: None,
                derived_tags: Vec::new(),
                current_tags: Vec::new(),
            },
        ];
        let lines = batch_repo_lines(&repos);
        assert!(lines.contains("r01 | alpha | /x/alpha | /x/alpha/README.md | rust, cli | old"));
        assert!(lines.contains("r02 | beta | /x/beta | (no README) | (none) | (none)"));
    }

    #[test]
    fn batch_answer_parses_vocabulary_and_repo_assignments() {
        let answer = "Here is the batch:\n```json\n{\"vocabulary\":[\"Rust\",\"CLI\",\"favorites\",\"Rust\"],\"repos\":{\"r01\":[\"Rust\",\"tray-app\",\"favorites\"],\"r02\":[\"CLI\",\"rust\"]}}\n```\n";
        let parsed = parse_batch_tags(answer).expect("batch answer");
        assert_eq!(parsed.vocabulary, vec!["rust", "cli"]);
        assert_eq!(parsed.repos.len(), 2);
        let tags_of = |id: &str| {
            parsed
                .repos
                .iter()
                .find(|entry| entry.id == id)
                .map(|entry| entry.tags.clone())
        };
        assert_eq!(
            tags_of("r01"),
            Some(vec!["rust".to_string(), "tray-app".to_string()])
        );
        assert_eq!(
            tags_of("r02"),
            Some(vec!["cli".to_string(), "rust".to_string()])
        );
    }

    #[test]
    fn batch_answer_accepts_an_array_of_repo_assignments() {
        let answer = r#"{"vocabulary":["rust"],"repos":[{"id":"r01","tags":["rust","cli"]},{"id":"r02","tags":["cli"]}]}"#;
        let parsed = parse_batch_tags(answer).expect("batch answer");
        let tags_of = |id: &str| {
            parsed
                .repos
                .iter()
                .find(|entry| entry.id == id)
                .map(|entry| entry.tags.clone())
        };
        assert_eq!(
            tags_of("r01"),
            Some(vec!["rust".to_string(), "cli".to_string()])
        );
        assert_eq!(tags_of("r02"), Some(vec!["cli".to_string()]));
    }

    #[test]
    fn batch_answer_without_a_repos_object_is_unparseable() {
        assert!(parse_batch_tags("{\"vocabulary\":[\"rust\"]}").is_none());
        assert!(parse_batch_tags("no json here").is_none());
        let partial =
            parse_batch_tags("{\"vocabulary\":[\"rust\"],\"repos\":{\"r01\":[\"rust\"]}}")
                .expect("partial batch answer");
        assert_eq!(partial.repos.len(), 1);
        assert_eq!(
            partial.repos[0],
            BatchRepoAssignment {
                id: "r01".into(),
                tags: vec!["rust".into()]
            }
        );
    }
}
