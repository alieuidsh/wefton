use super::*;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use wefton_contracts::platform_policy_records::{IntegrityEvidence, LaunchVersionIdentity};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary};

const PENDING: &str = ".native-install-pending";
fn mismatch() -> WeftonError {
    native_refusal(
        ErrorCode::IntegrityFailure,
        "integrity_failed",
        "native payload no longer matches staged evidence",
    )
}

struct File {
    relative: PathBuf,
    identity: EntryIdentity,
    digest: [u8; 32],
}

// Archive integrity alone does not bind the extracted files. Retain both
// identity and contents at the end of staging, and recheck before publication.
pub(super) struct Payload {
    candidate: LaunchVersionIdentity,
    files: Vec<File>,
    marker: [u8; 32],
}

fn file_digest(fs: &dyn FilesystemBoundary, path: &Path) -> Result<[u8; 32], WeftonError> {
    let bytes = fs.read_bounded(path, 1_073_741_824)?;
    Ok(Sha256::digest(bytes).into())
}

impl Payload {
    pub(super) fn capture(
        staged: &StagedCandidate,
        candidate: &LaunchVersionIdentity,
    ) -> Result<Self, WeftonError> {
        let fs = staged._boundary.as_ref();
        let mut files = Vec::new();
        let IntegrityEvidence::PublishedVerified(evidence) = &candidate.integrity_evidence else {
            return Err(mismatch());
        };
        let mut marker = Sha256::new();
        let scope = &candidate.scope;
        for field in [
            &candidate.runtime_id,
            &candidate.selected_version,
            &evidence.evidence_ref,
            &scope.os,
            &scope.data_dir_identity,
            &scope.user_identity,
            scope.project_id.as_deref().unwrap_or(""),
        ] {
            marker.update((field.len() as u64).to_le_bytes());
            marker.update(field.as_bytes());
        }
        for name in std::iter::once(&candidate.artifact_identity).chain(&candidate.asset_identities)
        {
            let path = Path::new(name);
            let relative = relative_under_root(path, &staged.stage_path)?;
            if relative.as_os_str().is_empty()
                || relative
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
                || relative.starts_with(PENDING)
            {
                return Err(mismatch());
            }
            let source = relative_under_root(path, &staged.root)?;
            let identity = fs
                .stat(&source)?
                .filter(|id| id.kind == EntryKind::File)
                .ok_or_else(mismatch)?;
            let digest = file_digest(fs, &source)?;
            let label = relative.as_os_str().as_encoded_bytes();
            marker.update((label.len() as u64).to_le_bytes());
            marker.update(label);
            marker.update(digest);
            files.push(File {
                relative,
                identity,
                digest,
            });
        }
        Ok(Self {
            candidate: candidate.clone(),
            files,
            marker: marker.finalize().into(),
        })
    }
    fn check(
        &self,
        fs: &dyn FilesystemBoundary,
        root: &Path,
        same_files: bool,
    ) -> Result<(), WeftonError> {
        for file in &self.files {
            let path = root.join(&file.relative);
            let id = fs.stat(&path)?.ok_or_else(mismatch)?;
            if id.kind != EntryKind::File
                || (same_files && id != file.identity)
                || file_digest(fs, &path)? != file.digest
            {
                return Err(mismatch());
            }
        }
        Ok(())
    }
}

pub fn install_verified(
    state: &dyn wefton_state_ports::store::StatePorts,
    versions: &dyn crate::native_version::VersionStore,
    request: &crate::native_release::NativeStageRequest,
    staged: crate::native_release::StagedCandidate,
    candidate: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    verification: &wefton_environment_rules::img_channel::ImageVerification,
) -> Result<
    wefton_contracts::platform_policy_records::VersionSelectionResult,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::platform_policy_records::{
        VersionSelectionResult, VersionSelectionStatus,
    };
    if verification.status != wefton_environment_rules::img_channel::VerificationStatus::Pass {
        return Err(mismatch());
    }
    let prior = versions.selection(&request.runtime_id)?;
    if prior.scope != request.scope {
        return Err(mismatch());
    }
    let expected = match (&prior.status, &prior.version) {
        (VersionSelectionStatus::NoUsableVersion, None) => 0,
        (VersionSelectionStatus::SelectedVerified, Some(v))
            if v.runtime_id == request.runtime_id && v.scope == request.scope =>
        {
            v.active_generation
        }
        _ => {
            return Err(native_refusal(
                ErrorCode::Unsupported,
                "unconfirmed",
                "active generation is unconfirmed",
            ));
        }
    };
    let (installed, _tree) =
        move_verified_candidate(state, request, &staged, candidate, verification)?;
    // Record may already be durable, even when commit fails. Leave the
    // complete marked tree in place so its references remain usable.
    let pending = |mut error: WeftonError| {
        error.details.insert(
            "native_install_pending".into(),
            wefton_foundation::core_error::JsonValue::Bool(true),
        );
        error
    };
    versions.record(&installed).map_err(pending)?;
    let committed = versions
        .commit_active(&installed, expected)
        .map_err(pending)?;
    let marker = Path::new("runtimes")
        .join(&request.runtime_id)
        .join("versions")
        .join(&candidate.selected_version)
        .join(PENDING);
    remove_file_via_boundary(staged._boundary.as_ref(), &marker).map_err(|_| {
        native_refusal(
            ErrorCode::IoError,
            "native_install_cleanup_failed",
            "native version committed but its pending marker remains",
        )
    })?;
    Ok(VersionSelectionResult {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        status: VersionSelectionStatus::SelectedVerified,
        version: Some(committed),
    })
}

