use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditedChange, StorePort};

use crate::review::fix_loop::{
    LoopEffects, LoopEvent, LoopStatus, bool_field, json_string, next_round_field, object_field,
    status_field, string_field, u32_field,
};
use crate::review::rework_round::{Failure, ReworkRound};
use wefton_review_rules::review_directives::Verdict;

const LOOP_COLLECTION: &str = "review_fix_loops";
const TASKS_COLLECTION: &str = "tasks";
const MESSAGES_COLLECTION: &str = "messages";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueKind {
    Repair,
    Verdict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueDeadline {
    pub task: String,
    pub kind: DueKind,
    pub due_at_ms: u64,
    pub round: u32,
}

#[allow(clippy::too_many_arguments)]
pub fn sync_after_record(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    messages: &Arc<dyn wefton_feature_ports::messages::MessageService>,
    clock: &Arc<dyn wefton_execution_ports::clock::ClockPort>,
    project: &str,
    task_id: &str,
    actor: &str,
    reviewer_agent_id: &str,
    verdict: Verdict,
    request_message_id: Option<&str>,
    models: &Arc<dyn wefton_feature_ports::models::ModelService>,
    _test_hooks: &super::loop_sync_hooks::LoopSyncTestHooks,
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    let task = store.get(TASKS_COLLECTION, task_id)?.ok_or_else(|| {
        sized_error(
            ErrorCode::NotFound,
            format!("review task {task_id} was not found for its fix loop"),
        )
    })?;
    let rework_round = u32_field(&task.fields, "reworkRound");
    let limited = task.fields.get("reworkLimitReached") == Some(&JsonValue::Bool(true));
    let max_rounds = effective_max_rounds(state.as_ref(), project, &task)?;
    let request_id = request_message_id
        .map(str::to_owned)
        .or_else(|| string_field(&task.fields, "reviewRequestMessageId"));
    let review_id = request_id
        .as_deref()
        .map(|id| stable_id("review", id))
        .unwrap_or_default();
    let reviewed_round = match (&verdict, limited) {
        (Verdict::Fail, false) => rework_round.saturating_sub(1),
        _ => rework_round,
    };

    ensure_loop(store, task_id, max_rounds)?;
    let mut record = loop_record(store, task_id)?;
    // A task that passed is assigned again only for a changed commit, so a new
    // failing review starts a new cycle with its own rounds and deadlines.
    if verdict == Verdict::Fail
        && will_reopen(
            store,
            task_id,
            Failure::Review {
                review_id: &review_id,
            },
        )?
    {
        reopen_loop(store, task_id, reviewed_round)?;
        record = loop_record(store, task_id)?;
    }
    // The rework request was keyed with the id of the verdict that caused
    // it, so the same verdict finds its dispatch whatever the counters say.
    let dispatch_id = if verdict == Verdict::Fail && !limited {
        let decided = ReworkRound::at_stored(
            rework_round,
            u32_field(&record.fields, "base_round"),
            max_rounds,
        )
        .with_cause(&review_id);
        let id = stable_id("msg", &decided.request_key(task_id));
        store.get(MESSAGES_COLLECTION, &id)?.is_some().then_some(id)
    } else {
        None
    };
    if status_field(&record.fields)? != LoopStatus::Open {
        if u32_field(&record.fields, "limit") != max_rounds {
            set_limit(store, task_id, max_rounds)?;
        }
        return Ok(());
    }

    let duplicate = is_duplicate(&record, reviewed_round, &review_id);
    let fresh = is_fresh(&record);
    let stored_round = next_round_field(&record.fields);
    let stored_charged = u32_field(&record.fields, "charged");
    let expected = if duplicate {
        rework_round
    } else {
        reviewed_round
    };
    // `charged` counts dispatches in this cycle, while `next_round` and the
    // task rounds are global. A reopened loop must not diverge just because
    // the task kept climbing.
    let base_round = u32_field(&record.fields, "base_round");
    let expected_charged = ReworkRound::at_stored(expected, base_round, max_rounds).cycle();
    if !fresh && (stored_round != Some(expected) || stored_charged != expected_charged) {
        diverge(
            store,
            project,
            actor,
            task_id,
            &record,
            stored_round,
            stored_charged,
            expected,
            rework_round,
            max_rounds,
        )?;
    } else if u32_field(&record.fields, "limit") != max_rounds {
        set_limit(store, task_id, max_rounds)?;
    }

    let mut takeover: Option<crate::review::fix_loop::TakeoverPair> = None;
    let mut capacity_unavailable = false;

    // Every round question goes through the one round, counted within the
    // cycle. The swap-gap arm below closes the loop when the swap round
    // found no fresh worker; send_rework already sent the owner's notice
    // with this key, so the send here dedups.
    let round = ReworkRound::at_stored(rework_round, base_round, max_rounds);
    if !duplicate
        && verdict == Verdict::Fail
        && round.is_swap_round()
        && round.swap_gap_escalates()
        && dispatch_id.is_none()
        && task.fields.get("reworkWorkerSwapUnavailable") == Some(&JsonValue::Bool(true))
    {
        capacity_unavailable = true;
    }

    if !duplicate && verdict == Verdict::Fail && round.selects_takeover() {
        let settings = crate::review_assign::lifecycle::policy(state.as_ref(), project)?;
        let review_policy =
            crate::review_assign::lifecycle::PolicyReview::new(models.as_ref(), &settings)?;
        match select_takeover(&review_policy, store, project, &task, reviewer_agent_id)? {
            Some(pair) => {
                store_takeover(store, task_id, &pair)?;
                takeover = Some(pair);
            }
            None => capacity_unavailable = true,
        }
    }

    if !duplicate {
        let effects = crate::review::fix_loop::advance(
            &LoopEvent::ReviewVerdict {
                loop_id: task_id.to_string(),
                round: reviewed_round,
                review_id: review_id.clone(),
                verdict: verdict.clone(),
            },
            store,
        )?;
        if let Some(notice) = effects.owner_notice {
            if limited && leader_has_limit_notice(store, task_id, &task, &review_id, max_rounds)? {
                // The route already told the leader about this limited FAIL;
                // the loop closes silently instead of telling them twice.
                clear_pending_notice(store, task_id)?;
            } else {
                deliver_owner(
                    store,
                    messages.as_ref(),
                    project,
                    task_id,
                    reviewer_agent_id,
                    &notice,
                    reviewed_round,
                )?;
            }
        }
        #[cfg(feature = "test-runtime")]
        if _test_hooks
            .failures
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |left| left.checked_sub(1),
            )
            .is_ok()
        {
            return Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "loop sync failpoint after the recorded verdict / 已記錄結果後的循環同步測試故障點"
                    .to_string(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("loop_sync_failpoint".to_string()),
                )]),
            });
        }
        if let Some(dispatch) = dispatch_id.as_deref() {
            let after = crate::review::fix_loop::advance(
                &LoopEvent::DispatchCreated {
                    loop_id: task_id.to_string(),
                    round: rework_round,
                    dispatch_id: dispatch.to_string(),
                },
                store,
            )?;
            let sent = bool_field(&loop_record(store, task_id)?.fields, "stronger_pair_sent");
            if takeover.is_some() && !sent {
                let used = after.charged;
                let limit = after.limit;
                deliver_stronger(
                    store,
                    messages.as_ref(),
                    project,
                    task_id,
                    reviewer_agent_id,
                    rework_round,
                    used,
                    limit,
                )?;
                mark_stronger_sent(store, task_id)?;
            }
        }
        if capacity_unavailable {
            let current = status_field(&loop_record(store, task_id)?.fields)?;
            if current == LoopStatus::Open {
                let after = crate::review::fix_loop::advance(
                    &LoopEvent::CapacityUnavailable {
                        loop_id: task_id.to_string(),
                        round: rework_round,
                        evidence_ref: format!("{task_id}:{rework_round}"),
                    },
                    store,
                )?;
                if let Some(notice) = after.owner_notice {
                    deliver_owner(
                        store,
                        messages.as_ref(),
                        project,
                        task_id,
                        reviewer_agent_id,
                        &notice,
                        rework_round,
                    )?;
                }
            }
        }
    }

    persist_deadlines(
        store,
        clock,
        task_id,
        request_id.as_deref(),
        dispatch_id.is_some(),
        rework_round,
        reviewed_round,
    )
}

/// What a version before one commit per verdict left on a loop row when it
/// was stopped between a recorded verdict and its fix loop.
const HALF_RECORDED: &str = "syncPending";

/// A recorded verdict that its fix loop has not taken in.
pub(crate) struct HalfRecorded {
    pub reviewer: String,
    pub verdict: Verdict,
    pub request: String,
    pub review_id: String,
    pub report_revision: Option<u64>,
    /// The seat and owner epoch that held the task at the verdict.
    pub held: Option<(String, u64)>,
}

