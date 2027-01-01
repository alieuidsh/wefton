use wefton_execution_ports::transport::TurnActivity;
#[path = "turn_dispatch/worker.rs"]
pub(crate) mod worker;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use worker::{HeartbeatMailbox, NotifyOnDrop, Wakeup};

fn unavailable(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("session coordinator state is not wired yet (reason: {reason})"),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))]
            .into_iter()
            .collect(),
    }
}

enum DispatchInput {
    Event(wefton_contracts::turn_contract::TurnEvent),
    Activity(TurnActivity),
}

pub struct TurnDispatchSettings {
    pub operation_clock: wefton_contracts::platform_policy_records::OperationClock,
    pub cancellation_revision: u64,
    pub agent_id: String,
    pub turn_limits: wefton_policy_rules::policy_limits::SessionTurnLimits,
    pub heartbeat_s: u64,
}

/// Test-only record of `turn.alive` lines the dispatch writer thread actually
/// wrote via `turn_progress::emit_heartbeat`. It fires after a successful
/// write (not on offer), so the production-entry regression can observe the
/// dispatch output itself and its cessation at release.
#[cfg(test)]
pub(crate) static EMITTED_HEARTBEAT_LINES: std::sync::LazyLock<
    std::sync::Mutex<Vec<(String, String)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

#[cfg(test)]
pub(crate) static EMITTED_HEARTBEAT_CV: std::sync::Condvar = std::sync::Condvar::new();

#[cfg(test)]
pub(crate) fn record_emitted_heartbeat(agent: &str, line: &str) {
    if let Ok(mut emitted) = EMITTED_HEARTBEAT_LINES.lock() {
        emitted.push((agent.to_string(), line.to_string()));
    }
    EMITTED_HEARTBEAT_CV.notify_all();
}

#[cfg(test)]
pub(crate) fn emitted_heartbeats_for(agent: &str) -> Vec<String> {
    EMITTED_HEARTBEAT_LINES
        .lock()
        .map(|emitted| {
            emitted
                .iter()
                .filter(|(owner, _)| owner == agent)
                .map(|(_, line)| line.clone())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn clear_emitted_heartbeats() {
    if let Ok(mut emitted) = EMITTED_HEARTBEAT_LINES.lock() {
        emitted.clear();
    }
}

#[cfg(test)]
pub(crate) fn wait_for_emitted_heartbeats(
    agent: &str,
    target: usize,
    timeout: std::time::Duration,
) -> bool {
    let step = std::time::Duration::from_millis(50);
    let mut remaining = timeout;
    let mut guard = EMITTED_HEARTBEAT_LINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
        let count = guard.iter().filter(|(owner, _)| owner == agent).count();
        if count >= target {
            return true;
        }
        if remaining.is_zero() {
            return false;
        }
        let wait = remaining.min(step);
        let (next, _) = EMITTED_HEARTBEAT_CV
            .wait_timeout(guard, wait)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard = next;
        remaining = remaining.saturating_sub(wait);
    }
}

/// Heartbeat interval for a host turn, read from the policy limits document.
///
/// The top-level `heartbeat_s` policy key decides through the same reader
/// the limits command validates with
/// (`wefton_policy_rules::policy_limits::heartbeat_interval_value`: 0 turns
/// the heartbeat off), so a stored value is always honored; a missing or
/// rejected value falls back to `turn_progress::heartbeat_default_s()` so a
/// real `session run` keeps emitting `turn.alive` lines while the body runs
/// instead of silently running with the heartbeat disabled.
pub fn heartbeat_interval_s(limits: &JsonValue) -> u64 {
    let interval = match limits {
        JsonValue::Object(fields) => fields.get("heartbeat_s"),
        _ => None,
    }
    .and_then(wefton_policy_rules::policy_limits::heartbeat_interval_value);
    interval.unwrap_or_else(super::turn_progress::heartbeat_default_s)
}

/// Where a turn's heartbeat lines go: to a person watching a terminal. In a
/// pipe or a log they would only pile up.
pub(crate) fn heartbeat_sink() -> Box<dyn std::io::Write + Send> {
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        Box::new(wefton_foundation::redact::RedactingWriter::new(
            std::io::stderr(),
        ))
    } else {
        Box::new(std::io::sink())
    }
}

pub fn dispatch_turn(
    request: &wefton_contracts::turn_contract::TurnRequest,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    settings: &TurnDispatchSettings,
    supervisor: &mut wefton_session_rules::turn_supervisor::TurnSupervisorState,
    on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
) -> Result<wefton_contracts::turn_contract::TurnResult, wefton_foundation::core_error::WeftonError>
{
    dispatch_supervised(
        request,
        transport,
        clock,
        settings,
        supervisor,
        on_event,
        heartbeat_sink(),
    )
}

fn not_sent(
    request: &wefton_contracts::turn_contract::TurnRequest,
    mut error: WeftonError,
) -> WeftonError {
    error
        .details
        .insert("send_state".into(), JsonValue::String("not_sent".into()));
    error
        .details
        .insert("attempt".into(), JsonValue::String(request.turn_id.clone()));
    error
}

pub fn correlate_reply(
    request: &wefton_contracts::turn_contract::TurnRequest,
    result: &wefton_contracts::turn_contract::TurnResult,
) -> Vec<String> {
    use wefton_contracts::turn_contract::TurnStatus;
    if !result.ok
        || result.status != TurnStatus::Completed
        || result.turn_id != request.turn_id
        || result.runtime_session_id != request.runtime_session_id
    {
        return Vec::new();
    }
    let mut ids = Vec::new();
    for id in &result.addressed_message_ids {
        if (request.prompt_member_ids.contains(id) || result.request_message_ids.contains(id))
            && !ids.contains(id)
        {
            ids.push(id.clone());
        }
    }
    ids
}

pub fn reply_for_request(text: &str, message_id: &str, primary: bool) -> String {
    let mut fence: Option<(char, usize)> = None;
    let mut target: Option<&str> = None;
    let mut selected = Vec::new();
    for line in text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
    {
        let trimmed = line.trim();
        let first = trimmed.chars().next();
        let count = first
            .filter(|c| *c == '`' || *c == '~')
            .map(|c| trimmed.chars().take_while(|x| *x == c).count())
            .unwrap_or(0);
        let mut hidden = fence.is_some();
        if let Some((ch, length)) = fence {
            if first == Some(ch) && count >= length && trimmed[count..].trim().is_empty() {
                fence = None;
            }
        } else if count >= 3 {
            let ch = first.unwrap_or('`');
            if ch != '`' || !trimmed[count..].contains('`') {
                fence = Some((ch, count));
                hidden = true;
            }
        }
        if !hidden
            && let Some(rest) = trimmed.strip_prefix("REPLY_TO")
            && rest.starts_with(char::is_whitespace)
        {
            let mut parts = rest.split_whitespace();
            if let (Some(id), None) = (parts.next(), parts.next()) {
                target = Some(id);
                continue;
            }
        }
        if target == Some(message_id) || (target.is_none() && primary) {
            selected.push(line);
        }
    }
    selected.join("\n").trim().to_string()
}

pub fn settle_reply(
    request: &wefton_contracts::turn_contract::TurnRequest,
    result: &wefton_contracts::turn_contract::TurnResult,
    messages: &dyn wefton_feature_ports::messages::MessageRecovery,
) -> Result<
    wefton_feature_ports::messages::SettlementResult,
    wefton_foundation::core_error::WeftonError,
> {
    settle_reply_fenced(request, result, messages, &|| Ok(()), None)
}

pub(crate) fn settle_reply_fenced(
    request: &wefton_contracts::turn_contract::TurnRequest,
    result: &wefton_contracts::turn_contract::TurnResult,
    messages: &dyn wefton_feature_ports::messages::MessageRecovery,
    fence: &dyn Fn() -> Result<(), wefton_foundation::core_error::WeftonError>,
    staged: Option<&dyn Fn()>,
) -> Result<
    wefton_feature_ports::messages::SettlementResult,
    wefton_foundation::core_error::WeftonError,
> {
    settle_reply_fenced_with_saver(request, result, messages, fence, staged, None)
}

pub(crate) type SaveFullReply<'a> =
    &'a dyn Fn(
        &str,
    )
        -> Result<wefton_feature_ports::messages::reply_evidence::SavedReply, &'static str>;

