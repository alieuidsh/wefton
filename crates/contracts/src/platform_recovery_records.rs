#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleEventKind {
    SuspendNotice,
    Resume,
    ShutdownNotice,
    SignOut,
    EligibleStart,
    AppFailure,
    IntentionalStop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleEvent {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub event_id: String,
    pub event_sequence: u64,
    pub boot_identity: String,
    pub login_session_identity: String,
    pub event: crate::platform_recovery_records::LifecycleEventKind,
    pub observed_at: std::time::SystemTime,
    pub notice_deadline: Option<crate::platform_records::PlatformDeadline>,
    pub clock_evidence: crate::platform_records::ClockEvidence,
    pub stop_intent_revision: u64,
    pub relaunch_attempt_ledger_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleEventStatus {
    Accepted,
    Duplicate,
    Stale,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleNextPhase {
    Flush,
    Reconcile,
    Quiesce,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleEventResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_recovery_records::LifecycleEventStatus,
    pub next_phase: crate::platform_recovery_records::LifecycleNextPhase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelaunchAdmissionStatus {
    Admitted,
    Exhausted,
    Ineligible,
    ClockUnconfirmed,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchAttemptRecord {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub attempt_id: String,
    pub started_at_utc: std::time::SystemTime,
    pub boot_identity: String,
    pub owner_epoch: u64,
    pub admission_status: crate::platform_recovery_records::RelaunchAdmissionStatus,
    pub ledger_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchAdmissionResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_recovery_records::RelaunchAdmissionStatus,
    pub record: Option<crate::platform_recovery_records::RelaunchAttemptRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryFlushRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub event_id: String,
    pub owner_epoch: u64,
    pub work_ids: Vec<String>,
    pub stop_intent_revision: u64,
    pub notice_deadline: Option<crate::platform_records::PlatformDeadline>,
    pub deadline: crate::platform_records::PlatformDeadline,
    pub cancel_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedRevision {
    pub owner_area: String,
    pub record_ref: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryFlushStatus {
    Durable,
    Partial,
    Pending,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryFlushResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_recovery_records::RecoveryFlushStatus,
    pub flush_id: String,
    pub committed_revisions: Vec<crate::platform_recovery_records::CommittedRevision>,
    pub pending_operation_ids: Vec<String>,
    pub unconfirmed_tree_ids: Vec<String>,
    pub completed_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryReconcileRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub recovery_id: String,
    pub event_id: String,
    pub owner_epoch: u64,
    pub work_ids: Vec<String>,
    pub checkpoint_revision: u64,
    pub stop_intent_revision: u64,
    pub deadline: crate::platform_records::PlatformDeadline,
    pub cancel_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryReconcileStatus {
    Complete,
    Pending,
    Blocked,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnableToContinueReason {
    Transient,
    Permission,
    Unsupported,
    UncertainEffect,
    PermanentFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryDisposition {
    Resumed,
    Restarted,
    UnableToContinue(crate::platform_recovery_records::UnableToContinueReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectEvidence {
    NotSent,
    Accepted,
    Settled,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryItem {
    pub work_identity_ref: String,
    pub disposition: Option<crate::platform_recovery_records::RecoveryDisposition>,
    pub lifecycle_state_ref: String,
    pub reason_code: String,
    pub checkpoint_ref: Option<String>,
    pub attempt_ref: Option<String>,
    pub effect_evidence: crate::platform_recovery_records::EffectEvidence,
    pub idempotency_evidence_ref: Option<String>,
    pub safe_retry_after: Option<std::time::SystemTime>,
    pub human_action_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryReconcileResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_recovery_records::RecoveryReconcileStatus,
    pub items: Vec<crate::platform_recovery_records::RecoveryItem>,
    pub summary_notice_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistrationKind {
    LogonTask,
    StartupEntry,
    RunEntry,
    UserUnit,
    SystemUnit,
    LaunchAgent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelaunchAccounting {
    Native,
    Ledger,
    Combined,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationInventoryRecord {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub registration_id: String,
    pub install_record_id: String,
    pub record_revision: u64,
    pub kind: crate::platform_recovery_records::RegistrationKind,
    pub restart_policy_ref: String,
    pub relaunch_attempt_ledger_ref: String,
    pub relaunch_accounting: crate::platform_recovery_records::RelaunchAccounting,
    pub os_object_identity: String,
    pub owner_user_or_service_account: String,
    pub created_by_wefton: bool,
    pub executable_identity: String,
    pub argv_template_ref: String,
    pub working_directory_identity: String,
    pub active_install_pointer_ref: String,
    pub desired_enabled: bool,
    pub confirmed_choice_revision: u64,
    pub content_identity: String,
    pub setup_resume: bool,
    pub privilege_requirement: String,
    pub created_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistrationStatus {
    Planned,
    Applied,
    Disabled,
    Removed,
    RetainedForeign,
    Busy,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_recovery_records::RegistrationStatus,
    pub registration_id: String,
    pub evidence_refs: Vec<String>,
    pub retained_paths: Vec<std::path::PathBuf>,
}
