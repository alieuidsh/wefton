use super::{
    WeftonService, effect_authorization_unavailable, effect_authorization_unavailable_for,
    effect_refusal_for, field_str, parse_agent_role,
};
use wefton_feature_ports::intake::EffectScope;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::{self, AgentRole, EffectRuleInput, EffectRuleResult, Principal};
use wefton_state_ports::store::StoredRecord;

/// Storage reads for effect authorization pass their errors through unchanged,
/// so a storage failure keeps its own code and reason; the caller names the
/// operation.
fn get(
    service: &WeftonService,
    collection: &str,
    id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    service._state.store().get(collection, id)
}

/// Missing or unusable authorization state means there is nothing to decide
/// from, so authorization is genuinely unavailable for the operation.
fn unavailable(operation: &str) -> WeftonError {
    effect_authorization_unavailable_for(operation)
}

fn state(service: &WeftonService, operation: &str) -> Result<StoredRecord, WeftonError> {
    let value =
        get(service, "effect-authorization", "current")?.ok_or_else(|| unavailable(operation))?;
    if let Some(pause) = wefton_state_ports::effects::suspension(service._state.store(), &value) {
        return Err(pause.refusal());
    }
    if value.id != "current"
        || value.version == 0
        || !matches!(value.fields.get("roleGrants"), Some(JsonValue::Object(_)))
    {
        return Err(unavailable(operation));
    }
    Ok(value)
}

fn record_revision(record: &StoredRecord, operation: &str) -> Result<u64, WeftonError> {
    match record.fields.get("authorizationRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n > 0 => Ok(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n > 0 => Ok(*n as u64),
        _ => Err(unavailable(operation)),
    }
}

fn grants(
    record: &StoredRecord,
    role: &AgentRole,
    operation: &str,
) -> Result<Vec<String>, WeftonError> {
    let Some(JsonValue::Object(overrides)) = record.fields.get("roleGrants") else {
        return Err(unavailable(operation));
    };
    let key = match role {
        AgentRole::Leader => "leader",
        AgentRole::Worker => "worker",
        AgentRole::Reviewer => "reviewer",
        AgentRole::Researcher => "researcher",
        AgentRole::Dispatcher => "dispatcher",
        AgentRole::Integrator => "integrator",
    };
    let actions = match overrides.get(key) {
        None => None,
        Some(JsonValue::Array(actions)) => Some(
            actions
                .iter()
                .map(|action| match action {
                    JsonValue::String(value) if !value.is_empty() => Ok(value.clone()),
                    _ => Err(unavailable(operation)),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        _ => return Err(unavailable(operation)),
    };
    Ok(
        if rbac::session_run_role_granted(role, actions.as_deref()) {
            vec![rbac::SESSION_RUN_ACTION.into()]
        } else {
            vec![]
        },
    )
}

/// Historical mapping for activation: every failure surfaces as
/// `authorization_unavailable`. Unchanged by the effect authorization
/// error-mapping fix.
pub(super) fn revision(service: &WeftonService) -> Result<u64, WeftonError> {
    let value = service
        ._state
        .store()
        .get("effect-authorization", "current")
        .map_err(|_| effect_authorization_unavailable())?
        .ok_or_else(effect_authorization_unavailable)?;
    if value.id != "current"
        || value.version == 0
        || !matches!(value.fields.get("roleGrants"), Some(JsonValue::Object(_)))
    {
        return Err(effect_authorization_unavailable());
    }
    match value.fields.get("authorizationRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n > 0 => Ok(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n > 0 => Ok(*n as u64),
        _ => Err(effect_authorization_unavailable()),
    }
}

/// Effect authorization paths: storage failures keep their own code and
/// reason; missing or unusable authorization state stays genuinely
/// unavailable for the operation.
pub(super) fn revision_for(service: &WeftonService, operation: &str) -> Result<u64, WeftonError> {
    record_revision(&state(service, operation)?, operation)
}

pub(super) fn resolve(
    service: &WeftonService,
    principal: &str,
    scope: &EffectScope,
) -> Result<u64, WeftonError> {
    let operation = rbac::SESSION_RUN_ACTION;
    let principal = rbac::parse_principal(principal);
    if principal == Principal::Invalid {
        return Err(effect_refusal_for(operation, "invalid_principal"));
    }
    let record = state(service, operation)?;
    let revision = record_revision(&record, operation)?;
    let caller = match &principal {
        Principal::Agent(id) => Some(
            get(service, "agents", id)?
                .filter(|record| &record.id == id)
                .ok_or_else(|| unavailable(operation))?,
        ),
        _ => None,
    };
    let (role, agent_live) = if let Some(caller) = &caller {
        let status = field_str(caller, "status").ok_or_else(|| unavailable(operation))?;
        (
            Some(parse_agent_role(caller).ok_or_else(|| unavailable(operation))?),
            status != "RETIRED",
        )
    } else {
        (None, true)
    };
    if !agent_live {
        return Err(effect_refusal_for(operation, "agent_retired"));
    }
    let shape = scope.task_id.is_none()
        && scope.workspace_root.is_none()
        && scope.workspace_identity.is_none()
        && scope.plugin_id.is_none()
        && scope.run_id.as_deref().is_none_or(|run| !run.is_empty());
    let ids = scope
        .project_id
        .as_deref()
        .zip(scope.resource.as_deref())
        .zip(scope.runtime_id.as_deref());
    let mut project_matches = false;
    let mut object_matches = false;
    if let Some(((project, target), runtime)) =
        ids.filter(|((p, a), r)| !p.is_empty() && !a.is_empty() && !r.is_empty())
    {
        let project_record = get(service, "projects", project)?;
        let target_record = get(service, "agents", target)?;
        project_matches = project_record.is_some_and(|r| r.id == project)
            && caller
                .as_ref()
                .is_none_or(|r| field_str(r, "projectId").as_deref() == Some(project));
        object_matches = shape
            && target_record.is_some_and(|r| {
                r.id == target
                    && field_str(&r, "projectId").as_deref() == Some(project)
                    && field_str(&r, "runtimePluginId").as_deref() == Some(runtime)
            });
    }
    if !project_matches || !object_matches {
        return Err(effect_refusal_for(operation, "scope_mismatch"));
    }
    let action_set = match &role {
        Some(role) => grants(&record, role, operation)?,
        None => vec![],
    };
    let input = EffectRuleInput {
        principal,
        operation: rbac::SESSION_RUN_ACTION.into(),
        role,
        grants: action_set,
        project_matches,
        object_matches,
        agent_live,
    };
    match rbac::evaluate_effect(&input) {
        EffectRuleResult::Grant => Ok(revision),
        EffectRuleResult::Refuse(reason) => Err(effect_refusal_for(operation, &reason)),
    }
}
