use std::collections::BTreeMap;
use wefton_agents::orch_insights::{InsightsGroupBy, InsightsRequest};
use wefton_agents::stats_insights::{
    assert_insights_actor, parse_group_by, parse_min_sample, stats_for, stats_json,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::stats_insights_fixtures::*;

#[test]
fn a_insights_stats_insights_actor() {
    let mut collections = demo_collections();
    push_record(&mut collections, "agents", agent("agent_1", "P", "worker"));
    let svc = service(collections, None);
    assert_eq!(
        assert_insights_actor(&svc, "agent:agent_1", "P"),
        Err(forbidden())
    );
}

#[test]
fn f11_stats_insights_json() {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("P1", "Demo"));
    set_records(
        &mut collections,
        "agents",
        vec![
            agent("agent_1", "P1", "leader"),
            agent("agent_2", "P1", "worker"),
        ],
    );
    set_records(
        &mut collections,
        "audit",
        vec![
            audit_event(
                "audit_1",
                "agent.spawn",
                "P1",
                vec![("agentId", s("agent_1")), ("role", s("leader"))],
            ),
            audit_event(
                "audit_2",
                "agent.spawn",
                "P1",
                vec![("agentId", s("agent_2")), ("role", s("worker"))],
            ),
            audit_event(
                "audit_3",
                "message.send",
                "P1",
                vec![("from", s("agent_1")), ("to", s("agent_2"))],
            ),
            audit_event(
                "audit_4",
                "session.turn",
                "P1",
                vec![("agentId", s("agent_2"))],
            ),
        ],
    );
    let (svc, writes) = service_counted(collections, None);
    let stats = stats_for(&svc, None).expect("valid stats");
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(stats.audit_records, 4);
    let reread = stats_for(&svc, None).expect("second read");
    assert_eq!(reread.audit_records, 4);
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(stats.projects.len(), 1);
    assert_eq!(stats.projects[0].project_id, "P1");
    assert_eq!(stats.projects[0].agents, 2);
    assert_eq!(stats.totals.agents_spawned, 2);
    assert_eq!(stats.totals.messages_sent, 1);
    assert_eq!(stats.totals.session_turns, 1);
    let json = stats_json(&stats);
    let n = |v: u64| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v));
    let obj = |items: Vec<(&str, JsonValue)>| {
        JsonValue::Object(
            items
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect::<BTreeMap<String, JsonValue>>(),
        )
    };
    let mut roles = BTreeMap::new();
    for (role, counts) in &stats.projects[0].roles {
        roles.insert(
            role.clone(),
            obj(vec![
                ("agents_spawned", n(counts.agents_spawned)),
                ("messages_sent", n(counts.messages_sent)),
                ("session_turns", n(counts.session_turns)),
            ]),
        );
    }
    assert!(roles.contains_key("leader"));
    assert!(roles.contains_key("worker"));
    let expected_json = obj(vec![
        ("audit_records", n(4)),
        ("not_recorded", JsonValue::Array(Vec::new())),
        (
            "projects",
            JsonValue::Array(vec![obj(vec![
                ("project_id", s("P1")),
                ("name", s("Demo")),
                ("agents", n(2)),
                (
                    "unresolved_messages",
                    n(stats.projects[0].unresolved_messages),
                ),
                ("roles", JsonValue::Object(roles)),
                (
                    "totals",
                    obj(vec![
                        ("agents_spawned", n(2)),
                        ("messages_sent", n(1)),
                        ("session_turns", n(1)),
                    ]),
                ),
            ])]),
        ),
        (
            "totals",
            obj(vec![
                ("projects", n(1)),
                ("agents_spawned", n(2)),
                ("messages_sent", n(1)),
                ("session_turns", n(1)),
            ]),
        ),
    ]);
    assert!(json == expected_json, "statistics JSON differs");
}

