//! Per-space overlay builder with deletion & excluded-modification tombstones, strict bounds,
//! and index verification.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::bounds::IndexBounds;
use crate::exclusions::{ExclusionConfig, ExclusionEngine, SkipCounts};
use crate::generations::{
    GenerationPointer, GenerationPublisher, GenerationReader, NoopPublishHook, PublishSpec,
    RepoIndexPaths, RepoLock, validate_id,
};
use crate::git_objects::{
    GitDiffChange, GitTreeEntry, diff_commits, list_tree, read_blobs_for_entries_chunked,
    resolve_commit,
};
use crate::incremental::{
    BudgetGuardHook, degrade_to_size_cap, estimated_db_bytes, populate_full_bounded,
};
use crate::schema::{get_meta, set_meta, sqlite_err};
use crate::structure::StructureExtractor;
use crate::text_layer::TextIndexBackend;

/// Request for building a per-space overlay holding only paths changed since `base_commit` + tombstones.
#[derive(Debug, Clone)]
pub struct OverlayBuildRequest {
    pub data_dir: PathBuf,
    pub repo_id: String,
    pub space_id: String,
    pub repo_root: PathBuf,
    pub space_rev: String,
    pub exclusions: ExclusionConfig,
    pub bounds: IndexBounds,
    pub published_at_ms: Option<u64>,
}

/// Summary returned by an overlay build.
#[derive(Debug, Clone)]
pub struct OverlayBuildReport {
    pub pointer: GenerationPointer,
    pub db_path: PathBuf,
    pub base_commit: String,
    pub space_commit: String,
    pub changed_files: u64,
    pub tombstone_files: u64,
    pub symbol_count: u64,
    pub edge_count: u64,
    pub skip_counts: SkipCounts,
    pub degraded_reason: Option<String>,
    pub elapsed_ms: u64,
}

impl OverlayBuildReport {
    pub fn to_json(&self) -> Value {
        json!({
            "repo_id": self.pointer.repo_id,
            "space_id": self.pointer.space_id,
            "base_commit": self.base_commit,
            "space_commit": self.space_commit,
            "filename": self.pointer.filename,
            "changed_files": self.changed_files,
            "tombstone_files": self.tombstone_files,
            "symbol_count": self.symbol_count,
            "edge_count": self.edge_count,
            "skip_counts": self.skip_counts.to_json(),
            "degraded_reason": self.degraded_reason,
            "elapsed_ms": self.elapsed_ms,
        })
    }
}

/// Report returned by `verify_index`.
#[derive(Debug, Clone)]
pub struct VerifyReport {
    pub ok: bool,
    pub repo_id: String,
    pub base_commit: Option<String>,
    pub overlay_commits: BTreeMap<String, String>,
    pub sidecars_found: Vec<String>,
    pub issues: Vec<String>,
}

impl VerifyReport {
    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.ok,
            "repo_id": self.repo_id,
            "base_commit": self.base_commit,
            "overlay_commits": self.overlay_commits,
            "sidecars_found": self.sidecars_found,
            "issues": self.issues,
        })
    }
}

