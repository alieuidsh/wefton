use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wefton_agents::runner_svc::{RunnerService, runner_service, runner_status, stop_runner};
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord, VersionedPatch,
};
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::*;

fn fixture(
    alive: bool,
    fail: bool,
    replacement: Option<StoredRecord>,
) -> (
    RunnerService,
    Arc<MemState>,
    Arc<RecordingHost>,
    Arc<AtomicUsize>,
    Arc<TestClock>,
) {
    let _ = (
        std::mem::size_of::<TestProbe>(),
        std::mem::size_of::<TestHost>(),
        std::mem::size_of::<UnknownHost>(),
        std::mem::size_of::<ReusedAfterTerminationHost>(),
        std::mem::size_of::<SharedProbe>(),
        std::mem::size_of::<ExitClock>(),
        std::mem::size_of::<TerminatingHost>(),
        std::mem::size_of::<LaunchHost>(),
        std::mem::size_of::<CrashProcess>(),
        std::mem::size_of::<ExpiringClock>(),
        std::mem::size_of::<WindowClock>(),
        std::mem::size_of::<DeadlineHost>(),
    );
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let host = Arc::new(RecordingHost {
        policies: Mutex::new(Vec::new()),
    });
    let writes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::new(CountState {
        inner: state.clone(),
        store: CountStore {
            inner: state.clone(),
            batch_store: None,
            writes: writes.clone(),
            replacement: Mutex::new(replacement),
        },
        audit: CountAudit {
            inner: state.clone(),
            writes: writes.clone(),
        },
    });
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: Mutex::new(Vec::new()),
    });
    let runner = runner_service(
        counted,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock.clone(),
        Arc::new(Probe { alive, fail }),
        host.clone(),
        Arc::new(NoProcess),
    );
    (runner, state, host, writes, clock)
}

struct CountStore {
    batch_store: Option<Arc<dyn StorePort>>,
    inner: Arc<MemState>,
    writes: Arc<AtomicUsize>,
    replacement: Mutex<Option<StoredRecord>>,
}
impl StorePort for CountStore {
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.batch_store
            .as_deref()
            .unwrap_or(&self.inner.store)
            .commit_batch(changes)
    }
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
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
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.store.insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if c == "runner-control"
            && let Some(mut record) = self.replacement.lock().unwrap().take()
        {
            record.version += 1;
            self.inner.store.put(c, record);
        }
        self.inner.store.update(c, id, v, f)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.store.update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.store.delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        f: &dyn Fn(&StoredRecord) -> bool,
        d: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.store.prune(c, f, d)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        f: &dyn Fn(&StoredRecord) -> bool,
        g: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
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
struct CountAudit {
    inner: Arc<MemState>,
    writes: Arc<AtomicUsize>,
}
impl wefton_state_ports::audit::AuditPort for CountAudit {
    fn read_tail(
        &self,
        n: usize,
        f: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        self.inner.audit().read_tail(n, f)
    }
    fn read_since(
        &self,
        n: u64,
        f: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        self.inner.audit().read_since(n, f)
    }
    fn append(
        &self,
        e: &wefton_state_ports::audit::SanitizedAuditEvent,
        f: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.audit().append(e, f)
    }
    fn verify(
        &self,
        o: &wefton_state_ports::audit::AuditVerifyOptions,
        f: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        self.inner.audit().verify(o, f)
    }
    fn archive(
        &self,
        r: &wefton_state_ports::audit::AuditArchiveRequest,
        f: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.audit().archive(r, f)
    }
}
struct CountState {
    inner: Arc<MemState>,
    store: CountStore,
    audit: CountAudit,
}
impl StatePorts for CountState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
}
fn record(id: &str, pairs: &[(&str, &str)]) -> StoredRecord {
    StoredRecord {
        id: id.into(),
        version: 1,
        fields: pairs
            .iter()
            .map(|(k, v)| ((*k).into(), JsonValue::String((*v).into())))
            .collect(),
    }
}

