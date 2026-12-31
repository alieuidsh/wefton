use crate::stall_zero::{CONSUMPTION, decode, insert, replace};
use crate::store::{AuditedChange, StorePort};
use wefton_contracts::stall_zero::{PendingConsumptionV1, ResultDisposition, ResultKind};
use wefton_foundation::core_error::WeftonError;

pub fn epoch_ms(at: std::time::SystemTime) -> u64 {
    at.duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

pub fn pending_result(
    project: &str,
    task: &str,
    id: String,
    revision: u64,
    kind: ResultKind,
    at: std::time::SystemTime,
) -> PendingConsumptionV1 {
    PendingConsumptionV1 {
        result_id: id,
        project: project.into(),
        task_id: task.into(),
        kind,
        revision,
        recorded_at: epoch_ms(at),
        leader_role: "leader".into(),
        disposition: None,
        actor: None,
        decided_at: None,
        reason: None,
    }
}

fn pending(result: &PendingConsumptionV1) -> bool {
    matches!(result.disposition, None | Some(ResultDisposition::Deferred))
}

pub fn stage_report(
    store: &dyn StorePort,
    result: &PendingConsumptionV1,
    actor: &str,
) -> Result<Vec<AuditedChange>, WeftonError> {
    let mut changes = Vec::new();
    for row in store.list(CONSUMPTION, &|_| true)? {
        let mut older: PendingConsumptionV1 = decode(&row)?;
        if older.project != result.project
            || older.task_id != result.task_id
            || !pending(&older)
            || (result.kind == ResultKind::PartialReport && older.kind != ResultKind::PartialReport)
        {
            continue;
        }
        older.disposition = Some(ResultDisposition::Superseded);
        older.actor = Some(actor.into());
        older.decided_at = Some(result.recorded_at);
        older.reason = Some(result.result_id.clone());
        changes.push(replace(CONSUMPTION, &row, &older)?);
    }
    changes.push(insert(CONSUMPTION, &result.result_id, result)?);
    Ok(changes)
}

pub struct ResultSettlement<'a> {
    pub project: &'a str,
    pub task: &'a str,
    pub revision: u64,
    pub id: &'a str,
    pub actor: &'a str,
    pub at: std::time::SystemTime,
    pub disposition: ResultDisposition,
}

pub fn stage_disposition(
    store: &dyn StorePort,
    settlement: ResultSettlement<'_>,
) -> Result<Option<AuditedChange>, WeftonError> {
    let Some(row) = store.get(CONSUMPTION, settlement.id)? else {
        return Ok(None);
    };
    let mut result: PendingConsumptionV1 = decode(&row)?;
    if result.project != settlement.project
        || result.task_id != settlement.task
        || result.revision != settlement.revision
        || !pending(&result)
    {
        return Ok(None);
    }
    result.disposition = Some(settlement.disposition);
    result.actor = Some(settlement.actor.into());
    result.decided_at = Some(epoch_ms(settlement.at));
    result.reason = None;
    replace(CONSUMPTION, &row, &result).map(Some)
}
