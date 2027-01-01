use super::*;
pub(super) mod continuation;
pub(super) mod intent;
mod named;
pub(super) mod worker_outcome;
use std::path::{Path, PathBuf};
use wefton_contracts::turn_contract::{TurnRequest, TurnResult};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::messages::MessageService;
use wefton_messages::task_lifecycle::{
    ReportScope, WorkerReply, classify_worker_reply, partial_report_reply_status,
};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryKind, FilesystemBoundary, FilesystemPort,
};

fn bad_id() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid research report identifier".into(),
        details: [(
            "reason".into(),
            JsonValue::String("invalid_research_report".into()),
        )]
        .into(),
    }
}
fn plain_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.contains("..")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
        && value != "."
}
pub(super) fn boundary(
    fs: &dyn FilesystemPort,
    path: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let pin = fs.checked_path(path, false)?;
    let identity = pin
        .identity()
        .filter(|id| id.kind == EntryKind::Directory)
        .ok_or_else(bad_id)?;
    let result = fs.acquire(&AcquisitionRequest {
        registered_source: path.into(),
        authorized_identity: identity,
    });
    pin.close()?;
    result
}
pub(super) fn ensure_dir(
    root: &dyn FilesystemBoundary,
    relative: &Path,
) -> Result<(), WeftonError> {
    match root.stat(relative)? {
        Some(id) if id.kind == EntryKind::Directory => Ok(()),
        Some(_) => Err(bad_id()),
        None => match root.create_private_directory(relative) {
            Ok(_) => Ok(()),
            Err(error) if error.code == ErrorCode::Conflict => match root.stat(relative)? {
                Some(id) if id.kind == EntryKind::Directory => Ok(()),
                _ => Err(error),
            },
            Err(error) => Err(error),
        },
    }
}

/// Saves the scrubbed answer for the turn's authenticated reader.
pub(crate) fn save_full_reply(
    state: &dyn wefton_state_ports::store::StatePorts,
    held: &wefton_foundation::redact::HeldValueRegistry,
    turn: &TurnRequest,
    task_id: Option<&str>,
    reply: &str,
    at: std::time::SystemTime,
) -> Result<wefton_feature_ports::messages::reply_evidence::SavedReply, &'static str> {
    let clean = wefton_foundation::redact::scrub_secrets(reply, held);
    let reply_id =
        wefton_feature_ports::messages::settled_reply_id(&turn.runtime_session_id, &turn.turn_id);
    wefton_messages::reply_evidence::save_with_reply_id(
        state,
        wefton_messages::reply_evidence::Source {
            project: &turn.project_id,
            turn: &turn.turn_id,
            agent: &turn.agent_id,
            message: &turn.message_id,
            task: task_id,
            at,
        },
        &clean,
        &reply_id,
    )
}

pub fn save_research_report(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    role: &str,
    project_id: &str,
    task_id: &str,
    reply: &str,
) -> Result<Option<PathBuf>, WeftonError> {
    if role != "researcher" {
        return Ok(None);
    }
    save_report_file(fs, data_dir, project_id, task_id, reply).map(Some)
}

/// Saves a text answer report under `reports/<project_id>/<task_id>.md`
/// (shared by researcher reports and answer-only worker reports).
pub(super) fn save_report_file(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    project_id: &str,
    task_id: &str,
    reply: &str,
) -> Result<PathBuf, WeftonError> {
    if !plain_id(project_id) || !plain_id(task_id) {
        return Err(bad_id());
    }
    let root = boundary(fs, data_dir)?;
    ensure_dir(root.as_ref(), Path::new("reports"))?;
    let relative = Path::new("reports").join(project_id);
    ensure_dir(root.as_ref(), &relative)?;
    let dir = data_dir.join(relative);
    let project = boundary(fs, &dir)?;
    let id = wefton_foundation::core_ids::new_id("report")?;
    let temp = format!(".{}.tmp", wefton_foundation::core_ids::opaque_id_text(&id));
    let mut file = project.create_file(Path::new(&temp), reply.as_bytes(), 0o600)?;
    let outcome = (|| {
        file.sync()?;
        for revision in 1_u64..=10_000 {
            let name = if revision == 1 {
                format!("{task_id}.md")
            } else {
                format!("{task_id}.r{revision}.md")
            };
            let mut destination = match project.new_child_destination(Path::new(&name)) {
                Ok(value) => value,
                Err(error) if error.code == ErrorCode::Conflict => continue,
                Err(error) => return Err(error),
            };
            match file.rename(destination.as_mut()) {
                Ok(()) => {
                    file.sync()?;
                    return Ok(data_dir.join(format!("reports/{project_id}/{name}")));
                }
                Err(error) if error.code == ErrorCode::Conflict => continue,
                Err(error) => return Err(error),
            }
        }
        Err(bad_id())
    })();
    if outcome.is_err() {
        let _ = file.remove();
    }
    outcome
}

