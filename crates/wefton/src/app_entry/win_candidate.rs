#[path = "win_candidate/plan.rs"]
mod plan;
pub use plan::{CollectorPaths, CollectorPlan};
#[path = "win_candidate/quarantine.rs"]
mod quarantine;
pub use quarantine::QuarantinedBundle;
#[path = "win_candidate/seal.rs"]
mod seal;
pub use seal::{CandidateSeal, VerifiedImport};
#[cfg(windows)]
pub(crate) use seal::{direct_ref_probe, matches_direct_ref};
#[path = "win_candidate/transaction.rs"]
mod transaction;
pub use transaction::{CandidateTransaction, ClosedWriterClone, CollectionBinding};
#[cfg(windows)]
pub use transaction::{
    NativeCandidateCleanup, NativeCandidateScope, NativeGitClosure, NativeGitImage,
    WriterCleanupScope,
};

#[path = "win_candidate/index.rs"]
mod index;
pub use index::rebuild_candidate_index;

#[path = "win_candidate/admin.rs"]
mod admin;
pub use admin::{ObjectInventory, prepare_candidate_admin};

#[path = "win_candidate/pack.rs"]
mod pack;
pub use pack::{candidate_pack_for_import, check_candidate_pack_budget};

#[path = "win_candidate/strict_import.rs"]
mod strict_import;
pub use strict_import::{MAX_IMPORT_TREE_BYTES, StrictImportPlan};

#[cfg(windows)]
#[path = "win_candidate/native_capture.rs"]
mod native_capture;
#[cfg(windows)]
pub use native_capture::{
    CollectorStep, GitCollectorJob, capture_candidate_step, capture_candidate_step_with_diagnostic,
    checked_git_dos_path,
};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const MAX_BUNDLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy)]
pub struct CandidateRequest<'a> {
    pub project_id: &'a str,
    pub agent_id: &'a str,
    pub task_id: &'a str,
    pub report_revision: u64,
    pub assigned_branch: &'a str,
    pub expected_base: &'a str,
    pub nominated_tip: &'a str,
}

impl CandidateRequest<'_> {
    pub fn candidate_ref(&self) -> Result<String, WeftonError> {
        self.validate()?;
        Ok(format!(
            "refs/wefton/candidates/{}/{}/r{}",
            self.project_id, self.task_id, self.report_revision
        ))
    }

    fn validate(&self) -> Result<(), WeftonError> {
        if ![self.project_id, self.agent_id, self.task_id]
            .into_iter()
            .all(valid_component)
            || self.report_revision == 0
            || self.assigned_branch.len() > 200
            || self.assigned_branch.starts_with('-')
            || !self.assigned_branch.split('/').all(valid_component)
            || !valid_oid(self.expected_base)
            || !valid_oid(self.nominated_tip)
            || self.expected_base == self.nominated_tip
        {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "win_candidate_request_invalid",
            ));
        }
        Ok(())
    }
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && !value.ends_with('.')
        && !value.ends_with(".lock")
        && !value.contains("..")
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
}

fn valid_oid(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        && value.bytes().any(|byte| byte != b'0')
}

pub fn require_clean_candidate_status(status: &[u8]) -> Result<(), WeftonError> {
    if status.is_empty() {
        Ok(())
    } else {
        Err(refuse(
            ErrorCode::IntegrityFailure,
            "win_candidate_dirty_worktree",
        ))
    }
}

pub fn verify_export_envelope(
    request: &CandidateRequest<'_>,
    bundle: &[u8],
) -> Result<(), WeftonError> {
    request.validate()?;
    let fail = || {
        refuse(
            ErrorCode::IntegrityFailure,
            "win_candidate_bundle_envelope_invalid",
        )
    };
    if bundle.len() > MAX_BUNDLE_BYTES {
        return Err(fail());
    }
    let header_end = bundle[..bundle.len().min(MAX_HEADER_BYTES)]
        .windows(2)
        .position(|pair| pair == b"\n\n")
        .ok_or_else(fail)?;
    let mut lines = bundle[..header_end].split(|byte| *byte == b'\n');
    if lines.next() != Some(b"# v2 git bundle".as_slice()) {
        return Err(fail());
    }
    let prerequisite = lines.next().ok_or_else(fail)?;
    let base_prefix = format!("-{} ", request.expected_base);
    let comment = prerequisite
        .strip_prefix(base_prefix.as_bytes())
        .ok_or_else(fail)?;
    if comment.iter().any(|byte| *byte == 0 || *byte == b'\r') {
        return Err(fail());
    }
    let expected_ref = format!(
        "{} refs/heads/{}",
        request.nominated_tip, request.assigned_branch
    );
    if lines.next() != Some(expected_ref.as_bytes())
        || lines.next().is_some()
        || !bundle[header_end + 2..].starts_with(b"PACK")
    {
        return Err(fail());
    }
    Ok(())
}