pub(crate) fn settle_reply_fenced_with_saver(
    request: &wefton_contracts::turn_contract::TurnRequest,
    result: &wefton_contracts::turn_contract::TurnResult,
    messages: &dyn wefton_feature_ports::messages::MessageRecovery,
    fence: &dyn Fn() -> Result<(), wefton_foundation::core_error::WeftonError>,
    staged: Option<&dyn Fn()>,
    save_full: Option<SaveFullReply<'_>>,
) -> Result<
    wefton_feature_ports::messages::SettlementResult,
    wefton_foundation::core_error::WeftonError,
> {
    let settlement = prepare_reply_with_saver(request, result, save_full)?;
    fence()?;
    messages.stage_reply_with_text(&settlement, result.reply.as_deref().unwrap_or(""))?;
    if let Some(staged) = staged {
        staged();
    }
    fence()?;
    messages.settle_reply(&settlement)
}

pub(crate) fn prepare_reply_with_saver(
    request: &wefton_contracts::turn_contract::TurnRequest,
    result: &wefton_contracts::turn_contract::TurnResult,
    save_full: Option<SaveFullReply<'_>>,
) -> Result<wefton_feature_ports::messages::ReplySettlement, WeftonError> {
    let reply = result
        .reply
        .as_ref()
        .ok_or_else(|| unavailable("reply_missing"))?;
    // The settled reply is what the agent wrote up to MAX_SETTLEMENT_REPLY_BYTES.
    // Above the limit, the whole answer is written to the project's evidence
    // directory (when a saver is supplied) and the settlement holds the head
    // and tail cut on character boundaries with one line naming the omitted
    // bytes and how to print the whole. Vendor-controlled refusal titles never
    // stand in the reply.
    let settled = if reply.len() <= wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES {
        reply.clone()
    } else {
        match save_full.map(|save| save(reply)) {
            Some(Ok(saved)) => {
                wefton_feature_ports::messages::bound_settlement_reply(reply, Some(&saved), None)
            }
            Some(Err(reason @ wefton_feature_ports::messages::reply_evidence::BUSY)) => {
                return Err(unavailable(reason));
            }
            Some(Err(reason)) => {
                wefton_feature_ports::messages::bound_settlement_reply(reply, None, Some(reason))
            }
            None => wefton_feature_ports::messages::bound_settlement_reply(
                reply,
                None,
                Some("evidence_unavailable"),
            ),
        }
    };
    let addressed = correlate_reply(request, result);
    let principal = wefton_policy_rules::rbac::Principal::Agent(request.agent_id.clone());
    let wefton_policy_rules::rbac::Principal::Agent(agent) = principal else {
        unreachable!()
    };
    let audit = wefton_feature_ports::messages::reply_settlement_audit(
        &request.project_id,
        &agent,
        &request.message_id,
        &request.runtime_session_id,
        &request.turn_id,
        &addressed,
    )?;
    let settlement = wefton_feature_ports::messages::ReplySettlement {
        project_id: request.project_id.clone(),
        agent_id: request.agent_id.clone(),
        message_id: request.message_id.clone(),
        turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        reply: settled,
        early: !wefton_contracts::turn_text::turn_ended_final(result),
        addressed_message_ids: addressed,
        audit,
    };
    settlement.validate()?;
    Ok(settlement)
}

