use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use wefton_artifacts::native_lease::LeaseStore;
use wefton_artifacts::native_switch::{
    NativeSwitchActuator, native_switch_actuator, reconcile_pointer,
};
use wefton_artifacts::native_version::VersionStore;
use wefton_artifacts::switch_coordinator::{SwitchActuator, SwitchIntent, SwitchRequest};
use wefton_contracts::platform_policy_records::{
    InstallationLease, LaunchVersionIdentity, LeasePurpose, VersionSelectionResult,
    VersionSelectionStatus,
};
use wefton_contracts::platform_tree_records::{
    TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus,
};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::redact::held_value_registry;

use crate::switch_rig::*;
use wefton_state_ports::store::StorePort;

struct FakeVersions {
    selection: Mutex<VersionSelectionResult>,
    known_good: Mutex<Option<LaunchVersionIdentity>>,
    commits: Mutex<Vec<(LaunchVersionIdentity, u64)>>,
    commit_fail: Mutex<bool>,
    mutations: Mutex<u64>,
}
impl FakeVersions {
    fn new(selection: VersionSelectionResult) -> Arc<Self> {
        Arc::new(Self {
            selection: Mutex::new(selection),
            known_good: Mutex::new(None),
            commits: Mutex::new(Vec::new()),
            commit_fail: Mutex::new(false),
            mutations: Mutex::new(0),
        })
    }
}
impl VersionStore for FakeVersions {
    fn selection(&self, _runtime_id: &str) -> Result<VersionSelectionResult, WeftonError> {
        Ok(self.selection.lock().unwrap().clone())
    }
    fn record(&self, _identity: &LaunchVersionIdentity) -> Result<(), WeftonError> {
        Err(unused_err())
    }
    fn commit_active(
        &self,
        identity: &LaunchVersionIdentity,
        expected_generation: u64,
    ) -> Result<LaunchVersionIdentity, WeftonError> {
        *self.mutations.lock().unwrap() += 1;
        if *self.commit_fail.lock().unwrap() {
            return Err(wefton_foundation::core_error::wefton_error(
                ErrorCode::StaleEpoch,
                "generation conflict",
                &BTreeMap::new(),
                &held_value_registry(),
            ));
        }
        self.commits
            .lock()
            .unwrap()
            .push((identity.clone(), expected_generation));
        let mut sel = self.selection.lock().unwrap();
        if let Some(old) = sel.version.clone() {
            *self.known_good.lock().unwrap() = Some(old);
        }
        *sel.version.get_or_insert(identity.clone()) = identity.clone();
        Ok(identity.clone())
    }
    fn known_good(&self, _runtime_id: &str) -> Result<Option<LaunchVersionIdentity>, WeftonError> {
        Ok(self.known_good.lock().unwrap().clone())
    }
}
struct FakeLeases {
    by_install: Mutex<BTreeMap<String, Vec<InstallationLease>>>,
    writes: Mutex<Vec<InstallationLease>>,
    removes: Mutex<Vec<(String, u64)>>,
    mutations: Mutex<u64>,
}
impl FakeLeases {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            by_install: Mutex::new(BTreeMap::new()),
            writes: Mutex::new(Vec::new()),
            removes: Mutex::new(Vec::new()),
            mutations: Mutex::new(0),
        })
    }
    fn push(&self, lease: InstallationLease) {
        self.by_install
            .lock()
            .unwrap()
            .entry(lease.install_id.clone())
            .or_default()
            .push(lease);
    }
}
impl LeaseStore for FakeLeases {
    fn read(&self, lease_id: &str) -> Result<Option<InstallationLease>, WeftonError> {
        for leases in self.by_install.lock().unwrap().values() {
            if let Some(found) = leases.iter().find(|l| l.lease_id == lease_id) {
                return Ok(Some(found.clone()));
            }
        }
        Ok(None)
    }
    fn list(&self, install_id: &str) -> Result<Vec<InstallationLease>, WeftonError> {
        Ok(self
            .by_install
            .lock()
            .unwrap()
            .get(install_id)
            .cloned()
            .unwrap_or_default())
    }
    fn write(
        &self,
        lease: &InstallationLease,
        _expected_fencing_revision: u64,
    ) -> Result<InstallationLease, WeftonError> {
        *self.mutations.lock().unwrap() += 1;
        self.writes.lock().unwrap().push(lease.clone());
        self.push(lease.clone());
        Ok(lease.clone())
    }
    fn remove(&self, lease_id: &str, fencing: u64) -> Result<(), WeftonError> {
        *self.mutations.lock().unwrap() += 1;
        self.removes
            .lock()
            .unwrap()
            .push((lease_id.to_string(), fencing));
        let mut map = self.by_install.lock().unwrap();
        for leases in map.values_mut() {
            leases.retain(|l| l.lease_id != lease_id);
        }
        Ok(())
    }
}
struct FakeLifecycle {
    status: Mutex<TreeLivenessStatus>,
    observed_times: Mutex<Vec<(SystemTime, SystemTime)>>,
}
impl FakeLifecycle {
    fn new(status: TreeLivenessStatus) -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(status),
            observed_times: Mutex::new(Vec::new()),
        })
    }
}
impl LifecycleService for FakeLifecycle {
    fn register_tree(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError> {
        Err(unused_err())
    }
    fn acquire_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(unused_err())
    }
    fn release_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(unused_err())
    }
    fn liveness(&self, request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        self.observed_times
            .lock()
            .unwrap()
            .push((request.tree.created_at, request.tree.last_verified_at));
        Ok(TreeLivenessResult {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-live".to_string(),
            scope: scope(),
            reason_code: "live".to_string(),
            status: self.status.lock().unwrap().clone(),
            evidence: Vec::new(),
            cause: None,
        })
    }
    fn close(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unused_err())
    }
}
fn actuator(
    versions: Arc<FakeVersions>,
    leases: Arc<FakeLeases>,
    lifecycle: Arc<FakeLifecycle>,
    state: Arc<FakeStatePorts>,
) -> NativeSwitchActuator {
    native_switch_actuator(
        versions,
        leases,
        lifecycle,
        state,
        Arc::new(FakeClock::new(1_000_000)),
    )
}
#[test]
fn a2b_native_switch_apply_expected_generation() {
    let old = identity(7, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let candidate = identity(8, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let act = actuator(
        versions.clone(),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        Some(identity(4, "inst-prior", "ver-prior", "exe-prior", &[])),
        candidate.clone(),
        vec![switch_claim(3)],
    );
    act.apply_pointer(&intent).unwrap();
    let commits = versions.commits.lock().unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].0, candidate);
    assert_eq!(commits[0].1, 7);
}

