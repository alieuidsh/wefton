use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use wefton_artifacts::native_lease::LeaseStore;
use wefton_artifacts::native_switch::{
    NativeSwitchActuator, native_switch_actuator, reconcile_pointer,
};
use wefton_artifacts::native_version::VersionStore;
use wefton_artifacts::switch_coordinator::{
    ArtifactKind, SwitchActuator, SwitchIntent, SwitchRequest,
};
use wefton_contracts::platform_policy_records::{
    InstallationLease, LaunchVersionIdentity, LeasePurpose, VersionSelectionResult,
};
use wefton_contracts::platform_tree_records::{
    TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus,
};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::redact::held_value_registry;

use crate::switch_rig::*;
use wefton_state_ports::store::StorePort;

fn reason(err: &WeftonError) -> &str {
    match err.details.get("reason") {
        Some(JsonValue::String(text)) => text.as_str(),
        _ => "",
    }
}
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
fn edge_actuator() -> NativeSwitchActuator {
    actuator(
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
    )
}
#[test]
fn edge_actuator_versions_valid() {
    assert_eq!(edge_actuator().kind(), ArtifactKind::Native);
}
#[test]
fn edge_actuator_leases_valid() {
    assert_eq!(edge_actuator().kind(), ArtifactKind::Native);
}

#[test]
fn edge_actuator_lifecycle_valid() {
    assert_eq!(edge_actuator().kind(), ArtifactKind::Native);
}

#[test]
fn edge_actuator_state_valid() {
    assert_eq!(edge_actuator().kind(), ArtifactKind::Native);
}

#[test]
fn edge_actuator_clock_valid() {
    assert_eq!(edge_actuator().kind(), ArtifactKind::Native);
}

#[test]
fn edge_mark_in_flight_human_live_tree() {
    let leases = FakeLeases::new();
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let act = actuator(
        FakeVersions::new(selection_result(old.clone())),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::AliveMatch),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:leader",
        Some(old),
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    assert_eq!(act.mark_in_flight(&intent), Ok(()));
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
}

#[test]
fn edge_reconcile_runtime_id_non_ascii() {
    let expected = selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    ));
    let act = actuator(
        FakeVersions::new(expected.clone()),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    assert_eq!(reconcile_pointer(&act, "執行環境").unwrap(), expected);
}

#[test]
fn a2b_native_switch_actuator_kind_native() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let act = actuator(
        versions,
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    assert_eq!(act.kind(), ArtifactKind::Native);
}

#[test]
fn a2b_native_switch_mark_in_flight_lease_600s() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let leases = FakeLeases::new();
    let lifecycle = FakeLifecycle::new(TreeLivenessStatus::Dead);
    let act = actuator(
        versions,
        leases.clone(),
        lifecycle.clone(),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:images-auto",
        Some(identity(
            1,
            "inst-old",
            "ver-old",
            "exe-old",
            &["asset-old"],
        )),
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    act.mark_in_flight(&intent).unwrap();
    assert_eq!(
        *lifecycle.observed_times.lock().unwrap(),
        vec![(fixed_time(), fixed_time())]
    );
    let written = leases.writes.lock().unwrap();
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].purpose, LeasePurpose::Switch);
    assert_eq!(written[0].install_id, "openai.codex");
    assert_eq!(written[0].version_identity_ref, "ver-new");
    assert_eq!(
        written[0].expires_at_utc,
        fixed_time() + Duration::from_millis(600_000)
    );
}

#[test]
fn a2b_native_switch_rejects_image_intent() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let leases = FakeLeases::new();
    let act = actuator(
        versions,
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = SwitchIntent::Image(Box::new(SwitchRequest {
        project_id: "proj-1".to_string(),
        actor: "human".to_string(),
        cli: "codex".to_string(),
    }));
    let err = act.mark_in_flight(&intent).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(leases.writes.lock().unwrap().is_empty());
}

#[test]
fn a2b_native_switch_live_tree_busy() {
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let leases = FakeLeases::new();
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::AliveMatch),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:images-auto",
        Some(identity(
            1,
            "inst-old",
            "ver-old",
            "exe-old",
            &["asset-old"],
        )),
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    let err = act.mark_in_flight(&intent).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(reason(&err), "busy");
    assert!(leases.writes.lock().unwrap().is_empty());
    assert!(versions.commits.lock().unwrap().is_empty());
}

