mod dispatch_enqueue;
use dispatch_enqueue::check_dispatch_replay;
pub use dispatch_enqueue::enqueue_dispatch;
pub(crate) use dispatch_enqueue::send_actionable_envelope;

#[path = "msg_query/decode.rs"]
pub mod message_time;

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use wefton_contracts::proto_envelope::Envelope;
use wefton_contracts::proto_vocab::{ContextPolicy, DeliveryState, MessagePriority, MessageType};
use wefton_contracts::stall_zero::DispatchV1;
use wefton_state_ports::stall_zero::DispatchLedger;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

const MESSAGES: &str = "messages";
const MESSAGE_ARCHIVE: &str = "messages-archive";
const TASKS: &str = "tasks";
const IDEMPOTENCY_WINDOW_MILLIS: u64 = 604_800_000;

#[derive(Clone)]
pub struct MessageSender {
    planned_epoch: Option<u64>,
    planned_choice: wefton_state_ports::stall_zero::ModelFlags,
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _tasks: crate::task_lifecycle::TaskLifecycle,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

impl MessageSender {
    pub fn with_ask_choice(mut self, choice: &wefton_state_ports::stall_zero::ModelFlags) -> Self {
        self.planned_choice = choice.clone();
        self
    }

    pub fn with_ask_epoch(mut self, epoch: u64) -> Self {
        self.planned_epoch = Some(epoch);
        self
    }
}

pub fn message_sender(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _tasks: crate::task_lifecycle::TaskLifecycle,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::msg_send::MessageSender {
    MessageSender {
        planned_epoch: None,
        planned_choice: Default::default(),
        _state,
        _agents,
        _tasks,
        _clock,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessageRecord {
    pub envelope: wefton_contracts::proto_envelope::Envelope,
    pub id: String,
    pub seq: u64,
    pub delivery_state: wefton_contracts::proto_vocab::DeliveryState,
    pub queued_at: std::time::SystemTime,
    pub outcome: Option<String>,
}

#[derive(Clone, PartialEq)]
pub struct SendRequest {
    pub project_id: String,
    pub from: String,
    pub to: String,
    pub message_type: wefton_contracts::proto_vocab::MessageType,
    pub body: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    pub task_id: Option<String>,
    pub response_required: bool,
    pub idempotency_key: String,
    pub priority: Option<wefton_contracts::proto_vocab::MessagePriority>,
    pub context_policy: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerSkipReason {
    NotSteerable,
    IneligibleSender,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendSteerStatus {
    Queued,
    Pending,
    Injected,
    NotRunning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendSteer {
    pub status: crate::msg_send::SendSteerStatus,
    pub reason: Option<crate::msg_send::SteerSkipReason>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SendResult {
    pub record: crate::msg_send::MessageRecord,
    pub steer: Option<crate::msg_send::SendSteer>,
    pub warnings: Vec<String>,
}

impl std::fmt::Debug for SendRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendRequest")
            .field("project_id", &self.project_id)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("message_type", &self.message_type)
            .field("body", &format_args!("<redacted>"))
            .field("task_id", &self.task_id)
            .field("response_required", &self.response_required)
            .field("idempotency_key", &self.idempotency_key)
            .field("priority", &self.priority)
            .field("context_policy", &self.context_policy)
            .field("actor", &self.actor)
            .finish()
    }
}

pub fn idempotency_window_ms() -> u64 {
    IDEMPOTENCY_WINDOW_MILLIS
}

pub fn send_message(
    sender: &crate::msg_send::MessageSender,
    request: &crate::msg_send::SendRequest,
) -> Result<crate::msg_send::SendResult, wefton_foundation::core_error::WeftonError> {
    send_message_inner(sender, request, None, None, None, false)
}

pub fn send_message_with_id(
    sender: &crate::msg_send::MessageSender,
    request: &crate::msg_send::SendRequest,
    message_id: &str,
) -> Result<crate::msg_send::SendResult, wefton_foundation::core_error::WeftonError> {
    if message_id.trim().is_empty() {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "message id must be a non-empty string".to_string(),
        ));
    }
    send_message_inner(sender, request, None, Some(message_id), None, false)
}

pub fn enqueue_ask(
    sender: &MessageSender,
    request: &SendRequest,
    message_id: &str,
    binding: &DispatchV1,
) -> Result<SendResult, WeftonError> {
    let bound = crate::message_service::bind_ask_dispatch(
        sender._state.as_ref(),
        request,
        message_id,
        binding,
    )?;
    send_message_inner(sender, request, None, Some(message_id), Some(&bound), false)
}

pub(crate) fn send_envelope(
    sender: &MessageSender,
    input: &wefton_contracts::proto_envelope::EnvelopeInput,
) -> Result<Envelope, WeftonError> {
    send_envelope_bound(sender, input, None, false)
}

pub fn send_required_check_notice(
    sender: MessageSender,
    input: &wefton_contracts::proto_envelope::EnvelopeInput,
    owner_epoch: u64,
    dispatch_work: bool,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::notice_policy::{NoticeRoute, accept_notice_delivery, classify};

    let sender = sender.with_ask_epoch(owner_epoch);
    if matches!(classify(&input.body), NoticeRoute::User(_)) {
        accept_notice_delivery(send_envelope_bound(&sender, input, None, true)).map(|_| ())
    } else if dispatch_work {
        send_actionable_envelope(&sender, input, None).map(|_| ())
    } else {
        send_envelope(&sender, input).map(|_| ())
    }
}

pub(crate) fn send_envelope_bound(
    sender: &MessageSender,
    input: &wefton_contracts::proto_envelope::EnvelopeInput,
    dispatch: Option<&DispatchV1>,
    notice: bool,
) -> Result<Envelope, WeftonError> {
    let state = crate::project_scope::scoped_state(&sender._state, &input.project_id)?;
    let scoped = MessageSender {
        _tasks: sender._tasks.scoped(&input.project_id)?,
        _state: state,
        ..sender.clone()
    };
    let request = SendRequest {
        project_id: input.project_id.clone(),
        from: input.from.clone(),
        to: input.to.clone(),
        message_type: input.message_type.clone(),
        body: input.body.clone(),
        task_id: input.task_id.clone(),
        response_required: input.response_required.unwrap_or(false),
        idempotency_key: input.idempotency_key.clone(),
        priority: input.priority.clone(),
        context_policy: input.context_policy.clone(),
        actor: format!("agent:{}", input.from),
    };
    let result = send_message_inner(
        &scoped,
        &request,
        Some(input),
        input.message_id.as_deref(),
        dispatch,
        notice,
    )?;
    Ok(result.record.envelope)
}

fn dispatch_binding_conflict() -> WeftonError {
    refuse(
        ErrorCode::Conflict,
        "dispatch and message binding mismatch".into(),
    )
}

#[path = "send_transaction.rs"]
mod send_transaction;
use send_transaction::send_message_inner;
pub(crate) use send_transaction::{give_report_result, pending_result};
pub fn find_message_by_key(
    sender: &crate::msg_send::MessageSender,
    project_id: &str,
    idempotency_key: &str,
) -> Result<Option<crate::msg_send::MessageRecord>, wefton_foundation::core_error::WeftonError> {
    message_by_key(
        sender,
        project_id,
        idempotency_key,
        Some(Duration::from_millis(IDEMPOTENCY_WINDOW_MILLIS)),
    )
}

fn message_by_key(
    sender: &MessageSender,
    project_id: &str,
    idempotency_key: &str,
    max_age: Option<Duration>,
) -> Result<Option<MessageRecord>, WeftonError> {
    let now = sender._clock.now();
    for collection in [MESSAGES, MESSAGE_ARCHIVE] {
        for item in sender._state.store().find_by_fields(
            collection,
            &[
                ("project_id", project_id),
                ("idempotency_key", idempotency_key),
            ],
        )? {
            let record = decode_message(&item)?;
            let inside = max_age.is_none_or(|max| match now.duration_since(record.queued_at) {
                Ok(age) => age <= max,
                Err(_) => true,
            });
            if inside {
                return Ok(Some(record));
            }
        }
    }
    Ok(None)
}

pub fn message_from_record(
    _record: &wefton_state_ports::store::StoredRecord,
) -> Result<crate::msg_send::MessageRecord, wefton_foundation::core_error::WeftonError> {
    let fields = &_record.fields;
    let invalid = || {
        refuse(
            ErrorCode::IntegrityFailure,
            "invalid stored message".to_string(),
        )
    };
    for key in [
        "schema_version",
        "message_id",
        "project_id",
        "from",
        "to",
        "type",
        "idempotency_key",
        "priority",
        "delivery_state",
    ] {
        if !matches!(fields.get(key), Some(JsonValue::String(_))) {
            return Err(invalid());
        }
    }
    for key in [
        "task_id",
        "thread_id",
        "correlation_id",
        "contextPolicy",
        "outcome",
    ] {
        if !matches!(
            fields.get(key),
            None | Some(JsonValue::String(_) | JsonValue::Null)
        ) {
            return Err(invalid());
        }
    }
    if !matches!(fields.get("body"), Some(JsonValue::Object(_)))
        || !matches!(fields.get("response_required"), Some(JsonValue::Bool(_)))
        || parse_message_type(&str_field(fields, "type")).is_none()
        || parse_priority(&str_field(fields, "priority")).is_none()
        || parse_delivery_state(&str_field(fields, "delivery_state")).is_none()
        || opt_field(fields, "contextPolicy")
            .is_some_and(|value| parse_context_policy(&value).is_err())
    {
        return Err(invalid());
    }
    match fields.get("seq") {
        Some(JsonValue::Number(JsonNumber::Unsigned(_))) => {}
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => {}
        _ => return Err(invalid()),
    }
    parse_queued_time(fields.get("queued_at").and_then(|value| match value {
        JsonValue::String(text) => Some(text.as_str()),
        _ => None,
    }))?;
    decode_message(_record).map_err(|_| invalid())
}

pub fn reopen_on_task_assign(
    sender: &crate::msg_send::MessageSender,
    record: &crate::msg_send::MessageRecord,
    actor: &str,
) -> Result<Option<crate::task_lifecycle::TaskRecord>, wefton_foundation::core_error::WeftonError> {
    if record.envelope.project_id.contains('\0') {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "project id must not contain NUL".to_string(),
        ));
    }
    if actor.trim().is_empty() {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "actor must be a non-empty string".to_string(),
        ));
    }
    let Some(task_id) = &record.envelope.task_id else {
        return Ok(None);
    };
    if task_id.trim().is_empty() {
        return Err(refuse(ErrorCode::NotFound, "task not found".to_string()));
    }
    if record.envelope.message_type != MessageType::TaskAssign {
        return Ok(None);
    }
    if record.envelope.project_id.contains(['/', '\\']) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "project id must not contain path separators".to_string(),
        ));
    }
    let mut audit = None;
    let result = wefton_state_ports::store::again_on_conflict(sender._state.store(), |attempt| {
        let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            sender._state.store(),
            &record.envelope.project_id,
        )?;
        reopen_locked(sender, record, actor, attempt, &mut audit)
    })?;
    if let Some(event) = audit {
        sender._state.audit().append(&event, &mut |_| {})?;
    }
    Ok(result)
}

