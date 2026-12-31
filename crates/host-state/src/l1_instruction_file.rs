use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wefton_execution_ports::transport::LaunchScope;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, OwnedEntry};
use wefton_state_ports::store::StatePorts;

#[path = "l1_instruction_dir.rs"]
mod dir;

/// Maximum byte size allowed for a staged L1 instruction file (v5 §A rule 1).
pub const MAX_L1_BYTES: usize = 4096;

/// Maximum byte size allowed for a pre-existing instruction file that will be saved and restored.
pub const MAX_EXISTING_BYTES: usize = 262_144;

#[path = "l1_recovery.rs"]
mod recovery;

fn stage_error(code: ErrorCode, reason: &str, en: &str, zh_tw: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh_tw}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

// Keep the public staging reason and copy only bounded diagnostics from
// the boundary. Never forward paths or security descriptor contents.
fn boundary_error(
    cause: &WeftonError,
    code: ErrorCode,
    reason: &str,
    en: &str,
    zh_tw: &str,
) -> WeftonError {
    let mut error = stage_error(code, reason, en, zh_tw);
    for key in ["check", "os_error"] {
        if let Some(value) = cause.details.get(key) {
            error.details.insert(key.into(), value.clone());
        }
    }
    if code == ErrorCode::Forbidden {
        error
            .details
            .entry("check".into())
            .or_insert_with(|| JsonValue::String("identity".into()));
    }
    error
}

fn valid_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn runtime_leaf(runtime_id: &str) -> Option<&'static str> {
    match runtime_id {
        "openai.codex" => Some("codex"),
        _ => None,
    }
}

