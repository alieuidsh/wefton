use std::collections::BTreeMap;

use wefton_contracts::dispatch_directives::task_brief as stored_brief;
use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StorePort, StoredRecord,
};

use super::support::dispatch_error;
use super::{AgentDispatch, AskRequest, RequestSend, RequestSender, RequestTask, RunStart};

#[path = "transfer.rs"]
mod transfer;
pub use transfer::check_transfer_idle;

const RUNS: &str = "runs";
const RESERVED: &str = "reserved";
const QUEUED: &str = "queued";
const STEP_TASK: &str = "task";
const STEP_PLANNED: &str = "message_planned";

fn text_field<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match record.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn text_value(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn missing_brief() -> WeftonError {
    dispatch_error(
        ErrorCode::InvalidInput,
        "Task has no brief. Supply --task-text or use wefton task create --brief-file. / 任務沒有簡報。請提供 --task-text 或使用 wefton task create --brief-file。",
        Some("task_brief_missing"),
    )
}

fn task_brief(task: &StoredRecord, supplied: &str) -> Result<String, WeftonError> {
    wefton_messages::task_lifecycle::validate_ask_brief(supplied)?;
    let supplied = wefton_foundation::redact::scrub_bytes(supplied.as_bytes());
    let supplied = std::str::from_utf8(&supplied).map_err(|_| missing_brief())?;
    if let Some(brief) = stored_brief(&task.fields) {
        wefton_messages::task_lifecycle::validate_ask_brief(brief)?;
        if task.fields.get("briefSha256").is_some_and(|hash| {
            hash != &text_value(&wefton_foundation::sha256_hex(brief.as_bytes()))
        }) {
            return Err(dispatch_error(
                ErrorCode::IntegrityFailure,
                "Task brief no longer matches its recorded digest / 任務簡報與已儲存的摘要不符",
                Some("brief_hash_mismatch"),
            ));
        }
        if !supplied.trim().is_empty() && supplied.trim() != brief.trim() {
            return Err(dispatch_error(
                ErrorCode::Conflict,
                format!(
                    "--task-text differs from the stored brief / --task-text 與已儲存的簡報不同\nStored brief / 已儲存的簡報\n{brief}\nSupplied text / 提供的文字\n{supplied}"
                ),
                Some("task_brief_conflict"),
            ));
        }
        return Ok(brief.to_owned());
    }
    if supplied.trim().is_empty() {
        return Err(missing_brief());
    }
    Ok(supplied.to_owned())
}

fn set_task_fields(
    store: &dyn StorePort,
    task: StoredRecord,
    intent: &Intent<'_>,
) -> Result<StoredRecord, WeftonError> {
    let brief =
        (intent.use_task_brief && stored_brief(&task.fields).is_none()).then_some(intent.text);
    let tier = intent
        .task_tier
        .filter(|tier| intent.task_assign && text_field(&task, "tier") != Some(tier));
    if brief.is_none() && tier.is_none() {
        return Ok(task);
    }
    store
        .update("tasks", &task.id, Some(task.version), &mut |row| {
            if let Some(brief) = brief {
                row.fields.insert("description".into(), text_value(brief));
                row.fields.insert(
                    "briefSha256".into(),
                    text_value(&wefton_foundation::sha256_hex(brief.as_bytes())),
                );
                row.fields.insert("briefOrigin".into(), text_value("ask"));
            }
            if let Some(tier) = tier {
                row.fields.insert("tier".into(), text_value(tier));
            }
            Ok(None)
        })
        .map(|commit| commit.value)
}

fn ask_options(request: &AskRequest) -> JsonValue {
    let context = request.context.as_ref().map(|policy| match policy {
        ContextPolicy::Continue => "continue",
        ContextPolicy::Compact => "compact",
        ContextPolicy::Fresh => "fresh",
    });
    let mut options = BTreeMap::from([
        (
            "model".into(),
            request.model.as_deref().map_or(JsonValue::Null, text_value),
        ),
        (
            "effort".into(),
            request
                .effort
                .as_deref()
                .map_or(JsonValue::Null, text_value),
        ),
        (
            "context".into(),
            context.map_or(JsonValue::Null, text_value),
        ),
        ("taskAssign".into(), JsonValue::Bool(request.task_assign)),
    ]);
    if let Some(tier) = &request.task_tier {
        options.insert("tier".into(), text_value(tier));
    }
    if matches!(
        request.kind.as_deref(),
        Some("after_settlement" | "dispatch_decision")
    ) && request.context.is_some()
    {
        options.insert("dispatchContext".into(), JsonValue::Bool(true));
    }
    request.named_choice.write_fields(&mut options);
    JsonValue::Object(options)
}

fn new_text_id(prefix: &str) -> Result<String, WeftonError> {
    let id = wefton_foundation::core_ids::new_id(prefix)?;
    Ok(wefton_foundation::core_ids::opaque_id_text(&id).to_string())
}

struct Intent<'a> {
    actor: &'a str,
    text: &'a str,
    routing: Option<&'a str>,
    context: Option<ContextPolicy>,
    write: bool,
    task_assign: bool,
    task_tier: Option<&'a str>,
    use_task_brief: bool,
    dispatch_decision: bool,
    model: Option<String>,
    effort: Option<String>,
    named_choice: wefton_state_ports::stall_zero::ModelFlags,
    ask_options: Option<JsonValue>,
    agent_id: String,
    project_id: String,
    request_id: String,
    from: String,
    files: Vec<String>,
    row_id: String,
    named_task: Option<String>,
    binding: Option<wefton_contracts::stall_zero::DispatchV1>,
    dispatch_origin: bool,
}

impl Intent<'_> {
    fn idempotency_key(&self) -> String {
        self.binding.as_ref().map_or_else(
            || ask_key(&self.project_id, &self.request_id),
            |binding| binding.dispatch_id.clone(),
        )
    }
}

fn ask_key(project_id: &str, request_id: &str) -> String {
    format!("ask:{project_id}:{request_id}")
}

