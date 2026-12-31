use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_contracts::steer::SteerStatus;
use wefton_session_rules::runtime_identity::{SessionIdentityInput, identity_text};
use wefton_session_rules::turn_delivery::{
    TurnDeliveryDecision, TurnDeliveryInput, decide_turn_delivery, may_steer,
};

fn identity() -> SessionIdentityInput {
    SessionIdentityInput {
        agent_id: None,
        role: None,
        project_name: None,
        worktree: None,
        runtime_id: None,
        purpose: None,
        in_container: false,
        data_mounts: Vec::new(),
        project_environment_ready: false,
        project_setup_dir: None,
        project_setup_python: None,
    }
}

fn turn(
    policy: ContextPolicy,
    status: Option<SteerStatus>,
    expected: Option<&str>,
    active: Option<&str>,
) -> TurnDeliveryInput {
    TurnDeliveryInput {
        message_id: "m1".to_string(),
        context_policy: policy,
        text: "hello".to_string(),
        steer_status: status,
        expected_turn_id: expected.map(str::to_string),
        active_turn_id: active.map(str::to_string),
    }
}

fn queued(input: &TurnDeliveryInput) -> bool {
    matches!(decide_turn_delivery(input), TurnDeliveryDecision::Queued)
}

#[test]
fn f29_lines_name_agent_role_project_runtime_worktree() {
    for (agent_id, role) in [("worker-1", "worker"), ("engineer-1", "engineer")] {
        let mut input = identity();
        input.agent_id = Some(agent_id.to_string());
        input.role = Some(role.to_string());
        input.project_name = Some("example".to_string());
        input.worktree = Some("/host/tree".to_string());
        input.runtime_id = Some("example.one".to_string());
        let text = identity_text(&input);
        assert!(text.contains(&format!("- agent id: {agent_id}")), "{role}");
        assert!(text.contains(&format!("- role: {role}")), "{role}");
        assert!(text.contains("- project: example"), "{role}");
        assert!(text.contains("- worktree: /host/tree"), "{role}");
        assert!(text.contains("- runtime: example.one"), "{role}");
        assert!(text.contains("Follow the role profile below."), "{role}");
    }
}

#[test]
fn f29_purpose_line_present() {
    let mut input = identity();
    input.purpose = Some("review the diff".to_string());
    assert!(identity_text(&input).contains("- purpose: review the diff"));
}

#[test]
fn f29_container_worktree_is_work() {
    let mut input = identity();
    input.in_container = true;
    input.worktree = Some("/host/tree".to_string());
    let text = identity_text(&input);
    assert!(text.contains("worktree: /work"));
    assert!(!text.contains("/host/tree"));
}

#[test]
fn f29_container_without_worktree_not_registered() {
    let mut input = identity();
    input.in_container = true;
    input.worktree = None;
    assert!(identity_text(&input).contains("worktree: not registered"));
}

#[test]
fn f29_absent_fields_show_not_provided() {
    let text = identity_text(&identity());
    assert!(text.contains("- agent id: not provided"));
    assert!(text.contains("- role: not provided"));
    assert!(text.contains("- project: not provided"));
    assert!(text.contains("- runtime: not provided"));
    assert!(text.contains("- purpose: not provided"));
    assert!(text.contains("- worktree: not registered"));
}

#[test]
fn f29_reviewer_variant() {
    let mut input = identity();
    input.role = Some("reviewer".to_string());
    let text = identity_text(&input);
    assert!(!text.contains("VERDICT"));
    assert!(text.contains("Follow the role profile below. The task arrives separately."));
}

#[test]
fn f29_reviewer_variant_has_no_task_report_rule() {
    let mut input = identity();
    input.role = Some("reviewer".to_string());
    assert!(!identity_text(&input).contains("TASK_REPORT <taskId>"));
}

#[test]
fn f29_worker_variant_single_task_report_rule() {
    let mut input = identity();
    input.role = Some("worker".to_string());
    let text = identity_text(&input);
    assert!(!text.contains("TASK_REPORT [taskId]"));
    assert!(!text.contains("VERDICT PASS"));
    assert!(text.contains("Follow the role profile below."));
}

