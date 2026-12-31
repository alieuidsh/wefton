use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, ModelSelection, ModelSelectionSource,
};
use wefton_agents::orch_insights::{
    InsightsGroupBy, InsightsReport, InsightsRequest, compute_insights, compute_median,
    format_insights_text,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::audit::AuditRecord;
use wefton_state_ports::store::StoredRecord;

const RUNTIME: &str = "runtime-a";
const MODEL: &str = "model-a";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn signed(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}
fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}
fn float(value: f64) -> JsonValue {
    JsonValue::Number(JsonNumber::Float(value))
}

fn timestamp_out_of_range() -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        "fixture timestamp out of range",
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn ts(ms: u64) -> Result<std::time::SystemTime, WeftonError> {
    i64::try_from(ms).map_err(|_| timestamp_out_of_range())?;
    UNIX_EPOCH
        .checked_add(Duration::from_millis(ms))
        .ok_or_else(timestamp_out_of_range)
}

fn ts_before_epoch(ms: u64) -> Result<std::time::SystemTime, WeftonError> {
    i64::try_from(ms).map_err(|_| timestamp_out_of_range())?;
    UNIX_EPOCH
        .checked_sub(Duration::from_millis(ms))
        .ok_or_else(timestamp_out_of_range)
}

fn agent(id: &str, project_id: &str, role: AgentRole) -> AgentRecord {
    AgentRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: None,
        role,
        runtime_plugin_id: RUNTIME.to_string(),
        model_id: Some(MODEL.to_string()),
        model_selection: ModelSelection {
            model: ModelSelectionSource::Explicit,
            effort: ModelSelectionSource::Explicit,
        },
        effort: Some("medium".to_string()),
        parent_agent_id: None,
        spawned_by_agent_id: None,
        permissions: Vec::new(),
        worktree: None,
        worktree_of: None,
        purpose: None,
        options: None,
        refs: Vec::new(),
        status: AgentStatus::Idle,
        created_at: ts(1).expect("fixed agent timestamp fits"),
        current_turn: None,
        retired_at: None,
        retired_by: None,
    }
}

fn task(id: &str, project_id: &str, assignee: &str, state: &str) -> StoredRecord {
    let mut fields = BTreeMap::new();
    fields.insert("projectId".to_string(), text(project_id));
    fields.insert("assignee".to_string(), text(assignee));
    fields.insert("state".to_string(), text(state));
    fields.insert("createdAt".to_string(), text("1970-01-01T00:00:01.000Z"));
    fields.insert("updatedAt".to_string(), text("1970-01-01T00:00:02.000Z"));
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields,
    }
}

fn done_task_with_review(id: &str, project_id: &str, assignee: &str) -> StoredRecord {
    let mut item = task(id, project_id, assignee, "DONE");
    item.fields
        .insert("updatedAt".to_string(), text("1970-01-01T00:00:05.000Z"));
    let review = BTreeMap::from([("verdict".to_string(), text("PASS"))]);
    item.fields.insert(
        "reviews".to_string(),
        JsonValue::Array(vec![JsonValue::Object(review)]),
    );
    item.fields.insert("reworkRound".to_string(), unsigned(0));
    item
}

fn blocker_message(id: &str, project_id: &str, from: &str, task_id: &str) -> StoredRecord {
    let mut fields = BTreeMap::new();
    fields.insert("project_id".to_string(), text(project_id));
    fields.insert("type".to_string(), text("BLOCKER"));
    fields.insert("from".to_string(), text(from));
    fields.insert("to".to_string(), text("leader"));
    fields.insert("task_id".to_string(), text(task_id));
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields,
    }
}

