//! Named assignments reserve the observed owner before planning a message.
//! Never rebase a losing intent onto the winner's assignment.
use super::*;
use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::JsonNumber;
use wefton_messages::task_lifecycle::{next_owner_epoch, owner_epoch};
use wefton_state_ports::store::project_lock::ProjectLock;

fn number(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

pub(super) fn zero() -> JsonValue {
    number(0)
}

/// The gate read's record version, stamped on the run so the under-lock
/// compare and a retry after a crash decide on the same baseline.
pub(super) fn version_stamp(version: u64) -> JsonValue {
    number(version)
}

pub(super) fn epoch(record: &StoredRecord) -> Result<JsonValue, WeftonError> {
    owner_epoch(record.fields.get("ownerEpoch")).map(number)
}

fn changed() -> WeftonError {
    dispatch_error(
        ErrorCode::Conflict,
        "The task changed owner since this ask began. Nothing was moved. / 此詢問開始後任務已更換負責席位；未移轉任何內容。",
        Some("task_owner_changed"),
    )
}

/// The loser of a race is told who holds the task now, so one retry as a
/// question (or a `task hand-over`) names the right seat. The detail is
/// named `holder`, not `assignee`: it is error metadata, not a task write,
/// and the assignee-writer audit only allows the one writer to name that
/// field.
fn changed_to(task: &StoredRecord) -> WeftonError {
    let Some(seat) = text_field(task, "assignee").filter(|seat| !seat.is_empty()) else {
        return changed();
    };
    let mut error = dispatch_error(
        ErrorCode::Conflict,
        format!(
            "The task changed owner since this ask began (now assigned to {seat}). Nothing was moved. / 此詢問開始後任務已更換負責席位（現負責人 {seat}）；未移轉任何內容。"
        ),
        Some("task_owner_changed"),
    );
    error.details.insert("holder".into(), text_value(seat));
    error
}

fn invalid_transfer() -> WeftonError {
    dispatch_error(
        ErrorCode::IntegrityFailure,
        "Cannot verify the transfer data. Nothing was moved. / 無法驗證移轉資料。未移轉任何內容。",
        Some("transfer_data_invalid"),
    )
}

fn busy() -> WeftonError {
    dispatch_error(
        ErrorCode::Conflict,
        "The task's current seat is still working on it. Stop that turn, then ask again. / 此任務的目前席位仍在處理中；請先停止該回合再詢問。",
        Some("transfer_owner_busy"),
    )
}

/// A seat that may hold a task. Workers and researchers do the work; the
/// dispatcher holds a task while it dispatches it. Leaders assign, reviewers
/// review, integrators integrate; they never hold tasks.
pub(super) fn seat_takes_work(role: &wefton_policy_rules::rbac::AgentRole) -> bool {
    matches!(
        role,
        wefton_policy_rules::rbac::AgentRole::Worker
            | wefton_policy_rules::rbac::AgentRole::Researcher
            | wefton_policy_rules::rbac::AgentRole::Dispatcher
    )
}

/// A seat that may give out unassigned work: the leader or the dispatcher.
fn seat_gives_work(role: &wefton_policy_rules::rbac::AgentRole) -> bool {
    matches!(
        role,
        wefton_policy_rules::rbac::AgentRole::Leader
            | wefton_policy_rules::rbac::AgentRole::Dispatcher
    )
}

/// Who runs the ask and with what authority. The admission check, the gate
/// and the transfer all answer through [`ask_may_change_task`], so they
/// cannot disagree again: the gate never promises a give-out the transfer
/// refuses.
pub(super) struct AskProof<'a> {
    /// The claimed actor (`human:<name>` or `agent:<id>`).
    pub actor: &'a str,
    /// The resolved sender seat id.
    pub from: &'a str,
    /// The project's live leader agent id, if it has one now.
    pub leader_id: Option<&'a str>,
    /// The dispatch flow's own ask (`kind: "dispatch"`).
    pub dispatch_origin: bool,
}

impl<'a> AskProof<'a> {
    /// The same ask with actor authority granted: the table shape without
    /// the actor question. The admission check uses it to tell a
    /// dispatcher-typed give-out (words only, with the DISPATCH hint) from
    /// an ask the table refuses.
    pub(super) fn granted(&self) -> AskProof<'a> {
        AskProof {
            actor: "human:ask_admission",
            from: self.from,
            leader_id: self.leader_id,
            dispatch_origin: self.dispatch_origin,
        }
    }
}