#[derive(Debug)]
pub struct WinCandidateEvidence {
    project_id: String,
    agent_id: String,
    task_id: String,
    report_revision: u64,
    base: String,
    tip: String,
    reference: String,
    binding: CollectionBinding,
}

impl WinCandidateEvidence {
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }
    pub fn task_id(&self) -> &str {
        &self.task_id
    }
    pub fn report_revision(&self) -> u64 {
        self.report_revision
    }
    pub fn base(&self) -> &str {
        &self.base
    }
    pub fn tip(&self) -> &str {
        &self.tip
    }
    pub fn reference(&self) -> &str {
        &self.reference
    }
    pub fn binding(&self) -> &CollectionBinding {
        &self.binding
    }
}

pub struct WinCandidateCollector;

#[cfg(not(windows))]
impl WinCandidateCollector {
    pub fn collect(request: &CandidateRequest<'_>) -> Result<WinCandidateEvidence, WeftonError> {
        request.validate()?;
        Err(refuse(
            ErrorCode::Unsupported,
            "win_candidate_native_owner_unavailable",
        ))
    }
}

fn refuse(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Windows candidate intake refused".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> CandidateRequest<'static> {
        CandidateRequest {
            project_id: "p1",
            agent_id: "agent_0123",
            task_id: "task_4321",
            report_revision: 9,
            assigned_branch: "worker/p1",
            expected_base: "1111111111111111111111111111111111111111",
            nominated_tip: "2222222222222222222222222222222222222222",
        }
    }

    fn bundle(request: &CandidateRequest<'_>, tail: &[u8]) -> Vec<u8> {
        let mut bytes = format!(
            "# v2 git bundle\n-{} reviewed base\n{} refs/heads/{}\n\n",
            request.expected_base, request.nominated_tip, request.assigned_branch
        )
        .into_bytes();
        bytes.extend(tail);
        bytes
    }

    #[test]
    fn revision_ref_is_scoped_and_rejects_ref_injection() {
        let mut request = request();
        assert_eq!(
            request.candidate_ref().unwrap(),
            "refs/wefton/candidates/p1/task_4321/r9"
        );
        request.report_revision += 1;
        assert_eq!(
            request.candidate_ref().unwrap(),
            "refs/wefton/candidates/p1/task_4321/r10"
        );
        for branch in [
            "worker/../main",
            "worker/.lock",
            "worker/extra.lock",
            "worker//main",
            "worker@{0}",
        ] {
            assert!(
                CandidateRequest {
                    assigned_branch: branch,
                    ..request
                }
                .candidate_ref()
                .is_err()
            );
        }
        request.task_id = "../main";
        assert!(request.candidate_ref().is_err());
    }

    #[test]
    fn export_envelope_requires_exact_line_set_and_byte_cap() {
        let request = request();
        let binary = bundle(&request, b"PACK\x00\xff");
        assert!(verify_export_envelope(&request, &binary).is_ok());
        for altered in [
            bundle(
                &CandidateRequest {
                    assigned_branch: "foreign",
                    ..request
                },
                b"PACK",
            ),
            bundle(
                &CandidateRequest {
                    expected_base: request.nominated_tip,
                    ..request
                },
                b"PACK",
            ),
            bundle(&request, b"not a pack"),
            format!(
                "# v2 git bundle\n-{} base\n{} refs/heads/worker/p1\n{} refs/heads/extra\n\nPACK",
                request.expected_base, request.nominated_tip, request.nominated_tip
            )
            .into_bytes(),
        ] {
            assert!(verify_export_envelope(&request, &altered).is_err());
        }
        let mut oversized = binary;
        oversized.resize(MAX_BUNDLE_BYTES + 1, 0);
        assert!(verify_export_envelope(&request, &oversized).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn validated_input_cannot_mint_evidence_without_native_owner() {
        assert_eq!(
            WinCandidateCollector::collect(&request())
                .unwrap_err()
                .details["reason"],
            JsonValue::String("win_candidate_native_owner_unavailable".into())
        );
    }
}
