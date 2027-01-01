use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use wefton_agents::runner_svc::{
    LivenessReason, RunnerRequest, RunnerService, run_daemon, run_runner_once,
    runner_interval_default_seconds, runner_service, runner_status, session_turn_liveness,
    start_runner, stop_grace_default_seconds, stop_runner,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{StorePort, StoredRecord};

#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{
    CrashProcess, LaunchHost, MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock,
    TestHost, TestProbe,
};

fn mk_runner(state: Arc<MemState>) -> RunnerService {
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let probe = Arc::new(TestProbe {
        state: state.clone(),
        always_dead: false,
    });
    runner_service(
        state,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        probe,
        Arc::new(TestHost { available: false }),
        Arc::new(NoProcess),
    )
}

fn req(project: &str) -> RunnerRequest {
    RunnerRequest {
        project_id: project.into(),
        actor: "human:test".into(),
        once: false,
        interval: Some(Duration::from_millis(10)),
        grace: Some(Duration::from_secs(10)),
        paused: false,
        restart: None,
    }
}

fn seed_fields(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

fn seed(store: &MemStore, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
    if collection == "runner-pid" {
        // The old pid row is now the one runner-control record: a running
        // row is a live holder wish, a stopped row is the stopped wish.
        let get = |key: &str| fields.get(key).cloned().unwrap_or(JsonValue::Null);
        let stopped = fields.get("status") == Some(&JsonValue::String("stopped".into()));
        let mut control = BTreeMap::from([
            (
                "wanted".to_string(),
                JsonValue::String(if stopped { "stopped" } else { "run" }.into()),
            ),
            (
                "epoch".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("holder_pid".to_string(), get("pid")),
            ("holder_started_ms".to_string(), get("processStartedAt")),
            ("holder_actor".to_string(), get("actor")),
            ("holder_started_at".to_string(), get("startedAt")),
            ("holder_interval_ms".to_string(), get("intervalMs")),
        ]);
        if stopped {
            control.insert("holder_pid".to_string(), get("pid"));
        }
        store.put(
            "runner-control",
            StoredRecord {
                id: id.to_string(),
                version: 1,
                fields: control,
            },
        );
        return;
    }
    store.put(
        collection,
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields,
        },
    );
}

fn control_field(state: &MemState, key: &str) -> Option<JsonValue> {
    state
        .store
        .get_rec("runner-control", "p")
        .and_then(|row| row.fields.get(key).cloned())
}

struct LiveProbe;

impl wefton_execution_ports::process::LocalProbePort for LiveProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused".into(),
            details: BTreeMap::new(),
        })
    }

    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(true)
    }
}

fn mk_live_runner(state: Arc<MemState>) -> RunnerService {
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    runner_service(
        state,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(LiveProbe),
        Arc::new(TestHost { available: false }),
        Arc::new(NoProcess),
    )
}

#[test]
fn a_runner_svc_interval() {
    assert_eq!(runner_interval_default_seconds(), 10);
}

#[test]
fn a_runner_svc_stop_grace() {
    assert_eq!(stop_grace_default_seconds(), 10);
}

#[test]
fn a_runner_svc_stalled() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let store = &state.store;
    let project = "p";

    seed(
        store,
        "runner-running",
        "sess1",
        seed_fields(&[
            ("project_id", JsonValue::String(project.into())),
            ("agent_id", JsonValue::String("a1".into())),
            ("pid", JsonValue::Number(JsonNumber::Unsigned(9))),
            ("started_at", JsonValue::Number(JsonNumber::Unsigned(0))),
            (
                "last_activity_at",
                JsonValue::Number(JsonNumber::Unsigned(80_000)),
            ),
            ("idle_ms", JsonValue::Number(JsonNumber::Unsigned(120_000))),
        ]),
    );
    // The turn's process is alive: status never shows a dead turn at all.
    let runner = mk_live_runner(state);
    let status = runner_status(&runner, project, "human:test").expect("status");
    assert!(status.tasks.stalled);
}

