//! Query-time live worktree scanning, line re-verification (`dropped_stale`),
//! and byte-budgeted cursor pagination.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path};
use std::time::Instant;

use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::exclusions::{ExclusionEngine, MAX_INDEXED_FILE_BYTES, is_generated_or_vendored};
use crate::git_objects::{
    GitDiffChange, diff_commits_with_deadline, is_git_deadline_err, resolve_commit_with_deadline,
    worktree_dirty_paths_kept,
};
use crate::graph_view::LiveStructure;
use crate::query::Deadline;
use crate::query_complete::{Cut, Gap, Unresolved};
use crate::query_walk::WorktreeWalk;
use crate::structure::{ExtractionOutcome, StructureExtractor};

/// Minimum allowed `byte_budget` for `find` responses (Spec §6).
pub const MIN_BYTE_BUDGET: usize = 128;
/// Default `byte_budget` for `find` responses.
pub const DEFAULT_BYTE_BUDGET: usize = 4_000;
/// Maximum allowed `byte_budget` for `find` responses.
pub const MAX_BYTE_BUDGET: usize = 64_000;
/// Maximum number of files scanned live per query.
pub const MAX_LIVE_SCAN_FILES: usize = 200;
/// Maximum wall time for live worktree scan per query.
pub const MAX_LIVE_SCAN_MS: u64 = 1_500;

/// Definitions and references of one changed file, for the graph view. `None` when the
/// file could not be parsed in time; `Some(None)` when it holds nothing to parse.
pub(crate) fn read_live_structure(
    worktree_root: &Path,
    rel: &str,
    extractor: &dyn StructureExtractor,
    deadline: Deadline<'_>,
) -> Result<Option<Option<LiveStructure>>, WeftonError> {
    let Some(bytes) = read_contained_regular_file(worktree_root, rel, MAX_INDEXED_FILE_BYTES)
    else {
        return Ok(Some(None));
    };
    if bytes.iter().take(8192).any(|&b| b == 0)
        || std::str::from_utf8(&bytes).is_err()
        || is_generated_or_vendored(rel, &bytes)
    {
        return Ok(Some(None));
    }
    match extractor
        .extract_with_deadline(rel, &bytes, Some(deadline.at))
        .require_containment()?
    {
        ExtractionOutcome::Extracted {
            symbols,
            refs,
            has_error,
            ..
        } => {
            // Error-recovery scraps are not the file: leave it unscanned.
            if has_error {
                return Ok(None);
            }
            Ok(Some(Some(LiveStructure {
                path: rel.to_owned(),
                symbols,
                refs,
            })))
        }
        ExtractionOutcome::UnsupportedLanguage => Ok(Some(None)),
        ExtractionOutcome::ParserFailed { .. } => Ok(None),
    }
}

/// Evidence for the first call at the strongest resolution rung of a caller.
/// The line used to seek the next caller is still the caller's declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallerSite {
    pub line: u32,
    pub end_line: u32,
    pub defined_at: String,
    pub spelling: String,
    pub is_test: bool,
    pub text: Option<String>,
}

/// Single result item in `data.results[]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindResultItem {
    pub path: String,
    pub line: u32,
    pub source: String,
    pub confidence: String,
    pub kind: Option<String>,
    pub name: Option<String>,
    pub rung: Option<String>,
    pub snippet: Option<String>,
    pub(crate) function: Option<String>,
    pub(crate) caller: Option<CallerSite>,
}

impl FindResultItem {
    pub fn to_json(&self, compact: bool) -> Value {
        if compact {
            return json!({
                "path": self.path,
                "line": self.line,
                "source": self.source,
                "confidence": self.confidence,
            });
        }
        let mut map = serde_json::Map::new();
        map.insert("path".into(), json!(self.path));
        map.insert("line".into(), json!(self.line));
        map.insert("source".into(), json!(self.source));
        map.insert("confidence".into(), json!(self.confidence));
        if let Some(ref k) = self.kind {
            map.insert("kind".into(), json!(k));
        }
        if let Some(ref n) = self.name {
            map.insert("name".into(), json!(n));
        }
        if let Some(ref r) = self.rung {
            map.insert("rung".into(), json!(r));
        }
        if let Some(name) = &self.function {
            map.insert("function".into(), json!(name));
        }
        if let Some(ref s) = self.snippet {
            map.insert("snippet".into(), json!(s));
        }
        if let Some(site) = &self.caller {
            map.insert("defined_at".into(), json!(site.defined_at));
            map.insert("call_line".into(), json!(site.line));
            if site.is_test {
                map.insert("test".into(), json!(true));
            }
            if let Some(text) = &site.text {
                map.insert("call".into(), json!(text));
            }
        }
        Value::Object(map)
    }