fn dispatcher_assignment(
    sender: &MessageSender,
    task: &wefton_state_ports::store::StoredRecord,
    actor: &str,
    from: &str,
    to: &str,
) -> bool {
    if agent_id_of(actor) != Some(from)
        || str_field(&task.fields, "dispatchedBy") != from
        || str_field(&task.fields, "assignee") != to
        || !matches!(
            str_field(&task.fields, "state").as_str(),
            "ASSIGNED" | "PENDING"
        )
    {
        return false;
    }
    matches!(sender._agents.get_agent(from), Ok(JsonValue::Object(fields))
        if str_field(&fields, "role") == "dispatcher"
            && str_field(&fields, "status") != "RETIRED"
            && str_field(&fields, "projectId") == str_field(&task.fields, "projectId"))
}

fn reopen_locked(
    sender: &MessageSender,
    record: &MessageRecord,
    actor: &str,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
    audit: &mut Option<wefton_state_ports::audit::SanitizedAuditEvent>,
) -> Result<Option<crate::task_lifecycle::TaskRecord>, WeftonError> {
    *audit = None;
    let Some(task_id) = &record.envelope.task_id else {
        return Ok(None);
    };
    if record.envelope.message_type != MessageType::TaskAssign {
        return Ok(None);
    }
    let stored = match sender._state.store().get(TASKS, task_id)? {
        Some(stored) => stored,
        None => return Err(refuse(ErrorCode::NotFound, "task not found".to_string())),
    };
    if !project_field_is(&stored, "projectId", &record.envelope.project_id) {
        return Err(refuse(ErrorCode::NotFound, "task not found".to_string()));
    }
    if !is_human(actor) {
        let leader = sender._agents.current_leader(&record.envelope.project_id)?;
        if (agent_id_of(actor) != leader.as_deref() || leader.is_none())
            && !dispatcher_assignment(
                sender,
                &stored,
                actor,
                &record.envelope.from,
                &record.envelope.to,
            )
        {
            return Err(refuse(
                ErrorCode::Forbidden,
                "only a leader or human may assign a task".to_string(),
            ));
        }
    }
    if stored.fields.contains_key("ownerEpoch") {
        let message = sender
            ._state
            .store()
            .get(MESSAGES, &record.id)?
            .ok_or_else(crate::task_lifecycle::owner_fenced)?;
        check_assignment(sender._state.store(), &message, &record.envelope.to)?;
    }
    let state_text = str_field(&stored.fields, "state");
    match state_text.as_str() {
        "REPORTED" | "ASSIGNED" | "IN_PROGRESS" | "READY" | "PENDING" | "VERIFIED" => {
            let updated_at = crate::msg_send::message_time::format_time(sender._clock.now())
                .ok_or_else(|| {
                    refuse(
                        ErrorCode::InvalidInput,
                        "clock time is out of range".to_string(),
                    )
                })?;
            let mut patch = BTreeMap::new();
            put_state(
                &mut patch,
                if state_text == "REPORTED" {
                    "ASSIGNED"
                } else {
                    &state_text
                },
            );
            put(&mut patch, "blocked", JsonValue::Bool(false));
            put(&mut patch, "updatedAt", JsonValue::String(updated_at));
            let store = sender._state.store();
            let mut updated = stored;
            wefton_contracts::review_wait::end_review_wait(&mut updated.fields);
            updated.fields.extend(patch);
            let mut obligation = None;
            if state_text == "REPORTED" {
                let scope = JsonValue::Object(BTreeMap::from([
                    (
                        "projectId".to_string(),
                        JsonValue::String(record.envelope.project_id.clone()),
                    ),
                    ("taskId".to_string(), JsonValue::String(task_id.clone())),
                ]));
                let mut data = BTreeMap::from([(
                    "messageId".to_string(),
                    JsonValue::String(record.id.clone()),
                )]);
                let key = format!("task.reopened:{task_id}:{}:{}", record.id, updated.version);
                let key = format!(
                    "audit.obligation/{}",
                    key.bytes()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>(),
                );
                let audited = store.protected_audit_batches().is_some();
                if audited {
                    data.insert("outboxKey".into(), JsonValue::String(key.clone()));
                }
                let event = wefton_state_ports::audit::sanitize_audit_event(
                    actor,
                    "task.reopened",
                    &scope,
                    &JsonValue::Null,
                    &JsonValue::Object(data),
                    &wefton_foundation::redact::held_value_registry(),
                )?;
                if audited {
                    obligation = Some(wefton_state_ports::store::AuditObligation {
                        key,
                        after_seq: 0,
                        event,
                    });
                } else {
                    *audit = Some(event);
                }
            }
            if let Some(obligation) = obligation {
                attempt.write(store.commit_audited_at_head(
                    &[wefton_state_ports::store::AuditedChange::Replace {
                        collection: TASKS.into(),
                        record: updated,
                    }],
                    &[obligation],
                ))?;
            } else {
                attempt.write(
                    store.update(TASKS, task_id, Some(updated.version), &mut |_| {
                        Ok(Some(updated.clone()))
                    }),
                )?;
            }
            let reopened = crate::task_lifecycle::get_task(&sender._tasks, task_id)?;
            Ok(Some(reopened))
        }
        "DONE" | "CANCELLED" | "FAILED" => Err(closed_task_error(task_id, &state_text)),
        _ => Ok(None),
    }
}

