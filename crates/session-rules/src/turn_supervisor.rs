#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnTimeoutReason {
    Timeout,
    TimeoutIdle,
    TimeoutFirstEvent,
    TimeoutTool,
    TimeoutTotal,
    TimeoutStall,
    MaxTurnTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressEvent {
    RuntimeActivity,
    Output {
        bytes: u64,
    },
    FileChange,
    CpuDelta {
        delta_ms: u64,
    },
    ToolStart {
        activity_id: String,
    },
    ToolEnd {
        activity_id: String,
    },
    /// A running tool printed or reported something.
    ToolOutput {
        activity_id: String,
    },
    /// The call of a tool is answered and the tool goes on behind the agent.
    ToolBackground {
        activity_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSupervisorConfig {
    pub idle_ms: u64,
    pub tool_cap_ms: u64,
    pub total_ms: u64,
    pub first_event_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSupervisorState {
    pub idle_ms: u64,
    pub tool_cap_ms: u64,
    pub total_ms: u64,
    pub first_event_ms: Option<u64>,
    pub started_at_ms: u64,
    pub last_activity_at_ms: u64,
    pub awaiting_first_event: bool,
    pub in_flight_tools: std::collections::BTreeMap<String, u64>,
    pub fired_reason: Option<crate::turn_supervisor::TurnTimeoutReason>,
    verified_progress_only: bool,
    completed_tools: std::collections::BTreeSet<String>,
    background_tools: std::collections::BTreeSet<String>,
    wait_for_prompt: bool,
    saw_activity: bool,
    handed_over_at_ms: Option<u64>,
    pub silence_at_timeout: Option<Silence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Silence {
    pub awake_ms: u64,
    pub since_prompt: bool,
}

pub fn default_turn_supervisor_config() -> crate::turn_supervisor::TurnSupervisorConfig {
    TurnSupervisorConfig {
        idle_ms: DEFAULT_IDLE_MS,
        tool_cap_ms: DEFAULT_TOOL_CAP_MS,
        total_ms: DEFAULT_TOTAL_MS,
        first_event_ms: Some(DEFAULT_FIRST_EVENT_MS),
    }
}

pub fn turn_supervisor(
    config: &crate::turn_supervisor::TurnSupervisorConfig,
    started_at_ms: u64,
) -> crate::turn_supervisor::TurnSupervisorState {
    TurnSupervisorState {
        idle_ms: config.idle_ms,
        tool_cap_ms: config.tool_cap_ms,
        total_ms: config.total_ms,
        first_event_ms: config.first_event_ms,
        started_at_ms,
        last_activity_at_ms: started_at_ms,
        awaiting_first_event: matches!(config.first_event_ms, Some(ms) if ms > 0),
        in_flight_tools: std::collections::BTreeMap::new(),
        fired_reason: None,
        verified_progress_only: false,
        completed_tools: std::collections::BTreeSet::new(),
        background_tools: std::collections::BTreeSet::new(),
        wait_for_prompt: false,
        saw_activity: false,
        handed_over_at_ms: Some(started_at_ms),
        silence_at_timeout: None,
    }
}

pub fn verified_turn_supervisor(
    config: &TurnSupervisorConfig,
    started_at_ms: u64,
) -> TurnSupervisorState {
    let mut state = turn_supervisor(config, started_at_ms);
    state.verified_progress_only = true;
    state
}

/// Silence limits begin at the transport's prompt hand-over. The operation
/// deadline still covers startup.
pub fn turn_supervisor_from_hand_over(
    config: &TurnSupervisorConfig,
    started_at_ms: u64,
) -> TurnSupervisorState {
    let mut state = turn_supervisor(config, started_at_ms);
    state.wait_for_prompt();
    state
}

impl TurnSupervisorState {
    pub fn verified_progress_only(&self) -> bool {
        self.verified_progress_only
    }

    pub fn wait_for_prompt(&mut self) {
        self.wait_for_prompt = true;
        self.handed_over_at_ms = None;
    }

    pub fn waits_for_prompt(&self) -> bool {
        self.wait_for_prompt
    }

    pub fn hand_over(&mut self, awake_ms: u64) {
        if self.handed_over_at_ms.is_none() {
            self.handed_over_at_ms = Some(awake_ms);
            self.last_activity_at_ms = awake_ms;
        }
    }

    pub fn silence(&self, awake_ms: u64) -> Option<Silence> {
        self.handed_over_at_ms.map(|_| Silence {
            awake_ms: awake_ms.saturating_sub(self.last_activity_at_ms),
            since_prompt: !self.saw_activity,
        })
    }
}

pub fn record_progress(
    state: &mut crate::turn_supervisor::TurnSupervisorState,
    event: &crate::turn_supervisor::ProgressEvent,
    now_ms: u64,
) -> Option<crate::turn_supervisor::TurnTimeoutReason> {
    if state.fired_reason.is_some() || state.handed_over_at_ms.is_none() {
        return None;
    }
    if !state.wait_for_prompt
        && let Some(reason) = due_reason(state, now_ms)
    {
        return Some(fire(state, reason));
    }
    match event {
        ProgressEvent::RuntimeActivity => mark_activity(state, now_ms),
        ProgressEvent::Output { bytes } => {
            if *bytes > 0 {
                mark_activity(state, now_ms);
            }
        }
        ProgressEvent::FileChange => {
            if !state.verified_progress_only {
                mark_activity(state, now_ms);
            }
        }
        ProgressEvent::CpuDelta { delta_ms } => {
            if !state.verified_progress_only && *delta_ms > 0 {
                mark_activity(state, now_ms);
            }
        }
        ProgressEvent::ToolStart { activity_id } => {
            let new = !state.in_flight_tools.contains_key(activity_id)
                && !state.completed_tools.contains(activity_id);
            if new
                || (!state.verified_progress_only
                    && !state.in_flight_tools.contains_key(activity_id))
            {
                mark_activity(state, now_ms);
                state
                    .in_flight_tools
                    .entry(activity_id.clone())
                    .or_insert(now_ms);
            }
        }
        ProgressEvent::ToolEnd { activity_id } => {
            let ran_behind = state.background_tools.remove(activity_id);
            if state.in_flight_tools.remove(activity_id).is_some() || ran_behind {
                if state.verified_progress_only {
                    state.completed_tools.insert(activity_id.clone());
                }
                mark_activity(state, now_ms);
            }
        }
        ProgressEvent::ToolOutput { activity_id } => {
            if state.in_flight_tools.contains_key(activity_id)
                || state.background_tools.contains(activity_id)
            {
                mark_activity(state, now_ms);
            }
        }
        ProgressEvent::ToolBackground { activity_id } => {
            if state.in_flight_tools.remove(activity_id).is_some() {
                state.background_tools.insert(activity_id.clone());
                mark_activity(state, now_ms);
            }
        }
    }
    if state.wait_for_prompt {
        return None;
    }
    due_reason(state, now_ms).map(|reason| fire(state, reason))
}

pub fn timeout_reason_at(
    state: &crate::turn_supervisor::TurnSupervisorState,
    now_ms: u64,
) -> Option<crate::turn_supervisor::TurnTimeoutReason> {
    if let Some(reason) = &state.fired_reason {
        return Some(copy_reason(reason));
    }
    due_reason(state, now_ms)
}

const DEFAULT_IDLE_MS: u64 = 600_000;
const DEFAULT_TOOL_CAP_MS: u64 = 3_600_000;
const DEFAULT_TOTAL_MS: u64 = 21_600_000;
const DEFAULT_FIRST_EVENT_MS: u64 = 120_000;

fn mark_activity(state: &mut TurnSupervisorState, now_ms: u64) {
    state.saw_activity = true;
    state.awaiting_first_event = false;
    state.last_activity_at_ms = state.last_activity_at_ms.max(now_ms);
}

fn fire(state: &mut TurnSupervisorState, reason: TurnTimeoutReason) -> TurnTimeoutReason {
    state.fired_reason = Some(copy_reason(&reason));
    reason
}

fn due_reason(state: &TurnSupervisorState, now_ms: u64) -> Option<TurnTimeoutReason> {
    if now_ms < state.started_at_ms {
        return None;
    }
    if now_ms >= state.started_at_ms.saturating_add(state.total_ms) {
        return Some(TurnTimeoutReason::TimeoutTotal);
    }
    silence_timeout_at(state, now_ms)
}

/// Check silence on the awake clock. The dispatcher's operation clock
/// separately checks the total (including suspend).
pub fn silence_timeout_at(state: &TurnSupervisorState, awake_ms: u64) -> Option<TurnTimeoutReason> {
    let handed_over = state.handed_over_at_ms?;
    // With a tool running, or one the agent may be waiting for behind it, the
    // tool limit takes the place of the limit on silence. It runs only while
    // nothing else happens: a tool whose end got lost does not end a turn that
    // goes on working.
    if !state.in_flight_tools.is_empty() || !state.background_tools.is_empty() {
        if awake_ms >= state.last_activity_at_ms.saturating_add(state.tool_cap_ms) {
            return Some(TurnTimeoutReason::TimeoutTool);
        }
        return None;
    }
    let mut first_is_limit = false;
    let idle_deadline = if state.awaiting_first_event {
        let first = match state.first_event_ms {
            Some(ms) if state.verified_progress_only => ms,
            Some(ms) => ms.min(state.idle_ms),
            None => state.idle_ms,
        };
        first_is_limit =
            state.verified_progress_only || (state.wait_for_prompt && first < state.idle_ms);
        handed_over.saturating_add(first)
    } else {
        state.last_activity_at_ms.saturating_add(state.idle_ms)
    };
    if awake_ms >= idle_deadline {
        return Some(if first_is_limit {
            TurnTimeoutReason::TimeoutFirstEvent
        } else {
            TurnTimeoutReason::TimeoutIdle
        });
    }
    None
}

fn copy_reason(reason: &TurnTimeoutReason) -> TurnTimeoutReason {
    match reason {
        TurnTimeoutReason::Timeout => TurnTimeoutReason::Timeout,
        TurnTimeoutReason::TimeoutIdle => TurnTimeoutReason::TimeoutIdle,
        TurnTimeoutReason::TimeoutFirstEvent => TurnTimeoutReason::TimeoutFirstEvent,
        TurnTimeoutReason::TimeoutTool => TurnTimeoutReason::TimeoutTool,
        TurnTimeoutReason::TimeoutTotal => TurnTimeoutReason::TimeoutTotal,
        TurnTimeoutReason::TimeoutStall => TurnTimeoutReason::TimeoutStall,
        TurnTimeoutReason::MaxTurnTime => TurnTimeoutReason::MaxTurnTime,
    }
}