fn audit_event(
    seq: u64,
    action: &str,
    project_id: &str,
    data: BTreeMap<String, JsonValue>,
) -> Result<AuditRecord, WeftonError> {
    Ok(AuditRecord {
        seq,
        ts: ts(seq)?,
        actor: "system".to_string(),
        action: action.to_string(),
        scope: JsonValue::String(format!("project:{project_id}")),
        correlation_id: JsonValue::Null,
        data: JsonValue::Object(data),
        prev_hash: "prev".to_string(),
        hash: "hash".to_string(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    })
}

fn shared_runtime_events(project_b: &str, worker_b: &str, task_b: &str) -> Vec<AuditRecord> {
    let mut events = Vec::new();
    for seq in 1..=2 {
        let mut data = BTreeMap::new();
        data.insert("projectId".to_string(), text(project_b));
        data.insert("agentId".to_string(), text(worker_b));
        data.insert("taskId".to_string(), text(task_b));
        data.insert("runtimePluginId".to_string(), text(RUNTIME));
        events.push(audit_event(seq, "session.turn", project_b, data).unwrap());
    }
    let mut budget = BTreeMap::new();
    budget.insert("projectId".to_string(), text(project_b));
    budget.insert("agentId".to_string(), text(worker_b));
    budget.insert("runtimePluginId".to_string(), text(RUNTIME));
    budget.insert("used".to_string(), unsigned(5));
    budget.insert("max".to_string(), unsigned(5));
    events.push(audit_event(3, "budget.exhausted", project_b, budget).unwrap());
    events
}

fn request(project_id: &str) -> InsightsRequest {
    InsightsRequest {
        project_id: project_id.to_string(),
        actor: "human:test".to_string(),
        since: None,
        group_by: vec![InsightsGroupBy::Runtime, InsightsGroupBy::Model],
        min_sample: 5,
        now: ts(10_000).expect("fixed request timestamp fits"),
    }
}

#[test]
fn f12_orch_insights_project_filter() {
    let project_a = "project-a";
    let project_b = "project-b";
    let worker_a = "worker-a";
    let worker_b = "worker-b";
    let task_a = task("task-a", project_a, worker_a, "OPEN");
    let task_b = done_task_with_review("task-b", project_b, worker_b);
    let blocker = blocker_message("msg-b", project_b, worker_b, "task-b");

    let agents = vec![
        agent(worker_a, project_a, AgentRole::Worker),
        agent(worker_b, project_b, AgentRole::Worker),
        agent("leader-b", project_b, AgentRole::Leader),
        agent("reviewer-b", project_b, AgentRole::Reviewer),
    ];
    let records = vec![task_a, task_b, blocker];
    let events = shared_runtime_events(project_b, worker_b, "task-b");

    let report_a = compute_insights(&records, &agents, &events, &request(project_a))
        .expect("insights for project A should succeed");
    assert_eq!(report_a.groups.len(), 1);
    let group_a = &report_a.groups[0];
    assert_eq!(
        group_a.group.get("runtime").map(String::as_str),
        Some(RUNTIME)
    );
    assert_eq!(group_a.tasks_assigned, 1);
    assert_eq!(group_a.tasks_done, 0);
    assert_eq!(group_a.budget_holds, 0);
    assert_eq!(group_a.blocker_messages, 0);
    assert_eq!(group_a.avg_turns_per_task, None);
    assert_eq!(group_a.median_turns_per_task, None);

    let report_b = compute_insights(&records, &agents, &events, &request(project_b))
        .expect("insights for project B should succeed");
    assert_eq!(report_b.groups.len(), 1);
    let group_b = &report_b.groups[0];
    assert_eq!(group_b.tasks_assigned, 1);
    assert_eq!(group_b.tasks_done, 1);
    assert_eq!(group_b.passed_first_review, 1);
    assert_eq!(group_b.avg_rework_rounds, Some(0.0));
    assert_eq!(group_b.avg_turns_per_task, Some(2.0));
    assert_eq!(group_b.median_turns_per_task, Some(2.0));
    assert_eq!(group_b.budget_holds, 1);
    assert_eq!(group_b.blocker_messages, 1);
    assert_eq!(group_b.median_duration_seconds, Some(4.0));
}

#[test]
fn e36_orch_insights_task_times_iso() {
    let project = "project-iso";
    let worker = "worker-iso";
    let agents = vec![agent(worker, project, AgentRole::Worker)];

    let mut fields = BTreeMap::new();
    fields.insert("projectId".to_string(), text(project));
    fields.insert("assignee".to_string(), text(worker));
    fields.insert("state".to_string(), text("DONE"));
    fields.insert("createdAt".to_string(), text("2026-11-13T04:00:00.000Z"));
    fields.insert("updatedAt".to_string(), text("2026-11-13T04:00:30.000Z"));
    let t_dur = StoredRecord {
        id: "t-dur".to_string(),
        version: 1,
        fields,
    };
    let mut req = request(project);
    req.since = Some("2026-11-13T04:00:00.000Z".to_string());
    let report = compute_insights(std::slice::from_ref(&t_dur), &agents, &[], &req).unwrap();
    assert_eq!(
        report.groups.iter().map(|g| g.tasks_assigned).sum::<u64>(),
        1
    );
    assert_eq!(report.groups[0].median_duration_seconds, Some(30.0));
    let mut before = t_dur.clone();
    before
        .fields
        .insert("createdAt".to_string(), text("2026-11-13T03:59:59.999Z"));
    let report = compute_insights(&[before], &agents, &[], &req).unwrap();
    assert_eq!(
        report.groups.iter().map(|g| g.tasks_assigned).sum::<u64>(),
        0
    );
    let mut fallback = t_dur;
    fallback
        .fields
        .insert("createdAt".to_string(), JsonValue::Null);
    let report = compute_insights(&[fallback], &agents, &[], &req).unwrap();
    assert_eq!(
        report.groups.iter().map(|g| g.tasks_assigned).sum::<u64>(),
        1
    );
}

#[test]
fn e36_since_edge_table() {
    struct Case {
        name: &'static str,
        since: &'static str,
        task: &'static str,
        now_ms: u64,
        expected: u64,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e36_since_iso_cutoff_counted",
            since: "2026-11-13T04:00:00.000Z",
            task: "2026-11-13T04:00:00.000Z",
            now_ms: 10_000,
            expected: 1,
        },
        Case {
            name: "e36_since_iso_after_counted",
            since: "2026-11-13T04:00:00.000Z",
            task: "2026-11-13T04:00:00.001Z",
            now_ms: 10_000,
            expected: 1,
        },
        Case {
            name: "e36_since_iso_before_dropped",
            since: "2026-11-13T04:00:00.000Z",
            task: "2026-11-13T03:59:59.999Z",
            now_ms: 10_000,
            expected: 0,
        },
        Case {
            name: "e36_since_max_instant",
            since: "+275760-09-13T00:00:00.000Z",
            task: "2026-11-13T00:00:00.000Z",
            now_ms: 1_794_564_000_000,
            expected: 0,
        },
        Case {
            name: "since7_malformed_task_time_ignored",
            since: "2026-11-13",
            task: "2026-11-13T-9223372036854775808:00:00.000Z",
            now_ms: 1_794_564_000_000,
            expected: 0,
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        assert_eq!(
            since_count(case.since, &[case.task], case.now_ms).unwrap(),
            case.expected,
            "case {}",
            case.name
        );
    }
}

#[test]
fn e36_since_null_created_uses_updated() {
    let project = "project-iso";
    let worker = "worker-iso";
    let agents = vec![agent(worker, project, AgentRole::Worker)];
    let mut f = BTreeMap::new();
    f.insert("projectId".to_string(), text(project));
    f.insert("assignee".to_string(), text(worker));
    f.insert("state".to_string(), text("OPEN"));
    f.insert("createdAt".to_string(), JsonValue::Null);
    f.insert("updatedAt".to_string(), text("2026-11-13T04:00:01.000Z"));
    let task = StoredRecord {
        id: "t-null".to_string(),
        version: 1,
        fields: f,
    };
    let mut req = request(project);
    req.since = Some("2026-11-13T04:00:00.000Z".to_string());
    let r = compute_insights(std::slice::from_ref(&task), &agents, &[], &req).unwrap();
    assert_eq!(r.groups.iter().map(|g| g.tasks_assigned).sum::<u64>(), 1);
}

#[test]
fn e36_since_none_counts_all() {
    let project = "project-iso";
    let worker = "worker-iso";
    let agents = vec![agent(worker, project, AgentRole::Worker)];
    let make_task = |id: &str, created: &str| {
        let mut item = task(id, project, worker, "OPEN");
        item.fields.insert("createdAt".to_string(), text(created));
        item.fields.insert("updatedAt".to_string(), text(created));
        item
    };
    let t_cutoff = make_task("t-cutoff", "2026-11-13T04:00:00.000Z");
    let t_after = make_task("t-after", "2026-11-13T04:00:00.001Z");
    let t_before = make_task("t-before", "2026-11-13T03:59:59.999Z");
    let mut req = request(project);
    req.since = None;
    let r = compute_insights(&[t_cutoff, t_after, t_before], &agents, &[], &req).unwrap();
    assert_eq!(r.groups.iter().map(|g| g.tasks_assigned).sum::<u64>(), 3);
}

#[test]
fn f12_compute_median_empty() {
    assert_eq!(compute_median(&[]), 0.0);
}

#[test]
fn f12_compute_median_even_pair() {
    assert_eq!(compute_median(&[1.0, 3.0]), 2.0);
}

#[test]
fn f12_compute_median_huge_pair() {
    assert_eq!(compute_median(&[f64::MAX, f64::MAX]), f64::INFINITY);
    assert_eq!(compute_median(&[1.0, 3.0]), 2.0);
}

#[test]
fn f12_orch_insights_invalid_since() {
    let records: Vec<StoredRecord> = Vec::new();
    let agents: Vec<AgentRecord> = Vec::new();
    let events: Vec<AuditRecord> = Vec::new();
    let mut req = request("project-a");
    req.since = Some("abc".to_string());
    let err = match compute_insights(&records, &agents, &events, &req) {
        Err(err) => err,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "invalid --since format: abc",
        "error message text"
    );
}

#[test]
fn f12_orch_insights_empty_tasks() {
    let records: Vec<StoredRecord> = Vec::new();
    let agents: Vec<AgentRecord> = Vec::new();
    let events: Vec<AuditRecord> = Vec::new();
    let report = compute_insights(&records, &agents, &events, &request("project-a"))
        .expect("empty tasks should succeed");
    assert!(report.groups.is_empty());
}

#[test]
fn f12_format_insights_text_empty() {
    let report = InsightsReport {
        project_id: "project-a".to_string(),
        since: None,
        group_by: vec![InsightsGroupBy::Runtime, InsightsGroupBy::Model],
        min_sample: 5,
        groups: Vec::new(),
    };
    let text = format_insights_text(&report);
    assert!(text.contains("No tasks found matching the criteria."));
    assert!(
        text == "Project: project-a (since: all, group-by: runtime,model, min-sample: 5)\n\nNo tasks found matching the criteria.\n",
        "formatted text"
    );
}

#[test]
fn f12_format_insights_text_renders_groups() {
    let project_b = "project-b";
    let worker_b = "worker-b";
    let task_b = done_task_with_review("task-b", project_b, worker_b);
    let blocker = blocker_message("msg-b", project_b, worker_b, "task-b");

    let agents = vec![
        agent(worker_b, project_b, AgentRole::Worker),
        agent("leader-b", project_b, AgentRole::Leader),
        agent("reviewer-b", project_b, AgentRole::Reviewer),
    ];
    let records = vec![task_b, blocker];
    let events = shared_runtime_events(project_b, worker_b, "task-b");

    let report = compute_insights(&records, &agents, &events, &request(project_b))
        .expect("insights for project B should succeed");
    let text = format_insights_text(&report);
    assert!(text.contains("Project: project-b"));
    assert!(text.contains("too few tasks to compare"));
}

fn since_count(
    since: &str,
    created: &[&str],
    now_ms: u64,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    let project = "project-since";
    let worker = "worker-since";
    let agents = vec![agent(worker, project, AgentRole::Worker)];
    let mut tasks = Vec::new();
    for (i, c) in created.iter().enumerate() {
        let mut item = task(&format!("t-{}", i), project, worker, "OPEN");
        item.fields.insert("createdAt".to_string(), text(c));
        item.fields.insert("updatedAt".to_string(), text(c));
        tasks.push(item);
    }
    let mut req = request(project);
    req.since = Some(since.to_string());
    req.now = ts(now_ms)?;
    let r = compute_insights(&tasks, &agents, &[], &req)?;
    Ok(r.groups.iter().map(|g| g.tasks_assigned).sum())
}

#[test]
fn e36_since_form_table() {
    struct Case {
        name: &'static str,
        since: &'static str,
        before: &'static str,
        at: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e36_since_date_only_utc",
            since: "2026-11-13",
            before: "2026-11-12T23:59:59.999Z",
            at: "2026-11-13T00:00:00.000Z",
        },
        Case {
            name: "e36_since_zulu_datetime",
            since: "2026-11-13T10:00:00Z",
            before: "2026-11-13T09:59:59.999Z",
            at: "2026-11-13T10:00:00.000Z",
        },
        Case {
            name: "e36_since_offset_form",
            since: "2026-11-13T10:00:00+08:00",
            before: "2026-11-13T01:59:59.999Z",
            at: "2026-11-13T02:00:00.000Z",
        },
        Case {
            name: "e36_since_days_form",
            since: "7d",
            before: "2026-11-06T09:59:59.999Z",
            at: "2026-11-06T10:00:00.000Z",
        },
        Case {
            name: "e36_since_day_rollover",
            since: "2026-02-30",
            before: "2026-03-01T23:59:59.999Z",
            at: "2026-03-02T00:00:00.000Z",
        },
        Case {
            name: "e36_since_hour_24",
            since: "2026-11-13T24:00:00Z",
            before: "2026-11-13T23:59:59.999Z",
            at: "2026-11-14T00:00:00.000Z",
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        assert_eq!(
            since_count(case.since, &[case.before, case.at], 1_794_564_000_000).unwrap(),
            1,
            "case {}",
            case.name
        );
    }
}
#[test]
fn e36_since_year_1000() {
    assert_eq!(
        since_count("1000", &["1970-01-01T00:00:00.000Z"], 1_794_564_000_000).unwrap(),
        1
    );
}

#[test]
fn e36_since_huge_days() {
    assert_eq!(
        since_count(
            "99999999999999999999999d",
            &["1970-01-01T00:00:00.000Z"],
            1_794_564_000_000
        )
        .unwrap(),
        1
    );
    assert_eq!(
        since_count(
            "1000000000000000000000000000000000000000000d",
            &["1970-01-01T00:00:00.000Z"],
            1_794_564_000_000
        )
        .unwrap(),
        1
    );
}

#[test]
fn e36_since_out_of_range_refused() {
    let err = since_count(
        "+275760-09-13T00:00:00.001Z",
        &["2026-11-13T00:00:00.000Z"],
        1_794_564_000_000,
    )
    .unwrap_err();
    assert_eq!(
        err.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert!(
        err.message == "invalid --since format: +275760-09-13T00:00:00.001Z",
        "error message text"
    );
}
#[test]
fn e36_since_no_offset_refused() {
    let err = since_count(
        "2026-11-13T10:00",
        &["2026-11-13T09:59:59.999Z", "2026-11-13T10:00:00.000Z"],
        1_794_564_000_000,
    )
    .unwrap_err();
    assert_eq!(
        err.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert!(
        err.message == "invalid --since format: 2026-11-13T10:00",
        "error message text"
    );
}
#[test]
fn e36_since_legacy_refused() {
    for case in [
        "Nov 13 2026",
        "12345",
        "   ",
        "+7d",
        "7 d",
        "2026-11-13t10:00Z",
        "2026-11-13 10:00Z",
        "2026-11-13T10:00:00+0800",
        "-000000-01-01",
        "2026-11-13T24:00:01Z",
        "2026-11-13T10:60Z",
        "日本語",
        "2026-11-1３",
    ] {
        let err = since_count(
            case,
            &["2026-11-13T09:59:59.999Z", "2026-11-13T10:00:00.000Z"],
            1_794_564_000_000,
        )
        .unwrap_err();
        assert_eq!(
            err.code,
            wefton_foundation::core_error::ErrorCode::InvalidInput
        );
        assert!(
            err.message == format!("invalid --since format: {case}"),
            "error message text"
        );
    }
}

#[test]
fn since7_pre_epoch_times() {
    let mut item = task("t", "p", "a", "OPEN");
    item.fields
        .insert("createdAt".to_string(), text("1970-01-01T00:00:00.000Z"));
    let mut req = request("p");
    req.now = match ts_before_epoch(1) {
        Ok(time) => time,
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message == "fixture timestamp out of range",
                "timestamp error text"
            );
            return;
        }
    };
    req.since = Some("0d".to_string());
    let report = compute_insights(std::slice::from_ref(&item), &[], &[], &req).unwrap();
    assert_eq!(
        report.groups.iter().map(|g| g.tasks_assigned).sum::<u64>(),
        1
    );
    item.fields
        .insert("createdAt".to_string(), text("1969-12-31T23:59:59.999Z"));
    req.since = Some("1969-12-31".to_string());
    let report = compute_insights(&[item], &[], &[], &req).unwrap();
    assert_eq!(
        report.groups.iter().map(|g| g.tasks_assigned).sum::<u64>(),
        1
    );
}

#[test]
fn since7_rework_overflow_error() {
    let mut first = done_task_with_review("a", "p", "worker");
    let mut second = done_task_with_review("b", "p", "worker");
    first
        .fields
        .insert("reworkRound".to_string(), float(f64::MAX));
    second
        .fields
        .insert("reworkRound".to_string(), float(f64::MAX));
    let err = match compute_insights(&[first, second], &[], &[], &request("p")) {
        Err(err) => err,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "rework total out of range",
        "error message text"
    );
}

#[test]
fn since7_assignee_turn_fallback() {
    let mut data = BTreeMap::new();
    data.insert("agentId".to_string(), text("worker"));
    let event = audit_event(1_500, "session.turn", "p", data.clone()).unwrap();
    let item = task("t", "p", "worker", "DONE");
    let report = compute_insights(&[item], &[], &[event], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(1.0));
    assert_eq!(report.groups[0].median_turns_per_task, Some(1.0));

    let later = audit_event(10_000, "session.turn", "p", data.clone()).unwrap();
    let open = task("t", "p", "worker", "OPEN");
    let report =
        compute_insights(&[open], &[], std::slice::from_ref(&later), &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(1.0));
    assert_eq!(report.groups[0].median_turns_per_task, Some(1.0));

    let mut no_start = task("t", "p", "worker", "DONE");
    no_start
        .fields
        .insert("createdAt".to_string(), JsonValue::Null);
    let early = audit_event(500, "session.turn", "p", data).unwrap();
    let report = compute_insights(&[no_start], &[], &[early], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(1.0));
    assert_eq!(report.groups[0].median_turns_per_task, Some(1.0));

    let mut no_end = task("t", "p", "worker", "DONE");
    no_end
        .fields
        .insert("updatedAt".to_string(), text("unreadable"));
    let report =
        compute_insights(&[no_end], &[], std::slice::from_ref(&later), &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(1.0));
    assert_eq!(report.groups[0].median_turns_per_task, Some(1.0));

    let terminal = task("t", "p", "worker", "DONE");
    let report = compute_insights(&[terminal], &[], &[later], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, None);
    assert_eq!(report.groups[0].median_turns_per_task, None);
}

#[test]
fn finite_float_turns() {
    let mut item = task("t", "p", "worker", "OPEN");
    item.fields.insert("turns".to_string(), float(2.0));
    let report = compute_insights(std::slice::from_ref(&item), &[], &[], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(2.0));
    assert_eq!(report.groups[0].median_turns_per_task, Some(2.0));

    item.fields.insert("turns".to_string(), float(2.5));
    let report = compute_insights(std::slice::from_ref(&item), &[], &[], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(2.5));
    assert_eq!(report.groups[0].median_turns_per_task, Some(2.5));

    item.fields.insert("turns".to_string(), text("2"));
    let mut data = BTreeMap::new();
    data.insert("taskId".to_string(), text("t"));
    let event = audit_event(1_500, "session.turn", "p", data).unwrap();
    let report = compute_insights(&[item], &[], &[event], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(1.0));
    assert_eq!(report.groups[0].median_turns_per_task, Some(1.0));
}

#[test]
fn since7_explicit_zero_rework() {
    let item = done_task_with_review("t", "p", "worker");
    let mut data = BTreeMap::new();
    data.insert("taskId".to_string(), text("t"));
    data.insert("verdict".to_string(), text("FAIL"));
    let event = audit_event(1, "task.review", "p", data).unwrap();
    let report = compute_insights(&[item], &[], &[event], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_rework_rounds, Some(0.0));
}

#[test]
fn since7_group_label_order() {
    let item = task("t", "p", "worker", "OPEN");
    let agents = [agent("worker", "p", AgentRole::Worker)];
    let report = compute_insights(&[item], &agents, &[], &request("p")).unwrap();
    let rendered = format_insights_text(&report);
    assert!(rendered.contains("runtime-a / model-a"));
    assert!(rendered.contains("  - runtime-a / model-a: review data absent"));
    assert!(!rendered.contains("model-a / runtime-a"));
}

#[test]
fn since7_ecmascript_whitespace() {
    let dates = ["2026-11-06T09:59:59.999Z", "2026-11-06T10:00:00.000Z"];
    assert_eq!(
        since_count("\u{FEFF}7d\u{FEFF}", &dates, 1_794_564_000_000).unwrap(),
        1
    );
    assert_eq!(since_count("7d", &dates, 1_794_564_000_000).unwrap(), 1);
    let err = since_count("\u{0085}7d", &dates, 1_794_564_000_000).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "invalid --since format: \u{0085}7d",
        "error message text"
    );
}

