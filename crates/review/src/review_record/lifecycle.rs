use sha2::{Digest, Sha256};
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::{ContextPolicy, MessageType};
use wefton_feature_ports::CheckError;
use wefton_feature_ports::notice_policy::send_addressed_user_notice;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{AuditedChange, StorePort, StoredRecord};

use super::{
    PatchReturnOutcome, PatchSkip, RecordOutcome, RecordRequest, ReviewRecorder, StoredReview,
};
use crate::review::fix_loop::{rework_limit_notice, rework_request};
use crate::review::ledger::{
    AcceptanceTests, Grader, IdentitySnapshot, REVIEW_RECORDS_COLLECTION, ReviewPurpose,
    SignedReview, encode_stored_review, verdict_changes,
};
use crate::review::rework_round::{LeaderTellReason, ReworkDispatch, ReworkRound};
use crate::review_assign::err_with_reason;
use crate::review_assign::lifecycle::{
    Fields, PolicyReview, RefusalContext, fields, nullable, number, obligation, policy,
    project_lock, replace, require_report, review_lock, reviewer, selection, string, task, text,
    unsigned, warning_name, wire, worker,
};
use crate::review_copy::binding::{parse_stored_copy, task_timestamp};
use crate::review_copy::{CopyRemovalReason, remove_review_copy, review_copy_project_id};

pub(crate) fn stable_id(prefix: &str, key: &str) -> String {
    let hash = Sha256::digest(key.as_bytes());
    let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}_{hex}")
}

fn request_error(reason: &str, message: &str) -> WeftonError {
    err_with_reason(ErrorCode::Conflict, message, reason)
}
fn check_replay(
    review: &StoredReview,
    counted_as_pass: bool,
    get: impl FnOnce(&str, &str) -> Result<Option<StoredRecord>, WeftonError>,
) -> Result<bool, CheckError> {
    let Some(existing) = get(REVIEW_RECORDS_COLLECTION, &review.id)? else {
        return Ok(false);
    };
    let mut replay = encode_stored_review(review);
    if let Some(at) = existing.fields.get("at") {
        replay.insert("at".into(), at.clone());
    }
    if let Some(independence) = existing.fields.get("independence") {
        replay.insert("independence".into(), independence.clone());
    }
    let mut comparable = existing.fields.clone();
    // A record from before the mark has none, and cannot disagree with it.
    if comparable
        .get("countedAsPass")
        .is_some_and(|mark| mark != &JsonValue::Bool(counted_as_pass))
    {
        return Err(CheckError::refused(
            &comparable,
            request_error(
                "review_verdict_conflict",
                "a different verdict is already recorded for this request",
            ),
        ));
    }
    for key in [
        "outcome",
        "repair",
        "repairRefused",
        "repairError",
        "patchSkip",
        "reviewedOid",
        "reviewerModel",
        "reviewer_tier",
        "author_tier",
        "advisory",
        "countedAsPass",
        // The first channel is immutable. A retry can come from a
        // different channel without changing any verdict evidence.
        "entrySource",
    ] {
        comparable.remove(key);
    }
    if let Some(artifact) = comparable.get_mut("artifact") {
        *artifact = super::repair::unbound_artifact(artifact);
    }
    if comparable.get("verdict") != replay.get("verdict")
        || comparable.get("summary") != replay.get("summary")
    {
        return Err(CheckError::refused(
            &comparable,
            request_error("review_findings_conflict", "review findings conflict"),
        ));
    }
    if comparable != replay {
        return Err(CheckError::refused(
            &comparable,
            request_error(
                "review_verdict_conflict",
                "a different verdict is already recorded for this request",
            ),
        ));
    }
    Ok(true)
}