pub(crate) fn is_half_recorded(store: &dyn StorePort, task_id: &str) -> Result<bool, WeftonError> {
    Ok(store
        .get(LOOP_COLLECTION, task_id)?
        .is_some_and(|row| row.fields.contains_key(HALF_RECORDED)))
}

pub(crate) fn half_recorded_tasks(store: &dyn StorePort) -> Result<Vec<String>, WeftonError> {
    Ok(store
        .list(LOOP_COLLECTION, &|row| {
            row.fields.contains_key(HALF_RECORDED)
        })?
        .into_iter()
        .map(|row| row.id)
        .collect())
}

/// The pending review of a half-recorded loop row, if it still is one.
/// Recovery deferral counts rest on this: a new episode (a new pending
/// review) starts its count over.
pub(crate) fn half_recorded_marker(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store
        .get(LOOP_COLLECTION, task_id)?
        .and_then(|row| row.fields.get(HALF_RECORDED).and_then(json_string)))
}

/// Takes the leftover off the loop row and says which verdict it names. A
/// loop whose task is gone goes away with it.
pub(crate) fn take_half_recorded(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<HalfRecorded>, WeftonError> {
    let Some(mut row) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok(None);
    };
    let Some(pending) = row.fields.remove(HALF_RECORDED) else {
        return Ok(None);
    };
    if store.get(TASKS_COLLECTION, task_id)?.is_none() {
        store.delete(LOOP_COLLECTION, task_id, Some(row.version))?;
        return Ok(None);
    }
    let held = row
        .fields
        .remove("pendingLeftover")
        .as_ref()
        .and_then(object)
        .and_then(|left| Some((string_field(left, "seat")?, u64_field(left, "ownerEpoch"))));
    for key in ["syncRecoveryAttempts", "syncRecoveryBlocked"] {
        row.fields.remove(key);
    }
    store.commit_batch(&[AuditedChange::Replace {
        collection: LOOP_COLLECTION.to_string(),
        record: row,
    }])?;
    let Some(review_id) = json_string(&pending) else {
        return Ok(None);
    };
    let (Some(record), Some(event)) = (
        store.get(crate::review::ledger::REVIEW_RECORDS_COLLECTION, &review_id)?,
        store.get("quality-events", &review_id)?,
    ) else {
        return Ok(None);
    };
    let (Some(reviewer), Some(request)) = (
        string_field(&record.fields, "reviewer_agent_id"),
        string_field(&event.fields, "request_id"),
    ) else {
        return Ok(None);
    };
    Ok(Some(HalfRecorded {
        reviewer,
        verdict: if string_field(&record.fields, "verdict").as_deref() == Some("PASS") {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        request,
        report_revision: Some(u64_field(&record.fields, "report_revision")),
        review_id,
        held,
    }))
}

/// The old step could stop after the verdict's own entry and before the
/// dispatch was charged: the entry is taken back, so that the step is done
/// as a whole.
pub(crate) fn undo_half_step(
    store: &dyn StorePort,
    task_id: &str,
    review_id: &str,
) -> Result<(), WeftonError> {
    store.update(LOOP_COLLECTION, task_id, None, &mut |row| {
        let mut verdicts = object_field(&row.fields, "verdicts");
        let round = verdicts.iter().find_map(|(round, entry)| {
            let entry = object(entry)?;
            (entry.get("review_id") == Some(&text(review_id)))
                .then(|| round.parse::<u32>().ok())
                .flatten()
        });
        let Some(round) = round.filter(|round| {
            status_field(&row.fields).is_ok_and(|status| status == LoopStatus::Open)
                && !object_field(&row.fields, "dispatches").contains_key(&(round + 1).to_string())
        }) else {
            return Ok(None);
        };
        verdicts.remove(&round.to_string());
        row.fields
            .insert("verdicts".to_string(), JsonValue::Object(verdicts));
        row.fields
            .insert("next_round".to_string(), number(u64::from(round)));
        Ok(Some(row.clone()))
    })?;
    Ok(())
}

pub(crate) fn stable_review_id(request_id: &str) -> String {
    stable_id("review", request_id)
}

pub fn due_loop_deadlines(
    store: &dyn StorePort,
    now: SystemTime,
) -> Result<Vec<DueDeadline>, WeftonError> {
    let now_ms = millis_since_epoch(now)?;
    let mut due = Vec::new();
    for record in store.list(LOOP_COLLECTION, &|_| true)? {
        let Ok(status) = status_field(&record.fields) else {
            continue;
        };
        if status != LoopStatus::Open {
            continue;
        }
        let task_id = string_field(&record.fields, "task_id").unwrap_or_else(|| record.id.clone());
        let Some(task) = store.get(TASKS_COLLECTION, &task_id)? else {
            continue;
        };
        if string_field(&task.fields, "state").as_deref() == Some("IN_PROGRESS") {
            let repair_due = u64_field(&record.fields, "repair_due_ms");
            if repair_due > 0 && now_ms >= repair_due {
                due.push(DueDeadline {
                    task: task_id.clone(),
                    kind: DueKind::Repair,
                    due_at_ms: repair_due,
                    round: u32_field(&record.fields, "repair_round"),
                });
            }
        }
        if string_field(&task.fields, "state").as_deref() == Some("REPORTED")
            && !wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields)
            && let Some(request) = string_field(&task.fields, "reviewRequestMessageId")
            && let Some(message) = store.get(MESSAGES_COLLECTION, &request)?
            && let Some(sent) = message_sent_ms(&message)
        {
            let verdict_due = sent.saturating_add(verdict_window_ms());
            if now_ms >= verdict_due {
                due.push(DueDeadline {
                    task: task_id.clone(),
                    kind: DueKind::Verdict,
                    due_at_ms: verdict_due,
                    round: u32_field(&task.fields, "reworkRound"),
                });
            }
        }
    }
    due.sort_by(|left, right| {
        left.due_at_ms
            .cmp(&right.due_at_ms)
            .then_with(|| left.task.cmp(&right.task))
    });
    Ok(due)
}

pub fn apply_loop_deadline(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
    task_id: &str,
    kind: DueKind,
    round: u32,
    _now: SystemTime,
) -> Result<LoopEffects, WeftonError> {
    let effects = crate::review::fix_loop::advance(
        &LoopEvent::DeadlineExpired {
            loop_id: task_id.to_string(),
            round,
        },
        store,
    )?;
    store.update(LOOP_COLLECTION, task_id, None, &mut |record| {
        record
            .fields
            .insert("verification".to_string(), text("UNVERIFIED"));
        record.fields.insert(
            "deadline_kind".to_string(),
            text(match kind {
                DueKind::Repair => "repair",
                DueKind::Verdict => "verdict",
            }),
        );
        Ok(Some(record.clone()))
    })?;
    if let Some(notice) = &effects.owner_notice {
        let reviewer = notice_reviewer(store, task_id)
            .ok()
            .flatten()
            .unwrap_or_default();
        deliver_owner(store, messages, project, task_id, &reviewer, notice, round)?;
    }
    Ok(effects)
}

#[allow(clippy::too_many_arguments)]
fn diverge(
    store: &dyn StorePort,
    project: &str,
    actor: &str,
    task_id: &str,
    record: &wefton_state_ports::store::StoredRecord,
    stored_round: Option<u32>,
    stored_charged: u32,
    expected: u32,
    rework_round: u32,
    max_rounds: u32,
) -> Result<(), WeftonError> {
    let loop_round = stored_round.unwrap_or(stored_charged);
    let mut fields = record.fields.clone();
    // Resync in cycle rounds for `charged`, global for `next_round`, so a
    // reopened loop stays aligned after a diverge.
    let base_round = u32_field(&record.fields, "base_round");
    fields.insert(
        "charged".to_string(),
        number(u64::from(
            ReworkRound::at_stored(expected, base_round, max_rounds).cycle(),
        )),
    );
    fields.insert("next_round".to_string(), number(u64::from(expected)));
    fields.insert("limit".to_string(), number(u64::from(max_rounds)));
    fields.insert("diverged".to_string(), JsonValue::Bool(true));

    for key in ["verdicts", "dispatches"] {
        if let Some(JsonValue::Object(map)) = fields.get(key).cloned() {
            let kept: BTreeMap<String, JsonValue> = map
                .into_iter()
                .filter(|(round, _)| {
                    round.parse::<u32>().is_ok_and(|round| {
                        if key == "verdicts" {
                            round < expected
                        } else {
                            round <= expected
                        }
                    })
                })
                .collect();
            fields.insert(key.to_string(), JsonValue::Object(kept));
        }
    }

    let diverge_count = u32_field(&record.fields, "divergeCount").saturating_add(1);
    fields.insert("divergeCount".to_string(), number(u64::from(diverge_count)));
    let mut reset = record.clone();
    reset.fields = fields;
    let mut data = BTreeMap::new();
    data.insert("loopRound".to_string(), number(u64::from(loop_round)));
    data.insert("reworkRound".to_string(), number(u64::from(rework_round)));
    let audit = crate::review_assign::lifecycle::obligation(
        actor,
        "review.fix_loop_diverged",
        project,
        task_id,
        &format!("{task_id}:diverge:{diverge_count}"),
        data,
    )?;
    store.commit_audited_at_head(
        &[AuditedChange::Replace {
            collection: LOOP_COLLECTION.to_string(),
            record: reset,
        }],
        &[audit],
    )?;
    Ok(())
}

