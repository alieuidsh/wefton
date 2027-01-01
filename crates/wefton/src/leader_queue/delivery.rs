use super::*;

/// A vendor exit fails its delivery, not the task. Retry that exact
/// message, preserving its recipient, question or review and owner epoch.
/// Once requeued it no longer matches, including on a repeated inbox read.
pub(super) fn exited_items(
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    agent: Option<&str>,
) -> Vec<QueueItem> {
    use wefton_state_ports::store::Bounded;
    // A scan that cannot be read is not "no exited deliveries": the
    // screen names the failed read instead of omitting the retries.
    let rows = match store.list_bounded(
        "messages",
        &|row| {
            field(row, "project_id") == Some(project)
                && field(row, "delivery_state") == Some("FAILED")
                && field(row, "outcome") == Some("process_exited")
                && matches!(
                    field(row, "type"),
                    Some("TASK_ASSIGN" | "REVIEW_REQUEST" | "QUESTION")
                )
                && agent.is_none_or(|seat| field(row, "to") == Some(seat))
        },
        256,
        100_000,
    ) {
        Ok(Bounded::Complete(rows)) => rows,
        Ok(_) => return vec![limit_item(project, "messages")],
        Err(e) => return vec![error_item(project, "messages", e)],
    };
    rows.iter().filter_map(|row| {
        let current = match wefton_messages::tasks_messages::exited_retry_current(store, row) {
            Ok(current) => current,
            Err(e) => return Some(message_recheck_failed(project, row, e)),
        };
        if !current {
            return None;
        }
        let seat = field(row, "to")?;
        let kind = field(row, "type")?;
        let task = field(row, "task_id");
        let target = task.unwrap_or(&row.id);
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
            .arg(&row.id)
            .opt_flag("actor", actor.filter(|a| !a.trim().is_empty() && *a != "human:runner"))
            .to_string();
        let since = field(row, "failed_at").unwrap_or("-");
        Some(QueueItem {
            kind: "failed",
            project: project.to_owned(),
            task: task.map(str::to_owned),
            text: format!("{kind} {target} ({seat}): vendor exited. Check its effects before retrying / 執行程式已結束，重試前請先確認已完成的操作。 `{command}`"),
            next: Some(command),
            item_id: row.id.clone(),
            state: "process_exited".into(),
            since: since.to_owned(),
            since_ms: iso_ms(since).unwrap_or_default(),
            more: 0,
            receipt: None,
        })
    }).collect()
}

/// Whether the open list keeps a notice under `--agent`, exactly as the
/// events do: a human watching one agent keeps only that agent's
/// notices; a leader naming another agent keeps none (delivery takes
/// none for them either); otherwise every notice stays.
fn keep_notice(actor: Option<&str>, agent: Option<&str>, notice_agent: &str) -> bool {
    match agent {
        None => true,
        Some(want) => match actor {
            Some(actor) if actor.starts_with("agent:") => {
                actor.strip_prefix("agent:") == Some(want) && notice_agent == want
            }
            _ => notice_agent == want,
        },
    }
}

pub(super) fn notice_items(
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    requests: &mut [QueueItem],
) -> Vec<QueueItem> {
    let (pending, overflow) =
        match wefton_state_ports::leader_inbox::peek_matching(store, project_id, |notice| {
            keep_notice(actor, agent, &notice.agent)
        }) {
            Ok(pair) => pair,
            Err(e) => return vec![error_item(project_id, "leader-inbox", e)],
        };
    let mut notices: Vec<_> = pending
        .into_iter()
        .filter(|notice| {
            let Some(id) = wefton_state_ports::reminders::stopped_request(notice) else {
                return true;
            };
            if let Some(item) = requests
                .iter_mut()
                .find(|item| item.kind == "request" && item.item_id == id)
            {
                item.receipt = Some(Receipt::Notice(notice.clone()));
                return false;
            }
            true
        })
        .map(|notice| {
            let sender = if notice.agent.is_empty() {
                "system"
            } else {
                notice.agent.as_str()
            };
            let body = wefton_state_ports::reminders::notice_text(
                &notice.kind,
                &notice.text,
                actor.is_some_and(|a| a.starts_with("agent:")),
            );
            let mut text =
                Screen::words(Outside::read(body), Some(Outside::read(sender)), usize::MAX);
            let mut next = None;
            if notice.kind == "waiting_on_human" {
                match wefton_state_ports::reminders::subjects(store, &notice) {
                    Ok(ids) => {
                        if let [task] = ids.as_slice() {
                            let show = wefton_feature_ports::task_wait::show_command(
                                task, project_id, actor,
                            );
                            text.push_str(&format!("\nfull report / 完整報告：{show}"));
                            next = Some(show);
                        }
                    }
                    Err(e) => return error_item(project_id, "tasks", e),
                }
            }
            QueueItem {
                kind: "notice",
                project: project_id.into(),
                task: None,
                text,
                next,
                item_id: notice.id.clone(),
                state: format!("notice:{}:{}:{}", notice.kind, notice.agent, notice.text),
                since: iso_from_ms(notice.at_ms),
                since_ms: notice.at_ms,
                more: 0,
                receipt: Some(Receipt::Notice(notice)),
            }
        })
        .collect();
    // The overflow line is a notice addressed to no watched agent, so a
    // `--agent` watch leaves it out, as delivery does. It names how many
    // wait beyond the page and the wait that delivers them.
    if overflow > 0 && agent.is_none() {
        let text = wefton_state_ports::leader_inbox::overflow_text(project_id, overflow);
        notices.push(QueueItem {
            kind: "notice",
            project: project_id.into(),
            task: None,
            text,
            next: None,
            item_id: "leader-inbox-overflow".into(),
            state: format!("overflow:{overflow}"),
            since: "-".into(),
            since_ms: u64::MAX,
            more: 0,
            receipt: Some(Receipt::Overflow(overflow)),
        });
    }
    notices
}

