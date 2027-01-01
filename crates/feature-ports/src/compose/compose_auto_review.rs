use super::super::ServiceHandles;
use crate::messages::{ReportReview, ReviewSkip};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoReviewOutcome {
    Delivered,
    ReviewAssigned { reviewer: String },
    ReviewAssignedParts { reviewers: Vec<String> },
    Waiting(String),
    NotApplicable,
}

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}
fn string<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match field(value, key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}
fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}

// A later report can legitimately retain an older manifest in storage. Only
// this report revision's nonempty manifest governs assignment; malformed or
// future revisions fail closed.
fn current_parts(task: &JsonValue, revision: u64) -> Result<bool, WeftonError> {
    match field(task, "reviewParts") {
        None | Some(JsonValue::Null) => Ok(false),
        Some(JsonValue::Object(parts)) if parts.is_empty() => Ok(false),
        Some(JsonValue::Object(_)) => {
            let stored = match field(task, "reviewPartsRevision") {
                Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
                Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => *value as u64,
                _ => return Err(invalid("invalid review parts revision")),
            };
            if stored > revision {
                Err(invalid("invalid review parts revision"))
            } else {
                Ok(stored == revision)
            }
        }
        _ => Err(invalid("invalid review parts manifest")),
    }
}

pub fn after_report(
    handles: &ServiceHandles,
    project_id: &str,
    task_id: &str,
    actor: &str,
) -> Result<AutoReviewOutcome, WeftonError> {
    let _lock = slot_get!(handles, Messages)?.lock_dispatch_replies(project_id)?;
    after_report_under_dispatch_lock(handles, project_id, task_id, actor)
}

/// Recovery takes the dispatch lock before the review and project locks,
/// in the same order as a normal report.
pub fn after_report_under_dispatch_lock(
    handles: &ServiceHandles,
    project_id: &str,
    task_id: &str,
    actor: &str,
) -> Result<AutoReviewOutcome, WeftonError> {
    let outcome = start_after_report(handles, project_id, task_id, actor);
    if let Err(error) = &outcome
        && !passes(error)
        && !could_not_start(error)
    {
        // The failure is the answer either way; keeping it is best effort.
        if let Err(unkept) =
            slot_get!(handles, Review)?.note_start_failure(task_id, actor, &error.message)
        {
            wefton_foundation::eprintln_clean!(
                "review of {task_id} could not start and the reason could not be kept: {}",
                unkept.message
            );
        }
    }
    outcome
}

/// A refusal that the next round gets past by itself.
fn passes(error: &WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(JsonValue::String(reason))
            if matches!(reason.as_str(), "lock_timeout" | "task_owner_fenced" | "review_parts_superseded")
    )
}

fn start_after_report(
    handles: &ServiceHandles,
    project_id: &str,
    task_id: &str,
    actor: &str,
) -> Result<AutoReviewOutcome, WeftonError> {
    let task = slot_get!(handles, Messages)?.get_task(task_id)?;
    if string(&task, "projectId") != Some(project_id) {
        return Err(invalid("task project mismatch"));
    }
    if let Some(hold) = string(&task, "requiredCheckHold") {
        return Ok(AutoReviewOutcome::Waiting(hold.into()));
    }
    let JsonValue::Object(fields) = &task else {
        return Err(invalid("invalid task"));
    };
    if crate::messages::answer_for_delivery(fields)
        && matches!(field(&task, "reviewPlan"), None | Some(JsonValue::Null))
    {
        let revision = crate::messages::report_revision(fields)
            .ok_or_else(|| invalid("invalid report revision"))?;
        return deliver(
            handles,
            project_id,
            task_id,
            revision,
            ReportReview::AnswerNoChange,
        );
    }
    if crate::review_freshness::repair_confirmation_pending(fields) {
        return Ok(AutoReviewOutcome::Waiting(
            "repair confirmation pending / 正等待修補確認".into(),
        ));
    }
    let correction = crate::review_freshness::repair_followup(fields);
    let plan = field(&task, "reviewPlan")
        .filter(|plan| matches!(string(plan, "review"), Some("none" | "full" | "sampled")));
    if string(&task, "state") != Some("REPORTED") || (!correction && plan.is_none()) {
        return Ok(AutoReviewOutcome::NotApplicable);
    }
    if correction && wefton_contracts::review_wait::dispatch_wait(fields).is_some() {
        return Ok(AutoReviewOutcome::Waiting(WAITING.into()));
    }
    let revision = crate::messages::report_revision(fields)
        .ok_or_else(|| invalid("invalid report revision"))?;
    let sender = actor
        .strip_prefix("agent:")
        .ok_or_else(|| invalid("invalid report actor"))?;
    if string(&task, "assignee") != Some(sender) {
        return Err(invalid("report actor mismatch"));
    }
    if crate::messages::delivered_review_skip(fields).is_some() {
        return Ok(AutoReviewOutcome::Delivered);
    }
    if correction {
        return assign_correction(handles, project_id, task_id, &task, sender, revision);
    }
    handles.tell_vendor_change(project_id, sender)?;
    let messages = slot_get!(handles, Messages)?;
    if let Some(reason) = unreviewed_result(handles, project_id, task_id, &task, revision)? {
        return deliver(
            handles,
            project_id,
            task_id,
            revision,
            ReportReview::Skipped {
                reason,
                task: &task,
            },
        );
    }
    if wefton_contracts::review_wait::dispatch_wait(fields).is_some() {
        return Ok(AutoReviewOutcome::Waiting(WAITING.into()));
    }
    // The instruction check can update the review plan and add a note.
    let task = messages.get_task(task_id)?;
    let Some(plan) = field(&task, "reviewPlan") else {
        if is_answer_no_change(&task) && string(&task, "state") == Some("REPORTED") {
            let JsonValue::Object(fields) = &task else {
                return Err(invalid("invalid task"));
            };
            let revision = crate::messages::report_revision(fields)
                .ok_or_else(|| invalid("invalid report revision"))?;
            return deliver(
                handles,
                project_id,
                task_id,
                revision,
                ReportReview::AnswerNoChange,
            );
        }
        return Ok(AutoReviewOutcome::NotApplicable);
    };
    assign_full(handles, project_id, task_id, &task, plan, sender, revision)
}

