#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::{
    activity_event, platform_policy_records as policy, platform_records as records,
    platform_recovery_records as recovery, platform_tree_records as tree,
};
use wefton_execution_ports::{
    clock::ClockPort, isolation_backend as backend, owner_process::OwnerProcessStatus, process,
};
use wefton_feature_ports::{
    lifecycle::{LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest},
    recovery::RecoveryService,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_lifecycle::relaunch_ledger::RelaunchLedger;
use wefton_lifecycle::supervisor;
use wefton_state_ports::{
    audit::AuditPort,
    credentials::CredentialPort,
    filesystem::FilesystemPort,
    store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StatePorts, StorePort, StoredRecord, VersionedPatch,
    },
};

pub type R<T> = Result<T, WeftonError>;

pub fn reason_of(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

pub type OnAcquireLockHook = Box<dyn Fn(&Path, &LockOptions) + Send + Sync>;

#[derive(Default)]
pub struct DurableTestStore {
    pub rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
    pub locks: Mutex<BTreeSet<String>>,
    pub lock_history: Mutex<Vec<String>>,
    pub fail_release_once: AtomicBool,
    pub fail_delete_once: AtomicBool,
    pub fail_insert_id_once: Mutex<Option<String>>,
    pub on_intent_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub on_acquire_lock: Mutex<Option<OnAcquireLockHook>>,
    pub release_attempts: AtomicUsize,
}

struct ScopedTestLock {
    key: String,
    store: Arc<DurableTestStore>,
}

impl Drop for ScopedTestLock {
    fn drop(&mut self) {
        self.store.locks.lock().unwrap().remove(&self.key);
    }
}

impl AdvisoryLock for ScopedTestLock {
    fn into_claim(
        self: Box<Self>,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock + Send>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self)
    }
    fn touch(&self) -> R<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> R<()> {
        self.store.release_attempts.fetch_add(1, Ordering::SeqCst);
        if self.store.fail_release_once.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "simulated advisory lock release failure".into(),
                details: [("reason".into(), JsonValue::String("lock_release_io".into()))].into(),
            });
        }
        self.store.locks.lock().unwrap().remove(&self.key);
        Ok(())
    }
}

#[derive(Clone)]
pub struct SharedStateStorePort(pub Arc<DurableTestStore>);

impl StorePort for SharedStateStorePort {
    fn get(&self, collection: &str, id: &str) -> R<Option<StoredRecord>> {
        if collection == "lifecycle-stop-intent"
            && let Some(hook) = self.0.on_intent_read.lock().unwrap().take()
        {
            hook();
        }
        Ok(self
            .0
            .rows
            .lock()
            .unwrap()
            .get(&(collection.into(), id.into()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> R<Vec<StoredRecord>> {
        Ok(self
            .0
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((col, _), row)| col == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }
    fn insert(&self, collection: &str, record: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
        if let Ok(mut target) = self.0.fail_insert_id_once.lock()
            && target.as_deref() == Some(record.id.as_str())
        {
            *target = None;
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected insert failure".into(),
                details: Default::default(),
            });
        }
        let mut rows = self.0.rows.lock().unwrap();
        let key = (collection.into(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "duplicate record".into(),
                details: Default::default(),
            });
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
    ) -> R<DurableCommit<StoredRecord>> {
        let mut rows = self.0.rows.lock().unwrap();
        let key = (collection.into(), id.into());
        let current = rows.get_mut(&key).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "record missing".into(),
            details: Default::default(),
        })?;
        if let Some(expected) = expected_version
            && current.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".into(),
                details: Default::default(),
            });
        }
        if let Some(replaced) = mutator(current)? {
            *current = replaced;
        }
        current.version += 1;
        Ok(DurableCommit {
            value: current.clone(),
        })
    }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> {
        unreachable!()
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> R<DurableCommit<bool>> {
        if self.0.fail_delete_once.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected delete failure".into(),
                details: Default::default(),
            });
        }
        let mut rows = self.0.rows.lock().unwrap();
        let key = (collection.into(), id.into());
        if let Some(expected) = expected_version
            && let Some(row) = rows.get(&key)
            && row.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".into(),
                details: Default::default(),
            });
        }
        Ok(DurableCommit {
            value: rows.remove(&key).is_some(),
        })
    }
    fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
        unreachable!()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>,
    ) -> R<DurableCommit<Vec<String>>> {
        unreachable!()
    }
    fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> R<DurableCommit<()>> {
        unreachable!()
    }
    fn acquire_file_lock(&self, path: &Path, options: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
        let hook = self.0.on_acquire_lock.lock().unwrap().take();
        if let Some(hook) = hook {
            hook(path, options);
            let mut slot = self.0.on_acquire_lock.lock().unwrap();
            if slot.is_none() {
                *slot = Some(hook);
            }
        }
        let key = path.to_string_lossy().into_owned();
        let mut locks = self.0.locks.lock().unwrap();
        if !locks.insert(key.clone()) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "lock busy".into(),
                details: [("reason".into(), JsonValue::String("lock_timeout".into()))].into(),
            });
        }
        self.0.lock_history.lock().unwrap().push(key.clone());
        Ok(Box::new(ScopedTestLock {
            key,
            store: self.0.clone(),
        }))
    }
}