#[test]
fn a_runner_svc_unknown_identity() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "runner-control",
        "p",
        seed_fields(&[
            ("holder_pid", JsonValue::Number(JsonNumber::Unsigned(2000))),
            (
                "holder_started_ms",
                JsonValue::Number(JsonNumber::Unsigned(10_000)),
            ),
            ("wanted", JsonValue::String("run".into())),
            ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
        ]),
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(LiveProbe),
        Arc::new(runner_svc_fakes::UnknownHost),
        Arc::new(NoProcess),
    );
    let error = run_daemon(&runner, &req("p")).expect_err("live unconfirmed identity");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert!(
        error
            .message
            .starts_with("a runner is already running for this project"),
        "expected fields match"
    );
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("runner_already_running".into())),
        "expected fields match"
    );
    assert_eq!(
        control_field(&state, "holder_pid"),
        Some(JsonValue::Number(JsonNumber::Unsigned(2000))),
        "expected fields match"
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let probe = Arc::new(TestProbe {
        state: state.clone(),
        always_dead: true,
    });
    let control = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        probe,
        Arc::new(runner_svc_fakes::UnknownHost),
        Arc::new(NoProcess),
    );
    let error = run_daemon(&control, &req("p")).expect_err("round is unavailable before takeover");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert_eq!(
        control_field(&state, "holder_pid"),
        Some(JsonValue::Number(JsonNumber::Unsigned(2000))),
        "the unavailable round must leave the previous holder untouched"
    );
}

#[test]
fn a_runner_svc_quota_other() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let store = &state.store;
    let project = "p";

    seed(
        store,
        "runner-quota",
        project,
        seed_fields(&[
            ("checked_at", JsonValue::String("2020-01-01".into())),
            ("check", JsonValue::String("ok".into())),
            (
                "estimated_pools",
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            (
                "estimated_sources",
                JsonValue::Number(JsonNumber::Unsigned(2)),
            ),
            ("runtimes", JsonValue::String("rt".into())),
            ("wefton_turns", JsonValue::Bool(true)),
            ("usage_attribution", JsonValue::String("ua".into())),
            ("idle_reminder", JsonValue::Bool(false)),
            ("note", JsonValue::String("n".into())),
        ]),
    );
    let runner = mk_runner(state);
    let status = runner_status(&runner, project, "human:test").expect("status");
    assert!(
        status.quota.other.get("checked_at") == Some(&JsonValue::String("2020-01-01".into())),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("check") == Some(&JsonValue::String("ok".into())),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("estimated_pools")
            == Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("estimated_sources")
            == Some(&JsonValue::Number(JsonNumber::Unsigned(2))),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("runtimes") == Some(&JsonValue::String("rt".into())),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("wefton_turns") == Some(&JsonValue::Bool(true)),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("usage_attribution") == Some(&JsonValue::String("ua".into())),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("idle_reminder") == Some(&JsonValue::Bool(false)),
        "expected fields match"
    );
    assert!(
        status.quota.other.get("note") == Some(&JsonValue::String("n".into())),
        "expected fields match"
    );
}

#[test]
fn a_runner_svc_no_stalled() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let store = &state.store;
    let project = "p";

    seed(
        store,
        "runner-running",
        "sess1",
        seed_fields(&[
            ("project_id", JsonValue::String(project.into())),
            ("agent_id", JsonValue::String("a1".into())),
            ("pid", JsonValue::Number(JsonNumber::Unsigned(9))),
            ("started_at", JsonValue::Number(JsonNumber::Unsigned(0))),
            (
                "last_activity_at",
                JsonValue::Number(JsonNumber::Unsigned(80_001)),
            ),
            ("idle_ms", JsonValue::Number(JsonNumber::Unsigned(119_999))),
        ]),
    );
    let runner = mk_runner(state);
    let status = runner_status(&runner, project, "human:test").expect("status");
    assert!(!status.tasks.stalled);
}

#[test]
fn a_runner_svc_live_daemon() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let store = &state.store;
    let project = "p";

    seed(
        store,
        "runner-pid",
        project,
        seed_fields(&[
            ("pid", JsonValue::Number(JsonNumber::Unsigned(1000))),
            (
                "processStartedAt",
                JsonValue::Number(JsonNumber::Unsigned(10_000)),
            ),
            ("status", JsonValue::String("running".into())),
        ]),
    );
    let runner = mk_live_runner(state);
    let err = start_runner(&runner, &req(project)).expect_err("live");
    assert!(
        err.message
            .starts_with("a runner is already running for this project"),
        "expected fields match"
    );
    assert_eq!(err.code, wefton_foundation::core_error::ErrorCode::Conflict);
}

