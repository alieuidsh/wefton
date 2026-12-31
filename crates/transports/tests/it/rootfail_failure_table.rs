//! The kind of a failure comes from the vendor's
//! field, not from words. (vendor, what the vendor sends, class,
//! what happens), driven through the real entries with stand-ins.
//! A task text holding "usage limit reached", "401" and "blocked"
//! changes nothing.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
};
use wefton_contracts::turn_contract::{
    FailureClass, TurnDeadline, TurnRequest, TurnResult, default_turn_timeouts,
};
use wefton_contracts::vendor_fault::{VendorFault, VendorWords};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::{JsonValue as J, WeftonError};
use wefton_session_rules::runtime_failure::classify_fault;
use wefton_transports::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};

use crate::u_c5_transports_g_structured_cli_common::{
    ProcessActivitySample, TreeLivenessRequest, TreeLivenessResult, tree_identity, unused,
};

const POISON_TASK: &str = "Handle usage limit reached, 401 and blocked items";

struct Script {
    stdout: String,
    stderr: String,
    exit: i32,
}

impl ProcessPort for Script {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Ok(ChildHandle {
            tree: tree_identity(),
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
        Err(unused())
    }
    fn check_fresh_identity(
        &self,
        _: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused())
    }
    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused())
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

fn manifest() -> J {
    J::Object(BTreeMap::from([
        ("driver".into(), J::String("structured-cli".into())),
        ("executable".into(), J::String("fixture".into())),
        ("args".into(), J::Array(vec![J::String("{prompt}".into())])),
        (
            "output".into(),
            J::Object(BTreeMap::from([(
                "format".into(),
                J::String("events".into()),
            )])),
        ),
    ]))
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

fn turn(text: &str) -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "p".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        turn_id: "t".into(),
        runtime_session_id: "s".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: text.into(),
        prompt_member_ids: vec!["m".into()],
        timeouts: default_turn_timeouts(),
        deadline: TurnDeadline {
            expires_at: std::time::Instant::now() + Duration::from_secs(5),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "c".into(),
    }
}

fn run_oneshot(stdout: &str, stderr: &str, exit: i32, text: &str) -> TurnResult {
    run_oneshot_as(manifest(), stdout, stderr, exit, text)
}

fn run_oneshot_as(manifest: J, stdout: &str, stderr: &str, exit: i32, text: &str) -> TurnResult {
    let port: Arc<dyn ProcessPort> = Arc::new(Script {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit,
    });
    let transport = open_one_shot_transport(port, Default::default(), manifest, options())
        .expect("fixture transport opens");
    transport
        .send_turn(&turn(text), &mut |_| {})
        .expect("fixture turn answers")
}

fn classified(result: &TurnResult) -> FailureClass {
    classify_fault(&VendorFault::from_turn(result)).class
}

#[test]
fn rootfail_oneshot_unrecognized_channel_has_no_class() {
    let result = run_oneshot("", "Error: Not signed in.\n", 1, "hello");
    assert_eq!(classified(&result), FailureClass::Unknown);
}
#[test]
fn rootfail_pi_oneshot_stdout_only_sign_in_diagnostic() {
    let mut manifest = manifest();
    let J::Object(fields) = &mut manifest else {
        unreachable!()
    };
    fields.insert("executable".into(), J::String("pi".into()));
    let fixture = include_str!("fixtures/rt20/no-api-key.txt");
    let result = run_oneshot_as(manifest.clone(), fixture, "", 1, "hello");
    assert_eq!(classified(&result), FailureClass::AuthFailed);
    assert!(result.reply.is_none());
    assert!(
        result
            .failure_detail
            .unwrap()
            .starts_with("No API key found for the selected model.")
    );
    let quoted = run_oneshot_as(manifest, &format!("Task said: {fixture}"), "", 1, "hello");
    assert_eq!(classified(&quoted), FailureClass::Unknown);
}