pub struct WiredState {
    pub port: SharedStateStorePort,
}

impl WiredState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            port: SharedStateStorePort(Arc::new(DurableTestStore::default())),
        })
    }
    pub fn inner(&self) -> &Arc<DurableTestStore> {
        &self.port.0
    }
}

impl StatePorts for WiredState {
    fn store(&self) -> &dyn StorePort {
        &self.port
    }
    fn audit(&self) -> &dyn AuditPort {
        unreachable!()
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        unreachable!()
    }
    fn credentials(&self) -> &dyn CredentialPort {
        unreachable!()
    }
    fn project_store(&self, _: &str) -> R<&dyn StorePort> {
        Ok(&self.port)
    }
}

pub struct AdvancingClock {
    pub now_ms: Arc<AtomicU64>,
    pub on_boot: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub boot_ok: AtomicBool,
}

impl AdvancingClock {
    pub fn new(start_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            now_ms: Arc::new(AtomicU64::new(start_ms)),
            on_boot: Mutex::new(None),
            boot_ok: AtomicBool::new(true),
        })
    }
    pub fn advance(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl ClockPort for AdvancingClock {
    fn boot_identity(&self) -> R<String> {
        if let Some(hook) = self.on_boot.lock().unwrap().take() {
            hook();
        }
        if !self.boot_ok.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "boot identity unavailable".into(),
                details: Default::default(),
            });
        }
        Ok("boot-test-1".into())
    }
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.now_ms.load(Ordering::SeqCst))
    }
    fn sleep(&self, ms: u64) {
        self.advance(ms);
    }
    fn reconcile_clock(&self, _: &policy::OperationClock) -> R<policy::ClockReconcileResult> {
        unreachable!()
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        let counter = self.now_ms.clone();
        let start = counter.load(Ordering::SeqCst);
        Box::new(move || {
            Duration::from_millis(counter.load(Ordering::SeqCst).saturating_sub(start))
        })
    }
}

pub type OnCloseHook = Box<dyn Fn(&tree::TreeCloseRequest) + Send + Sync>;

pub struct TrackedProcess {
    pub liveness_status: Mutex<tree::TreeLivenessStatus>,
    pub owner_status: Mutex<OwnerProcessStatus>,
    pub close_status: Mutex<tree::TreeCloseStatus>,
    pub closed_ids: Mutex<Vec<String>>,
    pub on_close: Mutex<Option<OnCloseHook>>,
    pub omit_liveness_evidence: AtomicBool,
}

impl TrackedProcess {
    pub fn alive() -> Arc<Self> {
        Arc::new(Self {
            liveness_status: Mutex::new(tree::TreeLivenessStatus::AliveMatch),
            owner_status: Mutex::new(OwnerProcessStatus::Unconfirmed),
            close_status: Mutex::new(tree::TreeCloseStatus::VerifiedDead),
            closed_ids: Mutex::new(Vec::new()),
            on_close: Mutex::new(None),
            omit_liveness_evidence: AtomicBool::new(false),
        })
    }
    pub fn set_liveness(&self, status: tree::TreeLivenessStatus) {
        *self.liveness_status.lock().unwrap() = status;
    }
    pub fn set_owner_status(&self, status: OwnerProcessStatus) {
        *self.owner_status.lock().unwrap() = status;
    }
    pub fn set_close_status(&self, status: tree::TreeCloseStatus) {
        *self.close_status.lock().unwrap() = status;
    }
}

