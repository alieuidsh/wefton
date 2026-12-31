use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::runner_svc::{
    DaemonStopReceipt, RunnerService, runner_service, stop_runner_with_policy,
};
use wefton_execution_ports::runner_host::{
    RunnerHostPort, RunnerTerminationOutcome as Outcome, RunnerTerminationPolicy as Policy,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord, VersionedPatch,
};
#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod fakes;
use fakes::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    None,
    Owner,
    Audit,
    AuditConflict,
}
fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}
fn owner_error() -> WeftonError {
    error(
        ErrorCode::Forbidden,
        "Runner launch denied",
        "injected_authorization_denied",
    )
}
fn audit_error() -> WeftonError {
    error(ErrorCode::IoError, "audit denied", "injected_audit_denied")
}
struct CountStore {
    failure: Failure,
    inner: Arc<MemState>,
}
impl StorePort for CountStore {
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.store.commit_batch(changes)
    }
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if c == "agents" && self.failure == Failure::Owner {
            return Err(owner_error());
        }
        self.inner.store.get(c, id)
    }
    fn list(
        &self,
        c: &str,
        f: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.store.list(c, f)
    }
    fn insert(
        &self,
        c: &str,
        r: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if c == "runner-audit" && self.failure == Failure::Audit {
            return Err(owner_error());
        }
        if c == "runner-audit" && self.failure == Failure::AuditConflict {
            return Err(error(
                ErrorCode::Conflict,
                "audit denied",
                "injected_audit_conflict",
            ));
        }
        self.inner.store.insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.store.update(c, id, v, f)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.store.update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.store.delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        f: &dyn Fn(&StoredRecord) -> bool,
        d: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.store.prune(c, f, d)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        f: &dyn Fn(&StoredRecord) -> bool,
        g: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner.store.archive_and_prune(c, a, f, g)
    }
    fn acquire_file_lock(
        &self,
        p: &std::path::Path,
        o: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.inner.store.acquire_file_lock(p, o)
    }
}

struct GuardState {
    inner: Arc<MemState>,
    store: CountStore,
}
impl StatePorts for GuardState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
}

struct Host {
    state: Arc<MemState>,
    start: Option<SystemTime>,
    outcome: Outcome,
    issuance_error: Mutex<Option<WeftonError>>,
    issued: std::sync::atomic::AtomicUsize,
    calls: Mutex<Vec<(Policy, Vec<StoredRecord>)>>,
}
impl RunnerHostPort for Host {
    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(audit_error())
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _: u32,
        _: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        Ok(self.start)
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<SystemTime>,
        policy: Policy,
        _: Duration,
    ) -> Result<Outcome, WeftonError> {
        let audits = self.state.store.list("runner-audit", &|_| true)?;
        self.calls.lock().unwrap().push((policy, audits));
        if let Some(error) = self.issuance_error.lock().unwrap().take() {
            return Err(error);
        }
        if self.outcome == Outcome::Terminated {
            self.issued
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(self.outcome)
    }
}
fn setup(
    failure: Failure,
    recorded: Option<u64>,
    observed: Option<u64>,
    outcome: Outcome,
) -> (RunnerService, Arc<MemState>, Arc<Host>) {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let mut fields = BTreeMap::from([
        ("wanted".into(), JsonValue::String("run".into())),
        ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
        (
            "holder_pid".into(),
            JsonValue::Number(JsonNumber::Unsigned(1000)),
        ),
        ("holder_started_ms".into(), JsonValue::Null),
    ]);
    if let Some(start) = recorded {
        fields.insert(
            "holder_started_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(start)),
        );
    }
    state
        .store
        .insert(
            "runner-control",
            &InsertRecord {
                id: "p".into(),
                fields,
            },
        )
        .unwrap();
    let host = Arc::new(Host {
        state: state.clone(),
        start: observed.map(|ms| UNIX_EPOCH + Duration::from_millis(ms)),
        outcome,
        issuance_error: Mutex::new(None),
        issued: std::sync::atomic::AtomicUsize::new(0),
        calls: Mutex::new(vec![]),
    });
    let guard = Arc::new(GuardState {
        inner: state.clone(),
        store: CountStore {
            inner: state.clone(),
            failure,
        },
    });
    let runner = runner_service(
        guard,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(FixedClock(UNIX_EPOCH + Duration::from_millis(200000))),
        Arc::new(SharedProbe {
            alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        }),
        host.clone(),
        Arc::new(NoProcess),
    );
    (runner, state, host)
}
fn stop(
    runner: &RunnerService,
    actor: &str,
    policy: Policy,
) -> Result<DaemonStopReceipt, WeftonError> {
    stop_runner_with_policy(runner, "p", actor, Duration::ZERO, policy)
}

