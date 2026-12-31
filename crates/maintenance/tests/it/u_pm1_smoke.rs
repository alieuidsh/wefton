use wefton_foundation::core_error::ErrorCode;
use wefton_maintenance::ops_smoke::*;

#[test]
fn smoke_constants_and_timeout_bounds() {
    assert_eq!(smoke_prompt(), "Reply with exactly one word: OK");
    assert_eq!(
        (
            max_timeout_s(),
            default_timeout_s(),
            reply_clip_chars(),
            detail_clip_chars()
        ),
        (300, 120, 200, 2000)
    );
    for (input, expected) in [(None, 120), (Some("1"), 1), (Some("300"), 300)] {
        assert_eq!(parse_smoke_timeout(input).unwrap(), expected);
    }
    for input in ["0", "301", "1.5", "abc", "", "-1", " 1"] {
        assert_eq!(
            parse_smoke_timeout(Some(input)).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
}

#[test]
fn selection_excludes_leader_and_filters() {
    let agent = |id: &str, role: &str, status: &str, runtime: &str| SmokeAgent {
        id: id.into(),
        name: Some(id.into()),
        role: role.into(),
        status: status.into(),
        runtime_plugin_id: runtime.into(),
    };
    let agents = vec![
        agent("leader", "leader", "IDLE", "a"),
        agent("busy", "worker", "BUSY", "b"),
        agent("reviewer", "reviewer", "IDLE", "b"),
        agent("retired", "worker", "RETIRED", "c"),
    ];
    assert_eq!(
        pick_smoke_agent(&agents, None, Some("b")).agent.unwrap().id,
        "reviewer"
    );
    assert!(
        pick_smoke_agent(&agents, Some("leader"), None)
            .agent
            .is_none()
    );
    assert_eq!(live_runtimes_of(&agents), vec!["b"]);
}

#[test]
fn format_success_clips_reply() {
    let result = SmokeResult {
        runtime: Some("runtime".into()),
        agent_id: Some("id".into()),
        agent_name: Some("agent".into()),
        stage: "done".into(),
        reply: Some("x".repeat(201)),
        problem: None,
        detail: None,
        code: SmokeOutcome::Ok,
        ok: true,
        duration_ms: 1_000,
    };
    let line = format_smoke(&result).join("\n");
    assert!(line.contains(&"x".repeat(200)));
    assert!(!line.contains(&"x".repeat(201)));
    assert!(line.contains("runtime (agent agent)"));
}
