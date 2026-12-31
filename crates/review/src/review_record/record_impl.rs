use std::collections::BTreeMap;
use std::time::SystemTime;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{StoredRecord, WriteAttempt, again_on_conflict};

use super::support::{
    MESSAGES, Queued, TASKS, as_object, as_u64, iso_time, queue_message, record_json, refuse,
    str_of, text, u64_of, unsigned,
};
use super::{
    PatchReturnOutcome, PatchSkip, RecordOutcome, RecordRefusal, RecordRequest, ReviewRecorder,
    StoredReview,
};

type Res<T> = Result<T, WeftonError>;

pub(super) fn refusal(kind: &RecordRefusal) -> WeftonError {
    let (code, reason, message) = match kind {
        RecordRefusal::ReviewerIsAssignee => (
            ErrorCode::Forbidden,
            "reviewer_is_assignee",
            "the assignee cannot review its own task",
        ),
        RecordRefusal::DiversityUnmet => (
            ErrorCode::Forbidden,
            "diversity_unmet",
            "the reviewer does not satisfy the review diversity policy",
        ),
        RecordRefusal::RequestMismatch => (
            ErrorCode::InvalidInput,
            "review_request_mismatch",
            "the review request does not name this reviewer and task",
        ),
        RecordRefusal::ArtifactMismatch => (
            ErrorCode::Conflict,
            "review_artifact_mismatch",
            "the verdict artifact differs from the review request artifact",
        ),
        RecordRefusal::ReviewerNotAssigned => (
            ErrorCode::Forbidden,
            "reviewer_not_assigned",
            "the reviewer is not assigned to this task",
        ),
        RecordRefusal::RequestStale => (
            ErrorCode::Conflict,
            "review_request_stale",
            "the review request belongs to an older report revision or a newer matching request exists",
        ),
    };
    refuse(code, message, reason)
}

fn now(recorder: &ReviewRecorder) -> Res<SystemTime> {
    recorder
        ._clock
        .as_ref()
        .map(|clock| clock.now())
        .ok_or_else(|| {
            refuse(
                ErrorCode::Unsupported,
                "the review recorder has no clock",
                "review_recorder_clock",
            )
        })
}

fn project_lock(
    recorder: &ReviewRecorder,
    project_id: &str,
) -> Res<wefton_state_ports::store::project_lock::ProjectLock> {
    if project_id.is_empty() || project_id.contains(['/', '\\']) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "the task has no usable project id",
            "project_id_invalid",
        ));
    }
    wefton_state_ports::store::project_lock::ProjectLock::acquire(
        recorder._state.store(),
        project_id,
    )
}

fn load_task(recorder: &ReviewRecorder, task_id: &str) -> Res<StoredRecord> {
    recorder
        ._state
        .store()
        .get(TASKS, task_id)?
        .ok_or_else(|| refuse(ErrorCode::NotFound, "task not found", "task_not_found"))
}

fn verdict_text(verdict: &Verdict) -> &'static str {
    match verdict {
        Verdict::Pass => "PASS",
        Verdict::Fail => "FAIL",
    }
}

fn revision_of(task: &StoredRecord) -> u64 {
    u64_of(&task.fields, "reportRevision", 1)
}

fn artifact_equal(left: &JsonValue, right: &JsonValue) -> bool {
    if let (Some(a), Some(b)) = (as_object(left), as_object(right)) {
        let head = |map: &BTreeMap<String, JsonValue>| map.get("head").cloned();
        let diff = |map: &BTreeMap<String, JsonValue>| map.get("diffSha256").cloned();
        if head(a).is_some() && head(b).is_some() && diff(a).is_some() && diff(b).is_some() {
            return head(a) == head(b) && diff(a) == diff(b);
        }
    }
    left == right
}

fn message_body(message: &StoredRecord) -> Option<&BTreeMap<String, JsonValue>> {
    message.fields.get("body").and_then(as_object)
}

fn body_text(message: &StoredRecord, key: &str) -> String {
    message_body(message).map_or_else(String::new, |body| str_of(body, key))
}

fn message_artifact(message: &StoredRecord) -> Option<JsonValue> {
    match message_body(message)?.get("artifact") {
        Some(value @ JsonValue::Object(_)) => Some(value.clone()),
        _ => None,
    }
}

