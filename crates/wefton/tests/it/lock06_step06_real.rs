#![cfg(any(target_os = "linux", windows))]

#[cfg(target_os = "linux")]
#[allow(dead_code, unused_imports)]
#[cfg(target_os = "linux")]
mod step06 {
    use crate::app_entry;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_contracts::platform_records::*;
    use wefton_contracts::platform_tree_records::*;
    use wefton_contracts::turn_contract as tc;
    use wefton_execution_ports::isolation_backend::{
        BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackend,
        RetainedBackendFactory,
    };
    use wefton_execution_ports::process::{ChildHandle, ProcessPort};
    use wefton_execution_ports::transport::{
        LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
    };
    use wefton_feature_ports::compose::ServiceHandles;
    use wefton_feature_ports::isolation::RetainedLaunchOwner;
    use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
    use wefton_state_ports::compose::StateInputs;
    use wefton_state_ports::store::InsertRecord;

    pub const PROJECT: &str = "project_11111111111111111111111111111111";
    pub const AGENT: &str = "agent_11111111111111111111111111111111";

    type Map = BTreeMap<String, JsonValue>;

    fn text(v: &str) -> JsonValue {
        JsonValue::String(v.into())
    }
    fn num(v: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(v))
    }
    fn unsupported(reason: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: "fixture".into(),
            details: [("reason".to_string(), text(reason))].into_iter().collect(),
        }
    }

    #[derive(Default)]
    pub struct Shared {
        pub opens: AtomicUsize,
        pub sends: AtomicUsize,
        pub events: Mutex<Vec<String>>,
    }
    static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
    pub fn shared() -> Arc<Shared> {
        SHARED.get_or_init(Default::default).clone()
    }
    impl Shared {
        fn event(&self, name: &str) {
            self.events.lock().unwrap().push(name.into());
        }
    }

    struct Transport(Arc<Shared>);
    impl TransportPort for Transport {
        fn runtime_id(&self) -> Option<&str> {
            Some("openai.codex")
        }
        fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            self.0.opens.fetch_add(1, Ordering::SeqCst);
            self.0.event("open");
            Ok("fixture-runtime-session".into())
        }
        fn resume_runtime(&self, id: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            Ok(id.into())
        }
        fn send_turn(
            &self,
            _: &tc::TurnRequest,
            _: &mut dyn FnMut(tc::TurnEvent),
        ) -> Result<tc::TurnResult, WeftonError> {
            Err(unsupported("unguarded_send_is_unused"))
        }
        fn send_turn_with_acceptance(
            &self,
            request: &tc::TurnRequest,
            on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
            on_event: &mut dyn FnMut(tc::TurnEvent),
        ) -> Result<tc::TurnResult, WeftonError> {
            self.0.sends.fetch_add(1, Ordering::SeqCst);
            self.0.event("send");
            on_accept("runtime-turn")?;
            on_event(tc::TurnEvent {
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                observed_at: UNIX_EPOCH,
                event: tc::TurnEventKind::Completed {
                    reply: "fixture reply".into(),
                },
            });
            Ok(tc::TurnResult {
                failure_class: None,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: true,
                status: tc::TurnStatus::Completed,
                reply: Some("fixture reply".into()),
                reason: None,
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                addressed_message_ids: vec![request.message_id.clone()],
                duration_ms: 1,
                exit_code: Some(0),
                os_error_code: None,
                cleanup: tc::CleanupStatus::VerifiedStopped,
                usage: None,
            })
        }
        fn steer(
            &self,
            _: &wefton_contracts::steer::SteerRequest,
        ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
            Err(unsupported("steer_is_unused"))
        }
        fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
            Err(unsupported("interrupt_is_unused"))
        }
        fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
            self.0.event("drain");
            tc::CloseResult {
                runtime_session_id: request.runtime_session_id.clone(),
                cleanup: tc::CleanupStatus::VerifiedStopped,
                reason: None,
            }
        }
    }

    fn tree(request: &BackendSpawnRequest) -> ProcessTreeIdentity {
        ProcessTreeIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: "test".into(),
            tree_id: "tree".into(),
            work_identity_ref: "w".into(),
            owner_epoch: request.work.owner_epoch,
            boot_identity: "boot".into(),
            root_pid: 42,
            root_start_identity: "start".into(),
            supervision_ref: "scope".into(),
            supervision_mechanism: SupervisionMechanism::ProcessGroup,
            assignment_status: AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: "proof".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "invocation".into(),
            launch_version_ref: "v".into(),
            created_at: UNIX_EPOCH,
            last_verified_at: UNIX_EPOCH,
        }
    }

    fn started(request: &BackendSpawnRequest) -> StartedTree {
        StartedTree {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: "fixture".into(),
            work: request.work.clone(),
            tree: tree(request),
            selected_version: request.version.clone(),
            effective_policy_revision: request.policy.policy_revision,
            stdio_refs: vec!["a".into(), "b".into(), "c".into()],
            spawn_control_ref: None,
            spawn_control_availability: SpawnControlAvailability::Unavailable,
            started_at: UNIX_EPOCH,
        }
    }

    struct Backend(Arc<Shared>);
    #[rustfmt::skip]
    impl IsolationBackend for Backend {
        fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unsupported("fixture")) }
        fn probe(&self, r: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Ok(BackendProbeResult { interface_revision: r.interface_revision.clone(), schema_version: r.schema_version, request_id: r.request_id.clone(), scope: r.scope.clone(), reason_code: r.reason_code.clone(), status: BackendProbeStatus::Supported, backend_id: "bubblewrap".into(), observed_integration: None, os_version: None, interactive_session: InteractiveSessionStatus::Absent, capabilities: Vec::new(), observed_at: UNIX_EPOCH, fix_keys: Vec::new() }) }
        fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult { self.0.event("spawn"); BackendLaunchResult::Started(Box::new(started(request))) }
        fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unsupported("fixture")) }
        fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unsupported("fixture")) }
    }
    impl RetainedBackend for Backend {
        fn stop(
            &self,
            _: &BackendSpawnRequest,
            _: &ProcessTreeIdentity,
        ) -> Result<(), WeftonError> {
            self.0.event("stop");
            Ok(())
        }
        fn take_stdio(
            &self,
            _: &BackendSpawnRequest,
            _: &ProcessTreeIdentity,
            _: &[String],
        ) -> Result<ChildHandle, WeftonError> {
            Err(unsupported("fixture"))
        }
        fn close(
            &self,
            _: &BackendSpawnRequest,
            _: &ProcessTreeIdentity,
        ) -> Result<(), WeftonError> {
            self.0.event("close");
            Ok(())
        }
    }
    struct Factory(Arc<Shared>);
    impl RetainedBackendFactory for Factory {
        fn bind(
            &self,
            _: &BackendSpawnRequest,
            _: Arc<dyn RetainedLaunchOwner>,
            _: Arc<dyn ProcessPort>,
        ) -> Result<Arc<dyn RetainedBackend>, WeftonError> {
            self.0.event("bind");
            Ok(Arc::new(Backend(self.0.clone())))
        }
    }

    #[rustfmt::skip]
    fn reviewed() -> wefton_transports::session_rpc::ReviewedCodexIdentity { wefton_transports::session_rpc::ReviewedCodexIdentity { binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183", ..wefton_transports::session_rpc::reviewed_codex_identity() } }

    #[rustfmt::skip]
    fn execution(services: &Arc<ServiceHandles>, context: &wefton_feature_ports::commands::GlobalContext, state: &StateInputs, runner: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>) -> Result<wefton_cli::compose::ExecutionFactoryOutput, WeftonError> {
        let (mut inputs, receipts) = app_entry::execution_inputs::create(services, context, state, runner)?;
        let shared = shared();
        inputs.backend = Arc::new(Backend(shared.clone()));
        inputs.retained_backend = Some(Arc::new(Factory(shared.clone())));
        inputs.transports = vec![Arc::new(Transport(shared))];
        inputs.runtime_probe_inputs = Arc::new(app_entry::scoped_probe_inputs::ScopedReader::new(state.state.clone(), inputs.clock.clone(), vec![(&reviewed()).into()]));
        Ok((inputs, receipts))
    }

    #[rustfmt::skip]
    fn isolation(state: &StateInputs, execution: &wefton_execution_ports::compose::ExecutionInputs, services: &Arc<ServiceHandles>) -> Result<(), WeftonError> {
        use wefton_feature_ports::compose::{BoundService, bind_service};
        let host = wefton_host_state::platform_scope::platform_scope(&state.data_dir)?;
        let probes = Arc::new(app_entry::scoped_probe_inputs::ScopedReader::new(state.state.clone(), execution.clock.clone(), vec![(&reviewed()).into()]));
        let issuer = Arc::new(app_entry::version_issuer::VersionIssuer::new(state.state.clone(), execution.clock.clone(), probes).with_test_reviewed(reviewed()));
        let resolver = app_entry::current_policy::ScopedCurrentPolicy::new(state.state.clone(), host).with_issuer(issuer);
        let coordinator = Arc::new(wefton_isolation::launch::isolation_coordinator(execution.backend.clone(), state.state.clone(), services.clone(), services.clone(), services.clone(), services.clone(), services.clone()).with_current_policy(Arc::new(resolver)));
        bind_service(services, BoundService::Isolation(coordinator.clone()))?;
        bind_service(services, BoundService::Authorization(coordinator))
    }

    pub struct Install {
        pub root: PathBuf,
        pub set: wefton_cli::compose::ServiceSet,
        pub _temp: tempfile::TempDir,
        _reviewed: crate::app_entry_tests::ReviewedOverride,
    }

    #[rustfmt::skip]
    pub fn install() -> Install {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let reviewed_override = crate::app_entry_tests::ReviewedOverride::bind(&root, reviewed());
        let repo = root.join("repo"); std::fs::create_dir(&repo).unwrap(); std::fs::create_dir(root.join("locks")).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let logins = root.join("logins");
            let codex = logins.join("openai.codex");
            std::fs::create_dir_all(&codex).unwrap();
            std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
            let auth = codex.join("auth.json");
            std::fs::write(&auth, b"{\"tokens\":{\"access_token\":\"at-1\",\"refresh_token\":\"rt-1\"}}").unwrap();
            std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let engine = root.join("bwrap"); std::fs::write(&engine, b"").unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let context = wefton_feature_ports::commands::GlobalContext { data_dir: root.clone(), data_source: "test".into(), actor: None, project: None, json_output: false, platform: "linux".into() };
        let set = match wefton_cli::compose::compose(&app_entry::n01_compose::factories_with(execution, isolation), &context, None) { Ok(set) => set, Err(error) => panic!("compose: {:?}", error.cause) };
        let (state, _) = { let inputs = set.state_inputs().unwrap(); (inputs.state.clone(), ()) };
        let sandbox: Map = [("runtime".into(), text("bubblewrap")), ("executable".into(), text(engine.to_str().unwrap())), ("image".into(), text("name:tag")), ("network".into(), text("none"))].into_iter().collect();
        let disk_limits = JsonValue::Object([("disk_floor_gb".into(), JsonValue::Number(JsonNumber::Float(1e-9))), ("disk_warn_gb".into(), JsonValue::Number(JsonNumber::Float(2e-9))), ("disk_floor_percent".into(), JsonValue::Number(JsonNumber::Float(1e-12))), ("disk_warn_percent".into(), JsonValue::Number(JsonNumber::Float(2e-12)))].into_iter().collect());
        let limits = JsonValue::Object([("retention".into(), disk_limits)].into_iter().collect());
        state.store().insert("projects", &InsertRecord { id: PROJECT.into(), fields: [("name".into(), text("project")), ("repo".into(), text(repo.to_str().unwrap())), ("policy".into(), JsonValue::Object([("sandbox".into(), JsonValue::Object(sandbox)), ("limits".into(), limits)].into_iter().collect())), ("policyRevision".into(), num(1)), ("createdAt".into(), text("2026-01-01T00:00:00.000Z"))].into_iter().collect() }).unwrap();
        state.store().insert("effect-authorization", &InsertRecord { id: "current".into(), fields: [("authorizationRevision".into(), num(1)), ("roleGrants".into(), JsonValue::Object(Default::default()))].into_iter().collect() }).unwrap();
        let store = state.project_store(PROJECT).unwrap();
        let manifest = wefton_plugin_rules::manifest::load_embedded_runtime_registry().unwrap().runtimes.into_iter().find(|m| matches!(m, JsonValue::Object(f) if matches!(f.get("metadata"), Some(JsonValue::Object(meta)) if meta.get("id") == Some(&text(reviewed().runtime_id))))).expect("shipped manifest");
        store.insert("agents", &InsertRecord { id: AGENT.into(), fields: [("projectId".into(), text(PROJECT)), ("name".into(), text("worker")), ("runtimePluginId".into(), text("openai.codex")), ("role".into(), text("worker")), ("status".into(), text("IDLE")), ("worktree".into(), text(repo.to_str().unwrap())), ("modelId".into(), text("model")), ("effort".into(), text("high"))].into_iter().collect() }).unwrap();
        let launch = LaunchScope { project_id: PROJECT.into(), agent_id: AGENT.into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
        let binary = root.join("fake-codex"); std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
        let clock = wefton_process::clock::NativeClock;
        wefton_plugins::registry::n01_runtime_ready::mark_ready(state.filesystem(), &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime { id: reviewed().runtime_id, plugin_version: reviewed().runtime_version, binary_path: binary.to_str().unwrap(), digest: reviewed().binary_hash, manifest: &manifest, actor: "human:test", tested_at: std::time::SystemTime::now(), data_dir_identity: "", schema_hash: None, source_path: None, outside_sandbox: true }).unwrap();
        app_entry::startup_probe::probe_scope(state.as_ref(), &clock, &launch, &binary, "0.180.0", &[(&reviewed()).into()]).unwrap();
        let message: Map = [("schema_version", text("1")), ("message_id", text("msg_11111111111111111111111111111111")), ("project_id", text(PROJECT)), ("from", text("human:test")), ("to", text(AGENT)), ("type", text("INFO")), ("body", JsonValue::Object([("text".to_string(), text("assembled prompt"))].into_iter().collect())), ("idempotency_key", text("key-1")), ("thread_id", JsonValue::Null), ("correlation_id", JsonValue::Null), ("priority", text("normal")), ("response_required", JsonValue::Bool(false)), ("contextPolicy", JsonValue::Null), ("seq", num(1)), ("delivery_state", text("QUEUED")), ("queued_at", text("2026-01-01T00:00:00.000Z")), ("outcome", JsonValue::Null)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        store.insert("messages", &InsertRecord { id: "msg_11111111111111111111111111111111".into(), fields: message }).unwrap();
        Install { root, set, _reviewed: reviewed_override, _temp: temp }
    }

    pub fn request() -> SessionHostRequest {
        SessionHostRequest {
            agent: AGENT.into(),
            project: Some(PROJECT.into()),
            write: true,
            actor: Some("human:test".into()),
            model: None,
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
            operation_budget_ms: Some(60_000),
            run_id: Some("run1".into()),
            data_dir: None,
        }
    }

    pub fn run_with_watchdog(
        handles: Arc<ServiceHandles>,
    ) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("step06-run".into())
            .spawn(move || {
                let _ = sender.send(handles.run_host(&request()));
            })
            .unwrap();
        match receiver.recv_timeout(Duration::from_secs(60)) {
            Ok(result) => result,
            Err(_) => panic!("step 06 did not finish within 30 s"),
        }
    }

    pub fn close(set: &mut wefton_cli::compose::ServiceSet) {
        let deadline = PlatformDeadline {
            operation_id: "close".into(),
            phase: "close".into(),
            remaining_ms: 5000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        };
        wefton_cli::compose::close_service_set(set, &deadline).unwrap();
    }

    pub fn exists(root: &Path, relative: &str) -> bool {
        root.join(relative).exists()
    }
}

#[cfg(target_os = "linux")]
#[test]
fn step06_run_once_crosses_every_lock() {
    use step06::*;
    let mut install = install();
    let result = run_with_watchdog(install.set.handles());
    let opens = shared().opens.load(std::sync::atomic::Ordering::SeqCst);
    close(&mut install.set);
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => panic!("step 06 failed: {error:?}"),
    };
    let _ = outcome;
    assert_eq!(opens, 1, "one open_runtime");
    for name in [
        "credentials.lock",
        "audit.log.lock",
        "locks/audit-obligations.lock",
        "locks/effect-authorization.lock",
        &format!("locks/project-{PROJECT}.lock"),
        &format!("projects/{PROJECT}/locks/project-{PROJECT}.lock"),
        &format!("budget/{PROJECT}/reservations.jsonl.lock"),
    ] {
        assert!(exists(&install.root, name), "{name} exists");
        let held = wefton_storage::st_store::acquire_file_lock(
            &install.root.join(name),
            &wefton_state_ports::store::LockOptions {
                timeout: std::time::Duration::from_millis(500),
                stale_after: std::time::Duration::from_secs(5),
            },
        );
        assert!(
            held.is_ok(),
            "{name} is free after the run: {:?}",
            held.err()
        );
    }
}

#[cfg(target_os = "linux")]
fn hold_from_other_thread(
    root: &std::path::Path,
    relative: &str,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let path = root.join(relative);
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        let held = wefton_storage::st_store::acquire_file_lock(
            &path,
            &wefton_state_ports::store::LockOptions {
                timeout: std::time::Duration::from_secs(5),
                stale_after: std::time::Duration::from_secs(60),
            },
        )
        .expect("pre-hold");
        ready_tx.send(()).unwrap();
        let _ = wait.recv();
        drop(held);
    });
    ready_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("holder ready");
    (release, handle)
}

