//! Caller-binding and consumption-record acceptance tests.
use super::*;

fn seed_agent(ports: &FakeStatePorts, id: &str, role: &str, status: &str, project: &str) {
    ports
        .store
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([
                    ("role".into(), string(role)),
                    ("status".into(), string(status)),
                    ("projectId".into(), string(project)),
                ]),
            },
        )
        .unwrap();
}

fn d_bound(
    project: &str,
    actor: &str,
    action: &str,
    scope: Option<&str>,
    binding: Option<CallerBinding>,
    now: SystemTime,
) -> GatedActionRequest {
    let mut request = d_req(project, actor, action, scope, now);
    request.binding = binding;
    request
}

fn d_last_data(a: &Arc<Mutex<AuditState>>) -> BTreeMap<String, JsonValue> {
    let audit = a.lock().unwrap();
    let JsonValue::Object(event) = audit.events.last().unwrap() else {
        panic!("event object")
    };
    let Some(JsonValue::Object(data)) = event.get("data") else {
        panic!("data object")
    };
    data.clone()
}

fn d_last_actor(a: &Arc<Mutex<AuditState>>) -> String {
    let audit = a.lock().unwrap();
    let JsonValue::Object(event) = audit.events.last().unwrap() else {
        panic!("event object")
    };
    let Some(JsonValue::String(actor)) = event.get("actor") else {
        panic!("actor text")
    };
    actor.clone()
}

const FIVE: [&str; 5] = [
    "secrets_access",
    "protected_branch_merge",
    "production_deployment",
    "destructive_migration",
    "file_delete",
];

#[test]
fn auth02_worker_bound_to_own_id_refused_all_five() {
    let (s, p, a) = fixture();
    seed_agent(&p, "W", "worker", "IDLE", "P");
    for (i, action) in FIVE.iter().enumerate() {
        seed(&p, &format!("a{i}"), "P", i as u64, false, action);
    }
    for action in FIVE {
        let binding = CallerBinding {
            agent_id: "W".into(),
            secret: "bogus".into(),
        };
        let (result, calls) = d_call(
            &s,
            &d_bound(
                "P",
                "agent:W",
                action,
                Some("build/out"),
                Some(binding),
                t0(),
            ),
            false,
        );
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "action {action}");
        assert_eq!(
            error.details.get("reason"),
            Some(&string("leader_required")),
            "action {action}"
        );
        let expected = format!(
            "{action} requires the leader role; agent W is worker / {action} 需要負責人角色；agent W 的角色為員工"
        );
        assert_eq!(error.message, expected, "action {action}");
        assert!(error.message.contains("requires the leader role"));
        assert!(error.message.contains("需要負責人角色"));
        assert_eq!(calls, 0, "action {action}");
        let data = d_last_data(&a);
        assert_eq!(
            data.get("outcome"),
            Some(&string("REFUSED")),
            "action {action}"
        );
        assert_eq!(data.get("agentId"), Some(&string("W")), "action {action}");
        assert_eq!(data.get("role"), Some(&string("worker")), "action {action}");
        assert_eq!(
            data.get("reason"),
            Some(&string("leader_required")),
            "action {action}"
        );
    }
    assert_eq!(d_count(&a), 5);
    assert!(!d_consumed(&s));
}

#[test]
fn auth02_spoof_leader_id_without_binding_refused() {
    let (s, p, _a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    seed_agent(&p, "L", "leader", "IDLE", "P");
    seed_agent(&p, "W", "worker", "IDLE", "P");
    let secret = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    assert_ne!(secret, "bogus");
    let cases: [(String, Option<CallerBinding>); 4] = [
        (
            "agent:L".into(),
            Some(CallerBinding {
                agent_id: "W".into(),
                secret: "bogus".into(),
            }),
        ),
        ("agent:L".into(), None),
        (
            "agent:L".into(),
            Some(CallerBinding {
                agent_id: "L".into(),
                secret: "wrong-secret".into(),
            }),
        ),
        ("agent:".into(), None),
    ];
    for (actor, binding) in cases {
        let (result, calls) = d_call(
            &s,
            &d_bound("P", &actor, "file_delete", Some("build/out"), binding, t0()),
            false,
        );
        let error = result.unwrap_err();
        assert_eq!(calls, 0, "actor {actor}");
        if actor == "agent:" {
            assert_eq!(error.code, ErrorCode::InvalidInput, "actor {actor}");
            continue;
        }
        assert_eq!(error.code, ErrorCode::Forbidden, "actor {actor}");
        assert_eq!(
            error.details.get("reason"),
            Some(&string("leader_required")),
            "actor {actor}"
        );
        assert!(
            error.message.contains("requires the leader role"),
            "actor {actor}"
        );
        assert!(error.message.contains("需要負責人角色"), "actor {actor}");
    }
    assert!(!d_consumed(&s));
    assert!(secret.starts_with("lb_"));
}

#[test]
fn auth02_r2_forged_consume_without_binding_refused() {
    // ApprovalGateRequest carries no verified authority, so a direct
    // consume_approval call with a forged agent actor is refused unless the
    // caller binding presented here verifies (secret + live leader role).
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    seed_agent(&p, "L", "leader", "IDLE", "P");
    let secret = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    let forged = g_req("P", "agent:L", "file_delete", Some("build/out"), t0());
    for binding in [
        None,
        Some(CallerBinding {
            agent_id: "L".into(),
            secret: "wrong-secret".into(),
        }),
    ] {
        let error = consume_approval(&s, &forged, binding.as_ref(), None).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&string("leader_required"))
        );
        assert!(error.message.contains("requires the leader role"));
        assert!(error.message.contains("需要負責人角色"));
        assert!(!d_consumed(&s));
    }
    assert_eq!(d_last_actor(&a), "agent:L");
    let good = CallerBinding {
        agent_id: "L".into(),
        secret,
    };
    assert_eq!(
        consume_approval(&s, &forged, Some(&good), None).unwrap().id,
        "a1"
    );
    assert!(d_consumed(&s));
}

