use super::ledger::{
    field_str, field_ts_ms, field_u32, field_u64, insert_ledger, is_refunded_row, list_ledger,
    matches_pool_row, millis, ts_text, validate_reservations, with_ledger_lock, with_pool_lock,
};
use super::{BudgetLedger, TurnReservationRequest};
use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

pub(super) const POOL_TURNS_COLLECTION: &str = "budget-pool-turns";

/// Records a privacy-preserving pool-wide charge in the root store.
/// Omits projectId, agentId, and messageId so cross-project accounting
/// never leaks project-private details.
pub(super) fn record_pool_charge(
    ledger: &BudgetLedger,
    reservation_id: &str,
    pool_key: &str,
    runtime_plugin_id: &str,
    admission_mode: &str,
    ts_iso: &str,
) -> Result<(), WeftonError> {
    let root = ledger._state.store();
    if root.get(POOL_TURNS_COLLECTION, reservation_id)?.is_some() {
        return Ok(());
    }
    let fields = BTreeMap::from([
        ("poolKey".into(), JsonValue::String(pool_key.into())),
        (
            "runtimePluginId".into(),
            JsonValue::String(runtime_plugin_id.into()),
        ),
        (
            "admissionMode".into(),
            JsonValue::String(admission_mode.into()),
        ),
        ("ts".into(), JsonValue::String(ts_iso.into())),
        ("state".into(), JsonValue::String("charged".into())),
    ]);
    let _ = root.insert(
        POOL_TURNS_COLLECTION,
        &InsertRecord {
            id: reservation_id.into(),
            fields,
        },
    )?;
    Ok(())
}

/// Marks a previously charged pool-wide turn as refunded under the pool lock.
pub(super) fn record_pool_refund(
    ledger: &BudgetLedger,
    reservation_id: &str,
) -> Result<(), WeftonError> {
    let root = ledger._state.store();
    let Some(existing) = root.get(POOL_TURNS_COLLECTION, reservation_id)? else {
        return Ok(());
    };
    if field_str(&existing, "state").as_deref() == Some("refunded") {
        return Ok(());
    }
    let _ = root.update(
        POOL_TURNS_COLLECTION,
        reservation_id,
        Some(existing.version),
        &mut |record| {
            let mut next = record.clone();
            next.fields
                .insert("state".into(), JsonValue::String("refunded".into()));
            Ok(Some(next))
        },
    )?;
    Ok(())
}

/// Counts active (unrefunded) charges for `pool_key` since UTC midnight across
/// all projects using the root `budget-pool-turns` collection, plus any legacy
/// unmirrored rows across registered project ledgers.
pub(super) fn count_pool_turns_today(
    ledger: &BudgetLedger,
    caller: &str,
    project_rows: &[StoredRecord],
    pool_key: &str,
    runtime_plugin_id: &str,
    day_start_ms: u64,
) -> Result<u64, WeftonError> {
    let root = ledger._state.store();
    let invalid = || WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "Invalid shared pool accounting".into(),
        details: BTreeMap::new(),
    };
    let mut active_ids = BTreeSet::new();
    let mut mirrored = BTreeMap::new();
    for row in root.list(POOL_TURNS_COLLECTION, &|_| true)? {
        let key = field_str(&row, "poolKey")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(invalid)?;
        let runtime = field_str(&row, "runtimePluginId")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(invalid)?;
        let ts = field_ts_ms(&row, "ts").ok_or_else(invalid)?;
        let charged = match field_str(&row, "state").as_deref() {
            Some("charged") => true,
            Some("refunded") => false,
            _ => return Err(invalid()),
        };
        if !matches!(
            field_str(&row, "admissionMode").as_deref(),
            Some("live" | "fallback")
        ) || row.id.is_empty()
        {
            return Err(invalid());
        }
        if key == pool_key && charged && ts >= day_start_ms {
            active_ids.insert(row.id.clone());
        }
        mirrored.insert(row.id, (key, runtime, ts, charged));
    }
    // Read every registered project under the existing pool lock. This also
    // accounts for legacy turns with no mirror and interrupted refunds.
    let mut seen = BTreeSet::new();
    let mut collect = |rows: &[StoredRecord]| -> Result<(), WeftonError> {
        validate_reservations(rows)?;
        let mut refunds = BTreeMap::new();
        for refund in rows
            .iter()
            .filter(|r| field_str(r, "kind").as_deref() == Some("refund"))
        {
            if refunds
                .insert(
                    field_str(refund, "reservationId").ok_or_else(invalid)?,
                    refund,
                )
                .is_some()
            {
                return Err(invalid());
            }
        }
        for row in rows
            .iter()
            .filter(|r| field_str(r, "kind").as_deref() == Some("reservation"))
        {
            let id = field_str(row, "id").ok_or_else(invalid)?;
            let ts = field_ts_ms(row, "ts").ok_or_else(invalid)?;
            if !seen.insert(id.clone()) {
                return Err(invalid());
            }
            let refunded = if let Some(refund) = refunds.remove(&id) {
                if !is_refunded_row(row, std::slice::from_ref(refund)) {
                    return Err(invalid());
                }
                true
            } else {
                false
            };
            if let Some((key, runtime, at, charged)) = mirrored.get(&id)
                && (field_str(row, "poolKey").as_ref() != Some(key)
                    || field_str(row, "runtimePluginId").as_ref() != Some(runtime)
                    || ts != *at
                    || (!charged && !refunded))
            {
                return Err(invalid());
            }
            if matches_pool_row(row, pool_key, runtime_plugin_id) && ts >= day_start_ms {
                if refunded {
                    active_ids.remove(&id);
                } else {
                    active_ids.insert(id);
                }
            }
        }
        if !refunds.is_empty() {
            return Err(invalid());
        }
        Ok(())
    };
    collect(project_rows)?;
    for project in root.list("projects", &|_| true)? {
        if project.id == caller {
            continue;
        }
        let store = ledger._state.project_store(&project.id)?;
        collect(&list_ledger(store, &project.id)?)?;
    }
    Ok(active_ids.len() as u64)
}

