//! Fail-closed generation pruning, safe space discard, and strict generation filename parsing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, WeftonError};
#[cfg(target_os = "linux")]
use wefton_foundation::retention_dir::RetentionDir;

use crate::bilingual_error;
use crate::generations::{GenerationPointer, RepoIndexPaths, validate_commit, validate_id};
use crate::lock_lease::ExclusiveGenerationLock;
pub use crate::lock_lease::{
    DEFAULT_READER_LEASE_TTL_MS, LAST_BUILD_STATUS_FILE, ReaderLease, RepoLock,
    read_last_build_status, record_build_outcome,
};
use crate::schema::{GenerationKind, get_meta, open_immutable_readonly};

/// Default prune grace window: 10 minutes (600,000 ms).
pub const DEFAULT_PRUNE_GRACE_MS: u64 = 10 * 60 * 1000;

/// Strictly parsed generation database filename (parsed from the right so hyphenated
/// `space_id` values like `a-b` or `a-wal` never collide with siblings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedGenerationFilename {
    Base {
        commit: String,
        generation_seq: Option<u64>,
    },
    Overlay {
        space_id: String,
        commit: String,
        generation_seq: Option<u64>,
    },
}

/// Parse `base-<commit>[-g<n>].db` or `space-<space_id>-<commit>[-g<n>].db` strictly from the right.
pub fn parse_generation_filename(name: &str) -> Option<ParsedGenerationFilename> {
    if name.starts_with('.') || name.contains('/') || name.contains('\\') {
        return None;
    }
    let stem = name.strip_suffix(".db")?;
    let (core, generation_seq) = if let Some((left, right)) = stem.rsplit_once("-g")
        && !right.is_empty()
        && right.bytes().all(|b| b.is_ascii_digit())
    {
        let seq = right.parse::<u64>().ok()?;
        (left, Some(seq))
    } else {
        (stem, None)
    };
    if let Some(commit) = core.strip_prefix("base-") {
        if validate_commit(commit).is_ok() {
            return Some(ParsedGenerationFilename::Base {
                commit: commit.to_owned(),
                generation_seq,
            });
        }
        return None;
    }
    if let Some(rest) = core.strip_prefix("space-") {
        let (space_id, commit) = rest.rsplit_once('-')?;
        if validate_id("space_id", space_id).is_ok() && validate_commit(commit).is_ok() {
            return Some(ParsedGenerationFilename::Overlay {
                space_id: space_id.to_owned(),
                commit: commit.to_owned(),
                generation_seq,
            });
        }
    }
    None
}

/// Report returned by `prune_generations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneReport {
    pub kept: Vec<String>,
    pub removed: Vec<String>,
}

fn validate_pointer_for_entry(
    paths: &RepoIndexPaths,
    entry_name: &str,
    ptr: &GenerationPointer,
) -> Result<String, WeftonError> {
    if ptr.repo_id != paths.repo_id {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_pointer_repo_mismatch",
            &format!(
                "pointer {entry_name} repo_id `{}` != `{}`",
                ptr.repo_id, paths.repo_id
            ),
            &format!(
                "指標 {entry_name} 的 repo_id `{}` 與 `{}` 不符",
                ptr.repo_id, paths.repo_id
            ),
        ));
    }
    if entry_name == "CURRENT" {
        if ptr.generation_kind != GenerationKind::Base || ptr.space_id.is_some() {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_pointer_kind_mismatch",
                "CURRENT pointer does not describe a base generation",
                "CURRENT 指標未指向基礎索引世代",
            ));
        }
        if !matches!(
            parse_generation_filename(&ptr.filename),
            Some(ParsedGenerationFilename::Base { .. })
        ) {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_pointer_corrupt",
                &format!(
                    "CURRENT pointer filename `{}` is not a base DB",
                    ptr.filename
                ),
                &format!("CURRENT 指標檔名 `{}` 不是基礎資料庫", ptr.filename),
            ));
        }
        return Ok("base".to_owned());
    }
    let Some(space_id) = entry_name.strip_prefix("CURRENT-") else {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_pointer_corrupt",
            &format!("unexpected pointer name `{entry_name}`"),
            &format!("非預期的指標名稱 `{entry_name}`"),
        ));
    };
    validate_id("space_id", space_id)?;
    if ptr.generation_kind != GenerationKind::Overlay || ptr.space_id.as_deref() != Some(space_id) {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_pointer_kind_mismatch",
            &format!("pointer {entry_name} does not match overlay space `{space_id}`"),
            &format!("指標 {entry_name} 與覆蓋層空間 `{space_id}` 不符"),
        ));
    }
    match parse_generation_filename(&ptr.filename) {
        Some(ParsedGenerationFilename::Overlay {
            space_id: ref fn_sid,
            ..
        }) if fn_sid == space_id => Ok(format!("space:{space_id}")),
        _ => Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_pointer_corrupt",
            &format!(
                "pointer {entry_name} filename `{}` does not match space `{space_id}`",
                ptr.filename
            ),
            &format!(
                "指標 {entry_name} 的檔名 `{}` 與空間 `{space_id}` 不符",
                ptr.filename
            ),
        )),
    }
}

