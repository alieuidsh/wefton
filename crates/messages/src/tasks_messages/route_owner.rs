//! Identify the host that owns a message delivery, including the period before
//! the transport opens. A run ID can be reused, so the lifecycle lock and the
//! reply fence both name the individual turn.
use super::recovery_settlement::{DoorSource, ROUTE_RUN_ID, RecoveryBatch, RecoverySettlement};
use std::{
    path::PathBuf,
    time::{Duration, UNIX_EPOCH},
};
use wefton_contracts::stall_zero::{DispatchClaimV1, DispatchPhase, EndClass, TurnEndEvidenceV1};
use wefton_execution_ports::runner_host::{RunnerHostPort, StartComparison};
use wefton_feature_ports::messages::{ReplySettlement, RouteRun};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::{
    leader_inbox,
    stall_zero::DispatchLedger,
    store::{AdvisoryLock, AuditedChange, Bounded, InsertRecord, StorePort, StoredRecord},
};

pub(super) const RUNS: &str = "message-route-runs";
pub const RUNNER_STOP: &str = "runner_stop";
pub const ROUTE_TURN: &str = "route_turn_id";
pub use wefton_task_rules::msg_state::MAY_HAVE_SENT;
pub(super) const PENDING_SEND: &str = "route_pending_attempt_id";
pub(super) const UNCERTAIN_OUTCOME: &str = "uncertain_send";
pub const UNCERTAIN_ATTEMPT: &str = "route_uncertain_attempt_id";
pub(super) const ROUTE_PROOF: &str = "route_proof";
pub const WAKE_FAILURES: &str = "runner-wake-failures";
pub const START_FAILED: &str = "start_failed_repeatedly";
const START_REFUSAL: &str = "start_refusal";

pub(crate) fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

pub fn prior_try_may_have_sent(message: &StoredRecord) -> bool {
    field(message, MAY_HAVE_SENT).is_some()
}

fn number(row: &StoredRecord, key: &str) -> Option<u64> {
    super::recovery_ops::u64_of(row.fields.get(key))
}

pub(crate) fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Message route recovery is incomplete / 訊息路由未完成復原".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub fn lock_host(store: &dyn StorePort, turn: &str) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
    wefton_foundation::core_ids::validate_id(turn)?;
    store.acquire_file_lock(
        &PathBuf::from(format!("locks/message-route-{turn}.lock")),
        &wefton_state_ports::store::LockOptions {
            timeout: Duration::ZERO,
            ..wefton_state_ports::store::default_lock_options()
        },
    )
}

pub(super) fn run_record(run: &RouteRun<'_>, message: &str) -> InsertRecord {
    let mut fields = [
        ("run_id".into(), JsonValue::String(run.run_id.into())),
        ("message_id".into(), JsonValue::String(message.into())),
        (
            "pid".into(),
            JsonValue::Number(JsonNumber::Unsigned(run.pid.into())),
        ),
        ("status".into(), JsonValue::String("running".into())),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    if let Some(start) = run
        .started_at
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
    {
        fields.insert(
            "start_secs".into(),
            JsonValue::Number(JsonNumber::Unsigned(start.as_secs())),
        );
        fields.insert(
            "start_nanos".into(),
            JsonValue::Number(JsonNumber::Unsigned(start.subsec_nanos().into())),
        );
    }
    if let Some((dispatch, generation)) = run.dispatch {
        fields.insert("dispatch_id".into(), JsonValue::String(dispatch.into()));
        fields.insert(
            "dispatch_generation".into(),
            JsonValue::Number(JsonNumber::Unsigned(generation)),
        );
    }
    InsertRecord {
        id: run.turn_id.into(),
        fields,
    }
}

/// An exact checkpoint is evidence that this route ended at the vendor.
pub fn early_route_end(
    store: &dyn StorePort,
    project: &str,
    message: &StoredRecord,
    run: &str,
    turn: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    Ok(store.get("turn-intents", turn)?.filter(|intent| {
        field(intent, "projectId") == Some(project)
            && field(intent, "messageId") == Some(message.id.as_str())
            && field(intent, "agentId") == field(message, "to")
            && field(intent, "runId") == Some(run)
            && intent.fields.get("early") == Some(&JsonValue::Bool(true))
            && field(intent, "end").is_some()
    }))
}

/// Release the running state when a host returns while its process stays up.
pub fn finish_host(store: &dyn StorePort, turn: &str) {
    let Ok(Some(run)) = store.get(RUNS, turn) else {
        return;
    };
    let Some(message) = field(&run, "message_id") else {
        return;
    };
    let Ok(row) = store.get("messages", message) else {
        return;
    };
    if row
        .as_ref()
        .is_some_and(|row| field(row, ROUTE_TURN) == Some(turn) && in_flight(row))
    {
        let _ = store.update(RUNS, turn, Some(run.version), &mut |row| {
            row.fields
                .insert("status".into(), JsonValue::String("stopped".into()));
            Ok(None)
        });
    } else {
        let _ = store.delete(RUNS, turn, Some(run.version));
    }
}

/// Keep the checked diagnostic with the owning route. Route recovery can
/// count and settle this attempt even if the session exits before the wake
/// watcher has collected its output.
pub fn record_start_refusal(
    store: &dyn StorePort,
    turn: &str,
    message: &str,
    refusal: &WeftonError,
) -> Result<(), WeftonError> {
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
        store,
        field(
            &store
                .get("messages", message)?
                .ok_or_else(|| error(ErrorCode::Conflict, "message_route_changed"))?,
            "project_id",
        )
        .ok_or_else(|| error(ErrorCode::Conflict, "message_route_changed"))?,
    )?;
    let row = store
        .get("messages", message)?
        .ok_or_else(|| error(ErrorCode::Conflict, "message_route_changed"))?;
    let owner = store
        .get(RUNS, turn)?
        .ok_or_else(|| error(ErrorCode::Conflict, "message_route_changed"))?;
    if field(&row, ROUTE_TURN) != Some(turn)
        || field(&row, "delivery_state") != Some("ROUTED")
        || field(&owner, "message_id") != Some(message)
        || field(&owner, "run_id") != field(&row, ROUTE_RUN_ID)
        || field(&owner, "status") != Some("running")
    {
        return Err(error(ErrorCode::Conflict, "message_route_changed"));
    }
    let reason: String = refusal.message.chars().take(1_200).collect();
    store.update(RUNS, turn, Some(owner.version), &mut |record| {
        record
            .fields
            .insert(START_REFUSAL.into(), JsonValue::String(reason.clone()));
        Ok(None)
    })?;
    lock.release()
}

