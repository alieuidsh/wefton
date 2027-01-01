use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::{ContextPolicy, MessageType};
use wefton_feature_ports::required_checks::{
    self, RETURN, acceptance, current_evidence, evidence_row, hold, number, return_for_report,
    revision, string,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::project_lock::ProjectLock;
use wefton_state_ports::store::{
    AuditedChange, StatePorts, StorePort, StoredRecord, default_lock_options,
};

fn text(value: impl Into<String>) -> JsonValue {
    JsonValue::String(value.into())
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn get_task(store: &dyn StorePort, id: &str) -> Result<StoredRecord, WeftonError> {
    store.get("tasks", id)?.ok_or_else(|| WeftonError {
        code: ErrorCode::NotFound,
        message: "Task not found".into(),
        details: Default::default(),
    })
}

fn policy(base: &dyn StatePorts, project: &str) -> Result<JsonValue, WeftonError> {
    Ok(base
        .store()
        .get("projects", project)?
        .and_then(|mut row| row.fields.remove("policy"))
        .unwrap_or(JsonValue::Null))
}

fn processing_lock(task: &str) -> PathBuf {
    PathBuf::from("locks").join(format!(
        "required-checks-{}.lock",
        wefton_foundation::sha256_hex(task.as_bytes())
    ))
}

/// The required checks a reviewer's repair commit still owes: run like after a
/// report, so a red one sends the work back. True when a run was owed.
pub(crate) fn recheck_repair(
    root: &Path,
    base: Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
) -> Result<bool, WeftonError> {
    let flag = wefton_review::review_assign::REPAIR_RECHECK;
    let store = base.project_store(project)?;
    let task = get_task(store, task_id)?;
    let Some(owed) = task.fields.get(flag) else {
        return Ok(false);
    };
    process(
        root,
        base.clone(),
        project,
        task_id,
        Some(revision(&task.fields)),
        false,
    )?;
    store.update("tasks", task_id, None, &mut |row| {
        if row.fields.get(flag) != Some(owed) {
            return Ok(None);
        }
        row.fields.remove(flag);
        Ok(Some(row.clone()))
    })?;
    Ok(true)
}

/// Run checks for a completed report or finish routing its already-recorded result.
pub(crate) fn process(
    root: &Path,
    base: Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
    expected_revision: Option<u64>,
    include_optional: bool,
) -> Result<Option<required_checks::Hold>, WeftonError> {
    let store = base.project_store(project)?;
    let policy = policy(base.as_ref(), project)?;
    let task = get_task(store, task_id)?;
    let required = !required_checks::names(&policy, &task.fields).is_empty();
    if !required
        && (!include_optional || !wefton_review::verify_checks::has_runner_checks(&policy, &task))
    {
        return Ok(None);
    }
    let _processing =
        store.acquire_file_lock(&processing_lock(task_id), &default_lock_options())?;
    let mut task = get_task(store, task_id)?;
    let report_revision = revision(&task.fields);
    if expected_revision.is_some_and(|expected| expected != report_revision) {
        return Ok(None);
    }
    // An old recovery error can bring even a finished optional check back
    // here. Recheck the revision's evidence after taking the processing lock.
    if !required_checks::waived(&task.fields)
        && string(&task.fields, "state") == Some("REPORTED")
        // Recovery may still owe clearing checkRecoveryError after the result
        // was saved. Recheck the revision under the same guard for optional work.
        && current_evidence(&task.fields).is_none()
    {
        let scoped = crate::close_sequence::project_state(base.clone(), project.to_owned());
        if let Err(error) =
            super::n01_checks::after_report(root, &task, report_revision, scoped.clone())
        {
            let latest = get_task(store, task_id)?;
            if revision(&latest.fields) != report_revision
                || latest.fields.get("tip") != task.fields.get("tip")
                || string(&latest.fields, "state") != Some("REPORTED")
            {
                return Ok(None);
            }
            if current_evidence(&latest.fields).is_none() {
                wefton_review::verify_checks::record_unavailable(
                    scoped.as_ref(),
                    &latest,
                    &policy,
                    &error.message,
                )?;
            }
            // Recorded first, so that a check which cannot run is not retried
            // for ever by the runner.
            if !required {
                return Err(error);
            }
        }
        task = get_task(store, task_id)?;
    }
    if required && revision(&task.fields) == report_revision {
        // Report an unavailable acceptance even when another check failed.
        // Do this before staging a return so a crash cannot lose the notice.
        if acceptance::outstanding(&task.fields)
            && hold(&policy, &task.fields, project).is_some_and(|h| {
                !h.pending && (!h.unavailable.is_empty() || !h.unfinished.is_empty())
            })
        {
            tell_leader_unavailable(&base, project, &policy, &task)?;
        }
        finish_return(base.clone(), project, &policy, &task)?;
        let task = get_task(store, task_id)?;
        if !acceptance::outstanding(&task.fields)
            && required_checks::unavailable_only(&policy, &task.fields, project)
        {
            tell_leader_unavailable(&base, project, &policy, &task)?;
        }
        return Ok(hold(&policy, &task.fields, project));
    }
    Ok(None)
}

fn stage_return(
    store: &dyn StorePort,
    project: &str,
    policy: &JsonValue,
    task_id: &str,
    expected: u64,
) -> Result<StoredRecord, WeftonError> {
    let _lock = ProjectLock::acquire(store, project)?;
    let mut task = get_task(store, task_id)?;
    if revision(&task.fields) != expected
        || return_for_report(&task.fields).is_some()
        || string(&task.fields, "state") != Some("REPORTED")
        || task.fields.get("reworkLimitReached") == Some(&JsonValue::Bool(true))
        || hold(policy, &task.fields, project).is_none_or(|hold| hold.failed.is_empty())
    {
        return Ok(task);
    }
    let limit = wefton_mods::task_review(policy, task.fields.get("mod")).max_rework_rounds;
    // One way to count the rounds: the round now being decided, from the
    // stored task and loop. What failed is the first failing check at this
    // report revision, so a passed loop reopens here exactly as it does in
    // the verifier. Shown is the number in the cycle; the task still climbs
    // globally.
    let failed_name = hold(policy, &task.fields, project)
        .and_then(|held| held.failed.into_iter().next())
        .unwrap_or_default();
    let run_id = evidence_row(&task.fields, &failed_name)
        .and_then(|row| string(row, "runId"))
        .filter(|run| !run.is_empty());
    let round = wefton_review::review::rework_round::ReworkRound::for_fail(
        store,
        task_id,
        wefton_review::review::rework_round::Failure::Check {
            report_revision: expected,
            check_name: &failed_name,
            run_id,
        },
        limit,
    )?;
    let limited = round.is_limited();
    let global = round.global();
    let cycle = round.cycle();
    let worker = string(&task.fields, "assignee").unwrap_or_default();
    let previous = store
        .list("messages", &|row| {
            string(&row.fields, "project_id") == Some(project)
                && string(&row.fields, "task_id") == Some(task_id)
                && string(&row.fields, "to") == Some(worker)
        })?
        .into_iter()
        .max_by_key(|row| number(&row.fields, "seq").unwrap_or(0));
    let stall_result = string(&task.fields, "stallReportResult").map(str::to_owned);
    let mut pending = BTreeMap::from([
        ("reportRevision".into(), unsigned(expected)),
        ("assignee".into(), text(worker)),
        (
            "ownerEpoch".into(),
            unsigned(number(&task.fields, "ownerEpoch").unwrap_or(0)),
        ),
        ("round".into(), unsigned(u64::from(cycle))),
        ("limit".into(), unsigned(u64::from(limit))),
        ("limited".into(), JsonValue::Bool(limited)),
        ("sent".into(), JsonValue::Bool(false)),
    ]);
    if let Some(previous) = previous {
        pending.insert("triggerMessageId".into(), text(previous.id));
        if let Some(thread) = previous.fields.get("thread_id") {
            pending.insert("threadId".into(), thread.clone());
        }
        if let Some(from) = previous.fields.get("from") {
            pending.insert("previousSender".into(), from.clone());
        }
    }
    task.fields
        .insert(RETURN.into(), JsonValue::Object(pending));
    if limited {
        task.fields
            .insert("reworkLimitReached".into(), JsonValue::Bool(true));
    } else {
        task.fields.insert("state".into(), text("IN_PROGRESS"));
        task.fields
            .insert("reworkRound".into(), unsigned(u64::from(global)));
    }
    let loop_update = wefton_review::review::loop_sync::stage_check_return(store, task_id, &round)?;
    let mut changes = vec![
        AuditedChange::Replace {
            collection: "tasks".into(),
            record: task,
        },
        loop_update,
    ];
    if !limited && let Some(id) = stall_result.as_deref() {
        use wefton_contracts::stall_zero::ResultDisposition;
        use wefton_state_ports::stall_zero_results::{ResultSettlement, stage_disposition};
        changes.extend(stage_disposition(
            store,
            ResultSettlement {
                project,
                task: task_id,
                revision: expected,
                id,
                actor: "system:wefton",
                at: SystemTime::now(),
                disposition: ResultDisposition::Reworked,
            },
        )?);
    }
    store.commit_batch(&changes)?;
    get_task(store, task_id)
}

fn findings(task: &StoredRecord, names: &[String]) -> String {
    let mut lines = Vec::new();
    for name in names {
        lines.push(format!("Required check {name} failed."));
        if let Some(row) = evidence_row(&task.fields, name) {
            if let Some(command) = acceptance::display(&task.fields, name)
                && let Some(code) = required_checks::row_facts(row).exit_code
            {
                lines.push(format!("{command} (exit {code})"));
            }
            for key in ["stdoutTail", "stderrTail"] {
                if let Some(tail) = string(row, key) {
                    lines.push(
                        wefton_review::review::feedback::neutralize_embedded_directives(
                            tail.trim(),
                        ),
                    );
                }
            }
            // The hidden-file note is made when shown; an old row without the fact gives none.
            if let Some(note) = row
                .get(wefton_contracts::review_wait::HIDDEN_FACT_KEY)
                .and_then(wefton_contracts::review_wait::HiddenFact::from_json)
                .map(|fact| wefton_contracts::review_wait::hidden_notice(&fact, true))
            {
                lines.push(note);
            }
        }
    }
    lines.join("\n")
}

fn finish_return(
    base: Arc<dyn StatePorts>,
    project: &str,
    policy: &JsonValue,
    task: &StoredRecord,
) -> Result<(), WeftonError> {
    let Some(hold) = hold(policy, &task.fields, project).filter(|hold| !hold.failed.is_empty())
    else {
        return Ok(());
    };
    let store = base.project_store(project)?;
    let expected = revision(&task.fields);
    let task = stage_return(store, project, policy, &task.id, expected)?;
    let Some(pending) = return_for_report(&task.fields)
        .filter(|pending| pending.get("sent") != Some(&JsonValue::Bool(true)))
    else {
        return Ok(());
    };
    if revision(&task.fields) != expected
        || required_checks::waived(&task.fields)
        || !matches!(
            string(&task.fields, "state"),
            Some("IN_PROGRESS" | "REPORTED")
        )
    {
        return Ok(());
    }
    let Some(worker) = string(&task.fields, "assignee") else {
        return Ok(());
    };
    let key = format!("required-check-return:{}:{expected}", task.id);
    if store.get("messages", &key)?.is_none() {
        send_return(&base, project, &task, pending, worker, &key, &hold.failed)?;
    }
    let sent = store.get("messages", &key)?.is_some();
    let limited = return_for_report(&task.fields)
        .is_some_and(|pending| pending.get("limited") == Some(&JsonValue::Bool(true)));
    if !sent && limited {
        return Ok(());
    }
    let _lock = ProjectLock::acquire(store, project)?;
    store.update("tasks", &task.id, None, &mut |current| {
        if revision(&current.fields) != expected
            || !required_checks::return_pending(&current.fields)
        {
            return Ok(None);
        }
        if let Some(JsonValue::Object(pending)) = current.fields.get_mut(RETURN) {
            if sent {
                pending.insert("sent".into(), JsonValue::Bool(true));
                pending.remove(required_checks::UNDELIVERABLE);
            } else {
                pending.insert(required_checks::UNDELIVERABLE.into(), JsonValue::Bool(true));
            }
        }
        Ok(Some(current.clone()))
    })?;
    Ok(())
}

fn send_return(
    base: &Arc<dyn StatePorts>,
    project: &str,
    task: &StoredRecord,
    pending: &BTreeMap<String, JsonValue>,
    worker: &str,
    key: &str,
    failed: &[String],
) -> Result<(), WeftonError> {
    let store = base.project_store(project)?;
    let expected = revision(&task.fields);
    let limited = pending.get("limited") == Some(&JsonValue::Bool(true));
    let leader = current_leader(base, project)?;
    // A blocker is a notice, even when the worker holds the leadership
    // lease. Only a rework request needs a different sender.
    let available = |id: &&str| -> bool {
        store.get("agents", id).is_ok_and(|row| {
            row.is_some_and(|row| {
                string(&row.fields, "projectId") == Some(project)
                    && matches!(string(&row.fields, "status"), Some("IDLE" | "BUSY"))
            })
        })
    };
    let (from, to) = if limited {
        let Some(leader) = leader.as_deref().filter(available) else {
            return Ok(());
        };
        (worker, leader)
    } else {
        let available_peer = |id: &&str| *id != worker && available(id);
        let Some(sender) = string(pending, "previousSender")
            .or_else(|| string(&task.fields, "dispatchedBy"))
            .filter(available_peer)
            .or_else(|| leader.as_deref().filter(available_peer))
        else {
            return Ok(());
        };
        (sender, worker)
    };
    let round = number(pending, "round").unwrap_or(0);
    let limit = number(pending, "limit").unwrap_or(0);
    let details = findings(task, failed);
    let (kind, message_type, message) = if limited {
        (
            "rework_limit",
            MessageType::Blocker,
            format!(
                "Task {} reached the rework limit of {limit}.\n{details}",
                task.id
            ),
        )
    } else {
        (
            "rework_request",
            MessageType::Question,
            format!(
                "Task {} needs rework, round {round} of {limit}. Fix the required checks and report again.\n{details}",
                task.id
            ),
        )
    };
    let body = [
        (RETURN.into(), JsonValue::Bool(true)),
        ("text".into(), stored_body_text(&message)),
        ("kind".into(), text(kind)),
        ("taskId".into(), text(&task.id)),
        ("reportRevision".into(), unsigned(expected)),
        ("round".into(), unsigned(round)),
        ("maxRounds".into(), unsigned(limit)),
    ]
    .into();
    send(
        base.clone(),
        &EnvelopeInput {
            project_id: project.into(),
            from: from.into(),
            to: to.into(),
            message_type,
            body,
            idempotency_key: key.into(),
            task_id: Some(task.id.clone()),
            thread_id: (!limited)
                .then(|| string(pending, "threadId").map(str::to_owned))
                .flatten(),
            correlation_id: string(pending, "triggerMessageId").map(str::to_owned),
            priority: None,
            response_required: Some(!limited),
            message_id: Some(key.into()),
            context_policy: (!limited).then_some(ContextPolicy::Continue),
        },
        number(pending, "ownerEpoch").unwrap_or(0),
    )
}

fn stored_body_text(message: &str) -> JsonValue {
    text(message)
}

fn send(
    base: Arc<dyn StatePorts>,
    envelope: &EnvelopeInput,
    owner_epoch: u64,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::compose::{service_graph, service_handles};
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        base.clone(),
        clock.clone(),
    ));
    let review = Arc::new(service_handles(&service_graph(1)?));
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        base.clone(),
        agents.clone(),
        review,
        clock.clone(),
    );
    let sender = wefton_messages::msg_send::message_sender(base, agents, tasks, clock);
    wefton_messages::msg_send::send_required_check_notice(
        sender,
        envelope,
        owner_epoch,
        super::constructors::dispatch_work_enabled(),
    )
}

