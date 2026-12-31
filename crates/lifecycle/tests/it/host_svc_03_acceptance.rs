//! ACCEPTANCE:

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::{
    activity_event, platform_policy_records as policy, platform_records as records,
    platform_recovery_records as recovery, platform_tree_records as tree,
};
use wefton_execution_ports::{clock::ClockPort, isolation_backend as backend, process};
use wefton_feature_ports::{
    lifecycle::{LifecycleClaimAcquireRequest, LifecycleService},
    recovery::RecoveryService,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_lifecycle::relaunch_ledger;
use wefton_lifecycle::supervisor;
use wefton_lifecycle::thin_client::{self, HostServiceQuery, HostServiceResponse};
use wefton_state_ports::{
    audit::AuditPort,
    credentials::CredentialPort,
    filesystem::FilesystemPort,
    store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StatePorts, StorePort, StoredRecord, VersionedPatch,
    },
};

type R<T> = Result<T, WeftonError>;

#[derive(Default)]
struct QueryStore {
    rows: Mutex<BTreeMap<(String, String, String), StoredRecord>>,
    locks: Mutex<BTreeSet<String>>,
}

struct QueryLock {
    key: String,
    store: Arc<QueryStore>,
}

impl Drop for QueryLock {
    fn drop(&mut self) {
        self.store.locks.lock().unwrap().remove(&self.key);
    }
}

impl AdvisoryLock for QueryLock {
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
        self.store.locks.lock().unwrap().remove(&self.key);
        Ok(())
    }
}

struct ProjectStoreAdapter {
    project: String,
    store: Arc<QueryStore>,
}