struct Probe {
    alive: bool,
    fail: bool,
}
impl wefton_execution_ports::process::LocalProbePort for Probe {
    fn probe_local_executable(
        &self,
        _: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "probe unavailable".into(),
            details: Default::default(),
        })
    }
    fn is_pid_alive(&self, _: u32) -> Result<bool, WeftonError> {
        if self.fail {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "probe failed".into(),
                details: Default::default(),
            })
        } else {
            Ok(self.alive)
        }
    }
}
fn pid_record(pid: Option<u64>, started: Option<u64>) -> StoredRecord {
    use wefton_foundation::core_error::JsonNumber;
    let mut r = record("p", &[("wanted", "run")]);
    r.fields
        .insert("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(1)));
    if let Some(n) = pid {
        r.fields.insert(
            "holder_pid".into(),
            JsonValue::Number(JsonNumber::Unsigned(n)),
        );
    }
    if let Some(n) = started {
        r.fields.insert(
            "holder_started_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(n)),
        );
    }
    r
}
fn seed(state: &MemState, pid: StoredRecord) {
    state.store.put("runner-control", pid);
    state.store.put(
        "agents",
        record(
            "leader",
            &[("projectId", "p"), ("status", "IDLE"), ("role", "leader")],
        ),
    );
    state.store.put(
        "agents",
        record(
            "worker",
            &[("projectId", "p"), ("status", "IDLE"), ("role", "worker")],
        ),
    );
    state.store.put(
        "leases",
        record(
            "p",
            &[
                ("leaderId", "leader"),
                ("expiresAt", "2099-01-01T00:00:00.000Z"),
            ],
        ),
    );
}
fn receipt(r: &wefton_agents::runner_svc::DaemonStopReceipt, pid: u32) {
    assert!(!r.stopped);
    assert_eq!(r.reason.as_deref(), Some("not_running"));
    assert_eq!(r.method, "graceful");
    assert_eq!(r.pid, Some(pid));
    assert_eq!(r.children_not_stopped, Vec::<String>::new());
}
fn checked_dead(actor: &str, started: Option<u64>, grace: Duration) -> bool {
    let (runner, state, host, writes, clock) = fixture(false, false, None);
    let before = pid_record(Some(2000), started);
    seed(&state, before.clone());
    let result = stop_runner(&runner, "p", actor, grace).unwrap();
    receipt(&result, 2000);
    let after = state.store.get_rec("runner-control", "p").unwrap();
    assert_eq!(
        after.fields.get("wanted"),
        Some(&JsonValue::String("stopped".into()))
    );
    assert_eq!(
        after.fields.get("holder_pid"),
        Some(&JsonValue::Null),
        "the dead holder is cleared in the same write"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert!(
        state.store.coll("runner-control").len() == 1,
        "the wish lives in the one control record"
    );
    assert!(
        state.store.coll("runner-audit").is_empty(),
        "no audit record"
    );
    assert_eq!(clock.sleeps.lock().unwrap().as_slice(), &[] as &[u64]);
    let status = runner_status(&runner, "p", "human:test").unwrap();
    assert_eq!(
        status.daemon.as_ref().map(|d| d.status.as_str()),
        Some("stopped")
    );
    assert_eq!(status.daemon.as_ref().map(|d| d.alive), Some(false));
    let again = stop_runner(&runner, "p", actor, Duration::ZERO).unwrap();
    assert!(!again.stopped);
    assert_eq!(again.reason.as_deref(), Some("not_running"));
    assert_eq!(again.pid, None, "the cleared holder names no process");
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    true
}
#[test]
fn dead_human() {
    assert!(checked_dead("human:test", Some(10000), Duration::ZERO));
}
#[test]
fn dead_leader() {
    assert!(checked_dead("agent:leader", Some(10000), Duration::ZERO));
}
#[test]
fn dead_without_identity() {
    assert!(checked_dead("human:test", None, Duration::ZERO));
}
fn replaced(replacement: StoredRecord) {
    let (runner, state, host, _, _) = fixture(false, false, Some(replacement.clone()));
    seed(&state, pid_record(Some(2000), Some(10000)));
    let receipt = stop_runner(&runner, "p", "human:test", Duration::ZERO).unwrap();
    let Some(JsonValue::Number(JsonNumber::Unsigned(expected))) =
        replacement.fields.get("holder_pid")
    else {
        panic!("replacement PID");
    };
    assert_eq!(receipt.pid, Some(u32::try_from(*expected).unwrap()));
    assert!(!receipt.stopped);
    assert!(host.policies.lock().unwrap().is_empty());
    let row = state.store.get_rec("runner-control", "p").unwrap();
    assert_eq!(row.fields["holder_pid"], JsonValue::Null);
    assert_eq!(row.fields["wanted"], JsonValue::String("stopped".into()));
}
#[test]
fn replaced_pid() {
    replaced(pid_record(Some(2001), Some(10000)));
}
#[test]
fn replaced_start() {
    replaced(pid_record(Some(2000), Some(10001)));
}
#[test]
fn denied_dead() {
    let (runner, state, host, writes, _) = fixture(false, false, None);
    let before = pid_record(Some(2000), Some(10000));
    seed(&state, before.clone());
    let err = stop_runner(&runner, "p", "agent:worker", Duration::ZERO).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(err.message, "runner access forbidden");
    assert!(
        err.details.get("reason") == Some(&JsonValue::String("runner_actor_not_main".into())),
        "denial reason"
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(before),
        "record unchanged"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
}
#[test]
fn probe_error() {
    let (runner, state, _, writes, _) = fixture(false, true, None);
    let before = pid_record(Some(2000), Some(10000));
    seed(&state, before.clone());
    let err = stop_runner(&runner, "p", "human:test", Duration::ZERO).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "probe failed");
    assert!(err.details.is_empty(), "details unchanged");
    assert!(
        state.store.get_rec("runner-control", "p") == Some(before),
        "record unchanged"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}
#[test]
fn missing_pid() {
    let (runner, state, _, writes, _) = fixture(false, false, None);
    let before = pid_record(None, Some(10000));
    seed(&state, before.clone());
    let r = stop_runner(&runner, "p", "human:test", Duration::ZERO).unwrap();
    assert!(!r.stopped);
    assert_eq!(r.reason.as_deref(), Some("not_running"));
    assert_eq!(r.pid, None);
    assert_eq!(
        state
            .store
            .get_rec("runner-control", "p")
            .and_then(|row| row.fields.get("wanted").cloned()),
        Some(JsonValue::String("stopped".into())),
        "a lonely stop still records the stopped wish"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1);
}
#[test]
fn live_control() {
    let (runner, state, host, _, _) = fixture(true, false, None);
    let before = pid_record(Some(2000), Some(10000));
    seed(&state, before.clone());
    let err = stop_runner(&runner, "p", "human:test", Duration::ZERO).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.message,
        "cannot confirm the recorded process identity; refusing to stop it (reason: pid_identity_unconfirmed)"
    );
    assert!(
        err.details.get("reason") == Some(&JsonValue::String("pid_identity_unconfirmed".into())),
        "termination refusal"
    );
    assert_eq!(
        state
            .store
            .get_rec("runner-control", "p")
            .and_then(|row| row.fields.get("holder_pid").cloned()),
        before.fields.get("holder_pid").cloned(),
        "the holder is still recorded after the refused termination"
    );
    assert_eq!(
        host.policies.lock().unwrap().as_slice(),
        &[wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed]
    );
}

#[test]
fn reconcile_grace_zero() {
    assert!(checked_dead("human:test", Some(10000), Duration::ZERO));
}
#[test]
fn reconcile_grace_positive() {
    assert!(checked_dead(
        "human:test",
        Some(10000),
        Duration::from_secs(1)
    ));
}
#[test]
fn reconcile_grace_below_max() {
    assert!(checked_dead(
        "human:test",
        Some(10000),
        Duration::new(u64::MAX, 999_999_998)
    ));
}
#[test]
fn reconcile_grace_max() {
    assert!(checked_dead("human:test", Some(10000), Duration::MAX));
}
fn invalid_pid(value: JsonValue) {
    let (runner, state, host, writes, _) = fixture(false, false, None);
    let mut before = pid_record(None, Some(10000));
    before.fields.insert("holder_pid".into(), value);
    seed(&state, before.clone());
    let result = stop_runner(&runner, "p", "human:test", Duration::ZERO).unwrap();
    assert!(!result.stopped);
    assert_eq!(result.reason.as_deref(), Some("not_running"));
    assert_eq!(
        result.pid, None,
        "an unparsable holder pid names no process"
    );
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    let _ = writes;
}
#[test]
fn pid_empty() {
    invalid_pid(JsonValue::String("".into()));
}
#[test]
fn pid_space() {
    invalid_pid(JsonValue::String(" ".into()));
}
#[test]
fn pid_null() {
    invalid_pid(JsonValue::Null);
}
#[test]
fn pid_bool() {
    invalid_pid(JsonValue::Bool(true));
}
#[test]
fn pid_object() {
    invalid_pid(JsonValue::Object(Default::default()));
}
#[test]
fn pid_unicode() {
    invalid_pid(JsonValue::String("λ".into()));
}
#[test]
fn pid_duplicate() {
    invalid_pid(JsonValue::String("20002000".into()));
}
fn boundary_pid(value: u64, expected: Option<u32>) {
    let (runner, state, _, writes, _) = fixture(false, false, None);
    let before = pid_record(Some(value), Some(10000));
    seed(&state, before.clone());
    let result = stop_runner(&runner, "p", "human:test", Duration::ZERO).unwrap();
    assert!(!result.stopped);
    assert_eq!(result.reason.as_deref(), Some("not_running"));
    assert_eq!(result.pid, expected, "the holder pid is never truncated");
    let after = state.store.get_rec("runner-control", "p").unwrap();
    assert_eq!(
        after.fields.get("wanted"),
        Some(&JsonValue::String("stopped".into())),
        "the stop records the stopped wish"
    );
    assert_eq!(
        after.fields.get("holder_pid"),
        Some(&JsonValue::Null),
        "a dead or unparsable holder is cleared"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1);
}
#[test]
fn pid_below_max() {
    boundary_pid(u64::from(u32::MAX) - 1, Some(u32::MAX - 1));
}
#[test]
fn pid_at_max() {
    boundary_pid(u64::from(u32::MAX), Some(u32::MAX));
}
#[test]
fn pid_above_max() {
    boundary_pid(u64::from(u32::MAX) + 1, None);
}
#[test]
fn pid_zero() {
    boundary_pid(0, Some(0));
}

pub(super) fn count_store_with_batch_store(batch_store: Arc<dyn StorePort>) -> impl StorePort {
    CountStore {
        inner: Arc::new(MemState {
            store: MemStore::default(),
        }),
        writes: Arc::new(AtomicUsize::new(0)),
        replacement: Mutex::new(None),
        batch_store: Some(batch_store),
    }
}