/// Check the key used for delivery before reserving a run or its new seat.
fn check_ask_request_id(project_id: &str, request_id: &str) -> Result<(), WeftonError> {
    if !wefton_contracts::proto_envelope::is_id(&ask_key(project_id, request_id)) {
        return Err(dispatch_error(
            ErrorCode::InvalidInput,
            "--request-id must use ASCII letters, digits or ._:- and fit in a 128-character message key including ask:<project>: / --request-id 僅可用英數字或 ._:-，連同 ask:<project>: 最多 128 個字元",
            Some("ask_request_id_invalid"),
        ));
    }
    Ok(())
}

fn reservation_id(project_id: &str, request_id: &str) -> String {
    format!("ask-{}-{project_id}-{request_id}", project_id.len())
}

/// Spawn sends its first turn through ask. An existing reservation can
/// only be a retry when this actor already claimed the seat it names.
/// Return that claim so dispatch checks the worker name against the same id.
pub fn check_first_turn_request(
    store: &dyn StorePort,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project_id: &str,
    actor: &str,
    request_id: &str,
) -> Result<Option<String>, WeftonError> {
    check_ask_request_id(project_id, request_id)?;
    let claimed = agents.claimed_spawn(project_id, request_id, actor)?;
    if let Some(run) = store.get(RUNS, &reservation_id(project_id, request_id))?
        && !claimed
            .as_deref()
            .is_some_and(|id| text_field(&run, "agentId") == Some(id))
    {
        return Err(reused());
    }
    Ok(claimed)
}

fn named_from(request: &AskRequest) -> Option<&str> {
    request
        .from
        .as_deref()
        .map(str::trim)
        .filter(|from| !from.is_empty())
}

fn resolve_from(
    dispatch: &AgentDispatch,
    request: &AskRequest,
    project_id: &str,
    acting: Option<&crate::agent_registry::AgentRecord>,
) -> Result<String, WeftonError> {
    if let Some(from) = named_from(request) {
        if wefton_policy_rules::rbac::is_human_principal(from) {
            let seat = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
                .flag_raw("name", "<name>")
                .flag("role", "leader")
                .arg("--seat")
                .flag("project", project_id)
                .flag("actor", &request.actor);
            let mut error = dispatch_error(
                ErrorCode::InvalidInput,
                format!(
                    "--from expects an agent seat, not a person ({from}); omit --from after seating a leader: {seat} / --from 需指定代理席位而非人類（{from}）；請先建立負責人席位再省略 --from：{seat}",
                ),
                Some("ask_from_must_be_agent"),
            );
            error
                .details
                .insert("project".into(), JsonValue::String(project_id.to_owned()));
            error
                .details
                .insert("actor".into(), JsonValue::String(request.actor.clone()));
            return Err(error);
        }
        return crate::agent_registry::resolve_agent_id(
            &dispatch._registry,
            from,
            Some(project_id),
        );
    }
    if let Some(agent) = acting {
        return Ok(agent.id.clone());
    }
    let leader = wefton_feature_ports::agents::AgentService::current_leader(
        &*dispatch._registry,
        project_id,
    )?;
    leader.ok_or_else(|| {
        let seat = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
            .flag_raw("name", "<name>")
            .flag("role", "leader")
            .arg("--seat")
            .flag("project", project_id)
            .flag("actor", &request.actor);
        let mut error = dispatch_error(
            ErrorCode::InvalidInput,
            format!(
                "this project has no leader yet; seat one first: {seat} / 此專案尚無負責人；請先讓一位 leader 就座：{seat}"
            ),
            Some("ask_sender_unresolved"),
        );
        error.details.insert(
            "project".into(),
            JsonValue::String(project_id.to_owned()),
        );
        error.details.insert(
            "actor".into(),
            JsonValue::String(request.actor.clone()),
        );
        error
    })
}

fn reused() -> WeftonError {
    dispatch_error(
        ErrorCode::Conflict,
        "This request id already belongs to a different ask. Nothing was changed. / 此請求識別碼已屬於另一個詢問；未做任何變更。",
        Some("request_id_reused"),
    )
}

fn check_owner(record: &StoredRecord, intent: &Intent) -> Result<(), WeftonError> {
    if text_field(record, "actor") != Some(intent.actor) {
        return Err(dispatch_error(
            ErrorCode::Conflict,
            "This request id belongs to another actor. / 此請求識別碼屬於另一位操作者。",
            Some("request_id_other_actor"),
        ));
    }
    let same_agent = text_field(record, "agentId") == Some(intent.agent_id.as_str());
    let same_project = text_field(record, "projectId") == Some(intent.project_id.as_str());
    let same_write = record.fields.get("write") == Some(&JsonValue::Bool(intent.write));
    let same_assign = record.fields.get("taskAssign") == Some(&JsonValue::Bool(intent.task_assign));
    let same_task = match (intent.named_task.as_deref(), text_field(record, "taskId")) {
        (Some(named), Some(stored)) => named == stored,
        _ => true,
    };
    let same_text = text_field(record, "askTextDigest").is_none_or(|digest| {
        digest == wefton_foundation::sha256_hex::sha256_hex(intent.text.as_bytes())
    });
    let same_options = match record.fields.get("askOptions") {
        Some(options) => intent.ask_options.as_ref() == Some(options),
        None if intent.binding.is_none() => [("model", &intent.model), ("effort", &intent.effort)]
            .into_iter()
            .all(|(key, value)| {
                record.fields.get(key).is_none_or(|stored| {
                    *stored == value.as_deref().map_or(JsonValue::Null, text_value)
                })
            }),
        None => true,
    };
    if !same_agent
        || !same_project
        || !same_write
        || !same_assign
        || !same_task
        || !same_text
        || !same_options
    {
        return Err(reused());
    }
    Ok(())
}

