use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_sessions::session_command::parse_session_command;

fn s(text: &str) -> String {
    text.to_string()
}

#[test]
fn json_flag_accepted_on_run_and_stop() {
    let run = parse_session_command(&[s("run"), s("--agent"), s("agent-1"), s("--json")])
        .expect("session run accepts --json");
    assert!(matches!(
        run,
        wefton_sessions::session_command::ParsedSessionCommand::Run(_)
    ));
    let stop = parse_session_command(&[
        s("stop"),
        s("--agent"),
        s("agent-1"),
        s("--actor"),
        s("human:test"),
        s("--json"),
    ])
    .expect("session stop accepts --json");
    assert!(matches!(
        stop,
        wefton_sessions::session_command::ParsedSessionCommand::Stop(_)
    ));
}

#[test]
fn instructions_flags_conflict() {
    let args = vec![
        s("run"),
        s("--agent"),
        s("agent-1"),
        s("--instructions"),
        s("/tmp/rule.md"),
        s("--no-instructions"),
    ];
    let result = parse_session_command(&args);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message.contains("not both"),
        "expected usage message to mention mutual exclusion"
    );
}

#[test]
fn instructions_run_no_instructions_only() {
    let args = vec![s("run"), s("--agent"), s("agent-1"), s("--no-instructions")];
    let parsed = parse_session_command(&args);
    assert!(parsed.is_ok());
    let cmd = parsed.unwrap();
    match cmd {
        wefton_sessions::session_command::ParsedSessionCommand::Run(opts) => {
            assert!(opts.no_instructions);
            assert_eq!(opts.agent, "agent-1");
            assert!(opts.instructions.is_none());
            assert_eq!(opts.idle_exit_ms, None);
        }
        _ => panic!("expected run command"),
    }
}

#[test]
fn instructions_run_with_file_only() {
    let args = vec![
        s("run"),
        s("--agent"),
        s("agent-1"),
        s("--instructions"),
        s("/tmp/rule.md"),
    ];
    let parsed = parse_session_command(&args);
    assert!(parsed.is_ok());
    let cmd = parsed.unwrap();
    match cmd {
        wefton_sessions::session_command::ParsedSessionCommand::Run(opts) => {
            assert!(!opts.no_instructions);
            assert!(
                opts.instructions.as_deref() == Some(std::path::Path::new("/tmp/rule.md")),
                "instructions path preserved"
            );
        }
        _ => panic!("expected run command"),
    }
}

#[test]
fn edge_parse_empty_args() {
    let result = parse_session_command(&[]);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("unknown session subcommand: (none)"));
}

#[test]
fn edge_parse_unknown_run_flag() {
    let args = vec![s("run"), s("--agent"), s("agent-1"), s("--not-a-flag")];
    let result = parse_session_command(&args);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("unknown option"));
    assert!(err.message.contains("未知選項") && err.message.contains("--not-a-flag"));
}

#[test]
fn edge_parse_run_missing_agent() {
    let args = vec![s("run"), s("--no-instructions")];
    let result = parse_session_command(&args);
    assert!(result.is_err());
    let err: WeftonError = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("needs --agent"));
}

#[test]
fn edge_parse_unknown_subcommand() {
    let args = vec![s("pause"), s("--agent"), s("agent-1")];
    let result = parse_session_command(&args);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("unknown session subcommand: pause"));
    assert!(err.message.contains("valid subcommands: run, stop"));
}

#[test]
fn edge_construct_bind_pattern() {
    use std::sync::Arc;

    use wefton_feature_ports::compose::{BoundService, bind_service, service_handles};
    use wefton_sessions::sessions::recovery_provider::RecoveryProvider;

    let graph_for_handles_1 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_1);
    let graph_for_handles_2 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let sessions = Arc::new(service_handles(&graph_for_handles_2));
    let recovery = Arc::new(RecoveryProvider);
    assert!(bind_service(&handles, BoundService::Sessions(sessions)).is_ok());
    assert!(bind_service(&handles, BoundService::Recovery(recovery)).is_ok());
    let graph_for_handles_3 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let again = BoundService::Sessions(Arc::new(service_handles(&graph_for_handles_3)));
    assert!(bind_service(&handles, again).is_err());
}