pub fn drive_turn_supervisor(
    state: &mut wefton_session_rules::turn_supervisor::TurnSupervisorState,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    operation_clock: &wefton_contracts::platform_policy_records::OperationClock,
    progress: &wefton_session_rules::turn_supervisor::ProgressEvent,
) -> Result<
    Option<wefton_session_rules::turn_supervisor::TurnTimeoutReason>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::platform_policy_records::ClockReconcileStatus;
    use wefton_contracts::platform_records::ClockEvidence;
    use wefton_session_rules::turn_supervisor::{TurnTimeoutReason, record_progress};
    let observed = clock.reconcile_clock(operation_clock)?;
    if !matches!(
        observed.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    ) || observed.status == ClockReconcileStatus::ClockUnconfirmed
    {
        return Err(unavailable("clock_unconfirmed"));
    }
    let initial = operation_clock
        .elapsed_awake_ms
        .saturating_add(operation_clock.elapsed_suspend_ms);
    let current = observed
        .elapsed_awake_ms
        .saturating_add(observed.elapsed_suspend_ms);
    if current < initial {
        return Err(unavailable("clock_unconfirmed"));
    }
    let now = state.started_at_ms.saturating_add(current - initial);
    if let Some(reason) = record_progress(state, progress, now) {
        return Ok(Some(reason));
    }
    if observed.status == ClockReconcileStatus::Expired && state.fired_reason.is_none() {
        state.fired_reason = Some(TurnTimeoutReason::TimeoutTotal);
        return Ok(Some(TurnTimeoutReason::TimeoutTotal));
    }
    Ok(None)
}

pub(crate) trait SendClaimGuard: Send {
    fn claim(&self, boundary: &std::sync::atomic::AtomicU8) -> Result<bool, WeftonError>;
    fn check_retry(&self) -> Result<(), WeftonError> {
        Err(unavailable("retry_authority_unconfirmed"))
    }
    fn accepted(&self, _runtime_ref: &str) -> Result<(), WeftonError> {
        Err(unavailable("transport_accept_unconfirmed"))
    }
}

pub(crate) fn dispatch_supervised(
    request: &wefton_contracts::turn_contract::TurnRequest,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    settings: &TurnDispatchSettings,
    supervisor: &mut wefton_session_rules::turn_supervisor::TurnSupervisorState,
    on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    diagnostic: Box<dyn std::io::Write + Send>,
) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
    dispatch_supervised_guarded(
        request, transport, clock, settings, supervisor, on_event, diagnostic, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_supervised_guarded(
    request: &wefton_contracts::turn_contract::TurnRequest,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    settings: &TurnDispatchSettings,
    supervisor: &mut wefton_session_rules::turn_supervisor::TurnSupervisorState,
    on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    diagnostic: Box<dyn std::io::Write + Send>,
    guard: Option<Box<dyn SendClaimGuard>>,
) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
    dispatch_supervised_observed(
        request,
        transport,
        clock,
        settings,
        supervisor,
        on_event,
        diagnostic,
        guard,
        None,
        std::sync::Arc::default(),
        None,
    )
}

