use std::collections::BTreeMap;
use wefton_agents::orch_insights::{InsightsGroupBy, InsightsRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

use crate::stats_insights_fixtures::*;

#[test]
fn edge_insights_since_text_classes() {
    let collections = demo_collections();
    let svc = service(collections, None);
    let mut request = request_for("P", "human:Alice");
    for since in [None, Some(""), Some("1111")] {
        request.since = since.map(str::to_string);
        assert!(
            wefton_agents::stats_insights::insights_for(&svc, &request)
                .expect("report")
                .groups
                .is_empty()
        );
    }
    for since in [" ", "é", "not-a-date", "-5d"] {
        request.since = Some(since.into());
        assert_eq!(
            wefton_agents::stats_insights::insights_for(&svc, &request)
                .expect_err("invalid since")
                .code,
            ErrorCode::InvalidInput
        );
    }
}

#[test]
fn edge_insights_duplicate_group() {
    let mut collections = demo_collections();
    push_record(
        &mut collections,
        "tasks",
        record("t", vec![("project_id", s("P"))]),
    );
    let request = InsightsRequest {
        group_by: vec![InsightsGroupBy::Runtime, InsightsGroupBy::Runtime],
        ..request_for("P", "human:Alice")
    };
    let report = wefton_agents::stats_insights::insights_for(&service(collections, None), &request)
        .expect("report");
    assert_eq!(report.groups[0].group.len(), 1);
}

#[test]
fn edge_since_zero_clock_fields_filter() {
    let mut collections = demo_collections();
    push_record(
        &mut collections,
        "tasks",
        record(
            "t",
            vec![
                ("project_id", s("P")),
                (
                    "createdAt",
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                ),
            ],
        ),
    );
    let svc = service(collections, None);
    let mut request = InsightsRequest {
        since: Some("2020-10-05T12:00:00Z".into()),
        ..request_for("P", "human:Alice")
    };
    assert!(
        wefton_agents::stats_insights::insights_for(&svc, &request)
            .expect("valid date")
            .groups
            .is_empty()
    );
    request.since = Some("not-a-date".into());
    assert_eq!(
        wefton_agents::stats_insights::insights_for(&svc, &request)
            .expect_err("invalid date")
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_model_duration_and_blocker_messages() {
    let mut collections = demo_collections();
    push_record(&mut collections, "agents", agent("a", "P", "worker"));
    let n = |x| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(x));
    push_record(
        &mut collections,
        "tasks",
        record(
            "t",
            vec![
                ("project_id", s("P")),
                ("agent_id", s("a")),
                ("state", s("OPEN")),
                ("createdAt", n(100)),
                ("updatedAt", n(200)),
            ],
        ),
    );
    let envelope = JsonValue::Object(BTreeMap::from([
        ("projectId".to_string(), s("P")),
        ("from".to_string(), s("a")),
        ("type".to_string(), s("BLOCKER")),
    ]));
    collections.insert(
        "messages".to_string(),
        vec![record("m", vec![("envelope", envelope)])],
    );
    let mut request = InsightsRequest {
        group_by: vec![InsightsGroupBy::Model],
        ..request_for("P", "human:Alice")
    };
    let svc = service(collections, None);
    let report = wefton_agents::stats_insights::insights_for(&svc, &request).expect("report");
    assert_eq!(report.groups.len(), 1);
    assert_eq!(
        report.groups[0].group.get("model").map(String::as_str),
        Some("(none)")
    );
    assert_eq!(report.groups[0].median_duration_seconds, None);
    assert_eq!(report.groups[0].blocker_messages, 1);
    request.group_by = vec![InsightsGroupBy::Effort];
    let effort = wefton_agents::stats_insights::insights_for(&svc, &request).expect("effort");
    assert_eq!(
        effort.groups[0].group.get("effort").map(String::as_str),
        Some("(none)")
    );
}

#[test]
fn insights_first_pass_counts_tasks() {
    let mut collections = demo_collections();
    push_record(&mut collections, "tasks", review_task("t1"));
    for (id, task, verdict) in [("1", "t1", "FAIL"), ("2", "t1", "PASS")] {
        push_record(&mut collections, "audit", review_event(id, task, verdict));
    }
    let request = request_for("P", "human:Alice");
    let report =
        wefton_agents::stats_insights::insights_for(&service(collections.clone(), None), &request)
            .expect("first task");
    assert_eq!(report.groups[0].reviewed_tasks, 1);
    assert_eq!(report.groups[0].passed_first_review, 0);
    assert_eq!(report.groups[0].avg_rework_rounds, Some(1.0));
    push_record(&mut collections, "tasks", review_task("t2"));
    push_record(&mut collections, "audit", review_event("3", "t2", "PASS"));
    let report = wefton_agents::stats_insights::insights_for(&service(collections, None), &request)
        .expect("both tasks");
    assert_eq!(report.groups[0].reviewed_tasks, 2);
    assert_eq!(report.groups[0].passed_first_review, 1);
    assert_eq!(report.groups[0].first_pass_review_rate, Some(50.0));
}

#[test]
fn insights_time_filter_and_duration_bounds() {
    let mut collections = demo_collections();
    let n = |value| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(value));
    let task = |id, start, end| {
        record(
            id,
            vec![
                ("project_id", s("P")),
                ("state", s("DONE")),
                ("createdAt", n(start)),
                ("updatedAt", n(end)),
            ],
        )
    };
    push_record(&mut collections, "tasks", task("old", 10, 30));
    push_record(
        &mut collections,
        "tasks",
        record("missing", vec![("project_id", s("P"))]),
    );
    push_record(&mut collections, "tasks", task("backwards", 30, 20));
    push_record(
        &mut collections,
        "tasks",
        task("extreme", i64::MIN, i64::MAX),
    );
    let svc = service(collections, None);
    let mut request = request_for("P", "human:Alice");
    let all = wefton_agents::stats_insights::insights_for(&svc, &request).expect("all");
    assert_eq!(all.groups[0].median_duration_seconds, Some(20.0));
    request.since = Some("20".into());
    let filtered = wefton_agents::stats_insights::insights_for(&svc, &request).expect("filtered");
    assert_eq!(filtered.groups[0].tasks_assigned, 1);
    assert_eq!(filtered.groups[0].median_duration_seconds, None);
}

#[test]
fn since_empty_is_absent() {
    let collections = demo_collections();
    let svc = service(collections, None);
    let mut request = request_for("P", "human:Alice");
    let absent = wefton_agents::stats_insights::insights_for(&svc, &request).expect("absent");
    request.since = Some("".into());
    let empty = wefton_agents::stats_insights::insights_for(&svc, &request).expect("empty");
    assert!(empty == absent, "empty since differs from absent since");
    request.since = Some("7D".into());
    assert_eq!(
        wefton_agents::stats_insights::insights_for(&svc, &request)
            .expect("days")
            .project_id,
        "P"
    );
}

#[test]
fn insights_rework_counts_reviewed_tasks_only() {
    let mut collections = demo_collections();
    push_record(&mut collections, "tasks", review_task("t3"));
    let request = request_for("P", "human:Alice");
    let empty =
        wefton_agents::stats_insights::insights_for(&service(collections.clone(), None), &request)
            .expect("unreviewed");
    assert_eq!(empty.groups[0].avg_rework_rounds, None);
    push_record(&mut collections, "tasks", review_task("t1"));
    for (id, verdict) in [("1", "FAIL"), ("2", "PASS")] {
        push_record(&mut collections, "audit", review_event(id, "t1", verdict));
    }
    let report = wefton_agents::stats_insights::insights_for(&service(collections, None), &request)
        .expect("reviewed");
    assert_eq!(report.groups[0].reviewed_tasks, 1);
    assert_eq!(report.groups[0].avg_rework_rounds, Some(1.0));
}

#[test]
fn insights_first_verdict_from_task_reviews() {
    let mut collections = demo_collections();
    let review = JsonValue::Object(BTreeMap::from([("verdict".to_string(), s("PASS"))]));
    push_record(
        &mut collections,
        "tasks",
        record(
            "t1",
            vec![
                ("project_id", s("P")),
                ("reviews", JsonValue::Array(vec![review])),
            ],
        ),
    );
    let request = request_for("P", "human:Alice");
    let report =
        wefton_agents::stats_insights::insights_for(&service(collections.clone(), None), &request)
            .expect("task reviews");
    assert_eq!(report.groups[0].reviewed_tasks, 1);
    assert_eq!(report.groups[0].passed_first_review, 1);
    push_record(&mut collections, "audit", review_event("1", "t1", "FAIL"));
    let report = wefton_agents::stats_insights::insights_for(&service(collections, None), &request)
        .expect("audit overrides");
    assert_eq!(report.groups[0].passed_first_review, 0);
}

#[test]
fn edge_insights_huge_medians() {
    let mut collections = demo_collections();
    for id in ["huge_1", "huge_2"] {
        push_record(
            &mut collections,
            "tasks",
            record(
                id,
                vec![
                    ("project_id", s("P")),
                    ("state", s("DONE")),
                    (
                        "turns",
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Float(
                            f64::MAX,
                        )),
                    ),
                    (
                        "duration_seconds",
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Float(
                            f64::MAX,
                        )),
                    ),
                ],
            ),
        );
    }
    let request = request_for("P", "human:Alice");
    let report = wefton_agents::stats_insights::insights_for(&service(collections, None), &request)
        .expect("huge values");
    let turns = report.groups[0].median_turns_per_task.expect("turn median");
    let duration = report.groups[0]
        .median_duration_seconds
        .expect("duration median");
    assert!(turns.is_infinite() && turns.is_sign_positive());
    assert!(duration.is_infinite() && duration.is_sign_positive());
}