#[test]
fn since7_negative_half_cent_median() {
    assert_eq!(compute_median(&[-0.005, -0.005]), 0.0);
}

#[test]
fn finite_float_turns_negative_half() {
    let mut item = task("t", "p", "worker", "OPEN");
    item.fields.insert("turns".to_string(), float(-1.125));
    let report = compute_insights(&[item], &[], &[], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(-1.12));
    assert_eq!(report.groups[0].median_turns_per_task, Some(-1.125));
}

#[test]
fn project_filter_foreign_assignee() {
    let item = task("t", "project-a", "foreign", "OPEN");
    let mut foreign = agent("foreign", "project-b", AgentRole::Worker);
    foreign.runtime_plugin_id = "foreign-runtime".to_string();
    foreign.model_id = Some("foreign-model".to_string());
    foreign.effort = Some("foreign-effort".to_string());
    let mut req = request("project-a");
    req.group_by = vec![
        InsightsGroupBy::Runtime,
        InsightsGroupBy::Model,
        InsightsGroupBy::Effort,
    ];
    let report = compute_insights(&[item], &[foreign], &[], &req).unwrap();
    assert_eq!(report.groups[0].tasks_assigned, 1);
    let expected = BTreeMap::from([
        ("runtime".to_string(), "(unknown)".to_string()),
        ("model".to_string(), "(none)".to_string()),
        ("effort".to_string(), "(none)".to_string()),
    ]);
    assert_eq!(report.groups[0].group, expected);
    let rendered = format_insights_text(&report);
    assert!(!rendered.contains("foreign-runtime"));
    assert!(!rendered.contains("foreign-model"));
    assert!(!rendered.contains("foreign-effort"));
}

