use crate::common::{
    CallCounter, FakeAudit, FakeCredentials, FakeEngine, FakeFilesystem, FakeSignin, FakeState,
    FakeStore, FakeUpdates, deadline, policy_with_revision, port_err, sample_spawn_request, scope,
};

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_policy_records::InstallationLease;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, LeaseResult, LeaseStatus, PolicyDecisionStatus, RecoveryPolicyRequest,
};
use wefton_contracts::platform_records::{BackendProbeStatus, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{TreeLivenessRequest, TreeLivenessResult};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_feature_ports::isolation::{IsolationService, LaunchAuthorization};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

struct FakePolicy;

struct FakeProjects;

struct FakeLifecycle;

impl wefton_feature_ports::policy::PolicyService for FakePolicy {
    fn approval(
        &self,
        _action: &str,
    ) -> Result<wefton_feature_ports::policy::ApprovalDecision, WeftonError> {
        Err(port_err())
    }

    fn guard(
        &self,
        _action: &str,
    ) -> Result<wefton_feature_ports::policy::GuardDecision, WeftonError> {
        Err(port_err())
    }

    fn presets(&self) -> Result<Vec<wefton_feature_ports::policy::PolicyPreset>, WeftonError> {
        Err(port_err())
    }

    fn call_policy(
        &self,
        _preset_id: &str,
    ) -> Result<wefton_feature_ports::policy::PolicyPreset, WeftonError> {
        Err(port_err())
    }

    fn request_approval(
        &self,
        _project_id: &str,
        _actor: &str,
        _action: &str,
        _scope: Option<&str>,
        _rationale: &str,
        _expires_in_ms: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }

    fn list_approvals(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        Err(port_err())
    }

    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }

    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }
}

impl wefton_feature_ports::projects::ProjectService for FakeProjects {
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
        Err(port_err())
    }

    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> {
        Err(port_err())
    }

    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> {
        Err(port_err())
    }

    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> {
        Err(port_err())
    }

    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(port_err())
    }

    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<wefton_foundation::core_error::JsonValue>,
        _actor: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Err(port_err())
    }

    fn get_project(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Err(port_err())
    }

    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }
}

impl wefton_feature_ports::lifecycle::LifecycleService for FakeLifecycle {
    fn register_tree(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError> {
        Err(port_err())
    }

    fn acquire_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(port_err())
    }

    fn release_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(port_err())
    }

    fn liveness(&self, _request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        Err(port_err())
    }

    fn close(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(port_err())
    }
}

#[test]
fn i08_authorize_current_policy() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let policy = policy_with_revision(7, 3);
    let got = LaunchAuthorization::authorize(&coord, &policy).unwrap();
    assert_eq!(got.status, PolicyDecisionStatus::Unconfirmed);
    assert_eq!(got.effective_policy_revision, 7);
}

#[test]
fn i08_recovery_same_revisions_authorized() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let request = RecoveryPolicyRequest {
        interface_revision: "i08".to_string(),
        schema_version: 1,
        request_id: "r".to_string(),
        scope: scope(),
        reason_code: "recovery".to_string(),
        policy: policy_with_revision(7, 3),
        saved_policy_revision: 7,
        saved_authorization_revision: 3,
        checkpoint_ref: "cp".to_string(),
        deadline: deadline(),
    };
    let got = LaunchAuthorization::authorize_recovery(&coord, &request).unwrap();
    assert_eq!(got.status, PolicyDecisionStatus::Authorized);
    assert_eq!(got.effective_policy_revision, 7);
}

#[test]
fn i08_recovery_policy_revision_changed() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let request = RecoveryPolicyRequest {
        interface_revision: "i08".to_string(),
        schema_version: 1,
        request_id: "r".to_string(),
        scope: scope(),
        reason_code: "recovery".to_string(),
        policy: policy_with_revision(7, 3),
        saved_policy_revision: 6,
        saved_authorization_revision: 3,
        checkpoint_ref: "cp".to_string(),
        deadline: deadline(),
    };
    let got = LaunchAuthorization::authorize_recovery(&coord, &request).unwrap();
    assert_eq!(got.status, PolicyDecisionStatus::ChangedRequiresReconcile);
    assert_eq!(got.effective_policy_revision, 7);
}