#[test]
fn f11_stats_insights_missing_dir() {
    let (svc, writes) = service_counted(empty_collections(), None);
    let stats = stats_for(&svc, None).expect("missing data yields empty stats");
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(stats.audit_records, 0);
    assert_eq!(stats.projects.len(), 0);
    assert_eq!(stats.totals.projects, 0);
    assert_eq!(stats.totals.agents_spawned, 0);
}

#[test]
fn f11_stats_insights_bad_audit() {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("P1", "Demo"));
    set_records(
        &mut collections,
        "audit",
        vec![audit_event("audit_1", "agent.spawn", "P1", vec![])],
    );
    let svc = service(collections, Some(2));
    assert!(
        stats_for(&svc, None) == Err(io_error(2)),
        "audit error differs"
    );
    let bad_first = service(empty_collections(), Some(1));
    assert!(
        stats_for(&bad_first, None) == Err(io_error(1)),
        "audit error differs"
    );
}

#[test]
fn a_insights_stats_insights_bad_group() {
    assert_eq!(
        parse_group_by("bogus").expect_err("invalid group").code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn a_insights_stats_insights_negative_sample() {
    assert_eq!(
        parse_min_sample("-1").expect_err("negative sample").code,
        ErrorCode::InvalidInput
    );
    assert_eq!(parse_min_sample("0"), Ok(0));
}

#[test]
fn a_insights_stats_insights_human() {
    let mut collections = demo_collections();
    push_record(&mut collections, "agents", agent("agent_1", "P", "worker"));
    let svc = service(collections, None);
    assert_eq!(assert_insights_actor(&svc, "human:Alice", "P"), Ok(()));
    let request = request_for("P", "human:Alice");
    let report = wefton_agents::stats_insights::insights_for(&svc, &request)
        .expect("human may read insights");
    assert_eq!(report.project_id, "P");
    assert_eq!(report.groups.len(), 0);
}

#[test]
fn edge_stats_insights_valid() {
    let svc = service(empty_collections(), None);
    let stats = stats_for(&svc, None).expect("valid empty stats");
    assert_eq!(stats.audit_records, 0);
    assert_eq!(stats.projects.len(), 0);
    assert_eq!(stats.totals.projects, 0);
}

#[test]
fn edge_assert_insights_actor_valid() {
    let collections = demo_collections();
    let svc = service(collections, None);
    assert_eq!(assert_insights_actor(&svc, "human:Alice", "P"), Ok(()));
    assert!(
        assert_insights_actor(&svc, "model:atlas", "P").is_err(),
        "a bare model claim reads no insights"
    );
}

#[test]
fn edge_parse_group_by_valid() {
    assert_eq!(
        parse_group_by("runtime"),
        Ok(vec![InsightsGroupBy::Runtime])
    );
    assert_eq!(
        parse_group_by("model,effort"),
        Ok(vec![InsightsGroupBy::Model, InsightsGroupBy::Effort])
    );
}

#[test]
fn edge_parse_min_sample_valid() {
    assert_eq!(parse_min_sample("3"), Ok(3));
    assert_eq!(parse_min_sample("0"), Ok(0));
}

#[test]
fn edge_insights_for_valid() {
    let collections = demo_collections();
    let svc = service(collections, None);
    let request = request_for("P", "human:Alice");
    let report = wefton_agents::stats_insights::insights_for(&svc, &request)
        .expect("human may read insights");
    assert_eq!(report.project_id, "P");
    assert_eq!(report.groups.len(), 0);
}

#[test]
fn edge_insights_for_unknown_project() {
    let collections = demo_collections();
    let svc = service(collections, None);
    let unknown = request_for("Q", "human:Alice");
    let missing =
        wefton_agents::stats_insights::insights_for(&svc, &unknown).expect_err("unknown project");
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(missing.message, "project not found");
}

#[test]
fn edge_insights_for_non_leader_unknown_project_not_found() {
    let mut collections = demo_collections();
    push_record(&mut collections, "agents", agent("agent_w", "P", "worker"));
    let svc = service(collections, None);
    let request = request_for("Q", "agent:agent_w");
    let refused = wefton_agents::stats_insights::insights_for(&svc, &request).expect_err("refused");
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert_eq!(refused.message, "project not found");
}

#[test]
fn edge_insights_for_since_days_overflow_no_panic() {
    let collections = demo_collections();
    let svc = service(collections, None);
    let request = InsightsRequest {
        since: Some("9223372036854775807d".to_string()),
        ..request_for("P", "human:Alice")
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wefton_agents::stats_insights::insights_for(&svc, &request).is_ok()
    }));
    assert!(outcome.is_ok());
}

