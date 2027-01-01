use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

#[path = "agent_registry/fakes.rs"]
mod agent_registry_fakes;
use agent_registry_fakes::{FakeClock, FakePorts, base_agent, put_agent, sys_secs};
use wefton_agents::agent_lifecycle::{RetireRequest, agent_lifecycle, retire_agent};

fn retirement_ports() -> Arc<FakePorts> {
    let ports = Arc::new(FakePorts::new());
    ports
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: "project".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    ports
}

#[rustfmt::skip]
fn request(id: &str, keep_state: bool) -> RetireRequest {
    RetireRequest { agent: Some(id.into()), actor: "human:alice".into(), project_id: Some("project".into()), keep_refs: false, keep_state }
}

#[test]
#[rustfmt::skip]
fn retirement_records_audit_refusals_and_idempotence() {
    let ports = retirement_ports();
    let clock = Arc::new(FakeClock::new(1_700_000_100));
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(ports.clone(), clock.clone()));
    let graph = wefton_feature_ports::compose::service_graph(1).expect("graph");
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let lifecycle = agent_lifecycle(ports.clone(), handles.clone(), handles.clone(), handles, registry, clock);
    let agent = base_agent("agent-a", "project", 1_700_000_000);
    put_agent(&ports, &agent);
    let result = retire_agent(&lifecycle, &request("agent-a", true)).expect("retired");
    assert_eq!(result[0].agent.status, AgentStatus::Retired);
    assert_eq!(result[0].agent.retired_at, Some(sys_secs(1_700_000_100)));
    assert_eq!(result[0].agent.retired_by.as_deref(), Some("human:alice"));
    let stored = ports.store().get("agents", "agent-a").expect("read").expect("record");
    assert_eq!(stored.fields.get("keepState"), Some(&JsonValue::Bool(true)));
    assert_eq!(stored.fields.get("status"), Some(&JsonValue::String("RETIRED".into())));
    let audit = ports.store.obligations.lock().expect("audit");
    assert!(matches!(&audit[..], [_]));
    let event = wefton_state_ports::audit::sanitized_audit_event_value(&audit[0].event);
    let JsonValue::Object(fields) = event else { panic!("audit object") };
    assert_eq!(fields.get("action"), Some(&JsonValue::String("agent.retire".into())));
    assert_eq!(fields.get("actor"), Some(&JsonValue::String("human:alice".into())));
    let expected_audit = audit.clone();
    drop(audit);
    let repeated = retire_agent(&lifecycle, &request("agent-a", false)).expect("idempotent");
    assert_eq!(repeated[0].agent, result[0].agent);
    assert!(!repeated[0].warnings.is_empty());
    assert_eq!(*ports.store.obligations.lock().expect("audit"), expected_audit);
    assert_eq!(ports.store().get("agents", "agent-a").expect("read").expect("record").fields.get("keepState"), Some(&JsonValue::Bool(true)));
    let missing = retire_agent(&lifecycle, &request("absent", false)).expect_err("missing");
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(missing.details.get("reason"), Some(&JsonValue::String("agent_not_found".into())));
    let mut busy = base_agent("busy", "project", 1_700_000_000);
    busy.status = AgentStatus::Busy;
    put_agent(&ports, &busy);
    let error = retire_agent(&lifecycle, &request("busy", false)).expect_err("busy");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details.get("reason"), Some(&JsonValue::String("agent_busy".into())));
    assert_eq!(ports.store().get("agents", "busy").expect("read").expect("record").fields.get("status"), Some(&JsonValue::String("BUSY".into())));
    assert_eq!(*ports.store.obligations.lock().expect("audit"), expected_audit);
    let mut turning = base_agent("turning", "project", 1_700_000_000);
    turning.current_turn = Some(CurrentTurn {
        turn_id: "turn".into(), session_id: "session".into(), message_id: "message".into(),
        started_at: sys_secs(1_700_000_000), last_event_at: None, write: false,
        run_id: None, owner_epoch: None,
    });
    put_agent(&ports, &turning);
    let error = retire_agent(&lifecycle, &request("turning", false)).expect_err("current turn");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details.get("reason"), Some(&JsonValue::String("agent_busy".into())));
    assert_eq!(*ports.store.obligations.lock().expect("audit"), expected_audit);
    let normal = base_agent("normal", "project", 1_700_000_000);
    put_agent(&ports, &normal);
    let normal_result = retire_agent(&lifecycle, &request("normal", false)).expect("normal");
    assert_eq!(normal_result[0].agent.status, AgentStatus::Retired);
    assert_eq!(ports.store().get("agents", "normal").expect("read").expect("record").fields.get("keepState"), Some(&JsonValue::Bool(false)));
}