impl StorePort for ProjectStoreAdapter {
    fn get(&self, collection: &str, id: &str) -> R<Option<StoredRecord>> {
        Ok(self
            .store
            .rows
            .lock()
            .unwrap()
            .get(&(self.project.clone(), collection.into(), id.into()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> R<Vec<StoredRecord>> {
        Ok(self
            .store
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((p, col, _), row)| p == &self.project && col == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }
    fn insert(&self, collection: &str, record: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
        let mut rows = self.store.rows.lock().unwrap();
        let key = (self.project.clone(), collection.into(), record.id.clone());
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
        _: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
    ) -> R<DurableCommit<StoredRecord>> {
        let mut rows = self.store.rows.lock().unwrap();
        let key = (self.project.clone(), collection.into(), id.into());
        let row = rows.get_mut(&key).unwrap();
        if let Some(replaced) = mutator(row)? {
            *row = replaced;
        }
        row.version += 1;
        Ok(DurableCommit { value: row.clone() })
    }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> {
        unreachable!()
    }
    fn delete(&self, collection: &str, id: &str, _: Option<u64>) -> R<DurableCommit<bool>> {
        let mut rows = self.store.rows.lock().unwrap();
        Ok(DurableCommit {
            value: rows
                .remove(&(self.project.clone(), collection.into(), id.into()))
                .is_some(),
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
    fn acquire_file_lock(&self, path: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
        let key = path.to_string_lossy().into_owned();
        if !self.store.locks.lock().unwrap().insert(key.clone()) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "busy".into(),
                details: [("reason".into(), JsonValue::String("lock_timeout".into()))].into(),
            });
        }
        Ok(Box::new(QueryLock {
            key,
            store: self.store.clone(),
        }))
    }
}

struct MultiProjectState {
    root: ProjectStoreAdapter,
    proj_a: ProjectStoreAdapter,
    proj_b: ProjectStoreAdapter,
}

impl MultiProjectState {
    fn new() -> Arc<Self> {
        let store = Arc::new(QueryStore::default());
        Arc::new(Self {
            root: ProjectStoreAdapter {
                project: "_root".into(),
                store: store.clone(),
            },
            proj_a: ProjectStoreAdapter {
                project: "proj-a".into(),
                store: store.clone(),
            },
            proj_b: ProjectStoreAdapter {
                project: "proj-b".into(),
                store,
            },
        })
    }
}

impl StatePorts for MultiProjectState {
    fn store(&self) -> &dyn StorePort {
        &self.root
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
    fn project_store(&self, project: &str) -> R<&dyn StorePort> {
        match project {
            "proj-a" => Ok(&self.proj_a),
            "proj-b" => Ok(&self.proj_b),
            _ => Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "project not found".into(),
                details: Default::default(),
            }),
        }
    }
}

struct QueryClock;

impl ClockPort for QueryClock {
    fn boot_identity(&self) -> R<String> {
        Ok("boot-tc-1".into())
    }
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(100)
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, _: &policy::OperationClock) -> R<policy::ClockReconcileResult> {
        unreachable!()
    }
}

struct QueryProc;

impl process::ProcessPort for QueryProc {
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
    fn check_fresh_identity(&self, req: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult> {
        Ok(tree::TreeLivenessResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: tree::TreeLivenessStatus::AliveMatch,
            evidence: vec![tree::OwnedScopeEvidence {
                owned_scope: req.tree.supervision_ref.clone(),
                evidence_ref: req.tree.mechanism_evidence_ref.clone(),
                observed_at: UNIX_EPOCH,
            }],
            cause: None,
        })
    }
    fn sample_activity(
        &self,
        _: &tree::ProcessTreeIdentity,
    ) -> R<activity_event::ProcessActivitySample> {
        unreachable!()
    }
    fn close_tree(&self, req: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> {
        Ok(tree::TreeCloseResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: tree::TreeCloseStatus::VerifiedDead,
            tree_id: req.tree.tree_id.clone(),
            verified_scopes: vec![req.tree.supervision_ref.clone()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

impl backend::IsolationBackend for QueryProc {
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

struct QueryRecovery;

impl RecoveryService for QueryRecovery {
    fn flush(&self, req: &recovery::RecoveryFlushRequest) -> R<recovery::RecoveryFlushResult> {
        Ok(recovery::RecoveryFlushResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: recovery::RecoveryFlushStatus::Durable,
            flush_id: "flush-tc".into(),
            committed_revisions: vec![],
            pending_operation_ids: vec![],
            unconfirmed_tree_ids: vec![],
            completed_at: Some(UNIX_EPOCH),
        })
    }
    fn reconcile(
        &self,
        _: &recovery::RecoveryReconcileRequest,
    ) -> R<recovery::RecoveryReconcileResult> {
        unreachable!()
    }
}

fn base_scope() -> records::PlatformScope {
    records::PlatformScope {
        os: "linux".into(),
        user_identity: "u1".into(),
        data_dir_identity: "d1".into(),
        project_id: None,
    }
}

#[test]
fn acceptance_thin_client_protocol_is_project_scoped_across_reads_and_stop_control() {
    let state = MultiProjectState::new();
    let clock = Arc::new(QueryClock);
    let proc_port = Arc::new(QueryProc);
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let ledger = Arc::new(relaunch_ledger::relaunch_ledger(state.clone(), clock));
    let sup = supervisor::supervisor(
        state,
        proc_port.clone(),
        proc_port,
        handles.clone(),
        Arc::new(QueryRecovery),
        handles,
        ledger.clone(),
    );

    // Register one tree in proj-a and one tree in proj-b.
    for (proj, pid) in [("proj-a", 1001u32), ("proj-b", 2002u32)] {
        let mut sc = base_scope();
        sc.project_id = Some(proj.into());
        let claim = sup
            .acquire_claim(&LifecycleClaimAcquireRequest {
                interface_revision: "S15-IF-2".into(),
                schema_version: 1,
                request_id: format!("req-{proj}"),
                scope: sc.clone(),
                reason_code: "run".into(),
                operation_id: format!("op-{proj}"),
                requester_identity: "owner".into(),
                deadline: records::PlatformDeadline {
                    operation_id: format!("op-{proj}"),
                    phase: "acq".into(),
                    remaining_ms: 5_000,
                    absolute_not_after_utc: None,
                    clock_evidence: records::ClockEvidence::Verified,
                },
                data_dir_identity: "d1".into(),
                owner_identity: "owner".into(),
                owner_epoch: 1,
                expected_fencing_revision: 0,
                resource_identity: format!("res-{proj}"),
            })
            .unwrap()
            .claim
            .unwrap();
        let t = tree::ProcessTreeIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("tree-{proj}"),
            scope: sc,
            reason_code: "run".into(),
            tree_id: format!("tree-{proj}"),
            work_identity_ref: format!("work-{proj}"),
            owner_epoch: 1,
            boot_identity: "boot-tc-1".into(),
            root_pid: pid,
            root_start_identity: format!("start-{pid}"),
            supervision_ref: format!("pg-{pid}"),
            supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
            assignment_status: tree::AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: format!("ev-{pid}"),
            lifecycle_claim_ref: claim.claim_ref,
            backend_invocation_id: "inv".into(),
            launch_version_ref: "v1".into(),
            created_at: UNIX_EPOCH,
            last_verified_at: UNIX_EPOCH,
        };
        sup.register_tree(&t).unwrap();
    }

    // Health, Status, Trees, and Relaunch read queries are project-scoped and non-mutating.
    match thin_client::evaluate_query(
        &sup,
        &ledger,
        &base_scope(),
        9999,
        "boot-tc-1",
        &HostServiceQuery::Health,
    )
    .unwrap()
    {
        HostServiceResponse::Health {
            protocol_version,
            server_pid,
            boot_identity,
        } => {
            assert_eq!(protocol_version, thin_client::PROTOCOL_VERSION);
            assert_eq!(server_pid, 9999);
            assert_eq!(boot_identity, "boot-tc-1");
        }
        other => panic!("unexpected health response: {other:?}"),
    }
    match thin_client::evaluate_query(
        &sup,
        &ledger,
        &base_scope(),
        9999,
        "boot-tc-1",
        &HostServiceQuery::Status {
            project_id: "proj-a".into(),
        },
    )
    .unwrap()
    {
        HostServiceResponse::Status {
            project_id,
            registered_trees,
            stop_intent_revision,
            ..
        } => {
            assert_eq!(project_id, "proj-a");
            assert_eq!(stop_intent_revision, 0);
            assert_eq!(registered_trees.len(), 1);
        }
        other => panic!("unexpected status response: {other:?}"),
    }
    match thin_client::evaluate_query(
        &sup,
        &ledger,
        &base_scope(),
        9999,
        "boot-tc-1",
        &HostServiceQuery::Relaunch {
            project_id: "proj-a".into(),
        },
    )
    .unwrap()
    {
        HostServiceResponse::Relaunch {
            project_id,
            summary,
            attempts,
        } => {
            assert_eq!(project_id, "proj-a");
            assert_eq!(summary.total_attempts, 0);
            assert!(attempts.is_empty());
        }
        other => panic!("unexpected relaunch response: {other:?}"),
    }

    // Querying proj-a MUST ONLY return proj-a's tree (never proj-b's).
    let resp_a = thin_client::evaluate_query(
        &sup,
        &ledger,
        &base_scope(),
        9999,
        "boot-tc-1",
        &HostServiceQuery::Trees {
            project_id: "proj-a".into(),
        },
    )
    .unwrap();
    match resp_a {
        HostServiceResponse::Trees { project_id, trees } => {
            assert_eq!(project_id, "proj-a");
            assert_eq!(trees.len(), 1);
            assert_eq!(trees[0].tree_id, "tree-proj-a");
            assert_eq!(trees[0].root_pid, 1001);
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // Empty project_id fails closed with InvalidInput.
    let err = thin_client::evaluate_query(
        &sup,
        &ledger,
        &base_scope(),
        9999,
        "boot-tc-1",
        &HostServiceQuery::Status {
            project_id: String::new(),
        },
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);

    // Stop query for proj-a quiesces ONLY proj-a, leaving proj-b untouched!
    let stopped = thin_client::evaluate_query(
        &sup,
        &ledger,
        &base_scope(),
        9999,
        "boot-tc-1",
        &HostServiceQuery::Stop {
            project_id: "proj-a".into(),
        },
    )
    .unwrap();
    match stopped {
        HostServiceResponse::Stopped {
            project_id,
            closed_trees,
            stop_intent_revision,
        } => {
            assert_eq!(project_id, "proj-a");
            assert_eq!(closed_trees, 1);
            assert_eq!(stop_intent_revision, 1);
        }
        other => panic!("unexpected response: {other:?}"),
    }
    let resp_b = thin_client::evaluate_query(
        &sup,
        &ledger,
        &base_scope(),
        9999,
        "boot-tc-1",
        &HostServiceQuery::Trees {
            project_id: "proj-b".into(),
        },
    )
    .unwrap();
    match resp_b {
        HostServiceResponse::Trees { trees, .. } => assert_eq!(trees.len(), 1),
        other => panic!("unexpected response: {other:?}"),
    }
}