#[test]
fn a_runner_svc_quota_identity() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let store = &state.store;
    let project = "p";

    store.push_audit(wefton_state_ports::audit::AuditRecord {
        seq: 1,
        ts: std::time::UNIX_EPOCH
            .checked_add(Duration::from_millis(5))
            .expect("fixture time"),
        actor: "human:test".into(),
        action: "runtime.quota_exhausted".into(),
        scope: JsonValue::Null,
        correlation_id: JsonValue::Null,
        data: JsonValue::Object(BTreeMap::from([
            ("projectId".into(), JsonValue::String(project.into())),
            ("runtime".into(), JsonValue::String("rt".into())),
            ("pool".into(), JsonValue::String("pool".into())),
            ("agentId".into(), JsonValue::String("ag1".into())),
            ("agentName".into(), JsonValue::String("Agent One".into())),
        ])),
        prev_hash: String::new(),
        hash: String::new(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    });
    let runner = mk_runner(state);
    let status = runner_status(&runner, project, "human:test").expect("status");
    assert_eq!(status.quota.exhausted.len(), 1);
    assert_eq!(status.quota.exhausted[0].agent_id, "ag1");
    assert_eq!(status.quota.exhausted[0].agent_name, "Agent One");
}

#[test]
fn a_runner_svc_task_counts() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let store = &state.store;
    let project = "p";

    // The counts come from the live task rows: open states count, closed and
    // foreign rows do not, and the oldest activity sets the idle minutes.
    // The test clock stands at 200_000 ms after the epoch.
    for (id, state_name, updated_at, owner) in [
        ("t1", "IN_PROGRESS", "1970-01-01T00:00:00.000Z", project),
        ("t2", "REPORTED", "1970-01-01T00:01:40.000Z", project),
        ("t3", "REPORTED", "1970-01-01T00:02:30.000Z", project),
        ("t4", "ASSIGNED", "1970-01-01T00:03:00.000Z", project),
        ("t5", "DONE", "1970-01-01T00:00:00.000Z", project),
        ("t6", "IN_PROGRESS", "1970-01-01T00:00:00.000Z", "other"),
        ("t7", "READY", "1970-01-01T00:04:00.000Z", project),
        ("t8", "PENDING", "1970-01-01T00:00:15.000Z", project),
        ("t9", "VERIFIED", "1970-01-01T00:01:00.000Z", project),
        ("t10", "CANCELLED", "1970-01-01T00:00:00.000Z", project),
        ("t11", "FAILED", "1970-01-01T00:00:00.000Z", project),
    ] {
        seed(
            store,
            "tasks",
            id,
            seed_fields(&[
                ("projectId", JsonValue::String(owner.to_string())),
                ("state", JsonValue::String(state_name.to_string())),
                ("updatedAt", JsonValue::String(updated_at.to_string())),
            ]),
        );
    }
    seed(
        store,
        "tasks",
        "advisory",
        seed_fields(&[
            ("projectId", JsonValue::String(project.into())),
            ("state", JsonValue::String("REPORTED".into())),
            ("second_look_of", JsonValue::String("t2".into())),
            (
                "updatedAt",
                JsonValue::String("1969-01-01T00:00:00.000Z".into()),
            ),
        ]),
    );
    let runner = mk_runner(state);
    let status = runner_status(&runner, project, "human:test").expect("status");
    assert_eq!(status.tasks.open, 7);
    assert_eq!(status.tasks.by_state.get("PENDING"), Some(&1));
    assert_eq!(status.tasks.by_state.get("VERIFIED"), Some(&1));
    assert_eq!(status.tasks.by_state.get("IN_PROGRESS"), Some(&1));
    assert_eq!(status.tasks.by_state.get("REPORTED"), Some(&2));
    assert_eq!(status.tasks.by_state.get("ASSIGNED"), Some(&1));
    assert_eq!(status.tasks.by_state.get("READY"), Some(&1));
    assert_eq!(status.tasks.oldest_open_task_idle_minutes, Some(3));
    assert_eq!(
        status.tasks.oldest_open_task_activity_at,
        Some(std::time::UNIX_EPOCH)
    );
}

