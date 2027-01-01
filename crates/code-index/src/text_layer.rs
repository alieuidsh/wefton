//! Layer I1 text and identifier search.
//!
//! - Contentless SQLite FTS5 trigram index (`trigrams`, zero file text stored in the DB).
//! - Identifier index (`idents`, tokens split on camelCase, PascalCase, underscore, digits).
//! - Backend trait with injected tokenizer + schema-part version string (matching `wefton-library`).
//! - Sound `regex-syntax` prefilter narrowing candidate files before exact regex matching,
//!   falling back to full candidate scan whenever usable trigrams cannot be guaranteed (zero false negatives).
//! - Worktree snippet reading with SHA-256 content verification so mutated worktree lines are
//!   never attributed to the indexed commit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

use regex::Regex;
use regex_syntax::hir::{Class, Hir, HirKind};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::git_objects::read_blob;
use crate::schema::{TEXT_SCHEMA_PART, sqlite_err};

/// Maximum UTF-8 bytes returned for a single snippet line.
pub const MAX_SNIPPET_BYTES: usize = 240;

/// Injected identifier tokenizer signature (parallels `crates/library/src/keyword/mod.rs`).
pub type IdentTokenize = fn(&str) -> Vec<String>;

/// Metadata for a single indexed candidate file stored in the `files` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFileRow {
    pub file_id: i64,
    pub path: String,
    pub blob_id: String,
    pub content_sha256: String,
    pub layer: String,
}

/// One text-search match at `(path, line)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextMatch {
    pub path: String,
    pub line: u32,
    pub snippet: String,
    /// True when the worktree file has diverged from `files.content_sha256` (snippet is NOT attributed
    /// to the mutated worktree; it is either omitted or marked stale).
    pub worktree_stale: bool,
}

/// Source used to read file text when verifying candidate matches and building snippets.
pub enum ContentSource<'a> {
    /// Read from the worktree ONLY after verifying `sha256(bytes) == files.content_sha256`.
    /// If the worktree file was mutated or deleted, the file is recorded in `stale_paths` and
    /// mutated worktree text is NEVER attributed to the indexed commit.
    VerifiedWorktree { worktree_root: &'a Path },
    /// Read directly from git objects at the indexed commit (authoritative for clean commit queries).
    GitObjects { repo_root: &'a Path },
}

/// Result of a Layer I1 literal or regex query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSearchOutput {
    pub matches: Vec<TextMatch>,
    pub used_prefilter: bool,
    pub candidate_files: usize,
    pub stale_paths: Vec<String>,
}

/// Pluggable Layer I1 text-index backend (matches `wefton-library::keyword::KeywordBackend` pattern).
pub trait TextIndexBackend {
    fn schema_part(&self) -> &'static str;
    fn index_file(&self, conn: &Connection, file_id: i64, content: &str)
    -> Result<(), WeftonError>;
    fn candidate_files_for_literal(
        &self,
        conn: &Connection,
        literal: &str,
    ) -> Result<(Vec<IndexedFileRow>, bool), WeftonError>;
    fn candidate_files_for_regex(
        &self,
        conn: &Connection,
        pattern: &str,
    ) -> Result<(Vec<IndexedFileRow>, bool), WeftonError>;
    fn search_ident_tokens(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, u32)>, WeftonError>;
}

/// Default SQLite contentless FTS5 trigram + `idents` backend.
#[derive(Clone, Copy, Debug)]
pub struct Fts5TrigramBackend {
    tokenize: IdentTokenize,
}

impl Fts5TrigramBackend {
    pub fn new(tokenize: IdentTokenize) -> Self {
        Self { tokenize }
    }
}

impl Default for Fts5TrigramBackend {
    fn default() -> Self {
        Self::new(split_identifiers)
    }
}

/// Compute lowercase hex SHA-256 of raw file bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Split source text into lowercased identifier tokens across underscores, camelCase,
/// PascalCase, acronym boundaries (`HTTPServer` -> `http`, `server`), and digit transitions.
pub fn split_identifiers(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |tok: String| {
        if tok.len() >= 2 && tok.as_bytes()[0].is_ascii_alphabetic() && seen.insert(tok.clone()) {
            tokens.push(tok);
        }
    };

    for raw in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if raw.is_empty() {
            continue;
        }
        let whole = raw.trim_matches('_');
        if whole.is_empty() {
            continue;
        }
        push(whole.to_ascii_lowercase());
        for part in whole.split('_').filter(|p| !p.is_empty()) {
            push(part.to_ascii_lowercase());
            for piece in split_camel_and_digits(part) {
                push(piece.to_ascii_lowercase());
            }
        }
    }
    tokens
}