#[test]
fn edge_dispatch_pending() {
    use wefton_foundation::core_error::ErrorCode;
    use wefton_sessions::session_command::{
        ParsedSessionCommand, SessionRunOptions, dispatch_session_command,
    };

    let command = ParsedSessionCommand::Run(SessionRunOptions {
        agent: "agent-1".to_string(),
        project: None,
        write: false,
        actor: None,
        model: None,
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: true,
        once: false,
        fresh: false,
        context: None,
        ignore_quota: false,
        run_id: None,
        data_dir: None,
    });
    let sessions = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let mut events = Vec::new();
    let result = dispatch_session_command(&command, &sessions, &mut |_ev| {
        events.push(());
    });
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.details.get("reason")
            == Some(&wefton_foundation::core_error::JsonValue::String(
                "no_session_host".to_string(),
            )),
        "run error reason"
    );
    assert!(events.is_empty());
}

#[test]
fn instructions_value_not_a_flag() {
    let args = vec![
        s("run"),
        s("--agent"),
        s("a"),
        s("--instructions"),
        s("--no-instructions"),
    ];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("option --instructions needs a value"));
}

#[test]
fn actor_rejects_whitespace() {
    let args = vec![
        s("run"),
        s("--agent"),
        s("agent-1"),
        s("--actor"),
        s("human:bad name"),
    ];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("human:<name> or agent:<id>"));
}

#[test]
fn instructions_conflict_before_poll_ms() {
    let args = vec![
        s("run"),
        s("--agent"),
        s("a"),
        s("--instructions"),
        s("f"),
        s("--no-instructions"),
        s("--poll-ms"),
        s("zz"),
    ];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("not both"));
}

#[test]
fn run_missing_agent_before_context() {
    let args = vec![s("run"), s("--context"), s("nope")];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("needs --agent"));
}

#[test]
fn flag_equals_value_accepted() {
    let args = vec![s("run"), s("--agent=agent-2"), s("--once")];
    let parsed = parse_session_command(&args);
    assert!(parsed.is_ok());
}

#[test]
fn run_agent_nonempty_control() {
    let args = vec![s("run"), s("--agent"), s("a")];
    let parsed = parse_session_command(&args).unwrap();
    assert!(
        matches!(parsed, wefton_sessions::session_command::ParsedSessionCommand::Run(opts) if opts.agent == "a")
    );
}

#[test]
fn run_agent_empty_rejected() {
    let args = vec![s("run"), s("--agent"), s("")];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "session run needs --agent <agentId>",
        "run error message"
    );
}

#[test]
fn stop_agent_nonempty_control() {
    let args = vec![s("stop"), s("--agent"), s("a"), s("--actor"), s("human:a")];
    let parsed = parse_session_command(&args).unwrap();
    assert!(
        matches!(parsed, wefton_sessions::session_command::ParsedSessionCommand::Stop(opts) if opts.agent == "a")
    );
}

#[test]
fn stop_agent_empty_rejected() {
    let args = vec![s("stop"), s("--agent"), s(""), s("--actor"), s("human:a")];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "session stop needs --agent and --actor",
        "stop error message"
    );
}

type StopCall = (
    String,
    String,
    Option<String>,
    Option<std::time::Duration>,
    bool,
);

struct StopFake {
    calls: std::sync::Mutex<Vec<StopCall>>,
    ask_calls: std::sync::atomic::AtomicUsize,
    fail: bool,
    stop_result: JsonValue,
}

fn stop_result(stopped: bool, reason: &str) -> JsonValue {
    JsonValue::Object(std::collections::BTreeMap::from([
        ("stopped".to_string(), JsonValue::Bool(stopped)),
        ("reason".to_string(), JsonValue::String(reason.to_string())),
        (
            "note".to_string(),
            JsonValue::String("password=secret".to_string()),
        ),
    ]))
}

