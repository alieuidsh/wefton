use super::*;
#[test]
fn e2b_no_verdict_alerts() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e2b_reviewer___________1";
    let worker = "agent_e2b_worker____________1";
    let leader = "lead_e2b";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let req_a = "msg_e2b_request_a_______1";
    let task_a = "task_00000000000000000000000000000007";
    let mut fields = reported_task(&f.project, worker, reviewer, req_a);
    fields.insert("creator".into(), text(leader));
    task(&store, task_a, fields);
    message(
        &store,
        req_a,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_a),
        &iso_now_minus(17),
        "QUEUED",
        Some(task_a),
        "seed-e2b-a",
        1,
    );
    settled(
        &store,
        "reply:e2ba",
        &f.project,
        reviewer,
        req_a,
        "Findings: looks fine, needs a second look.\nNothing conclusive yet.",
    );
    let req_b = "msg_e2b_request_b_______1";
    let task_b = "task_00000000000000000000000000000008";
    let mut fields = reported_task(&f.project, worker, reviewer, req_b);
    fields.insert("creator".into(), text(leader));
    fields.insert("state".into(), text("IN_PROGRESS"));
    task(&store, task_b, fields);
    message(
        &store,
        req_b,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_b),
        &iso_now_minus(17),
        "QUEUED",
        Some(task_b),
        "seed-e2b-b",
        2,
    );
    settled(
        &store,
        "reply:e2bb",
        &f.project,
        reviewer,
        req_b,
        &format!("VERDICT PASS {task_b}: solid work"),
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let blockers = timer_blockers(&store);
    assert_eq!(blockers.len(), 2, "both stuck reviews alert");
    assert!(
        blockers
            .iter()
            .all(|row| row.fields.get("to") == Some(&text(leader))),
        "both stuck-review alerts go to the requester"
    );
    for req in [req_a, req_b] {
        let key = format!("review_request:{req}:15");
        assert!(
            blockers
                .iter()
                .any(|row| row.fields.get("idempotency_key") == Some(&text(&key))),
            "missing alert {key}"
        );
        assert!(
            store.get("runner-alerts", &key).unwrap().is_some(),
            "missing key {key}"
        );
    }
}

fn rework_body(task: &str, round: u64) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("kind".into(), text("rework_request")),
        ("taskId".into(), text(task)),
        ("reviewId".into(), text("review_seed")),
        ("reportRevision".into(), num(1)),
        ("round".into(), num(round)),
        ("maxRounds".into(), num(5)),
        ("text".into(), text("rework it")),
    ])
}

fn rework_task(project: &str, worker: &str, rev: u64, state: &str) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("projectId".into(), text(project)),
        ("state".into(), text(state)),
        ("assignee".into(), text(worker)),
        ("creator".into(), text("lead_x")),
        ("reportRevision".into(), num(rev)),
        ("reworkRound".into(), num(1)),
    ])
}

#[test]
fn e3_rework_alert() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let worker = "agent_e3_worker_____________1";
    let leader = "lead_e3";
    let req = "msg_e3_rework_____________1";
    let task_id = "task_00000000000000000000000000000009";
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let mut fields = rework_task(&f.project, worker, 1, "IN_PROGRESS");
    fields.insert("creator".into(), text(leader));
    task(&store, task_id, fields);
    message(
        &store,
        req,
        &f.project,
        leader,
        worker,
        "QUESTION",
        rework_body(task_id, 1),
        &iso_now_minus(17),
        "QUEUED",
        Some(task_id),
        "seed-e3",
        1,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let blockers = timer_blockers(&store);
    assert_eq!(blockers.len(), 1, "one BLOCKER for the unanswered rework");
    let blocker = &blockers[0];
    assert_eq!(blocker.fields.get("to"), Some(&text(leader)));
    let key = format!("rework_request:{req}:15");
    assert_eq!(blocker.fields.get("idempotency_key"), Some(&text(&key)));
    let body = blocker_text(blocker);
    assert!(!body.contains("runner start"));
    for needle in [req, task_id, "15", "wefton status --project", "重做"] {
        assert!(body.contains(needle), "missing {needle}: {body}");
    }
    assert!(
        store.get("runner-alerts", &key).unwrap().is_some(),
        "the alert key is recorded"
    );
}