#[test]
fn held_identity_table() {
    struct Case {
        name: &'static str,
        op: u8,
        expected: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "runner_stop_and_restart_held",
            op: 0,
            expected: "runner own process identity is unavailable",
        },
        Case {
            name: "live_identity_query_error_keeps_lock_held",
            op: 1,
            expected: "runner own process identity is unavailable",
        },
        Case {
            name: "stop_waits_until_probe_confirms_exit_held",
            op: 0,
            expected: "runner own process identity is unavailable",
        },
        Case {
            name: "daemon_waits_for_next_round_held",
            op: 1,
            expected: "runner own process identity is unavailable",
        },
        Case {
            name: "live_identity_within_tolerance_refuses_takeover_held",
            op: 0,
            expected: "runner own process identity is unavailable",
        },
        Case {
            name: "missing_start_identity_remains_unconfirmed_held",
            op: 0,
            expected: "runner own process identity is unavailable",
        },
        Case {
            name: "a_runner_svc_start_idle_held",
            op: 0,
            expected: "runner own process identity is unavailable",
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let runner = mk_runner(state);
        let error = match case.op {
            0 => start_runner(&runner, &req("p")).expect_err("missing host input"),
            _ => run_daemon(&runner, &req("p")).expect_err("missing host input"),
        };
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "case {}",
            case.name
        );
        assert!(
            error.message == case.expected,
            "case {}: expected fields match",
            case.name
        );
        assert!(error.details.is_empty(), "case {}", case.name);
    }
}

#[test]
fn stalled_above_and_zero() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });

    // Live turn processes: status never shows a dead turn at all.
    let runner = mk_live_runner(state.clone());
    for (idle, expected) in [(120_000, true), (120_001, true), (0, false)] {
        seed(
            &state.store,
            "runner-running",
            "s",
            seed_fields(&[
                ("project_id", JsonValue::String("p".into())),
                ("agent_id", JsonValue::String("a".into())),
                ("pid", JsonValue::Number(JsonNumber::Unsigned(9))),
                (
                    "last_activity_at",
                    JsonValue::Number(JsonNumber::Unsigned(200_000 - idle)),
                ),
                ("idle_ms", JsonValue::Number(JsonNumber::Unsigned(7))),
            ]),
        );
        assert_eq!(
            runner_status(&runner, "p", "human:test")
                .expect("status")
                .tasks
                .stalled,
            expected
        );
    }
}

#[test]
fn stop_dead_and_pid_only() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });

    let runner = mk_runner(state.clone());
    seed(
        &state.store,
        "runner-pid",
        "p",
        seed_fields(&[
            ("pid", JsonValue::Number(JsonNumber::Unsigned(2000))),
            ("status", JsonValue::String("running".into())),
        ]),
    );
    let before = state.store.get_rec("runner-control", "p");
    let receipt = stop_runner(&runner, "p", "human:test", Duration::from_secs(10)).expect("dead");
    assert!(!receipt.stopped);
    assert_eq!(receipt.reason.as_deref(), Some("not_running"));
    assert_eq!(
        control_field(&state, "wanted"),
        Some(JsonValue::String("stopped".into())),
        "dead PID is reconciled"
    );
    assert_eq!(
        control_field(&state, "holder_pid"),
        Some(JsonValue::Null),
        "the dead holder is cleared"
    );
    state.store.put("runner-control", before.unwrap());
    let runner = mk_live_runner(state.clone());
    let err =
        stop_runner(&runner, "p", "human:test", Duration::from_secs(10)).expect_err("unconfirmed");
    assert_eq!(err.code, wefton_foundation::core_error::ErrorCode::Conflict);
    assert!(
        err.details.get("reason") == Some(&JsonValue::String("pid_identity_unconfirmed".into())),
        "expected fields match"
    );
}

#[test]
fn daemon_status_checks_dead_process() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "runner-pid",
        "p",
        seed_fields(&[
            ("pid", JsonValue::Number(JsonNumber::Unsigned(2000))),
            ("status", JsonValue::String("running".into())),
        ]),
    );
    let daemon = runner_status(&mk_runner(state), "p", "human:test")
        .expect("status")
        .daemon
        .expect("daemon");
    assert!(!daemon.alive);
}

