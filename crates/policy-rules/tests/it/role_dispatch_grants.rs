use wefton_policy_rules::rbac::{AgentRole, can, permissions};
#[test]
fn dispatcher_has_assign_not_spawn() {
    assert!(can("agent:d", "task.assign", Some(AgentRole::Dispatcher)));
    for action in [
        "agent.spawn",
        "task.create",
        "task.delegate",
        "task.verify",
        "task.report",
        "task.close",
    ] {
        assert!(!can("agent:d", action, Some(AgentRole::Dispatcher)));
    }
    let mut actual = permissions(AgentRole::Dispatcher);
    actual.sort();
    let mut expected = vec![
        "message.send",
        "message.withdraw",
        "approval.request",
        "budget.read",
        "session.stop",
        "task.assign",
    ];
    expected.sort();
    assert_eq!(actual, expected);
    for role in [
        AgentRole::Worker,
        AgentRole::Reviewer,
        AgentRole::Researcher,
    ] {
        assert!(!can("agent:d", "task.assign", Some(role)));
    }
    assert!(can("agent:l", "task.assign", Some(AgentRole::Leader)));
}
