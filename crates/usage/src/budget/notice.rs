use super::config::json_str;
use super::ledger::{
    active_state, append_audit, field_str, field_u64, insert_ledger, list_ledger, millis, ts_text,
    with_ledger_lock,
};
use super::*;
use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::store::StoredRecord;

pub(super) struct ExhaustionClaim {
    epoch: u64,
    window_key: String,
    notice_id: String,
}

fn notice_state(
    rows: &[StoredRecord],
    runtime: &str,
    epoch: u64,
    window_key: &str,
) -> BTreeMap<String, bool> {
    let mut notices: BTreeMap<String, u8> = BTreeMap::new();
    for row in rows {
        if field_str(row, "runtimePluginId").as_deref() != Some(runtime)
            || field_u64(row, "epoch") != Some(epoch)
            || field_str(row, "windowKey").as_deref() != Some(window_key)
        {
            continue;
        }
        let notice_id = field_str(row, "noticeId").unwrap_or_else(|| "default".into());
        let phase = match field_str(row, "kind").as_deref() {
            Some("notice") => 1,
            Some("notice_failed") => 2,
            Some("notice_final") => 3,
            _ => continue,
        };
        let current = notices.entry(notice_id).or_default();
        *current = (*current).max(phase);
    }
    notices
        .into_iter()
        .map(|(id, phase)| (id, phase != 2))
        .collect()
}

fn is_transient(err: &WeftonError) -> bool {
    err.code != ErrorCode::Unsupported
        && (err.code == ErrorCode::IoError
            || err
                .details
                .get("reason")
                .and_then(json_str)
                .is_some_and(|r| matches!(r, "lock_timeout" | "EBUSY" | "EPERM" | "EACCES")))
}

fn claim_exhausted(
    ledger: &BudgetLedger,
    project_id: &str,
    runtime_plugin_id: &str,
    limits: &BudgetLimits,
    now: SystemTime,
) -> Result<Option<ExhaustionClaim>, WeftonError> {
    let config = match budget_config_for(limits, runtime_plugin_id) {
        Some(c) => c,
        None => return Ok(None),
    };
    let now_ms = millis(now);
    with_ledger_lock(ledger, project_id, |store| {
        let rows = list_ledger(store, project_id)?;
        let state = active_state(&rows, runtime_plugin_id, &config, now_ms);
        let window_key = if config.window_minutes.is_none() {
            format!("epoch:{}", state.epoch)
        } else {
            match state.oldest_ts {
                Some(ts) => ts_text(ts)?,
                None => return Ok(None),
            }
        };
        let notices = notice_state(&rows, runtime_plugin_id, state.epoch, &window_key);
        if notices.values().any(|v| *v) {
            return Ok(None);
        }
        let notice_id = opaque_id_text(&new_id("notice")?).to_string();
        let claim = ExhaustionClaim {
            epoch: state.epoch,
            window_key: window_key.clone(),
            notice_id: notice_id.clone(),
        };
        let fields = BTreeMap::from([
            ("kind".into(), JsonValue::String("notice".into())),
            ("ts".into(), JsonValue::String(ts_text(now_ms)?)),
            (
                "runtimePluginId".into(),
                JsonValue::String(runtime_plugin_id.into()),
            ),
            (
                "epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(state.epoch)),
            ),
            ("windowKey".into(), JsonValue::String(window_key)),
            ("noticeId".into(), JsonValue::String(notice_id)),
        ]);
        insert_ledger(store, project_id, fields)?;
        Ok(Some(claim))
    })
}

fn release_notice(
    ledger: &BudgetLedger,
    project_id: &str,
    runtime: &str,
    claim: &ExhaustionClaim,
    now: SystemTime,
) -> Result<bool, WeftonError> {
    with_ledger_lock(ledger, project_id, |store| {
        let rows = list_ledger(store, project_id)?;
        let active = rows.iter().any(|row| {
            field_str(row, "kind") == Some("notice".into())
                && field_str(row, "noticeId").as_deref() == Some(claim.notice_id.as_str())
                && field_str(row, "runtimePluginId").as_deref() == Some(runtime)
                && field_u64(row, "epoch") == Some(claim.epoch)
        });
        if !active {
            return Ok(false);
        }
        let fields = BTreeMap::from([
            ("kind".into(), JsonValue::String("notice_failed".into())),
            ("ts".into(), JsonValue::String(ts_text(millis(now))?)),
            ("runtimePluginId".into(), JsonValue::String(runtime.into())),
            (
                "epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(claim.epoch)),
            ),
            (
                "windowKey".into(),
                JsonValue::String(claim.window_key.clone()),
            ),
            (
                "noticeId".into(),
                JsonValue::String(claim.notice_id.clone()),
            ),
        ]);
        insert_ledger(store, project_id, fields)?;
        Ok(true)
    })
}

fn finalize_notice(
    ledger: &BudgetLedger,
    project_id: &str,
    runtime: &str,
    claim: &ExhaustionClaim,
    now: SystemTime,
) -> Result<(), WeftonError> {
    with_ledger_lock(ledger, project_id, |store| {
        let fields = BTreeMap::from([
            ("kind".into(), JsonValue::String("notice_final".into())),
            ("ts".into(), JsonValue::String(ts_text(millis(now))?)),
            ("runtimePluginId".into(), JsonValue::String(runtime.into())),
            (
                "epoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(claim.epoch)),
            ),
            (
                "windowKey".into(),
                JsonValue::String(claim.window_key.clone()),
            ),
            (
                "noticeId".into(),
                JsonValue::String(claim.notice_id.clone()),
            ),
        ]);
        insert_ledger(store, project_id, fields)?;
        Ok(())
    })
}

