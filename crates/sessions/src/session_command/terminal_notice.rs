use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_contracts::turn_contract::{TurnRequest, TurnResult, TurnStatus};
use wefton_contracts::vendor_fault::VendorFault;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::messages::{MessageService, ReplySettlement, reply_settlement_audit};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::redact::redacted_event_value;
use wefton_session_rules::runtime_failure::{FailureClass, TurnFailure, turn_failure};

const INBOX_KEY_PREFIX: &str = "error:";
const SETTLED_REPLIES: &str = "settled-replies";
const REQUEST_MESSAGES: &str = "messages";
const NO_QUOTE_PATH: &str = "core.quotePath=false";

/// What the request settles with when its turn ended early: nothing was
/// said, the kept answer, or an answer that exists but whose evidence is
/// still owed. A withheld answer never settles as the canned notice: the
/// request is acknowledged with the real reason and the text stays
/// reachable in its turn intent until the evidence lands.
pub(super) enum SettleReply<'a> {
    Absent,
    Kept(&'a str),
    Withheld,
}

enum Notice<'a> {
    Evidence(&'a str),
    Failure {
        tell_sender: bool,
        next: super::turn_limit::Next,
        kept_reply: SettleReply<'a>,
    },
    ReviewResuming,
}

fn space_stop_reason(outcome: &Result<TurnResult, WeftonError>) -> Option<&str> {
    let error = outcome.as_ref().err()?;
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) if error.details.contains_key("limitResource") => {
            Some(reason)
        }
        _ => None,
    }
}

/// A process-based transport can return its nonzero exit as a TurnResult
/// instead of a transport error. A vendor's explicit refusal with a live
/// transport is not a process death.
pub(super) fn exited(result: &TurnResult) -> bool {
    matches!(result.status, TurnStatus::Failed)
        && result.exit_code.is_some_and(|code| code != 0)
        && (matches!(
            result.reason.as_deref(),
            None | Some("process_exited" | "ExitCode")
        ) || result
            .reason
            .as_deref()
            .is_some_and(|cause| cause.starts_with("ExitCode:")))
}

pub(super) fn deliver_terminal_notice(
    tell_sender: bool,
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    outcome: &Result<TurnResult, WeftonError>,
    counts: &super::host_run_record::EventCounts,
    kept_reply: SettleReply<'_>,
) -> Result<(), WeftonError> {
    let next = if let Some(end) = &counts.limit
        && space_stop_reason(outcome).is_none()
    {
        if end.reviewer {
            super::turn_limit::Next::ReviewLimit
        } else {
            let sender = request_sender(coordinator, &key.project_id, &turn.message_id)?;
            super::turn_limit::go_on(coordinator, key, turn, end, sender)?
        }
    } else {
        super::turn_limit::Next::NotContinued
    };
    deliver(
        Notice::Failure {
            tell_sender,
            next,
            kept_reply,
        },
        coordinator,
        key,
        turn,
        outcome,
        counts,
    )
    .map(drop)
}

pub(super) fn deliver_kept_answer(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    outcome: &Result<TurnResult, WeftonError>,
    counts: &super::host_run_record::EventCounts,
) -> Result<Option<String>, WeftonError> {
    let Some(reply) = outcome
        .as_ref()
        .ok()
        .and_then(|result| result.reply.as_deref())
        .filter(|reply| !reply.trim().is_empty())
    else {
        return Ok(None);
    };
    deliver(
        Notice::Evidence(reply),
        coordinator,
        key,
        turn,
        outcome,
        counts,
    )
}

pub(super) fn deliver_review_resuming(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    outcome: &Result<TurnResult, WeftonError>,
    counts: &super::host_run_record::EventCounts,
) -> Result<(), WeftonError> {
    deliver(
        Notice::ReviewResuming,
        coordinator,
        key,
        turn,
        outcome,
        counts,
    )
    .map(drop)
}

/// A pre-send refusal belongs in the leader's inbox without settling the
/// original request, so the host may still retry it.
pub(super) fn prompt_unavailable(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    mut error: WeftonError,
) -> WeftonError {
    let send = || -> Result<(), WeftonError> {
        let sender = request_sender(coordinator, &key.project_id, &turn.message_id)?;
        let leader = coordinator
            ._services
            .current_leader(&key.project_id)?
            .or_else(|| sender.as_ref().map(|(sender, _)| sender.clone()))
            .ok_or_else(|| notice_error("terminal_notice_sender_missing"))?;
        let reason = match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason.as_str(),
            _ => "turn_prompt_unavailable",
        };
        let body = inbox_body(
            &key.agent_id,
            u64::from(key.attempt),
            &turn.message_id,
            reason,
            &error.message,
            &JsonValue::Null,
        );
        coordinator
            ._services
            .send(&EnvelopeInput {
                project_id: key.project_id.clone(),
                from: key.agent_id.clone(),
                to: leader,
                message_type: MessageType::Info,
                body,
                idempotency_key: format!("prompt-unavailable:{}", turn.message_id),
                task_id: sender.and_then(|(_, task)| task),
                thread_id: None,
                correlation_id: Some(turn.message_id.clone()),
                priority: None,
                response_required: None,
                message_id: None,
                context_policy: None,
            })
            .map(drop)
    };
    if let Err(notice) = send()
        && notice.code != ErrorCode::Conflict
    {
        error.details.insert(
            "leader_notice_error".into(),
            JsonValue::String(notice.message),
        );
    }
    error
}

/// Refusals of an answered turn: the settled reply stays exactly
/// what the agent wrote, so the refusals reach the leader as their
/// own note, rendered here from the result's fields. The note was
/// recorded before the settlement; once it is sent the record goes,
/// otherwise the next round finds it missing and sends it once.
pub(super) fn deliver_refusals_note(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    refusals: &[wefton_contracts::turn_contract::TurnRefusal],
) {
    let send = || -> Result<(), WeftonError> {
        let store = coordinator._store.project_store(&key.project_id)?;
        send_refusals_note_message(
            coordinator,
            &key.project_id,
            &key.agent_id,
            &turn.message_id,
            u64::from(key.attempt),
            refusals,
        )?;
        // Best effort: a kept row only re-sends the same idempotent
        // note, which still delivers once.
        let _ = clear_pending_refusals_note(store, &key.agent_id);
        Ok(())
    };
    if let Err(error) = send() {
        wefton_foundation::eprintln_clean!("terminal_notice_failed: {}", error.message);
    }
}

/// A note the settlement owes the leader: one row per agent (turns
/// of one agent run one at a time under its lock), keyed by the
/// agent, written before the reply settles and cleared once the
/// note is sent.
pub(super) struct PendingRefusalsNote {
    pub(super) agent_id: String,
    pub(super) message_id: String,
    pub(super) attempt: u64,
    pub(super) refusals: Vec<wefton_contracts::turn_contract::TurnRefusal>,
}

const REFUSALS_NOTE_COLLECTION: &str = "turn-refusals-notes";

pub(super) fn record_pending_refusals_note(
    store: &dyn wefton_state_ports::store::StorePort,
    note: &PendingRefusalsNote,
) -> Result<(), WeftonError> {
    if note.refusals.is_empty() {
        return Ok(());
    }
    let fields = pending_note_fields(note);
    match store.get(REFUSALS_NOTE_COLLECTION, &note.agent_id)? {
        Some(row) => {
            store.update(
                REFUSALS_NOTE_COLLECTION,
                &note.agent_id,
                Some(row.version),
                &mut |record| {
                    record.fields = fields.clone();
                    Ok(None)
                },
            )?;
        }
        None => {
            store.insert(
                REFUSALS_NOTE_COLLECTION,
                &wefton_state_ports::store::InsertRecord {
                    id: note.agent_id.clone(),
                    fields,
                },
            )?;
        }
    }
    Ok(())
}