#[test]
fn finite_float_rework_rounds() {
    let mut item = done_task_with_review("t", "p", "worker");
    item.fields.insert("reworkRound".to_string(), float(2.0));
    let report = compute_insights(&[item], &[], &[], &request("p")).unwrap();
    assert_eq!(report.groups[0].reviewed_tasks, 1);
    assert_eq!(report.groups[0].avg_rework_rounds, Some(2.0));
    assert_eq!(report.groups[0].passed_first_review, 0);
    assert_eq!(report.groups[0].first_pass_review_rate, Some(0.0));
}

#[test]
fn finite_number_decoder_cases() {
    let cases = [
        (signed(2), 2.0, 2.0),
        (unsigned(2), 2.0, 2.0),
        (float(2.0), 2.0, 2.0),
        (float(2.5), 2.5, 2.5),
        (signed(-1), -1.0, -1.0),
        (
            signed(i64::MIN),
            -9_223_372_036_854_775_808.0,
            -9_223_372_036_854_775_808.0,
        ),
        (
            signed(i64::MAX),
            9_223_372_036_854_775_808.0,
            9_223_372_036_854_775_808.0,
        ),
        (float(-0.0), 0.0, 0.0),
        (
            unsigned(u64::MAX),
            18_446_744_073_709_551_616.0,
            18_446_744_073_709_551_616.0,
        ),
        (float(f64::MAX), f64::MAX, f64::INFINITY),
        (float(f64::NAN), 1.0, 1.0),
        (text("2"), 1.0, 1.0),
        (JsonValue::Null, 1.0, 1.0),
        (unsigned(0), 0.0, 0.0),
    ];
    for (value, expected_median, expected_average) in cases {
        let mut item = task("t", "p", "worker", "OPEN");
        item.fields.insert("turns".to_string(), value);
        let mut data = BTreeMap::new();
        data.insert("taskId".to_string(), text("t"));
        let event = audit_event(1_500, "session.turn", "p", data).unwrap();
        let report = compute_insights(&[item], &[], &[event], &request("p")).unwrap();
        assert_eq!(
            report.groups[0].median_turns_per_task,
            Some(expected_median)
        );
        assert_eq!(report.groups[0].avg_turns_per_task, Some(expected_average));
    }
}

