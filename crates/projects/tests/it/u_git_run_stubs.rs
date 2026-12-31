#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;

fn open_fixture_graph(graph: &mut wefton_feature_ports::compose::ServiceGraph) {
    use wefton_feature_ports::compose::{
        bind_service, bound_service, open_service_graph, service_handles,
    };
    let handles = service_handles(graph);
    let owner = graph_support::owner();
    for (slot, service) in graph_support::bindings(&owner) {
        if bound_service(&handles, slot).is_err() {
            bind_service(&handles, service).expect("bind fixture slot");
        }
    }
    open_service_graph(graph, &graph_support::deadline()).expect("open fixture graph");
}
#[path = "u_c4_projects_d_project_store.rs"]
mod fixtures;
use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_feature_ports::projects::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
fn test_policy() -> wefton_contracts::platform_policy_records::EffectivePolicy {
    wefton_contracts::platform_policy_records::EffectivePolicy {
        interface_revision: "test".to_string(),
        schema_version: 1,
        request_id: "test".to_string(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".to_string(),
            user_identity: "test".to_string(),
            data_dir_identity: "test".to_string(),
            project_id: None,
        },
        reason_code: "test".to_string(),
        actor_ref: "test".to_string(),
        authorization_revision: 0,
        policy_revision: 0,
        role: "worker".to_string(),
        work_access: "test".to_string(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "test".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "test".to_string(),
        install_identity: "test".to_string(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: wefton_contracts::platform_policy_records::NetworkPolicy {
            mode: wefton_contracts::platform_policy_records::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}
fn authority() -> wefton_contracts::platform_policy_records::GitMetadataAuthority {
    wefton_contracts::platform_policy_records::GitMetadataAuthority {
        authority_ref: "a".into(),
        owner_agent_id: "owner".into(),
        own_branch_ref: "branch".into(),
        expected_head: "head".into(),
        source_repository_identity: "source".into(),
        copy_worktree_identity: "worktree".into(),
        copy_metadata_identity: "metadata".into(),
    }
}

fn deadline() -> wefton_contracts::platform_records::PlatformDeadline {
    wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "test".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    }
}
fn check<T>(value: Result<T, WeftonError>, reason: &str, message: &str, calls: &AtomicUsize) {
    let error = match value {
        Err(error) => error,
        Ok(_) => panic!("expected refusal"),
    };
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(error.message == message, "error message");
    assert!(
        error.details == BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        "error details",
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
#[test]
fn defaults_refuse_without_calling_ports() {
    let calls = Arc::new(AtomicUsize::new(0));
    let store = fixtures::git_stub_store(calls.clone());
    assert_defaults(&store, &calls, None);
}
fn assert_defaults(store: &dyn ProjectService, calls: &AtomicUsize, fs: Option<&AtomicUsize>) {
    let policy = test_policy();
    let authority = authority();
    if let Some(fs) = fs {
        assert_eq!(fs.load(Ordering::SeqCst), 0);
    }
    check(
        store.prepare_worker_git_copy(&WorkerGitCopyRequest {
            repo: None,
            worktree: "work".into(),
            name: None,
            project_id: "project".into(),
            owner_agent_id: "agent".into(),
            policy: policy.clone(),
            max_bytes: 1,
            deadline: deadline(),
            verified_git_folder: None,
        }),
        "git_metadata_copy_unavailable",
        "worker Git copy is unavailable",
        calls,
    );
    if let Some(fs) = fs {
        assert_eq!(fs.load(Ordering::SeqCst), 0);
    }
    check(
        store.hand_back_worker_git(&WorkerGitHandbackRequest {
            authority: authority.clone(),
            policy: policy.clone(),
            target_ref: "ref".into(),
            proposed_head: "head".into(),
            max_object_bytes: 1,
            max_objects: 1,
            max_history_depth: 1,
            max_steps: 1,
            max_quarantine_bytes: 1,
            deadline: deadline(),
        }),
        "git_metadata_handback_unavailable",
        "worker Git hand-back is unavailable",
        calls,
    );
    if let Some(fs) = fs {
        assert_eq!(fs.load(Ordering::SeqCst), 0);
    }
    check(
        store.release_worker_git_copy(&WorkerGitCopyReleaseRequest {
            authority,
            policy,
            force: false,
            deadline: deadline(),
        }),
        "git_metadata_cleanup_unavailable",
        "worker Git copy cleanup is unavailable",
        calls,
    );
    if let Some(fs) = fs {
        assert_eq!(fs.load(Ordering::SeqCst), 0);
    }
    check(
        store.sync_worker_git(&WorkerGitSyncRequest {
            repo: "repo".into(),
            worktree: "work".into(),
            from: "head".into(),
        }),
        "git_metadata_copy_unavailable",
        "worker Git copy is unavailable",
        calls,
    );
    if let Some(fs) = fs {
        assert_eq!(fs.load(Ordering::SeqCst), 0);
    }
}
type Auth<'a> = (
    &'a dyn wefton_feature_ports::isolation::LaunchAuthorization,
    &'a dyn wefton_feature_ports::intake::EffectAuthorization,
);
type Prep = fn(
    &wefton_projects::worktree_alloc::WorktreeAlloc,
    &dyn wefton_state_ports::store::StatePorts,
    Auth<'_>,
    &wefton_projects::worktree_alloc::PrivateGitCopyRequest,
) -> Result<WorkerGitCopy, WeftonError>;
type Release = fn(
    &wefton_projects::worktree_alloc::WorktreeAlloc,
    &dyn wefton_state_ports::store::StatePorts,
    Auth<'_>,
    &WorkerGitCopyReleaseRequest,
) -> Result<WorkerGitCopyRelease, WeftonError>;
type Handback =
    fn(
        &wefton_projects::worktree_sync::WorktreeSync,
        &dyn wefton_state_ports::store::StatePorts,
        Auth<'_>,
        &WorkerGitHandbackRequest,
    ) -> Result<wefton_contracts::platform_policy_records::GitMetadataAuthority, WeftonError>;
type Sync = fn(
    &wefton_projects::project_store::ProjectStore,
    &WorkerGitSyncRequest,
) -> Result<WorkerGitSyncResult, WeftonError>;
#[test]
fn sheet_helper_signatures() {
    let _: Prep = wefton_projects::worktree_alloc::prepare_worker_git_copy;
    let _: Release = wefton_projects::worktree_alloc::release_worker_git_copy;
    let _: Handback = wefton_projects::worktree_sync::hand_back_worker_git;
    let _: Sync = wefton_projects::worktree_sync::sync_worker_git;
}

type Env = wefton_contracts::child_env::ChildEnvironment;
type Runner = dyn wefton_execution_ports::process::GitRunPort;
type Process = dyn wefton_execution_ports::process::ProcessPort;
type Paths = dyn wefton_projects::worktree_share::HostPathProbe;
type WorktreeAllocCtor = fn(
    Arc<Process>,
    Arc<Paths>,
    Env,
    &str,
    Arc<Runner>,
) -> wefton_projects::worktree_alloc::WorktreeAlloc;
type WorktreeSyncCtor = fn(
    Arc<Process>,
    Arc<Paths>,
    Env,
    &str,
    Arc<Runner>,
    Arc<dyn ProjectService>,
) -> wefton_projects::worktree_sync::WorktreeSync;
type GitRunFn = fn(
    &Runner,
    &std::path::Path,
    &[String],
    &Env,
    Option<&[u8]>,
    &wefton_foundation::git_repo::GitRepo,
) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError>;
#[test]
fn runner_and_constructor_signatures() {
    let _: WorktreeAllocCtor = wefton_projects::worktree_alloc::worktree_alloc;
    let _: WorktreeSyncCtor = wefton_projects::worktree_sync::worktree_sync;
    let _: GitRunFn = <Runner as wefton_execution_ports::process::GitRunPort>::run_git;
}

struct UnusedPort;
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
unused_port!(clock::ClockPort {
    fn now() -> std::time::SystemTime;
    fn sleep(_ms: u64);
    fn reconcile_clock(_clock: &policy::OperationClock) -> R<policy::ClockReconcileResult>;
});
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

struct RecordingFs(AtomicUsize);
impl RecordingFs {
    fn fail<T>(&self) -> Result<T, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unexpected filesystem call".into(),
            details: BTreeMap::new(),
        })
    }
}
impl wefton_state_ports::filesystem::FilesystemPort for RecordingFs {
    fn entry_stat(&self, _: &std::path::Path) -> R<wefton_state_ports::filesystem::EntryStat> {
        self.fail()
    }
    fn real_path(&self, _: &std::path::Path) -> R<std::path::PathBuf> {
        self.fail()
    }
    fn readable_dir(&self, _: &std::path::Path) -> R<bool> {
        self.fail()
    }
    fn checked_path(
        &self,
        _: &std::path::Path,
        _: bool,
    ) -> R<Box<dyn wefton_state_ports::filesystem::PinnedEntry>> {
        self.fail()
    }
    fn acquire(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> R<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>> {
        self.fail()
    }
    fn allocate_disposable_copy(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
        _: &std::path::Path,
        _: &std::path::Path,
    ) -> R<wefton_state_ports::filesystem::DisposableCopy> {
        self.fail()
    }
}

struct RecordingState {
    inner: Arc<dyn wefton_state_ports::store::StatePorts>,
    fs: Arc<RecordingFs>,
}
impl wefton_state_ports::store::StatePorts for RecordingState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.inner.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &*self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(&self, id: &str) -> R<&dyn wefton_state_ports::store::StorePort> {
        self.inner.project_store(id)
    }
}

#[test]
fn construct_and_sync_stub_do_not_call_injected_ports() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let ports = Arc::new(fixtures::GitPorts(calls.clone()));
    let fs = Arc::new(RecordingFs(AtomicUsize::new(0)));
    let unused = Arc::new(UnusedPort);
    let state = wefton_state_ports::compose::StateInputs {
        state: Arc::new(RecordingState {
            inner: fixtures::stubs::stub_state(fixtures::fixture_state()),
            fs: fs.clone(),
        }),
        filesystem: fs.clone(),
        folder_guard: unused.clone(),
        token_issuer: unused.clone(),
        token_verifier: unused.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: "/fixture/data".into(),
    };
    let execution = wefton_execution_ports::compose::ExecutionInputs {
        process: ports.clone(),
        probe: unused.clone(),
        backend: ports.clone(),
        verification_probe: None,
        retained_backend: None,
        registration: unused.clone(),
        http: unused.clone(),
        clock: unused.clone(),
        platform_scope: records::PlatformScope {
            os: "linux".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        },
        transports: Vec::new(),
        status_exclusion: unused.clone(),
        child_environment: [("GIT_A".into(), "value".into())].into_iter().collect(),
        git_run: ports,
        runner_host: unused.clone(),
        os_events: unused.clone(),
        runtime_probe_inputs: unused,
    };
    let mut graph = service_graph(1).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    bind_service(
        &handles,
        BoundService::Agents(fixtures::stubs::stub_agents(fixtures::fixture_agents())),
    )
    .expect("agents");
    wefton_projects::project_store::construct(&state, &execution, &handles).expect("construct");
    open_fixture_graph(&mut graph);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs.0.load(Ordering::SeqCst), 0);
    let BoundService::Projects(projects) =
        bound_service(&handles, ServiceSlot::Projects).expect("projects")
    else {
        panic!("projects slot")
    };
    assert_defaults(&*projects, &calls, Some(&fs.0));
    assert_eq!(fs.0.load(Ordering::SeqCst), 0);
    let store = fixtures::git_stub_store(calls.clone());
    check(
        wefton_projects::worktree_sync::sync_worker_git(
            &store,
            &WorkerGitSyncRequest {
                repo: "repo".into(),
                worktree: "work".into(),
                from: "head".into(),
            },
        ),
        "git_metadata_copy_unavailable",
        "worker Git copy is unavailable",
        &calls,
    );
    assert_eq!(fs.0.load(Ordering::SeqCst), 0);
}