fn split_camel_and_digits(word: &str) -> Vec<String> {
    let chars: Vec<char> = word.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut start = 0usize;
    for i in 1..chars.len() {
        let prev = chars[i - 1];
        let curr = chars[i];
        let next = chars.get(i + 1).copied();
        let camel_boundary = prev.is_ascii_lowercase() && curr.is_ascii_uppercase();
        let acronym_end = prev.is_ascii_uppercase()
            && curr.is_ascii_uppercase()
            && next.is_some_and(|n| n.is_ascii_lowercase());
        let digit_boundary = prev.is_ascii_digit() != curr.is_ascii_digit();
        if camel_boundary || acronym_end || digit_boundary {
            parts.push(chars[start..i].iter().collect());
            start = i;
        }
    }
    parts.push(chars[start..].iter().collect());
    parts
}

impl TextIndexBackend for Fts5TrigramBackend {
    fn schema_part(&self) -> &'static str {
        TEXT_SCHEMA_PART
    }

    fn index_file(
        &self,
        conn: &Connection,
        file_id: i64,
        content: &str,
    ) -> Result<(), WeftonError> {
        conn.execute(
            "INSERT INTO trigrams(rowid, body) VALUES (?1, ?2)",
            params![file_id, content],
        )
        .map_err(|e| sqlite_err("index_trigram_insert_failed", e))?;

        // `idents` keeps the first line of each unique lowercased token per file (`PRIMARY KEY (token, file_id)`),
        // used as a file-level candidate & lexical ranking index (`find related`); full multi-line matches
        // use the `trigrams` FTS5 prefilter plus line-by-line verification.
        let mut seen_in_file: BTreeSet<String> = BTreeSet::new();
        let mut stmt = conn
            .prepare("INSERT OR IGNORE INTO idents(token, file_id, line) VALUES (?1, ?2, ?3)")
            .map_err(|e| sqlite_err("index_ident_prepare_failed", e))?;
        for (idx, line) in content.lines().enumerate() {
            let line_no = (idx + 1) as i64;
            for tok in (self.tokenize)(line) {
                if seen_in_file.insert(tok.clone()) {
                    stmt.execute(params![tok, file_id, line_no])
                        .map_err(|e| sqlite_err("index_ident_insert_failed", e))?;
                }
            }
        }
        Ok(())
    }

    fn candidate_files_for_literal(
        &self,
        conn: &Connection,
        literal: &str,
    ) -> Result<(Vec<IndexedFileRow>, bool), WeftonError> {
        match literal_prefilter_query(literal) {
            Some(fts_query) => Ok((query_candidates_fts(conn, &fts_query)?, true)),
            None => Ok((all_text_indexed_files(conn)?, false)),
        }
    }

    fn candidate_files_for_regex(
        &self,
        conn: &Connection,
        pattern: &str,
    ) -> Result<(Vec<IndexedFileRow>, bool), WeftonError> {
        match regex_prefilter_query(pattern)? {
            Some(fts_query) => Ok((query_candidates_fts(conn, &fts_query)?, true)),
            None => Ok((all_text_indexed_files(conn)?, false)),
        }
    }

    fn search_ident_tokens(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, u32)>, WeftonError> {
        let tokens = (self.tokenize)(query);
        if tokens.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut counts: BTreeMap<(String, u32), usize> = BTreeMap::new();
        let mut stmt = conn
            .prepare(
                "SELECT files.path, idents.line \
                 FROM idents JOIN files ON files.file_id = idents.file_id \
                 WHERE idents.token = ?1 AND files.is_tombstone = 0",
            )
            .map_err(|e| sqlite_err("index_ident_query_failed", e))?;
        for tok in &tokens {
            let rows = stmt
                .query_map(params![tok], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
                })
                .map_err(|e| sqlite_err("index_ident_query_failed", e))?;
            for row in rows {
                let key = row.map_err(|e| sqlite_err("index_ident_query_failed", e))?;
                *counts.entry(key).or_insert(0) += 1;
            }
        }
        let mut ranked: Vec<((String, u32), usize)> = counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(limit);
        Ok(ranked.into_iter().map(|(k, _)| k).collect())
    }
}

