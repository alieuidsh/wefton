use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::HeldValueRegistry;
use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};
use wefton_state_ports::store::{AuditObligation, AuditedChange, StatePorts};

pub(crate) struct RunUseBatchContext<'a> {
    pub state: &'a dyn StatePorts,
    pub identity: &'a WorkIdentity,
    pub scope_id: &'a str,
    pub captured_group_id: &'a str,
    pub obligations: &'a [AuditObligation],
    pub barrier: &'a Path,
    pub project_id: &'a str,
    pub held: &'a HeldValueRegistry,
    pub budget: &'a mut AuditRelayBudget,
    pub elapsed: &'a dyn Fn() -> Duration,
}

#[derive(Debug)]
pub(crate) struct RunUseBatchError {
    pub error: WeftonError,
    pub committed_changes: Option<Vec<AuditedChange>>,
}

fn refusal(
    code: ErrorCode,
    message: &str,
    details: BTreeMap<String, JsonValue>,
    held: &HeldValueRegistry,
) -> RunUseBatchError {
    RunUseBatchError {
        error: wefton_error(code, message, &details, held),
        committed_changes: None,
    }
}

/// The launch fence for a run lease the grant already wrote in its own
/// transaction: this batch only checks the work claim and files the audit
/// obligations, so concurrent grants never collide on the lease record here.
pub(crate) fn commit_run_use_batch(
    context: &mut RunUseBatchContext<'_>,
    group_id: &str,
    extra_changes: &[AuditedChange],
) -> Result<(), RunUseBatchError> {
    commit_with_relay(context, group_id, extra_changes, relay_audit_obligations)
}