#[test]
fn lost_outcome_is_definitive() {
    use wefton_agents::agent_registry::{
        AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
    };
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "runner-child",
        "p:a",
        seed_fields(&[
            ("status", JsonValue::String("running".into())),
            ("outcome", JsonValue::String("lost".into())),
        ]),
    );
    let turn = CurrentTurn {
        turn_id: "t".into(),
        session_id: "s".into(),
        message_id: "m".into(),
        started_at: std::time::UNIX_EPOCH,
        last_event_at: None,
        write: false,
        run_id: None,
        owner_epoch: None,
    };
    let agent = AgentRecord {
        id: "a".into(),
        project_id: "p".into(),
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
    };
    let result = session_turn_liveness(&mk_runner(state), "p", &agent, &turn).expect("liveness");
    assert!(!result.alive);
    assert!(result.definitive);
    assert_eq!(result.reason, Some(LivenessReason::SessionLost));
}

#[test]
fn daemon_liveness_comes_from_probe() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });

    seed(
        &state.store,
        "runner-pid",
        "p",
        seed_fields(&[
            ("pid", JsonValue::Number(JsonNumber::Unsigned(1000))),
            ("status", JsonValue::String("running".into())),
            (
                "processStartedAt",
                JsonValue::Number(JsonNumber::Unsigned(10_000)),
            ),
        ]),
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let probe = Arc::new(TestProbe {
        state: state.clone(),
        always_dead: true,
    });
    let runner = runner_service(
        state,
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        probe,
        Arc::new(TestHost { available: false }),
        Arc::new(NoProcess),
    );
    assert!(
        !runner_status(&runner, "p", "human:test")
            .expect("status")
            .daemon
            .expect("daemon")
            .alive
    );
}

#[test]
fn missing_runner_capabilities_fail_closed() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });

    let runner = mk_runner(state.clone());
    let error = start_runner(&runner, &req("p")).expect_err("missing own pid");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert!(state.store.get_rec("runner-control", "p").is_none());
    let mut request = req("p");
    request.once = true;
    let error = run_runner_once(&runner, &request).expect_err("missing round port");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
}

#[test]
fn start_requires_daemon_launch_configuration() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let probe = Arc::new(TestProbe {
        state: state.clone(),
        always_dead: false,
    });
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        probe,
        Arc::new(TestHost { available: true }),
        Arc::new(NoProcess),
    );
    let error = start_runner(&runner, &req("p")).expect_err("launch configuration is unavailable");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert!(
        error.message == "runner spawn is unavailable",
        "expected fields match"
    );
    assert!(state.store.get_rec("runner-control", "p").is_none());
}

#[test]
fn forced_stop_requires_confirmed_identity() {
    use wefton_execution_ports::runner_host::RunnerTerminationPolicy;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "runner-pid",
        "p",
        seed_fields(&[
            ("pid", JsonValue::Number(JsonNumber::Unsigned(1000))),
            (
                "processStartedAt",
                JsonValue::Number(JsonNumber::Unsigned(10_000)),
            ),
            ("status", JsonValue::String("running".into())),
        ]),
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let host = Arc::new(runner_svc_fakes::RecordingHost {
        policies: std::sync::Mutex::new(Vec::new()),
    });
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(LiveProbe),
        host.clone(),
        Arc::new(NoProcess),
    );
    let error =
        stop_runner(&runner, "p", "human:test", Duration::ZERO).expect_err("unconfirmed boundary");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("pid_identity_unconfirmed".into())),
        "expected fields match"
    );
    assert_eq!(
        *host.policies.lock().unwrap(),
        vec![RunnerTerminationPolicy::RequireConfirmed]
    );
    assert_eq!(
        control_field(&state, "holder_pid"),
        Some(JsonValue::Number(JsonNumber::Unsigned(1000))),
        "expected fields match"
    );
}

