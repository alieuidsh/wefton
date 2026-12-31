#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

const RUNTIME: &str = "openai.codex";

fn unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture: unused fixture operation".into(),
        details: [(
            "reason".into(),
            JsonValue::String("unused fixture operation".into()),
        )]
        .into(),
    }
}

struct FixtureBackend;

macro_rules! backend_stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for FixtureBackend {
    backend_stubs! {
        fn engine_command(_argv: &[String], _timeout: std::time::Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError>;
        fn probe(_request: &wefton_contracts::platform_records::BackendProbeRequest) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError>;
        fn network_apply(_request: &wefton_contracts::platform_records::NetworkApplyRequest) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError>;
        fn exec_bounded(_request: &wefton_contracts::platform_records::BoundedExecRequest) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError>;
    }
    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        wefton_contracts::platform_records::BackendLaunchResult::Started(Box::new(started_tree(
            request,
        )))
    }
}

impl wefton_execution_ports::isolation_backend::RetainedBackend for FixtureBackend {
    fn stop(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
    fn take_stdio(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _refs: &[String],
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(unsupported())
    }
    fn close(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) struct FixtureFactory;

impl wefton_execution_ports::isolation_backend::RetainedBackendFactory for FixtureFactory {
    fn bind(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        _owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        _process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    ) -> Result<Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackend>, WeftonError>
    {
        Ok(Arc::new(FixtureBackend))
    }
}

fn started_tree(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
) -> wefton_contracts::platform_records::StartedTree {
    use wefton_contracts::platform_records as pr;
    use wefton_contracts::platform_tree_records as ptr;
    let tree = ptr::ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: "test".into(),
        tree_id: "tree-fixture".into(),
        work_identity_ref: "w".into(),
        owner_epoch: request.work.owner_epoch,
        boot_identity: "boot".into(),
        root_pid: 42,
        root_start_identity: "start".into(),
        supervision_ref: "scope".into(),
        supervision_mechanism: ptr::SupervisionMechanism::ProcessGroup,
        assignment_status: ptr::AssignmentStatus::Verified,
        mechanism_evidence_ref: "proof".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invocation-fixture".into(),
        launch_version_ref: "v".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    };
    pr::StartedTree {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: "fixture".into(),
        work: request.work.clone(),
        tree,
        selected_version: request.version.clone(),
        effective_policy_revision: 1,
        stdio_refs: vec!["a".into(), "b".into(), "c".into()],
        spawn_control_ref: None,
        spawn_control_availability: pr::SpawnControlAvailability::Unavailable,
        started_at: UNIX_EPOCH,
    }
}

fn fixture_version(
    scope: &wefton_contracts::platform_records::PlatformScope,
    install_id: &str,
) -> wefton_contracts::platform_policy_records::LaunchVersionIdentity {
    use wefton_contracts::platform_policy_records as ppr;
    ppr::LaunchVersionIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-fixture".into(),
        scope: scope.clone(),
        reason_code: "reason-fixture".into(),
        runtime_id: RUNTIME.into(),
        mode: "app-server".into(),
        install_id: install_id.into(),
        selected_version: "0.0.0-fixture".into(),
        artifact_identity: "artifact-fixture".into(),
        canonical_executable_identity: "executable-fixture".into(),
        asset_identities: Vec::new(),
        verification_record_ref: "verification-fixture".into(),
        capability_record_ref: "capability-fixture".into(),
        active_generation: 1,
        known_good_ref: None,
        provenance_ref: "provenance-fixture".into(),
        integrity_evidence: ppr::IntegrityEvidence::NotPublished,
    }
}

