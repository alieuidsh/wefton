//! In-place incremental delta patching over a cloned previous generation DB,
//! strict budget guard hook, and error-propagating size-cap degradation.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::bounds::{BuildTimer, IndexBounds};
use crate::exclusions::{ExclusionEngine, FileDisposition, SkipCounts, SkipReason};
use crate::generations::{PublishHook, PublishStage};
use crate::git_objects::GitTreeEntry;
use crate::schema::sqlite_err;
use crate::structure::{
    EdgeKind, ExtractionOutcome, StoredRef, StoredSymbol, StructureExtractor, SymbolKind,
    resolve_references,
};
use crate::text_layer::{TextIndexBackend, sha256_hex};

/// Wrapper `PublishHook` enforcing wall & RSS caps immediately before `atomic_rename` (`AfterSyncDb`).
pub(crate) struct BudgetGuardHook<'a, H: PublishHook> {
    pub inner: &'a mut H,
    pub bounds: &'a IndexBounds,
    pub started: BuildTimer<'a>,
    pub is_incremental: bool,
}

impl<H: PublishHook> PublishHook for BudgetGuardHook<'_, H> {
    fn on_stage(&mut self, stage: PublishStage) -> Result<(), WeftonError> {
        if matches!(
            stage,
            PublishStage::AfterPopulate | PublishStage::AfterFinalizeDb | PublishStage::AfterSyncDb
        ) {
            self.bounds
                .check_budget(self.started, self.is_incremental)?;
        }
        self.inner.on_stage(stage)
    }
}

/// Exact on-disk SQLite database size in bytes (`page_count * page_size`); propagates PRAGMA query
/// errors (never defaults to 0, and includes freelist pages so it matches `fs::metadata().len()`).
pub(crate) fn estimated_db_bytes(conn: &Connection) -> Result<u64, WeftonError> {
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_db_size_read_failed", e))?;
    let page_size: i64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_db_size_read_failed", e))?;
    Ok((pages.max(0) as u64).saturating_mul(page_size.max(0) as u64))
}

/// Compact dead freelist pages left by incremental row deletes / FTS5 optimize via `VACUUM`
/// before considering data degradation.
pub(crate) fn reclaim_freelist_if_needed(conn: &Connection) -> Result<(), WeftonError> {
    let free_pages: i64 = conn
        .query_row("PRAGMA freelist_count", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_db_size_read_failed", e))?;
    if free_pages > 0 {
        conn.execute_batch("VACUUM;")
            .map_err(|e| sqlite_err("index_db_vacuum_failed", e))?;
    }
    Ok(())
}

/// Post-degradation structural counts so metadata reflects what actually remains in the DB.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PostDegradeCounts {
    pub symbol_count: u64,
    pub edge_count: u64,
    pub any_extracted: bool,
}

/// Degrade the database in tiered order (`idents` -> `trigrams` -> `symbols/refs/edges`) until
/// it fits inside `cap`. Refuses publication with `index_size_cap_exceeded` if even the minimum
/// degraded DB still exceeds `cap`.
pub(crate) fn degrade_to_size_cap(
    conn: &Connection,
    cap: u64,
) -> Result<PostDegradeCounts, WeftonError> {
    conn.execute_batch("DELETE FROM idents; VACUUM;")
        .map_err(|e| sqlite_err("index_size_degrade_failed", e))?;
    if estimated_db_bytes(conn)? > cap {
        conn.execute_batch(
            "DROP TABLE IF EXISTS trigrams;\
             CREATE VIRTUAL TABLE trigrams USING fts5(body, content='', contentless_delete=1, tokenize='trigram', detail=none);\
             UPDATE files SET layer = 'I0' WHERE is_tombstone = 0 AND layer = 'I1';\
             VACUUM;",
        )
        .map_err(|e| sqlite_err("index_size_degrade_failed", e))?;
    }
    if estimated_db_bytes(conn)? > cap {
        conn.execute_batch(
            "DELETE FROM edges; DELETE FROM ref_sites; DELETE FROM definitions;\
             UPDATE files SET layer = 'I0' WHERE is_tombstone = 0;\
             VACUUM;",
        )
        .map_err(|e| sqlite_err("index_size_degrade_failed", e))?;
    }
    let final_est = estimated_db_bytes(conn)?;
    if final_est > cap {
        return Err(bilingual_error(
            ErrorCode::LimitExceeded,
            "index_size_cap_exceeded",
            &format!(
                "index db size ({final_est} bytes) still exceeds hard cap ({cap} bytes) after full degradation; exclude paths in index-exclusions.txt and run `wefton index build --force-full`"
            ),
            &format!(
                "完整降級後索引資料庫大小（{final_est} 位元組）仍超過硬上限（{cap} 位元組）；請在 index-exclusions.txt 排除路徑並執行 `wefton index build --force-full`"
            ),
        ));
    }
    let symbol_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_size_degrade_count_failed", e))?;
    let edge_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_size_degrade_count_failed", e))?;
    let i2_files: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE is_tombstone = 0 AND layer = 'I2'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| sqlite_err("index_size_degrade_count_failed", e))?;
    Ok(PostDegradeCounts {
        symbol_count: symbol_count.max(0) as u64,
        edge_count: edge_count.max(0) as u64,
        any_extracted: i2_files > 0 || symbol_count > 0,
    })
}