#[test]
fn i08_recovery_authorization_revision_changed() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let request = RecoveryPolicyRequest {
        interface_revision: "i08".to_string(),
        schema_version: 1,
        request_id: "r".to_string(),
        scope: scope(),
        reason_code: "recovery".to_string(),
        policy: policy_with_revision(7, 3),
        saved_policy_revision: 7,
        saved_authorization_revision: 2,
        checkpoint_ref: "cp".to_string(),
        deadline: deadline(),
    };
    let got = LaunchAuthorization::authorize_recovery(&coord, &request).unwrap();
    assert_eq!(got.status, PolicyDecisionStatus::ChangedRequiresReconcile);
    assert_eq!(got.effective_policy_revision, 7);
}

#[test]
fn authorize_launch_policy_cases() {
    struct Case {
        name: &'static str,
        rev: u64,
        auth_rev: u64,
        want_rev: u64,
    }
    const CASES: &[Case] = &[
        Case {
            name: "i08_authorize_launch_decides_request_policy",
            rev: 7,
            auth_rev: 3,
            want_rev: 7,
        },
        Case {
            name: "e_authorize_launch_policy_revision_zero",
            rev: 0,
            auth_rev: 0,
            want_rev: 0,
        },
        Case {
            name: "e_authorize_launch_probe_supported",
            rev: 7,
            auth_rev: 3,
            want_rev: 7,
        },
    ];
    for case in CASES {
        let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
        let request = sample_spawn_request(policy_with_revision(case.rev, case.auth_rev));
        let got = IsolationService::authorize_launch(&coord, &request)
            .unwrap_or_else(|err| panic!("case {} unexpectedly failed: {err:?}", case.name));
        assert_eq!(
            got.status,
            PolicyDecisionStatus::Unconfirmed,
            "case {}",
            case.name
        );
        assert_eq!(
            got.effective_policy_revision, case.want_rev,
            "case {}",
            case.name
        );
    }
}

#[test]
fn i18_launch_refused_when_probe_unsupported() {
    for status in [
        BackendProbeStatus::Unsupported,
        BackendProbeStatus::Unconfirmed,
    ] {
        let (coord, engine) = sample_coordinator(status);
        let request = sample_spawn_request(policy_with_revision(7, 3));
        let err = IsolationService::authorize_launch(&coord, &request).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(*engine.spawn_calls.0.lock().unwrap(), 0);
    }
}

#[test]
fn e_authorize_policy_revision_zero() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let got = LaunchAuthorization::authorize(&coord, &policy_with_revision(0, 0)).unwrap();
    assert_eq!(got.status, PolicyDecisionStatus::Unconfirmed);
    assert_eq!(got.effective_policy_revision, 0);
}

#[test]
fn e_recovery_zero_revisions_authorized() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let request = RecoveryPolicyRequest {
        interface_revision: "i08".to_string(),
        schema_version: 1,
        request_id: "r".to_string(),
        scope: scope(),
        reason_code: "recovery".to_string(),
        policy: policy_with_revision(0, 0),
        saved_policy_revision: 0,
        saved_authorization_revision: 0,
        checkpoint_ref: "cp".to_string(),
        deadline: deadline(),
    };
    let got = LaunchAuthorization::authorize_recovery(&coord, &request).unwrap();
    assert_eq!(got.status, PolicyDecisionStatus::Authorized);
    assert_eq!(got.effective_policy_revision, 0);
}

#[test]
fn e_prepare_mount_staged() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let plan = wefton_feature_ports::isolation::MountPlan;
    let err = IsolationService::prepare_mount(&coord, &plan)
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "prepare_mount not available in this build");
}

#[test]
fn e_credential_context_project_empty() {
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let err = IsolationService::credential_context(&coord, "")
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(
        err.message,
        "credential_context not available in this build"
    );
}

