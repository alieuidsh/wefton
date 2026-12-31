use super::{AgentRole, EffectRuleInput, EffectRuleResult, Principal, SESSION_RUN_ACTION};

pub(super) fn role_granted(role: &AgentRole, actions: Option<&[String]>) -> bool {
    match actions {
        Some(actions) => actions.iter().any(|action| action == SESSION_RUN_ACTION),
        None => super::role_grants(role).contains(&SESSION_RUN_ACTION),
    }
}

pub(super) fn evaluate(input: &EffectRuleInput) -> EffectRuleResult {
    let refused = |reason: &str| EffectRuleResult::Refuse(reason.into());
    let agent = match &input.principal {
        Principal::Human(name) if !name.trim().is_empty() => false,
        Principal::Agent(name) if !name.trim().is_empty() => true,
        _ => return refused("invalid_principal"),
    };
    if input.operation == "session.start" {
        return refused("unknown_operation");
    }
    if input.operation != SESSION_RUN_ACTION {
        return refused("authorization_unavailable");
    }
    if agent && !input.agent_live {
        return refused("agent_retired");
    }
    if !input.project_matches || !input.object_matches {
        return refused("scope_mismatch");
    }
    if agent
        && (input.role.is_none()
            || !input
                .grants
                .iter()
                .any(|action| action == SESSION_RUN_ACTION))
    {
        return refused("grant_denied");
    }
    EffectRuleResult::Grant
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> EffectRuleInput {
        EffectRuleInput {
            principal: Principal::Agent("leader".into()),
            operation: SESSION_RUN_ACTION.into(),
            role: Some(AgentRole::Leader),
            grants: vec![SESSION_RUN_ACTION.into()],
            project_matches: true,
            object_matches: true,
            agent_live: true,
        }
    }
    #[test]
    fn resolved_role_overrides_and_defaults() {
        assert!(role_granted(&AgentRole::Leader, None));
        assert!(!role_granted(&AgentRole::Worker, None));
        assert!(!role_granted(&AgentRole::Reviewer, None));
        assert!(!role_granted(&AgentRole::Leader, Some(&[])));
        assert!(role_granted(
            &AgentRole::Worker,
            Some(&[SESSION_RUN_ACTION.into()])
        ));
    }
    #[test]
    fn staged_default_shares_role_source_but_legacy_grants_remain_unactivated() {
        assert!(super::super::role_grants(&AgentRole::Leader).contains(&SESSION_RUN_ACTION));
        assert!(
            !super::super::permissions(AgentRole::Leader)
                .iter()
                .any(|action| action == SESSION_RUN_ACTION)
        );
        assert!(!super::super::can(
            "agent:leader",
            SESSION_RUN_ACTION,
            Some(AgentRole::Leader)
        ));
        assert!(!super::super::role_grants(&AgentRole::Worker).contains(&SESSION_RUN_ACTION));
    }
    #[test]
    fn rule_orders_principal_catalogue_liveness_scope_and_grants() {
        let mut value = input();
        assert_eq!(evaluate(&value), EffectRuleResult::Grant);
        value.principal = Principal::Invalid;
        value.operation = "session.start".into();
        assert_eq!(
            evaluate(&value),
            EffectRuleResult::Refuse("invalid_principal".into())
        );
        value.principal = Principal::Agent("a".into());
        value.agent_live = false;
        assert_eq!(
            evaluate(&value),
            EffectRuleResult::Refuse("unknown_operation".into())
        );
        value.operation = SESSION_RUN_ACTION.into();
        value.project_matches = false;
        assert_eq!(
            evaluate(&value),
            EffectRuleResult::Refuse("agent_retired".into())
        );
        value.agent_live = true;
        value.grants.clear();
        assert_eq!(
            evaluate(&value),
            EffectRuleResult::Refuse("scope_mismatch".into())
        );
        value.project_matches = true;
        assert_eq!(
            evaluate(&value),
            EffectRuleResult::Refuse("grant_denied".into())
        );
        value.principal = Principal::Human("operator".into());
        assert_eq!(evaluate(&value), EffectRuleResult::Grant);
        value.object_matches = false;
        assert_eq!(
            evaluate(&value),
            EffectRuleResult::Refuse("scope_mismatch".into())
        );
        value.operation = "task.create".into();
        assert_eq!(
            evaluate(&value),
            EffectRuleResult::Refuse("authorization_unavailable".into())
        );
    }
}
