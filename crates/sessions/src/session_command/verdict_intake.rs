use super::*;
use sha2::Digest as _;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_contracts::turn_contract::{TurnRequest, TurnResult};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::messages::{
    MAX_SETTLEMENT_REPLY_BYTES, MessageService, bound_settlement_reply, reply_evidence,
};
use wefton_feature_ports::notice_policy::send_addressed_user_notice;
use wefton_feature_ports::review::ReviewService;
use wefton_review_rules::review_directives::{
    DirectiveKind, ReviewDirective, Verdict, review_directives_of, review_question_of,
    verdict_correction_text,
};
use wefton_state_ports::store::{InsertRecord, StorePort};

const ATTEMPTS: &str = "verdict-attempts";
const PENDING_ROTATIONS: &str = "review-rotation-pending";
const TRIED_BY_SET_FIELD: &str = "reviewTriedBySet";
const EXHAUSTED_REVISION_FIELD: &str = "reviewExhaustedRevision";
const EXHAUSTED_PARTS_FIELD: &str = "reviewExhaustedParts";

fn set_part_key(revision: u64, part: Option<&str>) -> String {
    format!("{}:{}", revision, part.unwrap_or("_single"))
}

fn current_part_id(
    task: &wefton_state_ports::store::StoredRecord,
    reviewer: &str,
    request: &str,
    revision: u64,
) -> Option<String> {
    let stored = match task.fields.get("reviewPartsRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            u64::try_from(*n).unwrap_or(0)
        }
        _ => return None,
    };
    if stored != revision {
        return None;
    }
    let Some(JsonValue::Object(parts)) = task.fields.get("reviewParts") else {
        return None;
    };
    for (part_id, entry) in parts {
        let JsonValue::Object(entry) = entry else {
            continue;
        };
        if entry.get("reviewer") == Some(&JsonValue::String(reviewer.into()))
            && entry.get("request") == Some(&JsonValue::String(request.into()))
        {
            return Some(part_id.clone());
        }
    }
    None
}

fn pending_parts_for_revision(
    task: &wefton_state_ports::store::StoredRecord,
    revision: u64,
) -> Vec<String> {
    let current = match task.fields.get("reportRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            u64::try_from(*n).unwrap_or(1)
        }
        _ => 1,
    };
    if current != revision {
        return Vec::new();
    }
    let stored = match task.fields.get("reviewPartsRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            u64::try_from(*n).unwrap_or(0)
        }
        _ => 0,
    };
    if stored != revision {
        return Vec::new();
    }
    let parts: Vec<String> = match task.fields.get("reviewParts") {
        Some(JsonValue::Object(parts)) => parts.keys().cloned().collect(),
        _ => return Vec::new(),
    };
    if parts.is_empty() {
        return Vec::new();
    }
    let decided: std::collections::BTreeSet<String> = match task.fields.get("reviewPartVerdicts") {
        Some(JsonValue::Object(verdicts)) => verdicts.keys().cloned().collect(),
        _ => std::collections::BTreeSet::new(),
    };
    let mut pending: Vec<String> = parts
        .into_iter()
        .filter(|part| !decided.contains(part))
        .collect();
    pending.sort();
    pending.truncate(4);
    pending
}

fn audit(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    action: &str,
    data: std::collections::BTreeMap<String, JsonValue>,
) {
    let scope = JsonValue::String(turn.project_id.clone());
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", turn.agent_id),
        action,
        &scope,
        &JsonValue::String(turn.turn_id.clone()),
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    );
    if let Ok(event) = event {
        let _ = coordinator._store.audit().append(&event, &mut |_| {});
    }
}

fn text<'a>(
    fields: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

/// The kept reply of an earlier attempt, when it is a final answer. A row
/// without the mark counts as early and reads as nothing.
pub(super) fn stored_attempt(
    store: &dyn StorePort,
    request: &str,
) -> Result<Option<wefton_contracts::turn_text::FinalAnswer>, WeftonError> {
    let row = store.get(ATTEMPTS, request)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let Some(JsonValue::String(previous)) = row.fields.get("reply") else {
        return Ok(None);
    };
    Ok(wefton_contracts::turn_text::TurnText::from_stored(
        previous.clone(),
        row.fields.get("early").and_then(|mark| match mark {
            JsonValue::Bool(mark) => Some(*mark),
            _ => None,
        }),
    )
    .final_answer())
}

fn pair(key: &str, value: &str) -> (String, JsonValue) {
    (key.into(), JsonValue::String(value.into()))
}