fn reservation_fields(intent: &Intent, run_id: &str) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    let mut put = |key: &str, value: &str| {
        fields.insert(key.to_string(), text_value(value));
    };
    put("runId", run_id);
    put("agentId", &intent.agent_id);
    put("projectId", &intent.project_id);
    put("requestId", &intent.request_id);
    put("actor", intent.actor);
    put("from", &intent.from);
    put("status", RESERVED);
    put("step", RESERVED);
    if let Some(task_id) = &intent.named_task {
        put("taskId", task_id);
    }
    fields.insert(
        "model".into(),
        intent
            .model
            .clone()
            .map(JsonValue::String)
            .unwrap_or(JsonValue::Null),
    );
    fields.insert(
        "effort".into(),
        intent
            .effort
            .clone()
            .map(JsonValue::String)
            .unwrap_or(JsonValue::Null),
    );
    if let Some(options) = &intent.ask_options {
        fields.insert("askOptions".into(), options.clone());
    }
    fields.insert("write".to_string(), JsonValue::Bool(intent.write));
    fields.insert(
        "taskAssign".to_string(),
        JsonValue::Bool(intent.task_assign),
    );
    fields
}

fn commit_row(
    store: &dyn StorePort,
    intent: &Intent,
    change: AuditedChange,
    action: &str,
    step: &str,
) -> Result<(), WeftonError> {
    let key = format!(
        "audit.obligation/{}",
        new_text_id("aud")?
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let mut data = BTreeMap::from([
        ("outboxKey".to_string(), text_value(&key)),
        ("requestId".to_string(), text_value(&intent.request_id)),
        ("agentId".to_string(), text_value(&intent.agent_id)),
        ("step".to_string(), text_value(step)),
    ]);
    if action == "run.reserve" {
        data.insert("gate".to_string(), text_value("B9"));
        data.insert("actor".to_string(), text_value(intent.actor));
    }
    let data = JsonValue::Object(data);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        intent.actor,
        action,
        &text_value(&format!("run:{}", intent.row_id)),
        &text_value(&intent.project_id),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    store.commit_audited(
        &[change],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(())
}

fn queue_patch(message_id: &str) -> [(&'static str, JsonValue); 3] {
    [
        ("requestMessageId", text_value(message_id)),
        ("step", text_value(QUEUED)),
        ("status", text_value(QUEUED)),
    ]
}

fn insert_run(
    store: &dyn StorePort,
    intent: &Intent,
    message_id: Option<&str>,
    expected: Option<&StoredRecord>,
) -> Result<Option<StoredRecord>, WeftonError> {
    let mut fields = reservation_fields(intent, &new_text_id("run")?);
    if message_id.is_none() {
        fields.insert(
            "askTextDigest".into(),
            text_value(&wefton_foundation::sha256_hex::sha256_hex(
                intent.text.as_bytes(),
            )),
        );
    }
    if let Some(task) = expected {
        fields.insert("step".into(), text_value(STEP_TASK));
        fields.insert(
            "expectedOwner".into(),
            task.fields
                .get("assignee")
                .cloned()
                .unwrap_or(JsonValue::Null),
        );
        fields.insert("expectedEpoch".into(), transfer::epoch(task)?);
        fields.insert(
            "expectedVersion".into(),
            transfer::version_stamp(task.version),
        );
        fields.insert("ownerEpoch".into(), transfer::epoch(task)?);
    }
    let (action, step) = if let Some(message_id) = message_id {
        fields.extend(queue_patch(message_id).map(|(key, value)| (key.into(), value)));
        ("run.queue", QUEUED)
    } else {
        ("run.reserve", RESERVED)
    };
    let change = AuditedChange::Insert {
        collection: RUNS.to_string(),
        record: InsertRecord {
            id: intent.row_id.clone(),
            fields: fields.clone(),
        },
    };
    match commit_row(store, intent, change, action, step) {
        Ok(()) => Ok(Some(StoredRecord {
            id: intent.row_id.clone(),
            version: 1,
            fields,
        })),
        Err(error) if error.code == ErrorCode::Conflict => Ok(None),
        Err(error) => Err(error),
    }
}

enum Advance {
    Done(StoredRecord),
    Stale,
}

fn advance(
    store: &dyn StorePort,
    intent: &Intent,
    row: &StoredRecord,
    patch: &[(&str, JsonValue)],
    action: &str,
) -> Result<Advance, WeftonError> {
    let mut next = row.clone();
    for (key, value) in patch {
        next.fields.insert((*key).to_string(), value.clone());
    }
    let step = text_field(&next, "step").unwrap_or(RESERVED).to_string();

    let change = AuditedChange::Replace {
        collection: RUNS.to_string(),
        record: next.clone(),
    };
    match commit_row(store, intent, change, action, &step) {
        Ok(()) => {
            next.version = row.version + 1;
            Ok(Advance::Done(next))
        }
        Err(error) if error.code == ErrorCode::Conflict => Ok(Advance::Stale),
        Err(error) => Err(error),
    }
}

fn start_of(record: &StoredRecord, intent: &Intent) -> Result<RunStart, WeftonError> {
    let field = |key: &str| {
        text_field(record, key).map(str::to_string).ok_or_else(|| {
            dispatch_error(
                ErrorCode::IntegrityFailure,
                format!("stored run record has no {key}"),
                Some("run_record_invalid"),
            )
        })
    };
    Ok(RunStart {
        run_id: field("runId")?,
        request_message_id: field("requestMessageId")?,
        agent_id: intent.agent_id.clone(),
        project_id: intent.project_id.clone(),
        task_id: text_field(record, "taskId").map(str::to_string),
        request_id: intent.request_id.clone(),
        task_changed: record.fields.get("taskAssign") == Some(&JsonValue::Bool(true)),
        assignee: text_field(record, "expectedOwner").map(str::to_string),
    })
}

enum Pass {
    Started(RunStart),
    Stale,
}

fn pass(
    sender: &dyn RequestSender,
    store: &dyn StorePort,
    intent: &Intent,
    row: &StoredRecord,
) -> Result<Pass, WeftonError> {
    let mut row = row.clone();
    if text_field(&row, "taskId").is_none() && intent.task_assign {
        let id = sender
            .ensure_task(&RequestTask {
                tier: intent.task_tier.map(str::to_owned),
                dispatch_brief: intent.routing.is_some(),
                project_id: intent.project_id.clone(),
                actor: intent.actor.into(),
                description: intent.text.into(),
                source_id: intent.idempotency_key(),
                assignee: intent.agent_id.clone(),
                files: intent.files.clone(),
            })
            .map_err(|mut error| {
                error.message = format!(
                    "task creation failed; request remains reserved: {}",
                    error.message
                );
                error
                    .details
                    .insert("requestId".to_string(), text_value(&intent.request_id));
                error
                    .details
                    .insert("projectId".to_string(), text_value(&intent.project_id));
                error
            })?;
        if id.is_empty() {
            return Err(dispatch_error(
                ErrorCode::IntegrityFailure,
                "task create returned no id",
                Some("task_create_no_id"),
            ));
        }
        match advance(
            store,
            intent,
            &row,
            &[("taskId", text_value(&id)), ("step", text_value(STEP_TASK))],
            "run.task",
        )? {
            Advance::Done(next) => row = next,
            Advance::Stale => return Ok(Pass::Stale),
        }
    }
    let planned = match text_field(&row, "requestMessageId") {
        Some(id) => id.to_string(),
        None => {
            let id = new_text_id("msg")?;
            let epoch = match row.fields.get("ownerEpoch") {
                Some(epoch) => epoch.clone(),
                None => transfer::zero(),
            };
            match advance(
                store,
                intent,
                &row,
                &[
                    ("ownerEpoch", epoch),
                    ("requestMessageId", text_value(&id)),
                    ("step", text_value(STEP_PLANNED)),
                ],
                "run.plan",
            )? {
                Advance::Done(next) => row = next,
                Advance::Stale => return Ok(Pass::Stale),
            }
            id
        }
    };
    let mut message_id = planned.clone();
    if !sender.message_exists(&intent.project_id, &planned)? {
        let request = RequestSend {
            use_task_brief: intent.use_task_brief,
            dispatch_decision: intent.dispatch_decision,
            owner_epoch: wefton_messages::task_lifecycle::owner_epoch(
                row.fields.get("ownerEpoch"),
            )?,
            routing: intent.routing.map(str::to_owned),
            project_id: intent.project_id.clone(),
            from: intent.from.clone(),
            to: intent.agent_id.clone(),
            task_id: text_field(&row, "taskId").map(str::to_string),
            task_assign: intent.task_assign,
            text: if intent.use_task_brief {
                "Read the stored task brief.".into()
            } else {
                intent.text.into()
            },
            idempotency_key: intent.idempotency_key(),
            message_id: planned,
            context: intent.context.clone(),
            actor: intent.actor.into(),
            named_choice: intent.named_choice.clone(),
        };
        message_id = match &intent.binding {
            Some(binding) => sender.enqueue_dispatch(&request, binding)?,
            None => sender.send(&request)?,
        };
    }
    match advance(store, intent, &row, &queue_patch(&message_id), "run.queue")? {
        Advance::Done(queued) => Ok(Pass::Started(start_of(&queued, intent)?)),
        Advance::Stale => Ok(Pass::Stale),
    }
}

const MAX_PASSES: usize = 6;

fn complete(
    sender: &dyn RequestSender,
    store: &dyn StorePort,
    intent: &Intent,
    first: StoredRecord,
) -> Result<RunStart, WeftonError> {
    let mut row = first;
    for _ in 0..MAX_PASSES {
        if text_field(&row, "status") != Some(RESERVED) {
            return start_of(&row, intent);
        }
        if let Pass::Started(start) = pass(sender, store, intent, &row)? {
            return Ok(start);
        }
        row = store.get(RUNS, &intent.row_id)?.ok_or_else(|| {
            dispatch_error(
                ErrorCode::IntegrityFailure,
                "run reservation disappeared",
                Some("run_record_invalid"),
            )
        })?;
        check_owner(&row, intent)?;
    }
    Err(dispatch_error(
        ErrorCode::Conflict,
        "run reservation keeps changing; retry",
        Some("run_row_changed"),
    ))
}

fn require_live(dispatch: &AgentDispatch, agent_id: &str) -> Result<(), WeftonError> {
    let agent = crate::agent_registry::get_agent(&dispatch._registry, agent_id)?;
    if agent.status == crate::agent_registry::AgentStatus::Retired {
        return Err(dispatch_error(
            ErrorCode::Conflict,
            "the target agent is retired",
            Some("agent_retired"),
        ));
    }
    Ok(())
}

fn not_human() -> WeftonError {
    dispatch_error(
        ErrorCode::Forbidden,
        "ask on this path needs --actor human:<name>; an agent principal is refused",
        Some("ask_actor_not_human"),
    )
}

fn missing_project() -> WeftonError {
    dispatch_error(
        ErrorCode::InvalidInput,
        "an after_settlement ask needs --project <id> / after_settlement 詢問需要 --project <id>。",
        Some("ask_project_missing"),
    )
}

fn dispatcher_only() -> WeftonError {
    dispatch_error(
        ErrorCode::Forbidden,
        "only the project's dispatcher can ask after_settlement / 只有專案調度者可以發起 after_settlement 詢問。",
        Some("ask_dispatcher_only"),
    )
}

fn acting_leader(
    dispatch: &AgentDispatch,
    actor: &str,
    project: Option<&str>,
) -> Result<Option<crate::agent_registry::AgentRecord>, WeftonError> {
    // The person asks without an acting record; a leader or dispatcher
    // agent resolves below (a leader only with its live lease). No live
    // holder is known here, so this answers exactly the person question.
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: None,
    }) {
        return Ok(None);
    }
    let agent = super::granted_agent(&dispatch._registry, actor, "message.send")
        .filter(|agent| {
            matches!(
                agent.role,
                wefton_policy_rules::rbac::AgentRole::Leader
                    | wefton_policy_rules::rbac::AgentRole::Dispatcher
            )
        })
        .ok_or_else(not_human)?;
    // A leader asks as the leader only while it holds the project's live
    // lease; a stale or missing lease is refused before anything is queued.
    if agent.role == wefton_policy_rules::rbac::AgentRole::Leader {
        let holder =
            crate::agent_registry::live_lease_holder(&dispatch._registry, &agent.project_id)?;
        if holder.as_deref() != Some(agent.id.as_str()) {
            // granted_agent already checked the actor's own active seat.
            // Acquire accepts that seat only in its project with no live rival.
            let message = if project.is_some_and(|p| p != agent.project_id) {
                "This seat belongs to another project. Check --project before asking / 此席位屬於其他專案，請先確認 --project 再提問".to_owned()
            } else if holder.is_none() {
                let acquire =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "acquire"])
                        .flag("project", &agent.project_id)
                        .flag("actor", actor);
                format!(
                    "No live leader lease. Run {acquire} and retry / 領導者租約已失效，請執行上述指令後重試"
                )
            } else {
                "This seat cannot take the project lease. Ask a person to check the leader / 此席位無法取得專案租約，請本人確認領導者".to_owned()
            };
            return Err(dispatch_error(
                ErrorCode::Forbidden,
                &message,
                Some("leader_lease_not_live"),
            ));
        }
    }
    Ok(Some(agent))
}