impl process::ProcessPort for TrackedProcess {
    fn probe_owner_process(
        &self,
        _: u32,
        _: &str,
        _: &records::PlatformDeadline,
    ) -> R<OwnerProcessStatus> {
        Ok(*self.owner_status.lock().unwrap())
    }
    fn wait_exit(
        &self,
        _: &tree::ProcessTreeIdentity,
        _: &records::PlatformDeadline,
    ) -> R<Option<process::ChildExit>> {
        unreachable!()
    }
    fn spawn_detached(&self, _: &process::ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity> {
        unreachable!()
    }
    fn spawn(&self, _: &process::ProcessSpawnRequest) -> R<process::ChildHandle> {
        unreachable!()
    }
    fn check_fresh_identity(
        &self,
        request: &tree::TreeLivenessRequest,
    ) -> R<tree::TreeLivenessResult> {
        Ok(tree::TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: self.liveness_status.lock().unwrap().clone(),
            evidence: if self.omit_liveness_evidence.load(Ordering::SeqCst) {
                vec![]
            } else {
                vec![tree::OwnedScopeEvidence {
                    owned_scope: request.tree.supervision_ref.clone(),
                    evidence_ref: request.tree.mechanism_evidence_ref.clone(),
                    observed_at: UNIX_EPOCH,
                }]
            },
            cause: None,
        })
    }
    fn sample_activity(
        &self,
        _: &tree::ProcessTreeIdentity,
    ) -> R<activity_event::ProcessActivitySample> {
        unreachable!()
    }
    fn close_tree(&self, request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> {
        if let Some(hook) = self.on_close.lock().unwrap().as_ref() {
            hook(request);
        }
        self.closed_ids
            .lock()
            .unwrap()
            .push(request.tree.tree_id.clone());
        let status = self.close_status.lock().unwrap().clone();
        let verified = matches!(
            status,
            tree::TreeCloseStatus::VerifiedDead | tree::TreeCloseStatus::AlreadyGone
        );
        Ok(tree::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: if verified {
                vec![request.tree.supervision_ref.clone()]
            } else {
                vec![]
            },
            unconfirmed_scopes: if verified {
                vec![]
            } else {
                vec![request.tree.supervision_ref.clone()]
            },
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

impl backend::IsolationBackend for TrackedProcess {
    fn engine_command(&self, _: &[String], _: Duration) -> R<(i32, Vec<u8>, Vec<u8>)> {
        unreachable!()
    }
    fn probe(&self, _: &records::BackendProbeRequest) -> R<records::BackendProbeResult> {
        unreachable!()
    }
    fn spawn(&self, _: &records::BackendSpawnRequest) -> records::BackendLaunchResult {
        unreachable!()
    }
    fn network_apply(&self, _: &records::NetworkApplyRequest) -> R<backend::NetworkApplyResult> {
        unreachable!()
    }
    fn exec_bounded(&self, _: &records::BoundedExecRequest) -> R<backend::BoundedExecResult> {
        unreachable!()
    }
    fn run_check(
        &self,
        _: &backend::CheckExecutionRequest,
        _: &dyn ClockPort,
        _: &dyn Fn() -> R<bool>,
        _: &mut backend::CheckOutputCallback<'_>,
    ) -> R<backend::CheckExecutionResult> {
        unreachable!()
    }
    fn engine_command_tail(&self, _: &[String], _: Duration, _: usize) -> R<(i32, Vec<u8>, bool)> {
        unreachable!()
    }
}

type OnFlush = Box<dyn FnOnce(&recovery::RecoveryFlushRequest) + Send>;
#[derive(Default)]
pub struct RecordingRecovery {
    pub on_flush: Mutex<Option<OnFlush>>,
    pub flushed_work_ids: Mutex<Vec<Vec<String>>>,
    pub reconcile_ok: AtomicBool,
    pub flush_status: Mutex<Option<recovery::RecoveryFlushStatus>>,
    pub reconcile_status: Mutex<Option<recovery::RecoveryReconcileStatus>>,
}

impl RecoveryService for RecordingRecovery {
    fn flush(&self, request: &recovery::RecoveryFlushRequest) -> R<recovery::RecoveryFlushResult> {
        if let Some(hook) = self.on_flush.lock().unwrap().take() {
            hook(request);
        }
        self.flushed_work_ids
            .lock()
            .unwrap()
            .push(request.work_ids.clone());
        let status = self
            .flush_status
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(recovery::RecoveryFlushStatus::Durable);
        Ok(recovery::RecoveryFlushResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            flush_id: format!("flush-{}", request.event_id),
            committed_revisions: vec![recovery::CommittedRevision {
                owner_area: "messages".into(),
                record_ref: "journal".into(),
                revision: 1,
            }],
            pending_operation_ids: vec![],
            unconfirmed_tree_ids: vec![],
            completed_at: Some(UNIX_EPOCH + Duration::from_secs(1)),
        })
    }
    fn reconcile(
        &self,
        request: &recovery::RecoveryReconcileRequest,
    ) -> R<recovery::RecoveryReconcileResult> {
        if !self.reconcile_ok.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "deferred".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("session_recovery_not_in_first_release".into()),
                )]
                .into(),
            });
        }
        let status = self
            .reconcile_status
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(recovery::RecoveryReconcileStatus::Complete);
        Ok(recovery::RecoveryReconcileResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            items: vec![],
            summary_notice_id: "remote-rec".into(),
        })
    }
}

