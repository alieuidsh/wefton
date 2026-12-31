use super::*;

pub(super) struct UnusedPort;
use wefton_contracts::{
    activity_event, platform_policy_records as policy, platform_records as records,
    platform_recovery_records as recovery, platform_tree_records as tree, turn_contract,
};
use wefton_execution_ports::{
    clock, http, isolation_backend as backend, os_events, platform, process, runner_host,
};
type R<T> = Result<T, WeftonError>;
macro_rules! unused_port {
    ($trait:path { $(fn $name:ident ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)* }) => {
        impl $trait for UnusedPort {
            $(fn $name(&self, $($arg: $ty),*) $(-> $ret)? { panic!("unused test port") })*
        }
    };
}
unused_port!(process::ProcessPort {
    fn wait_exit(_tree: &tree::ProcessTreeIdentity,
        _deadline: &records::PlatformDeadline)
        -> R<Option<process::ChildExit>>;
    fn spawn_detached(_request: &process::ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity>;
    fn spawn(_request: &process::ProcessSpawnRequest) -> R<process::ChildHandle>;
    fn check_fresh_identity(_request: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult>;
    fn sample_activity(_tree: &tree::ProcessTreeIdentity)
        -> R<activity_event::ProcessActivitySample>;
    fn close_tree(_request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult>;
});
unused_port!(process::LocalProbePort {
    fn probe_local_executable(_request: &process::LocalProbeRequest)
        -> R<process::LocalProbeResult>;
    fn is_pid_alive(_pid: u32) -> R<bool>;
});
unused_port!(process::StatusExclusionPort {
    fn exclude_from_status(_repo: &std::path::Path, _entry: &str,
_git: &wefton_foundation::git_repo::GitRepo) -> process::StatusExcludeOutcome;
});
unused_port!(backend::IsolationBackend {
    fn engine_command(_argv: &[String],
        _timeout: std::time::Duration)
        -> R<(i32,
        Vec<u8>,
        Vec<u8>)>;
    fn probe(_request: &records::BackendProbeRequest) -> R<records::BackendProbeResult>;
    fn spawn(_request: &records::BackendSpawnRequest) -> records::BackendLaunchResult;
    fn network_apply(_request: &records::NetworkApplyRequest) -> R<backend::NetworkApplyResult>;
    fn exec_bounded(_request: &records::BoundedExecRequest) -> R<backend::BoundedExecResult>;
});
unused_port!(platform::RegistrationPort {
    fn plan(_request: &platform::RegistrationPlanRequest) -> R<recovery::RegistrationResult>;
    fn apply(_request: &platform::RegistrationApplyRequest,
        _claim: &tree::LifecycleClaim)
        -> R<recovery::RegistrationResult>;
    fn disable(_request: &platform::RegistrationDisableRequest,
        _claim: &tree::LifecycleClaim)
        -> R<recovery::RegistrationResult>;
    fn remove(_request: &platform::RegistrationRemoveRequest,
        _claim: &tree::LifecycleClaim)
        -> R<recovery::RegistrationResult>;
});
unused_port!(http::HttpPort {
    fn transfer_from_hosts(_request: &http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn turn_contract::CancellationState>)
        -> R<http::HttpTransferResult>;
    fn transfer(_request: &http::HttpTransferRequest) -> R<http::HttpTransferResult>;
});
impl clock::ClockPort for UnusedPort {
    fn now(&self) -> std::time::SystemTime {
        UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, _: &policy::OperationClock) -> R<policy::ClockReconcileResult> {
        Err(fixture_error())
    }
}
unused_port!(runner_host::RunnerHostPort {
    fn daemon_spawn_request(_project_id: &str) -> R<process::ProcessSpawnRequest>;
    fn self_pid() -> R<u32>;
    fn process_start_identity(_pid: u32,
        _timeout: std::time::Duration)
        -> R<Option<std::time::SystemTime>>;
    fn terminate_tree(_pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: runner_host::RunnerTerminationPolicy,
        _timeout: std::time::Duration)
        -> R<runner_host::RunnerTerminationOutcome>;
});
unused_port!(os_events::OsEventSource {
    fn observe_clock(_clock: &policy::OperationClock) -> R<policy::OperationClock>;
    fn run(_scope: &records::PlatformScope,
        _deadline: &records::PlatformDeadline,
        _on_event: &mut dyn FnMut(recovery::LifecycleEvent))
        -> R<()>;
});

unused_port!(wefton_state_ports::filesystem::LocalFolderGuard {
    fn assert_local_folder(_folder: &std::path::Path) -> R<()>;
});
unused_port!(wefton_state_ports::credentials::AgentTokenIssuer {
    fn issue_agent_token(_agent_id: &str, _project_id: &str, _ttl_seconds: u64) -> R<String>;
});
unused_port!(wefton_state_ports::credentials::AgentTokenVerifier {
    fn verify_agent_token(_token: &str) -> R<wefton_state_ports::credentials::AgentTokenClaims>;
});
unused_port!(wefton_execution_ports::transport::RuntimeProbeInputPort {
    fn context(_runtime_id: &str) -> R<wefton_contracts::usage_records::RuntimeProbeContextInput>;
});

impl process::GitRunPort for UnusedPort {
    fn run_git(
        &self,
        _: &Path,
        _: &[String],
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<process::GitRunOutput> {
        Err(fixture_error())
    }
}

#[derive(Default)]
pub(super) struct Faults {
    pub(super) recheck: bool,
    pub(super) acquire: bool,
    pub(super) release: bool,
    pub(super) open: i64,
}

pub(super) fn recheck_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "pin recheck failed".into(),
        details: BTreeMap::new(),
    }
}

pub(super) struct MaintenanceLock(pub(super) Rig);
impl AdvisoryLock for MaintenanceLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let mut memory = self.0.0.lock().unwrap();
        memory.maintenance_locked = false;
        if memory.faults.release {
            return Err(fixture_error());
        }
        Ok(())
    }
}

