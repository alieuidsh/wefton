#![cfg(any(target_os = "linux", windows))]

#[cfg(target_os = "linux")]
#[allow(dead_code, unused_imports)]
#[cfg(target_os = "linux")]
fn git_init_commit(worktree: &std::path::Path, message: &str) {
    let run = |args: &[&str]| {
        assert!(
            wefton_testkit::git::command()
                .current_dir(worktree)
                .args(args)
                .status()
                .expect("git spawn")
                .success(),
            "git {args:?} failed"
        );
    };
    run(&["init", "-b", "main"]);
    run(&["add", "-A"]);
    run(&[
        "-c",
        "user.email=probescope@example.invalid",
        "-c",
        "user.name=probescope",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        message,
    ]);
}

#[cfg(target_os = "linux")]
#[path = "probescope_step06_clock_input/mod.rs"]
mod probescope_step06_clock_input;

#[cfg(target_os = "linux")]
mod step06 {
    use crate::app_entry;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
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
        RetainedRuntimeBinding, RuntimeOpenRequest, TransportPort,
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
        pub last_prompt: Mutex<Option<(String, Vec<String>, String)>>,
        pub events: Mutex<Vec<String>>,
    }
    static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
    static SERIAL: Mutex<()> = Mutex::new(());
    static CLOCK: Mutex<Option<Arc<dyn wefton_execution_ports::clock::ClockPort>>> =
        Mutex::new(None);
    static PROBE: Mutex<Option<Arc<FakeProbe>>> = Mutex::new(None);

    pub struct FakeProbe {
        pub calls: AtomicUsize,
    }
    impl wefton_execution_ports::process::LocalProbePort for FakeProbe {
        fn probe_local_executable(
            &self,
            _: &wefton_execution_ports::process::LocalProbeRequest,
        ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(wefton_execution_ports::process::LocalProbeResult {
                name: "openai.codex".into(),
                found: true,
                path: None,
                version: Some("codex-cli 0.180.0".into()),
                help_flags_observed: Vec::new(),
                status: wefton_execution_ports::process::LocalProbeStatus::PresentUnverified,
                note: String::new(),
                reason: None,
            })
        }
        fn is_pid_alive(&self, _: u32) -> Result<bool, WeftonError> {
            Ok(false)
        }
    }
    pub fn probe() -> Arc<FakeProbe> {
        PROBE.lock().unwrap().clone().expect("installed")
    }
    pub fn shared() -> Arc<Shared> {
        SHARED.get_or_init(Default::default).clone()
    }
    impl Shared {
        fn event(&self, name: &str) {
            self.events.lock().unwrap().push(name.into());
        }
    }

    struct Transport {
        shared: Arc<Shared>,
        binding: Mutex<Option<RetainedRuntimeBinding>>,
        release: Arc<wefton_artifacts::native_version::RunUseLeaseRelease>,
    }
    impl TransportPort for Transport {
        fn runtime_id(&self) -> Option<&str> {
            Some("openai.codex")
        }
        fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            *self.binding.lock().unwrap() = request.retained_backend.clone();
            self.shared.opens.fetch_add(1, Ordering::SeqCst);
            self.shared.event("open");
            Ok("fixture-runtime-session".into())
        }
        fn resume_runtime(
            &self,
            id: &str,
            request: &RuntimeOpenRequest,
        ) -> Result<String, WeftonError> {
            *self.binding.lock().unwrap() = request.retained_backend.clone();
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
            self.shared.sends.fetch_add(1, Ordering::SeqCst);
            self.shared.event("send");
            *self.shared.last_prompt.lock().unwrap() = Some((
                request.message_id.clone(),
                request.prompt_member_ids.clone(),
                request.text.clone(),
            ));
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
            self.shared.event("drain");
            if let Some(bound) = self.binding.lock().unwrap().take() {
                let tree = &bound.started().tree;
                let proof = TreeCloseResult {
                    interface_revision: tree.interface_revision.clone(),
                    schema_version: tree.schema_version,
                    request_id: tree.request_id.clone(),
                    scope: tree.scope.clone(),
                    reason_code: "fixture_close".into(),
                    status: TreeCloseStatus::VerifiedDead,
                    tree_id: tree.tree_id.clone(),
                    verified_scopes: vec![tree.supervision_ref.clone()],
                    unconfirmed_scopes: vec![],
                    exit_code: None,
                    signal: None,
                    pending_operation_id: None,
                };
                assert!((self.release)(&bound.request().lease, tree, &proof).unwrap());
            }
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
            launch_version_ref: request.lease.version_identity_ref.clone(),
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
    fn reviewed() -> wefton_transports::session_rpc::ReviewedCodexIdentity { wefton_transports::session_rpc::ReviewedCodexIdentity { binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183", linux_code_mode_host_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183", linux_bwrap_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183", linux_rg_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183", ..wefton_transports::session_rpc::reviewed_codex_identity() } }

    #[rustfmt::skip]
    fn execution(services: &Arc<ServiceHandles>, context: &wefton_feature_ports::commands::GlobalContext, state: &StateInputs, runner: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>) -> Result<wefton_cli::compose::ExecutionFactoryOutput, WeftonError> {
        let (mut inputs, receipts) = app_entry::execution_inputs::create(services, context, state, runner)?;
        if let Some(clock) = CLOCK.lock().unwrap().clone() { inputs.clock = clock; }
        let shared = shared();
        inputs.backend = Arc::new(Backend(shared.clone()));
        inputs.retained_backend = Some(Arc::new(Factory(shared.clone())));
        let release = wefton_artifacts::native_version::run_use_lease_release(
            state.state.clone(), services.clone(), Arc::new(wefton_artifacts::http_transfer::HttpAdapter), inputs.clock.clone(),
        );
        inputs.transports = vec![Arc::new(Transport { shared, binding: Mutex::new(None), release })];
        inputs.probe = probe();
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

    fn remove_tree(path: &std::path::Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut stack = vec![path.to_path_buf()];
            while let Some(cur) = stack.pop() {
                let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                    if let Ok(rd) = std::fs::read_dir(&cur) {
                        for e in rd.flatten() {
                            stack.push(e.path());
                        }
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(path);
    }

    pub struct Install {
        pub root: PathBuf,
        pub set: wefton_cli::compose::ServiceSet,
        pub _temp: tempfile::TempDir,
        _reviewed: crate::app_entry_tests::ReviewedOverride,
        pub binary: PathBuf,
        pub _serial: std::sync::MutexGuard<'static, ()>,
    }

    impl Drop for Install {
        fn drop(&mut self) {
            remove_tree(&self.root);
            let _ = std::fs::remove_dir_all(self._temp.path());
        }
    }
    #[rustfmt::skip]
    pub fn install(effort: Option<&str>) -> Install {
        install_profile(effort, false)
    }

    #[rustfmt::skip]
    pub fn install_profile(effort: Option<&str>, installed: bool) -> Install {
        install_with_clock(effort, installed, None)
    }

    #[rustfmt::skip]
    pub fn install_with_clock(effort: Option<&str>, installed: bool, clock: Option<Arc<dyn wefton_execution_ports::clock::ClockPort>>) -> Install {
        use std::os::unix::fs::PermissionsExt;
        let serial = SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *CLOCK.lock().unwrap() = clock;
        *PROBE.lock().unwrap() = Some(Arc::new(FakeProbe { calls: AtomicUsize::new(0) }));
        shared().opens.store(0, Ordering::SeqCst);

        let temp = tempfile::Builder::new().prefix("clock 測試 ").tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let reviewed_override = crate::app_entry_tests::ReviewedOverride::bind(&root, reviewed());
        eprintln!("clock fixture: {}", root.display());
        let repo = root.join("repo"); std::fs::create_dir(&repo).unwrap(); std::fs::create_dir(root.join("locks")).unwrap();
        {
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
        let factories = if installed {
            wefton_testkit::exec_fixture::write_executable(
                &engine,
                b"#!/bin/sh\nexit 0\n",
                0o700,
            )
            .unwrap();
            std::fs::write(root.join("sandbox.json"), serde_json::json!({"runtime":"bubblewrap","executable":engine}).to_string()).unwrap();
            app_entry::n01_compose::factories(app_entry::execution_inputs::create)
        } else {
            app_entry::n01_compose::factories_with(execution, isolation)
        };
        let set = match wefton_cli::compose::compose(&factories, &context, None) { Ok(set) => set, Err(error) => panic!("compose: {:?}", error.cause) };
        let (state, _) = { let inputs = set.state_inputs().unwrap(); (inputs.state.clone(), ()) };
        let sandbox: Map = [("runtime".into(), text("bubblewrap")), ("executable".into(), text(engine.to_str().unwrap())), ("image".into(), text("name:tag")), ("network".into(), text("none"))].into_iter().collect();
        let disk_limits = JsonValue::Object([("disk_floor_gb".into(), JsonValue::Number(JsonNumber::Float(1e-9))), ("disk_warn_gb".into(), JsonValue::Number(JsonNumber::Float(2e-9))), ("disk_floor_percent".into(), JsonValue::Number(JsonNumber::Float(1e-12))), ("disk_warn_percent".into(), JsonValue::Number(JsonNumber::Float(2e-12)))].into_iter().collect());
        let no_runner = JsonValue::Object([("auto_start".into(), JsonValue::Bool(false))].into_iter().collect());
        let limits = JsonValue::Object([("retention".into(), disk_limits), ("runner".into(), no_runner)].into_iter().collect());
        state.store().insert("projects", &InsertRecord { id: PROJECT.into(), fields: [("name".into(), text("project")), ("repo".into(), text(repo.to_str().unwrap())), ("policy".into(), JsonValue::Object([("sandbox".into(), JsonValue::Object(sandbox)), ("limits".into(), limits)].into_iter().collect())), ("policyRevision".into(), num(1)), ("createdAt".into(), text("2026-01-01T00:00:00.000Z"))].into_iter().collect() }).unwrap();
        state.store().insert("effect-authorization", &InsertRecord { id: "current".into(), fields: [("authorizationRevision".into(), num(1)), ("roleGrants".into(), JsonValue::Object(Default::default()))].into_iter().collect() }).unwrap();
        let store = state.project_store(PROJECT).unwrap();
        store.insert("agents", &InsertRecord { id: AGENT.into(), fields: [("projectId".into(), text(PROJECT)), ("name".into(), text("worker")), ("runtimePluginId".into(), text("openai.codex")), ("role".into(), text("worker")), ("status".into(), text("IDLE")), ("worktree".into(), text(repo.to_str().unwrap())), ("modelId".into(), text("model")), ("effort".into(), effort.map(text).unwrap_or(JsonValue::Null))].into_iter().collect() }).unwrap();
        let binary = root.join("fake-codex");
        wefton_testkit::exec_fixture::write_atomic(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
        std::fs::write(root.join("codex-code-mode-host"), b"#!/bin/sh\necho 0.180.0\n").unwrap();
        std::fs::create_dir_all(root.join("codex-resources")).unwrap(); std::fs::write(root.join("codex-resources/bwrap"), b"#!/bin/sh\necho 0.180.0\n").unwrap(); std::fs::create_dir_all(root.join("codex-path")).unwrap(); std::fs::write(root.join("codex-path/rg"), b"#!/bin/sh\necho 0.180.0\n").unwrap();
        if installed {
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let clock = wefton_process::clock::NativeClock;
        let support = &app_entry::runtime_test_support::TestKeys::new();
        let setup_ports = app_entry::host_probe::HostProbePorts { probe: Arc::new(app_entry::runtime_test_support::Tripwire), isolated: Arc::new(app_entry::runtime_test_support::ViaProbe(probe())), list: app_entry::runtime_test_support::list_inputs(app_entry::runtime_test_support::floor_for(&[reviewed()]), support, Arc::new(app_entry::runtime_test_support::FakeFetch::default())), data_dir_identity: root.to_string_lossy().into_owned(), registry: vec![(&reviewed()).into()], timeout: Duration::from_secs(10) };
        let argv = vec!["--runtime-binary".to_string(), binary.to_str().unwrap().to_string()];
        let (report, _) = app_entry::host_probe::run_host_probe(&argv, Some(&setup_ports), state.as_ref(), &clock, Some("human:test"), None).unwrap();
        assert!(report.results.iter().all(|result| result.probed), "setup probe: {report:?}");
        probe().calls.store(0, Ordering::SeqCst);
        let message: Map = [("schema_version", text("1")), ("message_id", text("msg_11111111111111111111111111111111")), ("project_id", text(PROJECT)), ("from", text("human:test")), ("to", text(AGENT)), ("type", text("INFO")), ("body", JsonValue::Object([("text".to_string(), text("assembled prompt"))].into_iter().collect())), ("idempotency_key", text("key-1")), ("thread_id", JsonValue::Null), ("correlation_id", JsonValue::Null), ("priority", text("normal")), ("response_required", JsonValue::Bool(false)), ("contextPolicy", JsonValue::Null), ("seq", num(1)), ("delivery_state", text("QUEUED")), ("queued_at", text("2026-01-01T00:00:00.000Z")), ("outcome", JsonValue::Null)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        store.insert("messages", &InsertRecord { id: "msg_11111111111111111111111111111111".into(), fields: message }).unwrap();
        Install { root, set, _reviewed: reviewed_override, _temp: temp, binary, _serial: serial }
    }

    pub fn admit_codex_for_installed(root: &std::path::Path, binary: &std::path::Path) {
        use wefton_contracts::runtime_list::admissions::{
            LocalAdmission, LocalKind, VendorEvidence,
        };
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root)
            .expect("fixture filesystem");
        let digest = "399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215";
        let entry = JsonValue::Object(
            [
                ("id".into(), text("openai.codex")),
                ("state".into(), text("READY")),
                ("path".into(), text(binary.to_str().expect("binary path"))),
                ("plugin_version".into(), text("0.163.0")),
                ("digest".into(), text(digest)),
            ]
            .into_iter()
            .collect(),
        );
        wefton_plugins::registry::n01_registry_file::replace_registry(&fs, &[entry])
            .expect("fixture registry");
        let scope = wefton_host_state::platform_scope::platform_scope(root).expect("fixture scope");
        let machine = app_entry::runtime_fetch::machine_id().expect("machine identity");
        let record = LocalAdmission {
            runtime_id: "openai.codex".into(),
            version: "0.171.0".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            admission: LocalKind::LocalVerified,
            executable_sha256: digest.into(),
            helpers: vec![],
            protocol_id: "openai.codex.app-server.v2".into(),
            contract_digest: "sha256:test".into(),
            vendor_evidence: Some(VendorEvidence {
                kind: "npm-registry-signature".into(),
                package: "@openai/codex".into(),
                npm_platform_version: format!("0.171.0-{}", std::env::consts::OS),
                integrity: "sha512-test".into(),
                keyid: "test".into(),
                signature: "test".into(),
            }),
            data_dir_identity: scope.data_dir_identity.clone(),
            machine_id: Some(machine),
            actor: "human:test".into(),
            confirmed_warning: None,
            snapshot: None,
            admitted_at: "2026-01-01T00:00:00Z".into(),
        };
        wefton_plugins::registry::n01_runtime_list_store::record_admission(&fs, record)
            .expect("fixture admission");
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
        run_request_with_watchdog(handles, request())
    }

    pub fn run_request_with_watchdog(
        handles: Arc<ServiceHandles>,
        request: SessionHostRequest,
    ) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("step06-run".into())
            .spawn(move || {
                let _ = sender.send(handles.run_host(&request));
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
}

#[cfg(target_os = "linux")]
use wefton_foundation::core_error::ErrorCode;

#[cfg(target_os = "linux")]
fn project_probe_rows(install: &step06::Install) -> Vec<wefton_state_ports::store::StoredRecord> {
    let state = install.set.state_inputs().unwrap().state.clone();
    state
        .project_store(step06::PROJECT)
        .unwrap()
        .list("runtime-probes", &|_| true)
        .unwrap()
}

#[cfg(target_os = "linux")]
fn detail(error: &wefton_foundation::core_error::WeftonError, key: &str) -> Option<String> {
    match error.details.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_probescope_step06_reaches_open_runtime() {
    use step06::*;
    let mut install = install(Some("high"));
    assert!(
        project_probe_rows(&install).is_empty(),
        "setup writes no project row"
    );
    let result = run_with_watchdog(install.set.handles());
    let opens = shared().opens.load(std::sync::atomic::Ordering::SeqCst);
    let rows = project_probe_rows(&install);
    close(&mut install.set);
    if let Err(error) = result {
        panic!("step 06 failed: {error:?}");
    }
    assert_eq!(opens, 1, "one open_runtime");
    assert_eq!(rows.len(), 1, "one project probe row");
    assert_eq!(
        rows[0].fields.get("agentId"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            AGENT.into()
        ))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_probescope_step06_changed_installed_binary_runs_the_snapshot() {
    use step06::*;
    let mut install = install(Some("high"));
    // A byte changed in the installed file after admission does not reach
    // the launched copy: the session still opens the verified snapshot.
    std::fs::write(
        &install.binary,
        b"#!/bin/sh
echo changed
",
    )
    .unwrap();
    let result = run_with_watchdog(install.set.handles());
    let opens = shared().opens.load(std::sync::atomic::Ordering::SeqCst);
    let rows = project_probe_rows(&install);
    close(&mut install.set);
    if let Err(error) = result {
        panic!("the session runs from the snapshot: {error:?}");
    }
    assert_eq!(opens, 1, "one open_runtime");
    assert_eq!(rows.len(), 1, "one project probe row");
    let binary = rows[0]
        .fields
        .get("binaryPath")
        .and_then(|path| match path {
            wefton_foundation::core_error::JsonValue::String(path) => Some(path.clone()),
            _ => None,
        })
        .expect("probe row binaryPath");
    assert!(
        binary.contains("runtimes/snapshots"),
        "the session runs the private snapshot: {binary}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_probescope_step06_no_effort_starts_without_a_level() {
    use step06::*;
    let mut install = install(None);
    let result = run_with_watchdog(install.set.handles());
    let opens = shared().opens.load(std::sync::atomic::Ordering::SeqCst);
    let rows = project_probe_rows(&install);
    close(&mut install.set);
    if let Err(error) = result {
        panic!("an agent without effort starts: {error:?}");
    }
    assert_eq!(opens, 1, "one open_runtime");
    assert_eq!(rows.len(), 1, "one project probe row");
}

#[cfg(target_os = "linux")]
#[test]
fn probescope_step06_cli_prints_field() {
    use step06::*;
    let mut install = install(Some("high"));
    admit_codex_for_installed(&install.root, &install.binary);
    close(&mut install.set);

    let output = wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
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
        .arg(&install.root)
        .output()
        .expect("run the real binary");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(!output.status.success(), "the run fails: {stderr}");
    assert!(
        stderr.contains(
            "selected launch is unverified (reason=selected_launch_unverified field=binary_hash)"
        ),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("fake-codex") && !stderr.contains(install.root.to_str().unwrap()),
        "no absolute path: {stderr}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_installed_profile_binds_models_and_reaches_the_actual_backend_spawn_boundary() {
    use wefton_feature_ports::models::ModelService;
    let mut install = step06::install_profile(Some("high"), true);
    assert!(install.set.handles().spawn_model_policy().is_ok());
    let error = step06::run_with_watchdog(install.set.handles()).unwrap_err();
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("retained_spawn_refused"),
        "{error:?}"
    );
    assert_eq!(
        detail(&error, "machine_code").as_deref(),
        Some("linux_executable_binding_unconfirmed")
    );
    assert_eq!(project_probe_rows(&install).len(), 1);
    step06::close(&mut install.set);
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_second_run_uses_only_its_bound_request_in_a_reused_session() {
    use wefton_feature_ports::sessions::SessionService;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;

    let mut install = step06::install(Some("high"));
    let handles = install.set.handles();
    let state = install.set.state_inputs().unwrap().state.clone();
    let store = state.project_store(step06::PROJECT).unwrap();
    let standby = "msg_11111111111111111111111111111111";
    step06::run_with_watchdog(handles.clone()).unwrap();

    let original = store.get("messages", standby).unwrap().unwrap();
    let ask = "msg_22222222222222222222222222222222";
    let competing = "msg_33333333333333333333333333333333";
    let text = |value: &str| JsonValue::String(value.into());
    for (id, seq, body) in [
        (competing, 2, "unrelated standby"),
        (ask, 3, "second turn ask"),
    ] {
        let mut fields = original.fields.clone();
        fields.extend([
            ("message_id".into(), text(id)),
            ("type".into(), text("QUESTION")),
            ("delivery_state".into(), text("QUEUED")),
            ("outcome".into(), JsonValue::Null),
            ("idempotency_key".into(), text(id)),
            ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq))),
            (
                "body".into(),
                JsonValue::Object([("text".into(), text(body))].into()),
            ),
        ]);
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    let run = "run-two";
    store
        .insert(
            "runs",
            &InsertRecord {
                id: run.into(),
                fields: [
                    ("runId".into(), text(run)),
                    ("projectId".into(), text(step06::PROJECT)),
                    ("agentId".into(), text(step06::AGENT)),
                    ("status".into(), text("queued")),
                    ("requestMessageId".into(), text(ask)),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut request = step06::request();
    request.run_id = Some(run.into());
    step06::run_request_with_watchdog(handles.clone(), request).unwrap();
    let prompt = step06::shared().last_prompt.lock().unwrap().take().unwrap();
    assert_eq!(prompt.0, ask);
    assert_eq!(prompt.1, vec![ask.to_string()]);
    assert!(
        prompt
            .2
            .starts_with(&wefton_session_rules::role_prompts::l2_pointer_line("worker").unwrap()),
        "turn 2 must start with the L2 pointer line: {}",
        prompt.2
    );
    assert!(prompt.2.contains("\n\n---\n\nContext pack (role: worker)"));
    assert!(prompt.2.ends_with("\n\n---\n\nsecond turn ask"));
    let pending = store.get("messages", competing).unwrap().unwrap();
    assert_eq!(pending.fields["delivery_state"], text("QUEUED"));
    let contexts = store.list("turn-contexts", &|_| true).unwrap();
    assert_eq!(contexts.len(), 2);
    assert_eq!(
        contexts[0].fields["session_id"],
        contexts[1].fields["session_id"]
    );
    let JsonValue::String(session) = &contexts[0].fields["session_id"] else {
        panic!("turn context must name its session");
    };
    let error = match handles.assemble_prompt(session) {
        Err(error) => error,
        Ok(_) => panic!("the session-only API must refuse an ambiguous prompt"),
    };
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("turn_context_prompt_context_ambiguous_unavailable")
    );
    let suffix = wefton_cli::cli_output::refusal_detail_suffix(&error);
    for context in contexts {
        for field in ["turn_id", "message_id"] {
            let JsonValue::String(id) = &context.fields[field] else {
                panic!("turn context must name {field}");
            };
            assert!(suffix.contains(id), "{suffix}");
        }
    }
    step06::close(&mut install.set);
}

#[test]
fn unassigned_review_part_cannot_match_an_empty_request() {
    use wefton_review::review::parts::{PartEntry, PartsState, match_part};

    let mut state = PartsState {
        revision: 1,
        parts: vec![PartEntry {
            part: "p1".into(),
            area: "core".into(),
            reviewer: String::new(),
            request: String::new(),
            copy_dir: None,
            copy: None,
        }],
        verdicts: Default::default(),
    };
    assert_eq!(match_part(&state, "", ""), None);
    state.parts[0].reviewer = "reviewer".into();
    assert_eq!(match_part(&state, "reviewer", ""), None);
    state.parts[0].request = "request".into();
    assert_eq!(
        match_part(&state, "reviewer", "request").as_ref(),
        state.parts.first()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_review_reply_is_bound_to_the_exact_assigned_request_and_revision() {
    use wefton_feature_ports::sessions::SessionService;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_sessions::session_command::review_turn::{assigned_request, settled_review_reply};
    use wefton_state_ports::store::InsertRecord;

    use wefton_review::review_copy::archive_copy::review_copies_with_git;
    use wefton_review::review_copy::{CreateCopyRequest, create_review_copy, review_launch_copy};
    use wefton_review::review_isolation::review_isolation_checks;

    let mut install = step06::install_profile(Some("high"), true);
    let inputs = install.set.state_inputs().unwrap();
    let state = inputs.state.clone();
    let execution = install.set.execution_inputs().unwrap();
    let store = state.project_store(step06::PROJECT).unwrap();
    let project = step06::PROJECT;
    let reviewer = step06::AGENT;
    let task = "task-review";
    let request = "msg_22222222222222222222222222222222";
    let unrelated = "msg_11111111111111111111111111111111";
    let t = |value: &str| JsonValue::String(value.into());
    let revision = JsonValue::Number(JsonNumber::Unsigned(3));
    let checks = review_isolation_checks(inputs.filesystem.clone(), execution.backend.clone());
    let owner = review_copies_with_git(
        state.clone(),
        project.into(),
        execution.clock.clone(),
        execution.git_run.clone(),
    );
    let worktree = install.root.join("repo");
    std::fs::write(worktree.join("report.txt"), "worker report").unwrap();
    git_init_commit(&worktree, "probe report");
    let copy = create_review_copy(
        &owner,
        &CreateCopyRequest {
            data_dir: install.root.clone(),
            worktree: worktree.clone(),
            task_id: task.into(),
            reviewer_agent_id: reviewer.into(),
            report_revision: 3,
            max_bytes: 1024 * 1024,
        },
    )
    .unwrap();
    let source = &copy.isolation.source_identity;
    let attached = JsonValue::Object(
        [
            ("reviewerAgentId".into(), t(reviewer)),
            ("reportRevision".into(), revision.clone()),
            ("dir".into(), t(copy.dir.to_str().unwrap())),
            ("rootDir".into(), t(copy.root_dir.to_str().unwrap())),
            ("tmpDir".into(), t(copy.tmp_dir.to_str().unwrap())),
            (
                "isolation".into(),
                JsonValue::Object(
                    [
                        ("source".into(), t(worktree.to_str().unwrap())),
                        (
                            "sourceIdentity".into(),
                            t(&format!("{}:{}", source.device, source.inode)),
                        ),
                    ]
                    .into(),
                ),
            ),
        ]
        .into(),
    );
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.into(),
                fields: [
                    ("projectId".into(), t(project)),
                    ("reviewerAgentId".into(), t(reviewer)),
                    ("reviewRequestMessageId".into(), t(request)),
                    ("reportRevision".into(), revision.clone()),
                    ("reviewCopy".into(), attached),
                ]
                .into(),
            },
        )
        .unwrap();
    let launch =
        review_launch_copy(state.as_ref(), &checks, project, task, reviewer, 3, request).unwrap();
    assert_eq!(
        (launch.dir, launch.tmp_dir),
        (copy.dir.clone(), copy.tmp_dir.clone())
    );
    // The launch policy checks the bound directory. Scratch gets cleared
    // later, only after the backend holds its exclusive lock.
    let original = copy.dir.with_extension("original");
    std::fs::rename(&copy.dir, &original).unwrap();
    std::fs::create_dir(&copy.dir).unwrap();
    assert!(
        review_launch_copy(state.as_ref(), &checks, project, task, reviewer, 3, request).is_err()
    );
    std::fs::remove_dir(&copy.dir).unwrap();
    std::fs::rename(&original, &copy.dir).unwrap();
    let body = JsonValue::Object(
        [
            ("kind".into(), t("review_request")),
            ("text".into(), t("Review the worker report.")),
            ("taskId".into(), t(task)),
            ("reportRevision".into(), revision),
        ]
        .into(),
    );
    let mut fields = store.get("messages", unrelated).unwrap().unwrap().fields;
    fields.extend([
        ("message_id".into(), t(request)),
        ("type".into(), t("QUESTION")),
        ("task_id".into(), t(task)),
        ("body".into(), body),
        ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(2))),
        ("idempotency_key".into(), t("review-key")),
    ]);
    store
        .insert(
            "messages",
            &InsertRecord {
                id: request.into(),
                fields,
            },
        )
        .unwrap();
    store
        .update("agents", reviewer, None, &mut |row| {
            row.fields.insert("role".into(), t("reviewer"));
            Ok(None)
        })
        .unwrap();
    let handles = install.set.handles();
    let error = handles.run_host(&step06::request()).unwrap_err();
    assert_eq!(
        detail(&error, "reason").as_deref(),
        Some("review_run_request_required"),
        "{error:?}"
    );
    store
        .insert(
            "runs",
            &InsertRecord {
                id: "run2".into(),
                fields: [
                    ("runId".into(), t("run2")),
                    ("projectId".into(), t(project)),
                    ("agentId".into(), t(reviewer)),
                    ("status".into(), t("queued")),
                    ("requestMessageId".into(), t(request)),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut pinned_request = step06::request();
    pinned_request.run_id = Some("run2".into());
    let error = step06::run_request_with_watchdog(handles, pinned_request).unwrap_err();
    assert_eq!(
        detail(&error, "machine_code").as_deref(),
        Some("linux_executable_binding_unconfirmed"),
        "{error:?}"
    );
    let unrelated = store.get("messages", unrelated).unwrap().unwrap();
    assert_eq!(unrelated.fields["delivery_state"], t("QUEUED"));
    assert_eq!(
        assigned_request(store, project, reviewer, request).unwrap(),
        (task.into(), 3)
    );
    assert!(assigned_request(store, project, "other-reviewer", request).is_err());
    assert!(settled_review_reply(store, project, reviewer, request, task, 3).is_err());
    for (id, addressed) in [("unrelated", "other-request"), ("correlated", request)] {
        store
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("project_id".into(), t(project)),
                        ("agent_id".into(), t(reviewer)),
                        ("message_id".into(), t(request)),
                        (
                            "addressed_message_ids".into(),
                            JsonValue::Array(vec![t(addressed)]),
                        ),
                        ("reply".into(), t("VERDICT PASS task-review: corroborated")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    assert_eq!(
        settled_review_reply(store, project, reviewer, request, task, 3).unwrap(),
        "VERDICT PASS task-review: corroborated"
    );
    assert!(settled_review_reply(store, project, reviewer, request, task, 4).is_err());
    step06::close(&mut install.set);
}

#[cfg(target_os = "linux")]
#[test]
fn installed_review_assign_run_id_routes_only_the_assigned_request() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;

    const TASK: &str = "task_11111111111111111111111111111111";
    const AUTHOR: &str = "agent_22222222222222222222222222222222";
    const LEADER: &str = "agent_33333333333333333333333333333333";
    const UNRELATED: &str = "msg_11111111111111111111111111111111";
    let project = step06::PROJECT;
    let reviewer = step06::AGENT;
    let mut install = step06::install_profile(Some("high"), true);
    git_init_commit(&install.root.join("repo"), "probe base");
    let inputs = install.set.state_inputs().unwrap();
    let state = inputs.state.clone();
    let store = state.project_store(project).unwrap();
    let text = |value: &str| JsonValue::String(value.into());
    let roles = |role: &str| {
        [
            ("role".into(), text(role)),
            ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
            (
                "modelSelection".into(),
                JsonValue::Object(
                    [
                        ("model".into(), text("explicit")),
                        ("effort".into(), text("explicit")),
                    ]
                    .into(),
                ),
            ),
        ]
    };
    let base = store
        .update("agents", reviewer, None, &mut |row| {
            row.fields.extend(roles("reviewer"));
            Ok(Some(row.clone()))
        })
        .unwrap()
        .value;
    for (id, role) in [(AUTHOR, "worker"), (LEADER, "leader")] {
        let mut fields = base.fields.clone();
        fields.extend(roles(role));
        fields.insert("name".into(), text(role));
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("state".into(), text("REPORTED")),
                    ("assignee".into(), text(AUTHOR)),
                    ("description".into(), text("review this report")),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    step06::admit_codex_for_installed(&install.root, &install.binary);
    step06::close(&mut install.set);
    let cli = |args: &[&str]| {
        wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
            .args(args)
            .arg("--data-dir")
            .arg(&install.root)
            .output()
            .unwrap()
    };
    let assign = cli(&[
        "review",
        "assign",
        TASK,
        "--project",
        project,
        "--reviewer",
        reviewer,
        "--actor",
        "human:test",
        // Both seats are of one vendor here; this is about the run.
        "--override-diversity",
        // F19 prints short human lines by default; the packet needs --json.
        "--json",
    ]);
    assert!(
        assign.status.success(),
        "{}",
        String::from_utf8_lossy(&assign.stderr)
    );
    let assign: serde_json::Value = serde_json::from_slice(&assign.stdout).unwrap();
    let run = assign["review_request"]["runId"].as_str().unwrap();
    let request = assign["review_request"]["message_id"].as_str().unwrap();
    let launched = cli(&[
        "session",
        "run",
        "--once",
        "--write",
        "--agent",
        reviewer,
        "--run-id",
        run,
        "--project",
        project,
        "--actor",
        "human:test",
    ]);
    let stderr = String::from_utf8_lossy(&launched.stderr);
    assert!(!launched.status.success());
    assert!(
        stderr.contains("selected_launch_unverified") && stderr.contains("binary_hash"),
        "{stderr}"
    );
    assert_eq!(
        store.get("messages", request).unwrap().unwrap().fields["delivery_state"],
        text(if cfg!(feature = "stall-zero-a") {
            "FAILED"
        } else {
            // Refused at binary verification after routing: back to QUEUED (O02).
            "QUEUED"
        })
    );
    assert_eq!(
        store.get("messages", UNRELATED).unwrap().unwrap().fields["delivery_state"],
        text("QUEUED")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_installed_reviewer_spawns_assigns_and_launches_without_worktree() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;

    let mut install = step06::install_profile(Some("high"), true);
    let state = install.set.state_inputs().unwrap().state.clone();
    let project = step06::PROJECT;
    let worker = step06::AGENT;
    let store = state.project_store(project).unwrap();
    let task = "task_00000000000000000000000000000100";
    let txt = |value: &str| JsonValue::String(value.into());
    let num = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let source = install.root.join("repo");
    std::fs::write(source.join("check.sh"), "#!/bin/sh\nprintf '%s\\n' ok\n").unwrap();
    git_init_commit(&source, "probe check");
    let catalog = ["model", "review-model"].map(|model| {
        JsonValue::Object(
            [
                ("model".into(), txt(model)),
                ("cli".into(), txt("openai.codex")),
                ("cliId".into(), txt(model)),
                ("efforts".into(), JsonValue::Array(vec![txt("high")])),
            ]
            .into(),
        )
    });
    state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [("catalog".into(), JsonValue::Array(catalog.into()))].into(),
            },
        )
        .unwrap();
    let model_selection = JsonValue::Object(
        [
            ("model".into(), txt("explicit")),
            ("effort".into(), txt("explicit")),
        ]
        .into(),
    );
    store
        .update("agents", worker, None, &mut |row| {
            row.fields
                .insert("createdAt".into(), txt("2026-01-01T00:00:00.000Z"));
            row.fields
                .insert("modelSelection".into(), model_selection.clone());
            Ok(None)
        })
        .unwrap();
    let leader = "agent_00000000000000000000000000000101";
    store
        .insert(
            "agents",
            &InsertRecord {
                id: leader.into(),
                fields: [
                    ("projectId".into(), txt(project)),
                    ("role".into(), txt("leader")),
                    ("name".into(), txt("lead")),
                    ("status".into(), txt("IDLE")),
                    ("runtimePluginId".into(), txt("openai.codex")),
                    ("createdAt".into(), txt("2026-01-01T00:00:00.000Z")),
                    ("modelSelection".into(), model_selection),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.into(),
                fields: [
                    ("projectId".into(), txt(project)),
                    ("assignee".into(), txt(worker)),
                    ("state".into(), txt("REPORTED")),
                    ("description".into(), txt("check the file")),
                    ("reportRevision".into(), num(1)),
                ]
                .into(),
            },
        )
        .unwrap();
    let cli = |args: &[&str]| -> serde_json::Value {
        let output =
            wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                .args(args)
                .arg("--data-dir")
                .arg(&install.root)
                .output()
                .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let spawned = cli(&[
        "agent",
        "spawn",
        "--project",
        project,
        "--actor",
        "human:test",
        "--name",
        "reviewer",
        "--role",
        "reviewer",
        "--runtime",
        "openai.codex",
        "--model",
        "review-model",
        "--effort",
        "high",
        "--task-title",
        "stand by",
        "--from",
        leader,
    ]);
    let reviewer = spawned["agentId"].as_str().unwrap();
    let agent = store.get("agents", reviewer).unwrap().unwrap();
    assert!(matches!(
        agent.fields.get("worktree"),
        None | Some(JsonValue::Null)
    ));
    let assigned = cli(&[
        "review",
        "assign",
        task,
        "--project",
        project,
        "--actor",
        "human:test",
        "--reviewer",
        reviewer,
        "--override-diversity",
        // F19 prints short human lines by default; the packet needs --json.
        "--json",
    ]);
    let message_id = assigned["review_request"]["message_id"].as_str().unwrap();
    let message = store.get("messages", message_id).unwrap().unwrap();
    let Some(JsonValue::Object(body)) = message.fields.get("body") else {
        panic!("review request body missing");
    };
    assert!(matches!(&body["text"], JsonValue::String(text)
        if text.contains("Say the verdict with the command")
            && text.contains("FAILREC")
            && !text.contains("Follow the small-repair budget in your role text")
            && !text.contains("Never change locks, stored formats, permissions, sandbox borders, or process termination.")));
    let copy = assigned["reviewCopy"]["dir"].as_str().unwrap();
    assert!(std::path::Path::new(copy).starts_with(install.root.join("review-copies")));
    let run = assigned["review_request"]["runId"].as_str().unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: install.root.clone(),
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: Some(project.into()),
        json_output: true,
        platform: "linux".into(),
    };
    let args = [
        "session", "run", "--once", "--agent", reviewer, "--run-id", run,
    ]
    .map(str::to_owned);
    let handles = install.set.handles();
    let turn =
        || crate::app_entry::n01_session::session(&args, &context, handles.as_ref(), &mut |_| {});
    let task_row = store.get("tasks", task).unwrap().unwrap();
    let copy_record = task_row.fields["reviewCopy"].clone();
    store
        .update("tasks", task, Some(task_row.version), &mut |row| {
            let Some(JsonValue::Object(copy)) = row.fields.get_mut("reviewCopy") else {
                panic!("review copy record missing");
            };
            copy.remove("dir");
            Ok(None)
        })
        .unwrap();
    let missing = turn().unwrap_err();
    assert_eq!(detail(&missing, "field").as_deref(), Some("reviewCopy.dir"));
    assert_eq!(
        store.get("messages", message_id).unwrap().unwrap().fields["delivery_state"],
        txt(if cfg!(feature = "stall-zero-a") {
            "FAILED"
        } else {
            "QUEUED"
        })
    );
    store
        .update("tasks", task, None, &mut |row| {
            row.fields.insert("reviewCopy".into(), copy_record.clone());
            Ok(None)
        })
        .unwrap();
    let result = turn().unwrap_err();
    if cfg!(feature = "stall-zero-a") {
        assert_eq!(
            result.code,
            wefton_foundation::core_error::ErrorCode::StaleEpoch,
            "{result:?}"
        );
    } else {
        assert_eq!(
            detail(&result, "machine_code").as_deref(),
            Some("linux_executable_binding_unconfirmed"),
            "{result:?}"
        );
    }
    // A failed launch still leaves the review assigned until its verdict.
    cli(&[
        "review",
        "record",
        task,
        "--reviewer",
        reviewer,
        "--verdict",
        "PASS",
        "--summary",
        "checked the file",
        "--request",
        message_id,
        "--actor",
        &format!("agent:{reviewer}"),
        "--project",
        project,
        "--json",
    ]);
    let retire = cli(&[
        "agent",
        "retire",
        reviewer,
        "--project",
        project,
        "--actor",
        "human:test",
    ]);
    assert_eq!(retire["status"], "RETIRED");
    step06::close(&mut install.set);
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_reviewer_workspace_runs_check_and_cannot_write_to_worker() {
    use std::{path::Path, process::Command};
    use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
    use wefton_isolation_backends::bwrap_launch;

    // Not below /tmp, which the sandbox replaces by its own.
    let temp = wefton_testkit::InView::new();
    let root = temp.path().to_owned();
    let copy = root.join("review-copies/assigned/work/files");
    let scratch = root.join("review-copies/assigned/scratch/files");
    let worker = root.join("worker");
    for path in [&copy, &scratch, &worker] {
        std::fs::create_dir_all(path).unwrap();
    }
    let report = "#!/bin/sh\nprintf '%s\\n' worker\n";
    let worker_file = worker.join("check.sh");
    std::fs::write(&worker_file, report).unwrap();
    std::fs::copy(&worker_file, copy.join("check.sh")).unwrap();
    let scratch_mount = LinuxBind {
        source_identity: scratch.to_str().unwrap().into(),
        source: scratch.clone(),
        destination: "/tmp".into(),
        access: LinuxMountAccess::ReadWrite,
    };
    let mounts = bwrap_launch::scoped_mounts(
        &copy,
        None,
        &std::env::current_exe().unwrap(),
        true,
        &[&scratch_mount],
        Path::new("/work"),
    )
    .unwrap();
    let output = Command::new("/usr/bin/bwrap")
        .args(mounts)
        .args([
            "--unshare-net",
            "--clearenv",
            "--chdir",
            "/work",
            "--",
            "/bin/sh",
            "-eu",
            "-c",
        ])
        .arg(
            r#"
            test "$(/bin/pwd)" = /work
            /bin/sh -n ./check.sh
            printf '# review fix\n' >> ./check.sh
            printf 'scratch\n' > /tmp/reviewer-scratch
            if (printf 'forbidden\n' >> "$1") 2>/dev/null; then exit 21; fi
            if (printf 'forbidden\n' >> "/host$1") 2>/dev/null; then exit 22; fi
        "#,
        )
        .arg("review-check")
        .arg(&worker_file)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(worker_file).unwrap(), report);
    assert!(
        std::fs::read_to_string(copy.join("check.sh"))
            .unwrap()
            .ends_with("# review fix\n")
    );
    assert_eq!(
        std::fs::read_to_string(scratch.join("reviewer-scratch")).unwrap(),
        "scratch\n"
    );
}