pub fn scope() -> records::PlatformScope {
    records::PlatformScope {
        os: "linux".into(),
        user_identity: "user-1".into(),
        data_dir_identity: "data-root-1".into(),
        project_id: Some("proj-1".into()),
    }
}

pub fn deadline(op: &str, remaining_ms: u64) -> records::PlatformDeadline {
    records::PlatformDeadline {
        operation_id: op.into(),
        phase: "active".into(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: records::ClockEvidence::Verified,
    }
}

pub fn acquire_req(
    owner: &str,
    epoch: u64,
    expected_rev: u64,
    resource: &str,
) -> LifecycleClaimAcquireRequest {
    LifecycleClaimAcquireRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-{owner}-{epoch}"),
        scope: scope(),
        reason_code: "session_run".into(),
        operation_id: format!("op-{owner}-{epoch}"),
        requester_identity: owner.into(),
        deadline: deadline(&format!("op-{owner}-{epoch}"), 5_000),
        data_dir_identity: "data-root-1".into(),
        owner_identity: owner.into(),
        owner_epoch: epoch,
        expected_fencing_revision: expected_rev,
        resource_identity: resource.into(),
    }
}

pub fn release_req(claim: &tree::LifecycleClaim) -> LifecycleClaimReleaseRequest {
    LifecycleClaimReleaseRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("rel-{}", claim.claim_ref),
        scope: claim.scope.clone(),
        reason_code: "session_done".into(),
        operation_id: format!("op-rel-{}", claim.claim_ref),
        requester_identity: claim.owner_identity.clone(),
        deadline: deadline(&format!("op-rel-{}", claim.claim_ref), 5_000),
        data_dir_identity: claim.data_dir_identity.clone(),
        owner_identity: claim.owner_identity.clone(),
        owner_epoch: claim.owner_epoch,
        fencing_revision: claim.fencing_revision,
        resource_identity: claim.resource_identity.clone(),
        claim_ref: claim.claim_ref.clone(),
    }
}

pub fn tree_identity(
    tree_id: &str,
    claim_ref: &str,
    epoch: u64,
    pid: u32,
) -> tree::ProcessTreeIdentity {
    tree::ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-tree-{tree_id}"),
        scope: scope(),
        reason_code: "session_run".into(),
        tree_id: tree_id.into(),
        work_identity_ref: format!("work-{tree_id}"),
        owner_epoch: epoch,
        boot_identity: "boot-test-1".into(),
        root_pid: pid,
        root_start_identity: format!("start-{pid}"),
        supervision_ref: format!("pg-{pid}"),
        supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
        assignment_status: tree::AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: format!("ev-{pid}"),
        lifecycle_claim_ref: claim_ref.into(),
        backend_invocation_id: format!("inv-{pid}"),
        launch_version_ref: "v1".into(),
        created_at: UNIX_EPOCH + Duration::from_secs(1),
        last_verified_at: UNIX_EPOCH + Duration::from_secs(1),
    }
}

pub fn make_supervisor(
    state: Arc<WiredState>,
    clock: Arc<AdvancingClock>,
    proc_port: Arc<TrackedProcess>,
    recovery: Arc<RecordingRecovery>,
) -> (supervisor::Supervisor, Arc<RelaunchLedger>) {
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
        state.clone(),
        clock,
    ));
    let sup = supervisor::supervisor(
        state,
        proc_port.clone(),
        proc_port,
        handles.clone(),
        recovery,
        handles,
        ledger.clone(),
    );
    (sup, ledger)
}
