use super::{
    CatalogEntry, ChangedPolicyKeys, ModelAssignment, ModelPolicy, ModelRole, TurnChoice,
    normalize, validate_cell,
};
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::name_bounds::is_js_space;

pub(super) fn assignment(
    policy: &ModelPolicy,
    runtime: &str,
    role: ModelRole,
) -> Option<ModelAssignment> {
    if runtime == "leader" {
        return policy.assignments.leader.clone();
    }
    let roles = policy.assignments.runtimes.get(runtime)?;
    match role {
        ModelRole::Leader => roles.leader.clone(),
        ModelRole::Worker => roles.worker.clone(),
        ModelRole::Reviewer => roles.reviewer.clone(),
    }
}

pub(super) fn turn_choice(
    policy: &ModelPolicy,
    runtime: &str,
    role: ModelRole,
    explicit: Option<&ModelAssignment>,
    agent_override: Option<&ModelAssignment>,
) -> Result<TurnChoice, WeftonError> {
    let resolved = assignment(policy, runtime, role);
    let Some(cell) = explicit.or(agent_override).or(resolved.as_ref()) else {
        return Ok(TurnChoice {
            model: None,
            effort: None,
            catalog_model: None,
        });
    };
    let key = normalize(cell.model.trim_matches(is_js_space));
    let mut rows = policy.catalog.iter().filter(|row| row.cli == runtime);
    let row = rows
        .clone()
        .find(|row| normalize(&row.model) == key)
        .or_else(|| {
            rows.find(|row| {
                row.cli_id
                    .as_ref()
                    .is_some_and(|id| !id.is_empty() && normalize(id) == key)
            })
        });
    if row.is_none() && explicit.is_some() && !cell.model.trim_matches(is_js_space).is_empty() {
        return Ok(TurnChoice {
            model: Some(cell.model.clone()),
            effort: cell.effort.clone(),
            catalog_model: Some(cell.model.clone()),
        });
    }
    if cell.model.trim_matches(is_js_space).is_empty() {
        blank_model_error(cell, policy, runtime)?;
    }
    if let (Some(row), Some(effort)) = (row, cell.effort.as_ref())
        && effort.trim().is_empty()
    {
        blank_effort_error(cell, row, policy, runtime, effort)?;
    }
    validate_cell(cell, &policy.catalog, Some(runtime), "policy")?;
    let Some(row) = row else {
        return Ok(TurnChoice {
            model: None,
            effort: None,
            catalog_model: None,
        });
    };
    Ok(TurnChoice {
        model: Some(cell.model.clone()),
        effort: cell.effort.clone(),
        catalog_model: Some(row.model.clone()),
    })
}

fn blank_model_error(
    cell: &ModelAssignment,
    policy: &ModelPolicy,
    runtime: &str,
) -> Result<(), WeftonError> {
    let mut marker = "turn-probe".to_string();
    while policy.catalog.iter().any(|row| {
        normalize(&row.model) == normalize(&marker)
            || row
                .cli_id
                .as_ref()
                .is_some_and(|id| normalize(id) == normalize(&marker))
    }) {
        marker.push('x');
    }
    let mut probe = cell.clone();
    probe.model = marker.clone();
    probe.effort = None;
    validate_cell(&probe, &policy.catalog, Some(runtime), "policy").map_err(|mut error| {
        error.message = error.message.replacen(&marker, &cell.model, 1);
        error
    })
}

fn blank_effort_error(
    cell: &ModelAssignment,
    row: &CatalogEntry,
    policy: &ModelPolicy,
    runtime: &str,
    effort: &str,
) -> Result<(), WeftonError> {
    let mut marker = "turn-probe".to_string();
    while row.efforts.contains(&marker) {
        marker.push('x');
    }
    let mut probe = cell.clone();
    probe.effort = Some(marker.clone());
    validate_cell(&probe, &policy.catalog, Some(runtime), "policy").map_err(|mut error| {
        error.message = error.message.replacen(
            &format!("policy effort {marker} is not allowed"),
            &format!("policy effort {effort} is not allowed"),
            1,
        );
        error
    })
}

fn cells(policy: &ModelPolicy) -> Vec<(String, Option<&ModelAssignment>)> {
    let mut result = vec![("leader".to_string(), policy.assignments.leader.as_ref())];
    for (runtime, roles) in &policy.assignments.runtimes {
        for (role, cell) in [
            ("leader", roles.leader.as_ref()),
            ("worker", roles.worker.as_ref()),
            ("reviewer", roles.reviewer.as_ref()),
        ] {
            result.push((format!("{runtime}.{role}"), cell));
        }
    }
    result
}

fn signature_equal(a: &CatalogEntry, b: &CatalogEntry) -> bool {
    a.efforts == b.efforts
        && a.cli_id == b.cli_id
        && a.effort_multipliers == b.effort_multipliers
        && a.price == b.price
}

pub(super) fn changed_keys(before: &ModelPolicy, after: &ModelPolicy) -> ChangedPolicyKeys {
    let before_cells = cells(before);
    let after_cells = cells(after);
    let mut assignments = Vec::new();
    for (key, _) in before_cells.iter().chain(after_cells.iter()) {
        if assignments.contains(key) {
            continue;
        }
        let a = before_cells
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| *v);
        let b = after_cells
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| *v);
        if a != b {
            assignments.push(key.clone());
        }
    }
    let mut catalog = Vec::new();
    let mut seen = Vec::new();
    for entry in before.catalog.iter().chain(after.catalog.iter()) {
        let key = (&entry.cli, &entry.model);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let a = before
            .catalog
            .iter()
            .rev()
            .find(|row| (&row.cli, &row.model) == key);
        let b = after
            .catalog
            .iter()
            .rev()
            .find(|row| (&row.cli, &row.model) == key);
        if match (a, b) {
            (Some(a), Some(b)) => !signature_equal(a, b),
            _ => true,
        } {
            catalog.push(format!("{}/{}", entry.cli, entry.model));
        }
    }
    ChangedPolicyKeys {
        assignments,
        catalog,
        leader_agent_id: before.leader_agent_id != after.leader_agent_id,
    }
}

pub(super) fn default_policy() -> ModelPolicy {
    ModelPolicy {
        catalog: Vec::new(),
        assignments: super::ModelAssignments {
            leader: None,
            runtimes: std::collections::BTreeMap::new(),
        },
        leader_agent_id: None,
        agent_overrides: std::collections::BTreeMap::new(),
        task_tier_map: None,
        revision: 0,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    }
}