fn random_hex() -> Result<String, WeftonError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| {
        stage_error(
            ErrorCode::IntegrityFailure,
            "l1_instruction_file_temp_failed",
            "cannot generate temporary staging filename",
            "無法產生暫存 L1 檔案名稱",
        )
    })?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn validate_stage_inputs(file_name: &str, l1_text: &str) -> Result<(), WeftonError> {
    if !valid_file_name(file_name) {
        return Err(stage_error(
            ErrorCode::InvalidInput,
            "l1_instruction_file_invalid",
            "L1 instruction filename is invalid",
            "L1 指令檔名稱無效",
        ));
    }
    if l1_text.is_empty() || l1_text.len() > MAX_L1_BYTES || l1_text.as_bytes().contains(&0) {
        return Err(stage_error(
            ErrorCode::InvalidInput,
            "l1_bounds_exceeded",
            &format!("L1 instruction content must be 1..={MAX_L1_BYTES} bytes with no NUL"),
            &format!("L1 指令內容必須介於 1 至 {MAX_L1_BYTES} 位元組且不可含 NUL"),
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_existing_file_owner_linux(
    prepared: &dir::PreparedStagingDir,
    file_name: &str,
    expected: &wefton_state_ports::filesystem::EntryIdentity,
) -> Result<(), WeftonError> {
    use rustix::fs::{Mode, OFlags, fstat, openat};
    let parent_fd = prepared.leaf_dir_fd().ok_or_else(|| {
        stage_error(
            ErrorCode::Forbidden,
            "l1_instruction_file_invalid",
            "cannot inspect existing L1 instruction file",
            "無法檢查既有的 L1 指令檔",
        )
    })?;
    let fd = openat(
        parent_fd,
        file_name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| {
        stage_error(
            ErrorCode::Forbidden,
            "l1_instruction_file_invalid",
            "cannot inspect existing L1 instruction file",
            "無法檢查既有的 L1 指令檔",
        )
    })?;
    let stat = fstat(&fd).map_err(|_| {
        stage_error(
            ErrorCode::Forbidden,
            "l1_instruction_file_invalid",
            "cannot stat existing L1 instruction file",
            "無法取得既有 L1 指令檔狀態",
        )
    })?;
    if stat.st_uid != rustix::process::geteuid().as_raw()
        || (stat.st_mode & libc::S_IFMT) != libc::S_IFREG
        || stat.st_nlink != 1
        || stat.st_dev != expected.device
        || stat.st_ino != expected.inode
    {
        return Err(stage_error(
            ErrorCode::Forbidden,
            "l1_instruction_file_invalid",
            "existing L1 instruction file must be a private regular file",
            "既有的 L1 指令檔必須是一般私有檔案",
        ));
    }
    Ok(())
}

struct ExistingStagedFile {
    bytes: Vec<u8>,
    entry: Box<dyn OwnedEntry>,
}

fn read_existing_in_prepared(
    prepared: &dir::PreparedStagingDir,
    file_name: &str,
) -> Result<Option<ExistingStagedFile>, WeftonError> {
    prepared.check().map_err(|err| {
        boundary_error(
            &err,
            ErrorCode::Forbidden,
            "l1_staging_dir_invalid",
            "L1 staging directory boundary changed before reading existing file",
            "讀取既有檔案前 L1 暫存目錄邊界已變更",
        )
    })?;
    let boundary = prepared.boundary()?;
    let target_rel = prepared.target_relative(file_name);
    let existing_id = match boundary.stat(&target_rel) {
        Ok(None) => return Ok(None),
        Ok(Some(id)) if id.kind == EntryKind::File => id,
        _ => {
            return Err(stage_error(
                ErrorCode::Forbidden,
                "l1_instruction_file_invalid",
                "existing L1 instruction file must be a regular non-symlink file",
                "既有的 L1 指令檔必須是一般且非符號連結的檔案",
            ));
        }
    };
    #[cfg(target_os = "linux")]
    verify_existing_file_owner_linux(prepared, file_name, &existing_id)?;
    #[cfg(windows)]
    {
        let file = crate::fs_identity::open_no_follow(&prepared.leaf_path().join(file_name))
            .map_err(|_| recovery::conflict())?;
        let (id, links) = crate::fs_identity::identity_of(&file)?;
        if id != existing_id || links != 1 {
            return Err(recovery::conflict());
        }
        crate::fs_login_windows::verify_no_untrusted_writers(&file)?;
        prepared.check()?;
    }
    let data = boundary
        .read_bounded(&target_rel, MAX_EXISTING_BYTES + 1)
        .map_err(|_| {
            stage_error(
                ErrorCode::IntegrityFailure,
                "l1_instruction_file_read_failed",
                "cannot read existing L1 instruction file",
                "無法讀取既有的 L1 指令檔",
            )
        })?;
    if data.len() > MAX_EXISTING_BYTES {
        return Err(stage_error(
            ErrorCode::InvalidInput,
            "l1_instruction_file_too_large",
            &format!(
                "existing L1 instruction file exceeds {MAX_EXISTING_BYTES} bytes and will not be overwritten"
            ),
            &format!("既有的 L1 指令檔超過 {MAX_EXISTING_BYTES} 位元組上限，拒絕覆寫"),
        ));
    }
    let owned = boundary
        .acquire_owned(&target_rel, &existing_id, "l1_staging_existing")
        .map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "l1_instruction_file_invalid",
                "existing L1 instruction file changed during inspection",
                "檢查期間既有的 L1 指令檔已變更",
            )
        })?;
    Ok(Some(ExistingStagedFile {
        bytes: data,
        entry: owned,
    }))
}

fn write_atomic_in_prepared(
    prepared: &dir::PreparedStagingDir,
    file_name: &str,
    bytes: &[u8],
    existing: Option<Box<dyn OwnedEntry>>,
    before_rename: impl FnOnce(
        &wefton_state_ports::filesystem::EntryIdentity,
    ) -> Result<(), WeftonError>,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    prepared.check().map_err(|err| {
        boundary_error(
            &err,
            ErrorCode::Forbidden,
            "l1_staging_dir_invalid",
            "L1 staging directory boundary changed before write",
            "寫入前 L1 暫存目錄邊界已變更",
        )
    })?;
    let boundary = prepared.boundary()?;
    let target_rel = prepared.target_relative(file_name);
    let tmp_name = format!(".{file_name}.wefton-tmp-{}", random_hex()?);
    let tmp_rel = prepared.target_relative(&tmp_name);
    let mut tmp = boundary
        .create_file(&tmp_rel, bytes, 0o600)
        .map_err(|err| {
            if err.code == ErrorCode::Forbidden {
                boundary_error(
                    &err,
                    ErrorCode::Forbidden,
                    "l1_staging_dir_invalid",
                    "L1 staging directory boundary refused temporary file creation",
                    "L1 暫存目錄邊界拒絕建立暫存檔",
                )
            } else {
                boundary_error(
                    &err,
                    ErrorCode::IntegrityFailure,
                    "l1_instruction_file_write_failed",
                    "cannot create temporary L1 instruction file",
                    "無法建立暫存 L1 指令檔",
                )
            }
        })?;
    if tmp.sync().is_err() {
        let _ = tmp.remove();
        return Err(stage_error(
            ErrorCode::IntegrityFailure,
            "l1_instruction_file_write_failed",
            "cannot sync temporary L1 instruction file",
            "無法同步暫存 L1 指令檔",
        ));
    }
    if let Err(err) = before_rename(&tmp.identity()) {
        let _ = tmp.remove();
        return Err(err);
    }
    let rename_result = match existing {
        Some(mut existing_owned) => prepared
            .check()
            .and_then(|()| tmp.rename(existing_owned.as_mut())),
        None => boundary
            .new_rename_destination(&target_rel)
            .and_then(|mut dest| prepared.check().and_then(|()| tmp.rename(dest.as_mut()))),
    };
    if let Err(err) = rename_result {
        let _ = tmp.remove();
        return Err(if err.code == ErrorCode::Forbidden {
            boundary_error(
                &err,
                ErrorCode::Forbidden,
                "l1_staging_dir_invalid",
                "L1 staging directory boundary refused moving instruction file into place",
                "L1 暫存目錄邊界拒絕將暫存指令檔移至定位",
            )
        } else {
            boundary_error(
                &err,
                ErrorCode::IntegrityFailure,
                "l1_instruction_file_write_failed",
                "cannot move staged L1 instruction file into place",
                "無法將暫存 L1 指令檔移至定位",
            )
        });
    }
    if let Err(err) = prepared.check() {
        let _ = tmp.remove();
        return Err(boundary_error(
            &err,
            ErrorCode::Forbidden,
            "l1_staging_dir_invalid",
            "L1 staging directory boundary changed after write",
            "寫入後 L1 暫存目錄邊界已變更",
        ));
    }
    Ok(tmp)
}

/// Guard owning a staged L1 instruction file inside a per-seat isolated runtime state directory.
/// Calling `finish()` removes a newly created file or restores a saved pre-existing file verbatim.
/// Dropping without `finish()` performs best-effort cleanup.
pub struct StagedL1File {
    prepared: dir::PreparedStagingDir,
    file_name: String,
    target: PathBuf,
    staged_bytes: usize,
    staged_identity: wefton_state_ports::filesystem::EntryIdentity,
    recovery: recovery::Recovery,
    finished: bool,
}

impl StagedL1File {
    pub fn path(&self) -> &Path {
        &self.target
    }

    pub fn staged_bytes(&self) -> usize {
        self.staged_bytes
    }

    pub fn finish(mut self) -> Result<(), WeftonError> {
        self.cleanup_inner()
    }

    fn cleanup_inner(&mut self) -> Result<(), WeftonError> {
        if self.finished {
            return Ok(());
        }
        self.recovery
            .restore(&self.prepared, &self.file_name, Some(&self.staged_identity))?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for StagedL1File {
    fn drop(&mut self) {
        let _ = self.cleanup_inner();
    }
}

/// Stage a bounded L1 instruction file inside a held, pinned `PreparedStagingDir`
/// using the boundary's own file creation and rename operations.
fn stage_in_prepared(
    prepared: dir::PreparedStagingDir,
    file_name: &str,
    l1_text: &str,
) -> Result<StagedL1File, WeftonError> {
    validate_stage_inputs(file_name, l1_text)?;
    let _operation = prepared.boundary()?;
    prepared.check()?;
    // The private agent parent is outside the runtime home mounted in the guest.
    let parent = prepared
        .leaf_path()
        .parent()
        .ok_or_else(recovery::conflict)?;
    let recovery = recovery::Recovery::open(parent, file_name)?;
    stage_with_recovery(prepared, file_name, l1_text, recovery)
}

fn stage_with_recovery(
    prepared: dir::PreparedStagingDir,
    file_name: &str,
    l1_text: &str,
    recovery: recovery::Recovery,
) -> Result<StagedL1File, WeftonError> {
    recovery.restore(&prepared, file_name, None)?;
    let (previous, existing_owned) = match read_existing_in_prepared(&prepared, file_name)? {
        Some(existing) => (Some(existing.bytes), Some(existing.entry)),
        None => (None, None),
    };
    #[cfg(windows)]
    let mut saved = None;
    let staged_entry = write_atomic_in_prepared(
        &prepared,
        file_name,
        l1_text.as_bytes(),
        existing_owned,
        |id| {
            let record = recovery.save(id, l1_text.as_bytes(), previous.as_deref())?;
            #[cfg(windows)]
            {
                saved = Some((id.clone(), record));
            }
            #[cfg(not(windows))]
            drop(record);
            if let Some(bytes) = &previous
                && prepared
                    .boundary()?
                    .read_bounded(&prepared.target_relative(file_name), MAX_EXISTING_BYTES)?
                    != *bytes
            {
                return Err(recovery::conflict());
            }
            Ok(())
        },
    )?;
    #[cfg(windows)]
    if let Some((before, mut record)) = saved
        && before != staged_entry.identity()
    {
        recovery.refresh(
            record.as_mut(),
            &staged_entry.identity(),
            l1_text.as_bytes(),
            previous.as_deref(),
        )?;
    }
    let target = prepared.leaf_path().join(file_name);
    Ok(StagedL1File {
        prepared,
        file_name: file_name.to_string(),
        target,
        staged_bytes: l1_text.len(),
        staged_identity: staged_entry.identity(),
        recovery,
        finished: false,
    })
}

/// Stage a bounded L1 instruction file directly inside an already-verified private directory.
pub fn stage_in_dir(
    dir: &Path,
    file_name: &str,
    l1_text: &str,
) -> Result<StagedL1File, WeftonError> {
    validate_stage_inputs(file_name, l1_text)?;
    let prepared = dir::PreparedStagingDir::for_existing_dir(dir)?;
    let _operation = prepared.boundary()?;
    let recovery = recovery::Recovery::open(dir, file_name)?;
    stage_with_recovery(prepared, file_name, l1_text, recovery)
}

/// Cross-platform staging path enforcing the same membership, bound-root,
/// pinned `HostBoundary` directory walk, private-dir, and `.project` marker checks as Linux.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn stage_for_agent_portable(
    state: &dyn StatePorts,
    data_root: &Path,
    scope: &LaunchScope,
    runtime_id: &str,
    file_name: &str,
    l1_text: &str,
) -> Result<StagedL1File, WeftonError> {
    validate_stage_inputs(file_name, l1_text)?;
    let prepared = dir::prepare_portable_agent_dir(state, data_root, scope, runtime_id)?;
    stage_in_prepared(prepared, file_name, l1_text)
}

/// Stage a bounded L1 instruction file into the isolated per-seat runtime state directory
/// (`<data_dir>/agent-state/<agent_id>/<leaf>/<file_name>`). Never touches user repo files.
pub fn stage_for_agent(
    state: Arc<dyn StatePorts>,
    data_root: &Path,
    scope: &LaunchScope,
    runtime_id: &str,
    file_name: &str,
    l1_text: &str,
) -> Result<StagedL1File, WeftonError> {
    #[cfg(target_os = "linux")]
    {
        validate_stage_inputs(file_name, l1_text)?;
        let (canonical_root, _leaf) =
            dir::verify_agent_membership_and_root(state.as_ref(), data_root, scope, runtime_id)?;
        let owner = crate::agent_codex::AgentCodexOwner::new(state, canonical_root)?;
        let lease = owner.acquire(scope)?;
        let prepared = dir::PreparedStagingDir::for_existing_dir(lease.path())?;
        let staged = stage_in_prepared(prepared, file_name, l1_text)?;
        if let Err(err) = lease.revalidate(scope) {
            let _ = staged.finish();
            return Err(err);
        }
        Ok(staged)
    }

    #[cfg(not(target_os = "linux"))]
    {
        stage_for_agent_portable(
            state.as_ref(),
            data_root,
            scope,
            runtime_id,
            file_name,
            l1_text,
        )
    }
}

#[cfg(test)]
#[path = "l1_instruction_file_tests.rs"]
mod tests;
