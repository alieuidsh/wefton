use super::*;
use std::sync::Mutex;
use wefton_contracts::{
    activity_event::ProcessActivitySample, platform_records as records,
    platform_tree_records as tree,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::WeftonError;

type R<T> = Result<T, WeftonError>;

#[test]
fn absent_stop_intent_revision_is_zero() {
    assert_eq!(stop_intent_revision_under_project_lock(), 0);
}

macro_rules! unused_port {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(fn $name(&self, $($arg: $ty),*) -> $ret { panic!("unexpected port call") })*
    };
}

struct TestClock;
impl wefton_execution_ports::clock::ClockPort for TestClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        unreachable!()
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        unreachable!()
    }
}

struct Fake {
    status: tree::TreeLivenessStatus,
    ambiguous: bool,
    slow: bool,
    calls: Mutex<Vec<u64>>,
}

impl ProcessPort for Fake {
    unused_port! {
        fn wait_exit(_tree: &tree::ProcessTreeIdentity, _deadline: &records::PlatformDeadline) -> R<Option<ChildExit>>;
        fn spawn_detached(_request: &ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity>;
        fn spawn(_request: &ProcessSpawnRequest) -> R<ChildHandle>;
        fn sample_activity(_tree: &tree::ProcessTreeIdentity) -> R<ProcessActivitySample>;
    }
    fn check_fresh_identity(
        &self,
        request: &tree::TreeLivenessRequest,
    ) -> R<tree::TreeLivenessResult> {
        assert!(request.fresh);
        self.calls
            .lock()
            .unwrap()
            .push(request.deadline.remaining_ms);
        if self.slow {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        Ok(tree::TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: self.status.clone(),
            evidence: vec![tree::OwnedScopeEvidence {
                owned_scope: request.tree.supervision_ref.clone(),
                evidence_ref: request.tree.mechanism_evidence_ref.clone(),
                observed_at: std::time::SystemTime::UNIX_EPOCH,
            }],
            cause: None,
        })
    }
    fn close_tree(&self, request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> {
        self.calls
            .lock()
            .unwrap()
            .push(request.deadline.remaining_ms);
        Ok(tree::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: tree::TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: if self.ambiguous {
                vec![]
            } else {
                vec![request.tree.supervision_ref.clone()]
            },
            unconfirmed_scopes: vec![],
            exit_code: None,
            signal: None,
            pending_operation_id: self.ambiguous.then(|| "pending".into()),
        })
    }
}

#[rustfmt::skip]
fn request() -> tree::TreeCloseRequest {
    let scope = records::PlatformScope { os: "linux".into(), user_identity: "u".into(), data_dir_identity: "d".into(), project_id: None };
    let identity = tree::ProcessTreeIdentity {
        interface_revision: "1".into(), schema_version: 1, request_id: "r".into(), scope: scope.clone(), reason_code: "test".into(),
        tree_id: "tree".into(), work_identity_ref: "work".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 1,
        root_start_identity: "start".into(), supervision_ref: "group".into(), supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
        assignment_status: tree::AssignmentStatus::Verified, mechanism_evidence_ref: "evidence".into(), lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invoke".into(), launch_version_ref: "version".into(),
        created_at: std::time::SystemTime::UNIX_EPOCH, last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    };
    tree::TreeCloseRequest {
        interface_revision: "1".into(), schema_version: 1, request_id: "r".into(), scope, reason_code: "test".into(),
        tree: identity, mode: tree::TreeCloseMode::Cancel, reason: "stop".into(), cancel_ref: String::new(),
        deadline: records::PlatformDeadline { operation_id: "op".into(), phase: "close".into(), remaining_ms: 30_000,
            absolute_not_after_utc: None, clock_evidence: records::ClockEvidence::Unconfirmed },
    }
}

#[rustfmt::skip]
fn fake(status: tree::TreeLivenessStatus, ambiguous: bool, slow: bool) -> Fake {
    Fake { status, ambiguous, slow, calls: Mutex::new(vec![]) }
}

#[test]
fn fresh_identity_close_ambiguity_and_deadline() {
    let req = request();
    let good = fake(tree::TreeLivenessStatus::AliveMatch, false, false);
    assert_eq!(
        liveness::tree_close(&good, &TestClock, &req).status,
        tree::TreeCloseStatus::VerifiedDead
    );
    let calls = good.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], 5_000);
    assert!(calls[1] <= 5_000 && calls[1] > 0);
    drop(calls);
    let mismatch = fake(tree::TreeLivenessStatus::IdentityMismatch, false, false);
    assert_eq!(
        liveness::tree_close(&mismatch, &TestClock, &req).status,
        tree::TreeCloseStatus::Refused
    );
    assert_eq!(mismatch.calls.lock().unwrap().len(), 1);
    let ambiguous = fake(tree::TreeLivenessStatus::AliveMatch, true, false);
    let held = liveness::tree_close(&ambiguous, &TestClock, &req);
    assert_eq!(held.status, tree::TreeCloseStatus::CleanupUnconfirmed);
    assert_eq!(held.pending_operation_id.as_deref(), Some("pending"));
    let slow = fake(tree::TreeLivenessStatus::AliveMatch, false, true);
    let mut deadline = req;
    deadline.deadline.remaining_ms = 1;
    assert_eq!(
        liveness::tree_close(&slow, &TestClock, &deadline).status,
        tree::TreeCloseStatus::CleanupUnconfirmed
    );
    assert_eq!(slow.calls.lock().unwrap().len(), 1);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CauseFresh {
    MatchAlive,
    SilentUnconfirmed,
    ToldUnconfirmed,
    WrongEnvelope,
    WrongEvidence,
    Fails,
    SlowMatch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CauseOwner {
    Answer(wefton_execution_ports::owner_process::OwnerProcessStatus),
    Fails,
}

struct CausePorts {
    fresh: CauseFresh,
    owner: CauseOwner,
}

impl ProcessPort for CausePorts {
    unused_port! {
        fn wait_exit(_tree: &tree::ProcessTreeIdentity, _deadline: &records::PlatformDeadline) -> R<Option<ChildExit>>;
        fn spawn_detached(_request: &ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity>;
        fn spawn(_request: &ProcessSpawnRequest) -> R<ChildHandle>;
        fn sample_activity(_tree: &tree::ProcessTreeIdentity) -> R<ProcessActivitySample>;
        fn close_tree(_request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult>;
    }
    fn check_fresh_identity(
        &self,
        request: &tree::TreeLivenessRequest,
    ) -> R<tree::TreeLivenessResult> {
        if self.fresh == CauseFresh::SlowMatch {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if self.fresh == CauseFresh::Fails {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "fresh look failed for Bearer secret-token-123".into(),
                details: Default::default(),
            });
        }
        let mut result = tree::TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: match self.fresh {
                CauseFresh::SilentUnconfirmed | CauseFresh::ToldUnconfirmed => {
                    tree::TreeLivenessStatus::Unconfirmed
                }
                _ => tree::TreeLivenessStatus::AliveMatch,
            },
            evidence: vec![tree::OwnedScopeEvidence {
                owned_scope: request.tree.supervision_ref.clone(),
                evidence_ref: request.tree.mechanism_evidence_ref.clone(),
                observed_at: std::time::SystemTime::UNIX_EPOCH,
            }],
            cause: if self.fresh == CauseFresh::ToldUnconfirmed {
                Some("the port said it could not tell".to_owned())
            } else {
                None
            },
        };
        if self.fresh == CauseFresh::WrongEnvelope {
            result.request_id = "another-request".into();
        }
        if self.fresh == CauseFresh::WrongEvidence {
            result.evidence = vec![tree::OwnedScopeEvidence {
                owned_scope: "elsewhere".into(),
                evidence_ref: "elsewhere".into(),
                observed_at: std::time::SystemTime::UNIX_EPOCH,
            }];
        }
        Ok(result)
    }
    fn probe_owner_process(
        &self,
        _pid: u32,
        _start_identity: &str,
        _deadline: &records::PlatformDeadline,
    ) -> R<wefton_execution_ports::owner_process::OwnerProcessStatus> {
        match self.owner {
            CauseOwner::Answer(status) => Ok(status),
            CauseOwner::Fails => Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "owner probe failed".into(),
                details: Default::default(),
            }),
        }
    }
}

