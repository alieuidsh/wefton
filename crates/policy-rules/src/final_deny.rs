use crate::approval_rules::ApprovalOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardDecision {
    pub outcome: Option<crate::approval_rules::ApprovalOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalDenyContext {
    pub action: String,
    pub scope: Option<String>,
    pub session_id: Option<String>,
    pub session_generation: Option<u64>,
    pub latched_denial: bool,
    pub session_denial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalDenyEvaluation {
    pub refused: bool,
    pub latched: bool,
}

pub fn apply_after_allow(allowed: bool, context: &crate::final_deny::FinalDenyContext) -> bool {
    allowed && !context.latched_denial && !context.session_denial
}

pub fn evaluate_final_deny(
    context: &crate::final_deny::FinalDenyContext,
    guards: &[crate::final_deny::GuardDecision],
) -> crate::final_deny::FinalDenyEvaluation {
    let denied = guards.iter().any(|g| {
        matches!(
            g.outcome,
            Some(ApprovalOutcome::Deny | ApprovalOutcome::DenySession)
        )
    });
    let latched = context.latched_denial || context.session_denial || denied;
    FinalDenyEvaluation {
        refused: latched,
        latched,
    }
}

pub fn evaluate_file_write_guard(
    _context: &crate::final_deny::FinalDenyContext,
    _guards: &[crate::final_deny::GuardDecision],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Ok(())
}
