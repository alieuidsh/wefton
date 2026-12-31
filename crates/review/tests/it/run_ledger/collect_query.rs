//! Run-ledger tests: collect scoping, approvals, admissions and queries.

use super::*;

#[test]
fn collect_scopes_turns_to_the_task() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    store.seed(
        "tasks",
        "task-2",
        BTreeMap::from([
            ("projectId".to_string(), text("proj-a")),
            ("state".to_string(), text("REPORTED")),
            ("assignee".to_string(), text("agent-author")),
            ("reviewerAgentId".to_string(), text("agent-reviewer")),
        ]),
    );
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    // Same agent reused across tasks: only this task's turns belong to it.
    seed_turn_for_task(
        &store,
        "turn-own",
        "agent-author",
        "turn-1",
        "task-1",
        "native-rpc",
    );
    seed_turn_for_task(
        &store,
        "turn-foreign",
        "agent-author",
        "turn-9",
        "task-2",
        "native-rpc",
    );
    // Another transport's turn for this task is still this run's evidence.
    seed_turn_for_task(
        &store,
        "turn-acp",
        "agent-author",
        "turn-2",
        "task-1",
        "acp",
    );
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").expect("collect");
    let mut turns: Vec<String> = bodies
        .iter()
        .filter(|body| body.kind == "turn")
        .map(|body| match &body.body {
            JsonValue::Object(fields) => match fields.get("turn_id") {
                Some(JsonValue::String(turn)) => turn.clone(),
                _ => panic!("turn id"),
            },
            _ => panic!("turn object"),
        })
        .collect();
    turns.sort();
    assert_eq!(turns, vec!["turn-1".to_string(), "turn-2".to_string()]);
}

#[test]
fn collect_exports_consumed_action_approvals() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    // Consumed in this run, whoever requested it: included.
    seed_approval(&store, "appr-1", "agent:agent-author", "APPROVED", "proj-a");
    seed_consumed(&store, "appr-1", Some("task-1"));
    seed_approval(&store, "appr-human", "human:operator", "APPROVED", "proj-a");
    seed_consumed(&store, "appr-human", Some("task-1"));
    // Decided but never consumed: not an executed action, excluded.
    seed_approval(
        &store,
        "appr-unconsumed",
        "agent:agent-author",
        "APPROVED",
        "proj-a",
    );
    // Pending stays out even if stamped.
    seed_approval(
        &store,
        "appr-pending",
        "agent:agent-author",
        "PENDING",
        "proj-a",
    );
    seed_consumed(&store, "appr-pending", Some("task-1"));
    // Consumed for another task by a reused agent: excluded from this run.
    seed_approval(
        &store,
        "appr-other-task",
        "agent:agent-author",
        "APPROVED",
        "proj-a",
    );
    seed_consumed(&store, "appr-other-task", Some("task-2"));
    // Consumed in another project: excluded.
    seed_approval(
        &store,
        "appr-other",
        "agent:agent-author",
        "DENIED",
        "proj-b",
    );
    seed_consumed(&store, "appr-other", None);
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").expect("collect");
    let ids: Vec<String> = bodies
        .iter()
        .filter(|body| body.kind == "approval")
        .filter_map(|body| match &body.body {
            JsonValue::Object(fields) => match fields.get("approval_id") {
                Some(JsonValue::String(id)) => Some(id.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        vec!["appr-1".to_string(), "appr-human".to_string()],
        "only consumed approvals of this run are exported"
    );
    let approved = bodies
        .iter()
        .find(|body| matches!(&body.body, JsonValue::Object(fields) if fields.get("approval_id") == Some(&text("appr-1"))))
        .expect("run approval record");
    let JsonValue::Object(fields) = &approved.body else {
        panic!("approval object");
    };
    assert_eq!(fields.get("decision"), Some(&text("APPROVED")));
    assert_eq!(fields.get("decided_by"), Some(&text("human:operator")));
    assert_eq!(fields.get("approved_action"), Some(&text("file_delete")));
    assert_eq!(fields.get("consumed_task_id"), Some(&text("task-1")));
}

#[test]
fn collect_shows_recorded_admissions_and_not_recorded_agents() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_admission(&store, "agent-author", "turn-1", "task-1");
    // An admission recorded for another task is not this run's evidence.
    seed_admission(&store, "agent-author", "turn-9", "task-2");
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").expect("collect");
    let capabilities: Vec<&JsonValue> = bodies
        .iter()
        .filter(|body| body.kind == "capability")
        .map(|body| &body.body)
        .collect();
    assert_eq!(capabilities.len(), 2, "one recorded, one not recorded");
    let recorded = capabilities
        .iter()
        .find(|body| matches!(body, JsonValue::Object(fields) if fields.get("observed") == Some(&text("turn_admission_record"))))
        .expect("recorded admission shown");
    let JsonValue::Object(recorded) = recorded else {
        panic!("admission object");
    };
    assert_eq!(recorded.get("turn_id"), Some(&text("turn-1")));
    assert_eq!(recorded.get("runtime_version"), Some(&text("1.0")));
    assert_eq!(recorded.get("admitted"), Some(&JsonValue::Bool(true)));
    let unrecorded = capabilities
        .iter()
        .find(|body| matches!(body, JsonValue::Object(fields) if fields.get("observed") == Some(&text("not_recorded"))))
        .expect("unrecorded agent stated explicitly");
    let JsonValue::Object(unrecorded) = unrecorded else {
        panic!("admission object");
    };
    assert_eq!(
        unrecorded.get("reason"),
        Some(&text("admission_not_recorded"))
    );
    assert_eq!(unrecorded.get("agent_id"), Some(&text("agent-reviewer")));
}

#[test]
fn live_verify_fails_when_recorded_admission_is_deleted() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_admission(&store, "agent-author", "turn-1", "task-1");
    run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).expect("anchor");
    run_ledger::verify_live(&store, "proj-a", "task-1").expect("live ok");
    // The admission was chained when written: deleting its record breaks
    // the chain instead of vanishing from the run's account.
    store
        .delete("runtime-admissions", "admission:turn-1", None)
        .expect("delete admission record");
    let error = run_ledger::verify_live(&store, "proj-a", "task-1").unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("ledger_chain_broken".to_string()))
    );
}

