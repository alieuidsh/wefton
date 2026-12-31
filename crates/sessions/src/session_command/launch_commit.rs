use super::launch_commit_batch::{RunUseBatchContext, commit_run_use_batch};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use wefton_foundation::redact::HeldValueRegistry;
use wefton_state_ports::audit::AuditRelayBudget;
use wefton_state_ports::store::{AuditObligation, StatePorts};

use wefton_contracts::platform_policy_records::{
    InstallationLease, LeaseOperation, LeasePurpose, LeaseRequest, LeaseResult,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_feature_ports::updates::{NativeLaunchCommit, UpdateService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub struct LaunchCommitInputs<'a> {
    pub state: &'a dyn StatePorts,
    pub scope_id: &'a str,
    pub obligations: &'a [AuditObligation],
    pub barrier: &'a Path,
    pub project_id: &'a str,
    pub held: &'a HeldValueRegistry,
    pub budget: &'a mut AuditRelayBudget,
    pub elapsed: &'a (dyn Fn() -> Duration + Sync),
}

struct SessionLaunchCommit<'a> {
    identity: WorkIdentity,
    request: LeaseRequest,
    used: bool,
    committed: bool,
    inputs: LaunchCommitInputs<'a>,
}

impl Drop for SessionLaunchCommit<'_> {
    fn drop(&mut self) {
        if self.committed {
            let _ = crate::retained_launch::release_unstarted_lease(
                self.inputs.state,
                &self.request.lease,
            );
        }
    }
}

fn invalid_handoff() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "launch lease handoff is invalid".into(),
        details: BTreeMap::new(),
    }
}

fn lease_not_granted(
    status: &wefton_contracts::platform_policy_records::LeaseStatus,
) -> WeftonError {
    use wefton_contracts::platform_policy_records::LeaseStatus;
    let (reason, en, zh) = match status {
        LeaseStatus::Busy => (
            "run_lease_busy",
            "the runtime install is held by a stage, switch or cleanup; launch again after it ends",
            "執行階段安裝正被暫存、切換或清理占用；請在其結束後再啟動",
        ),
        LeaseStatus::Stale => (
            "run_lease_stale",
            "the runtime install changed during the launch; launch again",
            "啟動期間執行階段安裝已變更；請再啟動一次",
        ),
        _ => (
            "run_lease_unconfirmed",
            "the runtime install holds a run lease whose owner cannot be confirmed; nothing was started",
            "執行階段安裝有一個無法確認擁有者的執行租約；未啟動任何程序",
        ),
    };
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

struct CommittedLeaseGuard<'a> {
    state: &'a dyn StatePorts,
    lease: InstallationLease,
    armed: bool,
}

impl Drop for CommittedLeaseGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = crate::retained_launch::release_unstarted_lease(self.state, &self.lease);
        }
    }
}

impl NativeLaunchCommit for SessionLaunchCommit<'_> {
    fn identity(&self) -> &WorkIdentity {
        &self.identity
    }

    fn commit_run_use(
        &mut self,
        group_id: &str,
        _expected_version: Option<u64>,
        _fields: &BTreeMap<String, JsonValue>,
    ) -> Result<(), WeftonError> {
        // The grant already wrote the lease in its own transaction; this call
        // only fences the launch and files the audit obligations.
        self.commit_with(group_id, &[])
    }

    fn commit_run_use_reclaiming(
        &mut self,
        group_id: &str,
        _expected_version: Option<u64>,
        _fields: &BTreeMap<String, JsonValue>,
        reclaimed: &[InstallationLease],
    ) -> Result<(), WeftonError> {
        self.commit_with(group_id, reclaimed)
    }
}

/// One audit record per reclaimed run lease, keyed by the lease so a replay is idempotent.
fn reclaim_obligation(
    group_id: &str,
    lease: &InstallationLease,
    after_seq: u64,
    held: &HeldValueRegistry,
) -> Result<AuditObligation, WeftonError> {
    let opaque = format!("run_lease.reclaimed/{group_id}/{}", lease.lease_id);
    let encoded: String = opaque.bytes().map(|b| format!("{b:02x}")).collect();
    let key = format!("audit.obligation/{encoded}");
    let expires_ms = lease
        .expires_at_utc
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system:launch",
        "run_lease.reclaimed",
        &JsonValue::String(lease.scope.project_id.clone().unwrap_or_default()),
        &JsonValue::String(lease.lease_id.clone()),
        &JsonValue::Object(BTreeMap::from([
            ("outboxKey".into(), JsonValue::String(key.clone())),
            ("install".into(), JsonValue::String(group_id.into())),
            ("lease".into(), JsonValue::String(lease.lease_id.clone())),
            (
                "expiresAtMs".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    expires_ms,
                )),
            ),
            ("proof".into(), JsonValue::String("no_live_holder".into())),
        ])),
        held,
    )?;
    Ok(AuditObligation {
        key,
        after_seq,
        event,
    })
}

