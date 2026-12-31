#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkIdentity {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub project_id: String,
    pub agent_id: String,
    pub run_id: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub attempt_id: String,
    pub request_message_ids: Vec<String>,
    pub task_ids: Vec<String>,
    pub runtime_id: String,
    pub mode: String,
    pub context_identity_ref: String,
    pub owner_epoch: u64,
    pub checkpoint_ref: Option<String>,
    pub stop_intent_revision: u64,
    pub predecessor_attempt_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkClaimStatus {
    Claimed,
    Existing,
    Conflict,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkClaimResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_tree_records::WorkClaimStatus,
    pub identity: crate::platform_tree_records::WorkIdentity,
    pub owner_epoch: u64,
    pub durable_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisionMechanism {
    Job,
    Watchdog,
    JobAndWatchdog,
    ProcessGroup,
    PlatformNative,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignmentStatus {
    Verified,
    NotApplicable,
    Unverified,
    Failed,
    ProcessGroup,
}

impl AssignmentStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::NotApplicable => "notapplicable",
            Self::Unverified => "unverified",
            Self::Failed => "failed",
            Self::ProcessGroup => "process_group",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessTreeIdentity {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub tree_id: String,
    pub work_identity_ref: String,
    pub owner_epoch: u64,
    pub boot_identity: String,
    pub root_pid: u32,
    pub root_start_identity: String,
    pub supervision_ref: String,
    pub supervision_mechanism: crate::platform_tree_records::SupervisionMechanism,
    pub assignment_status: crate::platform_tree_records::AssignmentStatus,
    pub mechanism_evidence_ref: String,
    pub lifecycle_claim_ref: String,
    pub backend_invocation_id: String,
    pub launch_version_ref: String,
    pub created_at: std::time::SystemTime,
    pub last_verified_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRegistrationStatus {
    Registered,
    AlreadyRegistered,
    Conflict,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRegistrationResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_tree_records::TreeRegistrationStatus,
    pub tree: Option<crate::platform_tree_records::ProcessTreeIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleClaim {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub data_dir_identity: String,
    pub owner_identity: String,
    pub owner_epoch: u64,
    pub fencing_revision: u64,
    pub resource_identity: String,
    pub claim_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleClaimStatus {
    Acquired,
    Released,
    Busy,
    Stale,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleClaimResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_tree_records::LifecycleClaimStatus,
    pub claim: Option<crate::platform_tree_records::LifecycleClaim>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeCloseMode {
    Drain,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeLivenessStatus {
    AliveMatch,
    Dead,
    IdentityMismatch,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeCloseStatus {
    VerifiedDead,
    AlreadyGone,
    CleanupUnconfirmed,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedScopeEvidence {
    pub owned_scope: String,
    pub evidence_ref: String,
    pub observed_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeLivenessRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub tree: crate::platform_tree_records::ProcessTreeIdentity,
    pub fresh: bool,
    pub deadline: crate::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeLivenessResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_tree_records::TreeLivenessStatus,
    pub evidence: Vec<crate::platform_tree_records::OwnedScopeEvidence>,
    pub cause: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeCloseRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub tree: crate::platform_tree_records::ProcessTreeIdentity,
    pub mode: crate::platform_tree_records::TreeCloseMode,
    pub reason: String,
    pub deadline: crate::platform_records::PlatformDeadline,
    pub cancel_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeCloseResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_tree_records::TreeCloseStatus,
    pub tree_id: String,
    pub verified_scopes: Vec<String>,
    pub unconfirmed_scopes: Vec<String>,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub pending_operation_id: Option<String>,
}

#[cfg(test)]
mod assignment_status_tests {
    use super::AssignmentStatus;

    #[test]
    fn assignment_status_stable_spelling() {
        for status in [
            AssignmentStatus::Verified,
            AssignmentStatus::NotApplicable,
            AssignmentStatus::Unverified,
            AssignmentStatus::Failed,
        ] {
            assert_eq!(status.as_str(), format!("{status:?}").to_lowercase());
        }
        assert_eq!(AssignmentStatus::ProcessGroup.as_str(), "process_group");
    }
}
