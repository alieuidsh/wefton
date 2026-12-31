use wefton_contracts::{dispatch_directives::DispatchContext, proto_vocab::ContextPolicy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextDecisionReason {
    ReviewerFresh,
    Explicit,
    SameTask,
    Dispatcher,
    NewTask,
    DefaultContinue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorContext {
    pub task_id: Option<String>,
    pub turn_count: u64,
    pub topic_closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRequest {
    pub explicit: Option<ContextPolicy>,
    pub task_id: Option<String>,
    pub prior: PriorContext,
    pub reviewer: bool,
    pub dispatched: Option<DispatchContext>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextDecision {
    pub policy: ContextPolicy,
    pub reason: ContextDecisionReason,
}

impl ContextDecision {
    pub fn decided_by(&self) -> &'static str {
        match self.reason {
            ContextDecisionReason::Explicit => "leader",
            ContextDecisionReason::Dispatcher => "dispatcher",
            _ => "host",
        }
    }
}

pub fn context_decision(request: &ContextRequest) -> ContextDecision {
    use ContextDecisionReason as Reason;
    // The leader's explicit word wins over every same-task default: `fresh`
    // means a new conversation even on the same task. Only a reviewer turn
    // keeps its forced fresh, whatever was asked.
    let (policy, reason) = if request.reviewer {
        (ContextPolicy::Fresh, Reason::ReviewerFresh)
    } else if let Some(explicit) = &request.explicit {
        (explicit.clone(), Reason::Explicit)
    } else if request.task_id.is_some() && request.task_id == request.prior.task_id {
        (ContextPolicy::Continue, Reason::SameTask)
    } else if request.task_id.is_none() {
        (ContextPolicy::Continue, Reason::DefaultContinue)
    } else if let Some(dispatched) = request.dispatched {
        (dispatched.policy(), Reason::Dispatcher)
    } else {
        (ContextPolicy::Fresh, Reason::NewTask)
    };
    ContextDecision { policy, reason }
}
