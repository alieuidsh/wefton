//! Incremental base rebuilds with genuine in-place delta reuse.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::bounds::{BuildTimer, IndexBounds};
use crate::builder::BuildReport;
use crate::exclusions::{
    ExclusionConfig, ExclusionEngine, FileDisposition, SkipCounts, SkipReason,
};
use crate::generations::{
    GenerationPublisher, GenerationReader, NoopPublishHook, PublishHook, PublishSpec,
    RepoIndexPaths, RepoLock, record_build_outcome,
};
use crate::git_objects::{
    GitDiffChange, GitTreeEntry, diff_commits, list_tree, read_blobs_for_entries_chunked,
    resolve_commit,
};
pub(crate) use crate::incremental_patch::{
    BudgetGuardHook, degrade_to_size_cap, estimated_db_bytes, patch_seeded_db_delta,
    reclaim_freelist_if_needed,
};
pub use crate::overlay::{
    OverlayBuildReport, OverlayBuildRequest, VerifyReport, build_space_overlay, verify_index,
};
use crate::schema::{SCHEMA_VERSION, empty_schema_db_bytes, get_meta, set_meta, sqlite_err};
use crate::structure::{
    ExtractionOutcome, StoredRef, StoredSymbol, StructureExtractor, resolve_references,
};
use crate::text_layer::{Fts5TrigramBackend, TextIndexBackend, sha256_hex};
use crate::ts_extractor::TreeSitterExtractor;
use wefton_foundation::git_repo::GitRepo;

/// Request for building or incrementally updating a base generation.
#[derive(Debug, Clone)]
pub struct IncrementalBuildRequest {
    pub data_dir: PathBuf,
    pub repo_id: String,
    pub repo_root: PathBuf,
    pub rev: String,
    pub exclusions: ExclusionConfig,
    pub bounds: IndexBounds,
    pub force_full: bool,
    pub published_at_ms: Option<u64>,
}

/// Identity of the inputs that determine an automatic base build.
pub fn base_build_identity(
    request: &IncrementalBuildRequest,
    commit: &str,
) -> Result<String, WeftonError> {
    let mut config = request.exclusions.clone();
    if config.data_dir.is_none() {
        config.data_dir = Some(request.data_dir.clone());
    }
    let exclusions = ExclusionEngine::compile(&config)?;
    Ok(format!(
        "{}:{}:{}:{:?}",
        SCHEMA_VERSION,
        commit,
        exclusions.policy_fingerprint(),
        request.bounds
    ))
}

/// Extended report returned by incremental or bounded base builds.
#[derive(Debug, Clone)]
pub struct IncrementalBuildReport {
    pub build: BuildReport,
    pub mode: String,
    pub previous_commit: Option<String>,
    pub reused_blobs: u64,
    pub reparsed_blobs: u64,
    pub degraded_reason: Option<String>,
    pub elapsed_ms: u64,
}

impl IncrementalBuildReport {
    pub fn to_json(&self) -> Value {
        let mut obj = self.build.to_json();
        if let Some(map) = obj.as_object_mut() {
            map.insert("mode".into(), json!(self.mode));
            map.insert("previous_commit".into(), json!(self.previous_commit));
            map.insert("reused_blobs".into(), json!(self.reused_blobs));
            map.insert("reparsed_blobs".into(), json!(self.reparsed_blobs));
            map.insert("degraded_reason".into(), json!(self.degraded_reason));
            map.insert("elapsed_ms".into(), json!(self.elapsed_ms));
        }
        obj
    }
}

/// Build or incrementally update the base generation with default backend and `TreeSitterExtractor`.
pub fn build_incremental_base(
    request: &IncrementalBuildRequest,
    whose: &GitRepo,
) -> Result<IncrementalBuildReport, WeftonError> {
    let backend = Fts5TrigramBackend::default();
    let mut hook = NoopPublishHook;
    build_incremental_base_with(
        request,
        &backend,
        TreeSitterExtractor::global(),
        &mut hook,
        whose,
    )
}

/// Build or incrementally update the base generation with injected backend, extractor, and hook.
pub fn build_incremental_base_with<H: PublishHook>(
    request: &IncrementalBuildRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    hook: &mut H,
    whose: &GitRepo,
) -> Result<IncrementalBuildReport, WeftonError> {
    build_timed(
        request,
        text_backend,
        extractor,
        hook,
        BuildTimer::System(Instant::now()),
        whose,
    )
}