pub(super) fn begin_ask(
    dispatch: &AgentDispatch,
    request: &AskRequest,
) -> Result<RunStart, WeftonError> {
    super::support::validate_ask_request(request)?;

    let acting = acting_leader(dispatch, &request.actor, request.project_id.as_deref())?;
    let sender = dispatch._sender.as_deref().ok_or_else(|| {
        dispatch_error(
            ErrorCode::Unsupported,
            "ask sender is not wired in this build",
            Some("ask_sender_unwired"),
        )
    })?;
    if cfg!(feature = "stall-zero-a")
        && request.kind.as_deref() == Some("after_settlement")
        && let Some(clock) = sender.dispatch_clock()
    {
        let project = request.project_id.as_deref().ok_or_else(missing_project)?;
        if !acting.as_ref().is_some_and(|agent| {
            agent.project_id == project
                && agent.role == wefton_policy_rules::rbac::AgentRole::Dispatcher
        }) {
            return Err(dispatcher_only());
        }
        let store = dispatch._state.project_store(project)?;
        let ledger = wefton_state_ports::stall_zero::DispatchLedger::new(store, project);
        let work = reserve_after_settlement(&ledger, request, project, clock.now())?;
        let outcome = begin_inner(dispatch, request, sender, acting);
        if let Err(error) = outcome {
            return Err(end_after_settlement_refusal(
                &ledger,
                &work,
                clock.now(),
                error,
            ));
        }
        return outcome;
    }
    begin_inner(dispatch, request, sender, acting)
}