fn generation_conflict_fixture() -> (NativeSwitchActuator, Arc<FakeVersions>, SwitchIntent) {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let candidate = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(old));
    let act = actuator(
        versions.clone(),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent("human:leader", None, candidate, vec![switch_claim(1)]);
    (act, versions, intent)
}

#[test]
fn edge_apply_generation_conflict_control() {
    let (act, versions, intent) = generation_conflict_fixture();
    assert_eq!(act.apply_pointer(&intent), Ok(()));
    assert_eq!(versions.commits.lock().unwrap().len(), 1);
    assert_eq!(
        versions
            .selection("openai.codex")
            .unwrap()
            .version
            .unwrap()
            .install_id,
        "inst-new"
    );
}

#[test]
fn a2b_native_switch_apply_generation_conflict() {
    let (act, versions, intent) = generation_conflict_fixture();
    *versions.commit_fail.lock().unwrap() = true;
    assert_eq!(
        act.apply_pointer(&intent).unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(versions.commits.lock().unwrap().len(), 0);
    assert_eq!(*versions.mutations.lock().unwrap(), 1);
    assert_eq!(
        versions
            .selection("openai.codex")
            .unwrap()
            .version
            .unwrap()
            .install_id,
        "inst-old"
    );
}

#[test]
fn a2b_native_switch_live_asset_retained() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let candidate = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    let state = Arc::new(FakeStatePorts::new());
    set_staged(
        &state.store,
        "inst-old",
        "exe-old",
        vec!["asset-old".to_string()],
    );
    let act = actuator(
        versions.clone(),
        leases,
        FakeLifecycle::new(TreeLivenessStatus::AliveMatch),
        state.clone(),
    );
    let intent = native_intent(
        "human:leader",
        Some(old.clone()),
        candidate.clone(),
        vec![switch_claim(1)],
    );
    act.apply_pointer(&intent).unwrap();
    let sel = versions.selection("openai.codex").unwrap();
    assert_eq!(sel.version.as_ref().unwrap().install_id, "inst-new");
    assert_eq!(*versions.mutations.lock().unwrap(), 1);
    let old_staged = state
        .store
        .get("wefton.native.staged", "inst-old")
        .expect("staged record")
        .expect("staged present");
    assert_eq!(
        old_staged.fields.get("canonical_executable_identity"),
        Some(&JsonValue::String("exe-old".to_string()))
    );
    assert_eq!(
        old_staged.fields.get("asset_identities"),
        Some(&JsonValue::Array(vec![JsonValue::String(
            "asset-old".to_string()
        )]))
    );
}

#[test]
fn a2b_native_switch_clear_in_flight_releases_lease() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let leases = FakeLeases::new();
    let claim = switch_claim(3);
    leases.push(claim.clone());
    let act = actuator(
        versions,
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        None,
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![claim.clone()],
    );
    act.clear_in_flight(&intent).unwrap();
    let removes = leases.removes.lock().unwrap();
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0], (claim.lease_id, claim.fencing_revision));
}

