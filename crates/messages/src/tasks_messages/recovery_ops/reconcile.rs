use super::*;

#[allow(clippy::too_many_arguments)]
fn reconcile_item(
    work: &str,
    lifecycle: &str,
    reason: &str,
    disposition: Option<wefton_contracts::platform_recovery_records::RecoveryDisposition>,
    effect: wefton_contracts::platform_recovery_records::EffectEvidence,
    checkpoint: Option<String>,
    attempt: Option<String>,
    idempotency: Option<String>,
    human: Option<String>,
) -> wefton_contracts::platform_recovery_records::RecoveryItem {
    use wefton_contracts::platform_recovery_records::RecoveryItem;
    RecoveryItem {
        work_identity_ref: work.to_string(),
        disposition,
        lifecycle_state_ref: lifecycle.to_string(),
        reason_code: reason.to_string(),
        checkpoint_ref: checkpoint,
        attempt_ref: attempt,
        effect_evidence: effect,
        idempotency_evidence_ref: idempotency,
        safe_retry_after: None,
        human_action_key: human,
    }
}

pub(super) fn held_item(
    work: &str,
    lifecycle: &str,
    reason: &str,
    effect: wefton_contracts::platform_recovery_records::EffectEvidence,
    attempt: Option<String>,
) -> wefton_contracts::platform_recovery_records::RecoveryItem {
    reconcile_item(
        work,
        lifecycle,
        reason,
        None,
        effect,
        None,
        attempt,
        None,
        Some("recovery.human.reconcile".to_string()),
    )
}

fn scope_owner_epoch(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    run: &str,
) -> Result<Option<u64>, WeftonError> {
    let key = format!("{project}/{agent}/{run}");
    let Some(record) = store.get("recovery_work_scope", &key)? else {
        return Ok(None);
    };
    u64_of(record.fields.get("ownerEpoch")).map_or_else(
        || {
            Err(recovery_error(
                ErrorCode::IntegrityFailure,
                "recovery scope record is invalid",
                "復原範圍記錄無效",
                "recovery_scope_record_invalid",
                &[("scope", JsonValue::String(key))],
            ))
        },
        |epoch| Ok(Some(epoch)),
    )
}