struct Senders {
    leader: Option<String>,
    creator: String,
    assignee: String,
    reviewer: String,
}

impl Senders {
    fn allows(&self, from: &str) -> bool {
        if from.is_empty() || from == self.reviewer || from == self.assignee {
            return false;
        }
        from.starts_with("human:")
            || (!self.creator.is_empty() && from == self.creator)
            || self.leader.as_deref() == Some(from)
    }
}

fn check_model(recorder: &ReviewRecorder, reviewer: &str, message: &StoredRecord) -> Res<()> {
    let recorded = body_text(message, "model");
    let agent = recorder._agents.get_agent(reviewer)?;
    let current = as_object(&agent)
        .map(|map| str_of(map, "model"))
        .unwrap_or_default();
    if recorded.is_empty() || current.is_empty() {
        return Err(refuse(
            ErrorCode::Conflict,
            "the review request or the reviewer has no model recorded, so the model cannot be checked",
            "review_model_missing",
        ));
    }
    if recorded != current {
        return Err(refuse(
            ErrorCode::Conflict,
            "the reviewer model differs from the model recorded on the review request",
            "review_model_mismatch",
        ));
    }
    Ok(())
}

pub(super) fn find_request(
    recorder: &ReviewRecorder,
    project_id: &str,
    task: &StoredRecord,
    request: &RecordRequest,
) -> Res<Option<StoredRecord>> {
    let revision = revision_of(task);
    let reviewer = request.reviewer_agent_id.as_str();
    let senders = Senders {
        leader: recorder._agents.current_leader(project_id).ok().flatten(),
        creator: str_of(&task.fields, "creator"),
        assignee: str_of(&task.fields, "assignee"),
        reviewer: reviewer.to_string(),
    };
    let mut candidates = recorder._state.store().list(MESSAGES, &|message| {
        str_of(&message.fields, "project_id") == project_id
            && str_of(&message.fields, "to") == reviewer
            && body_text(message, "kind") == "review_request"
            && body_text(message, "taskId") == task.id
            && senders.allows(&str_of(&message.fields, "from"))
    })?;
    candidates.sort_by_key(|message| u64_of(&message.fields, "seq", 0));
    let revision_of_message = |message: &StoredRecord| {
        message_body(message)
            .and_then(|body| body.get("reportRevision"))
            .and_then(as_u64)
            .unwrap_or(1)
    };
    let matches_artifact =
        |message: &StoredRecord| match (&request.artifact, message_artifact(message)) {
            (Some(given), Some(bound)) => artifact_equal(given, &bound),
            _ => false,
        };
    if let Some(id) = request.request_message_id.as_deref() {
        let position = candidates
            .iter()
            .position(|message| message.id == id || str_of(&message.fields, "message_id") == id)
            .ok_or_else(|| refusal(&RecordRefusal::RequestMismatch))?;
        let found = candidates[position].clone();
        if revision_of_message(&found) != revision {
            return Err(refusal(&RecordRefusal::RequestStale));
        }
        if !matches_artifact(&found) {
            return Err(refusal(&RecordRefusal::ArtifactMismatch));
        }
        let own = message_artifact(&found);
        let same_artifact = |message: &StoredRecord| match (&own, message_artifact(message)) {
            (Some(a), Some(b)) => artifact_equal(a, &b),
            (None, None) => true,
            _ => false,
        };
        if candidates[position + 1..]
            .iter()
            .any(|message| revision_of_message(message) == revision && same_artifact(message))
        {
            return Err(refusal(&RecordRefusal::RequestStale));
        }
        check_model(recorder, reviewer, &found)?;
        return Ok(Some(found));
    }
    if candidates.is_empty() {
        return Ok(None);
    }
    let current: Vec<StoredRecord> = candidates
        .into_iter()
        .filter(|message| revision_of_message(message) == revision)
        .collect();
    if current.is_empty() {
        return Err(refusal(&RecordRefusal::RequestStale));
    }
    let found = current
        .into_iter()
        .rev()
        .find(|message| matches_artifact(message))
        .ok_or_else(|| refusal(&RecordRefusal::ArtifactMismatch))?;
    check_model(recorder, reviewer, &found)?;
    Ok(Some(found))
}

