use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::transport::{
    LaunchScope, PreparedMuseEvidence, RuntimeOpenRequest, RuntimeWriteAccess,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_sessions::session_command::SessionPreparedMuse;
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::store::{
    AdvisoryLock, AuditedChange, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort,
    StoredRecord, VersionedPatch,
};

#[derive(Default)]
struct FakeDispatchState {
    records: Mutex<BTreeMap<String, StoredRecord>>,
}

impl FakeDispatchState {
    fn leases(&self) -> Vec<String> {
        let records = self.records.lock().unwrap();
        let Some(record) = records.get("meta.muse--install") else {
            return Vec::new();
        };
        match record.fields.get("leases") {
            Some(JsonValue::Array(rows)) => rows
                .iter()
                .filter_map(|row| match row {
                    JsonValue::Object(fields) => match fields.get("lease_id") {
                        Some(JsonValue::String(id)) => Some(id.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

impl StorePort for FakeDispatchState {
    fn get(&self, _: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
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

    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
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
        _: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(wefton_testkit::FakeAdvisoryLock::new()))
    }

    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        unreachable!()
    }
}

impl AuditPort for FakeDispatchState {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        unreachable!()
    }

    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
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

impl StatePorts for FakeDispatchState {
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

    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self)
    }
}

#[rustfmt::skip]
fn dispatch_fixture() -> (Arc<FakeDispatchState>, SessionPreparedMuse, RuntimeOpenRequest, Arc<AtomicBool>) {
    let scope = PlatformScope { os: "windows".into(), user_identity: "user".into(), data_dir_identity: "root".into(), project_id: Some("project".into()) };
    let work = WorkIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "reason".into(), project_id: "project".into(), agent_id: "agent".into(), run_id: "run".into(), session_id: "session".into(), turn_id: None, attempt_id: "attempt".into(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "meta.muse".into(), mode: "one-shot".into(), context_identity_ref: "context".into(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None };
    let lease = InstallationLease { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "reason".into(), lease_id: "lease-1".into(), runtime_id: "meta.muse".into(), install_id: "install".into(), version_identity_ref: "version-ref".into(), purpose: LeasePurpose::RunUse, owner_identity: "owner".into(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::now() + std::time::Duration::from_secs(3600), operation_id: "op".into() };
    let version = LaunchVersionIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "reason".into(), runtime_id: "meta.muse".into(), mode: "one-shot".into(), install_id: "install".into(), selected_version: "v".into(), artifact_identity: "artifact".into(), canonical_executable_identity: "exe".into(), asset_identities: Vec::new(), verification_record_ref: "ver".into(), capability_record_ref: "cap".into(), active_generation: 1, known_good_ref: None, provenance_ref: "prov".into(), integrity_evidence: IntegrityEvidence::NotPublished };
    let policy = EffectivePolicy { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "reason".into(), actor_ref: "actor".into(), authorization_revision: 1, policy_revision: 1, role: "worker".into(), work_access: "ro".into(), approved_root_identities: Vec::new(), reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state".into(), version_evidence: None, sign_in_store_access_ref: "sign".into(), install_identity: "install".into(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None }, effective_limits: BTreeMap::new(), stop_intent_revision: 0 };
    let deadline = PlatformDeadline { operation_id: "op".into(), phase: "fixture".into(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed };
    let spawn = BackendSpawnRequest { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "reason".into(), work: work.clone(), parent_tree: None, version, lease: lease.clone(), policy, profile_ref: "profile".into(), runtime_id: "meta.muse".into(), mode: "one-shot".into(), argv_template_ref: "argv".into(), transient_input_ref: "input".into(), deadline: deadline.clone(), cancel_ref: "cancel".into() , account_login_ref: None , model: None, effort: None, session_id: None, compact: false,};
    let open = RuntimeOpenRequest { account_login_ref: None, retained_backend: None, prepared_windows_muse: None, scope: LaunchScope { project_id: "project".into(), agent_id: "agent".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Read }, runtime_id: "meta.muse".into(), mode: "one-shot".into(), plugin_version: "v".into(), model: None, effort: None, write_access: RuntimeWriteAccess::Read, cwd: "/tmp/fixture".into(), deadline: wefton_contracts::turn_contract::TurnDeadline { expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60), cleanup_budget: std::time::Duration::from_secs(1) }, cancellation_ref: "cancel".into(), session_id: None, compact: false, };
    let fake = FakeDispatchState::default();
    fake.records.lock().unwrap().insert("meta.muse--install".into(), StoredRecord { id: "meta.muse--install".into(), version: 1, fields: BTreeMap::from([("record_version".into(), JsonValue::Number(JsonNumber::Unsigned(1))), ("high_water_fence".into(), JsonValue::Number(JsonNumber::Unsigned(1))), ("leases".into(), JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([("lease_id".into(), JsonValue::String("lease-1".into())), ("fencing_revision".into(), JsonValue::Number(JsonNumber::Unsigned(1))), ("owner_epoch".into(), JsonValue::Number(JsonNumber::Unsigned(1))), ("expires_at_utc".into(), JsonValue::Number(JsonNumber::Unsigned(4_102_444_800_000)))]))]))]) });
    let state = Arc::new(fake);
    wefton_sessions::sessions::recovery_identity::claim_work(&work, state.as_ref() as &dyn StorePort).unwrap();
    let evidence = PreparedMuseEvidence::new(spawn.clone(), &open, std::time::Instant::now()).unwrap();
    let explicit = Arc::new(AtomicBool::new(false));
    let state_dyn: Arc<dyn StatePorts> = state.clone() as Arc<dyn StatePorts>;
    let session = SessionPreparedMuse::test_fixture(spawn, evidence, state_dyn, work, lease, Arc::new(AtomicBool::new(false)), explicit.clone(), open.deadline.expires_at).unwrap();
    (state, session, open, explicit)
}

#[rustfmt::skip]
fn request_deadline(remaining_ms: u64) -> PlatformDeadline { PlatformDeadline { operation_id: "op".into(), phase: "fixture".into(), remaining_ms, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed } }

#[test]
fn dispatch_permit_rechecks_cancellation_lease_and_deadline_at_dispatch() {
    let (state, session, open, explicit) = dispatch_fixture();
    let deadline = request_deadline(1_000);
    let permit = session
        .begin_dispatch(
            &open,
            std::time::Instant::now(),
            std::time::SystemTime::now(),
            &deadline,
        )
        .unwrap();
    permit
        .confirm(
            &session,
            &open,
            std::time::Instant::now(),
            std::time::SystemTime::now(),
            &deadline,
        )
        .unwrap();
    explicit.store(true, Ordering::SeqCst);
    assert!(
        permit
            .confirm(
                &session,
                &open,
                std::time::Instant::now(),
                std::time::SystemTime::now(),
                &deadline,
            )
            .is_err()
    );
    assert!(
        session
            .begin_dispatch(
                &open,
                std::time::Instant::now(),
                std::time::SystemTime::now(),
                &deadline,
            )
            .is_err()
    );
    drop(session);
    assert!(state.leases().is_empty());
    let (_state, session, open, _explicit) = dispatch_fixture();
    assert!(
        session
            .begin_dispatch(
                &open,
                std::time::Instant::now(),
                std::time::SystemTime::now(),
                &request_deadline(0),
            )
            .is_err()
    );
    drop(session);
    let (state, session, open, _explicit) = dispatch_fixture();
    let permit = session
        .begin_dispatch(
            &open,
            std::time::Instant::now(),
            std::time::SystemTime::now(),
            &deadline,
        )
        .unwrap();
    {
        let mut records = state.records.lock().unwrap();
        let record = records.get_mut("meta.muse--install").unwrap();
        record
            .fields
            .insert("leases".into(), JsonValue::Array(vec![]));
    }
    assert!(
        permit
            .confirm(
                &session,
                &open,
                std::time::Instant::now(),
                std::time::SystemTime::now(),
                &deadline,
            )
            .is_err()
    );
    drop(session);
}
