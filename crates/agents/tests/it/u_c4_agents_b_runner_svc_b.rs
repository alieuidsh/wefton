use std::sync::Arc;
use wefton_agents::runner_svc::{RunnerRequest, runner_service};
#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{
    CrashProcess, LaunchHost, MemState, MemStore, NoBackend, NoSessions, TestProbe,
};

#[test]
fn audit_fixture_reads_seeded_events_in_order() {
    let store = MemStore::default();
    for seq in [1, 2] {
        store.push_audit(wefton_state_ports::audit::AuditRecord {
            seq,
            ts: std::time::UNIX_EPOCH,
            actor: "human:test".into(),
            action: "fixture".into(),
            scope: wefton_foundation::core_error::JsonValue::Null,
            correlation_id: wefton_foundation::core_error::JsonValue::Null,
            data: wefton_foundation::core_error::JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        });
    }
    let events = wefton_state_ports::audit::AuditPort::read_since(&store, 1, &mut |_| {})
        .expect("audit fixture should be readable");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].seq, 2);
    assert!(events[0].action == "fixture", "audit action must match");
}

fn e36_time(ms: u64) -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
    std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_millis(ms))
        .ok_or_else(|| wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "fixture time is out of range".into(),
            details: std::collections::BTreeMap::new(),
        })
}

fn e36_runner(
    state: Arc<MemState>,
    time: std::time::SystemTime,
) -> wefton_agents::runner_svc::RunnerService {
    runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(runner_svc_fakes::FixedClock(time)),
        Arc::new(TestProbe {
            state,
            always_dead: true,
        }),
        Arc::new(LaunchHost),
        Arc::new(CrashProcess::default()),
    )
}
fn e36_event(
    state: &MemState,
    seq: u64,
    action: &str,
    data: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) {
    use wefton_foundation::core_error::JsonValue;
    state
        .store
        .push_audit(wefton_state_ports::audit::AuditRecord {
            seq,
            ts: e36_time(1_794_546_000_000).expect("fixture time"),
            actor: "human:x".into(),
            action: action.into(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Object(data),
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        });
}
fn e36_quota_data(
    project: &str,
    reset: wefton_foundation::core_error::JsonValue,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    use wefton_foundation::core_error::JsonValue as J;
    std::collections::BTreeMap::from([
        ("projectId".into(), J::String(project.into())),
        ("agentId".into(), J::String("a1".into())),
        ("agentName".into(), J::String("a1".into())),
        ("runtime".into(), J::String("rt.x".into())),
        ("pool".into(), J::String("subscription".into())),
        ("text".into(), J::String("quota".into())),
        ("resets_at".into(), reset),
    ])
}
fn e36_clear_data(
    project: Option<&str>,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    use wefton_foundation::core_error::JsonValue as J;
    let mut data = std::collections::BTreeMap::from([
        ("runtime".into(), J::String("rt.x".into())),
        ("agentId".into(), J::String("a1".into())),
    ]);
    if let Some(project) = project {
        data.insert("projectId".into(), J::String(project.into()));
    }
    data
}

#[test]
fn e36_runner_pid_golden_read() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue as J};
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    state.store.put(
        "runner-control",
        wefton_state_ports::store::StoredRecord {
            id: "p1".into(),
            version: 1,
            fields: std::collections::BTreeMap::from([
                ("wanted".into(), J::String("run".into())),
                ("epoch".into(), J::Number(JsonNumber::Unsigned(3))),
                ("holder_pid".into(), J::Number(JsonNumber::Unsigned(123))),
                ("holder_started_ms".into(), J::Null),
                ("holder_actor".into(), J::String("human:x".into())),
                (
                    "holder_started_at".into(),
                    J::String("2026-11-13T04:00:00.000Z".into()),
                ),
                (
                    "holder_interval_ms".into(),
                    J::Number(JsonNumber::Unsigned(1000)),
                ),
            ]),
        },
    );
    let runner = e36_runner(state, e36_time(1_794_546_000_000).expect("fixture time"));
    let result =
        wefton_agents::runner_svc::runner_status(&runner, "p1", "human:x").expect("status");
    let daemon = result.daemon.expect("daemon record");
    assert_eq!(daemon.pid, 123);
    assert!(daemon.status == "running", "daemon status");
    assert_eq!(
        daemon.started_at,
        e36_time(1_794_542_400_000).expect("fixture time")
    );
}