fn peek_pool_key(
    ledger: &BudgetLedger,
    project_id: &str,
    reservation_id: Option<&str>,
    request: &TurnReservationRequest,
) -> Result<Option<String>, WeftonError> {
    let store = ledger._state.project_store(project_id)?;
    let rows = list_ledger(store, project_id)?;
    let matched = rows.iter().find(|row| {
        field_str(row, "kind").as_deref() == Some("reservation")
            && reservation_id.is_none_or(|id| field_str(row, "id").as_deref() == Some(id))
            && field_str(row, "projectId").as_deref() == Some(project_id)
            && field_str(row, "runtimePluginId").as_deref()
                == Some(request.runtime_plugin_id.as_str())
            && field_str(row, "agentId").as_deref() == Some(request.agent_id.as_str())
            && field_str(row, "messageId").as_deref() == Some(request.message_id.as_str())
            && field_u32(row, "attempt") == Some(request.attempt)
    });
    Ok(matched.and_then(|row| field_str(row, "poolKey")))
}

fn refund_fields(
    request: &TurnReservationRequest,
    reservation_id: &str,
    epoch: u64,
    now_ms: u64,
) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    Ok(BTreeMap::from([
        ("kind".into(), JsonValue::String("refund".into())),
        ("ts".into(), JsonValue::String(ts_text(now_ms)?)),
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
            JsonValue::Number(JsonNumber::Unsigned(epoch)),
        ),
        (
            "reservationId".into(),
            JsonValue::String(reservation_id.into()),
        ),
    ]))
}

/// The project refund is authoritative for pooled counts as well: the pool
/// reader checks all matching project refunds even when the mirror is charged.
pub(super) fn prepare_route_refund(
    store: &dyn wefton_state_ports::store::StorePort,
    key: &super::AttemptKey,
    now: std::time::SystemTime,
) -> Result<Option<wefton_state_ports::store::AuditedChange>, WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    let rows = list_ledger(store, &key.project)?;
    validate_reservations(&rows)?;
    let Some(row) = rows.iter().find(|row| {
        field_str(row, "kind").as_deref() == Some("reservation")
            && field_str(row, "runtimePluginId").as_deref() == Some(&key.runtime)
            && field_str(row, "agentId").as_deref() == Some(&key.agent)
            && field_str(row, "messageId").as_deref() == Some(&key.message)
            && field_u32(row, "attempt") == Some(key.attempt)
    }) else {
        // An unlimited admission can bind an attempt without a charge.
        return Ok(None);
    };
    if is_refunded_row(row, &rows) {
        return Ok(None);
    }
    let request = TurnReservationRequest {
        project_id: key.project.clone(),
        runtime_plugin_id: key.runtime.clone(),
        agent_id: key.agent.clone(),
        message_id: key.message.clone(),
        attempt: key.attempt,
        now,
    };
    let mut fields = refund_fields(
        &request,
        &row.id,
        field_u64(row, "epoch").unwrap_or(0),
        millis(now),
    )?;
    fields.insert("projectId".into(), JsonValue::String(key.project.clone()));
    Ok(Some(AuditedChange::Insert {
        collection: super::ledger::LEDGER_COLLECTION.into(),
        record: InsertRecord {
            id: format!("route-refund-{}", row.id),
            fields,
        },
    }))
}