#[test]
fn runner_owner_guard_forbidden() {
    let (runner, state, host) = setup(
        Failure::Owner,
        Some(10000),
        Some(10000),
        Outcome::Terminated,
    );
    assert_eq!(
        stop(&runner, "agent:leader", Policy::ForceUnconfirmedAudited),
        Err(owner_error())
    );
    assert_eq!(host.calls.lock().unwrap().len(), 0);
    assert_eq!(state.store.list("runner-audit", &|_| true).unwrap(), vec![]);
}
#[test]
fn runner_owner_guard_force_unconfirmed() {
    for (recorded, observed) in [(None, None), (Some(10000), None)] {
        let (runner, _, host) = setup(Failure::None, recorded, observed, Outcome::Terminated);
        assert_eq!(
            stop(&runner, "human:test", Policy::ForceUnconfirmedAudited),
            Ok(DaemonStopReceipt {
                stopped: false,
                reason: Some("pid_identity_unconfirmed".into()),
                method: "forced".into(),
                pid: Some(1000),
                children_not_stopped: vec![]
            })
        );
        let calls = host.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, Policy::ForceUnconfirmedAudited);
        assert_eq!(host.issued.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(calls[0].1.len(), 1);
        assert_eq!(
            calls[0].1[0].fields,
            BTreeMap::from([
                (
                    "action".into(),
                    JsonValue::String("runner.daemon_stop".into())
                ),
                ("actor".into(), JsonValue::String("human:test".into())),
                ("project_id".into(), JsonValue::String("p".into()))
            ])
        );
    }
}
#[test]
fn runner_owner_guard_force_mismatch() {
    for policy in [Policy::RequireConfirmed, Policy::ForceUnconfirmedAudited] {
        let (runner, _, host) = setup(
            Failure::None,
            Some(10000),
            Some(20001),
            Outcome::IdentityMismatch,
        );
        let mut mismatch = error(
            ErrorCode::Conflict,
            "the recorded pid belongs to a different process; refusing to stop it (reason: pid_identity_mismatch)",
            "pid_identity_mismatch",
        );
        mismatch
            .details
            .insert("pid".into(), JsonValue::Number(JsonNumber::Unsigned(1000)));
        assert_eq!(stop(&runner, "human:test", policy), Err(mismatch));
        assert_eq!(host.calls.lock().unwrap().len(), 0);
        let (runner, _, host) = setup(
            Failure::None,
            Some(10000),
            Some(10000),
            Outcome::IdentityMismatch,
        );
        assert_eq!(
            stop(&runner, "human:test", policy),
            Err(error(
                ErrorCode::Conflict,
                "the recorded pid belongs to a different process; refusing to stop it (reason: pid_identity_mismatch)",
                "pid_identity_mismatch"
            ))
        );
        let calls = host.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, policy);
        assert_eq!(host.issued.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
#[test]
fn runner_owner_guard_audit_refused() {
    let (runner, _, host) = setup(Failure::Audit, None, None, Outcome::Terminated);
    assert_eq!(
        stop(&runner, "human:test", Policy::ForceUnconfirmedAudited),
        Err(owner_error())
    );
    assert_eq!(host.calls.lock().unwrap().len(), 0);
}

#[test]
fn runner_owner_guard_audit_conflict_refused() {
    let (runner, _, host) = setup(Failure::AuditConflict, None, None, Outcome::Terminated);
    assert_eq!(
        stop(&runner, "human:test", Policy::ForceUnconfirmedAudited),
        Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "audit identifier space exhausted".into(),
            details: BTreeMap::new(),
        })
    );
    assert_eq!(host.calls.lock().unwrap().len(), 0);
}

#[test]
#[rustfmt::skip]
fn runner_owner_guard_host_errors() {
    for expected in [
        error(ErrorCode::Unsupported, "Runner tree termination unavailable", "runner_termination_unavailable"),
        error(ErrorCode::IoError, "Runner tree termination failed", "runner_termination_failed"),
    ] {
        let (runner, _, host) = setup(Failure::None, None, None, Outcome::Terminated);
        *host.issuance_error.lock().unwrap() = Some(expected.clone());
        assert_eq!(stop(&runner, "human:test", Policy::ForceUnconfirmedAudited), Err(expected));
        assert_eq!(host.calls.lock().unwrap().len(), 1);
        assert_eq!(host.issued.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