#[test]
fn e36_quota_fold_held_until_reset() {
    use wefton_foundation::core_error::JsonValue as J;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    e36_event(
        &state,
        1,
        "runtime.quota_exhausted",
        e36_quota_data("p1", J::String("2026-11-13T06:00:00.000Z".into())),
    );
    let status = wefton_agents::runner_svc::runner_status(
        &e36_runner(
            state.clone(),
            e36_time(1_794_546_000_000).expect("fixture time"),
        ),
        "p1",
        "human:x",
    )
    .expect("status");
    assert_eq!(status.quota.exhausted.len(), 1);
    let row = &status.quota.exhausted[0];
    assert!(row.runtime == "rt.x", "runtime");
    assert!(row.pool == "subscription", "pool");
    assert!(row.agent_id == "a1", "agent");
    assert!(row.agent_name == "a1", "agent name");
    assert_eq!(
        row.resets_at,
        Some(e36_time(1_794_549_600_000).expect("fixture time"))
    );
    let after = wefton_agents::runner_svc::runner_status(
        &e36_runner(state, e36_time(1_794_549_600_001).expect("fixture time")),
        "p1",
        "human:x",
    )
    .expect("status");
    assert!(after.quota.exhausted.is_empty(), "quota expires");
}

#[test]
fn e36_quota_null_reset_held_until_cleared() {
    use wefton_foundation::core_error::JsonValue as J;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    e36_event(
        &state,
        1,
        "runtime.quota_exhausted",
        e36_quota_data("p1", J::Null),
    );
    let runner = e36_runner(
        state.clone(),
        e36_time(1_794_549_600_001).expect("fixture time"),
    );
    let before =
        wefton_agents::runner_svc::runner_status(&runner, "p1", "human:x").expect("status");
    assert_eq!(before.quota.exhausted.len(), 1);
    assert!(before.quota.exhausted[0].runtime == "rt.x", "runtime held");
    assert_eq!(before.quota.exhausted[0].resets_at, None);
    e36_event(
        &state,
        2,
        "runtime.quota_cleared",
        e36_clear_data(Some("p1")),
    );
    let after = wefton_agents::runner_svc::runner_status(&runner, "p1", "human:x").expect("status");
    assert!(after.quota.exhausted.is_empty(), "quota cleared");
}

#[test]
fn e36_quota_clear_without_project_releases_nothing() {
    use wefton_foundation::core_error::JsonValue as J;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    e36_event(
        &state,
        1,
        "runtime.quota_exhausted",
        e36_quota_data("p1", J::Null),
    );
    e36_event(&state, 2, "runtime.quota_cleared", e36_clear_data(None));
    let status = wefton_agents::runner_svc::runner_status(
        &e36_runner(state, e36_time(1_794_549_600_001).expect("fixture time")),
        "p1",
        "human:x",
    )
    .expect("status");
    assert_eq!(status.quota.exhausted.len(), 1);
    assert!(
        status.quota.exhausted[0].runtime == "rt.x",
        "unscoped clear ignored"
    );
}

#[test]
fn e36_quota_other_project_holds_nothing() {
    use wefton_foundation::core_error::JsonValue as J;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    e36_event(
        &state,
        1,
        "runtime.quota_exhausted",
        e36_quota_data("p2", J::String("2026-11-13T06:00:00.000Z".into())),
    );
    let status = wefton_agents::runner_svc::runner_status(
        &e36_runner(state, e36_time(1_794_546_000_000).expect("fixture time")),
        "p1",
        "human:x",
    )
    .expect("status");
    assert!(status.quota.exhausted.is_empty(), "other project ignored");
}

#[test]
fn e36_quota_store_record_ignored() {
    use wefton_foundation::core_error::JsonValue as J;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    state.store.put(
        "runner-quota",
        wefton_state_ports::store::StoredRecord {
            id: "p1".into(),
            version: 1,
            fields: std::collections::BTreeMap::from([(
                "exhausted".into(),
                J::Array(vec![J::Object(e36_quota_data(
                    "p1",
                    J::String("2026-11-13T06:00:00.000Z".into()),
                ))]),
            )]),
        },
    );
    let status = wefton_agents::runner_svc::runner_status(
        &e36_runner(state, e36_time(1_794_546_000_000).expect("fixture time")),
        "p1",
        "human:x",
    )
    .expect("status");
    assert!(
        status.quota.exhausted.is_empty(),
        "store quota exhausted is ignored"
    );
}