fn reserve_after_settlement(
    ledger: &wefton_state_ports::stall_zero::DispatchLedger<'_>,
    request: &AskRequest,
    project: &str,
    now: std::time::SystemTime,
) -> Result<wefton_contracts::stall_zero::DispatchV1, WeftonError> {
    use wefton_contracts::stall_zero::{
        ADMISSION_MAX_MS, DispatchOrigin, DispatchPhase, DispatchV1,
    };
    let created_at = dispatch_ms(now)?;
    let mut fields = vec![
        text_value(&request.agent),
        text_value(&request.text),
        request.task.as_deref().map_or(JsonValue::Null, text_value),
        request.from.as_deref().map_or(JsonValue::Null, text_value),
        request.model.as_deref().map_or(JsonValue::Null, text_value),
        request
            .effort
            .as_deref()
            .map_or(JsonValue::Null, text_value),
        JsonValue::Bool(request.write),
        JsonValue::Bool(request.task_assign),
    ];
    if let Some(routing) = &request.routing {
        fields.push(text_value(routing));
    }
    if let Some(context) = &request.context {
        let context = match context {
            ContextPolicy::Continue => "continue",
            ContextPolicy::Compact => "compact",
            ContextPolicy::Fresh => "new",
        };
        fields.push(JsonValue::Object(
            [("context".into(), text_value(context))].into(),
        ));
    }
    let (_, intent_digest) =
        wefton_foundation::core_error::canonical_body_digest(&JsonValue::Array(fields))?;
    ledger.reserve(
        DispatchV1 {
            project: project.into(),
            dispatch_id: new_text_id("dispatch")?,
            request_id: request.request_id.clone().ok_or_else(not_human)?,
            intent_digest,
            requester: request.actor.clone(),
            target: request.agent.clone(),
            task_id: request.task.clone(),
            message_id: None,
            run_id: None,
            model: request.model.clone(),
            effort: request.effort.clone(),
            parent_id: None,
            origin: DispatchOrigin::AfterSettlement,
            grant_requirement: None,
            created_at,
            admit_by: created_at.saturating_add(ADMISSION_MAX_MS),
            generation: 1,
            phase: DispatchPhase::Reserved,
        },
        Vec::new(),
    )
}

fn dispatch_ms(now: std::time::SystemTime) -> Result<u64, WeftonError> {
    now.duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|value| u64::try_from(value.as_millis()).ok())
        .ok_or_else(|| dispatch_error(ErrorCode::InvalidInput, "invalid dispatch clock", None))
}

fn end_after_settlement_refusal(
    ledger: &wefton_state_ports::stall_zero::DispatchLedger<'_>,
    work: &wefton_contracts::stall_zero::DispatchV1,
    now: std::time::SystemTime,
    mut error: WeftonError,
) -> WeftonError {
    use wefton_contracts::stall_zero::{DispatchPhase, EndClass, TurnEndEvidenceV1};
    use wefton_state_ports::stall_zero::{DispatchFinalizer, FinishChanges};
    let finish = (|| {
        if !ledger
            .read_liveness_snapshot(&work.dispatch_id)?
            .is_some_and(|row| {
                row.dispatch.phase == DispatchPhase::Reserved
                    && row.dispatch.generation == work.generation
            })
        {
            return Ok(());
        }
        let observed_at = dispatch_ms(now)?.max(work.created_at);
        ledger.finish(
            &work.dispatch_id,
            work.generation,
            TurnEndEvidenceV1 {
                agent: None,
                turn_id: None,
                ended_at: observed_at,
                observed_at,
                class: EndClass::Failed,
                reason: "post_settlement_dispatch_refused".into(),
                need: None,
                cleanup: None,
                reply_ref: None,
                result_ref: None,
                turn_outcome: None,
            },
            FinishChanges::default(),
        )?;
        Ok(())
    })();
    if let Err(publish_error) = finish {
        error = publish_error;
    }
    error
        .details
        .insert("dispatchId".into(), text_value(&work.dispatch_id));
    error
}

