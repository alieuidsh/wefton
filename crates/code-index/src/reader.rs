//! Read-only immutable generation opener with strict pointer-to-meta validation
//! and automatic host-side reader lease acquisition.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::generations::{GenerationPointer, RepoIndexPaths, validate_id};
use crate::lifecycle::{ParsedGenerationFilename, ReaderLease, parse_generation_filename};
use crate::lock_lease::LeaseAcquireOutcome;
use crate::schema::{GenerationKind, SCHEMA_VERSION, get_meta, open_immutable_readonly};

/// An opened, verified immutable read-only generation.
pub struct OpenedGeneration {
    pub pointer: GenerationPointer,
    pub db_path: PathBuf,
    pub conn: Connection,
    #[allow(dead_code)]
    _lease: Option<ReaderLease>,
}

/// Read-only immutable generation opener with strict pointer-to-meta validation.
pub struct GenerationReader;

impl GenerationReader {
    /// Open and validate the live base generation for `expected_repo_id` from a directory
    /// (works both on `<data>/index/<repo-id>` and on a sandbox read-only bind directory such as `/run/wefton-index`).
    pub fn open_base_in_dir(
        dir: &Path,
        expected_repo_id: &str,
    ) -> Result<OpenedGeneration, WeftonError> {
        validate_id("repo_id", expected_repo_id)?;
        Self::open_pointer_with_lease_retry(
            dir,
            "CURRENT",
            expected_repo_id,
            GenerationKind::Base,
            None,
        )
    }

    /// Open and validate the live overlay generation for `(expected_repo_id, space_id)`.
    pub fn open_overlay_in_dir(
        dir: &Path,
        expected_repo_id: &str,
        space_id: &str,
    ) -> Result<OpenedGeneration, WeftonError> {
        validate_id("repo_id", expected_repo_id)?;
        validate_id("space_id", space_id)?;
        let ptr_name = RepoIndexPaths::overlay_pointer_filename(space_id)?;
        Self::open_pointer_with_lease_retry(
            dir,
            &ptr_name,
            expected_repo_id,
            GenerationKind::Overlay,
            Some(space_id),
        )
    }

