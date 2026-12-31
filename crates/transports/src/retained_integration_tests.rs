#![allow(dead_code)]
extern crate self as wefton_transports;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::usage_records::RuntimeProbeContextInput;
use wefton_contracts::{platform_records as pr, platform_tree_records as tree};
use wefton_execution_ports::process::{self, ProcessPort};
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_transports::session_rpc::{
    NativeRpcAdmissionInputs, NativeRpcProtocolProfile, NativeRpcSessionConfig, ThreadSandbox,
    open_fixture_transport,
};
use wefton_transports::xport_native_rpc::default_native_methods;

const BINARY: &str = "b77a030616b3a774238eae28ea5821e326320d7830303bcc9cdca040ff083911";
const SCHEMA: &str = "fake-test-schema";
const FAKE_CODEX: &str = r###"#!/usr/bin/env python3
import json, sys

def send(message):
    print(json.dumps(message, separators=(",", ":")), flush=True)

for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    if "id" not in frame:
        continue
    ident = frame["id"]
    if method == "initialize":
        result = {"codexHome":"/fixture", "platformFamily":"unix", "platformOs":"linux", "userAgent":"fake-codex"}
    elif method in ("thread/start", "thread/resume"):
        result = {"thread":{"id":"runtime-thread"}}
    elif method == "turn/start":
        send({"jsonrpc":"2.0", "method":"turn/started", "params":{"threadId":"runtime-thread", "turn":{"id":"runtime-turn", "status":"inProgress", "items":[]}}})
        send({"jsonrpc":"2.0", "method":"item/agentMessage/delta", "params":{"threadId":"runtime-thread", "turnId":"runtime-turn", "itemId":"item", "delta":"hello"}})
        send({"jsonrpc":"2.0", "method":"turn/completed", "params":{"threadId":"runtime-thread", "turn":{"id":"runtime-turn", "status":"completed", "items":[]}}})
        result = {"turn":{"id":"runtime-turn"}}
    else:
        result = {}
    send({"jsonrpc":"2.0", "id":ident, "result":result})
"###;

struct FakeClock;
#[rustfmt::skip]
impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> SystemTime { SystemTime::UNIX_EPOCH + Duration::from_secs(10) }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> { Err(unavailable()) }
}