#[test]
fn a2b_native_switch_reconcile_before_commit_old_pointer() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    leases.push(InstallationLease {
        purpose: LeasePurpose::Switch,
        runtime_id: "openai.codex".to_string(),
        install_id: "openai.codex".to_string(),
        lease_id: "lease-exp".to_string(),
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-exp".to_string(),
        scope: scope(),
        reason_code: "switch".to_string(),
        version_identity_ref: "ver-new".to_string(),
        owner_identity: "leader".to_string(),
        owner_epoch: 1,
        fencing_revision: 2,
        expires_at_utc: fixed_time() - Duration::from_secs(5),
        operation_id: "op-other".to_string(),
    });
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let result = reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(result.status, VersionSelectionStatus::SelectedVerified);
    assert_eq!(result.version.as_ref().unwrap().active_generation, 1);
    assert_eq!(leases.removes.lock().unwrap().len(), 1);
}
struct AdvanceClock(Mutex<SystemTime>);
impl wefton_execution_ports::clock::ClockPort for AdvanceClock {
    fn now(&self) -> SystemTime {
        *self.0.lock().unwrap()
    }
    fn sleep(&self, _ms: u64) {
        unreachable!("sleep: not used by this unit")
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        unreachable!("reconcile_clock: not used by this unit")
    }
}
#[test]
fn edge_reconcile_finds_lease_written_by_mark_in_flight() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    let clock = Arc::new(AdvanceClock(Mutex::new(fixed_time())));
    let act = native_switch_actuator(
        versions,
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
        clock.clone(),
    );
    let intent = native_intent(
        "human:leader",
        Some(old.clone()),
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    act.mark_in_flight(&intent).unwrap();
    let written = leases.writes.lock().unwrap()[0].clone();
    *clock.0.lock().unwrap() = written.expires_at_utc + Duration::from_secs(1);
    let result = reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(result.status, VersionSelectionStatus::SelectedVerified);
    assert_eq!(result.version, Some(old));
    assert_eq!(
        *leases.removes.lock().unwrap(),
        vec![(written.lease_id, written.fencing_revision)]
    );
}
#[test]
fn edge_reconcile_lease_expires_at_current_time() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    leases.push(InstallationLease {
        purpose: LeasePurpose::Switch,
        runtime_id: "openai.codex".to_string(),
        install_id: "openai.codex".to_string(),
        lease_id: "lease-exp".to_string(),
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-exp".to_string(),
        scope: scope(),
        reason_code: "switch".to_string(),
        version_identity_ref: "ver-new".to_string(),
        owner_identity: "leader".to_string(),
        owner_epoch: 1,
        fencing_revision: 2,
        expires_at_utc: fixed_time(),
        operation_id: "op-other".to_string(),
    });
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let result = reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(result.status, VersionSelectionStatus::SelectedVerified);
    assert_eq!(result.version.as_ref().unwrap().active_generation, 1);
    assert_eq!(leases.removes.lock().unwrap().len(), 1);
}

#[test]
fn a2b_native_switch_reconcile_after_commit_new_pointer() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let new_id = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    let clock = Arc::new(AdvanceClock(Mutex::new(fixed_time())));
    let act = native_switch_actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
        clock.clone(),
    );
    let intent = native_intent(
        "human:leader",
        Some(old),
        new_id.clone(),
        vec![switch_claim(2)],
    );
    act.mark_in_flight(&intent).unwrap();
    let written = leases.writes.lock().unwrap()[0].clone();
    assert_eq!(written.install_id, "openai.codex");
    assert_eq!(written.version_identity_ref, "ver-new");
    versions.commit_active(&new_id, 1).unwrap();
    *clock.0.lock().unwrap() = written.expires_at_utc + Duration::from_secs(1);
    let result = reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(result.status, VersionSelectionStatus::SelectedVerified);
    assert_eq!(result.version.as_ref().unwrap().active_generation, 2);
    assert_eq!(
        result.version.as_ref().unwrap().known_good_ref.as_deref(),
        Some("ver-old")
    );
    assert_eq!(
        *leases.removes.lock().unwrap(),
        vec![(written.lease_id, written.fencing_revision)]
    );
}

