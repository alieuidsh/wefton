//! O02 for `session run`: probe every launch condition read-only and refuse
//! once with all failures, before routing, run records or leases change.
use super::{
    SessionCoordinator, actor, host_launch_inputs, host_resolution, model_check, seat_start,
    transport_map,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_session_rules::launch_conditions::{Condition, refuse_unless_clear};

// Policy, login and scope come from the planner (`launch_conditions`): the
// current-policy resolver is owned by the composition root, not this crate.
// EndpointsVerified is Windows-only (signed egress); Linux has no such condition.

/// `full` is false for resource-claim turns, whose runtime inputs are checked
/// later by their own preparation; the sender is always checked.
pub(super) fn check(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    identity: &host_resolution::HostIdentity,
    seat: &seat_start::SeatStartCheck<'_>,
    model: &Result<model_check::Selection, WeftonError>,
    full: bool,
) -> Result<(), WeftonError> {
    let runtime = identity.runtime_plugin_id.as_str();
    let sender = match request.actor.as_deref() {
        Some(caller) => {
            actor::validate(coordinator._services.as_ref(), &identity.project_id, caller)
        }
        None => Err(super::turn_context_error(
            ErrorCode::Forbidden,
            "turn_actor_unavailable",
        )),
    };
    let mut results = vec![(Condition::SenderResolved, sender)];
    if full {
        results.push((
            Condition::RuntimeAdmitted,
            host_launch_inputs::mode(runtime)
                .and_then(|_| transport_map::select(&coordinator._transports, runtime).map(|_| ())),
        ));
        results.push((
            Condition::ModelAndEffort,
            model.as_ref().map(|_| ()).map_err(Clone::clone),
        ));
    }
    // Only launches that go through the retained backend consume the policy and
    // sign-in; fixture transports without one never read them.
    if full
        && coordinator._retained_backend.is_some()
        && let Some(planner) = coordinator._retained_planner.as_ref()
    {
        results.extend(planner.launch_conditions(&identity.project_id, runtime));
    }
    refuse_unless_clear(results)?;
    if full
        || matches!(
            seat.agent,
            JsonValue::Object(fields) if fields.get("paused") == Some(&JsonValue::Bool(true))
        )
    {
        seat_start::require_can_start(coordinator, seat)?;
    }
    if full {
        transport_map::select(&coordinator._transports, runtime)?.preflight_runtime()?;
    }
    Ok(())
}
