pub mod tantivy;

pub use self::tantivy::{
    DEFAULT_TANTIVY_AUTO_THRESHOLD, TANTIVY_SCHEMA_PART, TantivyBackend,
    clear_tantivy_auto_threshold_for_test, set_tantivy_auto_threshold_for_test,
    tantivy_auto_threshold,
};

use rusqlite::{Connection, Result, params};
use wefton_foundation::core_error::WeftonError;
use wefton_storage::st_store::{LibraryDb, LibraryTransaction};

fn db_error(error: rusqlite::Error) -> WeftonError {
    crate::error(
        wefton_foundation::core_error::ErrorCode::IoError,
        error.to_string(),
    )
}

pub const SCHEMA_PART: &str = "keyword-fts5:1";
pub const MAX_SNIPPET_BYTES: usize = 240;

pub type Tokenize = fn(&str) -> Vec<String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeywordSync {
    pub added: usize,
    pub removed: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeywordHit {
    pub chunk_id: i64,
    pub score: f64,
    pub snippet: String,
    pub path: String,
    pub heading_path: String,
    pub line_start: i64,
    pub line_end: i64,
}

pub trait KeywordBackend {
    fn sync_tx(&self, conn: &LibraryTransaction<'_>) -> Result<KeywordSync>;
    fn sync(&self, db: &LibraryDb) -> std::result::Result<KeywordSync, WeftonError> {
        let tx = db.transaction()?;
        let result = self.sync_tx(&tx).map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(result)
    }
    fn search(&self, conn: &Connection, query: &str, limit: usize) -> Result<Vec<KeywordHit>>;
    fn tokenize_fn(&self) -> Option<Tokenize> {
        None
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Fts5Backend {
    tokenize: Tokenize,
}

impl Fts5Backend {
    pub fn new(tokenize: Tokenize) -> Self {
        Self { tokenize }
    }
}

/// Repetitions of each file-name token in the indexed token string.
pub const FILENAME_BOOST: usize = 3;

pub(crate) fn file_name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn file_stem_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// Whether the query has the syntactic shape of a file name: one token
/// with no spaces that contains a dot or a path separator. A single
/// token that equals a file's stem also counts; that case is decided
/// per candidate by [`filename_tier`].
pub(crate) fn query_has_filename_shape(query: &str) -> bool {
    let q = query.trim();
    !q.is_empty()
        && !q.chars().any(|c| c.is_whitespace())
        && (q.contains('.') || q.contains('/') || q.contains('\\'))
}

/// File-name tier of one candidate for a query: 2 for an exact
/// full-name match (case-insensitive, extension included), 1 for an
/// exact stem match, 0 otherwise. Only single-token queries can tier.
pub(crate) fn filename_tier(query: &str, path: &str) -> u8 {
    let q = query.trim();
    if q.is_empty() || q.chars().any(|c| c.is_whitespace()) {
        return 0;
    }
    let q_name = file_name_of(q).to_lowercase();
    let name = file_name_of(path).to_lowercase();
    if name == q_name {
        return 2;
    }
    // The query name as written is compared with the candidate's stem:
    // `foo.txt` matches the stem of `foo.txt.md`, not the stem of
    // `foo.md`.
    if file_stem_of(&name) == q_name {
        return 1;
    }
    0
}

/// Hard cap on the candidate window a backend fetches before ranking,
/// so a cut that falls inside a group of equal scores takes the whole
/// tie group (up to this cap), sorts it by recency, and only then cuts.
pub(crate) const TIE_GROUP_CAP: usize = 1_000;

pub(crate) fn file_name_tokens(path: &str, tokenize: Tokenize) -> Vec<String> {
    tokenize(file_stem_of(file_name_of(path)))
}

/// How strongly a chunk's file name matches the distinct query tokens.
/// An exact file-name token counts 1 and a query token of at least three
/// characters contained in a longer file-name token counts 0.6, so a
/// partial file name such as `compet` finds `COMPETITOR-...`.
pub(crate) fn filename_match_score(path: &str, query_tokens: &[String], tokenize: Tokenize) -> f64 {
    let name_tokens = file_name_tokens(path, tokenize);
    let mut score = 0.0;
    for query in query_tokens {
        if name_tokens.iter().any(|t| t == query) {
            score += 1.0;
        } else if query.chars().count() >= 3
            && name_tokens
                .iter()
                .any(|t| t.chars().count() > query.chars().count() && t.contains(query.as_str()))
        {
            score += 0.6;
        }
    }
    score
}

/// The document title for each path: the first heading segment of the
/// first headed chunk of that file, in chunk order. Later top-level
/// headings replace the heading path, and preamble chunks have none, so
/// the title must be derived per file rather than per chunk.
pub(crate) fn document_title_map(
    rows: &[(String, i64, String)],
) -> std::collections::HashMap<String, String> {
    let mut ordered: Vec<&(String, i64, String)> = rows.iter().collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut titles: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (path, _ord, heading_path) in ordered {
        if titles.contains_key(path) {
            continue;
        }
        let title = heading_path.split(" > ").next().unwrap_or("").trim();
        if !title.is_empty() {
            titles.insert(path.clone(), title.to_owned());
        }
    }
    titles
}

pub(crate) fn file_mtimes(conn: &Connection) -> std::collections::HashMap<String, i64> {
    let mut map = std::collections::HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT path, mtime_ns FROM files")
        && let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
    {
        for row in rows.flatten() {
            map.insert(row.0, row.1);
        }
    }
    map
}

/// Chunks whose file name matches the query, found by scanning the chunk
/// table. This makes file-name matches reachable even when the token
/// index cannot match them: a partial file name, or a long owner whose
/// body score falls below the backend cutoff.
pub(crate) fn filename_candidate_hits(
    conn: &Connection,
    query: &str,
    query_tokens: &[String],
    tokenize: Tokenize,
) -> Result<Vec<KeywordHit>> {
    let mut stmt =
        conn.prepare("SELECT id, path, heading_path, line_start, line_end, text FROM chunks")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let mut hits = Vec::new();
    for row in rows {
        let (id, path, heading_path, line_start, line_end, text) = row?;
        if filename_match_score(&path, query_tokens, tokenize) > 0.0
            || filename_tier(query, &path) > 0
        {
            hits.push(KeywordHit {
                chunk_id: id,
                score: 0.0,
                snippet: make_snippet(&text, query_tokens, tokenize),
                path,
                heading_path,
                line_start,
                line_end,
            });
        }
    }
    Ok(hits)
}

/// Chunks that match only through their document title, found by
/// scanning the chunk table with the per-file title map. The LIKE
/// fallback needs this scan because its SQL can only see a chunk's own
/// text, heading and path, never another chunk's heading.
pub(crate) fn title_candidate_hits(
    conn: &Connection,
    query_tokens: &[String],
    tokenize: Tokenize,
) -> Result<Vec<KeywordHit>> {
    let title_rows: Vec<(String, i64, String)> = {
        let mut stmt =
            conn.prepare("SELECT path, ord, heading_path FROM chunks ORDER BY path, ord")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        out
    };
    let titles = document_title_map(&title_rows);
    if titles.is_empty() {
        return Ok(Vec::new());
    }
    let lowered: Vec<String> = query_tokens.iter().map(|t| t.to_lowercase()).collect();
    let mut stmt =
        conn.prepare("SELECT id, path, heading_path, line_start, line_end, text FROM chunks")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let mut hits = Vec::new();
    for row in rows {
        let (id, path, heading_path, line_start, line_end, text) = row?;
        let Some(title) = titles.get(&path) else {
            continue;
        };
        let title_lower = title.to_lowercase();
        let matched = lowered
            .iter()
            .filter(|t| title_lower.contains(t.as_str()))
            .count();
        if matched == 0 {
            continue;
        }
        hits.push(KeywordHit {
            chunk_id: id,
            score: matched as f64,
            snippet: make_snippet(&text, query_tokens, tokenize),
            path,
            heading_path,
            line_start,
            line_end,
        });
    }
    Ok(hits)
}

/// Order hits for one query. A filename-like query (single token with
/// a dot or separator, or equal to a candidate's stem) orders by
/// exact full-name tier, then exact stem tier, then score. Every other
/// query orders by score only; file-name token overlap is a tie-breaker
/// after the score, then newer file time wins.
pub(crate) fn rank_keyword_hits(
    hits: Vec<KeywordHit>,
    query: &str,
    query_tokens: &[String],
    tokenize: Tokenize,
    mtimes: &std::collections::HashMap<String, i64>,
) -> Vec<KeywordHit> {
    let filename_like =
        query_has_filename_shape(query) || hits.iter().any(|h| filename_tier(query, &h.path) > 0);
    let mut ranked: Vec<(u8, f64, i64, KeywordHit)> = hits
        .into_iter()
        .map(|hit| {
            let tier = filename_tier(query, &hit.path);
            let overlap = filename_match_score(&hit.path, query_tokens, tokenize);
            let mtime = mtimes.get(&hit.path).copied().unwrap_or(0);
            (tier, overlap, mtime, hit)
        })
        .collect();
    ranked.sort_by(
        |(a_tier, a_overlap, a_mtime, a), (b_tier, b_overlap, b_mtime, b)| {
            let score_order = b
                .score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal);
            let overlap_order = b_overlap
                .partial_cmp(a_overlap)
                .unwrap_or(std::cmp::Ordering::Equal);
            let base = if filename_like {
                b_tier
                    .cmp(a_tier)
                    .then_with(|| score_order)
                    .then_with(|| overlap_order)
            } else {
                score_order.then_with(|| overlap_order)
            };
            base.then_with(|| b_mtime.cmp(a_mtime))
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.line_start.cmp(&b.line_start))
                .then_with(|| a.chunk_id.cmp(&b.chunk_id))
        },
    );
    ranked.into_iter().map(|(_, _, _, hit)| hit).collect()
}

pub(crate) fn row_tokens(
    text: &str,
    heading_path: &str,
    path: &str,
    document_title: &str,
    tokenize: Tokenize,
) -> String {
    let mut tokens = tokenize(text);
    tokens.extend(tokenize(heading_path));
    // The document title is searchable from every chunk of the file.
    if !document_title.is_empty() {
        tokens.extend(tokenize(document_title));
    }
    // File name with a modest indexed boost; search-time ranking adds
    // the explicit file-name priority tier on top of this.
    let name_tokens = file_name_tokens(path, tokenize);
    for _ in 0..FILENAME_BOOST {
        tokens.extend(name_tokens.iter().cloned());
    }
    tokens.join(" ")
}

fn quote_token(token: &str) -> String {
    format!("\"{}\"", token.replace('"', "\"\""))
}

fn matcher(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|t| quote_token(t))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn truncate_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn normalized_with_map(line: &str) -> (Vec<char>, Vec<usize>) {
    use unicode_normalization::UnicodeNormalization;
    use unicode_normalization::char::is_combining_mark;
    let chars: Vec<char> = line.chars().collect();
    let mut norm = Vec::new();
    let mut map = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        let mut cluster = String::new();
        cluster.push(chars[i]);
        i += 1;
        while i < chars.len() && is_combining_mark(chars[i]) {
            cluster.push(chars[i]);
            i += 1;
        }
        for n in cluster.nfkc().flat_map(char::to_lowercase) {
            norm.push(n);
            map.push(start);
        }
    }
    (norm, map)
}

fn centered_window(line: &str, tokens: &[String]) -> String {
    let (norm, map) = normalized_with_map(line);
    let mut best: Option<usize> = None;
    for token in tokens {
        let needle: Vec<char> = token.chars().collect();
        if needle.is_empty() || needle.len() > norm.len() {
            continue;
        }
        if let Some(i) = norm
            .windows(needle.len())
            .position(|w| w == needle.as_slice())
        {
            best = Some(best.map_or(i, |b: usize| b.min(i)));
        }
    }
    let chars: Vec<char> = line.chars().collect();
    let anchor = best.map(|i| map[i]).unwrap_or(0).min(chars.len());
    let start = anchor.saturating_sub(60);
    let mut end = start;
    let mut bytes = 0usize;
    for (i, c) in chars.iter().enumerate().skip(start) {
        let b = c.len_utf8();
        if bytes + b > MAX_SNIPPET_BYTES {
            break;
        }
        bytes += b;
        end = i + 1;
    }
    chars[start..end].iter().collect()
}

pub(crate) fn make_snippet(text: &str, tokens: &[String], tokenize: Tokenize) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut first: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if tokenize(line).iter().any(|t| tokens.contains(t)) {
            first = Some(i);
            break;
        }
    }
    let start = first.unwrap_or(0).min(lines.len().saturating_sub(1));
    if lines[start].len() > MAX_SNIPPET_BYTES && first.is_some() {
        return centered_window(lines[start], tokens);
    }
    let mut out = String::new();
    for line in lines.iter().skip(start) {
        if out.is_empty() {
            out.push_str(truncate_bytes(line, MAX_SNIPPET_BYTES));
            if line.len() > MAX_SNIPPET_BYTES {
                break;
            }
            continue;
        }
        if out.len() + line.len() + 1 > MAX_SNIPPET_BYTES {
            break;
        }
        out.push('\n');
        out.push_str(line);
    }
    out
}

