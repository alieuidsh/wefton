use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use wefton_contracts::platform_policy_records::{
    InstallationLease, LaunchVersionIdentity, LeasePurpose,
};
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeLivenessRequest, TreeLivenessStatus,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_foundation::redact::held_value_registry;

const AUTO_ACTOR: &str = "human:images-auto";
const SWITCH_LEASE_MS: u64 = 600_000;
const STAGED_PROBE_COLLECTION: &str = "wefton.native.staged";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSwitchIntent {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub project: String,
    pub runtime: String,
    pub actor: String,
    pub policy: wefton_policy_rules::native_policy::ResolvedSavedPolicy,
    pub selection: Option<wefton_contracts::platform_policy_records::LaunchVersionIdentity>,
    pub candidate: wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    pub claims: Vec<wefton_contracts::platform_policy_records::InstallationLease>,
}

#[derive(Clone)]
pub struct NativeSwitchActuator {
    _versions: std::sync::Arc<dyn crate::native_version::VersionStore>,
    _leases: std::sync::Arc<dyn crate::native_lease::LeaseStore>,
    _lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

fn error_with_reason(code: ErrorCode, reason: &str) -> WeftonError {
    let held = held_value_registry();
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_foundation::core_error::wefton_error(code, reason, &details, &held)
}

fn native_intent(
    intent: &crate::switch_coordinator::SwitchIntent,
) -> Result<&NativeSwitchIntent, WeftonError> {
    match intent {
        crate::switch_coordinator::SwitchIntent::Native(inner) => Ok(inner),
        crate::switch_coordinator::SwitchIntent::Image(_) => {
            let held = held_value_registry();
            Err(wefton_foundation::core_error::wefton_error(
                ErrorCode::InvalidInput,
                "invalid switch intent",
                &BTreeMap::new(),
                &held,
            ))
        }
    }
}

fn launch_identities_match(
    recorded: &LaunchVersionIdentity,
    observed: &LaunchVersionIdentity,
) -> bool {
    recorded.canonical_executable_identity == observed.canonical_executable_identity
        && recorded.asset_identities == observed.asset_identities
}

fn observed_staged_identity(
    state: &dyn wefton_state_ports::store::StatePorts,
    candidate: &LaunchVersionIdentity,
) -> Result<LaunchVersionIdentity, WeftonError> {
    let project = candidate
        .scope
        .project_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| error_with_reason(ErrorCode::InvalidInput, "project_missing"))?;
    let Some(record) = state
        .project_store(project)?
        .get(STAGED_PROBE_COLLECTION, &candidate.install_id)?
    else {
        return Err(error_with_reason(ErrorCode::Unsupported, "unconfirmed"));
    };
    let Some(JsonValue::String(exe)) = record.fields.get("canonical_executable_identity") else {
        return Err(error_with_reason(ErrorCode::Unsupported, "unconfirmed"));
    };
    let Some(JsonValue::Array(items)) = record.fields.get("asset_identities") else {
        return Err(error_with_reason(ErrorCode::Unsupported, "unconfirmed"));
    };
    let Some(assets) = items
        .iter()
        .map(|value| match value {
            JsonValue::String(text) => Some(text.clone()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Err(error_with_reason(ErrorCode::Unsupported, "unconfirmed"));
    };
    let mut observed = candidate.clone();
    observed.canonical_executable_identity = exe.clone();
    observed.asset_identities = assets;
    Ok(observed)
}

fn tree_for_selection(selection: &LaunchVersionIdentity, now: SystemTime) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: selection.interface_revision.clone(),
        schema_version: selection.schema_version,
        request_id: selection.request_id.clone(),
        scope: selection.scope.clone(),
        reason_code: selection.reason_code.clone(),
        tree_id: selection.verification_record_ref.clone(),
        work_identity_ref: selection.capability_record_ref.clone(),
        owner_epoch: selection.active_generation,
        boot_identity: selection.artifact_identity.clone(),
        root_pid: 1,
        root_start_identity: selection.canonical_executable_identity.clone(),
        supervision_ref: selection.provenance_ref.clone(),
        supervision_mechanism: wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
        assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::Verified,
        mechanism_evidence_ref: selection.verification_record_ref.clone(),
        lifecycle_claim_ref: selection.verification_record_ref.clone(),
        backend_invocation_id: selection.install_id.clone(),
        launch_version_ref: selection.verification_record_ref.clone(),
        created_at: now,
        last_verified_at: now,
    }
}

fn liveness_request(tree: ProcessTreeIdentity) -> TreeLivenessRequest {
    TreeLivenessRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: tree.scope.clone(),
        reason_code: tree.reason_code.clone(),
        tree,
        fresh: true,
        deadline: PlatformDeadline {
            operation_id: "switch".to_string(),
            phase: "liveness".to_string(),
            remaining_ms: 2_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
        },
    }
}