    pub fn sort_key(&self) -> (u8, &str, u32, &str, &str, &str) {
        let rank = match self.confidence.as_str() {
            "high" => 0,
            "medium" => 1,
            _ => 2,
        };
        (
            rank,
            self.path.as_str(),
            self.line,
            self.source.as_str(),
            self.name.as_deref().unwrap_or(""),
            self.kind.as_deref().unwrap_or(""),
        )
    }
}

/// Validate `byte_budget` is within `[128, 64000]`.
pub fn validate_byte_budget(budget: usize) -> Result<usize, WeftonError> {
    if !(MIN_BYTE_BUDGET..=MAX_BYTE_BUDGET).contains(&budget) {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "find_byte_budget_out_of_range",
            &format!(
                "byte budget {budget} must be between {MIN_BYTE_BUDGET} and {MAX_BYTE_BUDGET}"
            ),
            &format!("位元組預算 {budget} 必須介於 {MIN_BYTE_BUDGET} 與 {MAX_BYTE_BUDGET} 之間"),
        ));
    }
    Ok(budget)
}

/// Metadata accompanying a paginated `find` JSON envelope.
#[derive(Debug, Clone)]
pub struct EnvelopeMeta {
    pub index_state: String,
    pub index_commit: Option<String>,
    pub branch_commit: Option<String>,
    pub base_behind: bool,
    pub stale_paths: Vec<String>,
    pub unscanned_paths: Vec<String>,
    pub dropped_stale: u64,
    pub live_partial: bool,
    pub structure: String,
    pub(crate) gaps: Vec<Gap>,
    pub(crate) omitted: Vec<&'static str>,
    pub(crate) unresolved: Option<Unresolved>,
    /// The time limit cut the answer.
    pub(crate) cut: Option<Cut>,
}

