use super::*;
use wefton_execution_ports::process::{ChildHandle, Reconciled, SpawnReconcileToken};
use wefton_state_ports::store::{InsertRecord, StorePort};

pub(super) const COLLECTION: &str = "runner-wake-uncertain";

pub(super) fn id(project: &str, agent: &str) -> String {
    format!("{project}:{agent}")
}

pub(super) fn reservation(
    project: &str,
    candidate: &Candidate,
    run_id: &str,
    now: u64,
    owner: Option<(u32, Option<u64>)>,
) -> InsertRecord {
    let mut fields = BTreeMap::from([
        ("project_id".into(), JsonValue::String(project.into())),
        (
            "agent_id".into(),
            JsonValue::String(candidate.agent_id.clone()),
        ),
        (
            "message_id".into(),
            JsonValue::String(candidate.message_id.clone()),
        ),
        ("sender".into(), JsonValue::String(candidate.from.clone())),
        (
            "runtime".into(),
            candidate
                .runtime
                .clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
        (
            "seq".into(),
            JsonValue::Number(JsonNumber::Unsigned(candidate.seq)),
        ),
        ("run_id".into(), JsonValue::String(run_id.into())),
        (
            "started_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(now)),
        ),
        ("notice_id".into(), JsonValue::String(new_blocker_id(now))),
    ]);
    if let Some((pid, started)) = owner {
        fields.insert(
            "owner_pid".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
        );
        if let Some(started) = started {
            fields.insert(
                "owner_started_ms".into(),
                JsonValue::Number(JsonNumber::Unsigned(started)),
            );
        }
    }
    InsertRecord {
        id: id(project, &candidate.agent_id),
        fields,
    }
}

fn start_ms(runner: &RunnerService, pid: u32) -> Result<Option<Option<u64>>, WeftonError> {
    let started = runner
        ._host
        .process_start_identity(pid, std::time::Duration::from_secs(2))?;
    Ok(started.map(|time| {
        time.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
    }))
}

/// The process that makes a reservation, so another can tell when it is gone.
pub(super) fn own_identity(runner: &RunnerService) -> Option<(u32, Option<u64>)> {
    let pid = runner._host.self_pid().ok()?;
    Some((pid, start_ms(runner, pid).ok().flatten().flatten()))
}

/// True only on proof: no such process, or its pid belongs to a later one. A
/// reservation with no recorded owner is left to whoever made it until a whole
/// turn time has passed.
fn owner_gone(runner: &RunnerService, row: &StoredRecord, age_ms: u64, turn_ms: u64) -> bool {
    let pid = u64_field(row, "owner_pid", 0);
    let Ok(pid) = u32::try_from(pid) else {
        return false;
    };
    if pid == 0 {
        return age_ms >= turn_ms;
    }
    // This process is alive by definition; only a different start time says the
    // pid belonged to an earlier runner.
    let own = runner._host.self_pid().ok() == Some(pid);
    match start_ms(runner, pid) {
        Ok(None) => !own,
        Ok(Some(Some(now))) => {
            let then = u64_field(row, "owner_started_ms", 0);
            then != 0
                && super::super::daemon::compare_process(runner, then, now, 2_000)
                    == wefton_execution_ports::runner_host::StartComparison::Other
        }
        _ => false,
    }
}

pub(super) fn token(store: &dyn StorePort, id: &str, token: String) -> Result<(), WeftonError> {
    store.update(COLLECTION, id, None, &mut |row| {
        row.fields
            .insert("token".into(), JsonValue::String(token.clone()));
        Ok(Some(row.clone()))
    })?;
    Ok(())
}

pub(super) fn remove(store: &dyn StorePort, id: &str) -> Result<(), WeftonError> {
    match store.delete(COLLECTION, id, None) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// One stop point of a settlement, for tests that stop between the
/// two deletions. Production sets no hook, so this is a no-op there.
fn settle_stop(runner: &RunnerService, step: &str) {
    #[cfg(feature = "test-runtime")]
    if let Some(hook) = &runner.test_settle_stops {
        hook(step);
    }
    #[cfg(not(feature = "test-runtime"))]
    let _ = (runner, step);
}

/// True when the seat's uncertain reservation already carries a
/// reconcile token: its maker died between writing the token and
/// marking its starting row. Recovery treats that row as uncertain
/// (never abandoned) until reconciliation proves the child absent or
/// adopts it.
pub(super) fn reservation_has_token(
    store: &dyn StorePort,
    project: &str,
    starting_row: &StoredRecord,
) -> Result<bool, WeftonError> {
    let agent = text_field(starting_row, "agent_id").unwrap_or_default();
    if agent.is_empty() {
        return Ok(false);
    }
    Ok(store
        .get(COLLECTION, &id(project, &agent))?
        .and_then(|row| text_field(&row, "token"))
        .is_some_and(|token| !token.is_empty()))
}

pub(super) enum Resolution {
    Hold,
    Absent,
    Adopted(Box<ChildHandle>),
}

/// The uncertain start's own starting row goes with its reservation:
/// the seat's next start needs no wait. Only the reservation's own run
/// is removed; a row of another run is left alone.
fn remove_own_starting_row(
    runner: &RunnerService,
    project: &str,
    row: &StoredRecord,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    let agent = text_field(row, "agent_id").unwrap_or_default();
    let run = text_field(row, "run_id").unwrap_or_default();
    if agent.is_empty() || run.is_empty() {
        return Ok(());
    }
    let id = super::spawn::starting_row_id(project, &agent);
    let ours = store
        .get(COLL_STARTING, &id)?
        .is_some_and(|starting| text_field(&starting, "run_id").as_deref() == Some(run.as_str()));
    if ours {
        super::spawn::remove_starting_row(store, project, &agent)?;
    }
    Ok(())
}

pub(super) fn resolve(
    runner: &RunnerService,
    wake: &WakeConfig,
    project: &str,
    row: &StoredRecord,
) -> Result<Resolution, WeftonError> {
    if let Some(token) = text_field(row, "token") {
        match runner
            ._process
            .reconcile_uncertain(&SpawnReconcileToken(token))
        {
            Ok(Reconciled::ClosedAbsent(_)) => {
                #[cfg(feature = "stall-zero-b")]
                if runner.typed_liveness {
                    return Ok(if super::dispatch::released_absent(runner, project, row)? {
                        remove_own_starting_row(runner, project, row)?;
                        Resolution::Absent
                    } else {
                        Resolution::Hold
                    });
                }
                // The starting row goes first: a crash in between leaves
                // only the reservation, which the next round resolves
                // again — never a marked row that blocks the seat with no
                // reservation left to settle it.
                remove_own_starting_row(runner, project, row)?;
                settle_stop(runner, "settle-starting-removed");
                remove(runner._state.store(), &row.id)?;
                return Ok(Resolution::Absent);
            }
            Ok(Reconciled::Adopted(handle)) => return Ok(Resolution::Adopted(Box::new(handle))),
            Ok(Reconciled::StillPending) | Err(_) => {}
        }
    }
    let now = now_ms(runner, project)?;
    let age = super::super::age_ms(runner, u64_field(row, "started_ms", now), now);
    // Its maker is gone, so nobody will finish this launch: take it over. If
    // the child did start, it holds the agent lock and a second one sends
    // nothing.
    if !runner.typed_liveness && owner_gone(runner, row, age, wake.turn_timeout_ms.max(1)) {
        // The same order here: the starting row first, then the
        // reservation. Losing the reservation race after that still
        // holds, and the next round settles the lone reservation.
        remove_own_starting_row(runner, project, row)?;
        settle_stop(runner, "settle-starting-removed");
        return Ok(
            match runner
                ._state
                .store()
                .delete(COLLECTION, &row.id, Some(row.version))
            {
                Ok(_) => Resolution::Absent,
                Err(error) if error.code == ErrorCode::Conflict => Resolution::Hold,
                Err(error) => return Err(error),
            },
        );
    }
    if age >= wake.turn_timeout_ms.max(1) {
        notice(runner, project, row, now)?;
    }
    Ok(Resolution::Hold)
}

/// A marked starting row whose reservation is gone (a crash between the
/// old order's two deletions): reconcile its token the way a
/// reservation is reconciled. Only a proved-absent child removes the
/// row; a live child, or no proof either way, holds the seat. True when
/// the row is gone.
pub(super) fn resolve_orphan(
    runner: &RunnerService,
    project: &str,
    row: &StoredRecord,
) -> Result<bool, WeftonError> {
    let agent = text_field(row, "agent_id").unwrap_or_default();
    if agent.is_empty() {
        return Ok(false);
    }
    // A reservation owns this row: the reservation path settles the pair.
    if runner
        ._state
        .store()
        .get(COLLECTION, &id(project, &agent))?
        .is_some()
    {
        return Ok(false);
    }
    let Some(token) = text_field(row, "token").filter(|token| !token.is_empty()) else {
        return Ok(false);
    };
    match runner
        ._process
        .reconcile_uncertain(&SpawnReconcileToken(token))
    {
        Ok(Reconciled::ClosedAbsent(_)) => {}
        // A live child, or no proof either way: the seat stays held.
        Ok(_) | Err(_) => return Ok(false),
    }
    match runner
        ._state
        .store()
        .delete(COLL_STARTING, &row.id, Some(row.version))
    {
        Ok(_) => Ok(true),
        Err(error) if error.code == ErrorCode::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

fn notice(
    runner: &RunnerService,
    project: &str,
    row: &StoredRecord,
    now: u64,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    let Some(id) = text_field(row, "notice_id") else {
        return Ok(());
    };
    if store.get(COLL_MESSAGES, &id)?.is_some() {
        return Ok(());
    }
    let seq = wefton_messages::msg_send::reserve_sequence(store, project)?;
    let body = BTreeMap::from([
        ("kind".into(), JsonValue::String("wake_uncertain".into())),
        ("text".into(), JsonValue::String("Wake spawn ownership remains uncertain; no retry will be made / 喚醒程序的所有權仍未確認，將不會重試".into())),
        ("messageId".into(), JsonValue::String(text_field(row, "message_id").unwrap_or_default())),
    ]);
    let fields = BTreeMap::from([
        ("schema_version".into(), JsonValue::String("1".into())),
        ("message_id".into(), JsonValue::String(id.clone())),
        ("project_id".into(), JsonValue::String(project.into())),
        (
            "from".into(),
            JsonValue::String(format!(
                "agent:{}",
                text_field(row, "agent_id").unwrap_or_default()
            )),
        ),
        (
            "to".into(),
            JsonValue::String(text_field(row, "sender").unwrap_or_default()),
        ),
        ("type".into(), JsonValue::String("BLOCKER".into())),
        ("body".into(), JsonValue::Object(body)),
        (
            "idempotency_key".into(),
            JsonValue::String(format!("wake-uncertain-{id}")),
        ),
        ("thread_id".into(), JsonValue::Null),
        ("correlation_id".into(), JsonValue::Null),
        ("priority".into(), JsonValue::String("normal".into())),
        ("response_required".into(), JsonValue::Bool(false)),
        ("contextPolicy".into(), JsonValue::Null),
        ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq))),
        ("delivery_state".into(), JsonValue::String("QUEUED".into())),
        (
            "queued_at".into(),
            JsonValue::String(
                iso_from_time(ms_to_system_time(now))
                    .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into()),
            ),
        ),
        ("outcome".into(), JsonValue::Null),
    ]);
    match store.insert(COLL_MESSAGES, &InsertRecord { id, fields }) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn candidate(row: &StoredRecord) -> Candidate {
    Candidate {
        agent_id: text_field(row, "agent_id").unwrap_or_default(),
        message_id: text_field(row, "message_id").unwrap_or_default(),
        from: text_field(row, "sender").unwrap_or_default(),
        seq: u64_field(row, "seq", u64::MAX),
        runtime: text_field(row, "runtime"),
        #[cfg(feature = "stall-zero-b")]
        obligation: None,
        #[cfg(feature = "stall-zero-b")]
        dispatch_id: None,
    }
}

pub(super) fn rows(store: &dyn StorePort, project: &str) -> Result<Vec<StoredRecord>, WeftonError> {
    store.list(COLLECTION, &|row| {
        text_field(row, "project_id").as_deref() == Some(project)
    })
}
