use super::*;

fn published_batch(
    store: &dyn StorePort,
    task: &StoredRecord,
) -> Result<Option<StoredRecord>, WeftonError> {
    if matches!(record_text(task, "state"), Some("REPORTED" | "DONE"))
        && record_text(task, "tip").is_some_and(wefton_feature_ports::main_ref::is_commit_oid)
        && let Some(batch) = record_text(task, "integratedBatch")
        && let Some(receipt) = store.get("integration-batches", batch)?
        && wefton_feature_ports::main_ref::promoted_tip_for_report(task, &receipt).is_some()
    {
        return Ok(Some(receipt));
    }
    Ok(None)
}

/// After publication the worker may take another task. Compare the PASS
/// with the original report commit. Git still checks landing separately.
pub fn fixed_review_tip<'a>(
    store: &dyn StorePort,
    task: &'a StoredRecord,
) -> Result<Option<&'a str>, WeftonError> {
    if let Some(base) = filed_answer_base(task) {
        return Ok(Some(base));
    }
    if !cfg!(windows) && published_batch(store, task)?.is_some() {
        return Ok(record_text(task, "tip"));
    }
    Ok(None)
}

/// Promotion can defer a required check to another platform. Keep it owed
/// there only for this exact publication and the same check definition.
pub fn require_report_checks(
    store: &dyn StorePort,
    policy: &JsonValue,
    task: &StoredRecord,
    project: &str,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::required_checks::{self, object, string};
    let Err(hold) = required_checks::require(policy, &task.fields, project) else {
        return Ok(());
    };
    let Some(batch) = published_batch(store, task)? else {
        return Err(hold);
    };
    let Some(JsonValue::Array(rows)) = batch.fields.get("owedChecks") else {
        return Err(hold);
    };
    // The integration queue admits at most 512 owed rows per batch.
    if rows.len() > 512 {
        return Err(hold);
    }
    let Ok((_, digest)) = wefton_foundation::core_error::canonical_body_digest(policy) else {
        return Err(hold);
    };
    let tip = record_text(&batch, "stackedTip");
    let mut elsewhere = Vec::new();
    for row in rows.iter().filter_map(object) {
        let Some(platform) = string(row, "platform") else {
            continue;
        };
        let deferred = match platform {
            "linux" => !cfg!(target_os = "linux"),
            "windows" => !cfg!(windows),
            "macos" => !cfg!(target_os = "macos"),
            _ => false,
        };
        if deferred
            && let Some(name) = string(row, "checkId")
            && let Some(argv) = required_checks::command(policy, name)
            && let Some(id) = string(row, "id")
            && let Some(owed) = store.get("integration-owed", id)?
            && field_is(&owed, "projectId", project)
            && field_is(&owed, "policyDigest", &digest)
            && field_is(&owed, "batch", &batch.id)
            && field_is(&owed, "platform", platform)
            && field_is(&owed, "checkId", name)
            && record_text(&owed, "tip") == tip
            && record_text(&owed, "promotedMain") == tip
            && owed.fields.get("argv") == Some(argv)
        {
            elsewhere.push(name.to_owned());
        }
    }
    required_checks::require_except(policy, &task.fields, project, &elsewhere)
}

pub(crate) fn check_pass(
    tasks: &TaskLifecycle,
    stored: &mut wefton_state_ports::store::StoredRecord,
    actor: &str,
) -> Result<(), WeftonError> {
    if let Some(tip) = fixed_review_tip(tasks._state.store(), stored)? {
        return wefton_feature_ports::review_freshness::compare(&stored.fields, Some(tip))
            .require_fresh();
    }
    let tip = live_tip(tasks, stored)?;
    wefton_feature_ports::review_freshness::reconcile(
        tasks._state.store(),
        stored,
        actor,
        tip.as_deref(),
    )?
    .require_fresh()
}

pub(super) enum Finish {
    Close,
    Answer,
    Waive,
    Drop,
}

/// Include the resolution task in the versioned promotion transaction.
pub fn finish_resolution(
    machine: &dyn StorePort,
    store: &dyn StorePort,
    task: &mut StoredRecord,
    check: CheckLanding,
) -> Result<(), WeftonError> {
    let mut patch = BTreeMap::new();
    finish_task(
        machine,
        store,
        task,
        "system:wefton",
        Finish::Close,
        Some(check),
        &mut patch,
    )?;
    task.fields.extend(patch);
    Ok(())
}

pub(super) fn finish(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    actor: &str,
    mode: Finish,
    patch: &mut BTreeMap<String, JsonValue>,
) -> Result<bool, WeftonError> {
    let done = finish_task(
        tasks.machine_store(),
        tasks._state.store(),
        stored,
        actor,
        mode,
        CHECK_LANDING.get().copied(),
        patch,
    )?;
    if done {
        put(patch, "updatedAt", stamp(tasks)?);
    }
    Ok(done)
}

