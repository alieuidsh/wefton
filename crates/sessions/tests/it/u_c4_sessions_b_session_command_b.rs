use std::sync::Mutex;
use wefton_feature_ports::sessions::{SessionHostOutcome, SessionHostRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_sessions::session_command::{
    ParsedSessionCommand, dispatch_session_command, parse_session_command,
};

fn fake_error() -> WeftonError {
    wefton_error(
        ErrorCode::Conflict,
        "host failure",
        &std::collections::BTreeMap::new(),
        &held_value_registry(),
    )
}
struct HostFake {
    requests: Mutex<Vec<SessionHostRequest>>,
    fail: bool,
    outcome: SessionHostOutcome,
}
struct DefaultFake;
impl wefton_feature_ports::sessions::SessionService for HostFake {
    fn run_host(&self, request: &SessionHostRequest) -> Result<SessionHostOutcome, WeftonError> {
        self.requests.lock().unwrap().push(request.clone());
        if self.fail {
            Err(fake_error())
        } else {
            Ok(self.outcome.clone())
        }
    }
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<
        wefton_feature_ports::sessions::PromptAssembly,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunDuration>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunListRow>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
}
impl wefton_feature_ports::sessions::SessionService for DefaultFake {
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<
        wefton_feature_ports::sessions::PromptAssembly,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunDuration>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunListRow>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
}

fn check_request(
    actual: &SessionHostRequest,
    options: &wefton_sessions::session_command::SessionRunOptions,
) {
    assert!(actual.agent == options.agent, "agent forwarded");
    assert!(actual.project == options.project, "project forwarded");
    assert!(actual.write == options.write, "write forwarded");
    assert!(actual.actor == options.actor, "actor forwarded");
    assert!(actual.model == options.model, "model forwarded");
    assert!(actual.effort == options.effort, "effort forwarded");
    assert!(actual.poll_ms == options.poll_ms, "poll forwarded");
    assert!(actual.max_hops == options.max_hops, "hop limit forwarded");
    assert!(
        actual.idle_exit_ms == options.idle_exit_ms,
        "idle exit forwarded"
    );
    assert!(
        actual.instructions == options.instructions,
        "instructions forwarded"
    );
    assert!(
        actual.no_instructions == options.no_instructions,
        "no instructions forwarded"
    );
    assert!(actual.once == options.once, "once forwarded");
    assert!(actual.fresh == options.fresh, "fresh forwarded");
    assert!(actual.context == options.context, "context forwarded");
    assert!(
        actual.ignore_quota == options.ignore_quota,
        "quota flag forwarded"
    );
    assert!(actual.run_id == options.run_id, "run id forwarded");
    assert!(actual.data_dir == options.data_dir, "data dir forwarded");
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_string()).collect()
}

#[test]
fn run_host_all_options_forwarded() {
    let mut cmd = parse_session_command(&args(&[
        "run",
        "--agent",
        "a",
        "--project",
        "p",
        "--write",
        "--actor",
        "human:x",
        "--model",
        "m",
        "--effort",
        "high",
        "--poll-ms",
        "23",
        "--max-hops",
        "9",
        "--instructions",
        "rules",
        "--once",
        "--fresh",
        "--context",
        "compact",
        "--ignore-quota",
        "--run-id",
        "r",
        "--data-dir",
        "dir",
    ]))
    .unwrap();
    if let ParsedSessionCommand::Run(ref mut options) = cmd {
        options.idle_exit_ms = Some(42);
        options.no_instructions = true;
    }
    let fake = HostFake {
        requests: Mutex::new(Vec::new()),
        fail: false,
        outcome: SessionHostOutcome::default(),
    };
    let mut events = Vec::new();
    let result = dispatch_session_command(&cmd, &fake, &mut |event| events.push(event));
    assert!(matches!(result, Ok(0)), "host success returns zero");
    assert!(events.is_empty());
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let ParsedSessionCommand::Run(options) = &cmd else {
        panic!("expected run");
    };
    check_request(&requests[0], options);
}

#[test]
fn run_host_defaults_forwarded() {
    let cmd = parse_session_command(&args(&["run", "--agent", "a"])).unwrap();
    let fake = HostFake {
        requests: Mutex::new(Vec::new()),
        fail: false,
        outcome: SessionHostOutcome::default(),
    };
    let mut events = Vec::new();
    let result = dispatch_session_command(&cmd, &fake, &mut |event| events.push(event));
    assert!(matches!(result, Ok(0)), "host success returns zero");
    assert!(events.is_empty());
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let ParsedSessionCommand::Run(options) = &cmd else {
        panic!("expected run");
    };
    check_request(&requests[0], options);
}

#[test]
fn run_host_error_propagates() {
    let cmd = parse_session_command(&args(&["run", "--agent", "a"])).unwrap();
    let fake = HostFake {
        requests: Mutex::new(Vec::new()),
        fail: true,
        outcome: SessionHostOutcome::default(),
    };
    let mut events = Vec::new();
    let error = dispatch_session_command(&cmd, &fake, &mut |event| events.push(event)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message == "host failure", "service error preserved");
    assert!(error.details.is_empty());
    assert_eq!(fake.requests.lock().unwrap().len(), 1);
    assert!(events.is_empty());
}

#[test]
fn run_host_default_is_unsupported() {
    let cmd = parse_session_command(&args(&["run", "--agent", "a"])).unwrap();
    let mut events = Vec::new();
    let error =
        dispatch_session_command(&cmd, &DefaultFake, &mut |event| events.push(event)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("no_session_host".into())),
        "default reason"
    );
    assert!(events.is_empty());
}

#[test]
fn run_host_restart_reaches_the_answer_as_an_event() {
    use wefton_feature_ports::sessions::ConversationRestarted;
    let cmd = parse_session_command(&args(&["run", "--agent", "a"])).unwrap();
    let fake = HostFake {
        requests: Mutex::new(Vec::new()),
        fail: false,
        outcome: SessionHostOutcome {
            conversation_restarted: Some(ConversationRestarted {
                reason: "effort_not_switchable",
                runtime_id: "meta.muse".into(),
                message_en: "Effort changed from low to high, but meta.muse cannot switch effort inside a running conversation, so a new conversation was started.".into(),
                message_zh_tw: "effort 已從 low 改為 high，但 meta.muse 無法在進行中的對話內切換 effort，因此已開始新的對話。".into(),
            }),
            ..SessionHostOutcome::default()
        },
    };
    let mut events = Vec::new();
    let result = dispatch_session_command(&cmd, &fake, &mut |event| events.push(event));
    assert!(matches!(result, Ok(0)), "host success returns zero");
    assert_eq!(events.len(), 1);
    let JsonValue::Object(fields) = wefton_foundation::redact::redacted_event_value(&events[0])
    else {
        panic!("restart event is an object");
    };
    assert_eq!(
        fields.get("reason"),
        Some(&JsonValue::String("effort_not_switchable".into()))
    );
    let text = |key: &str| match fields.get(key) {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("{key} is text: {other:?}"),
    };
    assert!(text("message_en").contains("new conversation"));
    assert!(text("message_zh_tw").contains("新的對話"));
}