#[test]
fn f29_engineer_variant_single_task_report_rule() {
    let mut input = identity();
    input.role = Some("engineer".to_string());
    let text = identity_text(&input);
    assert!(!text.contains("TASK_REPORT [taskId]"));
    assert!(!text.contains("VERDICT PASS"));
    assert!(text.contains("Follow the role profile below."));
}

#[test]
fn engineer_and_researcher_report_but_dispatcher_does_not() {
    let mut input = identity();
    for role in ["worker", "engineer", "researcher", "dispatcher"] {
        input.role = Some(role.into());
        let text = identity_text(&input);
        assert!(!text.contains("TASK_REPORT [taskId]"), "{role}");
        assert!(text.contains("Follow the role profile below."), "{role}");
    }
}

#[test]
fn role_profile_instruction_excludes_leader() {
    let mut input = identity();
    for role in ["worker", "engineer", "reviewer", "researcher", "dispatcher"] {
        input.role = Some(role.into());
        let text = identity_text(&input);
        assert!(text.contains("Follow the role profile below. The task arrives separately."));
        assert!(!text.contains("AGENT.md"));
    }
    input.role = Some("leader".into());
    assert!(!identity_text(&input).contains("role profile"));
}

#[test]
fn f29_missing_mount_asks_leader() {
    let mut input = identity();
    input.role = Some("worker".to_string());
    input.in_container = false;
    assert!(identity_text(&input).contains("ask your leader"));
}

#[test]
fn f29_project_env_line_requires_ready_flag() {
    let mut input = identity();
    input.project_setup_dir = Some("/opt/project-env".to_string());
    input.project_environment_ready = false;
    assert!(!identity_text(&input).contains("Project test environment"));

    input.project_environment_ready = true;
    input.project_setup_python = Some("3.12".to_string());
    let text = identity_text(&input);
    assert!(text.contains("Project test environment installed at /opt/project-env"));
    assert!(text.contains("(Python 3.12)"));
}

#[test]
fn f29_data_mount_line() {
    let mut input = identity();
    input.in_container = true;
    input.data_mounts = vec!["a".to_string(), "b".to_string()];
    assert!(identity_text(&input).contains("External data: /data/a, /data/b"));
}

#[test]
fn s03_refused_steer_stays_queued() {
    let input = turn(
        ContextPolicy::Continue,
        Some(SteerStatus::Refused),
        Some("turn-1"),
        Some("turn-1"),
    );
    assert!(queued(&input));
}

#[test]
fn s03_not_active_steer_stays_queued() {
    let input = turn(
        ContextPolicy::Continue,
        Some(SteerStatus::NotActive),
        Some("turn-1"),
        None,
    );
    assert!(queued(&input));
}

#[test]
fn s03_no_steer_attempt_stays_queued() {
    let input = turn(ContextPolicy::Continue, None, None, None);
    assert!(queued(&input));
}

#[test]
fn s03_compact_message_never_steered() {
    let input = turn(
        ContextPolicy::Compact,
        Some(SteerStatus::Accepted),
        Some("turn-1"),
        Some("turn-1"),
    );
    assert!(queued(&input));
}

#[test]
fn s03_fresh_message_never_steered() {
    let input = turn(
        ContextPolicy::Fresh,
        Some(SteerStatus::Accepted),
        Some("turn-1"),
        Some("turn-1"),
    );
    assert!(queued(&input));
}

#[test]
fn s03_may_steer_continue_accepted() {
    assert!(may_steer(ContextPolicy::Continue, SteerStatus::Accepted));
}

#[test]
fn s03_may_steer_continue_not_accepted() {
    assert!(!may_steer(ContextPolicy::Continue, SteerStatus::NotActive));
    assert!(!may_steer(ContextPolicy::Continue, SteerStatus::Refused));
}

#[test]
fn s03_may_steer_compact_accepted_false() {
    assert!(!may_steer(ContextPolicy::Compact, SteerStatus::Accepted));
}

#[test]
fn s03_may_steer_fresh_accepted_false() {
    assert!(!may_steer(ContextPolicy::Fresh, SteerStatus::Accepted));
}