/// Maintain the FTS rows of one file inside the chunk transaction that
/// changed it. `deleted_ids` are gone from `chunks` already; every other
/// chunk of the file is re-tokenised, because the document title comes
/// from the file's own chunks and a change elsewhere in the file re-tokens
/// kept rows too. This is the write path; [`Fts5Backend::sync`] stays the
/// repair path for gaps left by older runs.
pub(crate) fn sync_file_in_tx(
    tx: &LibraryTransaction<'_>,
    path: &str,
    deleted_ids: &[i64],
    tokenize: Tokenize,
) -> Result<KeywordSync> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='chunks_fts')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        // Keep the read-only fallback active until the post-commit sync can
        // create the complete index atomically. Creating just this file's
        // rows would hide all other files if that sync is interrupted.
        return Ok(KeywordSync::default());
    }
    tx.execute_batch("CREATE TABLE IF NOT EXISTS schema_parts(part TEXT PRIMARY KEY);")?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_parts(part) VALUES (?1)",
        params![SCHEMA_PART],
    )?;
    let mut removed = 0usize;
    for id in deleted_ids {
        removed += tx.execute("DELETE FROM chunks_fts WHERE rowid=?1", params![id])?;
    }
    let rows: Vec<(i64, String, String, i64)> = {
        let mut stmt =
            tx.prepare("SELECT id, text, heading_path, ord FROM chunks WHERE path=?1")?;
        stmt.query_map(params![path], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_>>()?
    };
    let title_rows: Vec<(String, i64, String)> = rows
        .iter()
        .map(|(_, _, heading, ord)| (path.to_owned(), *ord, heading.clone()))
        .collect();
    let titles = document_title_map(&title_rows);
    let title = titles.get(path).map(String::as_str).unwrap_or("");
    let stored: std::collections::HashMap<i64, String> = {
        let mut stmt = tx.prepare(
            "SELECT rowid, tokens FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE path=?1)",
        )?;
        stmt.query_map(params![path], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_>>()?
    };
    let mut added = 0usize;
    for (id, text, heading_path, _ord) in &rows {
        let tokens = row_tokens(text, heading_path, path, title, tokenize);
        match stored.get(id) {
            None => {
                tx.execute(
                    "INSERT INTO chunks_fts(rowid, tokens) VALUES (?1, ?2)",
                    params![id, tokens],
                )?;
                added += 1;
            }
            Some(current) if current != &tokens => {
                tx.execute(
                    "UPDATE chunks_fts SET tokens = ?1 WHERE rowid = ?2",
                    params![tokens, id],
                )?;
                added += 1;
            }
            _ => {}
        }
    }
    Ok(KeywordSync { added, removed })
}

/// Structural FTS gap counts for the library database at `path`,
/// read-only: chunks without an FTS row, and FTS rows without a chunk.
/// `None` when the file is missing, unreadable, or has no chunk table.
/// `doctor` reports these; the next index write repairs them.
pub fn fts_gap_counts_at(path: &std::path::Path) -> Option<(u64, u64)> {
    if !path.is_file() {
        return None;
    }
    let conn =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    wefton_storage::st_store::check_library_db_readable(&conn, std::time::Duration::from_secs(10))
        .ok()?;
    fts_gap_counts(&conn).ok()?
}

/// Structural FTS gap counts for one library database, read-only: chunks
/// without an FTS row, and FTS rows without a chunk. `None` when the
/// database has no chunk table at all. `doctor` reports these; the next
/// index write repairs them.
pub fn fts_gap_counts(conn: &Connection) -> Result<Option<(u64, u64)>> {
    let has = |table: &str| -> Result<bool> {
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
    };
    if !has("chunks")? {
        return Ok(None);
    }
    let chunks: i64 = conn.query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))?;
    if !has("chunks_fts")? {
        return Ok(Some((chunks.max(0) as u64, 0)));
    }
    let missing: i64 = conn.query_row(
        "SELECT count(*) FROM chunks WHERE NOT EXISTS (SELECT 1 FROM chunks_fts WHERE rowid = chunks.id)",
        [],
        |r| r.get(0),
    )?;
    let orphan: i64 = conn.query_row(
        "SELECT count(*) FROM chunks_fts WHERE NOT EXISTS (SELECT 1 FROM chunks WHERE id = chunks_fts.rowid)",
        [],
        |r| r.get(0),
    )?;
    Ok(Some((missing.max(0) as u64, orphan.max(0) as u64)))
}

