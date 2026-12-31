use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wefton_agents::runner_svc::{RunnerService, runner_service};
use wefton_execution_ports::runner_host::{RunnerHostPort, StartComparison};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::*;

const PID: u32 = 4242;
/// An old-form record: milliseconds of a wall-clock start time.
const RECORDED_MS: u64 = 1_700_000_000_000;
/// What the live query returns now: a start identity, not a time.
const CURRENT_MS: u64 = 140_000_000_000_000;
const NOW_MS: u64 = 10_000_000;

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unavailable".into(),
        details: BTreeMap::new(),
    }
}

struct VerdictHost {
    verdict: StartComparison,
}

impl RunnerHostPort for VerdictHost {
    fn compare_start(&self, _recorded_ms: u64, _current_ms: u64) -> Option<StartComparison> {
        Some(self.verdict)
    }
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(unavailable())
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(Some(
            std::time::UNIX_EPOCH + Duration::from_millis(CURRENT_MS),
        ))
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        Err(unavailable())
    }
}

struct RecordingProcess {
    signals: Mutex<Vec<(u32, bool)>>,
}

impl wefton_execution_ports::process::ProcessPort for RecordingProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
    fn signal_tree(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
        force: bool,
    ) -> Result<bool, WeftonError> {
        self.signals.lock().unwrap().push((target.pid(), force));
        Ok(true)
    }
    fn process_zombie(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }
}

struct AliveProbe;

impl wefton_execution_ports::process::LocalProbePort for AliveProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(unavailable())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(true)
    }
}

struct AtClock(u64);

impl wefton_execution_ports::clock::ClockPort for AtClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(self.0)
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn fixture(verdict: StartComparison) -> (RunnerService, Arc<RecordingProcess>, Arc<MemState>) {
    fixture_impl(verdict, NOW_MS, true)
}

fn fixture_impl(
    verdict: StartComparison,
    clock_now_ms: u64,
    preseed_notice: bool,
) -> (RunnerService, Arc<RecordingProcess>, Arc<MemState>) {
    let _ = (
        std::mem::size_of::<TestClock>(),
        std::mem::size_of::<TestProbe>(),
        std::mem::size_of::<TestHost>(),
        std::mem::size_of::<NoProcess>(),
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
        std::mem::size_of::<FixedClock>(),
    );
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    state.store.put(
        "runner-running",
        StoredRecord {
            id: "p:a1".into(),
            version: 1,
            fields: BTreeMap::from([
                ("project_id".into(), JsonValue::String("p".into())),
                ("agent_id".into(), JsonValue::String("a1".into())),
                ("pid".into(), unsigned(u64::from(PID))),
                ("process_started_at".into(), unsigned(RECORDED_MS)),
                ("last_activity_ms".into(), unsigned(0)),
                ("started_ms".into(), unsigned(0)),
            ]),
        },
    );
    if preseed_notice {
        // The stall notice is already on record, so the round goes straight to
        // the kill decision.
        state.store.put(
            "runner-escalation",
            StoredRecord {
                id: format!("p:stall:a1:{PID}:0"),
                version: 1,
                fields: BTreeMap::new(),
            },
        );
    }
    let process = Arc::new(RecordingProcess {
        signals: Mutex::new(Vec::new()),
    });
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(AtClock(clock_now_ms)),
        Arc::new(AliveProbe),
        Arc::new(VerdictHost { verdict }),
        process.clone(),
    );
    (runner, process, state)
}

#[test]
fn stall_kill_sends_no_signal_for_a_possible_identity() {
    let (runner, process, _) = fixture(StartComparison::Possible);
    wefton_agents::runner_svc::stall::stall_round(&runner, "p").unwrap();
    assert!(
        process.signals.lock().unwrap().is_empty(),
        "a record that only might name the process is not enough for a signal"
    );
}

#[test]
fn stall_kill_still_signals_a_proven_identity() {
    let (runner, process, _) = fixture(StartComparison::Same);
    wefton_agents::runner_svc::stall::stall_round(&runner, "p").unwrap();
    assert!(
        !process.signals.lock().unwrap().is_empty(),
        "a proven identity must still be signalled"
    );
}

#[test]
fn stall_notice_names_the_automatic_stop_and_the_earlier_command() {
    use wefton_state_ports::store::StorePort;
    // 40 minutes idle: past the 30-minute notice, before the 60-minute kill.
    let (runner, process, state) = fixture_impl(StartComparison::Same, 40 * 60 * 1_000, false);
    wefton_agents::runner_svc::stall::stall_round(&runner, "p").unwrap();
    assert!(
        process.signals.lock().unwrap().is_empty(),
        "no signal before the kill threshold"
    );
    let row = state
        .store
        .get("runner-escalation", &format!("p:stall:a1:{PID}:0"))
        .unwrap()
        .expect("the round records the stall notice");
    let text = match row.fields.get("text") {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("the notice carries its text: {other:?}"),
    };
    assert!(
        text.contains("will be stopped automatically at 60 min idle"),
        "the notice says when the runner stops it: {text}"
    );
    assert!(
        text.contains("to stop it earlier, run `wefton session stop --agent a1`"),
        "the notice says how to stop it earlier: {text}"
    );
    assert!(
        !text.contains("As project leader, run"),
        "the leader is not told to do the runner's stop: {text}"
    );
}