/// Whether the actor may give out unassigned work: the transfer's own
/// question. A person may; the live leader may; anybody else, including a
/// dispatcher seat typing `agent ask` itself, may not (a DISPATCH line in
/// its turn does that, through the host). The sender binding is part of it,
/// so a worker sending as the leader is words only instead of a refused
/// transfer.
fn giver_may_give(proof: &AskProof) -> bool {
    wefton_messages::msg_send::sender_may_send_as(proof.actor, proof.from)
        && (wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: proof.actor,
            leader_id: proof.leader_id,
        }) || proof.leader_id == Some(proof.from))
}

/// The one decision whether an ask may change a task. An ask is a question
/// or an order about a task:
///
/// | the task has | asked by | the asked seat | what the ask does |
/// | no assignee, open | a person, the live leader, or the host carrying out a DISPATCH line | a worker seat | gives it the task, as on main |
/// | no assignee, open | the same | a reviewer or a seat that does not take work | words only |
/// | no assignee | any other seat | any | words only |
/// | no assignee, open | a dispatcher seat typing `agent ask` itself | any | words only, naming the DISPATCH line |
/// | an assignee | anybody | that seat | as on main |
/// | an assignee | anybody | another seat | words only |
/// | closed, done, dropped | anybody | any | words only |
///
/// Open is READY, ASSIGNED, IN_PROGRESS or PENDING. PENDING waits on
/// dependencies: the ask may name the seat, and the turn stays held until
/// the predecessor is done. REPORTED waits on review, so it is not given out.
/// The dispatch flow's own
/// ask (`kind: "dispatch"` from `dispatch launch`) is the blessed move and
/// keeps the transfer rules below (state allow-list, idle seat, epoch fence);
/// moving assigned work between seats is otherwise done by `task hand-over`.
/// `from_role` is needed only for unassigned open work; `None` fails closed
/// to words only.
pub(super) fn ask_may_change_task(
    task: &StoredRecord,
    seat: &str,
    asked_role: &wefton_policy_rules::rbac::AgentRole,
    from_role: Option<&wefton_policy_rules::rbac::AgentRole>,
    proof: &AskProof,
) -> bool {
    if proof.dispatch_origin {
        return true;
    }
    if matches!(
        text_field(task, "state"),
        Some("VERIFIED" | "DONE" | "CANCELLED" | "FAILED")
    ) {
        return false;
    }
    let Some(holder) = text_field(task, "assignee").filter(|seat| !seat.is_empty()) else {
        if !matches!(
            text_field(task, "state"),
            Some("READY" | "ASSIGNED" | "IN_PROGRESS" | "PENDING")
        ) {
            return false;
        }
        let Some(from) = from_role else {
            return false;
        };
        if !seat_gives_work(from) {
            return false;
        }
        if !seat_takes_work(asked_role) {
            return false;
        }
        return giver_may_give(proof);
    };
    if holder != seat {
        return false;
    }
    // The assignee's own ask, as on main: REPORTED stays words-only (the
    // review must be re-driven), and a reviewer seat never takes work even
    // when it was handed the task.
    if matches!(text_field(task, "state"), Some("REPORTED")) {
        return false;
    }
    if matches!(asked_role, wefton_policy_rules::rbac::AgentRole::Reviewer) {
        return false;
    }
    true
}

pub(super) fn load(
    store: &dyn StorePort,
    intent: &Intent,
    id: &str,
) -> Result<StoredRecord, WeftonError> {
    store
        .get("tasks", id)?
        .filter(|row| text_field(row, "projectId") == Some(&intent.project_id))
        .ok_or_else(|| {
            dispatch_error(
                ErrorCode::NotFound,
                "Ask task was not found in the selected project. / 在所選專案中找不到詢問的任務。",
                Some("task_not_found"),
            )
        })
}

