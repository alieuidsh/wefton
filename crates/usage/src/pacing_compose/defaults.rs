use super::PacingCompose;
use std::time::{Duration, SystemTime};
use wefton_contracts::proto_vocab::PluginState;
use wefton_contracts::usage_records::UsageBinding;
use wefton_feature_ports::{agents::AgentService, plugins::PluginService};
use wefton_foundation::core_error::WeftonError;
use wefton_usage_rules::default_pools::has_defaults;

/// The installed source is shared by agents of the same project and runtime.
/// The one sign-in name, as in agent_registry::bindings, so status and
/// admission read the same history, even before the first agent exists.
pub(super) fn bindings(
    owner: &PacingCompose,
    project: &str,
) -> Result<Vec<UsageBinding>, WeftonError> {
    let agents = owner._services.bindings(project)?;
    let Ok(inventory) = owner._services.manifest_inventory() else {
        return Ok(agents);
    };
    let mut bindings = Vec::new();
    for entry in inventory
        .into_iter()
        .filter(|e| e.state == PluginState::Ready)
    {
        let runtime = entry.id;
        if let Some(binding) = agents
            .iter()
            .find(|b| b.configured && b.runtime_or_route_id == runtime)
        {
            bindings.push(binding.clone());
            continue;
        }
        let mut statuses = std::collections::BTreeMap::from([("plugin".into(), "READY".into())]);
        if let Some(path) = entry.path {
            statuses.insert("executable".into(), path);
        }
        statuses.insert("digest".into(), entry.digest);
        bindings.push(UsageBinding {
            project_id: project.into(),
            opaque_source_binding: wefton_contracts::usage_records::signin_source_binding(&runtime),
            runtime_or_route_id: runtime.clone(),
            pool_model_associations: crate::model_pools::associations_for_runtime(&runtime),
            configured: true,
            selected_at: SystemTime::UNIX_EPOCH,
            assigned_at: None,
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            statuses,
        });
    }
    for agent in agents {
        // Keep historical usage and ledger counters visible for agents
        // without a current installation. They never authorize a probe.
        if !bindings.iter().any(|b| {
            b.runtime_or_route_id == agent.runtime_or_route_id
                && (!agent.configured || b.opaque_source_binding == agent.opaque_source_binding)
        }) {
            bindings.push(agent);
        }
    }
    Ok(bindings)
}

pub(super) fn refresh(owner: &PacingCompose, binding: &UsageBinding) {
    let Some(clock) = owner.clock.as_ref() else {
        return;
    };
    let runtime = &binding.runtime_or_route_id;
    if !has_defaults(runtime) || !binding.configured || !binding.statuses.contains_key("executable")
    {
        return;
    }
    let Ok(families) = wefton_usage_rules::read_parse::source_families() else {
        return;
    };
    if let Some(family) = wefton_usage_rules::read_parse::select_family(&families, runtime) {
        if super::quota::fallback::retried_beside_turns(owner, binding, &family, clock.now()) {
            return;
        }
        // Query failures leave the last-good cache intact. Never expose CLI diagnostics.
        let _ = crate::read_query::collect_binding_with_timeout(
            owner._report.query(),
            binding,
            &family,
            Duration::from_secs(5),
            clock.now(),
        );
    }
}

/// The usage port is also called outside the session host. Honor its durable
/// quota refusals with the same model scope, including the default bucket.
pub(super) fn error_hold(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    pool: &wefton_contracts::model_ids::SeatPool,
    now: SystemTime,
) -> Result<Option<wefton_feature_ports::usage::QuotaHold>, WeftonError> {
    use crate::runtime_holds::{HoldKind, peek_all};
    use wefton_contracts::usage_records::QuotaGroup;
    use wefton_feature_ports::usage::QuotaHold;
    let runtime = pool.runtime();
    let pool_name = pool.hold_pool();
    if !has_defaults(runtime) {
        return Ok(None);
    }
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(owner._state.store()),
    );
    // The usage port and the host report the same last covering reset.
    let mut holds = peek_all(owner._state.store(), super::quota::millis(now))?;
    holds.retain(|hold| {
        matches!(hold.kind, HoldKind::Quota { .. })
            && pool.covers_hold(&catalog, hold.pool(), hold.quota_group())
    });
    if holds
        .iter()
        .any(|h| h.reason == crate::runtime_holds::MEASURED_PLAN_LIMIT)
        && super::quota::extra_plan_headroom(owner, project, agent, pool, false, now)?
    {
        holds.retain(|h| h.reason != crate::runtime_holds::MEASURED_PLAN_LIMIT);
    }
    let Some(hold) = holds
        .into_iter()
        .max_by_key(|hold| crate::runtime_holds::deadline(hold).unwrap_or(u64::MAX))
    else {
        return Ok(None);
    };
    let group = hold.quota_group();
    let reset_at = crate::runtime_holds::deadline(&hold);
    let resets_at =
        reset_at.and_then(|ms| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms)));
    // The durable row already records the source: only a reading of
    // usage was written as `measured_plan_limit`.
    let source = if hold.reason == crate::runtime_holds::MEASURED_PLAN_LIMIT {
        wefton_feature_ports::usage::QuotaHoldSource::Reading
    } else if hold.reason == super::quota::fallback::DAILY_WINDOW {
        wefton_feature_ports::usage::QuotaHoldSource::Counted
    } else {
        wefton_feature_ports::usage::QuotaHoldSource::Refusal
    };
    let mut hint = wefton_usage_rules::default_pools::exhaustion_text(runtime, group, resets_at);
    if let Some(note) = crate::quota_note::for_hold(owner._state.as_ref(), project, &hold, now) {
        hint.push(' ');
        hint.push_str(&note);
    }
    Ok(Some(QuotaHold {
        limits: Vec::new(),
        runtime: runtime.into(),
        pool: pool_name.clone(),
        quota_group: QuotaGroup {
            pool: pool_name.clone(),
            model_scope: (group != "default").then(|| group.to_owned()),
        },
        window: "unknown".into(),
        exhausted: true,
        resets_at,
        hint,
        source,
    }))
}