fn assign_correction(
    handles: &ServiceHandles,
    project: &str,
    task_id: &str,
    task: &JsonValue,
    sender: &str,
    revision: u64,
) -> Result<AutoReviewOutcome, WeftonError> {
    use wefton_contracts::review_choice::ReviewChoice;
    let reviews = slot_get!(handles, Review)?;
    let leader = slot_get!(handles, Agents)?.current_leader(project)?;
    let bound = match (
        string(task, "reviewerAgentId"),
        string(task, "reviewRequestMessageId"),
    ) {
        (Some(reviewer), Some(_)) if live_bound_reviewer(handles, project, task, reviewer)? => {
            Some(reviewer)
        }
        _ => None,
    };
    let reviewer = if let Some(reviewer) = bound {
        reviewer.to_owned()
    } else {
        let assigner = leader
            .as_deref()
            .map(|id| format!("agent:{id}"))
            .or_else(|| string(task, "dispatchedBy").map(|id| format!("agent:{id}")))
            .or_else(|| string(task, "creator").map(str::to_owned))
            .ok_or_else(|| invalid("missing repair review assigner"))?;
        let seat = match reviews.choose_reviewer(task_id)?.choice {
            ReviewChoice::Assign { seat, .. } | ReviewChoice::Wait { seat } => seat,
            ReviewChoice::Tell { .. } => {
                let notice = reviews.note_seat_wait(task_id, true)?;
                return Ok(AutoReviewOutcome::Waiting(
                    notice.unwrap_or_else(|| WAITING.into()),
                ));
            }
        };
        match reviews.assign_review(task_id, &assigner, &seat, None, false, None) {
            Ok(assigned) => string(&assigned, "reviewerAgentId")
                .unwrap_or(&seat)
                .to_owned(),
            Err(error) if could_not_start(&error) => {
                return Ok(AutoReviewOutcome::Waiting(error.message));
            }
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if matches!(reason.as_str(), "reviewer_invalid" | "repair_correction_reviewer_required" | "review_waits_for_other_vendor")) =>
            {
                return Ok(AutoReviewOutcome::Waiting(error.message));
            }
            Err(error) => return Err(error),
        }
    };
    if let Some(leader) = leader.filter(|leader| leader != sender)
        && let Some(original) = string(task, crate::review_freshness::REPAIR_CORRECTION_REVIEWER)
        && reviewer != original
    {
        let key = format!("repair-correction-assigned:{task_id}:{revision}");
        let notice = format!(
            "{reviewer} will review the correction for {task_id} because {original} is unavailable. / {original} 無法審查，任務 {task_id} 的修正由 {reviewer} 審查。"
        );
        crate::notice_policy::send_addressed_user_notice(
            &*slot_get!(handles, Messages)?,
            &wefton_contracts::proto_envelope::EnvelopeInput {
                project_id: project.into(),
                from: sender.into(),
                to: leader,
                message_type: wefton_contracts::proto_vocab::MessageType::Info,
                body: std::collections::BTreeMap::from([(
                    "text".into(),
                    JsonValue::String(notice),
                )]),
                idempotency_key: key.clone(),
                task_id: Some(task_id.into()),
                thread_id: None,
                correlation_id: None,
                priority: None,
                response_required: None,
                message_id: Some(key),
                context_policy: None,
            },
        )?;
    }
    Ok(AutoReviewOutcome::ReviewAssigned { reviewer })
}

fn unreviewed_result(
    handles: &ServiceHandles,
    project: &str,
    task_id: &str,
    task: &JsonValue,
    revision: u64,
) -> Result<Option<ReviewSkip>, WeftonError> {
    let JsonValue::Object(fields) = task else {
        return Ok(None);
    };
    if !crate::messages::review_has_not_started(fields, revision)
        || crate::messages::report_delivery(fields, revision).is_some()
    {
        return Ok(None);
    }
    let reported = string(task, "state") == Some("REPORTED");
    let messages = slot_get!(handles, Messages)?;
    let mode = messages.review_mode(project, task_id)?;
    let mode = match &mode {
        JsonValue::Null => "standard",
        JsonValue::String(mode) => mode.as_str(),
        _ => "",
    };
    crate::messages::review_skip_for_report(
        fields,
        mode,
        || {
            if reported {
                slot_get!(handles, Review)?.require_full_for_instructions(task_id, revision)
            } else {
                Ok(wefton_contracts::review_wait::instruction_note(fields).is_some())
            }
        },
        || messages.sample_review(project, task_id, revision),
    )
}