#[test]
fn e36_running_record_u64_max_started_at_is_total() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::StoredRecord;

    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    state.store.put(
        "runner-running",
        StoredRecord {
            id: "session-1".into(),
            version: 1,
            fields: std::collections::BTreeMap::from([
                ("project_id".into(), JsonValue::String("p1".into())),
                ("agent_id".into(), JsonValue::String("a1".into())),
                ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(123))),
                (
                    "started_at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
                ),
                (
                    "last_activity_at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
                ),
            ]),
        },
    );
    state.store.put(
        "runner-running",
        StoredRecord {
            id: "session-2".into(),
            version: 1,
            fields: std::collections::BTreeMap::from([
                ("project_id".into(), JsonValue::String("p1".into())),
                ("agent_id".into(), JsonValue::String("a2".into())),
                ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(124))),
                (
                    "started_at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1_000)),
                ),
                (
                    "last_activity_at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(2_000)),
                ),
            ]),
        },
    );
    // Both turn processes are alive: status never shows a dead turn at all.
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(runner_svc_fakes::FixedClock(std::time::UNIX_EPOCH)),
        Arc::new(runner_svc_fakes::SharedProbe {
            alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        }),
        Arc::new(LaunchHost),
        Arc::new(CrashProcess::default()),
    );
    let result = wefton_agents::runner_svc::runner_status(&runner, "p1", "human:x")
        .expect("runner status must not panic");
    assert_eq!(result.running.len(), 2);
    let huge = result
        .running
        .iter()
        .find(|row| row.agent_id == "a1")
        .expect("huge timestamp session");
    let expected = std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_millis(u64::MAX))
        .unwrap_or(std::time::UNIX_EPOCH);
    assert!(
        huge.started_at == expected,
        "huge start uses checked conversion"
    );
    assert!(
        huge.last_activity_at == expected,
        "huge activity uses checked conversion"
    );
    let valid = result
        .running
        .iter()
        .find(|row| row.agent_id == "a2")
        .expect("valid timestamp session");
    let start = e36_time(1_000).expect("valid fixture start");
    let activity = e36_time(2_000).expect("valid fixture activity");
    assert!(
        valid.started_at == start,
        "valid start is one second after epoch"
    );
    assert!(
        valid.last_activity_at == activity,
        "valid activity is two seconds after epoch"
    );
}

fn e36_identity_runner(identity: f64) -> wefton_agents::runner_svc::RunnerService {
    use std::sync::atomic::AtomicBool;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::StoredRecord;

    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    state.store.put(
        "runner-control",
        StoredRecord {
            id: "p".into(),
            version: 1,
            fields: std::collections::BTreeMap::from([
                ("wanted".into(), JsonValue::String("run".into())),
                ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                (
                    "holder_pid".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1000)),
                ),
                (
                    "holder_started_ms".into(),
                    JsonValue::Number(JsonNumber::Float(identity)),
                ),
            ]),
        },
    );
    let alive = Arc::new(AtomicBool::new(true));
    let probe = Arc::new(runner_svc_fakes::SharedProbe {
        alive: alive.clone(),
    });
    let host = Arc::new(runner_svc_fakes::TerminatingHost { alive, exits: true });
    runner_service(
        state,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(runner_svc_fakes::FixedClock(
            e36_time(200_000).expect("fixture time"),
        )),
        probe,
        host,
        Arc::new(runner_svc_fakes::NoProcess),
    )
}

#[test]
fn e36_stop_fractional_js_identity() {
    let runner = e36_identity_runner(10_000.5);
    let receipt = wefton_agents::runner_svc::stop_runner(
        &runner,
        "p",
        "human:test",
        std::time::Duration::ZERO,
    )
    .expect("fractional identity should be confirmed");
    assert!(receipt.stopped, "daemon must be stopped");
    assert!(receipt.method == "forced", "stop method must be forced");
    assert_eq!(receipt.pid, Some(1000));
    assert_eq!(receipt.reason, None);
    assert!(
        receipt.children_not_stopped.is_empty(),
        "no children remain"
    );
}