#[test]
fn integer_number_decoder_cases() {
    let cases = [
        (signed(2), 1),
        (unsigned(2), 1),
        (float(2.0), 1),
        (float(2.5), 0),
        (signed(-1), 0),
        (signed(i64::MIN), 0),
        (signed(i64::MAX), 1),
        (float(-0.0), 0),
        (unsigned(u64::MAX), 1),
        (float(f64::MAX), 1),
        (float(f64::NAN), 0),
        (text("2"), 0),
        (JsonValue::Null, 0),
        (unsigned(0), 0),
    ];
    for (value, expected_reviewed) in cases {
        let mut item = task("t", "p", "worker", "OPEN");
        item.fields.insert("reworkRound".to_string(), value);
        let report = compute_insights(&[item], &[], &[], &request("p")).unwrap();
        assert_eq!(report.groups[0].reviewed_tasks, expected_reviewed);
    }
}

#[test]
fn number_fallback_decoder_cases() {
    let cases = [
        (signed(2), 2.0),
        (unsigned(2), 2.0),
        (float(2.0), 2.0),
        (float(2.5), 2.5),
        (signed(-1), -1.0),
        (signed(i64::MIN), -9_223_372_036_854_775_808.0),
        (signed(i64::MAX), 9_223_372_036_854_775_808.0),
        (float(-0.0), 0.0),
        (unsigned(u64::MAX), 18_446_744_073_709_551_616.0),
        (float(f64::MAX), f64::INFINITY),
        (text("2"), 2.0),
        (JsonValue::Null, 1.0),
        (unsigned(0), 0.0),
    ];
    for (value, expected) in cases {
        let mut item = task("t", "p", "worker", "OPEN");
        item.fields.insert("reworkRound".to_string(), value);
        let mut data = BTreeMap::new();
        data.insert("taskId".to_string(), text("t"));
        data.insert("verdict".to_string(), text("FAIL"));
        let event = audit_event(1, "task.review", "p", data).unwrap();
        let report = compute_insights(&[item], &[], &[event], &request("p")).unwrap();
        assert_eq!(report.groups[0].reviewed_tasks, 1);
        assert_eq!(report.groups[0].avg_rework_rounds, Some(expected));
    }
}

#[test]
fn rework_finite_precision_loss() {
    let mut first = done_task_with_review("a", "p", "worker");
    let mut second = done_task_with_review("b", "p", "worker");
    first.fields.insert("reworkRound".to_string(), float(1.0));
    second
        .fields
        .insert("reworkRound".to_string(), float(1e-20));
    let report = compute_insights(&[first, second], &[], &[], &request("p")).unwrap();
    assert_eq!(report.groups[0].reviewed_tasks, 2);
    assert_eq!(report.groups[0].avg_rework_rounds, Some(0.5));
}

