//! Build verified read-only sandbox mount plans for a repository's code index.

use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_isolation_backends::code_index_mount::{CodeIndexMount, CodeIndexOverlayMount};

use crate::bilingual_error;
use crate::generations::{GenerationReader, RepoIndexPaths, validate_id};

/// Build a verified `CodeIndexMount` exposing ONLY:
/// - `<data>/index/<repo-id>/CURRENT`
/// - `<data>/index/<repo-id>/base-<commit>.db`
/// - and, when `space_id` is supplied and has a published overlay:
///   `<data>/index/<repo-id>/CURRENT-<space-id>` and `<data>/index/<repo-id>/space-<space-id>-<commit>.db`.
///
/// Opens and validates BOTH base and overlay DB metadata via `GenerationReader` before returning
/// the mount plan so swapped/corrupt/mismatched DBs are refused before space launch.
pub fn build_linux_code_index_mount(
    paths: &RepoIndexPaths,
    space_id: Option<&str>,
) -> Result<CodeIndexMount, WeftonError> {
    let base_open = GenerationReader::open_base(paths)?;
    let base_ptr = base_open.pointer.clone();
    drop(base_open);

    let base_ptr_path = paths.base_pointer_path();
    let canon_base_ptr = base_ptr_path.canonicalize().map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_mount_canonicalize_failed",
            &format!("cannot canonicalize base pointer: {e}"),
            &format!("無法正規化基礎指標路徑：{e}"),
        )
    })?;
    let canon_base_db = paths
        .repo_dir
        .join(&base_ptr.filename)
        .canonicalize()
        .map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_mount_canonicalize_failed",
                &format!("cannot canonicalize base db: {e}"),
                &format!("無法正規化基礎資料庫路徑：{e}"),
            )
        })?;

    let overlay = if let Some(sid) = space_id {
        validate_id("space_id", sid)?;
        let ov_ptr_name = RepoIndexPaths::overlay_pointer_filename(sid)?;
        let ov_ptr_path = paths.repo_dir.join(&ov_ptr_name);
        if ov_ptr_path.is_file() {
            let ov_open = GenerationReader::open_overlay(paths, sid)?;
            let ov_ptr = ov_open.pointer.clone();
            drop(ov_open);
            let canon_ov_ptr = ov_ptr_path.canonicalize().map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "index_mount_canonicalize_failed",
                    &format!("cannot canonicalize overlay pointer: {e}"),
                    &format!("無法正規化覆蓋層指標路徑：{e}"),
                )
            })?;
            let canon_ov_db = paths
                .repo_dir
                .join(&ov_ptr.filename)
                .canonicalize()
                .map_err(|e| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_mount_canonicalize_failed",
                        &format!("cannot canonicalize overlay db: {e}"),
                        &format!("無法正規化覆蓋層資料庫路徑：{e}"),
                    )
                })?;
            Some(CodeIndexOverlayMount {
                space_id: sid.to_owned(),
                pointer_name: ov_ptr_name,
                pointer_path: canon_ov_ptr,
                db_name: ov_ptr.filename,
                db_path: canon_ov_db,
            })
        } else {
            None
        }
    } else {
        None
    };

    Ok(CodeIndexMount {
        repo_id: paths.repo_id.clone(),
        base_pointer: canon_base_ptr,
        base_db_name: base_ptr.filename,
        base_db: canon_base_db,
        overlay,
    })
}
