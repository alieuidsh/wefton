use std::collections::BTreeMap;

use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, ModelSelection, ModelSelectionSource,
};
use wefton_agents::orch_stats::{ActivityStats, RoleCounts, StatsTotals};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::audit::AuditRecord;
use wefton_state_ports::store::StoredRecord;

fn project_record(id: &str, name: Option<&str>) -> StoredRecord {
    let mut fields = BTreeMap::new();
    if let Some(name) = name {
        fields.insert("name".to_string(), JsonValue::String(name.to_string()));
    }
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields,
    }
}

struct AgentOptions {
    parent_agent_id: Option<&'static str>,
    tier: Option<&'static str>,
}

fn agent_record(
    id: &str,
    project_id: &str,
    role: wefton_policy_rules::rbac::AgentRole,
    options: AgentOptions,
) -> AgentRecord {
    let mut option_fields = BTreeMap::new();
    if let Some(tier) = options.tier {
        option_fields.insert("tier".to_string(), tier.to_string());
    }
    AgentRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: None,
        role,
        runtime_plugin_id: "example.runtime".to_string(),
        model_id: None,
        model_selection: ModelSelection {
            model: ModelSelectionSource::Route,
            effort: ModelSelectionSource::Route,
        },
        effort: None,
        parent_agent_id: options.parent_agent_id.map(str::to_string),
        spawned_by_agent_id: None,
        permissions: Vec::new(),
        worktree: None,
        worktree_of: None,
        purpose: None,
        options: Some(option_fields),
        refs: Vec::new(),
        status: AgentStatus::Idle,
        created_at: std::time::SystemTime::UNIX_EPOCH,
        current_turn: None,
        retired_at: None,
        retired_by: None,
    }
}

fn audit_record(seq: u64, action: &str, data: BTreeMap<String, JsonValue>) -> AuditRecord {
    AuditRecord {
        seq,
        ts: std::time::SystemTime::UNIX_EPOCH,
        actor: "human:tester".to_string(),
        action: action.to_string(),
        scope: JsonValue::Null,
        correlation_id: JsonValue::Null,
        data: JsonValue::Object(data),
        prev_hash: String::new(),
        hash: String::new(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    }
}

fn data_object(pairs: &[(&str, &str)]) -> BTreeMap<String, JsonValue> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), JsonValue::String(value.to_string())))
        .collect()
}

fn p1() -> String {
    "project_00000000000000000000000000000001".to_string()
}

fn p2() -> String {
    "project_00000000000000000000000000000002".to_string()
}

#[test]
fn a_stats_orch_stats_empty() {
    let stats = ActivityStats {
        audit_records: 0,
        not_recorded: Vec::new(),
        projects: Vec::new(),
        totals: StatsTotals {
            projects: 0,
            agents_spawned: 0,
            messages_sent: 0,
            session_turns: 0,
        },
    };
    let text = wefton_agents::orch_stats::format_stats_text(&stats);
    assert!(text.contains("No projects in the data dir."));
}

#[test]
fn f11_orch_stats_empty() {
    let stats = ActivityStats {
        audit_records: 0,
        not_recorded: Vec::new(),
        projects: Vec::new(),
        totals: StatsTotals {
            projects: 0,
            agents_spawned: 0,
            messages_sent: 0,
            session_turns: 0,
        },
    };
    let text = wefton_agents::orch_stats::format_stats_text(&stats);
    assert!(text.contains("No projects in the data dir."));
    assert!(text.contains("Audit records read: 0"));
    assert!(text.ends_with("Totals: projects 0, spawned 0, messages 0, turns 0\n"));
}