fn deliver(
    handles: &ServiceHandles,
    project: &str,
    task: &str,
    revision: u64,
    review: ReportReview<'_>,
) -> Result<AutoReviewOutcome, WeftonError> {
    if slot_get!(handles, Messages)?.give_report_result(project, task, revision, review)? {
        Ok(AutoReviewOutcome::Delivered)
    } else {
        Ok(AutoReviewOutcome::Waiting("leader unavailable".into()))
    }
}

/// A queued assignment consults policy even when delivery must wait for a
/// leader. A new wish on an already delivered report can still be reviewed.
pub fn release_waiting_report(
    handles: &ServiceHandles,
    project: &str,
    id: &str,
) -> Result<bool, WeftonError> {
    let messages = slot_get!(handles, Messages)?;
    let task = messages.get_task(id)?;
    let JsonValue::Object(fields) = &task else {
        return Err(invalid("invalid task"));
    };
    let Some(revision) = crate::messages::report_revision(fields) else {
        return Ok(false);
    };
    if string(&task, "projectId") != Some(project)
        || !crate::messages::current_review_seat_wait(fields, revision)
    {
        return Ok(false);
    }
    let Some(reason) = unreviewed_result(handles, project, id, &task, revision)? else {
        return Ok(false);
    };
    deliver(
        handles,
        project,
        id,
        revision,
        ReportReview::Skipped {
            reason,
            task: &task,
        },
    )?;
    Ok(true)
}

/// A report or verdict is the source of work for this sweep. A failure
/// delivering one report leaves that revision available for the next round.
pub fn deliver_report_results(handles: &ServiceHandles, project: &str) -> Result<(), WeftonError> {
    if slot_get!(handles, Agents)?
        .current_leader(project)?
        .is_none()
    {
        return Ok(());
    }
    let candidates = slot_get!(handles, Messages)?.result_candidates(project)?;
    for id in candidates {
        if let Err(error) = deliver_newest_result(handles, project, &id) {
            wefton_foundation::eprintln_clean!("result for {id}: {}", error.message);
        }
    }
    Ok(())
}

fn deliver_newest_result(
    handles: &ServiceHandles,
    project: &str,
    id: &str,
) -> Result<(), WeftonError> {
    let task = slot_get!(handles, Messages)?.get_task(id)?;
    let JsonValue::Object(fields) = &task else {
        return Err(invalid("invalid task"));
    };
    if string(&task, "requiredCheckHold").is_some() {
        return Ok(());
    }
    if crate::review_freshness::repair_confirmation_pending(fields) {
        return Ok(());
    }
    let Some(revision) = crate::messages::report_revision(fields) else {
        return Ok(());
    };
    if let Some(pass) = crate::review_freshness::selected_pass(fields)
        && let (Some(JsonValue::String(review)), Some(JsonValue::String(reviewer))) =
            (pass.get("id"), pass.get("reviewerAgentId"))
    {
        deliver(
            handles,
            project,
            id,
            revision,
            ReportReview::Passed {
                id: review,
                line: &format!("PASS by {reviewer}"),
            },
        )?;
    } else if !crate::review_freshness::repair_followup(fields)
        && crate::messages::review_has_not_started(fields, revision)
    {
        if let Some(reason) = unreviewed_result(handles, project, id, &task, revision)? {
            deliver(
                handles,
                project,
                id,
                revision,
                ReportReview::Skipped {
                    reason,
                    task: &task,
                },
            )?;
        } else if (string(&task, "state") == Some("REPORTED")
            || crate::messages::answer_for_delivery(fields))
            && !crate::messages::current_review_seat_wait(fields, revision)
            && let Some(worker) = string(&task, "assignee")
        {
            // A report may have been waiting for delivery without a leader
            // when a stricter mode took effect.
            after_report(handles, project, id, &format!("agent:{worker}"))?;
        }
    }
    Ok(())
}

pub fn after_verdict(
    handles: &ServiceHandles,
    task_id: &str,
    actor: &str,
    reviewer: &str,
) -> Result<AutoReviewOutcome, WeftonError> {
    let first = slot_get!(handles, Messages)?.get_task(task_id)?;
    let project = string(&first, "projectId").ok_or_else(|| invalid("missing project"))?;
    let _lock = slot_get!(handles, Messages)?.lock_dispatch_replies(project)?;
    after_verdict_under_dispatch_lock(handles, project, task_id, actor, reviewer)
}