impl SessionLaunchCommit<'_> {
    fn commit_with(
        &mut self,
        group_id: &str,
        reclaimed: &[InstallationLease],
    ) -> Result<(), WeftonError> {
        if self.used {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "launch commit capability already used".into(),
                details: BTreeMap::new(),
            });
        }
        self.used = true;
        if group_id
            != format!(
                "{}--{}",
                self.request.lease.runtime_id, self.request.lease.install_id
            )
        {
            return Err(invalid_handoff());
        }
        let captured_group_id = format!(
            "{}--{}",
            self.request.lease.runtime_id, self.request.lease.install_id
        );
        let mut obligations = self.inputs.obligations.to_vec();
        let after_seq = obligations.first().map_or(0, |row| row.after_seq);
        for lease in reclaimed {
            obligations.push(reclaim_obligation(
                group_id,
                lease,
                after_seq,
                self.inputs.held,
            )?);
        }
        let mut context = RunUseBatchContext {
            state: self.inputs.state,
            identity: &self.identity,
            scope_id: self.inputs.scope_id,
            captured_group_id: &captured_group_id,
            obligations: &obligations,
            barrier: self.inputs.barrier,
            project_id: self.inputs.project_id,
            held: self.inputs.held,
            budget: self.inputs.budget,
            elapsed: self.inputs.elapsed,
        };
        let batch_result = commit_run_use_batch(&mut context, group_id, &[]);
        self.committed = batch_result.is_ok()
            || batch_result
                .as_ref()
                .err()
                .is_some_and(|error| error.committed_changes.is_some());
        batch_result.map_err(|error| error.error)
    }
}

pub(crate) fn request_launch_lease(
    updates: &dyn UpdateService,
    request: &LeaseRequest,
    identity: WorkIdentity,
    inputs: LaunchCommitInputs<'_>,
) -> Result<LeaseResult, WeftonError> {
    if request.operation != LeaseOperation::Acquire
        || request.lease.purpose != LeasePurpose::RunUse
        || request.scope.os != "linux"
        || request.lease.scope != request.scope
        || identity.scope != request.scope
        || identity.mode != "foreground"
        || request.lease.runtime_id.is_empty()
        || request.lease.install_id.is_empty()
        || request
            .work_identity_ref
            .as_deref()
            .is_none_or(str::is_empty)
        || request
            .tree_identity_ref
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(invalid_handoff());
    }
    let mut commit = SessionLaunchCommit {
        identity,
        request: request.clone(),
        used: false,
        committed: false,
        inputs,
    };
    let result = updates.lease_for_launch(request, &mut commit);
    if result.is_ok() {
        commit.committed = false;
    }
    result
}

