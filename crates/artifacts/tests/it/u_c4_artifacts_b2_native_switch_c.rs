use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use wefton_artifacts::native_lease::LeaseStore;
use wefton_artifacts::native_switch::{
    NativeSwitchActuator, native_switch_actuator, reconcile_pointer,
};
use wefton_artifacts::native_version::VersionStore;
use wefton_artifacts::switch_coordinator::{SwitchActuator, SwitchIntent};
use wefton_contracts::platform_policy_records::{
    InstallationLease, LaunchVersionIdentity, VersionSelectionResult, VersionSelectionStatus,
};
use wefton_contracts::platform_tree_records::{
    TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus,
};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_foundation::redact::held_value_registry;

use crate::switch_rig::*;

struct FakeVersions {
    selection: Mutex<VersionSelectionResult>,
    selection_fail: Mutex<bool>,
    known_good: Mutex<Option<LaunchVersionIdentity>>,
    commits: Mutex<Vec<(LaunchVersionIdentity, u64)>>,
    commit_fail: Mutex<bool>,
    mutations: Mutex<u64>,
}
impl FakeVersions {
    fn new(selection: VersionSelectionResult) -> Arc<Self> {
        Arc::new(Self {
            selection: Mutex::new(selection),
            selection_fail: Mutex::new(false),
            known_good: Mutex::new(None),
            commits: Mutex::new(Vec::new()),
            commit_fail: Mutex::new(false),
            mutations: Mutex::new(0),
        })
    }
}
impl VersionStore for FakeVersions {
    fn selection(&self, _runtime_id: &str) -> Result<VersionSelectionResult, WeftonError> {
        if *self.selection_fail.lock().unwrap() {
            return Err(unused_err());
        }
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
    list_fail: Mutex<bool>,
    writes: Mutex<Vec<InstallationLease>>,
    removes: Mutex<Vec<(String, u64)>>,
    mutations: Mutex<u64>,
}
impl FakeLeases {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            by_install: Mutex::new(BTreeMap::new()),
            list_fail: Mutex::new(false),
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
        if *self.list_fail.lock().unwrap() {
            return Err(unused_err());
        }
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
fn fixture() -> (
    NativeSwitchActuator,
    Arc<FakeVersions>,
    Arc<FakeLeases>,
    SwitchIntent,
) {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let candidate = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    let state = Arc::new(FakeStatePorts::new());
    set_staged(
        &state.store,
        "inst-new",
        "exe-new",
        vec!["asset-new".to_string()],
    );
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state,
    );
    (
        act,
        versions,
        leases,
        native_intent("human:leader", Some(old), candidate, vec![switch_claim(3)]),
    )
}

#[test]
fn edge_mark_in_flight_empty_claims() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.clear();
    }
    let _ = act.mark_in_flight(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
    assert_eq!(leases.writes.lock().unwrap()[0].fencing_revision, 0);
}

#[test]
fn edge_mark_in_flight_duplicate_claims() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.push(n.claims[0].clone());
    }
    let _ = act.mark_in_flight(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
    assert_eq!(leases.writes.lock().unwrap()[0].fencing_revision, 3);
}

#[test]
fn edge_reverify_identity_empty_claims() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.clear();
    }
    let _ = act.reverify_identity(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
}

#[test]
fn edge_reverify_identity_no_selection() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.selection = None;
    }
    let _ = act.reverify_identity(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
}

#[test]
fn edge_reverify_identity_duplicate_claims() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.push(n.claims[0].clone());
    }
    let _ = act.reverify_identity(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
}

#[test]
fn edge_apply_pointer_empty_claims() {
    let (act, versions, _leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.clear();
    }
    let _ = act.apply_pointer(&intent);
    assert_eq!(versions.commits.lock().unwrap().len(), 1);
}

#[test]
fn edge_apply_pointer_no_selection() {
    let (act, versions, _leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.selection = None;
    }
    let _ = act.apply_pointer(&intent);
    assert_eq!(versions.commits.lock().unwrap().len(), 1);
}

#[test]
fn edge_apply_pointer_duplicate_claims() {
    let (act, versions, _leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.push(n.claims[0].clone());
    }
    let _ = act.apply_pointer(&intent);
    assert_eq!(versions.commits.lock().unwrap().len(), 1);
}

#[test]
fn edge_clear_in_flight_empty_claims() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.clear();
    }
    let _ = act.clear_in_flight(&intent);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_clear_in_flight_no_selection() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.selection = None;
    }
    let _ = act.clear_in_flight(&intent);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_clear_in_flight_duplicate_claims() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims.push(n.claims[0].clone());
    }
    let _ = act.clear_in_flight(&intent);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_mark_internal_auto_alive() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    let act = actuator(
        versions,
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::AliveMatch),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "internal:auto",
        Some(old),
        identity(2, "inst-new", "ver-new", "exe-new", &[]),
        vec![switch_claim(3)],
    );
    assert_eq!(act.mark_in_flight(&intent), Ok(()));
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
}