pub(crate) trait DurableObservation {
    fn tick(&mut self) -> Result<(), WeftonError>;
    fn event(
        &mut self,
        event: &wefton_contracts::turn_contract::TurnEvent,
    ) -> Result<(), WeftonError>;
    fn timeout(&mut self, reason: &str) -> Result<(), WeftonError>;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_supervised_observed(
    request: &wefton_contracts::turn_contract::TurnRequest,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    settings: &TurnDispatchSettings,
    supervisor: &mut wefton_session_rules::turn_supervisor::TurnSupervisorState,
    on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    diagnostic: Box<dyn std::io::Write + Send>,
    guard: Option<Box<dyn SendClaimGuard>>,
    mut observer: Option<&mut dyn DurableObservation>,
    send_boundary: std::sync::Arc<std::sync::atomic::AtomicU8>,
    event_clock: Option<std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>>,
) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use wefton_contracts::platform_policy_records::ClockReconcileStatus;
    use wefton_contracts::platform_records::ClockEvidence;
    use wefton_contracts::turn_contract::{
        CancellationReason, CancellationRequest, CleanupStatus, TurnEventKind,
    };
    use wefton_session_rules::turn_supervisor::{self, ProgressEvent, TurnTimeoutReason};
    if settings.heartbeat_s > super::turn_progress::heartbeat_max_s() {
        return Err(not_sent(
            request,
            WeftonError {
                code: ErrorCode::InvalidInput,
                message: "invalid heartbeat interval".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("heartbeat_invalid".into()),
                )]
                .into_iter()
                .collect(),
            },
        ));
    }
    let operation = &settings.operation_clock;
    let initial = operation
        .elapsed_awake_ms
        .saturating_add(operation.elapsed_suspend_ms);
    let read_clock = || -> Result<(u64, u64, bool, u64), WeftonError> {
        let observed = clock.reconcile_clock(operation)?;
        if observed.status == ClockReconcileStatus::ClockUnconfirmed
            || !matches!(
                observed.clock_evidence,
                ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
            )
        {
            return Err(unavailable("clock_unconfirmed"));
        }
        let elapsed = observed
            .elapsed_awake_ms
            .saturating_add(observed.elapsed_suspend_ms);
        let awake = observed
            .elapsed_awake_ms
            .checked_sub(operation.elapsed_awake_ms)
            .ok_or_else(|| unavailable("clock_unconfirmed"))?;
        Ok((
            elapsed
                .checked_sub(initial)
                .ok_or_else(|| unavailable("clock_unconfirmed"))?,
            awake,
            observed.status == ClockReconcileStatus::Expired || observed.remaining_ms == 0,
            observed.remaining_ms,
        ))
    };
    let (first_elapsed, first_awake, first_expired, _) =
        read_clock().map_err(|error| not_sent(request, error))?;
    if let Some(observer) = observer.as_deref_mut() {
        observer.tick().map_err(|error| not_sent(request, error))?;
    }
    let phase_origin = if supervisor.verified_progress_only() {
        first_elapsed
    } else {
        0
    };
    let elapsed_for_turn = |elapsed: u64| elapsed.saturating_sub(phase_origin);
    let awake_origin = if supervisor.verified_progress_only() {
        first_awake
    } else {
        0
    };
    let awake_for_turn = |awake: u64| awake.saturating_sub(awake_origin);
    // A receipt can sit in the bounded channel while the coordinator
    // writes a status or a reply. Stamp it at the transport on the same
    // boot's awake clock, before queueing it.
    let stamp_origin = match &operation.clock_evidence {
        ClockEvidence::VerifiedWithBaseline {
            boot_identity,
            awake_ms,
            ..
        } => awake_ms
            .checked_add(operation.elapsed_awake_ms)
            .and_then(|origin| origin.checked_add(awake_origin))
            .map(|origin| (boot_identity.clone(), origin)),
        _ => None,
    };
    let start_ms = supervisor.started_at_ms;
    let due = |supervisor: &wefton_session_rules::turn_supervisor::TurnSupervisorState,
               elapsed: u64,
               awake: u64,
               expired: bool,
               thought: Option<u64>|
     -> Option<TurnTimeoutReason> {
        if settings
            .turn_limits
            .max_turn_ms
            .is_some_and(|limit| elapsed >= limit)
        {
            return Some(TurnTimeoutReason::MaxTurnTime);
        }
        if expired || elapsed >= supervisor.total_ms {
            return Some(TurnTimeoutReason::TimeoutTotal);
        }
        if !supervisor.verified_progress_only()
            && thought
                .zip(settings.turn_limits.stall_ms)
                .is_some_and(|(start, limit)| awake.saturating_sub(start) >= limit)
        {
            return Some(TurnTimeoutReason::TimeoutStall);
        }
        if supervisor.waits_for_prompt() {
            None
        } else {
            turn_supervisor::timeout_reason_at(supervisor, start_ms.saturating_add(awake))
        }
    };
    let first_elapsed = elapsed_for_turn(first_elapsed);
    if let Some(reason) = due(
        supervisor,
        first_elapsed,
        awake_for_turn(first_awake),
        first_expired,
        None,
    ) {
        supervisor.fired_reason = Some(reason.clone());
        if let Some(observer) = observer.as_deref_mut() {
            observer.timeout(timeout_reason_text(&reason))?;
        }
        return Ok(timeout_result(
            request,
            reason,
            first_elapsed,
            CleanupStatus::VerifiedStopped,
        ));
    }
    let wakeup = Arc::new(Wakeup::default());
    let heartbeat = Arc::new(HeartbeatMailbox::default());
    let writer_mailbox = Arc::clone(&heartbeat);
    let (writer_done_tx, writer_done_rx) = mpsc::sync_channel(1);
    let writer = if settings.heartbeat_s > 0 {
        let writer_wakeup = Arc::clone(&wakeup);
        match worker::spawn("turn-heartbeat", move || {
            let _notify = NotifyOnDrop(writer_wakeup);
            let done = writer_done_tx;
            let mut diagnostic = diagnostic;
            let held = wefton_foundation::redact::held_value_registry();
            while let Some(snapshot) = writer_mailbox.next() {
                #[cfg(test)]
                let line = super::turn_progress::heartbeat_line(&snapshot);
                if super::turn_progress::emit_heartbeat(&snapshot, &held, &mut diagnostic).is_err()
                {
                    break;
                }
                #[cfg(test)]
                record_emitted_heartbeat(&snapshot.agent, &line);
            }
            drop(diagnostic);
            let _ = done.send(());
        }) {
            Ok(worker) => Some(worker),
            Err(_) => {
                return Err(not_sent(
                    request,
                    WeftonError {
                        code: ErrorCode::IoError,
                        message: "Turn supervision could not start".into(),
                        details: [(
                            "reason".into(),
                            JsonValue::String("turn_supervision_start_failed".into()),
                        )]
                        .into_iter()
                        .collect(),
                    },
                ));
            }
        }
    } else {
        None
    };
    let (events_tx, events_rx) = mpsc::sync_channel(64);
    let (finished_tx, finished_rx) = mpsc::sync_channel(1);
    let live = Arc::new(AtomicBool::new(true));
    let worker_boundary = Arc::clone(&send_boundary);
    let worker_live = Arc::clone(&live);
    let worker_transport = Arc::clone(&transport);
    let worker_request = request.clone();
    let observe_activity = supervisor.waits_for_prompt();
    let retry_clock = guard.as_ref().map(|_| clock.elapsed_origin());
    let retry_start = guard
        .as_ref()
        .and_then(|_| clock.deadline_after(std::time::Duration::ZERO));
    let send_wakeup = Arc::clone(&wakeup);
    let send_worker = worker::spawn("turn-send", move || {
        let notify = NotifyOnDrop(send_wakeup);
        let (events_tx, finished_tx) = (events_tx, finished_tx);
        let publish = |event| {
            if !worker_live.load(Ordering::Acquire) {
                return;
            }
            let stamped = event_clock.as_ref().zip(stamp_origin.as_ref())
                .and_then(|(clock, (boot, origin))| {
                    let (observed_boot, awake) = clock.awake_beat()?;
                    if observed_boot != *boot {
                        return None;
                    }
                    awake.checked_sub(*origin)
                })
                .map(|awake| start_ms.saturating_add(awake));
            if events_tx.send((event, stamped)).is_ok() {
                notify.0.notify();
            }
        };
        if !worker_live.load(Ordering::Acquire) {
            return;
        }
        let mut signal = |activity| {
            if observe_activity {
                publish(DispatchInput::Activity(activity));
            }
        };
        let claimed = match guard {
            Some(ref guard) => match guard.claim(&worker_boundary) {
                Ok(claimed) => claimed,
                Err(error) => {
                    // The guard can claim the boundary and then fail to advance
                    // the recovery journal (for example, a new hold). Only this
                    // worker can send, and it has not called the transport yet.
                    // Close the boundary before the host can settle the error.
                    let previous = worker_boundary.swap(2, Ordering::AcqRel);
                    let error = if previous == 2
                        || matches!(error.details.get("send_state"), Some(JsonValue::String(state)) if state == "unknown")
                    {
                        error
                    } else {
                        not_sent(&worker_request, error)
                    };
                    let _ = finished_tx.send(Err(error));
                    return;
                }
            },
            None => worker_boundary
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok(),
        };
        if !claimed {
            return;
        }
        // From here the turn may reach the model, unless the send claim fails.
        let outcome = match guard {
            Some(guard) => {
                wefton_feature_ports::turn_end::note_send_begun();
                let backoff = wefton_session_rules::runtime_failure::BackoffSettings {
                    base_ms: 100, max_ms: 500, max_attempts: 3,
                };
                let mut attempt = 0;
                let mut waited = std::time::Duration::ZERO;
                loop {
                    attempt += 1;
                    let mut accepted = false;
                    let mut observed = false;
                    let outcome = worker_transport.send_turn_observed(
                        &worker_request,
                        Some(&mut |runtime_ref| { accepted = true; guard.accepted(runtime_ref) }),
                        &mut signal,
                        &mut |event| {
                            observed = true;
                            publish(DispatchInput::Event(event));
                        },
                    );
                    let Err(ref error) = outcome else { break outcome; };
                    let no_effect = matches!(error.details.get("send_state"), Some(JsonValue::String(state)) if state == "not_sent");
                    // The retry reads the transport's typed value or its
                    // masked words only, never raw text (which may echo).
                    let verdict = wefton_session_rules::runtime_failure::classify_fault(&wefton_contracts::vendor_fault::VendorFault::from_error_record(error));
                    if accepted || observed || !no_effect || !matches!(verdict.class, wefton_session_rules::runtime_failure::FailureClass::Overloaded | wefton_session_rules::runtime_failure::FailureClass::ProviderError) {
                        break outcome;
                    }
                    let classification = Some(wefton_session_rules::runtime_failure::FailureClassification { category: verdict.class, retryable: true });
                    let retry = wefton_session_rules::turn_retry::schedule_retry(&wefton_session_rules::turn_retry::RetryInput {
                        classification, attempt, max_attempts: backoff.max_attempts, backoff: backoff.clone(), retry_after_ms: None, os_error_code: None,
                    }, 1.0);
                    if retry.decision != wefton_session_rules::turn_retry::RetryDecision::Retry {
                        break outcome;
                    }
                    let (Some(retry_clock), Some(retry_start)) = (retry_clock.as_ref(), retry_start) else { break outcome; };
                    let delay = std::time::Duration::from_millis(retry.delay_ms);
                    let Some(until) = retry_clock().max(waited).checked_add(delay) else { break outcome; };
                    let Some(deadline) = retry_start.checked_add(until) else { break outcome; };
                    if deadline >= worker_request.deadline.expires_at { break outcome; }
                    let mut remaining = delay;
                    while !remaining.is_zero() && worker_live.load(Ordering::Acquire) {
                        let step = remaining.min(std::time::Duration::from_millis(10));
                        std::thread::sleep(step);
                        waited = waited.saturating_add(step);
                        remaining = remaining.saturating_sub(step);
                    }
                    if !worker_live.load(Ordering::Acquire) { break outcome; }
                    if retry_start.checked_add(retry_clock().max(waited))
                        .is_none_or(|now| now >= worker_request.deadline.expires_at) { break outcome; }
                    if let Err(error) = guard.check_retry() {
                        if wefton_state_ports::effects::is_suspended(&error) {
                            // The previous attempt explicitly proved not_sent,
                            // with no event or acceptance. Release its route.
                            worker_boundary.store(2, Ordering::Release);
                            break Err(not_sent(&worker_request, error));
                        }
                        break Err(error);
                    }
                }
            },
            None => {
                wefton_feature_ports::turn_end::note_send_begun();
                worker_transport.send_turn_observed(
                    &worker_request,
                    None,
                    &mut signal,
                    &mut |event| publish(DispatchInput::Event(event)),
                )
            }
        };
        let _ = finished_tx.send(outcome);
    })
    .map_err(|_| {
        heartbeat.stop();
        not_sent(
            request,
            WeftonError {
                code: ErrorCode::IoError,
                message: "Turn supervision could not start".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("turn_supervision_start_failed".into()),
                )]
                .into_iter()
                .collect(),
            },
        )
    })?;
    let mut thought = None;
    let mut events = 0_u64;
    let mut tool_calls = 0_u64;
    let mut last_event = 0_u64;
    let heartbeat_ms = settings.heartbeat_s.saturating_mul(1000);
    let mut next_heartbeat = heartbeat_ms;
    let mut completion = None;
    let mut terminal_event = None;
    let mut observation_fault = None;
    let (reason, elapsed, awake) = loop {
        let (elapsed, awake, expired, remaining) = match read_clock() {
            Ok((elapsed, awake, expired, remaining)) => (
                elapsed_for_turn(elapsed),
                awake_for_turn(awake),
                expired,
                remaining,
            ),
            Err(error) => {
                live.store(false, Ordering::Release);
                let before_send = send_boundary
                    .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok();
                drop(events_rx);
                heartbeat.stop();
                if before_send {
                    return Err(not_sent(request, error));
                }
                interrupt_after_error(
                    &transport,
                    request,
                    settings.cancellation_revision,
                    clock,
                    &finished_rx,
                    writer.as_ref().map(|_| &writer_done_rx),
                    &wakeup,
                );
                return Err(error);
            }
        };
        if let Some(reason) = due(supervisor, elapsed, awake, expired, thought) {
            break (reason, elapsed, awake);
        }
        if let Some(observer) = observer.as_deref_mut()
            && let Err(error) = observer.tick()
        {
            observation_fault = Some(error);
            break (TurnTimeoutReason::Timeout, elapsed, awake);
        }
        if heartbeat_ms > 0 && elapsed >= next_heartbeat {
            #[cfg(test)]
            worker::observe(worker::WaitStage::BeforeOffer(&heartbeat));
            heartbeat.offer(super::turn_progress::HeartbeatSnapshot {
                agent: settings.agent_id.clone(),
                elapsed_s: elapsed / 1000,
                events,
                tool_calls,
                last_event_s: last_event / 1000,
            });
            #[cfg(test)]
            worker::observe(worker::WaitStage::AfterOffer);
            next_heartbeat = elapsed.saturating_add(heartbeat_ms);
        }
        let send_disconnected = if completion.is_none() {
            match finished_rx.try_recv() {
                Ok(outcome) => {
                    completion = Some(outcome);
                    false
                }
                Err(mpsc::TryRecvError::Disconnected) => true,
                Err(mpsc::TryRecvError::Empty) => false,
            }
        } else {
            false
        };
        let awake_at = start_ms.saturating_add(awake);
        match events_rx.try_recv() {
            Ok((DispatchInput::Activity(TurnActivity::PromptHandedOver), stamped)) => {
                supervisor.hand_over(stamped.unwrap_or(awake_at));
            }
            Ok((DispatchInput::Activity(TurnActivity::RuntimeActivity), stamped)) => {
                turn_supervisor::record_progress(
                    supervisor,
                    &ProgressEvent::RuntimeActivity,
                    stamped.unwrap_or(awake_at),
                );
            }
            Ok((DispatchInput::Event(mut event), stamped)) => {
                event.redact();
                if event.turn_id != request.turn_id
                    || event.runtime_session_id != request.runtime_session_id
                {
                    live.store(false, Ordering::Release);
                    drop(events_rx);
                    heartbeat.stop();
                    interrupt_after_error(
                        &transport,
                        request,
                        settings.cancellation_revision,
                        clock,
                        &finished_rx,
                        writer.as_ref().map(|_| &writer_done_rx),
                        &wakeup,
                    );
                    return Err(WeftonError {
                        code: ErrorCode::IntegrityFailure,
                        message: "turn event identity mismatch".into(),
                        details: Default::default(),
                    });
                }
                if terminal_event.is_some() {
                    live.store(false, Ordering::Release);
                    drop(events_rx);
                    heartbeat.stop();
                    interrupt_after_error(
                        &transport,
                        request,
                        settings.cancellation_revision,
                        clock,
                        &finished_rx,
                        writer.as_ref().map(|_| &writer_done_rx),
                        &wakeup,
                    );
                    return Err(WeftonError {
                        code: ErrorCode::IntegrityFailure,
                        message: "event after terminal event".into(),
                        details: Default::default(),
                    });
                }
                if matches!(
                    event.event,
                    TurnEventKind::Completed { .. } | TurnEventKind::Failed { .. }
                ) {
                    terminal_event = Some(event);
                    continue;
                }
                events = events.saturating_add(1);
                last_event = elapsed;
                let progress = match &event.event {
                    TurnEventKind::Text { text } => {
                        if !text.is_empty() {
                            thought = None;
                        }
                        Some(ProgressEvent::Output {
                            bytes: text.len() as u64,
                        })
                    }
                    TurnEventKind::ToolStart { activity_id } => {
                        tool_calls = tool_calls.saturating_add(1);
                        Some(ProgressEvent::ToolStart {
                            activity_id: activity_id.clone(),
                        })
                    }
                    TurnEventKind::ToolEnd { activity_id } => {
                        thought = None;
                        Some(ProgressEvent::ToolEnd {
                            activity_id: activity_id.clone(),
                        })
                    }
                    TurnEventKind::Progress { detail } if tool_fact(detail).is_some() => {
                        tool_fact(detail)
                    }
                    TurnEventKind::Progress { detail } => {
                        if matches!(detail, JsonValue::Object(map) if matches!(map.get("kind"), Some(JsonValue::String(value)) if value == "thought"))
                        {
                            thought.get_or_insert(awake);
                        }
                        let account_or_host_metadata = matches!(detail, JsonValue::Object(map)
                            if map.contains_key("tool_activity")
                                || matches!(map.get("kind"), Some(JsonValue::String(kind)) if kind == "account/rateLimits/updated"));
                        (!supervisor.verified_progress_only()
                            || (supervisor.waits_for_prompt() && !account_or_host_metadata))
                            .then_some(ProgressEvent::RuntimeActivity)
                    }
                    TurnEventKind::Started => None,
                    _ => supervisor
                        .waits_for_prompt()
                        .then_some(ProgressEvent::RuntimeActivity),
                };
                if let Some(progress) = progress
                    && let Some(reason) = turn_supervisor::record_progress(
                        supervisor,
                        &progress,
                        stamped.unwrap_or(awake_at),
                    )
                {
                    break (reason, elapsed, awake);
                }
                if let Some(observer) = observer.as_deref_mut()
                    && let Err(error) = observer.event(&event)
                {
                    observation_fault = Some(error);
                    break (TurnTimeoutReason::Timeout, elapsed, awake);
                }
                on_event(event);
                if supervisor.waits_for_prompt()
                    && let Some(reason) =
                        turn_supervisor::silence_timeout_at(supervisor, stamped.unwrap_or(awake_at))
                {
                    break (reason, elapsed, awake);
                }
            }
            Err(mpsc::TryRecvError::Disconnected) if completion.is_some() => {
                let mut outcome = completion.take().expect("completion checked");
                if let Ok(result) = &mut outcome {
                    result.redact();
                }
                live.store(false, Ordering::Release);
                heartbeat.stop();
                let _ = send_worker.join();
                if let Some(writer) = writer {
                    let budget = cleanup_budget(request);
                    #[cfg(test)]
                    worker::observe(worker::WaitStage::WriterWait);
                    if writer_done_rx.recv_timeout(budget).is_ok() {
                        let _ = writer.join();
                    } else if let Ok(result) = &mut outcome {
                        result.cleanup = CleanupStatus::CleanupUnconfirmed;
                    }
                }
                if matches!(&outcome, Ok(result) if result.cleanup == CleanupStatus::VerifiedStopped)
                    && let Some(event) = terminal_event
                {
                    on_event(event);
                }
                return outcome;
            }
            Err(mpsc::TryRecvError::Disconnected) if send_disconnected => {
                live.store(false, Ordering::Release);
                heartbeat.stop();
                let _ = send_worker.join();
                return Err(WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message: "turn worker ended without a result".into(),
                    details: Default::default(),
                });
            }
            _ => {
                if supervisor.waits_for_prompt()
                    && let Some(reason) = turn_supervisor::silence_timeout_at(supervisor, awake_at)
                {
                    break (reason, elapsed, awake);
                }
                let mut bound = remaining.min(Wakeup::recheck_ms());
                if heartbeat_ms > 0 {
                    bound = bound.min(next_heartbeat.saturating_sub(elapsed));
                }
                // With progress held fixed, a due limit stays due. Find
                // the first deadline on either clock by bisection.
                let due_by = |offset| {
                    due(
                        supervisor,
                        elapsed.saturating_add(offset),
                        awake.saturating_add(offset),
                        false,
                        thought,
                    )
                    .is_some()
                        || (supervisor.waits_for_prompt()
                            && turn_supervisor::silence_timeout_at(
                                supervisor,
                                awake_at.saturating_add(offset),
                            )
                            .is_some())
                };
                if bound > 0 && due_by(bound) {
                    let mut first = 1;
                    while first < bound {
                        let middle = first + (bound - first) / 2;
                        if due_by(middle) {
                            bound = middle;
                        } else {
                            first = middle + 1;
                        }
                    }
                }
                wakeup.wait(std::time::Duration::from_millis(bound));
            }
        }
    };
    supervisor.silence_at_timeout = supervisor.silence(start_ms.saturating_add(awake));
    supervisor.fired_reason = Some(reason.clone());
    live.store(false, Ordering::Release);
    let before_send =
        send_boundary.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire) != Err(1);
    drop(events_rx);
    heartbeat.stop();
    if observation_fault.is_none()
        && let Some(observer) = observer
        && let Err(error) = observer.timeout(timeout_reason_text(&reason))
    {
        observation_fault = Some(error);
    }
    if before_send {
        let error = observation_fault.unwrap_or_else(|| WeftonError {
            code: ErrorCode::IoError,
            message: "Turn timed out before send".into(),
            details: [(
                "reason".into(),
                JsonValue::String(timeout_reason_text(&reason).into()),
            )]
            .into_iter()
            .collect(),
        });
        return Err(not_sent(request, error));
    }
    let cancel = CancellationRequest {
        caller: None,
        turn_id: request.turn_id.clone(),
        revision: settings.cancellation_revision,
        reason: CancellationReason {
            reason: timeout_reason_text(&reason).into(),
        },
        deadline: request.deadline.clone(),
    };
    let control_transport = Arc::clone(&transport);
    let (control_tx, control_rx) = mpsc::sync_channel(1);
    let control_wakeup = Arc::clone(&wakeup);
    let control = std::thread::Builder::new()
        .name("turn-interrupt".into())
        .spawn(move || {
            let _notify = NotifyOnDrop(control_wakeup);
            let tx = control_tx;
            let _ = tx.send(control_transport.interrupt(&cancel));
        });
    let control = match control {
        Ok(worker) => worker,
        Err(_) => {
            if let Some(error) = observation_fault {
                return Err(error);
            }
            return Ok(timeout_result(
                request,
                reason,
                elapsed,
                CleanupStatus::CleanupUnconfirmed,
            ));
        }
    };
    let cleanup_clock = clock.elapsed_origin();
    let budget = cleanup_budget(request);
    let mut stopped = completion;
    let mut control_result = None;
    let mut writer_finished = writer.is_none();
    while cleanup_clock() < budget {
        if stopped.is_none() {
            stopped = finished_rx.try_recv().ok();
        }
        if control_result.is_none() {
            control_result = control_rx.try_recv().ok();
        }
        if !writer_finished {
            writer_finished = writer_done_rx.try_recv().is_ok();
        }
        if stopped.is_some() && control_result.is_some() && writer_finished {
            break;
        }
        if !wakeup.wait(budget.saturating_sub(cleanup_clock())) {
            break;
        }
    }
    if !supervisor.verified_progress_only()
        && let Some(Err(error)) = control_result.as_ref()
    {
        return Err(error.clone());
    }
    let verified = stopped.is_some()
        && writer_finished
        && matches!(
            control_result.as_ref(),
            Some(Ok(result)) if result.cleanup == CleanupStatus::VerifiedStopped
                && result.turn_id == request.turn_id
                && result.runtime_session_id == request.runtime_session_id
        );
    if stopped.is_some() {
        let _ = send_worker.join();
    }
    if control_result.is_some() {
        let _ = control.join();
    }
    if writer_finished && let Some(writer) = writer {
        let _ = writer.join();
    }
    if let Some(error) = observation_fault {
        return Err(error);
    }
    let mut timed_out = timeout_result(
        request,
        reason,
        elapsed,
        if verified {
            CleanupStatus::VerifiedStopped
        } else {
            CleanupStatus::CleanupUnconfirmed
        },
    );
    if let Some(Ok(mut result)) = stopped {
        result.redact();
        timed_out.reply = result.reply;
        timed_out.usage = result.usage;
        timed_out.refusals = result.refusals;
    }
    // Refusals are told on every end of a turn: a turn that refused
    // and then timed out keeps the refusals the interrupt reports.
    if let Some(Ok(interrupted)) = control_result
        && interrupted.turn_id == request.turn_id
        && interrupted.runtime_session_id == request.runtime_session_id
        && timed_out.refusals.is_empty()
    {
        timed_out.refusals = interrupted.refusals;
    }
    Ok(timed_out)
}