pub fn request_retained_launch_lease<'a>(
    updates: &dyn UpdateService,
    request: &LeaseRequest,
    identity: WorkIdentity,
    inputs: LaunchCommitInputs<'a>,
) -> Result<crate::retained_launch::RetainedLaunchLease<'a>, WeftonError> {
    let native_retained = request.scope.os == "linux"
        || (request.scope.os == "windows" && identity.runtime_id == "openai.codex");
    if request.operation != LeaseOperation::Acquire
        || request.lease.purpose != LeasePurpose::RunUse
        || !native_retained
        || request.lease.scope != request.scope
        || identity.scope != request.scope
        || identity.mode != "foreground"
        || identity.owner_epoch == 0
        || identity.owner_epoch != request.lease.owner_epoch
        || identity.project_id != inputs.project_id
        || identity.scope.project_id.as_deref() != Some(identity.project_id.as_str())
        || identity.agent_id.is_empty()
        || identity.session_id.is_empty()
        || identity.attempt_id.is_empty()
        || identity.runtime_id != request.lease.runtime_id
        || request.lease.install_id.is_empty()
        || request
            .work_identity_ref
            .as_deref()
            .is_none_or(str::is_empty)
        || request
            .tree_identity_ref
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(invalid_handoff());
    }
    let state = inputs.state;
    let mut commit = SessionLaunchCommit {
        identity: identity.clone(),
        request: request.clone(),
        used: false,
        committed: false,
        inputs,
    };
    let lease_result = updates.lease_for_launch(request, &mut commit);
    // A failed grant already took back its own lease, if it ever landed; only
    // a granted one needs the guard below.
    let result = lease_result?;
    if result.status != wefton_contracts::platform_policy_records::LeaseStatus::Granted {
        return Err(lease_not_granted(&result.status));
    }
    let granted = result.lease.clone().filter(|granted| {
        granted.fencing_revision != 0 && {
            let mut planned = request.lease.clone();
            planned.fencing_revision = granted.fencing_revision;
            granted == &planned
        }
    });
    let Some(granted) = granted else {
        return Err(invalid_handoff());
    };
    if !commit.committed || result.scope != request.scope {
        return Err(invalid_handoff());
    }
    let mut release_guard = CommittedLeaseGuard {
        state,
        lease: granted.clone(),
        armed: commit.committed,
    };
    let owner = crate::retained_launch::RetainedLaunchLease::new(
        state,
        identity.clone(),
        request
            .work_identity_ref
            .clone()
            .ok_or_else(invalid_handoff)?,
        granted,
    );
    let store = state.project_store(&identity.project_id)?;
    if !crate::sessions::recovery_identity::verify_claimed_work(&identity, store)? {
        return Err(invalid_handoff());
    }
    release_guard.armed = false;
    commit.committed = false;
    Ok(owner)
}