/// Tie a stop to the wake and the exact route host it ended.
pub fn note_runner_stop(
    store: &dyn StorePort,
    project: &str,
    wake: &StoredRecord,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::project_lock::ProjectLock;
    let _lock = ProjectLock::acquire(store, project)?;
    let Some(message) = field(wake, "message_id") else {
        return Ok(());
    };
    let Some(run_id) = field(wake, "run_id") else {
        return Ok(());
    };
    let Some(pid) = number(wake, "pid").filter(|pid| *pid > 1) else {
        return Ok(());
    };
    let Some(row) = store.get("messages", message)? else {
        return Ok(());
    };
    let Some(turn) = field(&row, ROUTE_TURN).filter(|_| in_flight(&row)) else {
        return Ok(());
    };
    let Some(run) = store.get(RUNS, turn)? else {
        return Ok(());
    };
    if field(&run, "message_id") == Some(message)
        && field(&row, ROUTE_RUN_ID) == Some(run_id)
        && field(&run, "run_id") == Some(run_id)
        && number(&run, "pid") == Some(pid)
        && field(&run, "endReason").is_none()
    {
        store.update(RUNS, turn, Some(run.version), &mut |run| {
            run.fields
                .insert("endReason".into(), JsonValue::String(RUNNER_STOP.into()));
            Ok(None)
        })?;
    }
    Ok(())
}

pub(super) fn in_flight(row: &StoredRecord) -> bool {
    matches!(field(row, "delivery_state"), Some("ROUTED" | "INJECTED"))
}

pub fn owns_active_route(message: &StoredRecord, run: &str) -> bool {
    in_flight(message)
        && field(message, ROUTE_TURN).is_some()
        && field(message, ROUTE_RUN_ID) == Some(run)
}

pub(super) fn check_reply(message: &StoredRecord, turn: &str) -> Result<(), WeftonError> {
    if message.fields.contains_key(ROUTE_TURN)
        && (field(message, ROUTE_TURN) != Some(turn) || !in_flight(message))
    {
        return Err(error(ErrorCode::StaleEpoch, "message_route_owner_changed"));
    }
    Ok(())
}

pub(crate) fn bounded(
    store: &dyn StorePort,
    collection: &str,
    filter: &dyn Fn(&StoredRecord) -> bool,
    limit: usize,
) -> Result<Vec<StoredRecord>, WeftonError> {
    match store.list_bounded(collection, filter, limit, 100_000)? {
        Bounded::Complete(rows) => Ok(rows),
        Bounded::Exceeded { .. } => {
            Err(error(ErrorCode::LimitExceeded, "message_route_scan_limit"))
        }
    }
}

pub(super) fn assigned_run(
    store: &dyn StorePort,
    message: &StoredRecord,
) -> Result<Option<StoredRecord>, WeftonError> {
    let id = field(message, ROUTE_RUN_ID);
    if let Some(id) = id
        && let Some(run) = store.get("runs", id)?
    {
        return Ok(Some(run));
    }
    let mut runs = bounded(
        store,
        "runs",
        &|run| {
            field(run, "requestMessageId") == Some(message.id.as_str())
                && id.is_none_or(|id| field(run, "runId") == Some(id))
        },
        64,
    )?;
    if runs.len() > 1 {
        // History may have several runs for a retry. Only an active one can
        // own the route, and an ambiguous active owner must be left alone.
        runs.retain(|run| field(run, "status") == Some("running"));
        if runs.len() > 1 {
            return Err(error(ErrorCode::Conflict, "message_route_run_ambiguous"));
        }
    }
    Ok(runs.pop())
}

/// Older routes did not link to a host turn. Their turn context can still
/// identify the admission using the message and, when present, its run.
fn legacy_route_attempt(
    store: &dyn StorePort,
    message: &StoredRecord,
    run: Option<&str>,
) -> Result<Option<(String, String)>, WeftonError> {
    let contexts = bounded(
        store,
        "turn-contexts",
        &|row| {
            field(row, "message_id") == Some(message.id.as_str())
                && field(row, "agent_id") == field(message, "to")
        },
        128,
    )?;
    let mut attempts = contexts
        .iter()
        .filter_map(|row| {
            let JsonValue::Object(work) = row.fields.get("work_identity")? else {
                return None;
            };
            let (JsonValue::String(owner), JsonValue::String(turn)) =
                (work.get("run_id")?, work.get("turn_id")?)
            else {
                return None;
            };
            run.is_none_or(|run| run == owner)
                .then_some((number(row, "attempt"), owner, turn))
        })
        .collect::<Vec<_>>();
    attempts.sort_unstable_by_key(|(ordinal, _, _)| *ordinal);
    let Some((ordinal, owner, turn)) = attempts.pop() else {
        return Ok(None);
    };
    if attempts
        .last()
        .is_some_and(|(prior, _, _)| *prior == ordinal)
    {
        return Err(error(
            ErrorCode::Conflict,
            "message_route_attempt_ambiguous",
        ));
    }
    Ok(Some((owner.clone(), turn.clone())))
}