#[test]
fn e3c_rework_next_step() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let worker = "agent_e3c_worker____________1";
    let leader = "lead_e3c";
    let req = "msg_e3c_rework____________1";
    let task_id = "task_0000000000000000000000000000000a";
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let mut fields = rework_task(&f.project, worker, 1, "IN_PROGRESS");
    fields.insert("creator".into(), text(leader));
    task(&store, task_id, fields);
    message(
        &store,
        req,
        &f.project,
        leader,
        worker,
        "QUESTION",
        rework_body(task_id, 1),
        &iso_now_minus(32),
        "QUEUED",
        Some(task_id),
        "seed-e3c",
        1,
    );
    alert_key(
        &store,
        &format!("rework_request:{req}:15"),
        "rework_request",
        req,
        15,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let blockers = timer_blockers(&store);
    assert_eq!(blockers.len(), 1, "one BLOCKER for the next step");
    assert_eq!(blockers[0].fields.get("to"), Some(&text(leader)));
    let key = format!("rework_request:{req}:30");
    assert_eq!(blockers[0].fields.get("idempotency_key"), Some(&text(&key)));
}

#[test]
fn e7_consumed_never_alert() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e7_reviewer____________1";
    let worker = "agent_e7_worker_____________1";
    let leader = "lead_e7";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let req_a = "msg_e7_review_____________1";
    let task_a = "task_0000000000000000000000000000000b";
    let mut fields = reported_task(&f.project, worker, reviewer, req_a);
    fields.insert("creator".into(), text(leader));
    fields.insert(
        "reviews".into(),
        JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
            ("id".into(), text("task_e7_a:rev:1")),
            ("reviewerAgentId".into(), text(reviewer)),
            ("verdict".into(), text("PASS")),
            ("reportRevision".into(), num(1)),
        ]))]),
    );
    task(&store, task_a, fields);
    message(
        &store,
        req_a,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_a),
        &iso_now_minus(65),
        "ACKNOWLEDGED",
        Some(task_a),
        "seed-e7-a",
        1,
    );
    let req_b = "msg_e7_rework_____________1";
    let task_b = "task_0000000000000000000000000000000c";
    let mut fields = rework_task(&f.project, worker, 2, "REPORTED");
    fields.insert("creator".into(), text(leader));
    task(&store, task_b, fields);
    message(
        &store,
        req_b,
        &f.project,
        leader,
        worker,
        "QUESTION",
        rework_body(task_b, 1),
        &iso_now_minus(65),
        "QUEUED",
        Some(task_b),
        "seed-e7-b",
        2,
    );
    let msg_c = "msg_e7_plain______________1";
    message(
        &store,
        msg_c,
        &f.project,
        leader,
        worker,
        "TASK_ASSIGN",
        BTreeMap::from([("kind".into(), text("")), ("text".into(), text("work"))]),
        &iso_now_minus(65),
        "ACKNOWLEDGED",
        None,
        "seed-e7-c",
        3,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        timer_blockers(&store).is_empty(),
        "consumed items never alert"
    );
    assert!(
        store.list("runner-alerts", &|_| true).unwrap().is_empty(),
        "no alert key for consumed items"
    );
}