fn is_reportable_status(summary: &str) -> bool {
    ["PARTIAL BLOCKED", "PARTIAL STOPPED", "PARTIAL"]
        .into_iter()
        .any(|head| {
            summary.strip_prefix(head).is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(' ')
                    || rest.starts_with(':')
                    || rest.starts_with(';')
            })
        })
        || summary.strip_prefix("COMPLETE").is_some_and(|rest| {
            rest.is_empty()
                || rest.starts_with(' ')
                || rest.starts_with(':')
                || rest.starts_with(';')
                || rest.starts_with(',')
        })
}

fn unparsed_status_notice(payload: &str, sender: &str, task_id: &str) -> String {
    let token = payload
        .split([' ', ':', ';', ','])
        .next()
        .unwrap_or_default();
    if token.is_empty() {
        format!(
            "PARTIAL BLOCKED; unparsed researcher status: empty report payload from sender '{sender}' for task '{task_id}'"
        )
    } else {
        format!(
            "PARTIAL BLOCKED; unparsed researcher status '{token}' from sender '{sender}' for task '{task_id}': {payload}"
        )
    }
}

pub fn report_saved_reply(
    messages: &dyn wefton_feature_ports::messages::MessageService,
    task_id: &str,
    agent_id: &str,
    path: &Path,
    reply: &wefton_contracts::turn_text::FinalAnswer,
) -> Result<bool, WeftonError> {
    let filed = matches!(
        report_saved_at_epoch(messages, task_id, agent_id, path, reply, 0)?,
        wefton_feature_ports::FilingOutcome::Filed(true)
    );
    if filed
        && let Ok(JsonValue::Object(task)) = messages.get_task(task_id)
        && let Some(JsonValue::String(project)) = task.get("projectId")
    {
        messages.after_task_report(project, task_id, &format!("agent:{agent_id}"));
    }
    Ok(filed)
}

fn report_saved_at_epoch(
    messages: &dyn wefton_feature_ports::messages::MessageService,
    task_id: &str,
    agent_id: &str,
    path: &Path,
    reply: &wefton_contracts::turn_text::FinalAnswer,
    epoch: u64,
) -> Result<wefton_feature_ports::FilingOutcome<bool>, WeftonError> {
    use wefton_feature_ports::FilingOutcome;
    let reply = reply.text();
    if wefton_messages::task_lifecycle::loopguard::blocker_first(reply) {
        return Ok(FilingOutcome::Filed(false));
    }
    let Some(payload) = wefton_messages::task_lifecycle::final_report_payload(reply, task_id)
    else {
        return Ok(FilingOutcome::Filed(false));
    };
    let remapped = if payload == "BLOCKED"
        || ["BLOCKED ", "BLOCKED:", "BLOCKED;", "BLOCKED,"]
            .iter()
            .any(|head| payload.starts_with(head))
    {
        format!("PARTIAL BLOCKED{}", &payload["BLOCKED".len()..])
    } else {
        payload.to_string()
    };
    let summary = if is_reportable_status(&remapped) {
        remapped
    } else {
        unparsed_status_notice(&remapped, agent_id, task_id)
    };
    let path = path.to_str().ok_or_else(bad_id)?;
    let artifact = JsonValue::Object([("path".into(), JsonValue::String(path.into()))].into());
    messages
        .file_task_report_with_label(
            task_id,
            &format!("agent:{agent_id}"),
            &[artifact],
            &[],
            Some(&summary),
            epoch,
            None,
            None,
            None,
        )
        .map(|o| o.map(|_| true))
}

