use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_contracts::retained_launch::RetainedLaunchOwner;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackend,
    RetainedBackendFactory,
};
use wefton_execution_ports::process::{ChildHandle, ProcessPort};
use wefton_feature_ports::updates::{NativeLaunchCommit, StagedVersion, UpdateService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::retained_plan::{RetainedLaunchNeed, RetainedLaunchPlanner};

fn error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture".into(),
        details: Default::default(),
    }
}
#[rustfmt::skip]
fn version(scope: &PlatformScope, install_id: &str) -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-fixture".to_string(), scope: scope.clone(), reason_code: "reason-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: install_id.to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

#[rustfmt::skip]
fn policy(scope: &PlatformScope) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-fixture".to_string(), scope: scope.clone(), reason_code: "reason-fixture".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: Vec::new(), reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

#[rustfmt::skip]
fn tree(request: &BackendSpawnRequest) -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: request.work.owner_epoch, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: UNIX_EPOCH, last_verified_at: UNIX_EPOCH } }

#[rustfmt::skip]
fn started(request: &BackendSpawnRequest) -> StartedTree { StartedTree { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "fixture".into(), work: request.work.clone(), tree: tree(request), selected_version: request.version.clone(), effective_policy_revision: 1, stdio_refs: vec!["a".into(), "b".into(), "c".into()], spawn_control_ref: None, spawn_control_availability: SpawnControlAvailability::Unavailable, started_at: UNIX_EPOCH } }

fn lease(need: &RetainedLaunchNeed<'_>) -> InstallationLease {
    InstallationLease {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "lease".into(),
        scope: need.work.scope.clone(),
        reason_code: "test".into(),
        lease_id: "lease".into(),
        runtime_id: need.work.runtime_id.clone(),
        install_id: "install".into(),
        version_identity_ref: "version".into(),
        purpose: LeasePurpose::RunUse,
        owner_identity: "owner".into(),
        owner_epoch: need.work.owner_epoch,
        fencing_revision: 1,
        expires_at_utc: UNIX_EPOCH,
        operation_id: "operation".into(),
    }
}

pub struct Planner(
    pub Arc<Records>,
    pub Arc<super::run_host_launch_support::State>,
);
struct Updates {
    refuse: bool,
    state: Arc<super::run_host_launch_support::State>,
}
impl UpdateService for Updates {
    fn select_version(&self, _: &str) -> Result<VersionSelectionResult, WeftonError> {
        Err(error())
    }
    fn stage(&self, _: &LaunchVersionIdentity) -> Result<StagedVersion, WeftonError> {
        Err(error())
    }
    fn lease(&self, _: &LeaseRequest) -> Result<LeaseResult, WeftonError> {
        Err(error())
    }
    fn lease_for_launch(
        &self,
        request: &LeaseRequest,
        commit: &mut dyn NativeLaunchCommit,
    ) -> Result<LeaseResult, WeftonError> {
        use wefton_state_ports::store::{InsertRecord, StatePorts};
        let group = format!("{}--{}", request.lease.runtime_id, request.lease.install_id);
        // Like the real grant, the fake lands the lease in its own write
        // before the fence; the commit only fences it.
        let project = request.scope.project_id.clone().unwrap_or_default();
        let store = self.state.project_store(&project)?;
        if self.refuse {
            let lease = &request.lease;
            let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
            let row = JsonValue::Object(
                [
                    ("lease_id".into(), JsonValue::String(lease.lease_id.clone())),
                    ("fencing_revision".into(), number(lease.fencing_revision)),
                    ("owner_epoch".into(), number(lease.owner_epoch)),
                ]
                .into(),
            );
            let fields =
                std::collections::BTreeMap::from([("leases".into(), JsonValue::Array(vec![row]))]);
            store.insert(
                "native-leases",
                &InsertRecord {
                    id: group.clone(),
                    fields,
                },
            )?;
        }
        if let Err(error) =
            commit.commit_run_use(&group, Some(1), &std::collections::BTreeMap::new())
        {
            let _ = store.delete("native-leases", &group, None);
            return Err(error);
        }
        Ok(LeaseResult {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "lease".into(),
            scope: request.scope.clone(),
            reason_code: "test".into(),
            status: LeaseStatus::Granted,
            lease: Some(request.lease.clone()),
            owner_ref: None,
            operation_ref: None,
        })
    }
}
impl RetainedLaunchPlanner for Planner {
    fn live_routing_catalog(
        &self,
        _: &wefton_feature_ports::compose::ServiceHandles,
        _: &str,
        _: &str,
    ) -> Result<Option<Vec<wefton_dispatcher_rules::route::CatalogModel>>, WeftonError> {
        Ok(self.0.routing_catalog.lock().unwrap().clone())
    }