pub(super) fn announce_budget_exhausted(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::ExhaustionRequest,
    limits: &crate::budget::BudgetLimits,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let claim = match claim_exhausted(
        ledger,
        &request.project_id,
        &request.runtime_plugin_id,
        limits,
        request.now,
    )? {
        Some(c) => c,
        None => return Ok(false),
    };
    let usage = match budget_usage(
        ledger,
        &request.project_id,
        &request.runtime_plugin_id,
        limits,
        request.now,
    ) {
        Ok(usage) => usage,
        Err(err) => {
            release_notice(
                ledger,
                &request.project_id,
                &request.runtime_plugin_id,
                &claim,
                request.now,
            )?;
            if is_transient(&err) {
                return Ok(false);
            }
            return Err(err);
        }
    };
    let used = request.used.unwrap_or(usage.used);
    let max = request.max.or(usage.max);
    let data = JsonValue::Object(BTreeMap::from([
        (
            "projectId".into(),
            JsonValue::String(request.project_id.clone()),
        ),
        (
            "runtimePluginId".into(),
            JsonValue::String(request.runtime_plugin_id.clone()),
        ),
        ("used".into(), JsonValue::Number(JsonNumber::Unsigned(used))),
        (
            "max".into(),
            max.map(JsonNumber::Unsigned)
                .map(JsonValue::Number)
                .unwrap_or(JsonValue::Null),
        ),
        (
            "scope".into(),
            JsonValue::String(
                match request.scope {
                    BudgetScope::Runtime => "runtime",
                    BudgetScope::Agent => "agent",
                }
                .into(),
            ),
        ),
        (
            "agentId".into(),
            JsonValue::String(request.agent_id.clone()),
        ),
        (
            "messageId".into(),
            JsonValue::String(request.message_id.clone()),
        ),
    ]));
    let actor = if request.actor.is_empty() {
        format!("agent:{}", request.agent_id)
    } else {
        request.actor.clone()
    };
    let window_label = usage
        .window_ends
        .map(|t| millis(t).to_string())
        .unwrap_or_else(|| format!("epoch-{}", claim.epoch));
    let key = format!(
        "budget-exhausted:{}:{}",
        request.runtime_plugin_id, window_label
    );
    let mut body = BTreeMap::new();
    body.insert(
        "text".into(),
        JsonValue::String(format!(
            "Runtime {} call budget exhausted ({}/{})",
            request.runtime_plugin_id,
            used,
            max.unwrap_or(0)
        )),
    );
    body.insert(
        "reason".into(),
        JsonValue::String("budget_exhausted".into()),
    );
    let leader_to = match ledger._agents.current_leader(&request.project_id) {
        Ok(leader) => leader.unwrap_or_else(|| "leader".into()),
        Err(_) => {
            let _ = release_notice(
                ledger,
                &request.project_id,
                &request.runtime_plugin_id,
                &claim,
                request.now,
            );
            return Ok(false);
        }
    };
    let input = EnvelopeInput {
        project_id: request.project_id.clone(),
        from: actor.clone(),
        to: leader_to,
        message_type: MessageType::Blocker,
        body,
        idempotency_key: key,
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    };
    let send_error = match ledger._messages.send(&input) {
        Ok(_) => None,
        Err(err) if is_transient(&err) => {
            release_notice(
                ledger,
                &request.project_id,
                &request.runtime_plugin_id,
                &claim,
                request.now,
            )?;
            return Ok(false);
        }
        Err(err) => Some(err),
    };
    match append_audit(
        ledger,
        &actor,
        "budget.exhausted",
        &request.project_id,
        data,
    ) {
        Ok(()) => {}
        Err(err) if is_transient(&err) => {
            let _ = release_notice(
                ledger,
                &request.project_id,
                &request.runtime_plugin_id,
                &claim,
                request.now,
            );
            return Ok(false);
        }
        Err(err) if !is_transient(&err) => {
            let _ = finalize_notice(
                ledger,
                &request.project_id,
                &request.runtime_plugin_id,
                &claim,
                request.now,
            );
            let fail = JsonValue::Object(BTreeMap::from([
                (
                    "projectId".into(),
                    JsonValue::String(request.project_id.clone()),
                ),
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
                    "reason".into(),
                    JsonValue::String(wefton_foundation::core_error::error_code_text(err.code)),
                ),
            ]));
            let _ = append_audit(
                ledger,
                &actor,
                "budget.notice_failed",
                &request.project_id,
                fail,
            );
            return Ok(false);
        }
        Err(_) => return Ok(false),
    }
    match send_error {
        None => Ok(true),
        Some(err) => {
            let _ = finalize_notice(
                ledger,
                &request.project_id,
                &request.runtime_plugin_id,
                &claim,
                request.now,
            );
            let fail = JsonValue::Object(BTreeMap::from([
                (
                    "projectId".into(),
                    JsonValue::String(request.project_id.clone()),
                ),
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
                    "reason".into(),
                    JsonValue::String(wefton_foundation::core_error::error_code_text(err.code)),
                ),
            ]));
            let _ = append_audit(
                ledger,
                &actor,
                "budget.notice_failed",
                &request.project_id,
                fail,
            );
            Ok(false)
        }
    }
}