/// Files a worker's answer-only delivery through the same report road as a
/// researcher reply, carrying `kind: "answer_no_change"` on the artifact so
/// the report guard verifies the seat is clean and still at its base commit.
#[allow(clippy::too_many_arguments)]
pub(super) fn report_answer_no_change_at_epoch(
    messages: &dyn wefton_feature_ports::messages::MessageService,
    task_id: &str,
    agent_id: &str,
    path: &Path,
    reply: &str,
    epoch: u64,
    written_label: Option<&str>,
) -> Result<wefton_feature_ports::FilingOutcome<()>, WeftonError> {
    let path = path.to_str().ok_or_else(bad_id)?;
    let artifact = JsonValue::Object(
        [
            ("path".into(), JsonValue::String(path.into())),
            ("kind".into(), JsonValue::String("answer_no_change".into())),
        ]
        .into(),
    );
    messages
        .file_task_report_with_label(
            task_id,
            &format!("agent:{agent_id}"),
            &[artifact],
            &[],
            Some(reply),
            epoch,
            written_label,
            None,
            None,
        )
        .map(|o| o.map(|_| ()))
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
pub(super) fn stable_reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) if !reason.is_empty() => reason.clone(),
        _ => format!("{:?}", error.code),
    }
}

pub(super) fn append_audit(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    action: &str,
    data: std::collections::BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", turn.agent_id),
        action,
        &JsonValue::String(turn.project_id.clone()),
        &JsonValue::String(turn.turn_id.clone()),
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    coordinator._store.audit().append(&event, &mut |_| {})?;
    Ok(())
}

fn audit_reason(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: Option<&str>,
    reason: &str,
    detail: &str,
) {
    let mut fields = std::collections::BTreeMap::from([
        ("reason".into(), JsonValue::String(reason.into())),
        ("detail".into(), JsonValue::String(detail.into())),
    ]);
    if let Some(task_id) = task_id {
        fields.insert("taskId".into(), JsonValue::String(task_id.into()));
    }
    let _ = append_audit(coordinator, turn, "research.report_failed", fields);
}

