//! Task previews keep the end of a long worker reply. The full answer
//! lives in the settlement or, above its size limit, in a bound evidence file.
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

/// Add `wholeReply` (the command that shows it) to every shortened reply.
pub(crate) fn name_whole_replies(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task: &mut StoredRecord,
    actor: &str,
    context: &wefton_feature_ports::commands::GlobalContext,
) -> Result<std::collections::BTreeMap<usize, String>, WeftonError> {
    use wefton_feature_ports::messages::reply_evidence as evidence;
    let mut commands = std::collections::BTreeMap::new();
    let Some(JsonValue::Array(replies)) = task.fields.get_mut("workerTurnReplies") else {
        return Ok(commands);
    };
    let mut retained = None;
    for (index, entry) in replies.iter_mut().enumerate() {
        let JsonValue::Object(fields) = entry else {
            continue;
        };
        // A stored field never supplies a command. Only a link we
        // derive from the reply itself can be offered to the reader.
        if let Some(reference) = fields.remove("wholeReply") {
            fields.insert("storedReference".into(), reference);
        }
        // A shortened reply starts with the mark of what was left out.
        if matches!(fields.get("reply"), Some(JsonValue::String(reply)) if reply.starts_with('…'))
        {
            let saved = match fields.get("turnId") {
                Some(JsonValue::String(turn)) => {
                    let file = store.get(evidence::COLLECTION, turn)?.is_some();
                    if !file && retained.is_none() {
                        // Display-only rows added by show_legacy_replies are
                        // not task bindings. Keep their runner status hint.
                        retained = Some(store.get("tasks", &task.id)?);
                    }
                    if file
                        || retained
                            .as_ref()
                            .and_then(Option::as_ref)
                            .is_some_and(|row| evidence::task_turns(row).any(|id| id == turn))
                    {
                        evidence::SavedReply::new(project, turn, false)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let command = saved.map_or_else(
                || {
                    wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
                        .flag("project", project)
                        .to_string()
                },
                |saved| saved.command(),
            );
            let command = crate::next_commands::command_at_data_dir(
                format!(
                    "{command} --actor {}",
                    wefton_foundation::next_command::quote(actor)
                ),
                &context.data_dir,
                &context.data_source,
            );
            fields.insert("wholeReply".into(), JsonValue::String(command.clone()));
            commands.insert(index, command);
        }
    }
    Ok(commands)
}

/// Read the exact settled turn linked to the question preview.
pub(crate) fn show_whole_question(
    store: &dyn StorePort,
    project: &str,
    task: &mut StoredRecord,
) -> Result<(), WeftonError> {
    let Some(JsonValue::Object(blocker)) = task.fields.get("lastBlocker") else {
        return Ok(());
    };
    let (Some(JsonValue::String(key)), Some(JsonValue::String(message))) =
        (blocker.get("replyRef"), blocker.get("messageId"))
    else {
        return Ok(());
    };
    let Some(reply) = store.get("settled-replies", key)? else {
        return Ok(());
    };
    if field(&reply, "project_id") == Some(project)
        && field(&reply, "message_id") == Some(message)
        && field(&reply, "agent_id") == field(task, "assignee")
        && let Some(raw) = field(&reply, "reply")
        && raw.len() <= wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES
    {
        let parsed = serde_json::from_str::<serde_json::Value>(raw).ok();
        let text = parsed
            .as_ref()
            .and_then(|body| body["text"].as_str())
            .unwrap_or(raw);
        let held = wefton_foundation::redact::held_value_registry();
        let text = wefton_contracts::outside_text::OutsideText::new(text).plain_for_person(
            &held,
            wefton_contracts::outside_text::PersonStyle::MultiLine,
            usize::MAX,
        );
        task.fields
            .insert("wholeQuestionReply".into(), JsonValue::String(text));
    }
    Ok(())
}

/// Replies stored by request before tasks retained them, for the leader or a
/// human. Read only: the source rows are never rewritten.
pub(crate) fn show_legacy_replies(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &mut wefton_state_ports::store::StoredRecord,
    project: &str,
) -> Result<(), WeftonError> {
    let Some(assignee) = field(task, "assignee") else {
        return Ok(());
    };
    let Some(worker) = store.get("agents", assignee)? else {
        return Ok(());
    };
    if field(&worker, "projectId") != Some(project)
        || !matches!(field(&worker, "role"), Some("worker" | "engineer"))
    {
        return Ok(());
    }
    let requests = wefton_messages::reader::rows(store, "messages", &|row| {
        field(row, "task_id") == Some(task.id.as_str()) && field(row, "to") == Some(assignee)
    })?
    .into_iter()
    .map(|row| row.id)
    .collect::<std::collections::BTreeSet<_>>();
    if requests.is_empty() {
        return Ok(());
    }
    let saved = match task.fields.get("workerTurnReplies") {
        Some(JsonValue::Array(entries)) => entries.as_slice(),
        _ => &[],
    };
    let known: std::collections::BTreeSet<_> = saved
        .iter()
        .filter_map(|entry| {
            let JsonValue::Object(fields) = entry else {
                return None;
            };
            fields.get("turnId").and_then(|id| match id {
                JsonValue::String(id) => Some(id.as_str()),
                _ => None,
            })
        })
        .collect();
    let mut rows = wefton_messages::reader::rows(store, "settled-replies", &|row| {
        field(row, "project_id") == Some(project)
            && field(row, "agent_id") == Some(assignee)
            && field(row, "turn_id").is_some_and(|id| !known.contains(id))
            && field(row, "message_id").is_some_and(|id| requests.contains(id))
    })?;
    rows.sort_by(|a, b| field(a, "settled_at").cmp(&field(b, "settled_at")));
    let held = wefton_foundation::redact::held_value_registry();
    let mut replies: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let reply =
                wefton_messages::task_lifecycle::bounded_worker_reply(field(row, "reply")?, &held);
            Some(JsonValue::Object(
                [
                    (
                        "turnId".into(),
                        JsonValue::String(field(row, "turn_id")?.into()),
                    ),
                    ("reply".into(), JsonValue::String(reply)),
                ]
                .into(),
            ))
        })
        .collect();
    if !replies.is_empty() {
        replies.extend_from_slice(saved);
        task.fields
            .insert("workerTurnReplies".into(), JsonValue::Array(replies));
    }
    Ok(())
}

struct SettledTaskReply {
    agent: String,
    task: String,
    body: Vec<u8>,
}

/// Only the unique settlement of a request for a task retaining this turn
/// can stand in for file evidence. Never consult a draft or the task preview.
fn settled_task_reply(
    store: &dyn StorePort,
    project: &str,
    turn: &str,
) -> Result<Option<SettledTaskReply>, WeftonError> {
    use wefton_feature_ports::messages::{
        MAX_SETTLEMENT_REPLY_BYTES, reply_evidence, settled_reply_id,
    };
    let wefton_state_ports::store::Bounded::Complete(rows) = store.list_bounded(
        "settled-replies",
        &|row| field(row, "project_id") == Some(project) && field(row, "turn_id") == Some(turn),
        1,
        2 * reply_evidence::MAX_FILES,
    )?
    else {
        return Ok(None);
    };
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let (Some(session), Some(agent), Some(request), Some(body)) = (
        field(row, "session_id"),
        field(row, "agent_id"),
        field(row, "message_id"),
        field(row, "reply"),
    ) else {
        return Ok(None);
    };
    if body.len() > MAX_SETTLEMENT_REPLY_BYTES || row.id != settled_reply_id(session, turn) {
        return Ok(None);
    }
    let Some(message) = store.get("messages", request)? else {
        return Ok(None);
    };
    let Some(task) = field(&message, "task_id") else {
        return Ok(None);
    };
    if field(&message, "project_id") != Some(project)
        || field(&message, "to") != Some(agent)
        || !store.get("tasks", task)?.is_some_and(|row| {
            field(&row, "projectId") == Some(project)
                && reply_evidence::task_turns(&row).any(|id| id == turn)
        })
    {
        return Ok(None);
    }
    Ok(Some(SettledTaskReply {
        agent: agent.into(),
        task: task.into(),
        body: body.as_bytes().to_vec(),
    }))
}

/// The printed command uses the same reader on the host and through the seat channel.
pub(crate) fn print_saved_reply(
    args: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    scoped_agent: Option<&str>,
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::messages::reply_evidence as evidence;
    use wefton_foundation::core_error::ErrorCode;
    use wefton_policy_rules::lead::{LeadProof, may_lead};
    use wefton_policy_rules::rbac::agent_id_of;
    use wefton_state_ports::filesystem::AcquisitionRequest;
    let error = |code, message: &str| WeftonError {
        code,
        message: message.into(),
        details: Default::default(),
    };
    let usage = || {
        error(
            ErrorCode::InvalidInput,
            "Use wefton task reply <turn-id> --project <id> / 請使用 wefton task reply <回合編號> --project <專案編號>",
        )
    };
    let refused = || error(ErrorCode::Forbidden, "Reply access refused / 無法存取回覆");
    let mut words = args.iter().map(String::as_str);
    let mut turn = None;
    let mut project_arg = None;
    let mut actor_arg = None;
    while let Some(word) = words.next() {
        match word {
            "--project" if project_arg.is_none() => {
                project_arg = Some(words.next().ok_or_else(usage)?)
            }
            "--actor" if scoped_agent.is_none() && actor_arg.is_none() => {
                actor_arg = Some(words.next().ok_or_else(usage)?)
            }
            "--data-dir" if scoped_agent.is_none() => {
                words.next().ok_or_else(usage)?;
            }
            flag if scoped_agent.is_none() && flag.starts_with("--data-dir=") => {}
            id if turn.is_none() && evidence::valid_id(id) => turn = Some(id),
            _ => return Err(usage()),
        }
    }
    let turn = turn.ok_or_else(usage)?;
    let project = project_arg
        .or(context.project.as_deref())
        .ok_or_else(usage)?;
    if !evidence::valid_id(project) {
        return Err(usage());
    }
    if scoped_agent.is_some() && context.project.as_deref() != Some(project) {
        return Err(refused());
    }
    let actor = actor_arg
        .or(context.actor.as_deref())
        .unwrap_or("human:local");
    let binding = match scoped_agent {
        Some(agent) => crate::context_command::AgentBinding::Bound(agent.into()),
        None => crate::context_command::agent_binding(),
    };
    if !matches!(
        crate::context_command::check_bound_actor(actor, &binding),
        crate::context_command::BoundActor::Allowed
    ) {
        return Err(refused());
    }

    let state = crate::app_entry::state_inputs::read_only_state(context)?;
    if state.store().get("projects", project)?.is_none() {
        return Err(refused());
    }
    let store = state.project_store(project)?;
    let binding = store.get(evidence::COLLECTION, turn)?;
    let inline = if binding.is_none() {
        Some(settled_task_reply(store, project, turn)?.ok_or_else(refused)?)
    } else {
        None
    };
    let author = binding
        .as_ref()
        .and_then(|row| field(row, "agentId"))
        .or_else(|| inline.as_ref().map(|reply| reply.agent.as_str()));
    let task_id = binding
        .as_ref()
        .and_then(|row| field(row, "taskId"))
        .or_else(|| inline.as_ref().map(|reply| reply.task.as_str()));
    let authorized = match agent_id_of(actor) {
        Some(agent) => {
            if let Some(seat) = store.get("agents", &agent)?
                && field(&seat, "projectId") == Some(project)
                && matches!(field(&seat, "status"), Some("IDLE" | "BUSY"))
                && matches!(
                    seat.fields.get("revoked"),
                    None | Some(JsonValue::Bool(false))
                )
            {
                author == Some(agent.as_str())
                    || (field(&seat, "role") == Some("leader")
                        && wefton_agents::lease_store::may_lead(
                            &state,
                            project,
                            &agent,
                            std::time::SystemTime::now(),
                        )?)
                    || match task_id {
                        Some(task) => store.get("tasks", task)?.is_some_and(|row| {
                            field(&row, "projectId") == Some(project)
                                && (field(&row, "assignee") == Some(&agent)
                                    || field(&row, "reviewerAgentId") == Some(&agent))
                        }),
                        None => matches!(
                            store.list_bounded(
                                "tasks",
                                &|task| field(task, "projectId") == Some(project)
                                    && (field(task, "assignee") == Some(&agent)
                                        || field(task, "reviewerAgentId") == Some(&agent))
                                    && evidence::task_turns(task).any(|id| id == turn),
                                evidence::MAX_FILES,
                                2 * evidence::MAX_FILES,
                            )?,
                            wefton_state_ports::store::Bounded::Complete(tasks) if !tasks.is_empty()
                        ),
                    }
            } else {
                false
            }
        }
        None => {
            scoped_agent.is_none()
                && wefton_cli::cli_context::outside_sandbox()
                && may_lead(&LeadProof {
                    actor,
                    leader_id: None,
                })
        }
    };
    if !authorized {
        return Err(refused());
    }
    let mut write = |bytes: &[u8]| {
        out.write_all(&wefton_foundation::redact::scrub_bytes(bytes))
            .map_err(|_| {
                error(
                    ErrorCode::IoError,
                    "Cannot write saved reply / 無法輸出已保留的回覆",
                )
            })
    };
    if let Some(reply) = inline {
        return write(&reply.body);
    }
    let path = binding
        .as_ref()
        .and_then(|row| evidence::bound_path(project, row))
        .ok_or_else(refused)?;
    let pin = state.filesystem().checked_path(&context.data_dir, false)?;
    let root = state.filesystem().acquire(&AcquisitionRequest {
        registered_source: context.data_dir.clone(),
        authorized_identity: pin.identity().ok_or_else(refused)?,
    })?;
    let bytes = match root.read_bounded(&path, evidence::MAX_BYTES + 1) {
        Ok(bytes) if bytes.len() <= evidence::MAX_BYTES && std::str::from_utf8(&bytes).is_ok() => {
            bytes
        }
        Err(_) if root.stat(&path)?.is_none() => {
            // A pass may have expired the file since the authorization read.
            let row = store.get(evidence::COLLECTION, turn)?.ok_or_else(refused)?;
            let at = row
                .fields
                .get(evidence::REMOVED_AT)
                .and_then(|value| match value {
                    JsonValue::Number(number) => number.as_u64(),
                    _ => None,
                });
            let Some(at) = at else {
                return Err(error(
                    ErrorCode::NotFound,
                    "Saved reply is unavailable / 找不到已保留的回覆",
                ));
            };
            let date = wefton_foundation::local_time::day_text(at / 86_400);
            format!("[no longer kept since {date}]\n").into_bytes()
        }
        _ => {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "Saved reply cannot be read / 無法讀取已保留的回覆",
            ));
        }
    };
    write(&bytes)
}