impl KeywordBackend for Fts5Backend {
    fn tokenize_fn(&self) -> Option<Tokenize> {
        Some(self.tokenize)
    }

    fn sync_tx(&self, conn: &LibraryTransaction<'_>) -> Result<KeywordSync> {
        conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts \
             USING fts5(tokens, tokenize='unicode61 remove_diacritics 0');",
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_parts(part) VALUES (?1)",
            params![SCHEMA_PART],
        )?;
        let removed = conn.execute(
            "DELETE FROM chunks_fts WHERE NOT EXISTS \
             (SELECT 1 FROM chunks WHERE chunks.id = chunks_fts.rowid)",
            [],
        )?;
        let stored: std::collections::HashMap<i64, String> = {
            let mut stmt = conn.prepare("SELECT rowid, tokens FROM chunks_fts")?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_>>()?
        };
        let rows: Vec<(i64, String, String, String, i64)> = {
            let mut stmt = conn.prepare("SELECT id, text, heading_path, path, ord FROM chunks")?;
            stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<Result<_>>()?
        };
        let title_rows: Vec<(String, i64, String)> = rows
            .iter()
            .map(|(_, _, heading, path, ord)| (path.clone(), *ord, heading.clone()))
            .collect();
        let titles = document_title_map(&title_rows);
        let mut added = 0usize;
        for (id, text, heading_path, path, _ord) in &rows {
            let title = titles.get(path).map(String::as_str).unwrap_or("");
            let tokens = row_tokens(text, heading_path, path, title, self.tokenize);
            match stored.get(id) {
                None => {
                    conn.execute(
                        "INSERT INTO chunks_fts(rowid, tokens) VALUES (?1, ?2)",
                        params![id, tokens],
                    )?;
                    added += 1;
                }
                Some(current) if current != &tokens => {
                    conn.execute(
                        "UPDATE chunks_fts SET tokens = ?1 WHERE rowid = ?2",
                        params![tokens, id],
                    )?;
                    added += 1;
                }
                _ => {}
            }
        }
        Ok(KeywordSync { added, removed })
    }

    fn search(&self, conn: &Connection, query: &str, limit: usize) -> Result<Vec<KeywordHit>> {
        let mut distinct: Vec<String> = Vec::new();
        for token in (self.tokenize)(query) {
            if !distinct.contains(&token) {
                distinct.push(token);
            }
        }
        if distinct.is_empty() {
            return Ok(Vec::new());
        }
        if limit == 0 {
            return Ok(Vec::new());
        }
        let expression = matcher(&distinct);
        // Fetch the whole tie group at the cut (hard cap), newest first
        // among equal BM25 scores, so a newer tied chunk is not cut
        // before ranking.
        let fetch_limit = limit.max(TIE_GROUP_CAP) as i64;
        let mut stmt = conn.prepare(
            "SELECT chunks.id, chunks.path, chunks.heading_path, chunks.line_start, \
             chunks.line_end, chunks.text, bm25(chunks_fts) \
             FROM chunks_fts JOIN chunks ON chunks.id = chunks_fts.rowid \
             LEFT JOIN files ON files.path = chunks.path \
             WHERE chunks_fts.tokens MATCH ?1 \
             ORDER BY bm25(chunks_fts), COALESCE(files.mtime_ns, 0) DESC, \
             chunks.path, chunks.line_start LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![expression, fetch_limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, f64>(6)?,
            ))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (id, path, heading_path, line_start, line_end, text, rank) = row?;
            hits.push(KeywordHit {
                chunk_id: id,
                score: -rank,
                snippet: make_snippet(&text, &distinct, self.tokenize),
                path,
                heading_path,
                line_start,
                line_end,
            });
        }
        // File-name candidates enter the pool even when their body score
        // or a partial file name kept them out of the BM25 window.
        let known: std::collections::HashSet<i64> = hits.iter().map(|h| h.chunk_id).collect();
        for cand in filename_candidate_hits(conn, query, &distinct, self.tokenize)? {
            if !known.contains(&cand.chunk_id) {
                hits.push(cand);
            }
        }
        let mtimes = file_mtimes(conn);
        let mut ranked = rank_keyword_hits(hits, query, &distinct, self.tokenize, &mtimes);
        ranked.truncate(limit);
        Ok(ranked)
    }
}