#[test]
fn e36_stop_nonfinite_identity_refused() {
    let runner = e36_identity_runner(f64::NAN);
    let error = wefton_agents::runner_svc::stop_runner(
        &runner,
        "p",
        "human:test",
        std::time::Duration::ZERO,
    )
    .expect_err("nonfinite identity must be refused");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert!(
        error.details.get("reason")
            == Some(&wefton_foundation::core_error::JsonValue::String(
                "pid_identity_unconfirmed".into(),
            )),
        "reason must identify the unconfirmed PID"
    );
}

struct StartIdentityHost {
    queries: Arc<std::sync::atomic::AtomicUsize>,
}
impl wefton_execution_ports::runner_host::RunnerHostPort for StartIdentityHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_execution_ports::process::ProcessSpawnRequest,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "fixture launch unavailable".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> {
        self.queries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        e36_time(10_000).map(Some)
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: std::time::Duration,
    ) -> Result<
        wefton_execution_ports::runner_host::RunnerTerminationOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "fixture termination unavailable".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
}

#[test]
fn e36_start_fractional_identity_already_running() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    use wefton_state_ports::store::StoredRecord;

    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    state.store.put(
        "runner-control",
        StoredRecord {
            id: "p".into(),
            version: 1,
            fields: std::collections::BTreeMap::from([
                ("wanted".into(), JsonValue::String("run".into())),
                ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                (
                    "holder_pid".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1000)),
                ),
                (
                    "holder_started_ms".into(),
                    JsonValue::Number(JsonNumber::Float(10_000.5)),
                ),
            ]),
        },
    );
    let queries = Arc::new(AtomicUsize::new(0));
    let runner = runner_service(
        state,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(runner_svc_fakes::FixedClock(
            e36_time(200_000).expect("fixture time"),
        )),
        Arc::new(runner_svc_fakes::SharedProbe {
            alive: Arc::new(AtomicBool::new(true)),
        }),
        Arc::new(StartIdentityHost {
            queries: queries.clone(),
        }),
        Arc::new(runner_svc_fakes::NoProcess),
    );
    let request = RunnerRequest {
        project_id: "p".into(),
        actor: "human:test".into(),
        once: false,
        interval: None,
        grace: None,
        paused: false,
        restart: None,
    };
    let error = wefton_agents::runner_svc::start_runner(&runner, &request)
        .expect_err("live daemon must refuse start");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("runner_already_running".into())),
        "conflict reason"
    );
    assert_eq!(queries.load(Ordering::SeqCst), 1);
}

#[test]
fn idle_exit_then_start_restarts_without_stale_owner() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::StoredRecord;

    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    state.store.put(
        "runner-control",
        StoredRecord {
            id: "p".into(),
            version: 4,
            fields: std::collections::BTreeMap::from([
                ("wanted".into(), JsonValue::String("run".into())),
                ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(4))),
                (
                    "holder_pid".into(),
                    JsonValue::Number(JsonNumber::Unsigned(999)),
                ),
                ("holder_started_ms".into(), JsonValue::Null),
                (
                    "holder_started_at".into(),
                    JsonValue::String("2026-11-13T04:00:00.000Z".into()),
                ),
                (
                    "holder_interval_ms".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1000)),
                ),
            ]),
        },
    );
    let runner = e36_runner(state.clone(), e36_time(200_000).expect("fixture time"));
    let request = RunnerRequest {
        project_id: "p".into(),
        actor: "human:test".into(),
        once: false,
        interval: None,
        grace: None,
        paused: false,
        restart: None,
    };
    let record =
        wefton_agents::runner_svc::start_runner(&runner, &request).expect("restart after exit");
    assert_eq!(record.pid, 123);
    assert_eq!(record.status, "running");
    // The spawned child claims the holder itself; seed that claim the way
    // the child writes it, then the status reads the fresh holder.
    state.store.put(
        "runner-control",
        StoredRecord {
            id: "p".into(),
            version: 5,
            fields: std::collections::BTreeMap::from([
                ("wanted".into(), JsonValue::String("run".into())),
                ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(5))),
                (
                    "holder_pid".into(),
                    JsonValue::Number(JsonNumber::Unsigned(123)),
                ),
                ("holder_started_ms".into(), JsonValue::Null),
            ]),
        },
    );
    let status =
        wefton_agents::runner_svc::runner_status(&runner, "p", "human:test").expect("status");
    assert_eq!(status.daemon.expect("daemon record").pid, 123);
}
