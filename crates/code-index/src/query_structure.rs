//! Layer I2 structural SQL queries for `symbol`, `refs`, `callers`, `callees`,
//! `impact`, `outline`, `files`, and `related` with shared deadline, SQLite keyset resumption,
//! and bounded deferred snippet reading.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, ErrorCode as SqliteErrCode, params};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::exclusions::MAX_INDEXED_FILE_BYTES;
use crate::query::Deadline;
use crate::query_cursor::SourceResumeKey;
use crate::query_live::{FindResultItem, read_contained_regular_file, trim_snippet};
use crate::schema::sqlite_err;
use crate::text_layer::{TextIndexBackend, is_sqlite_interrupted_wefton};

pub(crate) fn is_sqlite_interrupted(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(f, _) if f.code == SqliteErrCode::OperationInterrupted
    )
}

/// Verify and quote the same bounded file read. A declaration and its call
/// must both still be present before reporting either from the working tree.
pub(crate) fn read_line_snippet_bounded(
    wt: &Path,
    item: &mut FindResultItem,
    needle: Option<&str>,
    deadline: Deadline<'_>,
) -> Result<bool, ()> {
    if deadline.expired() {
        return Err(());
    }
    let Some(bytes) = read_contained_regular_file(wt, &item.path, MAX_INDEXED_FILE_BYTES) else {
        return Ok(false);
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(false);
    };
    if item.line == 0 {
        return Ok(true);
    }
    let mut lines = text.lines().enumerate();
    while let Some((idx, actual)) = lines.next() {
        if idx % 256 == 0 && deadline.expired() {
            return Err(());
        }
        let line = (idx + 1) as u32;
        if line == item.line {
            if needle.is_some_and(|n| !actual.contains(n)) {
                return Ok(false);
            }
            item.snippet.get_or_insert_with(|| trim_snippet(actual));
            if item.caller.is_none() {
                return Ok(true);
            }
        }
        if let Some(site) = &mut item.caller
            && line == site.line
        {
            if line < item.line || !actual.contains(crate::structure::last_segment(&site.spelling))
            {
                return Ok(false);
            }
            let mut call = trim_snippet(actual.trim());
            // A following call in this same body often shows what consumes
            // the result. Never cross the enclosing symbol or quote a block.
            if line < site.end_line
                && let Some((_, next)) = lines.next()
                && next.contains('(')
                && next.contains(')')
                && next.trim() != actual.trim()
            {
                call.push('\n');
                call.push_str(&trim_snippet(next.trim()));
            }
            site.text = Some(trim_snippet(&call));
            return Ok(true);
        }
    }
    Ok(false)
}