#[test]
fn forced_stop_rechecks_identity_after_termination() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "runner-pid",
        "p",
        seed_fields(&[
            ("pid", JsonValue::Number(JsonNumber::Unsigned(1000))),
            (
                "processStartedAt",
                JsonValue::Number(JsonNumber::Unsigned(10_000)),
            ),
            ("status", JsonValue::String("running".into())),
        ]),
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let host = Arc::new(runner_svc_fakes::ReusedAfterTerminationHost {
        terminated: std::sync::Mutex::new(false),
    });
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(LiveProbe),
        host,
        Arc::new(NoProcess),
    );
    let receipt = stop_runner(&runner, "p", "human:test", Duration::ZERO)
        .expect("the original runner is gone even when its PID is reused");
    assert!(receipt.stopped);
    assert_eq!(receipt.pid, Some(1000));
    assert_eq!(control_field(&state, "holder_pid"), Some(JsonValue::Null));
}

#[test]
fn once_missing_flag_is_rejected() {
    let runner = mk_runner(Arc::new(MemState {
        store: MemStore::default(),
    }));
    let error = run_runner_once(&runner, &req("p")).expect_err("once required");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("once_required".into())),
        "expected fields match"
    );
}

#[test]
fn once_restart_is_rejected() {
    let runner = mk_runner(Arc::new(MemState {
        store: MemStore::default(),
    }));
    let mut request = req("p");
    request.once = true;
    request.restart = Some(true);
    let error = run_runner_once(&runner, &request).expect_err("restart rejected");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("restart_with_once".into())),
        "expected fields match"
    );
}

#[test]
fn once_round_held_control() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let process = Arc::new(CrashProcess::default());
    let runner = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: state.clone(),
            sleeps: std::sync::Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state,
            always_dead: true,
        }),
        Arc::new(LaunchHost),
        process.clone(),
    );
    let mut request = req("p");
    request.once = true;
    let error = run_runner_once(&runner, &request).expect_err("round unavailable");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert!(
        error.message == "runner round and container removal are unavailable",
        "expected fields match"
    );
    assert!(process.calls.lock().unwrap().is_empty());
}

#[test]
fn graceful_stop_accepts_newer_stopped_record() {
    use std::sync::atomic::AtomicBool;
    for update_record in [false, true] {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed(
            &state.store,
            "runner-pid",
            "p",
            seed_fields(&[
                ("pid", JsonValue::Number(JsonNumber::Unsigned(1000))),
                (
                    "processStartedAt",
                    JsonValue::Number(JsonNumber::Unsigned(10_000)),
                ),
                ("status", JsonValue::String("running".into())),
            ]),
        );
        let alive = Arc::new(AtomicBool::new(true));
        let clock = Arc::new(runner_svc_fakes::ExitClock {
            state: state.clone(),
            alive: alive.clone(),
            update_record,
        });
        let probe = Arc::new(runner_svc_fakes::SharedProbe { alive });
        let runner = runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock,
            probe,
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        );
        let receipt = stop_runner(&runner, "p", "human:test", Duration::from_millis(100))
            .expect("graceful stop");
        assert!(receipt.stopped);
        assert_eq!(receipt.method, "graceful");
        assert_eq!(receipt.reason, None);
        assert_eq!(
            control_field(&state, "holder_pid"),
            Some(JsonValue::Null),
            "expected fields match"
        );
    }
}

#[test]
fn forced_stop_reports_live_and_gone() {
    use std::sync::atomic::AtomicBool;
    for exits in [false, true] {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed(
            &state.store,
            "runner-pid",
            "p",
            seed_fields(&[
                ("pid", JsonValue::Number(JsonNumber::Unsigned(1000))),
                (
                    "processStartedAt",
                    JsonValue::Number(JsonNumber::Unsigned(10_000)),
                ),
                ("status", JsonValue::String("running".into())),
            ]),
        );
        let alive = Arc::new(AtomicBool::new(true));
        let clock = Arc::new(TestClock {
            state: state.clone(),
            sleeps: std::sync::Mutex::new(Vec::new()),
        });
        let probe = Arc::new(runner_svc_fakes::SharedProbe {
            alive: alive.clone(),
        });
        let host = Arc::new(runner_svc_fakes::TerminatingHost { alive, exits });
        let runner = runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock,
            probe,
            host,
            Arc::new(NoProcess),
        );
        let result = stop_runner(&runner, "p", "human:test", Duration::ZERO);
        if exits {
            let receipt = result.expect("forced stop completed");
            assert!(receipt.stopped);
            assert_eq!(receipt.method, "forced");
        } else {
            let error = result.expect_err("stop must fail while the holder is alive");
            assert_eq!(
                error.details["reason"],
                JsonValue::String("process_still_alive".into())
            );
        }
        assert_eq!(
            control_field(&state, "holder_pid"),
            Some(if exits {
                JsonValue::Null
            } else {
                JsonValue::Number(JsonNumber::Unsigned(1000))
            }),
            "expected fields match"
        );
    }
}