fn stable_hex(key: &str) -> String {
    sha2::Sha256::digest(key.as_bytes())[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn stable_message_id(key: &str) -> String {
    format!("msg_{}", stable_hex(key))
}

fn valid_verdict(
    previous: Option<&wefton_contracts::turn_text::FinalAnswer>,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    task_id: &str,
) -> (Option<(Verdict, String)>, bool) {
    let mut found: Option<(Verdict, String)> = None;
    for directive in [previous, reply]
        .into_iter()
        .flatten()
        .flat_map(|said| review_directives_of(said.text()))
    {
        if matches!(
            directive,
            ReviewDirective::Malformed {
                kind: DirectiveKind::Verdict,
                ..
            }
        ) {
            return (None, false);
        }
        if let ReviewDirective::Verdict {
            verdict,
            task_id: named,
            summary,
            ..
        } = directive
        {
            if found.is_some() {
                return (None, false);
            }
            if named.as_deref().is_some_and(|named| named != task_id) {
                return (None, false);
            }
            found = Some((verdict, summary));
        }
    }
    let question = [previous, reply]
        .into_iter()
        .flatten()
        .any(|said| review_question_of(said.text()).is_some());
    (found, question)
}

/// The stable cause of a verdict miss: a verdict line that named another
/// task (the one copy error a verdict can still have), a turn that asked a
/// question instead of giving a verdict, or the stored cause of the first
/// miss when this turn adds nothing new.
fn miss_cause(
    task_id: &str,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    stored: Option<&str>,
) -> Option<&'static str> {
    if let Some(reply) = reply {
        if review_directives_of(reply.text()).iter().any(|directive| {
            matches!(directive, ReviewDirective::Verdict { task_id: Some(named), .. } if named != task_id)
        }) {
            return Some("wrong_task_id");
        }
        if review_question_of(reply.text()).is_some() {
            return Some("question_without_verdict");
        }
    }
    match stored {
        Some("question_without_verdict") => Some("question_without_verdict"),
        _ => None,
    }
}

/// The audit data of a correction; `cause` carries the miss cause when the
/// miss has one worth naming.
fn correction_data(
    task_id: &str,
    request: &str,
    outcome: &str,
    cause: Option<&str>,
) -> std::collections::BTreeMap<String, JsonValue> {
    let mut data: std::collections::BTreeMap<_, _> = [
        pair("task", task_id),
        pair("request", request),
        pair("outcome", outcome),
    ]
    .into();
    if let Some(cause) = cause {
        data.extend([pair("cause", cause)]);
    }
    data
}

/// The one open review request the task holds for `reviewer`, if exactly
/// one names them: the single request, or one review part. Several matches
/// are ambiguous and adopt nothing.
fn open_request_for(
    task: &wefton_state_ports::store::StoredRecord,
    reviewer: &str,
) -> Option<String> {
    let fields = &task.fields;
    if fields.get("reviewPartsRevision") == fields.get("reportRevision")
        && let Some(JsonValue::Object(parts)) = fields.get("reviewParts")
        && !parts.is_empty()
    {
        let mut open = parts.iter().filter_map(|(part, entry)| {
            let JsonValue::Object(entry) = entry else { return None };
            if text(entry, "reviewer") != Some(reviewer)
                || matches!(fields.get("reviewPartVerdicts"), Some(JsonValue::Object(done)) if done.contains_key(part))
            {
                return None;
            }
            text(entry, "request")
        });
        let (Some(request), None) = (open.next(), open.next()) else {
            return None;
        };
        return Some(request.to_owned());
    }
    if text(fields, "reviewerAgentId") == Some(reviewer) {
        return text(fields, "reviewRequestMessageId").map(str::to_owned);
    }
    None
}

/// Records a VERDICT line answered to a question (not to the review request
/// itself) when the replier holds this task's open review request. Anything
/// else — no task on the message, another project, no or several open
/// requests, a stale binding, an already recorded verdict, no verdict in
/// the answer — is words, handled like any non-review turn: silently.
fn adopt_open_request_verdict(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let message = store.get("messages", &turn.message_id)?;
    let task_id = message
        .as_ref()
        .and_then(|row| text(&row.fields, "task_id").map(str::to_string));
    let asked = message.as_ref().is_some_and(|row| {
        text(&row.fields, "project_id") == Some(turn.project_id.as_str())
            && text(&row.fields, "to") == Some(turn.agent_id.as_str())
    });
    let (Some(task_id), true) = (task_id, asked) else {
        return Ok(());
    };
    let task = store.get("tasks", &task_id)?;
    let request = task
        .as_ref()
        .filter(|task| text(&task.fields, "projectId") == Some(turn.project_id.as_str()))
        .and_then(|task| open_request_for(task, &turn.agent_id));
    let Some(request) = request else {
        return Ok(());
    };
    // The binding check is the same as the review turn's: current report
    // revision, intact copy. A stale or settled request adopts nothing, but
    // a store failure says nothing about the binding: the verdict must
    // surface as an error, never vanish as words.
    let bound = match review_turn::check_assigned_request(
        store,
        &turn.project_id,
        &turn.agent_id,
        &request,
    )? {
        wefton_feature_ports::FilingOutcome::Filed(bound) => bound,
        wefton_feature_ports::FilingOutcome::Refused { .. } => return Ok(()),
    };
    if bound.0 != task_id || already_joined(store, &request)? {
        return Ok(());
    }
    let previous = stored_attempt(store, &request)?;
    let earlier = previous
        .as_ref()
        .filter(|earlier| valid_verdict(Some(earlier), None, &bound.0).0.is_some());
    if let Some((verdict, summary)) = valid_verdict(earlier, reply, &bound.0).0 {
        let mut adopted = turn.clone();
        adopted.message_id = request;
        record_verdict(
            coordinator,
            store,
            &adopted,
            (&bound.0, bound.1),
            verdict,
            &summary,
        )?;
    }
    Ok(())
}

fn already_joined(store: &dyn StorePort, request: &str) -> Result<bool, WeftonError> {
    let id = format!("review_{}", stable_hex(request));
    Ok(store.get("review-records", &id)?.is_some())
}

pub(super) fn already_recorded(store: &dyn StorePort, request: &str) -> Result<bool, WeftonError> {
    if already_joined(store, request)? {
        return Ok(true);
    }
    let Some(message) = store.get("messages", request)? else {
        return Ok(false);
    };
    let Some(task_id) = text(&message.fields, "task_id") else {
        return Ok(false);
    };
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    let Some(JsonValue::Object(verdicts)) = task.fields.get("reviewPartVerdicts") else {
        return Ok(false);
    };
    Ok(verdicts.values().any(|entry| {
        matches!(entry, JsonValue::Object(fields) if text(fields, "request") == Some(request))
    }))
}

/// Find the part's recorded verdict, including after a newer report.
pub(super) fn recorded_part(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
    task_id: &str,
) -> Result<Option<String>, WeftonError> {
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(None);
    };
    if text(&task.fields, "projectId") != Some(project) {
        return Ok(None);
    }
    let find_part = |value: &JsonValue| {
        let JsonValue::Object(verdicts) = value else {
            return None;
        };
        verdicts.iter().find_map(|(part, entry)| {
            matches!(entry, JsonValue::Object(fields) if text(fields, "request") == Some(request) && text(fields, "reviewer") == Some(reviewer)).then(|| part.clone())
        })
    };
    let mut part = task.fields.get("reviewPartVerdicts").and_then(find_part);
    if part.is_none() {
        use wefton_state_ports::store::Bounded;
        match store.list_bounded(
            "review-records",
            &|row| row.fields.get("partEvidence").and_then(find_part).is_some(),
            1,
            50_000,
        )? {
            Bounded::Complete(rows) => {
                part = rows
                    .first()
                    .and_then(|row| row.fields.get("partEvidence"))
                    .and_then(find_part)
            }
            Bounded::Exceeded { .. } => {
                return Err(WeftonError {
                    code: ErrorCode::LimitExceeded,
                    message: "late review lookup exceeded its limit".into(),
                    details: Default::default(),
                });
            }
        }
    }
    Ok(part)
}

