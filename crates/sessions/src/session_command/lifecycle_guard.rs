use super::refuse;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::platform_tree_records::{
    LifecycleClaim, LifecycleClaimStatus, ProcessTreeIdentity, TreeRegistrationStatus, WorkIdentity,
};
use wefton_contracts::turn_contract::{CleanupStatus, CloseResult};
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_feature_ports::sessions::SessionHostOutcome;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(crate) struct LifecycleSessionGuard {
    lifecycle: Arc<dyn LifecycleService>,
    claim: LifecycleClaim,
    registered_tree: Arc<Mutex<Option<ProcessTreeIdentity>>>,
    claim_released: Arc<AtomicBool>,
    keep_tree: Arc<AtomicBool>,
}

impl LifecycleSessionGuard {
    pub(crate) fn acquire(
        lifecycle: Arc<dyn LifecycleService>,
        work: &WorkIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<Self, WeftonError> {
        let resource_identity = format!("session:{}:{}", work.project_id, work.agent_id);
        let expected_fencing_revision =
            lifecycle.current_claim_epoch(&work.scope, &resource_identity)?;
        let owner_epoch = work.owner_epoch.max(1);
        let request = LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: work.attempt_id.clone(),
            scope: work.scope.clone(),
            reason_code: "session_run".into(),
            operation_id: deadline.operation_id.clone(),
            requester_identity: work.agent_id.clone(),
            deadline: deadline.clone(),
            data_dir_identity: work.scope.data_dir_identity.clone(),
            owner_identity: work.agent_id.clone(),
            owner_epoch,
            expected_fencing_revision,
            resource_identity,
        };
        let result = lifecycle.acquire_claim(&request)?;
        match (result.status, result.claim) {
            (LifecycleClaimStatus::Acquired, Some(claim)) => Ok(Self {
                lifecycle,
                claim,
                registered_tree: Arc::new(Mutex::new(None)),
                claim_released: Arc::new(AtomicBool::new(false)),
                keep_tree: Arc::new(AtomicBool::new(false)),
            }),
            (LifecycleClaimStatus::Busy, _) => {
                Err(refuse(ErrorCode::Conflict, "lifecycle_claim_busy"))
            }
            (LifecycleClaimStatus::Stale, _) => {
                Err(refuse(ErrorCode::Conflict, "lifecycle_claim_stale"))
            }
            _ => Err(refuse(ErrorCode::Conflict, "lifecycle_claim_unconfirmed")),
        }
    }