use wefton_feature_ports::{models as mo, projects as pr};
use wefton_foundation::core_error::JsonNumber;
pub(super) fn resolved_policy() -> JsonValue {
    let days = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let retention = BTreeMap::from([
        ("run_log_days".to_string(), days(14)),
        ("temp_days".to_string(), days(7)),
        ("reports_days".to_string(), days(90)),
        ("reports_max_mb".to_string(), days(200)),
        ("review_copies_retained_days".to_string(), days(14)),
        ("review_copies_retained_max_mb".to_string(), days(2048)),
    ]);
    let limits = BTreeMap::from([("retention".to_string(), JsonValue::Object(retention))]);
    JsonValue::Object(BTreeMap::from([(
        "limits".to_string(),
        JsonValue::Object(limits),
    )]))
}
pub(super) struct Project(pub(super) R<JsonValue>);
impl Project {
    pub(super) fn empty() -> Self {
        let days = |value| JsonValue::Number(JsonNumber::Unsigned(value));
        let retention = BTreeMap::from([
            ("run_log_days".to_string(), days(14)),
            ("temp_days".to_string(), days(7)),
            ("reports_days".to_string(), days(90)),
            ("reports_max_mb".to_string(), days(200)),
            ("review_copies_retained_days".to_string(), days(14)),
            ("review_copies_retained_max_mb".to_string(), days(2048)),
        ]);
        Self(Ok(JsonValue::Object(BTreeMap::from([(
            "retention".to_string(),
            JsonValue::Object(retention),
        )]))))
    }
}
impl pr::ProjectService for Project {
    fn projects(&self) -> R<Vec<pr::ProjectRecord>> {
        Err(fixture_error())
    }
    fn worktrees(&self, _: &str) -> R<Vec<pr::WorktreeRecord>> {
        Err(fixture_error())
    }
    fn select_environment(&self, _: &str) -> R<pr::EnvironmentSelection> {
        Err(fixture_error())
    }
    fn set_sandbox(
        &self,
        _: &pr::SandboxSetRequest,
        _: Option<&mut pr::SandboxMutation>,
    ) -> R<pr::ProjectSandbox> {
        Err(fixture_error())
    }
    fn active_worktree_count(&self, _: &str) -> R<usize> {
        Err(fixture_error())
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> R<pr::ProjectRecord> {
        Err(fixture_error())
    }
    fn get_project(&self, id: &str) -> R<pr::ProjectRecord> {
        assert_eq!(id, "p");
        Ok(pr::ProjectRecord {
            id: "p".into(),
            name: "project".into(),
            repo: None,
            policy: resolved_policy(),
            created_at: UNIX_EPOCH,
        })
    }
    fn effective_project_limits(&self, _: &str) -> R<JsonValue> {
        self.0.clone()
    }
}
pub(super) struct Model(pub(super) bool);
impl mo::ModelService for Model {
    fn catalog(&self) -> R<Vec<mo::CatalogEntry>> {
        Err(fixture_error())
    }
    fn provider_identity(&self, _: &str) -> R<mo::CatalogEntry> {
        Err(fixture_error())
    }
    fn route(&self, _: &str) -> R<mo::RoutePolicy> {
        Err(fixture_error())
    }
    fn cost_policy(&self) -> R<mo::CostPolicy> {
        Err(fixture_error())
    }
    fn sync(&self, _: &mo::SyncRequest) -> R<mo::ModelSyncSummary> {
        if self.0 {
            return Err(fixture_error());
        }
        Ok(mo::ModelSyncSummary {
            counts: mo::SyncCounts {
                added: 0,
                updated: 0,
                unchanged: 0,
                not_supported: 0,
                failed: 0,
            },
            applied: false,
            error: None,
            missing: vec![],
            runtimes: vec![],
        })
    }
    fn sync_scheduled(&self, _: &str) -> R<mo::ModelSyncSummary> {
        self.sync(&mo::SyncRequest {
            project_id: String::new(),
            actor: "system:maintenance".into(),
            apply: true,
            dry_run: false,
            now: std::time::SystemTime::UNIX_EPOCH,
            mark_reminded: false,
            verbose: false,
            automatic_trigger: None,
            per_runtime_discovery: false,
        })
    }
    fn model_policy(&self, _: Option<&str>) -> R<JsonValue> {
        Err(fixture_error())
    }
}

fn inputs(
    rig: &Rig,
) -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
) {
    let unused = Arc::new(UnusedPort);
    let state = wefton_state_ports::compose::StateInputs {
        state: Arc::new(rig.clone()),
        filesystem: Arc::new(rig.clone()),
        folder_guard: unused.clone(),
        token_issuer: unused.clone(),
        token_verifier: unused.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: "data".into(),
    };
    let execution = wefton_execution_ports::compose::ExecutionInputs {
        process: Arc::new(rig.clone()),
        probe: unused.clone(),
        backend: unused.clone(),
        retained_backend: None,
        verification_probe: None,
        registration: unused.clone(),
        http: unused.clone(),
        clock: unused.clone(),
        platform_scope: records::PlatformScope {
            os: "linux".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        },
        transports: vec![],
        status_exclusion: unused.clone(),
        child_environment: Default::default(),
        git_run: unused.clone(),
        runner_host: unused.clone(),
        os_events: unused.clone(),
        runtime_probe_inputs: unused,
    };
    (state, execution)
}