pub(super) fn load_pending_refusals_note(
    store: &dyn wefton_state_ports::store::StorePort,
    agent_id: &str,
) -> Result<Option<PendingRefusalsNote>, WeftonError> {
    let row = store.get(REFUSALS_NOTE_COLLECTION, agent_id)?;
    let Some(row) = row else {
        return Ok(None);
    };
    match pending_note_from_row(&row) {
        Some(note) => Ok(Some(note)),
        // A row that no longer decodes can never send: drop it
        // rather than tripping every later round.
        None => {
            let _ = store.delete(REFUSALS_NOTE_COLLECTION, agent_id, Some(row.version));
            Ok(None)
        }
    }
}

pub(super) fn clear_pending_refusals_note(
    store: &dyn wefton_state_ports::store::StorePort,
    agent_id: &str,
) -> Result<(), WeftonError> {
    if let Some(row) = store.get(REFUSALS_NOTE_COLLECTION, agent_id)? {
        let _ = store.delete(REFUSALS_NOTE_COLLECTION, agent_id, Some(row.version));
    }
    Ok(())
}

fn pending_note_fields(note: &PendingRefusalsNote) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        (
            "agent_id".to_string(),
            JsonValue::String(note.agent_id.clone()),
        ),
        (
            "message_id".to_string(),
            JsonValue::String(note.message_id.clone()),
        ),
        (
            "attempt".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(note.attempt)),
        ),
        (
            "refusals".to_string(),
            wefton_contracts::turn_contract::refusals_detail_value(&note.refusals),
        ),
    ])
}

fn pending_note_from_row(
    row: &wefton_state_ports::store::StoredRecord,
) -> Option<PendingRefusalsNote> {
    let text = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    };
    let attempt = match row.fields.get("attempt") {
        Some(JsonValue::Number(JsonNumber::Unsigned(attempt))) => *attempt,
        _ => return None,
    };
    let refusals =
        wefton_contracts::turn_contract::refusals_from_detail(row.fields.get("refusals"));
    if refusals.is_empty() {
        return None;
    }
    Some(PendingRefusalsNote {
        agent_id: text("agent_id")?,
        message_id: text("message_id")?,
        attempt,
        refusals,
    })
}

/// The next round sends the note a settled answer is still owed:
/// at most one row per agent, sent once (the send is idempotent),
/// and only when the answer really settled.
pub(super) fn resend_missing_refusals_note(
    coordinator: &super::SessionCoordinator,
    project_id: &str,
    agent_id: &str,
) {
    let send = || -> Result<(), WeftonError> {
        let store = coordinator._store.project_store(project_id)?;
        let Some(note) = load_pending_refusals_note(store, agent_id)? else {
            return Ok(());
        };
        if note.agent_id != agent_id {
            let _ = clear_pending_refusals_note(store, agent_id);
            return Ok(());
        }
        if !settled_for_request(store, &note.message_id)? {
            // The turn never settled its answer: no note is owed.
            // The row stays until a later turn overwrites it.
            return Ok(());
        }
        send_refusals_note_message(
            coordinator,
            project_id,
            agent_id,
            &note.message_id,
            note.attempt,
            &note.refusals,
        )?;
        let _ = clear_pending_refusals_note(store, agent_id);
        Ok(())
    };
    if let Err(error) = send() {
        wefton_foundation::eprintln_clean!("terminal_notice_failed: {}", error.message);
    }
}

