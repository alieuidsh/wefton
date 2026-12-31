//! ACCEPTANCE:

use std::time::UNIX_EPOCH;
use wefton_feature_ports::intake::{IntakeState, ServerTransport};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_service::intake_core::{DecisionAudit, IntakeRecord};
use wefton_service::intake_mcp::{McpProposal, McpServerRecord};

fn example_proposal() -> McpProposal {
    McpProposal {
        network: false,
        project: Default::default(),
        name: "example".to_string(),
        purpose: "example".to_string(),
        transport: ServerTransport::Stdio,
        command: Some("example".to_string()),
        args: Vec::new(),
        url: None,
        env_names: Vec::new(),
        tools: Vec::new(),
        egress: None,
    }
}

fn approved_record() -> McpServerRecord {
    McpServerRecord(
        IntakeRecord {
            id: "server-1".to_string(),
            project_id: "project-1".to_string(),
            name: "example".to_string(),
            decision: IntakeState::Approved,
            proposed_by: "human:operator".to_string(),
            decided_by: None,
            decided_at: None,
            expires_at: UNIX_EPOCH,
            created_at: UNIX_EPOCH,
            updated_at: UNIX_EPOCH,
            rationale: None,
            decision_event_id: None,
            decision_action: None,
            decision_audit: Some(DecisionAudit::Durable),
        },
        example_proposal(),
    )
}

#[test]
fn f8_limits_are_named() {
    use wefton_service::intake_mcp as mcp;
    assert_eq!(mcp::max_env_names().unwrap(), 20);
    assert_eq!(mcp::max_command_chars().unwrap(), 256);
    assert_eq!(mcp::max_args().unwrap(), 20);
    assert_eq!(mcp::max_arg_chars().unwrap(), 512);
    assert_eq!(mcp::max_url_chars().unwrap(), 256);
    assert_eq!(mcp::max_tools().unwrap(), 50);
}

#[test]
fn f8_a_proposal_over_a_limit_is_refused_with_the_field() {
    let mut proposal = example_proposal();
    proposal.args = vec!["x".to_string(); 21];
    let error = wefton_service::intake_mcp::check_mcp_proposal(&proposal).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("args_invalid".to_string()))
    );
}

#[test]
fn f8_reserved_env_names_are_refused_with_a_reason() {
    for name in [
        "PATH",
        "HOME",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "WEFTON_AGENT",
        "GCONV_PATH",
        "LOCPATH",
    ] {
        let mut proposal = example_proposal();
        proposal.env_names = vec![name.to_string()];
        let error = wefton_service::intake_mcp::check_mcp_proposal(&proposal).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("env_name_reserved".to_string())),
            "{name}"
        );
    }
    let mut proposal = example_proposal();
    proposal.env_names = vec!["TICKET_TOKEN".to_string()];
    let checked = wefton_service::intake_mcp::check_mcp_proposal(&proposal).unwrap();
    assert_eq!(checked.env_names, vec!["TICKET_TOKEN".to_string()]);
}

#[test]
fn f8_only_an_approved_listed_tool_is_allowed() {
    let mut record = approved_record();
    record.1.tools = vec!["read".to_string()];
    wefton_service::intake_mcp::assert_tool_allowed(&record, "read").unwrap();
    for (tool, decision) in [
        ("write", wefton_feature_ports::intake::IntakeState::Approved),
        ("read", wefton_feature_ports::intake::IntakeState::Revoked),
        ("read", wefton_feature_ports::intake::IntakeState::Pending),
    ] {
        record.0.decision = decision;
        let error = wefton_service::intake_mcp::assert_tool_allowed(&record, tool).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
}
