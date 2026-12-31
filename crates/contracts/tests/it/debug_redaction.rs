#[test]
fn debug_redacts_runtime_session_ids() {
    let record = wefton_contracts::turn_contract::TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".to_string(),
        turn_id: "turn".to_string(),
        runtime_session_id: "SYNTH_SESSION_SECRET".to_string(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
        text: "text".to_string(),
        prompt_member_ids: Vec::new(),
        timeouts: wefton_contracts::turn_contract::TurnTimeouts {
            idle_ms: 1,
            tool_ms: 1,
            total_ms: 1,
            first_event_ms: 1,
        },
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now(),
            cleanup_budget: std::time::Duration::ZERO,
        },
        cancellation_ref: "cancel".to_string(),
    };
    let debug = format!("{record:?}");
    assert!(!debug.contains("SYNTH_SESSION_SECRET"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn debug_redacts_message_body() {
    let request = wefton_contracts::turn_contract::TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".to_string(),
        turn_id: "turn".to_string(),
        runtime_session_id: "session".to_string(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
        text: "SYNTH_BODY_SECRET".to_string(),
        prompt_member_ids: Vec::new(),
        timeouts: wefton_contracts::turn_contract::TurnTimeouts {
            idle_ms: 1,
            tool_ms: 1,
            total_ms: 1,
            first_event_ms: 1,
        },
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now(),
            cleanup_budget: std::time::Duration::ZERO,
        },
        cancellation_ref: "cancel".to_string(),
    };
    let request_debug = format!("{request:?}");
    assert!(!request_debug.contains("SYNTH_BODY_SECRET"));
    assert!(request_debug.contains("<redacted>"));

    let event = wefton_contracts::turn_contract::TurnEvent {
        turn_id: "turn".to_string(),
        runtime_session_id: "session".to_string(),
        request_message_ids: Vec::new(),
        observed_at: std::time::SystemTime::UNIX_EPOCH,
        event: wefton_contracts::turn_contract::TurnEventKind::Completed {
            reply: "SYNTH_BODY_SECRET".to_string(),
        },
    };
    let event_debug = format!("{event:?}");
    assert!(!event_debug.contains("SYNTH_BODY_SECRET"));
    assert!(event_debug.contains("<redacted>"));

    let result = wefton_contracts::turn_contract::TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: wefton_contracts::turn_contract::TurnStatus::Completed,
        reply: Some("SYNTH_BODY_SECRET".to_string()),
        reason: None,
        turn_id: "turn".to_string(),
        runtime_session_id: "session".to_string(),
        request_message_ids: Vec::new(),
        addressed_message_ids: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        os_error_code: None,
        cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        usage: None,
    };
    let result_debug = format!("{result:?}");
    assert!(!result_debug.contains("SYNTH_BODY_SECRET"));
    assert!(result_debug.contains("<redacted>"));
}

#[test]
fn event_kind_debug_redacts_sensitive_fields() {
    use wefton_contracts::turn_contract::TurnEventKind;
    use wefton_foundation::core_error::JsonValue;

    let cases = [
        (
            TurnEventKind::Text {
                text: "SYNTH_TEXT_SECRET".into(),
            },
            "Text",
            "SYNTH_TEXT_SECRET",
        ),
        (
            TurnEventKind::Completed {
                reply: "SYNTH_REPLY_SECRET".into(),
            },
            "Completed",
            "SYNTH_REPLY_SECRET",
        ),
        (
            TurnEventKind::Failed {
                reason: "SYNTH_REASON_SECRET".into(),
            },
            "Failed",
            "SYNTH_REASON_SECRET",
        ),
        (
            TurnEventKind::Progress {
                detail: JsonValue::String("SYNTH_DETAIL_SECRET".into()),
            },
            "Progress",
            "SYNTH_DETAIL_SECRET",
        ),
        (
            TurnEventKind::PermissionRequest {
                request_id: "request".into(),
                requested_roots: vec!["SYNTH_ROOT_SECRET".into()],
            },
            "PermissionRequest",
            "SYNTH_ROOT_SECRET",
        ),
    ];
    for (event, variant, secret) in cases {
        let debug = format!("{event:?}");
        assert!(!debug.contains(secret));
        assert!(debug.contains("<redacted>"));
        assert!(debug.contains(variant));
    }
}