pub(super) enum Owner {
    Living,
    Gone(Option<StoredRecord>),
    Unknown(WeftonError),
}

pub(super) fn route_owner(
    store: &dyn StorePort,
    host: &dyn RunnerHostPort,
    message: &StoredRecord,
) -> Owner {
    match read_owner(store, host, message) {
        Ok(Some(owner)) => owner,
        Ok(None) => Owner::Gone(None),
        Err(error) => Owner::Unknown(error),
    }
}

fn read_owner(
    store: &dyn StorePort,
    host: &dyn RunnerHostPort,
    message: &StoredRecord,
) -> Result<Option<Owner>, WeftonError> {
    if let Some(turn) = field(message, ROUTE_TURN) {
        let Some(run) = store.get(RUNS, turn)? else {
            return Ok(None);
        };
        if field(&run, "run_id") != field(message, ROUTE_RUN_ID)
            || field(&run, "message_id") != Some(message.id.as_str())
        {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "message_route_run_mismatch",
            ));
        }
        if field(&run, "status") != Some("running") {
            return Ok(Some(Owner::Gone(Some(run))));
        }
        let started = number(&run, "start_secs")
            .zip(number(&run, "start_nanos"))
            .filter(|(_, nanos)| *nanos < 1_000_000_000)
            .and_then(|(secs, nanos)| {
                UNIX_EPOCH.checked_add(Duration::new(secs, u32::try_from(nanos).ok()?))
            });
        let pid = number(&run, "pid")
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 1);
        if let (Some(pid), Some(started)) = (pid, started) {
            // This turn's advisory lock belongs to the recorded host. A
            // confirmed exit or different process cannot hold it for the turn.
            return Ok(Some(
                if host.route_process_start_identity(pid, Duration::from_secs(2))? == Some(started)
                {
                    Owner::Living
                } else {
                    Owner::Gone(Some(run))
                },
            ));
        }
        match lock_host(store, turn) {
            Ok(lock) => lock.release()?,
            Err(failure)
                if failure.details.get("reason")
                    == Some(&JsonValue::String("lock_timeout".into())) =>
            {
                return Ok(Some(Owner::Living));
            }
            Err(error) => return Err(error),
        }
        return Ok(Some(Owner::Gone(Some(run))));
    }
    let Some(run) = assigned_run(store, message)? else {
        return Ok(None);
    };
    if field(&run, "status") == Some("running")
        && let (Some(project), Some(agent)) = (field(message, "project_id"), field(message, "to"))
        && let Some(wake) = store.get("runner-running", &format!("{project}:{agent}"))?
        && field(&wake, "message_id") == Some(message.id.as_str())
        && field(&wake, "run_id") == field(&run, "runId").or(Some(run.id.as_str()))
        && let Some(pid) = number(&wake, "pid")
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 1)
        && let Some(started) = number(&wake, "process_started_at")
        && let Some(actual) = host.route_process_start_identity(pid, Duration::from_secs(2))?
        && let Ok(actual) = actual.duration_since(UNIX_EPOCH)
        && let Ok(actual) = u64::try_from(actual.as_millis())
        && host
            .compare_start(started, actual)
            .map_or(started == actual, |r| r == StartComparison::Same)
    {
        return Ok(Some(Owner::Living));
    }
    Ok(None)
}

type AttemptChanges<'a> = dyn Fn(
        &wefton_state_ports::store::project_lock::ProjectLock,
        &dyn StorePort,
        &str,
        &str,
        std::time::SystemTime,
    ) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError>
    + 'a;

/// Revisit all routes on each round. A failed observation leaves that route
/// intact while the others can still make progress.
pub fn recover_routes(
    settlement: &super::recovery_settlement::RecoverySettlement,
    project: &str,
    agent: Option<&str>,
    host: &dyn RunnerHostPort,
    dry: bool,
    attempt_changes: &AttemptChanges<'_>,
) -> Result<bool, WeftonError> {
    let store = settlement._state.project_store(project)?;
    let rows = bounded(
        store,
        "messages",
        &|message| {
            (field(message, "delivery_state") == Some("ROUTED")
                || (in_flight(message) && field(message, ROUTE_TURN).is_some()))
                && agent.is_none_or(|agent| field(message, "to") == Some(agent))
                && !matches!(message.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("steer".into())))
        },
        4096,
    )?;
    let mut pending = false;
    let mut first_error = None;
    let mut scoped = None;
    for row in rows {
        let result = match route_owner(store, host, &row) {
            Owner::Living => continue,
            Owner::Unknown(error) => Err(error),
            Owner::Gone(_) if dry => {
                pending = true;
                continue;
            }
            Owner::Gone(run) => match scoped.get_or_insert_with(|| {
                let scoped = settlement.scoped(project)?;
                let project_row = settlement._state.root_store().get("projects", project)?;
                let limits = project_row
                    .as_ref()
                    .and_then(|row| row.fields.get("policy"))
                    .map(wefton_policy_rules::policy_limits::project_limits_value)
                    .unwrap_or(&JsonValue::Null);
                let limit = wefton_policy_rules::policy_limits::message_failure_limit(limits);
                Ok::<_, WeftonError>((scoped, limit))
            }) {
                Ok((scoped, limit)) => {
                    give_back(scoped, store, project, row, run, *limit, attempt_changes)
                }
                Err(error) => Err(error.clone()),
            },
        };
        if let Err(error) = result {
            // Leave the damaged route untouched. Session recovery must
            // still reach the individual holds and other staged work.
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason))
                if reason == "reply_stage_unreadable")
            {
                pending = true;
            } else {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(pending), Err)
}