/// Test clock charged in milliseconds by a fixture extractor.
#[doc(hidden)]
pub fn build_incremental_base_with_manual_clock<H: PublishHook>(
    request: &IncrementalBuildRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    hook: &mut H,
    elapsed_ms: &AtomicU64,
    whose: &GitRepo,
) -> Result<IncrementalBuildReport, WeftonError> {
    build_timed(
        request,
        text_backend,
        extractor,
        hook,
        BuildTimer::Manual(elapsed_ms),
        whose,
    )
}

fn build_timed<H: PublishHook>(
    request: &IncrementalBuildRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    hook: &mut H,
    started: BuildTimer<'_>,
    whose: &GitRepo,
) -> Result<IncrementalBuildReport, WeftonError> {
    let paths = RepoIndexPaths::new(&request.data_dir, &request.repo_id)?;
    // Taking the lock can create the data directory. Resolve the revision
    // first when there is no directory in which to record a failure.
    let initial_commit = if request.data_dir.is_dir() {
        None
    } else {
        Some(resolve_commit(&request.repo_root, &request.rev, whose)?)
    };
    let _lock = RepoLock::acquire(&paths, "build_incremental_base")?;
    let resolved = initial_commit.map_or_else(
        || resolve_commit(&request.repo_root, &request.rev, whose),
        Ok,
    );
    let identity = resolved
        .as_ref()
        .ok()
        .and_then(|commit| base_build_identity(request, commit).ok());
    let checked_commit = resolved.as_ref().ok().cloned();
    let outcome = resolved.and_then(|commit| {
        build_incremental_locked(
            request,
            &paths,
            commit,
            started,
            text_backend,
            extractor,
            hook,
            whose,
        )
    });
    match &outcome {
        Ok(_) => record_build_outcome(&paths, true, None, None),
        Err(err) => {
            let reason = err
                .details
                .get("reason")
                .and_then(|v| match v {
                    wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .unwrap_or("build_failed");
            // Do not suppress a future retry if settings changed during this build.
            let current_identity = checked_commit
                .as_deref()
                .and_then(|commit| base_build_identity(request, commit).ok());
            let stable_identity = identity
                .as_deref()
                .filter(|before| Some(*before) == current_identity.as_deref());
            crate::lock_lease::record_build_outcome_with_identity(
                &paths,
                false,
                Some(reason),
                Some(&err.message),
                stable_identity,
            );
        }
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn build_incremental_locked<H: PublishHook>(
    request: &IncrementalBuildRequest,
    paths: &RepoIndexPaths,
    commit: String,
    started: BuildTimer<'_>,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    hook: &mut H,
    whose: &GitRepo,
) -> Result<IncrementalBuildReport, WeftonError> {
    request.bounds.check_budget(started, false)?;
    let mut excl_cfg = request.exclusions.clone();
    if excl_cfg.data_dir.is_none() {
        excl_cfg.data_dir = Some(request.data_dir.clone());
    }
    let exclusions = ExclusionEngine::compile(&excl_cfg)?;

    let mut tree = list_tree(&request.repo_root, &commit, whose)?;
    let mut degraded_reason: Option<String> = None;
    let hit_file_cap = tree.len() > request.bounds.max_files;
    if hit_file_cap {
        tree.truncate(request.bounds.max_files);
        degraded_reason = Some("file_cap".to_owned());
    }

    let prev = if request.force_full || hit_file_cap {
        None
    } else {
        GenerationReader::open_base(paths).ok().filter(|opened| {
            opened.pointer.schema_version == SCHEMA_VERSION
                && opened.pointer.grammar_version == extractor.grammar_version()
                && get_meta(&opened.conn, "exclusion_policy_fp")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(exclusions.policy_fingerprint())
                && get_meta(&opened.conn, "degraded_reason")
                    .ok()
                    .flatten()
                    .is_none_or(|s| s.is_empty())
        })
    };

    let mut skip_counts = SkipCounts::default();
    let mut reused_blobs = 0u64;
    let mut reparsed_blobs = 0u64;
    let mut indexed_files = 0u64;
    let mut i0_only_files = 0u64;
    let mut indexed_text_bytes = 0u64;
    let mut symbol_count = 0u64;
    let mut edge_count = 0u64;
    let mut any_extracted = false;

    let dynamic_cap = Arc::new(AtomicU64::new(u64::MAX));
    let mut spec = PublishSpec::base(&request.repo_id, &commit);
    spec.grammar_version = extractor.grammar_version().to_owned();
    spec.published_at_ms = request.published_at_ms;
    spec.max_db_bytes = Some(request.bounds.max_base_bytes);
    spec.dynamic_max_db_bytes = Some(Arc::clone(&dynamic_cap));

    let (mode, previous_commit, pointer) = if let Some(opened) = prev {
        let prev_commit = opened.pointer.commit.clone();
        let prev_db_path = opened.db_path.clone();
        let prev_indexed = load_indexed_paths(&opened.conn)?;
        // Drop previous reader handle before cloning/publishing so nothing holds stale FDs on Windows.
        drop(opened);

        request.bounds.check_budget(started, true)?;
        // The previous commit is unknown here: this repository id already
        // holds another repository. Name the way out (another id) instead of
        // the git range failure the diff below would report.
        if resolve_commit(&request.repo_root, &prev_commit, whose).is_err() {
            // The folder is caller data (spaces, quotes): it prints through
            // the quoting helper, never bare, so the pasted line runs as
            // shown and nothing else.
            let root = request.repo_root.to_string_lossy().into_owned();
            let example_en =
                wefton_foundation::next_command::PrintedCommand::wefton(&["index", "build"])
                    .flag_raw("repo", "<id>")
                    .flag("repo-root", &root);
            let example_zh =
                wefton_foundation::next_command::PrintedCommand::wefton(&["index", "build"])
                    .flag_raw("repo", "<編號>")
                    .flag("repo-root", &root);
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_repo_id_taken",
                &format!(
                    "repository id '{}' already holds another repository (commit {} is unknown here); build this folder under another id, for example: {example_en}",
                    request.repo_id,
                    &prev_commit[..prev_commit.len().min(12)]
                ),
                &format!(
                    "儲存庫編號「{}」已有另一個儲存庫（提交 {} 不在此處）；請以另一個編號建立此資料夾，例如：{example_zh}",
                    request.repo_id,
                    &prev_commit[..prev_commit.len().min(12)]
                ),
            ));
        }
        let changes = diff_commits(&request.repo_root, &prev_commit, &commit, whose)?;
        let mut removed_or_changed = BTreeSet::new();
        let mut changed_new_paths = BTreeSet::new();
        for ch in changes {
            match ch {
                GitDiffChange::Added { path } | GitDiffChange::Modified { path } => {
                    removed_or_changed.insert(path.clone());
                    changed_new_paths.insert(path);
                }
                GitDiffChange::Deleted { path } => {
                    removed_or_changed.insert(path);
                }
                GitDiffChange::Renamed { old_path, new_path } => {
                    removed_or_changed.insert(old_path);
                    removed_or_changed.insert(new_path.clone());
                    changed_new_paths.insert(new_path);
                }
                GitDiffChange::Copied { new_path, .. } => {
                    removed_or_changed.insert(new_path.clone());
                    changed_new_paths.insert(new_path);
                }
            }
        }

        let mut changed_surviving: Vec<GitTreeEntry> = Vec::new();
        for entry in &tree {
            if let Some(reason) = exclusions.classify_metadata(
                &request.repo_root,
                &entry.path,
                entry.is_regular_blob(),
                entry.size_bytes,
            ) {
                skip_counts.record_skip(reason);
                if prev_indexed.contains(&entry.path) {
                    removed_or_changed.insert(entry.path.clone());
                }
                continue;
            }
            if changed_new_paths.contains(&entry.path) {
                changed_surviving.push(entry.clone());
            } else if prev_indexed.contains(&entry.path) {
                reused_blobs += 1;
            } else {
                skip_counts.record_skip(SkipReason::Binary);
            }
        }

        let blobs = read_blobs_for_entries_chunked(
            &request.repo_root,
            &changed_surviving,
            || request.bounds.check_budget(started, true),
            whose,
        )?;
        request.bounds.check_budget(started, true)?;

        spec.seed_db_path = Some(prev_db_path);
        let mut guarded = BudgetGuardHook {
            inner: hook,
            bounds: &request.bounds,
            started,
            is_incremental: true,
        };
        let ptr = GenerationPublisher::publish_with_hook(
            paths,
            &spec,
            |conn| {
                let stats = patch_seeded_db_delta(
                    conn,
                    &removed_or_changed,
                    &changed_surviving,
                    &blobs,
                    &exclusions,
                    text_backend,
                    extractor,
                    &request.bounds,
                    started,
                    &mut skip_counts,
                    &mut reparsed_blobs,
                )?;
                indexed_files = stats.0;
                i0_only_files = stats.1;
                indexed_text_bytes = stats.2;
                symbol_count = stats.3;
                edge_count = stats.4;
                any_extracted = stats.5;
                skip_counts.i0_only_generated_or_vendored = i0_only_files;

                finalize_and_check_size(
                    conn,
                    &request.bounds,
                    indexed_files,
                    indexed_text_bytes,
                    &skip_counts,
                    text_backend.schema_part(),
                    exclusions.policy_fingerprint(),
                    &dynamic_cap,
                    &mut symbol_count,
                    &mut edge_count,
                    &mut any_extracted,
                    &mut degraded_reason,
                )
            },
            &mut guarded,
        )?;
        ("incremental".to_owned(), Some(prev_commit), ptr)
    } else {
        request.bounds.check_budget(started, false)?;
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
        let blobs = read_blobs_for_entries_chunked(
            &request.repo_root,
            &surviving,
            || request.bounds.check_budget(started, false),
            whose,
        )?;
        request.bounds.check_budget(started, false)?;

        let mut guarded = BudgetGuardHook {
            inner: hook,
            bounds: &request.bounds,
            started,
            is_incremental: false,
        };
        let ptr = GenerationPublisher::publish_with_hook(
            paths,
            &spec,
            |conn| {
                let stats = populate_full_bounded(
                    conn,
                    &surviving,
                    &blobs,
                    &exclusions,
                    text_backend,
                    extractor,
                    &request.bounds,
                    started,
                    false,
                    &mut skip_counts,
                    &mut reparsed_blobs,
                )?;
                indexed_files = stats.0;
                i0_only_files = stats.1;
                indexed_text_bytes = stats.2;
                symbol_count = stats.3;
                edge_count = stats.4;
                any_extracted = stats.5;

                finalize_and_check_size(
                    conn,
                    &request.bounds,
                    indexed_files,
                    indexed_text_bytes,
                    &skip_counts,
                    text_backend.schema_part(),
                    exclusions.policy_fingerprint(),
                    &dynamic_cap,
                    &mut symbol_count,
                    &mut edge_count,
                    &mut any_extracted,
                    &mut degraded_reason,
                )
            },
            &mut guarded,
        )?;
        ("full".to_owned(), None, ptr)
    };

    let db_path = paths.repo_dir.join(&pointer.filename);
    let db_size_bytes = std::fs::metadata(&db_path).map_or(0, |m| m.len());
    let build = BuildReport {
        pointer,
        db_path,
        db_size_bytes,
        indexed_files,
        i0_only_files,
        indexed_text_bytes,
        symbol_count,
        edge_count,
        skip_counts,
        structure_status: if any_extracted {
            "extracted".into()
        } else {
            "unsupported_language".into()
        },
    };
    Ok(IncrementalBuildReport {
        build,
        mode,
        previous_commit,
        reused_blobs,
        reparsed_blobs,
        degraded_reason,
        elapsed_ms: started.elapsed_ms(),
    })
}

#[allow(clippy::too_many_arguments)]
fn finalize_and_check_size(
    conn: &Connection,
    bounds: &IndexBounds,
    indexed_files: u64,
    indexed_text_bytes: u64,
    skip_counts: &SkipCounts,
    schema_parts: &str,
    exclusion_fp: &str,
    dynamic_cap_out: &AtomicU64,
    symbol_count: &mut u64,
    edge_count: &mut u64,
    any_extracted: &mut bool,
    degraded_reason: &mut Option<String>,
) -> Result<(), WeftonError> {
    conn.execute_batch("INSERT INTO trigrams(trigrams) VALUES('optimize');")
        .map_err(|e| sqlite_err("index_trigram_optimize_failed", e))?;
    set_meta(conn, "schema_parts", schema_parts)?;
    set_meta(conn, "exclusion_policy_fp", exclusion_fp)?;
    set_meta(conn, "indexed_files", &indexed_files.to_string())?;
    set_meta(conn, "indexed_text_bytes", &indexed_text_bytes.to_string())?;
    set_meta(conn, "skip_counts_json", &skip_counts.to_json().to_string())?;
    set_meta(conn, "vectors_enabled", "false")?;
    set_meta(
        conn,
        "structure_status",
        if *any_extracted {
            "extracted"
        } else {
            "unsupported_language"
        },
    )?;
    if let Some(reason) = degraded_reason {
        set_meta(conn, "degraded_reason", reason)?;
    } else {
        let _ = conn.execute("DELETE FROM meta WHERE key = 'degraded_reason'", []);
    }
    let empty_overhead = empty_schema_db_bytes()?;
    let ratio_cap = bounds.effective_base_byte_cap_for_graph(
        indexed_text_bytes,
        indexed_files,
        *symbol_count,
        *edge_count,
    );
    let total_cap = empty_overhead
        .saturating_add(ratio_cap)
        .min(bounds.max_base_bytes);
    dynamic_cap_out.store(total_cap, Ordering::Release);

    if estimated_db_bytes(conn)? > total_cap {
        reclaim_freelist_if_needed(conn)?;
    }
    if estimated_db_bytes(conn)? > total_cap {
        let post = degrade_to_size_cap(conn, total_cap)?;
        *symbol_count = post.symbol_count;
        *edge_count = post.edge_count;
        *any_extracted = post.any_extracted;
        *degraded_reason = Some(match degraded_reason {
            Some(prev_r) => format!("{prev_r},size_cap"),
            None => "size_cap".to_owned(),
        });
        set_meta(
            conn,
            "structure_status",
            if *any_extracted {
                "extracted"
            } else {
                "unsupported_language"
            },
        )?;
        if let Some(reason) = degraded_reason {
            set_meta(conn, "degraded_reason", reason)?;
        }
        let post_meta_est = estimated_db_bytes(conn)?;
        if post_meta_est > total_cap {
            return Err(bilingual_error(
                ErrorCode::LimitExceeded,
                "index_size_cap_exceeded",
                &format!(
                    "index db size ({post_meta_est} bytes, net {} bytes over {empty_overhead} empty-schema overhead) exceeds cap ({ratio_cap} net / {total_cap} total bytes)",
                    post_meta_est.saturating_sub(empty_overhead)
                ),
                &format!(
                    "寫入中繼資料後索引資料庫大小（{post_meta_est} 位元組，扣除空結構 {empty_overhead} 位元組後淨增 {} 位元組）超過上限（淨上限 {ratio_cap} / 總上限 {total_cap} 位元組）",
                    post_meta_est.saturating_sub(empty_overhead)
                ),
            ));
        }
    }
    Ok(())
}

fn load_indexed_paths(conn: &Connection) -> Result<BTreeSet<String>, WeftonError> {
    let mut stmt = conn
        .prepare("SELECT path FROM files WHERE is_tombstone = 0")
        .map_err(|e| sqlite_err("index_cache_read_failed", e))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| sqlite_err("index_cache_read_failed", e))?;
    rows.collect::<Result<BTreeSet<_>, _>>()
        .map_err(|e| sqlite_err("index_cache_read_failed", e))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn populate_full_bounded(
    conn: &Connection,
    entries: &[GitTreeEntry],
    blobs: &BTreeMap<String, Vec<u8>>,
    exclusions: &ExclusionEngine,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    bounds: &IndexBounds,
    started: BuildTimer<'_>,
    is_incremental: bool,
    skip_counts: &mut SkipCounts,
    reparsed_blobs: &mut u64,
) -> Result<(u64, u64, u64, u64, u64, bool), WeftonError> {
    let mut indexed_files = 0u64;
    let mut i0_only_files = 0u64;
    let mut indexed_text_bytes = 0u64;
    let mut symbol_count = 0u64;
    let mut edge_count = 0u64;
    let mut any_extracted = false;

    let mut next_file_id = 1i64;
    let mut next_symbol_id = 1i64;
    let mut next_ref_id = 1i64;
    let mut all_symbols: Vec<StoredSymbol> = Vec::new();
    let mut all_refs: Vec<StoredRef> = Vec::new();

    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| sqlite_err("index_tx_begin_failed", e))?;

    let body_res = (|| -> Result<(), WeftonError> {
        for (idx, entry) in entries.iter().enumerate() {
            if idx % 32 == 0 {
                bounds.check_budget(started, is_incremental)?;
            }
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
                    i0_only_files += 1;
                    indexed_files += 1;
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
                        } => {
                            any_extracted = true;
                            ("I2", Some(language), Some((symbols, refs)))
                        }
                        ExtractionOutcome::UnsupportedLanguage => ("I1", None, None),
                        ExtractionOutcome::ParserFailed { .. } => {
                            skip_counts.record_skip(SkipReason::ParserFailed);
                            ("I1", None, None)
                        }
                    };
                    bounds.check_budget(started, is_incremental)?;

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
                    indexed_files += 1;
                    indexed_text_bytes += bytes.len() as u64;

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
                            symbol_count += 1;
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

        bounds.check_budget(started, is_incremental)?;
        let edges = resolve_references(&all_symbols, &all_refs);
        bounds.check_budget(started, is_incremental)?;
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
            edge_count += 1;
        }
        bounds.check_budget(started, is_incremental)?;
        Ok(())
    })();

    match body_res {
        Ok(()) => {
            conn.execute_batch("COMMIT;")
                .map_err(|e| sqlite_err("index_tx_commit_failed", e))?;
            Ok((
                indexed_files,
                i0_only_files,
                indexed_text_bytes,
                symbol_count,
                edge_count,
                any_extracted,
            ))
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}