/// The sole writer of DONE. Callers hold the project lock and commit the
/// patch with a versioned replacement of this very record. A waiver can
/// settle review alone. A drop closes only positively landed work.
fn finish_task(
    machine: &dyn StorePort,
    store: &dyn StorePort,
    stored: &StoredRecord,
    actor: &str,
    mode: Finish,
    check: Option<CheckLanding>,
    patch: &mut BTreeMap<String, JsonValue>,
) -> Result<bool, WeftonError> {
    let project =
        record_text(stored, "projectId").ok_or_else(|| invalid("missing task project"))?;
    let tip = record_text(stored, "tip").filter(|tip| !tip.is_empty());
    let landing = match tip {
        None => Landing::Nothing,
        Some(tip) => {
            let check = check.ok_or_else(|| invalid("Cannot check task landing without Git"))?;
            check(machine, store, stored, project, tip, actor)?
        }
    };
    match (mode, landing) {
        (Finish::Close, Landing::Pending(error)) => return Err(error),
        (Finish::Waive | Finish::Answer, Landing::Pending(_))
        | (Finish::Drop, Landing::Nothing | Landing::Pending(_)) => return Ok(false),
        _ => {}
    }
    put(patch, "state", JsonValue::String("DONE".into()));
    Ok(true)
}

/// Only the report guard, after check_task_owner and a clean base, supplies
/// these ids. The revision and its reporter are replaced together. A later
/// assignment can change the holder and base without changing the report.
fn filed_answer_base(task: &StoredRecord) -> Option<&str> {
    use wefton_feature_ports::required_checks::{number, object, string};
    use wefton_feature_ports::task_wait::{DeliveryStep, delivery_step};
    let fields = &task.fields;
    // Verify can also revisit a saved answer after delivery has finished.
    if !(wefton_feature_ports::messages::answer_for_delivery(fields)
        || delivery_step(task) == DeliveryStep::AnswerSaved)
        || wefton_feature_ports::review_freshness::repair_followup(fields)
        || !matches!(fields.get("partialReport"), None | Some(JsonValue::Null))
    {
        return None;
    }
    let base = record_text(task, "answerBase")?;
    let reporter = record_text(task, "reportedBy").filter(|id| !id.is_empty())?;
    let holder = record_text(task, "assignee").filter(|id| !id.is_empty())?;
    let filed = number(fields, "answerOwnerEpoch")?;
    let current = owner_epoch(fields.get("ownerEpoch")).ok()?;
    if base.len() != 40
        || !base.bytes().all(|b| b.is_ascii_hexdigit())
        || !matches!(fields.get("tip"), None | Some(JsonValue::Null))
            && record_text(task, "tip") != Some(base)
    {
        return None;
    }
    if filed == current {
        return (reporter == holder && record_text(task, "assignedBase").is_none_or(|b| b == base))
            .then_some(base);
    }
    if filed > current {
        return None;
    }
    if let Some(JsonValue::Array(moves)) = fields.get("handovers") {
        if moves.len() > 64 {
            return None;
        }
        if let Some(handoff) = moves.iter().filter_map(object).find(|m| {
            number(m, "epochFrom") == Some(filed) && number(m, "epochTo") == Some(filed + 1)
        }) {
            return (string(handoff, "fromSeat") == Some(reporter)).then_some(base);
        }
    }
    // The hand-over log rolls over. heldBy retains even the first holder.
    let previous = matches!(fields.get("heldBy"), Some(JsonValue::Array(_)))
        && wefton_state_ports::assignee::earlier_holders(fields)
            .ok()?
            .contains(reporter);
    (previous || reporter == holder).then_some(base)
}

pub(crate) fn finish_answer(
    tasks: &TaskLifecycle,
    task: &mut StoredRecord,
) -> Result<bool, WeftonError> {
    if filed_answer_base(task).is_none() {
        return Ok(false);
    }
    let mut patch = BTreeMap::new();
    if !finish(tasks, task, "system:wefton", Finish::Answer, &mut patch)? {
        return Ok(false);
    }
    task.fields.extend(patch);
    Ok(true)
}

enum ReviewGate {
    FreshPass,
    AlreadyWaived,
    DeliveredUnreviewed(String),
    Suppressed(String),
    Waived(String),
}