pub fn parse_context_policy(
    value: &str,
) -> Result<wefton_contracts::proto_vocab::ContextPolicy, wefton_foundation::core_error::WeftonError>
{
    match value {
        "continue" => Ok(ContextPolicy::Continue),
        "compact" => Ok(ContextPolicy::Compact),
        "fresh" => Ok(ContextPolicy::Fresh),
        _ => Err(refuse(
            ErrorCode::InvalidInput,
            "--context must be one of continue, compact, fresh".to_string(),
        )),
    }
}

pub fn may_steer(_context_policy: Option<wefton_contracts::proto_vocab::ContextPolicy>) -> bool {
    match _context_policy {
        None => true,
        Some(ContextPolicy::Continue) => true,
        Some(ContextPolicy::Compact) => false,
        Some(ContextPolicy::Fresh) => false,
    }
}

pub fn sender_may_send_as(_actor: &str, _from: &str) -> bool {
    if _actor.trim().is_empty() {
        return false;
    }
    if is_human(_actor) {
        return true;
    }
    agent_id_of(_actor).is_some_and(|id| id == _from)
}

struct UnwiredTokenSource {
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}
impl wefton_feature_ports::usage_reading::TokenSource for UnwiredTokenSource {
    fn snapshot(
        &self,
        project_id: &str,
    ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
        Ok(wefton_contracts::usage_records::TokenSnapshot {
            project_id: project_id.to_string(),
            contributions: Vec::new(),
            earliest_retained_cursor: None,
            current_cursor: None,
            coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Unavailable,
            reasons: vec!["token_source_not_wired".to_string()],
            observed_at_utc: self.clock.now(),
        })
    }
}

