use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
};
use wefton_agents::runner_svc::{
    LivenessReason, RunnerService, runner_service, session_turn_liveness,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord, VersionedPatch,
};
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::*;

struct LivenessStore {
    data: Arc<MemState>,
    writes: Arc<AtomicUsize>,
    fail_child_read: bool,
}
impl LivenessStore {
    fn reject_write<T>(&self) -> Result<T, WeftonError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(fixture_error())
    }
}
impl StorePort for LivenessStore {
    fn commit_batch(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.reject_write()
    }
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "audited commit not implemented".to_string(),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("audited_commit_not_implemented".to_string()),
            )]),
        })
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if self.fail_child_read && collection == "runner-child" {
            Err(fixture_error())
        } else {
            self.data.store.get(collection, id)
        }
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.reject_write()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.reject_write()
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.reject_write()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        self.reject_write()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.reject_write()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.reject_write()
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(fixture_error())
    }
}
struct LivenessState {
    data: Arc<MemState>,
    store: LivenessStore,
}
impl StatePorts for LivenessState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.data.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.data.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.data.credentials()
    }
}
struct LiveHost;
impl wefton_execution_ports::runner_host::RunnerHostPort for LiveHost {
    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(fixture_error())
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(4100)
    }
    fn process_start_identity(
        &self,
        pid: u32,
        _: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        assert_ne!(pid, 5100, "ended child identity must not be queried");
        Ok(Some(instant(1794528000000)))
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        Err(fixture_error())
    }
}
struct LiveProbe;
impl wefton_execution_ports::process::LocalProbePort for LiveProbe {
    fn probe_local_executable(
        &self,
        _: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(fixture_error())
    }
    fn is_pid_alive(&self, pid: u32) -> Result<bool, WeftonError> {
        assert_ne!(pid, 5100, "ended child must not be probed");
        Ok(true)
    }
}
struct CountClock {
    millis: Mutex<u64>,
    reads: AtomicUsize,
}
impl wefton_execution_ports::clock::ClockPort for CountClock {
    fn now(&self) -> SystemTime {
        self.reads.fetch_add(1, Ordering::SeqCst);
        instant(*self.millis.lock().unwrap())
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected sleep")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(fixture_error())
    }
}
fn instant(ms: u64) -> SystemTime {
    UNIX_EPOCH.checked_add(Duration::from_millis(ms)).unwrap()
}
fn fixture_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture child read failed".into(),
        details: BTreeMap::new(),
    }
}
fn fixture(
    fail: bool,
) -> (
    RunnerService,
    Arc<MemState>,
    Arc<CountClock>,
    Arc<AtomicUsize>,
) {
    let _ = (
        std::mem::size_of::<TestClock>(),
        std::mem::size_of::<TestProbe>(),
        std::mem::size_of::<TestHost>(),
        std::mem::size_of::<RecordingHost>(),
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
    let fields = [
        ("pid", JsonValue::Number(JsonNumber::Unsigned(4100))),
        (
            "processStartedAt",
            JsonValue::Number(JsonNumber::Unsigned(1794528000000)),
        ),
        ("projectId", JsonValue::String("project_a".into())),
        ("actor", JsonValue::String("human:fixture".into())),
        (
            "startedAt",
            JsonValue::String("2026-11-13T00:00:00.000Z".into()),
        ),
        ("intervalMs", JsonValue::Number(JsonNumber::Unsigned(10000))),
        ("status", JsonValue::String("running".into())),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect();
    state.store.put(
        "runner-pid",
        StoredRecord {
            id: "project_a".into(),
            version: 1,
            fields,
        },
    );
    let writes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::new(LivenessState {
        data: state.clone(),
        store: LivenessStore {
            data: state.clone(),
            writes: writes.clone(),
            fail_child_read: fail,
        },
    });
    let clock = Arc::new(CountClock {
        millis: Mutex::new(1794542400000),
        reads: AtomicUsize::new(0),
    });
    let runner = runner_service(
        counted,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock.clone(),
        Arc::new(LiveProbe),
        Arc::new(LiveHost),
        Arc::new(NoProcess),
    );
    (runner, state, clock, writes)
}
fn turn(epoch: Option<&str>) -> CurrentTurn {
    CurrentTurn {
        turn_id: "turn_a".into(),
        session_id: "session_a".into(),
        message_id: "message_a".into(),
        started_at: instant(1794542400000),
        last_event_at: None,
        write: false,
        run_id: None,
        owner_epoch: epoch.map(str::to_owned),
    }
}
fn agent() -> AgentRecord {
    AgentRecord {
        id: "agent_a".into(),
        project_id: "project_a".into(),
        name: None,
        role: wefton_policy_rules::rbac::AgentRole::Worker,
        runtime_plugin_id: "r".into(),
        model_id: None,
        model_selection: ModelSelection {
            model: ModelSelectionSource::Route,
            effort: ModelSelectionSource::Route,
        },
        effort: None,
        parent_agent_id: None,
        spawned_by_agent_id: None,
        permissions: vec![],
        worktree: None,
        worktree_of: None,
        purpose: None,
        options: None,
        refs: vec![],
        status: AgentStatus::Busy,
        created_at: std::time::UNIX_EPOCH,
        current_turn: None,
        retired_at: None,
        retired_by: None,
    }
}
fn verdict(runner: &RunnerService, epoch: Option<&str>) -> (bool, bool, Option<LivenessReason>) {
    let v = session_turn_liveness(runner, "project_a", &agent(), &turn(epoch)).unwrap();
    (v.alive, v.definitive, v.reason)
}
fn unknown() -> (bool, bool, Option<LivenessReason>) {
    (false, false, Some(LivenessReason::NoLiveSessionRecord))
}
#[test]
fn same_epoch_absent_at_three_clocks() {
    let (runner, _, clock, writes) = fixture(false);
    for ms in [1794542399000, 1794542400000, 1794542401000] {
        *clock.millis.lock().unwrap() = ms;
        assert_eq!(
            verdict(&runner, Some("runner:4100:1794528000000")),
            unknown()
        );
    }
    assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}
#[test]
fn legacy_epoch_absent_at_three_clocks() {
    let (runner, _, clock, writes) = fixture(false);
    for ms in [1794542399000, 1794542400000, 1794542401000] {
        *clock.millis.lock().unwrap() = ms;
        assert_eq!(verdict(&runner, None), unknown());
    }
    assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}
#[test]
fn absent_record_with_other_epoch_stays_unknown_until_settlement_lands() {
    let (runner, _, clock, writes) = fixture(false);
    for ms in [1794542399000, 1794542400000, 1794542401000] {
        *clock.millis.lock().unwrap() = ms;
        assert_eq!(
            verdict(&runner, Some("runner:4000:1794520000000")),
            unknown()
        );
    }
    assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}
#[test]
fn clock_steps_do_not_change_absent_verdict() {
    let (runner, _, clock, writes) = fixture(false);
    for epoch in [
        Some("runner:4100:1794528000000"),
        None,
        Some("runner:4000:1794520000000"),
    ] {
        for ms in [1794542401000, 1794542399000, 1794542401000] {
            *clock.millis.lock().unwrap() = ms;
            assert_eq!(verdict(&runner, epoch), unknown());
        }
    }
    assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}
#[test]
fn child_read_error_is_propagated() {
    let (runner, _, clock, writes) = fixture(true);
    let error = session_turn_liveness(
        &runner,
        "project_a",
        &agent(),
        &turn(Some("runner:4100:1794528000000")),
    )
    .unwrap_err();
    assert!(error == fixture_error(), "exact child read error");
    assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}
#[test]
fn ended_record_remains_definitive() {
    let (runner, state, clock, writes) = fixture(false);
    let fields = [
        ("status", JsonValue::String("ended".into())),
        ("outcome", JsonValue::Null),
        ("pid", JsonValue::Number(JsonNumber::Unsigned(5100))),
        (
            "started_at",
            JsonValue::Number(JsonNumber::Unsigned(1794542399000)),
        ),
        (
            "process_started_at",
            JsonValue::Number(JsonNumber::Unsigned(1794542390000)),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect();
    state.store.put(
        "runner-child",
        StoredRecord {
            id: "project_a:agent_a".into(),
            version: 1,
            fields,
        },
    );
    assert_eq!(
        verdict(&runner, Some("runner:4100:1794528000000")),
        (false, true, Some(LivenessReason::SessionEnded))
    );
    assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}

#[test]
fn absent_record_epoch_text_table() {
    const CASES: &[(&str, &str)] = &[
        ("absent_record_with_empty_epoch_text_stays_unknown", ""),
        (
            "absent_record_with_whitespace_epoch_text_stays_unknown",
            "   ",
        ),
        (
            "absent_record_with_misshaped_epoch_text_stays_unknown",
            "runner:4100",
        ),
        (
            "absent_record_with_non_ascii_epoch_text_stays_unknown",
            "runner:\u{ff14}100:1794528000000",
        ),
    ];
    for (name, epoch) in CASES {
        let _case_name = crate::CaseName(name);
        let (runner, _, clock, writes) = fixture(false);
        assert_eq!(verdict(&runner, Some(epoch)), unknown(), "case {name}");
        assert_eq!(clock.reads.load(Ordering::SeqCst), 0, "case {name}");
        assert_eq!(writes.load(Ordering::SeqCst), 0, "case {name}");
    }
}

#[test]
fn commit_batch_is_a_single_rejected_write() {
    let data = Arc::new(MemState {
        store: MemStore::default(),
    });
    let writes = Arc::new(AtomicUsize::new(0));
    let store = LivenessStore {
        data,
        writes: writes.clone(),
        fail_child_read: false,
    };
    let error = store.commit_batch(&[]).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "fixture child read failed");
    assert!(error.details.is_empty());
    assert_eq!(writes.load(Ordering::SeqCst), 1);
}