fn give_back(
    settlement: &super::recovery_settlement::RecoverySettlement,
    store: &dyn StorePort,
    project: &str,
    mut row: StoredRecord,
    host_run: Option<StoredRecord>,
    failure_limit: u64,
    attempt_changes: &AttemptChanges<'_>,
) -> Result<(), WeftonError> {
    use super::recovery_ops::{
        recorded_route_reply, recover_legacy_route_reply, requeue_obligation,
    };
    use wefton_state_ports::store::project_lock::ProjectLock;
    let turn = field(&row, ROUTE_TURN);
    let recorded = match turn {
        Some(turn) => recorded_route_reply(settlement, store, project, &row, turn)?,
        None if recover_legacy_route_reply(settlement, store, project, &row)? => return Ok(()),
        None => None,
    };
    let lock = ProjectLock::acquire(store, project)?;
    match store.get("messages", &row.id)? {
        Some(fresh) if fresh.version == row.version => {}
        Some(fresh) if in_flight(&fresh) => {
            return Err(error(ErrorCode::Conflict, "message_route_changed"));
        }
        _ => return Ok(()),
    }
    // An open restart hold owns this message's decision: release ends it,
    // and the route road never overrides a hold. Checked under the lock
    // so a hold cannot land between the check and the commit.
    if has_open_hold(store, &row.id)? {
        return Ok(());
    }
    let now = settlement._failures._clock.now();
    let assigned = assigned_run(store, &row)?;
    let run_id =
        field(&row, ROUTE_RUN_ID).or_else(|| assigned.as_ref().and_then(|run| field(run, "runId")));
    let old = if turn.is_none() {
        legacy_route_attempt(store, &row, run_id)?
    } else {
        None
    };
    let owner = run_id.zip(turn).or_else(|| {
        old.as_ref()
            .map(|(run, turn)| (run.as_str(), turn.as_str()))
    });
    let legacy_turn = old.as_ref().map(|(_, turn)| turn.clone());
    let early = owner
        .map(|(run, turn)| early_route_end(store, project, &row, run, turn))
        .transpose()?
        .flatten();
    // The answer sweep owns follow-up until it has published the hold or
    // settled the request. Another runner must see the same route meanwhile.
    if recorded.is_none()
        && early
            .as_ref()
            .is_some_and(|intent| intent.fields.get("followedUp") != Some(&JsonValue::Bool(true)))
    {
        return Ok(());
    }
    let (mut writes, retired_attempt) = match owner {
        Some((run, turn)) => {
            let mut writes = attempt_changes(&lock, store, &row.id, turn, now)?;
            let retired = super::recovery_ops::retire_route_claim(
                store,
                project,
                &row,
                run,
                turn,
                &mut writes,
            )?;
            (writes, retired)
        }
        None => (Vec::new(), None),
    };
    if let Some(run) = &host_run {
        writes.push(AuditedChange::Delete {
            collection: RUNS.into(),
            id: run.id.clone(),
            version: run.version,
        });
    }
    if let Some((reply, whole_reply)) = recorded {
        writes.extend(free_seat_changes(
            store,
            project,
            field(&row, "to").unwrap_or_default(),
            &row.id,
            owner.map(|(run, _)| run).or(run_id),
        )?);
        let claim = host_run
            .as_ref()
            .map(|run| dispatch_for_route(store, project, &row.id, run))
            .transpose()?
            .flatten();
        lock.release()?;
        return settle_recorded_reply(
            settlement,
            reply,
            whole_reply.as_deref(),
            claim,
            writes,
            now,
        );
    }
    // Recorded evidence wins over an interrupted route, including a
    // verdict or report committed immediately before the host died.
    let proof_turn = owner.map(|(_, turn)| turn.to_string());
    let owner_run = owner.map(|(run, _)| run.to_string());
    let owned = owner_run.as_deref().zip(proof_turn.as_deref());
    if let Some(proof) = route_proof(store, &row, proof_turn.as_deref())? {
        crate::request::commit_request(
            store,
            &lock,
            &row,
            wefton_contracts::request::Event::Answered,
            millis(now)?,
            &mut writes,
        )?;
        return settle_route_proof(store, project, row, host_run, owned, proof, writes, now);
    }
    // Owned before the row is rewritten below: the audit line for the
    // requeue names the dead run.
    let audited_run = owner
        .map(|(run, _)| run)
        .or(run_id)
        .unwrap_or_default()
        .to_string();
    let dead_run = (!audited_run.is_empty()).then_some(audited_run.as_str());
    // The journal starts at intent. A death before intent costs a wake
    // failure instead of a take.
    let retired_send = retired_attempt
        .as_ref()
        .filter(|_| early.is_none())
        .and_then(|attempt| {
            attempt
                .send_state
                .as_deref()
                .map(|state| (attempt.attempt.as_str(), state))
        });
    let deliberate = machine_ended(host_run.as_ref(), assigned.as_ref(), dead_run);
    // A durable send intent, even before vendor acceptance, is a started
    // turn. Preserve the uncertain-send fence across every new attempt.
    if !deliberate
        && early.is_none()
        && (retired_send.is_some() || field(&row, "delivery_state") == Some("INJECTED"))
    {
        let (attempt, phase) = retired_send.unwrap_or(("", "injected"));
        if matches!(
            phase,
            "sending" | "accepted" | "turn" | "output" | "settled"
        ) {
            row.fields
                .entry(MAY_HAVE_SENT.into())
                .or_insert_with(|| JsonValue::String(attempt.into()));
        }
        row.fields.remove(PENDING_SEND);
        let obligation = super::recovery_ops::uncertain_obligation(
            &row.id,
            &audited_run,
            project,
            row.version,
            attempt,
            phase,
        )?;
        writes.extend(free_seat_changes(
            store,
            project,
            field(&row, "to").unwrap_or_default(),
            &row.id,
            dead_run,
        )?);
        let cause = host_run
            .as_ref()
            .and_then(|run| field(run, "endReason"))
            .unwrap_or("turn_process_gone");
        crate::request::commit_with_worktree(
            store,
            settlement._state.root_store(),
            &lock,
            &row,
            wefton_contracts::request::Event::Broken(cause.into()),
            millis(now)?,
            &mut writes,
        )?;
        if let Some(run) = &host_run
            && let Some(dispatch) = field(run, "dispatch_id")
            && requeue_dispatch(store, project, dispatch, &row.id, run, &obligation, &writes)?
        {
            return Ok(());
        }
        store.commit_audited_at_head(&writes, &[obligation])?;
        return Ok(());
    }
    let mut failed = false;
    if retired_send.is_none()
        && early.is_none()
        && !machine_ended(host_run.as_ref(), assigned.as_ref(), dead_run)
    {
        failed = count_start_failure(
            store,
            &row,
            retired_attempt
                .as_ref()
                .map(|attempt| attempt.attempt.as_str())
                .or(proof_turn.as_deref()),
            failure_limit,
            millis(now)?,
            &mut writes,
        )?;
    }
    let obligation = if failed {
        super::recovery_ops::route_obligation(
            "message.start_failed",
            &row.id,
            &audited_run,
            project,
            row.version,
            &[("reason", START_FAILED.into())],
        )?
    } else {
        requeue_obligation(&row.id, &audited_run, project, row.version)?
    };
    if let Some(mut run) = assigned
        && field(&run, "requestMessageId") == Some(row.id.as_str())
        && (field(&run, "status") == Some("running")
            || (failed && field(&run, "status") == Some("queued")))
        && dead_run_matches(&run, dead_run)
    {
        if failed {
            run.fields
                .insert("status".into(), JsonValue::String("interrupted".into()));
            run.fields
                .insert("endReason".into(), JsonValue::String(START_FAILED.into()));
        } else {
            run.fields
                .insert("status".into(), JsonValue::String("queued".into()));
            run.fields.remove("endReason");
        }
        writes.push(AuditedChange::Replace {
            collection: "runs".into(),
            record: run,
        });
    }
    writes.extend(free_seat_changes(
        store,
        project,
        field(&row, "to").unwrap_or_default(),
        &row.id,
        dead_run,
    )?);
    let at = crate::msg_send::message_time::format_time(now)
        .ok_or_else(|| error(ErrorCode::InvalidInput, "clock_out_of_range"))?;
    if failed {
        row.fields.remove(PENDING_SEND);
        writes.extend(start_failure_notices(
            store,
            project,
            &row,
            &audited_run,
            &at,
            host_run.as_ref().and_then(|run| field(run, START_REFUSAL)),
        )?);
        if let Some(run) = &host_run
            && let Some(dispatch) = field(run, "dispatch_id")
        {
            let evidence = end_evidence(
                field(&row, "to").unwrap_or_default(),
                proof_turn.as_deref(),
                millis(now)?,
                EndClass::Failed,
                START_FAILED,
                None,
            );
            writes.extend(end_route_dispatch(
                store,
                project,
                dispatch,
                &row.id,
                run,
                &obligation,
                evidence,
            )?);
        }
    }
    row.fields.remove("routed_at");
    row.fields.remove("injected_at");
    row.fields
        .entry(ROUTE_TURN.into())
        .or_insert_with(|| legacy_turn.map_or(JsonValue::Null, JsonValue::String));
    if failed {
        use wefton_contracts::proto_vocab::DeliveryState;
        use wefton_task_rules::msg_state::transition_delivery;
        let JsonValue::Object(fields) = transition_delivery(
            &JsonValue::Object(row.fields),
            DeliveryState::Failed,
            Some(START_FAILED),
            now,
        )?
        else {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "message_transition_invalid",
            ));
        };
        row.fields = fields;
        row.fields
            .insert("wake_failed".into(), JsonValue::Bool(true));
    } else {
        row.fields.remove(ROUTE_RUN_ID);
        row.fields
            .insert("delivery_state".into(), JsonValue::String("QUEUED".into()));
        row.fields.insert("queued_at".into(), JsonValue::String(at));
        row.fields
            .insert("outcome".into(), JsonValue::String("requeued".into()));
    }
    // A pre-send failure can use the old launch limit. It must still
    // release the route in the request record, or the next start is fenced.
    crate::request::commit_request(
        store,
        &lock,
        &row,
        if failed {
            wefton_contracts::request::Event::Refused(START_FAILED.into())
        } else {
            wefton_contracts::request::Event::Released
        },
        millis(now)?,
        &mut writes,
    )?;
    let message = row.id.clone();
    if !writes
        .iter()
        .any(|c| matches!(c,AuditedChange::Replace{collection,..} if collection=="messages"))
    {
        writes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: row,
        });
    }
    if !failed
        && let Some(run) = &host_run
        && let Some(dispatch) = field(run, "dispatch_id")
        && requeue_dispatch(
            store,
            project,
            dispatch,
            &message,
            run,
            &obligation,
            &writes,
        )?
    {
        return Ok(());
    }
    store.commit_audited_at_head(&writes, &[obligation])?;
    Ok(())
}