/// Keep an answer that arrives after a part was decided, without changing the verdict.
fn note_late_part(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    task_id: &str,
    reply: &str,
) -> Result<bool, WeftonError> {
    let Some(part) = recorded_part(
        store,
        &turn.project_id,
        &turn.agent_id,
        &turn.message_id,
        task_id,
    )?
    else {
        return Ok(false);
    };
    // A part remains revisable while its set is waiting to join.
    if let Some(task) = store.get("tasks", task_id)?
        && let Some(JsonValue::Object(parts)) = task.fields.get("reviewParts")
        && matches!(parts.get(&part), Some(JsonValue::Object(entry)) if text(entry, "request") == Some(turn.message_id.as_str()))
        && task.fields.get("reviewPartsRevision") == task.fields.get("reportRevision")
        && !matches!(task.fields.get("reviews"), Some(JsonValue::Array(reviews)) if reviews.iter().any(|review| matches!(review, JsonValue::Object(row) if row.get("partEvidence") == task.fields.get("reviewPartVerdicts"))))
    {
        return Ok(false);
    }
    let id = format!("review-note-{}", stable_hex(&turn.turn_id));
    let note = InsertRecord {
        id: id.clone(),
        fields: [
            pair("taskId", task_id),
            pair("part", &part),
            pair("request", &turn.message_id),
            pair("reviewer", &turn.agent_id),
            pair("turnId", &turn.turn_id),
            pair("text", reply),
        ]
        .into(),
    };
    match store.insert("review-part-notes", &note) {
        Ok(_) => {}
        Err(error)
            if error.code == ErrorCode::Conflict
                && store
                    .get("review-part-notes", &id)?
                    .is_some_and(|row| row.fields == note.fields) => {}
        Err(error) => return Err(error),
    }
    let key = format!("late-review-part:{}", turn.turn_id);
    coordinator._services.send(&EnvelopeInput {
        project_id: turn.project_id.clone(),
        from: requester(store, task_id, &turn.message_id)?,
        to: turn.agent_id.clone(),
        message_type: MessageType::Info,
        body: [
            pair("kind", "review_part_late"),
            pair(
                "text",
                "This part already has a verdict. Your later answer was kept as a review note.",
            ),
            pair("taskId", task_id),
        ]
        .into(),
        idempotency_key: key.clone(),
        task_id: Some(task_id.into()),
        thread_id: None,
        correlation_id: Some(turn.message_id.clone()),
        priority: None,
        response_required: Some(false),
        message_id: Some(stable_message_id(&key)),
        context_policy: None,
    })?;
    Ok(true)
}