pub fn construct(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    _services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    construct_with_report_checks(_state, _execution, _services, false, false, None, None)
}

pub fn construct_with_dispatches(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), WeftonError> {
    construct_with_report_checks(state, execution, services, true, false, None, None)
}

pub fn construct_with_stall_results(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    dispatches: bool,
) -> Result<(), WeftonError> {
    construct_with_report_checks(state, execution, services, dispatches, true, None, None)
}

pub fn construct_with_report_checks(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    _services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    enabled: bool,
    stall_results: bool,
    checks: Option<crate::message_service::ReportChecks>,
    tokens: Option<std::sync::Arc<dyn wefton_feature_ports::usage_reading::TokenSource>>,
) -> Result<(), WeftonError> {
    let agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService> = _services.clone();
    let tokens = tokens.unwrap_or_else(|| {
        std::sync::Arc::new(UnwiredTokenSource {
            clock: _execution.clock.clone(),
        })
    });
    let tasks = crate::task_lifecycle::task_lifecycle(
        _state.state.clone(),
        agents.clone(),
        _services.clone(),
        _execution.clock.clone(),
    )
    .with_git(_execution.git_run.clone());
    let tasks = if stall_results {
        tasks.with_stall_results()
    } else {
        tasks
    };
    let query =
        crate::msg_query::message_query(_state.state.clone(), agents.clone(), tokens.clone());
    let sender_tasks = crate::task_lifecycle::task_lifecycle(
        _state.state.clone(),
        agents.clone(),
        _services.clone(),
        _execution.clock.clone(),
    )
    .with_git(_execution.git_run.clone());
    let sender = message_sender(
        _state.state.clone(),
        agents.clone(),
        sender_tasks,
        _execution.clock.clone(),
    );
    let waiter_query =
        crate::msg_query::message_query(_state.state.clone(), agents.clone(), tokens);
    let waiter = crate::wait_events::event_waiter(
        _state.state.clone(),
        agents.clone(),
        waiter_query,
        _execution.clock.clone(),
    )
    .with_git(_execution.git_run.clone());
    let settlement = crate::tasks_messages::recovery_settlement::production_settlement(
        _state.state.clone(),
        _execution.clock.clone(),
    );
    let facade = crate::message_service::message_service_facade(
        sender,
        query,
        tasks,
        waiter,
        settlement.clone(),
        agents,
    )
    .with_dispatch_work(enabled)
    .with_report_checks(checks);
    wefton_feature_ports::compose::bind_service_pair(
        _services,
        wefton_feature_ports::compose::BoundService::Messages(std::sync::Arc::new(facade)),
        wefton_feature_ports::compose::BoundService::MessageRecovery(std::sync::Arc::new(
            settlement,
        )),
    )
}

