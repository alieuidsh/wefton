//! Owner authority for `review integrate`: the `OwnerCap` mint and nothing else.
//!
//! `OwnerCap` proves the caller was authorized as an owner for an operation.
//! The struct has no public constructor: only `dispatch()` (operation-table
//! check, called under the project lock) and `authorize_promote()` (which
//! succeeds only for a human or the current leader) can mint one. Every
//! function with an owner-only effect takes `&OwnerCap`, so an integrator's
//! plan/run/resolve/status path cannot reach those effects.

use super::{Caller, Operation, Request, refusal};
use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::WeftonError;

#[derive(Debug, Clone, Copy)]
pub(in super::super) struct OwnerCap(());

pub(super) fn check(caller: Caller, request: &Request) -> Result<(), WeftonError> {
    let allowed = super::OPERATIONS
        .iter()
        .any(|row| row.op == request.op && row.callers.contains(&caller));
    if !allowed {
        return Err(refusal(
            "integrate_actor_forbidden",
            "This caller may not perform this integration operation.",
            "此呼叫者無權執行這項整合操作。",
        ));
    }
    Ok(())
}

/// Mint ownership only after checking the operation under the project lock.
pub(super) fn dispatch(caller: Caller, request: &Request) -> Result<Option<OwnerCap>, WeftonError> {
    check(caller, request)?;
    // Owner operations are reachable only by humans/leaders (the table above
    // enforces it); a human/leader caller also carries ownership on shared ops.
    if matches!(
        request.op,
        Operation::Priority | Operation::Promote | Operation::RunOwed
    ) || matches!(caller, Caller::Human | Caller::Leader)
    {
        Ok(Some(OwnerCap(())))
    } else {
        Ok(None)
    }
}

/// Human or current-leader owners for the review promote entry point. Runs
/// under the project guard at the call site. The binding is the one the
/// entry read, never this process's environment re-read under the lock.
pub(in super::super) fn authorize_promote(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn AgentService,
    project: &str,
    actor: Option<&str>,
    binding: &wefton_cli::caller::Binding,
) -> Result<OwnerCap, WeftonError> {
    let caller =
        super::super::resolve_caller(agents, project, actor, binding).map_err(|error| {
            if error.details.get("reason")
                == Some(&wefton_foundation::core_error::JsonValue::String(
                    "promote_actor_forbidden".into(),
                ))
            {
                let actor = crate::next_commands::caller_or_bound(actor);
                if let Some(expired) =
                    super::super::renewal_hint(state, project, &actor, "review promote")
                {
                    return expired;
                }
            }
            error
        })?;
    match caller {
        (Caller::Human, _) | (Caller::Leader, _) => Ok(OwnerCap(())),
        (Caller::Integrator, _) => Err(super::super::actor_forbidden_for(agents, project, actor)),
    }
}
