//! Immutable generation storage, atomic pointer publishing, and read-only immutable opening.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;
use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[cfg(target_os = "linux")]
pub use crate::lifecycle::prune_generations_pinned;
pub use crate::lifecycle::{
    DEFAULT_PRUNE_GRACE_MS, ParsedGenerationFilename, PruneReport, ReaderLease, RepoLock,
    discard_space, parse_generation_filename, prune_generations, read_last_build_status,
    record_build_outcome,
};
pub use crate::reader::{GenerationReader, OpenedGeneration};
use crate::schema::{
    GRAMMAR_VERSION_NONE, GenerationKind, SCHEMA_VERSION, create_generation_db,
    finalize_generation_db, open_seeded_generation_db, set_meta,
};
use crate::{bilingual_error, now_epoch_ms, private_fs};

static NONCE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_nonce() -> String {
    let seq = NONCE.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}-{seq}", std::process::id(), now_epoch_ms())
}

/// Validate a safe single-segment identifier (`repo_id` or `space_id`).
pub fn validate_id(label: &str, value: &str) -> Result<(), WeftonError> {
    let ok = !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !ok {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_identifier",
            &format!("invalid {label}: {value:?}"),
            &format!("無效的 {label}：{value:?}"),
        ));
    }
    Ok(())
}

/// Validate a hex commit OID.
pub fn validate_commit(commit: &str) -> Result<(), WeftonError> {
    let ok = (7..=64).contains(&commit.len()) && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if !ok {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_commit",
            &format!("invalid commit OID: {commit:?}"),
            &format!("無效的提交雜湊：{commit:?}"),
        ));
    }
    Ok(())
}

/// Canonical paths under `<data>/index/<repo-id>/`.
#[derive(Debug, Clone)]
pub struct RepoIndexPaths {
    pub data_dir: PathBuf,
    pub repo_id: String,
    pub repo_dir: PathBuf,
}

impl RepoIndexPaths {
    pub fn new(data_dir: &Path, repo_id: &str) -> Result<Self, WeftonError> {
        validate_id("repo_id", repo_id)?;
        let repo_dir = data_dir.join("index").join(repo_id);
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            repo_id: repo_id.to_owned(),
            repo_dir,
        })
    }

    pub fn base_db_filename(commit: &str) -> Result<String, WeftonError> {
        validate_commit(commit)?;
        Ok(format!("base-{commit}.db"))
    }

    pub fn overlay_db_filename(space_id: &str, commit: &str) -> Result<String, WeftonError> {
        validate_id("space_id", space_id)?;
        validate_commit(commit)?;
        Ok(format!("space-{space_id}-{commit}.db"))
    }

    pub fn base_pointer_path(&self) -> PathBuf {
        self.repo_dir.join("CURRENT")
    }

    pub fn overlay_pointer_filename(space_id: &str) -> Result<String, WeftonError> {
        validate_id("space_id", space_id)?;
        Ok(format!("CURRENT-{space_id}"))
    }

    pub fn overlay_pointer_path(&self, space_id: &str) -> Result<PathBuf, WeftonError> {
        Ok(self
            .repo_dir
            .join(Self::overlay_pointer_filename(space_id)?))
    }

    pub fn lock_file(&self) -> PathBuf {
        self.repo_dir.join(".lock")
    }

    pub fn leases_dir(&self) -> PathBuf {
        self.repo_dir.join(".leases")
    }

    pub fn lease_file(&self, filename: &str) -> PathBuf {
        self.leases_dir().join(format!("{filename}.lease"))
    }
}

/// JSON payload stored inside `CURRENT` or `CURRENT-<space-id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationPointer {
    pub filename: String,
    pub previous_filename: Option<String>,
    pub repo_id: String,
    pub commit: String,
    pub generation_kind: GenerationKind,
    pub space_id: Option<String>,
    pub base_commit: Option<String>,
    pub schema_version: String,
    pub grammar_version: String,
    pub published_at_ms: u64,
}

impl GenerationPointer {
    pub fn to_json(&self) -> Value {
        json!({
            "filename": self.filename,
            "previous_filename": self.previous_filename,
            "repo_id": self.repo_id,
            "commit": self.commit,
            "generation_kind": self.generation_kind.as_str(),
            "space_id": self.space_id,
            "base_commit": self.base_commit,
            "schema_version": self.schema_version,
            "grammar_version": self.grammar_version,
            "published_at_ms": self.published_at_ms,
        })
    }

