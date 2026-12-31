use crate::job_supervisor_fixtures as fixtures;
use fixtures::{
    FakeBackend, FakeStore, JOBS_COLLECTION, TestClock, clock, close_request, deadline,
    exec_request, field_str, json_string, json_u64, scope, seed_running_job, spawn_request, tree,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
    TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus,
};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_session_rules::turn_supervisor::ProgressEvent;
use wefton_sessions::job_supervisor::{
    JobLimits, JobRecord, JobTimeoutReason, default_job_limits, job_liveness, list_jobs, start_job,
    stop_job, stop_jobs_of, supervise_job,
};
use wefton_state_ports::store::StorePort;
#[derive(Clone, Copy)]
enum LivenessScript {
    Alive,
    Mismatch,
}
struct FakeLifecycle {
    liveness_script: LivenessScript,
    close_calls: Arc<Mutex<Vec<String>>>,
    call_order: Mutex<Vec<&'static str>>,
}
impl FakeLifecycle {
    fn new(script: LivenessScript) -> Self {
        FakeLifecycle {
            liveness_script: script,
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
        let status = match self.liveness_script {
            LivenessScript::Alive => TreeLivenessStatus::AliveMatch,
            LivenessScript::Mismatch => TreeLivenessStatus::IdentityMismatch,
        };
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
fn t4_default_limits() {
    let limits = default_job_limits();
    assert_eq!(limits.inactivity_ms, 600_000);
    assert_eq!(limits.absolute_cap_ms, 21_600_000);
}
#[test]
fn t3_job_sandbox_start() {
    let backend = FakeBackend::new();
    let limits = default_job_limits();
    let cmd = vec!["sleep".to_string(), "3600".to_string()];
    let execution = exec_request("job-1");
    let error = start_job(
        &cmd,
        &execution,
        &limits,
        &backend,
        &FakeStore::default(),
        &TestClock(0),
    )
    .expect_err("unsupported");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "job execution request cannot carry command and limits"
    );
    assert_eq!(backend.exec_calls.lock().expect("calls").len(), 0);
    assert_eq!(*backend.spawn_calls.lock().expect("calls"), 0);
}
#[test]
fn t3_job_list() {
    let store = FakeStore::default();
    let owner = tree("owner-tree");
    let mut job_a = JobRecord {
        container_id: "container-a".to_string(),
        job_id: "job-a".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    let mut job_b = JobRecord {
        container_id: "container-b".to_string(),
        job_id: "job-b".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    job_a.tree.backend_invocation_id = job_a.container_id.clone();
    job_b.tree.backend_invocation_id = job_b.container_id.clone();
    seed_running_job(&store, &owner, &job_a, 0);
    seed_running_job(&store, &owner, &job_b, 0);
    let listed = list_jobs(&owner, &store).expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].job_id, "job-a");
    assert_eq!(listed[0].container_id, "container-a");
    assert_eq!(listed[1].job_id, "job-b");
    assert_eq!(listed[1].container_id, "container-b");
    let mut foreign = owner.clone();
    foreign.scope.project_id = Some("other-project".to_string());
    let error = list_jobs(&foreign, &store).expect_err("unverified owner");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "stored owner identity is unavailable");
    store
        .update(JOBS_COLLECTION, "job-a", None, &mut |row| {
            row.fields.remove("owner");
            Ok(Some(row.clone()))
        })
        .expect("remove identity");
    let error = list_jobs(&owner, &store).expect_err("incomplete identity");
    assert_eq!(error.code, ErrorCode::Unsupported);
}
#[test]
fn t4_idle_deadline() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let owner = tree("owner-tree");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job-idle".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    let limits = JobLimits {
        inactivity_ms: 1_000,
        absolute_cap_ms: 1_000_000,
    };
    let woke: RefCell<Vec<JobTimeoutReason>> = RefCell::new(Vec::new());
    let reason = supervise_job(
        &job,
        &limits,
        &clock(1_000),
        &TestClock(1_000),
        &ProgressEvent::ToolStart {
            activity_id: "noop".to_string(),
        },
        &mut |terminal| woke.borrow_mut().push(terminal),
        &store,
        &lifecycle,
    )
    .expect("supervise")
    .expect("timeout");
    assert_eq!(reason, JobTimeoutReason::TimeoutJobIdle);
    let stored = store
        .get(JOBS_COLLECTION, "job-idle")
        .expect("get")
        .expect("row");
    assert_eq!(field_str(&stored, "status"), Some("terminal".to_string()));
    assert_eq!(
        field_str(&stored, "timeout_reason"),
        Some("timeout_job_idle".to_string())
    );
    assert!(woke.borrow().contains(&JobTimeoutReason::TimeoutJobIdle));
}
#[test]
fn t4_absolute_cap() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let owner = tree("owner-tree");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job-cap".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    let limits = JobLimits {
        inactivity_ms: 600_000,
        absolute_cap_ms: 5_000,
    };
    let reason = supervise_job(
        &job,
        &limits,
        &clock(5_000),
        &TestClock(5_000),
        &ProgressEvent::Output { bytes: 1 },
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("supervise")
    .expect("timeout");
    assert_eq!(reason, JobTimeoutReason::TimeoutJobCap);
    let stored = store
        .get(JOBS_COLLECTION, "job-cap")
        .expect("get")
        .expect("row");
    assert_eq!(field_str(&stored, "status"), Some("terminal".to_string()));
    assert_eq!(
        field_str(&stored, "timeout_reason"),
        Some("timeout_job_cap".to_string())
    );
}
#[test]
fn t4_idle_wakes_waiters() {
    let store = FakeStore::default();
    store.conflicts.store(1, Ordering::SeqCst);
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let owner = tree("owner-tree");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job-wake-idle".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    let limits = JobLimits {
        inactivity_ms: 100,
        absolute_cap_ms: 600_000,
    };
    let woke: RefCell<Option<JobTimeoutReason>> = RefCell::new(None);
    let reason = supervise_job(
        &job,
        &limits,
        &clock(100),
        &TestClock(100),
        &ProgressEvent::ToolEnd {
            activity_id: "turn-ended".to_string(),
        },
        &mut |terminal| *woke.borrow_mut() = Some(terminal),
        &store,
        &lifecycle,
    )
    .expect("supervise")
    .expect("timeout");
    assert_eq!(reason, JobTimeoutReason::TimeoutJobIdle);
    assert_eq!(*woke.borrow(), Some(JobTimeoutReason::TimeoutJobIdle));
    assert_eq!(store.conflicts.load(Ordering::SeqCst), 0);
    let stored = store
        .get(JOBS_COLLECTION, "job-wake-idle")
        .expect("get")
        .expect("row");
    assert_eq!(field_str(&stored, "status"), Some("terminal".to_string()));
}
#[test]
fn t4_cap_wakes_waiters() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let owner = tree("owner-tree");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job-wake-cap".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    let limits = JobLimits {
        inactivity_ms: 600_000,
        absolute_cap_ms: 250,
    };
    let woke: RefCell<Option<JobTimeoutReason>> = RefCell::new(None);
    let reason = supervise_job(
        &job,
        &limits,
        &clock(250),
        &TestClock(250),
        &ProgressEvent::ToolEnd {
            activity_id: "turn-ended".to_string(),
        },
        &mut |terminal| *woke.borrow_mut() = Some(terminal),
        &store,
        &lifecycle,
    )
    .expect("supervise")
    .expect("timeout");
    assert_eq!(reason, JobTimeoutReason::TimeoutJobCap);
    assert_eq!(*woke.borrow(), Some(JobTimeoutReason::TimeoutJobCap));
    let stored = store
        .get(JOBS_COLLECTION, "job-wake-cap")
        .expect("get")
        .expect("row");
    assert_eq!(field_str(&stored, "status"), Some("terminal".to_string()));
    assert_eq!(
        field_str(&stored, "timeout_reason"),
        Some("timeout_job_cap".to_string())
    );
}
#[test]
fn t4_pid_reuse() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Mismatch);
    let owner = tree("owner-tree");
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job-pid".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    let limits = default_job_limits();
    let woke: RefCell<bool> = RefCell::new(false);
    let reason = supervise_job(
        &job,
        &limits,
        &clock(0),
        &TestClock(0),
        &ProgressEvent::ToolEnd {
            activity_id: "silent".to_string(),
        },
        &mut |_| {
            *woke.borrow_mut() = true;
        },
        &store,
        &lifecycle,
    )
    .expect("supervise");
    assert_eq!(reason, None);
    assert!(!*woke.borrow());
    let live = job_liveness(
        "job-pid",
        &TreeLivenessRequest {
            interface_revision: "IF-test".to_string(),
            schema_version: 1,
            request_id: "req-live".to_string(),
            scope: scope(),
            reason_code: "live".to_string(),
            tree: tree("reused-pid"),
            fresh: true,
            deadline: deadline(),
        },
        &lifecycle,
    )
    .expect("liveness");
    assert_eq!(live.status, TreeLivenessStatus::IdentityMismatch);
    assert!(lifecycle.close_calls.lock().expect("calls").is_empty());
}
#[test]
fn t5_stop_descendants() {
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let result = stop_job("job-stop", &close_request("job-stop"), &lifecycle).expect("stop");
    assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
    assert_eq!(
        result.verified_scopes,
        vec!["owned-descendants".to_string()]
    );
    let calls = lifecycle.close_calls.lock().expect("calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        *lifecycle.call_order.lock().expect("calls"),
        vec!["liveness", "close"]
    );
}
#[test]
fn t5_stop_all_descendants() {
    let owner = tree("owner-tree");
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let request = close_request("owner-tree");
    let error =
        stop_jobs_of(&owner, &request, &lifecycle, &FakeStore::default()).expect_err("unsupported");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "job identities for owner are unavailable");
    assert!(lifecycle.close_calls.lock().expect("calls").is_empty());
}
#[test]
fn liveness_forwards_alive_for_distinct_ids() {
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let close = close_request("other-tree");
    let request = TreeLivenessRequest {
        interface_revision: close.interface_revision,
        schema_version: close.schema_version,
        request_id: close.request_id,
        scope: close.scope,
        reason_code: close.reason_code,
        tree: close.tree,
        fresh: true,
        deadline: close.deadline,
    };
    assert_eq!(
        job_liveness("job-1", &request, &lifecycle)
            .expect("liveness")
            .status,
        TreeLivenessStatus::AliveMatch
    );
    let mismatch = FakeLifecycle::new(LivenessScript::Mismatch);
    assert_eq!(
        job_liveness("job-1", &request, &mismatch)
            .expect("liveness")
            .status,
        TreeLivenessStatus::IdentityMismatch
    );
    let error = job_liveness("", &request, &lifecycle).expect_err("empty id");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}
