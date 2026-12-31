use crate::job_supervisor_fixtures as fixtures;
use fixtures::{
    FakeBackend, FakeStore, JOBS_COLLECTION, TestClock, clock, close_request, exec_request,
    field_str, json_string, seed_running_job, tree,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use wefton_contracts::platform_policy_records::OperationClock;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeCloseStatus, TreeLivenessRequest,
    TreeLivenessResult, TreeLivenessStatus,
};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_session_rules::turn_supervisor::ProgressEvent;
use wefton_sessions::job_supervisor::{
    JobLimits, JobRecord, JobTimeoutReason, default_job_limits, list_jobs, start_job, stop_jobs_of,
    supervise_job,
};
use wefton_state_ports::store::StorePort;
#[derive(Clone, Copy)]
enum LivenessScript {
    Alive,
}
struct FakeLifecycle {
    close_calls: Arc<Mutex<Vec<String>>>,
    call_order: Mutex<Vec<&'static str>>,
}
impl FakeLifecycle {
    fn new(_: LivenessScript) -> Self {
        FakeLifecycle {
            close_calls: Arc::new(Mutex::new(Vec::new())),
            call_order: Mutex::new(Vec::new()),
        }
    }
}
impl LifecycleService for FakeLifecycle {
    fn register_tree(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn acquire_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn release_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn liveness(&self, request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        self.call_order.lock().expect("calls").push("liveness");
        let status = TreeLivenessStatus::AliveMatch;
        Ok(TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            evidence: Vec::new(),
            cause: None,
        })
    }
    fn close(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.call_order.lock().expect("calls").push("close");
        self.close_calls
            .lock()
            .expect("calls")
            .push(request.tree.tree_id.clone());
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: vec!["owned-descendants".to_string()],
            unconfirmed_scopes: Vec::new(),
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}
#[test]
fn start_valid_inputs_remain_held() {
    let backend = FakeBackend::new();
    let cmd = vec!["sleep".to_string(), "3600".to_string()];
    let error = start_job(
        &cmd,
        &exec_request("job-1"),
        &default_job_limits(),
        &backend,
        &FakeStore::default(),
        &TestClock(0),
    )
    .expect_err("held start");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "job execution request cannot carry command and limits"
    );
    assert_eq!(*backend.spawn_calls.lock().expect("calls"), 0);
}

#[test]
fn list_jobs_complete_record() {
    let store = FakeStore::default();
    let owner = tree("owner");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("child"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    let listed = list_jobs(&owner, &store).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].job_id, "job");
    assert_eq!(listed[0].container_id, "container-1");
}

#[test]
fn list_jobs_incomplete_owner() {
    let store = FakeStore::default();
    let owner = tree("owner");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("child"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    store
        .update(JOBS_COLLECTION, "job", None, &mut |row| {
            row.fields.remove("owner");
            Ok(Some(row.clone()))
        })
        .expect("remove owner");
    let error = list_jobs(&owner, &store).expect_err("incomplete owner");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "stored owner identity is unavailable");
}

#[test]
fn stop_all_valid_inputs_remain_held() {
    let owner = tree("owner-tree");
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let error = stop_jobs_of(
        &owner,
        &close_request("owner-tree"),
        &lifecycle,
        &FakeStore::default(),
    )
    .expect_err("held stop");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "job identities for owner are unavailable");
    assert!(lifecycle.close_calls.lock().expect("calls").is_empty());
}

struct FaultClock;

impl wefton_execution_ports::clock::ClockPort for FaultClock {
    fn now(&self) -> std::time::SystemTime {
        UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "clock unavailable".to_string(),
            details: BTreeMap::new(),
        })
    }
}

