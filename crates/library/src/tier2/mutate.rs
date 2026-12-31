use super::store::{WorkItem, has_table};
use super::{db_err, hash_bytes, now_ns};
use crate::chunk;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use wefton_foundation::core_error::WeftonError;
use wefton_storage::st_store::{LibraryDb, LibraryTransaction};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApplyStatus {
    Applied,
    Stale,
}

pub(super) struct PageOutcome<'a> {
    pub vendor: &'a str,
    pub reading: &'a str,
    pub verified: bool,
    pub verify_vendor: Option<&'a str>,
    pub verify_reading: Option<&'a str>,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub render_hash: &'a str,
}

fn next_fresh_chunk_id(tx: &LibraryTransaction<'_>) -> Result<i64, WeftonError> {
    let mut max_id: i64 = tx
        .query_row("SELECT COALESCE(MAX(id), 0) FROM chunks", [], |r| r.get(0))
        .map_err(db_err)?;
    if has_table(tx, "chunks_fts")? {
        let fts_max: i64 = tx
            .query_row("SELECT COALESCE(MAX(rowid), 0) FROM chunks_fts", [], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        max_id = max_id.max(fts_max);
    }
    if has_table(tx, "vectors")? {
        let vec_max: i64 = tx
            .query_row("SELECT COALESCE(MAX(chunk_id), 0) FROM vectors", [], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        max_id = max_id.max(vec_max);
    }
    Ok(max_id.saturating_add(1))
}

pub(super) fn rewrite_page_chunks_in_tx(
    tx: &LibraryTransaction<'_>,
    path: &str,
    page: u32,
    vendor: &str,
    reading: &str,
    verified: bool,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<(), WeftonError> {
    let has_fts = has_table(tx, "chunks_fts")?;
    let has_vectors = has_table(tx, "vectors")?;
    let next_id = next_fresh_chunk_id(tx)?;
    let page_prefix = format!("p.{page}");
    let existing_ids: Vec<i64> = {
        let mut stmt = tx
            .prepare("SELECT id, meta FROM chunks WHERE path=?1")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![path], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        let mut ids = Vec::new();
        for row in rows {
            let (id, meta_str) = row.map_err(db_err)?;
            if let Ok(meta) = serde_json::from_str::<Value>(&meta_str)
                && meta.get("page").and_then(Value::as_u64) == Some(u64::from(page))
            {
                ids.push(id);
            }
        }
        ids
    };
    for id in existing_ids {
        if has_fts {
            tx.execute("DELETE FROM chunks_fts WHERE rowid=?1", params![id])
                .map_err(db_err)?;
        }
        if has_vectors {
            tx.execute("DELETE FROM vectors WHERE chunk_id=?1", params![id])
                .map_err(db_err)?;
        }
        tx.execute("DELETE FROM chunks WHERE id=?1", params![id])
            .map_err(db_err)?;
    }
    let base_ord: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(ord), -1) + 1 FROM chunks WHERE path=?1",
            params![path],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let mut chunks = chunk::split(reading, true, 1);
    if chunks.is_empty() {
        chunks.push(chunk::Chunk {
            heading_path: String::new(),
            line_start: 1,
            line_end: 1,
            text: reading.to_owned(),
        });
    }
    let meta = json!({
        "page": page,
        "tier2": {
            "vendor": vendor,
            "verified": verified,
        }
    })
    .to_string();
    for (offset, mut c) in chunks.into_iter().enumerate() {
        let id = next_id.saturating_add(offset as i64);
        let ord = base_ord + offset as i64;
        c.heading_path = if c.heading_path.is_empty() {
            page_prefix.clone()
        } else {
            format!("{page_prefix} > {}", c.heading_path)
        };
        let h = hash_bytes(format!("{page}:{}", c.text).as_bytes());
        tx.execute(
            "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                path,
                ord,
                c.heading_path,
                c.line_start as i64,
                c.line_end as i64,
                h,
                c.text,
                &meta
            ],
        )
        .map_err(db_err)?;
    }
    // A Tantivy index still holds the old chunks: a stop after this commit
    // must read as unbuilt, not as complete.
    if has_table(tx, "schema_parts")? {
        tx.execute(
            "DELETE FROM schema_parts WHERE part=?1",
            params![crate::keyword::TANTIVY_SCHEMA_PART],
        )
        .map_err(db_err)?;
    }
    // The new chunks' keyword rows land in the same transaction; the
    // removed chunks' rows went out with them above.
    if let Some(tok) = tokenize {
        crate::keyword::sync_file_in_tx(tx, path, &[], tok).map_err(db_err)?;
    }
    Ok(())
}

pub(super) fn verify_row_still_active(
    tx: &LibraryTransaction<'_>,
    path: &str,
    page: u32,
    file_hash: &str,
) -> Result<bool, WeftonError> {
    let current_hash: Option<String> = tx
        .query_row(
            "SELECT content_hash FROM files WHERE path=?1",
            params![path],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    if current_hash.as_deref() != Some(file_hash) {
        return Ok(false);
    }
    let status: Option<String> = tx
        .query_row(
            "SELECT status FROM tier2_pages WHERE path=?1 AND page=?2 AND file_hash=?3",
            params![path, i64::from(page), file_hash],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    Ok(matches!(status.as_deref(), Some("pending" | "failed")))
}

pub(super) fn replace_page_chunks_and_mark_done(
    conn: &LibraryDb,
    item: &WorkItem,
    outcome: &PageOutcome<'_>,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<ApplyStatus, WeftonError> {
    let tx = conn.transaction()?;
    if !verify_row_still_active(&tx, &item.path, item.page, &item.file_hash)? {
        return Ok(ApplyStatus::Stale);
    }
    rewrite_page_chunks_in_tx(
        &tx,
        &item.path,
        item.page,
        outcome.vendor,
        outcome.reading,
        outcome.verified,
        tokenize,
    )?;
    let updated = tx
        .execute(
            "UPDATE tier2_pages SET status='done', vendor=?1, reading=?2, verify_vendor=?3, \
             verify_reading=?4, verified=?5, render_hash=CASE WHEN ?6 != '' THEN ?6 ELSE render_hash END, \
             tokens_in=tokens_in+?7, tokens_out=tokens_out+?8, updated_ns=?9 \
             WHERE path=?10 AND page=?11 AND file_hash=?12",
            params![
                outcome.vendor,
                outcome.reading,
                outcome.verify_vendor,
                outcome.verify_reading,
                if outcome.verified { 1i64 } else { 0i64 },
                outcome.render_hash,
                outcome.tokens_in as i64,
                outcome.tokens_out as i64,
                now_ns(),
                &item.path,
                i64::from(item.page),
                &item.file_hash,
            ],
        )
        .map_err(db_err)?;
    if updated != 1 {
        return Ok(ApplyStatus::Stale);
    }
    tx.commit().map_err(db_err)?;
    Ok(ApplyStatus::Applied)
}

pub(super) fn mark_disagree(
    conn: &LibraryDb,
    item: &WorkItem,
    outcome: &PageOutcome<'_>,
) -> Result<ApplyStatus, WeftonError> {
    let tx = conn.transaction()?;
    if !verify_row_still_active(&tx, &item.path, item.page, &item.file_hash)? {
        return Ok(ApplyStatus::Stale);
    }
    let updated = tx
        .execute(
            "UPDATE tier2_pages SET status='disagree', vendor=?1, reading=?2, verify_vendor=?3, \
             verify_reading=?4, verified=0, render_hash=CASE WHEN ?5 != '' THEN ?5 ELSE render_hash END, \
             tokens_in=tokens_in+?6, tokens_out=tokens_out+?7, updated_ns=?8 \
             WHERE path=?9 AND page=?10 AND file_hash=?11",
            params![
                outcome.vendor,
                outcome.reading,
                outcome.verify_vendor,
                outcome.verify_reading,
                outcome.render_hash,
                outcome.tokens_in as i64,
                outcome.tokens_out as i64,
                now_ns(),
                &item.path,
                i64::from(item.page),
                &item.file_hash,
            ],
        )
        .map_err(db_err)?;
    if updated != 1 {
        return Ok(ApplyStatus::Stale);
    }
    tx.commit().map_err(db_err)?;
    Ok(ApplyStatus::Applied)
}

pub(super) fn mark_failed(
    conn: &LibraryDb,
    item: &WorkItem,
    vendor: Option<&str>,
) -> Result<ApplyStatus, WeftonError> {
    let tx = conn.transaction()?;
    if !verify_row_still_active(&tx, &item.path, item.page, &item.file_hash)? {
        return Ok(ApplyStatus::Stale);
    }
    let updated = tx
        .execute(
            "UPDATE tier2_pages SET status='failed', vendor=COALESCE(vendor, ?1), \
             retries=retries+1, updated_ns=?2 \
             WHERE path=?3 AND page=?4 AND file_hash=?5",
            params![
                vendor,
                now_ns(),
                &item.path,
                i64::from(item.page),
                &item.file_hash,
            ],
        )
        .map_err(db_err)?;
    if updated != 1 {
        return Ok(ApplyStatus::Stale);
    }
    tx.commit().map_err(db_err)?;
    Ok(ApplyStatus::Applied)
}

pub(super) fn mark_failed_with_cached_primary(
    conn: &LibraryDb,
    item: &WorkItem,
    primary_vendor: &str,
    primary_reading: &str,
    render_hash: &str,
    tokens_in: u64,
    tokens_out: u64,
) -> Result<ApplyStatus, WeftonError> {
    let tx = conn.transaction()?;
    if !verify_row_still_active(&tx, &item.path, item.page, &item.file_hash)? {
        return Ok(ApplyStatus::Stale);
    }
    let updated = tx
        .execute(
            "UPDATE tier2_pages SET status='failed', vendor=?1, reading=?2, \
             render_hash=CASE WHEN ?3 != '' THEN ?3 ELSE render_hash END, \
             tokens_in=tokens_in+?4, tokens_out=tokens_out+?5, \
             retries=retries+1, updated_ns=?6 \
             WHERE path=?7 AND page=?8 AND file_hash=?9",
            params![
                primary_vendor,
                primary_reading,
                render_hash,
                tokens_in as i64,
                tokens_out as i64,
                now_ns(),
                &item.path,
                i64::from(item.page),
                &item.file_hash,
            ],
        )
        .map_err(db_err)?;
    if updated != 1 {
        return Ok(ApplyStatus::Stale);
    }
    tx.commit().map_err(db_err)?;
    Ok(ApplyStatus::Applied)
}

pub(super) fn cache_primary_pending(
    conn: &LibraryDb,
    item: &WorkItem,
    primary_vendor: &str,
    primary_reading: &str,
    render_hash: &str,
    tokens_in: u64,
    tokens_out: u64,
) -> Result<ApplyStatus, WeftonError> {
    let tx = conn.transaction()?;
    if !verify_row_still_active(&tx, &item.path, item.page, &item.file_hash)? {
        return Ok(ApplyStatus::Stale);
    }
    let updated = tx
        .execute(
            "UPDATE tier2_pages SET status='pending', vendor=?1, reading=?2, \
             render_hash=CASE WHEN ?3 != '' THEN ?3 ELSE render_hash END, \
             tokens_in=tokens_in+?4, tokens_out=tokens_out+?5, updated_ns=?6 \
             WHERE path=?7 AND page=?8 AND file_hash=?9",
            params![
                primary_vendor,
                primary_reading,
                render_hash,
                tokens_in as i64,
                tokens_out as i64,
                now_ns(),
                &item.path,
                i64::from(item.page),
                &item.file_hash,
            ],
        )
        .map_err(db_err)?;
    if updated != 1 {
        return Ok(ApplyStatus::Stale);
    }
    tx.commit().map_err(db_err)?;
    Ok(ApplyStatus::Applied)
}