fn all_text_indexed_files(conn: &Connection) -> Result<Vec<IndexedFileRow>, WeftonError> {
    text_files(conn, None)
}

/// After a graph drop all retained files are I0. Read a bounded keyset
/// batch from the file inventory; the verifier skips generated content.
pub(crate) fn text_files(
    conn: &Connection,
    fallback: Option<(&str, bool, usize)>,
) -> Result<Vec<IndexedFileRow>, WeftonError> {
    let (path, done, limit) = fallback.unwrap_or(("", false, 0));
    let layers = if fallback.is_some() {
        ""
    } else {
        "AND layer IN ('I1', 'I2')"
    };
    let mut stmt = conn
        .prepare(&format!(
            "SELECT file_id, path, blob_id, content_sha256, layer FROM files
             WHERE is_tombstone = 0 {layers} AND path >= ?1 AND (?2=0 OR path > ?1)
             ORDER BY path ASC LIMIT ?3"
        ))
        .map_err(|e| sqlite_err("index_files_query_failed", e))?;
    let rows = stmt
        .query_map(
            rusqlite::params![path, done, if limit == 0 { -1 } else { limit as i64 }],
            |r| {
                Ok(IndexedFileRow {
                    file_id: r.get(0)?,
                    path: r.get(1)?,
                    blob_id: r.get(2)?,
                    content_sha256: r.get(3)?,
                    layer: r.get(4)?,
                })
            },
        )
        .map_err(|e| sqlite_err("index_files_query_failed", e))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| sqlite_err("index_files_query_failed", e))
}

fn query_candidates_fts(
    conn: &Connection,
    fts_query: &str,
) -> Result<Vec<IndexedFileRow>, WeftonError> {
    let mut stmt = conn
        .prepare(
            "SELECT files.file_id, files.path, files.blob_id, files.content_sha256, files.layer \
             FROM trigrams JOIN files ON files.file_id = trigrams.rowid \
             WHERE trigrams MATCH ?1 AND files.is_tombstone = 0 AND files.layer IN ('I1', 'I2') \
             ORDER BY files.path ASC",
        )
        .map_err(|e| sqlite_err("index_trigram_query_failed", e))?;
    let rows = stmt
        .query_map(params![fts_query], |r| {
            Ok(IndexedFileRow {
                file_id: r.get(0)?,
                path: r.get(1)?,
                blob_id: r.get(2)?,
                content_sha256: r.get(3)?,
                layer: r.get(4)?,
            })
        })
        .map_err(|e| sqlite_err("index_trigram_query_failed", e))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| sqlite_err("index_trigram_query_failed", e))
}

/// Safe FTS5 `detail=none` trigram literal query for a plain substring.
/// Returns `None` (triggering safe full scan) if no usable >=3-char ASCII-safe segment exists.
pub fn literal_prefilter_query(literal: &str) -> Option<String> {
    let segments = safe_trigram_segments(literal);
    let mut terms = Vec::new();
    for seg in segments {
        collect_trigram_terms(&seg, &mut terms);
    }
    if terms.is_empty() {
        return None;
    }
    Some(terms.join(" AND "))
}