fn record_stale_epoch(
    settlement: &RecoverySettlement,
    project: &str,
    agent: &str,
    run: &str,
    scope_epoch: u64,
    stop_intent_revision: u64,
    work: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::audit::sanitize_audit_event;
    let scope = format!("{project}/{agent}/{run}");
    let event_id = format!("recovery.stale_epoch:{scope}:{scope_epoch}:{stop_intent_revision}");
    let key = format!(
        "audit.obligation/{}",
        event_id
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let store = settlement._state.project_store(project)?;
    let reject_id = format!("stale-epoch:{scope}:{scope_epoch}:{stop_intent_revision}");
    let fields = std::collections::BTreeMap::from([
        ("scope".to_string(), JsonValue::String(scope.clone())),
        (
            "ownerEpoch".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                scope_epoch,
            )),
        ),
        (
            "stopIntentRevision".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                stop_intent_revision,
            )),
        ),
        ("work".to_string(), JsonValue::String(work.to_string())),
        (
            "step".to_string(),
            JsonValue::String("reconcile".to_string()),
        ),
    ]);
    let data = JsonValue::Object(std::collections::BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        ("scope".into(), JsonValue::String(scope)),
        (
            "ownerEpoch".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                scope_epoch,
            )),
        ),
        ("work".into(), JsonValue::String(work.to_string())),
        ("step".into(), JsonValue::String("reconcile".to_string())),
    ]));
    let event = sanitize_audit_event(
        "recovery:reconcile",
        "recovery.stale_epoch",
        &JsonValue::String(format!("project:{project}")),
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    match store.commit_audited_at_head(
        &[AuditedChange::Insert {
            collection: "recovery-settlement-rejects".into(),
            record: InsertRecord {
                id: reject_id,
                fields,
            },
        }],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    ) {
        // The reject row and its audit share one deterministic identity, so a
        // replayed restart conflicts on the same keys: one rejection, ever.
        // Any other failure fails closed so a lost rejection never passes.
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

/// Checks one (project, agent, run) identity against the authoritative owner
/// fence: a scope row newer than this caller records one deduplicated
/// `stale_epoch` rejection and marks this owner stopped. A fence read error
/// breaks the fence closed (held), never open.
#[allow(clippy::too_many_arguments)]
fn check_owner_fence(
    settlement: &RecoverySettlement,
    project: &str,
    agent: &str,
    run_id: &str,
    owner_epoch: u64,
    stop_intent_revision: u64,
    work: &str,
    stale_scope: &mut Option<(String, String, String)>,
    fence_broken: &mut bool,
) -> Result<(), WeftonError> {
    let store = settlement._state.project_store(project)?;
    match scope_owner_epoch(store, project, agent, run_id) {
        Ok(Some(scope_epoch)) if scope_epoch > owner_epoch => {
            record_stale_epoch(
                settlement,
                project,
                agent,
                run_id,
                scope_epoch,
                stop_intent_revision,
                work,
            )?;
            *stale_scope = Some((project.to_string(), agent.to_string(), run_id.to_string()));
        }
        Ok(_) => {}
        Err(_) => {
            *fence_broken = true;
        }
    }
    Ok(())
}

fn stage_claim_run(
    store: &dyn StorePort,
    reply: &ReplySettlement,
) -> Result<Option<String>, WeftonError> {
    let claims = store.list("recovery_dispatch_claims", &|row| {
        matches!(row.fields.get("projectId"), Some(JsonValue::String(id)) if id == &reply.project_id)
            && matches!(row.fields.get("agentId"), Some(JsonValue::String(id)) if id == &reply.agent_id)
            && matches!(row.fields.get("requestMessageIds"), Some(JsonValue::Array(ids))
                if ids.iter().any(|id| matches!(id, JsonValue::String(id) if id == &reply.message_id)))
    })?;
    let mut run = None;
    for claim in claims {
        let claimed_run = text_of(claim.fields.get("runId")).filter(|id| !id.trim().is_empty());
        if claimed_run.is_none() || (run.is_some() && run != claimed_run) {
            return Err(missing_stage());
        }
        run = claimed_run;
    }
    Ok(run)
}

/// Reconciles each work id after a runner crash or restart, converging to
/// exactly one visible result per message under the existing owner fence:
/// the caller's `owner_epoch` loses to a newer scope epoch (one deduplicated
/// `stale_epoch` audit names the work and the step), a staged reply is
/// committed once, only unaddressed work is requeued, and an uncertain effect
/// without remote idempotency evidence stays held. Same-owner version
/// contention retries from a fresh snapshot inside each effect commit.
/// Owner-to-owner handoff across a crashed runner stays out of scope: a
/// different owner that never claimed the scope is not migrated here.
pub fn reconcile_work(
    settlement: &RecoverySettlement,
    work_ids: &[String],
    owner_epoch: u64,
    stop_intent_revision: u64,
) -> Result<
    Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::platform_recovery_records::{EffectEvidence, RecoveryDisposition};
    let mut items = Vec::with_capacity(work_ids.len());
    'work: for work in work_ids {
        if work.trim().is_empty() {
            return Err(recovery_error(
                ErrorCode::InvalidInput,
                "work id is required",
                "需要工作編號",
                "work_id_required",
                &[],
            ));
        }
        // Journal rows live in project scope, so every visible project is
        // bound in turn and the matches are merged.
        let mut intents = Vec::new();
        let mut staged = Vec::new();
        let damaged = || {
            held_item(
                work,
                &format!("work:{work}"),
                "recovery_evidence_missing",
                EffectEvidence::Unknown,
                None,
            )
        };
        for journal in settlement.bound_journals()? {
            for row in recovery_journal::work_rows(&journal, work)? {
                let decoded = match text_of(row.fields.get("kind")).as_deref() {
                    Some("dispatch_intent") => {
                        recovery_journal::decode_dispatch(&row).map(|intent| intents.push(intent))
                    }
                    _ => recovery_journal::decode_staged(&row).map(|reply| staged.push(reply)),
                };
                if decoded.is_err() {
                    items.push(damaged());
                    continue 'work;
                }
            }
        }
        let pending: Vec<_> = staged.iter().filter(|row| !row.finalized).collect();
        if pending.iter().any(|row| reply_settlement_of(row).is_err()) {
            items.push(damaged());
            continue;
        }
        let work_rows = task_messages(settlement, work)?;
        let attempt = intents.first().map(|intent| intent.attempt_id.clone());
        let intent_effect = intents.first().map(|intent| intent.effect.clone());

        // The owner fence: a scope row newer than this caller means an
        // authorized successor already owns the run, so this owner stops
        // entirely instead of partially committing. Every effect is checked
        // before any mutation. Journal rows carry the run identity and
        // production stages get it from the message's claim.
        let mut stale_scope: Option<(String, String, String)> = None;
        let mut fence_broken = false;
        for row in pending.iter() {
            let project = row.reply.project_id.clone();
            let Some(agent) = agent_id_of(&row.reply.from) else {
                continue;
            };
            check_owner_fence(
                settlement,
                &project,
                &agent,
                &row.run_id,
                owner_epoch,
                stop_intent_revision,
                work,
                &mut stale_scope,
                &mut fence_broken,
            )?;
        }
        // Resolve the messages this work touches before mutating anything, so
        // the production stages below are fence-checked first: an old owner
        // never settles a production-stage reply after a newer scope epoch
        // was recorded, even when no pending journal row exists for it.
        let mut known: Vec<(String, StoredRecord)> = work_rows.clone();
        for row in staged.iter() {
            if known
                .iter()
                .any(|(_, known)| known.id == row.reply.message_id)
            {
                continue;
            }
            for (project, found) in task_messages(settlement, &row.reply.message_id)? {
                if found.id == row.reply.message_id {
                    known.push((project, found));
                    break;
                }
            }
        }
        let mut production_stages = Vec::new();
        for (project, row) in known.iter() {
            let store = settlement._state.project_store(project)?;
            for stage in unsettled_stage_for(store, &row.id)? {
                let Ok(reply) = reply_settlement_from_stage(&stage) else {
                    items.push(damaged());
                    continue 'work;
                };
                if reply.project_id != *project {
                    fence_broken = true;
                    continue;
                }
                match stage_claim_run(store, &reply) {
                    Ok(Some(run)) => check_owner_fence(
                        settlement,
                        project,
                        &reply.agent_id,
                        &run,
                        owner_epoch,
                        stop_intent_revision,
                        work,
                        &mut stale_scope,
                        &mut fence_broken,
                    )?,
                    Ok(None) => {}
                    Err(_) => fence_broken = true,
                }
                production_stages.push(reply);
            }
        }
        if fence_broken {
            items.push(held_item(
                work,
                &format!("work:{work}"),
                "held:fence_unreadable",
                intent_effect.clone().unwrap_or(EffectEvidence::Unknown),
                attempt.clone(),
            ));
            continue;
        }
        if let Some((project, agent, run)) = stale_scope {
            items.push(reconcile_item(
                work,
                &format!("scope:{project}/{agent}/{run}"),
                "stale_epoch",
                None,
                intent_effect.clone().unwrap_or(EffectEvidence::Unknown),
                None,
                attempt.clone(),
                None,
                Some("recovery.human.retry".to_string()),
            ));
            continue;
        }
        let mut committed: Vec<String> = Vec::new();
        for row in pending.iter() {
            match commit_staged_reply(settlement, row)? {
                DoorOutcome::Settled(_) => committed.push(row.reply.message_id.clone()),
                // Settled by another path: the receipt check below sees it.
                DoorOutcome::AlreadySettled => {}
            }
        }
        for reply in production_stages {
            match settle_production_stage(settlement, &reply)? {
                DoorOutcome::Settled(_) => committed.push(reply.message_id),
                // Settled by another path: the receipt check below sees it.
                DoorOutcome::AlreadySettled => {}
            }
        }
        let mut receipted = false;
        for (project, row) in known.iter() {
            let store = settlement._state.project_store(project)?;
            if settled_receipt_for(store, &row.id)? {
                receipted = true;
            }
        }
        if !committed.is_empty() || receipted {
            committed.sort();
            committed.dedup();
            let first = committed.first().cloned().unwrap_or_else(|| work.clone());
            let checkpoint = if receipted && committed.is_empty() {
                known.first().map(|(_, row)| format!("messages:{}", row.id))
            } else {
                Some(format!("settled-replies:reply-for:{first}"))
            };
            items.push(reconcile_item(
                work,
                &format!("message:{first}"),
                "finalization:staged",
                Some(RecoveryDisposition::Resumed),
                EffectEvidence::Settled,
                checkpoint,
                attempt.clone(),
                None,
                None,
            ));
            continue;
        }
        if staged.iter().any(|row| row.finalized) {
            items.push(held_item(
                work,
                &format!("work:{work}"),
                "held:missing_receipt",
                intent_effect.clone().unwrap_or(EffectEvidence::Unknown),
                attempt.clone(),
            ));
            continue;
        }
        // No staged reply and no receipt: decide from the message row.
        let Some((_, primary)) = known.first().cloned() else {
            items.push(held_item(
                work,
                &format!("work:{work}"),
                "unknown_work",
                EffectEvidence::Unknown,
                attempt.clone(),
            ));
            continue;
        };
        let record = crate::msg_send::message_from_record(&primary)?;
        let lifecycle = format!("message:{}", primary.id);
        // A local idempotency key is not proof the remote endpoint exercised
        // idempotency: spec-work-recovery I12 replays an accepted effect only
        // with a cited exercised remote idempotency contract, and no such
        // evidence is recorded on this path. Fail closed, so an accepted
        // effect stays held; the key is still cited on requeued items but is
        // never substituted for proof.
        let exercised = false;
        let idempotency = exercised.then(|| record.envelope.idempotency_key.clone());
        match record.delivery_state {
            wefton_contracts::proto_vocab::DeliveryState::Queued => {
                items.push(reconcile_item(
                    work,
                    &lifecycle,
                    "queued",
                    Some(RecoveryDisposition::Resumed),
                    EffectEvidence::NotSent,
                    Some(format!("messages:{}", primary.id)),
                    attempt.clone(),
                    None,
                    None,
                ));
            }
            wefton_contracts::proto_vocab::DeliveryState::Acknowledged => {
                items.push(reconcile_item(
                    work,
                    &lifecycle,
                    "settled",
                    Some(RecoveryDisposition::Resumed),
                    EffectEvidence::Settled,
                    Some(format!("messages:{}", primary.id)),
                    attempt.clone(),
                    None,
                    None,
                ));
            }
            wefton_contracts::proto_vocab::DeliveryState::Expired
            | wefton_contracts::proto_vocab::DeliveryState::Withdrawn => {
                items.push(reconcile_item(
                    work,
                    &lifecycle,
                    "terminal",
                    Some(RecoveryDisposition::Resumed),
                    EffectEvidence::Settled,
                    Some(format!("messages:{}", primary.id)),
                    attempt.clone(),
                    None,
                    None,
                ));
            }
            state @ (wefton_contracts::proto_vocab::DeliveryState::Routed
            | wefton_contracts::proto_vocab::DeliveryState::Failed
            | wefton_contracts::proto_vocab::DeliveryState::Injected) => {
                let effect = intent_effect.clone().unwrap_or_else(|| {
                    if state == wefton_contracts::proto_vocab::DeliveryState::Injected {
                        EffectEvidence::Unknown
                    } else {
                        EffectEvidence::NotSent
                    }
                });
                if replay_permitted(effect.clone(), exercised) {
                    let run = intents
                        .first()
                        .map(|intent| intent.run_id.clone())
                        .unwrap_or_else(|| work.clone());
                    requeue_unaddressed(settlement, &primary.id, &run, "recovery:reconcile")?;
                    items.push(reconcile_item(
                        work,
                        &lifecycle,
                        "requeued",
                        Some(RecoveryDisposition::Restarted),
                        effect,
                        Some(format!("messages:{}", primary.id)),
                        attempt.clone(),
                        idempotency,
                        None,
                    ));
                } else {
                    items.push(held_item(
                        work,
                        &lifecycle,
                        "held:uncertain_effect",
                        effect,
                        attempt.clone(),
                    ));
                }
            }
        }
    }
    Ok(items)
}