#[test]
fn edge_stats_for_agent_only_project_absent() {
    let mut collections = empty_collections();
    push_record(&mut collections, "agents", agent("agent_z", "Z", "worker"));
    let svc = service(collections, None);
    let stats = stats_for(&svc, None).expect("valid stats");
    assert!(!stats.projects.iter().any(|row| row.project_id == "Z"));
    assert_eq!(stats.projects.len(), 0);
}

#[test]
fn edge_stats_for_spawn_agent_role_wins() {
    let mut collections = demo_collections();
    push_record(
        &mut collections,
        "agents",
        agent("agent_leader", "P", "leader"),
    );
    push_record(
        &mut collections,
        "audit",
        audit_event(
            "audit_1",
            "agent.spawn",
            "P",
            vec![("agentId", s("agent_leader")), ("role", s("worker"))],
        ),
    );
    let svc = service(collections, None);
    let stats = stats_for(&svc, None).expect("valid stats");
    assert_eq!(
        stats.projects[0]
            .roles
            .get("leader")
            .unwrap()
            .agents_spawned,
        1
    );
    assert!(!stats.projects[0].roles.contains_key("worker"));
}

#[test]
fn edge_insights_budget_exhausted_scope() {
    let mut collections = demo_collections();
    push_record(
        &mut collections,
        "agents",
        record(
            "agent_1",
            vec![
                ("project_id", s("P")),
                ("role", s("leader")),
                ("runtime", s("rt")),
            ],
        ),
    );
    push_record(
        &mut collections,
        "tasks",
        record(
            "task_1",
            vec![
                ("project_id", s("P")),
                ("agent_id", s("agent_1")),
                ("state", s("OPEN")),
                ("runtime", s("rt")),
            ],
        ),
    );
    push_record(
        &mut collections,
        "audit",
        record(
            "audit_1",
            vec![
                ("action", s("budget.exhausted")),
                ("scope", s("project:P")),
                ("agentId", s("agent_1")),
            ],
        ),
    );
    let svc = service(collections, None);
    let request = request_for("P", "human:Alice");
    let report = wefton_agents::stats_insights::insights_for(&svc, &request)
        .expect("human may read insights");
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].budget_holds, 1);
}

#[test]
fn edge_insights_turns_per_task() {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("A", "Alpha"));
    push_record(&mut collections, "projects", project("B", "Beta"));
    push_record(&mut collections, "agents", agent("agent_a", "A", "worker"));
    push_record(&mut collections, "agents", agent("agent_b", "B", "worker"));
    for (id, pid, agent_id) in [("task_a", "A", "agent_a"), ("task_b", "B", "agent_b")] {
        push_record(
            &mut collections,
            "tasks",
            record(
                id,
                vec![
                    ("project_id", s(pid)),
                    ("agent_id", s(agent_id)),
                    ("state", s("OPEN")),
                ],
            ),
        );
    }
    for id in ["audit_1", "audit_2"] {
        push_record(
            &mut collections,
            "audit",
            audit_event(
                id,
                "session.turn",
                "B",
                vec![("agentId", s("agent_b")), ("taskId", s("task_b"))],
            ),
        );
    }
    let svc = service(collections, None);
    let request_a = request_for("A", "human:Alice");
    let report_a = wefton_agents::stats_insights::insights_for(&svc, &request_a)
        .expect("human may read insights for A");
    assert_eq!(report_a.groups.len(), 1);
    assert_eq!(report_a.groups[0].avg_turns_per_task, None);
    assert_eq!(report_a.groups[0].median_turns_per_task, None);
    let request_b = request_for("B", "human:Alice");
    let report_b = wefton_agents::stats_insights::insights_for(&svc, &request_b)
        .expect("human may read insights for B");
    assert_eq!(report_b.groups.len(), 1);
    assert_eq!(report_b.groups[0].avg_turns_per_task, Some(2.0));
    assert_eq!(report_b.groups[0].median_turns_per_task, Some(2.0));
}