fn match_current(
    store: &dyn StorePort,
    project: &str,
    task: &StoredRecord,
    request: &RecordRequest,
) -> Result<StoredRecord, CheckError> {
    let assigned = string(&task.fields, "reviewRequestMessageId");
    let part_request = crate::review::parts::part_request(
        &task.fields,
        &request.reviewer_agent_id,
        request.request_message_id.as_deref(),
    )?;
    let id = part_request.as_deref().or(assigned);
    let mismatch = || {
        CheckError::refused(
            task,
            request_error(
                "review_request_mismatch",
                "review request does not match this task and reviewer",
            ),
        )
    };
    let row = store
        .get("messages", id.ok_or_else(mismatch)?)?
        .ok_or_else(mismatch)?;
    let body = row
        .fields
        .get("body")
        .and_then(fields)
        .ok_or_else(mismatch)?;
    if string(&row.fields, "project_id") != Some(project)
        || string(&row.fields, "to") != Some(request.reviewer_agent_id.as_str())
        || string(&row.fields, "task_id") != Some(task.id.as_str())
        || string(body, "taskId") != Some(task.id.as_str())
        || string(body, "kind") != Some("review_request")
    {
        return Err(mismatch());
    }
    if unsigned(body, "reportRevision")
        != Some(unsigned(&task.fields, "reportRevision").unwrap_or(1))
    {
        return Err(CheckError::refused(
            &row,
            request_error(
                "review_request_stale",
                "review request is for an earlier report revision",
            ),
        ));
    }
    // Incomplete or malformed parts sets fail closed here as
    // well, so a single-entry manifest never matches via the legacy path.
    if crate::review::parts::parts_manifest_present(&task.fields)
        && crate::review::parts::parts_state(&task.fields).is_none()
    {
        return Err(CheckError::refused(
            task,
            request_error(
                "review_parts_incomplete",
                "review parts manifest is incomplete or invalid; all parts must be assigned before settlement / 審查分區清單不完整或無效；必須指派所有分區後才能結算",
            ),
        ));
    }
    let legacy_match = Some(row.id.as_str()) == assigned
        && string(&task.fields, "reviewerAgentId") == Some(request.reviewer_agent_id.as_str());
    if !legacy_match {
        let part_match = crate::review::parts::parts_state(&task.fields).is_some_and(|state| {
            crate::review::parts::match_part(&state, &request.reviewer_agent_id, row.id.as_str())
                .is_some()
        });
        if !part_match {
            return Err(mismatch());
        }
    }
    if request
        .artifact
        .as_ref()
        .is_some_and(|artifact| body.get("artifact") != Some(artifact))
    {
        return Err(CheckError::refused(
            &row,
            request_error(
                "review_artifact_mismatch",
                "verdict artifact does not match the review request",
            ),
        ));
    }
    Ok(row)
}

pub(super) fn match_request(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
) -> Result<Option<String>, WeftonError> {
    let project = review_copy_project_id(&recorder._copies);
    let store = recorder._state.project_store(project)?;
    let task = task(store, project, &request.task_id)?;
    CheckError::into_result(match_current(store, project, &task, request)).map(|row| Some(row.id))
}

fn snapshot(policy: &PolicyReview, row: &StoredRecord) -> IdentitySnapshot {
    let runtime = string(&row.fields, "runtimePluginId")
        .map(wefton_contracts::runtime_list::aliases::canonical_runtime_id);
    let vendor = policy
        .vendor(row)
        .label()
        .map(wefton_contracts::runtime_list::vendor::VendorLabel::into_string);
    let effort = selection(row, "effort");
    let reason = (runtime.is_none() || vendor.is_none() || effort.is_none())
        .then(|| "identity_metadata_unresolved".into());
    IdentitySnapshot {
        identity: row.id.clone(),
        runtime,
        vendor,
        effort,
        reason,
        admitted_choice_id: string(&row.fields, "admittedChoiceId").map(str::to_owned),
    }
}

pub(super) fn record(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
) -> Result<RecordOutcome, WeftonError> {
    let project = review_copy_project_id(&recorder._copies);
    let store = recorder._state.project_store(project)?;
    let _review = review_lock(store, project)?;
    let outcome = record_under_review_lock(recorder, request)?;
    if outcome.recorded.is_none()
        && crate::review::parts::parts_state(&task(store, project, &request.task_id)?.fields)
            .is_some_and(|state| crate::review::parts::pending_parts(&state).is_empty())
    {
        return record_under_review_lock(recorder, request);
    }
    Ok(outcome)
}

pub(super) fn live_worker_tip(
    recorder: &ReviewRecorder,
    worker: &StoredRecord,
    task: &StoredRecord,
) -> Result<Option<String>, WeftonError> {
    if let Some(tip) = wefton_feature_ports::review_freshness::repair_tip(&task.fields) {
        return Ok(Some(tip.to_owned()));
    }
    let Some(git) = recorder._copies._git.as_ref() else {
        return Ok(None);
    };
    let Some(path) = crate::review_assign::lifecycle::worker_worktree(&worker.fields) else {
        return Ok(None);
    };
    if !recorder._state.filesystem().readable_dir(path)? {
        return Ok(None);
    }
    let whose = recorder._copies.seat_repo(path);
    git.head_commit(path, &whose).map(Some)
}

#[path = "settle.rs"]
mod settle;
pub(super) fn record_under_review_lock(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
) -> Result<RecordOutcome, WeftonError> {
    CheckError::into_result(record_under_review_lock_checked(recorder, request))
}

pub(super) fn record_under_review_lock_checked(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
) -> Result<RecordOutcome, CheckError> {
    record_under_review_lock_counted(recorder, request, false)
}