#[test]
fn mismatch_does_not_prevent_cap() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Mismatch);
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &tree("owner"), &job, 0);
    let reason = supervise_job(
        &job,
        &JobLimits {
            inactivity_ms: 100,
            absolute_cap_ms: 200,
        },
        &clock(200),
        &TestClock(200),
        &ProgressEvent::FileChange,
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("supervise");
    assert_eq!(reason, Some(JobTimeoutReason::TimeoutJobCap));
    let row = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    assert_eq!(field_str(&row, "status"), Some("terminal".to_string()));
    assert!(lifecycle.close_calls.lock().expect("calls").is_empty());
}
#[test]
fn positive_cpu_is_activity_and_zero_is_not() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &tree("owner"), &job, 0);
    let limits = JobLimits {
        inactivity_ms: 100,
        absolute_cap_ms: 1_000,
    };
    let positive = supervise_job(
        &job,
        &limits,
        &clock(100),
        &TestClock(100),
        &ProgressEvent::CpuDelta { delta_ms: 1 },
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("supervise");
    assert_eq!(positive, None);
    let row = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    assert!(
        row.fields.get("last_activity_at_ms") == Some(&json_u64(100)),
        "activity timestamp"
    );
    let zero = supervise_job(
        &job,
        &limits,
        &clock(200),
        &TestClock(200),
        &ProgressEvent::CpuDelta { delta_ms: 0 },
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("supervise");
    assert_eq!(zero, Some(JobTimeoutReason::TimeoutJobIdle));
}
#[test]
fn stop_refuses_unmatched_identity() {
    let lifecycle = FakeLifecycle::new(LivenessScript::Mismatch);
    let error = stop_job("job", &close_request("job"), &lifecycle).expect_err("mismatch");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "refusing stop for mismatched job identity");
    assert!(lifecycle.close_calls.lock().expect("calls").is_empty());
    let error = stop_job("", &close_request("job"), &lifecycle).expect_err("empty");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}
