//! ACCEPTANCE:
use super::*;

#[test]
fn stall_zero_legacy_direct_session_publishes_canonical_end() {
    use std::time::Duration;
    use wefton_contracts::proto_envelope::EnvelopeInput;
    use wefton_contracts::proto_vocab::MessageType;
    use wefton_feature_ports::messages::MessageService;
    use wefton_foundation::core_error::JsonValue;
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let state = &fixture.state_inputs().state;
    let sent = fixture
        .handles()
        .send(&EnvelopeInput {
            project_id: PROJECT.into(),
            from: SENDER.into(),
            to: TARGET.into(),
            message_type: MessageType::Info,
            body: [("text".into(), JsonValue::String("Legacy work".into()))].into(),
            task_id: None,
            response_required: Some(true),
            idempotency_key: "legacy-direct".into(),
            priority: None,
            context_policy: None,
            thread_id: None,
            correlation_id: None,
            message_id: None,
        })
        .unwrap();
    let id = sent.message_id;
    let output = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args: [
            "session",
            "run",
            "--project",
            PROJECT,
            "--actor",
            "agent:agent_2123456789abcdef0123456789abcdef",
            "--agent",
            TARGET,
            "--model",
            "invalid-model-for-legacy",
            "--once",
        ]
        .map(str::to_owned)
        .into(),
        env: [(
            "WEFTON_DATA_DIR".into(),
            fixture.data_dir().to_string_lossy().into_owned(),
        )]
        .into(),
        cwd: Default::default(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(20),
        cleanup: Duration::from_secs(3),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    assert_eq!(output.exit_code(), Some(1));
    let ledger = DispatchLedger::new(state.project_store(PROJECT).unwrap(), PROJECT);
    let end = ledger
        .end(&format!("legacy:{id}"))
        .unwrap()
        .unwrap_or_else(|| {
            panic!(
                "legacy direct session must publish canonical end: stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
    assert_eq!(end.evidence.reason, "authorization_refused");
    assert_eq!(end.message_id.as_deref(), Some(id.as_str()));
}

#[test]
fn stall_zero_explicit_legacy_run_publishes_canonical_end() {
    use wefton_contracts::proto_envelope::EnvelopeInput;
    use wefton_contracts::proto_vocab::MessageType;
    use wefton_feature_ports::messages::MessageService;
    use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    const RUN: &str = "run_0123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let sent = fixture
        .handles()
        .send(&EnvelopeInput {
            project_id: PROJECT.into(),
            from: SENDER.into(),
            to: TARGET.into(),
            message_type: MessageType::Info,
            body: [("text".into(), JsonValue::String("Legacy work".into()))].into(),
            task_id: None,
            response_required: Some(true),
            idempotency_key: "legacy-pinned".into(),
            priority: None,
            context_policy: None,
            thread_id: None,
            correlation_id: None,
            message_id: None,
        })
        .unwrap();
    let state = &fixture.state_inputs().state;
    let store = state.project_store(PROJECT).unwrap();
    let field = |v: &str| JsonValue::String(v.into());
    store
        .insert(
            "runs",
            &InsertRecord {
                id: RUN.into(),
                fields: [
                    ("runId".into(), field(RUN)),
                    ("projectId".into(), field(PROJECT)),
                    ("agentId".into(), field(TARGET)),
                    ("status".into(), field("queued")),
                    ("requestMessageId".into(), field(&sent.message_id)),
                ]
                .into(),
            },
        )
        .unwrap();
    let request = SessionHostRequest {
        agent: TARGET.into(),
        project: None,
        write: false,
        actor: Some(format!("agent:{TARGET}")),
        model: Some("invalid-model-for-legacy".into()),
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: None,
        run_id: Some(RUN.into()),
        data_dir: None,
    };
    let outcome = fixture.handles().run_host(&request);
    assert!(outcome.is_err());
    let ledger = DispatchLedger::new(store, PROJECT);
    let end = ledger
        .end(&format!("legacy:{}", sent.message_id))
        .unwrap()
        .expect("pinned legacy run must publish canonical end");
    assert_eq!(end.message_id.as_deref(), Some(sent.message_id.as_str()));
    assert_eq!(end.run_id.as_deref(), Some(RUN));
}

#[test]
fn stall_zero_explicit_run_resolves_project_name() {
    use wefton_contracts::proto_envelope::EnvelopeInput;
    use wefton_contracts::proto_vocab::MessageType;
    use wefton_feature_ports::messages::MessageService;
    use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    const RUN: &str = "run_0123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let sent = fixture
        .handles()
        .send(&EnvelopeInput {
            project_id: PROJECT.into(),
            from: SENDER.into(),
            to: TARGET.into(),
            message_type: MessageType::Info,
            body: [("text".into(), JsonValue::String("Legacy work".into()))].into(),
            task_id: None,
            response_required: Some(true),
            idempotency_key: "legacy-pinned".into(),
            priority: None,
            context_policy: None,
            thread_id: None,
            correlation_id: None,
            message_id: None,
        })
        .unwrap();
    let state = &fixture.state_inputs().state;
    let store = state.project_store(PROJECT).unwrap();
    let field = |v: &str| JsonValue::String(v.into());
    store
        .insert(
            "runs",
            &InsertRecord {
                id: RUN.into(),
                fields: [
                    ("runId".into(), field(RUN)),
                    ("projectId".into(), field(PROJECT)),
                    ("agentId".into(), field(TARGET)),
                    ("status".into(), field("queued")),
                    ("requestMessageId".into(), field(&sent.message_id)),
                ]
                .into(),
            },
        )
        .unwrap();
    let request = SessionHostRequest {
        agent: TARGET.into(),
        project: Some(format!("harness-{PROJECT}")),
        write: false,
        actor: Some(format!("agent:{TARGET}")),
        model: Some("invalid-model-for-legacy".into()),
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: None,
        run_id: Some(RUN.into()),
        data_dir: None,
    };
    let outcome = fixture.handles().run_host(&request);
    assert!(outcome.is_err());
    let ledger = DispatchLedger::new(store, PROJECT);
    let end = ledger
        .end(&format!("legacy:{}", sent.message_id))
        .unwrap()
        .expect("pinned legacy run must publish canonical end");
    assert_eq!(end.message_id.as_deref(), Some(sent.message_id.as_str()));
    assert_eq!(end.run_id.as_deref(), Some(RUN));
}

#[test]
fn stall_zero_no_bound_message_never_launches_untracked_turn() {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    let fixture = crate::harness::Prod::new();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    let output = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args: [
            "session",
            "run",
            "--project",
            PROJECT,
            "--actor",
            "agent:agent_2123456789abcdef0123456789abcdef",
            "--agent",
            TARGET,
            "--once",
        ]
        .map(str::to_owned)
        .into(),
        env: [(
            "WEFTON_DATA_DIR".into(),
            fixture.data_dir().to_string_lossy().into_owned(),
        )]
        .into(),
        cwd: Default::default(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(20),
        cleanup: Duration::from_secs(3),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    assert_eq!(output.exit_code(), Some(1));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("session_message_unavailable"), "{error}");
    assert!(error.contains("回合情境無法使用"), "{error}");
}