fn fake_error() -> WeftonError {
    wefton_foundation::core_error::wefton_error(
        ErrorCode::Conflict,
        "stop failed",
        &std::collections::BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

use wefton_foundation::core_error::JsonValue;
impl wefton_feature_ports::sessions::SessionService for StopFake {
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
        self.ask_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(fake_error())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        self.ask_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        self.calls.lock().unwrap().push((
            _agent.to_string(),
            _actor.to_string(),
            _project.map(str::to_string),
            _grace,
            _force_unconfirmed,
        ));
        if self.fail {
            Err(fake_error())
        } else {
            Ok(self.stop_result.clone())
        }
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

fn stop_options(
    actor: &str,
    force: bool,
) -> wefton_sessions::session_command::ParsedSessionCommand {
    wefton_sessions::session_command::ParsedSessionCommand::Stop(
        wefton_sessions::session_command::SessionStopOptions {
            agent: "a".into(),
            actor: actor.into(),
            project: Some("p".into()),
            grace: Some(std::time::Duration::from_secs(5)),
            force_unconfirmed: force,
            data_dir: None,
        },
    )
}

#[test]
fn dispatch_stop_success() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("human:x", true),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(0)), "stop succeeded");
    let calls = fake.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0 == "a", "agent forwarded");
    assert!(calls[0].1 == "human:x", "actor forwarded");
    assert!(calls[0].2.as_deref() == Some("p"), "project forwarded");
    assert_eq!(calls[0].3, Some(std::time::Duration::from_secs(5)));
    assert!(calls[0].4);
    assert_eq!(events.len(), 1);
    let JsonValue::Object(fields) = wefton_foundation::redact::redacted_event_value(&events[0])
    else {
        panic!("expected stop event object");
    };
    assert!(
        fields.get("stopped") == Some(&JsonValue::Bool(true)),
        "stop status preserved"
    );
    assert!(
        fields.get("note") == Some(&JsonValue::String("password=***".into())),
        "stop output is redacted"
    );
}

#[test]
fn dispatch_stop_force_agent_reaches_service() {
    // The CLI layer checks the actor shape only; the service decides
    // authority (the top authority stops, anybody else is refused there).
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("agent:x", true),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(0)), "agent stop reaches the service");
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
}

#[test]
fn dispatch_stop_service_failure() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: true,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("human:x", true),
        &fake,
        &mut |event| events.push(event),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
    assert!(events.is_empty());
}

#[test]
fn coordinator_trait_bounds() {
    fn require_traits<T: std::fmt::Debug + PartialEq + Eq>() {}
    require_traits::<wefton_sessions::session_command::SessionCoordinator>();
    assert!(
        !std::any::type_name::<wefton_sessions::session_command::SessionCoordinator>().is_empty()
    );
}