#[test]
fn rework_string_accumulation_order() {
    let mut first = done_task_with_review("a", "p", "worker");
    let mut second = done_task_with_review("b", "p", "worker");
    first.fields.insert("reworkRound".to_string(), text("2"));
    second.fields.insert("reworkRound".to_string(), unsigned(3));
    let report = compute_insights(&[first, second], &[], &[], &request("p")).unwrap();
    assert_eq!(report.groups[0].reviewed_tasks, 2);
    assert_eq!(report.groups[0].avg_rework_rounds, Some(11.5));
}

#[test]
fn review_event_missing_verdict_no_fallback() {
    let item = done_task_with_review("t", "p", "worker");
    let mut data = BTreeMap::new();
    data.insert("taskId".to_string(), text("t"));
    let event = audit_event(1, "task.review", "p", data).unwrap();
    let report = compute_insights(&[item], &[], &[event], &request("p")).unwrap();
    assert_eq!(report.groups[0].reviewed_tasks, 1);
    assert_eq!(report.groups[0].passed_first_review, 0);
    assert_eq!(report.groups[0].first_pass_review_rate, Some(0.0));
}

#[test]
fn rework_nonfinite_number_is_error() {
    let mut item = done_task_with_review("t", "p", "worker");
    item.fields
        .insert("reworkRound".to_string(), float(f64::NAN));
    let err = match compute_insights(&[item], &[], &[], &request("p")) {
        Err(err) => err,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "rework total out of range",
        "error message text"
    );
}

#[test]
fn parity_complete_metric_snapshot() {
    let mut a = done_task_with_review("a", "p", "worker");
    let mut b = task("b", "p", "worker", "CANCELLED");
    let mut c = done_task_with_review("c", "p", "worker");
    let d = task("d", "p", "worker", "REPORTED");
    let e = task("e", "p", "worker", "OPEN");
    a.fields.insert("turns".into(), unsigned(1));
    b.fields.insert("turns".into(), unsigned(3));
    b.fields.insert("reworkRound".into(), unsigned(2));
    b.fields.insert("budgetHeld".into(), JsonValue::Bool(true));
    c.fields.insert("state".into(), text("FAILED"));
    c.fields
        .insert("updatedAt".into(), text("1970-01-01T00:00:02.000Z"));
    c.fields.insert("turns".into(), unsigned(2));
    c.fields.insert("reworkRound".into(), unsigned(1));
    c.fields.insert("blockedReason".into(), text("budget"));
    let data = BTreeMap::from([("taskId".into(), text("d"))]);
    let events = [
        audit_event(1, "session.turn", "p", data.clone()).unwrap(),
        audit_event(2, "session.turn", "p", data).unwrap(),
    ];
    let mut req = request("p");
    req.group_by.clear();
    let report = compute_insights(
        &[a, b, c, d, e],
        &[agent("worker", "p", AgentRole::Worker)],
        &events,
        &req,
    )
    .unwrap();
    assert_eq!(report.project_id, "p");
    assert_eq!(report.since, None);
    assert_eq!(report.min_sample, 5);
    assert_eq!(
        report.group_by,
        vec![InsightsGroupBy::Runtime, InsightsGroupBy::Model]
    );
    let g = &report.groups[0];
    assert_eq!(g.tasks_assigned, 5);
    assert_eq!(g.tasks_done, 1);
    assert_eq!(g.tasks_cancelled_failed, 2);
    assert_eq!(g.reviewed_tasks, 3);
    assert_eq!(g.passed_first_review, 1);
    assert_eq!(g.first_pass_review_rate, Some(33.33));
    assert_eq!(g.avg_rework_rounds, Some(1.0));
    assert_eq!(g.avg_turns_per_task, Some(2.0));
    assert_eq!(g.median_turns_per_task, Some(2.0));
    assert_eq!(g.median_duration_seconds, Some(1.0));
    assert_eq!(g.budget_holds, 2);
    assert_eq!(g.blocker_messages, 0);
    assert!(!g.small_sample);
    assert_eq!(g.notes, Vec::<String>::new());
}

#[test]
fn parity_project_fields_and_event_scope() {
    let mut item = task("t", "p", "worker", "OPEN");
    item.fields.insert("project_id".into(), text("foreign"));
    let mut message = blocker_message("m", "foreign", "worker", "t");
    message.fields.insert("projectId".into(), text("p"));
    let mut data = BTreeMap::from([
        ("project_id".into(), text("p")),
        ("agentId".into(), text("worker")),
    ]);
    let rejected = audit_event(1, "budget.held", "foreign", data.clone()).unwrap();
    data.insert("projectId".into(), text("p"));
    let accepted = audit_event(2, "budget.held", "foreign", data).unwrap();
    let report =
        compute_insights(&[item, message], &[], &[rejected, accepted], &request("p")).unwrap();
    assert_eq!(report.groups[0].tasks_assigned, 1);
    assert_eq!(report.groups[0].blocker_messages, 1);
    assert_eq!(report.groups[0].budget_holds, 1);
}

#[test]
fn parity_empty_assignee_and_runtime() {
    let empty = task("t", "p", "", "OPEN");
    let data = BTreeMap::from([("agentId".into(), text(""))]);
    let event = audit_event(1500, "session.turn", "p", data).unwrap();
    let report = compute_insights(
        &[empty],
        &[agent("", "p", AgentRole::Worker)],
        &[event],
        &request("p"),
    )
    .unwrap();
    assert_eq!(
        report.groups[0].group.get("runtime").map(String::as_str),
        Some("(unknown)")
    );
    assert_eq!(report.groups[0].avg_turns_per_task, None);
    let item = task("t", "p", "worker", "OPEN");
    let mut worker = agent("worker", "p", AgentRole::Worker);
    worker.runtime_plugin_id.clear();
    let data = BTreeMap::from([("runtimePluginId".into(), text(""))]);
    let event = audit_event(1, "budget.held", "p", data).unwrap();
    let report = compute_insights(&[item], &[worker], &[event], &request("p")).unwrap();
    assert_eq!(report.groups[0].budget_holds, 0);
    assert_eq!(
        report.groups[0].group.get("runtime").map(String::as_str),
        Some("")
    );
}