    pub fn from_json(value: &Value) -> Result<Self, WeftonError> {
        let obj = value.as_object().ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "index_pointer_corrupt",
                "generation pointer is not a JSON object",
                "索引世代指標不是有效的 JSON 物件",
            )
        })?;
        let str_field = |key: &str| -> Result<String, WeftonError> {
            obj.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::InvalidInput,
                        "index_pointer_corrupt",
                        &format!("generation pointer missing field `{key}`"),
                        &format!("索引世代指標缺少欄位 `{key}`"),
                    )
                })
        };
        let filename = str_field("filename")?;
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains("..")
        {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_pointer_corrupt",
                "generation pointer filename is unsafe",
                "索引世代指標檔名不安全",
            ));
        }
        let repo_id = str_field("repo_id")?;
        validate_id("repo_id", &repo_id)?;
        let commit = str_field("commit")?;
        validate_commit(&commit)?;
        let kind_str = str_field("generation_kind")?;
        let generation_kind = GenerationKind::parse(&kind_str).ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "index_pointer_corrupt",
                &format!("unknown generation kind `{kind_str}`"),
                &format!("未知的世代種類 `{kind_str}`"),
            )
        })?;
        let space_id = match obj.get("space_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                validate_id("space_id", s)?;
                Some(s.clone())
            }
            Some(_) => {
                return Err(bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_pointer_corrupt",
                    "generation pointer space_id must be string or null",
                    "索引世代指標 space_id 必須為字串或空值",
                ));
            }
        };
        let base_commit = match obj.get("base_commit") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                validate_commit(s)?;
                Some(s.clone())
            }
            Some(_) => {
                return Err(bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_pointer_corrupt",
                    "generation pointer base_commit must be string or null",
                    "索引世代指標 base_commit 必須為字串或空值",
                ));
            }
        };
        let schema_version = str_field("schema_version")?;
        let grammar_version = str_field("grammar_version")?;
        let published_at_ms = obj
            .get("published_at_ms")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_pointer_corrupt",
                    "generation pointer missing published_at_ms",
                    "索引世代指標缺少 published_at_ms",
                )
            })?;
        let previous_filename = match obj.get("previous_filename") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                if s.is_empty() || s.contains('/') || s.contains('\\') || s.contains("..") {
                    return Err(bilingual_error(
                        ErrorCode::InvalidInput,
                        "index_pointer_corrupt",
                        "generation pointer previous_filename is unsafe",
                        "索引世代指標 previous_filename 不安全",
                    ));
                }
                Some(s.clone())
            }
            Some(_) => {
                return Err(bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_pointer_corrupt",
                    "generation pointer previous_filename must be string or null",
                    "索引世代指標 previous_filename 必須為字串或空值",
                ));
            }
        };
        Ok(Self {
            filename,
            previous_filename,
            repo_id,
            commit,
            generation_kind,
            space_id,
            base_commit,
            schema_version,
            grammar_version,
            published_at_ms,
        })
    }

    pub fn read_file(path: &Path) -> Result<Self, WeftonError> {
        let text = fs::read_to_string(path).map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::NotFound
            } else {
                ErrorCode::IoError
            };
            let reason = if e.kind() == std::io::ErrorKind::NotFound {
                "index_pointer_absent"
            } else {
                "index_pointer_read_failed"
            };
            bilingual_error(
                code,
                reason,
                &format!("cannot read generation pointer {}: {e}", path.display()),
                &format!("無法讀取世代指標 {}：{e}", path.display()),
            )
        })?;
        let value: Value = serde_json::from_str(&text).map_err(|e| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "index_pointer_corrupt",
                &format!("cannot parse generation pointer: {e}"),
                &format!("無法解析世代指標：{e}"),
            )
        })?;
        Self::from_json(&value)
    }
}

/// Ordered checkpoints inside `GenerationPublisher::publish` for fault-injection / kill-point testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishStage {
    BeforeCreateTemp,
    AfterCreateTemp,
    AfterSchemaInit,
    AfterPopulate,
    AfterMetaWrite,
    AfterFinalizeDb,
    AfterSyncDb,
    AfterRenameDb,
    AfterWriteTempPointer,
    AfterSyncTempPointer,
    AfterRenamePointer,
}