#[test]
fn edge_reconcile_store_error() {
    let (act, versions, leases, _) = fixture();
    *versions.selection_fail.lock().unwrap() = true;
    assert_eq!(
        reconcile_pointer(&act, "openai.codex").unwrap_err().code,
        ErrorCode::IoError
    );
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_mark_lease_list_error() {
    let (act, _, leases, intent) = fixture();
    *leases.list_fail.lock().unwrap() = true;
    assert_eq!(
        act.mark_in_flight(&intent).unwrap_err().code,
        ErrorCode::IoError
    );
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
}

#[test]
fn edge_reconcile_preserves_fallback() {
    let (act, versions, leases, _) = fixture();
    versions.selection.lock().unwrap().status = VersionSelectionStatus::FallbackVerified;
    let mut lease = switch_claim(3);
    lease.expires_at_utc = fixed_time();
    lease.version_identity_ref = "ver-new".to_string();
    leases.push(lease);
    let result = reconcile_pointer(&act, "openai.codex").unwrap();
    assert_eq!(result.status, VersionSelectionStatus::FallbackVerified);
    assert_eq!(leases.removes.lock().unwrap().len(), 1);
}

#[test]
fn edge_mark_lease_list_valid() {
    let (act, _, leases, intent) = fixture();
    assert_eq!(act.mark_in_flight(&intent), Ok(()));
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
}

#[test]
fn edge_mark_in_flight_unknown_candidate() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.candidate.install_id = "unknown".to_string();
        n.candidate.verification_record_ref = "unknown".to_string();
    }
    let _ = act.mark_in_flight(&intent);
    assert_eq!(
        leases.writes.lock().unwrap()[0].version_identity_ref,
        "unknown"
    );
}

#[test]
fn edge_apply_pointer_unknown_candidate() {
    let (act, versions, _leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.candidate.install_id = "unknown".to_string();
        n.candidate.verification_record_ref = "unknown".to_string();
    }
    let _ = act.apply_pointer(&intent);
    assert_eq!(versions.commits.lock().unwrap()[0].0.install_id, "unknown");
}

#[test]
fn edge_clear_in_flight_unknown_candidate() {
    let (act, _versions, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.candidate.install_id = "unknown".to_string();
        n.candidate.verification_record_ref = "unknown".to_string();
    }
    let _ = act.clear_in_flight(&intent);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_reverify_unknown_staged_record_refused() {
    let (act, _versions, _leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.candidate.install_id = "unknown".to_string();
    }
    assert_eq!(
        act.reverify_identity(&intent).unwrap_err().code,
        ErrorCode::Unsupported
    );
}

#[test]
fn edge_apply_selection_error() {
    let old = identity(7, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let candidate = identity(8, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(old));
    let leases = FakeLeases::new();
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        Some(identity(4, "inst-prior", "ver-prior", "exe-prior", &[])),
        candidate,
        vec![switch_claim(3)],
    );
    *versions.selection_fail.lock().unwrap() = true;
    assert_eq!(
        act.apply_pointer(&intent).unwrap_err().code,
        ErrorCode::IoError
    );
    assert_eq!(versions.commits.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_apply_selection_valid() {
    let old = identity(7, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let candidate = identity(8, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(old));
    let leases = FakeLeases::new();
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        Some(identity(4, "inst-prior", "ver-prior", "exe-prior", &[])),
        candidate.clone(),
        vec![switch_claim(3)],
    );
    assert_eq!(act.apply_pointer(&intent), Ok(()));
    assert_eq!(*versions.commits.lock().unwrap(), vec![(candidate, 7)]);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_clear_list_error() {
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
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        None,
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![claim],
    );
    *leases.list_fail.lock().unwrap() = true;
    assert_eq!(
        act.clear_in_flight(&intent).unwrap_err().code,
        ErrorCode::IoError
    );
    assert_eq!(versions.commits.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_clear_list_valid() {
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
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        None,
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![claim],
    );
    assert_eq!(act.clear_in_flight(&intent), Ok(()));
    assert_eq!(versions.commits.lock().unwrap().len(), 0);
    assert_eq!(
        *leases.removes.lock().unwrap(),
        vec![("lease-base".to_string(), 3)]
    );
}

#[test]
fn edge_mark_zero_fencing() {
    let (act, _, leases, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims[0].fencing_revision = 0;
    }
    assert_eq!(act.mark_in_flight(&intent), Ok(()));
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
    assert_eq!(leases.writes.lock().unwrap()[0].fencing_revision, 0);
}

#[test]
fn edge_reverify_zero_fencing() {
    let (act, _, _, mut intent) = fixture();
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims[0].fencing_revision = 0;
    }
    assert_eq!(act.reverify_identity(&intent), Ok(()));
}

#[test]
fn edge_apply_zero_generation() {
    let (act, versions, _, intent) = fixture();
    versions
        .selection
        .lock()
        .unwrap()
        .version
        .as_mut()
        .unwrap()
        .active_generation = 0;
    assert_eq!(act.apply_pointer(&intent), Ok(()));
    assert_eq!(versions.commits.lock().unwrap().len(), 1);
    assert_eq!(versions.commits.lock().unwrap()[0].1, 0);
}

#[test]
fn edge_clear_zero_fencing() {
    let (act, _, leases, mut intent) = fixture();
    let claim = switch_claim(0);
    leases.push(claim.clone());
    if let SwitchIntent::Native(n) = &mut intent {
        n.claims[0].fencing_revision = 0;
    }
    assert_eq!(act.clear_in_flight(&intent), Ok(()));
    assert_eq!(
        leases.removes.lock().unwrap().as_slice(),
        &[(claim.lease_id, 0)]
    );
}
