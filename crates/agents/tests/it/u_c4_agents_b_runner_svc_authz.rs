use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wefton_agents::runner_svc::{
    RunnerRequest, RunnerService, run_daemon, run_runner_once, runner_service, runner_status,
    start_runner, stop_runner,
};
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord, VersionedPatch,
};
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::*;

fn fixture() -> (
    RunnerService,
    Arc<MemState>,
    Arc<RecordingHost>,
    Arc<AtomicUsize>,
) {
    fixture_with_probe(false)
}

fn fixture_with_probe(
    live: bool,
) -> (
    RunnerService,
    Arc<MemState>,
    Arc<RecordingHost>,
    Arc<AtomicUsize>,
) {
    let _ = (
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
        },
        audit: CountAudit {
            inner: state.clone(),
            writes: writes.clone(),
        },
    });
    let probe: Arc<dyn wefton_execution_ports::process::LocalProbePort> = if live {
        Arc::new(SharedProbe {
            alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        })
    } else {
        Arc::new(TestProbe {
            state: state.clone(),
            always_dead: false,
        })
    };
    let runner = runner_service(
        counted,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        probe,
        host.clone(),
        Arc::new(NoProcess),
    )
    .without_maintenance();
    (runner, state, host, writes)
}

struct CountStore {
    batch_store: Option<Arc<dyn StorePort>>,
    inner: Arc<MemState>,
    writes: Arc<AtomicUsize>,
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
fn setup() -> (
    RunnerService,
    Arc<MemState>,
    Arc<RecordingHost>,
    Arc<AtomicUsize>,
    StoredRecord,
) {
    setup_on(fixture())
}

fn setup_on(
    made: (
        RunnerService,
        Arc<MemState>,
        Arc<RecordingHost>,
        Arc<AtomicUsize>,
    ),
) -> (
    RunnerService,
    Arc<MemState>,
    Arc<RecordingHost>,
    Arc<AtomicUsize>,
    StoredRecord,
) {
    let (runner, state, host, writes) = made;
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
        "agents",
        record(
            "other",
            &[
                ("projectId", "other"),
                ("status", "IDLE"),
                ("role", "leader"),
            ],
        ),
    );
    state.store.put(
        "agents",
        record(
            "retired",
            &[
                ("projectId", "p"),
                ("status", "RETIRED"),
                ("role", "leader"),
            ],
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
    let pid = record("p", &[("wanted", "stopped")]);
    state.store.put("runner-control", pid.clone());
    (runner, state, host, writes, pid)
}

/// Like [`setup`], but the daemon reads as live: pid 2000, started at
/// 10000 (matching what RecordingHost reports), status running.
fn setup_live() -> (
    RunnerService,
    Arc<MemState>,
    Arc<RecordingHost>,
    Arc<AtomicUsize>,
    StoredRecord,
) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let (runner, state, host, writes, _) = setup_on(fixture_with_probe(true));
    let mut live = record("p", &[("status", "running")]);
    live.fields
        .insert("pid".into(), JsonValue::Number(JsonNumber::Unsigned(2000)));
    live.fields.insert(
        "processStartedAt".into(),
        JsonValue::Number(JsonNumber::Unsigned(10_000)),
    );
    state.store.put("runner-pid", live.clone());
    (runner, state, host, writes, live)
}
fn check_denied(stop: bool, actor: &str, reason: &str, name: &str) -> ErrorCode {
    let (runner, state, host, writes, pid) = setup();
    let error = if stop {
        stop_runner(&runner, "p", actor, Duration::ZERO).expect_err("denied")
    } else {
        runner_status(&runner, "p", actor).expect_err("denied")
    };
    assert_eq!(error.message, "runner access forbidden", "case {name}");
    assert!(
        error.details.get("reason") == Some(&JsonValue::String(reason.into())),
        "case {name}: unexpected refusal reason"
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "case {name}: PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0, "case {name}");
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[], "case {name}");
    assert_eq!(host.policies.lock().unwrap().len(), 0, "case {name}");
    error.code
}

#[test]
fn authz_denied_table() {
    struct Case {
        name: &'static str,
        stop: bool,
        actor: &'static str,
        reason: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "authz_stop_worker",
            stop: true,
            actor: "agent:worker",
            reason: "runner_actor_not_main",
        },
        Case {
            name: "authz_stop_other_project",
            stop: true,
            actor: "agent:other",
            reason: "runner_agent_project",
        },
        Case {
            name: "authz_stop_unknown",
            stop: true,
            actor: "agent:missing",
            reason: "runner_agent_unknown",
        },
        Case {
            name: "authz_stop_empty",
            stop: true,
            actor: "",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_stop_empty_human",
            stop: true,
            actor: "human:",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_stop_garbage",
            stop: true,
            actor: "garbage",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_stop_retired",
            stop: true,
            actor: "agent:retired",
            reason: "runner_agent_not_live",
        },
        Case {
            name: "authz_stop_spaces",
            stop: true,
            actor: "   ",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_stop_unicode",
            stop: true,
            actor: "λ",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_stop_duplicate",
            stop: true,
            actor: "agent:leaderagent:leader",
            reason: "runner_agent_unknown",
        },
        Case {
            name: "authz_status_worker",
            stop: false,
            actor: "agent:worker",
            reason: "runner_read_forbidden",
        },
        Case {
            name: "authz_status_other_project",
            stop: false,
            actor: "agent:other",
            reason: "runner_agent_project",
        },
        Case {
            name: "authz_status_unknown",
            stop: false,
            actor: "agent:missing",
            reason: "runner_agent_unknown",
        },
        Case {
            name: "authz_status_empty",
            stop: false,
            actor: "",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_status_empty_human",
            stop: false,
            actor: "human:",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_status_garbage",
            stop: false,
            actor: "garbage",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_status_retired",
            stop: false,
            actor: "agent:retired",
            reason: "runner_agent_not_live",
        },
        Case {
            name: "authz_status_spaces",
            stop: false,
            actor: "   ",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_status_unicode",
            stop: false,
            actor: "λ",
            reason: "runner_actor_invalid",
        },
        Case {
            name: "authz_status_duplicate",
            stop: false,
            actor: "agent:leaderagent:leader",
            reason: "runner_agent_unknown",
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        assert_eq!(
            check_denied(case.stop, case.actor, case.reason, case.name),
            ErrorCode::Forbidden,
            "case {}",
            case.name
        );
    }
}

#[test]
fn authz_model_claim_reads_and_stops_no_runner() {
    let (runner, _, _, _, _) = setup();
    assert!(runner_status(&runner, "p", "model:atlas").is_err());
    assert!(stop_runner(&runner, "p", "model:atlas", Duration::ZERO).is_err());
}

#[test]
fn authz_stop_human() {
    let (runner, _, host, writes, _) = setup();
    let result = stop_runner(&runner, "p", "human:test", Duration::ZERO).expect("allowed");
    assert!(!result.stopped);
    assert_eq!(result.reason.as_deref(), Some("not_running"));
    assert_eq!(result.method, "graceful");
    assert_eq!(result.pid, None);
    assert_eq!(result.children_not_stopped, Vec::<String>::new());
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_stop_leader() {
    let (runner, _, host, writes, _) = setup();
    let result = stop_runner(&runner, "p", "agent:leader", Duration::ZERO).expect("allowed");
    assert!(!result.stopped);
    assert_eq!(result.reason.as_deref(), Some("not_running"));
    assert_eq!(result.method, "graceful");
    assert_eq!(result.pid, None);
    assert_eq!(result.children_not_stopped, Vec::<String>::new());
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

fn start_request(actor: &str) -> RunnerRequest {
    RunnerRequest {
        project_id: "p".into(),
        actor: actor.into(),
        once: false,
        interval: Some(Duration::from_millis(10)),
        grace: None,
        paused: false,
        restart: None,
    }
}

/// REDTEAM L9: no direct start by a worker. The stop path authorizes
/// the actor; every start entry must do the same. (Queued work is the
/// separate, intended wake path: it runs as the runner itself and never
/// overrides a stop decision.)
#[test]
fn authz_start_worker_is_refused_like_stop() {
    for (actor, reason) in [
        ("agent:worker", "runner_actor_not_main"),
        ("agent:retired", "runner_agent_not_live"),
        ("agent:missing", "runner_agent_unknown"),
        ("garbage", "runner_actor_invalid"),
    ] {
        let (runner, state, _host, writes, pid) = setup();
        let error = start_runner(&runner, &start_request(actor)).expect_err("denied");
        assert_eq!(error.code, ErrorCode::Forbidden, "actor {actor}");
        assert!(
            error.details.get("reason") == Some(&JsonValue::String(reason.into())),
            "actor {actor}: unexpected refusal reason"
        );
        assert!(
            state.store.get_rec("runner-control", "p") == Some(pid),
            "actor {actor}: PID changed"
        );
        assert_eq!(writes.load(Ordering::SeqCst), 0, "actor {actor}");
    }
}

/// The live leader and a human may still start: authorization, not a lock.
#[test]
fn authz_start_leader_and_human_pass_authorization() {
    for actor in ["agent:leader", "human:test"] {
        let (runner, _state, _host, _writes, _pid) = setup();
        match start_runner(&runner, &start_request(actor)) {
            Ok(_) => {}
            Err(error) => assert!(
                error.code != ErrorCode::Forbidden,
                "actor {actor}: leader/human start was forbidden: {error:?}"
            ),
        }
    }
}

#[test]
fn authz_status_human() {
    let (runner, _, host, writes, _) = setup();
    let result = runner_status(&runner, "p", "human:test").expect("allowed");
    assert_eq!(
        result.daemon.as_ref().map(|d| d.status.as_str()),
        Some("stopped")
    );
    assert_eq!(result.daemon.as_ref().map(|d| d.pid), Some(0));
    assert_eq!(result.daemon.as_ref().map(|d| d.alive), Some(false));
    assert_eq!(result.tasks.open, 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_status_leader() {
    let (runner, _, host, writes, _) = setup();
    let result = runner_status(&runner, "p", "agent:leader").expect("allowed");
    assert_eq!(
        result.daemon.as_ref().map(|d| d.status.as_str()),
        Some("stopped")
    );
    assert_eq!(result.daemon.as_ref().map(|d| d.pid), Some(0));
    assert_eq!(result.daemon.as_ref().map(|d| d.alive), Some(false));
    assert_eq!(result.tasks.open, 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_stop_project_table() {
    struct Case {
        name: &'static str,
        project: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "authz_stop_project_empty",
            project: "",
        },
        Case {
            name: "authz_stop_project_spaces",
            project: "   ",
        },
        Case {
            name: "authz_stop_project_unicode",
            project: "λ",
        },
        Case {
            name: "authz_stop_project_duplicate",
            project: "pp",
        },
        Case {
            name: "authz_stop_project_unknown",
            project: "missing",
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let (runner, state, host, writes, pid) = setup();
        let error =
            stop_runner(&runner, case.project, "agent:leader", Duration::ZERO).expect_err("denied");
        assert_eq!(error.code, ErrorCode::Forbidden, "case {}", case.name);
        assert_eq!(
            error.message, "runner access forbidden",
            "case {}",
            case.name
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("runner_agent_project".into())),
            "case {}",
            case.name
        );
        assert!(
            state.store.get_rec("runner-control", "p") == Some(pid),
            "case {}: PID changed",
            case.name
        );
        assert_eq!(writes.load(Ordering::SeqCst), 0, "case {}", case.name);
        assert_eq!(
            host.policies.lock().unwrap().as_slice(),
            &[],
            "case {}",
            case.name
        );
        assert_eq!(host.policies.lock().unwrap().len(), 0, "case {}", case.name);
    }
}

#[test]
fn authz_stop_project_valid() {
    let (runner, state, host, writes, pid) = setup();
    let result = stop_runner(&runner, "p", "agent:leader", Duration::ZERO).expect("allowed");
    assert_eq!(result.reason.as_deref(), Some("not_running"));
    assert_eq!(result.method, "graceful");
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_status_project_table() {
    struct Case {
        name: &'static str,
        project: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "authz_status_project_empty",
            project: "",
        },
        Case {
            name: "authz_status_project_spaces",
            project: "   ",
        },
        Case {
            name: "authz_status_project_unicode",
            project: "λ",
        },
        Case {
            name: "authz_status_project_duplicate",
            project: "pp",
        },
        Case {
            name: "authz_status_project_unknown",
            project: "missing",
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let (runner, state, host, writes, pid) = setup();
        let error = runner_status(&runner, case.project, "agent:leader").expect_err("denied");
        assert_eq!(error.code, ErrorCode::Forbidden, "case {}", case.name);
        assert_eq!(
            error.message, "runner access forbidden",
            "case {}",
            case.name
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("runner_agent_project".into())),
            "case {}",
            case.name
        );
        assert!(
            state.store.get_rec("runner-control", "p") == Some(pid),
            "case {}: PID changed",
            case.name
        );
        assert_eq!(writes.load(Ordering::SeqCst), 0, "case {}", case.name);
        assert_eq!(
            host.policies.lock().unwrap().as_slice(),
            &[],
            "case {}",
            case.name
        );
        assert_eq!(host.policies.lock().unwrap().len(), 0, "case {}", case.name);
    }
}

#[test]
fn authz_status_project_valid() {
    let (runner, state, host, writes, pid) = setup();
    let result = runner_status(&runner, "p", "agent:leader").expect("allowed");
    assert_eq!(
        result.daemon.as_ref().map(|d| d.status.as_str()),
        Some("stopped")
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_stop_revoked() {
    let (runner, state, host, writes, pid) = setup();
    state.store.put(
        "agents",
        record(
            "leader",
            &[
                ("projectId", "p"),
                ("status", "REVOKED"),
                ("role", "leader"),
            ],
        ),
    );
    let error = stop_runner(&runner, "p", "agent:leader", Duration::ZERO).expect_err("denied");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "runner access forbidden");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runner_agent_not_live".into()))
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_stop_unknown_status() {
    let (runner, state, host, writes, pid) = setup();
    state.store.put(
        "agents",
        record(
            "leader",
            &[
                ("projectId", "p"),
                ("status", "MYSTERY"),
                ("role", "leader"),
            ],
        ),
    );
    let error = stop_runner(&runner, "p", "agent:leader", Duration::ZERO).expect_err("denied");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "runner access forbidden");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runner_agent_not_live".into()))
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_status_revoked() {
    let (runner, state, host, writes, pid) = setup();
    state.store.put(
        "agents",
        record(
            "leader",
            &[
                ("projectId", "p"),
                ("status", "REVOKED"),
                ("role", "leader"),
            ],
        ),
    );
    let error = runner_status(&runner, "p", "agent:leader").expect_err("denied");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "runner access forbidden");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runner_agent_not_live".into()))
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_status_unknown_status() {
    let (runner, state, host, writes, pid) = setup();
    state.store.put(
        "agents",
        record(
            "leader",
            &[
                ("projectId", "p"),
                ("status", "MYSTERY"),
                ("role", "leader"),
            ],
        ),
    );
    let error = runner_status(&runner, "p", "agent:leader").expect_err("denied");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "runner access forbidden");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runner_agent_not_live".into()))
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[test]
fn authz_stop_expired_leader_lease() {
    let (runner, state, host, writes, pid) = setup();
    state.store.put(
        "leases",
        record(
            "p",
            &[
                ("leaderId", "leader"),
                ("expiresAt", "1970-01-01T00:00:00.000Z"),
            ],
        ),
    );
    let error = stop_runner(&runner, "p", "agent:leader", Duration::ZERO)
        .expect_err("expired leader lease is forbidden");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "runner access forbidden");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runner_actor_not_main".into()))
    );
    assert!(
        state.store.get_rec("runner-control", "p") == Some(pid),
        "PID changed"
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(host.policies.lock().unwrap().as_slice(), &[]);
    assert_eq!(host.policies.lock().unwrap().len(), 0);
}

#[derive(Default)]
struct RecordingBatchStore {
    calls: std::sync::Mutex<Vec<(usize, usize)>>,
    fail: std::sync::atomic::AtomicBool,
}
impl StorePort for RecordingBatchStore {
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.calls
            .lock()
            .unwrap()
            .push((changes.as_ptr() as usize, changes.len()));
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "injected".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String("fixture".into()),
                )]),
            })
        } else {
            Ok(DurableCommit { value: () })
        }
    }
    fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
        panic!("unexpected get")
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        panic!("unexpected list")
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        panic!("unexpected insert")
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        panic!("unexpected update")
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        panic!("unexpected update_many")
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        panic!("unexpected delete")
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        panic!("unexpected prune")
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        panic!("unexpected archive")
    }
    fn commit_audited(
        &self,
        _: &[wefton_state_ports::store::AuditedChange],
        _: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        panic!("unexpected audited commit")
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        panic!("unexpected lock")
    }
}
#[test]
fn commit_batch_forwards_slice_and_outcome() {
    assert_batch_forwarding(|batch_store| CountStore {
        inner: Arc::new(MemState {
            store: MemStore::default(),
        }),
        writes: Arc::new(AtomicUsize::new(0)),
        batch_store: Some(batch_store),
    });
    assert_batch_forwarding(
        super::u_c4_agents_b_runner_svc_reconcile::count_store_with_batch_store,
    );
}