fn begin_inner(
    dispatch: &AgentDispatch,
    request: &AskRequest,
    sender: &dyn RequestSender,
    acting: Option<crate::agent_registry::AgentRecord>,
) -> Result<RunStart, WeftonError> {
    let agent_id = crate::agent_registry::resolve_agent_id(
        &dispatch._registry,
        request.agent.trim(),
        request.project_id.as_deref(),
    )?;
    let agent = crate::agent_registry::get_agent(&dispatch._registry, &agent_id)?;
    if let Some(project_id) = request.project_id.as_deref()
        && project_id != agent.project_id
    {
        return Err(dispatch_error(
            ErrorCode::NotFound,
            "agent is not in that project",
            Some("agent_not_in_project"),
        ));
    }
    if let Some(leader) = &acting {
        if leader.id == agent_id {
            return Err(dispatch_error(
                ErrorCode::Forbidden,
                "an agent may not ask itself",
                Some("ask_self"),
            ));
        }
        if leader.project_id != agent.project_id {
            return Err(not_human());
        }
    }
    // No worker starts while a hand-over is unfinished: every ask for
    // the task refuses until the same hand-over runs again.
    if let Some(task_id) = request.task.as_deref().filter(|id| !id.trim().is_empty()) {
        let store = dispatch._state.project_store(&agent.project_id)?;
        if let Some(task) = store.get("tasks", task_id)?
            && let Some(JsonValue::Object(carried)) = task.fields.get("carriedWork")
            && matches!(carried.get("state"), Some(JsonValue::String(state)) if state == "pending")
        {
            let from = match carried.get("from") {
                Some(JsonValue::String(from)) => from.clone(),
                _ => "?".to_string(),
            };
            let to = match carried.get("to") {
                Some(JsonValue::String(to)) => to.clone(),
                _ => "?".to_string(),
            };
            return Err(dispatch_error(
                ErrorCode::Conflict,
                format!(
                    "hand-over of this task from {from} to {to} is unfinished; re-run the same hand-over to finish it before asking / 此任務從 {from} 移交給 {to} 未完成；提問前請重跑同一移交完成它"
                ),
                Some("handover_carry_pending"),
            ));
        }
    }
    // The task is read ONCE for the admission check and the gate below:
    // this record serves both, so the two cannot decide on different
    // versions.
    let mut gated: Option<StoredRecord> = None;
    if let Some(dispatcher) = acting
        .as_ref()
        .filter(|acting| acting.role == wefton_policy_rules::rbac::AgentRole::Dispatcher)
    {
        let task_id = request
            .task
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(not_human)?;
        let store = dispatch._state.project_store(&agent.project_id)?;
        let task = store.get("tasks", task_id)?.ok_or_else(not_human)?;
        let from = resolve_from(dispatch, request, &agent.project_id, acting.as_ref())?;
        let from_agent = crate::agent_registry::get_agent(&dispatch._registry, &from).ok();
        let leader = wefton_feature_ports::agents::AgentService::current_leader(
            &*dispatch._registry,
            &agent.project_id,
        )?;
        let proof = transfer::AskProof {
            actor: &request.actor,
            from: &from,
            leader_id: leader.as_deref(),
            dispatch_origin: request.kind.as_deref() == Some("dispatch"),
        };
        let from_role = from_agent.as_ref().map(|from| &from.role);
        let may = transfer::ask_may_change_task(&task, &agent_id, &agent.role, from_role, &proof);
        // The table without actor authority: a dispatcher-typed give-out is
        // words only (the gate downgrades it and the answer names the
        // DISPATCH line), not refused. Anything the table refuses stays
        // refused.
        let table = transfer::ask_may_change_task(
            &task,
            &agent_id,
            &agent.role,
            from_role,
            &proof.granted(),
        );
        let project_ok = text_field(&task, "projectId") == Some(agent.project_id.as_str());
        let unassigned = text_field(&task, "assignee")
            .filter(|seat| !seat.is_empty())
            .is_none();
        let follow_up = may
            && request.task_assign
            && from == dispatcher.id
            && project_ok
            && text_field(&task, "state") == Some("ASSIGNED")
            && text_field(&task, "dispatchedBy") == Some(dispatcher.id.as_str())
            && text_field(&task, "assignee") == Some(agent_id.as_str());
        // The dispatcher typing `agent ask` itself gives out nothing: the
        // ask goes through as words, and the transfer can only agree,
        // because it asks the same one question. (A dispatcher that also
        // holds the live leader lease gives out for real, through `give_out`.)
        let give_out =
            may && unassigned && request.task_assign && from == dispatcher.id && project_ok;
        let words_only = table
            && !may
            && unassigned
            && request.task_assign
            && from == dispatcher.id
            && project_ok;
        if !follow_up && !give_out && !words_only {
            return Err(not_human());
        }
        gated = Some(task);
    }
    let project_id = agent.project_id.clone();
    let request_id = match request.request_id.as_deref() {
        Some(id) if !id.trim().is_empty() => id.to_string(),
        _ => new_text_id("req")?,
    };
    let store = dispatch._state.project_store(&project_id)?;
    let binding = if cfg!(feature = "stall-zero-a") {
        wefton_state_ports::stall_zero::DispatchLedger::new(store, &project_id).lookup(
            &request.actor,
            &wefton_contracts::stall_zero::DispatchSelector::RequestId(request_id.clone()),
        )?
    } else {
        None
    };
    if binding.is_none() {
        check_ask_request_id(&project_id, &request_id)?;
    }
    let mut intent = Intent {
        actor: &request.actor,
        text: &request.text,
        routing: request.routing.as_deref(),
        context: request.context.clone(),
        write: request.write && agent.role != wefton_policy_rules::rbac::AgentRole::Integrator,
        task_assign: request.task_assign,
        task_tier: request.task_tier.as_deref(),
        use_task_brief: request.kind.as_deref() == Some("task_brief"),
        dispatch_decision: request.context.is_some()
            && matches!(
                request.kind.as_deref(),
                Some("after_settlement" | "dispatch_decision")
            )
            && acting.as_ref().is_some_and(|agent| {
                agent.role == wefton_policy_rules::rbac::AgentRole::Dispatcher
            }),
        model: request
            .model
            .clone()
            .or(binding.as_ref().and(agent.model_id)),
        effort: request
            .effort
            .clone()
            .or(binding.as_ref().and(agent.effort)),
        named_choice: request.named_choice.clone(),
        files: request.files.clone(),
        ask_options: Some(ask_options(request)),
        row_id: binding.as_ref().map_or_else(
            || reservation_id(&project_id, &request_id),
            |binding| binding.dispatch_id.clone(),
        ),
        binding,
        named_task: request.task.clone().filter(|task| !task.trim().is_empty()),
        agent_id,
        project_id,
        request_id,
        from: String::new(),
        dispatch_origin: request.kind.as_deref() == Some("dispatch"),
    };

    let mut existing = store.get(RUNS, &intent.row_id)?;
    let mut update_task_fields = false;
    let resolved_brief;
    let replay_named = existing
        .as_ref()
        .is_some_and(|row| intent.named_task.is_some() && text_field(row, "taskId").is_some());
    if replay_named {
        // A replayed ask for a named task keeps the identity it was first
        // given: the gate below only decides for new asks and must not
        // re-derive a stored choice after the task changed hands or
        // states. Any other shape still compares the request's own
        // choice, so a retry that flips it is refused as before.
        if request.kind.as_deref() == Some("task_brief") {
            let task = match gated.take() {
                Some(task) => task,
                None => transfer::load(
                    store,
                    &intent,
                    intent.named_task.as_deref().expect("named replay"),
                )?,
            };
            resolved_brief = task_brief(&task, &request.text)?;
            intent.text = &resolved_brief;
        }
        if let Some(JsonValue::Bool(stored)) = existing
            .as_ref()
            .and_then(|row| row.fields.get("taskAssign"))
        {
            intent.task_assign = *stored;
        }
    } else if let Some(task_id) = intent.named_task.clone() {
        // The admission check's read when it ran, else the gate's own read:
        // one record for the whole decision, reused by the transfer as its
        // baseline. A read error fails the ask; it is never a "no".
        let task = match gated.take() {
            Some(task) => task,
            None => transfer::load(store, &intent, &task_id)?,
        };
        wefton_messages::task_lifecycle::check_turn_budget(
            dispatch._state.store(),
            &intent.project_id,
            &task,
            &intent.agent_id,
        )?;
        // The one decision lives in `transfer::ask_may_change_task`, with
        // the actor authority inside it. Who asks matters only for work with
        // no assignee yet; otherwise anybody may ask the seat that holds it.
        if intent.task_assign {
            let unassigned = text_field(&task, "assignee")
                .filter(|seat| !seat.is_empty())
                .is_none();
            let open = matches!(
                text_field(&task, "state"),
                Some("READY" | "ASSIGNED" | "IN_PROGRESS" | "PENDING")
            );
            let from_agent = if unassigned && open {
                let from_id = resolve_from(dispatch, request, &intent.project_id, acting.as_ref())?;
                let role_agent = crate::agent_registry::get_agent(&dispatch._registry, &from_id)?;
                Some((from_id, role_agent))
            } else {
                None
            };
            // The live leader the transfer will ask about; resolved here so
            // the gate and the transfer start from the same authority.
            let leader = if unassigned && open {
                wefton_feature_ports::agents::AgentService::current_leader(
                    &*dispatch._registry,
                    &intent.project_id,
                )?
            } else {
                None
            };
            let proof = transfer::AskProof {
                actor: &request.actor,
                from: from_agent
                    .as_ref()
                    .map_or("", |(from_id, _)| from_id.as_str()),
                leader_id: leader.as_deref(),
                dispatch_origin: intent.dispatch_origin,
            };
            if !transfer::ask_may_change_task(
                &task,
                &intent.agent_id,
                &agent.role,
                from_agent.as_ref().map(|(_, from)| &from.role),
                &proof,
            ) {
                intent.task_assign = false;
            }
        }
        if request.kind.as_deref() == Some("task_brief") {
            resolved_brief = task_brief(&task, &request.text)?;
            intent.text = &resolved_brief;
        }
        let changes_brief = intent.use_task_brief && stored_brief(&task.fields).is_none();
        let may_set_task_fields = (changes_brief
            || (intent.task_assign && intent.task_tier.is_some()))
            && (intent.dispatch_origin
                || match &acting {
                    None => true,
                    Some(actor) => {
                        wefton_feature_ports::agents::AgentService::current_leader(
                            &*dispatch._registry,
                            &intent.project_id,
                        )?
                        .as_deref()
                            == Some(actor.id.as_str())
                    }
                });
        if let Some(tier) = intent.task_tier {
            if !intent.task_assign || !may_set_task_fields {
                return Err(dispatch_error(
                    ErrorCode::Conflict,
                    "--tier requires authority to assign this task / --tier 須有權指派此任務",
                    Some("ask_tier_not_applied"),
                ));
            }
            if !intent.dispatch_origin
                && task.fields.contains_key("reviewPlan")
                && text_field(&task, "tier") != Some(tier)
            {
                return Err(dispatch_error(
                    ErrorCode::Conflict,
                    "An existing review plan fixes this task's tier / 既有審查計畫已指定任務等級",
                    Some("ask_tier_review_planned"),
                ));
            }
        }
        if may_set_task_fields {
            // Resolve the sender and check the target before changing the task.
            require_live(dispatch, &intent.agent_id)?;
            intent.from = resolve_from(dispatch, request, &intent.project_id, acting.as_ref())?;
            update_task_fields = true;
        } else if changes_brief {
            return Err(missing_brief());
        }
        gated = Some(task);
    }
    for _ in 0..2 {
        if let Some(row) = existing {
            check_owner(&row, &intent)?;
            let stored_from = text_field(&row, "from").unwrap_or_default().to_string();
            if named_from(request).is_some()
                && resolve_from(dispatch, request, &intent.project_id, acting.as_ref())?
                    != stored_from
            {
                return Err(reused());
            }
            intent.from = stored_from;
            if text_field(&row, "status") != Some(RESERVED) {
                return start_of(&row, &intent);
            }
            require_live(dispatch, &intent.agent_id)?;
            let row = transfer::resume(dispatch, store, &intent, row)?;
            return complete(sender, store, &intent, row);
        }
        require_live(dispatch, &intent.agent_id)?;
        if intent.from.is_empty() {
            intent.from = resolve_from(dispatch, request, &intent.project_id, acting.as_ref())?;
        }
        // Name resolution passes an unknown reference through. Check the
        // resolved id in this project before a new reservation binds it.
        // Replays above keep the original sender even after retirement.
        if named_from(request).is_some()
            && !store.get("agents", &intent.from)?.is_some_and(|sender| {
                text_field(&sender, "projectId") == Some(intent.project_id.as_str())
                    && matches!(text_field(&sender, "status"), Some("IDLE" | "BUSY"))
            })
        {
            return Err(dispatch_error(
                ErrorCode::InvalidInput,
                "--from must name a live agent in this project / --from 須指定此專案中尚未退役的代理",
                Some("ask_sender_unresolved"),
            ));
        }
        let reserved = if update_task_fields {
            let result = wefton_state_ports::store::project_command(
                store,
                &intent.project_id,
                false,
                || {
                    let task = set_task_fields(store, gated.clone().expect("named task"), &intent)?;
                    // A lost reservation must roll back the bundled task edit.
                    transfer::reserve(dispatch, store, &intent, Some(&task))?.ok_or_else(reused)
                },
            );
            match result {
                Ok(row) => Some(row),
                // The winner can also have advanced the task version. Only
                // replay a real run, through the same owner and sender checks.
                Err(error) if error.code == ErrorCode::Conflict => {
                    existing = store.get(RUNS, &intent.row_id)?;
                    if existing.is_none() {
                        return Err(error);
                    }
                    continue;
                }
                Err(error) => return Err(error),
            }
        } else {
            transfer::reserve(dispatch, store, &intent, gated.as_ref())?
        };
        match reserved {
            Some(row) => return complete(sender, store, &intent, row),
            None => existing = store.get(RUNS, &intent.row_id)?,
        }
    }
    Err(dispatch_error(
        ErrorCode::Conflict,
        "run reservation keeps changing; retry",
        Some("run_row_changed"),
    ))
}