fn quote_fts(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Decompose a >=3-char ASCII segment into distinct 3-char FTS5 trigram terms (capped at 8
/// evenly-spaced trigrams so `detail=none` queries stay fast and 100% sound with zero false negatives).
fn collect_trigram_terms(seg: &str, out: &mut Vec<String>) {
    let bytes = seg.as_bytes();
    if bytes.len() < 3 {
        return;
    }
    let total = bytes.len() - 2;
    let step = (total / 8).max(1);
    let mut seen = BTreeSet::new();
    let mut idx = 0usize;
    while idx < total {
        let tri = &seg[idx..idx + 3];
        let key = tri.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(quote_fts(tri));
        }
        idx += step;
    }
    let last = &seg[total - 1..total + 2];
    let last_key = last.to_ascii_lowercase();
    if seen.insert(last_key) {
        out.push(quote_fts(last));
    }
}

fn safe_trigram_segments(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_ascii() && !ch.is_ascii_control() {
            cur.push(ch);
        } else {
            if cur.len() >= 3 {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 3 {
        out.push(cur);
    }
    out
}

#[derive(Debug, Clone)]
enum PrefilterExpr {
    AnyFile,
    Lit(String),
    All(Vec<PrefilterExpr>),
    Any(Vec<PrefilterExpr>),
}

/// Sound regex prefilter using `regex-syntax`: derives a required-trigram boolean expression
/// or returns `Ok(None)` when a full candidate scan is needed to guarantee zero false negatives.
pub fn regex_prefilter_query(pattern: &str) -> Result<Option<String>, WeftonError> {
    let hir = regex_syntax::Parser::new().parse(pattern).map_err(|e| {
        bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_regex",
            &format!("invalid regular expression: {e}"),
            &format!("無效的正規表示式：{e}"),
        )
    })?;
    let expr = hir_to_expr(&hir);
    let mut term_count = 0usize;
    let rendered = render_fts_expr(&expr, &mut term_count);
    if term_count > 32 {
        return Ok(None);
    }
    Ok(rendered)
}

fn hir_to_expr(hir: &Hir) -> PrefilterExpr {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => PrefilterExpr::AnyFile,
        HirKind::Literal(lit) => match std::str::from_utf8(&lit.0) {
            Ok(s) if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_control()) => {
                PrefilterExpr::Lit(s.to_owned())
            }
            _ => PrefilterExpr::AnyFile,
        },
        HirKind::Class(cls) => single_ascii_ci_char(cls)
            .map(|c| PrefilterExpr::Lit(c.to_string()))
            .unwrap_or(PrefilterExpr::AnyFile),
        HirKind::Capture(cap) => hir_to_expr(&cap.sub),
        HirKind::Repetition(rep) => {
            if rep.min == 0 {
                PrefilterExpr::AnyFile
            } else if rep.min == 1 && rep.max == Some(1) {
                hir_to_expr(&rep.sub)
            } else {
                let inner = hir_to_expr(&rep.sub);
                if rep.max == Some(rep.min) {
                    // Exact fixed repetition (e.g. `xa{2}y` -> `xaay`): safe inside Concat when bounded.
                    if let PrefilterExpr::Lit(ref s) = inner
                        && (rep.min as usize).saturating_mul(s.len()) <= 64
                    {
                        return PrefilterExpr::Lit(s.repeat(rep.min as usize));
                    }
                }
                // Variable repetition (`c+`, `c{2,5}`, `(ab)+`): MUST NOT join neighboring literals
                // across the repetition boundary in `Concat` (otherwise `abc+def` would require
                // `"bcd"` which does not appear in `"abccdef"`). Wrapping in `All` flushes the
                // `Concat` literal buffer before and after while keeping any >=3-char guaranteed sub-literal.
                let required = match inner {
                    PrefilterExpr::Lit(s) => {
                        let repeated = s.repeat((rep.min as usize).min(8));
                        if repeated.len() >= 3 {
                            PrefilterExpr::Lit(repeated)
                        } else {
                            PrefilterExpr::AnyFile
                        }
                    }
                    other => other,
                };
                PrefilterExpr::All(vec![required])
            }
        }
        HirKind::Concat(subs) => {
            let mut terms = Vec::new();
            let mut lit_buf = String::new();
            let flush = |buf: &mut String, out: &mut Vec<PrefilterExpr>| {
                if buf.len() >= 3 {
                    out.push(PrefilterExpr::Lit(std::mem::take(buf)));
                } else {
                    buf.clear();
                }
            };
            for sub in subs {
                match hir_to_expr(sub) {
                    PrefilterExpr::Lit(s) => lit_buf.push_str(&s),
                    PrefilterExpr::AnyFile => flush(&mut lit_buf, &mut terms),
                    other => {
                        flush(&mut lit_buf, &mut terms);
                        terms.push(other);
                    }
                }
            }
            flush(&mut lit_buf, &mut terms);
            // Even one required term can be only part of the group. In
            // `(pub.)fn`, joining it to the next literal would require `pubfn`.
            if terms.is_empty() {
                PrefilterExpr::AnyFile
            } else {
                PrefilterExpr::All(terms)
            }
        }
        HirKind::Alternation(branches) => {
            let mut out = Vec::new();
            for b in branches {
                let sub = hir_to_expr(b);
                if matches!(sub, PrefilterExpr::AnyFile) {
                    return PrefilterExpr::AnyFile;
                }
                if let PrefilterExpr::Lit(ref s) = sub
                    && s.len() < 3
                {
                    return PrefilterExpr::AnyFile;
                }
                out.push(sub);
            }
            if out.is_empty() {
                PrefilterExpr::AnyFile
            } else {
                PrefilterExpr::Any(out)
            }
        }
    }
}