#[test]
fn stopped_and_missing_start_are_not_finalized() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &tree("owner"), &job, 0);
    store
        .update(JOBS_COLLECTION, "job", None, &mut |row| {
            row.fields.remove("started_at_ms");
            Ok(Some(row.clone()))
        })
        .expect("update");
    let error = supervise_job(
        &job,
        &default_job_limits(),
        &clock(30_000_000),
        &TestClock(30_000_000),
        &ProgressEvent::FileChange,
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect_err("missing start");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "job start time missing or invalid");
    store
        .update(JOBS_COLLECTION, "job", None, &mut |row| {
            row.fields
                .insert("status".to_string(), json_string("stopped"));
            Ok(Some(row.clone()))
        })
        .expect("update");
    let result = supervise_job(
        &job,
        &default_job_limits(),
        &clock(30_000_000),
        &TestClock(30_000_000),
        &ProgressEvent::FileChange,
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("stopped");
    assert_eq!(result, None);
    let row = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    assert_eq!(field_str(&row, "status"), Some("stopped".to_string()));
}
#[test]
fn output_activity_and_idle_boundary() {
    let store = FakeStore::default();
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let job = JobRecord {
        container_id: "container-1".to_string(),
        job_id: "job".to_string(),
        tree: tree("job-tree"),
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &tree("owner"), &job, 0);
    let limits = JobLimits {
        inactivity_ms: 1_000,
        absolute_cap_ms: 10_000,
    };
    let result = supervise_job(
        &job,
        &limits,
        &clock(999),
        &TestClock(999),
        &ProgressEvent::Output { bytes: 0 },
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("supervise");
    assert_eq!(result, None);
    let result = supervise_job(
        &job,
        &limits,
        &clock(1_000),
        &TestClock(1_000),
        &ProgressEvent::Output { bytes: 1 },
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("supervise");
    assert_eq!(result, None);
    let row = store
        .get(JOBS_COLLECTION, "job")
        .expect("get")
        .expect("row");
    assert!(
        row.fields.get("last_activity_at_ms") == Some(&json_u64(1_000)),
        "activity timestamp"
    );
    let result = supervise_job(
        &job,
        &limits,
        &clock(2_000),
        &TestClock(2_000),
        &ProgressEvent::Output { bytes: 0 },
        &mut |_| {},
        &store,
        &lifecycle,
    )
    .expect("supervise");
    assert_eq!(result, Some(JobTimeoutReason::TimeoutJobIdle));
}
#[test]
fn liveness_rejects_empty_job_id() {
    let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
    let close = close_request("other-tree");
    let request = TreeLivenessRequest {
        interface_revision: close.interface_revision,
        schema_version: close.schema_version,
        request_id: close.request_id,
        scope: close.scope,
        reason_code: close.reason_code,
        tree: close.tree,
        fresh: true,
        deadline: close.deadline,
    };
    let error = job_liveness("", &request, &lifecycle).expect_err("empty id");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "job id must not be empty");
}

#[test]
fn start_empty_command_is_rejected() {
    let backend = FakeBackend::new();
    let error = start_job(
        &[],
        &exec_request("job-1"),
        &default_job_limits(),
        &backend,
        &FakeStore::default(),
        &TestClock(0),
    )
    .expect_err("empty command");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "job command must not be empty");
}