fn assert_batch_forwarding<S: StorePort>(wrap: impl FnOnce(Arc<dyn StorePort>) -> S) {
    let recording = Arc::new(RecordingBatchStore::default());
    let wrapper = wrap(recording.clone());
    let changes = [
        wefton_state_ports::store::AuditedChange::Delete {
            collection: "first".into(),
            id: "one".into(),
            version: 1,
        },
        wefton_state_ports::store::AuditedChange::Delete {
            collection: "second".into(),
            id: "two".into(),
            version: 2,
        },
    ];
    let receipt = wrapper.commit_batch(&changes).unwrap();
    assert_eq!(receipt.value, ());
    assert_eq!(
        recording.calls.lock().unwrap().as_slice(),
        &[(changes.as_ptr() as usize, changes.len())]
    );
    recording
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let error = wrapper.commit_batch(&changes).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert_eq!(error.message, "injected");
    assert_eq!(error.details.keys().collect::<Vec<_>>(), vec!["reason"]);
    assert!(
        matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(s)) if s == "fixture")
    );
    assert_eq!(
        recording.calls.lock().unwrap().as_slice(),
        &[
            (changes.as_ptr() as usize, changes.len()),
            (changes.as_ptr() as usize, changes.len())
        ]
    );
}

/// Who may start is asked before anything about a
/// running daemon is said. With a live daemon on record, an actor who
/// may not ask gets Forbidden, never Conflict and never the PID. The
/// positive control (a person hears AlreadyRunning) proves the daemon
/// reads as live.
#[test]
fn authz_start_and_daemon_refuse_before_liveness() {
    use wefton_foundation::core_error::JsonValue;
    for entry in ["start", "daemon"] {
        let (runner, _state, _host, writes, _pid) = setup_live();
        let error = match entry {
            "start" => start_runner(&runner, &start_request("agent:worker")).expect_err("denied"),
            _ => run_daemon(&runner, &start_request("agent:worker")).expect_err("denied"),
        };
        assert_eq!(error.code, ErrorCode::Forbidden, "entry {entry}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("runner_actor_not_main".into())),
            "entry {entry}"
        );
        assert!(
            !error.details.contains_key("pid"),
            "entry {entry}: PID leaked: {error:?}"
        );
        assert_eq!(writes.load(Ordering::SeqCst), 0, "entry {entry}");
        // Positive control: somebody who may ask gets past the actor check.
        let (runner, _state, _host, _writes, _pid) = setup_live();
        let heard = match entry {
            "start" => start_runner(&runner, &start_request("human:test")).map(|_| ()),
            _ => run_daemon(&runner, &start_request("human:test")),
        };
        assert!(
            heard
                .err()
                .is_none_or(|error| error.code != ErrorCode::Forbidden),
            "entry {entry}: a person was refused"
        );
    }
}

/// One round owns the daemon like a start, so a worker is refused.
#[test]
fn authz_run_once_and_restart_refuse_a_worker() {
    let (runner, state, _host, writes, pid) = setup();
    let mut once = start_request("agent:worker");
    once.once = true;
    let error = run_runner_once(&runner, &once).expect_err("denied");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runner_actor_not_main".into()))
    );
    assert!(state.store.get_rec("runner-control", "p") == Some(pid));
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}

/// Queued work wakes an idle-exited runner as the
/// runner itself. The service must not forbid that actor.
#[test]
fn authz_queued_work_actor_passes_authorization() {
    let (runner, _state, _host, _writes, _pid) = setup();
    match start_runner(&runner, &start_request("human:runner")) {
        Ok(_) => {}
        Err(error) => assert!(
            error.code != ErrorCode::Forbidden,
            "queued-work wake was forbidden: {error:?}"
        ),
    }
}