pub(crate) fn message_body(row: &StoredRecord) -> String {
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) if body.len() == 1 && body.contains_key("text") => match body
            .get("text")
            .and_then(text_of)
        {
            Some(text) if !text.trim().is_empty() => text.to_owned(),
            Some(_) => "(empty message / 空訊息)".into(),
            None => wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(body.clone())),
        },
        Some(JsonValue::Object(body))
            if body
                .get("text")
                .and_then(text_of)
                .is_some_and(|s| !s.trim().is_empty()) =>
        {
            body.get("text")
                .and_then(text_of)
                .unwrap_or_default()
                .into()
        }
        Some(body) => wefton_storage::st_audit_log::canonical_json(body),
        None => "(no body / 無訊息內容)".into(),
    }
}

fn sequence(row: &StoredRecord) -> u64 {
    match row.fields.get("seq") {
        Some(JsonValue::Number(n)) => n.as_u64().unwrap_or(0),
        _ => 0,
    }
}

/// Keep the oldest page, counting the rest. No secret scrubbing, sender
/// lookup or command construction for the rest of a large backlog.
pub(super) fn leader_message_items(
    advice: &Advice,
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    reader: &Reader<'_>,
    whole: bool,
) -> (Vec<QueueItem>, Vec<wefton_contracts::request::Row>) {
    let mut failed = Vec::new();
    let mut rows = Vec::new();
    let mut after = String::new();
    let mut count = 0usize;
    let mut errors = Vec::new();
    const PAGE: usize = 512;
    for page in 0..2048 {
        let batch = match store.list_page("messages", &after, PAGE) {
            Ok(batch) => batch,
            Err(e) => {
                errors.push(error_item(project, "messages", e));
                break;
            }
        };
        let end = batch.len() < PAGE;
        if let Some(last) = batch.last() {
            if last.id <= after {
                errors.push(limit_item(project, "messages"));
                break;
            }
            after.clone_from(&last.id);
        }
        for row in batch {
            if field(&row, "project_id") == Some(project)
                && let Some(delivery) = wefton_feature_ports::request::legacy(&row)
            {
                if failed.len() < 4096 {
                    failed.push(delivery);
                } else if failed.len() == 4096 {
                    errors.push(limit_item(project, "requests"));
                    failed.push(delivery);
                }
                continue;
            }
            if field(&row, "delivery_state") == Some("QUEUED")
                && reader.to_office(&row)
                && reader.may_read(Some(&row))
                && agent.is_none_or(|want| {
                    field(&row, "to").map(seat) == Some(want)
                        || field(&row, "from").map(seat) == Some(want)
                })
            {
                match wefton_feature_ports::task_wait::delivery_message(store, &row) {
                    Ok(true) => {
                        count += 1;
                        rows.push(row);
                    }
                    Ok(false) => {}
                    Err(e) => return (vec![error_item(project, "tasks", e)], vec![]),
                }
            }
        }
        rows.sort_unstable_by(|a, b| sequence(a).cmp(&sequence(b)).then_with(|| a.id.cmp(&b.id)));
        rows.truncate(KIND_CAP);
        if end {
            break;
        }
        if page == 2047 {
            errors.push(limit_item(project, "messages"));
        }
    }
    let mut items = errors;
    for row in rows {
        match message_item(advice, store, project, actor, reader, &row, whole) {
            Ok(item) => items.push(item),
            Err(e) => items.push(error_item(project, "tasks", e)),
        }
    }
    if count > KIND_CAP {
        items.push(more_item(project, "message", count - KIND_CAP, actor));
    }
    failed.truncate(4096);
    (items, failed)
}