/// The answered turn's own note, sent under its idempotent key: a
/// second send of the same note delivers nothing new.
fn send_refusals_note_message(
    coordinator: &super::SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
    attempt: u64,
    refusals: &[wefton_contracts::turn_contract::TurnRefusal],
) -> Result<(), WeftonError> {
    let Some(sentence) = wefton_contracts::turn_contract::refusals_notice_sentence(
        wefton_contracts::turn_contract::TurnEndKind::Answered,
        refusals,
        project_id,
    ) else {
        return Ok(());
    };
    let text = wefton_foundation::redact::scrub_secrets(&sentence, coordinator._held.as_ref());
    let body = inbox_body(
        agent_id,
        attempt,
        message_id,
        "turn_refusals",
        &text,
        &JsonValue::Null,
    );
    let Some((sender, task_id)) = request_sender(coordinator, project_id, message_id)? else {
        return Err(notice_error("terminal_notice_sender_missing"));
    };
    let input = EnvelopeInput {
        project_id: project_id.to_string(),
        from: agent_id.to_string(),
        to: sender,
        message_type: MessageType::Info,
        body: body.clone(),
        idempotency_key: format!("turn-refusals:{message_id}"),
        task_id,
        thread_id: None,
        correlation_id: Some(message_id.to_string()),
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    };
    match coordinator._services.send(&input) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn deliver_reply_failure(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
) {
    let send = || {
        let store = coordinator._store.project_store(&key.project_id)?;
        if settled_for_turn(store, turn)? || settled_for_request(store, &turn.message_id)? {
            return Ok(());
        }
        let request = super::verdict_intake::original_request(
            store,
            &turn.project_id,
            &turn.agent_id,
            &turn.message_id,
        )?;
        if super::verdict_intake::already_recorded(store, &request)? {
            // The reviewer may have recorded the verdict while the turn ran.
            return Ok(());
        }
        let sender = request_sender(coordinator, &key.project_id, &turn.message_id)?;
        let resume = failure_resume(coordinator, key, turn, &sender)
            .ok_or_else(|| notice_error("terminal_notice_sender_missing"))?;
        let sender = sender.ok_or_else(|| notice_error("terminal_notice_sender_missing"))?;
        let what = sender
            .1
            .as_deref()
            .map_or(String::new(), |task| format!(" (task {task})"));
        let body = inbox_body(
            &key.agent_id,
            u64::from(key.attempt),
            &turn.message_id,
            "reply_delivery_failed",
            &format!(
                "No final reply from {} was saved for request {}{what}. / 回覆傳送失敗，未保存最終回覆。\n{resume}",
                key.agent_id, turn.message_id
            ),
            &JsonValue::Null,
        );
        send_to_sender_inbox(
            coordinator,
            key,
            sender,
            body,
            format!("{INBOX_KEY_PREFIX}{}", turn.message_id),
        )
    };
    if let Err(error) = send() {
        wefton_foundation::eprintln_clean!("terminal_notice_failed: {}", error.message);
    }
}

pub(super) fn deliver_reply_evidence_failure(
    coordinator: &super::SessionCoordinator,
    turn: &TurnRequest,
    reason: &str,
) {
    let send = || -> Result<(), WeftonError> {
        let store = coordinator._store.project_store(&turn.project_id)?;
        let leader = wefton_state_ports::leader_inbox::leader_of_record(store, &turn.project_id)?;
        let leader = match leader {
            Some(leader) => Some(leader),
            None => coordinator._services.current_leader(&turn.project_id)?,
        };
        let Some(leader) = leader.filter(|leader| leader != &turn.agent_id) else {
            return Ok(());
        };
        coordinator._services.send(&EnvelopeInput {
            project_id: turn.project_id.clone(),
            from: leader,
            to: turn.agent_id.clone(),
            message_type: MessageType::Info,
            body: BTreeMap::from([
                (
                    "kind".into(),
                    JsonValue::String("reply_evidence_failure".into()),
                ),
                (
                    "text".into(),
                    JsonValue::String(wefton_messages::reply_evidence::failure_text(reason)),
                ),
            ]),
            idempotency_key: format!("reply-evidence-failure:{}", turn.turn_id),
            task_id: None,
            thread_id: None,
            correlation_id: Some(turn.message_id.clone()),
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })?;
        Ok(())
    };
    if let Err(error) = send() {
        wefton_foundation::eprintln_clean!(
            "reply evidence notice could not be sent: {}",
            error.message
        );
    }
}

fn deliver(
    notice: Notice<'_>,
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    outcome: &Result<TurnResult, WeftonError>,
    counts: &super::host_run_record::EventCounts,
) -> Result<Option<String>, WeftonError> {
    let model = key.model.as_deref();
    let review_resuming = matches!(notice, Notice::ReviewResuming);
    let (answer, tell_sender, next, kept_reply) = match notice {
        Notice::ReviewResuming => (None, true, None, SettleReply::Absent),
        Notice::Evidence(reply) => (Some(reply), true, None, SettleReply::Absent),
        Notice::Failure {
            tell_sender,
            next,
            kept_reply,
        } => (None, tell_sender, Some(next), kept_reply),
    };
    let mut sender = request_sender(coordinator, &key.project_id, &turn.message_id)?;
    // A failed turn's notice names what is there: the folder its work
    // lies in and the one command that goes on with it.
    let folder = seat_folder(coordinator, &key.agent_id);
    let resume = failure_resume(coordinator, key, turn, &sender);
    let display = answer
        .map(|reply| {
            let task = sender.as_ref().and_then(|(_, task)| task.as_deref());
            super::kept_answer::display(coordinator, turn, task, reply).inspect_err(|error| {
                let reason = super::research_report::stable_reason(error);
                // A refused evidence write already reports the reply in
                // the leader inbox. A busy store owes this notice here.
                if reason != wefton_feature_ports::messages::reply_evidence::BUSY {
                    return;
                }
                let id = wefton_feature_ports::messages::settled_reply_id(
                    &turn.runtime_session_id,
                    &turn.turn_id,
                );
                if let Err(error) = tell_early(
                    coordinator,
                    key,
                    turn,
                    "early-display-failed",
                    &turn.turn_id,
                    &format!(
                        "Could not display draft reply {id} of request {message} ({reason}). / 無法顯示請求 {message} 的回覆草稿 {id}（{reason}）。",
                        message = turn.message_id
                    ),
                ) {
                    wefton_foundation::eprintln_clean!(
                        "early_display_notice_failed: {}",
                        error.message
                    );
                }
            })
        })
        .transpose()?;
    let failure = match outcome {
        Ok(result) => turn_failure(
            &VendorFault::from_turn(result),
            &result.quota_windows,
            model,
            result.failure_retry_after_ms,
            coordinator._clock.now(),
        ),
        Err(error) => turn_failure(
            &VendorFault::from_error_record(error),
            &[],
            model,
            None,
            coordinator._clock.now(),
        ),
    };
    let space_limit = space_stop_reason(outcome);
    let reason = if review_resuming {
        "review_resuming"
    } else if let Some(reason) = space_limit {
        reason
    } else if counts.limit.is_some() {
        "turn_limit"
    } else if answer.is_none() && failure.class == FailureClass::QuotaExhausted {
        "QUOTA_WAIT"
    } else if failure.class == FailureClass::Unknown
        && let Err(error) = outcome
        && let Some(reason) = native_exit_reason(error)
    {
        reason
    } else {
        failure_class_name(failure.class)
    }
    .to_string();
    let (mut changed_files, commits, ignored_names, ignored_total) =
        if coordinator.native_standalone {
            (Vec::new(), Vec::new(), Vec::new(), 0)
        } else {
            collect_worktree_evidence(coordinator, key, counts.start_head.as_deref())
        };
    changed_files.sort();
    changed_files.dedup();
    let crashed = matches!(kept_reply, SettleReply::Absent)
        && !review_resuming
        && answer.is_none()
        // Any vendor turn that died, not only an exit: a broken frame or a
        // limit leaves the same route behind. A stop is not a death.
        && match outcome {
            Ok(result) => exited(result),
            Err(error) => error.details.contains_key("stderrTail")
                && !matches!(error.details.get("reason"), Some(JsonValue::String(r)) if r == "cancelled"),
        };
    let report_path = crate::notice_builder::collect_report_path(&changed_files);
    let mut details = failure_details(outcome, counts, &reason, &failure, key, model, coordinator);
    if !commits.is_empty()
        && let JsonValue::Object(fields) = &mut details
    {
        fields.insert(
            "commits".into(),
            JsonValue::Array(
                commits
                    .iter()
                    .take(COMMIT_LIMIT)
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
        if commits.len() > COMMIT_LIMIT {
            fields.insert("moreCommits".into(), JsonValue::Bool(true));
        }
    }
    let input = crate::notice_builder::TerminalNoticeInput {
        attempts: u64::from(key.attempt),
        changed_files,
        report_path,
        failure_details: details,
        // The inspect hint names an installed command, checked against
        // the command table: `wefton runner status --project <id> --json`.
        inspect_guidance: format!(
            "Inspect the run with: {inspect}",
            inspect =
                wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status",])
                    .flag("project", &key.project_id)
                    .arg("--json"),
        ),
        worktree: folder.clone(),
        resume: resume.clone(),
        ignored_names: ignored_names.clone(),
        ignored_total,
    };
    let event = crate::notice_builder::build_terminal_notice(
        &turn.message_id,
        &input,
        crate::notice_builder::NoticeLanguage::En,
        coordinator._held.as_ref(),
    );
    let value = redacted_event_value(&event).clone();
    let text = match (&counts.limit, next, space_limit) {
        (Some(end), Some(next), None) => {
            // A turn the limit ended still tells what it refused:
            // the fields travel on the result or on the error.
            let refusals = match outcome {
                Ok(result) => result.refusals.clone(),
                Err(error) => wefton_contracts::turn_contract::refusals_from_detail(
                    error
                        .details
                        .get(wefton_contracts::turn_contract::REFUSALS_DETAIL_KEY),
                ),
            };
            let mut limited = super::turn_limit::notice_text(
                end,
                next,
                &key.agent_id,
                input.changed_files.len(),
                &key.project_id,
                &refusals,
            );
            // A limit end names what is there too: the same folder and
            // resume lines the builder carries on the failure path.
            limited.push_str(&crate::notice_builder::kept_work_sentence(
                folder.as_deref(),
                resume.as_deref(),
                coordinator._held.as_ref(),
                &ignored_names,
                ignored_total,
            ));
            limited
        }
        _ => notice_text(&value)?,
    };
    let text = match &display {
        Some(reply) => {
            let ending = outcome
                .as_ref()
                .ok()
                .and_then(|result| {
                    match (result.reason.as_deref(), result.failure_detail.as_deref()) {
                        (Some(reason), Some(detail)) if reason != detail => {
                            Some(format!("{reason}: {detail}"))
                        }
                        (reason, detail) => detail.or(reason).map(str::to_owned),
                    }
                })
                .unwrap_or_else(|| "unknown".into());
            let ending = wefton_foundation::runtime_diag::turn_reason(&ending);
            format!(
                "Partial reply / 部分回覆: {reply}\n\nThe vendor ended this answer early: {ending} / 執行環境提早結束此回覆：{ending}\n{text}"
            )
        }
        None => {
            let words = match outcome {
                Ok(result) => result
                    .failure_detail
                    .as_deref()
                    .or(result.reason.as_deref()),
                Err(error) => error
                    .details
                    .get(wefton_contracts::vendor_fault::VENDOR_WORDS_DETAIL_KEY)
                    .and_then(|value| match value {
                        JsonValue::String(words) => Some(words.as_str()),
                        _ => None,
                    }),
            };
            match words {
                Some(words) if counts.limit.is_none() => format!(
                    "{text}\n{}",
                    wefton_foundation::runtime_diag::turn_reason(words)
                ),
                _ => text,
            }
        }
    };
    let body = inbox_body(
        &key.agent_id,
        u64::from(key.attempt),
        &turn.message_id,
        &reason,
        &text,
        &value,
    );
    // A rejected prompt can leave work in the seat without an answer.
    // Settling the error text as a reply would acknowledge the assignment
    // and cancel the very redelivery its owner is waiting for.
    let rejected = matches!(kept_reply, SettleReply::Absent)
        && !review_resuming
        && answer.is_none()
        && matches!(outcome, Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "json_rpc_error"));
    if (crashed || rejected)
        && wefton_messages::tasks_messages::route_release::fail_exited_route(
            coordinator._store.as_ref(),
            &key.project_id,
            &key.agent_id,
            &turn.message_id,
            &turn.turn_id,
            coordinator._clock.now(),
            wefton_messages::tasks_messages::route_release::VendorExit {
                evidence: &body,
                cause: match outcome {
                    Err(error) => match error.details.get("reason") {
                        Some(JsonValue::String(cause)) if !cause.is_empty() => cause.as_str(),
                        _ => "process_exited",
                    },
                    _ => "process_exited",
                },
            },
        )?
    {
        return Ok(None);
    }
    if (answer.is_some() || crashed)
        && let Some(leader) = coordinator._services.current_leader(&key.project_id)?
        && !sender
            .as_ref()
            .is_some_and(|(from, _)| from.strip_prefix("agent:").unwrap_or(from) == leader)
    {
        let task = sender.and_then(|(_, task)| task);
        sender = Some((leader, task));
    }
    // A second host pass for an already settled request is not a retry.
    // An active route identifies a new turn even if a failed start changed
    // the retry outcome while putting the request back in the queue.
    let per_turn_failure = matches!(outcome, Ok(result) if matches!(result.status, TurnStatus::Failed | TurnStatus::TimedOut))
        || turn_failed(outcome, &failure);
    let already_settled_without_retry =
        if tell_sender && answer.is_none() && !crashed && per_turn_failure {
            let store = coordinator._store.project_store(&turn.project_id)?;
            let retried = store
                .get("messages", &turn.message_id)?
                .is_some_and(|row| current_retry_attempt(&row, &turn.turn_id));
            !retried && settled_for_request(store, &turn.message_id)?
        } else {
            false
        };
    if tell_sender && !already_settled_without_retry {
        let Some(sender) = sender else {
            return if answer.is_some() {
                Err(notice_error("terminal_notice_sender_missing"))
            } else {
                Ok(None)
            };
        };
        let id = if review_resuming {
            format!("review-resuming:{}", turn.message_id)
        } else if answer.is_some() {
            // The answer and its retry share this turn-scoped evidence key.
            format!("early-answer:{}", turn.turn_id)
        } else if crashed || per_turn_failure {
            // `message retry` keeps the message ID but starts a new turn:
            // every failed turn tells its own failure, crashed or not, or
            // the second failure would land on the first turn's key and be
            // swallowed as a duplicate. A stop and a quota wait stay keyed
            // by the request: they are not failures to re-tell.
            format!("{INBOX_KEY_PREFIX}{}:{}", turn.message_id, turn.turn_id)
        } else {
            format!("{INBOX_KEY_PREFIX}{}", turn.message_id)
        };
        send_to_sender_inbox(coordinator, key, sender, body.clone(), id)?;
    }
    if answer.is_none() {
        let payload;
        match kept_reply {
            SettleReply::Kept(reply) => {
                settle_under_reply_key(coordinator, key, turn, reply)?;
            }
            SettleReply::Absent => {
                payload = crate::notice_builder::canonical_notice_bytes(&JsonValue::Object(body));
                settle_under_reply_key_inner(coordinator, key, turn, &payload, review_resuming)?;
            }
            // The answer exists but its evidence is still owed: the inbox
            // message above already acknowledged the request with the real
            // reason, and the text stays reachable in its turn intent. A
            // later round settles once the evidence lands.
            SettleReply::Withheld => {}
        }
    }
    Ok(display)
}

fn current_retry_attempt(row: &wefton_state_ports::store::StoredRecord, turn: &str) -> bool {
    matches!(row.fields.get("outcome"), Some(JsonValue::String(outcome)) if outcome == "retried")
        || matches!(row.fields.get("route_turn_id"), Some(JsonValue::String(id)) if id == turn)
}

pub(super) fn settled_for_request(
    store: &dyn wefton_state_ports::store::StorePort,
    message_id: &str,
) -> Result<bool, WeftonError> {
    // One keyed read, never a scan: the door writes this row in the same
    // commit as the settlement, while the receipts grow one per turn.
    Ok(store
        .get(
            wefton_messages::tasks_messages::recovery_settlement::SETTLED_REQUEST_COLLECTION,
            message_id,
        )?
        .is_some())
}

pub(super) fn settled_for_turn(
    store: &dyn wefton_state_ports::store::StorePort,
    turn: &TurnRequest,
) -> Result<bool, WeftonError> {
    settled_for_ids(
        store,
        &turn.runtime_session_id,
        &turn.turn_id,
        &turn.message_id,
    )
}

pub(super) fn settled_for_ids(
    store: &dyn wefton_state_ports::store::StorePort,
    session: &str,
    turn: &str,
    message: &str,
) -> Result<bool, WeftonError> {
    let id = wefton_feature_ports::messages::settled_reply_id(session, turn);
    Ok(store.get(SETTLED_REPLIES, &id)?.is_some_and(
        |row| matches!(row.fields.get("message_id"), Some(JsonValue::String(id)) if id == message),
    ))
}

pub(super) fn failure_class_name(class: FailureClass) -> &'static str {
    class.name()
}

/// A turn whose failure its notice tells: an error, or an end the vendor
/// reports as failed or timed out. A stop and a quota wait are not
/// failures: their notices stay keyed by the request.
fn turn_failed(outcome: &Result<TurnResult, WeftonError>, failure: &TurnFailure) -> bool {
    if failure.class == FailureClass::QuotaExhausted {
        return false;
    }
    match outcome {
        Err(_) => true,
        Ok(result) => matches!(result.status, TurnStatus::Failed | TurnStatus::TimedOut),
    }
}

pub(super) fn native_exit_reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason))
            if error.details.contains_key("stderrTail")
                && matches!(
                    reason.as_str(),
                    "process_exited"
                        | "worker_memory_exceeded"
                        | "worker_process_limit"
                        | "worker_process_cap_exceeded"
                        | "worker_disk_exceeded"
                        | "worker_disk_entries_exceeded"
                        | "worker_disk_floor_reached"
                        | "worker_disk_floor_unseen"
                        | "end_reason_unreadable"
                        | "deadline_expired"
                ) =>
        {
            Some(reason)
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn failure_details(
    outcome: &Result<TurnResult, WeftonError>,
    counts: &super::host_run_record::EventCounts,
    reason: &str,
    failure: &TurnFailure,
    key: &crate::turn_admission::TurnAdmissionKey,
    model: Option<&str>,
    coordinator: &super::SessionCoordinator,
) -> JsonValue {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    if let Some((label, ms)) = &counts.last_tool {
        details.insert("lastTool".into(), JsonValue::String(label.clone()));
        details.insert(
            "lastToolMs".into(),
            JsonValue::Number(JsonNumber::Unsigned(*ms)),
        );
    }
    if !counts.running_processes.is_empty() {
        details.insert(
            "runningProcesses".into(),
            JsonValue::Array(
                counts
                    .running_processes
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
    }
    match outcome {
        Ok(result) => {
            let status = match result.status {
                TurnStatus::Completed => "completed",
                TurnStatus::Failed => "failed",
                TurnStatus::TimedOut => "timed_out",
                TurnStatus::Cancelled => "cancelled",
            };
            details.insert(
                "turn_status".to_string(),
                JsonValue::String(status.to_string()),
            );
            let detail = match (result.reason.as_deref(), result.failure_detail.as_deref()) {
                (Some(reason), Some(tail)) => Some(format!("{reason}: {tail}")),
                (Some(reason), None) => Some(reason.to_string()),
                (None, Some(tail)) => Some(tail.to_string()),
                (None, None) => None,
            };
            if let Some(text) = detail {
                details.insert("Detail".to_string(), JsonValue::String(text));
            }
            // The one sentence about the turn's refusals, for
            // every end of it; the status maps without a catch-all.
            let end_kind = match result.status {
                TurnStatus::Completed => wefton_contracts::turn_contract::TurnEndKind::Answered,
                TurnStatus::Failed => wefton_contracts::turn_contract::TurnEndKind::Failed,
                TurnStatus::TimedOut => wefton_contracts::turn_contract::TurnEndKind::TimedOut,
                TurnStatus::Cancelled => wefton_contracts::turn_contract::TurnEndKind::Cancelled,
            };
            if let Some(sentence) = wefton_contracts::turn_contract::refusals_notice_sentence(
                end_kind,
                &result.refusals,
                &key.project_id,
            ) {
                details.insert("refusals".to_string(), JsonValue::String(sentence));
            }
            if let Some(code) = result.exit_code {
                details.insert(
                    "exitCode".to_string(),
                    JsonValue::Number(JsonNumber::from_i64(i64::from(code))),
                );
            }
        }
        Err(error) => {
            details.insert(
                "turn_status".to_string(),
                JsonValue::String("error".to_string()),
            );
            details.insert(
                "detail".to_string(),
                JsonValue::String(error.message.clone()),
            );
            if error.details.contains_key("limitResource") {
                for key in [
                    "limitResource",
                    "observed",
                    "budget",
                    "command",
                    "inspectCommand",
                ] {
                    if let Some(value) = error.details.get(key) {
                        details.insert(key.into(), value.clone());
                    }
                }
            }
            if let Some(reason) = native_exit_reason(error) {
                let exit = if reason == "process_exited" {
                    format!(
                        "{} Check the error output before sending the request again.",
                        error.message
                    )
                } else {
                    error.message.clone()
                };
                details.insert("runtimeExit".into(), JsonValue::String(exit));
            }
            for name in ["exitCode", "signal", "stderrTail"] {
                if let Some(value) = error.details.get(name) {
                    details.insert(name.into(), value.clone());
                }
            }
            let refusals = wefton_contracts::turn_contract::refusals_from_detail(
                error
                    .details
                    .get(wefton_contracts::turn_contract::REFUSALS_DETAIL_KEY),
            );
            if let Some(sentence) = wefton_contracts::turn_contract::refusals_notice_sentence(
                wefton_contracts::turn_contract::TurnEndKind::TransportError,
                &refusals,
                &key.project_id,
            ) {
                details.insert("refusals".to_string(), JsonValue::String(sentence));
            }
        }
    }
    if let Some(method) = counts.last_rpc_method.as_deref() {
        details.insert("method".to_string(), JsonValue::String(method.to_string()));
    }
    if reason == "QUOTA_WAIT" {
        details.insert(
            "runtime".to_string(),
            JsonValue::String(key.runtime_plugin_id.clone()),
        );
        if let Some(name) = model {
            details.insert("model".to_string(), JsonValue::String(name.to_string()));
        }
        if let Some(ms) = failure.reset_after_ms {
            details.insert(
                "quotaResetsInMs".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(ms)),
            );
            if let Some(at) = coordinator
                ._clock
                .now()
                .checked_add(Duration::from_millis(ms))
                .and_then(|at| super::host_launch_runtime::updated_at(at).ok())
            {
                details.insert("quotaResetsAt".to_string(), JsonValue::String(at));
            }
        }
    }
    JsonValue::Object(details)
}

const COMMIT_LIMIT: usize = 20;
const NOTICE_GIT_TIMEOUT: Duration = Duration::from_secs(5);

fn commit_id(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn start_head(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    path: &Path,
) -> Option<String> {
    let repo = super::seat_repo_for(coordinator, &key.project_id, path);
    commit_at_head(coordinator, path, &repo)
}

/// Require both a stable HEAD and a clean worktree. An unavailable
/// worktree cannot supply evidence of a no-work reply.
pub(super) fn unchanged_worktree(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    path: &Path,
    start_head: Option<&str>,
) -> bool {
    let Some(start_head) = start_head else {
        return false;
    };
    let repo = super::seat_repo_for(coordinator, &key.project_id, path);
    commit_at_head(coordinator, path, &repo).as_deref() == Some(start_head)
        && notice_git(
            coordinator,
            path,
            &repo,
            &["status", "--porcelain=v1", "-z"],
        )
        .is_some_and(|stdout| stdout.is_empty())
}

fn commit_at_head(
    coordinator: &super::SessionCoordinator,
    path: &Path,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let out = notice_git(
        coordinator,
        path,
        repo,
        &["rev-parse", "--verify", "HEAD^{commit}"],
    )?;
    let head = std::str::from_utf8(&out).ok()?.trim();
    commit_id(head).then(|| head.to_owned())
}

fn notice_git(
    coordinator: &super::SessionCoordinator,
    path: &Path,
    repo: &wefton_foundation::git_repo::GitRepo,
    args: &[&str],
) -> Option<Vec<u8>> {
    let result = coordinator._git_run.run_git_with_timeout(
        path,
        &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
        &coordinator._child_env,
        NOTICE_GIT_TIMEOUT,
        repo,
    );
    match result {
        Ok(output) if output.exit_code == 0 => Some(output.stdout),
        _ => {
            wefton_foundation::eprintln_clean!("terminal_notice_git_unavailable: {}", args[0]);
            None
        }
    }
}

fn collect_worktree_evidence(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    start_head: Option<&str>,
) -> (Vec<PathBuf>, Vec<String>, Vec<String>, usize) {
    let path = coordinator
        ._services
        .get_agent(&key.agent_id)
        .ok()
        .and_then(|agent| agent_worktree(&agent, &key.agent_id).ok().flatten());
    let Some(path) = path else {
        return (Vec::new(), Vec::new(), Vec::new(), 0);
    };
    let path = Path::new(&path);
    let repo = super::seat_repo_for(coordinator, &key.project_id, path);
    // Keep the status probe on its existing bounded Git port. Its
    // porcelain output also describes changes when no commit was made.
    let status = coordinator._git_run.run_git(
        path,
        &["-c", NO_QUOTE_PATH, "status", "--porcelain=v1", "-z"].map(str::to_owned),
        &coordinator._child_env,
        None,
        &repo,
    );
    let mut paths = match status {
        Ok(output) if output.exit_code == 0 => parse_porcelain_z(&output.stdout),
        _ => {
            wefton_foundation::eprintln_clean!("terminal_notice_git_unavailable: status");
            Vec::new()
        }
    };
    // Ignored files a later hand-over cannot carry: named at most
    // 20, then the number. Missing output means none proven, never a
    // failure: the notice must always land.
    let (ignored_names, ignored_total) = notice_git(
        coordinator,
        path,
        &repo,
        &[
            "-c",
            NO_QUOTE_PATH,
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored",
            "--untracked-files=normal",
        ],
    )
    .map_or_else(
        || (Vec::new(), 0),
        |output| {
            let mut names = Vec::new();
            let mut total = 0usize;
            for entry in output.split(|byte| *byte == 0) {
                if entry.len() < 4 || entry[0] != b'!' || entry[1] != b'!' {
                    continue;
                }
                total += 1;
                if names.len() < 20 {
                    names.push(String::from_utf8_lossy(&entry[3..]).into_owned());
                }
            }
            (names, total)
        },
    );
    let Some(start_head) = start_head else {
        return (paths, Vec::new(), ignored_names, ignored_total);
    };
    let Some(end_head) = commit_at_head(coordinator, path, &repo).filter(|end| end != start_head)
    else {
        return (paths, Vec::new(), ignored_names, ignored_total);
    };
    let range = format!("{start_head}..{end_head}");
    let limit = format!("--max-count={}", COMMIT_LIMIT + 1);
    let commits = notice_git(
        coordinator,
        path,
        &repo,
        &[
            "log",
            &limit,
            "--no-show-signature",
            "--format=%H",
            &range,
            "--",
        ],
    )
    .map_or_else(Vec::new, |output| {
        String::from_utf8_lossy(&output)
            .lines()
            .filter(|line| commit_id(line))
            .map(str::to_owned)
            .take(COMMIT_LIMIT + 1)
            .collect()
    });
    if let Some(output) = notice_git(
        coordinator,
        path,
        &repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-renames",
            "--name-only",
            "-z",
            start_head,
            &end_head,
            "--",
        ],
    ) {
        for entry in output.split(|byte| *byte == 0) {
            push_path(&mut paths, entry);
        }
    }
    (paths, commits, ignored_names, ignored_total)
}

fn agent_worktree(record: &JsonValue, agent_id: &str) -> Result<Option<String>, WeftonError> {
    let JsonValue::Object(fields) = record else {
        return Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: format!("agent '{agent_id}' record is not an object"),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("terminal_notice_agent_record_invalid".to_string()),
            )]),
        });
    };
    match fields.get("worktree") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(path)) if path.is_empty() => Ok(None),
        Some(JsonValue::String(path)) => Ok(Some(path.clone())),
        Some(_) => Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: format!("agent '{agent_id}' worktree is not a path"),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("terminal_notice_agent_record_invalid".to_string()),
            )]),
        }),
    }
}