/// The leader's blocker for checks that could not run: what each check
/// said, in its own words (a failing sandbox names its own sentence,
/// already retried once), and what to do about it, in both languages.
fn unavailable_notice(project: &str, id: &str, leader: &str, unavailable: &[String]) -> String {
    let names = unavailable.join(", ");
    let details = unavailable
        .iter()
        .map(|entry| entry.chars().take(300).collect::<String>())
        .collect::<Vec<_>>()
        .join("; ");
    let set =
        wefton_foundation::next_command::PrintedCommand::wefton(&["project", "checks", "set"])
            .flag("project", project)
            .flag_raw("file", "<path>");
    let set_zh =
        wefton_foundation::next_command::PrintedCommand::wefton(&["project", "checks", "set"])
            .flag("project", project)
            .flag_raw("file", "<路徑>");
    let waive = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "waive-checks"])
        .arg(id)
        .flag("actor", format!("agent:{leader}"))
        .flag_raw("reason", "<text>");
    let waive_zh =
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "waive-checks"])
            .arg(id)
            .flag("actor", format!("agent:{leader}"))
            .flag_raw("reason", "<理由>");
    format!(
        "Task {id}: required checks could not run ({names}). What happened: {details}. Fix the sandbox setup or the check and have the worker report again, change the check with `{set}`, or waive it for this task: {waive} / 任務 {id}：必要檢查無法執行（{names}）。原因：{details}。請修復沙盒設定或檢查後讓工作者重新回報，或以 `{set_zh}` 變更檢查，或為此任務豁免：{waive_zh}"
    )
}