pub(super) fn original_request(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<String, WeftonError> {
    let Some(message) = store.get("messages", request)? else {
        return Ok(request.into());
    };
    let fields = &message.fields;
    let correction = matches!(fields.get("body"), Some(JsonValue::Object(body))
        if text(body, "kind") == Some("verdict_correction"));
    if !correction {
        return Ok(request.into());
    }
    if text(fields, "project_id") != Some(project) || text(fields, "to") != Some(reviewer) {
        return Ok(request.into());
    }
    Ok(text(fields, "correlation_id").unwrap_or(request).into())
}

/// Resume an accepted review once after the app-server returned its own
/// exit code. A correction already addresses the original request.
pub(super) fn resume_after_runtime_exit(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    error: &WeftonError,
) -> Result<bool, WeftonError> {
    if super::terminal_notice::native_exit_reason(error) != Some("process_exited")
        || error
            .details
            .get("signal")
            .is_some_and(|signal| signal != &JsonValue::Null)
        || !matches!(error.details.get("exitCode"),
            Some(JsonValue::Number(code)) if code.as_i64().is_some_and(|code| (0..=125).contains(&code)))
    {
        return Ok(false);
    }
    let store = coordinator._store.project_store(&turn.project_id)?;
    if original_request(store, &turn.project_id, &turn.agent_id, &turn.message_id)?
        != turn.message_id
        || already_recorded(store, &turn.message_id)?
    {
        return Ok(false);
    }
    let wefton_feature_ports::FilingOutcome::Filed((task, revision)) =
        review_turn::check_assigned_request(
            store,
            &turn.project_id,
            &turn.agent_id,
            &turn.message_id,
        )?
    else {
        return Ok(false);
    };
    if !still_waits(store, turn, &task, revision)? {
        return Ok(false);
    }
    super::research_report::continuation::go_on_review(
        coordinator,
        turn,
        (&task, revision),
        &error.message,
        &[],
        &requester(store, &task, &turn.message_id)?,
        Some(&turn.runtime_session_id),
    )
}

pub(super) fn after_settlement(
    coordinator: &SessionCoordinator,
    agent: &JsonValue,
    turn: &TurnRequest,
    result: &TurnResult,
    counts: &super::host_run_record::EventCounts,
) -> Result<(), WeftonError> {
    if !matches!(agent, JsonValue::Object(fields) if text(fields, "role") == Some("reviewer")) {
        return Ok(());
    }
    // A turn that brought something goes through its record; a turn that
    // failed or was cancelled has only its miss to handle.
    let outcome = match super::research_report::intent::Intent::of(
        coordinator,
        agent,
        turn,
        result,
        &counts.running_processes,
        counts.no_review_work(),
        Default::default(),
    ) {
        Some(record) => {
            super::research_report::intent::keep(coordinator, &record);
            super::research_report::intent::run(coordinator, &turn.project_id, &turn.turn_id, turn);
            Ok(())
        }
        None => apply(
            coordinator,
            turn,
            None,
            None,
            false,
            &counts.running_processes,
        ),
    };
    if let Err(error) = &outcome {
        audit(
            coordinator,
            turn,
            "review.verdict_intake",
            [
                pair("outcome", "apply_failed"),
                pair("reason", &format!("{:?}: {}", error.code, error.message)),
            ]
            .into(),
        );
    }
    outcome
}

/// What a reviewer's recorded turn comes to: the verdict, or the way to one.
/// Only a final answer is read; the draft of an unfinished turn reads as
/// nothing, like a turn that said nothing.
pub(super) fn process(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    unanswered: Option<&str>,
    running: &[String],
) -> Result<(), WeftonError> {
    let said = unanswered.is_none().then_some(reply).flatten();
    apply(coordinator, turn, said, unanswered, said.is_some(), running)
}

pub(super) fn after_early_end(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    unanswered: Option<&str>,
    running: &[String],
) -> Result<(), WeftonError> {
    apply(coordinator, turn, None, unanswered, false, running)
}

fn apply(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    unanswered: Option<&str>,
    completed: bool,
    running: &[String],
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let mut resolved_turn = turn.clone();
    resolved_turn.message_id =
        original_request(store, &turn.project_id, &turn.agent_id, &turn.message_id)?;
    let turn = &resolved_turn;
    let message = store.get("messages", &turn.message_id)?;
    let is_review_request = message.as_ref().is_some_and(|row| {
        matches!(
            row.fields.get("body"),
            Some(JsonValue::Object(body)) if text(body, "kind") == Some("review_request")
        )
    });
    if !is_review_request {
        // A question answered by the seat that holds this task's open
        // review request: a VERDICT line in the answer IS that review's
        // verdict. From any other seat it is words.
        return if completed {
            adopt_open_request_verdict(coordinator, turn, reply)
        } else {
            Ok(())
        };
    }
    if let Some(row) = &message
        && text(&row.fields, "project_id") == Some(turn.project_id.as_str())
        && text(&row.fields, "to") == Some(turn.agent_id.as_str())
        && let Some(task_id) = text(&row.fields, "task_id")
        && matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if text(body, "taskId") == Some(task_id) && text(body, "reviewPart").is_some())
        && let Some(reply) = reply
        && note_late_part(coordinator, store, turn, task_id, reply.text())?
    {
        return Ok(());
    }
    let (task_id, revision) = match review_turn::check_assigned_request(
        store,
        &turn.project_id,
        &turn.agent_id,
        &turn.message_id,
    )? {
        wefton_feature_ports::FilingOutcome::Filed(binding) => binding,
        wefton_feature_ports::FilingOutcome::Refused { reason } => {
            audit(
                coordinator,
                turn,
                "review.verdict_intake",
                [
                    pair("outcome", "binding_unconfirmed"),
                    pair("reason", &reason),
                ]
                .into(),
            );
            return Ok(());
        }
    };
    let previous = stored_attempt(store, &turn.message_id)?;
    let earlier = previous
        .as_ref()
        .filter(|earlier| valid_verdict(Some(earlier), None, &task_id).0.is_some());
    let (verdict, question) = if completed {
        valid_verdict(earlier, reply, &task_id)
    } else {
        (None, false)
    };
    if let Some((verdict, summary)) = verdict {
        // A later round's FAIL the host cannot read is asked for once in the
        // row shape; the second answer is recorded as it is.
        if verdict == Verdict::Fail
            && completed
            && let Some(request) = &message
            && request.fields.get("body").is_some_and(|body| {
                wefton_review_rules::converge::needs_finding_rows(body, &summary)
            })
            && ask_for_correction(
                coordinator,
                store,
                turn,
                (&task_id, revision),
                Correction::FindingRows(&summary),
            )?
        {
            return Ok(());
        }
        let recorded = record_verdict(
            coordinator,
            store,
            turn,
            (&task_id, revision),
            verdict,
            &summary,
        )?;
        if previous.is_some() && recorded {
            audit(
                coordinator,
                turn,
                "review.verdict_correction",
                [
                    pair("task", &task_id),
                    pair("request", &turn.message_id),
                    pair("outcome", "fixed"),
                ]
                .into(),
            );
        }
        return Ok(());
    }
    // No clarification, replacement reviewer or rework for measurements.
    // The runner expires the reservation if this attempt gave no verdict.
    if store
        .get("tasks", &task_id)?
        .is_some_and(|t| !wefton_feature_ports::task_wait::delivery_task(&t))
    {
        return Ok(());
    }
    // A turn that stopped with nothing to say goes on in its conversation,
    // before any other reviewer is asked.
    if unanswered == Some(super::turn_limit::REVIEW_WITHOUT_WORK) {
        if retry_after_limit(coordinator, store, turn, &task_id, revision)? {
            return Ok(());
        }
    } else if let Some(reason) = unanswered
        && still_waits(store, turn, &task_id, revision)?
        && super::research_report::continuation::go_on_review(
            coordinator,
            turn,
            (&task_id, revision),
            reason,
            running,
            &requester(store, &task_id, &turn.message_id)?,
            None,
        )?
    {
        return Ok(());
    }
    // A question the host can put to the leader is put there; where it cannot,
    // the turn ended without a verdict like any other and is asked for one.
    if question && coordinator.stall_zero {
        return publish_question(
            coordinator,
            store,
            turn,
            (&task_id, revision),
            reply
                .map(wefton_contracts::turn_text::FinalAnswer::text)
                .unwrap_or_default(),
            message.as_ref(),
        );
    }
    // A turn that ran to its end is asked once for the line it left out; a
    // turn that failed has nobody to ask and is handled as a second miss.
    let ask_first = completed;
    correct(
        coordinator,
        store,
        turn,
        (&task_id, revision),
        reply,
        ask_first,
    )
}