/// Production checkpoint hook (default no-op; tests may abort at seeded checkpoints to simulate crashes).
pub trait PublishHook {
    fn on_stage(&mut self, stage: PublishStage) -> Result<(), WeftonError>;
}

/// Default no-op publish hook for normal production builds.
#[derive(Debug, Default)]
pub struct NoopPublishHook;

impl PublishHook for NoopPublishHook {
    fn on_stage(&mut self, _stage: PublishStage) -> Result<(), WeftonError> {
        Ok(())
    }
}

/// Specification for publishing a base or overlay generation.
#[derive(Debug, Clone)]
pub struct PublishSpec {
    pub repo_id: String,
    pub commit: String,
    pub generation_kind: GenerationKind,
    pub space_id: Option<String>,
    pub base_commit: Option<String>,
    pub grammar_version: String,
    pub published_at_ms: Option<u64>,
    /// Optional previous generation DB copied into temp file for in-place incremental delta patching.
    pub seed_db_path: Option<PathBuf>,
    /// Optional hard maximum final on-disk DB size; aborts publication before rename if exceeded.
    pub max_db_bytes: Option<u64>,
    /// Optional dynamic total DB cap (populated during `populate`, e.g. empty_schema_overhead +
    /// ratio cap) enforced on the finalized synced temp DB file after publisher metadata is written.
    pub dynamic_max_db_bytes: Option<Arc<AtomicU64>>,
}

impl PublishSpec {
    pub fn base(repo_id: &str, commit: &str) -> Self {
        Self {
            repo_id: repo_id.to_owned(),
            commit: commit.to_owned(),
            generation_kind: GenerationKind::Base,
            space_id: None,
            base_commit: None,
            grammar_version: GRAMMAR_VERSION_NONE.to_owned(),
            published_at_ms: None,
            seed_db_path: None,
            max_db_bytes: None,
            dynamic_max_db_bytes: None,
        }
    }

    pub fn overlay(repo_id: &str, space_id: &str, commit: &str, base_commit: &str) -> Self {
        Self {
            repo_id: repo_id.to_owned(),
            commit: commit.to_owned(),
            generation_kind: GenerationKind::Overlay,
            space_id: Some(space_id.to_owned()),
            base_commit: Some(base_commit.to_owned()),
            grammar_version: GRAMMAR_VERSION_NONE.to_owned(),
            published_at_ms: None,
            seed_db_path: None,
            max_db_bytes: None,
            dynamic_max_db_bytes: None,
        }
    }
}

/// Atomic publisher for immutable SQLite code-index generations.
pub struct GenerationPublisher;