fn parse_porcelain_z(output: &[u8]) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut skip_original = false;
    for entry in output.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        if skip_original {
            skip_original = false;
            continue;
        }
        if entry.len() > 3 && (entry[0] == b'R' || entry[0] == b'C') {
            push_path(&mut paths, &entry[entry_prefix_len(entry)..]);
            skip_original = true;
            continue;
        }
        push_path(&mut paths, &entry[entry_prefix_len(entry)..]);
    }
    paths.sort();
    paths.dedup();
    paths
}

fn entry_prefix_len(entry: &[u8]) -> usize {
    if entry.len() > 3 && entry[2] == b' ' {
        3
    } else {
        0
    }
}

fn push_path(paths: &mut Vec<PathBuf>, raw: &[u8]) {
    if raw.is_empty() {
        return;
    }
    match std::str::from_utf8(raw) {
        Ok(text) => paths.push(PathBuf::from(text)),
        Err(_) => paths.push(PathBuf::from(String::from_utf8_lossy(raw).into_owned())),
    }
}

fn notice_text(value: &JsonValue) -> Result<String, WeftonError> {
    match value {
        JsonValue::Object(fields) => match fields.get("body") {
            Some(JsonValue::String(body)) => Ok(body.clone()),
            _ => Err(notice_error("terminal_notice_body_missing")),
        },
        _ => Err(notice_error("terminal_notice_body_invalid")),
    }
}