pub fn after_verdict_under_dispatch_lock(
    handles: &ServiceHandles,
    project: &str,
    task_id: &str,
    actor: &str,
    reviewer: &str,
) -> Result<AutoReviewOutcome, WeftonError> {
    let task = slot_get!(handles, Messages)?.get_task(task_id)?;
    if let Some(hold) = string(&task, "requiredCheckHold") {
        return Ok(AutoReviewOutcome::Waiting(hold.into()));
    }
    if field(&task, "reviewPlan").is_none() || string(&task, "state") != Some("REPORTED") {
        return Ok(AutoReviewOutcome::NotApplicable);
    }
    let JsonValue::Object(fields) = &task else {
        return Err(invalid("invalid task"));
    };
    let revision = crate::messages::report_revision(fields)
        .ok_or_else(|| invalid("invalid report revision"))?;
    let Some(pass) = crate::review_freshness::selected_pass(fields) else {
        return Ok(AutoReviewOutcome::NotApplicable);
    };
    if !matches!(pass.get("reviewerAgentId"), Some(JsonValue::String(id)) if id == reviewer)
        || actor.strip_prefix("agent:") != Some(reviewer)
    {
        return Ok(AutoReviewOutcome::NotApplicable);
    }
    let id = match pass.get("id") {
        Some(JsonValue::String(id)) => id.as_str(),
        _ => "",
    };
    let mut review_line = format!("PASS by {reviewer}");
    if let Some(notice) =
        crate::task_wait::repair_refusal_notice(pass, task_id, project, None, true)
    {
        review_line.push_str(". ");
        review_line.push_str(&notice);
    }
    deliver(
        handles,
        project,
        task_id,
        revision,
        ReportReview::Passed {
            id,
            line: &review_line,
        },
    )
}

const RESEARCH_FOCUS: &str = "Research review: check that every cited source was opened (URL or file:line given and reachable/readable) and that each claim matches its source; list any claim without a source.";
const ANSWER_NO_CHANGE_FOCUS: &str = "Answer-only review (no code change): check the question in the task brief and the worker's answer in the report; verify every claim and give PASS or FAIL.";

fn is_answer_no_change(task: &JsonValue) -> bool {
    field(task, "answerNoChange") == Some(&JsonValue::Bool(true))
}

fn review_focus_for(task: &JsonValue, author: &JsonValue) -> Option<&'static str> {
    if is_answer_no_change(task) {
        Some(ANSWER_NO_CHANGE_FOCUS)
    } else if string(author, "role") == Some("researcher") {
        Some(RESEARCH_FOCUS)
    } else {
        None
    }
}

const WAITING: &str = "review waiting: no reviewer seat of another vendor";

#[allow(clippy::too_many_arguments)]
fn could_not_start(error: &WeftonError) -> bool {
    error
        .details
        .contains_key(wefton_contracts::review_wait::START_FAILED)
}

fn idle_eligible(
    handles: &ServiceHandles,
    project: &str,
    task: &JsonValue,
    task_id: &str,
    ids: &[String],
) -> Result<Vec<String>, WeftonError> {
    let agents = slot_get!(handles, Agents)?;
    let reviews = slot_get!(handles, Review)?;
    let mut eligible = Vec::new();
    for id in ids {
        let row = match agents.get_agent(id) {
            Ok(row) => row,
            Err(error) if error.code == ErrorCode::NotFound => continue,
            Err(error) => return Err(error),
        };
        if string(&row, "projectId") != Some(project)
            || string(&row, "role") != Some("reviewer")
            || string(&row, "status") != Some("IDLE")
            || field(&row, "paused") == Some(&JsonValue::Bool(true))
            || string(task, "assignee") == Some(id.as_str())
        {
            continue;
        }
        match reviews.can_take_review_part(task_id, id) {
            Ok(true) => eligible.push(id.clone()),
            Ok(false) => {}
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "reviewer_invalid") =>
                {}
            Err(error) => return Err(error),
        }
    }
    Ok(eligible)
}