/// A queued or running review is outstanding work; do not silently discard it.
fn outstanding_review(
    tasks: &TaskLifecycle,
    task_id: &str,
    project: &str,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let store = tasks._state.store();
    let task = load_stored(tasks, task_id)?;
    let finished = |request: &str| -> Result<bool, WeftonError> {
        wefton_feature_ports::task_wait::review_request_finished(
            store, &task, project, task_id, request,
        )
    };
    // Assignment writes the outbox before the message and run. A crash in
    // between must not let close silently discard the pending review.
    let Bounded::Complete(pending) = store.list_bounded(
        "review-outbox",
        &|row| {
            field_is(row, "projectId", project)
                && field_is(row, "task", task_id)
                && field_is(row, "state", "pending")
        },
        256,
        20_000,
    )?
    else {
        return Err(invalid("review outbox scan limit"));
    };
    for row in pending {
        let Some(JsonValue::String(request)) = row.fields.get("request") else {
            return Ok(true);
        };
        if !finished(request)? {
            return Ok(true);
        }
    }
    let Bounded::Complete(runs) = store.list_bounded(
        "runs",
        &|run| {
            field_is(run, "projectId", project)
                && field_is(run, "taskId", task_id)
                && matches!(run.fields.get("status"), Some(JsonValue::String(status)) if status.eq_ignore_ascii_case("queued") || status.eq_ignore_ascii_case("running"))
        },
        256,
        20_000,
    )? else {
        return Err(invalid("review run scan limit"));
    };
    for run in runs {
        let Some(JsonValue::String(request)) = run.fields.get("requestMessageId") else {
            continue;
        };
        let Some(message) = store.get("messages", request)? else {
            continue;
        };
        if field_is(&message, "task_id", task_id)
            && matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&JsonValue::String("review_request".into())))
            && !finished(request)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn waiver_forbidden(task_id: &str, project_id: &str, holder: Option<&str>) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("taskId".to_string(), JsonValue::String(task_id.to_string()));
    details.insert(
        "reason".into(),
        JsonValue::String("task_close_waive_forbidden".into()),
    );
    details.insert(
        "leaderId".into(),
        holder.map_or(JsonValue::Null, |id| JsonValue::String(id.to_string())),
    );
    // A released, expired or replaced leader lands here: the sentence
    // names who leads now (or how to ask when nobody does), through the
    // one shared ask path, shaped like the other leader refusals.
    let ask = wefton_policy_rules::lead::ask_leader_hint(holder, Some(project_id));
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!(
            "Only a person or the current leader may waive task review for {task_id} in project {project_id} / 只有本人或專案 {project_id} 的負責人可免除任務 {task_id} 的審查。 {ask}"
        ),
        details,
    }
}

fn require_waiver_authority(
    tasks: &TaskLifecycle,
    actor: &str,
    task_id: &str,
    project_id: &str,
) -> Result<(), WeftonError> {
    if is_human(actor) {
        return Ok(());
    }
    // Who may waive: a person, or the agent that holds this project's
    // living leader lease at this moment. The holder is read under the
    // close's project lock, which the lease writes take too, so the
    // check and the waiver's commit are one transaction: a release or
    // transfer between them is impossible. A static `leader` role (or a
    // released, expired or replaced holder) never passes. An
    // unverifiable holder fails closed; a person never needs the lookup.
    let holder = tasks._agents.current_leader(project_id).ok().flatten();
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: holder.as_deref(),
    }) {
        return Ok(());
    }
    if let Some(error) =
        super::super::codec::expired_lease_refusal(tasks, project_id, actor, "task close")
    {
        return Err(error);
    }
    Err(waiver_forbidden(task_id, project_id, holder.as_deref()))
}

fn suppressed_review_mode(
    tasks: &TaskLifecycle,
    stored: &wefton_state_ports::store::StoredRecord,
) -> Result<Option<String>, WeftonError> {
    let project_id = match stored.fields.get("projectId") {
        Some(JsonValue::String(project)) => project.clone(),
        _ => return Ok(None),
    };
    let policy = tasks
        .machine_store()
        .get("projects", &project_id)?
        .and_then(|record| record.fields.get("policy").cloned())
        .unwrap_or(JsonValue::Null);
    let mode = wefton_mods::task_review(&policy, stored.fields.get("mod")).mode;
    match mode.as_str() {
        "off" => Ok(Some("off".to_string())),
        "t3-only" => {
            let tier = match stored.fields.get("tier") {
                Some(JsonValue::String(tier)) => tier.as_str(),
                _ => "",
            };
            let instructions = stored.fields.contains_key("instructionFileChanges");
            Ok(if tier == "T3" || instructions {
                None
            } else {
                Some("t3-only".to_string())
            })
        }
        // An escalated fix loop (needs_owner) never suppresses review: the
        // owner closes with an explicit --waive-review instead.
        _ => Ok(None),
    }
}