fn has_verdict(record: &wefton_state_ports::store::StoredRecord, review_id: &str) -> bool {
    object_field(&record.fields, "verdicts")
        .values()
        .any(|entry| matches!(entry, JsonValue::Object(entry) if entry.get("review_id") == Some(&text(review_id))))
}

/// The cycle base for task-side budget math: the loop's base_round, or 0
/// when no loop row exists yet.
pub(crate) fn cycle_base_round(store: &dyn StorePort, task_id: &str) -> Result<u32, WeftonError> {
    Ok(store
        .get(LOOP_COLLECTION, task_id)?
        .map(|record| u32_field(&record.fields, "base_round"))
        .unwrap_or(0))
}

/// True when this failure would reopen a passed loop into a new cycle. A
/// new review FAIL reopens unless it is the same review replayed; any
/// required-check failure on changed work reopens, since a passed loop has
/// no pending check. `sync_after_record` reopens on exactly this for
/// reviews; settle, route and both check paths restart the budget with it.
pub(crate) fn will_reopen(
    store: &dyn StorePort,
    task_id: &str,
    failure: Failure<'_>,
) -> Result<bool, WeftonError> {
    let Some(record) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok(false);
    };
    if status_field(&record.fields)? != LoopStatus::Passed {
        return Ok(false);
    }
    match failure {
        Failure::Review { review_id } => {
            Ok(!review_id.is_empty() && !has_verdict(&record, review_id))
        }
        Failure::Check { .. } => Ok(true),
    }
}

/// Clear every field the old cycle owned, starting the new one at its base.
/// Both the review path (`reopen_loop`) and the check path
/// (`stage_check_return`) clear through this one function.
fn clear_cycle_fields(fields: &mut BTreeMap<String, JsonValue>, base_round: u32) {
    for (key, value) in [
        ("charged", number(0)),
        ("base_round", number(u64::from(base_round))),
        ("status", text("open")),
        ("next_round", JsonValue::Null),
        ("owner_notice_emitted", JsonValue::Bool(false)),
        ("dispatches", JsonValue::Object(BTreeMap::new())),
        ("verdicts", JsonValue::Object(BTreeMap::new())),
        ("check_failures", JsonValue::Object(BTreeMap::new())),
        ("diverged", JsonValue::Bool(false)),
        ("stronger_pair_sent", JsonValue::Bool(false)),
    ] {
        fields.insert(key.to_string(), value);
    }
    fields.remove("takeover");
}

fn reopen_loop(store: &dyn StorePort, task_id: &str, base_round: u32) -> Result<(), WeftonError> {
    // The new cycle counts its charges from zero while the task's
    // rework round keeps climbing, so the cycle remembers where it started.
    // The diverge check and the round budget measure from this base.
    store.update(LOOP_COLLECTION, task_id, None, &mut |record| {
        clear_cycle_fields(&mut record.fields, base_round);
        Ok(Some(record.clone()))
    })?;
    Ok(())
}

pub(crate) fn ensure_loop(
    store: &dyn StorePort,
    task_id: &str,
    max_rounds: u32,
) -> Result<(), WeftonError> {
    if store.get(LOOP_COLLECTION, task_id)?.is_some() {
        return Ok(());
    }
    let fields = BTreeMap::from([
        ("limit".to_string(), number(u64::from(max_rounds))),
        ("charged".to_string(), number(0)),
        ("base_round".to_string(), number(0)),
        ("status".to_string(), text("open")),
        ("next_round".to_string(), JsonValue::Null),
        ("task_id".to_string(), text(task_id)),
        ("owner_notice_emitted".to_string(), JsonValue::Bool(false)),
        ("dispatches".to_string(), JsonValue::Object(BTreeMap::new())),
        ("verdicts".to_string(), JsonValue::Object(BTreeMap::new())),
        (
            "check_failures".to_string(),
            JsonValue::Object(BTreeMap::new()),
        ),
        ("diverged".to_string(), JsonValue::Bool(false)),
        ("stronger_pair_sent".to_string(), JsonValue::Bool(false)),
    ]);
    match store.insert(
        LOOP_COLLECTION,
        &wefton_state_ports::store::InsertRecord {
            id: task_id.to_string(),
            fields,
        },
    ) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

/// Prepare the fix-loop update that commits with a required-check return.
/// A return on a passed loop reopens a new cycle through the same clear as
/// the review path, at the round's base; a limited return carries the stored
/// round, so nothing new is charged.
pub fn stage_check_return(
    store: &dyn StorePort,
    task: &str,
    round: &ReworkRound,
) -> Result<AuditedChange, WeftonError> {
    let global = round.global();
    let limited = round.is_limited();
    ensure_loop(store, task, round.limit())?;
    let mut record = loop_record(store, task)?;
    if status_field(&record.fields)? == LoopStatus::Passed {
        clear_cycle_fields(&mut record.fields, round.cycle_base());
    } else {
        record
            .fields
            .insert("base_round".into(), number(u64::from(round.cycle_base())));
    }
    let mut failures = object_field(&record.fields, "check_failures");
    let failed_round = if limited {
        global
    } else {
        global.saturating_sub(1)
    };
    failures.insert(failed_round.to_string(), JsonValue::Bool(true));
    record
        .fields
        .insert("check_failures".into(), JsonValue::Object(failures));
    record
        .fields
        .insert("limit".into(), number(u64::from(round.limit())));
    record
        .fields
        .insert("charged".into(), number(u64::from(round.cycle())));
    record.fields.insert(
        "status".into(),
        text(if limited { "needs_owner" } else { "open" }),
    );
    record.fields.insert(
        "next_round".into(),
        if limited {
            JsonValue::Null
        } else {
            number(u64::from(global))
        },
    );
    record.fields.remove("repair_due_ms");
    if limited {
        record
            .fields
            .insert("owner_notice_emitted".into(), JsonValue::Bool(true));
    }
    Ok(AuditedChange::Replace {
        collection: LOOP_COLLECTION.into(),
        record,
    })
}

fn loop_record(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<wefton_state_ports::store::StoredRecord, WeftonError> {
    store
        .get(LOOP_COLLECTION, task_id)?
        .ok_or_else(|| sized_error(ErrorCode::NotFound, format!("fix loop {task_id} not found")))
}

fn set_limit(store: &dyn StorePort, task_id: &str, max_rounds: u32) -> Result<(), WeftonError> {
    store.update(LOOP_COLLECTION, task_id, None, &mut |record| {
        record
            .fields
            .insert("limit".to_string(), number(u64::from(max_rounds)));
        Ok(Some(record.clone()))
    })?;
    Ok(())
}

fn is_duplicate(
    record: &wefton_state_ports::store::StoredRecord,
    reviewed_round: u32,
    review_id: &str,
) -> bool {
    if review_id.is_empty() {
        return false;
    }
    let verdicts = object_field(&record.fields, "verdicts");
    match verdicts.get(&reviewed_round.to_string()) {
        Some(JsonValue::Object(entry)) => entry.get("review_id") == Some(&text(review_id)),
        _ => false,
    }
}

fn is_fresh(record: &wefton_state_ports::store::StoredRecord) -> bool {
    next_round_field(&record.fields).is_none()
        && u32_field(&record.fields, "charged") == 0
        && object_field(&record.fields, "verdicts").is_empty()
        && object_field(&record.fields, "dispatches").is_empty()
}

fn store_takeover(
    store: &dyn StorePort,
    task_id: &str,
    pair: &crate::review::fix_loop::TakeoverPair,
) -> Result<(), WeftonError> {
    store.update(LOOP_COLLECTION, task_id, None, &mut |record| {
        let mut entry = BTreeMap::new();
        entry.insert("worker".to_string(), text(&pair.worker));
        entry.insert("reviewer".to_string(), text(&pair.reviewer));
        record
            .fields
            .insert("takeover".to_string(), JsonValue::Object(entry));
        Ok(Some(record.clone()))
    })?;
    Ok(())
}

fn mark_stronger_sent(store: &dyn StorePort, task_id: &str) -> Result<(), WeftonError> {
    store.update(LOOP_COLLECTION, task_id, None, &mut |record| {
        record
            .fields
            .insert("stronger_pair_sent".to_string(), JsonValue::Bool(true));
        Ok(Some(record.clone()))
    })?;
    Ok(())
}

fn select_takeover(
    policy: &crate::review_assign::lifecycle::PolicyReview,
    store: &dyn StorePort,
    project: &str,
    task: &wefton_state_ports::store::StoredRecord,
    last_reviewer: &str,
) -> Result<Option<crate::review::fix_loop::TakeoverPair>, WeftonError> {
    let Some(assignee) = string_field(&task.fields, "assignee") else {
        return Ok(None);
    };
    let author = store
        .get("agents", &assignee)?
        .map(|row| wefton_feature_ports::launch_judge::as_worked(store, row, Some(&task.id)))
        .transpose()?;
    let (author_vendor, author_model) = match &author {
        Some(row) => (policy.vendor(row), policy.model(row)),
        None => (
            wefton_contracts::runtime_list::vendor::Vendor::unknown(),
            None,
        ),
    };
    let mut scored: Vec<(bool, bool, u64, String)> = Vec::new();
    for row in store.list("agents", &|_| true)? {
        if string_field(&row.fields, "projectId").as_deref() != Some(project)
            || string_field(&row.fields, "role").as_deref() != Some("reviewer")
            || row.id == assignee
            || row.id == last_reviewer
        {
            continue;
        }
        if !matches!(
            string_field(&row.fields, "status").as_deref(),
            Some(status) if status != "RETIRED"
        ) {
            continue;
        }
        let vendor = policy.vendor(&row);
        let model = policy.model(&row);
        if !wefton_contracts::runtime_list::vendor::Vendor::differs(&author_vendor, &vendor)
            && model == author_model
        {
            continue;
        }
        let cross =
            wefton_contracts::runtime_list::vendor::Vendor::differs(&author_vendor, &vendor);
        let different_model = matches!((&author_model, &model), (Some(author), Some(candidate)) if author != candidate);
        let effort = effort_rank(string_field(&row.fields, "effort").as_deref());
        scored.push((cross, different_model, effort, row.id.clone()));
    }
    scored.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| right.2.cmp(&left.2))
            .then_with(|| left.3.cmp(&right.3))
    });
    Ok(scored.into_iter().next().map(
        |(_, _, _, reviewer)| crate::review::fix_loop::TakeoverPair {
            worker: assignee.clone(),
            reviewer,
        },
    ))
}

