#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnDeliveryDecision {
    Steer,
    Queued,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnDeliveryInput {
    pub message_id: String,
    pub context_policy: wefton_contracts::proto_vocab::ContextPolicy,
    pub text: String,
    pub steer_status: Option<wefton_contracts::steer::SteerStatus>,
    pub expected_turn_id: Option<String>,
    pub active_turn_id: Option<String>,
}

pub fn decide_turn_delivery(
    input: &crate::turn_delivery::TurnDeliveryInput,
) -> crate::turn_delivery::TurnDeliveryDecision {
    use crate::turn_delivery::TurnDeliveryDecision;
    use wefton_contracts::proto_vocab::ContextPolicy;
    use wefton_contracts::steer::SteerStatus;
    let continuing = matches!(input.context_policy, ContextPolicy::Continue);
    let accepted = matches!(input.steer_status, Some(SteerStatus::Accepted));
    if !continuing || !accepted {
        return TurnDeliveryDecision::Queued;
    }
    if wefton_contracts::steer::matches_active_turn(
        input.expected_turn_id.as_deref(),
        input.active_turn_id.as_deref(),
    ) {
        TurnDeliveryDecision::Steer
    } else {
        TurnDeliveryDecision::Queued
    }
}

pub fn may_steer(
    context_policy: wefton_contracts::proto_vocab::ContextPolicy,
    steer_status: wefton_contracts::steer::SteerStatus,
) -> bool {
    use wefton_contracts::proto_vocab::ContextPolicy;
    use wefton_contracts::steer::SteerStatus;
    matches!(context_policy, ContextPolicy::Continue)
        && matches!(steer_status, SteerStatus::Accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_contracts::proto_vocab::ContextPolicy;
    use wefton_contracts::steer::SteerStatus;

    fn turn(
        policy: ContextPolicy,
        status: Option<SteerStatus>,
        expected: Option<&str>,
        active: Option<&str>,
    ) -> TurnDeliveryInput {
        TurnDeliveryInput {
            message_id: "m1".to_string(),
            context_policy: policy,
            text: "hello".to_string(),
            steer_status: status,
            expected_turn_id: expected.map(str::to_string),
            active_turn_id: active.map(str::to_string),
        }
    }

    fn queued(input: &TurnDeliveryInput) -> bool {
        matches!(decide_turn_delivery(input), TurnDeliveryDecision::Queued)
    }

    #[test]
    fn edge_turn_queued_without_steer_ids_forms() {
        let forms: [(Option<&str>, Option<&str>); 5] = [
            (Some(""), None),
            (Some("   "), Some("   ")),
            (Some("tour-é"), Some("tour-é")),
            (None, Some("turn-1")),
            (Some("turn-1"), None),
        ];
        for (expected, active) in forms {
            let refused = turn(
                ContextPolicy::Continue,
                Some(SteerStatus::Refused),
                expected,
                active,
            );
            let not_active = turn(
                ContextPolicy::Continue,
                Some(SteerStatus::NotActive),
                expected,
                active,
            );
            assert!(queued(&refused));
            assert!(queued(&not_active));
        }
    }

    #[test]
    fn edge_turn_queued_active_empty_text() {
        let input = turn(
            ContextPolicy::Continue,
            Some(SteerStatus::Refused),
            Some("turn-1"),
            Some(""),
        );
        assert!(queued(&input));
    }
}