fn live_bound_reviewer(
    handles: &ServiceHandles,
    project: &str,
    task: &JsonValue,
    id: &str,
) -> Result<bool, WeftonError> {
    if id.is_empty() {
        return Ok(false);
    }
    let row = match slot_get!(handles, Agents)?.get_agent(id) {
        Ok(row) => row,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if let JsonValue::Object(fields) = task
        && crate::review_freshness::repair_followup(fields)
    {
        let reviews = slot_get!(handles, Review)?;
        if matches!(string(&row, "status"), None | Some("FAILED"))
            || field(&row, "paused") == Some(&JsonValue::Bool(true))
            || field(&row, "revoked") == Some(&JsonValue::Bool(true))
            || string(&row, "runtimePluginId").is_some_and(|id| reviews.reviewer_signed_out(id))
        {
            return Ok(false);
        }
    }
    Ok(string(&row, "projectId") == Some(project)
        && string(&row, "role") == Some("reviewer")
        && string(&row, "status") != Some("RETIRED")
        && string(task, "assignee") != Some(id))
}

fn stored_part_count(task: &JsonValue) -> usize {
    match field(task, "reviewParts") {
        Some(JsonValue::Object(parts)) => parts.len(),
        _ => 0,
    }
}

fn try_assign_partitioned(
    handles: &ServiceHandles,
    project: &str,
    task_id: &str,
    task: &JsonValue,
    sender: &str,
    revision: u64,
    ids: &[String],
) -> Result<Option<AutoReviewOutcome>, WeftonError> {
    let mut assign_cmd =
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"]);
    if task_id.starts_with('-') {
        assign_cmd = assign_cmd.dash();
    }
    let assign = assign_cmd.arg(task_id);
    let run_once = wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "run"])
        .arg("--once")
        .flag("project", project)
        .flag("actor", "human:<name>");
    let has_current_parts = current_parts(task, revision)?;
    if has_current_parts && field(task, "reviewPartsFiles").is_none() {
        return Ok(Some(AutoReviewOutcome::NotApplicable));
    }
    let idle = idle_eligible(handles, project, task, task_id, ids)?;
    // Still verify the diff for a single review or ordinary seat wait.
    let max_parts = if has_current_parts {
        stored_part_count(task).max(1)
    } else {
        idle.len().max(1)
    };
    let scope = match slot_get!(handles, Review)?.review_partition_scope(task_id, max_parts) {
        Ok(scope) => scope,
        Err(error) if error.code == ErrorCode::Unsupported && !has_current_parts => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let complete = matches!(field(&scope, "complete"), Some(JsonValue::Bool(true)));
    if !complete {
        let reason = string(&scope, "reason").unwrap_or("review_scope_incomplete");
        let text = format!(
            "review waiting: {reason} for task {task_id} (revision {revision}); verified diff is incomplete. It starts when the verified diff is complete; then run `{assign}` / 審查等待中：任務 {task_id}（修訂 {revision}）{reason}，已驗證的差異不完整。差異完整後執行 `{assign}`"
        );
        send_waiting_notice(handles, project, task, task_id, sender, revision, &text)?;
        return Ok(Some(AutoReviewOutcome::Waiting(text)));
    }
    let areas: Option<Vec<(String, u64, Vec<String>)>> = match field(&scope, "areas") {
        Some(JsonValue::Array(items)) if items.len() <= 64 => items
            .iter()
            .map(|item| {
                let area = string(item, "area")
                    .filter(|area| !area.is_empty() && area.len() <= 512)?
                    .to_owned();
                let lines = match field(item, "lines") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
                    Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok()?,
                    _ => return None,
                };
                let files = match field(item, "files") {
                    Some(JsonValue::Array(files)) if !files.is_empty() && files.len() <= 5_000 => {
                        files
                            .iter()
                            .map(|file| match file {
                                JsonValue::String(path)
                                    if !path.is_empty()
                                        && path.len() <= 512
                                        && !path.chars().any(char::is_control) =>
                                {
                                    Some(path.clone())
                                }
                                _ => None,
                            })
                            .collect::<Option<Vec<_>>>()?
                    }
                    _ => return None,
                };
                Some((area, lines, files))
            })
            .collect(),
        _ => None,
    };
    let Some(areas) = areas else {
        let text = format!(
            "review waiting: review_scope_incomplete for task {task_id} (revision {revision}); verified diff is incomplete. It starts when the verified diff is complete; then run `{assign}` / 審查等待中：任務 {task_id}（修訂 {revision}）review_scope_incomplete，已驗證的差異不完整。差異完整後執行 `{assign}`"
        );
        send_waiting_notice(handles, project, task, task_id, sender, revision, &text)?;
        return Ok(Some(AutoReviewOutcome::Waiting(text)));
    };
    if areas.len() < 2 {
        if has_current_parts {
            return Err(invalid("review part scope changed"));
        }
        return Ok(None);
    }
    // Keep reviewers already bound to this revision's parts. The review owner
    // validates each existing request before treating a busy reviewer as queued.
    let manifest = if has_current_parts {
        match field(task, "reviewParts") {
            Some(JsonValue::Object(parts)) if parts.len() == areas.len() => Some(parts),
            _ => return Err(invalid("invalid review parts count")),
        }
    } else {
        None
    };
    let decided = match field(task, "reviewPartVerdicts") {
        Some(JsonValue::Object(verdicts)) => Some(verdicts),
        _ => None,
    };
    let mut active = Vec::new();
    let mut finished = Vec::new();
    let mut assigned = Vec::with_capacity(areas.len());
    for (index, (area, _, _)) in areas.iter().enumerate() {
        let part = format!("p{}", index + 1);
        let Some(parts) = manifest else {
            assigned.push(String::new());
            continue;
        };
        let Some(JsonValue::Object(entry)) = parts.get(&part) else {
            return Err(invalid("invalid review part"));
        };
        if !matches!(entry.get("area"), Some(JsonValue::String(stored)) if stored == area) {
            return Err(invalid("review part scope changed"));
        }
        let Some(JsonValue::String(id)) = entry.get("reviewer") else {
            return Err(invalid("invalid review part reviewer"));
        };
        if decided.is_some_and(|done| done.contains_key(&part)) {
            finished.push(id.as_str());
            assigned.push(id.clone());
        } else if live_bound_reviewer(handles, project, task, id)? {
            active.push(id.as_str());
            assigned.push(id.clone());
        } else {
            assigned.push(String::new());
        }
    }
    // Prefer an unused seat, then let any eligible seat that has finished
    // its earlier part take another. Give each seat one open part at a time.
    let mut idle: Vec<_> = idle
        .into_iter()
        .filter(|id| !active.contains(&id.as_str()))
        .collect();
    idle.sort_by_key(|id| finished.contains(&id.as_str()));
    let mut idle = idle.into_iter();
    for reviewer in &mut assigned {
        if reviewer.is_empty()
            && let Some(next) = idle.next()
        {
            *reviewer = next;
        }
    }
    let waiting = assigned.iter().any(String::is_empty);
    let dispatcher = string(task, "dispatchedBy").ok_or_else(|| invalid("missing dispatcher"))?;
    let assignments: Vec<JsonValue> = areas
        .iter()
        .enumerate()
        .map(|(index, (area, lines, files))| {
            JsonValue::Object(
                [
                    (
                        "reviewer".into(),
                        JsonValue::String(assigned[index].clone()),
                    ),
                    ("partition".into(), scope.clone()),
                    ("part".into(), JsonValue::String(format!("p{}", index + 1))),
                    ("area".into(), JsonValue::String(area.clone())),
                    (
                        "lines".into(),
                        JsonValue::Number(JsonNumber::Unsigned(*lines)),
                    ),
                    (
                        "files".into(),
                        JsonValue::Array(files.iter().cloned().map(JsonValue::String).collect()),
                    ),
                ]
                .into(),
            )
        })
        .collect();
    match slot_get!(handles, Review)?.assign_partitioned_review(
        task_id,
        &format!("agent:{dispatcher}"),
        &assignments,
    ) {
        Ok(_) if waiting => {
            let text = format!(
                "review waiting for task {task_id}: one free reviewer can take the next part. When a seat is free, run `{run_once}` / 任務 {task_id} 等待一位有空的審查者。有空位後可執行 `{run_once}`"
            );
            send_waiting_notice(handles, project, task, task_id, sender, revision, &text)?;
            Ok(Some(AutoReviewOutcome::Waiting(text)))
        }
        Ok(_) => Ok(Some(AutoReviewOutcome::ReviewAssignedParts {
            reviewers: assigned,
        })),
        Err(error) if error.code == ErrorCode::Unsupported && !has_current_parts => Ok(None),
        Err(error) => Err(error),
    }
}