pub fn request_prepared_launch_lease<'a>(
    updates: &dyn UpdateService,
    request: &LeaseRequest,
    identity: WorkIdentity,
    inputs: LaunchCommitInputs<'a>,
) -> Result<crate::retained_launch::RetainedLaunchLease<'a>, WeftonError> {
    if request.operation != LeaseOperation::Acquire
        || request.lease.purpose != LeasePurpose::RunUse
        || request.scope.os != "windows"
        || request.lease.scope != request.scope
        || identity.scope != request.scope
        || identity.mode != "one-shot"
        || identity.runtime_id != "meta.muse"
        || identity.owner_epoch == 0
        || identity.owner_epoch != request.lease.owner_epoch
        || identity.project_id != inputs.project_id
        || identity.scope.project_id.as_deref() != Some(identity.project_id.as_str())
        || identity.agent_id.is_empty()
        || identity.session_id.is_empty()
        || identity.attempt_id.is_empty()
        || identity.runtime_id != request.lease.runtime_id
        || request.lease.install_id.is_empty()
        || request
            .work_identity_ref
            .as_deref()
            .is_none_or(str::is_empty)
        || request.tree_identity_ref.is_some()
    {
        return Err(invalid_handoff());
    }
    let state = inputs.state;
    let mut commit = SessionLaunchCommit {
        identity: identity.clone(),
        request: request.clone(),
        used: false,
        committed: false,
        inputs,
    };
    let lease_result = updates.lease_for_launch(request, &mut commit);
    // A failed grant already took back its own lease, if it ever landed; only
    // a granted one needs the guard below.
    let result = lease_result?;
    if result.status != wefton_contracts::platform_policy_records::LeaseStatus::Granted {
        return Err(lease_not_granted(&result.status));
    }
    let granted = result.lease.clone().filter(|granted| {
        granted.fencing_revision != 0 && {
            let mut planned = request.lease.clone();
            planned.fencing_revision = granted.fencing_revision;
            granted == &planned
        }
    });
    let Some(granted) = granted else {
        return Err(invalid_handoff());
    };
    if !commit.committed || result.scope != request.scope {
        return Err(invalid_handoff());
    }
    let mut release_guard = CommittedLeaseGuard {
        state,
        lease: granted.clone(),
        armed: commit.committed,
    };
    let owner = crate::retained_launch::RetainedLaunchLease::new(
        state,
        identity.clone(),
        request
            .work_identity_ref
            .clone()
            .ok_or_else(invalid_handoff)?,
        granted,
    );
    let store = state.project_store(&identity.project_id)?;
    let verified = crate::sessions::recovery_identity::verify_claimed_work(&identity, store)?;
    if !verified {
        return Err(invalid_handoff());
    }
    release_guard.armed = false;
    commit.committed = false;
    Ok(owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wefton_contracts::platform_policy_records::{
        InstallationLease, LaunchVersionIdentity, LeaseStatus, VersionSelectionResult,
    };
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
    use wefton_feature_ports::updates::StagedVersion;

    #[derive(Default)]
    struct FakeStore {
        batches: Mutex<Vec<(Vec<AuditedChange>, Vec<AuditObligation>)>>,
        fail: bool,
    }
    impl StorePort for FakeStore {
        fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn list(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            Ok(vec![])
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
            if self.fail {
                Err(conflict())
            } else {
                Ok(Box::new(FakeLock))
            }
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
            Ok(DurableCommit { value: () })
        }
    }
    impl StatePorts for FakeStore {
        fn store(&self) -> &dyn StorePort {
            self
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            self
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }
        fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
            assert_eq!(project_id, "project");
            Ok(self)
        }
    }

    use wefton_foundation::redact::held_value_registry;
    use wefton_state_ports::audit::{
        AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
        AuditVerifyOptions, SanitizedAuditEvent,
    };
    use wefton_state_ports::store::{
        AdvisoryLock, AuditedChange, DurableCommit, InsertRecord, LockOptions, StorePort,
        StoredRecord, VersionedPatch,
    };
    struct FakeLock;
    impl AdvisoryLock for FakeLock {
        fn touch(&self) -> Result<(), WeftonError> {
            Ok(())
        }
        fn release(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }
    fn conflict() -> WeftonError {
        invalid_handoff()
    }
    impl AuditPort for FakeStore {
        fn read_tail(
            &self,
            _: usize,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<AuditRecord>, WeftonError> {
            unreachable!()
        }
        fn read_since(
            &self,
            _: u64,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<AuditRecord>, WeftonError> {
            unreachable!()
        }
        fn append(
            &self,
            _: &SanitizedAuditEvent,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditRecord, WeftonError> {
            unreachable!()
        }
        fn verify(
            &self,
            _: &AuditVerifyOptions,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditVerification, WeftonError> {
            unreachable!()
        }
        fn archive(
            &self,
            _: &AuditArchiveRequest,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditArchiveResult, WeftonError> {
            unreachable!()
        }
    }
    struct Env {
        store: FakeStore,
        held: HeldValueRegistry,
        obligations: Vec<AuditObligation>,
        budget: AuditRelayBudget,
    }
    impl Env {
        fn new(fail: bool) -> Self {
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
            Self {
                store: FakeStore {
                    fail,
                    ..FakeStore::default()
                },
                held,
                obligations: vec![AuditObligation {
                    key: "key".into(),
                    after_seq: 7,
                    event,
                }],
                budget: AuditRelayBudget {
                    max_clear_attempts: 3,
                    max_rows: 3,
                    max_steps: 10,
                    max_elapsed: Duration::from_secs(1),
                    rows_used: 0,
                    steps_used: 0,
                    cleared: 0,
                    last_elapsed: Duration::ZERO,
                },
            }
        }
        fn inputs(&mut self) -> LaunchCommitInputs<'_> {
            LaunchCommitInputs {
                state: &self.store,
                scope_id: "project/agent/run",
                obligations: &self.obligations,
                #[cfg(windows)]
                barrier: Path::new(r"C:\barrier"),
                #[cfg(not(windows))]
                barrier: Path::new("/barrier"),
                project_id: "project",
                held: &self.held,
                budget: &mut self.budget,
                elapsed: &|| Duration::ZERO,
            }
        }
    }
    fn fixtures() -> (LeaseRequest, WorkIdentity, LeaseResult) {
        let scope = PlatformScope {
            os: "linux".into(),
            user_identity: "user".into(),
            data_dir_identity: "root".into(),
            project_id: Some("project".into()),
        };
        let identity = WorkIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope.clone(),
            reason_code: "run".into(),
            project_id: "project".into(),
            agent_id: "agent".into(),
            run_id: "run".into(),
            session_id: "session".into(),
            turn_id: None,
            attempt_id: "attempt".into(),
            request_message_ids: vec![],
            task_ids: vec![],
            runtime_id: "runtime".into(),
            mode: "foreground".into(),
            context_identity_ref: "context".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let lease = InstallationLease {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope.clone(),
            reason_code: "run".into(),
            lease_id: "lease".into(),
            runtime_id: "runtime".into(),
            install_id: "install".into(),
            version_identity_ref: "version".into(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::UNIX_EPOCH,
            operation_id: "operation".into(),
        };
        let request = LeaseRequest {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope.clone(),
            reason_code: "run".into(),
            operation: LeaseOperation::Acquire,
            lease,
            expected_fencing_revision: 1,
            expected_install_generation: None,
            work_identity_ref: Some("work".into()),
            tree_identity_ref: Some("tree".into()),
            deadline: PlatformDeadline {
                operation_id: "operation".into(),
                phase: "launch".into(),
                remaining_ms: 1,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let result = LeaseResult {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "result".into(),
            scope,
            reason_code: "result".into(),
            status: LeaseStatus::Busy,
            lease: None,
            owner_ref: Some("owner".into()),
            operation_ref: None,
        };
        (request, identity, result)
    }
    struct Fake {
        seen: Mutex<Vec<WorkIdentity>>,
        answer: Result<LeaseResult, WeftonError>,
    }
    impl UpdateService for Fake {
        fn select_version(&self, _: &str) -> Result<VersionSelectionResult, WeftonError> {
            panic!("unexpected select")
        }
        fn stage(&self, _: &LaunchVersionIdentity) -> Result<StagedVersion, WeftonError> {
            panic!("unexpected stage")
        }
        fn lease(&self, _: &LeaseRequest) -> Result<LeaseResult, WeftonError> {
            panic!("unexpected lease")
        }
        fn lease_for_launch(
            &self,
            _: &LeaseRequest,
            commit: &mut dyn NativeLaunchCommit,
        ) -> Result<LeaseResult, WeftonError> {
            self.seen.lock().unwrap().push(commit.identity().clone());
            self.answer.clone()
        }
    }
    #[test]
    fn calls_once_preserves_result_and_identity_and_rejects_invalid_inputs() {
        let (mut request, identity, result) = fixtures();
        let mut env = Env::new(false);
        let fake = Fake {
            seen: Mutex::new(vec![]),
            answer: Ok(result.clone()),
        };
        assert_eq!(
            request_launch_lease(&fake, &request, identity.clone(), env.inputs()),
            Ok(result)
        );
        assert_eq!(*fake.seen.lock().unwrap(), vec![identity.clone()]);
        request.operation = LeaseOperation::Release;
        assert_eq!(
            request_launch_lease(&fake, &request, identity.clone(), env.inputs()).unwrap_err(),
            invalid_handoff()
        );
        request.operation = LeaseOperation::Acquire;
        request.lease.purpose = LeasePurpose::Stage;
        assert_eq!(
            request_launch_lease(&fake, &request, identity, env.inputs()).unwrap_err(),
            invalid_handoff()
        );
        assert_eq!(fake.seen.lock().unwrap().len(), 1);
    }
    #[test]
    fn retained_owner_rejects_other_session_and_other_lease_before_store_access() {
        let (request, identity, _) = fixtures();
        let env = Env::new(false);
        let owner = crate::retained_launch::RetainedLaunchLease::new(
            &env.store,
            identity.clone(),
            request.work_identity_ref.clone().unwrap(),
            request.lease.clone(),
        );
        let mut launch = wefton_execution_ports::transport::LaunchScope {
            project_id: identity.project_id.clone(),
            agent_id: identity.agent_id.clone(),
            session_id: "other".into(),
            mode: wefton_execution_ports::transport::RuntimeWriteAccess::Write,
        };
        assert!(
            owner
                .verify(&request.scope, &launch, &request.lease)
                .is_err()
        );
        launch.session_id = identity.session_id.clone();
        let mut other = request.lease.clone();
        other.lease_id.push_str("-other");
        assert!(owner.verify(&request.scope, &launch, &other).is_err());
    }
    #[test]
    fn retained_lease_refuses_a_grant_after_a_failed_commit() {
        struct Swallow(LeaseResult);
        impl UpdateService for Swallow {
            fn select_version(&self, _: &str) -> Result<VersionSelectionResult, WeftonError> {
                panic!("unexpected select")
            }
            fn stage(&self, _: &LaunchVersionIdentity) -> Result<StagedVersion, WeftonError> {
                panic!("unexpected stage")
            }
            fn lease(&self, _: &LeaseRequest) -> Result<LeaseResult, WeftonError> {
                panic!("unexpected lease")
            }
            fn lease_for_launch(
                &self,
                _: &LeaseRequest,
                commit: &mut dyn NativeLaunchCommit,
            ) -> Result<LeaseResult, WeftonError> {
                assert!(
                    commit
                        .commit_run_use("wrong-group", None, &BTreeMap::new())
                        .is_err()
                );
                Ok(self.0.clone())
            }
        }
        let (request, identity, mut result) = fixtures();
        result.status = LeaseStatus::Granted;
        result.lease = Some(request.lease.clone());
        let mut env = Env::new(false);
        let error =
            match request_retained_launch_lease(&Swallow(result), &request, identity, env.inputs())
            {
                Err(error) => error,
                Ok(_) => panic!("failed commit became retained ownership"),
            };
        assert_eq!(error, invalid_handoff());
        assert!(env.store.batches.lock().unwrap().is_empty());
    }
    #[test]
    fn retained_lease_refuses_a_grant_without_the_commit_callback() {
        let (request, identity, mut result) = fixtures();
        result.status = LeaseStatus::Granted;
        result.lease = Some(request.lease.clone());
        let fake = Fake {
            seen: Mutex::new(vec![]),
            answer: Ok(result),
        };
        let mut env = Env::new(false);
        let error = match request_retained_launch_lease(&fake, &request, identity, env.inputs()) {
            Err(error) => error,
            Ok(_) => panic!("grant without commit became retained ownership"),
        };
        assert_eq!(error, invalid_handoff());
    }
    #[test]
    fn propagates_service_error() {
        let (request, identity, _) = fixtures();
        let mut env = Env::new(false);
        let error = WeftonError {
            code: ErrorCode::IoError,
            message: "upstream".into(),
            details: BTreeMap::from([("detail".into(), JsonValue::Bool(true))]),
        };
        let fake = Fake {
            seen: Mutex::new(vec![]),
            answer: Err(error.clone()),
        };
        assert_eq!(
            request_launch_lease(&fake, &request, identity, env.inputs()),
            Err(error)
        );
        assert_eq!(fake.seen.lock().unwrap().len(), 1);
    }
    #[test]
    fn callback_is_one_shot_and_checks_group() {
        let (request, identity, _) = fixtures();
        let mut env = Env::new(false);
        let mut wrong = SessionLaunchCommit {
            request,
            identity,
            used: false,
            committed: false,
            inputs: env.inputs(),
        };
        assert_eq!(
            wrong.commit_run_use("other", None, &BTreeMap::new()),
            Err(invalid_handoff())
        );
        let error = wrong
            .commit_run_use("runtime--install", None, &BTreeMap::new())
            .unwrap_err();
        assert_eq!(
            error,
            WeftonError {
                code: ErrorCode::Conflict,
                message: "launch commit capability already used".into(),
                details: BTreeMap::new()
            }
        );
        drop(wrong);
        assert!(env.store.batches.lock().unwrap().is_empty());
    }
    #[test]
    fn callback_commits_only_the_fence_for_the_granted_lease() {
        let (request, identity, _) = fixtures();
        let mut env = Env::new(false);
        let mut commit = SessionLaunchCommit {
            request,
            identity,
            used: false,
            committed: false,
            inputs: env.inputs(),
        };
        // The grant's after-image: the fence commit takes it but never writes
        // it, so concurrent grants cannot collide on the lease record here.
        let fields = BTreeMap::from([("opaque".into(), JsonValue::Bool(true))]);
        assert_eq!(
            commit.commit_run_use("runtime--install", Some(7), &fields),
            Ok(())
        );
        commit.committed = false;
        drop(commit);
        let batches = env.store.batches.lock().unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].0.len(), 1);
        assert!(matches!(batches[0].0[0], AuditedChange::Fence { .. }));
    }
    #[test]
    fn reclaiming_commit_audits_each_dropped_lease_in_the_same_batch() {
        let (request, identity, _) = fixtures();
        let mut dropped = request.lease.clone();
        dropped.lease_id = "dropped-lease".into();
        let mut env = Env::new(false);
        let mut commit = SessionLaunchCommit {
            request,
            identity,
            used: false,
            committed: false,
            inputs: env.inputs(),
        };
        let fields = BTreeMap::from([("opaque".into(), JsonValue::Bool(true))]);
        assert_eq!(
            commit.commit_run_use_reclaiming(
                "runtime--install",
                None,
                &fields,
                std::slice::from_ref(&dropped)
            ),
            Ok(())
        );
        commit.committed = false;
        drop(commit);
        let batches = env.store.batches.lock().unwrap();
        assert_eq!(batches.len(), 1);
        let keys: Vec<&str> = batches[0].1.iter().map(|row| row.key.as_str()).collect();
        let expected = reclaim_obligation("runtime--install", &dropped, 7, &env.held).unwrap();
        assert_eq!(keys, vec!["key", expected.key.as_str()]);
        assert!(batches[0].1.iter().all(|row| row.after_seq == 7));
        assert_eq!(
            wefton_state_ports::store::validate_audited_batch(&batches[0].0, &batches[0].1[1..]),
            Ok(())
        );
        let event = wefton_state_ports::audit::sanitized_audit_event_value(&batches[0].1[1].event);
        let text = format!("{event:?}");
        for part in ["run_lease.reclaimed", "dropped-lease", "no_live_holder"] {
            assert!(text.contains(part), "{text}");
        }
    }
    #[test]
    fn callback_propagates_relay_pending() {
        let (request, identity, _) = fixtures();
        let mut env = Env::new(true);
        let mut commit = SessionLaunchCommit {
            request,
            identity,
            used: false,
            committed: false,
            inputs: env.inputs(),
        };
        let error = commit
            .commit_run_use("runtime--install", None, &BTreeMap::new())
            .unwrap_err();
        assert_eq!(
            error,
            WeftonError {
                code: ErrorCode::IoError,
                message: "launch audit is pending".into(),
                details: BTreeMap::from([
                    ("reason".into(), JsonValue::String("audit_pending".into())),
                    ("committed".into(), JsonValue::Bool(true)),
                    (
                        "keys".into(),
                        JsonValue::Array(vec![JsonValue::String("key".into())])
                    )
                ])
            }
        );
        commit.committed = false;
        drop(commit);
        assert_eq!(env.store.batches.lock().unwrap().len(), 1);
    }
    #[derive(Default)]
    struct PreparedLeaseStore {
        records: Mutex<BTreeMap<String, StoredRecord>>,
        fail_lock: bool,
        fail_verify_read: bool,
    }
    impl PreparedLeaseStore {
        fn held_leases(&self) -> usize {
            let records = self.records.lock().unwrap();
            match records
                .get("meta.muse--install")
                .and_then(|record| record.fields.get("leases"))
            {
                Some(JsonValue::Array(rows)) => rows.len(),
                _ => 0,
            }
        }
    }
    impl StorePort for PreparedLeaseStore {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            if self.fail_verify_read && collection == "recovery-work-scope" {
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "verify read failed".into(),
                    details: BTreeMap::new(),
                });
            }
            Ok(self.records.lock().unwrap().get(id).cloned())
        }
        fn list(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            Ok(self.records.lock().unwrap().values().cloned().collect())
        }
        fn insert(
            &self,
            _: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let stored = StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            };
            self.records
                .lock()
                .unwrap()
                .insert(record.id.clone(), stored.clone());
            Ok(DurableCommit { value: stored })
        }
        fn update(
            &self,
            _: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut records = self.records.lock().unwrap();
            let record = records.get_mut(id).unwrap();
            assert_eq!(Some(record.version), expected);
            let updated = mutator(&mut record.clone())?.unwrap();
            record.fields = updated.fields;
            record.version += 1;
            Ok(DurableCommit {
                value: record.clone(),
            })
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
            if self.fail_lock {
                Err(invalid_handoff())
            } else {
                Ok(Box::new(FakeLock))
            }
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            // The fence commit never writes the lease record itself.
            Ok(DurableCommit { value: () })
        }
    }
    impl AuditPort for PreparedLeaseStore {
        fn read_tail(
            &self,
            _: usize,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<AuditRecord>, WeftonError> {
            unreachable!()
        }
        fn read_since(
            &self,
            _: u64,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<AuditRecord>, WeftonError> {
            unreachable!()
        }
        fn append(
            &self,
            _: &SanitizedAuditEvent,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditRecord, WeftonError> {
            unreachable!()
        }
        fn verify(
            &self,
            _: &AuditVerifyOptions,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditVerification, WeftonError> {
            unreachable!()
        }
        fn archive(
            &self,
            _: &AuditArchiveRequest,
            _: &mut dyn FnMut(u64),
        ) -> Result<AuditArchiveResult, WeftonError> {
            unreachable!()
        }
    }
    impl StatePorts for PreparedLeaseStore {
        fn store(&self) -> &dyn StorePort {
            self
        }
        fn audit(&self) -> &dyn AuditPort {
            self
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }
        fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
            assert_eq!(project_id, "project");
            Ok(self)
        }
    }
    struct PreparedGrant {
        answer: LeaseResult,
    }
    impl UpdateService for PreparedGrant {
        fn select_version(&self, _: &str) -> Result<VersionSelectionResult, WeftonError> {
            panic!("unexpected select")
        }
        fn stage(&self, _: &LaunchVersionIdentity) -> Result<StagedVersion, WeftonError> {
            panic!("unexpected stage")
        }
        fn lease(&self, _: &LeaseRequest) -> Result<LeaseResult, WeftonError> {
            panic!("unexpected lease")
        }
        fn lease_for_launch(
            &self,
            request: &LeaseRequest,
            commit: &mut dyn NativeLaunchCommit,
        ) -> Result<LeaseResult, WeftonError> {
            let group = format!("{}--{}", request.lease.runtime_id, request.lease.install_id);
            commit.commit_run_use(&group, Some(1), &BTreeMap::new())?;
            Ok(self.answer.clone())
        }
    }
    fn prepared_fixtures() -> (LeaseRequest, WorkIdentity, LeaseResult) {
        let (mut request, mut identity, mut result) = fixtures();
        request.scope.os = "windows".into();
        identity.scope.os = "windows".into();
        request.lease.scope.os = "windows".into();
        identity.runtime_id = "meta.muse".into();
        identity.mode = "one-shot".into();
        request.lease.runtime_id = "meta.muse".into();
        request.tree_identity_ref = None;
        result.status = LeaseStatus::Granted;
        result.scope = request.scope.clone();
        result.lease = Some(request.lease.clone());
        (request, identity, result)
    }
    #[test]
    fn prepared_audit_pending_and_claim_error_release_the_committed_lease() {
        for (fail_lock, fail_verify_read) in [(true, false), (false, true)] {
            let (request, identity, result) = prepared_fixtures();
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
            let mut budget = AuditRelayBudget {
                max_clear_attempts: 3,
                max_rows: 3,
                max_steps: 10,
                max_elapsed: Duration::from_secs(1),
                rows_used: 0,
                steps_used: 0,
                cleared: 0,
                last_elapsed: Duration::ZERO,
            };
            let store = PreparedLeaseStore {
                fail_lock,
                fail_verify_read,
                ..PreparedLeaseStore::default()
            };
            // The grant landed its lease in its own transaction before the
            // fence; the refused launch must release exactly this row.
            store
                .insert(
                    "native-leases",
                    &InsertRecord {
                        id: format!("{}--{}", request.lease.runtime_id, request.lease.install_id),
                        fields: BTreeMap::from([(
                            "leases".into(),
                            JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                                (
                                    "lease_id".into(),
                                    JsonValue::String(request.lease.lease_id.clone()),
                                ),
                                (
                                    "fencing_revision".into(),
                                    JsonValue::Number(
                                        wefton_foundation::core_error::JsonNumber::Unsigned(
                                            request.lease.fencing_revision,
                                        ),
                                    ),
                                ),
                                (
                                    "owner_epoch".into(),
                                    JsonValue::Number(
                                        wefton_foundation::core_error::JsonNumber::Unsigned(
                                            request.lease.owner_epoch,
                                        ),
                                    ),
                                ),
                            ]))]),
                        )]),
                    },
                )
                .unwrap();
            assert_eq!(store.held_leases(), 1);
            let grant = PreparedGrant { answer: result };
            let inputs = LaunchCommitInputs {
                state: &store,
                scope_id: "project/agent/run",
                obligations: &obligations,
                barrier: Path::new("/barrier"),
                project_id: "project",
                held: &held,
                budget: &mut budget,
                elapsed: &|| Duration::ZERO,
            };
            assert!(
                request_prepared_launch_lease(&grant, &request, identity, inputs).is_err(),
                "prepared launch must refuse (fail_lock={fail_lock}, fail_verify_read={fail_verify_read})"
            );
            assert_eq!(
                store.held_leases(),
                0,
                "refused prepared launch left the committed RunUse lease held (fail_lock={fail_lock}, fail_verify_read={fail_verify_read})"
            );
        }
    }
}
