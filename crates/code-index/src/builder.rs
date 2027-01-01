//! Integrated production code-index base builder and status reporter.

use std::collections::BTreeMap;
use std::path::PathBuf;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use wefton_foundation::core_error::WeftonError;

use crate::exclusions::{
    ExclusionConfig, ExclusionEngine, FileDisposition, SkipCounts, SkipReason,
};
use crate::generations::{
    GenerationPointer, GenerationPublisher, GenerationReader, NoopPublishHook, PublishHook,
    PublishSpec, RepoIndexPaths, RepoLock, read_last_build_status, record_build_outcome,
};
use crate::git_objects::{GitTreeEntry, list_tree, read_blobs_for_entries_chunked, resolve_commit};
use crate::query_complete::dropped_lines;
use crate::schema::{get_meta, set_meta, sqlite_err};
use crate::structure::{
    ExtractionOutcome, StoredRef, StoredSymbol, StructureExtractor, resolve_references,
};
use crate::text_layer::{Fts5TrigramBackend, TextIndexBackend, sha256_hex};
use crate::ts_extractor::TreeSitterExtractor;
use wefton_foundation::git_repo::GitRepo;

/// Request parameters for building a base generation at a commit.
#[derive(Debug, Clone)]
pub struct BaseBuildRequest {
    pub data_dir: PathBuf,
    pub repo_id: String,
    pub repo_root: PathBuf,
    /// Git revision to index (defaults to `"HEAD"`).
    pub rev: String,
    pub exclusions: ExclusionConfig,
    /// Optional explicit timestamp (for deterministic tests).
    pub published_at_ms: Option<u64>,
}

/// Summary returned by a completed base build.
#[derive(Debug, Clone)]
pub struct BuildReport {
    pub pointer: GenerationPointer,
    pub db_path: PathBuf,
    pub db_size_bytes: u64,
    pub indexed_files: u64,
    pub i0_only_files: u64,
    pub indexed_text_bytes: u64,
    pub symbol_count: u64,
    pub edge_count: u64,
    pub skip_counts: SkipCounts,
    pub structure_status: String,
}

impl BuildReport {
    pub fn to_json(&self) -> Value {
        json!({
            "repo_id": self.pointer.repo_id,
            "commit": self.pointer.commit,
            "filename": self.pointer.filename,
            "schema_version": self.pointer.schema_version,
            "grammar_version": self.pointer.grammar_version,
            "db_size_bytes": self.db_size_bytes,
            "indexed_files": self.indexed_files,
            "i0_only_files": self.i0_only_files,
            "indexed_text_bytes": self.indexed_text_bytes,
            "symbol_count": self.symbol_count,
            "edge_count": self.edge_count,
            "skip_counts": self.skip_counts.to_json(),
            "structure": self.structure_status,
            "vectors_enabled": false,
        })
    }
}

/// Read-only index status report exposed by `index status`.
#[derive(Debug, Clone)]
pub struct IndexStatusReport {
    pub state: String,
    pub repo_id: String,
    pub index_commit: Option<String>,
    pub schema_version: Option<String>,
    pub grammar_version: Option<String>,
    pub indexed_files: u64,
    pub indexed_text_bytes: u64,
    pub db_size_bytes: u64,
    pub skip_counts: SkipCounts,
    pub degraded_reason: Option<String>,
    /// What the build left out, in plain words.
    pub dropped: Vec<String>,
    /// Per-space overlay drops: space id to the same plain-words lines as
    /// [`dropped`](Self::dropped), only for overlays that dropped something.
    pub overlay_drops: BTreeMap<String, Vec<String>>,
    pub vectors_enabled: bool,
    pub structure: String,
    pub lock_holder: Option<Value>,
    pub lock_stale: bool,
    pub last_build_failure: Option<String>,
}

impl IndexStatusReport {
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "state": self.state,
            "repo_id": self.repo_id,
            "index_commit": self.index_commit,
            "schema_version": self.schema_version,
            "grammar_version": self.grammar_version,
            "indexed_files": self.indexed_files,
            "indexed_text_bytes": self.indexed_text_bytes,
            "db_size_bytes": self.db_size_bytes,
            "skip_counts": self.skip_counts.to_json(),
            "degraded_reason": self.degraded_reason,
            "vectors_enabled": self.vectors_enabled,
            "structure": self.structure,
            "lock_holder": self.lock_holder,
            "lock_stale": self.lock_stale,
            "last_build_failure": self.last_build_failure,
        });
        if !self.dropped.is_empty() {
            value["dropped"] = json!(self.dropped);
        }
        if !self.overlay_drops.is_empty() {
            value["overlay_drops"] = json!(self.overlay_drops);
        }
        value
    }
}

