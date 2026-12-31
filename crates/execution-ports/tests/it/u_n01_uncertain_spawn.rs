use std::collections::BTreeMap;
use wefton_contracts::{platform_records as pr, platform_tree_records as tree};
use wefton_execution_ports::process::{self, ProcessPort};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "refused".into(),
        details: BTreeMap::new(),
    }
}
#[derive(Default)]
struct Fixture {
    started: bool,
    controls: std::sync::Mutex<Vec<process::SpawnControls>>,
    closes: std::sync::Mutex<Vec<tree::TreeCloseRequest>>,
    waited: std::sync::atomic::AtomicBool,
    panic_on_wait: bool,
}
fn handle() -> process::ChildHandle {
    let tree = tree::ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 1,
        request_id: String::new(),
        scope: pr::PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: 1,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
        assignment_status: tree::AssignmentStatus::Unverified,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    };
    process::ChildHandle {
        tree,
        stdin: Box::new(std::io::sink()),
        stdout: Box::new(std::io::empty()),
        stderr: Box::new(std::io::empty()),
    }
}
impl ProcessPort for Fixture {
    fn wait_exit(
        &self,
        _tree: &tree::ProcessTreeIdentity,
        _deadline: &pr::PlatformDeadline,
    ) -> Result<Option<process::ChildExit>, WeftonError> {
        self.waited.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!self.panic_on_wait, "wait panic");
        Ok(None)
    }
    fn spawn_detached(
        &self,
        _request: &process::ProcessSpawnRequest,
    ) -> Result<tree::ProcessTreeIdentity, WeftonError> {
        Err(refusal())
    }
    fn spawn(
        &self,
        request: &process::ProcessSpawnRequest,
    ) -> Result<process::ChildHandle, WeftonError> {
        self.controls.lock().unwrap().push(request.controls.clone());
        if self.started {
            Ok(handle())
        } else {
            Err(refusal())
        }
    }
    fn check_fresh_identity(
        &self,
        _request: &tree::TreeLivenessRequest,
    ) -> Result<tree::TreeLivenessResult, WeftonError> {
        Err(refusal())
    }
    fn sample_activity(
        &self,
        _tree: &tree::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(refusal())
    }
    fn close_tree(
        &self,
        request: &tree::TreeCloseRequest,
    ) -> Result<tree::TreeCloseResult, WeftonError> {
        self.closes.lock().unwrap().push(request.clone());
        Err(refusal())
    }
}

fn request() -> process::ProcessSpawnRequest {
    process::ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: String::new(),
        argv: vec![],
        cwd: Default::default(),
        environment: Default::default(),
        deadline: pr::PlatformDeadline {
            operation_id: String::new(),
            phase: String::new(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: pr::ClockEvidence::Unconfirmed,
        },
    }
}

#[test]
fn default_spawn_outcomes_and_uncertainty() {
    let request = request();
    let started = Fixture {
        started: true,
        ..Default::default()
    }
    .spawn_owned(&request);
    assert!(started.is_started());
    assert!(matches!(started, process::SpawnOutcome::Started(_)));
    let refused = Fixture::default().spawn_owned(&request);
    assert!(!refused.is_started());
    assert!(matches!(refused, process::SpawnOutcome::Refused(error) if error.message == "refused"));
    let uncertain = process::SpawnOutcome::Uncertain {
        token: process::SpawnReconcileToken("fixture".into()),
        root_pid: None,
    };
    assert!(!uncertain.is_started());
}

#[test]
fn uncertain_outcome_keeps_owner_token_in_error() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let outcome = process::SpawnOutcome::Uncertain {
        token: process::SpawnReconcileToken("pending-token".into()),
        root_pid: Some(73),
    };
    let error = match outcome.into_result() {
        Err(error) => error,
        Ok(_) => panic!("uncertain spawn must not start"),
    };
    assert!(process::is_spawn_uncertain(&error));
    assert_eq!(
        error.details.get("spawn_reconcile_token"),
        Some(&JsonValue::String("pending-token".into()))
    );
    assert_eq!(
        error.details.get("root_pid"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(73)))
    );
}

#[test]
fn scripted_port_records_controls_and_purposes_round_trip() {
    use process::{CgroupPlacement, ControlFdPurpose, ControlFdRef, InheritedFd, SpawnControls};
    let purposes = [
        ControlFdPurpose::BwrapInfo,
        ControlFdPurpose::BwrapBlockFd,
        ControlFdPurpose::SeccompFilter,
        ControlFdPurpose::NamespaceFd,
    ];
    let controls = SpawnControls {
        stdio_null: false,
        cgroup: Some(CgroupPlacement {
            path: "/sys/fs/cgroup/test".into(),
        }),
        inherited_fds: purposes
            .iter()
            .enumerate()
            .map(|(i, purpose)| InheritedFd {
                target: i as u32 + 3,
                source: ControlFdRef(i as u64),
                purpose: purpose.clone(),
            })
            .collect(),
        systemd_scope_oom: false,
    };
    let request = process::ProcessSpawnRequest {
        command: "fake".into(),
        argv: vec![],
        cwd: Default::default(),
        environment: Default::default(),
        deadline: pr::PlatformDeadline {
            operation_id: String::new(),
            phase: String::new(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: pr::ClockEvidence::Unconfirmed,
        },
        controls: controls.clone(),
    };
    let fake = Fixture::default();
    let _ = fake.spawn(&request);
    let recorded = fake.controls.lock().unwrap();
    assert_eq!(recorded.as_slice(), &[controls]);
    assert_eq!(
        recorded[0]
            .inherited_fds
            .iter()
            .map(|fd| fd.purpose.clone())
            .collect::<Vec<_>>(),
        purposes
    );
}

#[test]
fn default_reconciliation_never_claims_absence() {
    let port = Fixture::default();
    let token = process::SpawnReconcileToken("unknown".into());
    for _ in 0..2 {
        assert!(matches!(
            port.reconcile_uncertain(&token),
            Ok(process::Reconciled::StillPending)
        ));
    }
}

fn panic_during_run(first_sample: bool, panic_on_wait: bool) {
    use std::sync::{Arc, atomic::Ordering};
    use wefton_execution_ports::bounded_run::{Elapsed, run_port_or_none_with_elapsed};
    let port = Arc::new(Fixture {
        started: true,
        panic_on_wait,
        ..Default::default()
    });
    let mut request = request();
    request.deadline.remaining_ms = 60_000;
    let observed = port.clone();
    let elapsed: Elapsed = Arc::new(move || {
        assert!(
            !first_sample && !observed.waited.load(Ordering::SeqCst),
            "clock panic"
        );
        std::time::Duration::ZERO
    });
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_port_or_none_with_elapsed(port.as_ref(), &request, &elapsed).unwrap();
    }))
    .unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>().copied(),
        Some(if panic_on_wait {
            "wait panic"
        } else {
            "clock panic"
        })
    );
    assert_eq!(port.controls.lock().unwrap().len(), 1);
    assert_eq!(port.waited.load(Ordering::SeqCst), !first_sample);
    let closes = port.closes.lock().unwrap();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].tree, handle().tree);
    assert_eq!(closes[0].mode, tree::TreeCloseMode::Cancel);
    assert!((1..=1000).contains(&closes[0].deadline.remaining_ms));
}

#[test]
fn pmg41_clock_panic_after_spawn() {
    panic_during_run(true, false);
}
#[test]
fn pmg41_clock_fails_during_cancel() {
    panic_during_run(false, false);
    panic_during_run(false, true);
}