#[test]
fn r15_construct_binds_maintenance_slot() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
    };
    let rig = Rig::fixture();
    let (state, execution) = inputs(&rig);
    let graph = service_graph(1).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let error =
        wefton_maintenance::ops_maintenance::construct(&state, &execution, &handles).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    let owner = graph_support::owner();
    bind_service(&handles, BoundService::Agents(Arc::new(rig))).unwrap();
    bind_service(&handles, BoundService::Messages(owner)).unwrap();
    wefton_maintenance::ops_maintenance::construct(&state, &execution, &handles).unwrap();
    assert!(matches!(
        bound_service(&handles, ServiceSlot::Maintenance).unwrap(),
        BoundService::Maintenance(_)
    ));
}

#[test]
fn r15_pass_recovers_before_retention() {
    use wefton_maintenance::ops_maintenance::{
        MaintenancePassRequest, maintenance_coordinator, run_maintenance_pass,
    };
    use wefton_maintenance::ops_retention_data::{DataRetentionRequest, prune_data_dir};
    let rig = Rig::fixture();
    {
        let mut m = rig.0.lock().unwrap();
        m.directories.insert(PathBuf::from("data/runs"));
        m.files
            .insert(PathBuf::from("data/runs/run.log"), b"log".to_vec());
        m.files.insert(
            PathBuf::from("data/runs/run.json"),
            format!(
                r#"{{"projectId":"p","agentId":"{}","state":"done"}}"#,
                id('d')
            )
            .into_bytes(),
        );
        m.retention_owned = true;
        m.retention_crash = true;
    }
    let now = UNIX_EPOCH + Duration::from_secs(15 * 86_400);
    let project = pr::ProjectService::get_project(&Project::empty(), "p").unwrap();
    let request = DataRetentionRequest {
        data_dir: "data".into(),
        project,
        actor: "human:owner".into(),
        dry_run: false,
        now,
    };
    assert_eq!(
        prune_data_dir(&rig, &rig, &request).unwrap_err().code,
        ErrorCode::Unsupported
    );
    {
        let mut m = rig.0.lock().unwrap();
        assert_eq!(m.records["retention-intents"].len(), 1);
        assert!(!m.records.contains_key("retention-outcomes"));
        m.retention_crash = false;
        m.log.clear();
        m.files
            .insert(PathBuf::from("data/runs/new.log"), b"new".to_vec());
        m.files.insert(
            PathBuf::from("data/runs/new.json"),
            format!(
                r#"{{"projectId":"p","agentId":"{}","state":"done"}}"#,
                id('d')
            )
            .into_bytes(),
        );
    }
    let owner = graph_support::owner();
    let coordinator = maintenance_coordinator(
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        (
            owner.clone(),
            Arc::new(Model(false)),
            Arc::new(UnusedPort),
            owner.clone(),
        ),
        Arc::new(Project::empty()),
        owner.clone(),
        owner,
        Arc::new(UnusedPort),
    );
    let result = run_maintenance_pass(
        &coordinator,
        &MaintenancePassRequest {
            data_dir: "data".into(),
            project_id: "p".into(),
            actor: "human:owner".into(),
            apply_models: false,
            now,
        },
    )
    .unwrap();
    let m = rig.0.lock().unwrap();
    assert_eq!(m.records["retention-outcomes"].len(), 2);
    assert_eq!(
        m.records["retention-outcomes"][0].fields["removed"],
        JsonValue::Array(vec![string("runs/run.log")])
    );
    assert_eq!(
        m.records["retention-outcomes"][1].fields["removed"],
        JsonValue::Array(vec![string("runs/new.log")])
    );
    assert_eq!(result.retention.unwrap().data.counts["pruned"].records, 2);
    let first_outcome = m
        .log
        .iter()
        .position(|v| v == "retention-outcomes")
        .unwrap();
    let new_intent = m.log.iter().position(|v| v == "retention-intents").unwrap();
    assert!(first_outcome < new_intent);
    assert!(!m.files.contains_key(Path::new("data/runs/new.log")));
    assert!(!m.files.contains_key(Path::new("data/runs/run.log")));
    assert!(!m.maintenance_locked);
}