struct OwnedTemp(std::path::PathBuf);
impl OwnedTemp {
    fn new() -> Self {
        for sequence in 0..1000 {
            let path = std::env::temp_dir().join(format!(
                "wefton-fake-codex-{}-{sequence}",
                std::process::id()
            ));
            if std::fs::create_dir(&path).is_ok() {
                return Self(path);
            }
        }
        panic!("cannot create fake executable directory")
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for OwnedTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct FakeProcess {
    directory: std::path::PathBuf,
    child: Mutex<Option<Child>>,
    closes: AtomicUsize,
}
impl Drop for FakeProcess {
    fn drop(&mut self) {
        if let Some(child) = self.child.get_mut().unwrap().as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
#[rustfmt::skip]
fn unavailable() -> WeftonError { WeftonError { code: ErrorCode::Unsupported, message: "unused".into(), details: BTreeMap::new() } }
#[rustfmt::skip]
pub(crate) fn identity() -> tree::ProcessTreeIdentity {
    tree::ProcessTreeIdentity {
        interface_revision: pr::interface_revision(), schema_version: pr::schema_version(), request_id: "fixture".into(),
        scope: pr::PlatformScope { os: "fixture".into(), user_identity: "fixture".into(), data_dir_identity: "fixture".into(), project_id: None },
        reason_code: "fixture".into(), tree_id: "fixture-tree".into(), work_identity_ref: "work".into(), owner_epoch: 1,
        boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "supervision".into(),
        supervision_mechanism: tree::SupervisionMechanism::ProcessGroup, assignment_status: tree::AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "backend".into(),
        launch_version_ref: "version".into(), created_at: SystemTime::UNIX_EPOCH, last_verified_at: SystemTime::UNIX_EPOCH,
    }
}
#[rustfmt::skip]
impl ProcessPort for FakeProcess {
    fn spawn(&self, _: &process::ProcessSpawnRequest) -> Result<process::ChildHandle, WeftonError> {
        let path = self.directory.join("fake-codex");
        let mut child = Command::new(path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|_| unavailable())?;
        let stdin = child.stdin.take().ok_or_else(unavailable)?;
        let stdout = child.stdout.take().ok_or_else(unavailable)?;
        let stderr = child.stderr.take().ok_or_else(unavailable)?;
        *self.child.lock().unwrap() = Some(child);
        Ok(process::ChildHandle { tree: identity(), stdin: Box::new(stdin), stdout: Box::new(stdout), stderr: Box::new(stderr) })
    }
    fn wait_exit(&self, _: &tree::ProcessTreeIdentity, _: &pr::PlatformDeadline) -> Result<Option<process::ChildExit>, WeftonError> {
        std::thread::sleep(Duration::from_millis(1));
        let mut child = self.child.lock().unwrap();
        let status = child.as_mut().ok_or_else(unavailable)?.try_wait().map_err(|_| unavailable())?;
        Ok(status.map(|exit| process::ChildExit { exit_code: exit.code(), signal: None }))
    }
    fn spawn_detached(&self, _: &process::ProcessSpawnRequest) -> Result<tree::ProcessTreeIdentity, WeftonError> { Err(unavailable()) }
    fn check_fresh_identity(&self, _: &tree::TreeLivenessRequest) -> Result<tree::TreeLivenessResult, WeftonError> { Err(unavailable()) }
    fn sample_activity(&self, _: &tree::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { Err(unavailable()) }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> { Ok(false) }
    fn close_tree(&self, request: &tree::TreeCloseRequest) -> Result<tree::TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.child.lock().unwrap();
        let child = guard.as_mut().ok_or_else(unavailable)?;
        if child.try_wait().map_err(|_| unavailable())?.is_none() { child.kill().map_err(|_| unavailable())?; }
        child.wait().map_err(|_| unavailable())?;
        Ok(tree::TreeCloseResult { interface_revision: pr::interface_revision(), schema_version: pr::schema_version(), request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "closed".into(), status: tree::TreeCloseStatus::VerifiedDead, tree_id: request.tree.tree_id.clone(), verified_scopes: Vec::new(), unconfirmed_scopes: Vec::new(), exit_code: None, signal: None, pending_operation_id: None })
    }
}

#[rustfmt::skip]
fn fixture() -> (wefton_transports::session_rpc::NativeRpcTransport, Arc<FakeProcess>, RuntimeOpenRequest, OwnedTemp) {
    let context = RuntimeProbeContextInput { runtime: "openai.codex".into(), version_hash: BINARY.into(), manifest_revision: "revision".into(), mode: "mode".into(), protocol_version: None, os: "fixture".into(), arch: "fixture".into(), isolation_profile: "fixture".into(), auth_principal: "fixture".into(), model: None, effort: None };
    let profile = NativeRpcProtocolProfile { runtime_id: "openai.codex".into(), candidate_id: "fixture".into(), protocol_id: "openai.codex.app-server.v2".into(), runtime_version: "fixture-version".into(), binary_hash: BINARY.into(), schema_hash: SCHEMA.into(), manifest_revision: "revision".into(), evidence_context: wefton_transports::session_rpc::NativeRpcEvidenceContext::Full(context.clone()), evidence_ref: "evidence".into(), evidence_expires_at: SystemTime::UNIX_EPOCH + Duration::from_secs(20), required_capabilities: Vec::new() };
    let mut methods = default_native_methods(); methods.initialized = Some("initialized".into()); methods.interrupt = Some("turn/interrupt".into());
    let config = NativeRpcSessionConfig { profile, command: "codex".into(), argv: vec!["app-server".into()], cwd: "/fixture".into(), env: BTreeMap::new(), methods, model: None, sandbox: ThreadSandbox::ReadOnly, approval_policy: "never".into(), ephemeral: false, effort: None, instructions: None, thread_overrides: None, resume_session_id: None, admitted: crate::session_rpc::reviewed_codex_identity() };
    let admission = NativeRpcAdmissionInputs { now: SystemTime::UNIX_EPOCH + Duration::from_secs(10), caller_context: wefton_transports::session_rpc::NativeRpcEvidenceContext::Full(context), binary_hash: BINARY.into(), schema_hash: SCHEMA.into() };
    let directory = OwnedTemp::new();
    let path = directory.path().join("fake-codex");
    std::fs::write(&path, FAKE_CODEX).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let digest = Command::new("/usr/bin/sha256sum").arg(&path).output().unwrap();
    assert!(digest.status.success());
    assert_eq!(std::str::from_utf8(&digest.stdout).unwrap().split_whitespace().next(), Some(BINARY));
    let process = Arc::new(FakeProcess { directory: directory.path().to_path_buf(), child: Mutex::new(None), closes: AtomicUsize::new(0) });
    let transport = open_fixture_transport(process.clone(), BTreeMap::new(), Arc::new(wefton_foundation::redact::held_value_registry()), config, &admission, Arc::new(FakeClock)).unwrap_or_else(|e| panic!("constructor: {e:?}"));
    let request = RuntimeOpenRequest { account_login_ref: None, retained_backend: None, prepared_windows_muse: None, scope: wefton_execution_ports::transport::LaunchScope { project_id: "project".into(), agent_id: "agent".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Read }, runtime_id: "openai.codex".into(), mode: "mode".into(), plugin_version: "version".into(), model: None, effort: None, write_access: RuntimeWriteAccess::Read, cwd: "/fixture".into(), deadline: wefton_contracts::turn_contract::TurnDeadline { expires_at: Instant::now() + Duration::from_secs(60), cleanup_budget: Duration::from_secs(1) }, cancellation_ref: "cancel".into(), session_id: None, compact: false, };
    (transport, process, request, directory)
}

mod retained_binding {
    use super::*;
    use wefton_contracts::{
        platform_policy_records::*, platform_records::*, platform_tree_records::*,
    };
    use wefton_execution_ports::isolation_backend::{
        BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackend,
    };
    #[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }

    #[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }

    #[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }

    #[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

    #[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }

    #[rustfmt::skip]
fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "read-write".to_string(), approved_root_identities, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

    #[rustfmt::skip]
fn spawn_request(approved_root_identities: Vec<String>) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(approved_root_identities), profile_ref: "profile-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

    struct Backend {
        process: Arc<FakeProcess>,
        request: BackendSpawnRequest,
        tree: ProcessTreeIdentity,
        calls: Mutex<Vec<&'static str>>,
    }
    impl IsolationBackend for Backend {
        fn engine_command(
            &self,
            _: &[String],
            _: Duration,
        ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
            Err(unavailable())
        }
        fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
            Err(unavailable())
        }
        fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult {
            unreachable!()
        }
        fn network_apply(
            &self,
            _: &NetworkApplyRequest,
        ) -> Result<NetworkApplyResult, WeftonError> {
            Err(unavailable())
        }
        fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> {
            Err(unavailable())
        }
    }
    impl RetainedBackend for Backend {
        fn stop(
            &self,
            request: &BackendSpawnRequest,
            tree: &ProcessTreeIdentity,
        ) -> Result<(), WeftonError> {
            assert_eq!(request.work, self.request.work);
            assert_eq!(tree, &self.tree);
            self.calls.lock().unwrap().push("stop");
            let mut guard = self.process.child.lock().unwrap();
            let child = guard.as_mut().ok_or_else(unavailable)?;
            if child.try_wait().map_err(|_| unavailable())?.is_none() {
                child.kill().map_err(|_| unavailable())?;
            }
            Ok(())
        }
        fn take_stdio(
            &self,
            request: &BackendSpawnRequest,
            tree: &ProcessTreeIdentity,
            refs: &[String],
        ) -> Result<process::ChildHandle, WeftonError> {
            assert_eq!(request.work, self.request.work);
            assert_eq!(tree, &self.tree);
            assert_eq!(refs.len(), 3);
            self.calls.lock().unwrap().push("take");
            self.process.spawn(&process::ProcessSpawnRequest {
                command: "fixture".into(),
                argv: vec![],
                cwd: Default::default(),
                environment: Default::default(),
                controls: process::SpawnControls::none(),
                deadline: request.deadline.clone(),
            })
        }
        fn close(
            &self,
            request: &BackendSpawnRequest,
            tree: &ProcessTreeIdentity,
        ) -> Result<(), WeftonError> {
            assert_eq!(request.work, self.request.work);
            assert_eq!(tree, &self.tree);
            self.calls.lock().unwrap().push("close");
            self.process
                .child
                .lock()
                .unwrap()
                .as_mut()
                .ok_or_else(unavailable)?
                .wait()
                .map_err(|_| unavailable())?;
            Ok(())
        }
    }
    #[test]
    fn fake_codex_executable_uses_retained_backend_and_closes_in_order() {
        let (transport, process, mut open, _directory) = fixture();
        let mut request = spawn_request(vec!["/fixture".into()]);
        request.scope = identity().scope;
        request.work.scope = request.scope.clone();
        request.work.project_id = open.scope.project_id.clone();
        request.work.agent_id = open.scope.agent_id.clone();
        request.work.session_id = open.scope.session_id.clone();
        request.runtime_id = open.runtime_id.clone();
        open.plugin_version = "fixture-version".into();
        request.version.selected_version = open.plugin_version.clone();
        request.mode = open.mode.clone();
        request.cancel_ref = open.cancellation_ref.clone();
        request.policy.work_access = "ro".into();
        let tree = identity();
        let started = StartedTree {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            work: request.work.clone(),
            tree: tree.clone(),
            selected_version: request.version.clone(),
            effective_policy_revision: request.policy.policy_revision,
            stdio_refs: vec!["in".into(), "out".into(), "err".into()],
            spawn_control_ref: None,
            spawn_control_availability: SpawnControlAvailability::Unavailable,
            started_at: SystemTime::UNIX_EPOCH,
        };
        let backend = Arc::new(Backend {
            process: process.clone(),
            request: request.clone(),
            tree,
            calls: Mutex::new(vec![]),
        });
        open.retained_backend = Some(
            wefton_execution_ports::transport::RetainedRuntimeBinding::new(
                backend.clone(),
                request,
                started,
            ),
        );
        let mut wrong = open.clone();
        wrong.scope.agent_id.push_str("-other");
        assert!(transport.open_runtime(&wrong).is_err());
        assert!(backend.calls.lock().unwrap().is_empty());
        assert_eq!(transport.open_runtime(&open).unwrap(), "runtime-thread");
        assert!(process.child.lock().unwrap().is_some());
        let turn = wefton_contracts::turn_contract::TurnRequest {
            effort: None,
            project_id: open.scope.project_id.clone(),
            agent_id: open.scope.agent_id.clone(),
            message_id: "message".into(),
            turn_id: "local-turn".into(),
            runtime_session_id: "runtime-thread".into(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
            text: "prompt".into(),
            prompt_member_ids: vec!["message".into()],
            timeouts: wefton_contracts::turn_contract::default_turn_timeouts(),
            deadline: open.deadline.clone(),
            cancellation_ref: "cancel".into(),
        };
        let outcome = transport.send_turn(&turn, &mut |_| {}).unwrap();
        assert_eq!(
            outcome.status,
            wefton_contracts::turn_contract::TurnStatus::Completed
        );
        assert_eq!(outcome.reply.as_deref(), Some("hello"));
        let close = wefton_contracts::turn_contract::CloseRequest {
            runtime_session_id: "runtime-thread".into(),
            mode: TreeCloseMode::Cancel,
            deadline: open.deadline.clone(),
        };
        let closed = transport.drain(&close);
        assert_eq!(
            closed.cleanup,
            wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
        );
        assert!(
            process
                .child
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_some()
        );
        assert_eq!(*backend.calls.lock().unwrap(), ["take", "stop", "close"]);
        drop(transport);
        drop(backend);
        drop(process);
    }

    fn login_case() -> (
        wefton_transports::session_rpc::NativeRpcTransport,
        Arc<FakeProcess>,
        RuntimeOpenRequest,
        BackendSpawnRequest,
        StartedTree,
        OwnedTemp,
        std::path::PathBuf,
    ) {
        let (transport, process, mut open, directory) = fixture();
        let mut request = spawn_request(vec!["/fixture".into()]);
        request.scope = identity().scope;
        request.work.scope = request.scope.clone();
        request.work.project_id = open.scope.project_id.clone();
        request.work.agent_id = open.scope.agent_id.clone();
        request.work.session_id = open.scope.session_id.clone();
        request.runtime_id = open.runtime_id.clone();
        open.plugin_version = "fixture-version".into();
        request.version.selected_version = open.plugin_version.clone();
        request.mode = open.mode.clone();
        request.cancel_ref = open.cancellation_ref.clone();
        request.policy.work_access = "ro".into();
        let tree = identity();
        let started = StartedTree {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            work: request.work.clone(),
            tree,
            selected_version: request.version.clone(),
            effective_policy_revision: request.policy.policy_revision,
            stdio_refs: vec!["in".into(), "out".into(), "err".into()],
            spawn_control_ref: None,
            spawn_control_availability: SpawnControlAvailability::Unavailable,
            started_at: SystemTime::UNIX_EPOCH,
        };
        let home = directory.path().to_path_buf();
        (transport, process, open, request, started, directory, home)
    }

    fn bind(
        backend: &Arc<Backend>,
        request: BackendSpawnRequest,
        started: StartedTree,
    ) -> wefton_execution_ports::transport::RetainedRuntimeBinding {
        wefton_execution_ports::transport::RetainedRuntimeBinding::new(
            backend.clone(),
            request,
            started,
        )
    }

    /// The retained open pins the selected account login. A binding and
    /// an open that name different logins never meet, and an unknown login
    /// refuses with the stable reason before any stdio is handed over.
    #[test]
    fn retained_open_pins_selected_login_and_refuses_unknown() {
        let (transport, process, open, request, started, _directory, home) = login_case();
        let login = home.to_string_lossy().into_owned();
        let tree = identity();
        let backend = Arc::new(Backend {
            process: process.clone(),
            request: request.clone(),
            tree,
            calls: Mutex::new(vec![]),
        });

        // Binding for one login, open for another: refused as a mismatch.
        let mut bound_other = request.clone();
        bound_other.account_login_ref = Some(login.clone());
        let mut open_none = open.clone();
        open_none.account_login_ref = None;
        open_none.retained_backend = Some(bind(&backend, bound_other, started.clone()));
        assert!(transport.open_runtime(&open_none).is_err());

        // Unknown selected login on both sides: stable unknown reason.
        let missing = home.join("does-not-exist");
        let mut bound_missing = request.clone();
        bound_missing.account_login_ref = Some(missing.to_string_lossy().into_owned());
        let mut open_missing = open.clone();
        open_missing.account_login_ref = Some(missing.to_string_lossy().into_owned());
        open_missing.retained_backend = Some(bind(&backend, bound_missing, started.clone()));
        let error = transport
            .open_runtime(&open_missing)
            .expect_err("unknown login must refuse");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::NotFound
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "runtime_account_login_unknown".into()
            ))
        );
        assert!(
            backend.calls.lock().unwrap().is_empty(),
            "refused before any retained stdio is taken"
        );

        // Matching selected login: the open succeeds.
        let mut bound_ok = request.clone();
        bound_ok.account_login_ref = Some(login.clone());
        let mut open_ok = open.clone();
        open_ok.account_login_ref = Some(login.clone());
        open_ok.retained_backend = Some(bind(&backend, bound_ok, started));
        assert_eq!(transport.open_runtime(&open_ok).unwrap(), "runtime-thread");
        drop(transport);
        drop(backend);
        drop(process);
    }

    /// `RetainedProcess::spawn` applies the spawn environment the same way
    /// the one-shot path does: the environment must carry the login overlay
    /// for the bound account, or the handover is refused.
    #[test]
    fn retained_spawn_refuses_environment_without_bound_login() {
        let (_transport, process, open, request, started, _directory, home) = login_case();
        let login = home.to_string_lossy().into_owned();
        let tree = identity();
        let backend = Arc::new(Backend {
            process: process.clone(),
            request: request.clone(),
            tree,
            calls: Mutex::new(vec![]),
        });
        let mut bound = request.clone();
        bound.account_login_ref = Some(login.clone());
        let mut open_ok = open;
        open_ok.account_login_ref = Some(login.clone());
        let binding = bind(&backend, bound, started);
        let retained = crate::retained_process::RetainedProcess::new(
            binding,
            process.clone(),
            &open_ok,
            "fixture-version",
        )
        .expect("matching login binds");
        let spawn_without_login = process::ProcessSpawnRequest {
            command: "codex".into(),
            argv: vec!["app-server".into()],
            cwd: Default::default(),
            environment: BTreeMap::new(),
            controls: process::SpawnControls::none(),
            deadline: request.deadline.clone(),
        };
        assert!(
            retained.spawn(&spawn_without_login).is_err(),
            "a spawn without the bound login overlay must be refused"
        );
        assert!(
            backend.calls.lock().unwrap().is_empty(),
            "refused before any retained stdio is taken"
        );
        drop(process);
    }
}
