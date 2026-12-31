//! Helpers for aborting a started prepared-Muse child when lifecycle tree
//! registration is refused.

#[cfg(any(windows, test))]
use wefton_contracts::platform_records::PlatformDeadline;
#[cfg(any(windows, test))]
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
};
#[cfg(any(windows, test))]
use wefton_foundation::core_error::{JsonValue, WeftonError};

#[cfg(any(windows, test))]
pub(crate) fn abort_close_request(
    tree: &ProcessTreeIdentity,
    deadline: &PlatformDeadline,
) -> TreeCloseRequest {
    TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: format!("abort-reg:{}", tree.request_id),
        scope: tree.scope.clone(),
        reason_code: "lifecycle_registration_failed".into(),
        tree: tree.clone(),
        mode: TreeCloseMode::Cancel,
        reason: "lifecycle_registration_failed".into(),
        deadline: deadline.clone(),
        cancel_ref: format!("abort-reg:{}", tree.tree_id),
    }
}

/// Checks whether a registration-abort close confirmed the child dead.
///
/// Returns `true` only for `VerifiedDead` / `AlreadyGone`. On any unconfirmed
/// status or error, records `lifecycle_abort_close_unconfirmed` on `error` and
/// returns `false` so the caller retains the live process handle.
#[cfg(any(windows, test))]
pub(crate) fn record_abort_close_outcome(
    error: &mut WeftonError,
    close_res: &Result<TreeCloseResult, WeftonError>,
) -> bool {
    let confirmed = matches!(
        close_res,
        Ok(r) if matches!(
            r.status,
            TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
        )
    );
    if !confirmed {
        let detail = match close_res {
            Ok(r) => format!("{:?}", r.status),
            Err(e) => e.message.clone(),
        };
        error.details.insert(
            "lifecycle_abort_close_unconfirmed".into(),
            JsonValue::String(detail),
        );
    }
    confirmed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::UNIX_EPOCH;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
    use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
    use wefton_foundation::core_error::ErrorCode;

    fn sample_scope() -> PlatformScope {
        PlatformScope {
            os: "windows".into(),
            user_identity: "u".into(),
            data_dir_identity: "d".into(),
            project_id: Some("proj".into()),
        }
    }

    fn sample_result(status: TreeCloseStatus) -> TreeCloseResult {
        TreeCloseResult {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "abort-reg:req-1".into(),
            scope: sample_scope(),
            reason_code: "lifecycle_registration_failed".into(),
            status,
            tree_id: "tree-1".into(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        }
    }

    fn sample_error() -> WeftonError {
        WeftonError {
            code: ErrorCode::Conflict,
            message: "registration failed".into(),
            details: BTreeMap::new(),
        }
    }

    #[test]
    fn abort_close_request_and_confirmation_behave_conservatively() {
        let tree = ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: sample_scope(),
            reason_code: "spawn".into(),
            tree_id: "tree-1".into(),
            work_identity_ref: "work:1".into(),
            owner_epoch: 1,
            boot_identity: "boot-1".into(),
            root_pid: 42,
            root_start_identity: "start-42".into(),
            supervision_ref: "job:42".into(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "job-ev".into(),
            lifecycle_claim_ref: "claim-1".into(),
            backend_invocation_id: "inv-1".into(),
            launch_version_ref: "ver-1".into(),
            created_at: UNIX_EPOCH,
            last_verified_at: UNIX_EPOCH,
        };
        let deadline = PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "spawn".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        };
        let req = abort_close_request(&tree, &deadline);
        assert_eq!(req.mode, TreeCloseMode::Cancel);
        assert_eq!(req.request_id, "abort-reg:req-1");
        assert_eq!(req.cancel_ref, "abort-reg:tree-1");

        for ok_status in [TreeCloseStatus::VerifiedDead, TreeCloseStatus::AlreadyGone] {
            let mut err = sample_error();
            assert!(record_abort_close_outcome(
                &mut err,
                &Ok(sample_result(ok_status))
            ));
            assert!(
                !err.details
                    .contains_key("lifecycle_abort_close_unconfirmed")
            );
        }

        for bad_status in [
            TreeCloseStatus::CleanupUnconfirmed,
            TreeCloseStatus::Refused,
        ] {
            let mut err = sample_error();
            assert!(!record_abort_close_outcome(
                &mut err,
                &Ok(sample_result(bad_status))
            ));
            assert!(
                err.details
                    .contains_key("lifecycle_abort_close_unconfirmed")
            );
        }

        let mut err = sample_error();
        let io_err = WeftonError {
            code: ErrorCode::IoError,
            message: "job close failed".into(),
            details: BTreeMap::new(),
        };
        assert!(!record_abort_close_outcome(&mut err, &Err(io_err)));
        assert_eq!(
            err.details.get("lifecycle_abort_close_unconfirmed"),
            Some(&JsonValue::String("job close failed".into()))
        );
    }
}