fn lifecycle_with(
    ports: &Arc<agent_registry_fakes::FakePorts>,
    clock: &Arc<FakeClock>,
) -> wefton_agents::agent_lifecycle::AgentLifecycle {
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(
        ports.clone(),
        clock.clone(),
    ));
    let graph = wefton_feature_ports::compose::service_graph(1).expect("graph");
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    agent_lifecycle(
        ports.clone(),
        handles.clone(),
        handles.clone(),
        handles,
        registry,
        clock.clone(),
    )
}

fn put_task(
    ports: &agent_registry_fakes::FakePorts,
    id: &str,
    state: &str,
    assignee: Option<&str>,
    reviewer: Option<&str>,
) {
    let mut fields = BTreeMap::from([
        ("projectId".to_string(), JsonValue::String("project".into())),
        ("state".to_string(), JsonValue::String(state.into())),
    ]);
    if let Some(assignee) = assignee {
        fields.insert("assignee".to_string(), JsonValue::String(assignee.into()));
    }
    if let Some(reviewer) = reviewer {
        fields.insert(
            "reviewerAgentId".to_string(),
            JsonValue::String(reviewer.into()),
        );
    }
    ports
        .store()
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .expect("task");
}

fn held_list(error: &WeftonError) -> Vec<(String, String, Option<String>)> {
    let JsonValue::Array(tasks) = error.details.get("tasks").unwrap() else {
        panic!("the refusal carries the held list");
    };
    tasks
        .iter()
        .map(|entry| {
            let JsonValue::Object(fields) = entry else {
                panic!("held entry is an object");
            };
            let text = |name: &str| match fields.get(name) {
                Some(JsonValue::String(value)) => Some(value.clone()),
                None | Some(JsonValue::Null) => None,
                other => panic!("held {name}: {other:?}"),
            };
            (
                text("task").expect("held task id"),
                text("role").expect("held role"),
                text("target"),
            )
        })
        .collect()
}

/// The refusal
/// is per state. Work in progress blocks with the free worker named;
/// a REPORTED task may still need its worker. A review
/// the task still waits on blocks with the free reviewer named; a
/// settled verdict needs no reviewer anymore.
#[test]
fn retire_idle_seat_holding_open_tasks_is_refused() {
    let ports = retirement_ports();
    let clock = Arc::new(FakeClock::new(1_700_000_100));
    let lifecycle = lifecycle_with(&ports, &clock);
    put_agent(&ports, &base_agent("holder", "project", 1_700_000_000));
    let mut reviewer = base_agent("reviewer", "project", 1_700_000_000);
    reviewer.role = AgentRole::Reviewer;
    put_agent(&ports, &reviewer);
    put_agent(&ports, &base_agent("spare", "project", 1_700_000_000));
    let mut standby = base_agent("standby", "project", 1_700_000_000);
    standby.role = AgentRole::Reviewer;
    put_agent(&ports, &standby);
    put_task(&ports, "task-1", "ASSIGNED", Some("holder"), None);
    put_task(
        &ports,
        "task-2",
        "REPORTED",
        Some("holder"),
        Some("reviewer"),
    );
    put_task(&ports, "task-3", "DONE", Some("holder"), None);

    let error = retire_agent(&lifecycle, &request("holder", false)).expect_err("held tasks");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("agent_has_open_tasks".into()))
    );
    assert_eq!(
        held_list(&error),
        vec![
            (
                "task-1".to_string(),
                "worker".to_string(),
                Some("spare".to_string())
            ),
            ("task-2".into(), "worker".into(), Some("spare".into()))
        ],
        "reported work still needs its worker"
    );
    assert!(
        error.message.contains("hand each worker task over"),
        "the refusal hands work over: {}",
        error.message
    );
    let error = retire_agent(&lifecycle, &request("reviewer", false)).expect_err("held review");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("agent_has_open_tasks".into()))
    );
    assert_eq!(
        held_list(&error),
        vec![(
            "task-2".to_string(),
            "reviewer".to_string(),
            Some("standby".to_string())
        )],
        "the awaited review blocks, with the free reviewer named"
    );
    assert!(
        error
            .message
            .contains("give each review to another reviewer"),
        "the refusal reassigns the review: {}",
        error.message
    );
    // Neither seat retired.
    for seat in ["holder", "reviewer"] {
        assert_eq!(
            ports
                .store()
                .get("agents", seat)
                .expect("read")
                .expect("record")
                .fields
                .get("status"),
            Some(&JsonValue::String("IDLE".into()))
        );
    }
}