#[test]
fn start_faulty_ports_remain_held() {
    let store = FakeStore::default();
    store.fail_list.store(true, Ordering::SeqCst);
    let backend = FakeBackend::new();
    let error = start_job(
        &["sleep".to_string()],
        &exec_request("job"),
        &default_job_limits(),
        &backend,
        &store,
        &FaultClock,
    )
    .expect_err("held start");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "job execution request cannot carry command and limits"
    );
    assert_eq!(*backend.spawn_calls.lock().expect("calls"), 0);
}

#[test]
fn stop_all_propagates_store_fault() {
    let store = FakeStore::default();
    store.fail_list.store(true, Ordering::SeqCst);
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let error = stop_jobs_of(&tree("owner"), &close_request("owner"), &lifecycle, &store)
        .expect_err("store fault");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "list unavailable");
    assert!(lifecycle.close_calls.lock().expect("calls").is_empty());
}

#[test]
fn supervise_propagates_clock_fault() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("child"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &tree("owner"), &job, 0);
    let error = supervise_job(
        &job,
        &default_job_limits(),
        &clock(0),
        &FaultClock,
        &ProgressEvent::FileChange,
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect_err("clock fault");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "clock unavailable");
}

#[test]
fn held_start_with_parent_and_text_references() {
    let backend = FakeBackend::new();
    let mut request = exec_request("job");
    request.parent_tree = Some(tree("owner"));
    for reference in [" ", "é", "argv"] {
        request.argv_template_ref = reference.to_string();
        let error = start_job(
            &["sleep".to_string()],
            &request,
            &default_job_limits(),
            &backend,
            &FakeStore::default(),
            &TestClock(0),
        )
        .expect_err("held start");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.message,
            "job execution request cannot carry command and limits"
        );
    }
    assert_eq!(*backend.spawn_calls.lock().expect("calls"), 0);
}

#[test]
fn supervise_refuses_foreign_identity() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let owner = tree("owner");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("child"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    let before = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    let mut foreign = job.clone();
    foreign.tree.scope.project_id = Some("other-project".to_string());
    let wakes = RefCell::new(0);
    let error = supervise_job(
        &foreign,
        &default_job_limits(),
        &clock(30_000_000),
        &TestClock(30_000_000),
        &ProgressEvent::FileChange,
        &mut |_| *wakes.borrow_mut() += 1,
        &store,
        &lifecycle,
    )
    .expect_err("foreign identity");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "stored owner identity is unavailable");
    let after = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    assert_eq!(after.version, before.version);
    assert!(
        after.fields == before.fields,
        "record must remain unchanged"
    );
    assert_eq!(*wakes.borrow(), 0);
    store
        .update(JOBS_COLLECTION, "job", None, &mut |row| {
            row.fields.remove("owner");
            Ok(Some(row.clone()))
        })
        .expect("remove owner");
    let incomplete_before = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    let missing = supervise_job(
        &job,
        &default_job_limits(),
        &clock(30_000_000),
        &TestClock(30_000_000),
        &ProgressEvent::FileChange,
        &mut |_| *wakes.borrow_mut() += 1,
        &store,
        &lifecycle,
    )
    .expect_err("missing owner");
    assert_eq!(missing.code, ErrorCode::Unsupported);
    assert_eq!(missing.message, "stored owner identity is unavailable");
    let incomplete_after = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    assert_eq!(incomplete_after.version, incomplete_before.version);
    assert!(
        incomplete_after.fields == incomplete_before.fields,
        "incomplete record must remain unchanged"
    );
    assert_eq!(*wakes.borrow(), 0);
}

#[test]
fn supervise_matching_identity_control() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("child"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &tree("owner"), &job, 0);
    let wakes = RefCell::new(0);
    let result = supervise_job(
        &job,
        &default_job_limits(),
        &clock(30_000_000),
        &TestClock(30_000_000),
        &ProgressEvent::FileChange,
        &mut |_| *wakes.borrow_mut() += 1,
        &store,
        &lifecycle,
    )
    .expect("matching identity");
    assert_eq!(result, Some(JobTimeoutReason::TimeoutJobCap));
    assert_eq!(*wakes.borrow(), 1);
}

