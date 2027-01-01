use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_contracts::turn_contract::{
    TurnDeadline, TurnRequest, TurnResult, TurnStatus, default_turn_timeouts,
};
use wefton_contracts::vendor_fault::VendorFault;
use wefton_execution_ports::process::{
    ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest, SpawnControls,
};
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_session_rules::runtime_failure::{FailureClass, classify_fault};
use wefton_transports::captured_child::{CaptureOutcome, CaptureResult};
use wefton_transports::session_oneshot::{
    OneShotResume, OneShotSessionOptions, manifest_transport, map_one_shot_launch,
    open_one_shot_transport,
};
use wefton_transports::structured_cli::{ParseMode, classify_structured};
use wefton_transports::xai_grok;

const ASSET: &str = include_str!("../../../../assets/runtimes/runtime_records.json");

fn catalog_row() -> serde_json::Value {
    let asset: serde_json::Value = serde_json::from_str(ASSET).unwrap();
    asset
        .get("profiles")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row.get("runtime_id").and_then(|id| id.as_str()) == Some(xai_grok::RUNTIME_ID))
        .unwrap()
        .clone()
}

fn argv_template(row: &serde_json::Value) -> Vec<String> {
    row.get("argv_template")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap().to_string())
        .collect()
}

fn options() -> OneShotSessionOptions {
    OneShotSessionOptions {
        cwd: "/tmp".into(),
        model: None,
        effort: None,
        options: BTreeMap::new(),
        placeholders: BTreeMap::new(),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}

fn request() -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command: String::new(),
        argv: vec![],
        cwd: "/".into(),
        environment: BTreeMap::new(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

fn event_map() -> wefton_transports::structured_cli::EventMap {
    let JsonValue::Object(fields) = manifest_transport("xai.grok").unwrap() else {
        panic!("grok manifest is an object");
    };
    wefton_transports::structured_cli::normalize_event_map(&fields["output"]).unwrap()
}

fn capture(stdout: &str, exit_code: Option<i32>) -> CaptureResult {
    CaptureResult {
        outcome: CaptureOutcome::Exited,
        exit_code,
        os_error_code: None,
        stdout: stdout.to_string(),
        stderr_tail: String::new(),
        duration_ms: 1,
        result_grace_expired: false,
        cleanup: wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead,
    }
}

#[test]
fn rt22_unknown_runtime_has_no_one_shot_manifest() {
    let error = manifest_transport("unknown.runtime").unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("unknown.runtime"));
}

#[test]
fn rt22_argv_from_row() {
    let row = catalog_row();
    let template = argv_template(&row);
    assert_eq!(
        template,
        vec![
            "-p",
            "{prompt}",
            "--output-format",
            "streaming-json",
            "--always-approve"
        ]
    );

    let help = include_str!("fixtures/rt22/help.txt");
    for flag in [
        "-p, --single",
        "--output-format",
        "streaming-json",
        "--always-approve",
        "-m, --model",
        "--reasoning-effort",
        "-r, --resume",
    ] {
        assert!(help.contains(flag), "help text names no {flag}");
    }
    let manifest = manifest_transport("xai.grok").unwrap();
    let mut opts = options();
    opts.model = Some("test-model".into());
    opts.effort = Some("low".into());
    opts.resume = Some(OneShotResume {
        runtime_session_id: "session-1".into(),
        send_instructions: false,
    });
    let launch = map_one_shot_launch(&manifest, &opts, "hello", request()).unwrap();
    assert_eq!(launch.request.command, "grok");
    assert_eq!(
        launch.request.argv,
        vec![
            "-m",
            "test-model",
            "--effort",
            "low",
            "-p",
            "hello",
            "--output-format",
            "streaming-json",
            "--always-approve",
            "-r",
            "session-1"
        ]
    );
    assert!(launch.input.is_none());
}

#[test]
fn rt22_parses_fixture_stream() {
    let stdout = include_str!("fixtures/rt22/stream_success.jsonl");
    let result = classify_structured(
        &capture(stdout, Some(0)),
        ParseMode::Events,
        None,
        None,
        Some(&event_map()),
    );
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("Hello, world!"));
    assert_eq!(result.session_id.as_deref(), Some("sess-1"));
    assert_eq!(result.exit_code, Some(0));
}