struct InputFake;
impl wefton_state_ports::store::StatePorts for InputFake {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
}
impl wefton_state_ports::store::StorePort for InputFake {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<
        Option<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<bool>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<
            wefton_state_ports::store::InsertRecord,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<String>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::audit::AuditPort for InputFake {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditVerification,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditArchiveResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::filesystem::FilesystemPort for InputFake {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::filesystem::LocalFolderGuard for InputFake {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}
impl wefton_state_ports::credentials::CredentialPort for InputFake {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn wefton_state_ports::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::credentials::AgentTokenIssuer for InputFake {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}
impl wefton_state_ports::credentials::AgentTokenVerifier for InputFake {
    fn verify_agent_token(
        &self,
        _token: &str,
    ) -> Result<
        wefton_state_ports::credentials::AgentTokenClaims,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::process::ProcessPort for InputFake {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::process::LocalProbePort for InputFake {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}
impl wefton_execution_ports::isolation_backend::IsolationBackend for InputFake {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: "fixture".into(),
                retryable: false,
                phase: "fixture".into(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: "fixture".into(),
                message_args: std::collections::BTreeMap::new(),
                remedy_key: "fixture".into(),
            },
        ))
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::platform::RegistrationPort for InputFake {
    fn plan(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn apply(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn disable(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn remove(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::http::HttpPort for InputFake {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::clock::ClockPort for InputFake {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::os_events::OsEventSource for InputFake {
    fn observe_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn run(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent),
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}

struct ConstructorRecovery {
    held: bool,
}
impl wefton_feature_ports::messages::MessageRecovery for ConstructorRecovery {
    fn flush_journal(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        Err(fake_error())
    }
    fn settle_message(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        if self.held {
            Err(fake_error())
        } else {
            Ok(wefton_feature_ports::messages::SettlementResult)
        }
    }
}

#[test]
fn construct_does_not_require_message_recovery_binding() {
    use std::sync::Arc;
    let fake = Arc::new(InputFake);
    let state = wefton_state_ports::compose::StateInputs {
        state: fake.clone(),
        filesystem: fake.clone(),
        folder_guard: fake.clone(),
        token_issuer: fake.clone(),
        token_verifier: fake.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: std::env::temp_dir().join("sessions-command-state-inputs"),
    };
    let execution = wefton_execution_ports::compose::ExecutionInputs {
        process: fake.clone(),
        probe: fake.clone(),
        backend: fake.clone(),
        verification_probe: None,
        retained_backend: None,
        registration: fake.clone(),
        http: fake.clone(),
        clock: fake.clone(),
        platform_scope: wefton_contracts::platform_records::PlatformScope {
            os: "test-os".into(),
            user_identity: "test-user".into(),
            data_dir_identity: "/fixture/root".into(),
            project_id: None,
        },
        transports: Vec::new(),
        status_exclusion: std::sync::Arc::new(FakeStatusExclusion),
        child_environment: Default::default(),
        git_run: std::sync::Arc::new(FakeGitRun),
        runner_host: std::sync::Arc::new(TestRunnerHost),
        runtime_probe_inputs: std::sync::Arc::new(RefusingRuntimeProbeInput),
        os_events: fake,
    };
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
    };
    for held in [None, Some(true), Some(false)] {
        let graph = service_graph(1).expect("test graph");
        let services = Arc::new(service_handles(&graph));
        if let Some(held) = held {
            bind_service(
                &services,
                BoundService::MessageRecovery(Arc::new(ConstructorRecovery { held })),
            )
            .unwrap();
        }
        assert!(wefton_sessions::session_command::construct(&state, &execution, &services).is_ok());
        assert!(bound_service(&services, ServiceSlot::Sessions).is_ok());
        assert!(bound_service(&services, ServiceSlot::Recovery).is_ok());
        assert_eq!(
            bound_service(&services, ServiceSlot::MessageRecovery).is_ok(),
            held.is_some()
        );
        let error =
            wefton_sessions::session_command::construct(&state, &execution, &services).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            bound_service(&services, ServiceSlot::MessageRecovery).is_ok(),
            held.is_some()
        );
    }
}

#[test]
fn dispatch_stop_agent_reaches_service() {
    // The CLI layer checks the actor shape only; the service decides
    // authority (the top authority stops, anybody else is refused there).
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("agent:x", false),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(0)), "agent stop reaches the service");
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
}

#[test]
fn dispatch_stop_data_dir_reaches_service() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let mut command = stop_options("human:x", true);
    if let wefton_sessions::session_command::ParsedSessionCommand::Stop(ref mut options) = command {
        options.data_dir = Some("fixture".into());
    }
    let mut events = Vec::new();
    let result =
        wefton_sessions::session_command::dispatch_session_command(&command, &fake, &mut |event| {
            events.push(event)
        });
    assert!(matches!(result, Ok(0)), "data dir reaches stop");
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
    assert_eq!(events.len(), 1);
}

#[test]
fn dispatch_run_host_gap_before_ask() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let args = vec![
        s("run"),
        s("--agent"),
        s("a"),
        s("--actor"),
        s("human:x"),
        s("--poll-ms"),
        s("2"),
    ];
    let command = parse_session_command(&args).unwrap();
    let mut events = Vec::new();
    let error =
        wefton_sessions::session_command::dispatch_session_command(&command, &fake, &mut |event| {
            events.push(event)
        })
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(fake.ask_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(events.is_empty());
}

#[test]
fn dispatch_stop_human_without_force() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(true, "process_still_alive"),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("human:x", false),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(0)), "stop succeeded");
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
    assert_eq!(events.len(), 1);
}

#[test]
fn dispatch_stop_model_refused_with_and_without_force() {
    for force in [false, true] {
        let fake = StopFake {
            calls: Default::default(),
            ask_calls: Default::default(),
            fail: false,
            stop_result: stop_result(true, "process_still_alive"),
        };
        let mut events = Vec::new();
        let result = wefton_sessions::session_command::dispatch_session_command(
            &stop_options("model:atlas", force),
            &fake,
            &mut |event| events.push(event),
        );
        assert!(result.is_err(), "model stop refused, force={force}");
        assert_eq!(fake.calls.lock().unwrap().len(), 0);
        assert_eq!(events.len(), 0);
    }
}

#[test]
fn dispatch_stop_unresolved_nonzero() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(false, "process_still_alive"),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("human:x", true),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(1)), "unresolved stop exits nonzero");
    assert_eq!(events.len(), 1);
    let JsonValue::Object(fields) = wefton_foundation::redact::redacted_event_value(&events[0])
    else {
        panic!("expected stop event object");
    };
    assert!(
        fields.get("stopped") == Some(&JsonValue::Bool(false)),
        "stop status preserved"
    );
    assert!(
        fields.get("reason") == Some(&JsonValue::String("process_still_alive".into())),
        "stop reason preserved"
    );
    assert!(
        fields.get("note") == Some(&JsonValue::String("password=***".into())),
        "stop output is redacted"
    );
}

#[test]
fn dispatch_stop_no_running_session() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: stop_result(false, "no_running_session"),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("human:x", true),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(0)), "absent session exits zero");
    assert_eq!(events.len(), 1);
}