#[test]
fn query_filters_paginates_and_reports_stats() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    commit(&signed_review("r2", "task-2", 1, Verdict::Fail), &store).expect("commit");
    commit(&signed_review("r3", "task-2", 2, Verdict::Pass), &store).expect("commit");

    let page = query_all(&store, None, None, None);
    assert_eq!(page.rows.len(), 3);
    assert_eq!(page.stats.reviewed_tasks, 2);
    assert_eq!(page.stats.initial_pass, 1);
    assert_eq!(page.stats.first_pass_review_rate, Some(0.5));
    assert_eq!(page.stats.avg_rework_rounds, Some(1.0));
    assert!(page.stats.small_sample);
    assert!(page.next_cursor.is_none());

    let task = query_all(&store, Some("task-2"), None, None);
    assert_eq!(task.rows.len(), 2);
    assert_eq!(task.stats.reviewed_tasks, 1);

    let first = query_all(&store, None, Some(2), None);
    assert_eq!(first.rows.len(), 2);
    let cursor = first.next_cursor.clone().expect("cursor");
    assert!(
        cursor.starts_with("ledger:"),
        "paged cursors use the product prefix: {cursor}"
    );
    let second = query_all(&store, None, Some(2), Some(cursor));
    assert_eq!(second.rows.len(), 1);
    assert!(second.next_cursor.is_none());
    assert_ne!(first.rows[0].review_id, second.rows[0].review_id);

    for bad in ["ledger:missing", "bad-cursor"] {
        let input = LedgerQuery {
            project_id: "proj-a".to_string(),
            task: None,
            batch: None,
            purpose: LedgerPurposeFilter::All,
            orphan_findings: false,
            archived: false,
            cursor: Some(bad.to_string()),
            limit: Some(2),
            json: false,
            actor: None,
        };
        let error =
            wefton_review::review::ledger_query::query(&input, std::time::UNIX_EPOCH, &store)
                .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "cursor {bad}");
        assert_eq!(
            reason_of(&error),
            Some(&JsonValue::String("invalid_cursor".to_string())),
            "cursor {bad}"
        );
    }
}

// BEGIN REPRO TESTS (kept; assertions unchanged)
#[test]
fn repro_reexport_must_not_bless_edited_verdict() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    wefton_review::review::ledger::commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store)
        .unwrap();
    run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    store.delete("quality_events", "r1", None).unwrap();
    assert!(run_ledger::verify_live(&store, "proj-a", "task-1").is_err());
    run_ledger::seal_and_anchor(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(60),
    )
    .unwrap();
    assert!(
        run_ledger::verify_live(&store, "proj-a", "task-1").is_err(),
        "edited verdict was accepted after export"
    );
}

#[test]
fn turn_that_records_no_task_belongs_to_no_run() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    // Written by the task's own assignee, but recording no task and with
    // no link in any run's chain: the agent never ties it to a run.
    store.seed(
        "host-run-records",
        "turn-row-1",
        BTreeMap::from([
            ("kind".to_string(), text("native-rpc")),
            ("action".to_string(), text("send_turn")),
            ("projectId".to_string(), text("proj-a")),
            ("taskIds".to_string(), JsonValue::Array(vec![])),
            ("agentId".to_string(), text("agent-author")),
            ("runId".to_string(), text("run-1")),
            ("turnId".to_string(), text("turn-1")),
        ]),
    );
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").unwrap();
    assert_eq!(bodies.iter().filter(|b| b.kind == "turn").count(), 0);
    run_ledger::verify_chain(&store, "proj-a", "task-1").expect("no run holds the row");
}

#[test]
fn repro_human_requested_approval_is_included() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_approval(&store, "appr-1", "human:operator", "APPROVED", "proj-a");
    store
        .update("approvals", "appr-1", None, &mut |row| {
            row.fields
                .insert("consumedAt".into(), text("2026-01-01T01:00:00Z"));
            Ok(None)
        })
        .unwrap();
    seed_action_audit(&store, "appr-1", "task-1");
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").unwrap();
    assert!(bodies.iter().any(|b| matches!(&b.body, JsonValue::Object(f) if f.get("approval_id") == Some(&text("appr-1")))), "human-requested approval omitted");
}

#[test]
fn repro_precompletion_deletion_must_be_detected() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    wefton_review::review::ledger::commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store)
        .unwrap();
    store.delete("quality_events", "r1", None).unwrap();
    run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    assert!(
        run_ledger::verify_live(&store, "proj-a", "task-1").is_err(),
        "precompletion deletion accepted"
    );
}
// END REPRO TESTS

#[test]
fn first_pass_rate_counts_distinct_tasks() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    commit(&signed_review("r2", "task-1", 0, Verdict::Pass), &store).expect("commit");
    commit(&signed_review("r3", "task-2", 1, Verdict::Fail), &store).expect("commit");
    let page = query_all(&store, None, None, None);
    assert_eq!(page.stats.reviewed_tasks, 2);
    // Two round-zero passes for one task count as one initial pass; the
    // rate must never exceed 100%.
    assert_eq!(page.stats.initial_pass, 1);
    assert_eq!(page.stats.first_pass_review_rate, Some(0.5));
}