#[test]
fn rt22_not_logged_in_maps_to_auth_error() {
    let stdout = include_str!("fixtures/rt22/not_logged_in.jsonl");
    let result = classify_structured(
        &capture(stdout, Some(1)),
        ParseMode::Events,
        None,
        None,
        Some(&event_map()),
    );
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.exit_code, Some(1));
    let message = result
        .events
        .iter()
        .find_map(|event| match event {
            wefton_foundation::core_error::JsonValue::Object(fields) => {
                fields.get("message").and_then(|message| match message {
                    wefton_foundation::core_error::JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .unwrap();
    assert!(
        message.contains("Not signed in"),
        "the failing event keeps the probe text"
    );
    assert_eq!(
        xai_grok::remap_grok_result(result).typed_class,
        Some(FailureClass::AuthFailed)
    );
}

struct ScriptChild {
    stdout: String,
    stderr: String,
    exit: i32,
    spawns: AtomicUsize,
}
fn unused_child() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "the fake process port does not run children".into(),
        details: Default::default(),
    }
}
fn script_tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: 0,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    }
}
impl ProcessPort for ScriptChild {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Ok(ChildHandle {
            tree: script_tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(self.stdout.clone())),
            stderr: Box::new(std::io::Cursor::new(self.stderr.clone())),
        })
    }
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(self.exit),
            signal: None,
        }))
    }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused_child())
    }
    fn check_fresh_identity(
        &self,
        _: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused_child())
    }
    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused_child())
    }
    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(TreeCloseResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: r.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(self.exit),
            signal: None,
            pending_operation_id: None,
        })
    }
}
fn turn_request() -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "p".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        turn_id: "t".into(),
        runtime_session_id: "s".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "hello".into(),
        prompt_member_ids: vec!["m".into()],
        timeouts: default_turn_timeouts(),
        deadline: TurnDeadline {
            expires_at: std::time::Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "c".into(),
    }
}
fn run_turn(manifest: JsonValue, stdout: &str, stderr: &str, exit: i32) -> TurnResult {
    let port = Arc::new(ScriptChild {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit,
        spawns: AtomicUsize::new(0),
    });
    let transport =
        open_one_shot_transport(port.clone(), Default::default(), manifest, options()).unwrap();
    let result = transport.send_turn(&turn_request(), &mut |_| {}).unwrap();
    assert_eq!(port.spawns.load(Ordering::SeqCst), 1);
    result
}

#[test]
fn rt22_json_map_branch_regression() {
    let events = run_turn(
        manifest_transport("xai.grok").unwrap(),
        include_str!("fixtures/rt22/stream_success.jsonl"),
        "",
        0,
    );
    assert!(events.ok);
    assert_eq!(events.reply.as_deref(), Some("Hello, world!"));
    let mut json_manifest = manifest_transport("xai.grok").unwrap();
    if let JsonValue::Object(fields) = &mut json_manifest {
        fields.insert(
            "output".into(),
            JsonValue::Object(BTreeMap::from([
                ("format".into(), JsonValue::String("json".into())),
                ("reply_field".into(), JsonValue::String("response".into())),
            ])),
        );
    } else {
        panic!("grok manifest is an object");
    }
    let json = run_turn(json_manifest, "{\"response\":\"hello world\"}\n", "", 0);
    assert!(json.ok);
    assert_eq!(json.reply.as_deref(), Some("hello world"));
}

#[test]
fn rt22_logged_out_turn_reports_auth_failure() {
    let refused = run_turn(
        manifest_transport("xai.grok").unwrap(),
        include_str!("fixtures/rt22/not_logged_in.jsonl"),
        "Error: Not signed in.\n",
        1,
    );
    assert!(!refused.ok);
    assert_eq!(refused.status, TurnStatus::Failed);
    assert_eq!(refused.exit_code, Some(1));
    assert_eq!(refused.failure_class, Some(FailureClass::AuthFailed));
    assert_eq!(
        classify_fault(&VendorFault::from_turn(&refused)).class,
        FailureClass::AuthFailed
    );
    let other = run_turn(manifest_transport("xai.grok").unwrap(), "boom\n", "", 2);
    assert!(!other.ok);
    assert_eq!(other.exit_code, Some(2));
    let reason = other.reason.unwrap();
    assert!(reason.starts_with("ExitCode"), "{reason}");
}