fn unregistered_text(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "worker_report_missing" => (
            "No report line was found; ask the worker to send a TASK_REPORT.",
            "找不到報告行；請工作者送出 TASK_REPORT。",
        ),
        "worker_reply_blocker" => (
            "The worker replied with a blocker; no report was registered.",
            "工作者回覆的是阻擋說明，沒有登記報告。",
        ),
        "worker_report_task_mismatch" => (
            "The TASK_REPORT task column names neither this task id nor a row label of this task; no report was registered.",
            "TASK_REPORT 的任務欄既不是這個任務的 id，也不是任務內的列名，沒有登記報告。",
        ),
        "worker_complete_tip_missing" if cfg!(windows) => (
            "Include tip=<commit> on the COMPLETE report; no report was registered.",
            "請在 COMPLETE 報告加上 tip=<提交>，沒有登記報告。",
        ),
        "worker_complete_tip_missing" => (
            "The host could not confirm a new commit on the assigned branch, so no report was registered.",
            "主機無法確認指派的分支上有新提交，因此沒有登記報告。",
        ),
        "worker_report_status_unsupported" => (
            "The TASK_REPORT status is not COMPLETE or PARTIAL; no report was registered.",
            "TASK_REPORT 的狀態不是 COMPLETE 或 PARTIAL，沒有登記報告。",
        ),
        _ => (
            "The report was refused; check the reason and resend it; no report was registered.",
            "報告遭拒；請檢查原因並重送，沒有登記報告。",
        ),
    }
}
fn audit_unregistered(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    reason: &str,
    notified: bool,
) {
    let (en, zh) = unregistered_text(reason);
    let fields = std::collections::BTreeMap::from([
        ("reason".into(), JsonValue::String(reason.into())),
        ("taskId".into(), JsonValue::String(task_id.into())),
        ("leaderNotified".into(), JsonValue::Bool(notified)),
        ("message".into(), JsonValue::String(en.into())),
        ("messageZh".into(), JsonValue::String(zh.into())),
    ]);
    let action = if reason == "worker_report_missing" {
        "worker.report_missing"
    } else {
        "worker.report_unregistered"
    };
    let _ = append_audit(coordinator, turn, action, fields);
}
fn audit_waiting_notice(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    outbox_key: &str,
) -> Result<(), WeftonError> {
    // Notice audit contents must stay identical across retries after a crash
    // even if the next machine failure reason changes (the reason lives on
    // the intent row).
    let fields = std::collections::BTreeMap::from([
        ("taskId".into(), JsonValue::String(task_id.into())),
        ("leaderNotified".into(), JsonValue::Bool(true)),
        ("outboxKey".into(), JsonValue::String(outbox_key.into())),
    ]);
    append_audit(coordinator, turn, "worker.report_unregistered", fields)
}
pub(super) fn after_settlement(
    coordinator: &SessionCoordinator,
    agent: &JsonValue,
    turn: &TurnRequest,
    result: &TurnResult,
) {
    let JsonValue::Object(fields) = agent else {
        return;
    };
    if result.ok && continuation::unanswered(result).is_none() {
        continuation::answered(coordinator, turn);
    }
    if !matches!(
        text(fields, "role"),
        Some("worker" | "engineer" | "researcher")
    ) {
        return;
    }
    // Anything the first run could not finish is written onto the task where
    // the next run and `task show` see it; a refusal reason already there stays.
    if intent::run(coordinator, &turn.project_id, &turn.turn_id, turn)
        && let Ok(Some(reason)) =
            intent::waiting_error(coordinator, &turn.project_id, &turn.turn_id)
    {
        note_run_error(coordinator, turn, result, &reason);
    }
}

/// Writes a first-run error onto its task: the reason where the next run
/// and `task show` see it. Only when no failure is recorded yet: a
/// refusal reason stays, it is never clobbered. Best effort.
fn note_run_error(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    result: &TurnResult,
    reason: &str,
) {
    let clean: String =
        wefton_foundation::redact::scrub_secrets(reason, coordinator._held.as_ref())
            .chars()
            .take(128)
            .collect();
    if clean.is_empty() {
        return;
    }
    let said = wefton_contracts::turn_text::TurnText::from_turn(result)
        .and_then(wefton_contracts::turn_text::TurnText::final_answer);
    let task_id = match note_task(
        coordinator,
        &turn.project_id,
        &turn.message_id,
        said.as_ref(),
    ) {
        Ok(task_id) => task_id,
        Err(error) => {
            wefton_foundation::eprintln_clean!(
                "turn_error_unnoted: {} / 無法讀取任務，無法記錄回合錯誤",
                stable_reason(&error)
            );
            return;
        }
    };
    let Some(task_id) = task_id else {
        return;
    };
    let message = format!(
        "The report of turn {} could not be registered ({}); the runner will try again. Next `{next}`.",
        turn.turn_id,
        clean,
        next = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
            .arg(&task_id)
            .flag("actor", format!("agent:{}", turn.agent_id)),
    );
    let noted = (|| {
        let store = coordinator._store.project_store(&turn.project_id)?;
        store.update("tasks", &task_id, None, &mut |task| {
            match task.fields.get("workerReportFailure") {
                None | Some(JsonValue::Null) => {}
                _ => return Ok(None),
            }
            task.fields.insert(
                "workerReportFailure".into(),
                JsonValue::String(clean.clone()),
            );
            task.fields.insert(
                "workerReportMessage".into(),
                JsonValue::String(message.clone()),
            );
            Ok(None)
        })?;
        Ok::<_, WeftonError>(())
    })();
    if let Err(error) = noted {
        wefton_foundation::eprintln_clean!("turn_error_unnoted: {}", stable_reason(&error));
    }
}