fn closed_task_error(task_id: &str, state: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("task_closed".to_string()),
    );
    details.insert("taskId".to_string(), JsonValue::String(task_id.to_string()));
    details.insert("state".to_string(), JsonValue::String(state.to_string()));
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "task {task_id} is {state} and cannot be reopened with reason task_closed"
        ),
        details,
    }
}

fn sender_mismatch() -> WeftonError {
    let mut error = refuse(
        ErrorCode::Forbidden,
        "an agent may send only as itself with reason message_sender_actor_mismatch".to_string(),
    );
    error.details.insert(
        "reason".to_string(),
        JsonValue::String("message_sender_actor_mismatch".to_string()),
    );
    error
}

fn refuse(code: ErrorCode, message: String) -> WeftonError {
    WeftonError {
        code,
        message,
        details: BTreeMap::new(),
    }
}

fn agent_id_of(actor: &str) -> Option<&str> {
    actor
        .strip_prefix("agent:")
        .filter(|rest| !rest.trim().is_empty())
}

fn is_human(actor: &str) -> bool {
    actor
        .strip_prefix("human:")
        .is_some_and(|rest| !rest.trim().is_empty())
}

fn request_matches_envelope(request: &SendRequest, envelope: &Envelope) -> bool {
    request.from == envelope.from
        && request.to == envelope.to
        && request.message_type == envelope.message_type
        && crate::task_message::comparable(&request.body)
            == crate::task_message::comparable(&envelope.body)
        && request.task_id == envelope.task_id
        && request.priority.clone().unwrap_or(MessagePriority::Normal) == envelope.priority
        && request.response_required == envelope.response_required
        && request.context_policy == envelope.context_policy
}

