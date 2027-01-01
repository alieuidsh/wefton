/// The seat's current vendor conversation, keyed by agent in its project.
pub const RUNTIME_SESSIONS: &str = "runtime-sessions";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCommand {
    pub kind: String,
    pub message_id: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PromptAssembly {
    pub text: String,
}

impl std::fmt::Debug for PromptAssembly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptAssembly")
            .field("text", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDuration {
    pub run_id: String,
    pub turn_ids: Vec<String>,
    pub started_at: Option<std::time::SystemTime>,
    pub ended_at: Option<std::time::SystemTime>,
    pub duration_ms: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunStatus {
    Running,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AskStatus {
    Running,
    Done,
    Skipped,
    OlderReply,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AskHandle {
    pub run_id: String,
    pub request_message_id: String,
    pub status: crate::sessions::AskStatus,
    pub run_status: crate::sessions::RunStatus,
    pub reason_code: Option<String>,
    pub next_step: Option<String>,
    pub reply_message_id: Option<String>,
    pub reply: Option<String>,
    pub reply_type: Option<String>,
    pub old_request_message_id: Option<String>,
    pub task_status: Option<String>,
    pub older_reply: bool,
    pub files_changed: Option<u64>,
    pub older_queued_count: Option<u64>,
    pub details: Option<wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunLastEvent {
    pub event: Option<String>,
    pub at: Option<String>,
    pub phase: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunFailureSummary {
    pub phase: String,
    pub exit_code: Option<i64>,
    pub exit_code_hex: Option<String>,
    pub exit_code_name: Option<String>,
    pub run_id: String,
    pub log_path: String,
    pub last_event: Option<crate::sessions::RunLastEvent>,
    pub message_outcome: String,
    pub write_state: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunRecord {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub run_id: String,
    pub project_id: Option<String>,
    pub agent_id: String,
    pub status: crate::sessions::RunStatus,
    pub started_at: Option<std::time::SystemTime>,
    pub last_activity_at: Option<std::time::SystemTime>,
    pub last_event: Option<String>,
    pub failure_summary: Option<crate::sessions::RunFailureSummary>,
    pub ended_at: Option<std::time::SystemTime>,
    pub exit_code: Option<i64>,
    pub held: bool,
    pub held_reason: Option<String>,
    pub request_message_id: Option<String>,
    pub reply_message_id: Option<String>,
    pub reply: Option<String>,
    pub reply_type: Option<String>,
    pub task_status: Option<String>,
    pub older_reply: bool,
    pub pid: Option<u32>,
    pub log_path: Option<String>,
    pub reason_code: Option<String>,
    pub next_step: Option<String>,
    pub withdrawal_reason: Option<String>,
    pub message: Option<String>,
    pub details: wefton_foundation::core_error::JsonValue,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FinalizeOutcome {
    NotRequested,
    Finalized,
    AlreadyFinal,
    Failed(wefton_foundation::core_error::WeftonError),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunListRow {
    pub run: crate::sessions::RunRecord,
    pub finalize: crate::sessions::FinalizeOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHostRequest {
    pub agent: String,
    pub project: Option<String>,
    pub write: bool,
    pub actor: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub poll_ms: Option<u64>,
    pub max_hops: Option<u64>,
    pub idle_exit_ms: Option<u64>,
    pub instructions: Option<std::path::PathBuf>,
    pub no_instructions: bool,
    pub once: bool,
    pub fresh: bool,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    pub ignore_quota: bool,
    pub operation_budget_ms: Option<u64>,
    pub run_id: Option<String>,
    pub data_dir: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionHostOutcome {
    pub l1_instruction_file_signal: Option<L1InstructionFileSignal>,
    pub l1_delivery: Option<L1DeliveryRecord>,
    pub conversation_restarted: Option<ConversationRestarted>,
    /// At most one move and one observation failure per requested hop.
    pub notices: Vec<SessionHostNotice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionHostNotice {
    WorktreeMoved {
        moved_to: String,
        show_command: String,
    },
    PrefixUnavailable {
        agent: String,
        turn: String,
    },
}

/// A stored vendor conversation was dropped because the effort changed and
/// the runtime cannot switch effort inside a running conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationRestarted {
    pub reason: &'static str,
    pub runtime_id: String,
    pub message_en: String,
    pub message_zh_tw: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L1RuleConflict {
    pub rule_id: String,
    pub loser_source: String,
    pub winner_source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L1DeliveryRecord {
    pub conflicts: Vec<L1RuleConflict>,
    pub profile: String,
    pub mode: &'static str,
    pub staged_path: Option<std::path::PathBuf>,
    pub l1_bytes: usize,
    pub pointer_line: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L1InstructionFileSignal {
    pub reason: &'static str,
    pub runtime_id: String,
    pub message_en: &'static str,
    pub message_zh_tw: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatStartStatus {
    CanStart,
    Cannot {
        code: String,
        reason: String,
        ends_at: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatProposalOutcome {
    Proposed {
        runtime: String,
        model: String,
        effort: Option<String>,
        reason: String,
        command: String,
        same_vendor_note: Option<String>,
    },
    Hold {
        reason: String,
        ends_at: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatProposal {
    pub role: String,
    pub name: String,
    pub outcome: SeatProposalOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatsNeededPlan {
    pub tier: String,
    pub proposals: Vec<SeatProposal>,
}

/// The model part of a seat admission, before routing or quota checks.
pub enum SeatModelAnswer {
    Unpinned,
    Run {
        model: String,
        effort: Option<String>,
        switching: bool,
    },
    Hold(String),
}

pub trait SessionService: Send + Sync {
    fn seat_model(
        &self,
        _project: &str,
        _agent: &str,
    ) -> Result<SeatModelAnswer, wefton_foundation::core_error::WeftonError> {
        Ok(SeatModelAnswer::Unpinned)
    }

    fn named_seat_model(
        &self,
        _project: &str,
        _agent: &str,
        _choice: &wefton_state_ports::stall_zero::ModelFlags,
    ) -> Result<SeatModelAnswer, wefton_foundation::core_error::WeftonError> {
        Ok(SeatModelAnswer::Unpinned)
    }

    /// Apply the model decision after an authorized ask has queued. The
    /// runner also calls this for seats already on a retirement hold.
    fn reconcile_seat_model(
        &self,
        _project: &str,
        _agent: &str,
        _queued_message: Option<&str>,
    ) -> Result<SeatModelAnswer, wefton_foundation::core_error::WeftonError> {
        Ok(SeatModelAnswer::Unpinned)
    }

    fn check_seat_start(
        &self,
        _project_id: &str,
        _agent_id: &str,
    ) -> Result<SeatStartStatus, wefton_foundation::core_error::WeftonError> {
        Ok(SeatStartStatus::CanStart)
    }

    fn plan_seats_needed(
        &self,
        _project_id: &str,
        _task_id: &str,
        _spawn_actor: &str,
        _seats: &[(String, u32)],
        _tier: &str,
    ) -> Result<Option<SeatsNeededPlan>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    fn run_host_dispatch(
        &self,
        _request: &SessionHostRequest,
        _dispatch_id: &str,
    ) -> Result<SessionHostOutcome, wefton_foundation::core_error::WeftonError> {
        Err(crate::stall_zero::unavailable())
    }

    fn run_claimed_host(
        &self,
        _request: &SessionHostRequest,
        _claim: &wefton_contracts::stall_zero::DispatchClaimV1,
    ) -> Result<SessionHostOutcome, wefton_foundation::core_error::WeftonError> {
        Err(crate::stall_zero::unavailable())
    }
    /// Registers the finished results the store could not take when their
    /// turns ended.
    fn register_pending_reports(
        &self,
        _project_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }

    fn run_host(
        &self,
        _request: &crate::sessions::SessionHostRequest,
    ) -> Result<crate::sessions::SessionHostOutcome, wefton_foundation::core_error::WeftonError>
    {
        let mut details = std::collections::BTreeMap::new();
        details.insert(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("no_session_host".to_string()),
        );
        Err(wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "this session service does not run a session host (reason: no_session_host)",
            &details,
            &wefton_foundation::redact::held_value_registry(),
        ))
    }
    fn session_command(
        &self,
        _command: &crate::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<crate::sessions::PromptAssembly, wefton_foundation::core_error::WeftonError>;
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
        wefton_foundation::core_error::WeftonError,
    >;
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<crate::sessions::RunDuration>, wefton_foundation::core_error::WeftonError>;
    fn ask_agent(
        &self,
        _request: &crate::sessions::AskRequest,
    ) -> Result<crate::sessions::AskHandle, wefton_foundation::core_error::WeftonError>;
    fn begin_ask(
        &self,
        _request: &crate::sessions::AskRequest,
    ) -> Result<crate::sessions::AskHandle, wefton_foundation::core_error::WeftonError>;
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<crate::sessions::RunRecord, wefton_foundation::core_error::WeftonError>;
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<crate::sessions::RunRecord, wefton_foundation::core_error::WeftonError>;
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<crate::sessions::RunListRow>, wefton_foundation::core_error::WeftonError>;
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn reconcile_runs(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Session recovery is unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "session_recovery_unavailable".to_string(),
                ),
            )]),
        })
    }
}

pub struct AskRequest {
    pub routing: Option<String>,
    pub agent: String,
    pub text: String,
    pub actor: String,
    pub project_id: Option<String>,
    pub from: Option<String>,
    pub request_id: Option<String>,
    pub task: Option<String>,
    pub task_assign: bool,
    pub task_tier: Option<String>,
    pub write: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub named_choice: wefton_state_ports::stall_zero::ModelFlags,
    pub timeout_min: Option<u64>,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    pub ignore_quota: bool,
    pub kind: Option<String>,
    pub files: Vec<String>,
}