pub fn move_verified_candidate(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &NativeStageRequest,
    staged: &StagedCandidate,
    candidate: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    verification: &wefton_environment_rules::img_channel::ImageVerification,
) -> Result<
    (
        wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    ),
    wefton_foundation::core_error::WeftonError,
> {
    if request.runtime_id != staged.runtime_id
        || request.operation_id != staged.operation_id
        || request.runtime_id != candidate.runtime_id
    {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    let verified = matches!(
        &candidate.integrity_evidence,
        IntegrityEvidence::PublishedVerified(evidence) if evidence.result && evidence.algorithm == "sha256"
    );
    if !verified {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "integrity_failed",
            "native artifact integrity check failed",
        ));
    }
    if verification.status != wefton_environment_rules::img_channel::VerificationStatus::Pass {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "integrity_failed",
            "native artifact integrity check failed",
        ));
    }
    if !valid_staging_segment(&request.runtime_id)
        || !valid_staging_segment(&candidate.selected_version)
    {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    let owned = owned_runtimes_root(state)?;
    if staged.root != owned.path {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    let source = std::path::PathBuf::from(&candidate.artifact_identity);
    if !path_within_root(&source, &staged.stage_path) {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staged executable is outside the staging folder",
        ));
    }
    let install_dir = owned
        .path
        .join("runtimes")
        .join(&request.runtime_id)
        .join("versions")
        .join(&candidate.selected_version);
    if !path_within_root(&install_dir, &owned.path) {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    let boundary = staged._boundary.as_ref();
    let relative = relative_under_root(&install_dir, &owned.path)?;
    let payload = staged.payload.as_ref().ok_or_else(mismatch)?;
    let original = &payload.candidate;
    if original.artifact_identity != candidate.artifact_identity
        || original.asset_identities != candidate.asset_identities
        || original.canonical_executable_identity != candidate.canonical_executable_identity
        || original.integrity_evidence != candidate.integrity_evidence
        || original.scope != candidate.scope
        || request.scope != candidate.scope
        || original.selected_version != candidate.selected_version
        || original.install_id != candidate.install_id
    {
        return Err(mismatch());
    }
    let stage = relative_under_root(&staged.stage_path, &owned.path)?;
    payload.check(boundary, &stage, true)?;
    let mut installed = candidate.clone();
    let mut names = payload.files.iter().map(|file| {
        install_dir
            .join(&file.relative)
            .to_string_lossy()
            .into_owned()
    });
    installed.artifact_identity = names.next().ok_or_else(mismatch)?;
    installed.canonical_executable_identity = installed.artifact_identity.clone();
    installed.asset_identities = names.collect();

    ensure_dir_all_via_boundary(boundary, relative.parent().ok_or_else(mismatch)?)?;
    if let Some(id) = boundary.stat(&relative)? {
        // Recover only an interrupted publication of this exact payload.
        // A completed version, unknown destination or changed file is never
        // removed or replaced.
        if id.kind != EntryKind::Directory
            || boundary
                .read_bounded(&relative.join(PENDING), 32)
                .ok()
                .as_deref()
                != Some(&payload.marker)
        {
            return Err(native_refusal(
                ErrorCode::Conflict,
                "native_version_exists",
                "native version is already installed",
            ));
        }
        let tree = boundary.acquire_owned(&relative, &id, INSTALL_OWNERSHIP_REF)?;
        payload.check(boundary, &relative, false)?;
        return Ok((installed, tree));
    }
    let id = wefton_foundation::core_ids::new_id("payload")?;
    let temp = stage.join(wefton_foundation::core_ids::opaque_id_text(&id));
    let mut tree = boundary.create_directory(&temp)?;
    for file in &payload.files {
        let mut entry = boundary.acquire_owned(
            &stage.join(&file.relative),
            &file.identity,
            INSTALL_OWNERSHIP_REF,
        )?;
        let dest = temp.join(&file.relative);
        ensure_dir_all_via_boundary(boundary, dest.parent().ok_or_else(mismatch)?)?;
        let mut slot = boundary.new_rename_destination(&dest)?;
        entry.rename(slot.as_mut())?;
    }
    payload.check(boundary, &temp, true)?;
    boundary
        .create_file(&temp.join(PENDING), &payload.marker, 0o600)?
        .sync()?;
    let mut slot = boundary.new_rename_destination(&relative)?;
    tree.rename(slot.as_mut())?;
    Ok((installed, tree))
}