pub(super) fn reserve(
    dispatch: &AgentDispatch,
    store: &dyn StorePort,
    intent: &Intent,
    gated: Option<&StoredRecord>,
) -> Result<Option<StoredRecord>, WeftonError> {
    let Some(id) = &intent.named_task else {
        return insert_run(store, intent, None, None);
    };
    // The gate's read is the baseline: a second read here would race the
    // gate (it could see a move the gate never decided on and transfer the
    // task back). The under-lock re-read below compares record versions
    // against this baseline.
    let expected = match gated {
        Some(task) => task.clone(),
        None => load(store, intent, id)?,
    };
    if intent.task_assign
        && let Some(JsonValue::Array(history)) = expected.fields.get("handovers")
        && history.iter().any(|item| {
            matches!(item, JsonValue::Object(fields)
            if fields.get("requestId") == Some(&text_value(&intent.request_id)))
        })
    {
        if store.get(RUNS, &intent.row_id)?.is_some() {
            return Ok(None);
        }
        return Err(reused());
    }
    if !intent.task_assign || text_field(&expected, "assignee") == Some(&intent.agent_id) {
        return insert_run(store, intent, None, Some(&expected));
    }
    let _lock = ProjectLock::acquire(store, &intent.project_id)?;
    if store.get(RUNS, &intent.row_id)?.is_some() {
        return Ok(None);
    }
    let task = load(store, intent, id)?;
    // Any write since the gate read moved the record version: the late ask
    // is refused and told who holds the task now. Comparing versions (not
    // owner and epoch) also fences a move that came and went.
    if task.version != expected.version {
        return Err(changed_to(&task));
    }
    let plan = prepare(dispatch, store, intent, task)?;
    let Some(run) = insert_run(store, intent, None, Some(&expected))? else {
        return Ok(None);
    };
    // A handover also queues the ownership notice for the old seat; the
    // store reports that commit once behind the store port.
    let run = plan.commit(store, run)?;
    Ok(Some(run))
}

pub(super) fn resume(
    dispatch: &AgentDispatch,
    store: &dyn StorePort,
    intent: &Intent,
    run: StoredRecord,
) -> Result<StoredRecord, WeftonError> {
    if !intent.task_assign
        || intent.named_task.is_none()
        || text_field(&run, "step") != Some(STEP_TASK)
        || !run.fields.contains_key("expectedEpoch")
        || text_field(&run, "expectedOwner") == Some(&intent.agent_id)
    {
        return Ok(run);
    }
    let _lock = ProjectLock::acquire(store, &intent.project_id)?;
    let current = store
        .get(RUNS, &intent.row_id)?
        .ok_or_else(invalid_transfer)?;
    check_owner(&current, intent)?;
    if current.version != run.version {
        return Ok(current);
    }
    let task = load(
        store,
        intent,
        text_field(&run, "taskId").ok_or_else(invalid_transfer)?,
    )?;
    verify_owner(&task, &run)?;
    let plan = prepare(dispatch, store, intent, task)?;
    let run = plan.commit(store, run)?;
    Ok(run)
}

fn verify_owner(task: &StoredRecord, run: &StoredRecord) -> Result<(), WeftonError> {
    // The run carries the gate read's record version; a retry after a crash
    // or a conflict compares against it.
    if let Some(expected) = run.fields.get("expectedVersion") {
        let stamped = match expected {
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value)) => {
                Some(*value)
            }
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(value)) => {
                u64::try_from(*value).ok()
            }
            _ => None,
        };
        if stamped != Some(task.version) {
            return Err(changed_to(task));
        }
        return Ok(());
    }
    Err(changed_to(task))
}

struct Plan {
    project: String,
    changes: Vec<AuditedChange>,
    audits: Vec<AuditObligation>,
    epoch: JsonValue,
}