pub(super) fn record_under_review_lock_counted(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
    counted_as_pass: bool,
) -> Result<RecordOutcome, CheckError> {
    let project = review_copy_project_id(&recorder._copies);
    let store = recorder._state.project_store(project)?;
    let mut refused: Option<wefton_feature_ports::CheckRefusal> = None;
    let res = crate::review_assign::review_command(store, project, &request.task_id, false, || {
        refused = None;
        match settle::record_under_review_lock(recorder, request, counted_as_pass) {
            Ok(outcome) => Ok(outcome),
            Err(CheckError::Refused(r)) => {
                let error = r.error().clone();
                refused = Some(r);
                Err(error)
            }
            Err(CheckError::Machine(error)) => Err(error),
        }
    });
    match res {
        Ok(outcome) => Ok(outcome),
        Err(error) => match refused {
            Some(r) if r.error() == &error => Err(CheckError::Refused(r)),
            _ => Err(CheckError::Machine(error)),
        },
    }
}
#[cfg(windows)]
pub fn sealed_fail_matches(
    store: &dyn StorePort,
    task: &StoredRecord,
    revision: u64,
    tip: &str,
) -> Result<bool, WeftonError> {
    let Some(id) = string(&task.fields, "lastReworkReviewId") else {
        return Ok(false);
    };
    let Some(record) = store.get(REVIEW_RECORDS_COLLECTION, id)? else {
        return Ok(false);
    };
    if string(&record.fields, "verdict") != Some("FAIL")
        || unsigned(&record.fields, "report_revision") != Some(revision)
        || string(&record.fields, "reviewedOid") != Some(tip)
    {
        return Ok(false);
    }
    Ok(store.get("quality-events", id)?.is_some_and(|event| {
        string(&event.fields, "project_id") == string(&task.fields, "projectId")
            && string(&event.fields, "task_id") == Some(task.id.as_str())
            && string(&event.fields, "review_id") == Some(id)
    }))
}

pub(super) fn route_fail(
    recorder: &ReviewRecorder,
    task_id: &str,
    review: &StoredReview,
    max_rounds: u32,
) -> Result<(), WeftonError> {
    if review.verdict != Verdict::Fail {
        return Err(request_error(
            "review_verdict_invalid",
            "only FAIL verdicts can route rework",
        ));
    }
    let project = review_copy_project_id(&recorder._copies);
    let store = recorder._state.project_store(project)?;
    let current = task(store, project, task_id)?;
    if string(&current.fields, "lastReworkReviewId") != Some(review.id.as_str()) {
        return Err(request_error(
            "review_request_mismatch",
            "review is not the current recorded rework verdict",
        ));
    }
    let request_id = string(&current.fields, "reviewRequestMessageId").ok_or_else(|| {
        request_error("review_request_mismatch", "recorded rework has no request")
    })?;
    let message = store.get("messages", request_id)?.ok_or_else(|| {
        request_error(
            "review_request_mismatch",
            "recorded rework request is unavailable",
        )
    })?;
    let author = worker(store, project, &current)?;
    // The same round settle decided with, stored next to the verdict: it is
    // never counted anew, because the counters may have moved since (a
    // reopened loop, a reset round) and a limited round carries the stored
    // round, so its limitedness cannot be re-derived. Rows without a stored
    // decision restart the loop at the record entry, so it is always here.
    let round = crate::review_assign::decided_rework_round(&current.fields, &review.id, max_rounds)
        .ok_or_else(|| {
            err_with_reason(
                ErrorCode::IntegrityFailure,
                "a routed FAIL has no stored decision",
                "rework_decision_missing",
            )
        })?;
    let dispatch = send_rework(recorder, &current, &message, &author, review, &round)?;
    if !matches!(dispatch, ReworkDispatch::ToldLeader { .. }) {
        return Err(err_with_reason(
            ErrorCode::IntegrityFailure,
            "a routed FAIL must tell the leader",
            "rework_dispatch_mismatch",
        ));
    }
    Ok(())
}

fn neutralize_finding_value(value: &mut JsonValue) {
    match value {
        JsonValue::String(text) => {
            *text = crate::review::feedback::neutralize_embedded_directives(text)
        }
        JsonValue::Array(items) => items.iter_mut().for_each(neutralize_finding_value),
        JsonValue::Object(fields) => fields.values_mut().for_each(neutralize_finding_value),
        _ => {}
    }
}

/// Smallest agent id among
/// live `worker` agents in the project, excluding the current author, the
/// reviewer of record and the request sender.
fn select_fresh_worker(
    store: &dyn StorePort,
    project: &str,
    author_id: &str,
    reviewer_id: &str,
    sender: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let sender_id = sender.strip_prefix("agent:").unwrap_or(sender);
    let mut candidates: Vec<StoredRecord> = Vec::new();
    for row in store.list("agents", &|_| true)? {
        if string(&row.fields, "projectId") != Some(project)
            || string(&row.fields, "role") != Some("worker")
            || row.id == author_id
            || row.id == reviewer_id
            || row.id == sender_id
        {
            continue;
        }
        if matches!(string(&row.fields, "status"), Some("RETIRED")) {
            continue;
        }
        if row
            .fields
            .get("retiredAt")
            .is_some_and(|value| *value != JsonValue::Null)
        {
            continue;
        }
        if row.fields.get("revoked") == Some(&JsonValue::Bool(true)) {
            continue;
        }
        candidates.push(row);
    }
    candidates.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(candidates)
}