/// Apply an incremental git diff delta directly onto a cloned copy of the previous base DB:
/// - deletes ONLY rows for `removed_or_changed` paths (including FTS5 `trigrams` via `contentless_delete=1`),
/// - parses and inserts ONLY `changed_entries` (preserving all unchanged I0/I1/I2 rows in-place),
/// - resolves `edges` deterministically across the updated symbol/ref tables,
/// - returns exact `(indexed_files, i0_only_files, indexed_text_bytes, symbol_count, edge_count, any_extracted)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn patch_seeded_db_delta(
    conn: &Connection,
    removed_or_changed: &BTreeSet<String>,
    changed_entries: &[GitTreeEntry],
    blobs: &BTreeMap<String, Vec<u8>>,
    exclusions: &ExclusionEngine,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    bounds: &IndexBounds,
    started: BuildTimer<'_>,
    skip_counts: &mut SkipCounts,
    reparsed_blobs: &mut u64,
) -> Result<(u64, u64, u64, u64, u64, bool), WeftonError> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| sqlite_err("index_tx_begin_failed", e))?;

    let body_res = (|| -> Result<(), WeftonError> {
        // 1. Remove stale rows for deleted/renamed-old/modified paths.
        for (idx, path) in removed_or_changed.iter().enumerate() {
            if idx % 64 == 0 {
                bounds.check_budget(started, true)?;
            }
            let existing: Option<(i64, String)> = conn
                .query_row(
                    "SELECT file_id, layer FROM files WHERE path = ?1",
                    params![path],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| sqlite_err("index_file_lookup_failed", e))?;
            if let Some((fid, layer)) = existing {
                if layer != "I0" {
                    conn.execute("DELETE FROM trigrams WHERE rowid = ?1", params![fid])
                        .map_err(|e| sqlite_err("index_trigram_delete_failed", e))?;
                    conn.execute("DELETE FROM idents WHERE file_id = ?1", params![fid])
                        .map_err(|e| sqlite_err("index_ident_delete_failed", e))?;
                }
                conn.execute("DELETE FROM definitions WHERE file_id = ?1", params![fid])
                    .map_err(|e| sqlite_err("index_symbol_delete_failed", e))?;
                conn.execute("DELETE FROM ref_sites WHERE file_id = ?1", params![fid])
                    .map_err(|e| sqlite_err("index_ref_delete_failed", e))?;
                conn.execute("DELETE FROM files WHERE file_id = ?1", params![fid])
                    .map_err(|e| sqlite_err("index_file_delete_failed", e))?;
            }
        }

        let mut next_file_id: i64 = conn
            .query_row("SELECT COALESCE(MAX(file_id), 0) + 1 FROM files", [], |r| {
                r.get(0)
            })
            .map_err(|e| sqlite_err("index_next_id_failed", e))?;
        let mut next_symbol_id: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(symbol_id), 0) + 1 FROM definitions",
                [],
                |r| r.get(0),
            )
            .map_err(|e| sqlite_err("index_next_id_failed", e))?;
        let mut next_ref_id: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(ref_id), 0) + 1 FROM ref_sites",
                [],
                |r| r.get(0),
            )
            .map_err(|e| sqlite_err("index_next_id_failed", e))?;

        // 2. Insert ONLY newly added/modified/renamed-to entries.
        for entry in changed_entries {
            bounds.check_budget(started, true)?;
            let Some(bytes) = blobs.get(&entry.blob_id) else {
                continue;
            };
            match exclusions.classify_content(&entry.path, bytes) {
                FileDisposition::Skip(reason) => {
                    skip_counts.record_skip(reason);
                    continue;
                }
                FileDisposition::IndexI0Only => {
                    let sha = sha256_hex(bytes);
                    let line_count = bytes.iter().filter(|&&b| b == b'\n').count() as i64 + 1;
                    conn.execute(
                        "INSERT INTO files(file_id, path, blob_id, content_sha256, language, layer, size_bytes, line_count, is_tombstone) \
                         VALUES (?1, ?2, ?3, ?4, NULL, 'I0', ?5, ?6, 0)",
                        params![
                            next_file_id,
                            entry.path,
                            entry.blob_id,
                            sha,
                            bytes.len() as i64,
                            line_count
                        ],
                    )
                    .map_err(|e| sqlite_err("index_file_insert_failed", e))?;
                    next_file_id += 1;
                    *reparsed_blobs += 1;
                }
                FileDisposition::IndexFull => {
                    let text = match std::str::from_utf8(bytes) {
                        Ok(s) => s,
                        Err(_) => {
                            skip_counts.record_skip(SkipReason::Binary);
                            continue;
                        }
                    };
                    let sha = sha256_hex(bytes);
                    let line_count = text.lines().count() as i64;
                    let file_id = next_file_id;
                    next_file_id += 1;
                    *reparsed_blobs += 1;

                    let (layer, language, extracted) = match extractor
                        .extract(&entry.path, bytes)
                        .require_containment()?
                    {
                        ExtractionOutcome::Extracted {
                            language,
                            symbols,
                            refs,
                            ..
                        } => ("I2", Some(language), Some((symbols, refs))),
                        ExtractionOutcome::UnsupportedLanguage => ("I1", None, None),
                        ExtractionOutcome::ParserFailed { .. } => {
                            skip_counts.record_skip(SkipReason::ParserFailed);
                            ("I1", None, None)
                        }
                    };
                    bounds.check_budget(started, true)?;

                    conn.execute(
                        "INSERT INTO files(file_id, path, blob_id, content_sha256, language, layer, size_bytes, line_count, is_tombstone) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0)",
                        params![
                            file_id,
                            entry.path,
                            entry.blob_id,
                            sha,
                            language,
                            layer,
                            bytes.len() as i64,
                            line_count
                        ],
                    )
                    .map_err(|e| sqlite_err("index_file_insert_failed", e))?;

                    text_backend.index_file(conn, file_id, text)?;

                    if let Some((syms, refs)) = extracted {
                        let mut qual_to_id: BTreeMap<String, i64> = BTreeMap::new();
                        let mut sym_stmt = conn
                            .prepare(
                                "INSERT INTO definitions(symbol_id, file_id, name, qualified_name, kind, scope, line, end_line, col) \
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                            )
                            .map_err(|e| sqlite_err("index_symbol_insert_failed", e))?;
                        for sym in syms {
                            let sym_id = next_symbol_id;
                            next_symbol_id += 1;
                            sym_stmt
                                .execute(params![
                                    sym_id,
                                    file_id,
                                    sym.name,
                                    sym.qualified_name,
                                    sym.kind.as_str(),
                                    sym.scope,
                                    sym.line,
                                    sym.end_line,
                                    sym.col
                                ])
                                .map_err(|e| sqlite_err("index_symbol_insert_failed", e))?;
                            qual_to_id.insert(sym.qualified_name, sym_id);
                        }
                        let mut ref_stmt = conn
                            .prepare(
                                "INSERT INTO ref_sites(ref_id, file_id, name, kind, scope, caller_symbol_id, line, col) \
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                            )
                            .map_err(|e| sqlite_err("index_ref_insert_failed", e))?;
                        for r in refs {
                            let ref_id = next_ref_id;
                            next_ref_id += 1;
                            let caller_id = r
                                .caller_qualified_name
                                .as_deref()
                                .and_then(|q| qual_to_id.get(q).copied());
                            ref_stmt
                                .execute(params![
                                    ref_id,
                                    file_id,
                                    r.name,
                                    r.kind.as_str(),
                                    r.scope,
                                    caller_id,
                                    r.line,
                                    r.col
                                ])
                                .map_err(|e| sqlite_err("index_ref_insert_failed", e))?;
                        }
                    }
                }
            }
        }

        bounds.check_budget(started, true)?;
        // 3. Re-resolve edges cleanly from updated `symbols` and `refs`.
        rebuild_edges_from_tables(conn)?;
        bounds.check_budget(started, true)?;
        Ok(())
    })();

    match body_res {
        Ok(()) => {
            conn.execute_batch("COMMIT;")
                .map_err(|e| sqlite_err("index_tx_commit_failed", e))?;
            read_db_summary_counts(conn)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

fn rebuild_edges_from_tables(conn: &Connection) -> Result<(), WeftonError> {
    conn.execute("DELETE FROM edges", [])
        .map_err(|e| sqlite_err("index_edge_delete_failed", e))?;
    let mut all_symbols = Vec::new();
    {
        let mut sstmt = conn
            .prepare(
                "SELECT symbol_id, file_id, path, name, qualified_name, kind, scope, line, end_line, col \
                 FROM symbols ORDER BY path ASC, line ASC, col ASC, symbol_id ASC",
            )
            .map_err(|e| sqlite_err("index_edge_read_sym_failed", e))?;
        let srows = sstmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, u32>(7)?,
                    r.get::<_, u32>(8)?,
                    r.get::<_, u32>(9)?,
                ))
            })
            .map_err(|e| sqlite_err("index_edge_read_sym_failed", e))?;
        for row in srows {
            let (
                symbol_id,
                file_id,
                path,
                name,
                qualified_name,
                kind_s,
                scope,
                line,
                end_line,
                col,
            ) = row.map_err(|e| sqlite_err("index_edge_read_sym_failed", e))?;
            if let Some(kind) = SymbolKind::parse(&kind_s) {
                all_symbols.push(StoredSymbol {
                    symbol_id,
                    file_id,
                    path,
                    name,
                    qualified_name,
                    kind,
                    scope,
                    line,
                    end_line,
                    col,
                });
            }
        }
    }
    if all_symbols.is_empty() {
        return Ok(());
    }
    let mut all_refs = Vec::new();
    {
        let mut rstmt = conn
            .prepare(
                "SELECT ref_id, file_id, path, name, kind, scope, caller_symbol_id, line, col \
                 FROM refs ORDER BY path ASC, line ASC, col ASC, ref_id ASC",
            )
            .map_err(|e| sqlite_err("index_edge_read_ref_failed", e))?;
        let rrows = rstmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, u32>(7)?,
                    r.get::<_, u32>(8)?,
                ))
            })
            .map_err(|e| sqlite_err("index_edge_read_ref_failed", e))?;
        for row in rrows {
            let (ref_id, file_id, path, name, kind_s, scope, caller_symbol_id, line, col) =
                row.map_err(|e| sqlite_err("index_edge_read_ref_failed", e))?;
            all_refs.push(StoredRef {
                ref_id,
                file_id,
                path,
                name,
                kind: EdgeKind::parse(&kind_s).unwrap_or(EdgeKind::Call),
                scope,
                caller_symbol_id,
                line,
                col,
            });
        }
    }
    let edges = resolve_references(&all_symbols, &all_refs);
    let mut edge_stmt = conn
        .prepare(
            "INSERT INTO edges(edge_id, ref_id, from_symbol_id, to_symbol_id, kind, rung, confidence) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .map_err(|e| sqlite_err("index_edge_insert_failed", e))?;
    for (idx, edge) in edges.iter().enumerate() {
        edge_stmt
            .execute(params![
                (idx + 1) as i64,
                edge.ref_id,
                edge.from_symbol_id,
                edge.to_symbol_id,
                edge.kind.as_str(),
                edge.rung.as_str(),
                edge.confidence
            ])
            .map_err(|e| sqlite_err("index_edge_insert_failed", e))?;
    }
    Ok(())
}

fn read_db_summary_counts(
    conn: &Connection,
) -> Result<(u64, u64, u64, u64, u64, bool), WeftonError> {
    let indexed_files: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE is_tombstone = 0",
            [],
            |r| r.get(0),
        )
        .map_err(|e| sqlite_err("index_count_failed", e))?;
    let i0_only_files: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE is_tombstone = 0 AND layer = 'I0'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| sqlite_err("index_count_failed", e))?;
    let indexed_text_bytes: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM files WHERE is_tombstone = 0 AND layer IN ('I1', 'I2')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| sqlite_err("index_count_failed", e))?;
    let symbol_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_count_failed", e))?;
    let edge_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_count_failed", e))?;
    let i2_files: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE is_tombstone = 0 AND layer = 'I2'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| sqlite_err("index_count_failed", e))?;
    Ok((
        indexed_files.max(0) as u64,
        i0_only_files.max(0) as u64,
        indexed_text_bytes.max(0) as u64,
        symbol_count.max(0) as u64,
        edge_count.max(0) as u64,
        i2_files > 0 || symbol_count > 0,
    ))
}
