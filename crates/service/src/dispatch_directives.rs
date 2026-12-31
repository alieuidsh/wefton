pub use wefton_contracts::dispatch_directives::{
    DispatchDirective, TierFailAction, TierRoute, dispatch_decision_of, dispatch_directives_of,
    route_for_fail, seat_class_for_tier, stepped_up_tier, tier_level, tier_name,
};
use wefton_policy_rules::rbac::AgentRole;

pub fn dispatch_lines_permitted(role: &AgentRole) -> bool {
    *role == AgentRole::Dispatcher
}