#[test]
fn auth02_leader_with_binding_passes_all_five() {
    let (s, p, a) = fixture();
    seed_agent(&p, "L", "leader", "IDLE", "P");
    let secret = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    for (i, action) in FIVE.iter().enumerate() {
        seed(&p, &format!("a{i}"), "P", i as u64, false, action);
    }
    for action in FIVE {
        let binding = CallerBinding {
            agent_id: "L".into(),
            secret: secret.clone(),
        };
        let request = d_bound(
            "P",
            "agent:L",
            action,
            Some("build/out"),
            Some(binding),
            t0(),
        );
        let mut calls = 0;
        let result = perform_gated_action(&s, &request, &mut || {
            calls += 1;
            Ok(7)
        });
        assert_eq!(result.unwrap(), 7, "action {action}");
        assert_eq!(calls, 1, "action {action}");
        assert_eq!(d_last_actor(&a), "agent:L", "action {action}");
        let data = d_last_data(&a);
        assert_eq!(data.get("outcome"), Some(&string("OK")), "action {action}");
        assert_eq!(data.get("role"), Some(&string("leader")), "action {action}");
    }
}

#[test]
fn auth02_binding_secret_never_leaks() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    seed_agent(&p, "L", "leader", "IDLE", "P");
    seed_agent(&p, "W", "worker", "IDLE", "P");
    let secret = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    let good = CallerBinding {
        agent_id: "L".into(),
        secret: secret.clone(),
    };
    perform_gated_action(
        &s,
        &d_bound(
            "P",
            "agent:L",
            "file_delete",
            Some("build/out"),
            Some(good),
            t0(),
        ),
        &mut || Ok::<u32, WeftonError>(7),
    )
    .unwrap();
    let bad = CallerBinding {
        agent_id: "W".into(),
        secret: "bogus".into(),
    };
    let _ = perform_gated_action(
        &s,
        &d_bound(
            "P",
            "agent:W",
            "file_delete",
            Some("build/out"),
            Some(bad),
            t0(),
        ),
        &mut || Ok::<u32, WeftonError>(7),
    );
    let events = format!("{:?}", a.lock().unwrap().events);
    assert!(
        !events.contains(&secret),
        "audit output must not carry the secret"
    );
    let approvals = format!("{:?}", list_approvals(&s, "P").unwrap());
    assert!(
        !approvals.contains(&secret),
        "approval listing must not carry the secret"
    );
    let row = p
        .store
        .get("leader_bindings", "P")
        .unwrap()
        .expect("binding record");
    for value in row.fields.values() {
        assert_ne!(value, &JsonValue::String(secret.clone()), "secret at rest");
    }
    let digest = wefton_foundation::sha256_hex::sha256_hex(secret.as_bytes());
    assert_eq!(row.fields.get("bindingHash"), Some(&string(&digest)));
}

#[test]
fn auth02_legacy_human_still_passes_until_auth07() {
    // AUTH-07 is the row that flips the legacy human path to the leader
    // binding; until then `human:` stays accepted by the old path.
    let (s, _p, a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), t0()),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!(calls, 1);
    assert_eq!(
        d_last_outcome(&a),
        ("action.execute".to_string(), Some(string("OK")))
    );
}

#[test]
fn auth02_issue_rejects_non_leader_and_rotates() {
    let (s, p, _a) = fixture();
    seed_agent(&p, "W", "worker", "IDLE", "P");
    let error = issue_leader_binding(&s, "P", "W", t0()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&string("leader_binding_not_leader"))
    );
    seed_agent(&p, "L", "leader", "IDLE", "P");
    let first = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    let second = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    assert_ne!(first, second);
}