#[cfg(target_os = "linux")]
#[test]
fn step06_lock_failure_names_reason_and_path() {
    use step06::*;
    let mut install = install();
    let relative = format!("locks/project-{PROJECT}.lock");
    let (release, handle) = hold_from_other_thread(&install.root, &relative);
    let state = install.set.state_inputs().unwrap().state.clone();

    let started = std::time::Instant::now();
    let error = state
        .store()
        .acquire_file_lock(
            std::path::Path::new(&relative),
            &wefton_state_ports::store::LockOptions {
                timeout: std::time::Duration::from_millis(300),
                stale_after: std::time::Duration::from_secs(60),
            },
        )
        .err()
        .expect("held by another thread");
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
    assert_eq!(error.message, "advisory lock failed");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "lock_timeout".into()
        ))
    );
    assert_eq!(
        error.details.get("path"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            relative.clone()
        ))
    );
    release.send(()).unwrap();
    handle.join().unwrap();
    let proof =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT)
            .expect("free again");
    proof.release().unwrap();
    close(&mut install.set);
}

#[cfg(target_os = "linux")]
#[test]
fn step06_cli_prints_reason_and_path() {
    use step06::*;
    let mut install = install();
    close(&mut install.set);
    let relative = format!("locks/project-{PROJECT}.lock");
    let (release, handle) = hold_from_other_thread(&install.root, &relative);
    let mut command =
        wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton());
    command
        .args([
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            AGENT,
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(&install.root);
    #[cfg(target_env = "gnu")]
    let clock = crate::lock_clock::inject(&mut command, &install.root.join(&relative));
    let output = command.output().expect("run the real binary");
    #[cfg(target_env = "gnu")]
    clock.assert_triggered();
    release.send(()).unwrap();
    handle.join().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(!output.status.success(), "the run fails: {stderr}");
    assert!(
        stderr.contains("advisory lock failed (reason="),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("path=locks/"), "stderr: {stderr}");
    assert!(
        !stderr.contains(install.root.to_str().unwrap()),
        "no absolute path: {stderr}"
    );
}