fn barrier_check(
    actuator: &NativeSwitchActuator,
    native: &NativeSwitchIntent,
) -> Result<(), WeftonError> {
    let held_leases = actuator._leases.list(switch_lease_key(&native.runtime))?;
    for lease in &held_leases {
        if lease.purpose == LeasePurpose::RecoveryHold && lease.runtime_id == native.runtime {
            return Err(error_with_reason(ErrorCode::Conflict, "busy"));
        }
    }
    let Some(selection) = native.selection.as_ref() else {
        return Ok(());
    };
    let request = liveness_request(tree_for_selection(selection, actuator._clock.now()));
    let liveness = actuator._lifecycle.liveness(&request)?;
    match liveness.status {
        TreeLivenessStatus::Unconfirmed => {
            Err(error_with_reason(ErrorCode::Unsupported, "unconfirmed"))
        }
        TreeLivenessStatus::AliveMatch if auto_actor_blocked(native) => {
            Err(error_with_reason(ErrorCode::Conflict, "busy"))
        }
        _ => Ok(()),
    }
}

fn auto_actor_blocked(native: &NativeSwitchIntent) -> bool {
    native.actor == AUTO_ACTOR
}

fn switch_expiry(now: SystemTime) -> Result<SystemTime, WeftonError> {
    let invalid = || error_with_reason(ErrorCode::InvalidInput, "invalid_switch_clock");
    let elapsed = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| invalid())?;
    // Round up so serialization never shortens the requested lifetime.
    let ms = u64::try_from(elapsed.as_nanos().div_ceil(1_000_000))
        .map_err(|_| invalid())?
        .checked_add(SWITCH_LEASE_MS)
        .ok_or_else(invalid)?;
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_millis(ms))
        .ok_or_else(invalid)
}

fn switch_lease_key(runtime_id: &str) -> &str {
    runtime_id
}

fn switch_lease_for_runtime(
    leases: &dyn crate::native_lease::LeaseStore,
    runtime_id: &str,
) -> Result<Option<InstallationLease>, WeftonError> {
    let listed = leases.list(switch_lease_key(runtime_id))?;
    Ok(listed
        .into_iter()
        .find(|lease| lease.purpose == LeasePurpose::Switch && lease.runtime_id == runtime_id))
}