fn fixture_policy(
    scope: &wefton_contracts::platform_records::PlatformScope,
) -> wefton_contracts::platform_policy_records::EffectivePolicy {
    use wefton_contracts::platform_policy_records as ppr;
    ppr::EffectivePolicy {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-fixture".into(),
        scope: scope.clone(),
        reason_code: "reason-fixture".into(),
        actor_ref: "actor-fixture".into(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "reviewer".into(),
        work_access: "rw".into(),
        approved_root_identities: Vec::new(),
        reference_roots: Vec::new(),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "state-fixture".into(),
        version_evidence: None,
        sign_in_store_access_ref: "sign-in-fixture".into(),
        install_identity: "install-fixture".into(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: ppr::NetworkPolicy {
            mode: ppr::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

struct FixtureUpdates {
    state: Arc<dyn StatePorts>,
}

macro_rules! updates_stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}

impl wefton_feature_ports::updates::UpdateService for FixtureUpdates {
    updates_stubs! {
        fn select_version(_runtime_id: &str) -> Result<wefton_contracts::platform_policy_records::VersionSelectionResult, WeftonError>;
        fn stage(_version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity) -> Result<wefton_feature_ports::updates::StagedVersion, WeftonError>;
        fn lease(_request: &wefton_contracts::platform_policy_records::LeaseRequest) -> Result<wefton_contracts::platform_policy_records::LeaseResult, WeftonError>;
    }
    fn lease_for_launch(
        &self,
        request: &wefton_contracts::platform_policy_records::LeaseRequest,
        commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
    ) -> Result<wefton_contracts::platform_policy_records::LeaseResult, WeftonError> {
        use wefton_contracts::platform_policy_records as ppr;
        let group = format!("{}--{}", request.lease.runtime_id, request.lease.install_id);
        let project_id = request.scope.project_id.clone().unwrap_or_default();
        let version = self
            .state
            .project_store(&project_id)?
            .get("native-leases", &group)?
            .map(|row| row.version);
        commit.commit_run_use(&group, version, &BTreeMap::new())?;
        Ok(ppr::LeaseResult {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: "reason-fixture".into(),
            status: ppr::LeaseStatus::Granted,
            lease: Some(request.lease.clone()),
            owner_ref: None,
            operation_ref: None,
        })
    }
}

pub(crate) struct FixturePlanner {
    pub state: Arc<dyn StatePorts>,
}

impl wefton_sessions::retained_plan::RetainedLaunchPlanner for FixturePlanner {
    fn updates(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Arc<dyn wefton_feature_ports::updates::UpdateService> {
        Arc::new(FixtureUpdates {
            state: self.state.clone(),
        })
    }
    fn lease_request(
        &self,
        need: &wefton_sessions::retained_plan::RetainedLaunchNeed<'_>,
    ) -> Result<wefton_contracts::platform_policy_records::LeaseRequest, WeftonError> {
        use wefton_contracts::platform_policy_records as ppr;
        let work = need.work;
        let scope = work.scope.clone();
        Ok(ppr::LeaseRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-fixture".into(),
            scope: scope.clone(),
            reason_code: "reason-fixture".into(),
            operation: ppr::LeaseOperation::Acquire,
            lease: ppr::InstallationLease {
                interface_revision: "S15-IF-2".into(),
                schema_version: 1,
                request_id: "req-fixture".into(),
                scope: scope.clone(),
                reason_code: "reason-fixture".into(),
                lease_id: "lease-fixture".into(),
                runtime_id: work.runtime_id.clone(),
                install_id: "install-fixture".into(),
                version_identity_ref: "version-ref-fixture".into(),
                purpose: ppr::LeasePurpose::RunUse,
                owner_identity: "owner-fixture".into(),
                owner_epoch: work.owner_epoch,
                fencing_revision: 1,
                expires_at_utc: UNIX_EPOCH,
                operation_id: "op-lease-fixture".into(),
            },
            expected_fencing_revision: 1,
            expected_install_generation: None,
            work_identity_ref: Some("work-fixture".into()),
            tree_identity_ref: Some("tree-fixture".into()),
            deadline: need.deadline.clone(),
        })
    }
    fn spawn_request(
        &self,
        need: &wefton_sessions::retained_plan::RetainedLaunchNeed<'_>,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
    ) -> Result<wefton_contracts::platform_records::BackendSpawnRequest, WeftonError> {
        let work = need.work.clone();
        let scope = work.scope.clone();
        let lease = self.lease_request(need)?.lease;
        assert_eq!(owner.lease_id(), lease.lease_id);
        Ok(wefton_contracts::platform_records::BackendSpawnRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("spawn:{}", lease.lease_id),
            scope: scope.clone(),
            reason_code: "fixture".into(),
            work,
            parent_tree: None,
            version: fixture_version(&scope, &lease.install_id),
            lease,
            policy: fixture_policy(&scope),
            profile_ref: "profile-fixture".into(),
            runtime_id: need.open.runtime_id.clone(),
            mode: need.open.mode.clone(),
            argv_template_ref: "argv-fixture".into(),
            transient_input_ref: "input-fixture".into(),
            deadline: need.deadline.clone(),
            cancel_ref: need.open.cancellation_ref.clone(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        })
    }
}