fn machine_ended(
    host_run: Option<&StoredRecord>,
    assigned: Option<&StoredRecord>,
    run_id: Option<&str>,
) -> bool {
    let reason = host_run
        .and_then(|run| field(run, "endReason"))
        .or_else(|| {
            assigned
                .filter(|run| dead_run_matches(run, run_id))
                .and_then(|run| field(run, "endReason"))
        });
    matches!(
        reason,
        Some(
            RUNNER_STOP
                | "runner_stopped"
                | "host_shutdown"
                | "store_upgraded"
                | wefton_foundation::core_error::SCHEMA_WRITE_TOO_NEW
        )
    )
}

fn count_start_failure(
    store: &dyn StorePort,
    message: &StoredRecord,
    attempt: Option<&str>,
    limit: u64,
    now_ms: u64,
    writes: &mut Vec<AuditedChange>,
) -> Result<bool, WeftonError> {
    let previous = store.get(WAKE_FAILURES, &message.id)?;
    let count = previous
        .as_ref()
        .and_then(|row| number(row, "count"))
        .unwrap_or(0);
    let episode = previous
        .as_ref()
        .and_then(|row| number(row, "episode_ms"))
        .unwrap_or(now_ms);
    // Before a send claim there is still one distinct route turn. The
    // message version check and this attempt identity fence its replay.
    let already_counted = attempt.is_some_and(|attempt| {
        previous
            .as_ref()
            .and_then(|row| field(row, "route_attempt"))
            == Some(attempt)
    });
    let count = count.saturating_add(u64::from(!already_counted));
    let mut fields = [
        (
            "project_id".into(),
            JsonValue::String(field(message, "project_id").unwrap_or_default().into()),
        ),
        (
            "count".into(),
            JsonValue::Number(JsonNumber::Unsigned(count)),
        ),
        (
            "episode_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(episode)),
        ),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    fields.insert(
        "route_attempt".into(),
        attempt.map_or(JsonValue::Null, |id| JsonValue::String(id.into())),
    );
    if count >= limit {
        fields.insert("error".into(), JsonValue::String(START_FAILED.into()));
    }
    writes.push(match previous {
        Some(record) => AuditedChange::Replace {
            collection: WAKE_FAILURES.into(),
            record: StoredRecord { fields, ..record },
        },
        None => AuditedChange::Insert {
            collection: WAKE_FAILURES.into(),
            record: InsertRecord {
                id: message.id.clone(),
                fields,
            },
        },
    });
    Ok(count >= limit)
}

fn start_failure_notices(
    store: &dyn StorePort,
    project: &str,
    message: &StoredRecord,
    run: &str,
    at: &str,
    refusal: Option<&str>,
) -> Result<Vec<AuditedChange>, WeftonError> {
    use crate::msg_send::{MESSAGE_SEQUENCES, message_fields, message_sequence, sequence_fields};
    use wefton_contracts::{
        proto_envelope::Envelope,
        proto_vocab::{MessagePriority, MessageType},
    };
    let sender = field(message, "from").unwrap_or_default();
    let agent = field(message, "to").unwrap_or_default();
    let leader = leader_inbox::leader_of_record(store, project)?;
    let recipients = std::iter::once(sender).chain(
        leader
            .as_deref()
            .filter(|leader| sender.strip_prefix("agent:").unwrap_or(sender) != *leader),
    );
    let counter = store.get(MESSAGE_SEQUENCES, project)?;
    let mut seq = match &counter {
        Some(record) => message_sequence(record),
        None => bounded(store, "messages", &|_| true, 100_000)?
            .iter()
            .map(message_sequence)
            .max()
            .unwrap_or(0),
    };
    let id = &message.id;
    // Open rows only: the kept draft of this message, never a scan of
    // kept history.
    let draft = super::recovery_ops::open_intent_rows_for(store, id)?
        .into_iter()
        .filter(|row| {
            field(row, "projectId") == Some(project)
                && field(row, "agentId") == Some(agent)
                && row.fields.get("early") == Some(&JsonValue::Bool(true))
                && field(row, "reply").is_some_and(|reply| !reply.trim().is_empty())
        })
        .max_by(|left, right| {
            (number(left, "atMs"), &left.id).cmp(&(number(right, "atMs"), &right.id))
        })
        .map(|row| format!(" Kept draft / 已保留草稿 ({})", row.id))
        .unwrap_or_default();
    let mut changes = Vec::new();
    let refusal = refusal.map_or_else(String::new, |reason| format!(" {reason}"));
    for recipient in recipients {
        let actor = if recipient.starts_with("human:") || recipient.starts_with("agent:") {
            recipient.to_owned()
        } else {
            format!("agent:{recipient}")
        };
        let key = format!("{START_FAILED}:{id}:{}:{recipient}", message.version);
        let notice_id = format!(
            "msg_{:.32}",
            wefton_foundation::sha256_hex::sha256_hex(key.as_bytes())
        );
        let inspect =
            wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
                .flag("project", project)
                .flag("actor", &actor)
                .to_string();
        let retry = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
            .arg(id)
            .flag("actor", &actor)
            .to_string();
        let text = format!(
            "Message {id} to {agent} failed repeatedly before sending (run {run}).{refusal} See `{inspect}`. Retry with `{retry}`. / 訊息 {id} 在送出前連續失敗（執行 {run}）。請用 `{inspect}` 查看，並用 `{retry}` 重試。{draft}"
        );
        let envelope = Envelope {
            schema_version: "1".into(),
            message_id: notice_id.clone(),
            project_id: project.into(),
            from: format!("agent:{agent}"),
            to: recipient.into(),
            message_type: MessageType::Blocker,
            body: [
                ("kind".into(), JsonValue::String("wake_failed".into())),
                ("messageId".into(), JsonValue::String(id.clone())),
                ("text".into(), JsonValue::String(text)),
            ]
            .into(),
            idempotency_key: key,
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: MessagePriority::Normal,
            response_required: false,
            context_policy: None,
        };
        seq = seq
            .checked_add(1)
            .ok_or_else(|| error(ErrorCode::LimitExceeded, "message_sequence_exhausted"))?;
        changes.push(AuditedChange::Insert {
            collection: "messages".into(),
            record: InsertRecord {
                id: notice_id,
                fields: message_fields(&envelope, seq, at),
            },
        });
    }
    let fields = sequence_fields(seq);
    changes.push(match counter {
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
                id: project.into(),
                fields,
            },
        },
    });
    Ok(changes)
}