/// Prune old generations while strictly preserving:
/// - the live generation referenced by `CURRENT` / each `CURRENT-<space-id>`,
/// - the 1 previous published generation per lane (pinned via `previous_filename` so unreferenced
///   orphan DBs cannot displace it),
/// - any generation created within `grace_ms` (default 10 minutes),
/// - any generation protected by an active reader lease inside grace.
///
/// Serialized under `RepoLock` and fail-closed: if ANY pointer, lease, or candidate metadata
/// is unreadable, corrupt, or mismatched, prune returns an error and deletes ZERO files.
pub fn prune_generations(
    paths: &RepoIndexPaths,
    now_ms: u64,
    grace_ms: u64,
) -> Result<PruneReport, WeftonError> {
    if !paths.repo_dir.exists() {
        return Ok(PruneReport {
            kept: Vec::new(),
            removed: Vec::new(),
        });
    }
    let _lock = RepoLock::acquire(paths, "prune_generations")?;

    let names = generation_names(&paths.repo_dir)?;
    let (mut to_keep, remove_candidates) = generation_candidates(
        paths,
        names,
        now_ms,
        grace_ms,
        |name| GenerationPointer::read_file(&paths.repo_dir.join(name)),
        |name| open_immutable_readonly(&paths.repo_dir.join(name)),
    )?;
    let leases_dir = paths.leases_dir();
    verify_leases_dir_accessible(&leases_dir)?;

    // Hold all eligible locks before deleting anything, so a corrupt lease
    // cannot leave a partially pruned repository.
    let mut locked_for_removal: Vec<(String, ExclusiveGenerationLock)> = Vec::new();
    for fname in remove_candidates {
        match ExclusiveGenerationLock::try_acquire(&leases_dir, &fname)? {
            Some(excl) => locked_for_removal.push((fname, excl)),
            None => {
                to_keep.insert(fname);
            }
        }
    }

    let mut removed = Vec::new();
    for (fname, excl) in locked_for_removal {
        fs::remove_file(paths.repo_dir.join(&fname)).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_prune_remove_failed",
                &format!("failed to remove stale generation {fname}: {e}"),
                &format!("刪除過期世代 {fname} 失敗：{e}"),
            )
        })?;
        excl.remove_lease_file();
        removed.push(fname);
    }
    Ok(PruneReport {
        kept: to_keep.into_iter().collect(),
        removed,
    })
}

fn generation_names(dir: &Path) -> Result<Vec<String>, WeftonError> {
    let read_error = |e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_prune_read_failed",
            &format!("cannot read index directory during prune: {e}"),
            &format!("清理時無法讀取索引目錄：{e}"),
        )
    };
    fs::read_dir(dir)
        .map_err(read_error)?
        .map(|entry| {
            entry
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .map_err(read_error)
        })
        .collect()
}