fn close_review_gate(
    tasks: &TaskLifecycle,
    stored: &wefton_state_ports::store::StoredRecord,
    task_id: &str,
    actor: &str,
    waive_reason: Option<&str>,
    live: Option<&str>,
) -> Result<(ReviewGate, bool), WeftonError> {
    if let Some(wait) = wefton_feature_ports::task_wait::repair_wait(stored) {
        let project = decode_record(stored)?.project_id;
        let (message, _) = wefton_feature_ports::task_wait::review_statement(
            &wait,
            task_id,
            Some(stored),
            &project,
            Some(actor),
            &|| None,
        );
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message,
            details: [
                (
                    "reason".into(),
                    JsonValue::String("repair_confirmation_pending".into()),
                ),
                ("screen".into(), JsonValue::Bool(true)),
            ]
            .into(),
        });
    }
    if let Some(reason) = waive_reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
    {
        let project = decode_record(stored)?.project_id;
        require_waiver_authority(tasks, actor, task_id, &project)?;
        return Ok((ReviewGate::Waived(reason.to_string()), live.is_some()));
    }
    if wefton_feature_ports::messages::review_waiver_for_current(&stored.fields).is_some() {
        return Ok((ReviewGate::AlreadyWaived, live.is_some()));
    }
    if let wefton_feature_ports::task_wait::ReviewWait::DeliveredUnreviewed(skip) =
        wefton_feature_ports::task_wait::review_situation(tasks._state.store(), stored)?
    {
        return Ok((
            ReviewGate::DeliveredUnreviewed(skip.reason().to_string()),
            live.is_some(),
        ));
    }
    if let Some(mode) = suppressed_review_mode(tasks, stored)? {
        return Ok((ReviewGate::Suppressed(mode), live.is_some()));
    }
    let current = live.or_else(|| match stored.fields.get("tip") {
        Some(JsonValue::String(tip)) => Some(tip.as_str()),
        _ => None,
    });
    let freshness = wefton_feature_ports::review_freshness::compare(&stored.fields, current);
    if freshness.state() == "fresh" {
        return Ok((ReviewGate::FreshPass, live.is_some()));
    }
    let review_state =
        if wefton_feature_ports::review_freshness::selected_pass(&stored.fields).is_none() {
            "none"
        } else {
            freshness.state()
        };
    let task = decode_record(stored)?;
    let mut data = BTreeMap::new();
    data.insert("taskId".to_string(), JsonValue::String(task.id.clone()));
    data.insert(
        "reason".into(),
        JsonValue::String("task_close_review_required".into()),
    );
    data.insert("reviewState".into(), JsonValue::String(review_state.into()));
    audit_task_details(
        tasks,
        actor,
        "task.close.refused",
        &task,
        &JsonValue::Object(data),
    )?;
    let mut details = BTreeMap::new();
    details.insert("taskId".to_string(), JsonValue::String(task.id.clone()));
    details.insert(
        "state".to_string(),
        JsonValue::String(state_text(&task.state).to_string()),
    );
    details.insert(
        "reason".into(),
        JsonValue::String("task_close_review_required".into()),
    );
    details.insert("reviewState".into(), JsonValue::String(review_state.into()));
    Err(WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "task {task_id} REPORTED has no fresh PASS review (review state: {review_state}); run `review assign` then `review verify`, or wait for the review to finish / 任務 {task_id} 已回報但沒有最新的 PASS 審查（審查狀態：{review_state}）；請執行 `review assign` 再執行 `review verify`，或等待審查完成"
        ),
        details,
    })
}