    fn updates(&self, _: &PlatformScope) -> Arc<dyn UpdateService> {
        Arc::new(Updates {
            refuse: self.0.refuse_spawn_plan.load(Ordering::SeqCst),
            state: self.1.clone(),
        })
    }
    fn lease_request(&self, need: &RetainedLaunchNeed<'_>) -> Result<LeaseRequest, WeftonError> {
        Ok(LeaseRequest {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "lease".into(),
            scope: need.work.scope.clone(),
            reason_code: "test".into(),
            operation: LeaseOperation::Acquire,
            lease: lease(need),
            expected_fencing_revision: 1,
            expected_install_generation: None,
            work_identity_ref: Some("work".into()),
            tree_identity_ref: Some("tree".into()),
            deadline: need.deadline.clone(),
        })
    }
    fn spawn_request(
        &self,
        need: &RetainedLaunchNeed<'_>,
        _: &dyn RetainedLaunchOwner,
    ) -> Result<BackendSpawnRequest, WeftonError> {
        if self.0.refuse_spawn_plan.load(Ordering::SeqCst) {
            return Err(WeftonError {
                message: "fixture spawn plan refused".into(),
                ..error()
            });
        }
        Ok(BackendSpawnRequest {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "spawn".into(),
            scope: need.work.scope.clone(),
            reason_code: "test".into(),
            work: need.work.clone(),
            parent_tree: None,
            version: version(&need.work.scope, "install"),
            lease: lease(need),
            policy: policy(&need.work.scope),
            profile_ref: "profile".into(),
            runtime_id: need.open.runtime_id.clone(),
            mode: need.open.mode.clone(),
            argv_template_ref: "argv".into(),
            transient_input_ref: "input".into(),
            deadline: need.deadline.clone(),
            cancel_ref: need.open.cancellation_ref.clone(),
            // Deliberately None: the production attach pins the open's login
            // onto the spawn request, and the acceptance
            // test proves that pinning. The production planner copies it too.
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        })
    }
}
/// Recorded retained bind/spawn requests, in order:
/// acceptance asserts the selected account login reaches the retained
/// binding here.
#[derive(Default)]
pub struct Records {
    pub refuse_spawn_plan: AtomicBool,
    pub routing_catalog:
        std::sync::Mutex<Option<Vec<wefton_dispatcher_rules::route::CatalogModel>>>,
    /// Requests the factory bound, in order.
    pub binds: std::sync::Mutex<Vec<BackendSpawnRequest>>,
    /// Requests the backend spawned, in order.
    pub spawns: std::sync::Mutex<Vec<BackendSpawnRequest>>,
}

pub struct Factory {
    records: Arc<Records>,
}

impl Factory {
    pub fn new() -> Self {
        Self::with_records(Arc::new(Records::default()))
    }

    pub fn with_records(records: Arc<Records>) -> Self {
        Self { records }
    }
}

impl Default for Factory {
    fn default() -> Self {
        Self::new()
    }
}

struct Backend {
    records: Arc<Records>,
}

impl RetainedBackendFactory for Factory {
    fn bind(
        &self,
        request: &BackendSpawnRequest,
        _: Arc<dyn RetainedLaunchOwner>,
        _: Arc<dyn ProcessPort>,
    ) -> Result<Arc<dyn RetainedBackend>, WeftonError> {
        // Mimic the production Bubblewrap/WinMxc bind:
        // resolve the selected login through the shared helper and fail
        // closed on an unknown reference. The attempt is recorded before
        // validating, so the acceptance test proves production refuses
        // unknown logins before any bind is attempted.
        self.records.binds.lock().unwrap().push(request.clone());
        wefton_transports::account_login::resolve_account_login_dir(&request.account_login_ref)?;
        Ok(Arc::new(Backend {
            records: self.records.clone(),
        }))
    }
}
impl IsolationBackend for Backend {
    fn engine_command(
        &self,
        _: &[String],
        _: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(error())
    }
    fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        Err(error())
    }
    fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        self.records.spawns.lock().unwrap().push(request.clone());
        BackendLaunchResult::Started(Box::new(started(request)))
    }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> {
        Err(error())
    }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> {
        Err(error())
    }
}
impl RetainedBackend for Backend {
    fn outer_bubblewrap_verified(&self, _: &StartedTree) -> bool {
        true
    }
    fn stop(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        Ok(())
    }
    fn take_stdio(
        &self,
        _: &BackendSpawnRequest,
        _: &ProcessTreeIdentity,
        _: &[String],
    ) -> Result<ChildHandle, WeftonError> {
        Err(error())
    }
    fn close(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        Ok(())
    }
}
