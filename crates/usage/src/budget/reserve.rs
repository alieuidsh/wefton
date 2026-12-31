use super::*;
pub(in super::super) fn reserve_turn(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::TurnReservationRequest,
    limits: &crate::budget::BudgetLimits,
) -> Result<crate::budget::TurnReservation, wefton_foundation::core_error::WeftonError> {
    let pool = super::super::take_pending_pool_spec();
    reserve_turn_inner(ledger, request, limits, None, pool.as_ref())
}

#[allow(dead_code)]
pub(in super::super) fn reserve_with_proof(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    limits: &BudgetLimits,
    completeness: &dyn super::super::attempt_proof::Completeness,
) -> Result<TurnReservation, WeftonError> {
    reserve_turn_inner(
        ledger,
        request,
        limits,
        Some((
            completeness,
            ledger._state.project_store(&request.project_id)?,
        )),
        None,
    )
}

#[allow(dead_code)]
#[rustfmt::skip]
pub(in super::super) fn reserve_with_project_proof(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    limits: &BudgetLimits,
    completeness: &dyn super::super::attempt_proof::Completeness,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
) -> Result<TurnReservation, WeftonError> {
    super::super::attempt_store::check_lock(lock, &request.project_id)?;
    let project_store = ledger._state.project_store(&request.project_id)?;
    let pool = super::super::take_pending_pool_spec();
    reserve_turn_inner(
        ledger,
        request,
        limits,
        Some((completeness, project_store)),
        pool.as_ref(),
    )
}

pub(in super::super) fn is_refunded_row(reservation: &StoredRecord, rows: &[StoredRecord]) -> bool {
    let Some(id) = field_str(reservation, "id") else {
        return false;
    };
    rows.iter().any(|refund| {
        field_str(refund, "kind").as_deref() == Some("refund")
            && field_str(refund, "reservationId").as_deref() == Some(id.as_str())
            && [
                "projectId",
                "runtimePluginId",
                "agentId",
                "messageId",
                "attempt",
                "epoch",
            ]
            .iter()
            .all(|key| {
                reservation.fields.contains_key(*key)
                    && reservation.fields.get(*key) == refund.fields.get(*key)
            })
    })
}

pub(in super::super) fn matches_pool_row(
    row: &StoredRecord,
    pool_key: &str,
    runtime_plugin_id: &str,
) -> bool {
    match field_str(row, "poolKey").as_deref() {
        Some(row_pool) => row_pool == pool_key,
        None => field_str(row, "runtimePluginId").as_deref() == Some(runtime_plugin_id),
    }
}