/// Build and atomically publish a base generation using the default FTS5 trigram backend
/// and `TreeSitterExtractor`.
pub fn build_base_index(
    request: &BaseBuildRequest,
    whose: &GitRepo,
) -> Result<BuildReport, WeftonError> {
    let backend = Fts5TrigramBackend::default();
    let mut hook = NoopPublishHook;
    build_base_index_with(
        request,
        &backend,
        TreeSitterExtractor::global(),
        &mut hook,
        whose,
    )
}

/// Build and atomically publish a base generation with injected backend, structure extractor,
/// and publish stage hook (used by production entry and seeded fault-injection tests).
pub fn build_base_index_with<H: PublishHook>(
    request: &BaseBuildRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    hook: &mut H,
    whose: &GitRepo,
) -> Result<BuildReport, WeftonError> {
    let paths = RepoIndexPaths::new(&request.data_dir, &request.repo_id)?;
    let commit = resolve_commit(&request.repo_root, &request.rev, whose)?;
    let _lock = RepoLock::acquire(&paths, "build_base")?;

    let mut excl_cfg = request.exclusions.clone();
    if excl_cfg.data_dir.is_none() {
        excl_cfg.data_dir = Some(request.data_dir.clone());
    }
    let exclusions = ExclusionEngine::compile(&excl_cfg)?;
    let tree = list_tree(&request.repo_root, &commit, whose)?;

    let mut skip_counts = SkipCounts::default();
    let mut surviving: Vec<GitTreeEntry> = Vec::new();
    for entry in tree {
        if let Some(reason) = exclusions.classify_metadata(
            &request.repo_root,
            &entry.path,
            entry.is_regular_blob(),
            entry.size_bytes,
        ) {
            skip_counts.record_skip(reason);
        } else {
            surviving.push(entry);
        }
    }

    let blobs = read_blobs_for_entries_chunked(&request.repo_root, &surviving, || Ok(()), whose)?;

    let mut indexed_files = 0u64;
    let mut i0_only_files = 0u64;
    let mut indexed_text_bytes = 0u64;
    let mut symbol_count = 0u64;
    let mut edge_count = 0u64;
    let mut any_extracted = false;

    let mut spec = PublishSpec::base(&request.repo_id, &commit);
    spec.grammar_version = extractor.grammar_version().to_owned();
    spec.published_at_ms = request.published_at_ms;

    let pointer = match GenerationPublisher::publish_with_hook(
        &paths,
        &spec,
        |conn| {
            let stats = populate_entries(
                conn,
                &surviving,
                &blobs,
                &exclusions,
                text_backend,
                extractor,
                &mut skip_counts,
            )?;
            indexed_files = stats.indexed_files;
            i0_only_files = stats.i0_only_files;
            indexed_text_bytes = stats.indexed_text_bytes;
            symbol_count = stats.symbol_count;
            edge_count = stats.edge_count;
            any_extracted = stats.any_extracted;

            set_meta(conn, "schema_parts", text_backend.schema_part())?;
            set_meta(
                conn,
                "exclusion_policy_fp",
                &exclusions.generation_fingerprint(&request.repo_root, None),
            )?;
            set_meta(conn, "indexed_files", &indexed_files.to_string())?;
            set_meta(conn, "indexed_text_bytes", &indexed_text_bytes.to_string())?;
            set_meta(conn, "skip_counts_json", &skip_counts.to_json().to_string())?;
            set_meta(conn, "vectors_enabled", "false")?;
            let structure_label = if any_extracted {
                "extracted"
            } else {
                "unsupported_language"
            };
            set_meta(conn, "structure_status", structure_label)?;
            Ok(())
        },
        hook,
    ) {
        Ok(ptr) => {
            record_build_outcome(&paths, true, None, None);
            ptr
        }
        Err(err) => {
            let reason = err
                .details
                .get("reason")
                .and_then(|v| match v {
                    wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .unwrap_or("build_failed");
            record_build_outcome(&paths, false, Some(reason), Some(&err.message));
            return Err(err);
        }
    };

    let db_path = paths.repo_dir.join(&pointer.filename);
    let db_size_bytes = std::fs::metadata(&db_path).map_or(0, |m| m.len());
    let structure_status = if any_extracted {
        "extracted".to_owned()
    } else {
        "unsupported_language".to_owned()
    };

    Ok(BuildReport {
        pointer,
        db_path,
        db_size_bytes,
        indexed_files,
        i0_only_files,
        indexed_text_bytes,
        symbol_count,
        edge_count,
        skip_counts,
        structure_status,
    })
}

pub(crate) struct PopulateStats {
    pub indexed_files: u64,
    pub i0_only_files: u64,
    pub indexed_text_bytes: u64,
    pub symbol_count: u64,
    pub edge_count: u64,
    pub any_extracted: bool,
}

pub(crate) fn populate_entries(
    conn: &Connection,
    entries: &[GitTreeEntry],
    blobs: &BTreeMap<String, Vec<u8>>,
    exclusions: &ExclusionEngine,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    skip_counts: &mut SkipCounts,
) -> Result<PopulateStats, WeftonError> {
    let mut stats = PopulateStats {
        indexed_files: 0,
        i0_only_files: 0,
        indexed_text_bytes: 0,
        symbol_count: 0,
        edge_count: 0,
        any_extracted: false,
    };

    let mut next_file_id = 1i64;
    let mut next_symbol_id = 1i64;
    let mut next_ref_id = 1i64;
    let mut all_symbols: Vec<StoredSymbol> = Vec::new();
    let mut all_refs: Vec<StoredRef> = Vec::new();

    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| sqlite_err("index_tx_begin_failed", e))?;

    let body_res = (|| -> Result<(), WeftonError> {
        for entry in entries {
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
                    skip_counts.i0_only_generated_or_vendored += 1;
                    stats.i0_only_files += 1;
                    stats.indexed_files += 1;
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

                    let (layer, language, extracted) = match extractor
                        .extract(&entry.path, bytes)
                        .require_containment()?
                    {
                        ExtractionOutcome::Extracted {
                            language,
                            symbols,
                            refs,
                            ..
                        } => {
                            stats.any_extracted = true;
                            ("I2", Some(language), Some((symbols, refs)))
                        }
                        ExtractionOutcome::UnsupportedLanguage => ("I1", None, None),
                        ExtractionOutcome::ParserFailed { .. } => {
                            skip_counts.record_skip(SkipReason::ParserFailed);
                            ("I1", None, None)
                        }
                    };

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
                    stats.indexed_files += 1;
                    stats.indexed_text_bytes += bytes.len() as u64;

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
                            qual_to_id.insert(sym.qualified_name.clone(), sym_id);
                            all_symbols.push(StoredSymbol {
                                symbol_id: sym_id,
                                file_id,
                                path: entry.path.clone(),
                                name: sym.name,
                                qualified_name: sym.qualified_name,
                                kind: sym.kind,
                                scope: sym.scope,
                                line: sym.line,
                                end_line: sym.end_line,
                                col: sym.col,
                            });
                            stats.symbol_count += 1;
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
                            all_refs.push(StoredRef {
                                ref_id,
                                file_id,
                                path: entry.path.clone(),
                                name: r.name,
                                kind: r.kind,
                                scope: r.scope,
                                caller_symbol_id: caller_id,
                                line: r.line,
                                col: r.col,
                            });
                        }
                    }
                }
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
            stats.edge_count += 1;
        }
        Ok(())
    })();

    match body_res {
        Ok(()) => {
            conn.execute_batch("COMMIT;")
                .map_err(|e| sqlite_err("index_tx_commit_failed", e))?;
            Ok(stats)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// Per-space overlay drops for `index status`: every live overlay pointer whose
/// generation records a degraded build contributes its dropped-part lines, keyed
/// by space id. Pointers that vanish or fail to open mid-read (a concurrent
/// prune) are skipped so status stays total.
fn read_overlay_drops(paths: &RepoIndexPaths) -> BTreeMap<String, Vec<String>> {
    let mut drops = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(&paths.repo_dir) else {
        return drops;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(space) = name.strip_prefix("CURRENT-") else {
            continue;
        };
        if space.is_empty() {
            continue;
        }
        let Ok(opened) = GenerationReader::open_overlay(paths, space) else {
            continue;
        };
        let lines = dropped_lines(&opened.conn);
        if !lines.is_empty() {
            drops.insert(space.to_owned(), lines);
        }
    }
    drops
}

/// Inspect the current base index generation status without writing any files.
pub fn read_index_status(paths: &RepoIndexPaths) -> IndexStatusReport {
    let lock_holder = RepoLock::read_holder(paths).ok().flatten();
    let stale_holder = RepoLock::is_holder_stale(paths);
    let lock_stale = stale_holder.is_some();
    let last_build_failure = if let Some(ref stale) = stale_holder {
        let pid = stale.get("pid").and_then(Value::as_u64);
        let purpose = stale
            .get("purpose")
            .and_then(Value::as_str)
            .unwrap_or("build");
        Some(format!(
            "interrupted_build: previous builder pid {:?} ({purpose}) terminated unexpectedly (stale lock) / 前次建置程序 pid {:?}（{purpose}）異常中斷（遺留鎖定）",
            pid, pid
        ))
    } else {
        read_last_build_status(paths).and_then(|v| {
            if v.get("ok").and_then(Value::as_bool) == Some(false) {
                let reason = v
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("build_failed");
                let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
                let retry = if v.get("identity").and_then(Value::as_str).is_some() {
                    "; automatic retry is skipped while inputs are unchanged; run `wefton index build --force-full` to retry"
                } else { "" };
                Some(if msg.is_empty() {
                    format!("{reason}{retry}")
                } else {
                    format!("{reason}: {msg}{retry}")
                })
            } else {
                None
            }
        })
    };

    if !paths.base_pointer_path().exists() {
        return IndexStatusReport {
            state: "absent".to_owned(),
            repo_id: paths.repo_id.clone(),
            index_commit: None,
            schema_version: None,
            grammar_version: None,
            indexed_files: 0,
            indexed_text_bytes: 0,
            db_size_bytes: 0,
            skip_counts: SkipCounts::default(),
            degraded_reason: None,
            dropped: Vec::new(),
            overlay_drops: BTreeMap::new(),
            vectors_enabled: false,
            structure: "unsupported_language".to_owned(),
            lock_holder,
            lock_stale,
            last_build_failure,
        };
    }
    let bad_report = |reason_msg: String| IndexStatusReport {
        state: "bad".to_owned(),
        repo_id: paths.repo_id.clone(),
        index_commit: None,
        schema_version: None,
        grammar_version: None,
        indexed_files: 0,
        indexed_text_bytes: 0,
        db_size_bytes: 0,
        skip_counts: SkipCounts::default(),
        degraded_reason: Some(reason_msg),
        dropped: Vec::new(),
        overlay_drops: BTreeMap::new(),
        vectors_enabled: false,
        structure: "unsupported_language".to_owned(),
        lock_holder: lock_holder.clone(),
        lock_stale,
        last_build_failure: last_build_failure.clone(),
    };
    match GenerationReader::open_base(paths) {
        Ok(opened) => {
            let db_size_bytes = std::fs::metadata(&opened.db_path).map_or(0, |m| m.len());
            let read_u64_meta = |key: &str| -> Result<Option<u64>, String> {
                match get_meta(&opened.conn, key) {
                    Ok(Some(raw)) => raw.parse::<u64>().map(Some).map_err(|e| {
                        format!("corrupt metadata `{key}`: {e} / 中繼資料 `{key}` 損毀：{e}")
                    }),
                    Ok(None) => Ok(None),
                    Err(e) => Err(e.message),
                }
            };
            let indexed_files = match read_u64_meta("indexed_files") {
                Ok(v) => v.unwrap_or(0),
                Err(msg) => return bad_report(msg),
            };
            let indexed_text_bytes = match read_u64_meta("indexed_text_bytes") {
                Ok(v) => v.unwrap_or(0),
                Err(msg) => return bad_report(msg),
            };
            let skip_counts = match get_meta(&opened.conn, "skip_counts_json") {
                Ok(Some(raw)) => match serde_json::from_str::<Value>(&raw)
                    .map_err(|e| e.to_string())
                    .and_then(|v| SkipCounts::from_json(&v).map_err(|e| e.message))
                {
                    Ok(sc) => sc,
                    Err(e) => {
                        return bad_report(format!(
                            "corrupt metadata `skip_counts_json`: {e} / 中繼資料 `skip_counts_json` 損毀：{e}"
                        ));
                    }
                },
                Ok(None) => SkipCounts::default(),
                Err(e) => return bad_report(e.message),
            };
            let degraded_reason = match get_meta(&opened.conn, "degraded_reason") {
                Ok(v) => v.filter(|s| !s.is_empty()),
                Err(e) => return bad_report(e.message),
            };
            let vectors_enabled = match get_meta(&opened.conn, "vectors_enabled") {
                Ok(Some(s)) if s == "true" => true,
                Ok(Some(s)) if s == "false" => false,
                Ok(None) => false,
                Ok(Some(other)) => {
                    return bad_report(format!(
                        "corrupt metadata `vectors_enabled`: {other:?} / 中繼資料 `vectors_enabled` 損毀：{other:?}"
                    ));
                }
                Err(e) => return bad_report(e.message),
            };
            let structure = match get_meta(&opened.conn, "structure_status") {
                Ok(v) => v.unwrap_or_else(|| "unsupported_language".to_owned()),
                Err(e) => return bad_report(e.message),
            };
            let state = if degraded_reason.is_some() {
                "degraded".to_owned()
            } else {
                "ready".to_owned()
            };
            let dropped = dropped_lines(&opened.conn);
            let overlay_drops = read_overlay_drops(paths);
            IndexStatusReport {
                state,
                repo_id: paths.repo_id.clone(),
                index_commit: Some(opened.pointer.commit),
                schema_version: Some(opened.pointer.schema_version),
                grammar_version: Some(opened.pointer.grammar_version),
                indexed_files,
                indexed_text_bytes,
                db_size_bytes,
                skip_counts,
                degraded_reason,
                dropped,
                overlay_drops,
                vectors_enabled,
                structure,
                lock_holder,
                lock_stale,
                last_build_failure,
            }
        }
        Err(err) => bad_report(err.message),
    }
}