#[path = "review_queue.rs"]
mod review_queue;
pub(super) use review_queue::*;

pub(super) struct DispatchSender {
    pub(super) legacy: std::sync::Arc<dyn RequestSender>,
    pub(super) state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(super) agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    pub(super) review: std::sync::Arc<dyn wefton_feature_ports::review::ReviewService>,
    pub(super) clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

impl RequestSender for DispatchSender {
    fn ensure_task(&self, request: &RequestTask) -> Result<String, WeftonError> {
        self.legacy.ensure_task(request)
    }

    fn message_exists(&self, project: &str, id: &str) -> Result<bool, WeftonError> {
        self.legacy.message_exists(project, id)
    }

    fn send(&self, request: &RequestSend) -> Result<String, WeftonError> {
        self.legacy.send(request)
    }

    fn dispatch_clock(&self) -> Option<&dyn wefton_execution_ports::clock::ClockPort> {
        Some(self.clock.as_ref())
    }

    fn enqueue_dispatch(
        &self,
        request: &RequestSend,
        binding: &wefton_contracts::stall_zero::DispatchV1,
    ) -> Result<String, WeftonError> {
        use wefton_contracts::proto_vocab::MessageType;
        use wefton_messages::{
            msg_send::{SendRequest, enqueue_ask, message_sender},
            project_scope::scope_via_project_store,
            task_lifecycle::task_lifecycle,
        };
        let state = scope_via_project_store(&self.state, &request.project_id)?;
        let tasks = task_lifecycle(
            state.clone(),
            self.agents.clone(),
            self.review.clone(),
            self.clock.clone(),
        )
        // The project's repository is recorded in the root store.
        .with_report_root(self.state.clone());
        let sender = message_sender(state, self.agents.clone(), tasks, self.clock.clone())
            .with_ask_epoch(request.owner_epoch)
            .with_ask_choice(&request.named_choice);
        let queued = enqueue_ask(
            &sender,
            &SendRequest {
                project_id: request.project_id.clone(),
                from: request.from.clone(),
                to: request.to.clone(),
                message_type: if request.task_assign {
                    MessageType::TaskAssign
                } else {
                    MessageType::Question
                },
                body: request.body(),
                task_id: request.task_id.clone(),
                response_required: true,
                idempotency_key: request.idempotency_key.clone(),
                priority: None,
                context_policy: request.context.clone(),
                actor: request.actor.clone(),
            },
            &request.message_id,
            binding,
        )?;
        Ok(queued.record.id)
    }
}

impl RequestSend {
    pub(super) fn body(&self) -> BTreeMap<String, JsonValue> {
        let mut fields = BTreeMap::from([("text".into(), text_value(&self.text))]);
        if self.use_task_brief {
            fields.insert("useStoredTaskBrief".into(), JsonValue::Bool(true));
        }
        if self.dispatch_decision {
            fields.insert("dispatchDecision".into(), JsonValue::Bool(true));
        }
        if let Some(routing) = &self.routing {
            fields.insert("routing".into(), text_value(routing));
        }
        fields
    }
}