fn send_waiting_notice(
    handles: &ServiceHandles,
    project: &str,
    task: &JsonValue,
    task_id: &str,
    sender: &str,
    revision: u64,
    text: &str,
) -> Result<(), WeftonError> {
    let creator = string(task, "creator").ok_or_else(|| invalid("missing creator"))?;
    // When the instruction-file look failed, the wait still counts as an
    // instruction change: the leader hears why, the same note a delivery
    // would carry.
    let text = match &task {
        JsonValue::Object(fields) => {
            match wefton_contracts::review_wait::instruction_note(fields) {
                Some(note) => format!("{text} ({note})"),
                None => text.to_owned(),
            }
        }
        _ => text.to_owned(),
    };
    let agents = slot_get!(handles, Agents)?;
    let mut ids: Vec<_> = agents
        .roster(project)?
        .into_iter()
        .filter_map(|row| row.agent_id)
        .collect();
    ids.sort();
    for id in ids {
        let row = agents.get_agent(&id)?;
        if string(&row, "projectId") == Some(project)
            && string(&row, "status") != Some("RETIRED")
            && (id == creator.strip_prefix("agent:").unwrap_or(creator)
                || (creator.starts_with("human:") && string(&row, "role") == Some("leader")))
        {
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for &byte in text.as_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
            let key = format!("auto-review:{task_id}:{revision}:waiting:{hash:016x}");
            crate::notice_policy::send_addressed_user_notice(
                &*slot_get!(handles, Messages)?,
                &wefton_contracts::proto_envelope::EnvelopeInput {
                    project_id: project.into(),
                    from: sender.into(),
                    to: id,
                    message_type: wefton_contracts::proto_vocab::MessageType::Info,
                    body: std::collections::BTreeMap::from([(
                        "text".into(),
                        JsonValue::String(text),
                    )]),
                    idempotency_key: key.clone(),
                    task_id: Some(task_id.into()),
                    thread_id: None,
                    correlation_id: None,
                    priority: None,
                    response_required: None,
                    message_id: Some(key),
                    context_policy: None,
                },
            )?;
            break;
        }
    }
    Ok(())
}