#[test]
fn start_zero_idle_limit_is_rejected() {
    let backend = FakeBackend::new();
    let limits = JobLimits {
        inactivity_ms: 0,
        ..default_job_limits()
    };
    let cmd = vec!["sleep".to_string(), "3600".to_string()];
    let error = start_job(
        &cmd,
        &exec_request("job-1"),
        &limits,
        &backend,
        &FakeStore::default(),
        &TestClock(0),
    )
    .expect_err("zero limit");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "job limits must be positive");
}

#[test]
fn inactivity_boundaries() {
    let cases = [
        (1_000, 999, None),
        (1_000, 1_000, Some(JobTimeoutReason::TimeoutJobIdle)),
        (1_000, 1_001, Some(JobTimeoutReason::TimeoutJobIdle)),
        (999, 1_000, Some(JobTimeoutReason::TimeoutJobIdle)),
        (1_000, 1_000, Some(JobTimeoutReason::TimeoutJobIdle)),
        (1_001, 1_000, None),
    ];
    for (inactivity_ms, elapsed_ms, expected) in cases {
        let store = FakeStore::default();
        let lifecycle = FakeLifecycle::new(LivenessScript::Alive);
        let job = JobRecord {
            container_id: "container-1".to_string(),
            job_id: "job".to_string(),
            tree: tree("job-tree"),
            started_at: UNIX_EPOCH,
        };
        seed_running_job(&store, &tree("owner"), &job, 0);
        let limits = JobLimits {
            inactivity_ms,
            absolute_cap_ms: 10_000,
        };
        let result = supervise_job(
            &job,
            &limits,
            &clock(elapsed_ms),
            &TestClock(elapsed_ms),
            &ProgressEvent::Output { bytes: 0 },
            &mut |_| {},
            &store,
            &lifecycle,
        )
        .expect("supervise");
        assert_eq!(result, expected);
    }
}