fn persist_deadlines(
    store: &dyn StorePort,
    clock: &Arc<dyn wefton_execution_ports::clock::ClockPort>,
    task_id: &str,
    request_id: Option<&str>,
    dispatched: bool,
    rework_round: u32,
    reviewed_round: u32,
) -> Result<(), WeftonError> {
    let now_ms = millis_since_epoch(clock.now())?;
    let mut patch: BTreeMap<String, JsonValue> = BTreeMap::new();
    if dispatched
        && let Some(message_id) = dispatch_message(store, task_id, rework_round)?
        && let Some(message) = store.get(MESSAGES_COLLECTION, &message_id)?
    {
        let base = message_sent_ms(&message).unwrap_or(now_ms);
        patch.insert(
            "repair_due_ms".to_string(),
            number(base.saturating_add(repair_window_ms())),
        );
        patch.insert("repair_round".to_string(), number(u64::from(rework_round)));
    }
    if let Some(request) = request_id
        && let Some(message) = store.get(MESSAGES_COLLECTION, request)?
        && let Some(sent) = message_sent_ms(&message)
    {
        patch.insert(
            "verdict_due_ms".to_string(),
            number(sent.saturating_add(verdict_window_ms())),
        );
        patch.insert(
            "verdict_round".to_string(),
            number(u64::from(reviewed_round)),
        );
    }
    if patch.is_empty() {
        return Ok(());
    }
    store.update(LOOP_COLLECTION, task_id, None, &mut |record| {
        record.fields.extend(patch.clone());
        Ok(Some(record.clone()))
    })?;
    Ok(())
}

fn dispatch_message(
    store: &dyn StorePort,
    task_id: &str,
    rework_round: u32,
) -> Result<Option<String>, WeftonError> {
    // The dispatch for this round was keyed with the id of the review its
    // rework answered, recorded under the reviewed round. A check-caused
    // rework records no verdict, so it has no dispatch to find here.
    let loop_row = store.get(LOOP_COLLECTION, task_id)?;
    let reviewed = rework_round.saturating_sub(1);
    let review_id = loop_row
        .as_ref()
        .and_then(
            |row| match object_field(&row.fields, "verdicts").get(&reviewed.to_string()) {
                Some(JsonValue::Object(entry)) => match entry.get("review_id") {
                    Some(JsonValue::String(id)) => Some(id.clone()),
                    _ => None,
                },
                _ => None,
            },
        )
        .filter(|id| !id.is_empty());
    let Some(review_id) = review_id else {
        return Ok(None);
    };
    let key = wefton_review_rules::review_directives::rework_request_key(task_id, &review_id);
    let id = stable_id("msg", &key);
    Ok(store.get(MESSAGES_COLLECTION, &id)?.is_some().then_some(id))
}

#[allow(clippy::too_many_arguments)]
fn deliver_stronger(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
    task_id: &str,
    reviewer_agent_id: &str,
    round: u32,
    used: u32,
    limit: u32,
) -> Result<(), WeftonError> {
    let Some(requester) = notice_requester(store, task_id)? else {
        return Ok(());
    };
    let pair = takeover_pair(store, task_id)?;
    let (worker, reviewer) = pair
        .map(|pair| (pair.worker, pair.reviewer))
        .unwrap_or_else(|| (String::new(), reviewer_agent_id.to_string()));
    let text = format!(
        "Fix loop {task_id}: round {round} of {limit} reached (used {used}); the next review goes to fresh reviewer {reviewer} with {worker} (stronger pair).\n修復循環 {task_id}：已達第 {round}/{limit} 輪（已用 {used}）；下一次審查改派給新的審查者 {reviewer} 與 {worker}（更強組合）。"
    );
    deliver(
        store,
        messages,
        project,
        reviewer_agent_id,
        &requester,
        MessageType::Info,
        "stronger_pair",
        None,
        format!("fix-loop-stronger:{task_id}:{round}"),
        text,
        task_id,
        round,
        limit,
        false,
    )?;
    Ok(())
}

/// True when the leader already holds this limited FAIL's limit notice.
/// A limited FAIL does not move the task round, and a reopen persisted the
/// decision's base, so rebuilding the decision from the stored rows gives the
/// exact key the route sent with.
fn leader_has_limit_notice(
    store: &dyn StorePort,
    task_id: &str,
    task: &wefton_state_ports::store::StoredRecord,
    review_id: &str,
    max_rounds: u32,
) -> Result<bool, WeftonError> {
    let decided = ReworkRound::for_fail(store, task_id, Failure::Review { review_id }, max_rounds)?;
    let author = string_field(&task.fields, "assignee").unwrap_or_default();
    let id = stable_id("msg", &decided.limit_key(task_id, &author));
    Ok(store.get(MESSAGES_COLLECTION, &id)?.is_some())
}

#[allow(clippy::too_many_arguments)]
fn clear_pending_notice(store: &dyn StorePort, task_id: &str) -> Result<(), WeftonError> {
    if loop_record(store, task_id)?
        .fields
        .contains_key("owner_notice_pending")
    {
        store.update(LOOP_COLLECTION, task_id, None, &mut |record| {
            record.fields.remove("owner_notice_pending");
            Ok(Some(record.clone()))
        })?;
    }
    Ok(())
}