impl Plan {
    fn commit(
        mut self,
        store: &dyn StorePort,
        mut run: StoredRecord,
    ) -> Result<StoredRecord, WeftonError> {
        run.fields.insert("step".into(), text_value("transferred"));
        run.fields.insert("ownerEpoch".into(), self.epoch);
        self.changes.push(AuditedChange::Replace {
            collection: RUNS.into(),
            record: run.clone(),
        });
        if let Err(error) = store.commit_audited(&self.changes, &self.audits) {
            if error.code != ErrorCode::Conflict {
                return Err(error);
            }
            // A version conflict can come from any row in the batch.
            let id = text_field(&run, "taskId").ok_or_else(invalid_transfer)?;
            let task = store
                .get("tasks", id)?
                .filter(|row| text_field(row, "projectId") == Some(&self.project))
                .ok_or_else(invalid_transfer)?;
            verify_owner(&task, &run)?;
            return Err(dispatch_error(
                ErrorCode::Conflict,
                "The transfer conflicted with another update. Retry with the same request id. / 移轉與其他更新衝突。請使用相同的請求識別碼重試。",
                Some("transfer_conflict"),
            ));
        }
        run.version += 1;
        Ok(run)
    }
}

fn audit(
    intent: &Intent,
    action: &str,
    mut data: BTreeMap<String, JsonValue>,
) -> Result<AuditObligation, WeftonError> {
    let key = format!(
        "audit.obligation/{}",
        new_text_id("aud")?
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    data.insert("outboxKey".into(), text_value(&key));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        intent.actor,
        action,
        &text_value(&intent.project_id),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

/// Refusal for a transfer the actor may not move. Names the leader and how
/// to ask, like every other `leader_required`.
fn transfer_refused(project_id: &str, holder: Option<String>) -> WeftonError {
    let mut error = dispatch_error(
        ErrorCode::Forbidden,
        format!(
            "transfer needs the project leader or a person / 移交需要專案負責人或本人; {}",
            wefton_policy_rules::lead::ask_leader_hint(holder.as_deref(), Some(project_id))
        ),
        Some("leader_required"),
    );
    error.details.insert(
        "action".to_string(),
        JsonValue::String("transfer".to_string()),
    );
    error.details.insert(
        "projectId".to_string(),
        JsonValue::String(project_id.to_string()),
    );
    error.details.insert(
        "leaderId".to_string(),
        holder.map_or(JsonValue::Null, JsonValue::String),
    );
    error
}

fn prepare(
    dispatch: &AgentDispatch,
    store: &dyn StorePort,
    intent: &Intent,
    mut task: StoredRecord,
) -> Result<Plan, WeftonError> {
    let holder = dispatch._registry.current_leader(&intent.project_id)?;
    // The same one decision the gate used, on the under-lock task: the
    // transfer cannot refuse what the gate allowed unless the live leader
    // changed between the two reads. A raced task never reaches here; the
    // version compare above refused it already, naming the holder.
    let asked = crate::agent_registry::get_agent(&dispatch._registry, &intent.agent_id)?;
    let from_agent = crate::agent_registry::get_agent(&dispatch._registry, &intent.from).ok();
    let proof = AskProof {
        actor: intent.actor,
        from: &intent.from,
        leader_id: holder.as_deref(),
        dispatch_origin: intent.dispatch_origin,
    };
    if !ask_may_change_task(
        &task,
        &intent.agent_id,
        &asked.role,
        from_agent.as_ref().map(|from| &from.role),
        &proof,
    ) {
        return Err(transfer_refused(&intent.project_id, holder));
    }
    require_live(dispatch, &intent.from)?;
    require_live(dispatch, &intent.agent_id)?;
    let old = text_field(&task, "assignee").map(str::to_owned);
    let pending = text_field(&task, "state") == Some("PENDING");
    if !matches!(
        text_field(&task, "state"),
        Some("ASSIGNED" | "IN_PROGRESS" | "REPORTED" | "READY" | "PENDING")
    ) {
        return Err(dispatch_error(
            ErrorCode::InvalidTransition,
            "This task cannot be assigned in its current state. / 此任務目前的狀態不允許指派。",
            Some("transfer_state_invalid"),
        ));
    }
    let clock = dispatch
        ._sender
        .as_ref()
        .and_then(|sender| sender.dispatch_clock())
        .ok_or_else(invalid_transfer)?;
    let at = wefton_messages::msg_send::message_time::format_time(clock.now())
        .ok_or_else(invalid_transfer)?;
    let mut plan = Plan {
        project: intent.project_id.clone(),
        changes: vec![],
        audits: vec![],
        epoch: epoch(&task)?,
    };
    if let Some(old) = &old {
        plan.epoch = next_owner_epoch(task.fields.get("ownerEpoch"))?;
        let entry = BTreeMap::from([
            ("requestId".into(), text_value(&intent.request_id)),
            ("actor".into(), text_value(intent.actor)),
            ("at".into(), text_value(&at)),
            ("fromSeat".into(), text_value(old)),
            ("toSeat".into(), text_value(&intent.agent_id)),
            ("epochFrom".into(), epoch(&task)?),
            ("epochTo".into(), plan.epoch.clone()),
        ]);
        withdraw(store, intent, &task, old, &at, &mut plan)?;
        let mut data = entry.clone();
        data.insert("task".into(), text_value(&task.id));
        plan.audits.push(audit(intent, "ask.transfer", data)?);
        let JsonValue::Array(history) = task
            .fields
            .entry("handovers".into())
            .or_insert_with(|| JsonValue::Array(vec![]))
        else {
            return Err(invalid_transfer());
        };
        history.push(JsonValue::Object(entry));
        let drop_count = history.len().saturating_sub(64);
        if drop_count > 0 {
            history.drain(..drop_count);
            let dropped = owner_epoch(task.fields.get("handoversDropped"))
                .map_err(|_| invalid_transfer())?
                .checked_add(drop_count as u64)
                .ok_or_else(invalid_transfer)?;
            task.fields
                .insert("handoversDropped".into(), number(dropped));
        }
    } else {
        plan.audits.push(audit(
            intent,
            "task.delegate",
            BTreeMap::from([
                ("task".into(), text_value(&task.id)),
                ("agentId".into(), text_value(&intent.agent_id)),
            ]),
        )?);
    }
    let base = dispatch
        ._sender
        .as_ref()
        .ok_or_else(invalid_transfer)?
        .assignee_base(&intent.project_id, &task.id, &intent.agent_id)?;
    let task_mod = task.fields.get("mod").cloned();
    let limit = || {
        wefton_messages::task_lifecycle::project_round_limit(
            dispatch._state.store(),
            &intent.project_id,
            task_mod.as_ref(),
        )
    };
    let cycle =
        wefton_state_ports::assignee::FreshCycle(store, &task.id, &limit, &mut plan.changes);
    wefton_state_ports::assignee::set_holder(
        &mut task.fields,
        &intent.agent_id,
        base,
        Some(cycle),
    )?;
    if old.as_deref().is_some_and(|old| old != intent.agent_id) {
        wefton_state_ports::reminders::arm_handover(&mut task.fields);
    }
    let next_state = if pending { "PENDING" } else { "ASSIGNED" };
    task.fields.extend([
        ("ownerEpoch".into(), plan.epoch.clone()),
        ("state".into(), text_value(next_state)),
        ("assignedAt".into(), text_value(&at)),
        ("updatedAt".into(), text_value(&at)),
        ("blocked".into(), JsonValue::Bool(false)),
        ("dispatchedBy".into(), JsonValue::Null),
    ]);
    plan.changes.push(AuditedChange::Replace {
        collection: "tasks".into(),
        record: task,
    });
    Ok(plan)
}

pub fn check_transfer_idle(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    to: &str,
) -> Result<(), WeftonError> {
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(());
    };
    if text_field(&task, "projectId") != Some(project) {
        return Ok(());
    }
    // No worker starts while a hand-over is unfinished: the ask
    // refuses, and the same hand-over run again finishes it.
    if let Some(JsonValue::Object(carried)) = task.fields.get("carriedWork")
        && matches!(carried.get("state"), Some(JsonValue::String(state)) if state == "pending")
    {
        let from = match carried.get("from") {
            Some(JsonValue::String(from)) => from.as_str(),
            _ => "?",
        };
        let to = match carried.get("to") {
            Some(JsonValue::String(to)) => to.as_str(),
            _ => "?",
        };
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: format!(
                "hand-over of this task from {from} to {to} is unfinished; re-run the same hand-over to finish it before asking / 此任務從 {from} 移交給 {to} 未完成；提問前請重跑同一移交完成它"
            ),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("handover_carry_pending".to_string()),
            )]),
        });
    }
    if let Some(old) = text_field(&task, "assignee")
        && old != to
    {
        ensure_idle(store, project, &task, old)?;
    }
    Ok(())
}