pub fn native_switch_actuator(
    versions: std::sync::Arc<dyn crate::native_version::VersionStore>,
    leases: std::sync::Arc<dyn crate::native_lease::LeaseStore>,
    lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::native_switch::NativeSwitchActuator {
    NativeSwitchActuator {
        _versions: versions,
        _leases: leases,
        _lifecycle: lifecycle,
        _state: state,
        _clock,
    }
}

impl crate::switch_coordinator::SwitchActuator for NativeSwitchActuator {
    fn kind(&self) -> crate::switch_coordinator::ArtifactKind {
        crate::switch_coordinator::ArtifactKind::Native
    }
    fn mark_in_flight(
        &self,
        intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let native = native_intent(intent)?;
        barrier_check(self, native)?;
        let fencing = native
            .claims
            .first()
            .map(|claim| claim.fencing_revision)
            .unwrap_or(0);
        let lease_id = opaque_id_text(&new_id("lease")?).to_string();
        let operation_id = opaque_id_text(&new_id("op")?).to_string();
        let expires_at_utc = switch_expiry(self._clock.now())?;
        let owner_epoch = native
            .claims
            .first()
            .map(|claim| claim.owner_epoch)
            .unwrap_or(1);
        let lease = InstallationLease {
            interface_revision: native.interface_revision.clone(),
            schema_version: native.schema_version,
            request_id: native.request_id.clone(),
            scope: native.scope.clone(),
            reason_code: native.reason_code.clone(),
            lease_id,
            runtime_id: native.runtime.clone(),
            install_id: switch_lease_key(&native.runtime).to_string(),
            version_identity_ref: native.candidate.verification_record_ref.clone(),
            purpose: LeasePurpose::Switch,
            owner_identity: native.actor.clone(),
            owner_epoch,
            fencing_revision: fencing,
            expires_at_utc,
            operation_id,
        };
        self._leases.write(&lease, fencing)?;
        Ok(())
    }
    fn reverify_identity(
        &self,
        intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let native = native_intent(intent)?;
        if native.scope.project_id.as_deref() != Some(&native.project)
            || native.candidate.scope != native.scope
        {
            return Err(error_with_reason(ErrorCode::InvalidInput, "scope_mismatch"));
        }
        let observed = observed_staged_identity(self._state.as_ref(), &native.candidate)?;
        if launch_identities_match(&native.candidate, &observed) {
            Ok(())
        } else {
            Err(error_with_reason(
                ErrorCode::IntegrityFailure,
                "integrity_failed",
            ))
        }
    }
    fn apply_pointer(
        &self,
        intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let native = native_intent(intent)?;
        let current = self._versions.selection(&native.runtime)?;
        let expected_generation = current
            .version
            .as_ref()
            .map(|item| item.active_generation)
            .or_else(|| native.selection.as_ref().map(|item| item.active_generation))
            .unwrap_or(0);
        self._versions
            .commit_active(&native.candidate, expected_generation)?;
        Ok(())
    }
    fn clear_in_flight(
        &self,
        intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let native = native_intent(intent)?;
        // The scoped writer increments the high-water revision on a grant.
        // A retried request with the same owner cannot clear a later fence.
        let granted = native
            .claims
            .first()
            .map_or(0, |c| c.fencing_revision)
            .checked_add(1);
        let leases = self._leases.list(switch_lease_key(&native.runtime))?;
        let ours = leases.iter().find(|lease| {
            lease.purpose == LeasePurpose::Switch
                && lease.runtime_id == native.runtime
                && lease.scope == native.scope
                && Some(lease.fencing_revision) == granted
                && lease.request_id == native.request_id
                && lease.owner_identity == native.actor
                && lease.owner_epoch == native.claims.first().map_or(1, |c| c.owner_epoch)
                && lease.version_identity_ref == native.candidate.verification_record_ref
        });
        let Some(lease) = ours.or_else(|| {
            leases.iter().find(|lease| {
                lease.purpose == LeasePurpose::Switch
                    && lease.runtime_id == native.runtime
                    && lease.scope == native.scope
                    && native.claims.contains(lease)
            })
        }) else {
            return Ok(());
        };
        self._leases
            .remove(&lease.lease_id, lease.fencing_revision)?;
        Ok(())
    }
}

pub fn reconcile_pointer(
    actuator: &crate::native_switch::NativeSwitchActuator,
    runtime_id: &str,
) -> Result<
    wefton_contracts::platform_policy_records::VersionSelectionResult,
    wefton_foundation::core_error::WeftonError,
> {
    if runtime_id.trim().is_empty() {
        let held = held_value_registry();
        return Err(wefton_foundation::core_error::wefton_error(
            ErrorCode::InvalidInput,
            "runtime id required",
            &BTreeMap::new(),
            &held,
        ));
    }
    let selection = actuator._versions.selection(runtime_id)?;
    let Some(lease) = switch_lease_for_runtime(actuator._leases.as_ref(), runtime_id)? else {
        return Ok(selection);
    };
    let now = actuator._clock.now();
    if lease.expires_at_utc > now {
        return Ok(selection);
    }
    let committed = selection
        .version
        .as_ref()
        .is_some_and(|active| active.verification_record_ref == lease.version_identity_ref);
    let mut result = selection;
    if committed
        && let Some(previous) = actuator._versions.known_good(runtime_id)?
        && let Some(version) = result.version.as_mut()
    {
        version.known_good_ref = Some(previous.verification_record_ref);
    }
    actuator
        ._leases
        .remove(&lease.lease_id, lease.fencing_revision)?;
    Ok(result)
}

#[test]
fn crartifacts_21_encoded_expiry() {
    use wefton_contracts::platform_records::PlatformScope;
    let epoch = SystemTime::UNIX_EPOCH;
    for (us, ms) in [(1_000_500, 601_001), (1_000_000, 601_000)] {
        let expires_at_utc = switch_expiry(epoch + Duration::from_micros(us)).unwrap();
        assert_eq!(expires_at_utc, epoch + Duration::from_millis(ms));
        let grant = InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: PlatformScope {
                os: "linux".into(),
                user_identity: "user".into(),
                data_dir_identity: "data".into(),
                project_id: Some("project".into()),
            },
            reason_code: "switch".into(),
            lease_id: "lease".into(),
            runtime_id: "runtime".into(),
            install_id: "runtime".into(),
            version_identity_ref: "version".into(),
            purpose: LeasePurpose::Switch,
            owner_identity: "actor".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc,
            operation_id: "operation".into(),
        };
        crate::native_lease::encode_group(1, 0, &[grant]).unwrap();
    }
    assert!(switch_expiry(epoch - Duration::from_millis(1)).is_err());
    if let Some(late) = epoch.checked_add(Duration::from_millis(u64::MAX)) {
        assert!(switch_expiry(late).is_err());
    }
}