fn notice_error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "terminal notice is unavailable".to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

/// The seat's work folder, when the turn had one to leave work in.
fn seat_folder(coordinator: &super::SessionCoordinator, agent_id: &str) -> Option<String> {
    let agent = coordinator._services.get_agent(agent_id).ok()?;
    agent_worktree(&agent, agent_id).ok().flatten()
}

/// The one command that sets this failed turn going again on its kept
/// work, named by the request kind (worker, reviewer, question).
fn failure_resume(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    sender: &Option<(String, Option<String>)>,
) -> Option<String> {
    let store = coordinator._store.project_store(&key.project_id).ok()?;
    let request = store.get(REQUEST_MESSAGES, &turn.message_id).ok()??;
    let kind = match request.fields.get("type") {
        Some(JsonValue::String(kind)) => kind.as_str(),
        _ => "INFO",
    };
    let task = sender.as_ref().and_then(|(_, task)| task.as_deref());
    let actor = coordinator
        ._services
        .current_leader(&key.project_id)
        .ok()
        .flatten()
        .map(|leader| format!("agent:{leader}"))
        .or_else(|| sender.as_ref().map(|(from, _)| actor_form(from)))
        .unwrap_or_else(|| "human:leader".to_string());
    let words = wefton_messages::resume_way::resume_words(
        kind,
        &key.agent_id,
        task,
        &key.project_id,
        &actor,
        Some(turn.message_id.as_str()),
    );
    Some(wefton_foundation::next_command::command(&words))
}