struct StepClock {
    calls: Mutex<u64>,
}

impl wefton_execution_ports::clock::ClockPort for StepClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        unreachable!()
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        let first = *calls == 1;
        Box::new(move || {
            if first {
                std::time::Duration::from_millis(0)
            } else {
                std::time::Duration::from_millis(1_000_000_000)
            }
        })
    }
}

#[rustfmt::skip]
fn cause_request() -> tree::TreeLivenessRequest {
    let scope = records::PlatformScope { os: "linux".into(), user_identity: "u".into(), data_dir_identity: "d".into(), project_id: None };
    let identity = tree::ProcessTreeIdentity {
        interface_revision: "1".into(), schema_version: 1, request_id: "r".into(), scope: scope.clone(), reason_code: "test".into(),
        tree_id: "tree".into(), work_identity_ref: "work".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42,
        root_start_identity: "start".into(), supervision_ref: "group".into(), supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
        assignment_status: tree::AssignmentStatus::Verified, mechanism_evidence_ref: "evidence".into(), lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invoke".into(), launch_version_ref: "version".into(),
        created_at: std::time::SystemTime::UNIX_EPOCH, last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    };
    tree::TreeLivenessRequest {
        interface_revision: "1".into(), schema_version: 1, request_id: "r".into(), scope, reason_code: "test".into(),
        tree: identity, fresh: true,
        deadline: records::PlatformDeadline { operation_id: "op".into(), phase: "liveness".into(), remaining_ms: 5_000,
            absolute_not_after_utc: None, clock_evidence: records::ClockEvidence::Unconfirmed },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CauseScenario {
    InvalidRecord,
    ExpiredRequest,
    FailedLook,
    SlowLook,
    WrongEnvelope,
    WrongEvidence,
    SilentPort,
    ToldPort,
    DirectAlive,
    OwnerFails,
    OwnerSlow,
    OwnerUnconfirmed,
    OwnerDead,
    OwnerAlive,
}

#[test]
fn unconfirmed_liveness_names_its_cause() {
    use CauseFresh as Fresh;
    use CauseOwner as Owner;
    use wefton_execution_ports::owner_process::OwnerProcessStatus as OwnerStatus;
    let table: Vec<(CauseScenario, tree::TreeLivenessStatus, Option<&str>)> = vec![
        (
            CauseScenario::InvalidRecord,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the record names no process"),
        ),
        (
            CauseScenario::ExpiredRequest,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the deadline passed before the look was done"),
        ),
        (
            CauseScenario::FailedLook,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("Conflict: fresh look failed for Bearer ***"),
        ),
        (
            CauseScenario::SlowLook,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the deadline passed before the look was done"),
        ),
        (
            CauseScenario::WrongEnvelope,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the answer belongs to another request"),
        ),
        (
            CauseScenario::WrongEvidence,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the answer belongs to another request"),
        ),
        (
            CauseScenario::SilentPort,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the look could not confirm the recorded process"),
        ),
        (
            CauseScenario::ToldPort,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the port said it could not tell"),
        ),
        (
            CauseScenario::DirectAlive,
            tree::TreeLivenessStatus::AliveMatch,
            None,
        ),
        (
            CauseScenario::OwnerFails,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("IoError: owner probe failed"),
        ),
        (
            CauseScenario::OwnerSlow,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the deadline passed before the look was done"),
        ),
        (
            CauseScenario::OwnerUnconfirmed,
            tree::TreeLivenessStatus::Unconfirmed,
            Some("the look could not confirm the recorded process"),
        ),
        (
            CauseScenario::OwnerDead,
            tree::TreeLivenessStatus::Dead,
            None,
        ),
        (
            CauseScenario::OwnerAlive,
            tree::TreeLivenessStatus::AliveMatch,
            None,
        ),
    ];
    for (scenario, status, cause) in table {
        let mut request = cause_request();
        let fresh = match scenario {
            CauseScenario::WrongEnvelope => Fresh::WrongEnvelope,
            CauseScenario::WrongEvidence => Fresh::WrongEvidence,
            CauseScenario::FailedLook => Fresh::Fails,
            CauseScenario::SlowLook => Fresh::SlowMatch,
            CauseScenario::SilentPort
            | CauseScenario::OwnerFails
            | CauseScenario::OwnerSlow
            | CauseScenario::OwnerUnconfirmed
            | CauseScenario::OwnerDead
            | CauseScenario::OwnerAlive => Fresh::SilentUnconfirmed,
            CauseScenario::ToldPort => Fresh::ToldUnconfirmed,
            _ => Fresh::MatchAlive,
        };
        let owner = match scenario {
            CauseScenario::OwnerFails => Owner::Fails,
            CauseScenario::OwnerUnconfirmed => Owner::Answer(OwnerStatus::Unconfirmed),
            CauseScenario::OwnerDead => Owner::Answer(OwnerStatus::Dead),
            CauseScenario::OwnerAlive => Owner::Answer(OwnerStatus::AliveMatch),
            _ => Owner::Answer(OwnerStatus::Unconfirmed),
        };
        match scenario {
            CauseScenario::InvalidRecord => request.tree.tree_id.clear(),
            CauseScenario::ExpiredRequest => request.deadline.remaining_ms = 0,
            CauseScenario::SlowLook => request.deadline.remaining_ms = 1,
            _ => {}
        }
        let ports = CausePorts { fresh, owner };
        let step = StepClock {
            calls: Mutex::new(0),
        };
        let live = match scenario {
            CauseScenario::OwnerFails
            | CauseScenario::OwnerSlow
            | CauseScenario::OwnerUnconfirmed
            | CauseScenario::OwnerDead
            | CauseScenario::OwnerAlive => {
                if scenario == CauseScenario::OwnerSlow {
                    liveness::probe_tree_liveness(&ports, &step, &request)
                } else {
                    liveness::probe_tree_liveness(&ports, &TestClock, &request)
                }
            }
            _ => liveness::tree_liveness(&ports, &TestClock, &request),
        };
        assert_eq!(live.status, status, "status for {scenario:?}");
        assert_eq!(live.cause.as_deref(), cause, "cause for {scenario:?}");
        if scenario == CauseScenario::FailedLook {
            let text = live.cause.expect("failed look names its cause");
            assert!(text.contains("Conflict"), "code travels: {text}");
            assert!(text.contains("Bearer ***"), "secret scrubbed: {text}");
            assert!(
                !text.contains("secret-token-123"),
                "secret kept out: {text}"
            );
        }
        if scenario == CauseScenario::OwnerUnconfirmed {
            assert!(
                live.evidence.is_empty(),
                "unconfirmed owner clears evidence"
            );
        }
    }
}

#[test]
fn release_guard_refuses_registry_lock_alone() {
    use wefton_state_ports::store::{StatePorts, default_lock_options};
    let state = super::release_test_support::WiredState::new();
    let project = "project";
    let registry = super::registry::registry_lock_path(project);
    let held = state
        .store()
        .acquire_file_lock(&registry, &default_lock_options())
        .unwrap();
    let work = tree::WorkIdentity {
        interface_revision: String::new(),
        schema_version: 1,
        request_id: String::new(),
        scope: records::PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: Some(project.into()),
        },
        reason_code: String::new(),
        project_id: project.into(),
        agent_id: "agent".into(),
        run_id: String::new(),
        session_id: String::new(),
        turn_id: None,
        attempt_id: String::new(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: String::new(),
        mode: String::new(),
        context_identity_ref: String::new(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    assert!(
        super::SessionReleaseGuard::acquire(state.as_ref(), &work)
            .unwrap()
            .is_none()
    );
    drop(held);
    assert!(
        super::SessionReleaseGuard::acquire(state.as_ref(), &work)
            .unwrap()
            .is_some()
    );
}