/// The poison task changes nothing: with a typed kind the kind wins
/// over the task's quoted words, and without one the quote is masked
/// out of the word channel. The answer is masked the same way.
#[test]
fn rootfail_oneshot_poison_task_changes_nothing() {
    // Word path: the task echo is masked, so no hold and no sign-in
    // notice follow from the task.
    let echo = "cannot do: handle usage limit reached, 401 and blocked items\n";
    let words = run_oneshot("", echo, 1, POISON_TASK);
    assert_eq!(words.failure_class, None);
    assert_eq!(words.reason.as_deref(), Some("ExitCode"));
    let detail = words.failure_detail.as_deref().unwrap();
    for poison in ["usage limit reached", "401", "blocked"] {
        assert!(
            !detail.to_ascii_lowercase().contains(poison),
            "quote masked: {detail}"
        );
    }
    assert_eq!(classified(&words), FailureClass::Unknown);
    // And the vendor's own words still classify when they are not a
    // task quote: the word channel is narrowed, not dead.
    let vendor = run_oneshot("", echo, 1, "hello");
    assert_eq!(classified(&vendor), FailureClass::Unknown);
    // A task echo of the sign-in words cannot sign the vendor out:
    // masking takes the whole quoted task out of the word channel.
    let task = "am I not signed in, not authenticated?";
    let auth = run_oneshot("", &format!("cannot do: {task}\n"), 1, task);
    assert_eq!(classified(&auth), FailureClass::Unknown);
}

/// Masking takes out everything standing in the answer too: words made
/// here never carry the agent's text.
#[test]
fn rootfail_oneshot_answer_masked_from_words() {
    let words = VendorWords::from_vendor_channel(
        "usage limit reached while writing the report",
        &["writing the report"],
    )
    .expect("words");
    assert_eq!(words.masked_text(), "usage limit reached while ***");
}

#[cfg(feature = "test-runtime")]
mod acp {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use wefton_contracts::turn_contract::{
        TurnDeadline, TurnRequest, TurnStatus, default_turn_timeouts,
    };
    use wefton_execution_ports::process::ProcessPort;
    use wefton_execution_ports::transport::{
        LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
    };
    use wefton_feature_ports::compose::{ServiceGraph, service_graph, service_handles};
    use wefton_feature_ports::policy::PolicyService;
    use wefton_foundation::core_error::JsonValue;
    use wefton_foundation::redact::held_value_registry;
    use wefton_process::tree_supervision::native_tree_supervisor;
    use wefton_transports::acp_driver::{
        AcpSessionConfig, AcpTransport, ModelVia, open_acp_transport, steer_acceptance_window_ms,
    };

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn agent_args(mode: &str) -> Vec<String> {
        vec![
            "-u".into(),
            "-c".into(),
            include_str!("fixtures/acp/agent.py").into(),
            mode.into(),
        ]
    }

    fn bound(millis: u64) -> TurnDeadline {
        TurnDeadline {
            expires_at: Instant::now() + Duration::from_millis(millis),
            cleanup_budget: Duration::from_secs(3),
        }
    }

    fn adapter(mode: &str) -> (ServiceGraph, AcpTransport, String) {
        let graph = service_graph(1).expect("service graph builds");
        let policy: Arc<dyn PolicyService> = Arc::new(service_handles(&graph));
        let process = Arc::new(native_tree_supervisor(false))
            .with_launch_cancellation(
                "cancel-test",
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .expect("production process accepts a cancellation binding");
        let config = AcpSessionConfig {
            command: "/usr/bin/python3".into(),
            argv: agent_args(mode),
            cwd: std::env::temp_dir(),
            env_from: BTreeMap::new(),
            env_literals: BTreeMap::new(),
            model: None,
            model_via: ModelVia::SetModel,
            write: false,
            permission_mode: None,
            resume_session_id: None,
            steer_via: None,
            steer_acceptance_ms: steer_acceptance_window_ms(),
            read_roots: Vec::new(),
            allow_all_permissions: false,
            mcp_servers: Vec::new(),
            usage_sources: Vec::new(),
            resume_supported: None,
        };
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
            runtime_id: "acp".into(),
            mode: "default".into(),
            plugin_version: "1".into(),
            model: None,
            effort: None,
            write_access: RuntimeWriteAccess::Read,
            cwd: std::env::temp_dir(),
            deadline: bound(5000),
            cancellation_ref: "cancel-test".into(),
            session_id: None,
            compact: false,
        };
        let id = adapter.open_runtime(&request).unwrap();
        (graph, adapter, id)
    }