#[test]
fn edge_insights_duration_notes_since() {
    let mut collections = demo_collections();
    push_record(&mut collections, "agents", agent("agent_1", "P", "worker"));
    let n =
        |value: u64| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value));
    push_record(
        &mut collections,
        "tasks",
        record(
            "task_done",
            vec![
                ("project_id", s("P")),
                ("agent_id", s("agent_1")),
                ("state", s("DONE")),
                ("createdAt", n(1000)),
                ("updatedAt", n(2000)),
            ],
        ),
    );
    let svc = service(collections, None);
    let request = request_for("P", "human:Alice");
    let report = wefton_agents::stats_insights::insights_for(&svc, &request)
        .expect("human may read insights");
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].median_duration_seconds, Some(1000.0));
    assert!(
        report.groups[0]
            .notes
            .iter()
            .any(|note| note.contains("review"))
    );
    let future = InsightsRequest {
        since: Some("2100-01-01".to_string()),
        ..request_for("P", "human:Alice")
    };
    let filtered = wefton_agents::stats_insights::insights_for(&svc, &future)
        .expect("human may read filtered insights");
    assert_eq!(filtered.groups.len(), 0);
}

#[test]
fn project_reads_are_scoped_to_requested_project() {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("A", "Alpha"));
    push_record(&mut collections, "projects", project("B", "Beta"));
    push_record(&mut collections, "agents", agent("a", "A", "worker"));
    push_record(&mut collections, "agents", agent("b", "B", "worker"));
    push_record(
        &mut collections,
        "tasks",
        record("task_b", vec![("project_id", s("B")), ("state", s("DONE"))]),
    );
    push_record(
        &mut collections,
        "audit",
        audit_event("audit_b", "agent.spawn", "B", vec![]),
    );
    let (svc, _, opened) = service_tracked(collections, None);
    let stats = stats_for(&svc, Some("A")).expect("project A stats");
    assert_eq!(stats.projects.len(), 1);
    assert_eq!(stats.projects[0].project_id, "A");
    assert_eq!(stats.projects[0].agents, 1);
    let request = request_for("A", "human:Alice");
    let report =
        wefton_agents::stats_insights::insights_for(&svc, &request).expect("project A insights");
    assert!(report.groups.is_empty());
    assert!(
        opened
            .lock()
            .expect("open log")
            .iter()
            .all(|pid| pid == "A")
    );
}

#[test]
fn edge_stats_for_project_record_without_events() {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("P1", "Demo"));
    let stats = stats_for(&service(collections, None), None).expect("stats");
    assert_eq!(stats.projects.len(), 1);
    assert_eq!(stats.projects[0].project_id, "P1");
    assert_eq!(stats.totals.projects, 1);
    assert_eq!(stats.audit_records, 0);
}

#[test]
fn edge_stats_for_unknown_project() {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("A", "Alpha"));
    assert!(
        stats_for(&service(collections, None), Some("Q"))
            == Err(error(ErrorCode::NotFound, "project not found")),
        "unknown project error differs"
    );
}