struct RecordingProbe(Arc<RecordingFs>);
impl wefton_projects::worktree_share::HostPathProbe for RecordingProbe {
    fn real_path(&self, _: &str) -> R<Option<String>> {
        self.0.fail()
    }
    fn is_directory(&self, _: &str) -> bool {
        self.0.0.fetch_add(1, Ordering::SeqCst);
        false
    }
}

#[test]
fn direct_construction_and_helper_stubs_do_not_call_ports() {
    let calls = Arc::new(AtomicUsize::new(0));
    let ports = Arc::new(fixtures::GitPorts(calls.clone()));
    let fs = Arc::new(RecordingFs(AtomicUsize::new(0)));
    let probe = Arc::new(RecordingProbe(fs.clone()));
    let unused = Arc::new(UnusedPort);
    let state = Arc::new(RecordingState {
        inner: fixtures::stubs::stub_state(fixtures::fixture_state()),
        fs: fs.clone(),
    });
    let store = wefton_projects::project_store::project_store(
        state.clone(),
        fixtures::stubs::stub_agents(fixtures::fixture_agents()),
        unused.clone(),
        unused,
        (ports.clone(), ports.clone()),
        (ports.clone(), ports.clone()),
        (
            ports.clone(),
            (probe.clone(), Env::new(), "linux".into(), ports.clone()),
        ),
    );
    let allocate = wefton_projects::worktree_alloc::worktree_alloc;
    let alloc = allocate(
        ports.clone(),
        probe.clone(),
        Env::new(),
        "linux",
        ports.clone(),
    );
    let make_sync = wefton_projects::worktree_sync::worktree_sync;
    let sync = make_sync(
        ports.clone(),
        probe,
        Env::new(),
        "linux",
        ports.clone(),
        Arc::new(store.clone()),
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs.0.load(Ordering::SeqCst), 0);
    let policy = test_policy();
    let authority = authority();
    let auth = (
        &*ports as &dyn wefton_feature_ports::isolation::LaunchAuthorization,
        &*ports as &dyn wefton_feature_ports::intake::EffectAuthorization,
    );
    let refused = wefton_projects::worktree_alloc::prepare_worker_git_copy(
        &alloc,
        &*state,
        auth,
        &wefton_projects::worktree_alloc::PrivateGitCopyRequest {
            actor: "human:test".into(),
            repo: "/repo".into(),
            worktree: "work".into(),
            name: None,
            project_id: "project".into(),
            owner_agent_id: "agent".into(),
            source: wefton_projects::worktree_alloc::WorkerSourceRecord {
                toplevel: "/repo".into(),
                common_dir: "/repo/.git".into(),
                head: "head".into(),
                branch: "main".into(),
            },
            verified_git_folder: None,
            write_roots: Vec::new(),
        },
    );
    assert!(refused.is_err_and(|e| e.message == "worker Git copy refused"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let release = wefton_projects::worktree_alloc::release_worker_git_copy(
        &alloc,
        &*state,
        auth,
        &WorkerGitCopyReleaseRequest {
            authority: authority.clone(),
            policy: policy.clone(),
            force: false,
            deadline: deadline(),
        },
    );
    assert!(release.is_err_and(|error| error.code == ErrorCode::Forbidden));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs.0.load(Ordering::SeqCst), 0);
    check(
        wefton_projects::worktree_sync::hand_back_worker_git(
            &sync,
            &*state,
            auth,
            &WorkerGitHandbackRequest {
                authority,
                policy,
                target_ref: "ref".into(),
                proposed_head: "head".into(),
                max_object_bytes: 1,
                max_objects: 1,
                max_history_depth: 1,
                max_steps: 1,
                max_quarantine_bytes: 1,
                deadline: deadline(),
            },
        ),
        "git_metadata_handback_unavailable",
        "worker Git hand-back is unavailable",
        &calls,
    );
    assert_eq!(fs.0.load(Ordering::SeqCst), 0);
    check(
        wefton_projects::worktree_sync::sync_worker_git(
            &store,
            &WorkerGitSyncRequest {
                repo: "repo".into(),
                worktree: "work".into(),
                from: "head".into(),
            },
        ),
        "git_metadata_copy_unavailable",
        "worker Git copy is unavailable",
        &calls,
    );
    assert_eq!(fs.0.load(Ordering::SeqCst), 0);
}
