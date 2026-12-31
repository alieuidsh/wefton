#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedVerificationEvidence {
    pub algorithm: String,
    pub result: bool,
    pub evidence_ref: String,
}

/// The install id of one verified binary: `host-` plus its lowercase hex
/// digest. The ONE derivation; every entry uses it, so a lock taken for
/// a digest always meets the lock a turn holds for it. `None` (empty or
/// non-hex) means the entry cannot name its install and must refuse.
pub fn install_for_digest(digest: &str) -> Option<String> {
    let hash = digest.strip_prefix("sha256:").unwrap_or(digest);
    if hash.is_empty() || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("host-{}", hash.to_ascii_lowercase()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrityEvidence {
    PublishedVerified(crate::platform_policy_records::PublishedVerificationEvidence),
    LocalWindowsVerified { executable_sha256: String },
    NotPublished,
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchVersionIdentity {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub runtime_id: String,
    pub mode: String,
    pub install_id: String,
    pub selected_version: String,
    pub artifact_identity: String,
    pub canonical_executable_identity: String,
    pub asset_identities: Vec<String>,
    pub verification_record_ref: String,
    pub capability_record_ref: String,
    pub active_generation: u64,
    pub known_good_ref: Option<String>,
    pub provenance_ref: String,
    pub integrity_evidence: crate::platform_policy_records::IntegrityEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionSelectionStatus {
    SelectedVerified,
    FallbackVerified,
    NoUsableVersion,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionSelectionResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_policy_records::VersionSelectionStatus,
    pub version: Option<crate::platform_policy_records::LaunchVersionIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeasePurpose {
    Stage,
    Switch,
    RunUse,
    RecoveryHold,
    Cleanup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseOperation {
    Acquire,
    Renew,
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseStatus {
    Granted,
    Renewed,
    Released,
    Busy,
    Stale,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationLease {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub lease_id: String,
    pub runtime_id: String,
    pub install_id: String,
    pub version_identity_ref: String,
    pub purpose: crate::platform_policy_records::LeasePurpose,
    pub owner_identity: String,
    pub owner_epoch: u64,
    pub fencing_revision: u64,
    pub expires_at_utc: std::time::SystemTime,
    pub operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation: crate::platform_policy_records::LeaseOperation,
    pub lease: crate::platform_policy_records::InstallationLease,
    pub expected_fencing_revision: u64,
    /// The install generation the plan saw: `None` when the install's lease
    /// group was absent, `Some(generation)` otherwise. The launch grant
    /// compares this against the stored install generation, which only an
    /// install change (stage, switch, replace, remove, cleanup) moves; a
    /// neighbour's run lease never does. The grant assigns the lease's own
    /// fencing number itself, inside its own transaction.
    pub expected_install_generation: Option<u64>,
    pub work_identity_ref: Option<String>,
    pub tree_identity_ref: Option<String>,
    pub deadline: crate::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_policy_records::LeaseStatus,
    pub lease: Option<crate::platform_policy_records::InstallationLease>,
    pub owner_ref: Option<String>,
    pub operation_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkMode {
    Full,
    None,
    Allowlist,
}

impl NetworkMode {
    /// What a project network of `none` means where it is enforced (Linux): one line, English
    /// then Traditional Chinese.
    pub const NONE_MEANS_OFFLINE: &'static str = "Project network none means fully offline: every agent of this project runs without network, so an agent that needs a cloud model fails until a later release adds a model relay. / 專案網路 none 代表完全離線：此專案的每個代理都沒有網路，需要雲端模型的代理會失敗，直到之後的版本加入模型中繼為止。";
    /// Why Windows refuses a project network of `none` or `allowlist`: one line, English then
    /// Traditional Chinese.
    pub const WINDOWS_FULL_ONLY: &'static str = "Windows cannot keep an agent offline or on an allowlist, so a project network of none or allowlist is refused; set the project network to full. / Windows 無法讓代理離線或只連允許清單，因此拒絕專案網路 none 或 allowlist；請將專案網路設為 full。";
}

/// The network a runtime effectively runs with: pi runs every turn in a
/// network namespace of its own with only the model relay inside, whatever
/// the project says; its model traffic goes through the relay, never the
/// network, so a task that needs the network belongs to another runtime.
/// Every other runtime follows the project policy. This is the one function
/// that decides it: launch admission and the role packs both ask it.
pub fn effective_network_for_runtime(runtime_id: &str, policy: NetworkMode) -> NetworkMode {
    if runtime_id == "pi.pi" {
        NetworkMode::None
    } else {
        policy
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPolicy {
    pub mode: crate::platform_policy_records::NetworkMode,
    pub domain_policy_ref: Option<String>,
    pub native_cidr_policy_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMetadataAuthority {
    pub authority_ref: String,
    pub owner_agent_id: String,
    pub own_branch_ref: String,
    pub expected_head: String,
    pub source_repository_identity: String,
    pub copy_worktree_identity: String,
    pub copy_metadata_identity: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectivePolicy {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub actor_ref: String,
    pub authorization_revision: u64,
    pub policy_revision: u64,
    pub role: String,
    pub work_access: String,
    pub approved_root_identities: Vec<String>,
    pub reference_roots: Vec<String>,
    pub review_roots: Vec<String>,
    pub data_mounts: Vec<String>,
    pub git_metadata_roots: Vec<String>,
    pub git_metadata_authority: Option<GitMetadataAuthority>,
    pub state_identity: String,
    pub version_evidence: Option<LaunchVersionEvidence>,
    pub sign_in_store_access_ref: String,
    pub install_identity: String,
    pub env_name_allowlist: Vec<String>,
    pub secret_ref_names: Vec<String>,
    pub network: crate::platform_policy_records::NetworkPolicy,
    pub effective_limits:
        std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    pub stop_intent_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchVersionEvidence {
    pub runtime_id: String,
    pub runtime_version: String,
    pub schema_hash: String,
    pub binary_hash: String,
    pub evidence_ref: String,
    pub expires_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecisionStatus {
    Authorized,
    Denied,
    ChangedRequiresReconcile,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryPolicyRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub policy: crate::platform_policy_records::EffectivePolicy,
    pub saved_policy_revision: u64,
    pub saved_authorization_revision: u64,
    pub checkpoint_ref: String,
    pub deadline: crate::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDecisionResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_policy_records::PolicyDecisionStatus,
    pub effective_policy_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationClock {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub boot_identity: String,
    pub owner_epoch: u64,
    pub started_utc: std::time::SystemTime,
    pub remaining_ms: u64,
    pub elapsed_awake_ms: u64,
    pub elapsed_suspend_ms: u64,
    pub absolute_not_after_utc: Option<std::time::SystemTime>,
    pub phase: String,
    pub cancel_revision: u64,
    pub clock_evidence: crate::platform_records::ClockEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClockReconcileStatus {
    WithinDeadline,
    Expired,
    ClockUnconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockReconcileResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_policy_records::ClockReconcileStatus,
    pub remaining_ms: u64,
    pub elapsed_awake_ms: u64,
    pub elapsed_suspend_ms: u64,
    pub clock_evidence: crate::platform_records::ClockEvidence,
    pub evidence_ref: Option<String>,
}

/// Default Linux weight for the run slice and for seats with no overrides.
pub const SEAT_CPU_WEIGHT: u32 = 25;

/// The run pool reserves two logical CPUs for the host where possible.
pub fn cpu_machine_pool_cores(threads: u32) -> f64 {
    let threads = f64::from(threads.max(1));
    (threads - 2.0).max(threads / 4.0).max(1.0)
}

/// The default role's share of the run pool, in cores rounded to halves.
pub fn cpu_default_cores(threads: u32, max_concurrent: u32, role_key: &str) -> f64 {
    let share = cpu_machine_pool_cores(threads) / f64::from(max_concurrent.max(1));
    let worker = ((share * 2.0).round() / 2.0).clamp(2.0, 8.0);
    match role_key {
        "reviewer" | "check" => (worker.round() / 2.0).max(1.0),
        _ => worker,
    }
}

/// Linux CPUQuota in basis points of one core.
pub fn cpu_quota_basis_points(cores: f64) -> u64 {
    (cores * 10_000.0).round().max(0.0) as u64
}

/// The default run pool in basis points of one core on the current machine.
pub fn default_pool_bp() -> u64 {
    cpu_quota_basis_points(cpu_machine_pool_cores(
        wefton_foundation::fs_probe::host_logical_cpus(),
    ))
}

/// Fixed resource divisor so automatic admission never shrinks a turn's budget.
pub const CPU_DEFAULT_MAX_CONCURRENT: u32 = 8;

/// CPU and memory use the explicit project count or the fixed divisor.
pub fn cpu_max_concurrent_of(stored_limits: &wefton_foundation::core_error::JsonValue) -> u32 {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let capped = match stored_limits {
        JsonValue::Object(top) => match top.get("runner") {
            Some(JsonValue::Object(section)) => match section.get("maxConcurrent") {
                Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
                Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => *value as u64,
                _ => return CPU_DEFAULT_MAX_CONCURRENT,
            },
            _ => return CPU_DEFAULT_MAX_CONCURRENT,
        },
        _ => return CPU_DEFAULT_MAX_CONCURRENT,
    };
    u32::try_from(capped)
        .ok()
        .filter(|capped| (1..=100).contains(capped))
        .unwrap_or(CPU_DEFAULT_MAX_CONCURRENT)
}

#[cfg(test)]
mod effective_network_tests {
    use super::*;

    #[test]
    fn pi_is_offline_whatever_the_project_says() {
        for policy in [NetworkMode::Full, NetworkMode::Allowlist, NetworkMode::None] {
            assert_eq!(
                effective_network_for_runtime("pi.pi", policy.clone()),
                NetworkMode::None,
                "{policy:?}"
            );
        }
    }

    #[test]
    fn other_runtimes_follow_the_project() {
        for policy in [NetworkMode::Full, NetworkMode::Allowlist, NetworkMode::None] {
            for runtime in ["openai.codex", "meta.muse", "pi.pi2", ""] {
                assert_eq!(
                    effective_network_for_runtime(runtime, policy.clone()),
                    policy,
                    "{runtime} {policy:?}"
                );
            }
        }
    }
}
