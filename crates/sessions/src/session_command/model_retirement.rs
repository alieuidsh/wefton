use super::{
    SessionCoordinator, host_admission, host_resolution::HostIdentity, model_check, stall_dispatch,
};
use wefton_contracts::turn_contract::{FailureClass, TurnResult};
use wefton_contracts::vendor_fault::VendorFault;
use wefton_contracts::{
    platform_tree_records::WorkIdentity,
    stall_zero::{DispatchClaimV1, TurnSourceV1, WakeObligationV1, WakeState},
};
use wefton_feature_ports::{
    models::{ModelService, SeatModelCatalog},
    sessions::{SeatModelAnswer, SessionHostRequest},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::{
    leader_inbox,
    stall_zero::{
        DispatchLedger, MODEL_REQUEST_HOLD, MODEL_RETIREMENT_HOLD, MODEL_RETIREMENT_LIST,
        MODEL_RETRY_EPOCH, ModelFlags, RETRY_SEAT_MODEL, WAKE_OBLIGATIONS, decode, encode,
    },
    store::{AuditedChange, StorePort, StoredRecord},
};

fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn value(text: impl Into<String>) -> JsonValue {
    JsonValue::String(text.into())
}

pub(super) fn named_follower(
    coordinator: &SessionCoordinator,
    runtime: &str,
    retired: &str,
) -> Option<String> {
    coordinator
        ._retained_planner
        .as_ref()?
        .retired_model_fallback(runtime, retired)
        .filter(|model| model != retired)
}

fn is_model(coordinator: &SessionCoordinator, runtime: &str, model: &str, setting: &str) -> bool {
    model == setting
        || model_check::resolve_turn_model(coordinator._services.as_ref(), runtime, Some(setting))
            .is_some_and(|wire| wire.as_str() == model)
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct TurnChoice {
    pub(super) message: Option<String>,
    pub(super) flags: ModelFlags,
    pub(super) from_ask: bool,
    /// The run replays an accepted turn's flags from its record (a
    /// recovery restart): the model was accepted before, so a refusal
    /// says gone, never unknown.
    pub(super) replayed: bool,
}

impl TurnChoice {
    pub(super) fn check_message(
        &self,
        store: &dyn StorePort,
        agent: &str,
        id: &str,
    ) -> Result<(), WeftonError> {
        if let Some(message) = store.get("messages", id)? {
            let flags = ModelFlags::from_record(&message);
            if (self.flags.named() && self.message.as_deref() != Some(id))
                || flags.named() != self.from_ask
                || (self.from_ask && flags != self.flags)
            {
                return Err(seat_changed());
            }
        }
        if !self.flags.named() {
            check_message(store, agent, id)?;
        }
        Ok(())
    }
}

pub(super) fn requested_flags(request: &SessionHostRequest) -> ModelFlags {
    ModelFlags {
        model: request.model.clone(),
        effort: request.effort.clone(),
    }
}

/// Bind message flags before checking a model. A direct call without a
/// bound run uses the same bounded queue order as routing.
pub(super) fn turn_choice(
    coordinator: &SessionCoordinator,
    identity: &HostIdentity,
    request: &SessionHostRequest,
    claim: Option<&DispatchClaimV1>,
) -> Result<TurnChoice, WeftonError> {
    use wefton_feature_ports::messages::MessageService as _;

    let mut choice = TurnChoice {
        message: None,
        flags: requested_flags(request),
        from_ask: false,
        replayed: false,
    };
    let store = coordinator._store.project_store(&identity.project_id)?;
    let agent = &identity.agent_id;
    let project = &identity.project_id;
    choice.message = match claim.map(|claim| &claim.source) {
        Some(TurnSourceV1::Message { message_id }) => Some(message_id.clone()),
        Some(_) => return Ok(choice),
        None => {
            let bound = if let Some(run) = &request.run_id {
                if let Some(restart) = super::restart::reserved(store, project, agent, run)? {
                    let [message] = restart.request_message_ids.as_slice() else {
                        return Err(crate::sessions::recovery_provider::refusal("claim_lost"));
                    };
                    // A restart replays the accepted turn's flags from
                    // its record: the model was accepted before.
                    choice.replayed = true;
                    Some(message.clone())
                } else {
                    host_admission::bound_request(store, run, identity)?
                }
            } else {
                None
            };
            if bound.is_some() {
                bound
            } else {
                let actor = request.actor.as_deref().unwrap_or_default();
                match super::host_message::next_queued(
                    None,
                    |cursor| coordinator._services.queue(agent, actor, cursor, 200),
                    |id| {
                        queued_is_available(
                            store,
                            agent,
                            id,
                            choice.flags.named().then_some(&choice.flags),
                        )
                    },
                ) {
                    Ok(message) => Some(message),
                    Err(error) if error.code == ErrorCode::NotFound => None,
                    Err(error) => return Err(error),
                }
            }
        }
    };
    if let Some(id) = &choice.message
        && let Some(message) = store.get("messages", id)?
        && ModelFlags::message_names_choice(&message.fields)
    {
        if text(&message, "to") != Some(agent) || text(&message, "project_id") != Some(project) {
            return Err(seat_changed());
        }
        let flags = ModelFlags::from_record(&message);
        if choice.flags.named() && choice.flags != flags {
            let mut error = refusal(
                "session_named_choice_conflict",
                format!(
                    "Request {id} names {}. This run names {}.",
                    flags.label(),
                    choice.flags.label()
                ),
            );
            error
                .details
                .insert("requestDisposition".into(), value("named_run_refused"));
            return Err(error);
        }
        choice.from_ask = true;
        choice.flags = flags;
    }
    Ok(choice)
}

/// Record the pre-launch decision while the host owns the seat. A held
/// claim goes back to the same queue position in the transaction.
pub(super) fn apply_selection(
    coordinator: &SessionCoordinator,
    identity: &HostIdentity,
    checked_seat: &JsonValue,
    availability: &model_check::PinAvailability,
    claim: Option<&DispatchClaimV1>,
    queued_message: Option<&str>,
) -> Result<Option<String>, WeftonError> {
    use model_check::PinAvailability;
    let JsonValue::Object(checked) = checked_seat else {
        return Err(seat_changed());
    };
    // A named choice never touches the stored seat: no switch, no
    // hold, no release, no notice. The next unnamed admission decides
    // the pin again.
    if matches!(availability, PinAvailability::Named) {
        return Ok(None);
    }
    let old_hold = checked
        .get(MODEL_RETIREMENT_HOLD)
        .and_then(|value| match value {
            JsonValue::String(reason) => Some(reason.as_str()),
            _ => None,
        });
    if old_hold.is_none()
        && matches!(
            availability,
            PinAvailability::Unknown | PinAvailability::Offered
        )
    {
        return Ok(None);
    }
    let holding = matches!(availability, PinAvailability::GoneWithoutFollower { .. })
        || (*availability == PinAvailability::Unknown && old_hold.is_some());
    let project = &identity.project_id;
    let agent = &identity.agent_id;
    let runtime = &identity.runtime_plugin_id;
    let store = coordinator._store.project_store(project)?;
    let update = |attempt: &mut wefton_state_ports::store::WriteAttempt| {
        let lock = if holding && claim.is_some() {
            Some(wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?)
        } else {
            None
        };
        let mut seat = store.get("agents", agent)?.ok_or_else(seat_changed)?;
        if [
            "modelId",
            "effort",
            "role",
            "paused",
            "retiredModelId",
            "choiceRecord",
            MODEL_RETIREMENT_HOLD,
            MODEL_RETIREMENT_LIST,
        ]
        .iter()
        .any(|&field| seat.fields.get(field) != checked.get(field))
            || text(&seat, "runtimePluginId") != Some(runtime)
        {
            return Err(seat_changed());
        }
        let at = coordinator._clock.now();
        let now = stall_dispatch::epoch_ms(at);
        let notice_id = format!("model-retirement:{agent}:{}", seat.version);
        let (notice, change) = match availability {
            PinAvailability::GoneWithFollower {
                pin,
                follower,
                effort,
            } => {
                let notice = fallback_notice(
                    runtime,
                    agent,
                    pin,
                    text(&seat, "effort"),
                    follower,
                    effort.as_deref(),
                );
                replace_pin(&mut seat, at, pin, follower, effort.as_deref());
                (Some(notice), Some("model_fallback"))
            }
            PinAvailability::GoneWithoutFollower { pin, repair } => {
                let notice = hold_notice(coordinator, identity, pin, repair.as_ref())?;
                if old_hold.is_some() {
                    (Some(notice), None)
                } else {
                    hold_pin(&mut seat, &notice, None);
                    (Some(notice), Some("model_refusal"))
                }
            }
            PinAvailability::Offered => {
                let pin = text(&seat, "modelId").ok_or_else(seat_changed)?;
                let notice = format!(
                    "{runtime} offers {pin} again. Seat {agent} can resume. / {runtime} 再次提供 {pin}，席位 {agent} 可以繼續。"
                );
                clear_hold(&mut seat);
                wefton_state_ports::stall_zero::stamp_model_repair(&mut seat, at);
                (Some(notice), Some("model_restored"))
            }
            PinAvailability::Unknown => (old_hold.map(str::to_owned), None),
            // Unreachable: a named choice returns above. Kept as a
            // no-op so the match stays exhaustive.
            PinAvailability::Named => (None, None),
        };
        let mut writes = Vec::new();
        if let Some(kind) = change {
            writes.push(AuditedChange::Replace {
                collection: "agents".into(),
                record: seat,
            });
            writes.push(leader_inbox::enqueue(
                store,
                project,
                leader_inbox::Notice {
                    id: notice_id,
                    kind: kind.into(),
                    agent: agent.clone(),
                    text: notice.clone().unwrap_or_default(),
                    at_ms: now,
                },
            )?);
        }
        if holding && let Some(message_id) = queued_message {
            let mut row = stall_dispatch::claim_message(store, project, agent, message_id)?;
            if text(&row, "delivery_state") == Some("QUEUED")
                && row.fields.get(RETRY_SEAT_MODEL) != Some(&JsonValue::Bool(true))
            {
                row.fields
                    .insert(RETRY_SEAT_MODEL.into(), JsonValue::Bool(true));
                writes.push(AuditedChange::Replace {
                    collection: "messages".into(),
                    record: row,
                });
            }
        }
        if let Some(claim) = claim {
            let ledger = DispatchLedger::new(store, project);
            match &claim.source {
                TurnSourceV1::Message { message_id } => {
                    let mut row = if holding {
                        stall_dispatch::queued_message(store, project, agent, message_id)?.0
                    } else {
                        stall_dispatch::claim_message(store, project, agent, message_id)?
                    };
                    row.fields
                        .insert(RETRY_SEAT_MODEL.into(), JsonValue::Bool(true));
                    if let Some(lock) = &lock {
                        wefton_messages::request::release_to_queue(
                            store,
                            lock,
                            row,
                            now,
                            &mut writes,
                        )?;
                    } else {
                        writes.push(AuditedChange::Replace {
                            collection: "messages".into(),
                            record: row,
                        });
                    }
                }
                TurnSourceV1::Obligation { event_id } if holding => {
                    let mut row = queued_obligation(store, claim, event_id)?;
                    row.fields
                        .insert(RETRY_SEAT_MODEL.into(), JsonValue::Bool(true));
                    writes.push(AuditedChange::Replace {
                        collection: WAKE_OBLIGATIONS.into(),
                        record: row,
                    });
                }
                _ => {}
            }
            if holding {
                attempt.write(stall_dispatch::requeue_claim(&ledger, claim, now, writes))?;
            } else {
                attempt.write(stall_dispatch::update_running_claim(
                    &ledger, claim, now, writes,
                ))?;
            }
        } else if !writes.is_empty() {
            attempt.write(store.commit_batch(&writes))?;
        }
        Ok(notice)
    };
    let notice = wefton_state_ports::store::again_on_conflict(store, update)
        .map_err(|error| uncommitted("setting the seat model", error))?;
    Ok(if holding { notice } else { None })
}

pub(super) fn inspect_seat(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    reconcile: bool,
    queued_message: Option<&str>,
    choice: Option<&wefton_state_ports::stall_zero::ModelFlags>,
) -> Result<SeatModelAnswer, WeftonError> {
    use super::seat_start::{SeatStartCheck, SeatStartMode};
    let store = coordinator._store.project_store(project)?;
    let row = store.get("agents", agent)?.ok_or_else(seat_changed)?;
    let record = JsonValue::Object(row.fields);
    let check = SeatStartCheck {
        project_id: project,
        agent_id: agent,
        agent: &record,
        model_override: choice.and_then(|flags| flags.model.as_deref()),
        effort_override: choice.and_then(|flags| flags.effort.as_deref()),
        ignore_quota: false,
        check_login: false,
        mode: SeatStartMode::ReadOnly,
        replayed: false,
    };
    if check.pin().is_none() && choice.is_none() {
        return Ok(SeatModelAnswer::Unpinned);
    }
    let selection = model_check::for_seat(coordinator, &check)?;
    let identity = HostIdentity {
        project_id: project.into(),
        agent_id: agent.into(),
        runtime_plugin_id: check.runtime().into(),
    };
    let prior_hold = check.retirement_hold();
    let answer = match &selection.availability {
        model_check::PinAvailability::GoneWithoutFollower { pin, repair, .. } => {
            SeatModelAnswer::Hold(hold_notice(coordinator, &identity, pin, repair.as_ref())?)
        }
        model_check::PinAvailability::Unknown if prior_hold.is_some() => {
            SeatModelAnswer::Hold(prior_hold.unwrap_or_default().into())
        }
        availability => SeatModelAnswer::Run {
            model: selection.wire.as_deref().unwrap_or_default().into(),
            effort: selection.effort,
            switching: matches!(
                availability,
                model_check::PinAvailability::GoneWithFollower { .. }
            ),
        },
    };
    if !reconcile && matches!(answer, SeatModelAnswer::Run { .. }) {
        model_check::require_runtime_role(&check)?;
    }
    if !reconcile
        || (prior_hold.is_none()
            && matches!(
                &answer,
                SeatModelAnswer::Run {
                    switching: false,
                    ..
                }
            ))
    {
        return Ok(answer);
    }
    let pid = coordinator._runner_host.self_pid()?;
    let result = super::host_agent_lock::with_agent_lock(
        coordinator._services.as_ref(),
        project,
        agent,
        pid,
        |fence| {
            fence.check()?;
            apply_selection(
                coordinator,
                &identity,
                &record,
                &selection.availability,
                None,
                queued_message,
            )
        },
    );
    match result {
        Ok(_) => Ok(answer),
        // A running turn owns the seat. Its next admission will reconsider
        // the committed queue entry against the then-current seat.
        Err(error) if error.details.get("reason") == Some(&value("agent_busy")) => Ok(answer),
        Err(error) if error.code == ErrorCode::StaleEpoch => {
            inspect_seat(coordinator, project, agent, false, None, None)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn refresh_held(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    store: &dyn StorePort,
) -> Result<(), WeftonError> {
    if store
        .get("agents", agent)?
        .is_some_and(|row| text(&row, MODEL_RETIREMENT_HOLD).is_some())
        && let SeatModelAnswer::Hold(notice) =
            inspect_seat(coordinator, project, agent, true, None, None)?
    {
        return Err(held_error(notice, false));
    }
    Ok(())
}

pub(super) fn held_error(notice: String, claim_requeued: bool) -> WeftonError {
    let mut error = refusal("model_retirement_hold", notice);
    if claim_requeued {
        error
            .details
            .insert("requestDisposition".into(), value("model_request_paused"));
    }
    error
}

pub(super) fn hold_notice(
    coordinator: &SessionCoordinator,
    identity: &HostIdentity,
    pin: &str,
    repair: Option<&(String, Option<String>)>,
) -> Result<String, WeftonError> {
    let HostIdentity {
        project_id: project,
        agent_id: agent,
        runtime_plugin_id: runtime,
    } = identity;
    let store = coordinator._store.project_store(project)?;
    let leader = leader_inbox::leader_of_record(store, project)?;
    let command = set_model_command(
        coordinator,
        project,
        agent,
        leader.as_deref(),
        repair.map(|(model, effort)| (Some(model.as_str()), effort.as_deref())),
    );
    Ok(format!(
        "Model {pin} is not in the current list for {runtime}. Seat {agent} is paused. Run `{command}`. / {runtime} 目前清單中沒有模型 {pin}，席位 {agent} 已暫停。請執行 `{command}`。"
    ))
}

fn set_model_command(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    leader: Option<&str>,
    repair: Option<(Option<&str>, Option<&str>)>,
) -> String {
    let mut words = vec!["agent".into(), "set-model".into(), agent.into()];
    if let Some((model, effort)) = repair {
        if let Some(model) = model {
            words.extend(["--model".into(), model.into()]);
        }
        if let Some(effort) = effort {
            words.extend(["--effort".into(), effort.into()]);
        }
    } else {
        words.push("--route-default".into());
    }
    repair_scope(&mut words, coordinator, project, leader);
    wefton_foundation::next_command::command(&words)
}

fn fallback_notice(
    runtime: &str,
    agent: &str,
    pin: &str,
    old_effort: Option<&str>,
    follower: &str,
    effort: Option<&str>,
) -> String {
    let old_effort = old_effort.unwrap_or("unset");
    let effort = effort.unwrap_or("unset");
    format!(
        "{runtime} retired {pin} (effort {old_effort}). Seat {agent} will use {follower} (effort {effort}). / {runtime} 已停用 {pin}（強度 {old_effort}），席位 {agent} 將使用 {follower}（強度 {effort}）。"
    )
}

pub(super) fn seat_changed() -> WeftonError {
    super::turn_context_error(ErrorCode::StaleEpoch, "agent_runtime_setting_changed")
}

fn hold_pin(seat: &mut StoredRecord, notice: &str, revision: Option<u64>) {
    seat.fields
        .insert(MODEL_RETIREMENT_HOLD.into(), value(notice));
    if let Some(revision) = revision {
        seat.fields.insert(
            MODEL_RETIREMENT_LIST.into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                revision,
            )),
        );
    }
}

fn clear_hold(seat: &mut StoredRecord) {
    seat.fields.remove(MODEL_RETIREMENT_HOLD);
    seat.fields.remove(MODEL_RETIREMENT_LIST);
}

fn replace_pin(
    seat: &mut StoredRecord,
    at: std::time::SystemTime,
    old: &str,
    new: &str,
    effort: Option<&str>,
) {
    wefton_state_ports::stall_zero::stamp_model_repair(seat, at);
    seat.fields.insert("modelId".into(), value(new));
    seat.fields.insert("retiredModelId".into(), value(old));
    clear_hold(seat);
    let effort = effort.map_or(JsonValue::Null, value);
    seat.fields.insert("effort".into(), effort.clone());
    if let Some(JsonValue::Object(choice)) = seat.fields.get_mut("choiceRecord") {
        choice.remove("cliId");
        choice.remove("tier");
        choice.insert("model".into(), value(new));
        choice.insert("effort".into(), effort);
        choice.insert("reason".into(), value("vendor retired model"));
    }
}

/// A queue or runner claiming an unnamed request may stop at an existing
/// hold without opening an admission window or advancing its generation.
pub(super) fn check_unnamed_request(
    coordinator: &SessionCoordinator,
    request: &SessionHostRequest,
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    message: Option<&str>,
) -> Result<(), WeftonError> {
    if requested_flags(request).named() {
        return Ok(());
    }
    if let Some(id) = message
        && let Some(row) = store.get("messages", id)?
        && ModelFlags::message_names_choice(&row.fields)
    {
        return Ok(());
    }
    refresh_held(coordinator, project, agent, store)?;
    if let Some(id) = message {
        check_message(store, agent, id)?;
    }
    Ok(())
}

fn check_message(
    store: &dyn wefton_state_ports::store::StorePort,
    agent: &str,
    message: &str,
) -> Result<(), WeftonError> {
    match message_hold(store, agent, message)? {
        Some(cause) => Err(refusal("model_retirement_hold", cause)),
        None => Ok(()),
    }
}

fn message_hold(
    store: &dyn StorePort,
    agent: &str,
    message: &str,
) -> Result<Option<String>, WeftonError> {
    if let Some(message) = store.get("messages", message)?
        && let Some(agent) = store.get("agents", agent)?
    {
        return Ok(
            wefton_state_ports::stall_zero::model_request_hold(&agent, &message).map(str::to_owned),
        );
    }
    Ok(None)
}

pub(super) fn queued_is_available(
    store: &dyn StorePort,
    agent: &str,
    id: &str,
    named_run: Option<&ModelFlags>,
) -> Result<bool, WeftonError> {
    let Some(message) = store.get("messages", id)? else {
        return Ok(false);
    };
    if matches!(message.fields.get("body"), Some(JsonValue::Object(body))
        if body.get("kind") == Some(&value("model_refusal")))
    {
        return Ok(false);
    }
    if let Some(run) = named_run {
        let flags = ModelFlags::from_record(&message);
        return Ok(!flags.named() || flags == *run);
    }
    let agent = store.get("agents", agent)?;
    Ok(agent.as_ref().is_none_or(|agent| {
        wefton_state_ports::stall_zero::model_request_hold(agent, &message).is_none()
    }))
}

pub(super) fn refusal(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message,
        details: [
            ("reason".into(), value(reason)),
            ("failure_class".into(), value("model_not_found")),
        ]
        .into(),
    }
}

fn repair_scope(
    words: &mut Vec<String>,
    coordinator: &SessionCoordinator,
    project: &str,
    leader: Option<&str>,
) {
    words.extend([
        "--project".into(),
        project.into(),
        "--data-dir".into(),
        coordinator._data_dir.to_string_lossy().into_owned(),
    ]);
    if let Some(leader) = leader {
        words.extend(["--actor".into(), format!("agent:{leader}")]);
    }
}

fn queued_request(
    store: &dyn StorePort,
    work: &WorkIdentity,
    claim: Option<&DispatchClaimV1>,
) -> Result<(&'static str, StoredRecord), WeftonError> {
    let [id] = work.request_message_ids.as_slice() else {
        return Err(super::turn_context_error(
            ErrorCode::IntegrityFailure,
            "model_refusal_request_unbound",
        ));
    };
    if let Some(claim) = claim {
        match &claim.source {
            TurnSourceV1::Message { message_id } if message_id == id => {}
            TurnSourceV1::Obligation { event_id }
                if wefton_state_ports::stall_zero::wake_event_id(id) == Some(event_id) =>
            {
                return queued_obligation(store, claim, event_id)
                    .map(|row| (WAKE_OBLIGATIONS, row));
            }
            _ => {
                return Err(super::turn_context_error(
                    ErrorCode::StaleEpoch,
                    "dispatch_claim_stale",
                ));
            }
        }
    }
    stall_dispatch::queued_message(store, &work.project_id, &work.agent_id, id)
        .map(|(row, _)| ("messages", row))
}

pub(super) fn queued_obligation(
    store: &dyn StorePort,
    claim: &DispatchClaimV1,
    event_id: &str,
) -> Result<StoredRecord, WeftonError> {
    let stale = || super::turn_context_error(ErrorCode::StaleEpoch, "dispatch_claim_stale");
    let dispatch = &claim.dispatch;
    let mut row = store.get(WAKE_OBLIGATIONS, event_id)?.ok_or_else(stale)?;
    let mut wake: WakeObligationV1 = decode(&row)?;
    if wake.project != dispatch.project
        || wake.event_id != event_id
        || !matches!(&wake.state, WakeState::Claimed { dispatch_id, generation } if dispatch_id == &dispatch.dispatch_id && *generation == dispatch.generation)
    {
        return Err(stale());
    }
    wake.state = WakeState::Claimed {
        dispatch_id: dispatch.dispatch_id.clone(),
        generation: dispatch.generation.checked_add(1).ok_or_else(stale)?,
    };
    row.fields = encode(event_id, &wake)?.fields;
    Ok(row)
}

pub(super) enum Refusal<'a> {
    Open(&'a WeftonError),
    Turn(&'a str),
}

/// Terminal delivery and its notice share one transaction. A failed
/// commit leaves the same queued request available to claim again.
pub(super) fn settle_named_refusal(
    coordinator: &SessionCoordinator,
    identity: &HostIdentity,
    run: Option<&str>,
    message: Option<&str>,
    claim: Option<&DispatchClaimV1>,
    mut error: WeftonError,
) -> WeftonError {
    use wefton_contracts::{
        proto_envelope::EnvelopeInput,
        proto_vocab::MessageType,
        stall_zero::{EndClass, TurnEndEvidenceV1},
    };
    use wefton_state_ports::stall_zero::{DispatchFinalizer, FinishChanges};

    let project = &identity.project_id;
    let agent = &identity.agent_id;
    // Model and effort come from caller data. Use the same redaction boundary
    // here as for other refusal notices.
    let safe = wefton_foundation::redact::scrub_bytes(error.message.as_bytes());
    let notice = String::from_utf8_lossy(&safe);
    let store = match coordinator._store.project_store(project) {
        Ok(store) => store,
        Err(failure) => return uncommitted(&notice, failure),
    };
    let commit = |attempt: &mut wefton_state_ports::store::WriteAttempt| {
        let Some(id) = message else {
            return Ok(false);
        };
        let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
        let row = stall_dispatch::claim_message(store, project, agent, id)?;
        if text(&row, "delivery_state") == Some("FAILED")
            && text(&row, "outcome") == Some("model_not_found")
        {
            return Ok(true);
        }
        let restart = match run {
            Some(run) => super::restart::refused_restart(store, project, agent, run, id)?,
            None => None,
        };
        if !ModelFlags::from_record(&row).named() && restart.is_none() {
            return Ok(false);
        }
        let at = coordinator._clock.now();
        let now = stall_dispatch::epoch_ms(at);
        if let Some(claim) = claim {
            if claim.source
                != (TurnSourceV1::Message {
                    message_id: id.into(),
                })
            {
                return Err(seat_changed());
            }
            stall_dispatch::lease_for_catalogue(&DispatchLedger::new(store, project), claim, now)?;
        }
        let notice_id = format!("named-model-refusal:{id}");
        let sender = text(&row, "from").ok_or_else(seat_changed)?;
        let mut writes = Vec::from(wefton_messages::msg_send::prepare_info_notice(
            store,
            EnvelopeInput {
                project_id: project.clone(),
                from: agent.clone(),
                to: sender.to_owned(),
                message_type: MessageType::Info,
                body: [
                    ("kind".into(), value("model_refusal")),
                    ("text".into(), value(notice.as_ref())),
                    ("inReplyTo".into(), value(id)),
                    ("reason".into(), value("model_not_found")),
                ]
                .into(),
                idempotency_key: notice_id,
                task_id: text(&row, "task_id").map(str::to_owned),
                thread_id: None,
                correlation_id: Some(id.into()),
                priority: None,
                response_required: Some(false),
                message_id: None,
                context_policy: None,
            },
            &super::host_launch_runtime::updated_at(at)?,
        )?);
        let refusal = wefton_messages::msg_send::prepare_model_refusal(row, at)?;
        if let AuditedChange::Replace { record, .. } = &refusal {
            wefton_messages::request::commit_request(
                store,
                &lock,
                record,
                wefton_contracts::request::Event::Refused("model_not_found".into()),
                now,
                &mut writes,
            )?;
        }
        writes.push(refusal);
        writes.extend(restart);
        if let Some(claim) = claim {
            attempt.write(DispatchLedger::new(store, project).finish(
                &claim.dispatch.dispatch_id,
                claim.dispatch.generation,
                TurnEndEvidenceV1 {
                    agent: Some(agent.clone()),
                    turn_id: None,
                    ended_at: now,
                    observed_at: now,
                    class: EndClass::Failed,
                    reason: "model_not_found".into(),
                    need: None,
                    cleanup: None,
                    reply_ref: None,
                    result_ref: None,
                    turn_outcome: None,
                },
                FinishChanges {
                    writes,
                    child: None,
                    audience_owner: false,
                },
            ))?;
        } else {
            attempt.write(store.commit_batch(&writes))?;
        }
        Ok(true)
    };
    let disposition = match wefton_state_ports::store::again_on_conflict(store, commit) {
        Ok(true) => "named_model_refused",
        Ok(false) => "named_run_refused",
        Err(failure) => return uncommitted(&notice, failure),
    };
    error
        .details
        .insert("requestDisposition".into(), value(disposition));
    error
}

pub(super) fn named_refusal_recorded(error: &WeftonError) -> bool {
    error.details.get("requestDisposition") == Some(&value("named_model_refused"))
}

pub(super) fn refusal_recorded(error: &WeftonError) -> bool {
    matches!(error.details.get("requestDisposition"), Some(JsonValue::String(reason))
        if matches!(reason.as_str(), "model_requeued" | "model_request_paused" | "named_model_refused"))
}

pub(super) fn handle(
    coordinator: &SessionCoordinator,
    request: &SessionHostRequest,
    ready: &host_admission::Ready,
    claim: Option<&DispatchClaimV1>,
    failure: Refusal<'_>,
) -> WeftonError {
    let work = &ready.admitted.work;
    let vendor = match failure {
        Refusal::Open(error) => vendor_words(error),
        Refusal::Turn(words) => words,
    };
    let safe = wefton_foundation::redact::scrub_bytes(vendor.as_bytes());
    let vendor = wefton_foundation::runtime_diag::turn_reason(&String::from_utf8_lossy(&safe));
    if ready.model_choice.flags.named() {
        let identity = HostIdentity {
            project_id: work.project_id.clone(),
            agent_id: work.agent_id.clone(),
            runtime_plugin_id: work.runtime_id.clone(),
        };
        let error = match failure {
            Refusal::Open(error) if is_named_binding_refusal(ready, error) => {
                let mut error = error.clone();
                if let Ok(store) = coordinator._store.project_store(&identity.project_id) {
                    if let Ok(Some(seat)) = store.get("agents", &identity.agent_id) {
                        error.message = format!(
                            "{} binds seat {} to model {} and effort {}.",
                            identity.runtime_plugin_id,
                            identity.agent_id,
                            text(&seat, "modelId").unwrap_or("unset"),
                            text(&seat, "effort").unwrap_or("unset"),
                        );
                    }
                    let leader = leader_inbox::leader_of_record(store, &identity.project_id)
                        .ok()
                        .flatten();
                    let model = ready
                        .model_choice
                        .flags
                        .model
                        .as_deref()
                        .or(request.model.as_deref());
                    let command = set_model_command(
                        coordinator,
                        &identity.project_id,
                        &identity.agent_id,
                        leader.as_deref(),
                        Some((model, request.effort.as_deref())),
                    );
                    error.message.push_str(&format!(" Run `{command}`."));
                }
                error
            }
            Refusal::Open(error) => error.clone(),
            Refusal::Turn(_) => refusal("model_not_found", vendor),
        };
        let error = model_check::named_refusal(
            &identity.agent_id,
            &ready.model_choice.flags,
            request.model.as_deref(),
            request.effort.as_deref(),
            error,
        );
        return settle_named_refusal(
            coordinator,
            &identity,
            request.run_id.as_deref(),
            work.request_message_ids.first().map(String::as_str),
            claim,
            error,
        );
    }
    if let Some(claim) = claim {
        let lease = coordinator
            ._store
            .project_store(&work.project_id)
            .and_then(|store| {
                stall_dispatch::lease_for_catalogue(
                    &DispatchLedger::new(store, &work.project_id),
                    claim,
                    stall_dispatch::epoch_ms(coordinator._clock.now()),
                )
            });
        if let Err(error) = lease {
            return uncommitted(&vendor, error);
        }
    }
    // Always ask again after the refusal. The response that admitted the
    // turn, including the first session/new reply, proves nothing here.
    let catalogue = coordinator
        ._services
        .fresh_runtime_catalog(&work.runtime_id);
    let previous_list = coordinator
        ._services
        .seat_model_catalog(&work.runtime_id)
        .ok()
        .and_then(|catalog| catalog.revision)
        .unwrap_or_default();

    let store = match coordinator._store.project_store(&work.project_id) {
        Ok(store) => store,
        Err(error) => return uncommitted(&vendor, error),
    };
    let commit = |attempt: &mut wefton_state_ports::store::WriteAttempt| {
        let lock =
            wefton_state_ports::store::project_lock::ProjectLock::acquire(store, &work.project_id)?;
        let mut seat = store
            .get("agents", &work.agent_id)?
            .ok_or_else(|| super::turn_context_error(ErrorCode::NotFound, "agent_not_found"))?;
        let model = request.model.as_deref();
        let pinned = model
            .zip(text(&seat, "modelId"))
            .is_some_and(|(model, setting)| {
                text(&seat, "runtimePluginId") == Some(&work.runtime_id)
                    && is_model(coordinator, &work.runtime_id, model, setting)
            });
        let model = model.unwrap_or("the selected model");
        let project = &work.project_id;
        let agent = &work.agent_id;
        let runtime = &work.runtime_id;
        let leader = leader_inbox::leader_of_record(store, project)?;
        let (collection, mut request_row) = queued_request(store, work, claim)?;

        let availability = match (pinned, &catalogue) {
            (true, Some(catalogue)) => {
                let rows = SeatModelCatalog {
                    offered: catalogue
                        .models
                        .iter()
                        .cloned()
                        .map(|row| row.into_launch_row())
                        .collect(),
                    ..Default::default()
                };
                let pin = text(&seat, "modelId").unwrap_or(model);
                model_check::decide_pin(
                    runtime,
                    pin,
                    model,
                    text(&seat, "effort"),
                    &rows,
                    false,
                    Some(&catalogue.ids),
                    None,
                    || {
                        text(&seat, "retiredModelId")
                            .is_none()
                            .then(|| named_follower(coordinator, runtime, model))
                            .flatten()
                    },
                    || false,
                )
            }
            _ => model_check::PinAvailability::Unknown,
        };
        use model_check::PinAvailability;
        let mut writes = Vec::new();
        let at = coordinator._clock.now();
        let (reason, description) = match &availability {
            PinAvailability::GoneWithFollower {
                pin,
                follower,
                effort,
            } => {
                let notice = fallback_notice(
                    runtime,
                    agent,
                    pin,
                    text(&seat, "effort"),
                    follower,
                    effort.as_deref(),
                );
                replace_pin(&mut seat, at, pin, follower, effort.as_deref());
                let command = set_model_command(
                    coordinator,
                    project,
                    agent,
                    leader.as_deref(),
                    Some((Some(follower.as_str()), effort.as_deref())),
                );
                (
                    "model_requeued",
                    format!("{notice} To choose a model, edit and run `{command}`."),
                )
            }
            PinAvailability::GoneWithoutFollower { pin, repair } => {
                let identity = HostIdentity {
                    project_id: project.clone(),
                    agent_id: agent.clone(),
                    runtime_plugin_id: runtime.clone(),
                };
                let notice = hold_notice(coordinator, &identity, pin, repair.as_ref())?;
                hold_pin(&mut seat, &notice, Some(previous_list));
                ("model_request_paused", notice)
            }
            // `decide_pin` never answers Named (a vendor refusal
            // carries no call flags); grouped with the pause path so
            // the match stays exhaustive.
            PinAvailability::Offered | PinAvailability::Unknown | PinAvailability::Named => {
                let mut words = vec!["agent".into(), "resume".into(), agent.clone()];
                repair_scope(&mut words, coordinator, project, leader.as_deref());
                let command = wefton_foundation::next_command::command(&words);
                (
                    "model_request_paused",
                    format!(
                        "{runtime} refused {model} for seat {agent}. Check the plan or sign-in. After fixing it, run `{command}`. The runtime said “{vendor}”. / 執行環境拒絕模型，請檢查方案或登入。"
                    ),
                )
            }
        };
        let replacement = matches!(availability, PinAvailability::GoneWithFollower { .. });
        let retired =
            replacement || matches!(availability, PinAvailability::GoneWithoutFollower { .. });

        let epoch = seat
            .fields
            .get(MODEL_RETRY_EPOCH)
            .cloned()
            .unwrap_or(JsonValue::Null);
        if retired {
            writes.push(AuditedChange::Replace {
                collection: "agents".into(),
                record: seat,
            });
        }
        if pinned {
            request_row
                .fields
                .insert(RETRY_SEAT_MODEL.into(), JsonValue::Bool(true));
        }
        if replacement {
            request_row.fields.remove(MODEL_REQUEST_HOLD);
        } else {
            request_row.fields.insert(
                MODEL_REQUEST_HOLD.into(),
                JsonValue::Object(
                    [("epoch".into(), epoch), ("cause".into(), value(&vendor))].into(),
                ),
            );
        }
        let request_id = claim.map_or(&request_row.id, |claim| &claim.dispatch.request_id);
        let queue = if replacement {
            "queued for retry / 已排入佇列等候重試"
        } else {
            "queued and paused / 已排入佇列並暫停"
        };
        let notice = format!("Request {request_id} is {queue}. {description}");
        let now = stall_dispatch::epoch_ms(at);
        let id = format!("model-refusal:{}", work.attempt_id);
        writes.push(leader_inbox::enqueue(
            store,
            project,
            leader_inbox::Notice {
                id: id.clone(),
                kind: if replacement {
                    "model_fallback"
                } else {
                    "model_refusal"
                }
                .into(),
                agent: agent.clone(),
                text: notice.clone(),
                at_ms: now,
            },
        )?);
        if collection == "messages"
            && let Some(sender) = text(&request_row, "from")
            && Some(sender.strip_prefix("agent:").unwrap_or(sender)) != leader.as_deref()
            && sender != agent
        {
            use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};
            writes.extend(wefton_messages::msg_send::prepare_info_notice(
                store,
                EnvelopeInput {
                    project_id: project.clone(),
                    from: agent.clone(),
                    to: sender.to_owned(),
                    message_type: MessageType::Info,
                    body: [
                        ("kind".into(), value("model_refusal")),
                        ("text".into(), value(&notice)),
                        ("inReplyTo".into(), value(&request_row.id)),
                        ("reason".into(), value(reason)),
                    ]
                    .into(),
                    idempotency_key: id.clone(),
                    task_id: text(&request_row, "task_id").map(str::to_owned),
                    thread_id: None,
                    correlation_id: Some(request_row.id.clone()),
                    priority: None,
                    response_required: Some(false),
                    message_id: None,
                    context_policy: None,
                },
                &super::host_launch_runtime::updated_at(at)?,
            )?);
        }
        if collection == "messages" {
            wefton_messages::request::release_to_queue(
                store,
                &lock,
                request_row,
                now,
                &mut writes,
            )?;
        } else {
            writes.push(AuditedChange::Replace {
                collection: collection.into(),
                record: request_row,
            });
        }
        if let Some(claim) = claim {
            attempt.write(stall_dispatch::requeue_claim(
                &DispatchLedger::new(store, project),
                claim,
                now,
                writes,
            ))?;
        } else {
            attempt.write(store.commit_batch(&writes))?;
        }
        let mut error = refusal(reason, notice);
        error
            .details
            .insert("requestDisposition".into(), value(reason));
        if !retired && let Refusal::Open(original) = failure {
            error.code = original.code;
            if let Some(reason) = original.details.get("reason") {
                error.details.insert("reason".into(), reason.clone());
            }
        }
        Ok(error)
    };
    wefton_state_ports::store::again_on_conflict(store, commit)
        .unwrap_or_else(|error| uncommitted(&vendor, error))
}

fn uncommitted(vendor: &str, error: WeftonError) -> WeftonError {
    if error.code == ErrorCode::StaleEpoch {
        return error;
    }
    refusal(
        "model_refusal_uncommitted",
        format!(
            "{}; cannot record the model refusal: {}",
            wefton_foundation::runtime_diag::turn_reason(vendor),
            error.message
        ),
    )
}

/// Native admission can bind a seat to its saved model and effort.
pub(super) fn is_named_binding_refusal(ready: &host_admission::Ready, error: &WeftonError) -> bool {
    ready.model_choice.flags.named()
        && error.details.get("reason") == Some(&value("runtime_open_binding_mismatch"))
        && matches!(error.details.get("field"), Some(JsonValue::String(field))
            if field == "model" || field == "effort")
}

pub(super) fn is_open_refusal(error: &WeftonError) -> bool {
    let detail = |name| match error.details.get(name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if error.details.get("runtimeModelMissing") == Some(&JsonValue::Bool(true))
        || detail("reason") == Some("runtime_model_id_unconfirmed")
    {
        return true;
    }
    detail("reason") == Some("json_rpc_error")
        && matches!(
            detail("method"),
            Some(
                "session/set_model"
                    | "session/set_config_option"
                    | "thread/start"
                    | "thread/resume"
            )
        )
        && matches!(
            VendorFault::from_error_record(error).class,
            Some(FailureClass::ModelNotFound | FailureClass::AuthFailed)
        )
}

pub(super) fn is_model_refusal(result: &TurnResult) -> bool {
    match result.failure_class {
        Some(FailureClass::ModelNotFound) => true,
        Some(FailureClass::AuthFailed) => result
            .failure_detail
            .as_deref()
            .is_some_and(|words| words.to_ascii_lowercase().contains("model")),
        _ => false,
    }
}

fn vendor_words(error: &WeftonError) -> &str {
    match error.details.get("message") {
        Some(JsonValue::String(words)) => words,
        _ => &error.message,
    }
}