fn generation_candidates(
    paths: &RepoIndexPaths,
    names: Vec<String>,
    now_ms: u64,
    grace_ms: u64,
    pointer: impl Fn(&str) -> Result<GenerationPointer, WeftonError>,
    mut database: impl FnMut(&str) -> Result<rusqlite::Connection, WeftonError>,
) -> Result<(BTreeSet<String>, Vec<String>), WeftonError> {
    let mut live_by_lane: BTreeMap<String, String> = BTreeMap::new();
    let mut prev_by_lane: BTreeMap<String, String> = BTreeMap::new();
    let mut candidates_by_lane: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
    for name in names {
        if name == "CURRENT" || name.starts_with("CURRENT-") {
            let ptr = pointer(&name)?;
            let lane = validate_pointer_for_entry(paths, &name, &ptr)?;
            if let Some(prev) = ptr.previous_filename {
                prev_by_lane.insert(lane.clone(), prev);
            }
            live_by_lane.insert(lane, ptr.filename);
        } else if name.ends_with(".db") && !name.starts_with('.') {
            let lane = match parse_generation_filename(&name) {
                Some(ParsedGenerationFilename::Base { .. }) => "base".to_owned(),
                Some(ParsedGenerationFilename::Overlay { space_id, .. }) => {
                    format!("space:{space_id}")
                }
                None => {
                    return Err(bilingual_error(
                        ErrorCode::InvalidInput,
                        "index_prune_unexpected_file",
                        &format!("unrecognized generation filename: {name}"),
                        &format!("無法辨識的世代檔案名稱：{name}"),
                    ));
                }
            };
            let conn = database(&name)?;
            let created_ms = get_meta(&conn, "created_at_ms")?
                .ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_prune_meta_missing",
                        &format!("candidate generation {name} missing created_at_ms"),
                        &format!("候選世代 {name} 缺少 created_at_ms"),
                    )
                })?
                .parse::<u64>()
                .map_err(|e| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_prune_meta_corrupt",
                        &format!("invalid created_at_ms in {name}: {e}"),
                        &format!("{name} 中的 created_at_ms 無效：{e}"),
                    )
                })?;
            candidates_by_lane
                .entry(lane)
                .or_default()
                .push((created_ms, name));
        }
    }

    let mut to_keep = BTreeSet::new();
    let mut remove_candidates = Vec::new();
    for (lane, mut items) in candidates_by_lane {
        items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let live = live_by_lane.get(&lane);
        let explicit_prev = prev_by_lane
            .get(&lane)
            .filter(|prev_name| items.iter().any(|(_, fname)| fname == *prev_name));
        let mut fallback_prev_kept = explicit_prev.is_some();
        for (created_ms, fname) in items {
            let is_live = live.is_some_and(|l| l == &fname);
            let is_explicit_prev = explicit_prev.is_some_and(|p| p == &fname);
            let within_grace = now_ms.saturating_sub(created_ms) <= grace_ms;
            if is_live || is_explicit_prev {
                to_keep.insert(fname);
            } else if !fallback_prev_kept {
                fallback_prev_kept = true;
                to_keep.insert(fname);
            } else if within_grace {
                to_keep.insert(fname);
            } else {
                remove_candidates.push(fname);
            }
        }
    }
    remove_candidates.sort();

    Ok((to_keep, remove_candidates))
}

