use super::mutate::rewrite_page_chunks_in_tx;
use super::{SCHEMA_PART, Tier2SyncTargets, db_err, hash_bytes, now_ns};
use crate::ingest::pdf_detect::Tier2Reason;
use crate::keyword::KeywordBackend;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use std::collections::BTreeMap;
use wefton_foundation::core_error::WeftonError;
use wefton_storage::st_store::{LibraryDb, LibraryTransaction};

#[derive(Clone, Debug)]
pub(super) struct WorkItem {
    pub path: String,
    pub page: u32,
    pub file_hash: String,
    pub reason: Tier2Reason,
    pub page_hash: String,
    pub cached_vendor: Option<String>,
    pub cached_reading: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct PriorDone {
    pub reason: Tier2Reason,
    pub vendor: String,
    pub reading: String,
    pub verify_vendor: Option<String>,
    pub verify_reading: Option<String>,
    pub verified: bool,
    pub page_hash: String,
    pub render_hash: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub inserted: usize,
    pub chunks_mutated: bool,
    pub deleted: usize,
}

pub(super) fn has_table(conn: &LibraryDb, name: &str) -> Result<bool, WeftonError> {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        params![name],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .map_err(db_err)
}

fn column_exists(conn: &LibraryDb, table: &str, col: &str) -> Result<bool, WeftonError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(db_err)?;
    for row in rows {
        if row.map_err(db_err)? == col {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ensure_tier2_columns(conn: &LibraryTransaction<'_>) -> Result<(), WeftonError> {
    for (col, ddl) in [
        ("retries", "INTEGER NOT NULL DEFAULT 0"),
        ("page_hash", "TEXT NOT NULL DEFAULT ''"),
        ("render_hash", "TEXT NOT NULL DEFAULT ''"),
        ("verified", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !column_exists(conn, "tier2_pages", col)? {
            conn.execute(
                &format!("ALTER TABLE tier2_pages ADD COLUMN {col} {ddl}"),
                [],
            )
            .map_err(db_err)?;
        }
    }
    Ok(())
}

pub fn ensure_schema(db: &LibraryDb) -> Result<(), WeftonError> {
    let conn = db.transaction()?;
    conn.execute_batch(
        "
         CREATE TABLE IF NOT EXISTS schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE IF NOT EXISTS tier2_pages(\
             path TEXT NOT NULL, \
             page INTEGER NOT NULL, \
             file_hash TEXT NOT NULL, \
             reason TEXT NOT NULL, \
             status TEXT NOT NULL CHECK(status IN ('pending','done','disagree','failed')), \
             vendor TEXT, \
             reading TEXT, \
             verify_vendor TEXT, \
             verify_reading TEXT, \
             tokens_in INTEGER NOT NULL DEFAULT 0, \
             tokens_out INTEGER NOT NULL DEFAULT 0, \
             updated_ns INTEGER NOT NULL DEFAULT 0, \
             retries INTEGER NOT NULL DEFAULT 0, \
             page_hash TEXT NOT NULL DEFAULT '', \
             render_hash TEXT NOT NULL DEFAULT '', \
             verified INTEGER NOT NULL DEFAULT 0, \
             PRIMARY KEY(path, page, file_hash)\
         );",
    )
    .map_err(db_err)?;
    ensure_tier2_columns(&conn)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_parts(part) VALUES (?1)",
        params![SCHEMA_PART],
    )
    .map_err(db_err)?;
    conn.commit_schema()
}

// Keep one candidate per pending page across index/renderer transactions.
// Never put the old reading into the live row (also used for verifier retries).
fn preserve_candidates(tx: &LibraryTransaction<'_>) -> Result<(), WeftonError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS tier2_render_candidates(
        path TEXT NOT NULL, page INTEGER NOT NULL, reason TEXT NOT NULL,
        vendor TEXT NOT NULL, reading TEXT NOT NULL, verify_vendor TEXT,
        verify_reading TEXT, verified INTEGER NOT NULL, page_hash TEXT NOT NULL,
        render_hash TEXT NOT NULL, PRIMARY KEY(path,page));
        INSERT OR REPLACE INTO tier2_render_candidates
        SELECT old.path,old.page,old.reason,old.vendor,old.reading,old.verify_vendor,
               old.verify_reading,old.verified,old.page_hash,old.render_hash
        FROM tier2_pages old JOIN files f ON f.path=old.path
        JOIN tier2_pages fresh ON fresh.path=f.path AND fresh.file_hash=f.content_hash
             AND fresh.page=old.page AND fresh.page_hash=old.page_hash AND fresh.reason=old.reason
        WHERE old.file_hash!=fresh.file_hash AND old.status='done' AND fresh.status='pending'
             AND old.render_hash!='' AND old.vendor IS NOT NULL AND old.reading IS NOT NULL
        ORDER BY old.updated_ns;
        DELETE FROM tier2_render_candidates AS c WHERE NOT EXISTS (
            SELECT 1 FROM tier2_pages t JOIN files f ON f.path=t.path AND f.content_hash=t.file_hash
            WHERE t.path=c.path AND t.page=c.page AND t.status IN ('pending','failed')
                AND t.reason=c.reason AND t.page_hash=c.page_hash);
        CREATE TRIGGER IF NOT EXISTS tier2_clear_candidate AFTER UPDATE OF status ON tier2_pages
        WHEN NEW.status IN ('done','disagree') BEGIN
            DELETE FROM tier2_render_candidates WHERE path=NEW.path AND page=NEW.page;
        END;",
    )
    .map_err(db_err)
}

pub(super) fn snapshot_prior_done_renders(
    conn: &LibraryDb,
) -> Result<BTreeMap<(String, u32), PriorDone>, WeftonError> {
    if !has_table(conn, "tier2_pages")? {
        return Ok(BTreeMap::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT t.path, t.page, t.reason, t.vendor, t.reading, t.verify_vendor, \
             t.verify_reading, t.verified, t.page_hash, t.render_hash \
             FROM tier2_render_candidates t",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |r| {
            let reason_str: String = r.get(2)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(1) as u32,
                PriorDone {
                    reason: Tier2Reason::parse(&reason_str).unwrap_or(Tier2Reason::Scan),
                    vendor: r.get(3)?,
                    reading: r.get(4)?,
                    verify_vendor: r.get(5)?,
                    verify_reading: r.get(6)?,
                    verified: r.get::<_, i64>(7)? != 0,
                    page_hash: r.get(8)?,
                    render_hash: r.get(9)?,
                },
            ))
        })
        .map_err(db_err)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (path, page, prior) = row.map_err(db_err)?;
        out.entry((path, page)).or_insert(prior);
    }
    Ok(out)
}