/// Send the owner notices whose first send failed. Each notice keeps its
/// message key, so one that did arrive is not sent twice.
pub fn retry_owner_notices(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
) -> Result<(), WeftonError> {
    for record in store.list(LOOP_COLLECTION, &|row| {
        row.fields.contains_key("owner_notice_pending")
    })? {
        let pending = object_field(&record.fields, "owner_notice_pending");
        let value = |key: &str| {
            pending
                .get(key)
                .and_then(|value| match value {
                    JsonValue::String(value) => Some(value.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        };
        let task_id = string_field(&record.fields, "task_id").unwrap_or_else(|| record.id.clone());
        let notice = crate::review::fix_loop::OwnerEscalationNotice {
            task: task_id.clone(),
            reason: value("reason"),
            used: u32_field(&pending, "used"),
            limit: u32_field(&pending, "limit"),
            evidence_ref: value("evidence"),
        };
        let reviewer = notice_reviewer(store, &task_id)?.unwrap_or_default();
        deliver_owner(
            store,
            messages,
            project,
            &task_id,
            &reviewer,
            &notice,
            u32_field(&pending, "round"),
        )?;
    }
    Ok(())
}

fn deliver_owner(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
    task_id: &str,
    reviewer_agent_id: &str,
    notice: &crate::review::fix_loop::OwnerEscalationNotice,
    round: u32,
) -> Result<String, WeftonError> {
    let Some(requester) = notice_requester(store, task_id)? else {
        return Ok(String::new());
    };
    let reason_zh = match notice.reason.as_str() {
        "max_rounds_reached" => "已達重做上限",
        "capacity_unavailable" => "無可用的更強審查組合",
        "dispatch_start_failed" => "重做派發啟動失敗",
        "deadline_expired" => "期限已過",
        "check_failed" => "檢查失敗",
        _ => "需要負責人介入",
    };
    let mut text = format!(
        "Fix loop {task}: NEEDS-OWNER, {reason} ({used}/{limit}, evidence {evidence}).\n修復循環 {task}：需要負責人介入，{reason_zh}（{used}/{limit}，證據 {evidence}）。",
        task = notice.task,
        reason = notice.reason,
        used = notice.used,
        limit = notice.limit,
        evidence = notice.evidence_ref,
    );
    // A spent round budget names the way on, the same step `task show`
    // and the assign refusal name.
    if matches!(
        notice.reason.as_str(),
        "max_rounds_reached" | "check_failed"
    ) {
        let leader = wefton_state_ports::leader_inbox::leader_of_record(store, project)?
            .map(|id| format!("agent:{id}"))
            .unwrap_or_else(|| "human:<name>".to_string());
        let reviewer = (!reviewer_agent_id.is_empty()).then_some(reviewer_agent_id);
        text.push_str(&format!(
            "\n{}",
            leader_round_step(
                store,
                task_id,
                project,
                &leader,
                reviewer,
                notice.used,
                notice.limit,
            )?
        ));
    }
    let message_id = deliver(
        store,
        messages,
        project,
        reviewer_agent_id,
        &requester,
        MessageType::Blocker,
        "owner_notice",
        Some(notice.reason.as_str()),
        format!("fix-loop-owner:{task_id}:{round}:{}", notice.reason),
        text,
        task_id,
        round,
        notice.limit,
        true,
    )?;
    clear_pending_notice(store, task_id)?;
    Ok(message_id)
}

#[allow(clippy::too_many_arguments)]
fn deliver(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
    from: &str,
    to: &str,
    message_type: MessageType,
    kind: &str,
    reason: Option<&str>,
    key: String,
    text: String,
    task_id: &str,
    round: u32,
    limit: u32,
    response_required: bool,
) -> Result<String, WeftonError> {
    let message_id = stable_id("msg", &key);
    if store.get(MESSAGES_COLLECTION, &message_id)?.is_some() {
        return Ok(message_id);
    }
    let from = if from.is_empty() {
        "system:wefton".to_string()
    } else {
        from.to_string()
    };
    let mut body = BTreeMap::from([
        ("text".to_string(), JsonValue::String(text)),
        ("kind".to_string(), JsonValue::String(kind.to_string())),
        ("taskId".to_string(), JsonValue::String(task_id.to_string())),
        ("round".to_string(), number(u64::from(round))),
        ("maxRounds".to_string(), number(u64::from(limit))),
        ("hops".to_string(), number(0)),
    ]);
    if let Some(reason) = reason {
        body.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    }
    wefton_feature_ports::notice_policy::send_notice(
        messages,
        store,
        EnvelopeInput {
            project_id: project.to_string(),
            from,
            to: to.to_string(),
            message_type,
            body,
            idempotency_key: key,
            task_id: Some(task_id.to_string()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(response_required),
            message_id: Some(message_id.clone()),
            context_policy: None,
        },
    )?;
    Ok(message_id)
}

fn notice_requester(store: &dyn StorePort, task_id: &str) -> Result<Option<String>, WeftonError> {
    let Some(task) = store.get(TASKS_COLLECTION, task_id)? else {
        return Ok(None);
    };
    let Some(request) = string_field(&task.fields, "reviewRequestMessageId") else {
        return Ok(None);
    };
    let Some(message) = store.get(MESSAGES_COLLECTION, &request)? else {
        return Ok(None);
    };
    Ok(string_field(&message.fields, "from"))
}

fn notice_reviewer(store: &dyn StorePort, task_id: &str) -> Result<Option<String>, WeftonError> {
    let Some(task) = store.get(TASKS_COLLECTION, task_id)? else {
        return Ok(None);
    };
    let Some(request) = string_field(&task.fields, "reviewRequestMessageId") else {
        return Ok(None);
    };
    let Some(message) = store.get(MESSAGES_COLLECTION, &request)? else {
        return Ok(None);
    };
    Ok(string_field(&message.fields, "to"))
}

fn takeover_pair(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<crate::review::fix_loop::TakeoverPair>, WeftonError> {
    let record = loop_record(store, task_id)?;
    match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => {
            let worker = map.get("worker").and_then(json_string).unwrap_or_default();
            let reviewer = map
                .get("reviewer")
                .and_then(json_string)
                .unwrap_or_default();
            if worker.is_empty() || reviewer.is_empty() {
                return Ok(None);
            }
            Ok(Some(crate::review::fix_loop::TakeoverPair {
                worker,
                reviewer,
            }))
        }
        _ => Ok(None),
    }
}

pub(crate) fn max_rework_rounds(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &wefton_state_ports::store::StoredRecord,
) -> Result<u32, WeftonError> {
    wefton_messages::task_lifecycle::project_round_limit(
        state.store(),
        project,
        task.fields.get("mod"),
    )
}

pub fn configured_max_rework_rounds(policy: &JsonValue) -> u32 {
    wefton_mods::resolve::rounds_fallback(policy)
}

/// The rounds the leader opened on this loop, oldest first. Only
/// [`open_leader_round`] extends it, one round per opening, so its
/// length is the count and the loop limit minus the length is the
/// budget those rounds extend.
fn leader_opened_rounds(fields: &BTreeMap<String, JsonValue>) -> Vec<u64> {
    match fields.get("leaderOpenedRounds") {
        Some(JsonValue::Array(rounds)) => rounds
            .iter()
            .filter_map(|round| match round {
                JsonValue::Number(JsonNumber::Unsigned(round)) => Some(*round),
                JsonValue::Number(JsonNumber::Signed(round)) => u64::try_from(*round).ok(),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Extra rounds the leader opened past the set budget on this task,
/// with the budget they extend. Counted from the loop's own rounds
/// that the leader opened in this cycle — a hand-over starts a new
/// cycle with nothing opened; (0, the loop limit) before the first
/// opening.
fn leader_extra_rounds(
    store: &dyn StorePort,
    task_id: &str,
    loop_limit: u32,
) -> Result<(u32, u32), WeftonError> {
    let Some(record) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok((0, loop_limit));
    };
    let opened = u32::try_from(leader_opened_rounds(&record.fields).len()).unwrap_or(u32::MAX);
    Ok((opened, loop_limit.saturating_sub(opened)))
}

/// Whether the leader's extra rounds ran out on this task: the leader
/// has as many extra rounds as the budget has, counted from the
/// loop's own rounds that the leader opened.
pub fn leader_round_extras_exhausted(
    store: &dyn StorePort,
    task_id: &str,
    loop_limit: u32,
) -> Result<bool, WeftonError> {
    let (opened, base) = leader_extra_rounds(store, task_id, loop_limit)?;
    Ok(opened >= base)
}

/// The loop limit without judging its status: the default budget
/// before the leader opens the first extra round.
fn loop_limit_unchecked(store: &dyn StorePort, task_id: &str) -> Result<u32, WeftonError> {
    Ok(store
        .get(LOOP_COLLECTION, task_id)?
        .map(|record| u32_field(&record.fields, "limit"))
        .unwrap_or(0))
}

/// The set limit to show next to the round when the leader opened
/// rounds past it, or `None` for an ordinary round.
pub(crate) fn leader_round_base(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<u32>, WeftonError> {
    let limit = loop_limit_unchecked(store, task_id)?;
    let (opened, base) = leader_extra_rounds(store, task_id, limit)?;
    Ok((opened > 0).then_some(base))
}

/// Rounds the leader opened past the set limit on this task.
pub(crate) fn leader_rounds_opened(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<u32, WeftonError> {
    let limit = loop_limit_unchecked(store, task_id)?;
    Ok(leader_extra_rounds(store, task_id, limit)?.0)
}

/// The round budget that decides: the set limit plus the rounds the
/// leader opened past it.
pub(crate) fn effective_max_rounds(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &wefton_state_ports::store::StoredRecord,
) -> Result<u32, WeftonError> {
    let store = state.project_store(project)?;
    Ok(max_rework_rounds(state, project, task)?
        .saturating_add(leader_rounds_opened(store, &task.id)?))
}

/// A spent round budget on this task's loop, if it has one: (used, limit).
/// A loop whose status cannot be read is not a spent budget: the
/// assign refusal below names the owner command for it.
pub fn spent_round_budget(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<(u32, u32)>, WeftonError> {
    let Some(record) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok(None);
    };
    let status = match status_field(&record.fields) {
        Ok(status) => status,
        Err(error) if is_unknown_loop_status(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    if status != LoopStatus::NeedsOwner {
        return Ok(None);
    }
    let charged = u32_field(&record.fields, "charged");
    let limit = u32_field(&record.fields, "limit");
    Ok((charged >= limit).then_some((charged, limit)))
}

/// One task's spent round budget for a queue screen: what
/// [`spent_round_budget`] reports plus whether the leader's extra
/// rounds ran out, from the same row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundBudget {
    /// Rounds charged against the budget.
    pub used: u32,
    /// The budget those rounds spent.
    pub limit: u32,
    /// Whether the leader's extra rounds ran out too.
    pub extras_exhausted: bool,
}

/// Spent round budgets for a screenful of tasks: one keyed batch read
/// instead of one read per task. Same answers as [`spent_round_budget`]
/// plus [`leader_round_extras_exhausted`] per task; tasks without a
/// spent budget stay absent. A failed batch reads no budgets, exactly
/// like the single path's failed read skipping the rounds arms.
pub fn round_budgets(store: &dyn StorePort, tasks: &[&str]) -> BTreeMap<String, RoundBudget> {
    let mut budgets = BTreeMap::new();
    if tasks.is_empty() {
        return budgets;
    }
    let ids: std::collections::HashSet<&str> = tasks.iter().copied().collect();
    let Ok(rows) = store.list_ids(LOOP_COLLECTION, &ids) else {
        return budgets;
    };
    for row in rows {
        let status = match status_field(&row.fields) {
            Ok(status) => status,
            Err(error) if is_unknown_loop_status(&error) => continue,
            Err(_) => continue,
        };
        if status != LoopStatus::NeedsOwner {
            continue;
        }
        let charged = u32_field(&row.fields, "charged");
        let limit = u32_field(&row.fields, "limit");
        if charged < limit {
            continue;
        }
        let opened = u32::try_from(leader_opened_rounds(&row.fields).len()).unwrap_or(u32::MAX);
        budgets.insert(
            row.id.clone(),
            RoundBudget {
                used: charged,
                limit,
                extras_exhausted: opened >= limit.saturating_sub(opened),
            },
        );
    }
    budgets
}

/// What opening one more round past the limit reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaderRoundOpened {
    /// The round that may run now.
    pub round: u32,
    /// The set limit it runs past.
    pub base_limit: u32,
    /// How many rounds the leader opened on this loop.
    pub opened: u32,
}

/// The leader opens one more round past the set limit. Only a loop
/// that spent its round budget reopens this way; any other exhausted
/// loop stays shut, and a loop that is open or passed, or a task
/// without a loop, is left alone (`None`). The leader has as many
/// extra rounds as the budget has (3 of 3, then at most 3 more),
/// counted from the loop's own rounds that the leader opened in this
/// cycle; a hand-over starts a new cycle at 0 of the project's limit
/// with nothing opened, and the leader may open again past it. Past
/// the cycle's extras the round stays shut (`None`) and the refusal
/// names what is left.
///
/// The task, the loop and the record of who opened it go in ONE
/// commit: the task climbs to the opened round with the loop, the
/// spent flag clears so the next verdict reviews the new round (a
/// stale task round would collide with the limited FAIL's round key,
/// and a further FAIL would wrongly count as an admitted round), the
/// loop opens with the round appended to its own opened rounds, and
/// the audit names the leader as the cause. Both rows are
/// version-checked in that commit, so a concurrent write aborts the
/// extension before anything opens, and a retry opens exactly once.
///
/// Only the leader's own commands call this: `task return` and `review
/// assign` in the CLI. An automatic step never does.
pub fn open_leader_round(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    actor: &str,
) -> Result<Option<LeaderRoundOpened>, WeftonError> {
    let Some(record) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok(None);
    };
    let status = match status_field(&record.fields) {
        Ok(status) => status,
        Err(error) if is_unknown_loop_status(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    if status != LoopStatus::NeedsOwner {
        return Ok(None);
    }
    let limit = u32_field(&record.fields, "limit");
    let charged = u32_field(&record.fields, "charged");
    if charged < limit {
        // Not a spent round budget (capacity, a failed start, a missed
        // deadline): another round would not help.
        return Ok(None);
    }
    let (before, base_limit) = leader_extra_rounds(store, task_id, limit)?;
    if before >= base_limit {
        // As many extra rounds as the budget has, and no more.
        return Ok(None);
    }
    let opened = before.saturating_add(1);
    // The opened round counts from the cycle's base: the cycle's used
    // rounds climb from where the cycle started, so the round never
    // goes backwards onto a round that already ran.
    let base_round = u32_field(&record.fields, "base_round");
    let round = base_round.saturating_add(charged).saturating_add(1);
    let Some(task) = store.get(TASKS_COLLECTION, task_id)? else {
        // Without the task the round cannot climb with the loop.
        return Ok(None);
    };
    let mut task_row = task.clone();
    task_row
        .fields
        .insert("reworkRound".into(), number(u64::from(round)));
    task_row
        .fields
        .insert("reworkLimitReached".into(), JsonValue::Bool(false));
    let mut fields = record.fields.clone();
    fields.insert("status".to_string(), text("open"));
    fields.insert(
        "limit".to_string(),
        number(u64::from(limit.saturating_add(1))),
    );
    // The opened round: the next sync expects a verdict reviewing exactly
    // this (replays expect the task round, which climbed with it).
    fields.insert("next_round".to_string(), number(u64::from(round)));
    // Opening this round advances the task just like a dispatched round.
    // Keep the cycle charge in the same atomic write as the task and loop.
    fields.insert(
        "charged".to_string(),
        number(u64::from(round.saturating_sub(base_round))),
    );
    // The loop's own rounds that the leader opened: the count comes
    // from this list, not from a second counter.
    let mut opened_rounds = leader_opened_rounds(&record.fields);
    opened_rounds.push(u64::from(round));
    fields.insert(
        "leaderOpenedRounds".to_string(),
        JsonValue::Array(opened_rounds.into_iter().map(number).collect()),
    );
    // A notice that never went out is stale now, and the next
    // exhaustion notifies again.
    fields.remove("owner_notice_pending");
    fields.insert("owner_notice_emitted".to_string(), JsonValue::Bool(false));
    let mut row = record.clone();
    row.fields = fields;
    // Everything that can fail before the write happens before it, so
    // a failure here leaves nothing half written.
    let reference = crate::review_assign::lifecycle::id("leaderround")?;
    let audit = crate::review_assign::lifecycle::obligation(
        actor,
        "review.leader_round_opened",
        project,
        task_id,
        &reference,
        BTreeMap::from([
            ("round".to_string(), number(u64::from(round))),
            ("baseLimit".to_string(), number(u64::from(base_limit))),
            ("opened".to_string(), number(u64::from(opened))),
        ]),
    )?;
    // The one commit: the task, the loop and the record of who opened
    // it, or nothing. Both rows carry the versions they were read at,
    // so a concurrent write refuses the whole commit.
    store.commit_audited_at_head(
        &[
            AuditedChange::Replace {
                collection: TASKS_COLLECTION.into(),
                record: task_row,
            },
            AuditedChange::Replace {
                collection: LOOP_COLLECTION.into(),
                record: row,
            },
        ],
        &[audit],
    )?;
    Ok(Some(LeaderRoundOpened {
        round,
        base_limit,
        opened,
    }))
}

/// The one next step after the last allowed round, named the same by
/// `task show`, the owner notice and the assign refusal: the leader's
/// `task return` or `review assign` opens exactly one more round.
pub fn leader_round_extension_step(
    task_id: &str,
    project: &str,
    leader: &str,
    reviewer: Option<&str>,
    used: u32,
    limit: u32,
) -> String {
    let next = used.saturating_add(1);
    format!(
        "rework rounds spent ({used} of {limit}). The leader opens one more round ({next} of {limit}) with `{}` or `{}` / 重做輪數已用完（{limit} 輪中的 {used} 輪）。領導者以 `{}` 或 `{}` 加開一輪（{limit} 輪中的第 {next} 輪）。",
        leader_return_command(task_id, project, leader),
        leader_assign_command(task_id, project, leader, reviewer),
        leader_return_command(task_id, project, leader),
        leader_assign_command(task_id, project, leader, reviewer),
    )
}

fn leader_return_command(task_id: &str, project: &str, leader: &str) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
        .arg(task_id)
        .flag("project", project)
        .flag_or_placeholder("actor", leader, "human:<name>")
        .flag("reason", "one-more-round")
        .to_string()
}

fn leader_assign_command(
    task_id: &str,
    project: &str,
    leader: &str,
    reviewer: Option<&str>,
) -> String {
    let base = wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
        .arg(task_id)
        .flag("project", project);
    match reviewer {
        Some(reviewer) => base
            .flag("reviewer", reviewer)
            .flag_or_placeholder("actor", leader, "human:<name>")
            .to_string(),
        None => base
            .flag_or_placeholder("actor", leader, "human:<name>")
            .to_string(),
    }
}

/// The one next step after a spent round budget, named the same by
/// `task show`, the owner and limit notices and the assign refusal:
/// while the leader has extra rounds left, the leader's `task return`
/// or `review assign` opens one more; when the extras ran out (as many
/// as the budget has), what is left is dropping the task or making a
/// new task from it — nothing waits for a person.
pub fn leader_round_step(
    store: &dyn StorePort,
    task_id: &str,
    project: &str,
    leader: &str,
    reviewer: Option<&str>,
    used: u32,
    limit: u32,
) -> Result<String, WeftonError> {
    let (opened, base) = leader_extra_rounds(store, task_id, limit)?;
    if opened >= base {
        return Ok(leader_rounds_exhausted_step(
            task_id, project, leader, used, base, opened,
        ));
    }
    if opened == 0 {
        return Ok(leader_round_extension_step(
            task_id, project, leader, reviewer, used, limit,
        ));
    }
    // Past the first opening the count runs against the budget, and the
    // step says how many extra rounds are already open.
    let next = used.saturating_add(1);
    let rounds = if opened == 1 { "round" } else { "rounds" };
    Ok(format!(
        "rework rounds spent ({used} of {base}, {opened} extra {rounds} opened by the leader). The leader opens one more round ({next} of {base}) with `{}` or `{}` / 重做輪數已用完（{base} 輪中的 {used} 輪，領導者已加開 {opened} 輪）。領導者以 `{}` 或 `{}` 加開一輪（{base} 輪中的第 {next} 輪）。",
        leader_return_command(task_id, project, leader),
        leader_assign_command(task_id, project, leader, reviewer),
        leader_return_command(task_id, project, leader),
        leader_assign_command(task_id, project, leader, reviewer),
    ))
}

/// The ways that are left when the leader's extra rounds ran out,
/// complete: drop the task, or make a new task from it.
fn leader_rounds_exhausted_step(
    task_id: &str,
    project: &str,
    leader: &str,
    used: u32,
    base: u32,
    opened: u32,
) -> String {
    let rounds = if opened == 1 { "round" } else { "rounds" };
    let drop = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
        .arg(task_id)
        .flag("project", project)
        .flag_or_placeholder("actor", leader, "human:<name>")
        .arg("--drop")
        .flag("reason", "rounds-exhausted");
    let create = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "create"])
        .flag("project", project)
        .flag_or_placeholder("actor", leader, "human:<name>")
        .flag_raw("brief-file", "<brief-file>");
    format!(
        "rework rounds spent ({used} of {base}: the leader already opened {opened} extra {rounds} past the budget, no more are left). What is left: drop the task with `{drop}`, or make a new task from it with `{create}` (no --depends-on: the old task is going away, and a dependent would wait on it, then die with it) / 重做輪數已用完（{base} 輪中的 {used} 輪：領導者已加開 {opened} 輪，沒有了）。剩下的辦法：以 `{drop}` 捨棄任務，或以 `{create}` 從它另開新任務（不加 --depends-on：舊任務就要捨棄，跟著它只會等它，然後同死）。"
    )
}

fn message_sent_ms(message: &wefton_state_ports::store::StoredRecord) -> Option<u64> {
    let queued = string_field(&message.fields, "queued_at")?;
    parse_iso_millis(&queued)
}

fn millis_since_epoch(now: SystemTime) -> Result<u64, WeftonError> {
    now.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .map_err(|_| {
            sized_error(
                ErrorCode::InvalidInput,
                "clock is before the Unix epoch".to_string(),
            )
        })
}

fn parse_iso_millis(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.len() != 24
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[23] != b'Z'
    {
        return None;
    }
    let digits = |from: usize, to: usize| {
        value[from..to]
            .parse::<u64>()
            .ok()
            .filter(|_| value[from..to].bytes().all(|byte| byte.is_ascii_digit()))
    };
    let year = digits(0, 4)?;
    let month = digits(5, 7)?;
    let day = digits(8, 10)?;
    let hour = digits(11, 13)?;
    let minute = digits(14, 16)?;
    let second = digits(17, 19)?;
    let millis = digits(20, 23)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    days.checked_mul(86_400_000)?
        .checked_add(hour.checked_mul(3_600_000)?)?
        .checked_add(minute.checked_mul(60_000)?)?
        .checked_add(second.checked_mul(1_000)?)?
        .checked_add(millis)
}

fn days_from_civil(year: u64, month: u64, day: u64) -> Option<u64> {
    let year = year as i64;
    let month = month as i64;
    let day = day as i64;
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days).ok()
}

fn effort_rank(effort: Option<&str>) -> u64 {
    match effort {
        Some("high") => 3,
        Some("medium") => 2,
        Some("low") => 1,
        _ => 0,
    }
}

fn stable_id(prefix: &str, key: &str) -> String {
    let hash = Sha256::digest(key.as_bytes());
    let hex: String = hash[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{prefix}_{hex}")
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn u64_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> u64 {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => 0,
    }
}

pub(crate) fn is_unknown_loop_status(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "review_loop_status_unknown")
}

fn sized_error(code: ErrorCode, message: String) -> WeftonError {
    WeftonError {
        code,
        message,
        details: BTreeMap::new(),
    }
}

fn repair_window_ms() -> u64 {
    crate::review::fix_loop::repair_report_deadline_ms()
}

fn verdict_window_ms() -> u64 {
    crate::review::fix_loop::round_verdict_deadline_ms()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoopState {
    pub status: crate::review::fix_loop::LoopStatus,
    pub limit: u32,
    pub charged: u32,
}

/// The spent-budget step for a limit notice: (used, limit) from the
/// loop row, or the max when the loop is missing. The same step `task
/// show` and the assign refusal name.
pub(crate) fn limit_notice_step(
    store: &dyn StorePort,
    task_id: &str,
    project: &str,
    leader: &str,
    reviewer: Option<&str>,
    max: u32,
) -> Result<String, WeftonError> {
    let (used, limit) = loop_state(store, task_id)
        .ok()
        .flatten()
        .map(|view| (view.charged, view.limit))
        .unwrap_or((max, max));
    leader_round_step(store, task_id, project, leader, reviewer, used, limit)
}

pub(crate) fn loop_state(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<LoopState>, WeftonError> {
    let Some(record) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok(None);
    };
    Ok(Some(LoopState {
        status: status_field(&record.fields)?,
        limit: u32_field(&record.fields, "limit"),
        charged: u32_field(&record.fields, "charged"),
    }))
}

/// True when the loop already recorded this verdict. A replayed record whose
/// loop does not know it is taken in on the replay.
pub(crate) fn loop_recorded_review(
    store: &dyn StorePort,
    task_id: &str,
    review_id: &str,
) -> Result<bool, WeftonError> {
    if review_id.is_empty() {
        return Ok(false);
    }
    let Some(record) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok(false);
    };
    let verdicts = object_field(&record.fields, "verdicts");
    Ok(verdicts.values().any(|entry| match entry {
        JsonValue::Object(map) => {
            map.get("review_id") == Some(&JsonValue::String(review_id.to_string()))
        }
        _ => false,
    }))
}

/// True when the task row carries a rework verdict recorded before the
/// decided round and base were stored next to it: the verdict id without its
/// decision. Rows that never decided one (no verdict id at all) are not old.
fn undecided_rework(fields: &BTreeMap<String, JsonValue>) -> bool {
    if string_field(fields, "lastReworkReviewId").is_none() {
        return false;
    }
    !matches!(fields.get("lastReworkRound"), Some(JsonValue::Number(_)))
        || !matches!(fields.get("lastReworkBase"), Some(JsonValue::Number(_)))
        || string_field(fields, "lastReworkSeat").is_none()
}

/// True when the task row carries a swap marker from before markers named
/// their verdict. A cleared marker (both sides null) is not one.
fn verdictless_swap_marker(fields: &BTreeMap<String, JsonValue>) -> bool {
    string_field(fields, "reworkWorkerSwappedFrom").is_some()
        && string_field(fields, "reworkWorkerSwapReviewId").is_none()
}

/// The one place that knows rows from before this version. When an open
/// task carries one — a recorded rework without its decided round, base, and
/// seat, or a swap marker without its verdict — its loop state starts anew: a new
/// cycle at count 0 with the verdict's decision made fresh from it. One
/// audit line and one sentence to the leader are written, and the caller
/// goes on in the same commit: for a FAIL the replay resends the fresh
/// decision on its own keys, and the loop takes the verdict in. Returns whether the loop
/// restarted. No second place reads old rows: legacy request, limit, and
/// swap-guard message rows are never looked up, only orphaned.
#[allow(clippy::too_many_arguments)]
pub(crate) fn restart_legacy_loop(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
    task_id: &str,
    actor: &str,
    verdict: &Verdict,
    review_id: &str,
    max_rounds: u32,
) -> Result<bool, WeftonError> {
    if review_id.is_empty() {
        return Ok(false);
    }
    let Some(task) = store.get(TASKS_COLLECTION, task_id)? else {
        return Ok(false);
    };
    if matches!(
        string_field(&task.fields, "state").as_deref(),
        Some("DONE" | "FAILED" | "CANCELLED" | "CLOSED")
    ) {
        return Ok(false);
    }
    let loop_row = store.get(LOOP_COLLECTION, task_id)?;
    if !undecided_rework(&task.fields) && !verdictless_swap_marker(&task.fields) {
        return Ok(false);
    }
    // The fresh decision from the reset counters: the new cycle starts at
    // count 0, so the in-flight verdict is its round 1 — limited only when
    // the budget is 0, in which case it carries the stored round like every
    // limited round. This is exactly what `ReworkRound::for_fail` decides
    // from a reset task and loop; it is computed here so the reset and the
    // decision commit together.
    let fresh_limited = max_rounds == 0;
    let fresh_global: u32 = if fresh_limited { 0 } else { 1 };
    tell_leader_of_restart(messages, store, project, task_id)?;
    let mut task_fields = task.fields.clone();
    task_fields.insert("reworkRound".to_string(), number(0));
    task_fields.insert(
        "reworkLimitReached".to_string(),
        JsonValue::Bool(fresh_limited && *verdict == Verdict::Fail),
    );
    task_fields.remove("reworkWorkerSwappedFrom");
    task_fields.remove("reworkWorkerSwapRound");
    task_fields.remove("reworkWorkerSwapReviewId");
    task_fields.remove("reworkWorkerSwapEarlier");
    task_fields.remove("reworkWorkerSwapUnavailable");
    let mut loop_fields = loop_row.map(|row| row.fields).unwrap_or_default();
    clear_cycle_fields(&mut loop_fields, 0);
    for key in [
        "repair_due_ms",
        "repair_round",
        "verdict_due_ms",
        "verdict_round",
    ] {
        loop_fields.remove(key);
    }
    loop_fields.insert("limit".to_string(), number(u64::from(max_rounds)));
    loop_fields.insert("task_id".to_string(), text(task_id));
    if *verdict == Verdict::Fail {
        // The in-flight FAIL keeps its verdict id and resends the fresh
        // decision.
        task_fields.insert("lastReworkReviewId".to_string(), text(review_id));
        task_fields.insert(
            "lastReworkRound".to_string(),
            number(u64::from(fresh_global)),
        );
        task_fields.insert("lastReworkBase".to_string(), number(0));
        task_fields.insert(
            "lastReworkSeat".to_string(),
            text(
                string_field(&task.fields, "assignee")
                    .as_deref()
                    .unwrap_or(""),
            ),
        );
    } else {
        // The in-flight PASS decides no rework: the old decision is dropped
        // with the old cycle.
        task_fields.remove("lastReworkReviewId");
        task_fields.remove("lastReworkRound");
        task_fields.remove("lastReworkBase");
        task_fields.remove("lastReworkSeat");
        task_fields.remove("lastReworkFindings");
        task_fields.remove("lastReworkReviewer");
    }
    let mut task_reset = task.clone();
    task_reset.fields = task_fields;
    let changes = match store.get(LOOP_COLLECTION, task_id)? {
        Some(current) => {
            let mut loop_reset = current;
            loop_reset.fields = loop_fields;
            vec![
                AuditedChange::Replace {
                    collection: TASKS_COLLECTION.to_string(),
                    record: task_reset,
                },
                AuditedChange::Replace {
                    collection: LOOP_COLLECTION.to_string(),
                    record: loop_reset,
                },
            ]
        }
        None => vec![
            AuditedChange::Replace {
                collection: TASKS_COLLECTION.to_string(),
                record: task_reset,
            },
            AuditedChange::Insert {
                collection: LOOP_COLLECTION.to_string(),
                record: wefton_state_ports::store::InsertRecord {
                    id: task_id.to_string(),
                    fields: loop_fields,
                },
            },
        ],
    };
    let audit = crate::review_assign::lifecycle::obligation(
        actor,
        "review.loop_restarted",
        project,
        task_id,
        &format!("{task_id}:restart"),
        BTreeMap::from([
            ("reviewId".to_string(), text(review_id)),
            ("reason".to_string(), text("legacy_loop_state")),
        ]),
    )?;
    store.commit_audited_at_head(&changes, &[audit])?;
    Ok(true)
}

/// The one sentence the leader hears when a loop restarts: the same
/// idempotency key every time, so a retry after a stop between the sentence
/// and the reset never tells them twice.
fn tell_leader_of_restart(
    messages: &dyn wefton_feature_ports::messages::MessageService,
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<(), WeftonError> {
    let key = format!("review-loop-restart:{task_id}");
    let message_id = stable_id("msg", &key);
    if store.get(MESSAGES_COLLECTION, &message_id)?.is_some() {
        return Ok(());
    }
    let mut leaders: Vec<String> = store
        .list("agents", &|row| {
            string_field(&row.fields, "role").as_deref() == Some("leader")
        })?
        .into_iter()
        .map(|row| row.id)
        .collect();
    leaders.sort();
    let Some(leader) = leaders.into_iter().next() else {
        // Nobody to tell: the reset's own audit line still records it.
        return Ok(());
    };
    let body = format!(
        "Task {task_id}: this task's review loop began before the present version; it starts again.\n任務 {task_id}：此任務的審查循環開始於目前版本之前；它將重新開始。"
    );
    wefton_feature_ports::notice_policy::send_notice(
        messages,
        store,
        EnvelopeInput {
            project_id: project.to_string(),
            from: leader.clone(),
            to: leader,
            message_type: MessageType::Blocker,
            body: BTreeMap::from([
                ("text".to_string(), JsonValue::String(body)),
                ("kind".to_string(), text("owner_notice")),
                ("reason".to_string(), text("loop_restarted")),
                ("loopId".to_string(), text(task_id)),
                ("hops".to_string(), number(0)),
            ]),
            idempotency_key: key,
            task_id: Some(task_id.to_string()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(true),
            message_id: Some(message_id),
            context_policy: None,
        },
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredTakeover {
    pub reviewer: String,
    pub worker: String,
    pub limit: u32,
    pub status: LoopStatus,
}

pub(crate) fn stored_takeover(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<StoredTakeover>, WeftonError> {
    let Some(record) = store.get(LOOP_COLLECTION, task_id)? else {
        return Ok(None);
    };
    let (reviewer, worker) = match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => (
            map.get("reviewer")
                .and_then(json_string)
                .unwrap_or_default(),
            map.get("worker").and_then(json_string).unwrap_or_default(),
        ),
        _ => (String::new(), String::new()),
    };
    if reviewer.is_empty() || worker.is_empty() {
        return Ok(None);
    }
    Ok(Some(StoredTakeover {
        reviewer,
        worker,
        limit: u32_field(&record.fields, "limit"),
        status: status_field(&record.fields)?,
    }))
}

pub(crate) fn escalate_takeover_unavailable(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
    task_id: &str,
    from_reviewer: &str,
    round: u32,
) -> Result<(), WeftonError> {
    let effects = crate::review::fix_loop::advance(
        &LoopEvent::CapacityUnavailable {
            loop_id: task_id.to_string(),
            round,
            evidence_ref: format!("{task_id}:{round}"),
        },
        store,
    )?;
    if let Some(notice) = &effects.owner_notice {
        deliver_owner(
            store,
            messages,
            project,
            task_id,
            from_reviewer,
            notice,
            round,
        )?;
    }
    Ok(())
}

/// Tell the owner at once because the swap round found no fresh worker.
/// Sends with the exact key the sync's capacity arm will use, but leaves the
/// loop open: sync still heals divergence, records the verdict, and closes
/// the loop, and its send dedups on the key. Returns the notice message id;
/// empty is impossible here (a review was just recorded, so the requester
/// exists) and is refused.
pub(crate) fn escalate_swap_gap(
    store: &dyn StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    project: &str,
    task_id: &str,
    reviewer_agent_id: &str,
    round: &ReworkRound,
) -> Result<String, WeftonError> {
    ensure_loop(store, task_id, round.limit())?;
    let loop_row = loop_record(store, task_id)?;
    let notice = crate::review::fix_loop::build_owner_notice(
        task_id,
        "capacity_unavailable",
        u32_field(&loop_row.fields, "charged"),
        round.limit(),
        format!("{task_id}:{}", round.global()),
    );
    let message_id = deliver_owner(
        store,
        messages,
        project,
        task_id,
        reviewer_agent_id,
        &notice,
        round.global(),
    )?;
    if message_id.is_empty() {
        return Err(sized_error(
            ErrorCode::IntegrityFailure,
            format!("fix loop {task_id} swap gap has no requester to tell"),
        ));
    }
    Ok(message_id)
}