#[test]
fn a2b_native_switch_recovery_hold_blocks() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let leases = FakeLeases::new();
    let state = Arc::new(FakeStatePorts::new());
    set_staged(
        &state.store,
        "inst-old",
        "exe-old",
        vec!["asset-old".to_string()],
    );
    leases.push(InstallationLease {
        purpose: LeasePurpose::RecoveryHold,
        runtime_id: "openai.codex".to_string(),
        install_id: "openai.codex".to_string(),
        lease_id: "hold-1".to_string(),
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-hold".to_string(),
        scope: scope(),
        reason_code: "hold".to_string(),
        version_identity_ref: "ver-old".to_string(),
        owner_identity: "system".to_string(),
        owner_epoch: 1,
        fencing_revision: 1,
        expires_at_utc: fixed_time() + Duration::from_secs(30),
        operation_id: "op-hold".to_string(),
    });
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state.clone(),
    );
    let intent = native_intent(
        "human:images-auto",
        Some(old.clone()),
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    let err = act.mark_in_flight(&intent).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(reason(&err), "busy");
    let sel = versions.selection("openai.codex").unwrap();
    assert_eq!(
        sel.version.as_ref().unwrap().canonical_executable_identity,
        "exe-old"
    );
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
fn a2b_native_switch_unknown_owner_unconfirmed() {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let versions = FakeVersions::new(selection_result(old.clone()));
    let act = actuator(
        versions.clone(),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Unconfirmed),
        Arc::new(FakeStatePorts::new()),
    );
    let intent = native_intent(
        "human:images-auto",
        Some(old.clone()),
        identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]),
        vec![switch_claim(1)],
    );
    let err = act.mark_in_flight(&intent).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(reason(&err), "unconfirmed");
    let sel = versions.selection("openai.codex").unwrap();
    assert_eq!(sel.version.as_ref().unwrap().install_id, "inst-old");
    assert_eq!(sel.version.as_ref().unwrap().active_generation, 1);
}

#[test]
fn a2b_native_switch_reverify_unchanged_ok() {
    let candidate = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let state = Arc::new(FakeStatePorts::new());
    set_staged(
        &state.store,
        "inst-new",
        "exe-new",
        vec!["asset-new".to_string()],
    );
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
        state,
    );
    let intent = native_intent("human:leader", None, candidate, vec![switch_claim(1)]);
    assert_eq!(act.reverify_identity(&intent), Ok(()));
}

#[test]
fn a2b_native_switch_swapped_asset_integrity_failed() {
    let state = Arc::new(FakeStatePorts::new());
    set_staged(
        &state.store,
        "inst-new",
        "exe-new",
        vec!["asset-bad".to_string()],
    );
    let candidate = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let act = actuator(
        versions.clone(),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state,
    );
    let intent = native_intent("human:leader", None, candidate, vec![switch_claim(1)]);
    let err = act.reverify_identity(&intent).unwrap_err();
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    assert_eq!(reason(&err), "integrity_failed");
    assert!(versions.commits.lock().unwrap().is_empty());
    let sel = versions.selection("openai.codex").unwrap();
    assert_eq!(sel.version.as_ref().unwrap().install_id, "inst-old");
}

#[test]
fn a2b_native_switch_swapped_executable_integrity_failed() {
    let state = Arc::new(FakeStatePorts::new());
    set_staged(
        &state.store,
        "inst-new",
        "exe-bad",
        vec!["asset-new".to_string()],
    );
    let candidate = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let versions = FakeVersions::new(selection_result(identity(
        1,
        "inst-old",
        "ver-old",
        "exe-old",
        &["asset-old"],
    )));
    let act = actuator(
        versions.clone(),
        FakeLeases::new(),
        FakeLifecycle::new(TreeLivenessStatus::Dead),
        state,
    );
    let intent = native_intent("human:leader", None, candidate, vec![switch_claim(1)]);
    let err = act.reverify_identity(&intent).unwrap_err();
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    assert_eq!(reason(&err), "integrity_failed");
    assert!(versions.commits.lock().unwrap().is_empty());
    let sel = versions.selection("openai.codex").unwrap();
    assert_eq!(sel.version.as_ref().unwrap().install_id, "inst-old");
}