#[path = "message_codec.rs"]
mod message_codec;
pub(crate) use message_codec::parse_queued_time;
use message_codec::*;
pub use message_codec::{check_assignment, message_fields, message_sequence};
/// Take the next message sequence number of a project from the durable counter,
/// under the same project lock a send holds, so a notice written outside
/// [`send_message`] never shares a number with another message.
pub fn reserve_sequence(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project_id)?;
    let counter = store.get("message-sequences", project_id)?;
    let seq = match &counter {
        // The counter row is the one source; the collection is read only
        // to fill it once when it is missing.
        Some(counter) => message_sequence(counter).checked_add(1),
        None => {
            let highest = store
                .list(MESSAGES, &|record| {
                    project_field_is(record, "project_id", project_id)
                })?
                .iter()
                .map(message_sequence)
                .max()
                .unwrap_or(0);
            highest.checked_add(1)
        }
    }
    .ok_or_else(|| {
        refuse(
            ErrorCode::Conflict,
            "message sequence exhausted".to_string(),
        )
    })?;
    let value = JsonValue::Number(JsonNumber::Unsigned(seq));
    match counter {
        Some(counter) => {
            store.update(
                "message-sequences",
                project_id,
                Some(counter.version),
                &mut |current| {
                    current.fields.insert("seq".to_string(), value.clone());
                    Ok(Some(current.clone()))
                },
            )?;
        }
        None => {
            store.insert(
                "message-sequences",
                &InsertRecord {
                    id: project_id.to_string(),
                    fields: BTreeMap::from([("seq".to_owned(), value)]),
                },
            )?;
        }
    }
    Ok(seq)
}

pub(crate) const MESSAGE_SEQUENCES: &str = "message-sequences";

pub(crate) fn next_message_sequence(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<(u64, Option<StoredRecord>), WeftonError> {
    let counter = store.get(MESSAGE_SEQUENCES, project_id)?;
    // The counter row is the one source; the collection is read only to
    // fill it once when it is missing (the caller writes it back through
    // `reserve_message_sequence`).
    let base = match &counter {
        Some(counter) => message_sequence(counter),
        None => crate::tasks_messages::route_owner::bounded(
            store,
            MESSAGES,
            &|row| project_field_is(row, "project_id", project_id),
            100_000,
        )?
        .iter()
        .map(message_sequence)
        .max()
        .unwrap_or(0),
    };
    let seq = base.checked_add(1).ok_or_else(|| {
        refuse(
            ErrorCode::Conflict,
            "message sequence exhausted".to_string(),
        )
    })?;
    Ok((seq, counter))
}

pub(crate) fn sequence_fields(seq: u64) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq)))])
}