pub(super) fn match_request(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
) -> Res<Option<String>> {
    let task = load_task(recorder, &request.task_id)?;
    let project_id = str_of(&task.fields, "projectId");
    Ok(find_request(recorder, &project_id, &task, request)?.map(|message| message.id))
}

fn review_json(
    request: &RecordRequest,
    id: &str,
    revision: u64,
    artifact: Option<&JsonValue>,
    request_id: Option<&str>,
    model: Option<&str>,
    at: &str,
) -> JsonValue {
    let checks = request.checks.as_ref().map_or_else(Vec::new, |lines| {
        lines
            .iter()
            .map(|line| {
                JsonValue::Object(BTreeMap::from([
                    ("name".to_string(), text(&line.name)),
                    (
                        "exitCode".to_string(),
                        JsonValue::Number(JsonNumber::from_i64(line.exit_code)),
                    ),
                ]))
            })
            .collect()
    });
    let optional = |value: Option<&str>| value.map_or(JsonValue::Null, text);
    JsonValue::Object(BTreeMap::from([
        ("id".to_string(), text(id)),
        (
            "reviewerAgentId".to_string(),
            text(&request.reviewer_agent_id),
        ),
        ("verdict".to_string(), text(verdict_text(&request.verdict))),
        ("summary".to_string(), optional(request.summary.as_deref())),
        (
            "artifact".to_string(),
            artifact.cloned().unwrap_or(JsonValue::Null),
        ),
        ("reportRevision".to_string(), unsigned(revision)),
        ("at".to_string(), text(at)),
        ("checks".to_string(), JsonValue::Array(checks)),
        (
            "readOnlyReview".to_string(),
            JsonValue::Bool(request.read_only_review.unwrap_or(false)),
        ),
        ("requestMessageId".to_string(), optional(request_id)),
        (
            "signedBy".to_string(),
            text(&format!("agent:{}", request.reviewer_agent_id)),
        ),
        ("model".to_string(), optional(model)),
        ("kind".to_string(), text("internal")),
        ("requestId".to_string(), JsonValue::Null),
    ]))
}

fn find_existing(
    task: &StoredRecord,
    reviewer: &str,
    revision: u64,
    request: &str,
) -> Option<JsonValue> {
    let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") else {
        return None;
    };
    let mut candidates = reviews.iter().rev().filter_map(|review| {
        let map = as_object(review)?;
        (str_of(map, "reviewerAgentId") == reviewer && u64_of(map, "reportRevision", 1) == revision)
            .then_some((review, str_of(map, "requestMessageId")))
    });
    let (latest, latest_request) = candidates.next()?;
    if latest_request == request {
        return Some(latest.clone());
    }
    candidates
        .find_map(|(entry, id)| (id == request).then_some(entry))
        .or(Some(latest))
        .cloned()
}

fn stored_checks(map: &BTreeMap<String, JsonValue>) -> Vec<(String, i64)> {
    let Some(JsonValue::Array(items)) = map.get("checks") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(as_object)
        .map(|item| {
            let code = match item.get("exitCode") {
                Some(JsonValue::Number(JsonNumber::Signed(n))) => *n,
                Some(JsonValue::Number(JsonNumber::Unsigned(n))) => {
                    i64::try_from(*n).unwrap_or(i64::MAX)
                }
                _ => i64::MIN,
            };
            (str_of(item, "name"), code)
        })
        .collect()
}

/// The findings are signed with the verdict; rows written before this carry no
/// hash of them.
fn findings_hash(request: &RecordRequest) -> String {
    wefton_foundation::sha256_hex(format!("{:?}", request.findings).as_bytes())
}