#[test]
fn list_jobs_empty_store() {
    let store = FakeStore::default();
    let result = list_jobs(&tree("owner"), &store).expect("empty store");
    assert!(result.is_empty());
}

#[test]
fn start_refuses_wrong_project_before_spawn() {
    let backend = FakeBackend::new();
    let mut request = spawn_request("job-1");
    request.work.project_id = "other".to_string();
    let result = start_job(
        &["sleep".to_string(), "3600".to_string()],
        &request,
        &default_job_limits(),
        &backend,
        &FakeStore::default(),
        &TestClock(0),
    )
    .expect_err("scope");
    assert_eq!(result.code, ErrorCode::Forbidden);
    assert_eq!(result.message, "job project scope mismatch");
    assert_eq!(*backend.spawn_calls.lock().expect("calls"), 0);
    request.work.project_id = "project-1".to_string();
    let mut parent = tree("owner");
    parent.scope.project_id = Some("other".to_string());
    request.parent_tree = Some(parent);
    let error = start_job(
        &["sleep".to_string(), "3600".to_string()],
        &request,
        &default_job_limits(),
        &backend,
        &FakeStore::default(),
        &TestClock(0),
    )
    .expect_err("parent scope");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(*backend.spawn_calls.lock().expect("calls"), 0);
}

#[test]
fn start_refuses_missing_template_before_spawn() {
    let backend = FakeBackend::new();
    let mut request = spawn_request("job-1");
    request.argv_template_ref.clear();
    let result = start_job(
        &["sleep".to_string(), "3600".to_string()],
        &request,
        &default_job_limits(),
        &backend,
        &FakeStore::default(),
        &TestClock(0),
    )
    .expect_err("template");
    assert_eq!(result.code, ErrorCode::InvalidInput);
    assert_eq!(result.message, "job spawn request is incomplete");
    assert_eq!(*backend.spawn_calls.lock().expect("calls"), 0);
}

#[test]
fn process_group_assignment_roundtrips_in_stored_job() {
    let store = FakeStore::default();
    let mut owner = tree("owner-tree");
    owner.assignment_status = AssignmentStatus::ProcessGroup;
    let mut child = tree("job-tree");
    child.assignment_status = AssignmentStatus::ProcessGroup;
    let job = JobRecord {
        container_id: child.backend_invocation_id.clone(),
        job_id: "job-group".into(),
        tree: child,
        started_at: UNIX_EPOCH,
    };
    seed_running_job(&store, &owner, &job, 0);
    assert_eq!(list_jobs(&owner, &store).unwrap(), vec![job]);
}