fn runtime_fixture(
    runtime: &str,
    status: TreeLivenessStatus,
) -> (
    NativeSwitchActuator,
    Arc<FakeLeases>,
    Arc<FakeVersions>,
    SwitchIntent,
) {
    let old = identity(1, "inst-old", "ver-old", "exe-old", &["asset-old"]);
    let candidate = identity(2, "inst-new", "ver-new", "exe-new", &["asset-new"]);
    let leases = FakeLeases::new();
    let state = Arc::new(FakeStatePorts::new());
    set_staged(
        &state.store,
        "inst-new",
        "exe-new",
        vec!["asset-new".to_string()],
    );
    let versions = FakeVersions::new(selection_result(old.clone()));
    let act = actuator(
        versions.clone(),
        leases.clone(),
        FakeLifecycle::new(status),
        state,
    );
    let mut intent = native_intent("human:leader", Some(old), candidate, vec![]);
    if let SwitchIntent::Native(native) = &mut intent {
        native.runtime = runtime.to_string();
    }
    (act, leases, versions, intent)
}

#[test]
fn edge_mark_in_flight_runtime_empty() {
    let (act, leases, versions, intent) = runtime_fixture("", TreeLivenessStatus::Dead);
    let _ = act.mark_in_flight(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
    assert_eq!(leases.writes.lock().unwrap()[0].runtime_id, "");
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_mark_in_flight_runtime_whitespace() {
    let (act, leases, versions, intent) = runtime_fixture("   ", TreeLivenessStatus::Dead);
    let _ = act.mark_in_flight(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
    assert_eq!(leases.writes.lock().unwrap()[0].runtime_id, "   ");
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_mark_in_flight_runtime_non_ascii() {
    let (act, leases, _versions, intent) = runtime_fixture("運行時", TreeLivenessStatus::Dead);
    assert_eq!(act.mark_in_flight(&intent), Ok(()));
    let writes = leases.writes.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].runtime_id, "運行時");
}

#[test]
fn edge_reverify_identity_runtime_empty() {
    let (act, leases, versions, intent) = runtime_fixture("", TreeLivenessStatus::Dead);
    let _ = act.reverify_identity(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_reverify_identity_runtime_whitespace() {
    let (act, leases, versions, intent) = runtime_fixture("   ", TreeLivenessStatus::Dead);
    let _ = act.reverify_identity(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_reverify_identity_runtime_non_ascii() {
    let (act, leases, _versions, intent) = runtime_fixture("運行時", TreeLivenessStatus::Dead);
    assert!(act.reverify_identity(&intent).is_ok());
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_apply_pointer_runtime_empty() {
    let (act, leases, _versions, intent) = runtime_fixture("", TreeLivenessStatus::Dead);
    let _ = act.apply_pointer(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_apply_pointer_runtime_whitespace() {
    let (act, leases, _versions, intent) = runtime_fixture("   ", TreeLivenessStatus::Dead);
    let _ = act.apply_pointer(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_apply_pointer_runtime_non_ascii() {
    let (act, leases, _versions, intent) = runtime_fixture("運行時", TreeLivenessStatus::Dead);
    assert!(act.apply_pointer(&intent).is_ok());
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_clear_in_flight_runtime_empty() {
    let (act, leases, versions, intent) = runtime_fixture("", TreeLivenessStatus::Dead);
    let _ = act.clear_in_flight(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_clear_in_flight_runtime_whitespace() {
    let (act, leases, versions, intent) = runtime_fixture("   ", TreeLivenessStatus::Dead);
    let _ = act.clear_in_flight(&intent);
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
    assert_eq!(*versions.mutations.lock().unwrap(), 0);
}

#[test]
fn edge_clear_in_flight_runtime_non_ascii() {
    let (act, leases, _versions, intent) = runtime_fixture("運行時", TreeLivenessStatus::Dead);
    assert!(act.clear_in_flight(&intent).is_ok());
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_mark_in_flight_runtime_valid() {
    let (act, leases, _versions, intent) =
        runtime_fixture("openai.codex", TreeLivenessStatus::Dead);
    assert!(act.mark_in_flight(&intent).is_ok());
    assert_eq!(leases.writes.lock().unwrap().len(), 1);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_reverify_identity_runtime_valid() {
    let (act, leases, _versions, intent) =
        runtime_fixture("openai.codex", TreeLivenessStatus::Dead);
    assert!(act.reverify_identity(&intent).is_ok());
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_apply_pointer_runtime_valid() {
    let (act, leases, _versions, intent) =
        runtime_fixture("openai.codex", TreeLivenessStatus::Dead);
    assert!(act.apply_pointer(&intent).is_ok());
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}

#[test]
fn edge_clear_in_flight_runtime_valid() {
    let (act, leases, _versions, intent) =
        runtime_fixture("openai.codex", TreeLivenessStatus::Dead);
    assert!(act.clear_in_flight(&intent).is_ok());
    assert_eq!(leases.writes.lock().unwrap().len(), 0);
    assert_eq!(leases.removes.lock().unwrap().len(), 0);
}