fn single_ascii_ci_char(cls: &Class) -> Option<char> {
    match cls {
        Class::Unicode(u) => {
            let ranges = u.ranges();
            let mut canon: Option<char> = None;
            for r in ranges {
                for ch in r.start()..=r.end() {
                    if !ch.is_ascii() || ch.is_ascii_control() {
                        return None;
                    }
                    let low = ch.to_ascii_lowercase();
                    match canon {
                        None => canon = Some(low),
                        Some(prev) if prev == low => {}
                        Some(_) => return None,
                    }
                }
            }
            canon
        }
        Class::Bytes(b) => {
            let mut canon: Option<char> = None;
            for r in b.ranges() {
                for byte in r.start()..=r.end() {
                    if !byte.is_ascii() || byte.is_ascii_control() {
                        return None;
                    }
                    let low = (byte as char).to_ascii_lowercase();
                    match canon {
                        None => canon = Some(low),
                        Some(prev) if prev == low => {}
                        Some(_) => return None,
                    }
                }
            }
            canon
        }
    }
}

fn render_fts_expr(expr: &PrefilterExpr, count: &mut usize) -> Option<String> {
    match expr {
        PrefilterExpr::AnyFile => None,
        PrefilterExpr::Lit(s) => {
            let segs = safe_trigram_segments(s);
            let mut terms = Vec::new();
            for seg in segs {
                collect_trigram_terms(&seg, &mut terms);
            }
            if terms.is_empty() {
                return None;
            }
            *count += terms.len();
            if terms.len() == 1 {
                Some(terms.pop().unwrap())
            } else {
                Some(format!("({})", terms.join(" AND ")))
            }
        }
        PrefilterExpr::All(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|it| render_fts_expr(it, count))
                .collect();
            if parts.is_empty() {
                None
            } else if parts.len() == 1 {
                Some(parts[0].clone())
            } else {
                Some(format!("({})", parts.join(" AND ")))
            }
        }
        PrefilterExpr::Any(items) => {
            let mut parts = Vec::new();
            for it in items {
                let rendered = render_fts_expr(it, count)?;
                parts.push(rendered);
            }
            if parts.is_empty() {
                None
            } else if parts.len() == 1 {
                Some(parts[0].clone())
            } else {
                Some(format!("({})", parts.join(" OR ")))
            }
        }
    }
}

fn truncate_snippet(line: &str) -> String {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.len() <= MAX_SNIPPET_BYTES {
        return trimmed.to_owned();
    }
    let mut end = MAX_SNIPPET_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_owned()
}