#[test]
fn r15_pass_continues_retention_after_model_sync_error() {
    use wefton_maintenance::ops_maintenance::{
        MaintenancePassRequest, maintenance_coordinator, run_maintenance_pass,
    };
    let rig = Rig::fixture();
    {
        let mut m = rig.0.lock().unwrap();
        m.directories.insert(PathBuf::from("data/runs"));
        m.files
            .insert(PathBuf::from("data/runs/run.log"), b"log".to_vec());
        m.files.insert(
            PathBuf::from("data/runs/run.json"),
            format!(
                r#"{{"projectId":"p","agentId":"{}","state":"done"}}"#,
                id('d')
            )
            .into_bytes(),
        );
        m.retention_owned = true;
    }
    let owner = graph_support::owner();
    let coordinator = maintenance_coordinator(
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        (
            owner.clone(),
            Arc::new(Model(true)),
            Arc::new(UnusedPort),
            owner.clone(),
        ),
        Arc::new(Project::empty()),
        owner.clone(),
        owner,
        Arc::new(UnusedPort),
    );
    let result = run_maintenance_pass(
        &coordinator,
        &MaintenancePassRequest {
            data_dir: "data".into(),
            project_id: "p".into(),
            actor: "human:owner".into(),
            apply_models: true,
            now: UNIX_EPOCH + Duration::from_secs(15 * 86_400),
        },
    )
    .unwrap();
    assert_eq!(result.models, None);
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(result.retention.unwrap().data.counts["pruned"].records, 1);
    let m = rig.0.lock().unwrap();
    assert!(!m.files.contains_key(Path::new("data/runs/run.log")));
    assert_eq!(m.records["retention-outcomes"].len(), 1);
    assert!(!m.maintenance_locked);
}