/// What a fact about one running tool means to the supervisor.
fn tool_fact(detail: &JsonValue) -> Option<wefton_session_rules::turn_supervisor::ProgressEvent> {
    use wefton_session_rules::turn_supervisor::ProgressEvent;
    let JsonValue::Object(fields) = detail else {
        return None;
    };
    let (Some(JsonValue::String(kind)), Some(JsonValue::String(id))) =
        (fields.get("kind"), fields.get("activity_id"))
    else {
        return None;
    };
    let activity_id = id.clone();
    match kind.as_str() {
        "tool_output" => Some(ProgressEvent::ToolOutput { activity_id }),
        "tool_background" => Some(ProgressEvent::ToolBackground { activity_id }),
        _ => None,
    }
}

fn timeout_reason_text(
    reason: &wefton_session_rules::turn_supervisor::TurnTimeoutReason,
) -> &'static str {
    use wefton_session_rules::turn_supervisor::TurnTimeoutReason::*;
    match reason {
        MaxTurnTime => "max_turn_time",
        TimeoutTotal => "timeout_total",
        TimeoutStall => "timeout_stall",
        TimeoutTool => "timeout_tool",
        TimeoutIdle => "timeout_idle",
        TimeoutFirstEvent => "timeout_first_event",
        Timeout => "timeout",
    }
}