/// Build and publish a per-space overlay of changed paths, including
/// changes in visibility under the space's own exclusion rules.
pub fn build_space_overlay(
    request: &OverlayBuildRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<OverlayBuildReport, WeftonError> {
    let started = Instant::now();
    validate_id("space_id", &request.space_id)?;
    let paths = RepoIndexPaths::new(&request.data_dir, &request.repo_id)?;
    let space_commit = resolve_commit(&request.repo_root, &request.space_rev, whose)?;
    let _lock = RepoLock::acquire(&paths, "build_space_overlay")?;

    build_space_overlay_locked(
        request,
        &paths,
        space_commit,
        started,
        text_backend,
        extractor,
        whose,
    )
}

fn build_space_overlay_locked(
    request: &OverlayBuildRequest,
    paths: &RepoIndexPaths,
    space_commit: String,
    started: Instant,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<OverlayBuildReport, WeftonError> {
    request.bounds.check_build_budget(started, true)?;
    let base = GenerationReader::open_base(paths)?;
    let base_commit = base.pointer.commit.clone();
    let base_policy = get_meta(&base.conn, "exclusion_policy_fp")?;
    let base_blobs = load_base_indexed_blobs(&base.conn)?;
    let base_paths: BTreeSet<String> = base_blobs.keys().cloned().collect();
    drop(base);

    let mut excl_cfg = request.exclusions.clone();
    if excl_cfg.data_dir.is_none() {
        excl_cfg.data_dir = Some(request.data_dir.clone());
    }
    let exclusions = ExclusionEngine::compile(&excl_cfg)?;
    let visibility_changed = base_policy.as_deref()
        != Some(
            exclusions
                .generation_fingerprint(&request.repo_root, None)
                .as_str(),
        );
    let space_tree = list_tree(&request.repo_root, &space_commit, whose)?;

    let mut changed_paths = BTreeSet::new();
    let mut tombstones = BTreeSet::new();
    match diff_commits(&request.repo_root, &base_commit, &space_commit, whose) {
        Ok(changes) => {
            for ch in changes {
                match ch {
                    GitDiffChange::Added { path } | GitDiffChange::Modified { path } => {
                        changed_paths.insert(path);
                    }
                    GitDiffChange::Deleted { path } => {
                        if base_paths.contains(&path) {
                            tombstones.insert(path);
                        }
                    }
                    GitDiffChange::Renamed { old_path, new_path } => {
                        if base_paths.contains(&old_path) {
                            tombstones.insert(old_path);
                        }
                        changed_paths.insert(new_path);
                    }
                    GitDiffChange::Copied { new_path, .. } => {
                        changed_paths.insert(new_path);
                    }
                }
            }
        }
        Err(err)
            if matches!(
                err.details.get("reason"),
                Some(wefton_foundation::core_error::JsonValue::String(r)) if r == "index_git_failed"
            ) =>
        {
            // Standalone worker worktrees may not carry the promoted base_commit object.
            // Fall back to comparing space_commit's tree blobs against the base DB's stored blob_ids.
            let mut seen_paths = BTreeSet::new();
            for entry in &space_tree {
                seen_paths.insert(entry.path.as_str());
                match base_blobs.get(&entry.path) {
                    Some(base_blob) if base_blob == &entry.blob_id => {}
                    _ => {
                        changed_paths.insert(entry.path.clone());
                    }
                }
            }
            for base_path in &base_paths {
                if !seen_paths.contains(base_path.as_str()) {
                    tombstones.insert(base_path.clone());
                }
            }
        }
        Err(err) => return Err(err),
    }
    for p in &changed_paths {
        tombstones.remove(p);
    }

    // A base path that became protected since the base was built is
    // tombstoned even when its bytes did not change.
    for path in &base_paths {
        if exclusions
            .classify_protected(&request.repo_root, path)
            .is_some()
        {
            tombstones.insert(path.clone());
        }
    }

    let mut skip_counts = SkipCounts::default();
    let mut surviving: Vec<GitTreeEntry> = Vec::new();
    for entry in space_tree {
        // A different root can lift a rule even at an identical commit.
        // Such files have no base row to inherit and no Git diff entry.
        if !changed_paths.contains(&entry.path)
            && (!visibility_changed || base_paths.contains(&entry.path))
        {
            continue;
        }
        if let Some(reason) = exclusions.classify_metadata(
            &request.repo_root,
            &entry.path,
            entry.is_regular_blob(),
            entry.size_bytes,
        ) {
            skip_counts.record_skip(reason);
            // If a previously indexed base path is now excluded, suppress stale base rows via tombstone.
            if base_paths.contains(&entry.path) {
                tombstones.insert(entry.path);
            }
        } else {
            surviving.push(entry);
        }
    }

    let mut degraded_reason: Option<String> = None;
    if surviving.len() > request.bounds.max_files {
        for dropped in surviving.drain(request.bounds.max_files..) {
            if base_paths.contains(&dropped.path) {
                tombstones.insert(dropped.path);
            }
        }
        degraded_reason = Some("file_cap".to_owned());
    }

    let blobs = read_blobs_for_entries_chunked(
        &request.repo_root,
        &surviving,
        || request.bounds.check_build_budget(started, true),
        whose,
    )?;
    request.bounds.check_build_budget(started, true)?;

    let mut changed_files = 0u64;
    let mut tombstone_files = 0u64;
    let mut symbol_count = 0u64;
    let mut edge_count = 0u64;

    let mut spec = PublishSpec::overlay(
        &request.repo_id,
        &request.space_id,
        &space_commit,
        &base_commit,
    );
    spec.grammar_version = extractor.grammar_version().to_owned();
    spec.published_at_ms = request.published_at_ms;
    spec.max_db_bytes = Some(request.bounds.max_overlay_bytes);

    let mut noop = NoopPublishHook;
    let mut guarded = BudgetGuardHook {
        inner: &mut noop,
        bounds: &request.bounds,
        started: crate::bounds::BuildTimer::System(started),
        is_incremental: true,
    };
    let pointer = GenerationPublisher::publish_with_hook(
        paths,
        &spec,
        |conn| {
            let mut reparsed = 0u64;
            let stats = populate_full_bounded(
                conn,
                &surviving,
                &blobs,
                &exclusions,
                text_backend,
                extractor,
                &request.bounds,
                crate::bounds::BuildTimer::System(started),
                true,
                &mut skip_counts,
                &mut reparsed,
            )?;
            changed_files = stats.0;
            symbol_count = stats.3;
            edge_count = stats.4;

            // Any surviving path skipped during content classification (e.g. turned binary)
            // that existed in base also gets a tombstone so stale base rows do not fall through.
            let inserted_paths = load_base_indexed_paths(conn)?;
            for entry in &surviving {
                if !inserted_paths.contains(&entry.path) && base_paths.contains(&entry.path) {
                    tombstones.insert(entry.path.clone());
                }
            }
            tombstone_files = tombstones.len() as u64;

            let max_id: i64 = conn
                .query_row("SELECT COALESCE(MAX(file_id), 0) FROM files", [], |r| {
                    r.get(0)
                })
                .map_err(|e| sqlite_err("index_tombstone_id_failed", e))?;
            for (idx, dead_path) in tombstones.iter().enumerate() {
                if idx % 64 == 0 {
                    request.bounds.check_build_budget(started, true)?;
                }
                conn.execute(
                    "INSERT INTO files(file_id, path, blob_id, content_sha256, language, layer, size_bytes, line_count, is_tombstone) \
                     VALUES (?1, ?2, '', '', NULL, 'tombstone', 0, 0, 1)",
                    params![max_id + 1 + idx as i64, dead_path],
                )
                .map_err(|e| sqlite_err("index_tombstone_insert_failed", e))?;
            }

            conn.execute_batch("INSERT INTO trigrams(trigrams) VALUES('optimize');")
                .map_err(|e| sqlite_err("index_trigram_optimize_failed", e))?;
            if estimated_db_bytes(conn)? > request.bounds.max_overlay_bytes {
                let post = degrade_to_size_cap(conn, request.bounds.max_overlay_bytes)?;
                symbol_count = post.symbol_count;
                edge_count = post.edge_count;
                degraded_reason = Some(match &degraded_reason {
                    Some(prev_r) => format!("{prev_r},overlay_size_cap"),
                    None => "overlay_size_cap".to_owned(),
                });
            }

            set_meta(conn, "schema_parts", text_backend.schema_part())?;
            set_meta(
                conn,
                "exclusion_policy_fp",
                &exclusions.generation_fingerprint(&request.repo_root, base_policy.as_deref()),
            )?;
            set_meta(conn, "indexed_files", &changed_files.to_string())?;
            set_meta(conn, "tombstone_files", &tombstone_files.to_string())?;
            set_meta(conn, "skip_counts_json", &skip_counts.to_json().to_string())?;
            set_meta(conn, "vectors_enabled", "false")?;
            if let Some(ref reason) = degraded_reason {
                set_meta(conn, "degraded_reason", reason)?;
            }
            request.bounds.check_build_budget(started, true)?;
            Ok(())
        },
        &mut guarded,
    )?;

    let db_path = paths.repo_dir.join(&pointer.filename);
    Ok(OverlayBuildReport {
        pointer,
        db_path,
        base_commit,
        space_commit,
        changed_files,
        tombstone_files,
        symbol_count,
        edge_count,
        skip_counts,
        degraded_reason,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn load_base_indexed_blobs(conn: &Connection) -> Result<BTreeMap<String, String>, WeftonError> {
    let mut stmt = conn
        .prepare("SELECT path, blob_id FROM files WHERE is_tombstone = 0")
        .map_err(|e| sqlite_err("index_overlay_base_paths_failed", e))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| sqlite_err("index_overlay_base_paths_failed", e))?;
    rows.collect::<Result<BTreeMap<_, _>, _>>()
        .map_err(|e| sqlite_err("index_overlay_base_paths_failed", e))
}

fn load_base_indexed_paths(conn: &Connection) -> Result<BTreeSet<String>, WeftonError> {
    let mut stmt = conn
        .prepare("SELECT path FROM files WHERE is_tombstone = 0")
        .map_err(|e| sqlite_err("index_overlay_base_paths_failed", e))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| sqlite_err("index_overlay_base_paths_failed", e))?;
    rows.collect::<Result<BTreeSet<_>, _>>()
        .map_err(|e| sqlite_err("index_overlay_base_paths_failed", e))
}

/// Verify base and all overlay generations under `<data>/index/<repo-id>/` without writing any files.
pub fn verify_index(paths: &RepoIndexPaths) -> Result<VerifyReport, WeftonError> {
    let mut issues = Vec::new();
    let mut sidecars_found = Vec::new();
    let mut overlay_commits = BTreeMap::new();
    let mut base_commit = None;

    if !paths.repo_dir.exists() {
        issues.push("index directory absent / 索引目錄不存在".into());
        return Ok(VerifyReport {
            ok: false,
            repo_id: paths.repo_id.clone(),
            base_commit,
            overlay_commits,
            sidecars_found,
            issues,
        });
    }

    for entry in std::fs::read_dir(&paths.repo_dir).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_verify_read_failed",
            &format!("cannot read index directory: {e}"),
            &format!("無法讀取索引目錄：{e}"),
        )
    })? {
        let entry = entry.map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_verify_read_failed",
                &format!("cannot inspect index directory entry: {e}"),
                &format!("無法讀取索引目錄項目：{e}"),
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "CURRENT" {
            continue;
        }
        if let Some(space_id) = name.strip_prefix("CURRENT-") {
            match GenerationReader::open_overlay(paths, space_id) {
                Ok(ov) => {
                    if let Err(e) = check_sqlite_quick(&ov.conn) {
                        issues.push(format!(
                            "overlay {space_id}: {} / 覆蓋層 {space_id} 異常",
                            e.message
                        ));
                    } else {
                        overlay_commits.insert(space_id.to_owned(), ov.pointer.commit);
                    }
                }
                Err(e) => issues.push(format!(
                    "overlay {space_id}: {} / 覆蓋層 {space_id} 異常",
                    e.message
                )),
            }
            continue;
        }
        if name.ends_with(".db-wal") || name.ends_with(".db-shm") || name.ends_with(".db-journal") {
            sidecars_found.push(name);
            continue;
        }
    }

    if !sidecars_found.is_empty() {
        sidecars_found.sort();
        issues.push(format!(
            "unexpected SQLite journal sidecars: {} / 發現非預期的 SQLite 日誌附檔：{}",
            sidecars_found.join(", "),
            sidecars_found.join(", ")
        ));
    }

    match GenerationReader::open_base(paths) {
        Ok(base) => {
            if let Err(e) = check_sqlite_quick(&base.conn) {
                issues.push(format!("base: {} / 基礎索引異常", e.message));
            } else {
                base_commit = Some(base.pointer.commit);
            }
        }
        Err(e) => issues.push(format!("base: {} / 基礎索引異常", e.message)),
    }

    Ok(VerifyReport {
        ok: issues.is_empty(),
        repo_id: paths.repo_id.clone(),
        base_commit,
        overlay_commits,
        sidecars_found,
        issues,
    })
}

fn check_sqlite_quick(conn: &Connection) -> Result<(), WeftonError> {
    let res: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| sqlite_err("index_verify_sqlite_failed", e))?;
    if res != "ok" {
        return Err(bilingual_error(
            ErrorCode::IoError,
            "index_verify_corrupt",
            &format!("SQLite quick_check failed: {res}"),
            &format!("SQLite 完整性檢查失敗：{res}"),
        ));
    }
    let _ = get_meta(conn, "schema_version")?;
    Ok(())
}