/// Resolve the task for an error notice without treating a failed read as absence.
pub(super) fn note_task(
    coordinator: &SessionCoordinator,
    project: &str,
    message: &str,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
) -> Result<Option<String>, WeftonError> {
    if let Some(reply) = reply
        && let Some(task) = named::named_task(coordinator, project, reply)?
    {
        return Ok(Some(task));
    }
    let store = coordinator._store.project_store(project)?;
    Ok(store
        .get("messages", message)?
        .and_then(|row| text(&row.fields, "task_id").map(str::to_string)))
}

/// One row for every turn whose report the task holds, under the turn's id.
const FILED: &str = "turn-reports";

/// Files a report and, in the same commit, notes that this turn's is filed.
/// The automatic review starts after that command has closed.
fn filing<T>(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    // The store may run a command again: what files the report only borrows.
    file: impl Fn() -> Result<wefton_feature_ports::FilingOutcome<T>, WeftonError>,
) -> Result<wefton_feature_ports::FilingOutcome<T>, WeftonError> {
    use wefton_feature_ports::FilingOutcome;
    let store = coordinator._store.project_store(&turn.project_id)?;
    let outcome =
        wefton_state_ports::store::project_command(store, &turn.project_id, false, || {
            let outcome = file()?;
            if matches!(outcome, FilingOutcome::Filed(_))
                && store.get(FILED, &turn.turn_id)?.is_none()
            {
                store.insert(
                    FILED,
                    &wefton_state_ports::store::InsertRecord {
                        id: turn.turn_id.clone(),
                        fields: Default::default(),
                    },
                )?;
            }
            Ok(outcome)
        })?;
    if matches!(outcome, FilingOutcome::Filed(_)) {
        coordinator._services.after_task_report(
            &turn.project_id,
            task_id,
            &format!("agent:{}", turn.agent_id),
        );
    }
    Ok(outcome)
}

/// Files a researcher's reply as the report of its task.
fn register_research(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    reply: &wefton_contracts::turn_text::FinalAnswer,
    epoch: u64,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::FilingOutcome;
    let path = save_research_report(
        coordinator._store.filesystem(),
        &coordinator._data_dir,
        "researcher",
        &turn.project_id,
        task_id,
        reply.text(),
    )?
    .ok_or_else(bad_id)?;
    let outcome = filing(coordinator, turn, task_id, || {
        report_saved_at_epoch(
            coordinator._services.as_ref(),
            task_id,
            &turn.agent_id,
            &path,
            reply,
            epoch,
        )
        .map(|o| o.map(|_| ()))
    })?;
    if let FilingOutcome::Refused { reason } = outcome {
        audit_reason(coordinator, turn, Some(task_id), &reason, &reason);
    }
    Ok(())
}

fn report_epoch(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
) -> Result<Option<u64>, WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let message = store
        .get("messages", &turn.message_id)?
        .ok_or_else(bad_id)?;
    // A report for a task the message does not name answers for the
    // assignment its writer holds now (checked before it was taken up).
    if text(&message.fields, "task_id") != Some(task_id) {
        let task = store.get("tasks", task_id)?.ok_or_else(bad_id)?;
        return wefton_messages::task_lifecycle::owner_epoch(task.fields.get("ownerEpoch"))
            .map(Some);
    }
    if matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if text(body, "kind") == Some("worker_completion"))
    {
        let original = text(&message.fields, "correlation_id").ok_or_else(bad_id)?;
        let source = store.get("messages", original)?.ok_or_else(bad_id)?;
        if (source.fields.contains_key("task_id")
            && source.fields.get("task_id") != message.fields.get("task_id"))
            || source.fields.get("project_id") != message.fields.get("project_id")
            || text(&source.fields, "to") != Some(turn.agent_id.as_str())
        {
            return Err(bad_id());
        }
        // The request carries the generation it was made for; an older one
        // only on the message it answers.
        return assignment_epoch(if message.fields.contains_key("ownerEpoch") {
            &message
        } else {
            &source
        });
    }
    assignment_epoch(&message)
}

