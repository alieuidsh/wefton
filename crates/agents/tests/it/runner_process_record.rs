//! The runner process record used where one OS lock owns the runner: a
//! record that says `running` is checked against the process table, and a
//! dead or reused pid is set stopped (and audited) without touching any
//! process; a pid that cannot be queried follows the runner lock.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use wefton_agents::runner_svc::{
    RecordedRunner, RunnerRequest, authorize_runner_read, authorize_runner_run, reap_orphan_turns,
    reconcile_runner_record, record_runner_process, recorded_running_pid, runner_service,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, NoBackend, NoProcess, NoSessions, TestClock};

const PROJECT: &str = "p";
const SELF_PID: u32 = 1000;
const DEAD_PID: u32 = 2000;
const REUSED_PID: u32 = 3000;
const FOREIGN_PID: u32 = 4000;

/// Process start times by pid: this process, a dead pid, a pid now naming a
/// later process, and a pid of another account that cannot be queried.
struct PidHost;

impl wefton_execution_ports::runner_host::RunnerHostPort for PidHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        panic!("the record never starts a runner")
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(SELF_PID)
    }
    fn process_start_identity(
        &self,
        pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        match pid {
            SELF_PID => Ok(Some(UNIX_EPOCH + Duration::from_millis(10_000))),
            DEAD_PID => Ok(None),
            REUSED_PID => Ok(Some(UNIX_EPOCH + Duration::from_millis(99_000))),
            _ => Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "access denied".into(),
                details: BTreeMap::new(),
            }),
        }
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        panic!("the record never stops a process")
    }
}

/// Which pids the process table holds: this process, the reused pid (now
/// another process) and the other account's process.
struct PidProbe;

impl wefton_execution_ports::process::LocalProbePort for PidProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        panic!("the record never probes an executable")
    }
    fn is_pid_alive(&self, pid: u32) -> Result<bool, WeftonError> {
        Ok(matches!(pid, SELF_PID | REUSED_PID | FOREIGN_PID))
    }
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn fixture() -> (wefton_agents::runner_svc::RunnerService, Arc<MemState>) {
    let state = Arc::new(MemState {
        store: Default::default(),
    });
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let service = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(PidProbe),
        Arc::new(PidHost),
        Arc::new(NoProcess),
    );
    (service, state)
}

fn seed_running(state: &MemState, pid: u32, started_ms: u64) {
    state.store.put(
        "runner-pid",
        StoredRecord {
            id: PROJECT.into(),
            version: 1,
            fields: [
                ("pid", number(u64::from(pid))),
                ("processStartedAt", number(started_ms)),
                ("projectId", text(PROJECT)),
                ("actor", text("human:owner")),
                ("startedAt", text("1970-01-01T00:00:10.000Z")),
                ("intervalMs", number(10_000)),
                ("status", text("running")),
            ]
            .map(|(key, value)| (key.to_owned(), value))
            .into(),
        },
    );
}

fn status_of(state: &MemState) -> Option<(JsonValue, Option<JsonValue>)> {
    state.store.get_rec("runner-pid", PROJECT).map(|record| {
        (
            record.fields["status"].clone(),
            record.fields.get("stopReason").cloned(),
        )
    })
}

fn reconciled_audits(state: &MemState) -> usize {
    state
        .store
        .coll("runner-audit")
        .values()
        .filter(|record| record.fields.get("action") == Some(&text("runner.record_reconciled")))
        .count()
}

#[test]
fn a_dead_pid_is_set_stopped_and_audited() {
    let (service, state) = fixture();
    seed_running(&state, DEAD_PID, 10_000);
    // Even with the lock held by someone, a dead recorded pid is not live.
    let seen = reconcile_runner_record(&service, PROJECT, false);
    assert_eq!(seen.unwrap(), RecordedRunner::Gone { pid: DEAD_PID });
    assert_eq!(
        status_of(&state),
        Some((text("stopped"), Some(text("process_gone"))))
    );
    assert_eq!(reconciled_audits(&state), 1);
    // A second read changes nothing more.
    let again = reconcile_runner_record(&service, PROJECT, false);
    assert_eq!(
        again.unwrap(),
        RecordedRunner::Stopped {
            pid: Some(DEAD_PID)
        }
    );
    assert_eq!(reconciled_audits(&state), 1);
}

#[test]
fn a_reused_pid_is_set_stopped_without_touching_the_process() {
    let (service, state) = fixture();
    seed_running(&state, REUSED_PID, 10_000);
    let seen = reconcile_runner_record(&service, PROJECT, false);
    assert_eq!(seen.unwrap(), RecordedRunner::Gone { pid: REUSED_PID });
    assert_eq!(
        status_of(&state),
        Some((text("stopped"), Some(text("process_gone"))))
    );
}

#[test]
fn a_pid_that_cannot_be_queried_follows_the_runner_lock() {
    let (service, state) = fixture();
    seed_running(&state, FOREIGN_PID, 10_000);
    let held = reconcile_runner_record(&service, PROJECT, false);
    assert_eq!(held.unwrap(), RecordedRunner::Live { pid: FOREIGN_PID });
    assert_eq!(status_of(&state), Some((text("running"), None)));
    let free = reconcile_runner_record(&service, PROJECT, true);
    assert_eq!(free.unwrap(), RecordedRunner::Gone { pid: FOREIGN_PID });
    assert_eq!(
        status_of(&state),
        Some((text("stopped"), Some(text("process_gone"))))
    );
}