struct FlaggedPageGroup {
    reason: String,
    fingerprint_buf: String,
}

pub fn reconcile_tier0_tx(
    tx: &LibraryTransaction<'_>,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<ReconcileOutcome, WeftonError> {
    if !has_table(tx, "tier2_pages")? {
        return Ok(ReconcileOutcome::default());
    }
    ensure_tier2_columns(tx)?;
    let flagged_rows: Vec<(String, String, i64, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT c.path, f.content_hash, c.ord, c.text, c.meta \
                 FROM chunks c JOIN files f ON f.path = c.path \
                 WHERE c.meta LIKE '%\"needs_tier2\":true%' \
                 ORDER BY c.path ASC, c.ord ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };

    let mut groups: BTreeMap<(String, String, u32), FlaggedPageGroup> = BTreeMap::new();
    for (path, file_hash, ord, text, meta_str) in flagged_rows {
        if file_hash.is_empty() {
            continue;
        }
        let Ok(meta) = serde_json::from_str::<Value>(&meta_str) else {
            continue;
        };
        if meta.get("needs_tier2").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(page_i64) = meta.get("page").and_then(Value::as_i64) else {
            continue;
        };
        if page_i64 <= 0 {
            continue;
        }
        let page = page_i64 as u32;
        let reason = meta
            .get("tier2_reason")
            .and_then(Value::as_str)
            .unwrap_or("scan")
            .to_owned();
        let entry = groups
            .entry((path, file_hash, page))
            .or_insert_with(|| FlaggedPageGroup {
                reason: reason.clone(),
                fingerprint_buf: format!("{reason}\0"),
            });
        entry
            .fingerprint_buf
            .push_str(&format!("{ord}\0{text}\0{meta_str}\0"));
    }

    let mut outcome = ReconcileOutcome::default();
    let ts = now_ns();

    for ((path, file_hash, page), group) in groups {
        let page_hash = hash_bytes(group.fingerprint_buf.as_bytes());
        let existing: Option<(String, Option<String>, Option<String>, i64)> = tx
            .query_row(
                "SELECT status, vendor, reading, verified FROM tier2_pages \
                 WHERE path=?1 AND page=?2 AND file_hash=?3",
                params![&path, i64::from(page), &file_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db_err)?;

        if let Some((status, vendor, reading, verified)) = existing {
            if status == "done"
                && let (Some(v), Some(r)) = (vendor, reading)
            {
                rewrite_page_chunks_in_tx(tx, &path, page, &v, &r, verified != 0, tokenize)?;
                outcome.chunks_mutated = true;
            }
            tx.execute(
                "UPDATE tier2_pages SET page_hash=CASE WHEN page_hash='' THEN ?1 ELSE page_hash END \
                 WHERE path=?2 AND page=?3 AND file_hash=?4",
                params![&page_hash, &path, i64::from(page), &file_hash],
            )
            .map_err(db_err)?;
            continue;
        }

        let n = tx
            .execute(
                "INSERT OR IGNORE INTO tier2_pages(path, page, file_hash, reason, status, updated_ns, page_hash) \
                 VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6)",
                params![&path, i64::from(page), &file_hash, &group.reason, ts, &page_hash],
            )
            .map_err(db_err)?;
        outcome.inserted += n;
    }

    preserve_candidates(tx)?;
    outcome.deleted = tx
        .execute(
            "DELETE FROM tier2_pages WHERE NOT EXISTS (\
                SELECT 1 FROM files f WHERE f.path = tier2_pages.path AND f.content_hash = tier2_pages.file_hash\
             )",
            [],
        )
        .map_err(db_err)?;

    Ok(outcome)
}

pub(super) fn sync_pending_internal(
    conn: &LibraryDb,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<ReconcileOutcome, WeftonError> {
    ensure_schema(conn)?;
    let tx = conn.transaction()?;
    let outcome = reconcile_tier0_tx(&tx, tokenize)?;
    tx.commit().map_err(db_err)?;
    Ok(outcome)
}

pub fn sync_pending_from_chunks(conn: &LibraryDb) -> Result<usize, WeftonError> {
    Ok(sync_pending_internal(conn, None)?.inserted)
}

pub(super) fn load_work_items(conn: &LibraryDb) -> Result<Vec<WorkItem>, WeftonError> {
    let mut stmt = conn
        .prepare(
            "SELECT t.path, t.page, t.file_hash, t.reason, t.page_hash, t.vendor, t.reading \
             FROM tier2_pages t JOIN files f ON f.path = t.path AND f.content_hash = t.file_hash \
             WHERE t.status='pending' OR (t.status='failed' AND t.retries < 2) \
             ORDER BY t.reason ASC, t.path ASC, t.page ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |r| {
            let reason_str: String = r.get(3)?;
            Ok(WorkItem {
                path: r.get(0)?,
                page: r.get::<_, i64>(1)?.max(1) as u32,
                file_hash: r.get(2)?,
                reason: Tier2Reason::parse(&reason_str).unwrap_or(Tier2Reason::Scan),
                page_hash: r.get::<_, String>(4).unwrap_or_default(),
                cached_vendor: r.get(5)?,
                cached_reading: r.get(6)?,
            })
        })
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(super) fn file_hash_still_matches(
    conn: &LibraryDb,
    path: &str,
    expected_hash: &str,
) -> Result<bool, WeftonError> {
    let current: Option<String> = conn
        .query_row(
            "SELECT content_hash FROM files WHERE path=?1",
            params![path],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    Ok(current.as_deref() == Some(expected_hash))
}

pub(super) fn sync_search_indexes(
    conn: &LibraryDb,
    targets: &Tier2SyncTargets<'_>,
) -> Result<(), WeftonError> {
    if let Some(kw) = targets.keyword {
        kw.sync(conn)?;
        if let Some(tantivy_dir) = targets.tantivy_dir
            && let Some(tok) = kw.tokenize_fn()
        {
            let total_chunks: i64 = conn
                .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
                .map_err(db_err)?;
            let cfg_wants_tantivy = targets.data_dir.is_some_and(|data| {
                match crate::search::FindConfig::load(data)
                    .unwrap_or_default()
                    .keyword_backend
                {
                    crate::search::KeywordBackendChoice::Tantivy => true,
                    crate::search::KeywordBackendChoice::Fts5 => false,
                    crate::search::KeywordBackendChoice::Auto => {
                        (total_chunks.max(0) as usize) > crate::keyword::tantivy_auto_threshold()
                    }
                }
            });
            if tantivy_dir.is_dir() || cfg_wants_tantivy {
                let tantivy = crate::keyword::TantivyBackend::new(tantivy_dir, tok);
                tantivy.sync(conn)?;
            }
        }
    }
    if let Some(emb) = targets.embedder {
        propagate_write_refusal(crate::embed::embed_missing(conn, emb, usize::MAX))?;
    } else if let Some(data_dir) = targets.data_dir
        && has_table(conn, "vectors")?
        && let Ok(ort_emb) =
            crate::embed::OrtEmbedder::load_default(data_dir, crate::embed::DEFAULT_INTRA_THREADS)
    {
        propagate_write_refusal(crate::embed::embed_missing(conn, &ort_emb, usize::MAX))?;
    }
    Ok(())
}

fn propagate_write_refusal(
    result: Result<crate::embed::EmbedStats, WeftonError>,
) -> Result<(), WeftonError> {
    match result {
        Err(error) if wefton_foundation::core_error::is_schema_write_refusal(&error) => Err(error),
        _ => Ok(()),
    }
}
