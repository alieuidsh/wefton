use super::*;
pub(in super::super) fn reset_budget(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
    runtime: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<crate::budget::BudgetEpoch, wefton_foundation::core_error::WeftonError> {
    // A budget reset waits for the leader: a person, or the agent that holds
    // this project's live lease. Resetting is accounting, not spending.
    {
        #[allow(unused_imports)]
        use wefton_feature_ports::agents::AgentService;
        let holder = ledger._agents.current_leader(project_id).ok().flatten();
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: holder.as_deref(),
        }) {
            return Err(wefton_policy_rules::lead::leader_required(
                "budget reset",
                Some(project_id),
                holder.as_deref(),
            ));
        }
    }
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
        ledger._state.store(),
        project_id,
    )?;
    let result = reset_budget_with_held_lock(ledger, project_id, runtime, actor, now, &lock);
    let released = lock.release();
    match result {
        Ok(value) => released.map(|()| value),
        Err(error) => Err(error),
    }
}

pub(in super::super) fn reset_budget_with_held_lock(
    ledger: &BudgetLedger,
    project_id: &str,
    runtime: &str,
    actor: &str,
    now: SystemTime,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
) -> Result<BudgetEpoch, WeftonError> {
    // Same gate as reset_budget: a person, or the live lease holder.
    {
        #[allow(unused_imports)]
        use wefton_feature_ports::agents::AgentService;
        let holder = ledger._agents.current_leader(project_id).ok().flatten();
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: holder.as_deref(),
        }) {
            return Err(wefton_policy_rules::lead::leader_required(
                "budget reset",
                Some(project_id),
                holder.as_deref(),
            ));
        }
    }
    super::super::attempt_store::check_lock(lock, project_id)?;
    let runtime_plugin_id = resolve_budget_runtime(ledger, project_id, runtime)?;
    let project_store = ledger._state.project_store(project_id)?;
    let mut kept = 0u64;
    let mut unresolved = Vec::new();
    for row in project_store.list("budget-attempt-map", &|_| true)? {
        let entry = super::super::attempt_store::decode(&row)?;
        if entry.key.project != project_id {
            continue;
        }
        kept += 1;
        let blocked = match entry.state {
            AttemptState::Unknown | AttemptState::New => true,
            AttemptState::Accepted | AttemptState::Settled | AttemptState::NotSent => {
                !entry.reconciled
            }
        };
        if blocked {
            unresolved.push(JsonValue::String(entry.work.attempt_id));
        }
    }
    if !unresolved.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "Budget reset has unresolved attempts".into(),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("budget_reset_unresolved_attempts".into()),
                ),
                ("attempt_ids".into(), JsonValue::Array(unresolved)),
            ]),
        });
    }
    let now_ms = millis(now);
    let (prior, used_before, epoch) = with_ledger_lock(ledger, project_id, |store| {
        let rows = list_ledger(store, project_id)?;
        let unbounded = BudgetConfig {
            max_turns: u64::MAX,
            per_agent_max_turns: None,
            window_minutes: None,
        };
        let state = active_state(&rows, &runtime_plugin_id, &unbounded, now_ms);
        let used_before = state
            .items
            .iter()
            .filter(|r| field_u64(r, "epoch") == Some(state.epoch))
            .count() as u64;
        let prior = rows
            .iter()
            .filter(|r| field_str(r, "kind") == Some("epoch".into()))
            .filter(|r| {
                field_str(r, "runtimePluginId").as_deref() == Some(runtime_plugin_id.as_str())
            })
            .filter_map(|r| field_u64(r, "epoch"))
            .max()
            .unwrap_or(0);
        let epoch = prior.checked_add(1).ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "budget epoch overflow".into(),
            details: BTreeMap::new(),
        })?;
        let fields = BTreeMap::from([
            ("kind".into(), JsonValue::String("epoch".into())),
            ("ts".into(), JsonValue::String(ts_text(now_ms)?)),
            (
                "runtimePluginId".into(),
                JsonValue::String(runtime_plugin_id.clone()),
            ),
            (
                "epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(epoch)),
            ),
            ("by".into(), JsonValue::String(actor.into())),
        ]);
        insert_ledger(store, project_id, fields)?;
        Ok((prior, used_before, epoch))
    })?;
    let usage = |epoch: u64, used: u64| {
        JsonValue::Object(BTreeMap::from([
            (
                "epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(epoch)),
            ),
            ("used".into(), JsonValue::Number(JsonNumber::Unsigned(used))),
        ]))
    };
    let data = JsonValue::Object(BTreeMap::from([
        (
            "runtimePluginId".into(),
            JsonValue::String(runtime_plugin_id.clone()),
        ),
        (
            "epoch".into(),
            JsonValue::Number(JsonNumber::Unsigned(epoch)),
        ),
        ("by".into(), JsonValue::String(actor.into())),
        (
            "bindings_kept".into(),
            JsonValue::Number(JsonNumber::Unsigned(kept)),
        ),
        (
            "unresolved".into(),
            JsonValue::Number(JsonNumber::Unsigned(0)),
        ),
        ("gate".into(), JsonValue::String("B4".into())),
        ("actor".into(), JsonValue::String(actor.into())),
        ("before".into(), usage(prior, used_before)),
        ("after".into(), usage(epoch, 0)),
    ]));
    append_audit(ledger, actor, "budget.reset", project_id, data)?;
    Ok(BudgetEpoch {
        runtime_plugin_id,
        epoch,
    })
}