    pub(crate) fn register_tree(
        &self,
        started_tree: &ProcessTreeIdentity,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        if started_tree.scope != self.claim.scope {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "lifecycle_tree_scope_mismatch",
            ));
        }
        let mut tree = started_tree.clone();
        tree.lifecycle_claim_ref = self.claim.claim_ref.clone();
        tree.owner_epoch = self.claim.owner_epoch;
        let reg = self.lifecycle.register_tree(&tree)?;
        if reg.status != TreeRegistrationStatus::Registered {
            return Err(refuse(
                ErrorCode::Conflict,
                "lifecycle_tree_registration_unconfirmed",
            ));
        }
        let mut slot = self.registered_tree.lock().map_err(|_| {
            refuse(
                ErrorCode::IntegrityFailure,
                "lifecycle_registration_slot_poisoned",
            )
        })?;
        *slot = Some(tree.clone());
        Ok(tree)
    }

    /// Keep the registered tree row for `session stop` instead of
    /// finishing. The claim stays with it: a release is refused while trees
    /// live, so keeping the row without the claim is impossible. Later
    /// `finish` calls and `drop` honor the keep.
    pub(crate) fn keep(&self) {
        self.keep_tree.store(true, Ordering::SeqCst);
    }

    /// End-of-turn settlement: finish only after a verified close. A once
    /// turn without one keeps the row for stop and reports the cleanup
    /// failure on the outcome. A kept (non-once) session still finishes:
    /// its follow-up turn must re-acquire the claim, which a kept row
    /// would refuse as busy.
    pub(crate) fn settle_after_turn(
        &self,
        once: bool,
        closed: Option<&CloseResult>,
        outcome: &mut Result<SessionHostOutcome, WeftonError>,
    ) {
        let verified =
            closed.is_some_and(|closed| closed.cleanup == CleanupStatus::VerifiedStopped);
        if !once || verified {
            let finish = self.finish();
            if let Err(clean_err) = finish {
                match outcome {
                    Ok(_) => *outcome = Err(clean_err),
                    Err(turn_err) => {
                        turn_err.details.insert(
                            "lifecycle_cleanup_error".into(),
                            JsonValue::String(clean_err.message),
                        );
                    }
                }
            }
            return;
        }
        self.keep();
        if outcome.is_ok() {
            *outcome = Err(refuse(ErrorCode::Conflict, "session_cleanup_unconfirmed"));
        } else if let Err(turn_err) = outcome {
            turn_err.details.insert(
                "lifecycle_row_kept".into(),
                JsonValue::String("session_stop_required".into()),
            );
        }
    }

    pub(crate) fn finish(&self) -> Result<(), WeftonError> {
        if self.keep_tree.load(Ordering::SeqCst) {
            return Ok(());
        }
        if self.claim_released.load(Ordering::SeqCst) {
            return Ok(());
        }
        let tree = self
            .registered_tree
            .lock()
            .map_err(|_| {
                refuse(
                    ErrorCode::IntegrityFailure,
                    "lifecycle_registration_slot_poisoned",
                )
            })?
            .clone();
        if let Some(tree) = tree {
            let _ = self.lifecycle.deregister_tree(&tree)?;
            if let Ok(mut slot) = self.registered_tree.lock() {
                *slot = None;
            }
        }
        let release = LifecycleClaimReleaseRequest {
            interface_revision: self.claim.interface_revision.clone(),
            schema_version: self.claim.schema_version,
            request_id: format!("release:{}", self.claim.request_id),
            scope: self.claim.scope.clone(),
            reason_code: "session_complete".into(),
            operation_id: format!("release:{}", self.claim.claim_ref),
            requester_identity: self.claim.owner_identity.clone(),
            deadline: PlatformDeadline {
                operation_id: format!("release:{}", self.claim.claim_ref),
                phase: "release".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: self.claim.data_dir_identity.clone(),
            owner_identity: self.claim.owner_identity.clone(),
            owner_epoch: self.claim.owner_epoch,
            fencing_revision: self.claim.fencing_revision,
            resource_identity: self.claim.resource_identity.clone(),
            claim_ref: self.claim.claim_ref.clone(),
        };
        let rel = self.lifecycle.release_claim(&release)?;
        if rel.status != LifecycleClaimStatus::Released {
            return Err(refuse(
                ErrorCode::Conflict,
                "lifecycle_claim_release_unconfirmed",
            ));
        }
        self.claim_released.store(true, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for LifecycleSessionGuard {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[allow(dead_code)]
pub(crate) fn fixture_guard(
    work: &WorkIdentity,
    deadline: &PlatformDeadline,
) -> Result<Arc<LifecycleSessionGuard>, WeftonError> {
    struct FixtureLifecycle;
    impl LifecycleService for FixtureLifecycle {
        fn current_claim_epoch(
            &self,
            _: &wefton_contracts::platform_records::PlatformScope,
            _: &str,
        ) -> Result<u64, WeftonError> {
            Ok(0)
        }
        fn register_tree(
            &self,
            t: &ProcessTreeIdentity,
        ) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError>
        {
            if t.lifecycle_claim_ref.is_empty()
                || t.boot_identity.is_empty()
                || t.root_pid == 0
                || t.owner_epoch == 0
            {
                return Err(refuse(
                    ErrorCode::InvalidInput,
                    "lifecycle_tree_identity_invalid",
                ));
            }
            Ok(
                wefton_contracts::platform_tree_records::TreeRegistrationResult {
                    interface_revision: t.interface_revision.clone(),
                    schema_version: t.schema_version,
                    request_id: t.request_id.clone(),
                    scope: t.scope.clone(),
                    reason_code: t.reason_code.clone(),
                    status: TreeRegistrationStatus::Registered,
                    tree: Some(t.clone()),
                },
            )
        }
        fn deregister_tree(&self, _: &ProcessTreeIdentity) -> Result<bool, WeftonError> {
            Ok(true)
        }
        fn acquire_claim(
            &self,
            req: &LifecycleClaimAcquireRequest,
        ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError>
        {
            Ok(
                wefton_contracts::platform_tree_records::LifecycleClaimResult {
                    interface_revision: req.interface_revision.clone(),
                    schema_version: req.schema_version,
                    request_id: req.request_id.clone(),
                    scope: req.scope.clone(),
                    reason_code: req.reason_code.clone(),
                    status: LifecycleClaimStatus::Acquired,
                    claim: Some(LifecycleClaim {
                        interface_revision: req.interface_revision.clone(),
                        schema_version: req.schema_version,
                        request_id: req.request_id.clone(),
                        scope: req.scope.clone(),
                        reason_code: req.reason_code.clone(),
                        data_dir_identity: req.data_dir_identity.clone(),
                        owner_identity: req.owner_identity.clone(),
                        owner_epoch: req.owner_epoch,
                        fencing_revision: req.expected_fencing_revision + 1,
                        resource_identity: req.resource_identity.clone(),
                        claim_ref: format!("fixture-muse-{}", req.expected_fencing_revision + 1),
                    }),
                },
            )
        }
        fn release_claim(
            &self,
            req: &LifecycleClaimReleaseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError>
        {
            Ok(
                wefton_contracts::platform_tree_records::LifecycleClaimResult {
                    interface_revision: req.interface_revision.clone(),
                    schema_version: req.schema_version,
                    request_id: req.request_id.clone(),
                    scope: req.scope.clone(),
                    reason_code: req.reason_code.clone(),
                    status: LifecycleClaimStatus::Released,
                    claim: None,
                },
            )
        }
        fn liveness(
            &self,
            _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            Err(refuse(ErrorCode::Unsupported, "fixture_unused"))
        }
        fn close(
            &self,
            _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            Err(refuse(ErrorCode::Unsupported, "fixture_unused"))
        }
    }
    Ok(Arc::new(LifecycleSessionGuard::acquire(
        Arc::new(FixtureLifecycle),
        work,
        deadline,
    )?))
}