/// Checks a limit stopped did run: name each limit and what raises it.
fn unfinished_notice(id: &str, leader: &str, unfinished: &[String]) -> String {
    let details = unfinished.join("; ");
    let actor = format!("agent:{leader}");
    let waive = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "waive-checks"])
        .arg(id)
        .flag("actor", &actor)
        .flag_raw("reason", "<text>");
    let waive_zh =
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "waive-checks"])
            .arg(id)
            .flag("actor", &actor)
            .flag_raw("reason", "<理由>");
    format!(
        "Task {id}: required checks could not finish. {details}. Raise the limit and have the worker report again, or waive it for this task: {waive} / 任務 {id}：必要檢查無法完成。{details}。請調高上限後讓工作者重新回報，或為此任務豁免：{waive_zh}"
    )
}

fn unavailable_key(task: &StoredRecord) -> String {
    format!(
        "required-check-unavailable:{}:{}",
        task.id,
        revision(&task.fields)
    )
}

/// One blocker per held report: what could not run, and both ways on.
fn tell_leader_unavailable(
    base: &Arc<dyn StatePorts>,
    project: &str,
    policy: &JsonValue,
    task: &StoredRecord,
) -> Result<(), WeftonError> {
    let store = base.project_store(project)?;
    let key = unavailable_key(task);
    let Some(hold) = hold(policy, &task.fields, project) else {
        return Ok(());
    };
    let worker = string(&task.fields, "assignee").unwrap_or_default();
    let Some(leader) = current_leader(base, project)? else {
        return Ok(());
    };
    if store.get("messages", &key)?.is_some() {
        return Ok(());
    }
    let id = &task.id;
    let message = if acceptance::outstanding(&task.fields) {
        let details = hold
            .unavailable
            .iter()
            .chain(&hold.unfinished)
            .map(|entry| {
                let name = entry
                    .split_once(": ")
                    .map_or(entry.as_str(), |(name, _)| name);
                match acceptance::display(&task.fields, name) {
                    Some(command) => format!("{command} ({entry})"),
                    None => entry.clone(),
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "Task {id}: checks could not run. Fix the sandbox or limits and request another report, or create a new brief with an offline test that needs no keys. / 任務 {id}：無法執行檢查。請修正沙盒或限制後重新回報，或建立不需連線或金鑰的新簡報。\n{details}"
        )
    } else if hold.unavailable.is_empty() {
        unfinished_notice(id, &leader, &hold.unfinished)
    } else {
        let all = [hold.unavailable.as_slice(), hold.unfinished.as_slice()].concat();
        unavailable_notice(project, id, &leader, &all)
    };
    send(
        base.clone(),
        &EnvelopeInput {
            project_id: project.into(),
            from: worker.into(),
            to: leader,
            message_type: MessageType::Blocker,
            body: [
                ("kind".into(), text("required_check_unavailable")),
                ("text".into(), text(message)),
                ("taskId".into(), text(id)),
            ]
            .into(),
            idempotency_key: key.clone(),
            task_id: Some(id.clone()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(false),
            context_policy: None,
            message_id: Some(key),
        },
        number(&task.fields, "ownerEpoch").unwrap_or(0),
    )
}

/// What went wrong for one task, kept on the task and audited once per cause.
fn record_recovery_error(
    base: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
    error: Option<&WeftonError>,
) -> Result<(), WeftonError> {
    let store = base.project_store(project)?;
    let message = error.map(|error| {
        let held = wefton_foundation::redact::held_value_registry();
        wefton_foundation::redact::scrub_secrets(&error.message, &held)
    });
    if string(&get_task(store, task_id)?.fields, RECOVERY_ERROR) == message.as_deref() {
        return Ok(());
    }
    let _lock = ProjectLock::acquire(store, project)?;
    store.update("tasks", task_id, None, &mut |current| {
        match &message {
            Some(message) => current
                .fields
                .insert(RECOVERY_ERROR.into(), text(message.clone())),
            None => current.fields.remove(RECOVERY_ERROR),
        };
        Ok(Some(current.clone()))
    })?;
    if let Some(message) = message {
        let held = wefton_foundation::redact::held_value_registry();
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "system:wefton",
            "task.check_recovery_failed",
            &text(project),
            &text(task_id),
            &JsonValue::Object([("reason".into(), text(message))].into()),
            &held,
        )?;
        base.audit().append(&event, &mut |_| {})?;
    }
    Ok(())
}

const RECOVERY_ERROR: &str = "checkRecoveryError";

fn current_leader(
    base: &Arc<dyn StatePorts>,
    project: &str,
) -> Result<Option<String>, WeftonError> {
    use wefton_agents::{leadership, lease_store};
    let leases = lease_store::lease_store(
        base.clone(),
        Duration::from_millis(lease_store::default_lease_ttl_ms()),
    )?;
    let leadership = leadership::leadership(base.clone(), leases);
    Ok(
        leadership::current_leader_of(&leadership, project, true, false, SystemTime::now())?
            .map(|leader| leader.leader_id),
    )
}

fn needs_recovery(policy: &JsonValue, task: &StoredRecord, project: &str) -> bool {
    let state = string(&task.fields, "state");
    if matches!(state, Some("REPORTED" | "IN_PROGRESS"))
        && required_checks::return_pending(&task.fields)
    {
        return true;
    }
    if state != Some("REPORTED") {
        return false;
    }
    if required_checks::names(policy, &task.fields).is_empty() {
        return current_evidence(&task.fields).is_none()
            && wefton_review::verify_checks::has_runner_checks(policy, task);
    }
    match hold(policy, &task.fields, project) {
        Some(hold) => {
            return_for_report(&task.fields).is_none()
                && (hold.pending
                    || (acceptance::outstanding(&task.fields)
                        && (!hold.unavailable.is_empty() || !hold.unfinished.is_empty()))
                    || (!hold.failed.is_empty()
                        && task.fields.get("reworkLimitReached") != Some(&JsonValue::Bool(true))))
        }
        None => {
            task.fields.contains_key("reviewPlan")
                && wefton_feature_ports::messages::report_delivery(
                    &task.fields,
                    revision(&task.fields),
                )
                .is_none()
                && (string(&task.fields, "reviewRequestMessageId").is_none()
                    || required_checks::waived(&task.fields))
        }
    }
}

pub(crate) fn recover_project(
    root: &Path,
    base: &Arc<dyn StatePorts>,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project: &str,
) -> Result<(), WeftonError> {
    let policy = policy(base.as_ref(), project)?;
    let store = base.project_store(project)?;
    for task in store.list("tasks", &|row| {
        needs_recovery(&policy, row, project) || row.fields.contains_key(RECOVERY_ERROR)
    })? {
        match recover_task(root, base, handles, project, &policy, &task) {
            Ok(()) => record_recovery_error(base, project, &task.id, None)?,
            Err(error)
                if matches!(
                    string(&error.details, "reason"),
                    Some("lock_timeout" | "task_owner_fenced")
                ) => {}
            // One task's failure is shown on that task and never stops the others.
            Err(error) => record_recovery_error(base, project, &task.id, Some(&error))?,
        }
    }
    Ok(())
}

fn recover_task(
    root: &Path,
    base: &Arc<dyn StatePorts>,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project: &str,
    policy: &JsonValue,
    task: &StoredRecord,
) -> Result<(), WeftonError> {
    let store = base.project_store(project)?;
    if acceptance::outstanding(&task.fields)
        && required_checks::unavailable_only(policy, &task.fields, project)
        && store.get("messages", &unavailable_key(task))?.is_some()
    {
        return Ok(());
    }
    process(
        root,
        base.clone(),
        project,
        &task.id,
        Some(revision(&task.fields)),
        required_checks::names(policy, &task.fields).is_empty(),
    )?;
    let current = get_task(store, &task.id)?;
    // A review that could not start is tried again when its pause is over.
    let paused =
        wefton_contracts::review_wait::start_failure(&current.fields).is_some_and(|(_, next)| {
            next > wefton_state_ports::stall_zero_results::epoch_ms(SystemTime::now())
        });
    if !paused
        && string(&current.fields, "state") == Some("REPORTED")
        && hold(policy, &current.fields, project).is_none()
        && !required_checks::names(policy, &current.fields).is_empty()
        && let Some(worker) = string(&current.fields, "assignee")
    {
        use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
            after_report, after_verdict,
        };
        let reviewer = wefton_feature_ports::review_freshness::selected_pass(&current.fields)
            .and_then(|pass| string(pass, "reviewerAgentId"));
        if let Some(reviewer) = reviewer {
            after_verdict(handles, &task.id, &format!("agent:{reviewer}"), reviewer)?;
        } else {
            after_report(handles, project, &task.id, &format!("agent:{worker}"))?;
        }
    }
    Ok(())
}

pub(crate) fn waive(
    base: Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
    actor: &str,
    reason: &str,
) -> Result<StoredRecord, WeftonError> {
    use wefton_feature_ports::required_checks::WAIVER;
    use wefton_state_ports::{audit::sanitize_audit_event, store::AuditObligation};

    let refusal = |code, message: &str, reason: &str| WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), text(reason))].into(),
    };
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 2000 {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "A waiver reason of 1–2000 characters is required / 豁免原因須為 1–2000 個字元",
            "required_check_waiver_reason",
        ));
    }
    let store = base.project_store(project)?;
    let _processing =
        store.acquire_file_lock(&processing_lock(task_id), &default_lock_options())?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        let _project = ProjectLock::acquire(store, project)?;
        let leader = current_leader(&base, project)?;
        let signer = actor.strip_prefix("agent:");
        let eligible = match signer.filter(|id| Some(*id) == leader.as_deref()) {
            Some(id) => store.get("agents", id)?.is_some_and(|row| {
                row.fields.get("revoked") != Some(&JsonValue::Bool(true))
                    && matches!(string(&row.fields, "status"), Some("IDLE" | "BUSY"))
            }),
            None => false,
        };
        if !eligible {
            let take_lead = signer.map_or_else(
                || "Only the current project leader may waive required checks".to_owned(),
                |id| {
                    format!(
                        "Only the current project leader may waive required checks (take the lead: {acquire})",
                        acquire = wefton_foundation::next_command::PrintedCommand::wefton(&[
                            "leader",
                            "acquire",
                        ])
                        .flag("agent", id)
                        .flag("project", project)
                        .flag("actor", actor),
                    )
                },
            );
            let take_lead_zh = signer.map_or_else(
                || "只有目前的專案領導者可以豁免必要檢查".to_owned(),
                |id| {
                    format!(
                        "只有目前的專案領導者可以豁免必要檢查（取得領導權：{acquire}）",
                        acquire = wefton_foundation::next_command::PrintedCommand::wefton(&[
                            "leader", "acquire",
                        ])
                        .flag("agent", id)
                        .flag("project", project)
                        .flag("actor", actor),
                    )
                },
            );
            return Err(refusal(
                ErrorCode::Forbidden,
                &format!("{take_lead} / {take_lead_zh}"),
                "required_check_waiver_forbidden",
            ));
        }
        let mut task = get_task(store, task_id)?;
        if acceptance::outstanding(&task.fields) {
            return Err(refusal(
                ErrorCode::Conflict,
                "Acceptance must pass on this commit. Fix the check environment or create a new brief. / 此提交須通過驗收，請修正檢查環境或建立新簡報。",
                "acceptance_required",
            ));
        }
        let report_returned = string(&task.fields, "state") == Some("IN_PROGRESS")
            && return_for_report(&task.fields).is_some();
        if !(report_returned || string(&task.fields, "state") == Some("REPORTED"))
            || hold(&policy(base.as_ref(), project)?, &task.fields, project).is_none()
        {
            return Err(refusal(
                ErrorCode::Conflict,
                "Only a current report held by required checks can be waived / 只有因必要檢查而暫停的目前報告可以豁免",
                "required_check_waiver_inapplicable",
            ));
        }
        let report_revision = revision(&task.fields);
        let held = wefton_foundation::redact::held_value_registry();
        let reason = wefton_foundation::redact::scrub_secrets(reason, &held);
        let waiver = BTreeMap::from([
            ("reason".into(), text(reason)),
            ("actor".into(), text(actor)),
            ("reportRevision".into(), unsigned(report_revision)),
        ]);
        let waiver = JsonValue::Object(waiver);
        task.fields.insert(WAIVER.into(), waiver.clone());
        if report_returned {
            task.fields.insert("state".into(), text("REPORTED"));
        }
        if let Some(JsonValue::Object(pending)) = task.fields.get_mut(RETURN)
            && pending.get("sent") != Some(&JsonValue::Bool(true))
        {
            pending.insert("cancelled".into(), JsonValue::Bool(true));
        }
        let scope = JsonValue::Object(
            [
                ("projectId".into(), text(project)),
                ("taskId".into(), text(task_id)),
            ]
            .into(),
        );
        let key = format!("task.required_checks_waived:{task_id}:{report_revision}");
        let key = format!(
            "audit.obligation/{}",
            key.bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        let event = sanitize_audit_event(
            actor,
            "task.required_checks_waived",
            &scope,
            &waiver,
            &JsonValue::Object([("outboxKey".into(), text(&key))].into()),
            &held,
        )?;
        attempt.write(store.commit_audited_at_head(
            &[AuditedChange::Replace {
                collection: "tasks".into(),
                record: task,
            }],
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        ))?;
        get_task(store, task_id)
    })
}