/// The assignment generation a turn answers for. A rework request states it in
/// its body, every other task message in its own field. `None`: it states none.
fn assignment_epoch(
    message: &wefton_state_ports::store::StoredRecord,
) -> Result<Option<u64>, WeftonError> {
    let carried = match message.fields.get("body") {
        Some(JsonValue::Object(body)) if text(body, "kind") == Some("rework_request") => {
            body.get("ownerEpoch")
        }
        _ => message.fields.get("ownerEpoch"),
    };
    carried
        .map(|carried| wefton_messages::task_lifecycle::owner_epoch(Some(carried)))
        .transpose()
}

/// Registers a COMPLETE worker reply through the same service call as a partial one
/// (and `task report`): the task lifecycle report path, then auto-review.
#[allow(clippy::too_many_arguments)]
fn record_worker_complete(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    reply: &str,
    tip: &str,
    epoch: u64,
    scope: ReportScope,
    written_label: Option<&str>,
    commit: wefton_feature_ports::messages::WorkerReportCommit<'_>,
) -> Result<wefton_feature_ports::FilingOutcome<()>, WeftonError> {
    let summary = wefton_foundation::redact::scrub_secrets(reply, coordinator._held.as_ref());
    // Masking can consume the directive. Keep the admitted claim in that case.
    // The reply is already normalized to the bound task id, so the check
    // reads the exact-id form.
    let fallback = format!("TASK_REPORT {task_id}: COMPLETE tip={tip}");
    let summary = if wefton_messages::task_lifecycle::complete_report_tip(&summary, task_id, scope)
        .as_deref()
        == Some(tip)
    {
        summary
    } else {
        fallback
    };
    // The label as written travels as a typed value to the audit; the
    // stored summary stays the normalized reply, nothing is appended.
    coordinator
        ._services
        .file_task_report_with_label(
            task_id,
            &format!("agent:{}", turn.agent_id),
            &[],
            &[],
            Some(&summary),
            epoch,
            written_label,
            Some(commit),
            Some(wefton_feature_ports::launch_judge::ReportRun::FinishedTurn(
                &turn.turn_id,
            )),
        )
        .map(|o| o.map(|_| ()))
}