    /// Read pointer, acquire a shared OS lock on that generation's lease file BEFORE opening
    /// the pointer target DB, and retry if a concurrent prune already reclaimed the older target
    /// before the shared lock was acquired.
    fn open_pointer_with_lease_retry(
        dir: &Path,
        ptr_name: &str,
        expected_repo_id: &str,
        expected_kind: GenerationKind,
        expected_space_id: Option<&str>,
    ) -> Result<OpenedGeneration, WeftonError> {
        const MAX_ATTEMPTS: usize = 8;
        let ptr_path = dir.join(ptr_name);
        for attempt in 0..MAX_ATTEMPTS {
            let pointer = GenerationPointer::read_file(&ptr_path)?;
            Self::validate_pointer_fields(
                &pointer,
                expected_repo_id,
                expected_kind,
                expected_space_id,
            )?;
            let lease = match ReaderLease::acquire_shared_in_dir(dir, &pointer.filename)? {
                LeaseAcquireOutcome::Acquired(lease) => Some(lease),
                LeaseAcquireOutcome::ReadOnlyNoLease => None,
                LeaseAcquireOutcome::GenerationPruned => {
                    if attempt + 1 < MAX_ATTEMPTS {
                        continue;
                    }
                    return Err(bilingual_error(
                        ErrorCode::NotFound,
                        "index_generation_pruned",
                        &format!(
                            "generation `{}` was pruned before reader could acquire shared lease",
                            pointer.filename
                        ),
                        &format!("讀取器取得共享租約前世代 `{}` 已被清理", pointer.filename),
                    ));
                }
            };
            let db_path = dir.join(&pointer.filename);
            match Self::open_and_validate_db(
                pointer,
                db_path,
                lease,
                expected_repo_id,
                expected_kind,
                expected_space_id,
            ) {
                Ok(opened) => return Ok(opened),
                Err(err) if attempt + 1 < MAX_ATTEMPTS && !dir.join(ptr_name).is_file() => {
                    return Err(err);
                }
                Err(err)
                    if attempt + 1 < MAX_ATTEMPTS
                        && err.details.get("reason").and_then(|v| match v {
                            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
                            _ => None,
                        }) == Some("index_db_open_failed") =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        unreachable!("retry loop always returns on final attempt")
    }

    pub fn open_base(paths: &RepoIndexPaths) -> Result<OpenedGeneration, WeftonError> {
        Self::open_base_in_dir(&paths.repo_dir, &paths.repo_id)
    }

    pub fn open_overlay(
        paths: &RepoIndexPaths,
        space_id: &str,
    ) -> Result<OpenedGeneration, WeftonError> {
        Self::open_overlay_in_dir(&paths.repo_dir, &paths.repo_id, space_id)
    }

    fn validate_pointer_fields(
        pointer: &GenerationPointer,
        expected_repo_id: &str,
        expected_kind: GenerationKind,
        expected_space_id: Option<&str>,
    ) -> Result<(), WeftonError> {
        if pointer.repo_id != expected_repo_id {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_repo_id_mismatch",
                &format!(
                    "generation pointer repo_id `{}` does not match expected `{expected_repo_id}`",
                    pointer.repo_id
                ),
                &format!(
                    "世代指標的 repo_id `{}` 與預期的 `{expected_repo_id}` 不符",
                    pointer.repo_id
                ),
            ));
        }
        if pointer.generation_kind != expected_kind {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_kind_mismatch",
                "generation pointer kind does not match requested generation type",
                "世代指標種類與請求的索引類型不符",
            ));
        }
        if pointer.space_id.as_deref() != expected_space_id {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_space_id_mismatch",
                "generation pointer space_id does not match requested space",
                "世代指標 space_id 與請求的工作空間不符",
            ));
        }

        match (expected_kind, parse_generation_filename(&pointer.filename)) {
            (GenerationKind::Base, Some(ParsedGenerationFilename::Base { commit, .. }))
                if commit == pointer.commit => {}
            (
                GenerationKind::Overlay,
                Some(ParsedGenerationFilename::Overlay {
                    space_id, commit, ..
                }),
            ) if Some(space_id.as_str()) == expected_space_id && commit == pointer.commit => {}
            _ => {
                return Err(bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_pointer_corrupt",
                    &format!(
                        "generation pointer filename `{}` does not match pointer identity",
                        pointer.filename
                    ),
                    &format!("世代指標檔名 `{}` 與指標身分不符", pointer.filename),
                ));
            }
        }
        Ok(())
    }

    fn open_and_validate_db(
        pointer: GenerationPointer,
        db_path: PathBuf,
        lease: Option<ReaderLease>,
        expected_repo_id: &str,
        expected_kind: GenerationKind,
        expected_space_id: Option<&str>,
    ) -> Result<OpenedGeneration, WeftonError> {
        let conn = open_immutable_readonly(&db_path)?;

        let require_meta = |key: &str, reason: &str| -> Result<String, WeftonError> {
            get_meta(&conn, key)?.ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    reason,
                    &format!("index db missing required meta key `{key}`"),
                    &format!("索引資料庫缺少必要的中繼欄位 `{key}`"),
                )
            })
        };

        let meta_repo = require_meta("repo_id", "index_repo_id_mismatch")?;
        if meta_repo != expected_repo_id {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_repo_id_mismatch",
                &format!(
                    "index db meta repo_id `{meta_repo}` does not match expected `{expected_repo_id}`"
                ),
                &format!("索引資料庫中繼 repo_id `{meta_repo}` 與預期的 `{expected_repo_id}` 不符"),
            ));
        }
        let meta_commit = require_meta("commit_oid", "index_commit_mismatch")?;
        if meta_commit != pointer.commit {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_commit_mismatch",
                &format!(
                    "index db meta commit `{meta_commit}` does not match pointer commit `{}`",
                    pointer.commit
                ),
                &format!(
                    "索引資料庫中繼提交 `{meta_commit}` 與指標提交 `{}` 不符",
                    pointer.commit
                ),
            ));
        }
        let meta_kind = require_meta("generation_kind", "index_meta_mismatch")?;
        if meta_kind != expected_kind.as_str() {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_meta_mismatch",
                &format!("index db meta generation_kind `{meta_kind}` does not match pointer"),
                &format!("索引資料庫中繼世代種類 `{meta_kind}` 與指標不符"),
            ));
        }
        let meta_schema = require_meta("schema_version", "index_schema_version_mismatch")?;
        if meta_schema != pointer.schema_version {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_schema_version_mismatch",
                &format!(
                    "index db meta schema_version `{meta_schema}` does not match pointer `{}`",
                    pointer.schema_version
                ),
                &format!(
                    "索引資料庫中繼結構版本 `{meta_schema}` 與指標 `{}` 不符",
                    pointer.schema_version
                ),
            ));
        }
        if meta_schema != SCHEMA_VERSION {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_schema_version_unsupported",
                &format!(
                    "unsupported index schema_version `{meta_schema}`; expected `{SCHEMA_VERSION}`; rebuild the index"
                ),
                &format!(
                    "不支援的索引結構版本 `{meta_schema}`；預期 `{SCHEMA_VERSION}`；請重建索引"
                ),
            ));
        }
        let meta_grammar = require_meta("grammar_version", "index_grammar_version_mismatch")?;
        if meta_grammar != pointer.grammar_version {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_grammar_version_mismatch",
                &format!(
                    "index db meta grammar_version `{meta_grammar}` does not match pointer `{}`",
                    pointer.grammar_version
                ),
                &format!(
                    "索引資料庫中繼語法版本 `{meta_grammar}` 與指標 `{}` 不符",
                    pointer.grammar_version
                ),
            ));
        }
        let meta_created = require_meta("created_at_ms", "index_meta_mismatch")?;
        if meta_created != pointer.published_at_ms.to_string() {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_meta_mismatch",
                &format!(
                    "index db meta created_at_ms `{meta_created}` does not match pointer `{}`",
                    pointer.published_at_ms
                ),
                &format!(
                    "索引資料庫中繼建立時間 `{meta_created}` 與指標 `{}` 不符",
                    pointer.published_at_ms
                ),
            ));
        }
        if let Some(space) = expected_space_id {
            let meta_space = require_meta("space_id", "index_space_id_mismatch")?;
            if meta_space != space {
                return Err(bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_space_id_mismatch",
                    &format!("index db meta space_id `{meta_space}` does not match `{space}`"),
                    &format!("索引資料庫中繼 space_id `{meta_space}` 與 `{space}` 不符"),
                ));
            }
            let expected_base = pointer.base_commit.as_deref().ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_base_commit_mismatch",
                    "overlay generation pointer missing required base_commit",
                    "覆蓋層世代指標缺少必要的 base_commit",
                )
            })?;
            let meta_base = require_meta("base_commit", "index_base_commit_mismatch")?;
            if meta_base != expected_base {
                return Err(bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_base_commit_mismatch",
                    &format!(
                        "index db meta base_commit `{meta_base}` does not match pointer `{expected_base}`"
                    ),
                    &format!(
                        "索引資料庫中繼 base_commit `{meta_base}` 與指標 `{expected_base}` 不符"
                    ),
                ));
            }
        }
        Ok(OpenedGeneration {
            pointer,
            db_path,
            conn,
            _lease: lease,
        })
    }
}
