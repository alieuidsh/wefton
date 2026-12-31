use super::{production_policy, production_process, session_config};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::transport::{LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess};
use wefton_feature_ports::compose::ServiceGraph;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::redact::held_value_registry;
use wefton_transports::acp_driver::{AcpTransport, open_acp_transport};

pub(super) fn unopened_adapter(
    mode: &str,
    runtime_id: &str,
    servers: Vec<JsonValue>,
    fixture_args: impl IntoIterator<Item = String>,
) -> (ServiceGraph, AcpTransport, RuntimeOpenRequest) {
    unopened_adapter_with_cancel(
        mode,
        runtime_id,
        servers,
        fixture_args,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
}

pub(super) fn unopened_adapter_with_cancel(
    mode: &str,
    runtime_id: &str,
    servers: Vec<JsonValue>,
    fixture_args: impl IntoIterator<Item = String>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
) -> (ServiceGraph, AcpTransport, RuntimeOpenRequest) {
    let (graph, policy) = production_policy();
    let mut config = session_config(vec![], BTreeMap::new());
    config.command = "/usr/bin/python3".into();
    config.argv = agent_args(mode);
    config.argv.extend(fixture_args);
    config.cwd = std::env::temp_dir();
    config.mcp_servers = servers;
    let cancel_ref = "cancel-test".to_string();
    let process = production_process()
        .with_launch_cancellation(&cancel_ref, cancelled)
        .expect("production process accepts a cancellation binding");
    let adapter = open_acp_transport(
        process,
        BTreeMap::new(),
        policy,
        Arc::new(held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .unwrap();
    let request = RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project".into(),
            agent_id: "agent".into(),
            session_id: format!("session-{mode}"),
            mode: RuntimeWriteAccess::Read,
        },
        runtime_id: runtime_id.into(),
        mode: "default".into(),
        plugin_version: "1".into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: std::env::temp_dir(),
        deadline: bound(5000),
        cancellation_ref: cancel_ref,
        session_id: None,
        compact: false,
    };
    (graph, adapter, request)
}

pub(super) fn agent_args(mode: &str) -> Vec<String> {
    vec![
        "-u".into(),
        "-c".into(),
        include_str!("../../fixtures/acp/agent.py").into(),
        mode.into(),
    ]
}

pub(super) fn bound(millis: u64) -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_millis(millis),
        cleanup_budget: Duration::from_secs(3),
    }
}

pub(super) fn turn(id: &str) -> wefton_contracts::turn_contract::TurnRequest {
    use wefton_contracts::turn_contract::*;
    TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "fixture-message".into(),
        turn_id: "fixture-turn".into(),
        runtime_session_id: id.into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
        text: "fixture".into(),
        prompt_member_ids: vec!["fixture-message".into()],
        timeouts: default_turn_timeouts(),
        deadline: bound(5000),
        cancellation_ref: "cancel-test".into(),
    }
}