pub(super) fn refund_start_failure(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    reservation_id: &str,
) -> Result<bool, WeftonError> {
    let mut pool_key = peek_pool_key(ledger, &request.project_id, Some(reservation_id), request)?;
    for _ in 0..2 {
        let locked_pool = pool_key.clone();
        let outcome = with_pool_lock(ledger, locked_pool.as_deref(), || {
            with_ledger_lock(ledger, &request.project_id, |store| {
                let rows = list_ledger(store, &request.project_id)?;
                validate_reservations(&rows)?;
                let reservation = rows.iter().find(|row| {
                    field_str(row, "kind").as_deref() == Some("reservation")
                        && field_str(row, "id").as_deref() == Some(reservation_id)
                        && field_str(row, "projectId").as_deref()
                            == Some(request.project_id.as_str())
                        && field_str(row, "runtimePluginId").as_deref()
                            == Some(request.runtime_plugin_id.as_str())
                        && field_str(row, "agentId").as_deref() == Some(request.agent_id.as_str())
                        && field_str(row, "messageId").as_deref()
                            == Some(request.message_id.as_str())
                        && field_u32(row, "attempt") == Some(request.attempt)
                });
                let Some(reservation) = reservation else {
                    return Ok(Ok(false));
                };
                let actual_pool = field_str(reservation, "poolKey");
                if actual_pool != locked_pool {
                    return Ok(Err(actual_pool));
                }
                if is_refunded_row(reservation, &rows) {
                    if actual_pool.is_some() {
                        record_pool_refund(ledger, reservation_id)?;
                    }
                    return Ok(Ok(false));
                }
                let epoch = field_u64(reservation, "epoch").unwrap_or(0);
                let fields = refund_fields(request, reservation_id, epoch, millis(request.now))?;
                insert_ledger(store, &request.project_id, fields)?;
                if actual_pool.is_some() {
                    record_pool_refund(ledger, reservation_id)?;
                }
                Ok(Ok(true))
            })
        })?;
        match outcome {
            Ok(done) => return Ok(done),
            Err(retry_pool) => pool_key = retry_pool,
        }
    }
    Ok(false)
}

pub(super) fn refund_by_attempt_key(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
) -> Result<bool, WeftonError> {
    let mut pool_key = peek_pool_key(ledger, &request.project_id, None, request)?;
    for _ in 0..2 {
        let locked_pool = pool_key.clone();
        let outcome = with_pool_lock(ledger, locked_pool.as_deref(), || {
            with_ledger_lock(ledger, &request.project_id, |store| {
                let rows = list_ledger(store, &request.project_id)?;
                validate_reservations(&rows)?;
                let reservation = rows
                    .iter()
                    .find(|row| {
                        field_str(row, "kind").as_deref() == Some("reservation")
                            && field_str(row, "projectId").as_deref()
                                == Some(request.project_id.as_str())
                            && field_str(row, "runtimePluginId").as_deref()
                                == Some(request.runtime_plugin_id.as_str())
                            && field_str(row, "agentId").as_deref()
                                == Some(request.agent_id.as_str())
                            && field_str(row, "messageId").as_deref()
                                == Some(request.message_id.as_str())
                            && field_u32(row, "attempt") == Some(request.attempt)
                    })
                    .cloned();
                let Some(reservation) = reservation else {
                    return Err(WeftonError {
                        code: ErrorCode::IntegrityFailure,
                        message: "Budget reservation for a stale attempt is missing; the attempt was not settled (reason: budget_reservation_missing) / 過期嘗試的預算保留紀錄不存在，嘗試未結清（原因：budget_reservation_missing）".into(),
                        details: BTreeMap::from([
                            ("reason".into(), JsonValue::String("budget_reservation_missing".into())),
                            ("message_zh_tw".into(), JsonValue::String("過期嘗試的預算保留紀錄不存在，嘗試未結清".into())),
                        ]),
                    });
                };
                let reservation_id = field_str(&reservation, "id").ok_or_else(|| WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message: "invalid budget reservation history".into(),
                    details: BTreeMap::new(),
                })?;
                let actual_pool = field_str(&reservation, "poolKey");
                if actual_pool != locked_pool {
                    return Ok(Err(actual_pool));
                }
                if is_refunded_row(&reservation, &rows) {
                    if actual_pool.is_some() {
                        record_pool_refund(ledger, &reservation_id)?;
                    }
                    return Ok(Ok(true));
                }
                let epoch = field_u64(&reservation, "epoch").unwrap_or(0);
                let fields = refund_fields(request, &reservation_id, epoch, millis(request.now))?;
                insert_ledger(store, &request.project_id, fields)?;
                if actual_pool.is_some() {
                    record_pool_refund(ledger, &reservation_id)?;
                }
                Ok(Ok(true))
            })
        })?;
        match outcome {
            Ok(done) => return Ok(done),
            Err(retry_pool) => pool_key = retry_pool,
        }
    }
    Ok(false)
}