fn millis(now: std::time::SystemTime) -> Result<u64, WeftonError> {
    now.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|span| u64::try_from(span.as_millis()).ok())
        .ok_or_else(|| error(ErrorCode::InvalidInput, "clock_out_of_range"))
}

/// Whether the restart road holds this message open for a human. The
/// collection name is the restart road's contract (its `HOLDS`).
fn has_open_hold(store: &dyn StorePort, message: &str) -> Result<bool, WeftonError> {
    // An open hold carries a null outcome; only a recorded string ends it.
    Ok(!bounded(
        store,
        "recovery-holds",
        &|row| field(row, "work") == Some(message) && field(row, "outcome").is_none(),
        1,
    )?
    .is_empty())
}

/// Proof the dead turn left behind: a committed reply receipt, a recorded
/// verdict for this message, or a report filed under its turn.
struct RouteProof {
    kind: &'static str,
    reference: String,
}

fn route_proof(
    store: &dyn StorePort,
    message: &StoredRecord,
    turn: Option<&str>,
) -> Result<Option<RouteProof>, WeftonError> {
    if let Some(receipt) = bounded(
        store,
        "settled-replies",
        &|row| field(row, "message_id") == Some(message.id.as_str()),
        1,
    )?
    .pop()
    {
        return Ok(Some(RouteProof {
            kind: "commit",
            reference: receipt.id.clone(),
        }));
    }
    let hex = wefton_foundation::sha256_hex::sha256_hex(message.id.as_bytes());
    if let Some(row) = store.get("review-records", &format!("review_{}", &hex[..32]))? {
        return Ok(Some(RouteProof {
            kind: "verdict",
            reference: row.id.clone(),
        }));
    }
    if let Some(turn) = turn
        && let Some(row) = store.get("turn-reports", turn)?
    {
        return Ok(Some(RouteProof {
            kind: "report",
            reference: row.id.clone(),
        }));
    }
    Ok(None)
}

