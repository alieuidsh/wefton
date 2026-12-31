use crate::common::{deadline, install_lease, policy_with_revision, scope};

use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, LeaseRequest, LeaseResult, PolicyDecisionStatus,
};
use wefton_contracts::platform_records::{
    BackendProbeRequest, BackendProbeResult, BackendProbeStatus, BackendSpawnRequest, PlatformScope,
};
use wefton_contracts::platform_tree_records::{TreeLivenessRequest, TreeLivenessResult};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_feature_ports::isolation::IsolationService;
use wefton_feature_ports::updates::UpdateService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{StatePorts, StorePort};

struct FakeState;

impl StatePorts for FakeState {
    fn store(&self) -> &dyn StorePort {
        panic!("unexpected state call")
    }
    fn audit(&self) -> &dyn AuditPort {
        panic!("unexpected state call")
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        panic!("unexpected state call")
    }
    fn credentials(&self) -> &dyn CredentialPort {
        panic!("unexpected state call")
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        panic!("unexpected state call")
    }
}

struct FakeEngine {
    status: BackendProbeStatus,
    probes: Mutex<Vec<BackendProbeRequest>>,
}

impl IsolationBackend for FakeEngine {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        panic!("unexpected engine call")
    }
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: Duration,
        _max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), WeftonError> {
        panic!("unexpected engine tail call")
    }
    fn probe(&self, request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        self.probes.lock().unwrap().push(request.clone());
        Ok(BackendProbeResult {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: scope(),
            reason_code: String::new(),
            status: self.status.clone(),
            backend_id: "test".to_string(),
            observed_integration: None,
            os_version: None,
            interactive_session:
                wefton_contracts::platform_records::InteractiveSessionStatus::Present,
            capabilities: Vec::new(),
            observed_at: UNIX_EPOCH,
            fix_keys: Vec::new(),
        })
    }
    fn spawn(
        &self,
        _request: &BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        panic!("unexpected spawn")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        panic!("unexpected network call")
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        panic!("unexpected exec call")
    }
}

struct CurrentPolicyFixture;
impl wefton_isolation::current_policy::CurrentPolicy for CurrentPolicyFixture {
    fn current(
        &self,
        _: &PlatformScope,
        _: &wefton_execution_ports::transport::LaunchScope,
    ) -> Result<EffectivePolicy, WeftonError> {
        Ok(policy_with_revision(7, 3))
    }
}

fn coordinator(
    status: BackendProbeStatus,
) -> (
    wefton_isolation::launch::IsolationCoordinator,
    Arc<FakeEngine>,
) {
    let engine = Arc::new(FakeEngine {
        status,
        probes: Mutex::new(Vec::new()),
    });
    let coord = wefton_isolation::launch::isolation_coordinator(
        engine.clone(),
        Arc::new(FakeState),
        Arc::new(FakeSignin),
        Arc::new(FakePolicy),
        Arc::new(FakeProjects),
        Arc::new(FakeUpdates),
        Arc::new(FakeLifecycle),
    )
    .with_current_policy(Arc::new(CurrentPolicyFixture));
    (coord, engine)
}

struct FakeUpdates;

impl UpdateService for FakeUpdates {
    fn lease_for_launch(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
        _commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "launch audit fence is unavailable".to_string(),
            details: std::collections::BTreeMap::from([
                (
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String(
                        "audit_fence_unavailable".to_string(),
                    ),
                ),
                (
                    "committed".to_string(),
                    wefton_foundation::core_error::JsonValue::Bool(false),
                ),
                (
                    "keys".to_string(),
                    wefton_foundation::core_error::JsonValue::Array(vec![]),
                ),
            ]),
        })
    }

    fn select_version(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_contracts::platform_policy_records::VersionSelectionResult, WeftonError>
    {
        panic!("unexpected update call")
    }
    fn stage(
        &self,
        _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<wefton_feature_ports::updates::StagedVersion, WeftonError> {
        panic!("unexpected update call")
    }
    fn lease(&self, _request: &LeaseRequest) -> Result<LeaseResult, WeftonError> {
        panic!("unexpected update call")
    }
}

struct FakeSignin;

struct FakePolicy;

struct FakeProjects;

struct FakeLifecycle;

impl wefton_feature_ports::signin::SigninService for FakeSignin {
    fn plan_login(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, WeftonError> {
        panic!("unexpected port call")
    }

    fn login_status(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginStatus, WeftonError> {
        panic!("unexpected port call")
    }

    fn credential_reference(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::CredentialReference, WeftonError> {
        panic!("unexpected port call")
    }

    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<Option<wefton_feature_ports::signin::LoginStoreRecord>, WeftonError> {
        panic!("unexpected port call")
    }
}

impl wefton_feature_ports::policy::PolicyService for FakePolicy {
    fn approval(
        &self,
        _action: &str,
    ) -> Result<wefton_feature_ports::policy::ApprovalDecision, WeftonError> {
        panic!("unexpected port call")
    }

    fn guard(
        &self,
        _action: &str,
    ) -> Result<wefton_feature_ports::policy::GuardDecision, WeftonError> {
        panic!("unexpected port call")
    }

    fn presets(&self) -> Result<Vec<wefton_feature_ports::policy::PolicyPreset>, WeftonError> {
        panic!("unexpected port call")
    }

    fn call_policy(
        &self,
        _preset_id: &str,
    ) -> Result<wefton_feature_ports::policy::PolicyPreset, WeftonError> {
        panic!("unexpected port call")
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
        panic!("unexpected port call")
    }

    fn list_approvals(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        panic!("unexpected port call")
    }

    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        panic!("unexpected port call")
    }

    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        panic!("unexpected port call")
    }
}

impl wefton_feature_ports::projects::ProjectService for FakeProjects {
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
        panic!("unexpected port call")
    }

    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> {
        panic!("unexpected port call")
    }

    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> {
        panic!("unexpected port call")
    }

    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> {
        panic!("unexpected port call")
    }

    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        panic!("unexpected port call")
    }

    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<wefton_foundation::core_error::JsonValue>,
        _actor: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        panic!("unexpected port call")
    }

    fn get_project(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        panic!("unexpected port call")
    }

    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        panic!("unexpected port call")
    }
}

