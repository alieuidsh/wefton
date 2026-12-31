use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_artifacts::switch_coordinator::SwitchIntent;
use wefton_contracts::platform_policy_records::{
    InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    VersionSelectionResult, VersionSelectionStatus,
};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::JsonValue;
use wefton_policy_rules::native_policy::{
    ResolvedSavedPolicy, SavedPolicySource, UpdateChannelPolicy,
};
use wefton_state_ports::store::StoredRecord;
pub(crate) use wefton_testkit::{FakeClock, FakeStatePorts, FakeStore};

pub(crate) fn fixed_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_000_000)
}
pub(crate) fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "user-a".to_string(),
        data_dir_identity: "data-a".to_string(),
        project_id: Some("proj-1".to_string()),
    }
}
pub(crate) fn policy() -> ResolvedSavedPolicy {
    ResolvedSavedPolicy {
        choice: UpdateChannelPolicy::Auto,
        source: SavedPolicySource::ExplicitChannel,
    }
}
pub(crate) fn identity(
    generation: u64,
    install: &str,
    ver_ref: &str,
    exe: &str,
    assets: &[&str],
) -> LaunchVersionIdentity {
    LaunchVersionIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "switch".to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "cli".to_string(),
        install_id: install.to_string(),
        selected_version: "1.0.0".to_string(),
        artifact_identity: "art-1".to_string(),
        canonical_executable_identity: exe.to_string(),
        asset_identities: assets.iter().map(|a| (*a).to_string()).collect(),
        verification_record_ref: ver_ref.to_string(),
        capability_record_ref: "cap-1".to_string(),
        active_generation: generation,
        known_good_ref: None,
        provenance_ref: "prov-1".to_string(),
        integrity_evidence: IntegrityEvidence::NotFound,
    }
}
pub(crate) fn selection_result(version: LaunchVersionIdentity) -> VersionSelectionResult {
    VersionSelectionResult {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-sel".to_string(),
        scope: scope(),
        reason_code: "select".to_string(),
        status: VersionSelectionStatus::SelectedVerified,
        version: Some(version),
    }
}
pub(crate) fn switch_claim(fencing: u64) -> InstallationLease {
    InstallationLease {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-claim".to_string(),
        scope: scope(),
        reason_code: "claim".to_string(),
        lease_id: "lease-base".to_string(),
        runtime_id: "openai.codex".to_string(),
        install_id: "openai.codex".to_string(),
        version_identity_ref: "ver-old".to_string(),
        purpose: LeasePurpose::Switch,
        owner_identity: "leader".to_string(),
        owner_epoch: 1,
        fencing_revision: fencing,
        expires_at_utc: fixed_time() + Duration::from_secs(600),
        operation_id: "op-base".to_string(),
    }
}
pub(crate) fn native_intent(
    actor: &str,
    selection: Option<LaunchVersionIdentity>,
    candidate: LaunchVersionIdentity,
    claims: Vec<InstallationLease>,
) -> SwitchIntent {
    SwitchIntent::Native(Box::new(
        wefton_artifacts::native_switch::NativeSwitchIntent {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-intent".to_string(),
            scope: scope(),
            reason_code: "switch".to_string(),
            project: "proj-1".to_string(),
            runtime: "openai.codex".to_string(),
            actor: actor.to_string(),
            policy: policy(),
            selection,
            candidate,
            claims,
        },
    ))
}
pub(crate) fn unused_err() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "unused".to_string(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn set_staged(store: &FakeStore, install: &str, exe: &str, assets: Vec<String>) {
    let mut fields = BTreeMap::new();
    fields.insert(
        "canonical_executable_identity".to_string(),
        JsonValue::String(exe.to_string()),
    );
    let items: Vec<JsonValue> = assets.into_iter().map(JsonValue::String).collect();
    fields.insert("asset_identities".to_string(), JsonValue::Array(items));
    store.seed(
        "wefton.native.staged",
        StoredRecord {
            id: install.to_string(),
            version: 1,
            fields,
        },
    );
}