fn publish_question(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    (task_id, revision): (&str, u64),
    reply: &str,
    message: Option<&wefton_state_ports::store::StoredRecord>,
) -> Result<(), WeftonError> {
    use wefton_contracts::stall_zero::*;
    use wefton_state_ports::stall_zero::{
        DispatchLedger, EVENTS, REVIEW_CLARIFICATIONS, WAKE_OBLIGATIONS, insert,
    };
    let id = format!("review-question:{}", turn.message_id);
    if store.get(EVENTS, &id)?.is_some() {
        return Ok(());
    }
    let wake_id = format!("wake:{id}");
    let now = super::stall_dispatch::epoch_ms(coordinator._clock.now());
    let clean = wefton_foundation::redact::scrub_secrets(reply, coordinator._held.as_ref());
    let prompt = if clean.len() > MAX_SETTLEMENT_REPLY_BYTES {
        // Persist a bounded prompt, with the question read from the full
        // reply even when the display excerpt leaves it out.
        let saved = store
            .get(reply_evidence::COLLECTION, &turn.turn_id)?
            .filter(|row| {
                row.fields.contains_key(reply_evidence::REMOVED_AT)
                    || reply_evidence::bound_path(&turn.project_id, row).is_some_and(|path| {
                        super::research_report::boundary(
                            coordinator._store.filesystem(),
                            &coordinator._data_dir,
                        )
                        .and_then(|root| root.stat(&path))
                        .is_ok_and(|id| id.is_some())
                    })
            })
            .and_then(|row| {
                reply_evidence::SavedReply::from_binding(
                    &turn.project_id,
                    &row,
                    clean.len() > reply_evidence::MAX_BYTES,
                )
            });
        let display = bound_settlement_reply(&clean, saved.as_ref(), None);
        let question = review_question_of(&clean).unwrap_or_default();
        let prefix = &question[..question.floor_char_boundary(4096)];
        format!("Review requires clarification for task {task_id}. {prefix}\n{display}")
    } else {
        format!("Review requires clarification for task {task_id}. {clean}")
    };
    let leader = coordinator
        ._services
        .current_leader(&turn.project_id)?
        .map(|value| format!("agent:{value}"));
    let mut recipients = leader.clone().into_iter().collect::<Vec<_>>();
    if let Some(sender) = message.and_then(|row| text(&row.fields, "from")) {
        let requester = if sender.contains(':') {
            sender.to_owned()
        } else {
            format!("agent:{sender}")
        };
        if !recipients.contains(&requester) {
            recipients.push(requester);
        }
    }
    let deadline = now.saturating_add(ADMISSION_MAX_MS);
    let mut writes = vec![insert(
        REVIEW_CLARIFICATIONS,
        &id,
        &ReviewClarificationV1 {
            project: turn.project_id.clone(),
            event_id: id.clone(),
            task_id: task_id.into(),
            request_id: turn.message_id.clone(),
            revision,
            deadline,
        },
    )?];
    if let Some(leader) = &leader {
        writes.push(insert(
            WAKE_OBLIGATIONS,
            &id,
            &WakeObligationV1 {
                project: turn.project_id.clone(),
                event_id: id.clone(),
                dispatch_id: wake_id.clone(),
                leader: leader.clone(),
                prompt_ref: prompt.clone(),
                deadline,
                state: WakeState::Pending,
            },
        )?);
    }
    let ledger = DispatchLedger::new(store, &turn.project_id);
    let published = ledger.append_event(
        ProjectEventV1 {
            event_id: id.clone(),
            project_seq: 0,
            schema_version: SCHEMA_VERSION,
            project: turn.project_id.clone(),
            observed_at: now,
            kind: ProjectEventKind::ReviewClarification,
            audience: EventAudienceV1 {
                principals: recipients,
                owner: leader.is_none(),
            },
            dispatch_id: Some(wake_id),
            result_id: None,
            prompt_ref: Some(prompt),
        },
        &writes,
    );
    match published {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict && store.get(EVENTS, &id)?.is_some() => {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn record_verdict(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    (task_id, revision): (&str, u64),
    verdict: Verdict,
    summary: &str,
) -> Result<bool, WeftonError> {
    let verdict_text = match verdict {
        Verdict::Pass => "PASS",
        Verdict::Fail => "FAIL",
    };
    if already_joined(store, &turn.message_id)? {
        audit(
            coordinator,
            turn,
            "review.verdict_intake",
            [
                pair("task", task_id),
                pair("request", &turn.message_id),
                pair("verdict", verdict_text),
                pair("outcome", "duplicate"),
            ]
            .into(),
        );
        return Ok(true);
    }
    // A protected part was never shown to the reviewer: the verdict
    // carries the same sentences to the leader with the reviewer's
    // own words, derived from the one field on the task.
    let summary_owned;
    let summary = match store.get("tasks", task_id) {
        Ok(Some(task))
            if !wefton_contracts::review_wait::unreviewed_sentences(&task.fields).is_empty() =>
        {
            summary_owned = format!(
                "{summary}\n{}",
                wefton_contracts::review_wait::unreviewed_sentences(&task.fields).join("\n")
            );
            summary_owned.as_str()
        }
        _ => summary,
    };
    let correct = |reason: &str| {
        ask_for_correction(
            coordinator,
            store,
            turn,
            (task_id, revision),
            Correction::InvalidData(reason),
        )?;
        Ok(false)
    };
    let observed = store.get("tasks", task_id)?;
    let input = wefton_feature_ports::review_intake_failure::key(&format!(
        "{}:{verdict_text}:{summary}",
        turn.message_id
    ));
    if let Some(task) = &observed
        && let Some(reason) =
            wefton_feature_ports::review_intake_failure::blocked(&task.fields, &input)
    {
        return correct(reason);
    }
    let result = coordinator._services.record_review_checked(
        task_id,
        &format!("agent:{}", turn.agent_id),
        &turn.agent_id,
        verdict_text,
        Some(summary),
        Some(&turn.message_id),
    );
    if let Err(error) = &result
        && wefton_feature_ports::review_intake_failure::is_data_error(error)
        && let Some(task) = &observed
    {
        wefton_feature_ports::review_intake_failure::remember(
            store,
            (&turn.project_id, task),
            (&input, &turn.agent_id, &error.message),
        )?;
        return correct(&error.message);
    }
    let (outcome, reason) = match &result {
        Ok(wefton_feature_ports::FilingOutcome::Filed(_)) => ("recorded", None),
        Ok(wefton_feature_ports::FilingOutcome::Refused { reason }) => {
            ("record_failed", Some(reason.clone()))
        }
        Err(error) => (
            "record_failed",
            Some(format!("{:?}: {}", error.code, error.message)),
        ),
    };
    let mut fields = vec![
        pair("task", task_id),
        pair("request", &turn.message_id),
        pair("verdict", verdict_text),
        pair("outcome", outcome),
    ];
    if let Some(reason) = reason {
        fields.push(pair("reason", &reason));
    }
    audit(
        coordinator,
        turn,
        "review.verdict_intake",
        fields.into_iter().collect(),
    );
    let outcome = result?;
    if verdict == Verdict::Pass
        && matches!(&outcome, wefton_feature_ports::FilingOutcome::Refused { reason } if reason == "review_repair_scope")
        && still_waits(store, turn, task_id, revision)?
    {
        ask_for_correction(
            coordinator,
            store,
            turn,
            (task_id, revision),
            Correction::RepairScope,
        )?;
    }
    Ok(matches!(
        outcome,
        wefton_feature_ports::FilingOutcome::Filed(_)
    ))
}

fn agent_vendor(agent: &JsonValue) -> wefton_contracts::runtime_list::vendor::Vendor {
    use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
    let JsonValue::Object(fields) = agent else {
        return Vendor::unknown();
    };
    // The one vendor function of (runtime, model). A stored "vendor"
    // field never overrides it.
    let text = |key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => "",
    };
    vendor_of_runtime_model(text("runtimePluginId"), text("modelId"))
}

fn tried_lists(task: &wefton_state_ports::store::StoredRecord) -> (Vec<String>, Vec<String>) {
    let strings = |key| match task.fields.get(key) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(value) => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    (
        strings("reviewTriedReviewers"),
        strings("reviewTriedVendors"),
    )
}

/// Each review set owns its own vendor history.
fn tried_for_set(
    task: &wefton_state_ports::store::StoredRecord,
    revision: u64,
    part: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let key = set_part_key(revision, part);
    let mut reviewers = Vec::new();
    let mut vendors = Vec::new();
    if let Some(JsonValue::Object(by_set)) = task.fields.get(TRIED_BY_SET_FIELD)
        && let Some(JsonValue::Object(entry)) = by_set.get(&key)
    {
        for (field, out) in [("reviewers", &mut reviewers), ("vendors", &mut vendors)] {
            if let Some(JsonValue::Array(items)) = entry.get(field) {
                for item in items {
                    if let JsonValue::String(value) = item
                        && !value.is_empty()
                        && !out.contains(value)
                    {
                        out.push(value.clone());
                    }
                }
            }
        }
    }
    if !task.fields.contains_key(TRIED_BY_SET_FIELD) && part.is_none() {
        return tried_lists(task);
    }
    reviewers.truncate(8);
    vendors.truncate(8);
    (reviewers, vendors)
}

fn parts_reviewers(task: &wefton_state_ports::store::StoredRecord, revision: u64) -> Vec<String> {
    let current = match task.fields.get("reportRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            u64::try_from(*n).unwrap_or(1)
        }
        _ => 1,
    };
    if current != revision {
        return Vec::new();
    }
    let stored = match task.fields.get("reviewPartsRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            u64::try_from(*n).unwrap_or(0)
        }
        _ => 0,
    };
    if stored != revision {
        return Vec::new();
    }
    match task.fields.get("reviewParts") {
        Some(JsonValue::Object(parts)) => parts
            .values()
            .filter_map(|entry| match entry {
                JsonValue::Object(entry) => match entry.get("reviewer") {
                    Some(JsonValue::String(reviewer)) => Some(reviewer.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
#[path = "review_rotation.rs"]
mod review_rotation;
pub(super) use review_rotation::still_waits;
use review_rotation::try_rotate_vendor;
/// Each kind of correction can be requested once per review request.
enum Correction<'a> {
    FindingRows(&'a str),
    InvalidData(&'a str),
    RepairScope,
}

fn ask_for_correction(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    (task_id, revision): (&str, u64),
    correction: Correction<'_>,
) -> Result<bool, WeftonError> {
    let (prefix, action, question) = match correction {
        Correction::InvalidData(reason) => (
            "invalid-data",
            "review.verdict_correction",
            format!(
                "Your verdict for task {task_id} could not be recorded: {reason}. Correct the named field and submit the verdict again. / 任務 {task_id} 的判定無法記錄：{reason}。請修正指定欄位後重新提交判定。"
            ),
        ),
        Correction::FindingRows(summary) => (
            "finding-rows",
            "review.finding_rows",
            wefton_review_rules::converge::finding_rows_request(task_id, summary),
        ),
        Correction::RepairScope => (
            "repair-scope",
            "review.verdict_correction",
            format!(
                "Your PASS for task {task_id} was refused because the review copy contains changes. Restore the copy and review the exact assigned commit. If it needs your repair to pass, answer VERDICT FAIL with the findings. / 任務 {task_id} 的審查副本有變更，因此未接受 PASS。請還原副本並審查指定的提交，或回報 FAIL 並附上審查意見。"
            ),
        ),
    };
    let key = format!("{prefix}:{}", turn.message_id);
    let message_id = stable_message_id(&key);
    if store.get("messages", &message_id)?.is_some()
        || store.get("messages-archive", &message_id)?.is_some()
    {
        return Ok(false);
    }
    coordinator._services.send(&EnvelopeInput {
        project_id: turn.project_id.clone(),
        from: requester(store, task_id, &turn.message_id)?,
        to: turn.agent_id.clone(),
        message_type: MessageType::Question,
        body: [
            pair("text", &question),
            pair("kind", "verdict_correction"),
            pair("taskId", task_id),
            (
                "reportRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    revision,
                )),
            ),
            (
                "hops".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
            ),
        ]
        .into(),
        idempotency_key: key,
        task_id: Some(task_id.into()),
        thread_id: None,
        correlation_id: Some(turn.message_id.clone()),
        priority: None,
        response_required: Some(true),
        message_id: Some(message_id),
        context_policy: Some(wefton_contracts::proto_vocab::ContextPolicy::Continue),
    })?;
    audit(
        coordinator,
        turn,
        action,
        [pair("task", task_id), pair("request", &turn.message_id)].into(),
    );
    Ok(true)
}

/// The missing verdict of one turn, handled once however often it is played.
fn correct(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    target: (&str, u64),
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    ask_first: bool,
) -> Result<(), WeftonError> {
    if wefton_messages::turn_count::counted(store, &turn.turn_id)? {
        return Ok(());
    }
    miss(coordinator, store, turn, target, reply, ask_first)?;
    wefton_messages::turn_count::mark_counted(store, &turn.turn_id)
}

/// The correction message is the durable retry marker. Replay of the same
/// ended turn finds its message, and a different ended turn spends no retry
/// for the same revision and part.
fn retry_after_limit(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    task_id: &str,
    revision: u64,
) -> Result<bool, WeftonError> {
    wefton_state_ports::store::project_command(store, &turn.project_id, true, || {
        if !still_waits(store, turn, task_id, revision)? {
            return Ok(false);
        }
        let Some(task) = store.get("tasks", task_id)? else {
            return Ok(false);
        };
        let part = current_part_id(&task, &turn.agent_id, &turn.message_id, revision);
        let key = format!(
            "review-limit-retry:{task_id}:{}",
            set_part_key(revision, part.as_deref())
        );
        let id = stable_message_id(&key);
        if let Some(existing) = store.get("messages", &id)? {
            return Ok(
                matches!(existing.fields.get("body"), Some(JsonValue::Object(body))
                if text(body, "limitTurnId") == Some(turn.turn_id.as_str())),
            );
        }
        let message = format!(
            "The runner ended the previous turn before a review was delivered. Review task {task_id} and finish with its verdict. / 執行器在審查回覆前結束了上一回合。請審查任務 {task_id} 並給出 verdict。"
        );
        coordinator._services.send(&EnvelopeInput {
            project_id: turn.project_id.clone(),
            from: requester(store, task_id, &turn.message_id)?,
            to: turn.agent_id.clone(),
            message_type: MessageType::Question,
            body: [
                pair("text", &message),
                pair("kind", "verdict_correction"),
                pair("taskId", task_id),
                pair("limitTurnId", &turn.turn_id),
                (
                    "reportRevision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        revision,
                    )),
                ),
            ]
            .into(),
            idempotency_key: key,
            task_id: Some(task_id.into()),
            thread_id: None,
            correlation_id: Some(turn.message_id.clone()),
            priority: None,
            response_required: Some(true),
            message_id: Some(id),
            context_policy: Some(wefton_contracts::proto_vocab::ContextPolicy::Continue),
        })?;
        Ok(true)
    })
}

fn miss(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    (task_id, revision): (&str, u64),
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    ask_first: bool,
) -> Result<(), WeftonError> {
    let attempt = store.get(ATTEMPTS, &turn.message_id)?;
    let stored_cause = attempt.as_ref().and_then(|row| text(&row.fields, "cause"));
    let cause = miss_cause(task_id, reply, stored_cause);
    // A reviewer that asks is engaged, so a question without a verdict stays
    // with its reviewer for one re-ask and never rotates to another vendor;
    // the question with its answer stays in one generation.
    let may_rotate = cause != Some("question_without_verdict");
    let misses = attempt
        .as_ref()
        .and_then(|row| match row.fields.get("misses") {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                misses,
            ))) => Some(*misses),
            _ => None,
        });
    // A request the task has moved on from, or a set already given up, is
    // left as the rotation leaves it.
    if misses.is_none()
        && (!ask_first || !still_waits(store, turn, task_id, revision)?)
        && try_rotate_vendor(coordinator, store, turn, task_id, revision, may_rotate)?
    {
        return Ok(());
    }
    match misses {
        None => {
            let requester = requester(store, task_id, &turn.message_id)?;
            let key = format!("verdict-correction:{}", turn.message_id);
            coordinator._services.send(&EnvelopeInput {
                project_id: turn.project_id.clone(),
                from: requester,
                to: turn.agent_id.clone(),
                message_type: MessageType::Question,
                body: [
                    pair("text", &verdict_correction_text(task_id)),
                    pair("kind", "verdict_correction"),
                    pair("taskId", task_id),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            revision,
                        )),
                    ),
                    (
                        "hops".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
                    ),
                ]
                .into(),
                idempotency_key: key.clone(),
                task_id: Some(task_id.into()),
                thread_id: None,
                correlation_id: Some(turn.message_id.clone()),
                priority: None,
                response_required: Some(true),
                message_id: Some(stable_message_id(&key)),
                context_policy: Some(wefton_contracts::proto_vocab::ContextPolicy::Continue),
            })?;
            let mut attempt_fields = vec![
                pair("task_id", task_id),
                pair("reviewer", &turn.agent_id),
                (
                    "misses".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                ),
            ];
            let said = reply.map(wefton_contracts::turn_text::FinalAnswer::text);
            match said.filter(|said| said.len() <= MAX_SETTLEMENT_REPLY_BYTES) {
                Some(said) => {
                    attempt_fields.push(pair("reply", said));
                }
                None => {
                    attempt_fields.push(pair("turnId", &turn.turn_id));
                }
            }
            attempt_fields.push(("early".into(), JsonValue::Bool(said.is_none())));
            if let Some(cause) = cause {
                attempt_fields.push(pair("cause", cause));
            }
            let row = InsertRecord {
                id: turn.message_id.clone(),
                fields: attempt_fields.into_iter().collect(),
            };
            wefton_messages::turn_count::count_with(
                store,
                &turn.project_id,
                &turn.turn_id,
                &|| store.insert(ATTEMPTS, &row).map(|_| ()),
            )?;
            audit(
                coordinator,
                turn,
                "review.verdict_correction",
                correction_data(task_id, &turn.message_id, "queued", cause),
            );
            Ok(())
        }
        // Asked once and still no verdict: another vendor takes the review,
        // and where there is none the leader is told what to run. A question
        // without a verdict never rotates; it becomes the no-verdict state.
        Some(1) if try_rotate_vendor(coordinator, store, turn, task_id, revision, may_rotate)? => {
            Ok(())
        }
        Some(1) => {
            let requester = requester(store, task_id, &turn.message_id)?;
            let key = format!("review-no-verdict:{}", turn.message_id);
            let leader = if requester.contains(':') {
                requester.clone()
            } else {
                format!("agent:{requester}")
            };
            let lacking = match cause {
                Some("question_without_verdict") => {
                    "answer its open question and give a verdict (PASS or FAIL)"
                }
                _ => "give a verdict (PASS or FAIL) for the review",
            };
            let ask = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "ask"])
                .flag("agent", &turn.agent_id)
                .flag("task", task_id)
                .flag(
                    "task-text",
                    format!("{lacking} (request {})", turn.message_id),
                )
                .flag("project", &turn.project_id)
                .flag("actor", &leader)
                .to_string();
            let assign =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .flag("task", task_id)
                    .flag("project", &turn.project_id)
                    .flag("actor", &leader)
                    .to_string();
            // Short prose, whole commands, both languages: the wait view
            // shows BLOCKER whole, and every word past the ids and the
            // commands is scanning cost for the leader.
            let text = if cause == Some("question_without_verdict") {
                format!(
                    "Reviewer {reviewer} gave no verdict for task {task_id} after two turns (request {request}): a question turn stayed without one. Ask it again: `{ask}`; assign another: `{assign}` / 審查者 {reviewer} 兩輪未給 verdict（任務 {task_id}，請求 {request}；曾提問但無 verdict）。再問一次：`{ask}`；換人審查：`{assign}`",
                    reviewer = turn.agent_id,
                    request = turn.message_id,
                )
            } else {
                format!(
                    "Reviewer {reviewer} gave no verdict for task {task_id} after two turns (request {request}). Ask it again: `{ask}`; assign another: `{assign}` / 審查者 {reviewer} 兩輪未給 verdict（任務 {task_id}，請求 {request}）。再問一次：`{ask}`；換人審查：`{assign}`",
                    reviewer = turn.agent_id,
                    request = turn.message_id,
                )
            };
            let input = EnvelopeInput {
                project_id: turn.project_id.clone(),
                from: turn.agent_id.clone(),
                to: requester,
                message_type: MessageType::Blocker,
                body: [
                    pair("text", &text),
                    pair("kind", "review_no_verdict"),
                    pair("taskId", task_id),
                    (
                        "hops".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
                    ),
                ]
                .into(),
                idempotency_key: key.clone(),
                task_id: Some(task_id.into()),
                thread_id: None,
                correlation_id: Some(turn.message_id.clone()),
                priority: None,
                response_required: Some(true),
                message_id: Some(stable_message_id(&key)),
                context_policy: None,
            };
            send_addressed_user_notice(coordinator._services.as_ref(), &input)?;
            if let Some(row) = &attempt {
                wefton_messages::turn_count::count_with(
                    store,
                    &turn.project_id,
                    &turn.turn_id,
                    &|| {
                        store.update(ATTEMPTS, &row.id, None, &mut |current| {
                            current.fields.insert(
                                "misses".into(),
                                JsonValue::Number(
                                    wefton_foundation::core_error::JsonNumber::Unsigned(2),
                                ),
                            );
                            Ok(Some(current.clone()))
                        })?;
                        Ok(())
                    },
                )?;
            }
            audit(
                coordinator,
                turn,
                "review.verdict_correction",
                correction_data(task_id, &turn.message_id, "no_verdict", cause),
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

fn requester(
    store: &dyn StorePort,
    task_id: &str,
    request_id: &str,
) -> Result<String, WeftonError> {
    if let Some(row) = store.get("messages", request_id)?
        && let Some(from) = text(&row.fields, "from")
    {
        return Ok(from.into());
    }
    if let Some(task) = store.get("tasks", task_id)?
        && let Some(creator) = text(&task.fields, "creator")
    {
        return Ok(creator.into());
    }
    Err(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message: "verdict correction has no requester".into(),
        details: Default::default(),
    })
}

pub use review_rotation::recover_review_rotations;