fn sample_coordinator(
    status: BackendProbeStatus,
) -> (
    wefton_isolation::launch::IsolationCoordinator,
    Arc<FakeEngine>,
) {
    let engine = Arc::new(FakeEngine {
        probe_calls: CallCounter(Arc::new(Mutex::new(0))),
        spawn_calls: CallCounter(Arc::new(Mutex::new(0))),
        probe_status: Arc::new(Mutex::new(status)),
    });
    let backend: Arc<dyn IsolationBackend> = Arc::clone(&engine) as Arc<dyn IsolationBackend>;
    let coord = wefton_isolation::launch::isolation_coordinator(
        backend,
        Arc::new(FakeState {
            store: FakeStore::new(),
            audit: FakeAudit::new(),
            fs: Arc::new(FakeFilesystem::new(PathBuf::from("/d"))),
            credentials: Arc::new(FakeCredentials {
                acquire_calls: Arc::new(Mutex::new(0)),
                save_calls: Arc::new(Mutex::new(0)),
                with_secret_calls: Arc::new(Mutex::new(0)),
            }),
        }),
        Arc::new(FakeSignin {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        }),
        Arc::new(FakePolicy),
        Arc::new(FakeProjects),
        Arc::new(FakeUpdates {
            calls: CallCounter(Arc::new(Mutex::new(0))),
            last_request: Arc::new(Mutex::new(None)),
            answer: Arc::new(Mutex::new(Ok(LeaseResult {
                interface_revision: String::new(),
                schema_version: 0,
                request_id: String::new(),
                scope: scope(),
                reason_code: String::new(),
                status: LeaseStatus::Granted,
                lease: None,
                owner_ref: None,
                operation_ref: None,
            }))),
        }),
        Arc::new(FakeLifecycle),
    );
    (coord, engine)
}