/// Maintenance enters the repository and opens generation files by pinned
/// descriptor. SQLite reads the selected inode through its deserialize API,
/// so its VFS never resolves a name back into the repository.
#[cfg(target_os = "linux")]
pub fn prune_generations_pinned(
    paths: &RepoIndexPaths,
    repo: &RetentionDir,
    now_ms: u64,
    grace_ms: u64,
) -> Result<PruneReport, WeftonError> {
    use std::fs::TryLockError;
    use std::io;
    fn path_error(error: io::Error) -> WeftonError {
        bilingual_error(
            ErrorCode::IoError,
            "index_prune_path",
            &error.to_string(),
            &format!("索引清理路徑：{error}"),
        )
    }
    let migration = repo.lock_file(".lock-migrate").map_err(path_error)?;
    migration.lock().map_err(path_error)?;
    let lock = repo.lock_file(".lock").map_err(path_error)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(bilingual_error(
                ErrorCode::Conflict,
                "index_repo_locked",
                "code index repository lock is held",
                "程式碼索引儲存庫鎖定已被佔用",
            ));
        }
        Err(TryLockError::Error(error)) => return Err(path_error(error)),
    }
    drop(migration);

    let mut identities = BTreeMap::new();
    let (mut kept, candidates) = generation_candidates(
        paths,
        repo.names().map_err(path_error)?,
        now_ms,
        grace_ms,
        |name| {
            let bytes = repo.read(name).map_err(path_error)?;
            let value = serde_json::from_slice(&bytes)
                .map_err(|error| path_error(io::Error::new(io::ErrorKind::InvalidData, error)))?;
            GenerationPointer::from_json(&value)
        },
        |name| {
            let file = repo.regular(name).map_err(path_error)?;
            let size = file
                .metadata()
                .and_then(|metadata| {
                    usize::try_from(metadata.len()).map_err(|_| io::ErrorKind::FileTooLarge.into())
                })
                .map_err(path_error)?;
            if size as u64 > crate::bounds::IndexBounds::default().max_base_bytes {
                return Err(path_error(io::ErrorKind::FileTooLarge.into()));
            }
            let mut db = rusqlite::Connection::open_in_memory()
                .map_err(|error| crate::schema::sqlite_err("index_db_open_failed", error))?;
            db.deserialize_read_exact(rusqlite::MAIN_DB, &file, size, true)
                .map_err(|error| crate::schema::sqlite_err("index_db_open_failed", error))?;
            identities.insert(name.to_owned(), file);
            Ok(db)
        },
    )?;
    let leases = match repo.dir(".leases") {
        Ok(dir) => Some(dir),
        Err(error) if error.kind() == io::ErrorKind::NotFound && candidates.is_empty() => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Some(repo.mkdir(".leases").map_err(path_error)?)
        }
        Err(error) => return Err(path_error(error)),
    };
    let mut removed = Vec::new();
    if let Some(leases) = leases {
        for name in leases.names().map_err(path_error)? {
            leases.stat(&name).map_err(path_error)?;
            if !name.starts_with('.') && !name.ends_with(".lease") {
                return Err(path_error(io::Error::other(format!(
                    "unexpected reader lease {name}"
                ))));
            }
        }
        let mut ready = Vec::new();
        for name in candidates {
            let lease_name = format!("{name}.lease");
            let lease = leases.lock_file(&lease_name).map_err(path_error)?;
            match lease.try_lock() {
                Ok(()) => ready.push((name, lease_name, lease)),
                Err(TryLockError::WouldBlock) => {
                    kept.insert(name);
                }
                Err(TryLockError::Error(error)) => return Err(path_error(error)),
            }
        }
        for (name, lease_name, lease) in ready {
            let identity =
                rustix::fs::fstat(&identities[&name]).map_err(|error| path_error(error.into()))?;
            repo.remove(&name, &identity).map_err(path_error)?;
            let stat = rustix::fs::fstat(&lease).map_err(|error| path_error(error.into()))?;
            leases.remove(&lease_name, &stat).map_err(path_error)?;
            removed.push(name);
        }
    }
    Ok(PruneReport {
        kept: kept.into_iter().collect(),
        removed,
    })
}

fn verify_leases_dir_accessible(leases_dir: &Path) -> Result<(), WeftonError> {
    if !leases_dir.exists() {
        return Ok(());
    }
    if !leases_dir.is_dir() {
        return Err(bilingual_error(
            ErrorCode::IoError,
            "index_prune_lease_corrupt",
            "reader leases path is not a directory",
            "讀取租約路徑不是目錄",
        ));
    }
    let entries = fs::read_dir(leases_dir).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_prune_lease_read_failed",
            &format!("cannot read reader leases directory: {e}"),
            &format!("無法讀取讀取租約目錄：{e}"),
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_prune_lease_read_failed",
                &format!("cannot read reader lease entry: {e}"),
                &format!("無法讀取讀取租約項目：{e}"),
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && !name.ends_with(".lease") {
            return Err(bilingual_error(
                ErrorCode::IoError,
                "index_prune_lease_corrupt",
                &format!("unexpected non-lease file in .leases: {name}"),
                &format!(".leases 目錄中發現非預期的租約檔案：{name}"),
            ));
        }
    }
    Ok(())
}