impl GenerationPublisher {
    /// Build a generation inside a temp file, write required `meta` keys, finalize without WAL/SHM,
    /// rename the DB into place, and atomically swap the `CURRENT` pointer file.
    pub fn publish_with_hook<F, H>(
        paths: &RepoIndexPaths,
        spec: &PublishSpec,
        populate: F,
        hook: &mut H,
    ) -> Result<GenerationPointer, WeftonError>
    where
        F: FnOnce(&Connection) -> Result<(), WeftonError>,
        H: PublishHook,
    {
        if spec.repo_id != paths.repo_id {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_repo_id_mismatch",
                "publish spec repo_id does not match target paths",
                "發布規格的 repo_id 與目標路徑不符",
            ));
        }
        validate_commit(&spec.commit)?;
        let (final_filename, pointer_path) = match spec.generation_kind {
            GenerationKind::Base => (
                RepoIndexPaths::base_db_filename(&spec.commit)?,
                paths.base_pointer_path(),
            ),
            GenerationKind::Overlay => {
                let space_id = spec.space_id.as_deref().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::InvalidInput,
                        "index_missing_space_id",
                        "overlay generation requires space_id",
                        "覆蓋層索引世代需要 space_id",
                    )
                })?;
                if let Some(bc) = spec.base_commit.as_deref() {
                    validate_commit(bc)?;
                }
                (
                    RepoIndexPaths::overlay_db_filename(space_id, &spec.commit)?,
                    paths.overlay_pointer_path(space_id)?,
                )
            }
        };

        private_fs::directory()
            .create(&paths.repo_dir)
            .map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "index_dir_create_failed",
                    &format!("cannot create index directory: {e}"),
                    &format!("無法建立索引目錄：{e}"),
                )
            })?;

        let previous_filename = GenerationPointer::read_file(&pointer_path)
            .ok()
            .map(|p| p.filename);
        let final_filename = if paths.repo_dir.join(&final_filename).exists() {
            let stem = final_filename.trim_end_matches(".db");
            let mut seq = 2u64;
            loop {
                let candidate = format!("{stem}-g{seq}.db");
                if !paths.repo_dir.join(&candidate).exists() {
                    break candidate;
                }
                seq += 1;
            }
        } else {
            final_filename
        };

        hook.on_stage(PublishStage::BeforeCreateTemp)?;
        let nonce = next_nonce();
        let temp_db = paths.repo_dir.join(format!(".tmp-{nonce}.db"));
        let temp_ptr = paths.repo_dir.join(format!(".tmp-ptr-{nonce}.json"));
        let final_db = paths.repo_dir.join(&final_filename);

        let result = (|| -> Result<GenerationPointer, WeftonError> {
            let conn = match &spec.seed_db_path {
                Some(seed) => open_seeded_generation_db(seed, &temp_db)?,
                None => create_generation_db(&temp_db)?,
            };
            hook.on_stage(PublishStage::AfterCreateTemp)?;
            hook.on_stage(PublishStage::AfterSchemaInit)?;

            populate(&conn)?;
            hook.on_stage(PublishStage::AfterPopulate)?;

            let published_at_ms = spec.published_at_ms.unwrap_or_else(now_epoch_ms);
            set_meta(&conn, "schema_version", SCHEMA_VERSION)?;
            set_meta(&conn, "grammar_version", &spec.grammar_version)?;
            set_meta(&conn, "repo_id", &spec.repo_id)?;
            set_meta(&conn, "commit_oid", &spec.commit)?;
            set_meta(&conn, "generation_kind", spec.generation_kind.as_str())?;
            set_meta(&conn, "created_at_ms", &published_at_ms.to_string())?;
            if let Some(space_id) = &spec.space_id {
                set_meta(&conn, "space_id", space_id)?;
            }
            if let Some(base_commit) = &spec.base_commit {
                set_meta(&conn, "base_commit", base_commit)?;
            }
            hook.on_stage(PublishStage::AfterMetaWrite)?;

            finalize_generation_db(conn)?;
            hook.on_stage(PublishStage::AfterFinalizeDb)?;

            sync_file(&temp_db)?;
            let effective_final_cap = match (
                spec.max_db_bytes,
                spec.dynamic_max_db_bytes
                    .as_ref()
                    .map(|a| a.load(Ordering::Acquire))
                    .filter(|&v| v != u64::MAX),
            ) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(max_bytes) = effective_final_cap {
                let actual = fs::metadata(&temp_db)
                    .map_err(|e| {
                        bilingual_error(
                            ErrorCode::IoError,
                            "index_db_size_read_failed",
                            &format!("cannot measure finalized db size: {e}"),
                            &format!("無法量測完成後的資料庫大小：{e}"),
                        )
                    })?
                    .len();
                if actual > max_bytes {
                    return Err(bilingual_error(
                        ErrorCode::LimitExceeded,
                        "index_size_cap_exceeded",
                        &format!(
                            "finalized index db ({actual} bytes) still exceeds hard cap ({max_bytes} bytes) after degradation; exclude paths in index-exclusions.txt and run `wefton index build --force-full`"
                        ),
                        &format!(
                            "降級後索引資料庫（{actual} 位元組）仍超過硬上限（{max_bytes} 位元組）；請在 index-exclusions.txt 排除路徑並執行 `wefton index build --force-full`"
                        ),
                    ));
                }
            }
            hook.on_stage(PublishStage::AfterSyncDb)?;

            crate::lock_lease::ensure_generation_lease_file(paths, &final_filename)?;
            atomic_rename(&temp_db, &final_db)?;
            sync_dir(&paths.repo_dir)?;
            hook.on_stage(PublishStage::AfterRenameDb)?;

            let pointer = GenerationPointer {
                previous_filename: previous_filename.filter(|p| p != &final_filename),
                filename: final_filename,
                repo_id: spec.repo_id.clone(),
                commit: spec.commit.clone(),
                generation_kind: spec.generation_kind,
                space_id: spec.space_id.clone(),
                base_commit: spec.base_commit.clone(),
                schema_version: SCHEMA_VERSION.to_owned(),
                grammar_version: spec.grammar_version.clone(),
                published_at_ms,
            };
            let payload = serde_json::to_vec(&pointer.to_json()).map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "index_pointer_encode_failed",
                    &format!("cannot encode generation pointer: {e}"),
                    &format!("無法編碼世代指標：{e}"),
                )
            })?;
            write_file_only(&temp_ptr, &payload)?;
            hook.on_stage(PublishStage::AfterWriteTempPointer)?;

            sync_file(&temp_ptr)?;
            hook.on_stage(PublishStage::AfterSyncTempPointer)?;

            atomic_rename(&temp_ptr, &pointer_path)?;
            sync_dir(&paths.repo_dir)?;
            hook.on_stage(PublishStage::AfterRenamePointer)?;
            Ok(pointer)
        })();

        if result.is_err() {
            let _ = fs::remove_file(&temp_db);
            let _ = fs::remove_file(temp_db.with_extension("db-journal"));
            let _ = fs::remove_file(&temp_ptr);
        }
        result
    }

    pub fn publish<F>(
        paths: &RepoIndexPaths,
        spec: &PublishSpec,
        populate: F,
    ) -> Result<GenerationPointer, WeftonError>
    where
        F: FnOnce(&Connection) -> Result<(), WeftonError>,
    {
        let mut hook = NoopPublishHook;
        Self::publish_with_hook(paths, spec, populate, &mut hook)
    }
}