#[test]
fn parity_blocker_identity_and_nullish_fields() {
    let item = task("t", "p", "worker", "OPEN");
    let values = [
        unsigned(1),
        float(1.0),
        text("1"),
        JsonValue::Bool(true),
        JsonValue::Object(BTreeMap::new()),
        JsonValue::Object(BTreeMap::new()),
        signed(0),
        float(-0.0),
        JsonValue::Array(Vec::new()),
        text("t"),
        text("9"),
    ];
    let mut events = Vec::new();
    for (index, value) in values.into_iter().enumerate() {
        let data = BTreeMap::from([("taskId".into(), text("t")), ("messageId".into(), value)]);
        events.push(audit_event(index as u64, "task.worker_blocked", "p", data).unwrap());
    }
    let data = BTreeMap::from([("agentId".into(), text("worker"))]);
    events.push(audit_event(9, "task.worker_blocked", "p", data).unwrap());
    let data = BTreeMap::from([
        ("agentId".into(), JsonValue::Bool(false)),
        ("from".into(), text("worker")),
    ]);
    events.push(audit_event(20, "task.worker_blocked", "p", data).unwrap());
    let data = BTreeMap::from([
        ("agentId".into(), JsonValue::Null),
        ("from".into(), text("worker")),
    ]);
    events.push(audit_event(21, "task.worker_blocked", "p", data).unwrap());
    let mut duplicate = blocker_message("t", "p", "worker", "t");
    duplicate
        .fields
        .insert("task_id".into(), JsonValue::Bool(false));
    let mut rejected = blocker_message("reject", "p", "nobody", "t");
    rejected
        .fields
        .insert("task_id".into(), JsonValue::Bool(false));
    rejected.fields.insert("taskId".into(), text("t"));
    let report =
        compute_insights(&[item, duplicate, rejected], &[], &events, &request("p")).unwrap();
    assert_eq!(report.groups[0].blocker_messages, 11);
}

#[test]
fn parity_rework_coercion_and_strict_zero() {
    let cases = [
        (JsonValue::Bool(false), 0.0, 0),
        (JsonValue::Bool(true), 1.0, 0),
        (text(""), 0.0, 0),
        (text("2"), 2.0, 0),
        (text("b11"), 3.0, 0),
        (text("x10"), 16.0, 0),
        (text("o10"), 8.0, 0),
        (text("\u{FEFF}"), 0.0, 0),
        (JsonValue::Array(Vec::new()), 0.0, 0),
        (JsonValue::Array(vec![text("2")]), 2.0, 0),
        (
            JsonValue::Array(vec![JsonValue::Array(vec![text("2")])]),
            2.0,
            0,
        ),
        (float(-0.0), 0.0, 1),
    ];
    for (value, average, passed) in cases {
        let mut item = done_task_with_review("t", "p", "worker");
        item.fields.insert("reworkRound".into(), value);
        let report = compute_insights(&[item], &[], &[], &request("p")).unwrap();
        assert_eq!(report.groups[0].avg_rework_rounds, Some(average));
        assert_eq!(report.groups[0].passed_first_review, passed);
    }
    for value in [
        text("invalid"),
        JsonValue::Object(BTreeMap::new()),
        JsonValue::Array(vec![text("1"), text("2")]),
    ] {
        let mut item = done_task_with_review("t", "p", "worker");
        item.fields.insert("reworkRound".into(), value);
        let error = match compute_insights(&[item], &[], &[], &request("p")) {
            Err(error) => error,
            Ok(_) => panic!("expected non-finite coercion"),
        };
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message == "rework total out of range",
            "error message text"
        );
    }
}

#[test]
fn parity_sequential_sum_and_median_rounding() {
    let mut items = Vec::new();
    for (index, value) in [1e16, 1.0, -1e16].into_iter().enumerate() {
        let mut item = task(&index.to_string(), "p", "worker", "OPEN");
        item.fields.insert("turns".into(), float(value));
        items.push(item);
    }
    let report = compute_insights(&items, &[], &[], &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(0.0));
    assert_eq!(report.groups[0].median_turns_per_task, Some(1.0));
    assert_eq!(
        compute_median(&[-0.005, -0.005]).to_bits(),
        (-0.0_f64).to_bits()
    );
    assert_eq!(compute_median(&[1.0, 5.0, 3.0]), 3.0);
    assert_eq!(
        compute_median(&[f64::INFINITY, f64::INFINITY]),
        f64::INFINITY
    );
    assert!(compute_median(&[f64::NAN]).is_nan());
}

#[test]
fn parity_duration_first_report_and_invalid_report() {
    let item = task("t", "p", "worker", "DONE");
    let data = BTreeMap::from([("taskId".into(), text("t"))]);
    let first = audit_event(1500, "task.report", "p", data.clone()).unwrap();
    let second = audit_event(1800, "task.verify", "p", data.clone()).unwrap();
    let report = compute_insights(
        std::slice::from_ref(&item),
        &[],
        &[first, second],
        &request("p"),
    )
    .unwrap();
    assert_eq!(report.groups[0].median_duration_seconds, Some(0.5));
    let invalid_time = match ts(8_640_000_000_000_001) {
        Ok(time) => time,
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message == "fixture timestamp out of range",
                "timestamp error text"
            );
            return;
        }
    };
    let mut invalid = audit_event(1, "task.report", "p", data).unwrap();
    invalid.ts = invalid_time;
    let report = compute_insights(&[item], &[], &[invalid], &request("p")).unwrap();
    assert_eq!(report.groups[0].median_duration_seconds, Some(1.0));
}

#[test]
fn parity_input_validation_and_iso_hour24() {
    for (project, actor, message) in [
        ("", "human:test", "projectId is required"),
        ("p", "", "actor is required"),
    ] {
        let mut req = request(project);
        req.actor = actor.into();
        let error = match compute_insights(&[], &[], &[], &req) {
            Err(error) => error,
            Ok(_) => panic!("expected invalid input"),
        };
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message == message, "error message text");
    }
    let error = since_count("2026-11-13T24:00:00.0001Z", &[], 0).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "invalid --since format: 2026-11-13T24:00:00.0001Z",
        "error message text"
    );
    assert_eq!(
        since_count(
            &format!("{}d", "9".repeat(400)),
            &["1970-01-01T00:00:00.000Z"],
            0
        )
        .unwrap(),
        1
    );
}

#[test]
fn parity_deterministic_group_order() {
    let mut agents = Vec::new();
    let mut items = Vec::new();
    for (id, model) in [("z", "é"), ("x", "a"), ("y", "A")] {
        let mut worker = agent(id, "p", AgentRole::Worker);
        worker.model_id = Some(model.into());
        agents.push(worker);
        items.push(task(id, "p", id, "OPEN"));
    }
    let report = compute_insights(&items, &agents, &[], &request("p")).unwrap();
    let models: Vec<_> = report
        .groups
        .iter()
        .map(|group| group.group["model"].as_str())
        .collect();
    assert_eq!(models, vec!["A", "a", "é"]);
}