    fn turn(id: &str, text: &str) -> TurnRequest {
        TurnRequest {
            effort: None,
            project_id: "project".into(),
            agent_id: "agent".into(),
            message_id: "fixture-message".into(),
            turn_id: "fixture-turn".into(),
            runtime_session_id: id.into(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
            text: text.into(),
            prompt_member_ids: vec!["fixture-message".into()],
            timeouts: default_turn_timeouts(),
            deadline: bound(5000),
            cancellation_ref: "cancel-test".into(),
        }
    }

    fn string(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    /// Only `end_turn` is a finished answer: a stop for tokens, turn
    /// requests or a refusal ends the turn with the stop's name and
    /// keeps what was said, never as completed work.
    #[test]
    fn rootfail_acp_stop_is_named_and_keeps_reply() {
        let _lock = lock();
        for stop in ["max_tokens", "max_turn_requests", "refusal"] {
            let (_graph, adapter, id) = adapter(&format!("stop_{stop}"));
            let result = adapter
                .send_turn(&turn(&id, "fixture"), &mut |_| {})
                .unwrap();
            assert!(!result.ok, "{stop}");
            assert_eq!(result.status, TurnStatus::Failed, "{stop}");
            assert_eq!(result.reason.as_deref(), Some(stop), "{stop}");
            assert_eq!(result.reply.as_deref(), Some("fixture reply"), "{stop}");
            assert_eq!(result.failure_class, None, "{stop}");
            drop(adapter);
        }
        // An unknown stop reason is not finished work either.
        let (_graph, unknown, id) = adapter("stop_frobnicate");
        let result = unknown
            .send_turn(&turn(&id, "fixture"), &mut |_| {})
            .unwrap();
        assert!(!result.ok);
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.reason.as_deref(), Some("frobnicate"));
        assert_eq!(result.reply.as_deref(), Some("fixture reply"));
        drop(unknown);
        // A missing, empty or non-string stop is an unknown ending,
        // never a completion; the reply is kept either way.
        for (mode, want) in [
            ("stop_missing", "unknown_stop"),
            ("stop_", "unknown_stop"),
            ("stop_number", "unknown_stop"),
        ] {
            let (_graph, adapter, id) = adapter(mode);
            let result = adapter
                .send_turn(&turn(&id, "fixture"), &mut |_| {})
                .unwrap();
            assert!(!result.ok, "{mode}");
            assert_eq!(result.status, TurnStatus::Failed, "{mode}");
            assert_eq!(result.reason.as_deref(), Some(want), "{mode}");
            assert_eq!(result.reply.as_deref(), Some("fixture reply"), "{mode}");
            drop(adapter);
        }
        // The task's poison words cannot leak into the stop's name.
        let (_graph, poisoned, id) = adapter("stop_max_tokens");
        let result = poisoned
            .send_turn(&turn(&id, super::POISON_TASK), &mut |_| {})
            .unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.reason.as_deref(), Some("max_tokens"));
        drop(poisoned);
        // And a normal end still completes.
        let (_graph, normal, id) = adapter("normal");
        let result = normal
            .send_turn(&turn(&id, "fixture"), &mut |_| {})
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.status, TurnStatus::Completed);
        drop(normal);
    }

    /// A JSON-RPC error keeps code, message and data.code in the one
    /// record, with the typed kind the code decides, and the masked
    /// words under the one key the classifier reads.
    #[test]
    fn rootfail_acp_prompt_error_keeps_one_record() {
        let _lock = lock();
        let (_graph, adapter, id) = adapter("prompt_error");
        let error = adapter
            .send_turn(&turn(&id, "fixture"), &mut |_| {})
            .unwrap_err();
        assert_eq!(error.details.get("reason"), Some(&string("json_rpc_error")));
        assert_eq!(
            error.details.get("message"),
            Some(&string("temporarily throttled"))
        );
        assert_eq!(
            error.details.get("data_code"),
            Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::from_i64(429)
            ))
        );
        assert_eq!(
            error.details.get("failure_class"),
            Some(&string("rate_limited"))
        );
        assert_eq!(
            error
                .details
                .get(wefton_contracts::vendor_fault::VENDOR_WORDS_DETAIL_KEY),
            Some(&string("temporarily throttled"))
        );
        drop(adapter);
    }
}