/// Validate that `rel_path` stays strictly inside `worktree_root` with zero symlink traversal,
/// returning its `fs::Metadata` only if it is a regular file <= `max_bytes`.
fn contained_regular_file_meta(
    worktree_root: &Path,
    rel_path: &str,
    max_bytes: u64,
) -> Option<(std::path::PathBuf, fs::Metadata)> {
    if rel_path.is_empty() || rel_path.starts_with('/') || rel_path.starts_with('\\') {
        return None;
    }
    let canon_root = worktree_root.canonicalize().ok()?;
    let mut cur = canon_root.clone();
    for comp in Path::new(rel_path).components() {
        match comp {
            Component::Normal(part) => {
                cur.push(part);
                let meta = fs::symlink_metadata(&cur).ok()?;
                if meta.file_type().is_symlink() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let meta = fs::symlink_metadata(&cur).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let canon_file = cur.canonicalize().ok()?;
    if !canon_file.starts_with(&canon_root) {
        return None;
    }
    Some((canon_file, meta))
}

/// Safely read a regular file strictly contained inside `worktree_root` without following symlinks
/// and bounded by `max_bytes`.
pub(crate) fn read_contained_regular_file(
    worktree_root: &Path,
    rel_path: &str,
    max_bytes: u64,
) -> Option<Vec<u8>> {
    let (canon_file, lmeta) = contained_regular_file_meta(worktree_root, rel_path, max_bytes)?;
    let file = fs::File::open(&canon_file).ok()?;
    let fmeta = file.metadata().ok()?;
    if !fmeta.is_file() || fmeta.len() > max_bytes {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return None;
        }
    }
    #[cfg(not(unix))]
    let _ = lmeta;
    let mut buf = Vec::with_capacity(fmeta.len().min(64 * 1024) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

pub(crate) fn modified_stamp(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_nanos())
}

/// Result of deadline-bounded git live candidate discovery.
pub(crate) struct GitLiveDiscovery {
    pub candidates: Vec<String>,
    pub deleted: BTreeSet<String>,
    pub timed_out: bool,
    /// git failed, so some changes may not have been looked at.
    pub failed: bool,
    pub snapshot: String,
}

/// Collect git committed-HEAD-ahead and uncommitted dirty paths under a single shared deadline.
pub(crate) fn collect_git_live_candidates_bounded(
    worktree_root: &Path,
    effective_indexed_commit: Option<&str>,
    resolved_head: Option<&str>,
    exclusions: &ExclusionEngine,
    keep_in: Option<&Path>,
    deadline: Deadline<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> GitLiveDiscovery {
    let mut changed_set: BTreeSet<String> = BTreeSet::new();
    let mut deleted_set: BTreeSet<String> = BTreeSet::new();
    let timeout_out = |candidates: Vec<String>, deleted: BTreeSet<String>| GitLiveDiscovery {
        candidates,
        deleted,
        timed_out: true,
        failed: false,
        snapshot: String::new(),
    };
    let mut failed = false;
    if deadline.expired() {
        return timeout_out(Vec::new(), deleted_set);
    }
    if let Some(indexed_oid) = effective_indexed_commit {
        let head_res = match resolved_head {
            Some(oid) => Ok(oid.to_owned()),
            None => {
                resolve_commit_with_deadline(worktree_root, "HEAD", deadline.git_deadline(), whose)
            }
        };
        match head_res {
            Ok(head_oid) if head_oid != indexed_oid => {
                match diff_commits_with_deadline(
                    worktree_root,
                    indexed_oid,
                    &head_oid,
                    deadline.git_deadline(),
                    whose,
                ) {
                    Ok(changes) => {
                        for ch in changes {
                            if deadline.expired() {
                                return timeout_out(Vec::new(), deleted_set);
                            }
                            match ch {
                                GitDiffChange::Added { path: p }
                                | GitDiffChange::Modified { path: p } => {
                                    changed_set.insert(p);
                                }
                                GitDiffChange::Deleted { path: p } => {
                                    deleted_set.insert(p);
                                }
                                GitDiffChange::Renamed { old_path, new_path } => {
                                    deleted_set.insert(old_path);
                                    changed_set.insert(new_path);
                                }
                                GitDiffChange::Copied { new_path, .. } => {
                                    changed_set.insert(new_path);
                                }
                            }
                        }
                    }
                    Err(err) if is_git_deadline_err(&err) => {
                        return timeout_out(Vec::new(), deleted_set);
                    }
                    Err(_) => failed = true,
                }
            }
            Err(err) if is_git_deadline_err(&err) => return timeout_out(Vec::new(), deleted_set),
            Err(_) => failed = true,
            Ok(_) => {}
        }
    }
    if deadline.expired() {
        return timeout_out(Vec::new(), deleted_set);
    }
    match worktree_dirty_paths_kept(worktree_root, keep_in, deadline.git_deadline(), whose) {
        Ok((dirty_changed, dirty_deleted)) => {
            for p in dirty_changed {
                if deadline.expired() {
                    return timeout_out(Vec::new(), deleted_set);
                }
                deleted_set.remove(&p);
                changed_set.insert(p);
            }
            for d in dirty_deleted {
                if deadline.expired() {
                    return timeout_out(Vec::new(), deleted_set);
                }
                changed_set.remove(&d);
                deleted_set.insert(d);
            }
        }
        Err(err) if is_git_deadline_err(&err) => return timeout_out(Vec::new(), deleted_set),
        Err(_) => failed = true,
    }

    let mut snapshot = Sha256::new();
    for path in &deleted_set {
        if deadline.expired() {
            return timeout_out(Vec::new(), deleted_set);
        }
        snapshot.update(b"D");
        snapshot.update((path.len() as u64).to_le_bytes());
        snapshot.update(path.as_bytes());
    }
    let mut filtered = Vec::new();
    for p in changed_set {
        if deadline.expired() {
            return timeout_out(filtered, deleted_set);
        }
        if let Some((_, meta)) =
            contained_regular_file_meta(worktree_root, &p, MAX_INDEXED_FILE_BYTES)
            && exclusions
                .classify_metadata(worktree_root, &p, meta.is_file(), meta.len())
                .is_none()
            && !exclusions.live_content_secret(worktree_root, &p, meta.len())
        {
            snapshot.update(b"M");
            snapshot.update((p.len() as u64).to_le_bytes());
            snapshot.update(p.as_bytes());
            snapshot.update(meta.len().to_le_bytes());
            snapshot.update(modified_stamp(&meta).to_le_bytes());
            filtered.push(p);
        }
    }
    GitLiveDiscovery {
        candidates: filtered,
        deleted: deleted_set,
        timed_out: false,
        failed,
        snapshot: crate::query_cursor::digest(&[&snapshot.finalize()]),
    }
}

/// Collect candidate live paths to scan (bounded helper for external/compatibility callers).
pub fn collect_live_candidates(
    worktree_root: &Path,
    index_absent: bool,
    effective_indexed_commit: Option<&str>,
    exclusions: &ExclusionEngine,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> (Vec<String>, BTreeSet<String>) {
    let deadline =
        Deadline::from(Instant::now() + std::time::Duration::from_millis(MAX_LIVE_SCAN_MS));
    if !index_absent && worktree_root.join(".git").exists() {
        let d = collect_git_live_candidates_bounded(
            worktree_root,
            effective_indexed_commit,
            None,
            exclusions,
            None,
            deadline,
            whose,
        );
        return (d.candidates, d.deleted);
    }
    let mut walk = WorktreeWalk::new(worktree_root, exclusions, None, deadline);
    let mut paths = Vec::new();
    while paths.len() < MAX_LIVE_SCAN_FILES
        && let Ok(Some(key)) = walk.next_file()
    {
        paths.push(key.path);
    }
    (paths, BTreeSet::new())
}

/// Verify an indexed `(path, line, needle)` still exists in `worktree_root`; returns `false` if stale/deleted.
pub fn verify_live_line(
    worktree_root: &Path,
    path: &str,
    line: u32,
    expected_needle: Option<&str>,
) -> bool {
    verify_live_line_bounded(worktree_root, path, line, expected_needle, None).unwrap_or(false)
}

/// Deadline-aware worktree line verification; returns `Err(())` if `deadline` expired mid-check.
pub(crate) fn verify_live_line_bounded(
    worktree_root: &Path,
    path: &str,
    line: u32,
    expected_needle: Option<&str>,
    deadline: Option<Deadline<'_>>,
) -> Result<bool, ()> {
    if deadline.is_some_and(Deadline::expired) {
        return Err(());
    }
    let Some(bytes) = read_contained_regular_file(worktree_root, path, MAX_INDEXED_FILE_BYTES)
    else {
        return Ok(false);
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(false);
    };
    if line == 0 {
        return Ok(true);
    }
    let target_idx = (line - 1) as usize;
    for (idx, actual) in text.lines().enumerate() {
        if idx % 256 == 0 && deadline.is_some_and(Deadline::expired) {
            return Err(());
        }
        if idx == target_idx {
            return Ok(match expected_needle {
                Some(needle) if !needle.is_empty() => actual.contains(needle),
                _ => true,
            });
        }
    }
    Ok(false)
}

/// Outcome of scanning a single live file under a shared deadline.
pub(crate) enum LiveFileScan {
    Done(Vec<FindResultItem>),
    TimedOut,
    Failed,
}

/// Scan a single live worktree file under a shared `deadline`, enforcing parser containment
/// and deadline checks inside every line loop and isolated child wait.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scan_single_live_file(
    worktree_root: &Path,
    rel: &str,
    query_mode: &str,
    needle: &str,
    re: Option<&Regex>,
    extractor: &dyn StructureExtractor,
    deadline: Deadline<'_>,
) -> Result<LiveFileScan, WeftonError> {
    if deadline.expired() {
        return Ok(LiveFileScan::TimedOut);
    }
    let mut results = Vec::new();
    if query_mode == "files" {
        if re.map_or_else(|| rel.contains(needle), |r| r.is_match(rel)) {
            results.push(FindResultItem {
                function: None,
                caller: None,
                path: rel.to_owned(),
                line: 0,
                source: "live".into(),
                confidence: "high".into(),
                kind: Some("file".into()),
                name: Some(rel.to_owned()),
                rung: None,
                snippet: None,
            });
        }
        return Ok(LiveFileScan::Done(results));
    }

    let Some(bytes) = read_contained_regular_file(worktree_root, rel, MAX_INDEXED_FILE_BYTES)
    else {
        return Ok(LiveFileScan::Done(results));
    };
    if bytes.iter().take(8192).any(|&b| b == 0) || is_generated_or_vendored(rel, &bytes) {
        return Ok(LiveFileScan::Done(results));
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(LiveFileScan::Done(results));
    };

    if matches!(query_mode, "text" | "related" | "search") {
        for (i, line) in text.lines().enumerate() {
            if i % 256 == 0 && deadline.expired() {
                return Ok(LiveFileScan::TimedOut);
            }
            let matched = match re {
                Some(r) => r.is_match(line),
                None => !needle.is_empty() && line.contains(needle),
            };
            if matched {
                results.push(FindResultItem {
                    function: None,
                    caller: None,
                    path: rel.to_owned(),
                    line: (i + 1) as u32,
                    source: "live".into(),
                    confidence: "high".into(),
                    kind: Some("text".into()),
                    name: None,
                    rung: None,
                    snippet: Some(trim_snippet(line)),
                });
            }
        }
    }
    match query_mode {
        "symbol" | "outline" | "search" => {
            match extractor
                .extract_with_deadline(rel, &bytes, Some(deadline.at))
                .require_containment()?
            {
                ExtractionOutcome::Extracted {
                    symbols, has_error, ..
                } => {
                    if has_error {
                        return Ok(if query_mode == "search" {
                            LiveFileScan::Done(results)
                        } else {
                            LiveFileScan::Failed
                        });
                    }
                    for sym in symbols {
                        if deadline.expired() {
                            return Ok(LiveFileScan::TimedOut);
                        }
                        let ok = query_mode == "outline" && (needle.is_empty() || rel == needle)
                            || (matches!(query_mode, "symbol" | "search")
                                && (sym.name == needle
                                    || sym.qualified_name == needle
                                    || needle.contains("::")
                                        && sym
                                            .qualified_name
                                            .strip_suffix(needle)
                                            .is_some_and(|prefix| prefix.ends_with("::"))));
                        if ok {
                            results.push(FindResultItem {
                                function: None,
                                caller: None,
                                path: rel.to_owned(),
                                line: sym.line,
                                source: "live".into(),
                                confidence: "high".into(),
                                kind: Some(sym.kind.as_str().into()),
                                name: Some(sym.qualified_name),
                                rung: Some("exact".into()),
                                snippet: text
                                    .lines()
                                    .nth(sym.line.saturating_sub(1) as usize)
                                    .map(trim_snippet),
                            });
                        }
                    }
                }
                ExtractionOutcome::ParserFailed { .. } if query_mode == "search" => {}
                ExtractionOutcome::ParserFailed { reason } => {
                    return Ok(if reason == "parser_timeout" || deadline.expired() {
                        LiveFileScan::TimedOut
                    } else {
                        LiveFileScan::Failed
                    });
                }
                ExtractionOutcome::UnsupportedLanguage => {
                    if matches!(query_mode, "symbol" | "search") && !needle.is_empty() {
                        for (i, line) in text.lines().enumerate() {
                            if i % 256 == 0 && deadline.expired() {
                                return Ok(LiveFileScan::TimedOut);
                            }
                            if looks_like_definition_line(line, needle) {
                                results.push(FindResultItem {
                                    function: None,
                                    caller: None,
                                    path: rel.to_owned(),
                                    line: (i + 1) as u32,
                                    source: "live".into(),
                                    confidence: "lead".into(),
                                    kind: Some("symbol".into()),
                                    name: Some(needle.to_owned()),
                                    rung: Some("name".into()),
                                    snippet: Some(trim_snippet(line)),
                                });
                            }
                        }
                    }
                }
            }
        }
        // A reference to the name is not a callee of it.
        "callees" => {}
        "refs" | "callers" | "impact" => {
            match extractor
                .extract_with_deadline(rel, &bytes, Some(deadline.at))
                .require_containment()?
            {
                ExtractionOutcome::Extracted {
                    refs, has_error, ..
                } => {
                    if has_error {
                        return Ok(LiveFileScan::Failed);
                    }
                    for r in refs {
                        if deadline.expired() {
                            return Ok(LiveFileScan::TimedOut);
                        }
                        if r.name == needle || r.name.ends_with(&format!("::{needle}")) {
                            results.push(FindResultItem {
                                function: r.caller_qualified_name,
                                caller: None,
                                path: rel.to_owned(),
                                line: r.line,
                                source: "live".into(),
                                confidence: "lead".into(),
                                kind: Some(r.kind.as_str().into()),
                                name: Some(r.name),
                                rung: Some("name".into()),
                                snippet: text
                                    .lines()
                                    .nth(r.line.saturating_sub(1) as usize)
                                    .map(trim_snippet),
                            });
                        }
                    }
                }
                ExtractionOutcome::ParserFailed { reason } => {
                    return Ok(if reason == "parser_timeout" || deadline.expired() {
                        LiveFileScan::TimedOut
                    } else {
                        LiveFileScan::Failed
                    });
                }
                ExtractionOutcome::UnsupportedLanguage => {
                    if !needle.is_empty() {
                        for (i, line) in text.lines().enumerate() {
                            if i % 256 == 0 && deadline.expired() {
                                return Ok(LiveFileScan::TimedOut);
                            }
                            if line.contains(needle) {
                                results.push(FindResultItem {
                                    function: None,
                                    caller: None,
                                    path: rel.to_owned(),
                                    line: (i + 1) as u32,
                                    source: "live".into(),
                                    confidence: "lead".into(),
                                    kind: Some(query_mode.into()),
                                    name: Some(needle.to_owned()),
                                    rung: Some("name".into()),
                                    snippet: Some(trim_snippet(line)),
                                });
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(LiveFileScan::Done(results))
}

/// Scan up to `max_files` live files within `max_ms` wall time, enforcing the shared deadline.
#[allow(clippy::too_many_arguments)]
pub fn scan_live_files(
    worktree_root: &Path,
    candidates: &[String],
    query_mode: &str,
    needle: &str,
    is_regex: bool,
    extractor: &dyn StructureExtractor,
    max_files: usize,
    max_ms: u64,
) -> Result<(Vec<FindResultItem>, Vec<String>), WeftonError> {
    let deadline = Deadline::from(Instant::now() + std::time::Duration::from_millis(max_ms));
    let re = if is_regex && !needle.is_empty() {
        Some(Regex::new(needle).map_err(|e| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "find_invalid_regex",
                &format!("invalid regular expression: {e}"),
                &format!("無效的正規表示式：{e}"),
            )
        })?)
    } else {
        None
    };

    let mut results = Vec::new();
    let mut unscanned = Vec::new();
    for (idx, rel) in candidates.iter().enumerate() {
        if idx >= max_files || deadline.expired() {
            unscanned.extend(candidates[idx..].iter().cloned());
            break;
        }
        match scan_single_live_file(
            worktree_root,
            rel,
            query_mode,
            needle,
            re.as_ref(),
            extractor,
            deadline,
        )? {
            LiveFileScan::Done(items) => results.extend(items),
            LiveFileScan::Failed => unscanned.push(rel.clone()),
            LiveFileScan::TimedOut => {
                unscanned.extend(candidates[idx..].iter().cloned());
                break;
            }
        }
    }
    Ok((results, unscanned))
}

fn looks_like_definition_line(line: &str, needle: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains(needle) {
        return false;
    }
    let prefixes = [
        "pub fn ",
        "fn ",
        "pub struct ",
        "struct ",
        "pub enum ",
        "enum ",
        "pub trait ",
        "trait ",
        "pub const ",
        "const ",
        "pub mod ",
        "mod ",
        "def ",
        "class ",
        "func ",
        "function ",
        "export function ",
        "export class ",
        "interface ",
        "type ",
    ];
    prefixes.iter().any(|p| trimmed.starts_with(p))
}

pub fn trim_snippet(line: &str) -> String {
    let t = line.trim_end_matches(['\r', '\n']);
    if t.len() <= 200 {
        return t.to_owned();
    }
    let mut end = 200;
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    t[..end].to_owned()
}