#[test]
fn current_policy_owner_checks_all_fields_and_fails_closed() {
    struct Owner(EffectivePolicy);
    impl wefton_isolation::current_policy::CurrentPolicy for Owner {
        fn current(
            &self,
            _: &PlatformScope,
            _: &wefton_execution_ports::transport::LaunchScope,
        ) -> Result<EffectivePolicy, WeftonError> {
            Ok(self.0.clone())
        }
    }
    let policy = policy_with_revision(7, 3);
    let mut stored = policy.clone();
    stored.request_id = "stored-policy".into();
    stored.reason_code = "stored-policy".into();
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let coord = coord.with_current_policy(Arc::new(Owner(stored)));
    let launch = wefton_execution_ports::transport::LaunchScope {
        project_id: "p".into(),
        agent_id: "a".into(),
        session_id: "s".into(),
        mode: wefton_execution_ports::transport::RuntimeWriteAccess::Write,
    };
    assert_eq!(
        LaunchAuthorization::authorize_scoped(&coord, &policy, &launch)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
}

#[test]
#[rustfmt::skip]
fn retained_authorization_passes_the_session_owner_and_fails_closed() {
    use wefton_feature_ports::isolation::RetainedLaunchOwner;
    use wefton_contracts::platform_tree_records::WorkIdentity;
    use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
    struct Retained(WorkIdentity);
    impl RetainedLaunchOwner for Retained {
        fn work(&self) -> &WorkIdentity { &self.0 }
        fn lease_id(&self) -> &str { "retained-lease" }
        fn verify(&self, _: &PlatformScope, _: &LaunchScope, _: &InstallationLease) -> Result<(), WeftonError> { Ok(()) }
    }
    struct Resolver(EffectivePolicy);
    impl wefton_isolation::current_policy::CurrentPolicy for Resolver {
        fn current(&self, _: &PlatformScope, _: &LaunchScope) -> Result<EffectivePolicy, WeftonError> { Err(port_err()) }
        fn current_retained(&self, _: &PlatformScope, launch: &LaunchScope, owner: &dyn RetainedLaunchOwner, limit: &PlatformDeadline) -> Result<EffectivePolicy, WeftonError> {
            assert_eq!(owner.lease_id(), "retained-lease");
            assert_eq!(owner.work().session_id, launch.session_id);
            assert_eq!(limit.remaining_ms, deadline().remaining_ms);
            Ok(self.0.clone())
        }
    }
    let policy = policy_with_revision(7, 3);
    let work = sample_spawn_request(policy.clone()).work;
    let launch = LaunchScope { project_id: work.project_id.clone(), agent_id: work.agent_id.clone(), session_id: work.session_id.clone(), mode: RuntimeWriteAccess::Write };
    let owner = Retained(work);
    let (empty, _) = sample_coordinator(BackendProbeStatus::Supported);
    assert_eq!(empty.authorize_retained(&policy, &launch, &owner, &deadline()).unwrap().status, PolicyDecisionStatus::Unconfirmed);
    let bound = empty.with_current_policy(Arc::new(Resolver(policy.clone())));
    assert_eq!(bound.authorize_retained(&policy, &launch, &owner, &deadline()).unwrap().status, PolicyDecisionStatus::Authorized);
    let mut changed = policy.clone(); changed.role.push('x');
    assert_eq!(bound.authorize_retained(&changed, &launch, &owner, &deadline()).unwrap().status, PolicyDecisionStatus::ChangedRequiresReconcile);
}

#[test]
#[rustfmt::skip]
fn retained_launch_checks_work_lease_version_and_backend() {
    use wefton_contracts::platform_policy_records::LaunchVersionIdentity;
    use wefton_contracts::platform_tree_records::WorkIdentity;
    use wefton_execution_ports::transport::LaunchScope;
    use wefton_feature_ports::isolation::RetainedLaunchOwner;
    struct Owner(WorkIdentity, String);
    impl RetainedLaunchOwner for Owner {
        fn work(&self) -> &WorkIdentity { &self.0 }
        fn lease_id(&self) -> &str { &self.1 }
        fn verify(&self, _: &PlatformScope, _: &LaunchScope, _: &InstallationLease) -> Result<(), WeftonError> { Ok(()) }
    }
    struct Resolver(EffectivePolicy, LaunchVersionIdentity, InstallationLease, Arc<std::sync::atomic::AtomicUsize>);
    impl wefton_isolation::current_policy::CurrentPolicy for Resolver {
        fn current(&self, _: &PlatformScope, _: &LaunchScope) -> Result<EffectivePolicy, WeftonError> { Err(port_err()) }
        fn current_retained(&self, _: &PlatformScope, _: &LaunchScope, _: &dyn RetainedLaunchOwner, _: &PlatformDeadline) -> Result<EffectivePolicy, WeftonError> { Ok(self.0.clone()) }
        fn verify_retained_version(&self, _: &PlatformScope, _: &LaunchScope, _: &dyn RetainedLaunchOwner, _: &PlatformDeadline, version: &LaunchVersionIdentity, lease: &InstallationLease) -> Result<(), WeftonError> {
            self.3.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if version == &self.1 && lease == &self.2 { Ok(()) } else { Err(port_err()) }
        }
    }
    let mut policy = policy_with_revision(7, 3); policy.work_access = "rw".into();
    let mut request = sample_spawn_request(policy.clone()); request.version.install_id = request.lease.install_id.clone();
    let owner = Owner(request.work.clone(), request.lease.lease_id.clone());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let resolver = || Arc::new(Resolver(policy.clone(), request.version.clone(), request.lease.clone(), calls.clone()));
    let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
    let coord = coord.with_current_policy(resolver());
    assert_eq!(coord.authorize_launch_retained(&request, &owner).unwrap().status, PolicyDecisionStatus::Authorized);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let mut altered = request.clone(); altered.version.canonical_executable_identity.push('x');
    assert!(coord.authorize_launch_retained(&altered, &owner).is_err());
    let mut altered = request.clone(); altered.work.session_id.push('x');
    assert!(coord.authorize_launch_retained(&altered, &owner).is_err());
    let (unsupported, _) = sample_coordinator(BackendProbeStatus::Unsupported);
    assert!(unsupported.with_current_policy(resolver()).authorize_launch_retained(&request, &owner).is_err());
}