#[test]
fn edge_insights_for_since_year_overflow() {
    let collections = demo_collections();
    let request = InsightsRequest {
        since: Some("9999999999999-01-01".into()),
        ..request_for("P", "human:Alice")
    };
    let error = wefton_agents::stats_insights::insights_for(&service(collections, None), &request)
        .expect_err("invalid date");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_global_store_records() {
    let mut collections = demo_collections();
    push_record(&mut collections, "agents", agent("a", "P", "leader"));
    push_record(&mut collections, "agents", agent("b", "P", "worker"));
    push_record(
        &mut collections,
        "tasks",
        record("t", vec![("project_id", s("P")), ("state", s("DONE"))]),
    );
    push_record(
        &mut collections,
        "audit",
        audit_event("x", "agent.spawn", "P", vec![("agentId", s("a"))]),
    );
    push_record(
        &mut collections,
        "audit",
        audit_event("y", "agent.spawn", "P", vec![("agentId", s("b"))]),
    );
    let svc = service(collections, None);
    let stats = stats_for(&svc, Some("P")).expect("stats");
    assert_eq!(stats.projects[0].name.as_deref(), Some("Demo"));
    assert_eq!(stats.projects[0].agents, 2);
    assert_eq!(stats.projects[0].roles["leader"].agents_spawned, 1);
    assert_eq!(stats.projects[0].roles["worker"].agents_spawned, 1);
    assert_eq!(
        assert_insights_actor(&svc, "agent:a", "P"),
        Err(forbidden())
    );
    let request = request_for("P", "human:Alice");
    let report = wefton_agents::stats_insights::insights_for(&svc, &request).expect("insights");
    assert_eq!(report.groups[0].tasks_done, 1);
}

#[test]
fn edge_insights_group_and_sample_bounds() {
    let mut collections = demo_collections();
    push_record(
        &mut collections,
        "tasks",
        record("t", vec![("project_id", s("P")), ("state", s("OPEN"))]),
    );
    let svc = service(collections, None);
    let mut request = InsightsRequest {
        group_by: vec![],
        ..request_for("P", "human:Alice")
    };
    let zero = wefton_agents::stats_insights::insights_for(&svc, &request).expect("zero");
    assert!(zero.groups[0].group.is_empty());
    assert!(!zero.groups[0].small_sample);
    request.min_sample = 1;
    assert!(
        !wefton_agents::stats_insights::insights_for(&svc, &request)
            .expect("at")
            .groups[0]
            .small_sample
    );
    request.min_sample = 2;
    assert!(
        wefton_agents::stats_insights::insights_for(&svc, &request)
            .expect("above")
            .groups[0]
            .small_sample
    );
    request.group_by = vec![InsightsGroupBy::Runtime];
    let unknown = wefton_agents::stats_insights::insights_for(&svc, &request).expect("unknown");
    assert_eq!(
        unknown.groups[0].group.get("runtime").map(String::as_str),
        Some("(unknown)")
    );
}

#[test]
fn edge_stats_for_audit_control() {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("P1", "Demo"));
    push_record(
        &mut collections,
        "audit",
        audit_event("audit_1", "agent.spawn", "P1", vec![]),
    );
    let stats = stats_for(&service(collections, None), None).expect("stats");
    assert_eq!(stats.audit_records, 1);
}

#[test]
fn edge_insights_for_worker_refused() {
    let mut collections = demo_collections();
    let svc = service(
        {
            push_record(&mut collections, "agents", agent("worker", "P", "worker"));
            collections
        },
        None,
    );
    let request = request_for("P", "agent:worker");
    let err =
        wefton_agents::stats_insights::insights_for(&svc, &request).expect_err("worker refused");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(err.message, "insights_actor_refused");
}

#[test]
fn edge_insights_for_worker_control() {
    let mut collections = demo_collections();
    push_record(&mut collections, "agents", agent("worker", "P", "worker"));
    let request = request_for("P", "human:Alice");
    let report = wefton_agents::stats_insights::insights_for(&service(collections, None), &request)
        .expect("human");
    assert!(report.groups.is_empty());
}

#[test]
fn edge_stats_project_text_classes() {
    let svc = service(empty_collections(), None);
    for id in ["", " ", "é", "QQ"] {
        assert!(
            stats_for(&svc, Some(id)) == Err(error(ErrorCode::NotFound, "project not found")),
            "unknown project error differs"
        );
    }
    let collections = demo_collections();
    assert_eq!(
        stats_for(&service(collections, None), Some("P"))
            .expect("stats")
            .projects[0]
            .project_id,
        "P"
    );
}