#[test]
fn retire_worker_holding_only_reported_is_refused() {
    let ports = retirement_ports();
    let clock = Arc::new(FakeClock::new(1_700_000_100));
    let lifecycle = lifecycle_with(&ports, &clock);
    put_agent(&ports, &base_agent("finisher", "project", 1_700_000_000));
    put_task(&ports, "task-1", "REPORTED", Some("finisher"), None);

    let error = retire_agent(&lifecycle, &request("finisher", false)).unwrap_err();
    assert_eq!(held_list(&error)[0].0, "task-1");
    let row = ports
        .store()
        .get("tasks", "task-1")
        .expect("read")
        .expect("record");
    assert_eq!(
        row.fields.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(
        row.fields.get("assignee"),
        Some(&JsonValue::String("finisher".into())),
        "the report, the commit and the running review stay as they are"
    );
}

fn put_settled_task(ports: &agent_registry_fakes::FakePorts, id: &str, reviewer: &str) {
    let pass = JsonValue::Object(BTreeMap::from([
        ("id".to_string(), JsonValue::String("r1".into())),
        ("verdict".to_string(), JsonValue::String("PASS".into())),
        (
            "reportRevision".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
        ("reviewer".to_string(), JsonValue::String(reviewer.into())),
    ]));
    let fields = BTreeMap::from([
        ("projectId".to_string(), JsonValue::String("project".into())),
        ("state".to_string(), JsonValue::String("REPORTED".into())),
        (
            "reportRevision".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
        (
            "reviewerAgentId".to_string(),
            JsonValue::String(reviewer.into()),
        ),
        ("reviews".to_string(), JsonValue::Array(vec![pass])),
    ]);
    ports
        .store()
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .expect("task");
}

/// A reviewer whose verdict is recorded has done its
/// part — retiring is allowed.
#[test]
fn retire_reviewer_with_settled_verdict_is_allowed() {
    let ports = retirement_ports();
    let clock = Arc::new(FakeClock::new(1_700_000_100));
    let lifecycle = lifecycle_with(&ports, &clock);
    let mut reviewer = base_agent("reviewer", "project", 1_700_000_000);
    reviewer.role = AgentRole::Reviewer;
    put_agent(&ports, &reviewer);
    put_settled_task(&ports, "task-1", "reviewer");

    let result = retire_agent(&lifecycle, &request("reviewer", false)).expect("retired");
    assert_eq!(result[0].agent.status, AgentStatus::Retired);
}

/// A review the task still waits on blocks, and
/// without a free reviewer the refusal names no target (the caller
/// then uses words, never a placeholder).
#[test]
fn retire_reviewer_without_free_reviewer_names_no_target() {
    let ports = retirement_ports();
    let clock = Arc::new(FakeClock::new(1_700_000_100));
    let lifecycle = lifecycle_with(&ports, &clock);
    let mut reviewer = base_agent("reviewer", "project", 1_700_000_000);
    reviewer.role = AgentRole::Reviewer;
    put_agent(&ports, &reviewer);
    put_task(&ports, "task-1", "REPORTED", None, Some("reviewer"));

    let error = retire_agent(&lifecycle, &request("reviewer", false)).expect_err("held review");
    assert_eq!(
        held_list(&error),
        vec![("task-1".to_string(), "reviewer".to_string(), None)],
        "no free reviewer: no target"
    );
}

/// Twenty-two held tasks list the first
/// twenty and more — the bounded scan only reports unverifiable when
/// it truly overflows.
#[test]
fn retire_seat_with_many_open_tasks_lists_twenty_and_more() {
    let ports = retirement_ports();
    let clock = Arc::new(FakeClock::new(1_700_000_100));
    let lifecycle = lifecycle_with(&ports, &clock);
    put_agent(&ports, &base_agent("holder", "project", 1_700_000_000));
    for index in 0..22 {
        put_task(
            &ports,
            &format!("task-{index:02}"),
            "ASSIGNED",
            Some("holder"),
            None,
        );
    }

    let error = retire_agent(&lifecycle, &request("holder", false)).expect_err("held tasks");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("agent_has_open_tasks".into()))
    );
    assert_eq!(held_list(&error).len(), 20);
    assert_eq!(error.details.get("truncated"), Some(&JsonValue::Bool(true)));
    assert!(
        error.message.contains("and more"),
        "twenty and more: {}",
        error.message
    );
}

/// Closed tasks do not block a retire — only
/// open ones do.
#[test]
fn retire_seat_with_only_closed_tasks_succeeds() {
    let ports = retirement_ports();
    let clock = Arc::new(FakeClock::new(1_700_000_100));
    let lifecycle = lifecycle_with(&ports, &clock);
    put_agent(&ports, &base_agent("holder", "project", 1_700_000_000));
    put_task(&ports, "task-1", "DONE", Some("holder"), None);
    put_task(&ports, "task-2", "CANCELLED", Some("holder"), None);
    put_task(&ports, "task-3", "DONE", Some("other"), Some("holder"));

    let result = retire_agent(&lifecycle, &request("holder", false)).expect("retired");
    assert_eq!(result[0].agent.status, AgentStatus::Retired);
}

fn put_split_review(ports: &FakePorts, id: &str, reviewers: &[&str]) {
    let parts = reviewers
        .iter()
        .enumerate()
        .map(|(index, reviewer)| {
            (
                format!("part-{index}"),
                JsonValue::Object(BTreeMap::from([(
                    "reviewer".into(),
                    JsonValue::String((*reviewer).into()),
                )])),
            )
        })
        .collect();
    let revision = JsonValue::Number(JsonNumber::Unsigned(1));
    ports
        .store()
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String("project".into())),
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    ("reportRevision".into(), revision.clone()),
                    ("reviewPartsRevision".into(), revision),
                    ("reviewParts".into(), JsonValue::Object(parts)),
                ]),
            },
        )
        .unwrap();
}