/// Collect bounded rows from a SQLite iterator, stopping cleanly on `deadline`, `max_rows`, or
/// `SQLITE_INTERRUPT` without performing per-row disk I/O.
pub(crate) fn collect_bounded<T, I>(
    rows: I,
    deadline: Deadline<'_>,
    max_rows: usize,
    truncated: &mut bool,
    hit_deadline: &mut bool,
    reason: &str,
) -> Result<Vec<T>, WeftonError>
where
    I: Iterator<Item = rusqlite::Result<T>>,
{
    let mut out = Vec::new();
    for row in rows {
        if deadline.expired() {
            *truncated = true;
            *hit_deadline = true;
            break;
        }
        if out.len() >= max_rows {
            *truncated = true;
            break;
        }
        match row {
            Ok(item) => out.push(item),
            Err(e) if is_sqlite_interrupted(&e) => {
                *truncated = true;
                *hit_deadline = true;
                break;
            }
            Err(e) => return Err(sqlite_err(reason, e)),
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn query_symbols(
    conn: &Connection,
    query: &str,
    source: &str,
    after: Option<&SourceResumeKey>,
    deadline: Deadline<'_>,
    max_rows: usize,
    truncated: &mut bool,
    hit_deadline: &mut bool,
) -> Result<Vec<(FindResultItem, SourceResumeKey)>, WeftonError> {
    let (has_after, a_path, a_line, a_id) = match after {
        Some(k) => (1i64, k.path.as_str(), k.line as i64, k.skip as i64),
        None => (0i64, "", 0i64, 0i64),
    };
    if query.contains("::") {
        let suf = format!("::{query}");
        let mut stmt = conn
            .prepare(
                "SELECT path, line, kind, qualified_name, symbol_id FROM symbols \
                 WHERE (qualified_name = ?1 OR substr(qualified_name, -length(?2)) = ?2) \
                 AND (?3 = 0 OR path > ?4 OR (path = ?4 AND (line > ?5 OR (line = ?5 AND symbol_id > ?6)))) \
                 ORDER BY path ASC, line ASC, symbol_id ASC",
            )
            .map_err(|e| sqlite_err("find_symbol_query_failed", e))?;
        let rows = match stmt.query_map(params![query, suf, has_after, a_path, a_line, a_id], |r| {
            let path: String = r.get(0)?;
            let line: u32 = r.get(1)?;
            let sym_id: i64 = r.get(4)?;
            let key = SourceResumeKey {
                rank: 0,
                path: path.clone(),
                line,
                tie: String::new(),
                skip: sym_id.max(0) as usize,
                ..Default::default()
            };
            Ok((
                FindResultItem {
                    function: None,
                    caller: None,
                    path,
                    line,
                    source: source.to_owned(),
                    confidence: "high".into(),
                    kind: Some(r.get(2)?),
                    name: Some(r.get(3)?),
                    rung: Some("exact".into()),
                    snippet: None,
                },
                key,
            ))
        }) {
            Ok(r) => r,
            Err(e) if is_sqlite_interrupted(&e) => {
                *truncated = true;
                *hit_deadline = true;
                return Ok(Vec::new());
            }
            Err(e) => return Err(sqlite_err("find_symbol_query_failed", e)),
        };
        collect_bounded(
            rows,
            deadline,
            max_rows,
            truncated,
            hit_deadline,
            "find_symbol_query_failed",
        )
    } else {
        // Check once whether `name` is ambiguous across the DB so confidence/rung stay stable across pages.
        let has_multiple = match conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM symbols WHERE name = ?1 LIMIT 1 OFFSET 1)",
            params![query],
            |r| r.get::<_, i64>(0),
        ) {
            Ok(v) => v != 0,
            Err(e) if is_sqlite_interrupted(&e) => {
                *truncated = true;
                *hit_deadline = true;
                return Ok(Vec::new());
            }
            Err(e) => return Err(sqlite_err("find_symbol_query_failed", e)),
        };
        let (rung_s, conf_s) = if has_multiple {
            ("name", "lead")
        } else {
            ("exact", "high")
        };
        let mut stmt = conn
            .prepare(
                "SELECT path, line, kind, qualified_name, symbol_id FROM symbols \
                 WHERE name = ?1 \
                 AND (?2 = 0 OR path > ?3 OR (path = ?3 AND (line > ?4 OR (line = ?4 AND symbol_id > ?5)))) \
                 ORDER BY path ASC, line ASC, symbol_id ASC",
            )
            .map_err(|e| sqlite_err("find_symbol_query_failed", e))?;
        let rows = match stmt.query_map(params![query, has_after, a_path, a_line, a_id], |r| {
            let path: String = r.get(0)?;
            let line: u32 = r.get(1)?;
            let sym_id: i64 = r.get(4)?;
            let key = SourceResumeKey {
                rank: 0,
                path: path.clone(),
                line,
                tie: String::new(),
                skip: sym_id.max(0) as usize,
                ..Default::default()
            };
            Ok((
                FindResultItem {
                    function: None,
                    caller: None,
                    path,
                    line,
                    source: source.to_owned(),
                    confidence: conf_s.to_owned(),
                    kind: Some(r.get(2)?),
                    name: Some(r.get(3)?),
                    rung: Some(rung_s.to_owned()),
                    snippet: None,
                },
                key,
            ))
        }) {
            Ok(r) => r,
            Err(e) if is_sqlite_interrupted(&e) => {
                *truncated = true;
                *hit_deadline = true;
                return Ok(Vec::new());
            }
            Err(e) => return Err(sqlite_err("find_symbol_query_failed", e)),
        };
        collect_bounded(
            rows,
            deadline,
            max_rows,
            truncated,
            hit_deadline,
            "find_symbol_query_failed",
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn query_outline(
    conn: &Connection,
    path_filter: &str,
    source: &str,
    after: Option<&SourceResumeKey>,
    deadline: Deadline<'_>,
    max_rows: usize,
    truncated: &mut bool,
    hit_deadline: &mut bool,
) -> Result<Vec<(FindResultItem, SourceResumeKey)>, WeftonError> {
    let (has_after, a_path, a_line, a_id) = match after {
        Some(k) => (1i64, k.path.as_str(), k.line as i64, k.skip as i64),
        None => (0i64, "", 0i64, 0i64),
    };
    let mut stmt = conn
        .prepare(
            "SELECT path, line, kind, qualified_name, symbol_id FROM symbols \
             WHERE (?1 = '' OR path = ?1) \
             AND (?2 = 0 OR path > ?3 OR (path = ?3 AND (line > ?4 OR (line = ?4 AND symbol_id > ?5)))) \
             ORDER BY path ASC, line ASC, symbol_id ASC",
        )
        .map_err(|e| sqlite_err("find_outline_query_failed", e))?;
    let rows = match stmt.query_map(params![path_filter, has_after, a_path, a_line, a_id], |r| {
        let path: String = r.get(0)?;
        let line: u32 = r.get(1)?;
        let sym_id: i64 = r.get(4)?;
        let key = SourceResumeKey {
            rank: 0,
            path: path.clone(),
            line,
            tie: String::new(),
            skip: sym_id.max(0) as usize,
            ..Default::default()
        };
        Ok((
            FindResultItem {
                function: None,
                caller: None,
                path,
                line,
                source: source.to_owned(),
                confidence: "high".into(),
                kind: Some(r.get(2)?),
                name: Some(r.get(3)?),
                rung: Some("exact".into()),
                snippet: None,
            },
            key,
        ))
    }) {
        Ok(r) => r,
        Err(e) if is_sqlite_interrupted(&e) => {
            *truncated = true;
            *hit_deadline = true;
            return Ok(Vec::new());
        }
        Err(e) => return Err(sqlite_err("find_outline_query_failed", e)),
    };
    collect_bounded(
        rows,
        deadline,
        max_rows,
        truncated,
        hit_deadline,
        "find_outline_query_failed",
    )
}

/// Inspect whether an explicit outline path has Layer I2 structural data.
pub(crate) fn file_is_i2(conn: &Connection, path: &str) -> bool {
    let layer_i2 = conn
        .query_row(
            "SELECT layer FROM files WHERE path = ?1 AND is_tombstone = 0",
            params![path],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .is_some_and(|layer| layer == "I2");
    if layer_i2 {
        return true;
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM symbols WHERE path = ?1)",
        params![path],
        |r| r.get::<_, i64>(0),
    )
    .ok()
    .is_some_and(|v| v != 0)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn query_files(
    conn: &Connection,
    query: &str,
    is_regex: bool,
    source: &str,
    after: Option<&SourceResumeKey>,
    deadline: Deadline<'_>,
    max_rows: usize,
    truncated: &mut bool,
    hit_deadline: &mut bool,
    progress_key: &mut Option<SourceResumeKey>,
) -> Result<Vec<(FindResultItem, SourceResumeKey)>, WeftonError> {
    let re = if is_regex && !query.is_empty() {
        Some(regex::Regex::new(query).map_err(|e| {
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
    let after_path = after.map(|k| k.path.as_str()).unwrap_or("");
    let mut stmt = conn
        .prepare(
            "SELECT path, layer FROM files \
             WHERE is_tombstone = 0 AND (?1 = '' OR path > ?1) \
             ORDER BY path ASC",
        )
        .map_err(|e| sqlite_err("find_files_query_failed", e))?;
    let rows = match stmt.query_map(params![after_path], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    }) {
        Ok(r) => r,
        Err(e) if is_sqlite_interrupted(&e) => {
            *truncated = true;
            *hit_deadline = true;
            return Ok(Vec::new());
        }
        Err(e) => return Err(sqlite_err("find_files_query_failed", e)),
    };
    let mut out = Vec::new();
    for row in rows {
        if deadline.expired() {
            *truncated = true;
            *hit_deadline = true;
            break;
        }
        if out.len() >= max_rows {
            *truncated = true;
            break;
        }
        let (path, layer) = match row {
            Ok(v) => v,
            Err(e) if is_sqlite_interrupted(&e) => {
                *truncated = true;
                *hit_deadline = true;
                break;
            }
            Err(e) => return Err(sqlite_err("find_files_query_failed", e)),
        };
        let key = SourceResumeKey {
            rank: 0,
            path: path.clone(),
            line: 0,
            tie: String::new(),
            skip: 0,
            ..Default::default()
        };
        let matched = match &re {
            Some(r) => r.is_match(&path),
            None => query.is_empty() || path.contains(query),
        };
        if matched {
            out.push((
                FindResultItem {
                    function: None,
                    caller: None,
                    path: path.clone(),
                    line: 0,
                    source: source.to_owned(),
                    confidence: "high".into(),
                    kind: Some(layer),
                    name: Some(path),
                    rung: None,
                    snippet: None,
                },
                key.clone(),
            ));
        }
        *progress_key = Some(key);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn query_related(
    query: &str,
    conn: &Connection,
    source: &str,
    text_backend: &dyn TextIndexBackend,
    after: Option<&SourceResumeKey>,
    deadline: Deadline<'_>,
    max_rows: usize,
    truncated: &mut bool,
    hit_deadline: &mut bool,
) -> Result<Vec<(FindResultItem, SourceResumeKey)>, WeftonError> {
    let mut scores: BTreeMap<(String, u32), f64> = BTreeMap::new();
    let ident_hits = match text_backend.search_ident_tokens(conn, query, 50) {
        Ok(hits) => hits,
        Err(err) if is_sqlite_interrupted_wefton(&err) => {
            *truncated = true;
            *hit_deadline = true;
            return Ok(Vec::new());
        }
        Err(err) => return Err(err),
    };
    for (rank, (path, line)) in ident_hits.into_iter().enumerate() {
        *scores.entry((path, line)).or_insert(0.0) += 1.0 / (60.0 + (rank + 1) as f64);
    }
    if !deadline.expired() {
        let (mut st, mut sh) = (false, false);
        let sym_hits = query_symbols(conn, query, source, None, deadline, 512, &mut st, &mut sh)?;
        if sh {
            *truncated = true;
            *hit_deadline = true;
            return Ok(Vec::new());
        }
        for (rank, (item, _)) in sym_hits.into_iter().enumerate() {
            *scores.entry((item.path, item.line)).or_insert(0.0) +=
                1.0 / (60.0 + (rank + 1) as f64);
        }
    } else {
        *truncated = true;
        *hit_deadline = true;
        return Ok(Vec::new());
    }
    let mut ranked: Vec<((String, u32), f64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    let skip_n = after.map_or(0, |k| k.skip);
    let mut out = Vec::new();
    for (idx, ((path, line), _)) in ranked.into_iter().enumerate().skip(skip_n) {
        if deadline.expired() {
            *truncated = true;
            *hit_deadline = true;
            break;
        }
        if out.len() >= max_rows {
            *truncated = true;
            break;
        }
        let key = SourceResumeKey {
            rank: 1,
            path: path.clone(),
            line,
            tie: String::new(),
            skip: idx + 1,
            ..Default::default()
        };
        out.push((
            FindResultItem {
                function: None,
                caller: None,
                path,
                line,
                source: source.to_owned(),
                confidence: "medium".into(),
                kind: Some("related".into()),
                name: Some(query.to_owned()),
                rung: None,
                snippet: None,
            },
            key,
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_layer::Fts5TrigramBackend;
    use std::time::Instant;

    #[test]
    fn query_related_cap_and_deadline_stability() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE files (file_id INT PRIMARY KEY, path TEXT, is_tombstone INT);
             CREATE TABLE idents (file_id INT, token TEXT, line INT);
             CREATE TABLE symbols (symbol_id INT PRIMARY KEY, path TEXT, name TEXT, qualified_name TEXT, kind TEXT, line INT);
             INSERT INTO files VALUES (1, 'a.rs', 0); INSERT INTO idents VALUES (1, 'target', 1);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<520)
             INSERT INTO symbols SELECT i, printf('f_%03d.rs', i), 'target', 'm::target', 'fn', i FROM n;",
        ).unwrap();
        let b = Fts5TrigramBackend::default();
        let run = |a, dl| {
            let (mut t, mut h) = (false, false);
            let r = query_related("target", &c, "base", &b, a, dl, 32, &mut t, &mut h).unwrap();
            (r.is_empty(), t, h)
        };
        let a = SourceResumeKey {
            skip: 513,
            ..Default::default()
        };
        let clock = std::cell::Cell::new(Instant::now());
        let deadline = Deadline {
            at: clock.get() + std::time::Duration::from_millis(1),
            clock: Some(&clock),
        };
        assert_eq!(run(Some(&a), deadline), (true, false, false));
        clock.set(deadline.at);
        assert_eq!(run(None, deadline), (true, true, true));
    }
}