/// Read-only LIKE fallback for libraries indexed before the FTS table
/// existed (upgrade path): the read-only find contract cannot build the FTS
/// table, so match stored text directly instead of returning zero hits.
pub(crate) fn like_keyword_search(
    conn: &Connection,
    tokenize: Option<Tokenize>,
    query: &str,
    limit: usize,
) -> Result<Vec<KeywordHit>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let tokenize = tokenize.unwrap_or(|s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_lowercase())
            .collect()
    });
    let mut distinct: Vec<String> = Vec::new();
    for token in tokenize(query) {
        if !distinct.contains(&token) {
            distinct.push(token);
        }
    }
    if distinct.is_empty() {
        return Ok(Vec::new());
    }
    fn like_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if matches!(c, '%' | '_' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        out
    }
    let mut sql = String::from(
        "SELECT id, path, heading_path, line_start, line_end, text FROM chunks WHERE ",
    );
    let mut params: Vec<String> = Vec::new();
    for (i, token) in distinct.iter().enumerate() {
        if i > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str(
            "(text LIKE ? ESCAPE '\\' OR heading_path LIKE ? ESCAPE '\\' OR path LIKE ? ESCAPE '\\')",
        );
        let pattern = format!("%{}%", like_escape(token));
        params.push(pattern.clone());
        params.push(pattern.clone());
        params.push(pattern);
    }
    sql.push_str(" LIMIT ?");
    let limit_i64 = (distinct.len() * 20).max(TIE_GROUP_CAP).max(limit) as i64;
    let limit_param = limit_i64.to_string();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        rusqlite::params_from_iter(params.iter().chain(std::iter::once(&limit_param))),
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        },
    )?;
    // SQL LIKE is ASCII case-insensitive; mirror that in the Rust-side check
    // so a mixed-case token is not dropped after the SQL match.
    let lowered: Vec<String> = distinct.iter().map(|t| t.to_lowercase()).collect();
    // The document title is part of the searchable text for every chunk.
    let title_rows: Vec<(String, i64, String)> = {
        let mut out = Vec::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT path, ord, heading_path FROM chunks ORDER BY path, ord")
            && let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
        {
            for row in rows.flatten() {
                out.push(row);
            }
        }
        out
    };
    let titles = document_title_map(&title_rows);
    let mut hits = Vec::new();
    let mut known: std::collections::HashSet<i64> = std::collections::HashSet::new();
    for row in rows {
        let (id, path, heading_path, line_start, line_end, text) = row?;
        let body_haystack = format!("{text}\n{heading_path}").to_lowercase();
        let path_haystack = path.to_lowercase();
        let title_haystack = titles
            .get(&path)
            .map(|t| t.to_lowercase())
            .unwrap_or_default();
        let body_matched = lowered
            .iter()
            .filter(|t| body_haystack.contains(t.as_str()))
            .count();
        let path_matched = lowered
            .iter()
            .filter(|t| path_haystack.contains(t.as_str()))
            .count();
        let title_matched = lowered
            .iter()
            .filter(|t| !title_haystack.is_empty() && title_haystack.contains(t.as_str()))
            .count();
        if body_matched == 0 && path_matched == 0 && title_matched == 0 {
            continue;
        }
        let score = (body_matched + title_matched) as f64;
        known.insert(id);
        hits.push(KeywordHit {
            chunk_id: id,
            score,
            snippet: make_snippet(&text, &distinct, tokenize),
            path,
            heading_path,
            line_start,
            line_end,
        });
    }
    // Partial file names are substrings of the path, but a file-name
    // candidate can still be missed when the SQL window filled first.
    for cand in filename_candidate_hits(conn, query, &distinct, tokenize)? {
        if !known.contains(&cand.chunk_id) {
            known.insert(cand.chunk_id);
            hits.push(cand);
        }
    }
    // Chunks that match only through the document title never reach
    // the SQL above, because the title lives on another chunk.
    for cand in title_candidate_hits(conn, &distinct, tokenize)? {
        if !known.contains(&cand.chunk_id) {
            known.insert(cand.chunk_id);
            hits.push(cand);
        }
    }
    let mtimes = file_mtimes(conn);
    let mut ranked = rank_keyword_hits(hits, query, &distinct, tokenize, &mtimes);
    ranked.truncate(limit);
    Ok(ranked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_tokenize(s: &str) -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_lowercase())
            .collect()
    }

    #[test]
    fn quote_doubles_embedded_quotes() {
        assert_eq!(quote_token("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn matcher_joins_distinct_with_or() {
        assert_eq!(matcher(&["a".into(), "b".into()]), "\"a\" OR \"b\"");
    }

    #[test]
    fn truncate_keeps_char_boundary() {
        assert_eq!(truncate_bytes("ab", 4), "ab");
        assert_eq!(truncate_bytes("abc", 10), "abc");
        assert_eq!(truncate_bytes("x", 4), "x");
    }

    #[test]
    fn snippet_prefers_first_matching_line_and_fits_budget() {
        let text = "nothing here\nthe FTS index works\ntrailing ".to_string() + &"x".repeat(500);
        let snippet = make_snippet(&text, &["fts".to_string()], test_tokenize);
        assert!(snippet.contains("the FTS index works"));
        assert!(snippet.len() <= MAX_SNIPPET_BYTES);
    }

    #[test]
    fn snippet_falls_back_to_head_lines_for_heading_only_match() {
        let snippet = make_snippet("alpha\nbeta", &["zzz".to_string()], test_tokenize);
        assert_eq!(snippet, "alpha\nbeta");
    }

    #[test]
    fn snippet_caps_single_long_line_with_term_inside() {
        let line = "word ".repeat(60) + "needle " + &"word ".repeat(60);
        assert!(line.len() > MAX_SNIPPET_BYTES);
        let snippet = make_snippet(&line, &["needle".to_string()], test_tokenize);
        assert!(snippet.len() <= MAX_SNIPPET_BYTES);
        assert!(snippet.contains("needle"));
    }

    #[test]
    fn row_tokens_include_heading_tokens() {
        let joined = row_tokens(
            "body text",
            "Heading Words",
            "docs/note.md",
            "Heading Words",
            test_tokenize,
        );
        for want in ["body", "text", "heading", "words"] {
            assert!(
                joined.split(' ').any(|t| t == want),
                "missing {want} in {joined}"
            );
        }
    }

    #[test]
    fn like_fallback_returns_title_only_chunks() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); \
             CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES ('docs/doc.md', 'h', 1, 0)",
            [],
        )
        .unwrap();
        for (id, ord, heading, text) in [
            (1_i64, 0_i64, "", "preamble intro words"),
            (2, 1, "Zebra Title", "first body alphaone"),
            (3, 2, "Later Section", "later body betatwo"),
        ] {
            conn.execute(
                "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text) VALUES (?1, 'docs/doc.md', ?2, ?3, 1, 1, 'h', ?4)",
                rusqlite::params![id, ord, heading, text],
            )
            .unwrap();
        }
        let hits = like_keyword_search(&conn, Some(test_tokenize), "zebra", 10).unwrap();
        let ids: Vec<i64> = hits.iter().map(|h| h.chunk_id).collect();
        assert!(ids.contains(&1), "preamble title-only chunk: {hits:?}");
        assert!(ids.contains(&3), "later title-only chunk: {hits:?}");
    }

    #[test]
    fn row_tokens_boost_file_name_tokens() {
        let joined = row_tokens(
            "unrelated body",
            "",
            "design/COMPETITOR-T3-ORCA-PASEO-2026-12-13.md",
            "",
            test_tokenize,
        );
        let count = joined.split(' ').filter(|t| *t == "competitor").count();
        assert_eq!(count, FILENAME_BOOST, "file name must be boosted: {joined}");
        assert_eq!(file_name_of("a/b/c.md"), "c.md");
        assert_eq!(file_name_of("c.md"), "c.md");
    }
}