#[test]
fn a_stats_orch_stats_totals() {
    let stats = ActivityStats {
        audit_records: 12,
        not_recorded: Vec::new(),
        projects: Vec::new(),
        totals: StatsTotals {
            projects: 2,
            agents_spawned: 6,
            messages_sent: 8,
            session_turns: 4,
        },
    };
    let text = wefton_agents::orch_stats::format_stats_text(&stats);
    assert_eq!(
        text,
        concat!(
            "Audit records read: 12\n",
            "No projects in the data dir.\n",
            "Totals: projects 2, spawned 6, messages 8, turns 4\n",
        )
    );
    assert!(text.ends_with("Totals: projects 2, spawned 6, messages 8, turns 4\n"));
}

fn filter_fixture() -> (
    String,
    Vec<StoredRecord>,
    Vec<AgentRecord>,
    Vec<AuditRecord>,
) {
    let s1 = p1();
    let s2 = p2();
    let projects = vec![
        project_record(&s1, Some("Demo")),
        project_record(&s2, Some("Gaps")),
    ];
    let agents = vec![
        agent_record(
            "agent_00000000000000000000000000000001",
            &s1,
            wefton_policy_rules::rbac::AgentRole::Leader,
            AgentOptions {
                parent_agent_id: None,
                tier: None,
            },
        ),
        agent_record(
            "agent_00000000000000000000000000000002",
            &s2,
            wefton_policy_rules::rbac::AgentRole::Leader,
            AgentOptions {
                parent_agent_id: None,
                tier: None,
            },
        ),
    ];
    let events = vec![
        audit_record(
            1,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000001"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            2,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000002"),
                ("projectId", &s2),
            ]),
        ),
    ];
    (s1, projects, agents, events)
}

#[test]
fn f11_orch_stats_filter() {
    let (s1, projects, agents, events) = filter_fixture();
    let filtered =
        wefton_agents::orch_stats::compute_stats(&projects, &agents, &events, 2, Some(&s1));
    let stats = filtered.expect("filtered stats");
    assert_eq!(stats.projects.len(), 1);
    assert_eq!(stats.projects[0].project_id, s1);
    let unknown = wefton_agents::orch_stats::compute_stats(
        &projects,
        &agents,
        &events,
        2,
        Some("project_00000000000000000000000000000194"),
    );
    let err = unknown.expect_err("unknown project rejected");
    assert_eq!(err.code, wefton_foundation::core_error::ErrorCode::NotFound);
    assert_eq!(err.message, "project not found");
}

#[test]
fn f11_orch_stats_missing_message() {
    let (_s1, projects, agents, events) = filter_fixture();
    let result = wefton_agents::orch_stats::compute_stats(
        &projects,
        &agents,
        &events,
        2,
        Some("project_missing"),
    );
    let err = result.expect_err("missing project");
    assert_eq!(err.code, wefton_foundation::core_error::ErrorCode::NotFound);
    assert_eq!(err.message, "project not found");
    assert!(err.details.contains_key("id"));
}