#[test]
fn e3b_message_alert() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let sender = "agent_e3b_sender____________1";
    let recipient = "agent_e3b_recipient_________1";
    let leader = "lead_e3b";
    let msg = "msg_e3b_plain_____________1";
    agent(&store, &f.project, sender, "worker", true);
    agent(&store, &f.project, recipient, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    store
        .insert(
            "leases",
            &InsertRecord {
                id: f.project.clone(),
                fields: [
                    ("leaderId".into(), text(leader)),
                    ("epoch".into(), num(1)),
                    ("expiresAt".into(), text(&iso_now_plus(60))),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    message(
        &store,
        msg,
        &f.project,
        sender,
        recipient,
        "TASK_ASSIGN",
        BTreeMap::from([("kind".into(), text("")), ("text".into(), text("work"))]),
        &iso_now_minus(17),
        "QUEUED",
        None,
        "seed-e3b",
        1,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let key = format!("message:{msg}:15");
    let output = f.run(&[
        "wait",
        "--actor",
        &format!("agent:{leader}"),
        "--timeout",
        "1",
        "--json",
    ]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["events"].as_array().unwrap().len(), 1);
    assert_eq!(result["events"][0]["record"]["id"], key);
    let body = result["events"][0]["text"].as_str().unwrap();
    assert!(!body.contains("runner start"));
    for needle in [msg, sender, "15", "wefton status --project", "訊息"] {
        assert!(body.contains(needle), "missing {needle}: {body}");
    }
    assert!(
        store.get("runner-alerts", &key).unwrap().is_some(),
        "the alert key is recorded"
    );
}

#[test]
fn e3d_message_next_step() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let sender = "agent_e3d_sender____________1";
    let recipient = "agent_e3d_recipient_________1";
    let leader = "lead_e3d";
    let msg = "msg_e3d_plain_____________1";
    agent(&store, &f.project, sender, "worker", true);
    agent(&store, &f.project, recipient, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    store
        .insert(
            "leases",
            &InsertRecord {
                id: f.project.clone(),
                fields: [
                    ("leaderId".into(), text(leader)),
                    ("epoch".into(), num(1)),
                    ("expiresAt".into(), text(&iso_now_plus(60))),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    message(
        &store,
        msg,
        &f.project,
        sender,
        recipient,
        "TASK_ASSIGN",
        BTreeMap::from([("kind".into(), text("")), ("text".into(), text("work"))]),
        &iso_now_minus(32),
        "QUEUED",
        None,
        "seed-e3d",
        1,
    );
    alert_key(&store, &format!("message:{msg}:15"), "message", msg, 15);
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let key = format!("message:{msg}:30");
    let output = f.run(&[
        "wait",
        "--actor",
        &format!("agent:{leader}"),
        "--timeout",
        "1",
        "--json",
    ]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["events"].as_array().unwrap().len(), 1);
    assert_eq!(result["events"][0]["record"]["id"], key);
}

#[test]
fn e9_crash_repair_no_dup() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e9_reviewer____________1";
    let worker = "agent_e9_worker_____________1";
    let leader = "lead_e9";
    let req = "msg_e9_request____________1";
    let task_id = "task_0000000000000000000000000000000d";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let mut fields = reported_task(&f.project, worker, reviewer, req);
    fields.insert("creator".into(), text(leader));
    task(&store, task_id, fields);
    message(
        &store,
        req,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_id),
        &iso_now_minus(17),
        "QUEUED",
        Some(task_id),
        "seed-e9",
        1,
    );
    let key = format!("review_request:{req}:15");
    message(
        &store,
        "msg_e9_crash______________1",
        &f.project,
        reviewer,
        leader,
        "BLOCKER",
        BTreeMap::from([
            ("kind".into(), text("timer_alert")),
            ("text".into(), text("seeded crash-state blocker")),
        ]),
        &iso_now_minus(1),
        "QUEUED",
        Some(task_id),
        &key,
        2,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let keyed = store
        .list("messages", &|row| {
            row.fields.get("idempotency_key") == Some(&text(&key))
        })
        .unwrap();
    assert_eq!(keyed.len(), 1, "the crashed send is never duplicated");
    assert!(
        store.get("runner-alerts", &key).unwrap().is_some(),
        "the missing key is repaired"
    );
}

#[test]
fn e11_down_five_hours_one_alert() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e11_reviewer___________1";
    let worker = "agent_e11_worker____________1";
    let leader = "lead_e11";
    let req = "msg_e11_request___________1";
    let task_id = "task_0000000000000000000000000000000e";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let mut fields = reported_task(&f.project, worker, reviewer, req);
    fields.insert("creator".into(), text(leader));
    task(&store, task_id, fields);
    message(
        &store,
        req,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_id),
        &iso_now_minus(310),
        "QUEUED",
        Some(task_id),
        "seed-e11",
        1,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let blockers = timer_blockers(&store);
    assert_eq!(
        blockers.len(),
        1,
        "one alert after hours down, never a burst"
    );
    assert_eq!(blockers[0].fields.get("to"), Some(&text(leader)));
    let key = format!("review_request:{req}:300");
    assert_eq!(
        blockers[0].fields.get("idempotency_key"),
        Some(&text(&key)),
        "the single alert covers the latest step"
    );
    assert_eq!(
        store.list("runner-alerts", &|_| true).unwrap().len(),
        1,
        "one key row for the single alert"
    );
}

#[test]
fn e12_loop_repair_deadline_escalates() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e12_reviewer___________1";
    let worker = "agent_e12_worker____________1";
    let leader = "lead_e12";
    let req = "msg_e12_request___________1";
    let task_id = "task_0000000000000000000000000000000f";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    task(
        &store,
        task_id,
        BTreeMap::from([
            ("projectId".into(), text(&f.project)),
            ("state".into(), text("IN_PROGRESS")),
            ("assignee".into(), text(worker)),
            ("creator".into(), text(leader)),
            ("reviewerAgentId".into(), text(reviewer)),
            ("reviewRequestMessageId".into(), text(req)),
            ("reportRevision".into(), num(1)),
            ("reworkRound".into(), num(1)),
        ]),
    );
    message(
        &store,
        req,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_id),
        &iso_now_minus(1),
        "QUEUED",
        Some(task_id),
        "seed-e12",
        1,
    );
    store
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: task_id.into(),
                fields: BTreeMap::from([
                    ("status".into(), text("open")),
                    ("task_id".into(), text(task_id)),
                    ("limit".into(), num(5)),
                    ("charged".into(), num(1)),
                    ("repair_due_ms".into(), num(1)),
                    ("repair_round".into(), num(1)),
                ]),
            },
        )
        .unwrap();
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let record = store
        .get("review_fix_loops", task_id)
        .unwrap()
        .expect("the loop record survives the runner round");
    assert_eq!(
        record.fields.get("status"),
        Some(&text("needs_owner")),
        "the past-due loop escalates to NEEDS-OWNER"
    );
    assert_eq!(
        record.fields.get("verification"),
        Some(&text("UNVERIFIED")),
        "the escalated loop is marked UNVERIFIED"
    );
    assert_eq!(
        record.fields.get("deadline_kind"),
        Some(&text("repair")),
        "the escalation names the repair deadline"
    );
    let owners = store
        .list("messages", &|row| {
            matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&text("owner_notice")))
        })
        .unwrap();
    assert_eq!(
        owners.len(),
        1,
        "one terminal owner notice for the past-due repair deadline"
    );
    assert_eq!(
        owners[0].fields.get("to"),
        Some(&text(leader)),
        "the deadline notice goes to the requester"
    );
    let body = match &owners[0].fields.get("body") {
        Some(JsonValue::Object(body)) => body.clone(),
        other => panic!("owner notice body must be an object, got {other:?}"),
    };
    let notice = match body.get("text") {
        Some(JsonValue::String(notice)) => notice.clone(),
        other => panic!("owner notice text must be a string, got {other:?}"),
    };
    for needle in [task_id, "NEEDS-OWNER", "deadline_expired", "期限已過"] {
        assert!(
            notice.contains(needle),
            "the stored deadline notice must name the task, the cause and both languages, missing {needle}: {notice}"
        );
    }
    assert!(
        timer_blockers(&store).is_empty(),
        "no timer alert for the fresh review request"
    );
}

#[test]
fn runner_removes_stale_review_part_dispatch_marker() {
    let Some(f) = Fixture::new() else { return };
    let store = store(&f);
    let task_id = "task_00000000000000000000000000000099";
    store
        .insert(
            "review-part-dispatch-pending",
            &InsertRecord {
                id: task_id.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(&f.project)),
                    ("taskId".into(), text(task_id)),
                    ("assignee".into(), text("agent_absent")),
                    ("reportRevision".into(), num(1)),
                ]),
            },
        )
        .unwrap();
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        store
            .get("review-part-dispatch-pending", task_id)
            .unwrap()
            .is_none()
    );
}