fn commit_with_relay(
    context: &mut RunUseBatchContext<'_>,
    group_id: &str,
    extra_changes: &[AuditedChange],
    relay: impl FnOnce(
        &dyn StatePorts,
        &Path,
        Option<&str>,
        &HeldValueRegistry,
        &mut AuditRelayBudget,
        &dyn Fn() -> Duration,
    ) -> Result<(), WeftonError>,
) -> Result<(), RunUseBatchError> {
    if group_id != context.captured_group_id {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "launch lease handoff is invalid",
            BTreeMap::new(),
            context.held,
        ));
    }
    if context.obligations.is_empty() {
        return Err(refusal(
            ErrorCode::Unsupported,
            "launch audit fence is unavailable",
            BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("audit_fence_unavailable".into()),
                ),
                ("committed".into(), JsonValue::Bool(false)),
                ("keys".into(), JsonValue::Array(vec![])),
            ]),
            context.held,
        ));
    }
    let mut changes = vec![AuditedChange::Fence {
        scope_collection: "recovery-work-scope".into(),
        scope_id: context.scope_id.into(),
        claim_collection: "recovery-dispatch-claims".into(),
        identity: context.identity.clone(),
    }];
    changes.extend_from_slice(extra_changes);
    let store = context
        .state
        .project_store(context.project_id)
        .map_err(|error| RunUseBatchError {
            error,
            committed_changes: None,
        })?;
    store
        .commit_audited(&changes, context.obligations)
        .map_err(|error| RunUseBatchError {
            error,
            committed_changes: None,
        })?;
    if relay(
        context.state,
        context.barrier,
        Some(context.project_id),
        context.held,
        context.budget,
        context.elapsed,
    )
    .is_err()
    {
        let keys = context
            .obligations
            .iter()
            .map(|obligation| JsonValue::String(obligation.key.clone()))
            .collect();
        let mut error = refusal(
            ErrorCode::IoError,
            "launch audit is pending",
            BTreeMap::from([
                ("reason".into(), JsonValue::String("audit_pending".into())),
                ("committed".into(), JsonValue::Bool(true)),
                ("keys".into(), JsonValue::Array(keys)),
            ]),
            context.held,
        );
        error.committed_changes = Some(changes);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wefton_foundation::redact::held_value_registry;
    use wefton_state_ports::store::{
        AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StorePort, StoredRecord,
        VersionedPatch,
    };

    #[derive(Default)]
    struct Fake {
        batches: Mutex<Vec<(Vec<AuditedChange>, Vec<AuditObligation>)>>,
        fail: bool,
    }
    impl StorePort for Fake {
        fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn list(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn insert(
            &self,
            _: &str,
            _: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            unreachable!()
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            unreachable!()
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            unreachable!()
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            unreachable!()
        }
        fn acquire_file_lock(
            &self,
            _: &Path,
            _: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            unreachable!()
        }
        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.batches
                .lock()
                .unwrap()
                .push((changes.to_vec(), obligations.to_vec()));
            if self.fail {
                Err(conflict())
            } else {
                Ok(DurableCommit { value: () })
            }
        }
    }
    impl StatePorts for Fake {
        fn store(&self) -> &dyn StorePort {
            self
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unreachable!()
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }
        fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
            assert_eq!(project_id, "p");
            Ok(self)
        }
    }
    fn conflict() -> WeftonError {
        WeftonError {
            code: ErrorCode::Conflict,
            message: "cas".into(),
            details: BTreeMap::new(),
        }
    }
    fn identity() -> WorkIdentity {
        WorkIdentity {
            interface_revision: "v".into(),
            schema_version: 1,
            request_id: "r".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "u".into(),
                data_dir_identity: "d".into(),
                project_id: Some("p".into()),
            },
            reason_code: "r".into(),
            project_id: "p".into(),
            agent_id: "a".into(),
            run_id: "r".into(),
            session_id: "s".into(),
            turn_id: None,
            attempt_id: "t".into(),
            request_message_ids: vec![],
            task_ids: vec![],
            runtime_id: "rt".into(),
            mode: "m".into(),
            context_identity_ref: "c".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        }
    }
    #[test]
    fn batch_and_failure_paths() {
        let held = held_value_registry();
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "actor",
            "action",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Null,
            &held,
        )
        .unwrap();
        let obligations = vec![AuditObligation {
            key: "key".into(),
            after_seq: 7,
            event,
        }];
        let id = identity();
        let fake = Fake::default();
        let mut budget = AuditRelayBudget {
            max_clear_attempts: 1,
            max_rows: 1,
            max_steps: 1,
            max_elapsed: Duration::from_secs(1),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let mut ctx = RunUseBatchContext {
            state: &fake,
            identity: &id,
            scope_id: "p/a/r",
            captured_group_id: "rt--install",
            obligations: &obligations,
            barrier: Path::new("/barrier"),
            project_id: "p",
            held: &held,
            budget: &mut budget,
            elapsed: &|| Duration::ZERO,
        };
        let extra = AuditedChange::Delete {
            collection: "extra".into(),
            id: "x".into(),
            version: 3,
        };
        let success = |_: &dyn StatePorts,
                       _: &Path,
                       _: Option<&str>,
                       _: &HeldValueRegistry,
                       _: &mut AuditRelayBudget,
                       _: &dyn Fn() -> Duration| Ok(());
        assert_eq!(
            commit_with_relay(&mut ctx, "wrong", &[], success)
                .unwrap_err()
                .error
                .code,
            ErrorCode::InvalidInput
        );
        let err10 = commit_with_relay(&mut ctx, "wrong", &[], success).unwrap_err();
        assert_eq!(err10.error.message, "launch lease handoff is invalid");
        assert!(err10.error.details.is_empty());
        ctx.obligations = &[];
        assert_eq!(
            commit_with_relay(&mut ctx, "rt--install", &[], success)
                .unwrap_err()
                .error
                .code,
            ErrorCode::Unsupported
        );
        let err8 = commit_with_relay(&mut ctx, "rt--install", &[], success).unwrap_err();
        assert_eq!(err8.error.message, "launch audit fence is unavailable");
        assert_eq!(
            err8.error.details,
            BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("audit_fence_unavailable".into()),
                ),
                ("committed".into(), JsonValue::Bool(false)),
                ("keys".into(), JsonValue::Array(vec![])),
            ])
        );
        assert!(fake.batches.lock().unwrap().is_empty());
        ctx.obligations = &obligations;
        commit_with_relay(
            &mut ctx,
            "rt--install",
            std::slice::from_ref(&extra),
            success,
        )
        .unwrap();
        let batches = fake.batches.lock().unwrap();
        let (changes, actual_obligations) = batches.last().unwrap();
        assert_eq!(
            changes.len(),
            2,
            "the fence batch never touches the lease record itself"
        );
        assert_eq!(
            changes[0],
            AuditedChange::Fence {
                scope_collection: "recovery-work-scope".into(),
                scope_id: "p/a/r".into(),
                claim_collection: "recovery-dispatch-claims".into(),
                identity: id.clone()
            }
        );
        assert_eq!(changes[1], extra);
        assert_eq!(actual_obligations, &obligations);
        drop(batches);
        let before = fake.batches.lock().unwrap().len();
        let err = commit_with_relay(&mut ctx, "rt--install", &[], |_, _, _, _, _, _| {
            Err(conflict())
        })
        .unwrap_err();
        assert_eq!(err.error.code, ErrorCode::IoError);
        assert_eq!(err.error.message, "launch audit is pending");
        assert_eq!(
            err.error.details,
            BTreeMap::from([
                ("reason".into(), JsonValue::String("audit_pending".into())),
                ("committed".into(), JsonValue::Bool(true)),
                (
                    "keys".into(),
                    JsonValue::Array(vec![JsonValue::String("key".into())]),
                ),
            ])
        );
        assert_eq!(fake.batches.lock().unwrap().len(), before + 1);
        assert_eq!(
            err.committed_changes.unwrap(),
            fake.batches.lock().unwrap().last().unwrap().0
        );
        let failing = Fake {
            fail: true,
            ..Fake::default()
        };
        ctx.state = &failing;
        assert_eq!(
            commit_with_relay(&mut ctx, "rt--install", &[], success)
                .unwrap_err()
                .error,
            conflict()
        );
    }
}