#[test]
fn f11_orch_stats_text() {
    let s1 = p1();
    let projects = vec![project_record(&s1, Some("Demo"))];
    let leader = agent_record(
        "agent_00000000000000000000000000000001",
        &s1,
        wefton_policy_rules::rbac::AgentRole::Leader,
        AgentOptions {
            parent_agent_id: None,
            tier: None,
        },
    );
    let worker_one = agent_record(
        "agent_00000000000000000000000000000002",
        &s1,
        wefton_policy_rules::rbac::AgentRole::Worker,
        AgentOptions {
            parent_agent_id: Some("agent_00000000000000000000000000000001"),
            tier: None,
        },
    );
    let worker_two = agent_record(
        "agent_00000000000000000000000000000003",
        &s1,
        wefton_policy_rules::rbac::AgentRole::Worker,
        AgentOptions {
            parent_agent_id: Some("agent_00000000000000000000000000000002"),
            tier: None,
        },
    );
    let reviewer = agent_record(
        "agent_00000000000000000000000000000004",
        &s1,
        wefton_policy_rules::rbac::AgentRole::Reviewer,
        AgentOptions {
            parent_agent_id: Some("agent_00000000000000000000000000000001"),
            tier: None,
        },
    );
    let main_agent = agent_record(
        "agent_00000000000000000000000000000005",
        &s1,
        wefton_policy_rules::rbac::AgentRole::Leader,
        AgentOptions {
            parent_agent_id: None,
            tier: None,
        },
    );
    let legacy = agent_record(
        "agent_00000000000000000000000000000006",
        &s1,
        wefton_policy_rules::rbac::AgentRole::Worker,
        AgentOptions {
            parent_agent_id: None,
            tier: None,
        },
    );
    let agents = vec![leader, worker_one, worker_two, reviewer, main_agent, legacy];
    let events = vec![
        audit_record(
            1,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000001"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            2,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000002"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            3,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000003"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            4,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000004"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            5,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000005"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            6,
            "agent.spawn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000006"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            7,
            "message.send",
            data_object(&[
                ("from", "agent_00000000000000000000000000000001"),
                ("to", "agent_00000000000000000000000000000002"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            8,
            "message.send",
            data_object(&[
                ("from", "agent_00000000000000000000000000000002"),
                ("to", "agent_00000000000000000000000000000003"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            9,
            "message.send",
            data_object(&[
                ("from", "agent_00000000000000000000000000000003"),
                ("to", "agent_00000000000000000000000000000002"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            10,
            "message.send",
            data_object(&[
                ("from", "agent_00000000000000000000000000000002"),
                ("to", "agent_00000000000000000000000000000001"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            11,
            "message.send",
            data_object(&[
                ("from", "agent_00000000000000000000000000000004"),
                ("to", "agent_00000000000000000000000000000001"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            12,
            "message.send",
            data_object(&[
                ("from", "agent_00000000000000000000000000000001"),
                ("to", "agent_00000000000000000000000000000005"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            13,
            "message.send",
            data_object(&[
                ("from", "agent_00000000000000000000000000000005"),
                ("to", "agent_00000000000000000000000000000001"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            14,
            "session.turn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000002"),
                ("role", "worker"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            15,
            "session.turn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000002"),
                ("role", "worker"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            16,
            "session.turn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000001"),
                ("role", "leader"),
                ("projectId", &s1),
            ]),
        ),
        audit_record(
            17,
            "session.turn",
            data_object(&[
                ("agentId", "agent_00000000000000000000000000000005"),
                ("role", "leader"),
                ("projectId", &s1),
            ]),
        ),
    ];
    let stats = wefton_agents::orch_stats::compute_stats(&projects, &agents, &events, 17, None)
        .expect("stats for Demo");
    assert_eq!(stats.projects.len(), 1);
    assert_eq!(stats.projects[0].name, Some("Demo".to_string()));
    assert_eq!(stats.projects[0].agents, 6);
    assert_eq!(stats.projects[0].roles["leader"].agents_spawned, 2);
    assert_eq!(stats.projects[0].roles["worker"].agents_spawned, 3);
    assert_eq!(stats.projects[0].roles["reviewer"].agents_spawned, 1);
    assert_eq!(stats.projects[0].totals.agents_spawned, 6);
    assert_eq!(stats.projects[0].totals.messages_sent, 7);
    assert_eq!(stats.projects[0].totals.session_turns, 4);
    assert_eq!(stats.totals.projects, 1);
    assert_eq!(stats.totals.agents_spawned, 6);
    assert_eq!(stats.totals.messages_sent, 7);
    assert_eq!(stats.totals.session_turns, 4);
    let text = wefton_agents::orch_stats::format_stats_text(&stats);
    assert!(text.contains("Project Demo (project_00000000000000000000000000000001): 6 agents"));
    assert_eq!(
        text,
        concat!(
            "Audit records read: 17\n",
            "Project Demo (project_00000000000000000000000000000001): 6 agents\n",
            "  leader: spawned 2, messages 3, turns 2\n",
            "  reviewer: spawned 1, messages 1, turns 0\n",
            "  worker: spawned 3, messages 3, turns 2\n",
            "Totals: projects 1, spawned 6, messages 7, turns 4\n",
        )
    );
    assert!(text.contains("Audit records read: 17"));
    assert!(text.contains("turns 4"));
    assert!(!text.contains("not written to the audit log"));
    assert_eq!(stats.not_recorded, Vec::<String>::new());
}

#[test]
fn orch_stats_roles_totals_empty() {
    let stats =
        wefton_agents::orch_stats::compute_stats(&[], &[], &[], 0, None).expect("empty stats");
    assert_eq!(stats.projects.len(), 0);
    assert_eq!(stats.totals.projects, 0);
    assert_eq!(stats.audit_records, 0);
}

#[test]
fn orch_stats_unknown_role_counted() {
    let s1 = p1();
    let projects = vec![project_record(&s1, Some("Demo"))];
    let agents: Vec<AgentRecord> = Vec::new();
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[("agentId", "agent_missing"), ("projectId", &s1)]),
    )];
    let stats = wefton_agents::orch_stats::compute_stats(&projects, &agents, &events, 1, None)
        .expect("unknown role stats");
    assert_eq!(stats.projects.len(), 1);
    assert_eq!(stats.projects[0].totals.agents_spawned, 1);
    let unknown = stats.projects[0]
        .roles
        .get("unknown")
        .expect("unknown role bucket");
    assert_eq!(
        *unknown,
        RoleCounts {
            agents_spawned: 1,
            messages_sent: 0,
            session_turns: 0
        }
    );
}

#[test]
fn orch_stats_unresolved_messages_counted() {
    let s1 = p1();
    let projects = vec![project_record(&s1, Some("Demo"))];
    let agents = vec![agent_record(
        "agent_00000000000000000000000000000001",
        &s1,
        wefton_policy_rules::rbac::AgentRole::Leader,
        AgentOptions {
            parent_agent_id: None,
            tier: None,
        },
    )];
    let events = vec![audit_record(
        1,
        "message.send",
        data_object(&[
            ("from", "agent_missing"),
            ("to", "agent_00000000000000000000000000000001"),
            ("projectId", &s1),
        ]),
    )];
    let stats = wefton_agents::orch_stats::compute_stats(&projects, &agents, &events, 1, None)
        .expect("unresolved stats");
    assert_eq!(stats.projects[0].unresolved_messages, 1);
    assert_eq!(stats.projects[0].totals.messages_sent, 1);
    let unknown = stats.projects[0]
        .roles
        .get("unknown")
        .expect("unknown sender bucket");
    assert_eq!(unknown.messages_sent, 1);
}

fn edge_agent(id: &str, project: &str) -> AgentRecord {
    agent_record(
        id,
        project,
        wefton_policy_rules::rbac::AgentRole::Worker,
        AgentOptions {
            parent_agent_id: None,
            tier: None,
        },
    )
}

#[test]
fn edge_projects_valid() {
    let projects = vec![project_record("p", Some("Demo")), project_record("q", None)];
    let stats =
        wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, None).expect("stats");
    assert_eq!(stats.totals.projects, 2);
}

#[test]
fn edge_projects_no_name() {
    let projects = vec![project_record("p", None)];
    let stats =
        wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, None).expect("stats");
    assert_eq!(stats.projects[0].name, None);
}

#[test]
fn edge_projects_extra() {
    let mut project = project_record("p", Some("Demo"));
    project
        .fields
        .insert("extra".into(), JsonValue::String("value".into()));
    let stats =
        wefton_agents::orch_stats::compute_stats(&[project], &[], &[], 0, None).expect("stats");
    assert_eq!(stats.projects[0].name.as_deref(), Some("Demo"));
}

#[test]
fn edge_projects_event_id() {
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[("projectId", "p")]),
    )];
    let stats =
        wefton_agents::orch_stats::compute_stats(&[], &[], &events, 1, None).expect("stats");
    assert_eq!(stats.projects[0].project_id, "p");
}

#[test]
fn edge_projects_unicode() {
    let projects = vec![project_record("项目", Some("展示"))];
    let stats =
        wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, None).expect("stats");
    assert_eq!(stats.projects[0].project_id, "项目");
    assert_eq!(stats.projects[0].name.as_deref(), Some("展示"));
}

#[test]
fn edge_projects_duplicate() {
    let projects = vec![
        project_record("p", Some("First")),
        project_record("p", Some("Second")),
    ];
    let stats =
        wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, None).expect("stats");
    assert_eq!(stats.projects.len(), 1);
    assert_eq!(stats.projects[0].name.as_deref(), Some("First"));
}

#[test]
fn edge_projects_no_dependency() {
    let projects = vec![project_record("p", None)];
    let stats =
        wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, None).expect("stats");
    assert_eq!(stats.projects.len(), 1);
}

#[test]
fn edge_agents_empty() {
    let stats =
        wefton_agents::orch_stats::compute_stats(&[project_record("p", None)], &[], &[], 0, None)
            .expect("stats");
    assert!(stats.projects[0].roles.is_empty());
    assert_eq!(stats.projects[0].totals.agents_spawned, 0);
}

#[test]
fn edge_agents_id_table() {
    struct Case {
        name: &'static str,
        ids: &'static [&'static str],
        expected: u64,
    }
    const CASES: &[Case] = &[
        Case {
            name: "edge_agents_empty_id",
            ids: &[""],
            expected: 1,
        },
        Case {
            name: "edge_agents_unicode",
            ids: &["代理"],
            expected: 1,
        },
        Case {
            name: "edge_agents_no_dependency",
            ids: &["a"],
            expected: 1,
        },
        Case {
            name: "edge_agents_valid",
            ids: &["a", "b"],
            expected: 2,
        },
        Case {
            name: "edge_agents_duplicate",
            ids: &["a", "a"],
            expected: 2,
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let agents: Vec<_> = case.ids.iter().map(|id| edge_agent(id, "p")).collect();
        let stats = wefton_agents::orch_stats::compute_stats(
            &[project_record("p", None)],
            &agents,
            &[],
            0,
            None,
        )
        .expect("stats");
        assert_eq!(
            stats.projects[0].agents, case.expected,
            "case {}",
            case.name
        );
    }
}

#[test]
fn edge_events_empty() {
    let agents = vec![edge_agent("a", "p")];
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &agents,
        &[],
        0,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].agents, 1);
    assert_eq!(stats.projects[0].totals.agents_spawned, 0);
}

#[test]
fn edge_events_no_project() {
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[("agentId", "a")]),
    )];
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &[],
        &events,
        1,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].totals.agents_spawned, 0);
}