fn same_verdict(existing: &JsonValue, request: &RecordRequest) -> bool {
    let Some(map) = as_object(existing) else {
        return false;
    };
    let summary_same = match (map.get("summary"), request.summary.as_deref()) {
        (None | Some(JsonValue::Null), None) => true,
        (Some(JsonValue::String(stored)), Some(given)) => stored == given,
        _ => false,
    };
    let artifact_same = match (&request.artifact, map.get("artifact")) {
        (Some(given), Some(stored @ JsonValue::Object(_))) => {
            artifact_equal(given, &super::repair::unbound_artifact(stored))
        }
        (Some(_), _) => false,
        (None, _) => true,
    };
    let given_checks: Vec<(String, i64)> = request
        .checks
        .iter()
        .flatten()
        .map(|line| (line.name.clone(), line.exit_code))
        .collect();
    let stored_mode = matches!(map.get("readOnlyReview"), Some(JsonValue::Bool(true)));
    str_of(map, "verdict") == verdict_text(&request.verdict)
        && summary_same
        && artifact_same
        && stored_checks(map) == given_checks
        && map
            .get("findingsHash")
            .is_none_or(|stored| *stored == text(&findings_hash(request)))
        && stored_mode == request.read_only_review.unwrap_or(false)
}

fn stored_review(request: &RecordRequest, id: &str, revision: u64, at: SystemTime) -> StoredReview {
    StoredReview {
        id: id.to_string(),
        reviewer_agent_id: request.reviewer_agent_id.clone(),
        verdict: request.verdict.clone(),
        summary: request.summary.clone(),
        artifact: request.artifact.clone(),
        report_revision: revision,
        at,
        checks: request.checks.clone().unwrap_or_default(),
        read_only_review: request.read_only_review.unwrap_or(false),
    }
}

pub(super) fn record(recorder: &ReviewRecorder, request: &RecordRequest) -> Res<RecordOutcome> {
    if request.reviewer_agent_id.trim().is_empty()
        || request.actor != format!("agent:{}", request.reviewer_agent_id)
    {
        return Err(refuse(
            ErrorCode::Forbidden,
            "a verdict is signed by the reviewer agent itself",
            "reviewer_signature_mismatch",
        ));
    }
    let preview = load_task(recorder, &request.task_id)?;
    let project_id = str_of(&preview.fields, "projectId");
    again_on_conflict(recorder._state.store(), |attempt| {
        let _lock = project_lock(recorder, &project_id)?;
        record_locked(recorder, request, &project_id, attempt)
    })
}

struct Done {
    task: JsonValue,
    record: StoredReview,
    patch: Option<PatchReturnOutcome>,
}

fn record_locked(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
    project_id: &str,
    attempt: &mut WriteAttempt,
) -> Res<RecordOutcome> {
    let task = load_task(recorder, &request.task_id)?;
    let reviewer = request.reviewer_agent_id.as_str();
    let assigned = str_of(&task.fields, "reviewerAgentId");
    let copy_owner = task
        .fields
        .get("reviewCopy")
        .and_then(|value| super::super::review_copy::binding::parse_stored_copy(value).ok())
        .map(|copy| copy.reviewer_agent_id)
        .unwrap_or_default();
    let owns_copy = (assigned.is_empty() || assigned == reviewer)
        && (copy_owner.is_empty() || copy_owner == reviewer);
    let export_copy = owns_copy && !request.read_only_review.unwrap_or(false);
    let result = if str_of(&task.fields, "assignee") == reviewer {
        Err(refusal(&RecordRefusal::ReviewerIsAssignee))
    } else {
        let evidence = crate::runtime_evidence::Evidence::from_agents(
            recorder._state.project_store(project_id)?,
            recorder._agents.as_ref(),
            &str_of(&task.fields, "assignee"),
            reviewer,
        )?;
        record_checked(
            recorder,
            request,
            project_id,
            &task,
            export_copy,
            &evidence,
            attempt,
        )
    };
    if let Err(error) = &result
        && (wefton_state_ports::store::is_record_conflict(error)
            || super::repair::keep_copy_for_retry(error))
    {
        return Err(error.clone());
    }
    if !owns_copy {
        return result.map(|done| RecordOutcome {
            task: done.task,
            warnings: Vec::new(),
            recorded: None,
            patch_return: PatchReturnOutcome::NoDiff(PatchSkip::NoCopy),
        });
    }
    let reason = if result.is_ok() {
        super::super::review_copy::CopyRemovalReason::Verdict
    } else {
        super::super::review_copy::CopyRemovalReason::Failure
    };
    let removal = super::super::review_copy::expire_review_copy(
        &recorder._copies,
        &request.task_id,
        reason,
        None,
    );
    let mut done = result?;
    // Shown as it is now, after the copy was removed.
    done.task = record_json(&load_task(recorder, &request.task_id)?);
    let record = &done.record;
    let previous_cleanup = super::repair::cleanup_error(&task, &record.id);
    let removal = match (previous_cleanup, removal) {
        (Some(error), _) => Err(error),
        (None, Err(error)) => Err(super::repair::remember_cleanup_error(
            recorder._state.store(),
            &request.task_id,
            &record.id,
            &error,
        )?),
        (None, Ok(removal)) => Ok(removal),
    };
    let patch_return = match (&record.verdict, removal, done.patch.take()) {
        (_, Err(error), _) => PatchReturnOutcome::Infrastructure(error),
        (_, Ok(_), Some(patch)) => patch,
        (Verdict::Pass, Ok(_), None) => PatchReturnOutcome::NoDiff(PatchSkip::Pass),
        (Verdict::Fail, Ok(_), None) if record.read_only_review => {
            PatchReturnOutcome::NoDiff(PatchSkip::ReadOnly)
        }
        (Verdict::Fail, Ok(None), None) => PatchReturnOutcome::NoDiff(PatchSkip::NoCopy),
        (Verdict::Fail, Ok(Some(_)), None) => PatchReturnOutcome::NoDiff(PatchSkip::Unchanged),
    };
    Ok(RecordOutcome {
        task: done.task,
        warnings: Vec::new(),
        recorded: None,
        patch_return,
    })
}

