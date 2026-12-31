use super::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_feature_ports::compose::{
    ServiceGraphProfile, service_graph_with_profile, service_handles,
};
use wefton_feature_ports::sessions::{SessionHostOutcome, SessionHostRequest, SessionService};
use wefton_foundation::core_error::JsonValue;
use wefton_service::core_context_policy as policy;
use wefton_state_ports::store::StatePorts;
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

pub(crate) struct ScriptedSessions {
    failure: Option<WeftonError>,
    seen: Mutex<Vec<SessionHostRequest>>,
}

impl ScriptedSessions {
    pub(crate) fn succeeding() -> Self {
        Self {
            failure: None,
            seen: Mutex::new(Vec::new()),
        }
    }

    fn failing(error: WeftonError) -> Self {
        Self {
            failure: Some(error),
            seen: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn seen(&self) -> Vec<SessionHostRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl SessionService for ScriptedSessions {
    fn run_host(&self, request: &SessionHostRequest) -> Result<SessionHostOutcome, WeftonError> {
        self.seen.lock().unwrap().push(request.clone());
        match &self.failure {
            Some(error) => Err(error.clone()),
            None => Ok(SessionHostOutcome::default()),
        }
    }

    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<wefton_feature_ports::sessions::PromptAssembly, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::WorkClaimResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageLifecycleEvent, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        panic!("unexpected SessionService call")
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
        panic!("unexpected SessionService call")
    }

    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected SessionService call")
    }
}

pub(crate) struct Rig {
    _root: tempfile::TempDir,
    _graph: wefton_feature_ports::compose::ServiceGraph,
    pub(crate) state: Arc<dyn StatePorts>,
    pub(crate) handles: ServiceHandles,
    pub(crate) context: GlobalContext,
}

pub(crate) fn rig() -> Rig {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().to_path_buf();
    let store = open_file_store(FileStoreOptions {
        dir: base.clone(),
        lock_timeout: std::time::Duration::from_secs(1),
        max_cache_bytes: 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: base.join("audit.log"),
        lock_timeout: std::time::Duration::from_secs(1),
        max_segment_bytes: 1024 * 1024,
    });
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&base).unwrap();
    let creds = wefton_host_state::signin_store::host_credential_store(&base, vec![]).unwrap();
    let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(creds),
    ));
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = service_handles(&graph);
    let context = GlobalContext {
        data_dir: base,
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "test".into(),
    };
    Rig {
        _root: root,
        _graph: graph,
        state,
        handles,
        context,
    }
}

pub(crate) fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn scripted(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn run_argv() -> Vec<String> {
    argv(&[
        "session", "run", "--once", "--agent", "u1", "--run-id", "t1",
    ])
}

#[test]
fn successful_collect_records_turn_and_leaves_context_to_host() {
    let rig = rig();
    let sessions = ScriptedSessions::succeeding();
    let (outcome, events) = collect_with_context_record(
        &run_argv(),
        &rig.context,
        rig.state.as_ref(),
        &sessions,
        &rig.handles,
        || Ok(()),
    )
    .unwrap();
    let outcome: serde_json::Value = serde_json::from_str(&outcome).unwrap();
    assert_eq!(
        outcome,
        serde_json::json!({
            "command": "session",
            "subcommand": "run",
            "ok": true,
            "exit_code": 0,
        })
    );
    assert!(events.is_empty());
    let seen = sessions.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].agent, "u1");
    assert_eq!(seen[0].run_id.as_deref(), Some("t1"));
    assert_eq!(seen[0].context, None);
    let prior = policy::read_context_state(rig.state.as_ref(), "u1", &|_| None).unwrap();
    assert_eq!(prior.task_id, None);
    assert_eq!(prior.turn_count, 1);
}

#[test]
fn run_without_run_id_reaches_service_unmodified() {
    // No injection: a `session run` without `--run-id` arrives as-is
    // (the coordinator mints the id downstream).
    let rig = rig();
    let sessions = ScriptedSessions::succeeding();
    let without_id = argv(&["session", "run", "--once", "--agent", "u1"]);
    collect_with_context_record(
        &without_id,
        &rig.context,
        rig.state.as_ref(),
        &sessions,
        &rig.handles,
        || Ok(()),
    )
    .unwrap();
    let seen = sessions.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].run_id, None);
}

#[test]
fn failed_collect_records_nothing() {
    let rig = rig();
    let sessions = ScriptedSessions::failing(scripted(
        ErrorCode::NotFound,
        "agent not found",
        "agent_not_found",
    ));
    let error = collect_with_context_record(
        &run_argv(),
        &rig.context,
        rig.state.as_ref(),
        &sessions,
        &rig.handles,
        || Ok(()),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("agent_not_found".into()))
    );
    assert_eq!(sessions.seen().len(), 1);
    let prior = policy::read_context_state(rig.state.as_ref(), "u1", &|_| None).unwrap();
    assert_eq!(prior.turn_count, 0);
    assert_eq!(prior.task_id, None);
}

#[test]
fn gate_failure_skips_collect_and_record() {
    let rig = rig();
    let sessions = ScriptedSessions::succeeding();
    let error = collect_with_context_record(
        &run_argv(),
        &rig.context,
        rig.state.as_ref(),
        &sessions,
        &rig.handles,
        || Err(scripted(ErrorCode::Conflict, "scope moved", "scope_moved")),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("scope_moved".into()))
    );
    assert!(sessions.seen().is_empty());
    let prior = policy::read_context_state(rig.state.as_ref(), "u1", &|_| None).unwrap();
    assert_eq!(prior.turn_count, 0);
    assert_eq!(prior.task_id, None);
}

#[test]
fn dispatch_claim_strip_mirrors_dispatch_claim() {
    // A single well-formed claim is removed; anything dispatch_claim
    // refuses (repeated, trailing, empty or flag-valued) is None so
    // the pre-check skips and dispatch reports it.
    assert_eq!(
        strip_dispatch_claim(&argv(&["run", "--agent", "u1"])),
        Some(argv(&["run", "--agent", "u1"]))
    );
    assert_eq!(
        strip_dispatch_claim(&argv(&["run", "--agent", "u1", "--dispatch", "d1"])),
        Some(argv(&["run", "--agent", "u1"]))
    );
    for words in [
        vec!["run", "--dispatch", "d1", "--dispatch", "d2"],
        vec!["run", "--agent", "u1", "--dispatch"],
        vec!["run", "--dispatch", ""],
        vec!["run", "--dispatch", "--agent"],
    ] {
        assert_eq!(strip_dispatch_claim(&argv(&words)), None, "{words:?}");
    }
}

#[test]
fn mcp_parse_matches_dispatch_selectors() {
    use wefton_sessions::session_command::ParsedSessionCommand;
    // Repeated selectors resolve last-wins, exactly like dispatch;
    // anything dispatch refuses (or a non-session group) is None.
    let repeated = argv(&["session", "run", "--agent=", "--agent", "u1", "--once"]);
    let ParsedSessionCommand::Run(options) =
        parse_session_for_mcp(&repeated).expect("repeated agent parses")
    else {
        panic!("run parses to Run");
    };
    assert_eq!(options.agent, "u1");
    assert!(parse_session_for_mcp(&argv(&["other", "run", "--agent", "u1"])).is_none());
    assert!(parse_session_for_mcp(&argv(&["session", "run"])).is_none());
    let bad_flag = argv(&["session", "run", "--agent", "u1", "--bogus"]);
    assert!(parse_session_for_mcp(&bad_flag).is_none());
}