fn actor_form(sender: &str) -> String {
    if sender.contains(':') {
        sender.to_string()
    } else {
        format!("agent:{sender}")
    }
}

pub(super) fn request_sender(
    coordinator: &super::SessionCoordinator,
    project_id: &str,
    message_id: &str,
) -> Result<Option<(String, Option<String>)>, WeftonError> {
    let store = coordinator._store.project_store(project_id)?;
    let Some(row) = store.get(REQUEST_MESSAGES, message_id)? else {
        return Ok(None);
    };
    let field = |name| match row.fields.get(name) {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    };
    let task = field("task_id").or_else(|| match row.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("taskId").or_else(|| body.get("task_id")) {
            Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
            _ => None,
        },
        _ => None,
    });
    Ok(field("from").map(|sender| (sender, task)))
}

fn inbox_body(
    agent_id: &str,
    attempt: u64,
    message_id: &str,
    reason: &str,
    text: &str,
    event: &JsonValue,
) -> BTreeMap<String, JsonValue> {
    let mut body = BTreeMap::new();
    body.insert("text".to_string(), JsonValue::String(text.to_string()));
    body.insert(
        "inReplyTo".to_string(),
        JsonValue::String(message_id.to_string()),
    );
    body.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    body.insert(
        "attempts".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(attempt)),
    );
    body.insert(
        "agentId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    if let JsonValue::Object(fields) = event {
        for name in [
            "changed_files",
            "report_path",
            "failure_details",
            "inspect_guidance",
        ] {
            if let Some(value) = fields.get(name) {
                body.insert(name.to_string(), value.clone());
            }
        }
    }
    body
}