fn load_verified_text(
    file: &IndexedFileRow,
    source: &ContentSource<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<String>, WeftonError> {
    match source {
        ContentSource::GitObjects { repo_root } => {
            let bytes = read_blob(repo_root, &file.blob_id, whose)?;
            Ok(String::from_utf8(bytes).ok())
        }
        ContentSource::VerifiedWorktree { worktree_root } => {
            let Some(bytes) = crate::query_live::read_contained_regular_file(
                worktree_root,
                &file.path,
                crate::exclusions::MAX_INDEXED_FILE_BYTES,
            ) else {
                return Ok(None);
            };
            if sha256_hex(&bytes) != file.content_sha256 {
                return Ok(None);
            }
            Ok(String::from_utf8(bytes).ok())
        }
    }
}

/// Run a literal text query through the backend prefilter and verify every `(path, line)` hit.
pub fn search_literal(
    backend: &dyn TextIndexBackend,
    conn: &Connection,
    literal: &str,
    source: &ContentSource<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<TextSearchOutput, WeftonError> {
    let mut truncated = false;
    search_literal_bounded(
        backend,
        conn,
        literal,
        source,
        None,
        usize::MAX,
        &mut truncated,
        whose,
    )
}

/// Bounded literal text search respecting a shared deadline and max match cap.
#[allow(clippy::too_many_arguments)]
pub(crate) fn search_literal_bounded(
    backend: &dyn TextIndexBackend,
    conn: &Connection,
    literal: &str,
    source: &ContentSource<'_>,
    deadline: Option<Instant>,
    max_matches: usize,
    truncated: &mut bool,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<TextSearchOutput, WeftonError> {
    if literal.is_empty() {
        return Ok(empty_text_output());
    }
    let cand_res = backend.candidate_files_for_literal(conn, literal);
    verify_candidate_files(
        cand_res,
        source,
        deadline,
        max_matches,
        truncated,
        whose,
        |line| line.contains(literal),
    )
}

/// Run a regex text query through the sound `regex-syntax` prefilter and exact `regex::Regex` verification.
pub fn search_regex(
    backend: &dyn TextIndexBackend,
    conn: &Connection,
    pattern: &str,
    source: &ContentSource<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<TextSearchOutput, WeftonError> {
    let mut truncated = false;
    search_regex_bounded(
        backend,
        conn,
        pattern,
        source,
        None,
        usize::MAX,
        &mut truncated,
        whose,
    )
}

/// Bounded regex text search respecting a shared deadline and max match cap.
#[allow(clippy::too_many_arguments)]
pub(crate) fn search_regex_bounded(
    backend: &dyn TextIndexBackend,
    conn: &Connection,
    pattern: &str,
    source: &ContentSource<'_>,
    deadline: Option<Instant>,
    max_matches: usize,
    truncated: &mut bool,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<TextSearchOutput, WeftonError> {
    let re = Regex::new(pattern).map_err(|e| {
        bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_regex",
            &format!("invalid regular expression: {e}"),
            &format!("無效的正規表示式：{e}"),
        )
    })?;
    let cand_res = backend.candidate_files_for_regex(conn, pattern);
    verify_candidate_files(
        cand_res,
        source,
        deadline,
        max_matches,
        truncated,
        whose,
        |line| re.is_match(line),
    )
}

fn empty_text_output() -> TextSearchOutput {
    TextSearchOutput {
        matches: Vec::new(),
        used_prefilter: false,
        candidate_files: 0,
        stale_paths: Vec::new(),
    }
}

fn verify_candidate_files<F: Fn(&str) -> bool>(
    cand_res: Result<(Vec<IndexedFileRow>, bool), WeftonError>,
    source: &ContentSource<'_>,
    deadline: Option<Instant>,
    max_matches: usize,
    truncated: &mut bool,
    whose: &wefton_foundation::git_repo::GitRepo,
    matcher: F,
) -> Result<TextSearchOutput, WeftonError> {
    let (candidates, used_prefilter) = match cand_res {
        Ok(res) => res,
        Err(err) if is_sqlite_interrupted_wefton(&err) => {
            *truncated = true;
            return Ok(empty_text_output());
        }
        Err(err) => return Err(err),
    };
    let candidate_files = candidates.len();
    let mut matches = Vec::new();
    let mut stale_paths = Vec::new();
    for file in candidates {
        if matches.len() >= max_matches || deadline.is_some_and(|dl| Instant::now() >= dl) {
            *truncated = true;
            break;
        }
        let Some(text) = load_verified_text(&file, source, whose)? else {
            stale_paths.push(file.path);
            continue;
        };
        for (idx, line) in text.lines().enumerate() {
            if idx % 256 == 0 && deadline.is_some_and(|dl| Instant::now() >= dl) {
                *truncated = true;
                break;
            }
            if matcher(line) {
                matches.push(TextMatch {
                    path: file.path.clone(),
                    line: (idx + 1) as u32,
                    snippet: truncate_snippet(line),
                    worktree_stale: false,
                });
                if matches.len() >= max_matches {
                    *truncated = true;
                    break;
                }
            }
        }
    }
    Ok(TextSearchOutput {
        matches,
        used_prefilter,
        candidate_files,
        stale_paths,
    })
}

pub(crate) fn is_sqlite_interrupted_wefton(err: &WeftonError) -> bool {
    err.message.contains("interrupted")
}
