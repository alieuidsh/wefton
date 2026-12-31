#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, EffectivePolicy, InstallationLease,
    IntegrityEvidence, LaunchVersionIdentity, LeasePurpose, NetworkMode, NetworkPolicy,
    OperationClock,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, BoundedExecRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    WorkIdentity,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::job_supervisor::JobRecord;
use wefton_state_ports::store::{DurableCommit, InsertRecord, StorePort, StoredRecord};

pub struct TestClock(pub u64);

impl ClockPort for TestClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.0)
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, clock: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        Ok(ClockReconcileResult {
            interface_revision: clock.interface_revision.clone(),
            schema_version: clock.schema_version,
            request_id: clock.request_id.clone(),
            scope: clock.scope.clone(),
            reason_code: clock.reason_code.clone(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: clock.remaining_ms,
            elapsed_awake_ms: clock.elapsed_awake_ms,
            elapsed_suspend_ms: clock.elapsed_suspend_ms,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}

pub fn spawn_request(id: &str) -> BackendSpawnRequest {
    let scope = PlatformScope {
        os: "linux".into(),
        user_identity: "user-1".into(),
        data_dir_identity: "data-1".into(),
        project_id: Some("project-1".into()),
    };
    let work = WorkIdentity {
        interface_revision: "IF-test".into(),
        schema_version: 1,
        request_id: id.into(),
        scope: scope.clone(),
        reason_code: "test".into(),
        project_id: "project-1".into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: "runtime".into(),
        mode: "mode".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let version = LaunchVersionIdentity {
        interface_revision: "IF-test".into(),
        schema_version: 1,
        request_id: id.into(),
        scope: scope.clone(),
        reason_code: "test".into(),
        runtime_id: "runtime".into(),
        mode: "mode".into(),
        install_id: "install".into(),
        selected_version: "v1".into(),
        artifact_identity: "artifact".into(),
        canonical_executable_identity: "exe".into(),
        asset_identities: vec![],
        verification_record_ref: "verification".into(),
        capability_record_ref: "capability".into(),
        active_generation: 1,
        known_good_ref: None,
        provenance_ref: "provenance".into(),
        integrity_evidence: IntegrityEvidence::NotPublished,
    };
    let lease = InstallationLease {
        interface_revision: "IF-test".into(),
        schema_version: 1,
        request_id: id.into(),
        scope: scope.clone(),
        reason_code: "test".into(),
        lease_id: "lease".into(),
        runtime_id: "runtime".into(),
        install_id: "install".into(),
        version_identity_ref: "version".into(),
        purpose: LeasePurpose::RunUse,
        owner_identity: "owner".into(),
        owner_epoch: 1,
        fencing_revision: 1,
        expires_at_utc: UNIX_EPOCH,
        operation_id: id.into(),
    };
    let policy = EffectivePolicy {
        interface_revision: "IF-test".into(),
        schema_version: 1,
        request_id: id.into(),
        scope: scope.clone(),
        reason_code: "test".into(),
        actor_ref: "actor".into(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "worker".into(),
        work_access: "write".into(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "state".into(),
        version_evidence: None,
        sign_in_store_access_ref: "signin".into(),
        install_identity: "install".into(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: NetworkPolicy {
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    };
    BackendSpawnRequest {
        interface_revision: "IF-test".into(),
        schema_version: 1,
        request_id: id.into(),
        scope,
        reason_code: "job_start".into(),
        work,
        parent_tree: None,
        version,
        lease,
        policy,
        profile_ref: "profile".into(),
        runtime_id: "runtime".into(),
        mode: "mode".into(),
        argv_template_ref: "argv".into(),
        transient_input_ref: "input".into(),
        deadline: PlatformDeadline {
            operation_id: id.into(),
            phase: "job".into(),
            remaining_ms: 30_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel".into(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

pub fn stored_tree(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> wefton_foundation::core_error::JsonValue {
    use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let mut fields = BTreeMap::new();
    macro_rules! text_field {
        ($key:literal, $value:expr) => {
            fields.insert($key.to_string(), JsonValue::String($value.to_string()));
        };
    }
    macro_rules! number_field {
        ($key:literal, $value:expr) => {
            fields.insert(
                $key.to_string(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from($value))),
            );
        };
    }
    text_field!("interface_revision", tree.interface_revision);
    number_field!("schema_version", tree.schema_version);
    text_field!("request_id", tree.request_id);
    text_field!("os", tree.scope.os);
    text_field!("user_identity", tree.scope.user_identity);
    text_field!("data_dir_identity", tree.scope.data_dir_identity);
    fields.insert(
        "project_id".to_string(),
        tree.scope
            .project_id
            .as_ref()
            .map_or(JsonValue::Null, |v| JsonValue::String(v.clone())),
    );
    text_field!("reason_code", tree.reason_code);
    text_field!("tree_id", tree.tree_id);
    text_field!("work_identity_ref", tree.work_identity_ref);
    number_field!("owner_epoch", tree.owner_epoch);
    text_field!("boot_identity", tree.boot_identity);
    number_field!("root_pid", tree.root_pid);
    text_field!("root_start_identity", tree.root_start_identity);
    text_field!("supervision_ref", tree.supervision_ref);
    text_field!(
        "supervision_mechanism",
        match &tree.supervision_mechanism {
            SupervisionMechanism::Job => "Job",
            SupervisionMechanism::Watchdog => "Watchdog",
            SupervisionMechanism::JobAndWatchdog => "JobAndWatchdog",
            SupervisionMechanism::ProcessGroup => "ProcessGroup",
            SupervisionMechanism::PlatformNative => "PlatformNative",
        }
    );
    text_field!(
        "assignment_status",
        match &tree.assignment_status {
            AssignmentStatus::Verified => "Verified",
            AssignmentStatus::NotApplicable => "NotApplicable",
            AssignmentStatus::Unverified => "Unverified",
            AssignmentStatus::Failed => "Failed",
            AssignmentStatus::ProcessGroup => "ProcessGroup",
        }
    );
    text_field!("mechanism_evidence_ref", tree.mechanism_evidence_ref);
    text_field!("lifecycle_claim_ref", tree.lifecycle_claim_ref);
    text_field!("backend_invocation_id", tree.backend_invocation_id);
    text_field!("launch_version_ref", tree.launch_version_ref);
    let created = tree
        .created_at
        .duration_since(UNIX_EPOCH)
        .expect("test time");
    let verified = tree
        .last_verified_at
        .duration_since(UNIX_EPOCH)
        .expect("test time");
    number_field!("created_at_secs", created.as_secs());
    number_field!("created_at_nanos", created.subsec_nanos());
    number_field!("last_verified_at_secs", verified.as_secs());
    number_field!("last_verified_at_nanos", verified.subsec_nanos());
    JsonValue::Object(fields)
}

pub const JOBS_COLLECTION: &str = "background-jobs";
pub fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "user-1".to_string(),
        data_dir_identity: "data-1".to_string(),
        project_id: Some("project-1".to_string()),
    }
}
pub fn tree(tree_id: &str) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "IF-test".to_string(),
        schema_version: 1,
        request_id: "req-tree".to_string(),
        scope: scope(),
        reason_code: "test".to_string(),
        tree_id: tree_id.to_string(),
        work_identity_ref: "work-1".to_string(),
        owner_epoch: 1,
        boot_identity: "boot-1".to_string(),
        root_pid: 100,
        root_start_identity: "start-1".to_string(),
        supervision_ref: tree_id.to_string(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence-1".to_string(),
        lifecycle_claim_ref: "claim-1".to_string(),
        backend_invocation_id: "container-1".to_string(),
        launch_version_ref: "launch-1".to_string(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}
pub fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-1".to_string(),
        phase: "job".to_string(),
        remaining_ms: 30_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}
pub fn exec_request(operation_id: &str) -> wefton_contracts::platform_records::BackendSpawnRequest {
    spawn_request(operation_id)
}
pub fn clock(elapsed_awake_ms: u64) -> OperationClock {
    OperationClock {
        interface_revision: "IF-test".to_string(),
        schema_version: 1,
        request_id: "req-clock".to_string(),
        scope: scope(),
        reason_code: "clock".to_string(),
        operation_id: "clock-op".to_string(),
        boot_identity: "boot-1".to_string(),
        owner_epoch: 1,
        started_utc: UNIX_EPOCH,
        remaining_ms: 3_600_000,
        elapsed_awake_ms,
        elapsed_suspend_ms: 0,
        absolute_not_after_utc: None,
        phase: "turn".to_string(),
        cancel_revision: 0,
        clock_evidence: ClockEvidence::Verified,
    }
}
pub fn json_string(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}
pub fn json_u64(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}
pub fn seed_running_job(
    store: &FakeStore,
    owner_tree: &ProcessTreeIdentity,
    job: &JobRecord,
    started_at_ms: u64,
) {
    let mut fields = BTreeMap::new();
    fields.insert("tree_id".to_string(), json_string(&owner_tree.tree_id));
    fields.insert("owner".to_string(), stored_tree(owner_tree));
    fields.insert("job_tree".to_string(), stored_tree(&job.tree));
    let started = job
        .started_at
        .duration_since(UNIX_EPOCH)
        .expect("test time");
    fields.insert("started_at_secs".to_string(), json_u64(started.as_secs()));
    fields.insert(
        "started_at_nanos".to_string(),
        json_u64(u64::from(started.subsec_nanos())),
    );
    fields.insert("container_id".to_string(), json_string(&job.container_id));
    fields.insert("job_id".to_string(), json_string(&job.job_id));
    fields.insert("status".to_string(), json_string("running"));
    fields.insert("started_at_ms".to_string(), json_u64(started_at_ms));
    fields.insert("last_activity_at_ms".to_string(), json_u64(started_at_ms));
    store
        .insert_record(JOBS_COLLECTION, &job.job_id, fields)
        .expect("seed job");
}
pub fn field_str(record: &StoredRecord, key: &str) -> Option<String> {
    match record.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}
#[derive(Default)]
pub struct FakeStore {
    pub fail_list: AtomicBool,
    pub swap_identity_on_conflict: AtomicBool,
    pub conflicts: AtomicUsize,
    pub collections: Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>,
}
impl FakeStore {
    pub fn insert_record(
        &self,
        collection: &str,
        id: &str,
        fields: BTreeMap<String, JsonValue>,
    ) -> Result<(), WeftonError> {
        let mut guard = self.collections.lock().expect("store");
        let bucket = guard.entry(collection.to_string()).or_default();
        bucket.insert(
            id.to_string(),
            StoredRecord {
                id: id.to_string(),
                version: bucket.get(id).map(|row| row.version + 1).unwrap_or(1),
                fields,
            },
        );
        Ok(())
    }
}
impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let guard = self.collections.lock().expect("store");
        Ok(guard
            .get(collection)
            .and_then(|bucket| bucket.get(id))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if self.fail_list.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "list unavailable".to_string(),
                details: BTreeMap::new(),
            });
        }
        let guard = self.collections.lock().expect("store");
        Ok(guard
            .get(collection)
            .map(|bucket| {
                bucket
                    .values()
                    .filter(|record| predicate(record))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.insert_record(collection, &record.id, record.fields.clone())?;
        let stored = self.get(collection, &record.id)?.expect("inserted");
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut guard = self.collections.lock().expect("store");
        let bucket = guard.get_mut(collection).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "collection missing".to_string(),
            details: BTreeMap::new(),
        })?;
        let record = bucket.get_mut(id).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "record missing".to_string(),
            details: BTreeMap::new(),
        })?;
        if self.conflicts.load(Ordering::SeqCst) > 0 {
            self.conflicts.fetch_sub(1, Ordering::SeqCst);
            if self.swap_identity_on_conflict.swap(false, Ordering::SeqCst) {
                let mut foreign = tree("replacement");
                foreign.scope.project_id = Some("other-project".to_string());
                record
                    .fields
                    .insert("job_tree".to_string(), stored_tree(&foreign));
                record.version += 1;
            }
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "injected conflict".to_string(),
                details: BTreeMap::new(),
            });
        }
        if expected_version.is_some() && expected_version != Some(record.version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version conflict".to_string(),
                details: BTreeMap::new(),
            });
        }
        let next = mutator(record)?;
        if let Some(updated) = next {
            *record = updated;
            record.version += 1;
        }
        Ok(DurableCommit {
            value: record.clone(),
        })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
}
pub struct FakeBackend {
    pub exec_calls: Mutex<Vec<BoundedExecRequest>>,
    pub spawn_calls: Mutex<usize>,
}
impl FakeBackend {
    pub fn new() -> Self {
        FakeBackend {
            exec_calls: Mutex::new(Vec::new()),
            spawn_calls: Mutex::new(0),
        }
    }
}
impl IsolationBackend for FakeBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        *self.spawn_calls.lock().expect("calls") += 1;
        wefton_contracts::platform_records::BackendLaunchResult::Pending(Box::new(
            wefton_contracts::platform_records::PendingPlatformOperation {
                interface_revision: "IF-test".to_string(),
                schema_version: 1,
                request_id: "req".to_string(),
                scope: scope(),
                reason_code: "unused".to_string(),
                operation_id: "unused".to_string(),
                poll_route: "poll".to_string(),
                reconcile_route: "reconcile".to_string(),
                attempt_id: "attempt".to_string(),
                deadline: deadline(),
                last_owned_identity: None,
            },
        ))
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn exec_bounded(&self, request: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> {
        self.exec_calls.lock().expect("calls").push(request.clone());
        Ok(BoundedExecResult::Completed {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            operation_id: request.operation_id.clone(),
            tree: request.tree.clone(),
            exit_code: 0,
            signal: None,
            stdio_refs: Vec::new(),
            started_at: UNIX_EPOCH,
            ended_at: UNIX_EPOCH,
            elapsed_ms: 0,
            deadline_hit: false,
        })
    }
}

pub fn close_request(tree_id: &str) -> TreeCloseRequest {
    TreeCloseRequest {
        interface_revision: "IF-test".to_string(),
        schema_version: 1,
        request_id: "req-close".to_string(),
        scope: scope(),
        reason_code: "stop".to_string(),
        tree: tree(tree_id),
        mode: TreeCloseMode::Cancel,
        reason: "user_stop".to_string(),
        deadline: deadline(),
        cancel_ref: "cancel-1".to_string(),
    }
}