#[test]
fn a2b_native_switch_reconcile_live_lease_left_alone() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let versions = FakeVersions::new(selection_result(old));
    let leases = FakeLeases::new();
    leases.push(InstallationLease {
        purpose: LeasePurpose::Switch,
        runtime_id: "openai.codex".to_string(),
        install_id: "openai.codex".to_string(),
        lease_id: "lease-live".to_string(),
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-live".to_string(),
        scope: scope(),
        reason_code: "switch".to_string(),
        version_identity_ref: "ver-new".to_string(),
        owner_identity: "leader".to_string(),
        owner_epoch: 1,
        fencing_revision: 2,
        expires_at_utc: fixed_time() + Duration::from_secs(600),
        operation_id: "op-other".to_string(),
    });
    let version_muts_before = *versions.mutations.lock().unwrap();
    let lease_muts_before = *leases.mutations.lock().unwrap();
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(*versions.mutations.lock().unwrap(), version_muts_before);
    assert_eq!(*leases.mutations.lock().unwrap(), lease_muts_before);
}

#[test]
fn edge_reconcile_runtime_id_valid() {
    let act = actuator(
        FakeVersions::new(selection_result(identity(
            1,
            "inst-old",
            "ver-old",
            "exe-old",
            &["asset-old"],
        ))),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let result = reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(result.status, VersionSelectionStatus::SelectedVerified);
}

#[test]
fn edge_reconcile_pointer_unknown_runtime_id() {
    let expected = VersionSelectionResult {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-unknown".to_string(),
        scope: scope(),
        reason_code: "not_found".to_string(),
        status: VersionSelectionStatus::NoUsableVersion,
        version: None,
    };
    let leases = FakeLeases::new();
    leases.push(switch_claim(1));
    let act = actuator(
        FakeVersions::new(expected.clone()),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let result = reconcile_pointer(&act, "unknown.runtime").unwrap();
    assert_eq!(result, expected);
    assert!(leases.removes.lock().unwrap().is_empty());
}

#[test]
fn edge_reconcile_runtime_id_empty() {
    let leases = FakeLeases::new();
    let act = actuator(
        FakeVersions::new(selection_result(identity(
            1,
            "inst-old",
            "ver-old",
            "exe-old",
            &["asset-old"],
        ))),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    assert!(reconcile_pointer(&act, "").is_err());
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_reconcile_runtime_id_whitespace() {
    let leases = FakeLeases::new();
    let act = actuator(
        FakeVersions::new(selection_result(identity(
            1,
            "inst-old",
            "ver-old",
            "exe-old",
            &["asset-old"],
        ))),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    assert!(reconcile_pointer(&act, "   ").is_err());
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_reverify_absent_observation_refused() {
    let act = actuator(
        FakeVersions::new(selection_result(identity(
            1,
            "inst-old",
            "ver-old",
            "exe-old",
            &["asset-old"],
        ))),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        None,
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    assert_eq!(
        act.reverify_identity(&intent).unwrap_err().code,
        ErrorCode::Unsupported
    );
}

#[test]
fn edge_mark_in_flight_no_selection_ok() {
    let lifecycle = FakeLifecycle::new(TreeLivenessStatus::Dead);
    let leases = FakeLeases::new();
    let act = actuator(
        FakeVersions::new(selection_result(identity(
            1,
            "inst-old",
            "ver-old",
            "exe-old",
            &["asset-old"],
        ))),
        leases.clone(),
        lifecycle.clone(),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        None,
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    assert!(act.mark_in_flight(&intent).is_ok());
    assert!(lifecycle.observed_times.lock().unwrap().is_empty());
    assert_eq!(leases.writes.lock().unwrap()[0].install_id, "openai.codex");
}

#[test]
fn edge_reverify_identity_image_intent_invalid() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let leases = FakeLeases::new();
    let state = Arc::new(FakeStatePorts::new());
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state,
    );
    let intent = SwitchIntent::Image(Box::new(SwitchRequest {
        project_id: "proj-1".to_string(),
        actor: "human".to_string(),
        cli: "codex".to_string(),
    }));
    assert_eq!(
        act.reverify_identity(&intent).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
    assert_eq!(*leases.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_apply_pointer_image_intent_invalid() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let leases = FakeLeases::new();
    let state = Arc::new(FakeStatePorts::new());
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state,
    );
    let intent = SwitchIntent::Image(Box::new(SwitchRequest {
        project_id: "proj-1".to_string(),
        actor: "human".to_string(),
        cli: "codex".to_string(),
    }));
    assert_eq!(
        act.apply_pointer(&intent).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
    assert_eq!(*leases.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_clear_in_flight_image_intent_invalid() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let leases = FakeLeases::new();
    let state = Arc::new(FakeStatePorts::new());
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state,
    );
    let intent = SwitchIntent::Image(Box::new(SwitchRequest {
        project_id: "proj-1".to_string(),
        actor: "human".to_string(),
        cli: "codex".to_string(),
    }));
    assert_eq!(
        act.clear_in_flight(&intent).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
    assert_eq!(*leases.mutations.lock().unwrap(), 0);
}

#[path = "switch_regression.rs"]
mod regression;