#[test]
fn parity_typed_json_assignee_and_timestamp_coercion() {
    let mut item = task("t", "p", "worker", "OPEN");
    item.fields.insert("assignee".into(), unsigned(2));
    let data = BTreeMap::from([("agentId".into(), float(2.0))]);
    let events = [
        audit_event(1500, "session.turn", "p", data.clone()).unwrap(),
        audit_event(1500, "budget.held", "p", data).unwrap(),
    ];
    let report =
        compute_insights(std::slice::from_ref(&item), &[], &events, &request("p")).unwrap();
    assert_eq!(report.groups[0].avg_turns_per_task, Some(1.0));
    assert_eq!(report.groups[0].budget_holds, 1);
    for value in [unsigned(1970), JsonValue::Array(vec![text("1970-01-01")])] {
        item.fields.insert("createdAt".into(), value);
        let mut req = request("p");
        req.since = Some("1970-01-01".into());
        let report = compute_insights(std::slice::from_ref(&item), &[], &[], &req).unwrap();
        assert_eq!(report.groups[0].tasks_assigned, 1);
    }
}

#[test]
fn parity_absent_metrics_and_small_sample() {
    let item = task("t", "p", "worker", "OPEN");
    let report = compute_insights(&[item], &[], &[], &request("p")).unwrap();
    let g = &report.groups[0];
    assert_eq!(g.tasks_assigned, 1);
    assert_eq!(g.reviewed_tasks, 0);
    assert_eq!(g.first_pass_review_rate, None);
    assert_eq!(g.avg_rework_rounds, None);
    assert_eq!(g.avg_turns_per_task, None);
    assert_eq!(g.median_duration_seconds, None);
    assert!(g.small_sample);
    assert_eq!(
        g.notes,
        vec![
            "review data absent",
            "turn data missing",
            "task duration data missing"
        ]
    );
}

#[test]
fn parity_duplicate_dimensions_and_utf16_text() {
    let item = task("t", "p", "worker", "OPEN");
    let worker = agent("worker", "p", AgentRole::Worker);
    let mut req = request("p");
    req.group_by = vec![
        InsightsGroupBy::Runtime,
        InsightsGroupBy::Runtime,
        InsightsGroupBy::Model,
    ];
    let report = compute_insights(
        std::slice::from_ref(&item),
        std::slice::from_ref(&worker),
        &[],
        &req,
    )
    .unwrap();
    let output = format_insights_text(&report);
    assert_eq!(
        output.lines().nth(3).unwrap().split("  ").next(),
        Some("runtime-a / model-a")
    );
    assert_eq!(
        output.lines().last(),
        Some(
            "  - runtime-a / model-a: review data absent; turn data missing; task duration data missing"
        )
    );
    req.group_by = vec![InsightsGroupBy::Effort];
    let mut worker = worker;
    worker.effort = Some("🙂".into());
    let mut report = compute_insights(&[item], &[worker], &[], &req).unwrap();
    report.groups[0].avg_turns_per_task = Some(f64::INFINITY);
    report.groups[0].median_turns_per_task = Some(f64::INFINITY);
    let output = format_insights_text(&report);
    assert_eq!(
        output
            .lines()
            .nth(3)
            .unwrap()
            .chars()
            .take(7)
            .collect::<String>(),
        "🙂     1"
    );
    assert!(output.contains("Infinity / Infinity"));
}

#[test]
fn median_mixed_nan_v8_parity() {
    const N: f64 = f64::NAN;
    assert_eq!(compute_median(&[3.0, 2.0, 1.0, N, 0.0]), 2.0);
    let cases: &[(&[f64], f64)] = &[
        (&[3., 2., 1., N, 0.], 2.),
        (&[N, 1.], N),
        (&[1., N, 0.], N),
        (&[2., N, 1., 0.], N),
        (&[N, 3., 2., 1.], 1.5),
        (&[5., 4., N, 3., 2., 1.], 3.5),
        (&[N], N),
        (&[N, N], N),
        (&[N, 2., N, 1.], N),
        (&[1., 2., 3., N], 2.5),
        (&[0., -0., N, -1.], N),
        (&[N, 1., -3., -2., -4., N, -4., 4., N], -2.),
        (&[-1., 1., 3., -4., 2., 2.], 1.5),
        (&[N, 4., 3., -3., 3., 2., 0.], 2.),
        (&[2., 3., -2., 3.], 2.5),
        (&[1., 2., 4., N], 3.),
        (&[1., -3., 0., 1., -1., -1.], -0.5),
        (&[0., -3., -1., 0., -3., -2., -3., N], -1.5),
        (&[0., N, N, 2., 3., 2., 3., -1., -3.], -1.),
        (&[-3., -1., 1., -2., 3., -3.], -1.5),
        (&[0., -2., 0., 3.], 0.),
        (&[3., N, N, 0., -3., -1.], N),
        (&[1., 0., N, -1., N, N, 2., N], N),
        (&[4., -3., N, -1.], 1.5),
        (&[-4., 3., 0., N, -2., 3., 2., 1., 1., -2., 1.], 1.),
    ];
    for (input, expected) in cases {
        let actual = compute_median(input);
        assert!(
            (actual.is_nan() && expected.is_nan()) || actual.to_bits() == expected.to_bits(),
            "median matches reference"
        );
    }
}

#[test]
fn median_nan_large_fallback_is_deterministic() {
    let mut values = vec![3.0, 2.0, 1.0, f64::NAN, 0.0];
    values.extend(std::iter::repeat_n(4.0, 59));
    assert_eq!(values.len(), 64);
    assert_eq!(compute_median(&values), 4.0);
    assert_eq!(compute_median(&values), 4.0);
}

#[test]
fn checked_fixture_timestamp_u64_max() {
    let error = ts(u64::MAX).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "fixture timestamp out of range",
        "timestamp error text"
    );
    let error = ts_before_epoch(u64::MAX).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "fixture timestamp out of range",
        "timestamp error text"
    );
    let error = match audit_event(u64::MAX, "session.turn", "p", BTreeMap::new()) {
        Err(error) => error,
        Ok(_) => panic!("expected timestamp error"),
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "fixture timestamp out of range",
        "timestamp error text"
    );
}