fn timeout_result(
    request: &wefton_contracts::turn_contract::TurnRequest,
    reason: wefton_session_rules::turn_supervisor::TurnTimeoutReason,
    elapsed: u64,
    cleanup: wefton_contracts::turn_contract::CleanupStatus,
) -> wefton_contracts::turn_contract::TurnResult {
    wefton_contracts::turn_contract::TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: false,
        status: wefton_contracts::turn_contract::TurnStatus::TimedOut,
        reply: None,
        reason: Some(timeout_reason_text(&reason).to_string()),
        turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        request_message_ids: request.prompt_member_ids.clone(),
        addressed_message_ids: Vec::new(),
        duration_ms: elapsed,
        exit_code: None,
        os_error_code: None,
        cleanup,
        usage: None,
    }
}
fn interrupt_after_error(
    transport: &std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    request: &wefton_contracts::turn_contract::TurnRequest,
    revision: u64,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    send_done: &std::sync::mpsc::Receiver<
        Result<wefton_contracts::turn_contract::TurnResult, WeftonError>,
    >,
    writer_done: Option<&std::sync::mpsc::Receiver<()>>,
    wakeup: &std::sync::Arc<Wakeup>,
) {
    use wefton_contracts::turn_contract::{CancellationReason, CancellationRequest};
    let cancel = CancellationRequest {
        caller: None,
        turn_id: request.turn_id.clone(),
        revision,
        reason: CancellationReason {
            reason: "supervision_error".into(),
        },
        deadline: request.deadline.clone(),
    };
    let transport = std::sync::Arc::clone(transport);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let control_wakeup = std::sync::Arc::clone(wakeup);
    let control = std::thread::Builder::new()
        .name("turn-error-cleanup".into())
        .spawn(move || {
            let _notify = NotifyOnDrop(control_wakeup);
            let done = tx;
            let _ = done.send(transport.interrupt(&cancel));
        });
    let Ok(control) = control else {
        return;
    };
    let elapsed = clock.elapsed_origin();
    let budget = cleanup_budget(request);
    let mut send_finished = false;
    let mut control_finished = false;
    let mut writer_finished = writer_done.is_none();
    while elapsed() < budget {
        if !send_finished {
            send_finished = send_done.try_recv().is_ok();
        }
        if !control_finished {
            control_finished = rx.try_recv().is_ok();
        }
        if !writer_finished && let Some(writer_done) = writer_done {
            writer_finished = writer_done.try_recv().is_ok();
        }
        if send_finished && control_finished && writer_finished {
            break;
        }
        if !wakeup.wait(budget.saturating_sub(elapsed())) {
            break;
        }
    }
    if control_finished {
        let _ = control.join();
    }
}