#[test]
fn supervise_rechecks_identity_after_conflict() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("child"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &tree("owner"), &job, 0);
    store.conflicts.store(1, Ordering::SeqCst);
    store
        .swap_identity_on_conflict
        .store(true, Ordering::SeqCst);
    let wakes = RefCell::new(0);
    let error = supervise_job(
        &job,
        &default_job_limits(),
        &clock(30_000_000),
        &TestClock(30_000_000),
        &ProgressEvent::FileChange,
        &mut |_| *wakes.borrow_mut() += 1,
        &store,
        &lifecycle,
    )
    .expect_err("identity changed on conflict");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "stored owner identity is unavailable");
    let row = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    assert_eq!(row.version, 2);
    assert_eq!(field_str(&row, "status"), Some("running".to_string()));
    assert_eq!(*wakes.borrow(), 0);
}

#[test]
fn absolute_cap_boundary_values() {
    for (cap, expected, status) in [
        (4_999, Some(JobTimeoutReason::TimeoutJobCap), "terminal"),
        (5_000, Some(JobTimeoutReason::TimeoutJobCap), "terminal"),
        (5_001, None, "running"),
    ] {
        let store = FakeStore::default();
        let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
        let job = JobRecord {
            container_id: "container-1".to_string(),
            job_id: "job".to_string(),
            tree: tree("child"),
            started_at: UNIX_EPOCH,
        };
        seed_running_job(&store, &tree("owner"), &job, 0);
        let limits = JobLimits {
            inactivity_ms: 10_000,
            absolute_cap_ms: cap,
        };
        let actual = supervise_job(
            &job,
            &limits,
            &clock(5_000),
            &TestClock(5_000),
            &ProgressEvent::ToolEnd {
                activity_id: "ended".to_string(),
            },
            &mut |_| {},
            &store,
            &lifecycle,
        )
        .expect("supervise");
        assert_eq!(actual, expected);
        let row = store
            .get(JOBS_COLLECTION, "job")
            .expect("get")
            .expect("row");
        assert_eq!(field_str(&row, "status"), Some(status.to_string()));
    }
}

#[test]
fn supervise_refuses_foreign_operation_scope() {
    for status in ["running", "terminal"] {
        let store = FakeStore::default();
        let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
        let job = JobRecord {
            container_id: "container-1".to_string(),
            job_id: "job".to_string(),
            tree: tree("child"),
            started_at: UNIX_EPOCH,
        };
        seed_running_job(&store, &tree("owner"), &job, 0);
        if status == "terminal" {
            store
                .update(JOBS_COLLECTION, "job", None, &mut |row| {
                    row.fields
                        .insert("status".to_string(), json_string("terminal"));
                    row.fields
                        .insert("timeout_reason".to_string(), json_string("timeout_job_cap"));
                    Ok(Some(row.clone()))
                })
                .expect("seed terminal");
        }
        let before = store
            .get(JOBS_COLLECTION, "job")
            .expect("get")
            .expect("row");
        let mut operation = clock(30_000_000);
        operation.scope.project_id = Some("other-project".to_string());
        let wakes = RefCell::new(0);
        let error = supervise_job(
            &job,
            &default_job_limits(),
            &operation,
            &TestClock(30_000_000),
            &ProgressEvent::FileChange,
            &mut |_| *wakes.borrow_mut() += 1,
            &store,
            &lifecycle,
        )
        .expect_err("foreign operation scope");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "stored owner identity is unavailable");
        let after = store
            .get(JOBS_COLLECTION, "job")
            .expect("get")
            .expect("row");
        assert_eq!(after.version, before.version);
        assert!(
            after.fields == before.fields,
            "record must remain unchanged"
        );
        assert_eq!(*wakes.borrow(), 0);
        assert!(lifecycle.call_order.lock().expect("calls").is_empty());
    }
}