#[test]
fn r3_consumption_stamps_consumed_task_and_binding() {
    let (s, p, _a) = fixture();
    seed_agent(&p, "L", "leader", "IDLE", "P");
    seed(&p, "a1", "P", 0, false, "file_delete");
    p.store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: BTreeMap::from([
                    ("projectId".into(), string("P")),
                    ("assignee".into(), string("L")),
                    ("state".into(), string("IN_PROGRESS")),
                ]),
            },
        )
        .unwrap();
    let secret = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    let (result, calls) = d_call(
        &s,
        &d_bound(
            "P",
            "agent:L",
            "file_delete",
            Some("build/out"),
            Some(CallerBinding {
                agent_id: "L".into(),
                secret,
            }),
            t0(),
        ),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!(calls, 1);
    let row = p
        .store
        .get("approvals", "a1")
        .unwrap()
        .expect("approval row");
    assert_eq!(
        row.fields.get("consumedTaskId"),
        Some(&string("task-1")),
        "consumption records the consuming agent's active task"
    );
    assert_eq!(
        row.fields.get("consumedBindingAgentId"),
        Some(&string("L")),
        "consumption records the verified leader binding"
    );
}

/// A leader with one active task and one approved `file_delete` approval.
fn consumption_fixture() -> (ApprovalStore, Arc<FakeStatePorts>, GatedActionRequest) {
    let (s, p, _a) = fixture();
    seed_agent(&p, "L", "leader", "IDLE", "P");
    seed(&p, "a1", "P", 0, false, "file_delete");
    p.store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: BTreeMap::from([
                    ("projectId".into(), string("P")),
                    ("assignee".into(), string("L")),
                    ("state".into(), string("IN_PROGRESS")),
                ]),
            },
        )
        .unwrap();
    let secret = issue_leader_binding(&s, "P", "L", t0()).unwrap();
    let request = d_bound(
        "P",
        "agent:L",
        "file_delete",
        Some("build/out"),
        Some(CallerBinding {
            agent_id: "L".into(),
            secret,
        }),
        t0(),
    );
    (s, p, request)
}

#[test]
fn consumption_commit_failure_leaves_no_consumed_approval_and_no_action_record() {
    let (s, p, request) = consumption_fixture();
    // The store commits audited transactions, and refuses any write of the
    // action record: the failure lands on the consumption commit itself.
    p.store.transactional(Some("action-audit"));
    let (result, calls) = d_call(&s, &request, false);
    assert!(
        result.is_err(),
        "a failed consumption must refuse the action"
    );
    assert_eq!(calls, 0, "the gated action must not run");
    let row = p.store.get("approvals", "a1").unwrap().expect("approval");
    assert!(
        !matches!(row.fields.get("consumedAt"), Some(JsonValue::String(_))),
        "the approval was consumed without its action record: {:?}",
        row.fields.get("consumedAt")
    );
    assert_eq!(row.fields.get("consumedTaskId"), None);
    assert_eq!(row.fields.get("ledgerBodyHash"), None);
    assert!(p.store.list("action-audit", &|_| true).unwrap().is_empty());
    assert!(p.store.list("ledger-chain", &|_| true).unwrap().is_empty());
}

#[test]
fn consumption_writes_approval_action_record_and_chain_in_one_commit() {
    let (s, p, request) = consumption_fixture();
    p.store.transactional(None);
    let before = p.store.4.lock().unwrap().commits;
    let (result, calls) = d_call(&s, &request, false);
    assert_eq!(result.unwrap(), 7);
    assert_eq!(calls, 1);
    assert_eq!(
        p.store.4.lock().unwrap().commits - before,
        1,
        "consumption, action record, chain links and head move share one commit"
    );
    let approval = p.store.get("approvals", "a1").unwrap().expect("approval");
    assert!(matches!(
        approval.fields.get("consumedAt"),
        Some(JsonValue::String(_))
    ));
    assert_eq!(
        approval.fields.get("consumedTaskId"),
        Some(&string("task-1"))
    );
    let action = p
        .store
        .get("action-audit", "execute:a1")
        .unwrap()
        .expect("action record");
    assert_eq!(action.fields.get("approvalId"), Some(&string("a1")));
    assert_eq!(action.fields.get("taskId"), Some(&string("task-1")));
    let entry = |seq: &str| {
        p.store
            .get("ledger-chain", &format!("entry:task-1:{seq}"))
            .unwrap()
            .expect("chain entry")
    };
    let first = entry("0000000000");
    assert_eq!(
        first.fields.get("source_collection"),
        Some(&string("approvals"))
    );
    assert_eq!(
        first.fields.get("body_hash"),
        approval.fields.get("ledgerBodyHash")
    );
    let second = entry("0000000001");
    assert_eq!(
        second.fields.get("source_collection"),
        Some(&string("action-audit"))
    );
    assert_eq!(
        second.fields.get("body_hash"),
        action.fields.get("ledgerBodyHash")
    );
    assert_eq!(second.fields.get("prev_hash"), first.fields.get("row_hash"));
    let head = p
        .store
        .get("ledger-chain", "head:task-1")
        .unwrap()
        .expect("chain head");
    assert_eq!(head.fields.get("tip"), second.fields.get("row_hash"));
}