fn cleanup_budget(request: &wefton_contracts::turn_contract::TurnRequest) -> std::time::Duration {
    request
        .deadline
        .cleanup_budget
        .min(std::time::Duration::from_secs(5))
}

#[cfg(test)]
mod heartbeat_interval_tests {
    use super::heartbeat_interval_s;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    fn limits(value: Option<JsonValue>) -> JsonValue {
        let mut fields = std::collections::BTreeMap::new();
        if let Some(value) = value {
            fields.insert("heartbeat_s".to_string(), value);
        }
        JsonValue::Object(fields)
    }

    fn signed(value: i64) -> JsonValue {
        JsonValue::Number(JsonNumber::Signed(value))
    }

    fn unsigned(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    fn float(value: f64) -> JsonValue {
        JsonValue::Number(JsonNumber::Float(value))
    }

    #[test]
    fn missing_key_falls_back_to_the_default_interval() {
        assert_eq!(
            heartbeat_interval_s(&limits(None)),
            super::super::turn_progress::heartbeat_default_s()
        );
        assert_eq!(
            heartbeat_interval_s(&JsonValue::Null),
            super::super::turn_progress::heartbeat_default_s()
        );
    }

    #[test]
    fn explicit_zero_keeps_the_heartbeat_off() {
        assert_eq!(heartbeat_interval_s(&limits(Some(signed(0)))), 0);
        assert_eq!(
            heartbeat_interval_s(&limits(Some(JsonValue::Number(JsonNumber::Unsigned(0))))),
            0
        );
    }

    #[test]
    fn configured_interval_is_returned() {
        assert_eq!(heartbeat_interval_s(&limits(Some(signed(1)))), 1);
        assert_eq!(heartbeat_interval_s(&limits(Some(signed(3600)))), 3600);
        assert_eq!(
            heartbeat_interval_s(&limits(Some(JsonValue::Number(JsonNumber::Unsigned(1))))),
            1
        );
        assert_eq!(
            heartbeat_interval_s(&limits(Some(JsonValue::Number(JsonNumber::Unsigned(3600))))),
            3600
        );
    }

    #[test]
    fn unsigned_interval_is_returned() {
        // The limits command writes `heartbeat_s=2` unsigned; the reader must
        // honor it, or the key can never take effect.
        assert_eq!(heartbeat_interval_s(&limits(Some(unsigned(2)))), 2);
        assert_eq!(heartbeat_interval_s(&limits(Some(unsigned(0)))), 0);
    }

    #[test]
    fn validated_whole_floats_are_honored_or_rejected() {
        // The limits command parses `heartbeat_s=2.0` as a float, and
        // validation accepts whole floats ("must be a whole number"), but
        // the reader below drops them: a validated setting is silently a
        // no-op, the same shape the Unsigned arm just fixed. Either the
        // reader honors it or validation rejects it.
        let value = JsonValue::Number(JsonNumber::Float(2.0));
        let valid = wefton_policy_rules::policy_limits::validate_heartbeat_limit(&value).is_ok();
        let honored = heartbeat_interval_s(&limits(Some(value))) == 2;
        assert_eq!(valid, honored, "validate and read disagree on 2.0");
    }

    #[test]
    fn rejected_values_fall_back_to_the_default_interval() {
        let fallback = super::super::turn_progress::heartbeat_default_s();
        assert_eq!(heartbeat_interval_s(&limits(Some(signed(-1)))), fallback);
        assert_eq!(heartbeat_interval_s(&limits(Some(signed(3601)))), fallback);
        assert_eq!(
            heartbeat_interval_s(&limits(Some(JsonValue::String("1".into())))),
            fallback
        );
        // Whole floats validate ("must be a whole number"), so the shared
        // reader honors them; only a fractional float falls back.
        assert_eq!(heartbeat_interval_s(&limits(Some(float(1.0)))), 1);
        assert_eq!(
            heartbeat_interval_s(&limits(Some(JsonValue::Number(JsonNumber::Float(1.5))))),
            fallback
        );
    }
}
