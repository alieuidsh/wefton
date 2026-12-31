use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_policy_rules::grant::{GrantInput, grant_text};
use wefton_policy_rules::policy_limits::session_turn_limits_of;
use wefton_policy_rules::rbac::{AgentRole, can};

#[test]
fn report_and_verify_grants_are_role_specific() {
    for (role, report, verify) in [
        (AgentRole::Worker, true, false),
        (AgentRole::Researcher, true, false),
        (AgentRole::Dispatcher, false, false),
        (AgentRole::Reviewer, false, true),
    ] {
        assert_eq!(can("agent:a", "task.report", Some(role.clone())), report);
        assert_eq!(can("agent:a", "task.verify", Some(role)), verify);
    }
    for action in [
        "message.send",
        "message.withdraw",
        "approval.request",
        "budget.read",
        "session.stop",
        "task.assign",
    ] {
        assert!(can("agent:a", action, Some(AgentRole::Dispatcher)));
    }
}

#[test]
fn researcher_and_dispatcher_use_worker_ceiling_and_grants() {
    let limits = JsonValue::Object(
        [(
            "session".into(),
            JsonValue::Object(
                [(
                    "max_turn_minutes".into(),
                    JsonValue::Object(
                        [("worker".into(), JsonValue::Number(JsonNumber::Signed(30)))].into(),
                    ),
                )]
                .into(),
            ),
        )]
        .into(),
    );
    for role in [AgentRole::Researcher, AgentRole::Dispatcher] {
        assert_eq!(
            session_turn_limits_of(&limits, role).max_turn_ms,
            Some(1_800_000)
        );
    }
    let mut grant = GrantInput {
        write: true,
        worktree: Some("/work".into()),
        role: Some(AgentRole::Worker),
    };
    let worker = grant_text(&grant);
    grant.role = Some(AgentRole::Researcher);
    assert_eq!(grant_text(&grant), worker);
    grant.role = Some(AgentRole::Dispatcher);
    assert!(grant_text(&grant).contains("READ-ONLY"));
}
