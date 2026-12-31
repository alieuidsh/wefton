#![allow(dead_code)]

use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn stub<T>() -> Result<T, WeftonError> {
    Err(wefton_foundation::core_error::wefton_error(
        ErrorCode::Unsupported,
        "session service stub",
        &BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    ))
}

pub(crate) struct StubSessions;

impl wefton_feature_ports::sessions::SessionService for StubSessions {
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), WeftonError> {
        stub()
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        stub()
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        stub()
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        stub()
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<wefton_feature_ports::sessions::PromptAssembly, WeftonError> {
        stub()
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::WorkClaimResult, WeftonError> {
        stub()
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageLifecycleEvent, WeftonError> {
        stub()
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
        stub()
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        stub()
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        stub()
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        stub()
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        stub()
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<wefton_feature_ports::sessions::RunListRow>, WeftonError> {
        stub()
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        stub()
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<JsonValue, WeftonError> {
        stub()
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        stub()
    }
}
