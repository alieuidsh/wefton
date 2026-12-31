use std::sync::Arc;
use wefton_contracts::{platform_records as pr, platform_tree_records as tree};
use wefton_execution_ports::process::{self, ProcessPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::rpc_client::{RpcClientOptions, spawn_rpc_client};

struct Uncertain;
#[rustfmt::skip]
fn unavailable() -> WeftonError {
    WeftonError { code: ErrorCode::Unsupported, message: "unused".into(), details: Default::default() }
}
#[rustfmt::skip]
impl ProcessPort for Uncertain {
    fn wait_exit(&self, _: &tree::ProcessTreeIdentity, _: &pr::PlatformDeadline) -> Result<Option<process::ChildExit>, WeftonError> { panic!("no child started") }
    fn spawn_detached(&self, _: &process::ProcessSpawnRequest) -> Result<tree::ProcessTreeIdentity, WeftonError> { Err(unavailable()) }
    fn spawn(&self, _: &process::ProcessSpawnRequest) -> Result<process::ChildHandle, WeftonError> { panic!("legacy spawn called") }
    fn spawn_owned(&self, _: &process::ProcessSpawnRequest) -> process::SpawnOutcome {
        process::SpawnOutcome::Uncertain { token: process::SpawnReconcileToken("test-owner".into()), root_pid: Some(42) }
    }
    fn check_fresh_identity(&self, _: &tree::TreeLivenessRequest) -> Result<tree::TreeLivenessResult, WeftonError> { Err(unavailable()) }
    fn sample_activity(&self, _: &tree::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { Err(unavailable()) }
    fn close_tree(&self, _: &tree::TreeCloseRequest) -> Result<tree::TreeCloseResult, WeftonError> { panic!("unknown identity cannot be closed") }
}

#[test]
#[rustfmt::skip]
fn uncertain_spawn_keeps_owner_token_and_does_not_create_channel() {
    let request = process::ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "agent".into(), argv: Vec::new(), cwd: Default::default(), environment: Default::default(),
        deadline: pr::PlatformDeadline { operation_id: "test".into(), phase: "spawn".into(), remaining_ms: 100, absolute_not_after_utc: None, clock_evidence: pr::ClockEvidence::Unconfirmed },
    };
    let options = RpcClientOptions { request_timeout_ms: 100, drain_timeout_ms: 100 };
    let result = spawn_rpc_client(Arc::new(Uncertain), &request, &options, Box::new(|_| {}), Box::new(|_| {}));
    let error = match result { Err(error) => error, Ok(_) => panic!("uncertain spawn created a channel") };
    assert!(process::is_spawn_uncertain(&error));
    assert_eq!(error.details.get("spawn_reconcile_token"), Some(&JsonValue::String("test-owner".into())));
}