#[test]
fn dispatch_stop_nonboolean_stopped() {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("stopped".to_string(), JsonValue::String("true".into()));
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: JsonValue::Object(fields),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("human:x", true),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(1)), "nonboolean stopped exits nonzero");
    assert_eq!(events.len(), 1);
}

#[test]
fn dispatch_stop_missing_stopped() {
    let fake = StopFake {
        calls: Default::default(),
        ask_calls: Default::default(),
        fail: false,
        stop_result: JsonValue::Object(std::collections::BTreeMap::new()),
    };
    let mut events = Vec::new();
    let result = wefton_sessions::session_command::dispatch_session_command(
        &stop_options("human:x", true),
        &fake,
        &mut |event| events.push(event),
    );
    assert!(matches!(result, Ok(1)), "missing stopped exits nonzero");
    assert_eq!(events.len(), 1);
}

struct FakeStatusExclusion;

impl wefton_execution_ports::process::StatusExclusionPort for FakeStatusExclusion {
    fn exclude_from_status(
        &self,
        _repo: &std::path::Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome {
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    }
}

struct TestRunnerHost;
impl wefton_execution_ports::runner_host::RunnerHostPort for TestRunnerHost {
    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<
        wefton_execution_ports::process::ProcessSpawnRequest,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unused test host")
    }
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError> {
        panic!("unused test host")
    }
    fn process_start_identity(
        &self,
        _: u32,
        _: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> {
        panic!("unused test host")
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<std::time::SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: std::time::Duration,
    ) -> Result<
        wefton_execution_ports::runner_host::RunnerTerminationOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unused test host")
    }
}

struct RefusingRuntimeProbeInput;

impl wefton_execution_ports::transport::RuntimeProbeInputPort for RefusingRuntimeProbeInput {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::RuntimeProbeContextInput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "service dependency unavailable".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
}

struct FakeGitRun;
impl wefton_execution_ports::process::GitRunPort for FakeGitRun {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused Git runner".to_owned(),
            details: Default::default(),
        })
    }
}