fn assign_full(
    handles: &ServiceHandles,
    project: &str,
    task_id: &str,
    task: &JsonValue,
    plan: &JsonValue,
    sender: &str,
    revision: u64,
) -> Result<AutoReviewOutcome, WeftonError> {
    let mut assign_cmd =
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"]);
    if task_id.starts_with('-') {
        assign_cmd = assign_cmd.dash();
    }
    let assign = assign_cmd.arg(task_id);
    let has_current_parts = current_parts(task, revision)?;
    if !has_current_parts
        && let (Some(reviewer), Some(_)) = (
            string(task, "reviewerAgentId"),
            string(task, "reviewRequestMessageId"),
        )
        && live_bound_reviewer(handles, project, task, reviewer)?
    {
        return Ok(AutoReviewOutcome::ReviewAssigned {
            reviewer: reviewer.into(),
        });
    }
    let agents = slot_get!(handles, Agents)?;
    let mut ids: Vec<_> = agents
        .roster(project)?
        .into_iter()
        .filter_map(|row| row.agent_id)
        .collect();
    ids.sort();
    ids.dedup();
    let named = string(plan, "reviewer").filter(|id| *id != "any");
    if let Some(id) = named
        && let Some(pos) = ids.iter().position(|candidate| candidate == id)
    {
        let selected = ids.remove(pos);
        ids.insert(0, selected);
    }
    // Automatic bounded partitioning for large multi-area
    // changes. Explicitly named reviewers keep the single path. Legacy tasks
    // without partition scope (Unsupported or single area) also fall back.
    if !is_answer_no_change(task)
        && (named.is_none() || has_current_parts)
        && let Some(outcome) =
            try_assign_partitioned(handles, project, task_id, task, sender, revision, &ids)?
    {
        return Ok(outcome);
    }
    // A named plan reviewer is tried first, as before; the
    // assignment may still give it to another seat. A refusal the
    // choice cannot fix falls through to the choice below.
    if let Some(id) = named {
        let dispatcher =
            string(task, "dispatchedBy").ok_or_else(|| invalid("missing dispatcher"))?;
        let author = agents.get_agent(sender)?;
        let focus = review_focus_for(task, &author);
        match slot_get!(handles, Review)?.assign_review(
            task_id,
            &format!("agent:{dispatcher}"),
            id,
            focus,
            false,
            None,
        ) {
            Ok(assigned) => {
                // The assignment may have given it to another seat.
                let reviewer = string(&assigned, "reviewerAgentId")
                    .unwrap_or(id)
                    .to_owned();
                return Ok(AutoReviewOutcome::ReviewAssigned { reviewer });
            }
            Err(error) if could_not_start(&error) => {
                return Ok(AutoReviewOutcome::Waiting(error.message));
            }
            Err(error) => match error.details.get("reason") {
                Some(JsonValue::String(reason)) if reason == "reviewer_invalid" => {}
                // The assignment sent the notice.
                Some(JsonValue::String(reason)) if reason == "review_waits_for_other_vendor" => {
                    return Ok(AutoReviewOutcome::Waiting(WAITING.into()));
                }
                Some(JsonValue::String(reason)) if reason == "review_diversity_unmet" => {}
                _ => return Err(error),
            },
        }
    }
    // Who reviews is the one review-vendor decision, asked with fresh
    // facts at every try: a dead seat re-asks until no seat is left.
    // Only a dispatcher assigns by itself; without one the task waits
    // as before.
    if string(task, "dispatchedBy").is_some() {
        // A slot that never chooses (an old fake): the seat order
        // below is cross-vendor idle first, then any seat, and each
        // ask still goes through the assignment, which asks the one
        // decision itself.
        let mut decision = slot_get!(handles, Review)?.choose_reviewer(task_id).ok();
        if decision.is_none() {
            for id in &ids {
                let row = agents.get_agent(id)?;
                if string(&row, "projectId") == Some(project)
                    && string(&row, "role") == Some("reviewer")
                    && string(&row, "status") == Some("IDLE")
                    && string(task, "assignee") != Some(id.as_str())
                    && slot_get!(handles, Review)?.cross_vendor(task_id, id)?
                {
                    let dispatcher = string(task, "dispatchedBy")
                        .ok_or_else(|| invalid("missing dispatcher"))?;
                    let author = agents.get_agent(sender)?;
                    let focus = review_focus_for(task, &author);
                    let assigned = match slot_get!(handles, Review)?.assign_review(
                        task_id,
                        &format!("agent:{dispatcher}"),
                        id,
                        focus,
                        false,
                        None,
                    ) {
                        // The task keeps the reason and the leader has heard it.
                        Err(error) if could_not_start(&error) => {
                            return Ok(AutoReviewOutcome::Waiting(error.message));
                        }
                        assigned => assigned?,
                    };
                    // The assignment may have given it to another seat.
                    let reviewer = string(&assigned, "reviewerAgentId")
                        .unwrap_or(id)
                        .to_owned();
                    return Ok(AutoReviewOutcome::ReviewAssigned { reviewer });
                }
            }
            // No free seat of another vendor: the assignment decides. It
            // queues on a busy or held one, lets a one-vendor project
            // review itself, or waits.
            for id in &ids {
                let row = agents.get_agent(id)?;
                if string(&row, "projectId") != Some(project)
                    || string(&row, "role") != Some("reviewer")
                    || string(&row, "status") == Some("RETIRED")
                    || string(task, "assignee") == Some(id.as_str())
                {
                    continue;
                }
                let dispatcher =
                    string(task, "dispatchedBy").ok_or_else(|| invalid("missing dispatcher"))?;
                let author = agents.get_agent(sender)?;
                let focus = review_focus_for(task, &author);
                match slot_get!(handles, Review)?.assign_review(
                    task_id,
                    &format!("agent:{dispatcher}"),
                    id,
                    focus,
                    false,
                    None,
                ) {
                    Ok(assigned) => {
                        let reviewer = string(&assigned, "reviewerAgentId")
                            .unwrap_or(id)
                            .to_owned();
                        return Ok(AutoReviewOutcome::ReviewAssigned { reviewer });
                    }
                    Err(error) if could_not_start(&error) => {
                        return Ok(AutoReviewOutcome::Waiting(error.message));
                    }
                    Err(error) => match error.details.get("reason") {
                        Some(JsonValue::String(reason)) if reason == "reviewer_invalid" => {}
                        // The assignment sent the notice.
                        Some(JsonValue::String(reason))
                            if reason == "review_waits_for_other_vendor" =>
                        {
                            return Ok(AutoReviewOutcome::Waiting(WAITING.into()));
                        }
                        Some(JsonValue::String(reason)) if reason == "review_diversity_unmet" => {
                            break;
                        }
                        _ => return Err(error),
                    },
                }
            }
        }
        // Bounded re-asks: a seat that keeps dying stops the loop.
        for _ in 0..ids.len() + 1 {
            let Some(decided) = decision.take() else {
                break;
            };
            let seat = match decided.choice {
                wefton_contracts::review_choice::ReviewChoice::Assign { seat, .. }
                | wefton_contracts::review_choice::ReviewChoice::Wait { seat } => seat,
                wefton_contracts::review_choice::ReviewChoice::Tell { .. } => break,
            };
            let dispatcher =
                string(task, "dispatchedBy").ok_or_else(|| invalid("missing dispatcher"))?;
            let author = agents.get_agent(sender)?;
            let focus = review_focus_for(task, &author);
            match slot_get!(handles, Review)?.assign_review(
                task_id,
                &format!("agent:{dispatcher}"),
                &seat,
                focus,
                false,
                None,
            ) {
                Ok(assigned) => {
                    let reviewer = string(&assigned, "reviewerAgentId")
                        .unwrap_or(&seat)
                        .to_owned();
                    return Ok(AutoReviewOutcome::ReviewAssigned { reviewer });
                }
                Err(error) if could_not_start(&error) => {
                    return Ok(AutoReviewOutcome::Waiting(error.message));
                }
                Err(error) => match error.details.get("reason") {
                    // The seat died between the facts and the take: ask
                    // again with fresh facts.
                    Some(JsonValue::String(reason)) if reason == "reviewer_invalid" => {
                        match slot_get!(handles, Review)?.choose_reviewer(task_id) {
                            Ok(next) => decision = Some(next),
                            Err(_) => break,
                        }
                    }
                    // The assignment sent the notice.
                    Some(JsonValue::String(reason))
                        if reason == "review_waits_for_other_vendor" =>
                    {
                        return Ok(AutoReviewOutcome::Waiting(WAITING.into()));
                    }
                    Some(JsonValue::String(reason)) if reason == "review_diversity_unmet" => break,
                    _ => return Err(error),
                },
            }
        }
    }
    // No seat takes it now: the task keeps the wish and the runner looks again.
    if slot_get!(handles, Review)?
        .note_seat_wait(task_id, true)?
        .is_some()
    {
        return Ok(AutoReviewOutcome::Waiting(WAITING.into()));
    }
    let creator = string(task, "creator").ok_or_else(|| invalid("missing creator"))?;
    for id in ids {
        let row = agents.get_agent(&id)?;
        if string(&row, "projectId") == Some(project)
            && string(&row, "status") != Some("RETIRED")
            && (id == creator.strip_prefix("agent:").unwrap_or(creator)
                || (creator.starts_with("human:") && string(&row, "role") == Some("leader")))
        {
            // When the instruction-file look failed, no reviewer can be
            // assigned and the task waits: the leader still hears why the
            // task counts as changed, the same note a delivery would carry.
            let waiting = match &task {
                JsonValue::Object(fields) => {
                    match wefton_contracts::review_wait::instruction_note(fields) {
                        Some(note) => format!(
                            "{WAITING} ({note}). When one is free run `{assign}`; a person or the leader may allow the same vendor by adding `--override-diversity` / 審查等待中（{note}）：沒有可啟動的其他廠商審查席位。有空位後執行 `{assign}`；使用者或 leader 加上 `--override-diversity` 可允許同廠商"
                        ),
                        None => format!(
                            "{WAITING}. When one is free run `{assign}`; a person or the leader may allow the same vendor by adding `--override-diversity` / 審查等待中：沒有可啟動的其他廠商審查席位。有空位後執行 `{assign}`；使用者或 leader 加上 `--override-diversity` 可允許同廠商"
                        ),
                    }
                }
                _ => format!(
                    "{WAITING}. When one is free run `{assign}`; a person or the leader may allow the same vendor by adding `--override-diversity` / 審查等待中：沒有可啟動的其他廠商審查席位。有空位後執行 `{assign}`；使用者或 leader 加上 `--override-diversity` 可允許同廠商"
                ),
            };
            let key = format!("auto-review:{task_id}:{revision}:waiting");
            crate::notice_policy::send_addressed_user_notice(
                &*slot_get!(handles, Messages)?,
                &wefton_contracts::proto_envelope::EnvelopeInput {
                    project_id: project.into(),
                    from: sender.into(),
                    to: id,
                    message_type: wefton_contracts::proto_vocab::MessageType::Info,
                    body: std::collections::BTreeMap::from([(
                        "text".into(),
                        JsonValue::String(waiting),
                    )]),
                    idempotency_key: key.clone(),
                    task_id: Some(task_id.into()),
                    thread_id: None,
                    correlation_id: None,
                    priority: None,
                    response_required: None,
                    message_id: Some(key),
                    context_policy: None,
                },
            )?;
            break;
        }
    }
    Ok(AutoReviewOutcome::Waiting(WAITING.into()))
}