/// The leader hears of a hand-over at the moment it happens, with both seats,
/// so that its next words go to the one that now does the work.
fn tell_leader_of_hand_over(
    recorder: &ReviewRecorder,
    project: &str,
    task: &StoredRecord,
    from: &str,
    (old, new): (&str, &str),
    swap_key: &str,
) -> Result<(), WeftonError> {
    let (Some(delivery), Some(leader)) = (
        recorder.delivery.as_ref(),
        recorder._agents.current_leader(project)?,
    ) else {
        return Ok(());
    };
    let id = &task.id;
    let send = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
        .arg(new)
        .raw("\"<text>\"")
        .flag("task", id)
        .flag("project", project)
        .flag("actor", format!("agent:{leader}"));
    let message = format!(
        "Task {id} was handed from {old} to {new}. {old} no longer holds it: send your words to {new} with `{send}`.\n任務 {id} 已由 {old} 換給 {new}。{old} 已不再持有：指示請用上面的指令傳給 {new}。"
    );
    let key = format!("{swap_key}:leader");
    let input = EnvelopeInput {
        project_id: project.into(),
        from: from.into(),
        to: leader,
        message_type: MessageType::Info,
        body: [
            ("text".into(), text(&message)),
            ("kind".into(), text("worker_swap")),
            ("taskId".into(), text(id)),
            ("oldWorker".into(), text(old)),
            ("newWorker".into(), text(new)),
        ]
        .into(),
        idempotency_key: key.clone(),
        task_id: Some(id.clone()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(false),
        message_id: Some(stable_id("msg", &key)),
        context_policy: None,
    };
    send_addressed_user_notice(delivery.messages.as_ref(), &input)?;
    Ok(())
}

pub(super) fn append_limits(base: &mut String, task: &StoredRecord) {
    if let Some(brief) =
        string(&task.fields, "brief").or_else(|| string(&task.fields, "description"))
    {
        let mut in_limits = false;
        let mut limits = Vec::new();
        for line in brief.lines() {
            let trimmed = line.trim();
            let heading = trimmed.trim_start_matches('#').trim();
            let name = heading
                .split_once(':')
                .map_or(heading, |(name, _)| name)
                .trim();
            let is_limits = ["limits", "constraints"]
                .iter()
                .any(|field| name.eq_ignore_ascii_case(field));
            if !in_limits && is_limits {
                in_limits = true;
                limits.push(line);
            } else if in_limits {
                let next_field = (trimmed.starts_with('#') || heading.contains(':'))
                    && [
                        "goal",
                        "entries",
                        "acceptance",
                        "checks",
                        "report",
                        "tier",
                        "due",
                        "done",
                    ]
                    .iter()
                    .any(|field| name.eq_ignore_ascii_case(field));
                if next_field {
                    break;
                }
                limits.push(line);
            }
        }
        if !limits.is_empty() {
            base.push('\n');
            base.push_str(&crate::review::feedback::neutralize_embedded_directives(
                &limits.join("\n"),
            ));
        }
    }
}

fn send_rework(
    recorder: &ReviewRecorder,
    task: &StoredRecord,
    request: &StoredRecord,
    author: &StoredRecord,
    review: &StoredReview,
    round: &ReworkRound,
) -> Result<ReworkDispatch, WeftonError> {
    let delivery = recorder.delivery.as_ref().ok_or_else(|| {
        request_error(
            "review_recorder_inputs_missing",
            "review delivery is unavailable",
        )
    })?;
    let project = review_copy_project_id(&recorder._copies);
    let sender = string(&request.fields, "from")
        .ok_or_else(|| request_error("review_request_mismatch", "review request has no sender"))?;
    let mut summary = review.summary.clone().unwrap_or_default();
    let mut structured_findings = Vec::new();
    if let Some(event) = recorder
        ._state
        .project_store(project)?
        .get("quality-events", &review.id)?
        && matches!(event.fields.get("findings"), Some(JsonValue::Array(items)) if !items.is_empty())
    {
        let event = crate::review::ledger::decode_ledger_event(&event)?;
        let in_summary = crate::review::summary_findings::parse_summary_findings(
            &summary,
            &review.reviewer_agent_id,
            1,
        );
        for finding in &event.findings {
            let mut structured = crate::review::ledger::encode_finding(finding);
            neutralize_finding_value(&mut structured);
            structured_findings.push(structured);
            if in_summary.iter().any(|row| {
                row.location == finding.location
                    && row.text == finding.text
                    && row.evidence_ref == finding.evidence_ref
            }) {
                continue;
            }
            if !summary.is_empty() {
                summary.push('\n');
            }
            if finding.text.trim() == finding.evidence_ref.trim() {
                summary.push_str(&format!("Finding {}: {}", finding.id, finding.text));
            } else {
                summary.push_str(&crate::review::feedback::initial_rule_text(
                    &finding.id,
                    &finding.text,
                    &finding.evidence_ref,
                ));
            }
        }
    }
    let summary = summary.as_str();
    let max = round.limit();
    let global = round.global();
    // Shown to the worker: the number in this cycle, never the global next
    // to the per-cycle limit. Keys and the stored swap round keep the global.
    let cycle = round.cycle();
    let limited = round.is_limited();
    // Entering cycle round 3 swaps to a fresh worker in a new
    // conversation (exactly once per cycle). Rounds 1-2 stay with the author.
    // The handoff goes through the seat helper (one assignee writer, skipping
    // seats that hold open work); only the swap bookkeeping is patched here,
    // so FAIL counting in the task and the fix-loop record survives the swap.
    let mut swap_fresh: Option<StoredRecord> = None;
    let mut swap_old_worker: Option<String> = None;
    let mut swap_unavailable = false;
    let mut swap_earlier: Option<String> = None;
    if round.is_swap_round() {
        let store = recorder._state.project_store(project)?;
        let round3_key = round.swap_round_request_key(&task.id);
        let round3_id = stable_id("msg", &round3_key);
        // The swap guard is this verdict's own request key: a new verdict
        // always guards on its own key, whatever the counters say. Rows keyed
        // any older way are never looked up.
        let round3_sent = store.get("messages", &round3_id)?.is_some();
        if !round3_sent {
            let previous_swap = string(&task.fields, "reworkWorkerSwappedFrom").filter(|_| {
                round.swapped_this_cycle(
                    unsigned(&task.fields, "reworkWorkerSwapRound")
                        .and_then(|value| u32::try_from(value).ok()),
                )
            });
            // The seat that held the task when this verdict was recorded: the
            // seat move of a swap and its marker commit together, so a retry
            // that finds the seat moved but the marker missing completes the
            // marker instead of swapping again.
            let record_seat = string(&task.fields, "lastReworkSeat");
            let seat_moved = record_seat.as_ref().is_some_and(|seat| *seat != author.id);
            if let Some(old) = previous_swap {
                // A previous attempt already swapped in this cycle: keep the
                // current assignee, never swap twice in one cycle. The swap
                // notices are (re)sent below, so a stop between them loses
                // nothing; every send dedups on its id. The earlier-rounds
                // branch is the one the swap stored, not asked anew.
                swap_earlier = string(&task.fields, "reworkWorkerSwapEarlier").map(str::to_owned);
                swap_old_worker = Some(old.to_string());
                swap_fresh = Some(author.clone());
            } else if seat_moved {
                // The seat moved without its marker (only a hand plant can
                // split the one commit): complete the marker for the seat that
                // holds the task instead of swapping back.
                let marker = wefton_feature_ports::messages::SwapMarker {
                    from: record_seat.unwrap_or_default().to_string(),
                    review_id: review.id.clone(),
                    swap_round: global,
                };
                swap_earlier = delivery
                    .messages
                    .hand_task_to_seat(project, &task.id, &author.id, &marker)?;
                swap_old_worker = Some(marker.from.clone());
                swap_fresh = Some(author.clone());
            } else {
                let mut handed = None;
                for fresh in select_fresh_worker(
                    store,
                    project,
                    &author.id,
                    &review.reviewer_agent_id,
                    sender,
                )? {
                    // A seat that holds open work of its own is left alone.
                    // The seat move, the marker, the owner epoch, and the swap
                    // round commit together inside the hand-over.
                    let marker = wefton_feature_ports::messages::SwapMarker {
                        from: author.id.clone(),
                        review_id: review.id.clone(),
                        swap_round: global,
                    };
                    match delivery
                        .messages
                        .hand_task_to_seat(project, &task.id, &fresh.id, &marker)
                    {
                        Ok(earlier) => {
                            swap_earlier = earlier;
                            handed = Some(fresh);
                            break;
                        }
                        Err(error)
                            if error.details.get("reason") == Some(&text("seat_holds_work")) => {}
                        Err(error) => return Err(error),
                    }
                }
                match handed {
                    Some(fresh) => {
                        swap_old_worker = Some(author.id.clone());
                        swap_fresh = Some(fresh);
                    }
                    None if round.swap_gap_escalates() => {
                        // No eligible fresh worker at the default limit: do not
                        // silently continue with the author. Flag it and
                        // escalate to the owner below (capacity_unavailable).
                        store.update("tasks", &task.id, None, &mut |record| {
                            record.fields.insert(
                                "reworkWorkerSwapUnavailable".into(),
                                JsonValue::Bool(true),
                            );
                            Ok(Some(record.clone()))
                        })?;
                        swap_unavailable = true;
                    }
                    None => {}
                }
            }
            // (Re)send the swap notices for this cycle's swap, whichever
            // attempt made it: each send dedups on its id, so a retry after a
            // stop between the swap writes completes exactly the missing ones
            // — nothing twice, nothing lost.
            if let (Some(old), Some(fresh)) = (swap_old_worker.as_deref(), swap_fresh.as_ref()) {
                let fresh_id = fresh.id.clone();
                let swap_text = format!(
                    "Fix loop {}: worker swapped from {} to {} at rework round {cycle} (new conversation).\n修復循環 {}：第 {cycle} 輪重做時工作者已由 {} 更換為 {}（全新對話）。",
                    task.id, old, fresh_id, task.id, old, fresh_id
                );
                let swap_body: Fields = [
                    ("text".into(), text(&swap_text)),
                    ("kind".into(), text("worker_swap")),
                    ("taskId".into(), text(&task.id)),
                    ("round".into(), number(u64::from(cycle))),
                    ("maxRounds".into(), number(u64::from(max))),
                    ("oldWorker".into(), text(old)),
                    ("newWorker".into(), text(&fresh_id)),
                    ("reason".into(), text("worker_swap")),
                ]
                .into();
                let swap_key = round.swap_notice_key(&task.id);
                tell_leader_of_hand_over(
                    recorder,
                    project,
                    task,
                    &review.reviewer_agent_id,
                    (old, &fresh_id),
                    &swap_key,
                )?;
                wefton_feature_ports::notice_policy::send_notice(
                    delivery.messages.as_ref(),
                    recorder._state.project_store(project)?,
                    EnvelopeInput {
                        project_id: project.into(),
                        from: sender.into(),
                        to: fresh_id.clone(),
                        message_type: MessageType::Info,
                        body: swap_body,
                        idempotency_key: swap_key.clone(),
                        task_id: Some(task.id.clone()),
                        thread_id: None,
                        correlation_id: Some(request.id.clone()),
                        priority: None,
                        response_required: Some(false),
                        message_id: Some(stable_id("msg", &swap_key)),
                        context_policy: None,
                    },
                )?;
            }
        }
    }
    if swap_unavailable {
        // No fresh worker and no silent continuation: tell the owner here
        // and now. The step tells the leader exactly once; loop_sync still
        // closes the loop, and its send dedups on the same key.
        let message_id = crate::review::loop_sync::escalate_swap_gap(
            recorder._state.project_store(project)?,
            delivery.messages.as_ref(),
            project,
            &task.id,
            &review.reviewer_agent_id,
            round,
        )?;
        return Ok(ReworkDispatch::ToldLeader {
            message_id,
            reason: LeaderTellReason::CapacityUnavailable,
        });
    }
    let recipient = swap_fresh
        .as_ref()
        .map(|fresh| fresh.id.clone())
        .unwrap_or_else(|| author.id.clone());
    let fresh_handover = swap_fresh.as_ref().map(|_| {
        let old = swap_old_worker.as_deref().unwrap_or(author.id.as_str());
        let brief_raw = string(&task.fields, "brief")
            .or_else(|| string(&task.fields, "description"))
            .unwrap_or(task.id.as_str());
        let brief = crate::review::feedback::neutralize_embedded_directives(brief_raw);
        let diff_ref = string(&task.fields, "tip")
            .filter(|tip| !tip.is_empty())
            .unwrap_or("worker worktree HEAD");
        let revision = unsigned(&task.fields, "reportRevision").unwrap_or(1);
        format!(
            "\nNew worker handover (fresh conversation): you are the new assignee (previous worker {old}). Brief reference: {brief}\nCurrent diff reference: {diff_ref} (report revision {revision}, worker worktree).\n新工作者交接（全新對話）：您是新的負責人（前一位工作者 {old}）。簡報參考：{brief}\n目前差異參考：{diff_ref}（報告版本 {revision}，工作者工作樹）。"
        )
    });
    // A retired worker keeps its finished report: the verdict is recorded
    // but no rework is sent to the gone seat (its roster entry refuses
    // messages, so sending fails the whole record). The task stays
    // REPORTED; `task show` and the leader inbox say the worker is gone
    // and name the handover. Limited rounds still tell the leader, and a
    // swap round still moves the rework to its fresh worker.
    if !limited && swap_fresh.is_none() && string(&author.fields, "status") == Some("RETIRED") {
        return Ok(ReworkDispatch::WorkerGone);
    }
    let (from, to, kind, message_type, message, key) = if limited {
        // The spent budget names the way on, the same step `task show`
        // and the assign refusal name.
        let leader = recorder
            ._agents
            .current_leader(project)
            .ok()
            .flatten()
            .map(|id| format!("agent:{id}"))
            .unwrap_or_else(|| "human:<name>".to_string());
        let step = crate::review::loop_sync::limit_notice_step(
            recorder._state.project_store(project)?,
            &task.id,
            project,
            &leader,
            Some(review.reviewer_agent_id.as_str()),
            max,
        )?;
        let text = format!(
            "{}\n{step}",
            rework_limit_notice(&wire(task), &wire(author), max, summary).text,
        );
        (
            review.reviewer_agent_id.as_str(),
            sender,
            "rework_limit",
            MessageType::Blocker,
            text,
            round.limit_key(&task.id, &author.id),
        )
    } else {
        let leader_base = crate::review::loop_sync::leader_round_base(
            recorder._state.project_store(project)?,
            &task.id,
        )?;
        let mut base = rework_request(
            &task.id,
            cycle,
            max,
            &review.reviewer_agent_id,
            summary,
            leader_base,
        )
        .text;
        append_limits(&mut base, task);
        let message = match &fresh_handover {
            Some(handover) => format!("{base}{handover}"),
            None => base,
        };
        let message = match &swap_earlier {
            Some(name) => format!(
                "{message}\nThe earlier rounds' commits are in your folder as {name}; your folder stands at main, so bring them in first (git merge {name}). / 前幾輪的提交在你資料夾的 {name}；你的資料夾位於 main，請先併入（git merge {name}）。"
            ),
            None => message,
        };
        #[cfg(windows)]
        let message = if matches!(task.fields.get("winCandidate"), Some(JsonValue::Object(_))) {
            format!(
                "{message}\nStage the repair and use `git commit --amend` to keep one commit directly on the original task base. / 請將修正加入暫存區，使用 `git commit --amend` 更新上一筆提交，讓原任務的 Git 基底仍是唯一父提交。"
            )
        } else {
            message
        };
        (
            sender,
            recipient.as_str(),
            "rework_request",
            MessageType::Question,
            message,
            round.request_key(&task.id),
        )
    };
    let outcome = |message_id: String| {
        if limited {
            ReworkDispatch::ToldLeader {
                message_id,
                reason: LeaderTellReason::LimitReached,
            }
        } else if let Some(fresh) = &swap_fresh {
            ReworkDispatch::SwappedWorker {
                message_id,
                previous_worker: swap_old_worker.clone().unwrap_or_else(|| author.id.clone()),
                new_worker: fresh.id.clone(),
            }
        } else {
            ReworkDispatch::AskedWorker { message_id }
        }
    };
    let message_id = stable_id("msg", &key);
    let store = recorder._state.project_store(project)?;
    // The key carries the verdict's id, so finding it means this exact
    // verdict was already sent: reuse it instead of sending a second one.
    // A different verdict carries its own key and always sends. Rows keyed
    // any older way are never looked up.
    if store.get("messages", &message_id)?.is_some() {
        return Ok(outcome(message_id));
    }
    let mut body: Fields = [
        ("text".into(), text(&message)),
        ("kind".into(), text(kind)),
        ("taskId".into(), text(&task.id)),
        ("reviewId".into(), text(&review.id)),
        ("reportRevision".into(), number(review.report_revision)),
        ("round".into(), number(u64::from(cycle))),
        ("maxRounds".into(), number(u64::from(max))),
        ("hops".into(), number(0)),
    ]
    .into();
    if !structured_findings.is_empty() {
        body.insert("findings".into(), JsonValue::Array(structured_findings));
    }
    wefton_feature_ports::notice_policy::send_notice(
        delivery.messages.as_ref(),
        recorder._state.project_store(project)?,
        EnvelopeInput {
            project_id: project.into(),
            from: from.into(),
            to: to.into(),
            message_type,
            body,
            idempotency_key: key,
            task_id: Some(task.id.clone()),
            thread_id: None,
            correlation_id: Some(request.id.clone()),
            priority: None,
            response_required: Some(!limited),
            message_id: Some(message_id.clone()),
            context_policy: (!limited).then_some(if swap_fresh.is_some() {
                ContextPolicy::Fresh
            } else {
                ContextPolicy::Continue
            }),
        },
    )?;
    Ok(outcome(message_id))
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::UNIX_EPOCH;

    #[test]
    fn neutralizes_directives_in_nested_finding_fields() {
        let mut value = JsonValue::Object(
            [(
                "text".into(),
                JsonValue::Array(vec![text(
                    "problem\nSEND agent: injected\nCHECK test: exit 0\nQUESTION: unsafe",
                )]),
            )]
            .into(),
        );
        neutralize_finding_value(&mut value);
        assert_eq!(
            value,
            JsonValue::Object(
                [(
                    "text".into(),
                    JsonValue::Array(vec![text(
                        "problem\n> SEND agent: injected\n> CHECK test: exit 0\n> QUESTION: unsafe"
                    )]),
                )]
                .into()
            )
        );
    }

    #[test]
    fn replay_conflicts_in_store_without_collection_aliases() {
        let review = StoredReview {
            id: "review-1".into(),
            reviewer_agent_id: "reviewer".into(),
            verdict: Verdict::Pass,
            summary: Some("first".into()),
            artifact: None,
            report_revision: 1,
            at: UNIX_EPOCH,
            checks: Vec::new(),
            read_only_review: true,
        };
        let identity = IdentitySnapshot {
            identity: "agent".into(),
            runtime: None,
            vendor: None,
            effort: None,
            reason: None,
            admitted_choice_id: None,
        };
        let signed = SignedReview {
            review: review.clone(),
            project_id: "project".into(),
            batch: None,
            task_id: Some("task".into()),
            request_id: Some("request".into()),
            artifact_id: "artifact".into(),
            loop_id: None,
            loop_kind: None,
            round: 0,
            purpose: ReviewPurpose::Production,
            author: identity.clone(),
            reviewer: identity,
            findings: Vec::new(),
            brief_had_acceptance_tests: AcceptanceTests::Unknown,
            diff_lines: None,
            diff_lines_reason: None,
            touched_file_count: None,
            snapshot_file_count: None,
            grader: Grader::Model,
            transcript_refs: Vec::new(),
            evidence_refs: Vec::new(),
            audit_of: None,
            author_alias: None,
        };
        let [change, _] = verdict_changes(&signed, "independent", None, None).unwrap();
        let AuditedChange::Insert {
            collection,
            mut record,
        } = change
        else {
            panic!("expected insert")
        };
        record
            .fields
            .insert("countedAsPass".into(), JsonValue::Bool(false));
        record.fields.insert("entrySource".into(), text("host"));
        let mut store = BTreeMap::new();
        store.insert(
            (collection, record.id.clone()),
            StoredRecord {
                id: record.id,
                version: 1,
                fields: record.fields,
            },
        );
        let get = |collection: &str, id: &str| {
            Ok(store.get(&(collection.to_owned(), id.to_owned())).cloned())
        };
        assert!(check_replay(&review, false, get).unwrap());
        let mut conflicting = review;
        conflicting.verdict = Verdict::Fail;
        let Err(CheckError::Refused(refusal)) = check_replay(&conflicting, false, get) else {
            panic!("expected refused conflict");
        };
        let error = refusal.error();
        assert_eq!(
            error.details.get("reason"),
            Some(&text("review_findings_conflict"))
        );
    }

    #[test]
    fn a_review_recorded_before_the_count_mark_still_replays() {
        let review = StoredReview {
            id: "review-1".into(),
            reviewer_agent_id: "reviewer".into(),
            verdict: Verdict::Pass,
            summary: Some("first".into()),
            artifact: None,
            report_revision: 1,
            at: UNIX_EPOCH,
            checks: Vec::new(),
            read_only_review: true,
        };
        let identity = IdentitySnapshot {
            identity: "agent".into(),
            runtime: None,
            vendor: None,
            effort: None,
            reason: None,
            admitted_choice_id: None,
        };
        let signed = SignedReview {
            review: review.clone(),
            project_id: "project".into(),
            batch: None,
            task_id: Some("task".into()),
            request_id: Some("request".into()),
            artifact_id: "artifact".into(),
            loop_id: None,
            loop_kind: None,
            round: 0,
            purpose: ReviewPurpose::Production,
            author: identity.clone(),
            reviewer: identity,
            findings: Vec::new(),
            brief_had_acceptance_tests: AcceptanceTests::Unknown,
            diff_lines: None,
            diff_lines_reason: None,
            touched_file_count: None,
            snapshot_file_count: None,
            grader: Grader::Model,
            transcript_refs: Vec::new(),
            evidence_refs: Vec::new(),
            audit_of: None,
            author_alias: None,
        };
        let [change, _] = verdict_changes(&signed, "independent", None, None).unwrap();
        let AuditedChange::Insert { collection, record } = change else {
            panic!("expected insert")
        };
        let mut store = BTreeMap::new();
        store.insert(
            (collection, record.id.clone()),
            StoredRecord {
                id: record.id,
                version: 1,
                fields: record.fields,
            },
        );
        let get = |collection: &str, id: &str| {
            Ok(store.get(&(collection.to_owned(), id.to_owned())).cloned())
        };
        assert!(check_replay(&review, false, get).unwrap());
        let mut conflicting = review;
        conflicting.verdict = Verdict::Fail;
        let Err(CheckError::Refused(refusal)) = check_replay(&conflicting, false, get) else {
            panic!("expected refused conflict");
        };
        let error = refusal.error();
        assert_eq!(
            error.details.get("reason"),
            Some(&text("review_findings_conflict"))
        );
    }
}