fn record_checked(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
    project_id: &str,
    task: &StoredRecord,
    export_copy: bool,
    evidence: &crate::runtime_evidence::Evidence,
    attempt: &mut WriteAttempt,
) -> Res<Done> {
    let store = recorder._state.store();
    let reviewer = request.reviewer_agent_id.as_str();
    let revision = revision_of(task);
    let max =
        crate::review::loop_sync::max_rework_rounds(recorder._state.as_ref(), project_id, task)?;
    let assigned = str_of(&task.fields, "reviewerAgentId");
    if !assigned.is_empty() && assigned != reviewer {
        return Err(refusal(&RecordRefusal::ReviewerNotAssigned));
    }
    let Some(linked) = find_request(recorder, project_id, task, request)? else {
        return Err(refusal(&RecordRefusal::RequestMismatch));
    };
    let oid =
        crate::review_copy::binding::reviewed_oid(store, task, reviewer, revision, &linked.id)?;
    let live = match task.fields.get("assignee") {
        Some(JsonValue::String(assignee)) if recorder._copies._git.is_some() => store
            .get("agents", assignee)?
            .filter(|agent| str_of(&agent.fields, "projectId") == project_id)
            .and_then(|agent| {
                super::lifecycle::live_worker_tip(recorder, &agent, task).unwrap_or_default()
            }),
        _ => None,
    };
    if let Some(existing) = find_existing(task, reviewer, revision, &linked.id).filter(|row| {
        oid.is_none()
            || as_object(row).is_some_and(|fields| str_of(fields, "requestMessageId") == linked.id)
    }) {
        let existing_map = as_object(&existing);
        let stored_request = existing_map.map(|map| str_of(map, "requestMessageId"));
        if stored_request.as_deref() != Some(linked.id.as_str()) {
            return Err(refusal(&RecordRefusal::RequestMismatch));
        }
        if !same_verdict(&existing, request) {
            return Err(refuse(
                ErrorCode::Conflict,
                "a different verdict is already recorded for this task revision and reviewer",
                "review_conflict",
            ));
        }
        let at = now(recorder)?;
        let existing_id = existing_map
            .map(|map| str_of(map, "id"))
            .unwrap_or_default();
        let record = stored_review(request, &existing_id, revision, at);
        let mut current = task.clone();
        attempt.write(wefton_feature_ports::review_freshness::reconcile(
            store,
            &mut current,
            &request.actor,
            live.as_deref(),
        ))?;
        resume_fail(recorder, &current, &record, max)?;
        let patch = existing_map.and_then(super::repair::replayed);
        return Ok(Done {
            task: record_json(&load_task(recorder, &request.task_id)?),
            record,
            patch,
        });
    }
    if str_of(&task.fields, "state") != "REPORTED" {
        return Err(refuse(
            ErrorCode::InvalidTransition,
            "a verdict needs a REPORTED task",
            "task_not_reported",
        ));
    }
    let model = body_text(&linked, "model");
    let bound = message_artifact(&linked).or_else(|| request.artifact.clone());
    let at = now(recorder)?;
    let stamp = iso_time(at).ok_or_else(|| {
        refuse(
            ErrorCode::InvalidInput,
            "clock time is out of range",
            "clock_out_of_range",
        )
    })?;
    let id = if oid.is_some() {
        super::lifecycle::stable_id("review", &linked.id)
    } else {
        format!("{}:{}:{}", request.task_id, reviewer, revision)
    };
    let export = if export_copy {
        super::repair::export(recorder, task)?
    } else {
        super::repair::Export::NoCopy
    };
    let mut json = review_json(
        request,
        &id,
        revision,
        bound.as_ref(),
        Some(linked.id.as_str()),
        Some(&model),
        &stamp,
    );
    if let JsonValue::Object(fields) = &mut json {
        evidence.stamp(fields);
        fields.insert(
            "reviewedOid".into(),
            oid.map_or(JsonValue::Null, JsonValue::String),
        );
        fields.insert("findingsHash".into(), text(&findings_hash(request)));
    }
    let mut record = stored_review(request, &id, revision, at);
    record.artifact = bound;
    super::repair::apply(
        &mut json,
        &mut record.artifact,
        &export,
        &request.verdict,
        record.read_only_review,
    );
    if let JsonValue::Object(fields) = &mut json {
        let round = u32::try_from(u64_of(&task.fields, "reworkRound", 0)).unwrap_or(u32::MAX);
        fields.extend(crate::review::ledger::outcome::build(
            &record,
            &request.findings,
            &crate::review::ledger::Grader::Model,
            Some(&task.id),
            round,
            None,
            Some(&task.fields),
        ));
    }
    let patch = as_object(&json).and_then(super::repair::replayed);
    let mut updated = task.clone();
    let mut reviews = match updated.fields.remove("reviews") {
        Some(JsonValue::Array(items)) => items,
        _ => Vec::new(),
    };
    reviews.push(json);
    updated
        .fields
        .insert("reviews".into(), JsonValue::Array(reviews));
    updated.fields.insert("updatedAt".into(), text(&stamp));
    let stale = match live {
        Some(tip) => {
            wefton_feature_ports::review_freshness::observe(&mut updated, &request.actor, &tip)?
        }
        None => Vec::new(),
    };
    if stale.is_empty() {
        attempt.write(
            store.update(TASKS, &request.task_id, Some(task.version), &mut |_| {
                Ok(Some(updated.clone()))
            }),
        )?;
    } else {
        attempt.write(store.commit_audited_at_head(
            &[wefton_state_ports::store::AuditedChange::Replace {
                collection: TASKS.into(),
                record: updated,
            }],
            &stale,
        ))?;
    }
    if record.verdict == Verdict::Fail {
        let routed = route_locked(recorder, project_id, &request.task_id, &record, max);
        if let Err(error) = routed
            && error.code != ErrorCode::LimitExceeded
        {
            return Err(error);
        }
    }
    Ok(Done {
        task: record_json(&load_task(recorder, &request.task_id)?),
        record,
        patch,
    })
}

#[path = "record_route.rs"]
mod record_route;
pub(super) use record_route::route;
use record_route::{resume_fail, route_locked};

#[cfg(test)]
mod tests {
    use super::*;

    fn senders() -> Senders {
        Senders {
            leader: Some("agent:lead1".into()),
            creator: "agent:w1".into(),
            assignee: "agent:w1".into(),
            reviewer: "agent:rev1".into(),
        }
    }

    #[test]
    fn senders_refuse_a_model_claim() {
        let senders = senders();
        assert!(senders.allows("human:op"));
        assert!(
            !senders.allows("model:atlas"),
            "a bare model claim is not a sender"
        );
        assert!(senders.allows("agent:lead1"));
        assert!(!senders.allows("agent:rev1"));
        assert!(!senders.allows("agent:w1"));
        assert!(!senders.allows("agent:stranger"));
        assert!(!senders.allows(""));
    }
}
