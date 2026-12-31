use crate::common::{
    CallCounter, FakeEngine, FakeFilesystem, FakeLifecycle, FakePolicy, FakeProjects, FakeSignin,
    FakeUpdates, fresh_engine, policy_with_revision, sample_spawn_request, scope,
    start_lease_at_data_dir, state_over,
};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wefton_contracts::platform_policy_records::{LeaseResult, LeaseStatus};
use wefton_contracts::platform_records::{
    BackendProbeRequest, BackendProbeResult, BackendSpawnRequest,
};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_feature_ports::isolation::IsolationService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

struct RefusingEngine {
    inner: FakeEngine,
}

impl IsolationBackend for RefusingEngine {
    fn engine_command(
        &self,
        argv: &[String],
        timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.inner.engine_command(argv, timeout)
    }

    fn probe(&self, _request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "probe refused".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn spawn(
        &self,
        request: &BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.inner.spawn(request)
    }

    fn network_apply(
        &self,
        request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        self.inner.network_apply(request)
    }

    fn exec_bounded(
        &self,
        request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        self.inner.exec_bounded(request)
    }
}

fn granted_result() -> LeaseResult {
    LeaseResult {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: scope(),
        reason_code: String::new(),
        status: LeaseStatus::Granted,
        lease: None,
        owner_ref: None,
        operation_ref: None,
    }
}

struct Counted {
    fs: Arc<FakeFilesystem>,
    signin: Arc<FakeSignin>,
    policy: Arc<FakePolicy>,
    projects: Arc<FakeProjects>,
    updates: Arc<FakeUpdates>,
    lifecycle: Arc<FakeLifecycle>,
}

fn coordinator_with(
    engine: Arc<dyn IsolationBackend>,
) -> (wefton_isolation::launch::IsolationCoordinator, Counted) {
    let fs = Arc::new(FakeFilesystem::new(PathBuf::from("/d")));
    let signin = Arc::new(FakeSignin {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let policy = Arc::new(FakePolicy {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let projects = Arc::new(FakeProjects {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let updates = Arc::new(FakeUpdates {
        calls: CallCounter(Arc::new(Mutex::new(0))),
        last_request: Arc::new(Mutex::new(None)),
        answer: Arc::new(Mutex::new(Ok(granted_result()))),
    });
    let lifecycle = Arc::new(FakeLifecycle {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let coord = wefton_isolation::launch::isolation_coordinator(
        engine,
        Arc::new(state_over(Arc::clone(&fs))),
        signin.clone(),
        policy.clone(),
        projects.clone(),
        updates.clone(),
        lifecycle.clone(),
    );
    (
        coord,
        Counted {
            fs,
            signin,
            policy,
            projects,
            updates,
            lifecycle,
        },
    )
}

#[test]
fn e_start_lease_data_dir_empty() {
    let data_dir = PathBuf::new();
    let (lease, fs) = start_lease_at_data_dir(data_dir.clone());
    assert_eq!(lease.path(), data_dir.join("sandbox-hosts/adcd58d7.json"));
    assert!(fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
}

#[test]
fn e_start_lease_data_dir_blank() {
    let data_dir = PathBuf::from("   ");
    let (lease, fs) = start_lease_at_data_dir(data_dir.clone());
    assert_eq!(lease.path(), data_dir.join("sandbox-hosts/adcd58d7.json"));
    assert!(fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
}

#[test]
fn e_coord_state_no_port_call() {
    let (_coord, c) = coordinator_with(Arc::new(fresh_engine()));
    assert_eq!(*c.fs.port_calls.lock().unwrap(), 0);
}

#[test]
fn e_coord_signin_no_port_call() {
    let (_coord, c) = coordinator_with(Arc::new(fresh_engine()));
    assert_eq!(*c.signin.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_coord_policy_no_port_call() {
    let (_coord, c) = coordinator_with(Arc::new(fresh_engine()));
    assert_eq!(*c.policy.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_coord_projects_no_port_call() {
    let (_coord, c) = coordinator_with(Arc::new(fresh_engine()));
    assert_eq!(*c.projects.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_coord_updates_no_port_call() {
    let (_coord, c) = coordinator_with(Arc::new(fresh_engine()));
    assert_eq!(*c.updates.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_coord_lifecycle_no_port_call() {
    let (_coord, c) = coordinator_with(Arc::new(fresh_engine()));
    assert_eq!(*c.lifecycle.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_authorize_launch_probe_err_passes() {
    let (coord, _) = coordinator_with(Arc::new(RefusingEngine {
        inner: fresh_engine(),
    }));
    let request = sample_spawn_request(policy_with_revision(7, 3));
    let err = IsolationService::authorize_launch(&coord, &request)
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.message, "probe refused");
}
