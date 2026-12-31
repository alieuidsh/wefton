use super::{
    WeftonService, effect_authorization_unavailable_for, effect_failure, effect_lock,
    effect_refusal_for, field_str, parse_agent_role, session_run_owner,
};
use wefton_feature_ports::intake::{EffectEvidence, EffectScope};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_policy_rules::rbac::{self, AgentRole, Principal};
use wefton_state_ports::store::Bounded;

pub(super) const PREPARE: &str = "worker_git.prepare";
pub(super) const RELEASE: &str = "worker_git.release";

pub(super) fn handles(operation: &str) -> bool {
    operation == PREPARE || operation == RELEASE || operation == "projects.worker_git_copy"
}

fn nonblank(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.trim().is_empty())
}

fn holds_project_lead(service: &WeftonService, agent_id: &str) -> Result<bool, WeftonError> {
    const MAX_PROJECTS: usize = 4096;
    let Bounded::Complete(projects) = service._state.store().list_bounded(
        "projects",
        &|_| true,
        MAX_PROJECTS,
        MAX_PROJECTS + 1,
    )?
    else {
        return Ok(false);
    };
    for project in projects {
        let store = service._state.project_store(&project.id)?;
        if store.get("agents", agent_id)?.is_some_and(|agent| {
            field_str(&agent, "projectId").as_deref() == Some(project.id.as_str())
                && parse_agent_role(&agent) == Some(AgentRole::Leader)
        }) && wefton_agents::lease_store::may_lead(
            &service._state,
            &project.id,
            agent_id,
            service._clock.now(),
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn resolve(
    service: &WeftonService,
    principal: &str,
    operation: &str,
    scope: &EffectScope,
) -> Result<u64, WeftonError> {
    if !handles(operation) {
        // Unreachable via the dispatcher, which only calls this for handled
        // operations; there is no issuance path for anything else.
        return Err(effect_authorization_unavailable_for(operation));
    }
    let principal_text = principal;
    let principal = rbac::parse_principal(principal);
    let revision = session_run_owner::revision_for(service, operation)
        .map_err(|error| effect_failure(operation, error))?;
    let project_copy = operation == "projects.worker_git_copy";
    let shape = nonblank(&scope.project_id)
        && if project_copy {
            scope.workspace_identity.is_none()
                && scope.resource.as_deref() == Some("worker_git_copy")
        } else {
            nonblank(&scope.workspace_identity) && nonblank(&scope.resource)
        }
        && scope
            .workspace_root
            .as_deref()
            .is_some_and(|root| root.is_absolute())
        && scope.task_id.is_none()
        && scope.runtime_id.is_none()
        && scope.plugin_id.is_none()
        && scope.run_id.is_none();
    let project = scope.project_id.as_deref().unwrap_or_default();
    if !shape {
        return Err(effect_refusal_for(operation, "scope_mismatch"));
    }
    let store = service._state.store();
    // Storage reads pass their errors through unchanged so a storage failure
    // keeps its own code and reason; the caller names the operation.
    let get = |collection: &str, id: &str| store.get(collection, id);
    let Some(project_record) = get("projects", project)?.filter(|record| record.id == project)
    else {
        return Err(effect_refusal_for(operation, "scope_mismatch"));
    };
    match principal {
        Principal::Human(_) if rbac::can(principal_text, operation, None) => Ok(revision),
        Principal::Human(_) => Err(effect_refusal_for(operation, "grant_denied")),
        // An agent can finish opening its own pending project while it
        // controls a live leader seat. Other copies keep their scope.
        Principal::Agent(id) if project_copy => {
            if project_record.fields.get("openCopyPending") == Some(&JsonValue::Bool(true))
                && field_str(&project_record, "openedBy").as_deref() == Some(principal_text)
                && holds_project_lead(service, &id)?
            {
                return Ok(revision);
            }
            Err(effect_refusal_for(operation, "grant_denied"))
        }
        Principal::Agent(id) => {
            let caller = match service._state.project_store(project) {
                Ok(store) => store.get("agents", &id)?,
                Err(_) => get("agents", &id)?,
            };
            let caller = caller
                .filter(|record| record.id == id)
                .ok_or_else(|| effect_refusal_for(operation, "agent_retired"))?;
            if field_str(&caller, "status").as_deref() == Some("RETIRED") {
                return Err(effect_refusal_for(operation, "agent_retired"));
            }
            if field_str(&caller, "projectId").as_deref() != Some(project) {
                return Err(effect_refusal_for(operation, "scope_mismatch"));
            }
            match parse_agent_role(&caller) {
                Some(AgentRole::Leader) => Ok(revision),
                Some(_) => Err(effect_refusal_for(operation, "grant_denied")),
                // The role value is present but unparsable, so no grant set
                // can be decided from it.
                None => Err(effect_authorization_unavailable_for(operation)),
            }
        }
        Principal::Invalid => Err(effect_refusal_for(operation, "invalid_principal")),
    }
}

pub(super) fn authorize(
    service: &WeftonService,
    principal: &str,
    operation: &str,
    scope: &EffectScope,
) -> Result<EffectEvidence, WeftonError> {
    effect_lock::with_effect_lock(service, operation, || {
        let revision = resolve(service, principal, operation, scope)
            .map_err(|error| effect_failure(operation, error))?;
        let id = wefton_foundation::core_ids::new_id("decision")
            .map_err(|error| effect_failure(operation, error))?;
        let evidence = EffectEvidence {
            decision_id: wefton_foundation::core_ids::opaque_id_text(&id).into(),
            principal: principal.into(),
            operation: operation.into(),
            scope: scope.clone(),
            authorization_revision: revision,
        };
        let mut issued = service
            ._effect_decisions
            .lock()
            .map_err(|_| effect_authorization_unavailable_for(operation))?;
        if issued
            .insert(evidence.decision_id.clone(), evidence.clone())
            .is_some()
        {
            // Decision id collision: no distinct evidence can be issued.
            return Err(effect_authorization_unavailable_for(operation));
        }
        Ok(evidence)
    })
}

pub(super) fn run(
    service: &WeftonService,
    evidence: &EffectEvidence,
    principal: &str,
    operation: &str,
    scope: &EffectScope,
    effect: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    effect_lock::with_effect_lock(service, operation, || {
        let issued = service
            ._effect_decisions
            .lock()
            .map_err(|_| effect_authorization_unavailable_for(operation))?
            .remove(&evidence.decision_id)
            .ok_or_else(|| effect_refusal_for(operation, "evidence_unknown"))?;
        if let Some(reason) =
            super::effect_evidence::mismatch(&issued, evidence, principal, operation, scope)
        {
            return Err(effect_refusal_for(operation, reason));
        }
        if session_run_owner::revision_for(service, operation)
            .map_err(|error| effect_failure(operation, error))?
            != issued.authorization_revision
        {
            return Err(effect_refusal_for(
                operation,
                "authorization_revision_changed",
            ));
        }
        resolve(service, principal, operation, scope)
            .map_err(|error| effect_failure(operation, error))?;
        effect()
    })
}