#[cfg(test)]
mod unavailable_notice_tests {
    #[test]
    fn leader_hears_the_sentence_and_what_to_do_in_both_languages() {
        let message = super::unavailable_notice(
            "demo",
            "task-1",
            "lead",
            &["test: check could not run: the sandbox failed before the command started (bwrap exit 1): bwrap: Can't mkdir /lib32: Read-only file system / 測試：檢查無法執行：沙盒在命令啟動前失敗（bwrap 結束碼 1）：bwrap: Can't mkdir /lib32: Read-only file system".into()],
        );
        for part in [
            "could not run (test:",
            "Can't mkdir /lib32",
            "waive-checks task-1 --actor agent:lead",
            "project checks set --project demo --file",
            "無法執行",
            "沙盒在命令啟動前失敗",
            "豁免",
        ] {
            assert!(message.contains(part), "notice lacks {part}: {message}");
        }
    }
}

#[cfg(test)]
mod language_tests {
    #[test]
    fn agent_message_stays_english_under_chinese_locale() {
        if std::env::var_os("WEFTON_TEST_MESSAGE_LANGUAGE").is_some() {
            let message = "Task abc needs rework, round 1 of 3. Fix the required checks and report again.\nfailed";
            assert_eq!(super::stored_body_text(message), super::text(message));
            return;
        }
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "app_entry::n01_check_return::language_tests::agent_message_stays_english_under_chinese_locale",
            ])
            .env("WEFTON_TEST_MESSAGE_LANGUAGE", "1")
            .env("WEFTON_LANG", "zh-TW")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        VersionedPatch,
    };

    const PROJECT: &str = "p1";
    const TASK: &str = "t1";

    fn s(value: &str) -> JsonValue {
        JsonValue::String(value.to_string())
    }

    fn num(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    fn obj(fields: Vec<(&str, JsonValue)>) -> JsonValue {
        JsonValue::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        )
    }

    struct MemLock;
    impl AdvisoryLock for MemLock {
        fn touch(&self) -> Result<(), WeftonError> {
            Ok(())
        }

        fn release(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct MemStore {
        rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
        writes: AtomicUsize,
        fail_at_write: AtomicUsize,
    }

    impl MemStore {
        /// Count one store write, ending the process at the armed write. The
        /// fault fires before the write and before any lock, so the store
        /// keeps exactly the writes before it and no lock is poisoned.
        fn note_write(&self) {
            let n = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
            if n == self.fail_at_write.load(Ordering::SeqCst) {
                panic!("stop at write {n}");
            }
        }

        fn arm_stop_at(&self, n: usize) {
            self.writes.store(0, Ordering::SeqCst);
            self.fail_at_write.store(n, Ordering::SeqCst);
        }

        fn seed(&self, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
            self.rows.lock().expect("rows").insert(
                (collection.to_string(), id.to_string()),
                StoredRecord {
                    id: id.to_string(),
                    version: 1,
                    fields,
                },
            );
        }

        fn apply(&self, changes: &[AuditedChange]) -> Result<(), WeftonError> {
            let mut rows = self.rows.lock().expect("rows");
            for change in changes {
                match change {
                    AuditedChange::Insert { collection, record } => {
                        rows.insert(
                            (collection.clone(), record.id.clone()),
                            StoredRecord {
                                id: record.id.clone(),
                                version: 1,
                                fields: record.fields.clone(),
                            },
                        );
                    }
                    AuditedChange::Replace { collection, record } => {
                        let mut next = record.clone();
                        next.version += 1;
                        rows.insert((collection.clone(), record.id.clone()), next);
                    }
                    AuditedChange::Delete { collection, id, .. } => {
                        rows.remove(&(collection.clone(), id.clone()));
                    }
                    // A version fence: this store does not fence versions.
                    AuditedChange::Fence { .. } => {}
                }
            }
            Ok(())
        }
    }

    impl wefton_state_ports::store::StorePort for MemStore {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(self
                .rows
                .lock()
                .expect("rows")
                .get(&(collection.to_string(), id.to_string()))
                .cloned())
        }

        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            Ok(self
                .rows
                .lock()
                .expect("rows")
                .iter()
                .filter(|((c, _), _)| c == collection)
                .map(|(_, row)| row.clone())
                .filter(|row| predicate(row))
                .collect())
        }

        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.note_write();
            let mut rows = self.rows.lock().expect("rows");
            // Sends dedup on the id: an already-sent message inserts nothing.
            if let Some(existing) = rows.get(&(collection.to_string(), record.id.clone())) {
                return Ok(DurableCommit {
                    value: existing.clone(),
                });
            }
            let stored = StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            };
            rows.insert((collection.to_string(), record.id.clone()), stored.clone());
            Ok(DurableCommit { value: stored })
        }

        fn update(
            &self,
            collection: &str,
            id: &str,
            _expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.note_write();
            let mut rows = self.rows.lock().expect("rows");
            let key = (collection.to_string(), id.to_string());
            let current = rows.get(&key).cloned().ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: format!("{collection}/{id} not found"),
                details: Default::default(),
            })?;
            let mut draft = current.clone();
            let mut next = mutator(&mut draft)?.unwrap_or(draft);
            next.version = current.version + 1;
            rows.insert(key, next.clone());
            Ok(DurableCommit { value: next })
        }

        fn update_many(
            &self,
            _collection: &str,
            _patches: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "update_many is not available here".into(),
                details: Default::default(),
            })
        }

        fn delete(
            &self,
            collection: &str,
            id: &str,
            _expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.note_write();
            Ok(DurableCommit {
                value: self
                    .rows
                    .lock()
                    .expect("rows")
                    .remove(&(collection.to_string(), id.to_string()))
                    .is_some(),
            })
        }

        fn prune(
            &self,
            _collection: &str,
            _predicate: &dyn Fn(&StoredRecord) -> bool,
            _dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            Ok(Vec::new())
        }

        fn archive_and_prune(
            &self,
            _collection: &str,
            _archive_collection: &str,
            _predicate: &dyn Fn(&StoredRecord) -> bool,
            _map: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            Ok(DurableCommit { value: Vec::new() })
        }

        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            _obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.note_write();
            self.apply(changes)?;
            Ok(DurableCommit { value: () })
        }

        fn commit_batch(
            &self,
            changes: &[AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.note_write();
            self.apply(changes)?;
            Ok(DurableCommit { value: () })
        }

        fn commit_audited_at_head(
            &self,
            changes: &[AuditedChange],
            _obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.note_write();
            self.apply(changes)?;
            Ok(DurableCommit { value: () })
        }

        fn acquire_file_lock(
            &self,
            _path: &Path,
            _options: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            Ok(Box::new(MemLock))
        }
    }

    #[derive(Default)]
    struct FakeAudit {
        events: Mutex<Vec<String>>,
    }

    impl wefton_state_ports::audit::AuditPort for FakeAudit {
        fn read_tail(
            &self,
            _limit: usize,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }

        fn read_since(
            &self,
            _after_seq: u64,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }

        fn append(
            &self,
            event: &wefton_state_ports::audit::SanitizedAuditEvent,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
            let seq = {
                let mut events = self.events.lock().expect("audit");
                events.push(format!("{event:?}"));
                events.len() as u64
            };
            Ok(wefton_state_ports::audit::AuditRecord {
                seq,
                ts: SystemTime::UNIX_EPOCH,
                actor: String::new(),
                action: String::new(),
                scope: JsonValue::Null,
                correlation_id: JsonValue::Null,
                data: JsonValue::Null,
                prev_hash: String::new(),
                hash: String::new(),
                raw: JsonValue::Null,
            })
        }

        fn verify(
            &self,
            _options: &wefton_state_ports::audit::AuditVerifyOptions,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "audit verify is not available here".into(),
                details: Default::default(),
            })
        }

        fn archive(
            &self,
            _request: &wefton_state_ports::audit::AuditArchiveRequest,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "audit archive is not available here".into(),
                details: Default::default(),
            })
        }
    }

    struct FakeState {
        store: MemStore,
        audit: FakeAudit,
        filesystem: wefton_testkit::filesystem::FakeFilesystemPort,
        credentials: wefton_testkit::credentials::FakeCredentialPort,
    }

    impl wefton_state_ports::store::StatePorts for FakeState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.store
        }

        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            &self.audit
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.filesystem
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            &self.credentials
        }

        fn project_store(
            &self,
            _project: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            Ok(&self.store)
        }
    }

    struct Fixture {
        state: Arc<FakeState>,
        root: std::path::PathBuf,
    }

    fn agent(role: &str, status: &str) -> BTreeMap<String, JsonValue> {
        BTreeMap::from([
            ("projectId".to_string(), s(PROJECT)),
            ("role".to_string(), s(role)),
            ("name".to_string(), s(role)),
            ("status".to_string(), s(status)),
            ("runtimePluginId".to_string(), s("openai.codex")),
            ("modelId".to_string(), s("gpt-5.6-sol")),
            ("effort".to_string(), s("high")),
            ("createdAt".to_string(), s("2026-01-01T00:00:00.000Z")),
            (
                "modelSelection".to_string(),
                obj(vec![("model", s("explicit")), ("effort", s("explicit"))]),
            ),
        ])
    }

    /// A reported task whose required check already ran red: the evidence is
    /// recorded, so `process` routes it without running anything.
    fn plant_reported_red(store: &MemStore, revision: u64) {
        store.seed(
            "tasks",
            TASK,
            BTreeMap::from([
                ("projectId".to_string(), s(PROJECT)),
                ("state".to_string(), s("REPORTED")),
                ("reportRevision".to_string(), num(revision)),
                ("assignee".to_string(), s("worker")),
                ("dispatchedBy".to_string(), s("lead")),
                ("reportText".to_string(), s("did the work")),
                (
                    "runnerEvidence".to_string(),
                    obj(vec![("reportRevision", num(revision))]),
                ),
                (
                    "checks".to_string(),
                    JsonValue::Array(vec![obj(vec![
                        ("name", s("build")),
                        ("exitCode", JsonValue::Number(JsonNumber::Signed(1))),
                    ])]),
                ),
                ("reworkRound".to_string(), num(0)),
            ]),
        );
    }

    fn fixture() -> Fixture {
        fixture_with_leader("lead")
    }

    fn fixture_with_leader(leader: &str) -> Fixture {
        let state = Arc::new(FakeState {
            store: MemStore::default(),
            audit: FakeAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        state.store.seed(
            "projects",
            PROJECT,
            BTreeMap::from([(
                "policy".to_string(),
                obj(vec![
                    ("requiredChecks", JsonValue::Array(vec![s("build")])),
                    ("review", obj(vec![("max_rework_rounds", num(3))])),
                ]),
            )]),
        );
        state.store.seed("agents", "lead", agent("leader", "IDLE"));
        state
            .store
            .seed("agents", "worker", agent("worker", "BUSY"));
        state
            .store
            .seed("agents", "worker2", agent("worker", "IDLE"));
        // The lead holds the leadership lease, so handovers and the leader
        // fallback in the send path take the real permission path.
        let base: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let leases = wefton_agents::lease_store::lease_store(
            base,
            std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
        )
        .expect("lease store binds");
        wefton_agents::lease_store::acquire_lease(
            &leases,
            PROJECT,
            leader,
            "human:test",
            std::time::Duration::from_secs(600),
            std::time::SystemTime::now(),
        )
        .expect("the leadership lease is taken");
        plant_reported_red(&state.store, 1);
        let root = std::env::temp_dir().join(format!("wefton-verify-stop-{}", std::process::id()));
        Fixture { state, root }
    }

    fn task(state: &FakeState) -> StoredRecord {
        state
            .store
            .get("tasks", TASK)
            .expect("get task")
            .expect("task row")
    }

    #[test]
    fn worker_holding_leadership_gets_each_check_blocker_once() {
        for (limited, kind) in [
            (true, "rework_limit"),
            (false, "required_check_unavailable"),
        ] {
            let fx = fixture_with_leader("worker");
            let store = &fx.state.store;
            let mut fields = task(&fx.state).fields;
            if limited {
                fields.insert("reworkRound".into(), num(3));
            } else {
                fields.remove("checks");
            }
            store.seed("tasks", TASK, fields);
            for _ in 0..2 {
                process(&fx.root, fx.state.clone(), PROJECT, TASK, Some(1), false).unwrap();
                let notices = store.list("messages", &|_| true).unwrap();
                assert_eq!(notices.len(), 1, "{kind}");
                let notice = &notices[0].fields;
                assert_eq!(string(notice, "to"), Some("worker"));
                let Some(JsonValue::Object(body)) = notice.get("body") else {
                    panic!("missing blocker body");
                };
                assert_eq!(string(body, "kind"), Some(kind));
                assert!(!required_checks::return_pending(&task(&fx.state).fields));
            }
        }
    }

    #[test]
    fn leader_reporting_own_task_gets_each_check_blocker_once() {
        for unavailable in [false, true] {
            let fx = fixture();
            let mut fields = task(&fx.state).fields;
            fields.insert("assignee".into(), s("lead"));
            fields.insert("reworkRound".into(), num(3));
            let key = if unavailable {
                fields.insert("checks".into(), JsonValue::Array(vec![]));
                format!("required-check-unavailable:{TASK}:1")
            } else {
                format!("required-check-return:{TASK}:1")
            };
            fx.state.store.seed("tasks", TASK, fields);
            for _ in 0..2 {
                process(&fx.root, fx.state.clone(), PROJECT, TASK, None, false).unwrap();
                let task = task(&fx.state);
                assert_eq!(string(&task.fields, "state"), Some("REPORTED"));
                assert!(!required_checks::return_pending(&task.fields));
                let message = fx.state.store.get("messages", &key).unwrap().unwrap();
                assert_eq!(string(&message.fields, "to"), Some("lead"));
                assert_eq!(message.version, 1);
            }
        }
    }

    #[test]
    fn empty_waiver_reason_is_explained_in_both_languages() {
        let fx = fixture();
        let error = waive(fx.state, PROJECT, TASK, "agent:lead", " ").unwrap_err();
        assert!(error.message.contains("waiver reason"), "{}", error.message);
        assert!(error.message.contains("豁免原因"), "{}", error.message);
    }

    fn handover(state: &Arc<FakeState>, worker: &str) {
        use wefton_feature_ports::compose::{service_graph, service_handles};
        let base: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let clock = Arc::new(wefton_process::clock::NativeClock);
        let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
            base.clone(),
            clock.clone(),
        ));
        let review = Arc::new(service_handles(&service_graph(1).expect("graph")));
        let tasks = wefton_messages::task_lifecycle::task_lifecycle(base, agents, review, clock);
        wefton_messages::task_lifecycle::delegate_task(&tasks, TASK, "agent:lead", worker, None)
            .expect("handover");
    }

    /// Whole-store bytes with versions stripped and run-derived ids and
    /// times blanked. Row sets and every field compare exactly.
    fn snapshot(state: &FakeState) -> String {
        let rows = state.store.rows.lock().expect("rows");
        let lines: Vec<String> = rows
            .iter()
            .map(|((collection, id), row)| format!("{collection}\0{id}\0{:?}", row.fields))
            .collect();
        drop(rows);
        let mut snapshot = lines.join("\n");
        // Run-derived ids: message keys carry the revision (stable), but the
        // sender stamps ids and times.
        snapshot = blank_iso_times(&snapshot);
        snapshot = blank_digits_after(&snapshot, "tv_sec: ", "<sec>");
        snapshot = blank_digits_after(&snapshot, "tv_nsec: ", "<nsec>");
        // The message sequence is a monotonic allocator: a stop between its
        // bump and the send leaves a gap on retry, which is benign.
        snapshot = blank_digits_after(&snapshot, "\"seq\": Number(Unsigned(", "<seq>");
        let mut lines: Vec<&str> = snapshot.lines().collect();
        lines.sort_unstable();
        lines.join("\n")
    }

    /// Blank ISO-8601 timestamps. One linear pass over the bytes: the old
    /// version rebuilt the rest of the string at every index (quadratic).
    fn blank_iso_times(snapshot: &str) -> String {
        let bytes = snapshot.as_bytes();
        let mut out = String::with_capacity(snapshot.len());
        let mut index = 0;
        while index < bytes.len() {
            let rest = &bytes[index..];
            if rest.len() >= 20 && rest[4] == b'-' && rest[7] == b'-' && rest[10] == b'T' {
                let end = rest
                    .iter()
                    .position(|byte| *byte == b'Z')
                    .map(|at| index + at + 1)
                    .unwrap_or_else(|| {
                        let mut at = (index + 20).min(snapshot.len());
                        while at < snapshot.len() && !snapshot.is_char_boundary(at) {
                            at += 1;
                        }
                        at
                    });
                out.push_str("<time>");
                index = end;
            } else {
                let next = snapshot[index..].chars().next().expect("char boundary");
                out.push(next);
                index += next.len_utf8();
            }
        }
        out
    }

    fn blank_digits_after(snapshot: &str, needle: &str, placeholder: &str) -> String {
        let mut out = String::with_capacity(snapshot.len());
        let mut rest = snapshot;
        while let Some(at) = rest.find(needle) {
            out.push_str(&rest[..at + needle.len()]);
            rest = &rest[at + needle.len()..];
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            out.push_str(placeholder);
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    }

    fn audits(state: &FakeState) -> String {
        let events = state.audit.events.lock().expect("audit");
        let joined = events.join("\n");
        drop(events);
        let blanked = blank_iso_times(&joined);
        let blanked = blank_digits_after(&blanked, "tv_sec: ", "<sec>");
        let blanked = blank_digits_after(&blanked, "tv_nsec: ", "<nsec>");
        let mut lines: Vec<&str> = blanked.lines().collect();
        lines.sort_unstable();
        lines.join("\n")
    }

    /// One armed step: route the recorded red evidence, or hand over.
    #[derive(Clone, Copy)]
    enum VerifyOp {
        Process,
        Handover,
        Report(u64),
    }

    struct VerifyOutcome {
        snapshot: String,
        audits: String,
        armed_writes: Vec<(usize, usize)>,
        stopped: bool,
    }

    fn run_verify(ops: &[VerifyOp], fault: Option<(usize, usize)>) -> (Fixture, VerifyOutcome) {
        let fx = fixture();
        let base: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
        let mut armed_writes = Vec::new();
        let mut armed_ordinal = 0;
        let mut stopped = false;
        let mut fault_left = fault;
        for op in ops {
            match op {
                VerifyOp::Report(revision) => {
                    fx.state.store.arm_stop_at(0);
                    let store = &fx.state.store;
                    let current = store.get("tasks", TASK).expect("get").expect("task");
                    let mut fields = current.fields.clone();
                    fields.insert("state".to_string(), s("REPORTED"));
                    fields.insert("reportRevision".to_string(), num(*revision));
                    fields.insert(
                        "runnerEvidence".to_string(),
                        obj(vec![("reportRevision", num(*revision))]),
                    );
                    fields.insert(
                        "checks".to_string(),
                        JsonValue::Array(vec![obj(vec![
                            ("name", s("build")),
                            ("exitCode", JsonValue::Number(JsonNumber::Signed(1))),
                        ])]),
                    );
                    store.seed("tasks", TASK, fields);
                }
                VerifyOp::Process | VerifyOp::Handover => {
                    let ordinal = armed_ordinal;
                    armed_ordinal += 1;
                    if fault_left.is_some_and(|(at, _)| at == ordinal) {
                        let n = fault_left.map(|(_, n)| n).unwrap_or(0);
                        fx.state.store.arm_stop_at(n);
                        let outcome =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match op {
                                VerifyOp::Process => {
                                    process(&fx.root, base.clone(), PROJECT, TASK, None, false)
                                        .expect("process step");
                                }
                                _ => handover(&fx.state, "worker2"),
                            }));
                        fx.state.store.arm_stop_at(0);
                        match outcome {
                            Ok(()) => {
                                panic!("verify step {ordinal}: stop at write {n} never landed")
                            }
                            Err(payload) => {
                                let message = payload
                                    .downcast_ref::<String>()
                                    .cloned()
                                    .or_else(|| {
                                        payload.downcast_ref::<&str>().map(|text| text.to_string())
                                    })
                                    .unwrap_or_default();
                                assert!(
                                    message.starts_with("stop at write"),
                                    "verify step {ordinal}: unexpected panic: {message}"
                                );
                                stopped = true;
                            }
                        }
                        fault_left = None;
                        // Start again, disarmed.
                        match op {
                            VerifyOp::Process => {
                                process(&fx.root, base.clone(), PROJECT, TASK, None, false)
                                    .expect("process retry");
                            }
                            _ => handover(&fx.state, "worker2"),
                        }
                    } else {
                        fx.state.store.arm_stop_at(0);
                        let before = fx.state.store.writes.load(Ordering::SeqCst);
                        match op {
                            VerifyOp::Process => {
                                process(&fx.root, base.clone(), PROJECT, TASK, None, false)
                                    .expect("process step");
                            }
                            _ => handover(&fx.state, "worker2"),
                        }
                        let after = fx.state.store.writes.load(Ordering::SeqCst);
                        if fault_left.is_none() && !stopped {
                            armed_writes.push((ordinal, after.saturating_sub(before)));
                        }
                    }
                }
            }
        }
        fx.state.store.arm_stop_at(0);
        let outcome = VerifyOutcome {
            snapshot: snapshot(&fx.state),
            audits: audits(&fx.state),
            armed_writes,
            stopped,
        };
        (fx, outcome)
    }

    fn check_verify(fx: &Fixture, revision: u64, assignee: &str) {
        let task = task(&fx.state);
        assert_eq!(
            task.fields.get("state"),
            Some(&s("IN_PROGRESS")),
            "the red check returns the task to its worker"
        );
        assert_eq!(
            task.fields.get("assignee"),
            Some(&s(assignee)),
            "the seat holds"
        );
        assert_eq!(
            task.fields.get("reworkRound"),
            Some(&num(1)),
            "the check return counts round 1"
        );
        match task.fields.get("requiredCheckReturn") {
            Some(JsonValue::Object(pending)) => {
                assert_eq!(pending.get("sent"), Some(&JsonValue::Bool(true)));
                assert_eq!(
                    pending.get("reportRevision"),
                    Some(&num(revision)),
                    "the return belongs to this report"
                );
            }
            other => panic!("no staged return: {other:?}"),
        }
        let key = format!("required-check-return:{TASK}:{revision}");
        let message = fx
            .state
            .store
            .get("messages", &key)
            .expect("get message")
            .expect("the rework ask went out");
        match message.fields.get("body") {
            Some(JsonValue::Object(body)) => {
                assert_eq!(body.get("kind"), Some(&s("rework_request")));
                assert_eq!(body.get("round"), Some(&num(1)));
            }
            other => panic!("no ask body: {other:?}"),
        }
    }

    fn run_verify_loop(name: &str, ops: &[VerifyOp], check: impl Fn(&Fixture)) {
        let (fx, baseline) = run_verify(ops, None);
        check(&fx);
        for (ordinal, writes) in &baseline.armed_writes {
            assert!(
                *writes > 0,
                "{name} step {ordinal}: an armed step must write"
            );
        }
        let (_, again) = run_verify(ops, None);
        assert_eq!(
            baseline.snapshot, again.snapshot,
            "{name}: the harness itself is deterministic"
        );
        assert_eq!(
            baseline.audits, again.audits,
            "{name}: the audits are deterministic"
        );
        for (ordinal, writes) in baseline.armed_writes.clone() {
            for n in 1..=writes {
                let (_, stopped) = run_verify(ops, Some((ordinal, n)));
                assert!(stopped.stopped, "{name} step {ordinal} write {n}: landed");
                assert_eq!(
                    baseline.snapshot, stopped.snapshot,
                    "{name} step {ordinal} write {n}: the whole store equals the run without a stop",
                );
                assert_eq!(
                    baseline.audits, stopped.audits,
                    "{name} step {ordinal} write {n}: the audits equal the run without a stop",
                );
            }
        }
    }

    #[test]
    fn verify_red_check_stop_loop() {
        run_verify_loop("verify with a red check", &[VerifyOp::Process], |fx| {
            check_verify(fx, 1, "worker")
        });
    }

    #[test]
    fn verify_red_check_with_handover_stop_loop() {
        run_verify_loop(
            "verify with a red check and a handover",
            &[
                VerifyOp::Process,
                VerifyOp::Handover,
                VerifyOp::Report(2),
                VerifyOp::Process,
            ],
            |fx| check_verify(fx, 2, "worker2"),
        );
    }
}