impl wefton_feature_ports::lifecycle::LifecycleService for FakeLifecycle {
    fn register_tree(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError> {
        panic!("unexpected port call")
    }

    fn acquire_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        panic!("unexpected port call")
    }

    fn release_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        panic!("unexpected port call")
    }

    fn liveness(&self, _request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        panic!("unexpected port call")
    }

    fn close(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        panic!("unexpected port call")
    }
}

fn sample_spawn_request(policy: EffectivePolicy) -> BackendSpawnRequest {
    BackendSpawnRequest {
        interface_revision: "i18".to_string(),
        schema_version: 1,
        request_id: "spawn".to_string(),
        scope: scope(),
        reason_code: "launch".to_string(),
        work: wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "i03".to_string(),
            schema_version: 1,
            request_id: "w".to_string(),
            scope: scope(),
            reason_code: "work".to_string(),
            project_id: "p".to_string(),
            agent_id: "a".to_string(),
            run_id: "r".to_string(),
            session_id: "s".to_string(),
            turn_id: None,
            attempt_id: "at".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "rt".to_string(),
            mode: "run".to_string(),
            context_identity_ref: "c".to_string(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: wefton_contracts::platform_policy_records::LaunchVersionIdentity {
            interface_revision: "i06".to_string(),
            schema_version: 1,
            request_id: "v".to_string(),
            scope: scope(),
            reason_code: "version".to_string(),
            runtime_id: "rt".to_string(),
            mode: "run".to_string(),
            install_id: "i".to_string(),
            selected_version: "1".to_string(),
            artifact_identity: "art".to_string(),
            canonical_executable_identity: "exe".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "vr".to_string(),
            capability_record_ref: "cr".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "pr".to_string(),
            integrity_evidence:
                wefton_contracts::platform_policy_records::IntegrityEvidence::NotPublished,
        },
        lease: install_lease(),
        policy,
        profile_ref: "p".to_string(),
        runtime_id: "rt".to_string(),
        mode: "run".to_string(),
        argv_template_ref: "argv".to_string(),
        transient_input_ref: "in".to_string(),
        deadline: deadline(),
        cancel_ref: "cancel-7".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

#[test]
fn i19_probe_receives_nonempty_cancel_ref() {
    let (coord, engine) = coordinator(BackendProbeStatus::Supported);
    let request = sample_spawn_request(policy_with_revision(7, 3));
    let result = coord.authorize_launch(&request).unwrap();
    assert_eq!(result.status, PolicyDecisionStatus::Unconfirmed);
    let probes = engine.probes.lock().unwrap();
    assert_eq!(probes.len(), 1);
    assert!(
        probes[0].cancel_ref == "cancel-7",
        "probe cancellation reference"
    );
    assert!(
        probes[0].cancel_ref == request.cancel_ref,
        "caller cancellation reference"
    );
}

#[test]
fn i19_probe_uses_changed_cancel_ref_control() {
    let (coord, engine) = coordinator(BackendProbeStatus::Supported);
    let first = sample_spawn_request(policy_with_revision(7, 3));
    let mut second = first.clone();
    second.cancel_ref = "cancel-8".to_string();
    let mut normalized = second.clone();
    normalized.cancel_ref = first.cancel_ref.clone();
    assert!(
        normalized == first,
        "requests differ only by cancellation reference"
    );
    assert_eq!(
        coord.authorize_launch(&first).unwrap().status,
        PolicyDecisionStatus::Unconfirmed
    );
    assert_eq!(
        coord.authorize_launch(&second).unwrap().status,
        PolicyDecisionStatus::Unconfirmed
    );
    assert!(
        first.cancel_ref == "cancel-7",
        "first caller reference unchanged"
    );
    assert!(
        second.cancel_ref == "cancel-8",
        "second caller reference unchanged"
    );
    let probes = engine.probes.lock().unwrap();
    assert_eq!(probes.len(), 2);
    assert!(probes[0].cancel_ref == "cancel-7", "first probe reference");
    assert!(probes[1].cancel_ref == "cancel-8", "second probe reference");
    let mut normalized_probe = probes[1].clone();
    normalized_probe.cancel_ref = probes[0].cancel_ref.clone();
    assert!(normalized_probe == probes[0], "other probe fields match");
}

#[test]
fn i19_supported_authorization_outcome_unchanged() {
    let (coord, engine) = coordinator(BackendProbeStatus::Supported);
    let request = sample_spawn_request(policy_with_revision(7, 3));
    let result = coord.authorize_launch(&request).unwrap();
    assert_eq!(result.status, PolicyDecisionStatus::Unconfirmed);
    assert_eq!(result.effective_policy_revision, 7);
    assert!(
        result.interface_revision == request.policy.interface_revision,
        "interface revision"
    );
    assert_eq!(result.schema_version, request.policy.schema_version);
    assert!(result.request_id == request.policy.request_id, "request id");
    assert!(result.scope == request.policy.scope, "scope");
    assert!(
        result.reason_code == request.policy.reason_code,
        "reason code"
    );
    let probes = engine.probes.lock().unwrap();
    assert_eq!(probes.len(), 1);
    assert!(probes[0].cancel_ref == "cancel-7", "probe reference");
}

#[test]
fn i19_unsupported_authorization_outcome_unchanged() {
    let (coord, engine) = coordinator(BackendProbeStatus::Unsupported);
    let request = sample_spawn_request(policy_with_revision(7, 3));
    let err = coord.authorize_launch(&request).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert!(
        err.message == "isolated launch refused: backend probe unsupported",
        "error message"
    );
    assert!(err.details.is_empty(), "error details");
    let probes = engine.probes.lock().unwrap();
    assert_eq!(probes.len(), 1);
    assert!(probes[0].cancel_ref == "cancel-7", "probe reference");
}

#[test]
fn i19_cancel_ref_edge_values_are_forwarded() {
    let long_ref = "x".repeat(65_536);
    for value in ["", " \t\n", "取消-é", "unknown-id", "same-same", &long_ref] {
        for status in [
            BackendProbeStatus::Supported,
            BackendProbeStatus::Unsupported,
        ] {
            let (coord, engine) = coordinator(status.clone());
            let mut request = sample_spawn_request(policy_with_revision(7, 3));
            request.cancel_ref = value.to_string();
            match status {
                BackendProbeStatus::Supported => {
                    let result = coord.authorize_launch(&request).unwrap();
                    assert_eq!(result.status, PolicyDecisionStatus::Unconfirmed);
                    assert_eq!(result.effective_policy_revision, 7);
                }
                BackendProbeStatus::Unsupported => {
                    let err = coord.authorize_launch(&request).unwrap_err();
                    assert_eq!(err.code, ErrorCode::Unsupported);
                    assert!(
                        err.message == "isolated launch refused: backend probe unsupported",
                        "error message"
                    );
                    assert!(err.details.is_empty(), "error details");
                }
                BackendProbeStatus::Unconfirmed => unreachable!(),
            }
            let probes = engine.probes.lock().unwrap();
            assert_eq!(probes.len(), 1);
            assert!(
                probes[0].cancel_ref.as_bytes() == value.as_bytes(),
                "probe bytes"
            );
        }
    }
}

#[test]
fn i19_unconfirmed_authorization_outcome_unchanged() {
    let (coord, engine) = coordinator(BackendProbeStatus::Unconfirmed);
    let request = sample_spawn_request(policy_with_revision(7, 3));
    let err = coord.authorize_launch(&request).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert!(
        err.message == "isolated launch refused: backend probe unsupported",
        "error message"
    );
    assert!(err.details.is_empty(), "error details");
    let probes = engine.probes.lock().unwrap();
    assert_eq!(probes.len(), 1);
    assert!(
        probes[0].cancel_ref == request.cancel_ref,
        "probe reference"
    );
}
