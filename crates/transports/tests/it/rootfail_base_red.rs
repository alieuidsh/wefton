//! Probes that also compile against the base:
//! stable APIs only, so the base run shows each point red. (The
//! harnesses below repeat the table file's on purpose: sharing them
//! would pull the new APIs in and the base run would not compile.)
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
};
use wefton_contracts::turn_contract::{TurnDeadline, TurnRequest, default_turn_timeouts};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::{JsonValue as J, WeftonError};
use wefton_transports::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};

use crate::u_c5_transports_g_structured_cli_common::{
    ProcessActivitySample, TreeLivenessRequest, TreeLivenessResult, tree_identity, unused,
};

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

fn run_oneshot(
    stdout: &str,
    stderr: &str,
    exit: i32,
) -> wefton_contracts::turn_contract::TurnResult {
    let port: Arc<dyn ProcessPort> = Arc::new(Script {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit,
    });
    let manifest = J::Object(BTreeMap::from([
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
    ]));
    let options = OneShotSessionOptions {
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
    };
    let transport = open_one_shot_transport(port, Default::default(), manifest, options).unwrap();
    let turn = TurnRequest {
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
            expires_at: std::time::Instant::now() + Duration::from_secs(5),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "c".into(),
    };
    transport.send_turn(&turn, &mut |_| {}).unwrap()
}

/// The typed reason carries no stderr tail any more.
#[test]
fn rootfail_red_oneshot_reason_has_no_tail() {
    let result = run_oneshot("", "bad stderr", 3);
    assert!(!result.ok);
    assert_eq!(result.reason.as_deref(), Some("ExitCode"));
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
    use wefton_foundation::redact::held_value_registry;
    use wefton_process::tree_supervision::native_tree_supervisor;
    use wefton_transports::acp_driver::{
        AcpSessionConfig, AcpTransport, ModelVia, open_acp_transport, steer_acceptance_window_ms,
    };

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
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
            argv: vec![
                "-u".into(),
                "-c".into(),
                include_str!("fixtures/acp/agent.py").into(),
                mode.into(),
            ],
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

    fn turn(id: &str) -> TurnRequest {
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

    /// A stop for tokens is a named failure that keeps its reply,
    /// never a completed answer.
    #[test]
    fn rootfail_red_acp_max_tokens_is_named_failure() {
        let _lock = lock();
        let (_graph, adapter, id) = adapter("stop_max_tokens");
        let result = adapter.send_turn(&turn(&id), &mut |_| {}).unwrap();
        assert!(!result.ok);
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.reason.as_deref(), Some("max_tokens"));
        assert_eq!(result.reply.as_deref(), Some("fixture reply"));
        drop(adapter);
    }

    /// A refusal is a named failure that keeps its reply.
    #[test]
    fn rootfail_red_acp_refusal_is_named_failure() {
        let _lock = lock();
        let (_graph, adapter, id) = adapter("stop_refusal");
        let result = adapter.send_turn(&turn(&id), &mut |_| {}).unwrap();
        assert!(!result.ok);
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.reason.as_deref(), Some("refusal"));
        assert_eq!(result.reply.as_deref(), Some("fixture reply"));
        drop(adapter);
    }
}