#[test]
fn edge_events_extra() {
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[("projectId", "p"), ("extra", "value")]),
    )];
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &[],
        &events,
        1,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].totals.agents_spawned, 1);
}

#[test]
fn edge_events_unknown_agent() {
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[("projectId", "p"), ("agentId", "missing")]),
    )];
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &[],
        &events,
        1,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].roles["unknown"].agents_spawned, 1);
}

#[test]
fn edge_events_wrong_shape() {
    let mut event = audit_record(1, "agent.spawn", BTreeMap::new());
    event.data = JsonValue::Null;
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &[],
        &[event],
        1,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].totals.agents_spawned, 0);
}

#[test]
fn edge_events_unicode() {
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[("projectId", "项目")]),
    )];
    let stats =
        wefton_agents::orch_stats::compute_stats(&[], &[], &events, 1, None).expect("stats");
    assert_eq!(stats.projects[0].project_id, "项目");
}

#[test]
fn edge_events_duplicate() {
    let event = audit_record(1, "agent.spawn", data_object(&[("projectId", "p")]));
    let events = vec![event.clone(), event];
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &[],
        &events,
        2,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].totals.agents_spawned, 2);
}

#[test]
fn edge_events_no_dependency() {
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[("projectId", "p")]),
    )];
    let stats =
        wefton_agents::orch_stats::compute_stats(&[], &[], &events, 1, None).expect("stats");
    assert_eq!(stats.projects[0].totals.agents_spawned, 1);
}