/// The run row belongs to the dead run: it names the dead run's id, or
/// (when no owner was found) it is marked running for a message whose
/// host is already proven dead. A queued row of an unknown run is left
/// for its own host.
fn dead_run_matches(run: &StoredRecord, owner: Option<&str>) -> bool {
    match owner {
        Some(owner) => run.id == owner || field(run, "runId") == Some(owner),
        None => field(run, "status") == Some("running"),
    }
}

/// Free the seat in the same batch. A matching wake owns the BUSY seat
/// until the host publishes its current turn.
fn free_seat_changes(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    message: &str,
    run: Option<&str>,
) -> Result<Vec<AuditedChange>, WeftonError> {
    let mut out = Vec::new();
    if agent.is_empty() {
        return Ok(out);
    }
    let wake = store
        .get("runner-running", &format!("{project}:{agent}"))?
        .filter(|row| {
            field(row, "message_id") == Some(message)
                && run.is_some_and(|run| field(row, "run_id") == Some(run))
        });
    if let Some(mut row) = store.get("agents", agent)?
        && field(&row, "status") == Some("BUSY")
        && match row.fields.get("currentTurn") {
            Some(JsonValue::Object(turn)) => {
                matches!(turn.get("messageId"), Some(JsonValue::String(id)) if id == message)
            }
            None | Some(JsonValue::Null) => wake.is_some(),
            _ => false,
        }
    {
        row.fields
            .insert("status".into(), JsonValue::String("IDLE".into()));
        row.fields.remove("currentTurn");
        out.push(AuditedChange::Replace {
            collection: "agents".into(),
            record: row,
        });
    }
    if let Some(row) = wake {
        out.push(AuditedChange::Delete {
            collection: "runner-running".into(),
            id: row.id.clone(),
            version: row.version,
        });
    }
    Ok(out)
}

/// End the dead run's dispatch when it is still ours to end. A dispatch
/// that moved on, or whose end belongs to a staged timeout, is left to
/// its owner; the message settlement never waits for it.
fn end_route_dispatch(
    store: &dyn StorePort,
    project: &str,
    dispatch: &str,
    message: &str,
    run: &StoredRecord,
    obligation: &wefton_state_ports::store::AuditObligation,
    evidence: TurnEndEvidenceV1,
) -> Result<Vec<AuditedChange>, WeftonError> {
    let audited =
        super::recovery_settlement::audited_dispatch_store(store, std::slice::from_ref(obligation));
    let ledger = DispatchLedger::new(&audited, project);
    let Some(snapshot) = ledger.read_liveness_snapshot(dispatch)? else {
        return Ok(Vec::new());
    };
    if snapshot.dispatch.phase == DispatchPhase::Ended {
        return Ok(Vec::new());
    }
    if snapshot.dispatch.message_id.as_deref() != Some(message)
        || snapshot.dispatch.run_id.as_deref() != field(run, "run_id")
        || Some(snapshot.dispatch.generation) != number(run, "dispatch_generation")
    {
        return Ok(Vec::new());
    }
    match ledger.prepare_end(dispatch, snapshot.dispatch.generation, evidence) {
        Ok(batch) => Ok(batch),
        Err(error) if error.code == ErrorCode::Conflict => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn end_evidence(
    agent: &str,
    turn: Option<&str>,
    at_ms: u64,
    class: EndClass,
    reason: &str,
    reply_ref: Option<String>,
) -> TurnEndEvidenceV1 {
    TurnEndEvidenceV1 {
        agent: Some(agent.into()),
        turn_id: turn.map(str::to_string),
        ended_at: at_ms,
        observed_at: at_ms,
        class,
        reason: reason.into(),
        need: None,
        cleanup: None,
        reply_ref,
        result_ref: None,
        turn_outcome: None,
    }
}

/// The dead turn left proof of what happened: the message settles as done
/// by that proof, and the seat is freed in the same commit.
#[allow(clippy::too_many_arguments)]
fn settle_route_proof(
    store: &dyn StorePort,
    project: &str,
    mut row: StoredRecord,
    host_run: Option<StoredRecord>,
    owner: Option<(&str, &str)>,
    proof: RouteProof,
    mut writes: Vec<AuditedChange>,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    use super::recovery_ops::proof_obligation;
    let agent = field(&row, "to").unwrap_or_default().to_string();
    writes.extend(free_seat_changes(
        store,
        project,
        &agent,
        &row.id,
        owner.map(|(run, _)| run),
    )?);
    let message = row.id.clone();
    let version = row.version;
    let audited_run = owner.map(|(run, _)| run).unwrap_or_default();
    let obligation = proof_obligation(
        &message,
        audited_run,
        project,
        version,
        proof.kind,
        &proof.reference,
    )?;
    if let Some(run) = &host_run
        && let Some(dispatch) = field(run, "dispatch_id")
    {
        let evidence = end_evidence(
            &agent,
            owner.map(|(_, turn)| turn),
            millis(now)?,
            EndClass::Done,
            "proof_settled",
            Some(proof.reference.clone()),
        );
        writes.extend(end_route_dispatch(
            store,
            project,
            dispatch,
            &message,
            run,
            &obligation,
            evidence,
        )?);
    }
    let state = crate::msg_send::message_from_record(&row)?.delivery_state;
    row.fields.remove(ROUTE_RUN_ID);
    row.fields.remove(PENDING_SEND);
    let change = super::recovery_settlement::acknowledge_recovered(row, state, now)?;
    let AuditedChange::Replace {
        collection,
        mut record,
    } = change
    else {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "message_transition_invalid",
        ));
    };
    record.fields.insert(
        ROUTE_PROOF.into(),
        JsonValue::String(format!("{}:{}", proof.kind, proof.reference)),
    );
    writes.push(AuditedChange::Replace { collection, record });
    store.commit_audited_at_head(&writes, &[obligation])?;
    Ok(())
}