fn message_item(
    advice: &Advice,
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    reader: &Reader<'_>,
    row: &StoredRecord,
    whole: bool,
) -> Result<QueueItem, WeftonError> {
    use wefton_foundation::next_command::PrintedCommand;
    let body = message_body(row);
    let from = seat(field(row, "from").unwrap_or("system"));
    let task_id = field(row, "task_id");
    let actor = actor.filter(|a| !a.is_empty() && *a != "human:runner");
    let show = PrintedCommand::wefton(&["message", "show"])
        .arg(&row.id)
        .flag("project", project)
        .opt_flag("actor", actor)
        .to_string();
    let mut screen = Screen::default();
    // Queued office mail appears only here, even in wait. Keep the type
    // the event would have shown alongside the message id.
    screen.ours(format!(
        "message {} {}",
        Screen::label(Outside::read(&row.id)),
        Screen::label(Outside::read(field(row, "type").unwrap_or("INFO"))),
    ));
    // A second report may have arrived since this notice was queued.
    // Render the current action without treating any message body as ours.
    let next = if let Some((statement, command)) = advice.notice(row) {
        screen.ours("from system:wefton:");
        screen.ours(statement);
        command.unwrap_or(show)
    } else {
        // A wait is delivery. The entire stored message is rendered there;
        // the non-consuming inbox may abbreviate with an exact reader command.
        let short = !whole && Screen::exceeds(&Outside::read(&body), 4, 800);
        let mut next = show.clone();
        screen.preview(
            Outside::read(body),
            Some(Outside::read(from)),
            if short { 4 } else { usize::MAX },
            if short { 800 } else { usize::MAX },
        );
        if short {
            screen.ours(format!("Full text: `{show}`."));
        }
        // A quota notice comes from the worker but asks no question.
        // A reply would queue another turn against the same allowance.
        if field(row, "type") == Some("INFO")
            && let Some(JsonValue::Object(fields)) = row.fields.get("body")
            && fields.get("reason").and_then(text_of) == Some("QUOTA_WAIT")
        {
            next = runner_status_command(project, actor);
            screen.ours(format!("Next: `{next}`"));
        } else if reader.can_answer(from) {
            let mut answer = PrintedCommand::wefton(&["message", "send"])
                .arg(from)
                .raw("\"<answer>\"")
                .flag("project", project)
                .opt_flag("actor", actor);
            if let Some(task) = task_id
                && let Some(row) = store.get("tasks", task)?
                && field(&row, "projectId") == Some(project)
                && field(&row, "assignee") == Some(from)
                && matches!(field(&row, "state"), Some("ASSIGNED" | "IN_PROGRESS"))
            {
                answer = answer.flag("task", task);
            }
            let answer = answer.to_string();
            if !short {
                next.clone_from(&answer);
            }
            screen.ours(format!("Answer with `{answer}`."));
        } else if !short {
            screen.ours(format!("Full text: `{show}`."));
        }
        next
    };
    let queued = field(row, "queued_at").unwrap_or("-");
    Ok(QueueItem {
        kind: "message",
        project: project.into(),
        task: task_id.map(str::to_owned),
        text: screen.render(),
        next: Some(next),
        item_id: row.id.clone(),
        state: format!("message:{}:{}", sequence(row), row.version),
        since: queued.into(),
        since_ms: iso_ms(queued).unwrap_or(0),
        more: 0,
        receipt: Some(Receipt::Message(row.version)),
    })
}

/// Called only after a successful unshortened flush. Leadership transfer
/// takes the same lock. Retry only optimistic conflicts, rebuilding every
/// change from current rows without acknowledging a replacement.
pub(crate) fn mark_shown(
    state: &std::sync::Arc<dyn StatePorts>,
    project: &str,
    actor: &wefton_policy_rules::rbac::Principal,
    open: &WaitOpen,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::{AuditedChange, project_lock::ProjectLock};
    if !matches!(actor, wefton_policy_rules::rbac::Principal::Agent(_))
        || !open.shown.iter().any(|i| i.receipt.is_some())
    {
        return Ok(());
    }
    let _lock = ProjectLock::acquire(state.store(), project)?;
    let store = state.project_store(project)?;
    wefton_state_ports::leader_inbox::tell(store, || {
        let reader = crate::commands::inbox::inbox_command::reader(state, project, actor)?;
        if !reader.may_mark() {
            return Ok(Vec::new());
        }
        let mut writes = Vec::new();
        let mut messages = Vec::new();
        let mut notices = Vec::new();
        let mut overflow = 0;
        for item in &open.shown {
            match &item.receipt {
                Some(Receipt::Message(version)) => {
                    if let Some(mut row) = store.get("messages", &item.item_id)?
                        && row.version == *version
                        && reader.may_read(Some(&row))
                        && reader.to_office(&row)
                        && field(&row, "delivery_state") == Some("QUEUED")
                    {
                        row.fields.insert(
                            "delivery_state".into(),
                            JsonValue::String("ACKNOWLEDGED".into()),
                        );
                        writes.push(AuditedChange::Replace {
                            collection: "messages".into(),
                            record: row,
                        });
                        messages.push(item.item_id.as_str());
                    }
                }
                Some(Receipt::Notice(notice)) => notices.push(notice),
                Some(Receipt::Overflow(n)) => overflow = *n,
                None => {}
            }
        }
        wefton_state_ports::leader_inbox::plan_seen(
            store,
            project,
            &notices,
            overflow,
            &messages,
            &mut writes,
        )?;
        Ok(writes)
    })
}