#[test]
fn edge_audit_count() {
    let stats = wefton_agents::orch_stats::compute_stats(&[], &[], &[], 17, None).expect("stats");
    assert!(
        wefton_agents::orch_stats::format_stats_text(&stats).contains("Audit records read: 17")
    );
}

#[test]
fn edge_filter_control() {
    let projects = vec![project_record("p", None)];
    let stats =
        wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, Some("p")).expect("stats");
    assert_eq!(stats.projects[0].project_id, "p");
}

#[test]
fn edge_filter_table() {
    const CASES: &[(&str, &str)] = &[
        ("edge_filter_empty", ""),
        ("edge_filter_whitespace", " "),
        ("edge_filter_unicode", "未知"),
    ];
    for (name, filter) in CASES {
        let _case_name = crate::CaseName(name);
        let projects = vec![project_record("p", None)];
        let err = wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, Some(filter))
            .expect_err("missing project");
        assert_eq!(
            err.code,
            wefton_foundation::core_error::ErrorCode::NotFound,
            "case {name}"
        );
        assert_eq!(err.message, "project not found", "case {name}");
    }
}

#[test]
fn edge_filter_absent() {
    let projects = vec![project_record("p", None), project_record("q", None)];
    let stats =
        wefton_agents::orch_stats::compute_stats(&projects, &[], &[], 0, None).expect("stats");
    assert_eq!(stats.projects.len(), 2);
}