/// Best-effort loop-guard follow-up after a registered partial report. Reads
/// the fresh task row, and when the loop guard says the runner should start
/// the next turn itself, persists the follow-up message the poll loop (same
/// vendor session) or the runner sweep (fresh round) will pick back up.
/// Never fails the turn: a failed write is covered by the runner sweep.
fn enqueue_followup(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
) -> Result<(), WeftonError> {
    use wefton_messages::task_lifecycle::loopguard;
    let store = coordinator._store.project_store(&turn.project_id)?;
    let row = store.get("tasks", task_id)?.ok_or_else(bad_id)?;
    let guard = loopguard::read(&row.fields);
    let blocked = matches!(row.fields.get("blocked"), Some(JsonValue::Bool(true)));
    let state = match row.fields.get("state") {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => "",
    };
    let terminal = matches!(
        state,
        "REPORTED" | "VERIFIED" | "DONE" | "FAILED" | "CANCELLED"
    );
    if loopguard::next_action(&guard, terminal, blocked) != loopguard::NextAction::Continue {
        return Ok(());
    }
    let revision = match row.fields.get("reportRevision") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(revision))) => {
            *revision
        }
        _ => return Ok(()),
    };
    if guard.continued_from_revision == Some(revision) {
        return Ok(());
    }
    let from = store
        .get("messages", &turn.message_id)?
        .and_then(|row| text(&row.fields, "from").map(str::to_string))
        .filter(|from| !from.is_empty() && from != &turn.agent_id);
    let Some(from) = from else {
        return Ok(());
    };
    let queued_at = wefton_messages::msg_send::message_time::format_time(coordinator._clock.now())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into());
    let _inserted = loopguard::insert_followup(
        store,
        &loopguard::Followup {
            project: &turn.project_id,
            task_id,
            from: &from,
            to: &turn.agent_id,
            revision,
            open_conditions: &guard.open_conditions,
            attempt: guard.followup_attempts.saturating_add(1),
            queued_at: &queued_at,
        },
    )?;
    // A fresh follow-up is runner-visible work the sweep must pick up;
    // the store reports the commit once behind the store port.
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn record_worker_partial(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    reply: &str,
    status: &'static str,
    epoch: u64,
    scope: ReportScope,
    written_label: Option<&str>,
) -> Result<wefton_feature_ports::FilingOutcome<()>, WeftonError> {
    let summary = wefton_foundation::redact::scrub_secrets(reply, coordinator._held.as_ref());
    // Masking can consume the directive. Preserve the admitted report status in that case.
    let summary = if partial_report_reply_status(&summary, task_id, scope) == Some(status) {
        summary
    } else {
        status.to_string()
    };
    // Quoted before it is stored: a directive of ours smuggled into the
    // partial summary is never acted on on its way to the leader. The
    // reply's own status lines stay readable: filing below re-parses them.
    // The label as written travels as a typed value to the audit; the
    // stored summary stays the normalized reply, nothing is appended.
    let quoted = wefton_contracts::directive_lines::quote_embedded_directives(&summary);
    let summary = quoted
        .lines()
        .zip(summary.lines())
        .map(|(quoted_line, original_line)| {
            if !original_line.trim_start().starts_with('>')
                && partial_report_reply_status(original_line, task_id, scope) == Some(status)
            {
                original_line
            } else {
                quoted_line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    coordinator
        ._services
        .file_task_report_with_label(
            task_id,
            &format!("agent:{}", turn.agent_id),
            &[],
            &[],
            Some(&summary),
            epoch,
            written_label,
            None,
            None,
        )
        .map(|o| o.map(|_| ()))
}

impl SessionCoordinator {
    /// One runner round's look at the results still waiting to be written.
    pub(crate) fn retry_pending_reports(&self, project_id: &str) -> Result<(), WeftonError> {
        continuation::tell_owed(self, project_id)?;
        intent::sweep(self, project_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn with_notice_host(check: impl FnOnce(&SessionCoordinator)) {
        use wefton_state_ports::store::InsertRecord;
        let mut graph = wefton_feature_ports::compose::service_graph(1).unwrap();
        let host = super::super::host_turn_tests::admitted_host_full(
            &mut graph,
            "worker",
            None,
            None,
            false,
            "runtime.r",
            None,
        );
        host.coordinator
            ._store
            .project_store("p1")
            .unwrap()
            .insert(
                wefton_state_ports::leader_inbox::LEADER_RECORD,
                &InsertRecord {
                    id: "p1".into(),
                    fields: [("leaderId".into(), JsonValue::String("leader".into()))].into(),
                },
            )
            .unwrap();
        host.coordinator
            ._store
            .project_store("p1")
            .unwrap()
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task-1".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                        ("assignee".into(), JsonValue::String("a1".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        check(&host.coordinator);
    }

    pub(super) fn assert_first_notice(host: &SessionCoordinator, key: &str) {
        let rows = host
            ._store
            .project_store("p1")
            .unwrap()
            .list("messages", &|row| {
                row.fields.get("idempotency_key") == Some(&JsonValue::String(key.into()))
            })
            .unwrap();
        assert_eq!(rows.len(), 1, "{key}");
        let JsonValue::Object(body) = &rows[0].fields["body"] else {
            panic!("missing body")
        };
        assert!(
            matches!(&body["text"], JsonValue::String(words) if words.contains("original")),
            "{body:?}"
        );
    }

    #[test]
    fn route_notice_replay_after_a_racing_send_keeps_the_first_words() {
        with_notice_host(|writer| {
            // The read side still sees the snapshot from before the first send.
            with_notice_host(|snapshot| {
                for words in ["original", "changed"] {
                    assert!(
                        crate::route_notices::send_once(
                            snapshot._store.as_ref(),
                            writer._services.as_ref(),
                            "p1",
                            "a1",
                            "route:limit".into(),
                            [("text".into(), JsonValue::String(words.into()))].into(),
                        )
                        .unwrap()
                    );
                }
                assert_first_notice(writer, "route:limit");
            });
        });
    }
}