fn send_to_sender_inbox(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    (sender, task_id): (String, Option<String>),
    body: BTreeMap<String, JsonValue>,
    idempotency_key: String,
) -> Result<(), WeftonError> {
    use wefton_policy_rules::lead::{LeadProof, may_lead};

    let mut input = EnvelopeInput {
        project_id: key.project_id.clone(),
        from: key.agent_id.clone(),
        to: sender,
        message_type: if idempotency_key.starts_with("review-resuming:") {
            MessageType::Info
        } else {
            MessageType::Blocker
        },
        body,
        task_id,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: idempotency_key
            .starts_with("review-resuming:")
            .then_some(false),
        message_id: Some(inbox_message_id(&key.project_id, &idempotency_key)),
        idempotency_key,
        context_policy: None,
    };
    let mut sent = coordinator._services.send(&input);
    if sent
        .as_ref()
        .is_err_and(|error| error.code == ErrorCode::NotFound)
        && may_lead(&LeadProof {
            actor: &input.to,
            leader_id: None,
        })
    {
        let store = coordinator._store.project_store(&key.project_id)?;
        let leader =
            match wefton_state_ports::leader_inbox::leader_of_record(store, &key.project_id)? {
                Some(leader) => Some(leader),
                None => coordinator._services.current_leader(&key.project_id)?,
            };
        let Some(leader) = leader else {
            return Ok(());
        };
        input.to = leader;
        input.message_type = MessageType::Info;
        input.task_id = None;
        sent = coordinator._services.send(&input);
    }
    match sent {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

fn inbox_message_id(project: &str, key: &str) -> String {
    let hash = wefton_foundation::sha256_hex(format!("{project}:{key}").as_bytes());
    format!("msg_{}", &hash[..32])
}

pub(super) fn early_evidence_delivered(
    store: &dyn wefton_state_ports::store::StorePort,
    turn: &TurnRequest,
) -> Result<bool, WeftonError> {
    early_evidence_for(store, &turn.project_id, &turn.message_id, &turn.turn_id)
}

fn early_evidence_for(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    message: &str,
    turn: &str,
) -> Result<bool, WeftonError> {
    let early = inbox_message_id(project, &format!("early-answer:{turn}"));
    let failure = inbox_message_id(project, &format!("{INBOX_KEY_PREFIX}{message}:{turn}"));
    for collection in [REQUEST_MESSAGES, "messages-archive"] {
        if store.get(collection, &early)?.is_some() {
            return Ok(true);
        }
        if let Some(row) = store.get(collection, &failure)?
            && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if matches!(body.get("text"), Some(JsonValue::String(text))
                    if text.starts_with("Partial reply / 部分回覆: ")))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn tell_early_ids(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
    kind: &str,
    notice_subject: &str,
    text: &str,
) -> Result<(), WeftonError> {
    let sender = request_sender(coordinator, project_id, message_id)?;
    let task = sender.as_ref().and_then(|(_, task)| task.clone());
    let leader = coordinator
        ._services
        .current_leader(project_id)?
        .or_else(|| sender.map(|(sender, _)| sender))
        .ok_or_else(|| notice_error("terminal_notice_sender_missing"))?;
    let body = inbox_body(
        agent_id,
        u64::from(key.attempt),
        message_id,
        kind,
        text,
        &JsonValue::Null,
    );
    send_to_sender_inbox(
        coordinator,
        key,
        (leader, task),
        body,
        format!("{kind}:{notice_subject}"),
    )
}

pub(super) fn tell_early(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    kind: &str,
    notice_subject: &str,
    text: &str,
) -> Result<(), WeftonError> {
    tell_early_ids(
        coordinator,
        key,
        &turn.project_id,
        &turn.agent_id,
        &turn.message_id,
        kind,
        notice_subject,
        text,
    )
}

pub(super) fn settle_under_reply_key(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    payload: &str,
) -> Result<super::kept_answer::EarlySettled, WeftonError> {
    settle_under_reply_key_inner(coordinator, key, turn, payload, false)
}

fn settle_under_reply_key_inner(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    payload: &str,
    writer_reserved: bool,
) -> Result<super::kept_answer::EarlySettled, WeftonError> {
    use super::kept_answer::{EarlySettled, RequestRun, request_run};
    use wefton_state_ports::store::project_write;
    let addressed = super::kept_answer::early_members(turn);
    let audit = reply_settlement_audit(
        &key.project_id,
        &key.agent_id,
        &turn.message_id,
        &turn.runtime_session_id,
        &turn.turn_id,
        &addressed,
    )?;
    let settlement = ReplySettlement {
        project_id: key.project_id.clone(),
        agent_id: key.agent_id.clone(),
        message_id: turn.message_id.clone(),
        turn_id: turn.turn_id.clone(),
        runtime_session_id: turn.runtime_session_id.clone(),
        reply: payload.to_string(),
        // Neither the kept draft of a dead turn nor the canned notice is
        // a final answer: no directive reader may read this row.
        early: true,
        addressed_message_ids: addressed,
        audit,
    };
    settlement.validate()?;
    let store = coordinator._store.project_store(&turn.project_id)?;
    let settle = || {
        let run = request_run(coordinator, store, key, turn)?;
        let id = wefton_feature_ports::messages::settled_reply_id(
            &turn.runtime_session_id,
            &turn.turn_id,
        );
        if settled_for_turn(store, turn)? {
            return Ok(EarlySettled::Settled(id));
        }
        if let RequestRun::Ahead { .. } = run {
            return Ok(EarlySettled::Waiting);
        }
        if matches!(run, RequestRun::Ended) || settled_for_request(store, &turn.message_id)? {
            return Ok(EarlySettled::AlreadySettled);
        }
        // The stage and receipt publish together. Recovery cannot find a
        // stage from an early settlement whose request had another run.
        coordinator
            ._messages
            .stage_reply_with_text(&settlement, "")?;
        coordinator._messages.settle_reply(&settlement)?;
        Ok(EarlySettled::Settled(id))
    };
    if writer_reserved {
        settle()
    } else {
        project_write(store, &turn.project_id, settle)
    }
}

#[cfg(test)]
mod tests {
    use super::{entry_prefix_len, parse_porcelain_z};
    use std::path::PathBuf;

    #[test]
    fn porcelain_lists_untracked_paths_sorted() {
        let output = b"?? f1.js\0?? f0.js\0";
        assert_eq!(
            parse_porcelain_z(output),
            vec![PathBuf::from("f0.js"), PathBuf::from("f1.js")]
        );
    }

    #[test]
    fn porcelain_keeps_report_beyond_ten() {
        let mut output = Vec::new();
        for index in 0..10 {
            output.extend_from_slice(format!(" M f{index}.js\0").as_bytes());
        }
        output.extend_from_slice(b"?? x-report.txt\0?? f11.js\0");
        let paths = parse_porcelain_z(&output);
        assert_eq!(paths.len(), 12);
        assert!(paths.contains(&PathBuf::from("x-report.txt")));
    }

    #[test]
    fn porcelain_rename_keeps_new_path() {
        let output = b"R  new.js\0old.js\0?? keep.js\0";
        assert_eq!(
            parse_porcelain_z(output),
            vec![PathBuf::from("keep.js"), PathBuf::from("new.js")]
        );
    }

    #[test]
    fn porcelain_skips_empty_entries() {
        assert!(parse_porcelain_z(b"\0\0").is_empty());
        assert_eq!(entry_prefix_len(b"ab"), 0);
    }

    use crate::session_command::turn_context::tests as turn_context_tests;
    use wefton_state_ports::store::StorePort;

    #[test]
    fn current_route_identifies_a_retry_after_its_outcome_changes() {
        use wefton_state_ports::store::StoredRecord;
        let mut row = StoredRecord {
            id: "m".into(),
            version: 1,
            fields: [
                (
                    "outcome".into(),
                    super::JsonValue::String("route_released".into()),
                ),
                (
                    "route_turn_id".into(),
                    super::JsonValue::String("new-turn".into()),
                ),
            ]
            .into(),
        };
        assert!(super::current_retry_attempt(&row, "new-turn"));
        assert!(!super::current_retry_attempt(&row, "old-turn"));
        row.fields
            .insert("outcome".into(), super::JsonValue::String("retried".into()));
        assert!(super::current_retry_attempt(&row, "old-turn"));
    }

    #[test]
    fn failure_notice_counts_as_evidence_only_when_it_contains_the_partial_reply() {
        use wefton_state_ports::store::InsertRecord;
        let store = turn_context_tests::FakeStore::default();
        let id = super::inbox_message_id("p", "error:m:t");
        let make = |text: &str| InsertRecord {
            id: id.clone(),
            fields: [(
                "body".into(),
                super::JsonValue::Object(
                    [("text".into(), super::JsonValue::String(text.into()))].into(),
                ),
            )]
            .into(),
        };
        store.insert("messages", &make("turn failed")).unwrap();
        assert!(!super::early_evidence_for(&store, "p", "m", "t").unwrap());
        store.delete("messages", &id, None).unwrap();
        store
            .insert(
                "messages-archive",
                &make("Partial reply / 部分回覆: work so far"),
            )
            .unwrap();
        assert!(super::early_evidence_for(&store, "p", "m", "t").unwrap());
    }

    fn pending_note() -> super::PendingRefusalsNote {
        super::PendingRefusalsNote {
            agent_id: "a1".into(),
            message_id: "m1".into(),
            attempt: 3,
            refusals: vec![wefton_contracts::turn_contract::TurnRefusal {
                kind: "edit".into(),
                title: "Create".into(),
                reason: "DeniedKind".into(),
            }],
        }
    }

    #[test]
    fn pending_refusals_note_round_trip() {
        let store = turn_context_tests::FakeStore::default();
        assert!(
            super::load_pending_refusals_note(&store, "a1")
                .unwrap()
                .is_none()
        );
        super::record_pending_refusals_note(&store, &pending_note()).unwrap();
        let loaded = super::load_pending_refusals_note(&store, "a1")
            .unwrap()
            .expect("the recorded note loads");
        assert_eq!(loaded.agent_id, "a1");
        assert_eq!(loaded.message_id, "m1");
        assert_eq!(loaded.attempt, 3);
        assert_eq!(loaded.refusals.len(), 1);
        assert_eq!(loaded.refusals[0].kind, "edit");
        assert_eq!(loaded.refusals[0].title, "Create");
        // A later turn overwrites the one row of the agent.
        let mut second = pending_note();
        second.message_id = "m2".into();
        super::record_pending_refusals_note(&store, &second).unwrap();
        let loaded = super::load_pending_refusals_note(&store, "a1")
            .unwrap()
            .expect("the second note loads");
        assert_eq!(loaded.message_id, "m2");
        super::clear_pending_refusals_note(&store, "a1").unwrap();
        assert!(
            super::load_pending_refusals_note(&store, "a1")
                .unwrap()
                .is_none()
        );
        // Clearing nothing is fine.
        super::clear_pending_refusals_note(&store, "a1").unwrap();
    }

    #[test]
    fn pending_refusals_note_without_refusals_records_nothing() {
        let store = turn_context_tests::FakeStore::default();
        let mut note = pending_note();
        note.refusals.clear();
        super::record_pending_refusals_note(&store, &note).unwrap();
        assert!(
            super::load_pending_refusals_note(&store, "a1")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn pending_refusals_note_with_a_broken_row_loads_nothing() {
        use wefton_state_ports::store::InsertRecord;
        let store = turn_context_tests::FakeStore::default();
        store
            .insert(
                super::REFUSALS_NOTE_COLLECTION,
                &InsertRecord {
                    id: "a1".into(),
                    fields: std::collections::BTreeMap::from([(
                        "message_id".to_string(),
                        super::JsonValue::String("m1".into()),
                    )]),
                },
            )
            .unwrap();
        assert!(
            super::load_pending_refusals_note(&store, "a1")
                .unwrap()
                .is_none()
        );
        // The broken row is dropped, not tripped over every round.
        assert!(
            store
                .get(super::REFUSALS_NOTE_COLLECTION, "a1")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn settled_check_tells_owed_notes_from_unsettled_turns() {
        use wefton_state_ports::store::InsertRecord;
        let store = turn_context_tests::FakeStore::default();
        assert!(!super::settled_for_request(&store, "m1").unwrap());
        store
            .insert(
                wefton_messages::tasks_messages::recovery_settlement::SETTLED_REQUEST_COLLECTION,
                &InsertRecord {
                    id: "m1".into(),
                    fields: std::collections::BTreeMap::from([(
                        "message_id".to_string(),
                        super::JsonValue::String("m1".into()),
                    )]),
                },
            )
            .unwrap();
        assert!(super::settled_for_request(&store, "m1").unwrap());
        assert!(!super::settled_for_request(&store, "m2").unwrap());
    }

    /// A store that answers keyed reads and refuses every whole-collection
    /// read, like a project whose receipts passed every scan cap.
    struct NoScanStore<'a> {
        inner: &'a turn_context_tests::FakeStore,
    }

    impl wefton_state_ports::store::StorePort for NoScanStore<'_> {
        fn get(
            &self,
            collection: &str,
            id: &str,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        ) -> Result<
            Vec<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
                message: format!("scan refused: {collection}"),
                details: std::collections::BTreeMap::new(),
            })
        }
        fn insert(
            &self,
            collection: &str,
            record: &wefton_state_ports::store::InsertRecord,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
            mutator: &mut dyn FnMut(
                &mut wefton_state_ports::store::StoredRecord,
            ) -> Result<
                Option<wefton_state_ports::store::StoredRecord>,
                wefton_foundation::core_error::WeftonError,
            >,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.update(collection, id, expected_version, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<bool>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.delete(collection, id, expected_version)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
            self.inner.prune(collection, predicate, dry_run)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive_collection: &str,
            predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            summarize: &mut dyn FnMut(
                &wefton_state_ports::store::StoredRecord,
            ) -> Result<
                wefton_state_ports::store::InsertRecord,
                wefton_foundation::core_error::WeftonError,
            >,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<Vec<String>>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner
                .archive_and_prune(collection, archive_collection, predicate, summarize)
        }
        fn commit_audited(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
            obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<()>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.commit_audited(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &wefton_state_ports::store::LockOptions,
        ) -> Result<
            Box<dyn wefton_state_ports::store::AdvisoryLock>,
            wefton_foundation::core_error::WeftonError,
        > {
            self.inner.acquire_file_lock(lock_file, options)
        }
    }

    /// Past the old 20,000-receipt cap the check still answers from the
    /// keyed row: one receipt per turn plus one, and no scan is attempted.
    #[test]
    fn settled_check_answers_past_twenty_thousand_receipts() {
        use wefton_state_ports::store::InsertRecord;
        let store = turn_context_tests::FakeStore::default();
        for index in 0..20_001 {
            store
                .insert(
                    super::SETTLED_REPLIES,
                    &InsertRecord {
                        id: format!("reply:7:session{index}"),
                        fields: std::collections::BTreeMap::from([(
                            "message_id".to_string(),
                            super::JsonValue::String(format!("other-{index}")),
                        )]),
                    },
                )
                .unwrap();
        }
        store
            .insert(
                wefton_messages::tasks_messages::recovery_settlement::SETTLED_REQUEST_COLLECTION,
                &InsertRecord {
                    id: "m1".into(),
                    fields: std::collections::BTreeMap::from([(
                        "message_id".to_string(),
                        super::JsonValue::String("m1".into()),
                    )]),
                },
            )
            .unwrap();
        let guarded = NoScanStore { inner: &store };
        assert!(super::settled_for_request(&guarded, "m1").unwrap());
        assert!(!super::settled_for_request(&guarded, "m2").unwrap());
    }
}