fn reserve_turn_inner(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    limits: &BudgetLimits,
    completeness: Option<(
        &dyn super::super::attempt_proof::Completeness,
        &dyn StorePort,
    )>,
    pool: Option<&super::super::PoolAdmissionSpec>,
) -> Result<TurnReservation, WeftonError> {
    if request.runtime_plugin_id.is_empty()
        || request.agent_id.is_empty()
        || request.message_id.is_empty()
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "invalid budget reservation identity".into(),
            details: BTreeMap::new(),
        });
    }
    let policy = budget_config_for(limits, &request.runtime_plugin_id);
    let config = policy.clone().unwrap_or(BudgetConfig {
        max_turns: u64::MAX,
        per_agent_max_turns: None,
        window_minutes: None,
    });
    let now = millis(request.now);
    let pool_key = pool.map(|spec| spec.pool_key.as_str());
    with_pool_lock(ledger, pool_key, || {
        with_ledger_lock(ledger, &request.project_id, |store| {
            let rows = list_ledger(store, &request.project_id)?;
            validate_reservations(&rows)?;
            if let Some((evidence, attempt_store)) = completeness {
                super::super::attempt_proof::verify(
                    attempt_store,
                    &request.project_id,
                    &request.runtime_plugin_id,
                    &rows,
                    evidence,
                )?;
            }
            let state = active_state(&rows, &request.runtime_plugin_id, &config, now);
            if let Some(row) = rows.iter().find(|row| {
                field_str(row, "kind").as_deref() == Some("reservation")
                    && field_str(row, "projectId").as_deref() == Some(request.project_id.as_str())
                    && field_str(row, "runtimePluginId").as_deref()
                        == Some(request.runtime_plugin_id.as_str())
                    && field_str(row, "agentId").as_deref() == Some(request.agent_id.as_str())
                    && field_str(row, "messageId").as_deref() == Some(request.message_id.as_str())
                    && field_u32(row, "attempt") == Some(request.attempt)
            }) {
                if is_refunded_row(row, &rows) {
                    return Err(WeftonError {
                        code: ErrorCode::Conflict,
                        message: "budget reservation attempt was already refunded; use a fresh attempt id (reason: budget_attempt_refunded) / 此預算嘗試已退款，請使用新的嘗試編號（原因：budget_attempt_refunded）".into(),
                        details: BTreeMap::from([(
                            "reason".into(),
                            JsonValue::String("budget_attempt_refunded".into()),
                        )]),
                    });
                }
                return Ok(TurnReservation {
                    ok: true,
                    reservation_id: field_str(row, "id"),
                    used: state.items.len() as u64,
                    max: policy.as_ref().map(|c| c.max_turns),
                    window_start: state.window_start.map(system_time_millis),
                    window_ends: state.window_ends.map(system_time_millis),
                    scope: None,
                });
            }
            let agent_used = state
                .items
                .iter()
                .filter(|r| field_str(r, "agentId").as_deref() == Some(request.agent_id.as_str()))
                .count() as u64;
            if policy.is_some() && state.items.len() as u64 >= config.max_turns {
                return Ok(TurnReservation {
                    ok: false,
                    reservation_id: None,
                    used: state.items.len() as u64,
                    max: Some(config.max_turns),
                    window_start: state.window_start.map(system_time_millis),
                    window_ends: state.window_ends.map(system_time_millis),
                    scope: Some(BudgetScope::Runtime),
                });
            }
            if let Some(cap) = config.per_agent_max_turns
                && agent_used >= cap
            {
                return Ok(TurnReservation {
                    ok: false,
                    reservation_id: None,
                    used: agent_used,
                    max: Some(cap),
                    window_start: state.window_start.map(system_time_millis),
                    window_ends: state.window_ends.map(system_time_millis),
                    scope: Some(BudgetScope::Agent),
                });
            }
            if let Some(spec) = pool
                && let super::super::PoolAdmissionMode::Fallback { daily_limit } = spec.mode
            {
                // The caller names the end of the person's local day.
                let day_end = spec
                    .reset_at_ms
                    .unwrap_or_else(|| super::super::next_utc_midnight_ms(now));
                let day_start = day_end.saturating_sub(86_400_000);
                let used_today = super::super::pool_ledger::count_pool_turns_today(
                    ledger,
                    &request.project_id,
                    &rows,
                    &spec.pool_key,
                    &request.runtime_plugin_id,
                    day_start,
                )?;
                if used_today >= daily_limit {
                    return Ok(TurnReservation {
                        ok: false,
                        reservation_id: None,
                        used: used_today,
                        max: Some(daily_limit),
                        window_start: Some(system_time_millis(day_start)),
                        window_ends: Some(system_time_millis(day_end)),
                        scope: Some(BudgetScope::Runtime),
                    });
                }
            }
            let id = opaque_id_text(&new_id("reservation")?).to_string();
            let ts_iso = ts_text(now)?;
            let mut fields = BTreeMap::from([
                ("kind".into(), JsonValue::String("reservation".into())),
                ("id".into(), JsonValue::String(id.clone())),
                ("ts".into(), JsonValue::String(ts_iso.clone())),
                (
                    "runtimePluginId".into(),
                    JsonValue::String(request.runtime_plugin_id.clone()),
                ),
                (
                    "agentId".into(),
                    JsonValue::String(request.agent_id.clone()),
                ),
                (
                    "messageId".into(),
                    JsonValue::String(request.message_id.clone()),
                ),
                (
                    "attempt".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::from(request.attempt))),
                ),
                (
                    "epoch".into(),
                    JsonValue::Number(JsonNumber::Unsigned(state.epoch)),
                ),
            ]);
            if let Some(spec) = pool {
                fields.insert("poolKey".into(), JsonValue::String(spec.pool_key.clone()));
                fields.insert(
                    "admissionMode".into(),
                    JsonValue::String(match spec.mode {
                        super::super::PoolAdmissionMode::Live => "live".to_string(),
                        super::super::PoolAdmissionMode::Fallback { .. } => "fallback".to_string(),
                    }),
                );
                fields.insert("decision".into(), JsonValue::String(spec.decision.clone()));
                if let Some(sample_id) = &spec.sample_id {
                    fields.insert("sampleId".into(), JsonValue::String(sample_id.clone()));
                }
                if let Some(observed_ms) = spec.sample_observed_at_ms {
                    fields.insert(
                        "sampleObservedAtMs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(observed_ms)),
                    );
                }
                if let Some(reset_ms) = spec.reset_at_ms {
                    fields.insert(
                        "resetAtMs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(reset_ms)),
                    );
                }
                if let Some(gen_text) = &spec.source_generation {
                    fields.insert(
                        "sourceGeneration".into(),
                        JsonValue::String(gen_text.clone()),
                    );
                }
                if let Some(next_probe) = spec.next_probe_ms {
                    fields.insert(
                        "nextProbeMs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(next_probe)),
                    );
                }
            }
            // Reserve shared capacity first. An interruption cannot admit
            // another project against an already granted turn.
            if let Some(spec) = pool {
                let mode = match spec.mode {
                    super::super::PoolAdmissionMode::Live => "live",
                    super::super::PoolAdmissionMode::Fallback { .. } => "fallback",
                };
                super::super::pool_ledger::record_pool_charge(
                    ledger,
                    &id,
                    &spec.pool_key,
                    &request.runtime_plugin_id,
                    mode,
                    &ts_iso,
                )?;
            }
            if let Err(error) = insert_ledger(store, &request.project_id, fields) {
                if pool.is_some()
                    && !list_ledger(store, &request.project_id)?
                        .iter()
                        .any(|row| field_str(row, "id").as_deref() == Some(&id))
                {
                    super::super::pool_ledger::record_pool_refund(ledger, &id)?;
                }
                return Err(error);
            }
            Ok(TurnReservation {
                ok: true,
                reservation_id: Some(id),
                used: state.items.len() as u64 + 1,
                max: policy.as_ref().map(|c| c.max_turns),
                window_start: state.window_start.map(system_time_millis),
                window_ends: state.window_ends.map(system_time_millis),
                scope: None,
            })
        })
    })
}

pub(in super::super) fn refund_start_failure(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::TurnReservationRequest,
    reservation_id: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    super::super::pool_ledger::refund_start_failure(ledger, request, reservation_id)
}

pub(in super::super) fn refund_by_attempt_key(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::TurnReservationRequest,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    super::super::pool_ledger::refund_by_attempt_key(ledger, request)
}