/// A forced cancel refuses what a drop refuses: work already
/// promoted to main, and a member of a batch in state `publishing`
/// whose work is being taken in at this moment (the promotion may
/// already have moved main). The caller names the one command that
/// finishes a stale promotion.
fn refuse_cancelled_promotion(
    _tasks: &TaskLifecycle,
    stored: &wefton_state_ports::store::StoredRecord,
    project_id: &str,
    _task_id: &str,
) -> Result<(), WeftonError> {
    let store = _tasks._state.store();
    if let Some(batch) = super::promoted_batch_of(store, project_id, stored, _task_id)? {
        let mut error = refuse_detail(
            ErrorCode::Conflict,
            format!(
                "task {_task_id} is already promoted to main in batch {} and cannot be force-cancelled: merged work stays merged, close it as done instead / 任務 {_task_id} 已在批次 {} 併入 main，無法強制取消：已合併的工作予以保留，請改以完成關閉",
                batch.id, batch.id,
            ),
            "reason",
            JsonValue::String("task_close_refused_promoted".to_string()),
        );
        error
            .details
            .insert("batch".into(), JsonValue::String(batch.id));
        return Err(error);
    }
    if let Some(batch) = super::publishing_batch_of(store, project_id, _task_id)? {
        let mut error = refuse_detail(
            ErrorCode::Conflict,
            format!(
                "task {_task_id} cannot be force-cancelled: its work is being taken in at this moment (batch {batch}); try again / 任務 {_task_id} 無法強制取消：其工作此刻正在併入（批次 {batch}），請稍後再試",
            ),
            "reason",
            JsonValue::String("task_close_refused_publishing".to_string()),
        );
        error
            .details
            .insert("batch".into(), JsonValue::String(batch));
        return Err(error);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(in super::super) fn close_task_extra(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _reason: Option<&str>,
    _force: bool,
    _waive_reason: Option<&str>,
    _answer_seat: Option<&str>,
    mut cleanup: impl FnMut(CloseGitCleanup<'_>) -> Result<CloseGitCleanupDone, WeftonError>,
    extra_changes: &[wefton_state_ports::store::AuditedChange],
) -> Result<TaskRecord, WeftonError> {
    let mut close = |attempt: &mut wefton_state_ports::store::WriteAttempt| {
        close_attempt(
            _tasks,
            _task_id,
            _actor,
            _reason,
            _force,
            _waive_reason,
            _answer_seat,
            &mut cleanup,
            extra_changes,
            attempt,
        )
    };
    if extra_changes.is_empty() {
        wefton_state_ports::store::again_on_conflict(_tasks._state.store(), close)
    } else {
        // One attempt: the caller (close_sequence) owns the anchor and
        // prepares it again while a rival chain move takes its number.
        close(&mut Default::default())
    }
}

#[allow(clippy::too_many_arguments)]
fn close_attempt(
    _tasks: &TaskLifecycle,
    _task_id: &str,
    _actor: &str,
    _reason: Option<&str>,
    _force: bool,
    _waive_reason: Option<&str>,
    _answer_seat: Option<&str>,
    cleanup: impl FnOnce(CloseGitCleanup<'_>) -> Result<CloseGitCleanupDone, WeftonError>,
    extra_changes: &[wefton_state_ports::store::AuditedChange],
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    let closer = super::super::close_gate::close_actor(_tasks, _task_id, _actor)?;
    let project_id = decode_record(&load_stored(_tasks, _task_id)?)?.project_id;
    if let Some(record) = _tasks.machine_store().get("projects", &project_id)? {
        wefton_state_ports::store::review_mode_migration::migrate_review_mode(
            _tasks.report_root.as_ref(),
            record,
        )?;
    }
    let _lock = project_lock(_tasks, &project_id)?;
    let stored = load_stored(_tasks, _task_id)?;
    let task = decode_record(&stored)?;
    super::super::close_gate::require_same_project(_task_id, closer.as_deref(), &task.project_id)?;
    if let Some(error) = expired_lease_refusal(_tasks, &project_id, _actor, "task close") {
        return Err(error);
    }
    if _answer_seat.is_some()
        && matches!(task.state, TaskState::Done)
        && stored.fields.get("answerNoChange") == Some(&JsonValue::Bool(true))
    {
        return Ok(task);
    }
    // "Waive again" on a DONE task: the row's waiver is missing,
    // stale or unproven, and the same close command rewrites it with
    // fresh proof below. It moves nothing else, so it abandons no
    // review and answers no check.
    let rewaiving = matches!(task.state, TaskState::Done)
        && _waive_reason
            .map(str::trim)
            .is_some_and(|reason| !reason.is_empty());
    let pending_review = !_force
        && !rewaiving
        && wefton_feature_ports::messages::review_waiver_for_current(&stored.fields).is_none()
        && outstanding_review(_tasks, _task_id, &project_id)?;
    let note_pending = |mut error: WeftonError| {
        if pending_review {
            error.message.push_str("; a queued or unsettled review will be abandoned: confirm with task close --force / 尚有排隊中或尚未結算的審查將被捨棄；請以 task close --force 確認");
            error
                .details
                .insert("pendingReview".into(), JsonValue::Bool(true));
        }
        error
    };
    // A forced close abandons a split review whose repair export cannot be
    // completed; it must not publish the unreviewed work as DONE.
    let cancel_export_wait = _force
        && _waive_reason.is_none_or(|reason| reason.trim().is_empty())
        && matches!(task.state, TaskState::Reported)
        && stored.fields.contains_key("reviewPartsRevision")
        && stored.fields.get("reviewPartsRevision") == stored.fields.get("reportRevision")
        && (matches!(stored.fields.get("reviewExportReask"), Some(JsonValue::Object(waiting)) if !waiting.is_empty())
            || matches!(stored.fields.get("reviewPartVerdicts"), Some(JsonValue::Object(parts)) if parts.values().any(|part| matches!(part, JsonValue::Object(fields) if !fields.contains_key("repairEvidence")))));
    if !rewaiving
        && ((matches!(task.state, TaskState::Reported) && !cancel_export_wait)
            || (!_force
                && stored
                    .fields
                    .contains_key(wefton_feature_ports::required_checks::RETURN)))
    {
        super::check_required(_tasks, &stored, &project_id).map_err(note_pending)?;
    }
    // A forced cancel ends like a drop: promoted work stays merged, and
    // a member of a batch in state `publishing` is refused while its
    // work is being taken in. The check stands under the same lock as
    // the close's commit.
    let force_cancels = cancel_export_wait
        || (_force && matches!(task.state, TaskState::Assigned | TaskState::InProgress))
        || (_force
            && matches!(task.state, TaskState::Ready | TaskState::Pending)
            && task.report_revision == 0);
    if force_cancels {
        refuse_cancelled_promotion(_tasks, &stored, &project_id, _task_id)?;
    }

    // Closing a REPORTED task finishes it as done, so the review requirement
    // applies here; the force-cancel path below is unchanged.
    let fixed = if matches!(task.state, TaskState::Reported) && !cancel_export_wait {
        fixed_review_tip(_tasks._state.store(), &stored).map_err(note_pending)?
    } else {
        None
    };
    let live = if cancel_export_wait || fixed.is_some() {
        None
    } else {
        live_tip(_tasks, &stored).map_err(note_pending)?
    };
    // On Windows the sealed-candidate check keeps its base position first:
    // an unconfirmed candidate (or a candidate tip with no fresh PASS) refuses
    // with the platform reason before the review gate runs.
    #[cfg(windows)]
    let candidate = if matches!(task.state, TaskState::Reported)
        && !cancel_export_wait
        && (matches!(
            stored.fields.get("winCandidate"),
            Some(JsonValue::Object(_))
        ) || wefton_feature_ports::CheckError::into_result(report_guard::writer(
            _tasks, &task,
        ))?
        .is_some())
    {
        let candidate = report_guard::native::verified(_tasks, &task, &stored)?;
        wefton_feature_ports::review_freshness::compare(&stored.fields, Some(&candidate.tip))
            .require_fresh()?;
        Some(candidate)
    } else {
        None
    };
    let (gate, live_present) = if matches!(task.state, TaskState::Reported) && !cancel_export_wait {
        let (gate, live_present) = close_review_gate(
            _tasks,
            &stored,
            _task_id,
            _actor,
            _waive_reason,
            fixed.or(live.as_deref()),
        )
        .map_err(note_pending)?;
        (Some(gate), live_present && fixed.is_none())
    } else if rewaiving {
        require_waiver_authority(_tasks, _actor, _task_id, &project_id)?;
        (
            Some(ReviewGate::Waived(
                _waive_reason.unwrap_or_default().trim().to_owned(),
            )),
            live.is_some(),
        )
    } else {
        (None, live.is_some())
    };
    if pending_review {
        return Err(refuse_detail(
            ErrorCode::Conflict,
            "A queued or unsettled review will be abandoned. Confirm with task close --force / 尚有排隊中或尚未結算的審查將被捨棄；請以 task close --force 確認".into(),
            "reason",
            JsonValue::String("task_close_review_pending".into()),
        ));
    }
    let mut audit = Vec::new();
    let mut patch = BTreeMap::new();
    let waiving = matches!(gate, Some(ReviewGate::Waived(_)));
    let review_id = if matches!(gate, Some(ReviewGate::FreshPass)) {
        wefton_feature_ports::review_freshness::selected_pass(&stored.fields)
            .and_then(|row| wefton_feature_ports::required_checks::string(row, "id"))
            .map(str::to_owned)
    } else {
        None
    };
    let mut completed = false;
    let mut observed = None;
    if matches!(task.state, TaskState::Reported) && !cancel_export_wait {
        if let Some(head) = live.as_deref()
            && record_text(&stored, "tip")
                .or_else(|| record_text(&stored, "assignedBase"))
                .is_some_and(|tip| tip != head)
        {
            if !waiving {
                let assign =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                        .arg(_task_id)
                        .flag("project", &project_id);
                return Err(refuse_detail(
                    ErrorCode::Conflict,
                    format!(
                        "The worker tip changed to {head}. Review the current work with {assign} / 工人提交已變更，請重新審查"
                    ),
                    "reason",
                    JsonValue::String("task_close_report_changed".into()),
                ));
            }
            // A fresh, authorized waiver follows the live tip. Invalidate the
            // old PASS and recheck required evidence on that exact revision.
            let current = observed.insert(stored.clone());
            audit.extend(wefton_feature_ports::review_freshness::observe(
                current, _actor, head,
            )?);
            super::check_required(_tasks, current, &project_id)?;
        }
        completed = finish(
            _tasks,
            observed.as_ref().unwrap_or(&stored),
            _actor,
            if waiving {
                Finish::Waive
            } else {
                Finish::Close
            },
            &mut patch,
        )?;
    }
    if let Some(ReviewGate::Waived(reason)) = &gate {
        // An identical retry must still finish stopping the review, but
        // never mint a second waiver or change its proof time.
        if !completed
            && observed.is_none()
            && wefton_feature_ports::messages::review_waiver_for_current(&stored.fields)
                == Some((_actor, reason.as_str()))
        {
            return Ok(task);
        }
        let at = stamp(_tasks)?;
        let revision = stored
            .fields
            .get("reportRevision")
            .cloned()
            .unwrap_or(JsonValue::Null);
        let tip = observed
            .as_ref()
            .unwrap_or(&stored)
            .fields
            .get("tip")
            .cloned()
            .unwrap_or(JsonValue::Null);
        audit.push(super::drop_obligation(
            _actor,
            "task.close.waive",
            &project_id,
            _task_id,
            stored.version,
            BTreeMap::from([
                ("taskId".into(), JsonValue::String(task.id.clone())),
                ("waiveReason".into(), JsonValue::String(reason.clone())),
                ("reportRevision".into(), revision.clone()),
                ("tip".into(), tip.clone()),
                ("at".into(), at.clone()),
            ]),
        )?);
        put(
            &mut patch,
            "reviewWaiver",
            JsonValue::Object(BTreeMap::from([
                ("reason".into(), JsonValue::String(reason.clone())),
                ("by".into(), JsonValue::String(_actor.into())),
                ("at".into(), at.clone()),
                ("reportRevision".into(), revision),
                ("tip".into(), tip),
            ])),
        );
        put(&mut patch, "updatedAt", at);
    }
    // A forced cancel marks its starts like a drop does: a start that
    // races the close ends its own child when it reads the task again.
    let force_mark = force_cancels.then(|| stamp(_tasks)).transpose()?;
    if cancel_export_wait {
        put_state(_tasks, &mut patch, "CANCELLED")?;
        put(
            &mut patch,
            "closeNote",
            JsonValue::String(format!("closed by {_actor} (forced)")),
        );
        if let Some(mark) = &force_mark {
            put(&mut patch, "forceCancelledAt", mark.clone());
        }
    } else if completed {
        // FreshPass always carries a review id; the last arm is unreachable.
        let note = if let Some(id) = &review_id {
            format!("closed by {_actor} after review {id} passed")
        } else {
            match &gate {
                Some(ReviewGate::Waived(reason)) => {
                    format!("closed by {_actor} with review waiver: {reason}")
                }
                Some(ReviewGate::DeliveredUnreviewed(reason)) => {
                    format!("closed by {_actor}; review not required ({reason})")
                }
                Some(ReviewGate::Suppressed(mode)) => {
                    format!("closed by {_actor}; review not required (mode {mode})")
                }
                _ => format!("closed by {_actor} without further review"),
            }
        };
        let note = match wefton_contracts::review_wait::instruction_note(&stored.fields) {
            Some(changed) => format!("{note}; {changed}"),
            None => note,
        };
        put(&mut patch, "closeNote", JsonValue::String(note));
    } else if waiving {
        // Only the waiver changes. The report remains open for promotion.
    } else if let Some(answer_seat) = _answer_seat
        && matches!(task.state, TaskState::Assigned | TaskState::InProgress)
    {
        use wefton_feature_ports::messages::SeatCommitState;
        let failure = matches!(stored.fields.get("workerReportFailure"), Some(JsonValue::String(reason)) if matches!(reason.as_str(), "worker_report_missing" | "worker_complete_tip_missing"));
        let turn = match stored.fields.get("workerTurnReplies") {
            Some(JsonValue::Array(rows)) => match rows.last() {
                Some(JsonValue::Object(fields)) if matches!(fields.get("reply"), Some(JsonValue::String(reply)) if !reply.trim().is_empty()) => {
                    match fields.get("turnId") {
                        Some(JsonValue::String(turn)) if !turn.is_empty() && turn.len() <= 128 => {
                            Some(turn.as_str())
                        }
                        _ => None,
                    }
                }
                _ => None,
            },
            _ => None,
        };
        let notified = if let (Some(turn), Some(JsonValue::String(id))) =
            (turn, stored.fields.get("workerReportNoticeId"))
        {
            _tasks._state.store().get("messages", id)?.is_some_and(|message| {
                field_is(&message, "task_id", _task_id)
                    && field_is(&message, "from", answer_seat)
                    && matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if body.get("answerTurn") == Some(&JsonValue::String(turn.into())))
            })
        } else {
            false
        };
        if !field_is(&stored, "assignee", answer_seat)
            || !failure
            || !notified
            || !matches!(
                super::seat_commit_state(_tasks, _task_id)?,
                SeatCommitState::Unchanged(_)
            )
        {
            return Err(refuse_detail(ErrorCode::Conflict,
                "The answer cannot be confirmed: a saved unregistered reply and a clean unchanged worktree are required / 無法確認答案：需要已儲存的未登記回覆及乾淨且未變更的工作區".into(),
                "reason", JsonValue::String("task_answer_unconfirmed".into())));
        }
        finish(_tasks, &stored, _actor, Finish::Close, &mut patch)?;
        put(&mut patch, "answerNoChange", JsonValue::Bool(true));
        put(
            &mut patch,
            "closeNote",
            JsonValue::String(format!("closed by {_actor}: answer, no change")),
        );
    } else if _force && matches!(task.state, TaskState::Assigned | TaskState::InProgress) {
        put_state(_tasks, &mut patch, "CANCELLED")?;
        put(
            &mut patch,
            "closeNote",
            JsonValue::String(format!("closed by {_actor} (forced)")),
        );
        if let Some(mark) = &force_mark {
            put(&mut patch, "forceCancelledAt", mark.clone());
        }
    } else if _force
        && matches!(task.state, TaskState::Ready | TaskState::Pending)
        && task.report_revision == 0
    {
        // A task nobody has started (no report yet) can be cancelled.
        put_state(_tasks, &mut patch, "CANCELLED")?;
        put(
            &mut patch,
            "closeNote",
            JsonValue::String(format!("closed by {_actor} (forced)")),
        );
        if let Some(mark) = &force_mark {
            put(&mut patch, "forceCancelledAt", mark.clone());
        }
    } else {
        let mut details = BTreeMap::new();
        details.insert(
            "taskId".to_string(),
            JsonValue::String(_task_id.to_string()),
        );
        details.insert(
            "state".to_string(),
            JsonValue::String(state_text(&task.state).to_string()),
        );
        if matches!(
            stored.fields.get("partialReport"),
            Some(JsonValue::Object(_))
        ) {
            details.insert(
                "reason".into(),
                JsonValue::String("task_close_partial_requires_force".into()),
            );
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "A partial report can be closed as cancelled with task close --force / 部分報告可用 task close --force 關閉為已取消".into(),
                details,
            });
        }
        details.insert(
            "reason".to_string(),
            JsonValue::String("task_close_not_reported".to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: format!(
                "task {_task_id} is {}; close is only for REPORTED tasks (report it with task report, or pass --force to close an unstarted READY/PENDING task or an ASSIGNED/IN_PROGRESS task as cancelled) / 任務 {_task_id} 目前為 {}；close 僅適用於 REPORTED 任務（請以 task report 回報，或以 --force 將未開始的 READY/PENDING 任務或 ASSIGNED/IN_PROGRESS 任務關閉為已取消）",
                state_text(&task.state),
                state_text(&task.state)
            ),
            details,
        });
    }
    #[cfg(windows)]
    let live_present = live_present && candidate.is_none();
    let freshness_tip = if matches!(task.state, TaskState::Reported)
        && review_id.is_some()
        && matches!(gate, Some(ReviewGate::FreshPass))
        && live_present
    {
        let tip = live_tip(_tasks, &stored)?;
        wefton_feature_ports::review_freshness::compare(&stored.fields, tip.as_deref())
            .require_fresh()?;
        tip
    } else {
        None
    };
    cleanup(CloseGitCleanup {
        _tasks,
        #[cfg(windows)]
        candidate,
    })?;
    put(&mut patch, "reviewCopy", JsonValue::Null);
    let mut updated = load_stored(_tasks, _task_id)?;
    if updated.version != stored.version {
        // Cleanup may detach the copy and update its timestamp. A change to
        // any other field requires a fresh authority and close decision.
        let binding = |field: &String| !matches!(field.as_str(), "reviewCopy" | "updatedAt");
        let copy_unchanged_or_detached = matches!(
            updated.fields.get("reviewCopy"),
            None | Some(JsonValue::Null)
        ) || updated.fields.get("reviewCopy")
            == stored.fields.get("reviewCopy");
        if !copy_unchanged_or_detached
            || !updated
                .fields
                .iter()
                .filter(|(field, _)| binding(field))
                .eq(stored.fields.iter().filter(|(field, _)| binding(field)))
        {
            let read = wefton_state_ports::store::ReadRow {
                collection: TASKS.into(),
                id: _task_id.into(),
                version: Some(stored.version),
            };
            return attempt.write(Err(read.changed()));
        }
    }
    if let Some(current) = observed {
        updated.fields = current.fields;
    }
    if let Some(tip) = freshness_tip.as_deref() {
        audit.extend(wefton_feature_ports::review_freshness::observe(
            &mut updated,
            _actor,
            tip,
        )?);
    }
    if waiving {
        require_waiver_authority(_tasks, _actor, _task_id, &project_id)?;
    }
    if patch.contains_key("state") || waiving {
        wefton_contracts::review_wait::end_review_wait(&mut updated.fields);
    }
    updated.fields.extend(patch);
    let result = decode_record(&updated)?;
    let mut data = BTreeMap::new();
    data.insert("taskId".to_string(), JsonValue::String(result.id.clone()));
    data.insert(
        "reason".to_string(),
        _reason
            .filter(|reason| !reason.trim().is_empty())
            .map_or(JsonValue::Null, |reason| {
                JsonValue::String(reason.to_string())
            }),
    );
    data.insert(
        "note".to_string(),
        result
            .close_note
            .clone()
            .map_or(JsonValue::Null, JsonValue::String),
    );
    if let Some(id) = review_id {
        data.insert("reviewId".into(), JsonValue::String(id));
    }
    data.insert("gate".into(), JsonValue::String("B6".into()));
    data.insert("actor".into(), JsonValue::String(_actor.to_string()));
    data.insert(
        "before".into(),
        JsonValue::String(state_text(&task.state).into()),
    );
    data.insert(
        "after".into(),
        JsonValue::String(state_text(&result.state).into()),
    );
    attempt.write(super::super::n01_audit::commit_close(
        _tasks,
        updated,
        _actor,
        &result,
        data,
        extra_changes,
        audit,
    ))?;
    decode_record(&load_stored(_tasks, _task_id)?)
}

#[test]
fn waiver_refusal_explains_the_decision_in_both_languages() {
    for holder in [None, Some("lead")] {
        let error = waiver_forbidden("task_1", "project_1", holder);
        assert!(
            error
                .message
                .contains("Only a person or the current leader may waive task review")
        );
        assert!(
            error
                .message
                .contains("只有本人或專案 project_1 的負責人可免除任務 task_1 的審查")
        );
    }
}