fn dispatch_for_route(
    store: &dyn StorePort,
    project: &str,
    message: &str,
    run: &StoredRecord,
) -> Result<Option<DispatchClaimV1>, WeftonError> {
    let Some(id) = field(run, "dispatch_id") else {
        return Ok(None);
    };
    let ledger = DispatchLedger::new(store, project);
    let Some(snapshot) = ledger.read_liveness_snapshot(id)? else {
        return Ok(None);
    };
    if snapshot.dispatch.phase == DispatchPhase::Ended {
        return Ok(None);
    }
    if snapshot.dispatch.message_id.as_deref() != Some(message)
        || snapshot.dispatch.run_id.as_deref() != field(run, "run_id")
        || Some(snapshot.dispatch.generation) != number(run, "dispatch_generation")
    {
        return Err(error(ErrorCode::Conflict, "message_route_dispatch_changed"));
    }
    let source = snapshot.source.ok_or_else(|| {
        error(
            ErrorCode::IntegrityFailure,
            "message_route_dispatch_changed",
        )
    })?;
    Ok(Some(DispatchClaimV1 {
        dispatch: snapshot.dispatch,
        source,
    }))
}

fn settle_recorded_reply(
    settlement: &RecoverySettlement,
    reply: ReplySettlement,
    whole_reply: Option<&str>,
    claim: Option<DispatchClaimV1>,
    changes: Vec<AuditedChange>,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    let at = now
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|span| u64::try_from(span.as_millis()).ok())
        .ok_or_else(|| error(ErrorCode::InvalidInput, "clock_out_of_range"))?;
    let evidence = TurnEndEvidenceV1 {
        agent: Some(reply.agent_id.clone()),
        turn_id: Some(reply.turn_id.clone()),
        ended_at: at,
        observed_at: at,
        class: EndClass::Done,
        reason: "completed".into(),
        need: None,
        cleanup: None,
        reply_ref: None,
        result_ref: None,
        turn_outcome: None,
    };
    settlement.settle_door(
        &reply,
        claim.as_ref().map(|claim| (claim, evidence)),
        RecoveryBatch {
            changes,
            ..RecoveryBatch::default()
        },
        true,
        if whole_reply.is_some() {
            DoorSource::KeptReply
        } else {
            DoorSource::ProductionStage
        },
        whole_reply,
    )?;
    Ok(())
}

fn requeue_dispatch(
    store: &dyn StorePort,
    project: &str,
    dispatch: &str,
    message: &str,
    run: &StoredRecord,
    obligation: &wefton_state_ports::store::AuditObligation,
    writes: &[wefton_state_ports::store::AuditedChange],
) -> Result<bool, WeftonError> {
    let audited =
        super::recovery_settlement::audited_dispatch_store(store, std::slice::from_ref(obligation));
    let ledger = DispatchLedger::new(&audited, project);
    let Some(snapshot) = ledger.read_liveness_snapshot(dispatch)? else {
        return Ok(false);
    };
    if snapshot.dispatch.phase == DispatchPhase::Ended {
        return Ok(false);
    }
    if snapshot.dispatch.message_id.as_deref() != Some(message)
        || snapshot.dispatch.run_id.as_deref() != field(run, "run_id")
        || Some(snapshot.dispatch.generation) != number(run, "dispatch_generation")
        || snapshot.staged_timeout.is_some()
    {
        return Err(error(ErrorCode::Conflict, "message_route_dispatch_changed"));
    }
    ledger.compare_and_swap(
        dispatch,
        snapshot.dispatch.generation,
        &mut |current| {
            if *current != snapshot {
                return Err(error(ErrorCode::Conflict, "message_route_dispatch_changed"));
            }
            current.dispatch.generation =
                current.dispatch.generation.checked_add(1).ok_or_else(|| {
                    error(
                        ErrorCode::LimitExceeded,
                        "message_route_dispatch_generation",
                    )
                })?;
            current.dispatch.phase = DispatchPhase::Queued;
            current.lease_until = None;
            Ok(())
        },
        writes.to_vec(),
    )?;
    Ok(true)
}