#[cfg(test)]
#[test]
fn a_limit_hold_tells_the_leader_the_limit_and_the_command() {
    let text = unfinished_notice("t", "lead", &["build: memory limit; raise it".into()]);
    assert!(
        text.contains("could not finish. build: memory limit; raise it"),
        "{text}"
    );
}

#[cfg(test)]
#[test]
fn findings_renders_the_stored_hidden_fact_for_a_failed_check() {
    use wefton_contracts::review_wait::{HIDDEN_FACT_KEY, HiddenFact};
    let fact = HiddenFact::from_withheld(&[(".env.local".to_string(), false)]);
    let row = JsonValue::Object(BTreeMap::from([
        ("name".to_string(), JsonValue::String("lint".into())),
        (HIDDEN_FACT_KEY.to_string(), fact.to_json()),
    ]));
    let task = StoredRecord {
        id: "t".into(),
        version: 1,
        fields: BTreeMap::from([
            ("checks".to_string(), JsonValue::Array(vec![row])),
            (
                "runnerEvidence".to_string(),
                JsonValue::Object(BTreeMap::from([(
                    "reportRevision".to_string(),
                    JsonValue::Number(JsonNumber::from_u64(0)),
                )])),
            ),
        ]),
    };
    let text = findings(&task, &["lint".to_string()]);
    assert!(text.contains("Required check lint failed."), "{text}");
    assert!(text.contains(".env.local"), "{text}");
    assert!(text.contains("may come from them"), "{text}");
    assert!(text.contains("another name or path"), "{text}");
}