#[test]
fn a_live_runner_stays_running_and_unchanged() {
    let (service, state) = fixture();
    seed_running(&state, SELF_PID, 10_000);
    let seen = reconcile_runner_record(&service, PROJECT, false);
    assert_eq!(seen.unwrap(), RecordedRunner::Live { pid: SELF_PID });
    assert_eq!(
        state.store.get_rec("runner-pid", PROJECT).unwrap().version,
        1
    );
    assert_eq!(
        recorded_running_pid(&service, PROJECT).unwrap(),
        Some(SELF_PID)
    );
    assert_eq!(reconciled_audits(&state), 0);
}

#[test]
fn a_close_creation_time_or_a_free_lock_is_never_live() {
    let (service, state) = fixture();
    // The pid now names a process created 500 ms after the recorded one.
    seed_running(&state, SELF_PID, 10_500);
    assert_eq!(
        reconcile_runner_record(&service, PROJECT, false).unwrap(),
        RecordedRunner::Gone { pid: SELF_PID }
    );
    // The recorded process itself, but nobody holds the runner lock.
    seed_running(&state, SELF_PID, 10_000);
    assert_eq!(
        reconcile_runner_record(&service, PROJECT, true).unwrap(),
        RecordedRunner::Gone { pid: SELF_PID }
    );
    assert_eq!(reconciled_audits(&state), 2);
}

#[test]
fn the_runner_records_itself_running_then_stopped() {
    let (service, state) = fixture();
    assert_eq!(
        reconcile_runner_record(&service, PROJECT, true).unwrap(),
        RecordedRunner::Absent
    );
    let request = RunnerRequest {
        project_id: PROJECT.into(),
        actor: "human:owner".into(),
        once: true,
        interval: Some(Duration::from_secs(10)),
        grace: None,
        paused: false,
        restart: None,
    };
    record_runner_process(&service, &request, "running").unwrap();
    let record = state.store.get_rec("runner-pid", PROJECT).unwrap();
    assert_eq!(record.fields["pid"], number(u64::from(SELF_PID)));
    assert_eq!(record.fields["processStartedAt"], number(10_000));
    assert_eq!(
        reconcile_runner_record(&service, PROJECT, false).unwrap(),
        RecordedRunner::Live { pid: SELF_PID }
    );
    record_runner_process(&service, &request, "stopped").unwrap();
    assert_eq!(
        reconcile_runner_record(&service, PROJECT, true).unwrap(),
        RecordedRunner::Stopped {
            pid: Some(SELF_PID)
        }
    );
    assert_eq!(recorded_running_pid(&service, PROJECT).unwrap(), None);
}

#[test]
fn run_and_read_authority_does_not_come_from_a_worker_actor() {
    let (service, state) = fixture();
    for (id, role) in [("worker_a", "worker"), ("leader_a", "leader")] {
        state.store.put(
            "agents",
            StoredRecord {
                id: id.into(),
                version: 1,
                fields: [
                    ("projectId", text(PROJECT)),
                    ("role", text(role)),
                    ("status", text("IDLE")),
                ]
                .map(|(key, value)| (key.to_owned(), value))
                .into(),
            },
        );
    }
    let reason = |result: Result<(), WeftonError>| {
        result
            .unwrap_err()
            .details
            .get("reason")
            .cloned()
            .unwrap_or(JsonValue::Null)
    };
    assert!(authorize_runner_run(&service, PROJECT, "human:owner").is_ok());
    assert_eq!(
        reason(authorize_runner_run(&service, PROJECT, "agent:worker_a")),
        text("runner_actor_not_main")
    );
    assert_eq!(
        reason(authorize_runner_read(&service, PROJECT, "agent:worker_a")),
        text("runner_read_forbidden")
    );
    // A leader without a live lease may neither read nor run.
    assert_eq!(
        reason(authorize_runner_read(&service, PROJECT, "agent:leader_a")),
        text("runner_read_forbidden")
    );
    assert_eq!(
        reason(authorize_runner_run(&service, PROJECT, "agent:leader_a")),
        text("runner_actor_not_main")
    );
    assert_eq!(
        reason(authorize_runner_run(&service, PROJECT, "nobody")),
        text("runner_actor_invalid")
    );
}

fn seed_turn(state: &MemState, agent: &str, pid: u32, started_ms: u64) {
    state.store.put(
        "runner-running",
        StoredRecord {
            id: format!("{PROJECT}:{agent}"),
            version: 1,
            fields: [
                ("agent_id", text(agent)),
                ("message_id", text(&format!("msg_{agent}"))),
                ("pid", number(u64::from(pid))),
                ("process_started_at", number(started_ms)),
                ("project_id", text(PROJECT)),
                ("run_id", text(&format!("wake-run-{agent}"))),
                ("runtime", text("openai.codex")),
                ("started_ms", number(started_ms)),
            ]
            .map(|(key, value)| (key.to_owned(), value))
            .into(),
        },
    );
}

fn turn_rows(state: &MemState) -> Vec<String> {
    state.store.coll("runner-running").keys().cloned().collect()
}

#[test]
fn turns_of_a_runner_that_is_gone_are_not_shown_as_running() {
    let (service, state) = fixture();
    seed_running(&state, DEAD_PID, 10_000);
    seed_turn(&state, "dead_turn", DEAD_PID + 1, 10_100);
    seed_turn(&state, "reused_turn", REUSED_PID, 10_100);
    seed_turn(&state, "live_turn", SELF_PID, 10_000);
    assert_eq!(
        reconcile_runner_record(&service, PROJECT, true).unwrap(),
        RecordedRunner::Gone { pid: DEAD_PID }
    );
    // The runner lock is free: no runner owns these turns any more.
    assert_eq!(reap_orphan_turns(&service, PROJECT).unwrap(), 2);
    // A turn whose process is still there stays visible: status never hides
    // a live process.
    assert_eq!(turn_rows(&state), vec![format!("{PROJECT}:live_turn")]);
    assert_eq!(reap_orphan_turns(&service, PROJECT).unwrap(), 0);
}