#[test]
fn edge_missing_agent_role() {
    let events = vec![audit_record(
        1,
        "agent.spawn",
        data_object(&[
            ("projectId", "p"),
            ("agentId", "missing"),
            ("role", "reviewer"),
        ]),
    )];
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &[],
        &events,
        1,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].roles["reviewer"].agents_spawned, 1);
}

#[test]
fn edge_missing_sender_role() {
    let events = vec![audit_record(
        1,
        "message.send",
        data_object(&[
            ("projectId", "p"),
            ("from", "missing"),
            ("role", "reviewer"),
        ]),
    )];
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", None)],
        &[],
        &events,
        1,
        None,
    )
    .expect("stats");
    assert_eq!(stats.projects[0].roles["reviewer"].messages_sent, 1);
    assert_eq!(stats.projects[0].unresolved_messages, 1);
    let text = wefton_agents::orch_stats::format_stats_text(&stats);
    assert_eq!(
        text,
        "Audit records read: 1\nProject (unnamed) (p): 0 agents\n  reviewer: spawned 0, messages 1, turns 0\nTotals: projects 1, spawned 0, messages 1, turns 0\n"
    );
    assert!(!text.contains("Messages with an unknown agent"));
}

#[test]
fn edge_missing_id_redacted() {
    let err = wefton_agents::orch_stats::compute_stats(
        &[],
        &[],
        &[],
        0,
        Some("sk\x2dabcdefghijklmnopqrst"),
    )
    .expect_err("missing project");
    assert_eq!(err.code, wefton_foundation::core_error::ErrorCode::NotFound);
    assert_eq!(err.message, "project not found");
    assert_eq!(
        err.details.get("id"),
        Some(&JsonValue::String("***".to_string()))
    );
}

#[test]
fn edge_format_project_line() {
    let stats = wefton_agents::orch_stats::compute_stats(
        &[project_record("p", Some("Demo"))],
        &[],
        &[],
        0,
        None,
    )
    .expect("stats");
    let text = wefton_agents::orch_stats::format_stats_text(&stats);
    assert!(text.contains("Project Demo (p): 0 agents\n"));
}