pub(crate) fn write_file_only(path: &Path, bytes: &[u8]) -> Result<(), WeftonError> {
    let mut f = private_fs::create_file(path).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_write_failed",
            &format!("cannot create {}: {e}", path.display()),
            &format!("無法建立檔案 {}：{e}", path.display()),
        )
    })?;
    f.write_all(bytes).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_write_failed",
            &format!("cannot write {}: {e}", path.display()),
            &format!("無法寫入檔案 {}：{e}", path.display()),
        )
    })
}

pub(crate) fn write_and_sync(path: &Path, bytes: &[u8]) -> Result<(), WeftonError> {
    write_file_only(path, bytes)?;
    sync_file(path)
}

pub(crate) fn sync_file(path: &Path) -> Result<(), WeftonError> {
    // FlushFileBuffers needs GENERIC_WRITE. Only reopen the existing file.
    #[cfg(windows)]
    let file = fs::OpenOptions::new().write(true).open(path);
    #[cfg(not(windows))]
    let file = File::open(path);
    let f = file.map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_sync_failed",
            &format!("cannot open {} for fsync: {e}", path.display()),
            &format!("無法開啟 {} 進行同步：{e}", path.display()),
        )
    })?;
    f.sync_all().map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_sync_failed",
            &format!("fsync failed for {}: {e}", path.display()),
            &format!("檔案同步失敗 {}：{e}", path.display()),
        )
    })
}

pub(crate) fn sync_dir(dir: &Path) -> Result<(), WeftonError> {
    #[cfg(unix)]
    {
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // CreateFileW requires this flag for directory handles, as in host-state.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        File::options()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "index_sync_failed",
                    &format!("cannot sync index directory {}: {e}", dir.display()),
                    &format!("無法同步索引目錄 {}：{e}", dir.display()),
                )
            })?;
    }
    #[cfg(not(any(unix, windows)))]
    let _ = dir;
    Ok(())
}

pub(crate) fn atomic_rename(from: &Path, to: &Path) -> Result<(), WeftonError> {
    // Pointer and status readers use std's default FILE_SHARE_DELETE on Windows.
    // SQLite handles may deny delete sharing, so DBs always get a fresh name.
    fs::rename(from, to).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_rename_failed",
            &format!(
                "atomic rename {} -> {} failed: {e}",
                from.display(),
                to.display()
            ),
            &format!(
                "原子重新命名 {} -> {} 失敗：{e}",
                from.display(),
                to.display()
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;

    #[test]
    fn sync_preserves_contents_and_never_creates_missing_paths() {
        let root = ScratchDir::new("sync");
        let file = root.path.join("existing");
        fs::write(&file, b"complete generation").unwrap();
        sync_file(&file).unwrap();
        sync_dir(&root.path).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"complete generation");

        let missing = root.path.join("missing");
        assert!(sync_file(&missing).is_err());
        #[cfg(windows)]
        assert!(sync_dir(&missing).is_err());
        assert!(!missing.exists());
    }
}