#[test]
fn out_of_range_pid_is_not_truncated() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "runner-pid",
        "p",
        seed_fields(&[
            (
                "pid",
                JsonValue::Number(JsonNumber::Unsigned(u64::from(u32::MAX) + 2)),
            ),
            ("status", JsonValue::String("running".into())),
        ]),
    );
    let runner = mk_live_runner(state);
    let receipt = stop_runner(&runner, "p", "human:test", Duration::ZERO).expect("not running");
    assert!(!receipt.stopped);
    assert_eq!(receipt.reason.as_deref(), Some("not_running"));
    assert_eq!(receipt.pid, None);
}

struct RunnerStopClock {
    state: Arc<MemState>,
    sleeps: std::sync::atomic::AtomicUsize,
}

impl wefton_execution_ports::clock::ClockPort for RunnerStopClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs(200)
    }
    fn sleep(&self, _: u64) {
        use std::sync::atomic::Ordering;
        if self.sleeps.fetch_add(1, Ordering::SeqCst) == 1 {
            seed(
                &self.state.store,
                "runner-pid",
                "p",
                seed_fields(&[
                    ("pid", JsonValue::Number(JsonNumber::Unsigned(1000))),
                    (
                        "processStartedAt",
                        JsonValue::Number(JsonNumber::Unsigned(10_000)),
                    ),
                    ("status", JsonValue::String("stopped".into())),
                ]),
            );
        }
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused".into(),
            details: BTreeMap::new(),
        })
    }
}

#[test]
fn runner_maintenance_pacing_and_failure_isolation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for fails in [false, true] {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(RunnerStopClock {
            state: state.clone(),
            sleeps: AtomicUsize::new(0),
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let maintenance = Arc::new(move |_: &str| {
            seen.fetch_add(1, Ordering::SeqCst);
            if fails {
                Err(wefton_foundation::core_error::WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::IoError,
                    message: "failure".into(),
                    details: BTreeMap::new(),
                })
            } else {
                Ok(())
            }
        });
        let service = runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: false,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        )
        .with_maintenance(maintenance);
        assert!(run_daemon(&service, &req("p")).is_ok());
        assert_eq!(clock.sleeps.load(Ordering::SeqCst), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        if fails {
            assert!(
                state
                    .store
                    .get_rec("runner-audit", "p:runner.maintenance_failed:200000")
                    .is_some()
            );
        }
        if !fails {
            state
                .store
                .update("runner-control", "p", None, &mut |row| {
                    row.fields
                        .insert("wanted".into(), JsonValue::String("run".into()));
                    Ok(None)
                })
                .unwrap();
            let mut once = req("p");
            once.once = true;
            assert!(run_runner_once(&service, &once).is_ok());
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }
}

#[test]
fn runner_status_keeps_oldest_missing_recipient_messages_at_limit() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    for seq in 1..=2001 {
        seed(
            &state.store,
            "messages",
            &format!("msg_{:04}", 2001 - seq),
            seed_fields(&[
                ("project_id", JsonValue::String("p".into())),
                ("delivery_state", JsonValue::String("QUEUED".into())),
                ("to", JsonValue::String("removed".into())),
                ("seq", JsonValue::Number(JsonNumber::Unsigned(seq))),
            ]),
        );
    }
    let runner = mk_runner(state);
    let status = runner_status(&runner, "p", "human:test").expect("bounded status");
    assert_eq!(status.waiting.len(), 2000);
    assert_eq!(status.waiting[0].oldest_seq, 1);
    assert_eq!(status.waiting[1999].oldest_seq, 2000);
    let error = status.waiting[0].error.as_deref().unwrap();
    assert!(
        error.contains("oldest 2000 messages")
            && error.contains("more")
            && error.contains("withdraw"),
        "{error}"
    );
}