#[test]
fn retire_suggests_reviewers_per_task() {
    let ports = retirement_ports();
    let lifecycle = lifecycle_with(&ports, &Arc::new(FakeClock::new(1_700_000_100)));
    for id in ["holder", "alice", "bob"] {
        let mut reviewer = base_agent(id, "project", 1_700_000_000);
        reviewer.role = AgentRole::Reviewer;
        put_agent(&ports, &reviewer);
    }
    put_split_review(&ports, "one", &["holder", "alice"]);
    put_split_review(&ports, "two", &["bob", "holder"]);
    let check = || {
        let error = retire_agent(&lifecycle, &request("holder", false)).unwrap_err();
        assert_eq!(
            held_list(&error),
            vec![
                ("one".into(), "reviewer".into(), Some("bob".into())),
                ("two".into(), "reviewer".into(), Some("alice".into())),
            ]
        );
    };
    check();
    // 65 idle reviewers, exactly 64 available for each split task.
    for index in 0..63 {
        let mut reviewer = base_agent(&format!("spare-{index}"), "project", 1_700_000_000);
        reviewer.role = AgentRole::Reviewer;
        put_agent(&ports, &reviewer);
    }
    check();
}

#[test]
fn retire_oversized_review_names_task_and_reason() {
    let ports = retirement_ports();
    let lifecycle = lifecycle_with(&ports, &Arc::new(FakeClock::new(1_700_000_100)));
    put_agent(&ports, &base_agent("holder", "project", 1_700_000_000));
    put_split_review(&ports, "task-overflow", &["a", "b", "c", "d", "e"]);
    let error = retire_agent(&lifecycle, &request("holder", false)).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("seat_review_unverifiable".into()))
    );
    assert!(error.message.contains("task-overflow") && error.message.contains("審查"));
}
