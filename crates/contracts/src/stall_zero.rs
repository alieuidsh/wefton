use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;
pub const ADMISSION_MAX_MS: u64 = 600_000;
pub const UNCERTAIN_MAX_MS: u64 = 120_000;
pub const SWEEP_MAX_MS: u64 = 10_000;
pub const HEALTH_STALE_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchPhase {
    Reserved,
    Queued,
    Claimed,
    Running,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchOrigin {
    Ask,
    AskRun,
    SpawnTask,
    Review,
    AutoReview,
    Rework,
    VerdictCorrection,
    AfterSettlement,
    SessionRun,
    HostPoll,
    LegacyMessage,
    WakeObligation,
    Continuation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceKind {
    WindowsBuild,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchV1 {
    pub project: String,
    pub dispatch_id: String,
    pub request_id: String,
    pub intent_digest: String,
    pub requester: String,
    pub target: String,
    pub task_id: Option<String>,
    pub message_id: Option<String>,
    pub run_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub parent_id: Option<String>,
    pub origin: DispatchOrigin,
    pub grant_requirement: Option<ResourceKind>,
    pub created_at: u64,
    pub admit_by: u64,
    pub generation: u64,
    pub phase: DispatchPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnSourceV1 {
    Direct,
    Message { message_id: String },
    Obligation { event_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchClaimV1 {
    pub dispatch: DispatchV1,
    pub source: TurnSourceV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndClass {
    Done,
    Failed,
    TimedOut,
    Blocked,
}

/// Machine outcome of one worker turn for the task it answers, recorded next
/// to the transport-level `EndClass`. `Done` means the task report registered
/// a completion, `Blocked` a named blocker, `Partial` anything else delivered
/// (partial report, plain checkpoint, or unregistered reply). `None` on
/// evidence means the turn never produced a task outcome (transport or
/// system failure before any worker report).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcomeV1 {
    Done,
    Blocked,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedNeedV1 {
    pub resource_or_decision: String,
    pub scope: String,
    pub authority: String,
    pub next_action: String,
    pub next_eligible_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupV1 {
    VerifiedStopped,
    CleanupUnconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEndEvidenceV1 {
    pub agent: Option<String>,
    pub turn_id: Option<String>,
    pub ended_at: u64,
    pub observed_at: u64,
    pub class: EndClass,
    pub reason: String,
    pub need: Option<BlockedNeedV1>,
    pub cleanup: Option<CleanupV1>,
    pub reply_ref: Option<String>,
    pub result_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_outcome: Option<TurnOutcomeV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEndV1 {
    pub event_id: String,
    pub project_seq: u64,
    pub schema_version: u32,
    pub project: String,
    pub dispatch_id: String,
    pub requester: String,
    pub request_id: String,
    pub message_id: Option<String>,
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    #[serde(flatten)]
    pub evidence: TurnEndEvidenceV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressKind {
    AssistantOutput,
    ToolStarted,
    ToolEnded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressV1 {
    pub dispatch_id: String,
    pub generation: u64,
    pub source_seq: u64,
    pub observed_at: u64,
    pub kind: ProgressKind,
    pub activity_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDispatchV1 {
    pub agent_id: String,
    pub task_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub write: bool,
}

// Host-owned receipt written before an isolated read-only dispatch can spawn.
// The spawn gate must consume it, even if the eventual spawn is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrelaunchReplayV1 {
    pub project: String,
    pub dispatch_id: String,
    pub generation: u64,
    pub agent: String,
    pub message_id: String,
    pub message_version: u64,
    pub armed_at: u64,
    pub task_version: Option<u64>,
    pub cwd: String,
    pub head: String,
    pub policy_revision: u64,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivenessSnapshotV1 {
    pub dispatch: DispatchV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<ResolvedDispatchV1>,
    pub source: Option<TurnSourceV1>,
    pub started_at: Option<u64>,
    pub last_progress: Option<ProgressV1>,
    pub lease_until: Option<u64>,
    pub staged_timeout: Option<TurnEndEvidenceV1>,
    pub continuation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeState {
    Pending,
    Claimed {
        dispatch_id: String,
        generation: u64,
    },
    Settled,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeObligationV1 {
    pub project: String,
    pub event_id: String,
    pub dispatch_id: String,
    pub leader: String,
    pub prompt_ref: String,
    pub deadline: u64,
    pub state: WakeState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewClarificationV1 {
    pub project: String,
    pub event_id: String,
    pub task_id: String,
    pub request_id: String,
    pub revision: u64,
    pub deadline: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerPidV1 {
    pub pid: u32,
    pub started_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerHealthV1 {
    pub project: String,
    pub generation: u64,
    pub pid_identity: Option<RunnerPidV1>,
    pub last_sweep_at: Option<u64>,
    pub oldest_unsettled_at: Option<u64>,
    pub fault: Option<String>,
    pub intentionally_stopped: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchdogHookV1 {
    pub delivered_through: u64,
    pub retry_after: u64,
    pub failed_event: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultKind {
    Report,
    PartialReport,
    Verdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultDisposition {
    Reviewed,
    Deferred,
    Superseded,
    Closed,
    Reworked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingConsumptionV1 {
    pub result_id: String,
    pub project: String,
    pub task_id: String,
    pub kind: ResultKind,
    pub revision: u64,
    pub recorded_at: u64,
    pub leader_role: String,
    pub disposition: Option<ResultDisposition>,
    pub actor: Option<String>,
    pub decided_at: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectEventKind {
    TurnEnd,
    Stall,
    ConsumptionReminder,
    OwnerEscalation,
    ReviewClarification,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventAudienceV1 {
    pub principals: Vec<String>,
    pub owner: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEventV1 {
    pub event_id: String,
    pub project_seq: u64,
    pub schema_version: u32,
    pub project: String,
    pub observed_at: u64,
    pub kind: ProjectEventKind,
    pub audience: EventAudienceV1,
    pub dispatch_id: Option<String>,
    pub result_id: Option<String>,
    pub prompt_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchSelector {
    Dispatch(String),
    RequestId(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchObservation {
    End(Box<TurnEndV1>),
    ObservationTimeout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardAgentV1 {
    pub agent: String,
    pub state: String,
    pub state_since: Option<u64>,
    pub current_task: Option<String>,
    pub last_task: Option<String>,
    pub last_activity_at: Option<u64>,
    pub last_event: Option<ProjectEventV1>,
    pub holds: Vec<String>,
    pub next_steps: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSnapshotV1 {
    pub project: String,
    pub observed_at: u64,
    pub agents: Vec<BoardAgentV1>,
    pub supervision: Option<String>,
    pub health: Option<RunnerHealthV1>,
    pub oldest_unsettled_at: Option<u64>,
    pub oldest_pending_result_at: Option<u64>,
    pub unresolved_escalations: Vec<ProjectEventV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watchdog_hook_failure: Option<String>,
}
