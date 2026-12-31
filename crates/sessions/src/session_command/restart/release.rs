//! Prepare a single release transaction. The caller rechecks native liveness
//! while holding the lifecycle and project locks immediately before commit.
use super::*;
use wefton_contracts::stall_zero::{DispatchPhase, EndClass, TurnEndEvidenceV1};
use wefton_execution_ports::clock::ClockPort;
use wefton_state_ports::{
    stall_zero::DispatchLedger,
    store::{AuditedChange, StorePort},
};

pub struct Release {
    pub changes: Vec<AuditedChange>,
    pub never_started: bool,
}

pub fn prepare_release(
    lock: &ProjectLock,
    store: &dyn StorePort,
    clock: &dyn ClockPort,
    work: &WorkIdentity,
    hold: &StoredRecord,
) -> Result<Release, WeftonError> {
    let stale = || refusal("recovery_owner_stale");
    let missing = || refusal("recovery_evidence_missing");
    let [id] = work.request_message_ids.as_slice() else {
        return Err(missing());
    };
    let mut changes = crate::sessions::recovery_identity::retire_held(store, work, hold)?;
    let mut message = store.get("messages", id)?.ok_or_else(missing)?;
    if field(&message, "project_id") != Some(&work.project_id)
        || field(&message, "to") != Some(&work.agent_id)
    {
        return Err(stale());
    }
    let journal = store.get(JOURNAL, &format!("dispatch:{}", work.attempt_id))?;
    let mut never_started = false;
    let intent = if let Some(mut row) = journal {
        if field(&row, "attempt_id") != Some(&work.attempt_id)
            || field(&row, "message_id") != Some(id)
            || field(&row, "run_id") != Some(&work.run_id)
            || pass::unsigned(&row, "owner_epoch") != Some(work.owner_epoch)
        {
            return Err(stale());
        }
        row.fields.insert("settled".into(), V::Bool(true));
        changes.push(AuditedChange::Replace {
            collection: JOURNAL.into(),
            record: row.clone(),
        });
        Some(row)
    } else if let Some(old) = &work.predecessor_attempt_id {
        let mut decision = store
            .get("recovery-decisions", &format!("restart:{old}"))?
            .ok_or_else(missing)?;
        if field(&decision, "newAttempt") != Some(&work.attempt_id)
            || field(&decision, "work") != Some(id)
            || pass::unsigned(&decision, "epoch") != Some(work.owner_epoch)
            || field(&decision, "oldAttempt") != Some(old)
        {
            return Err(stale());
        }
        let Some(V::Object(fields)) = decision.fields.remove("intent") else {
            return Err(missing());
        };
        decision.fields = fields;
        if field(&decision, "message_id") != Some(id)
            || field(&decision, "attempt_id") != Some(old)
            || field(&decision, "run_id") != Some(&work.run_id)
            || field(&decision, "send_state") != Some("intent")
        {
            return Err(stale());
        }
        // Reservation requeues with one version increment. Routing before
        // spawn changes that version, even if the message is put back.
        never_started = field(&message, "delivery_state") == Some("QUEUED")
            && pass::unsigned(&decision, "message_version").and_then(|v| v.checked_add(1))
                == Some(message.version);
        Some(decision)
    } else {
        None
    };
    if let Some(row) = intent {
        if let Some(clock_fields) = row.fields.get("clock") {
            let launch = turn_context::clock_read(clock_fields)
                .map_err(|_| refusal("recovery_tree_unconfirmed"))?;
            if launch.boot_identity != clock.boot_identity()? {
                return Err(refusal("recovery_identity_foreign"));
            }
        } else if never_started {
            return Err(refusal("recovery_tree_unconfirmed"));
        }
        if let Some(dispatch_id) = field(&row, "dispatch_id") {
            let ledger = DispatchLedger::new(store, &work.project_id);
            let snapshot = ledger
                .read_liveness_snapshot(dispatch_id)?
                .ok_or_else(missing)?;
            let d = &snapshot.dispatch;
            let generation = pass::unsigned(&row, "generation")
                .and_then(|v| {
                    v.checked_add(u64::from(
                        field(&row, "attempt_id") != Some(&work.attempt_id),
                    ))
                })
                .ok_or_else(stale)?;
            if d.message_id.as_ref() != Some(id)
                || d.run_id.as_ref() != Some(&work.run_id)
                || d.generation != generation
            {
                return Err(stale());
            }
            never_started &= d.phase == DispatchPhase::Claimed;
            if d.phase != DispatchPhase::Ended {
                let now = super::super::stall_dispatch::epoch_ms(clock.now());
                // The transport was interrupted. The human outcome is not
                // a provider reply and must not manufacture a reply receipt.
                let evidence = TurnEndEvidenceV1 {
                    agent: Some(work.agent_id.clone()),
                    turn_id: work.turn_id.clone(),
                    ended_at: now,
                    observed_at: now,
                    class: EndClass::Failed,
                    reason: "recovery_released".into(),
                    need: None,
                    cleanup: None,
                    reply_ref: None,
                    result_ref: None,
                    turn_outcome: None,
                };
                changes.extend(ledger.prepare_end(dispatch_id, generation, evidence)?);
            }
        }
    }
    if let Some(old) = &work.predecessor_attempt_id {
        let predecessor = store
            .get("recovery_dispatch_claims", old)?
            .as_ref()
            .and_then(crate::sessions::recovery_identity::decode_claim)
            .ok_or_else(missing)?;
        if predecessor.attempt_id != *old
            || predecessor.run_id != work.run_id
            || predecessor.scope != work.scope
            || predecessor.agent_id != work.agent_id
            || predecessor.request_message_ids != work.request_message_ids
            || predecessor.owner_epoch.checked_add(1) != Some(work.owner_epoch)
        {
            return Err(stale());
        }
        changes.extend(wefton_usage::budget::prepare_attempt_resolution(
            lock,
            store,
            &predecessor,
            true,
        )?);
    }
    changes.extend(wefton_usage::budget::prepare_attempt_resolution(
        lock,
        store,
        work,
        never_started,
    )?);
    let outcome = field(hold, "outcome").ok_or_else(missing)?;
    message.fields.extend([
        (
            "delivery_state".into(),
            text(match outcome {
                "settled" => "ACKNOWLEDGED",
                "abandoned" => "WITHDRAWN",
                _ => return Err(missing()),
            }),
        ),
        ("outcome".into(), text(outcome)),
        (
            "releaseId".into(),
            hold.fields.get("releaseId").ok_or_else(missing)?.clone(),
        ),
    ]);
    wefton_messages::request::commit_request(
        store,
        lock,
        &message,
        if outcome == "settled" {
            wefton_contracts::request::Event::Answered
        } else {
            wefton_contracts::request::Event::Unwanted
        },
        super::super::stall_dispatch::epoch_ms(clock.now()),
        &mut changes,
    )?;
    changes.push(AuditedChange::Replace {
        collection: "messages".into(),
        record: message,
    });
    Ok(Release {
        changes,
        never_started,
    })
}