fn ensure_idle(
    store: &dyn StorePort,
    project: &str,
    task: &StoredRecord,
    old: &str,
) -> Result<(), WeftonError> {
    let agent = store.get("agents", old)?;
    let live = agent
        .as_ref()
        .and_then(|agent| match agent.fields.get("currentTurn") {
            Some(JsonValue::Object(turn)) => turn.get("messageId"),
            _ => None,
        });
    let running = store.get("runner-running", &format!("{}:{old}", project))?;
    let runner = running.as_ref().and_then(|r| text_field(r, "message_id"));
    let occupied = store.list("messages", &|row| {
        text_field(row, "project_id") == Some(project)
            && text_field(row, "task_id") == Some(&task.id)
            && text_field(row, "to") == Some(old)
            && (live == Some(&text_value(&row.id))
                || runner == Some(&row.id)
                || (text_field(row, "type") == Some("TASK_ASSIGN")
                    && matches!(
                        text_field(row, "delivery_state"),
                        Some("ROUTED" | "INJECTED")
                    )))
    })?;
    if !occupied.is_empty() {
        return Err(busy());
    }
    Ok(())
}

fn withdraw(
    store: &dyn StorePort,
    intent: &Intent,
    task: &StoredRecord,
    old: &str,
    at: &str,
    plan: &mut Plan,
) -> Result<(), WeftonError> {
    ensure_idle(store, &intent.project_id, task, old)?;
    let mut scanned = 0;
    for mut row in store.list("messages", &|row| {
        text_field(row, "project_id") == Some(&intent.project_id)
    })? {
        scanned = scanned.max(wefton_messages::msg_send::message_sequence(&row));
        if text_field(&row, "task_id") != Some(&task.id) || text_field(&row, "to") != Some(old) {
            continue;
        }
        if text_field(&row, "type") != Some("TASK_ASSIGN") || epoch(&row)? != epoch(task)? {
            continue;
        }
        if text_field(&row, "delivery_state") != Some("QUEUED") {
            continue;
        }
        row.fields
            .insert("delivery_state".into(), text_value("WITHDRAWN"));
        row.fields
            .insert("outcome".into(), text_value("ownership_transferred"));
        row.fields.insert("withdrawn_at".into(), text_value(at));
        plan.audits.push(audit(
            intent,
            "message.withdrawn",
            BTreeMap::from([
                ("messageId".into(), text_value(&row.id)),
                ("reason".into(), text_value("ownership_transferred")),
            ]),
        )?);
        plan.changes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: row,
        });
    }
    let counter = store.get("message-sequences", &intent.project_id)?;
    // The counter row is the one source; the scanned largest fills it only
    // when it is missing.
    let base = counter
        .as_ref()
        .map_or(scanned, wefton_messages::msg_send::message_sequence);
    let seq = base.checked_add(1).ok_or_else(invalid_transfer)?;
    let fields = BTreeMap::from([("seq".into(), number(seq))]);
    plan.changes.push(if let Some(mut record) = counter {
        record.fields.extend(fields);
        AuditedChange::Replace {
            collection: "message-sequences".into(),
            record,
        }
    } else {
        AuditedChange::Insert {
            collection: "message-sequences".into(),
            record: InsertRecord {
                id: intent.project_id.clone(),
                fields,
            },
        }
    });
    let notice = wefton_contracts::proto_envelope::create_envelope(
        wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: intent.project_id.clone(),
            from: intent.from.clone(),
            to: old.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            task_id: Some(task.id.clone()),
            body: BTreeMap::from([
                ("kind".into(), text_value("ownership_transferred")),
                ("reason".into(), text_value("ownership_transferred")),
                (
                    "text".into(),
                    text_value(
                        "This task has moved to another seat. No further work is needed. / 此任務已移交其他席位，您無需繼續處理。",
                    ),
                ),
            ]),
            idempotency_key: format!("handover:{}", intent.row_id),
            message_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(false),
            context_policy: None,
        },
    )?;
    plan.changes.push(AuditedChange::Insert {
        collection: "messages".into(),
        record: InsertRecord {
            fields: wefton_messages::msg_send::message_fields(&notice, seq, at),
            id: notice.message_id,
        },
    });
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/transfer_conflict.rs"]
mod conflict_tests;