/// Remove a discarded space's overlay pointer and exact-matched overlay database files under the repo lock.
/// Fail-closed: validates ALL pointers, leases, and exact space ID matches BEFORE mutating anything,
/// protecting hyphenated siblings (e.g., `a-b` when discarding `a`) and actively leased generations.
pub fn discard_space(paths: &RepoIndexPaths, space_id: &str) -> Result<Vec<String>, WeftonError> {
    validate_id("space_id", space_id)?;
    if !paths.repo_dir.exists() {
        return Ok(Vec::new());
    }
    let _lock = RepoLock::acquire(paths, "discard_space")?;
    let target_ptr_name = RepoIndexPaths::overlay_pointer_filename(space_id)?;
    let target_ptr_path = paths.repo_dir.join(&target_ptr_name);

    // Phase 1: Validate ALL liveness evidence and acquire exclusive OS lease locks BEFORE ANY deletion.
    let leases_dir = paths.leases_dir();
    verify_leases_dir_accessible(&leases_dir)?;

    let mut other_live_files = BTreeSet::new();
    let mut target_dbs = Vec::new();
    let entries = fs::read_dir(&paths.repo_dir).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_discard_failed",
            &format!("cannot list index directory during discard: {e}"),
            &format!("移除空間覆蓋層時無法列出索引目錄：{e}"),
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_discard_failed",
                &format!("cannot inspect index entry during discard: {e}"),
                &format!("移除空間覆蓋層時無法讀取索引項目：{e}"),
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if name == "CURRENT" || name.starts_with("CURRENT-") {
            let ptr = GenerationPointer::read_file(&path)?;
            validate_pointer_for_entry(paths, &name, &ptr)?;
            if name != target_ptr_name {
                other_live_files.insert(ptr.filename);
            }
        } else if name.ends_with(".db")
            && !name.starts_with('.')
            && let Some(ParsedGenerationFilename::Overlay {
                space_id: ref parsed_sid,
                ..
            }) = parse_generation_filename(&name)
            && parsed_sid == space_id
        {
            target_dbs.push(name);
        }
    }

    target_dbs.sort();
    let mut locked_targets: Vec<(String, ExclusiveGenerationLock)> = Vec::new();
    for fname in target_dbs {
        if other_live_files.contains(&fname) {
            return Err(bilingual_error(
                ErrorCode::Conflict,
                "index_space_leased",
                &format!(
                    "cannot discard space `{space_id}`: generation `{fname}` is actively referenced"
                ),
                &format!("無法移除工作空間 `{space_id}`：世代 `{fname}` 仍有指標參照"),
            ));
        }
        match ExclusiveGenerationLock::try_acquire(&leases_dir, &fname)? {
            Some(excl) => locked_targets.push((fname, excl)),
            None => {
                return Err(bilingual_error(
                    ErrorCode::Conflict,
                    "index_space_leased",
                    &format!(
                        "cannot discard space `{space_id}`: generation `{fname}` is actively leased by a reader"
                    ),
                    &format!("無法移除工作空間 `{space_id}`：世代 `{fname}` 仍有使用中的讀取租約"),
                ));
            }
        }
    }

    // Phase 2: All evidence validated and exclusive lease locks held; remove pointer first, then exact-matched target DBs.
    let mut removed = Vec::new();
    if target_ptr_path.exists() {
        fs::remove_file(&target_ptr_path).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_discard_failed",
                &format!("cannot remove space overlay pointer: {e}"),
                &format!("無法移除工作空間覆蓋層指標：{e}"),
            )
        })?;
        removed.push(target_ptr_name);
    }
    for (fname, excl) in locked_targets {
        fs::remove_file(paths.repo_dir.join(&fname)).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_discard_failed",
                &format!("cannot remove overlay database {fname}: {e}"),
                &format!("無法移除覆蓋層資料庫 {fname}：{e}"),
            )
        })?;
        excl.remove_lease_file();
        removed.push(fname);
    }
    removed.sort();
    Ok(removed)
}