/// Settle a request that could not be sent to the runtime.
pub fn prepare_model_refusal(
    mut message: StoredRecord,
    now: std::time::SystemTime,
) -> Result<wefton_state_ports::store::AuditedChange, WeftonError> {
    let fields = wefton_task_rules::msg_state::transition_delivery(
        &JsonValue::Object(message.fields),
        wefton_contracts::proto_vocab::DeliveryState::Failed,
        Some("model_not_found"),
        now,
    )?;
    let JsonValue::Object(fields) = fields else {
        return Err(refuse(
            ErrorCode::IntegrityFailure,
            "message fields are invalid".into(),
        ));
    };
    message.fields = fields;
    Ok(wefton_state_ports::store::AuditedChange::Replace {
        collection: MESSAGES.into(),
        record: message,
    })
}

/// An informational copy queued in the same commit as the change it reports.
pub fn prepare_info_notice(
    store: &dyn wefton_state_ports::store::StorePort,
    input: wefton_contracts::proto_envelope::EnvelopeInput,
    at: &str,
) -> Result<[wefton_state_ports::store::AuditedChange; 2], WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    let notice = wefton_contracts::proto_envelope::create_envelope(input)?;
    let (seq, counter) = next_message_sequence(store, &notice.project_id)?;
    let fields = sequence_fields(seq);
    let counter = match counter {
        Some(mut record) => {
            record.fields.extend(fields);
            AuditedChange::Replace {
                collection: MESSAGE_SEQUENCES.into(),
                record,
            }
        }
        None => AuditedChange::Insert {
            collection: MESSAGE_SEQUENCES.into(),
            record: InsertRecord {
                id: notice.project_id.clone(),
                fields,
            },
        },
    };
    Ok([
        counter,
        AuditedChange::Insert {
            collection: MESSAGES.into(),
            record: InsertRecord {
                fields: message_fields(&notice, seq, at),
                id: notice.message_id,
            },
        },
    ])
}

pub(crate) fn reserve_message_sequence(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    counter: Option<&StoredRecord>,
    seq: u64,
) -> Result<(), WeftonError> {
    let fields = sequence_fields(seq);
    if let Some(counter) = counter {
        store.update(
            MESSAGE_SEQUENCES,
            project_id,
            Some(counter.version),
            &mut |row| {
                row.fields.extend(fields.clone());
                Ok(Some(row.clone()))
            },
        )?;
    } else {
        store.insert(
            MESSAGE_SEQUENCES,
            &InsertRecord {
                id: project_id.to_owned(),
                fields,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod message_record_tests {
    use super::*;

    #[test]
    fn decode_record_and_reject_missing_body() {
        let envelope = Envelope {
            schema_version: "1.0".to_string(),
            message_id: "m1".to_string(),
            project_id: "p1".to_string(),
            from: "agent:a".to_string(),
            to: "agent:b".to_string(),
            message_type: MessageType::Info,
            body: BTreeMap::new(),
            idempotency_key: "key".to_string(),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: MessagePriority::Normal,
            response_required: false,
            context_policy: None,
        };
        let mut record = StoredRecord {
            id: "stored-id".to_string(),
            version: 1,
            fields: message_fields(&envelope, 3, "1970-01-01T00:00:00.100Z"),
        };
        let decoded = message_from_record(&record).unwrap();
        assert_eq!(decoded.id, "stored-id");
        assert!(decoded.envelope == envelope);
        assert_eq!(decoded.seq, 3);
        assert_eq!(decoded.delivery_state, DeliveryState::Queued);
        assert_eq!(
            decoded.queued_at,
            SystemTime::UNIX_EPOCH + Duration::from_millis(100)
        );
        record.fields.remove("body");
        assert_eq!(
            message_from_record(&record).unwrap_err().code,
            ErrorCode::IntegrityFailure
        );
    }
}