#[test]
fn event_debug_redacts_runtime_session_id() {
    let event = wefton_contracts::turn_contract::TurnEvent {
        turn_id: "turn".into(),
        runtime_session_id: "SYNTH_EVENT_SESSION_SECRET".into(),
        request_message_ids: Vec::new(),
        observed_at: std::time::SystemTime::UNIX_EPOCH,
        event: wefton_contracts::turn_contract::TurnEventKind::Started,
    };
    let debug = format!("{event:?}");
    assert!(!debug.contains("SYNTH_EVENT_SESSION_SECRET"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn result_debug_redacts_runtime_session_id_and_reason() {
    let result = wefton_contracts::turn_contract::TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: false,
        status: wefton_contracts::turn_contract::TurnStatus::Failed,
        reply: None,
        reason: Some("SYNTH_RESULT_REASON_SECRET".into()),
        turn_id: "turn".into(),
        runtime_session_id: "SYNTH_RESULT_SESSION_SECRET".into(),
        request_message_ids: Vec::new(),
        addressed_message_ids: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        os_error_code: None,
        cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        usage: None,
    };
    let debug = format!("{result:?}");
    assert!(!debug.contains("SYNTH_RESULT_SESSION_SECRET"));
    assert!(!debug.contains("SYNTH_RESULT_REASON_SECRET"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn close_request_debug_redacts_runtime_session_id() {
    let request = wefton_contracts::turn_contract::CloseRequest {
        runtime_session_id: "SYNTH_CLOSE_REQUEST_SECRET".into(),
        mode: wefton_contracts::platform_tree_records::TreeCloseMode::Drain,
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now(),
            cleanup_budget: std::time::Duration::ZERO,
        },
    };
    let debug = format!("{request:?}");
    assert!(!debug.contains("SYNTH_CLOSE_REQUEST_SECRET"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn close_result_debug_redacts_runtime_session_id_and_reason() {
    let result = wefton_contracts::turn_contract::CloseResult {
        runtime_session_id: "SYNTH_CLOSE_RESULT_SECRET".into(),
        cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        reason: Some("SYNTH_CLOSE_REASON_SECRET".into()),
    };
    let debug = format!("{result:?}");
    assert!(!debug.contains("SYNTH_CLOSE_RESULT_SECRET"));
    assert!(!debug.contains("SYNTH_CLOSE_REASON_SECRET"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn cancellation_reason_debug_redacts_reason() {
    let reason = wefton_contracts::turn_contract::CancellationReason {
        reason: "SYNTH_CANCEL_REASON_SECRET".into(),
    };
    let debug = format!("{reason:?}");
    assert!(!debug.contains("SYNTH_CANCEL_REASON_SECRET"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn rpc_result_frame_debug_redacts_result() {
    use wefton_contracts::proto_mcp_wire::{RpcId, RpcResultFrame};
    use wefton_foundation::core_error::JsonValue;

    let frame = RpcResultFrame {
        jsonrpc: "2.0".into(),
        id: RpcId::String("request-id".into()),
        result: JsonValue::String("SYNTH_MCP_RESULT_SECRET".into()),
    };
    let debug = format!("{frame:?}");
    assert!(!debug.contains("SYNTH_MCP_RESULT_SECRET"));
    assert!(debug.contains("<redacted>"));
    assert!(debug.contains("2.0"));
    assert!(debug.contains("request-id"));
}

#[test]
fn rpc_error_debug_redacts_message() {
    use wefton_contracts::proto_mcp_wire::{RpcError, RpcErrorFrame, RpcId};

    let frame = RpcErrorFrame {
        jsonrpc: "2.0".into(),
        id: RpcId::Null,
        error: RpcError {
            code: -32603,
            message: "SYNTH_RPC_ERROR_SECRET".into(),
        },
    };
    let error_debug = format!("{:?}", frame.error);
    assert!(!error_debug.contains("SYNTH_RPC_ERROR_SECRET"));
    assert!(error_debug.contains("<redacted>"));
    let frame_debug = format!("{frame:?}");
    assert!(!frame_debug.contains("SYNTH_RPC_ERROR_SECRET"));
    assert!(frame_debug.contains("<redacted>"));
}

#[test]
fn date_bearing_value_debug_redacts_payload() {
    use wefton_contracts::proto_mcp_wire::DateBearingValue;

    let cases = [
        (
            DateBearingValue::String("SYNTH_DATE_VALUE_SECRET".into()),
            "String",
        ),
        (
            DateBearingValue::Array(vec![DateBearingValue::String(
                "SYNTH_DATE_VALUE_SECRET".into(),
            )]),
            "Array",
        ),
        (
            DateBearingValue::Object(std::collections::BTreeMap::from([(
                "SYNTH_DATE_VALUE_SECRET".into(),
                DateBearingValue::Null,
            )])),
            "Object",
        ),
    ];
    for (value, variant) in cases {
        let debug = format!("{value:?}");
        assert!(!debug.contains("SYNTH_DATE_VALUE_SECRET"));
        assert!(debug.contains("<redacted>"));
        assert!(debug.starts_with(variant));
    }
    assert_eq!(format!("{:?}", DateBearingValue::Null), "Null");
}

#[test]
fn text_content_item_debug_redacts_text() {
    use wefton_contracts::proto_mcp_wire::{TextContentItem, TextContentKind};

    let item = TextContentItem {
        content_type: TextContentKind::Text,
        text: "SYNTH_TEXT_SECRET".into(),
    };
    let debug = format!("{item:?}");
    assert!(!debug.contains("SYNTH_TEXT_SECRET"));
    assert!(debug.contains("<redacted>"));
    assert!(debug.contains("content_type: Text"));
}