#[test]
fn edge_actor_text_classes() {
    let svc = service(empty_collections(), None);
    for actor in ["", " "] {
        assert_eq!(
            assert_insights_actor(&svc, actor, "P")
                .expect_err("missing actor")
                .code,
            ErrorCode::InvalidInput
        );
    }
    for actor in ["human:é", "human:AliceAlice"] {
        assert_eq!(assert_insights_actor(&svc, actor, "P"), Ok(()));
    }
}

#[test]
fn edge_actor_project_text_classes() {
    let svc = service(empty_collections(), None);
    for id in ["", " "] {
        assert_eq!(
            assert_insights_actor(&svc, "human:Alice", id)
                .expect_err("missing project")
                .code,
            ErrorCode::InvalidInput
        );
    }
    for id in ["Q", "é", "QQ"] {
        assert_eq!(assert_insights_actor(&svc, "human:Alice", id), Ok(()));
    }
}

#[test]
fn edge_group_text_classes() {
    for value in ["", " "] {
        assert_eq!(
            parse_group_by(value),
            Ok(vec![InsightsGroupBy::Runtime, InsightsGroupBy::Model])
        );
    }
    assert_eq!(
        parse_group_by("é"),
        Err(error(ErrorCode::InvalidInput, "invalid --group-by value"))
    );
    assert_eq!(
        parse_group_by("runtime,runtime"),
        Ok(vec![InsightsGroupBy::Runtime])
    );
    assert_eq!(
        parse_group_by("runtime,"),
        Ok(vec![InsightsGroupBy::Runtime])
    );
    assert_eq!(
        parse_group_by("bogus").expect_err("invalid").code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_sample_text_classes() {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), s("invalid_min_sample"));
    let invalid = WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid --min-sample value".to_string(),
        details,
    };
    assert_eq!(parse_min_sample("é"), Err(invalid));
    assert_eq!(parse_min_sample(""), Ok(0));
    assert_eq!(parse_min_sample(" "), Ok(0));
    assert_eq!(parse_min_sample("3.0"), Ok(3));
    assert_eq!(parse_min_sample("0"), Ok(0));
    assert_eq!(parse_min_sample("11"), Ok(11));
}

#[test]
fn edge_insights_project_text_classes() {
    let collections = demo_collections();
    let svc = service(collections, None);
    for id in ["", " ", "é", "QQ"] {
        let request = InsightsRequest {
            project_id: id.into(),
            actor: "human:Alice".into(),
            since: None,
            group_by: vec![InsightsGroupBy::Runtime],
            min_sample: 0,
            now: std::time::SystemTime::UNIX_EPOCH,
        };
        let err = wefton_agents::stats_insights::insights_for(&svc, &request)
            .expect_err("missing project");
        if id.trim().is_empty() {
            assert_eq!(err.code, ErrorCode::InvalidInput);
        } else {
            assert!(
                err == error(ErrorCode::NotFound, "project not found"),
                "project error differs"
            );
        }
    }
}

#[test]
fn edge_insights_actor_text_classes() {
    let collections = demo_collections();
    let svc = service(collections, None);
    let mut request = InsightsRequest {
        project_id: "P".into(),
        actor: String::new(),
        since: None,
        group_by: vec![InsightsGroupBy::Runtime],
        min_sample: 0,
        now: std::time::SystemTime::UNIX_EPOCH,
    };
    for actor in ["", " "] {
        request.actor = actor.into();
        assert!(
            wefton_agents::stats_insights::insights_for(&svc, &request).expect_err("refused")
                == error(ErrorCode::InvalidInput, "actor is required"),
            "actor error differs"
        );
    }
    for actor in ["human:é", "human:AliceAlice", "human:Alice"] {
        request.actor = actor.into();
        assert_eq!(
            wefton_agents::stats_insights::insights_for(&svc, &request)
                .expect("allowed")
                .project_id,
            "P"
        );
    }
}
