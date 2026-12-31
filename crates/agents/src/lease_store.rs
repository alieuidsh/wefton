use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::leader_inbox::{LEADER_RECORD, leader_of_record};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StatePorts, StorePort, StoredRecord};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRecord {
    pub id: String,
    pub leader_id: String,
    pub actor: String,
    pub epoch: u64,
    pub acquired_at: std::time::SystemTime,
    pub expires_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseView {
    pub epoch: u64,
    pub leader_id: String,
    pub expires_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseCurrent {
    pub epoch: u64,
    pub leader_id: String,
    pub expires_at: std::time::SystemTime,
    pub live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseStatusView {
    pub epoch: u64,
    pub leader_id: String,
    pub expires_at: std::time::SystemTime,
    pub actor: String,
    pub acquired_at: Option<std::time::SystemTime>,
    pub live: bool,
    pub remaining_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferRequest {
    pub actor: String,
    pub target_agent_id: String,
    pub expected_epoch: u64,
}

#[derive(Clone)]
pub struct LeaseStore {
    state: Arc<dyn StatePorts>,
    ttl: Duration,
}

pub(crate) struct AuthorityGuard(
    Box<dyn wefton_state_ports::store::AdvisoryLock>,
    wefton_state_ports::store::authority_reentry::AuthorityReentryGuard,
);
impl AuthorityGuard {
    pub(crate) fn release(self) -> Result<(), WeftonError> {
        let r = self.0.release().map_err(|_| authority_unavailable());
        drop(self.1);
        r
    }
}
#[rustfmt::skip]
fn authority_unavailable() -> WeftonError {
    WeftonError { code: ErrorCode::Forbidden, message: "authorization lock unavailable".into(), details: [("reason".into(), JsonValue::String("authorization_unavailable".into()))].into() }
}
pub(crate) fn acquire_authority(
    store: &dyn wefton_state_ports::store::StorePort,
) -> Result<AuthorityGuard, WeftonError> {
    wefton_state_ports::store::authority_reentry::ensure_authority_order()?;
    let _reentry =
        wefton_state_ports::store::authority_reentry::enter().ok_or_else(|| WeftonError {
            code: ErrorCode::IoError,
            message: "nested authority lock".into(),
            details: [
                ("reason".into(), JsonValue::String("lock_reentrant".into())),
                (
                    "lock".into(),
                    JsonValue::String("effect-authorization".into()),
                ),
            ]
            .into_iter()
            .collect(),
        })?;
    let options = wefton_state_ports::store::LockOptions {
        timeout: Duration::from_secs(30),
        stale_after: Duration::from_secs(10),
    };
    let lock = store
        .acquire_file_lock(
            std::path::Path::new("locks/effect-authorization.lock"),
            &options,
        )
        .map_err(|_| authority_unavailable())?;
    Ok(AuthorityGuard(lock, _reentry))
}
#[rustfmt::skip]
fn authority_write<T>(store: &dyn wefton_state_ports::store::StorePort, body: impl FnOnce() -> Result<T, WeftonError>) -> Result<T, WeftonError> {
    let guard = acquire_authority(store)?; let result = body(); guard.release()?; result
}
#[rustfmt::skip]
fn authority_write_opt<T>(store: &dyn wefton_state_ports::store::StorePort, held: Option<&AuthorityGuard>, body: impl FnOnce() -> Result<T, WeftonError>) -> Result<T, WeftonError> {
    if held.is_some() { body() } else { authority_write(store, body) }
}

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn epoch_overflow(epoch: u64) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(epoch)),
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "lease epoch overflow".to_string(),
        details,
    }
}

fn expiry_out_of_range(ttl: std::time::Duration) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "ttlMs".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(
            u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX),
        )),
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "lease expiry is out of range".to_string(),
        details,
    }
}

fn invalid_with_reason(message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details,
    }
}

fn iso_from_time(time: SystemTime) -> String {
    let ms = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis().min(i64::MAX as u128) as i64,
        Err(e) => -(e.duration().as_millis().min(i64::MAX as u128) as i64),
    };
    let ms = ms.clamp(-62_167_219_200_000, 253_402_300_799_999);
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);

    let format_date = || -> Option<String> {
        let z = days.checked_add(719_468)?;
        let era = z.div_euclid(146_097);
        let doe = z.checked_sub(era.checked_mul(146_097)?)?;
        let yoe = doe
            .checked_sub(doe / 1460)?
            .checked_add(doe / 36524)?
            .checked_sub(doe / 146096)?
            / 365;
        let mut year = yoe.checked_add(era.checked_mul(400)?)?;
        let doy = doe.checked_sub(
            365_i64
                .checked_mul(yoe)?
                .checked_add(yoe / 4)?
                .checked_sub(yoe / 100)?,
        )?;
        let mp = 5_i64.checked_mul(doy)?.checked_add(2)? / 153;
        let day = doy
            .checked_sub(153_i64.checked_mul(mp)?.checked_add(2)? / 5)?
            .checked_add(1)?;
        let month = mp.checked_add(if mp < 10 { 3 } else { -9 })?;
        year = year.checked_add(i64::from(month <= 2))?;
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
            rem / 3_600_000,
            rem / 60_000 % 60,
            rem / 1000 % 60,
            rem % 1000
        ))
    };
    format_date().unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

fn acquired_time(fields: &BTreeMap<String, JsonValue>) -> Option<SystemTime> {
    match fields.get("acquiredAt") {
        Some(JsonValue::String(value)) => crate::runner_svc::time_from_iso(value),
        _ => None,
    }
}

/// When a stored lease runs out; `None` when the record names no readable time.
pub fn expiry_time(fields: &BTreeMap<String, JsonValue>) -> Option<SystemTime> {
    match fields.get("expiresAt") {
        Some(JsonValue::String(value)) => crate::runner_svc::time_from_iso(value),
        _ => None,
    }
}

fn get_str(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn get_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

const RELEASED: &str = "released";

/// Whether the agent row says RETIRED. A missing or unreadable row is not
/// a retirement: only a positive record stops a renew.
fn agent_retired(
    leases: &LeaseStore,
    project_id: &str,
    agent_id: &str,
) -> Result<bool, WeftonError> {
    let state = leases.state.as_ref();
    let store = state.project_store(project_id)?;
    Ok(store
        .get("agents", agent_id)?
        .is_some_and(|row| row.fields.get("status") == Some(&JsonValue::String("RETIRED".into()))))
}

/// What an acting renew did: `live` tells whether the principal holds a
/// live lease afterwards. An ended lease is never taken up again here;
/// only a fresh acquire seats a holder again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenewOutcome {
    pub live: bool,
    pub ttl: Duration,
}

/// Each command of the holder gives the full time again: acting renews a
/// live lease at the same epoch, with the expiry set to now plus the
/// granted lifetime. An ended lease is never taken up again; only a fresh
/// acquire seats a holder again. A retired holder renews nothing:
/// retirement ends the lead even when the lease row still names it.
/// Returns whether `agent_id` holds a live lease afterwards.
pub fn renew_for_holder(
    leases: &LeaseStore,
    project_id: &str,
    agent_id: &str,
    clock: impl Fn() -> SystemTime,
) -> Result<bool, WeftonError> {
    Ok(renew_for_holder_outcome(leases, project_id, agent_id, clock)?.live)
}

/// Same as [`renew_for_holder`], with the granted lifetime for the poll.
pub fn renew_for_holder_outcome(
    leases: &LeaseStore,
    project_id: &str,
    agent_id: &str,
    clock: impl Fn() -> SystemTime,
) -> Result<RenewOutcome, WeftonError> {
    if agent_retired(leases, project_id, agent_id)? {
        return Ok(RenewOutcome {
            live: false,
            ttl: Duration::ZERO,
        });
    }
    renew_where_outcome(
        leases,
        project_id,
        clock,
        &|record| {
            holder_of(&record.fields) == agent_id
                && record.fields.get(RELEASED) != Some(&JsonValue::Bool(true))
        },
        &format!("agent:{agent_id}"),
    )
}

/// Acting as the principal recorded on the lease (a human driving the
/// leader seat from the command line) renews it the same way acting as the
/// holder agent does. Returns whether `actor` holds a live lease afterwards.
pub fn renew_for_actor(
    leases: &LeaseStore,
    project_id: &str,
    actor: &str,
    clock: impl Fn() -> SystemTime,
) -> Result<bool, WeftonError> {
    Ok(renew_for_actor_outcome(leases, project_id, actor, clock)?.live)
}

/// Same as [`renew_for_actor`], with the granted lifetime for the poll.
pub fn renew_for_actor_outcome(
    leases: &LeaseStore,
    project_id: &str,
    actor: &str,
    clock: impl Fn() -> SystemTime,
) -> Result<RenewOutcome, WeftonError> {
    renew_where_outcome(
        leases,
        project_id,
        clock,
        &|record| {
            record.fields.get(RELEASED) != Some(&JsonValue::Bool(true))
                && get_str(&record.fields, "actor").as_deref() == Some(actor)
        },
        actor,
    )
}

/// The lifetime the lease was granted with. Every grant stores it beside
/// the expiry, so a renewal keeps the ttl that was asked for instead of
/// silently shortening a long lease to the default.
fn stored_ttl(fields: &BTreeMap<String, JsonValue>) -> Duration {
    Duration::from_millis(
        get_u64(fields, "ttlMs")
            .filter(|ms| *ms > 0)
            .unwrap_or_else(default_lease_ttl_ms),
    )
}

fn set_stored_ttl(fields: &mut BTreeMap<String, JsonValue>, ttl: Duration) {
    fields.insert(
        "ttlMs".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(
            u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX),
        )),
    );
}

fn renew_where_outcome(
    leases: &LeaseStore,
    project_id: &str,
    clock: impl Fn() -> SystemTime,
    holds: &dyn Fn(&StoredRecord) -> bool,
    audit_actor: &str,
) -> Result<RenewOutcome, WeftonError> {
    let state = leases.state.as_ref();
    let store = state.project_store(project_id)?;
    let idle = RenewOutcome {
        live: false,
        ttl: Duration::ZERO,
    };
    // Nothing to do for anybody else: no lock, no write.
    if !store
        .get("leases", project_id)?
        .is_some_and(|row| holds(&row))
    {
        return Ok(idle);
    }
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        let authority = acquire_authority(state.store())?;
        let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            state.store(),
            project_id,
        )?;
        let Some(record) = store.get("leases", project_id)?.filter(|row| holds(row)) else {
            return Ok(idle);
        };
        let holder = holder_of(&record.fields);
        if holder.is_empty() || agent_retired(leases, project_id, &holder)? {
            return Ok(idle);
        }
        // Sample *after* the authority and project waits on every attempt.
        // A released, expired or unreadable lease needs explicit leadership.
        let now = clock();
        let Some(expiry) = expiry_time(&record.fields).filter(|expiry| *expiry > now) else {
            return Ok(idle);
        };
        // The renewal keeps the lifetime the lease was granted with, so a
        // leader that asked for an hour is not cut back to the default, and
        // each command of the holder gives the full time again.
        let ttl = stored_ttl(&record.fields);
        let expires_at = now
            .checked_add(ttl)
            .ok_or_else(|| expiry_out_of_range(ttl))?;
        attempt.write(authority_write_opt(state.store(), Some(&authority), || {
            store.update("leases", project_id, Some(record.version), &mut |draft| {
                if expiry <= clock() {
                    return Err(wefton_policy_rules::lead::lease_expired(
                        "leader refresh",
                        Some(project_id),
                        audit_actor,
                    ));
                }
                draft.fields.insert(
                    "expiresAt".to_string(),
                    JsonValue::String(iso_from_time(expires_at)),
                );
                Ok(None)
            })
        }))?;
        let data = BTreeMap::from([
            (
                "projectId".to_string(),
                JsonValue::String(project_id.to_string()),
            ),
            (
                "agentId".to_string(),
                JsonValue::String(holder_of(&record.fields)),
            ),
            (
                "epoch".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(
                    get_u64(&record.fields, "epoch").unwrap_or(0),
                )),
            ),
            (
                "outcome".to_string(),
                JsonValue::String("renewed".to_string()),
            ),
        ]);
        append_audit(state, audit_actor, "leader.renewed", project_id, data)?;
        lock.release()?;
        authority.release()?;
        Ok(RenewOutcome { live: true, ttl })
    })
}

/// The agent holding the seat. Leases written before the holder field
/// existed carry only `leaderId`, which was the holder then too.
fn holder_of(fields: &BTreeMap<String, JsonValue>) -> String {
    get_str(fields, "holderId")
        .filter(|holder| !holder.is_empty())
        .or_else(|| get_str(fields, "leaderId"))
        .unwrap_or_default()
}

/// Bilingual line recorded (and echoed by the CLI) for an operator release.
pub fn operator_release_note(actor: &str, holder: &str) -> String {
    format!(
        "Operator {actor} released the leader seat held by {holder} / 操作員 {actor} 已釋放 {holder} 持有的領導席位"
    )
}

/// Bilingual line recorded for an operator transfer.
pub fn operator_transfer_note(actor: &str, from: &str, to: &str) -> String {
    format!(
        "Operator {actor} transferred the leader seat from {from} to {to} / 操作員 {actor} 已將領導席位從 {from} 移交給 {to}"
    )
}

fn mark_operator(data: &mut BTreeMap<String, JsonValue>, note: String) {
    data.insert("operator".to_string(), JsonValue::Bool(true));
    data.insert("note".to_string(), JsonValue::String(note));
}

fn held_registry() -> wefton_foundation::redact::HeldValueRegistry {
    wefton_foundation::redact::held_value_registry()
}

fn append_audit(
    state: &dyn StatePorts,
    actor: &str,
    action: &str,
    project_id: &str,
    data: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let held = held_registry();
    let scope = JsonValue::String(format!("project:{}", project_id));
    let correlation = JsonValue::Null;
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &scope,
        &correlation,
        &JsonValue::Object(data),
        &held,
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

fn require_nonempty(value: &str, name: &str) -> Result<(), WeftonError> {
    if value.is_empty() {
        return Err(invalid_with_reason(
            &format!("{} must be a non-empty string", name),
            "invalid_input",
        ));
    }
    Ok(())
}

pub fn lease_store(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    ttl: std::time::Duration,
) -> Result<crate::lease_store::LeaseStore, wefton_foundation::core_error::WeftonError> {
    if ttl.is_zero() {
        return Err(invalid("ttlMs must be a positive integer"));
    }
    Ok(LeaseStore { state, ttl })
}

pub fn lease_time_text(time: std::time::SystemTime) -> String {
    iso_from_time(time)
}

/// The lease a leader gets without `--ttl`: 15 minutes. A leader thinks
/// for minutes between two commands; every command and every wait of the
/// leader keeps it alive, so the number only bounds a silent leader.
pub fn default_lease_ttl_ms() -> u64 {
    900_000
}

fn leader_record(project: &str, leader: &str) -> InsertRecord {
    InsertRecord {
        id: project.into(),
        fields: [("leaderId".into(), JsonValue::String(leader.into()))].into(),
    }
}

fn pin_leader(store: &dyn StorePort, project: &str, leader: &str) -> Result<(), WeftonError> {
    if store.get(LEADER_RECORD, project)?.is_some() {
        return Ok(());
    }
    match store.insert(LEADER_RECORD, &leader_record(project, leader)) {
        Err(error)
            if error.code == ErrorCode::Conflict
                && store.get(LEADER_RECORD, project)?.is_some() =>
        {
            Ok(())
        }
        result => result.map(|_| ()),
    }
}

pub fn acquire_lease(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    agent_id: &str,
    actor: &str,
    ttl: std::time::Duration,
    now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    acquire_lease_with(leases, project_id, agent_id, actor, ttl, now, None)
}

pub(crate) fn acquire_lease_with(
    leases: &LeaseStore,
    project_id: &str,
    agent_id: &str,
    actor: &str,
    ttl: Duration,
    now: SystemTime,
    held: Option<&AuthorityGuard>,
) -> Result<LeaseView, WeftonError> {
    let store = leases.state.project_store(project_id)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        acquire_lease_with_attempt(leases, project_id, agent_id, actor, ttl, now, held, attempt)
    })
}

#[allow(clippy::too_many_arguments)]
fn acquire_lease_with_attempt(
    leases: &LeaseStore,
    project_id: &str,
    agent_id: &str,
    actor: &str,
    ttl: Duration,
    now: SystemTime,
    held: Option<&AuthorityGuard>,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<LeaseView, WeftonError> {
    require_nonempty(project_id, "projectId")?;
    require_nonempty(agent_id, "agentId")?;
    require_nonempty(actor, "actor")?;
    if ttl.is_zero() {
        return Err(invalid("ttlMs must be a positive integer"));
    }

    let state = leases.state.as_ref();
    let store = state.project_store(project_id)?;
    let expires_at = now
        .checked_add(ttl)
        .ok_or_else(|| expiry_out_of_range(ttl))?;

    if let Some(record) = store.get("leases", project_id)? {
        let fields = &record.fields;
        let leader_id = holder_of(fields);
        let epoch = get_u64(fields, "epoch").unwrap_or(0);
        let old_expires = expiry_time(fields);

        let live = old_expires.is_some_and(|expiry| now < expiry);
        if live && leader_id == agent_id {
            pin_leader(store, project_id, &leader_id)?;
            let epoch_val = epoch;
            let previous_fields = record.fields.clone();
            let mut mutator = |draft: &mut StoredRecord| {
                draft.fields.insert(
                    "leaderId".to_string(),
                    JsonValue::String(agent_id.to_string()),
                );
                draft.fields.insert(
                    "holderId".to_string(),
                    JsonValue::String(agent_id.to_string()),
                );
                draft.fields.insert(
                    "grantedBy".to_string(),
                    JsonValue::String(actor.to_string()),
                );
                draft.fields.remove("transferredBy");
                draft
                    .fields
                    .insert("actor".to_string(), JsonValue::String(actor.to_string()));
                draft.fields.insert(
                    "epoch".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(epoch_val)),
                );
                draft.fields.insert(
                    "expiresAt".to_string(),
                    JsonValue::String(iso_from_time(expires_at)),
                );
                set_stored_ttl(&mut draft.fields, ttl);
                Ok(None)
            };
            let updated = attempt.write(authority_write_opt(state.store(), held, || {
                store.update("leases", project_id, Some(record.version), &mut mutator)
            }))?;
            let mut data = BTreeMap::new();
            data.insert(
                "projectId".to_string(),
                JsonValue::String(project_id.to_string()),
            );
            data.insert(
                "agentId".to_string(),
                JsonValue::String(agent_id.to_string()),
            );
            data.insert(
                "epoch".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(epoch)),
            );
            data.insert(
                "outcome".to_string(),
                JsonValue::String("renewed".to_string()),
            );
            if let Err(error) = append_audit(state, actor, "leader.renewed", project_id, data) {
                return Err(rollback_lease_update(
                    held,
                    state,
                    store,
                    project_id,
                    updated.value.version,
                    previous_fields,
                    error,
                ));
            }
            return Ok(LeaseView {
                epoch,
                leader_id: agent_id.to_string(),
                expires_at,
            });
        }
        if live {
            let remaining_ms = old_expires
                .unwrap_or(now)
                .duration_since(now)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let remaining_seconds = remaining_ms.div_ceil(1000);
            let mut details = BTreeMap::new();
            details.insert(
                "projectId".to_string(),
                JsonValue::String(project_id.to_string()),
            );
            details.insert("leaderId".to_string(), JsonValue::String(leader_id.clone()));
            details.insert(
                "reason".to_string(),
                JsonValue::String("lease_held".to_string()),
            );
            details.insert(
                "epoch".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(epoch)),
            );
            details.insert(
                "remainingSeconds".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(remaining_seconds)),
            );
            // The refusal names the exact transfer command: a human
            // operator moves the seat with --force, the holding agent
            // without it.
            let mut transfer =
                wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "transfer"])
                    .flag("project", project_id)
                    .flag("to", agent_id)
                    .flag("actor", actor);
            if wefton_policy_rules::rbac::is_human_principal(actor) {
                transfer = transfer.raw("--force");
            }
            let transfer = transfer.to_string();
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: format!(
                    "project leadership is held by {leader_id} for {remaining_seconds} seconds; to move the seat: `{transfer}` / 專案領導權由 {leader_id} 持有，還剩 {remaining_seconds} 秒；若要移交席位：`{transfer}`"
                ),
                details,
            });
        }

        let new_epoch = epoch.checked_add(1).ok_or_else(|| epoch_overflow(epoch))?;
        // A takeover moves the seat AND the routing record in one commit:
        // no reader ever sees the lease with one holder and the office
        // notices routed to another.
        let previous_fields = record.fields.clone();
        let previous_record = store.get(LEADER_RECORD, project_id)?;
        let mut draft = record.clone();
        draft.fields.insert(
            "leaderId".to_string(),
            JsonValue::String(agent_id.to_string()),
        );
        draft.fields.insert(
            "holderId".to_string(),
            JsonValue::String(agent_id.to_string()),
        );
        draft.fields.insert(
            "grantedBy".to_string(),
            JsonValue::String(actor.to_string()),
        );
        draft.fields.remove(RELEASED);
        draft.fields.remove("transferredBy");
        draft
            .fields
            .insert("actor".to_string(), JsonValue::String(actor.to_string()));
        draft.fields.insert(
            "epoch".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(new_epoch)),
        );
        draft.fields.insert(
            "expiresAt".to_string(),
            JsonValue::String(iso_from_time(expires_at)),
        );
        draft.fields.insert(
            "acquiredAt".to_string(),
            JsonValue::String(iso_from_time(now)),
        );
        set_stored_ttl(&mut draft.fields, ttl);
        let written_lease = draft.fields.clone();
        let written_record = BTreeMap::from([(
            "leaderId".to_string(),
            JsonValue::String(agent_id.to_string()),
        )]);
        let record_change = match &previous_record {
            Some(row) => {
                let mut replaced = row.clone();
                replaced.fields = written_record.clone();
                AuditedChange::Replace {
                    collection: LEADER_RECORD.to_string(),
                    record: replaced,
                }
            }
            None => AuditedChange::Insert {
                collection: LEADER_RECORD.to_string(),
                record: leader_record(project_id, agent_id),
            },
        };
        attempt.write(authority_write_opt(state.store(), held, || {
            store.commit_batch(&[
                AuditedChange::Replace {
                    collection: "leases".to_string(),
                    record: draft,
                },
                record_change,
            ])
        }))?;
        let mut data = BTreeMap::new();
        data.insert(
            "projectId".to_string(),
            JsonValue::String(project_id.to_string()),
        );
        data.insert(
            "agentId".to_string(),
            JsonValue::String(agent_id.to_string()),
        );
        data.insert(
            "epoch".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(new_epoch)),
        );
        data.insert(
            "outcome".to_string(),
            JsonValue::String("takeover".to_string()),
        );
        if let Err(error) = append_audit(state, actor, "leader.acquired", project_id, data) {
            return Err(rollback_takeover(
                held,
                state,
                store,
                project_id,
                previous_fields,
                written_lease,
                previous_record,
                written_record,
                error,
            ));
        }
        return Ok(LeaseView {
            epoch: new_epoch,
            leader_id: agent_id.to_string(),
            expires_at,
        });
    }

    let mut fields = BTreeMap::new();
    fields.insert(
        "leaderId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    fields.insert(
        "holderId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    fields.insert(
        "grantedBy".to_string(),
        JsonValue::String(actor.to_string()),
    );
    fields.insert("actor".to_string(), JsonValue::String(actor.to_string()));
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String(iso_from_time(now)),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String(iso_from_time(expires_at)),
    );
    set_stored_ttl(&mut fields, ttl);
    let insert = InsertRecord {
        id: project_id.to_string(),
        fields,
    };
    let inserted = authority_write_opt(state.store(), held, || store.insert("leases", &insert))?;
    let mut data = BTreeMap::new();
    data.insert(
        "projectId".to_string(),
        JsonValue::String(project_id.to_string()),
    );
    data.insert(
        "agentId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    data.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    data.insert(
        "outcome".to_string(),
        JsonValue::String("created".to_string()),
    );
    if let Err(error) = append_audit(state, actor, "leader.acquired", project_id, data) {
        let rollback = authority_write_opt(state.store(), held, || {
            store.delete("leases", project_id, Some(inserted.value.version))
        });
        return Err(match rollback {
            Ok(_) => error,
            Err(rollback) => with_lease_rollback_failure(error, rollback),
        });
    }
    pin_leader(store, project_id, agent_id)?;
    Ok(LeaseView {
        epoch: 1,
        leader_id: agent_id.to_string(),
        expires_at,
    })
}

fn rollback_lease_update(
    held: Option<&AuthorityGuard>,
    state: &dyn StatePorts,
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    version: u64,
    previous_fields: BTreeMap<String, JsonValue>,
    original: WeftonError,
) -> WeftonError {
    let mut previous = Some(previous_fields);
    let rollback = authority_write_opt(state.store(), held, || {
        store.update("leases", project_id, Some(version), &mut |draft| {
            if let Some(fields) = previous.take() {
                draft.fields = fields;
            }
            Ok(None)
        })
    });
    match rollback {
        Ok(_) => original,
        Err(rollback) => with_lease_rollback_failure(original, rollback),
    }
}

fn with_lease_rollback_failure(mut original: WeftonError, rollback: WeftonError) -> WeftonError {
    let failure = JsonValue::Object(BTreeMap::from([
        (
            "code".to_string(),
            JsonValue::String(format!("{:?}", rollback.code)),
        ),
        ("message".to_string(), JsonValue::String(rollback.message)),
        ("details".to_string(), JsonValue::Object(rollback.details)),
    ]));
    original
        .details
        .insert("leaseRollbackFailure".to_string(), failure);
    original
}

fn with_record_rollback_failure(mut original: WeftonError, rollback: WeftonError) -> WeftonError {
    let failure = JsonValue::Object(BTreeMap::from([
        (
            "code".to_string(),
            JsonValue::String(format!("{:?}", rollback.code)),
        ),
        ("message".to_string(), JsonValue::String(rollback.message)),
        ("details".to_string(), JsonValue::Object(rollback.details)),
    ]));
    original
        .details
        .insert("recordRollbackFailure".to_string(), failure);
    original
}

/// Revert a takeover whose audit event was not recorded: both rows go back
/// only when they still hold exactly what the takeover wrote, so a later
/// writer is never clobbered. Whatever stands is consistent — both old or
/// both new — because the takeover itself was one commit.
#[allow(clippy::too_many_arguments)]
fn rollback_takeover(
    held: Option<&AuthorityGuard>,
    state: &dyn StatePorts,
    store: &dyn StorePort,
    project_id: &str,
    previous_fields: BTreeMap<String, JsonValue>,
    written_lease: BTreeMap<String, JsonValue>,
    previous_record: Option<StoredRecord>,
    written_record: BTreeMap<String, JsonValue>,
    original: WeftonError,
) -> WeftonError {
    let mut error = original;
    let mut skipped: Vec<String> = Vec::new();
    match store.get("leases", project_id) {
        Ok(Some(row)) if row.fields == written_lease => {
            let mut previous = Some(previous_fields);
            let rollback = authority_write_opt(state.store(), held, || {
                store.update("leases", project_id, Some(row.version), &mut |draft| {
                    if let Some(fields) = previous.take() {
                        draft.fields = fields;
                    }
                    Ok(None)
                })
            });
            if let Err(rollback) = rollback {
                error = with_lease_rollback_failure(error, rollback);
            }
        }
        Ok(_) => skipped.push("leases".to_string()),
        Err(rollback) => error = with_lease_rollback_failure(error, rollback),
    }
    match store.get(LEADER_RECORD, project_id) {
        Ok(Some(row)) if row.fields == written_record => {
            let rollback = authority_write_opt(state.store(), held, || match previous_record {
                Some(previous) => {
                    let mut replaced = row.clone();
                    replaced.fields = previous.fields;
                    store.commit_batch(&[AuditedChange::Replace {
                        collection: LEADER_RECORD.to_string(),
                        record: replaced,
                    }])?;
                    Ok(())
                }
                None => store
                    .delete(LEADER_RECORD, project_id, Some(row.version))
                    .map(|_| ()),
            });
            if let Err(rollback) = rollback {
                error = with_record_rollback_failure(error, rollback);
            }
        }
        Ok(_) => skipped.push(LEADER_RECORD.to_string()),
        Err(rollback) => error = with_record_rollback_failure(error, rollback),
    }
    if !skipped.is_empty() {
        error.details.insert(
            "takeoverRollbackSkipped".to_string(),
            JsonValue::Array(skipped.into_iter().map(JsonValue::String).collect()),
        );
    }
    error
}

pub fn renew_lease(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    agent_id: &str,
    actor: &str,
    ttl: std::time::Duration,
    now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    renew_lease_with(leases, project_id, agent_id, actor, ttl, now, None)
}

#[rustfmt::skip]
pub(crate) fn renew_lease_with(leases: &LeaseStore, project_id: &str, agent_id: &str, actor: &str, ttl: Duration, now: SystemTime, held: Option<&AuthorityGuard>) -> Result<LeaseView, WeftonError> {
    let store = leases.state.project_store(project_id)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        renew_lease_with_attempt(leases, project_id, agent_id, actor, ttl, now, held, attempt)
    })
}

#[allow(clippy::too_many_arguments)]
#[rustfmt::skip]
fn renew_lease_with_attempt(leases: &LeaseStore, project_id: &str, agent_id: &str, actor: &str, ttl: Duration, now: SystemTime, held: Option<&AuthorityGuard>,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<LeaseView, WeftonError> {
    require_nonempty(project_id, "projectId")?;
    require_nonempty(agent_id, "agentId")?;
    require_nonempty(actor, "actor")?;
    if ttl.is_zero() {
        return Err(invalid("ttlMs must be a positive integer"));
    }

    let state = leases.state.as_ref();
    let store = state.project_store(project_id)?;
    let expires_at = now
        .checked_add(ttl)
        .ok_or_else(|| expiry_out_of_range(ttl))?;

    let record = store.get("leases", project_id)?.ok_or_else(|| {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("not_lease_holder".to_string()),
        );
        WeftonError {
            code: ErrorCode::Forbidden,
            message: "not lease holder".to_string(),
            details,
        }
    })?;
    let fields = &record.fields;
    let leader_id = holder_of(fields);
    let epoch = get_u64(fields, "epoch").unwrap_or(0);

    if leader_id != agent_id {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("not_lease_holder".to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "not lease holder".to_string(),
            details,
        });
    }
    // A retired holder is nobody's leader: an explicit renew must not revive
    // its seat any more than acting does.
    if agent_retired(leases, project_id, agent_id)? {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("not_lease_holder".to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "not lease holder".to_string(),
            details,
        });
    }
    // An expired lease only lets somebody else take over. While nobody did,
    // and it was not given up, the holder is still the leader: an explicit
    // renew revives the lease at the same epoch. A released
    // seat needs a fresh acquire, whenever its old expiry was.
    if record.fields.get(RELEASED) == Some(&JsonValue::Bool(true)) {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("lease_expired".to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::StaleEpoch,
            message: "leader lease was released; acquire it again".to_string(),
            details,
        });
    }

    // The recorded principal stays whoever acquired or was transferred the
    // seat; renewing never hands it to whoever last touched it.
    let mut mutator = |draft: &mut StoredRecord| {
        draft.fields.insert(
            "leaderId".to_string(),
            JsonValue::String(agent_id.to_string()),
        );
        draft.fields.insert(
            "epoch".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(epoch)),
        );
        draft.fields.insert(
            "expiresAt".to_string(),
            JsonValue::String(iso_from_time(expires_at)),
        );
        set_stored_ttl(&mut draft.fields, ttl);
        Ok(None)
    };
    attempt.write(authority_write_opt(state.store(), held, || {
        store.update("leases", project_id, Some(record.version), &mut mutator)
    }))?;

    let mut data = BTreeMap::new();
    data.insert(
        "projectId".to_string(),
        JsonValue::String(project_id.to_string()),
    );
    data.insert(
        "agentId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    data.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(epoch)),
    );
    data.insert(
        "outcome".to_string(),
        JsonValue::String("renewed".to_string()),
    );
    append_audit(state, actor, "leader.renewed", project_id, data)?;

    Ok(LeaseView {
        epoch,
        leader_id: agent_id.to_string(),
        expires_at,
    })
}

pub fn release_lease(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    agent_id: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    release_lease_with(ReleaseTerms {
        leases,
        project_id,
        agent_id,
        actor,
        now,
        held: None,
        operator: false,
        expected_epoch: None,
    })
}

/// Operator release: the acting human is recorded as an operator, not as the
/// holder. Authorization (human-only) happens in the caller.
pub fn release_lease_as_operator(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    agent_id: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    release_lease_with(ReleaseTerms {
        leases,
        project_id,
        agent_id,
        actor,
        now,
        held: None,
        operator: true,
        expected_epoch: None,
    })
}

/// One release: who is released, who acts, and which seat generation the
/// write must still find. `expected_epoch` conditions the write on the
/// judged generation (see `transfer`); `None` keeps the old behavior.
pub(crate) struct ReleaseTerms<'a> {
    pub leases: &'a LeaseStore,
    pub project_id: &'a str,
    pub agent_id: &'a str,
    pub actor: &'a str,
    pub now: SystemTime,
    pub held: Option<&'a AuthorityGuard>,
    pub operator: bool,
    pub expected_epoch: Option<u64>,
}

pub(crate) fn release_lease_with(terms: ReleaseTerms<'_>) -> Result<LeaseView, WeftonError> {
    let store = terms.leases.state.project_store(terms.project_id)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        release_lease_with_attempt(&terms, attempt)
    })
}

#[allow(clippy::too_many_arguments)]
#[rustfmt::skip]
fn release_lease_with_attempt(terms: &ReleaseTerms<'_>,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<LeaseView, WeftonError> {
    let ReleaseTerms {
        leases,
        project_id,
        agent_id,
        actor,
        now,
        held,
        operator,
        expected_epoch,
    } = *terms;
    require_nonempty(project_id, "projectId")?;
    require_nonempty(agent_id, "agentId")?;
    require_nonempty(actor, "actor")?;

    let state = leases.state.as_ref();
    let store = state.project_store(project_id)?;

    let record = store.get("leases", project_id)?.ok_or_else(|| {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("not_lease_holder".to_string()),
        );
        WeftonError {
            code: ErrorCode::Forbidden,
            message: "not lease holder".to_string(),
            details,
        }
    })?;
    let fields = &record.fields;
    let leader_id = holder_of(fields);
    let epoch = get_u64(fields, "epoch").unwrap_or(0);

    if leader_id != agent_id {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("not_lease_holder".to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "not lease holder".to_string(),
            details,
        });
    }
    // The write releases the lease that was judged, never whoever holds the
    // seat now: a transfer in between moves the epoch, and the judged epoch
    // no longer matches. Same condition as `transfer`.
    if expected_epoch.is_some_and(|expected| expected != epoch) {
        let mut details = BTreeMap::new();
        details.insert(
            "expected".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(epoch)),
        );
        details.insert(
            "actual".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(expected_epoch.unwrap_or(0))),
        );
        return Err(WeftonError {
            code: ErrorCode::StaleEpoch,
            message: "leader epoch is stale".to_string(),
            details,
        });
    }

    let mut mutator = |draft: &mut StoredRecord| {
        draft.fields.insert(
            "expiresAt".to_string(),
            JsonValue::String(iso_from_time(now)),
        );
        draft
            .fields
            .insert(RELEASED.to_string(), JsonValue::Bool(true));
        Ok(None)
    };
    attempt.write(authority_write_opt(state.store(), held, || {
        store.update("leases", project_id, Some(record.version), &mut mutator)
    }))?;

    let mut data = BTreeMap::new();
    data.insert(
        "projectId".to_string(),
        JsonValue::String(project_id.to_string()),
    );
    data.insert(
        "agentId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    data.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(epoch)),
    );
    data.insert(
        "outcome".to_string(),
        JsonValue::String("released".to_string()),
    );
    if operator {
        mark_operator(&mut data, operator_release_note(actor, agent_id));
    }
    append_audit(state, actor, "leader.released", project_id, data)?;

    Ok(LeaseView {
        epoch,
        leader_id: agent_id.to_string(),
        expires_at: now,
    })
}

pub fn current_lease(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<Option<crate::lease_store::LeaseCurrent>, wefton_foundation::core_error::WeftonError> {
    let store = leases.state.project_store(project_id)?;
    let record = match store.get("leases", project_id)? {
        Some(r) => r,
        None => return Ok(None),
    };
    let fields = &record.fields;
    let leader_id = holder_of(fields);
    let epoch = get_u64(fields, "epoch").unwrap_or(0);
    let expiry = expiry_time(fields);
    let expires_at = expiry.unwrap_or(UNIX_EPOCH);
    let live = expiry.is_some_and(|expiry| now < expiry);
    Ok(Some(LeaseCurrent {
        epoch,
        leader_id,
        expires_at,
        live,
    }))
}

pub fn lease_status(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<Option<crate::lease_store::LeaseStatusView>, wefton_foundation::core_error::WeftonError>
{
    let store = leases.state.project_store(project_id)?;
    let record = match store.get("leases", project_id)? {
        Some(r) => r,
        None => return Ok(None),
    };
    let fields = &record.fields;
    let leader_id = holder_of(fields);
    let epoch = get_u64(fields, "epoch").unwrap_or(0);
    let actor = get_str(fields, "actor").unwrap_or_else(|| format!("agent:{leader_id}"));
    let expiry = expiry_time(fields);
    let expires_at = expiry.unwrap_or(UNIX_EPOCH);
    let acquired_at = acquired_time(fields);
    let live = expiry.is_some_and(|expiry| now < expiry);
    let remaining_ms = if live {
        expires_at
            .duration_since(now)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    } else {
        0
    };
    let remaining_seconds = remaining_ms.div_ceil(1000);
    Ok(Some(LeaseStatusView {
        epoch,
        leader_id,
        expires_at,
        actor,
        acquired_at,
        live,
        remaining_seconds,
    }))
}

/// Whether `agent_id` may act as the project's leader now: it holds the
/// live leader lease and was not retired. Role alone never qualifies.
pub fn may_lead(
    state: &Arc<dyn StatePorts>,
    project_id: &str,
    agent_id: &str,
    now: std::time::SystemTime,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let leases = lease_store(state.clone(), Duration::from_millis(default_lease_ttl_ms()))?;
    let Some(view) = live_leader(&leases, project_id, now)? else {
        return Ok(false);
    };
    if view.leader_id != agent_id {
        return Ok(false);
    }
    let retired = state
        .project_store(project_id)?
        .get("agents", agent_id)?
        .and_then(|row| match row.fields.get("status") {
            Some(JsonValue::String(status)) => Some(status.eq_ignore_ascii_case("retired")),
            _ => None,
        })
        .unwrap_or(true);
    Ok(!retired)
}

pub fn live_leader(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<Option<crate::lease_store::LeaseView>, wefton_foundation::core_error::WeftonError> {
    let store = leases.state.project_store(project_id)?;
    let record = match store.get("leases", project_id)? {
        Some(r) => r,
        None => return Ok(None),
    };
    let fields = &record.fields;
    let leader_id = holder_of(fields);
    if leader_id.is_empty() || fields.get(RELEASED) == Some(&JsonValue::Bool(true)) {
        return Ok(None);
    }
    let epoch = get_u64(fields, "epoch").unwrap_or(0);
    let Some(expires_at) = expiry_time(fields) else {
        return Ok(None);
    };
    if now < expires_at {
        Ok(Some(LeaseView {
            epoch,
            leader_id,
            expires_at,
        }))
    } else {
        Ok(None)
    }
}

pub(crate) fn lease_expiry_for_retire(
    store: &dyn StorePort,
    project_id: &str,
    agent_id: &str,
    now: SystemTime,
) -> Result<Option<(StoredRecord, u64)>, WeftonError> {
    let Some(mut record) = store.get("leases", project_id)? else {
        return Ok(None);
    };
    if holder_of(&record.fields) != agent_id {
        return Ok(None);
    }
    if record.fields.get(RELEASED) == Some(&JsonValue::Bool(true)) {
        return Ok(None);
    }
    // Live or already expired: retiring the holder releases the seat either
    // way, so no later acting can revive it.
    let epoch = get_u64(&record.fields, "epoch").unwrap_or(0);
    record.fields.insert(
        "expiresAt".to_string(),
        JsonValue::String(iso_from_time(now)),
    );
    record
        .fields
        .insert(RELEASED.to_string(), JsonValue::Bool(true));
    Ok(Some((record, epoch)))
}

pub fn assert_epoch(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    epoch: u64,
    now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let store = leases.state.project_store(project_id)?;
    let record = store
        .get("leases", project_id)?
        .ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "no leader lease for project".to_string(),
            details: {
                let mut d = BTreeMap::new();
                d.insert(
                    "projectId".to_string(),
                    JsonValue::String(project_id.to_string()),
                );
                d
            },
        })?;
    let fields = &record.fields;
    let current_epoch = get_u64(fields, "epoch").unwrap_or(0);
    let expiry = expiry_time(fields);
    if current_epoch != epoch {
        let mut details = BTreeMap::new();
        details.insert(
            "expected".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(current_epoch)),
        );
        details.insert(
            "actual".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(epoch)),
        );
        return Err(WeftonError {
            code: ErrorCode::StaleEpoch,
            message: "leader epoch is stale".to_string(),
            details,
        });
    }
    if !expiry.is_some_and(|expires_at| now < expires_at) {
        let mut details = BTreeMap::new();
        details.insert(
            "expected".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(current_epoch)),
        );
        details.insert(
            "actual".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(epoch)),
        );
        details.insert(
            "reason".to_string(),
            JsonValue::String("expired".to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::StaleEpoch,
            message: "leader lease has expired".to_string(),
            details,
        });
    }
    Ok(())
}

pub fn transfer_lease(
    leases: &crate::lease_store::LeaseStore,
    project_id: &str,
    request: &crate::lease_store::TransferRequest,
    now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    transfer(leases, project_id, request, now, false, None, false)
}

pub(crate) fn replace_leader(
    leases: &LeaseStore,
    project_id: &str,
    request: &TransferRequest,
    now: SystemTime,
    held: &AuthorityGuard,
    operator: bool,
) -> Result<LeaseView, WeftonError> {
    transfer(leases, project_id, request, now, true, Some(held), operator)
}

fn transfer(
    leases: &LeaseStore,
    project_id: &str,
    request: &TransferRequest,
    now: SystemTime,
    replace_record: bool,
    held: Option<&AuthorityGuard>,
    operator: bool,
) -> Result<LeaseView, WeftonError> {
    let store = leases.state.project_store(project_id)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        transfer_attempt(
            leases,
            project_id,
            request,
            now,
            replace_record,
            held,
            operator,
            attempt,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn transfer_attempt(
    leases: &LeaseStore,
    project_id: &str,
    request: &TransferRequest,
    now: SystemTime,
    replace_record: bool,
    held: Option<&AuthorityGuard>,
    operator: bool,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<LeaseView, WeftonError> {
    use wefton_state_ports::store::{AuditObligation, AuditedChange};

    require_nonempty(project_id, "projectId")?;
    require_nonempty(&request.actor, "actor")?;
    require_nonempty(&request.target_agent_id, "targetAgentId")?;

    let state = leases.state.as_ref();
    let store = state.project_store(project_id)?;
    let expires_at = now
        .checked_add(leases.ttl)
        .ok_or_else(|| expiry_out_of_range(leases.ttl))?;

    let record = store
        .get("leases", project_id)?
        .ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "no leader lease for project".to_string(),
            details: BTreeMap::new(),
        })?;
    let fields = &record.fields;
    let current_epoch = get_u64(fields, "epoch").unwrap_or(0);
    let old_holder = holder_of(fields);

    if current_epoch != request.expected_epoch {
        let mut details = BTreeMap::new();
        details.insert(
            "expected".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(current_epoch)),
        );
        details.insert(
            "actual".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(request.expected_epoch)),
        );
        return Err(WeftonError {
            code: ErrorCode::StaleEpoch,
            message: "leader epoch is stale".to_string(),
            details,
        });
    }

    let new_epoch = current_epoch
        .checked_add(1)
        .ok_or_else(|| epoch_overflow(current_epoch))?;
    let mut replacement = record;
    replacement.fields.remove(RELEASED);
    let from = if replace_record {
        leader_of_record(store, project_id)?.unwrap_or_else(|| old_holder.clone())
    } else {
        old_holder.clone()
    };
    replacement.fields.extend([
        (
            "leaderId".into(),
            JsonValue::String(request.target_agent_id.clone()),
        ),
        (
            "holderId".into(),
            JsonValue::String(request.target_agent_id.clone()),
        ),
        (
            "transferredBy".into(),
            JsonValue::String(request.actor.clone()),
        ),
        ("actor".into(), JsonValue::String(request.actor.clone())),
        (
            "epoch".into(),
            JsonValue::Number(JsonNumber::Unsigned(new_epoch)),
        ),
        (
            "expiresAt".into(),
            JsonValue::String(iso_from_time(expires_at)),
        ),
        (
            "ttlMs".into(),
            JsonValue::Number(JsonNumber::Unsigned(
                u64::try_from(leases.ttl.as_millis()).unwrap_or(u64::MAX),
            )),
        ),
        ("acquiredAt".into(), JsonValue::String(iso_from_time(now))),
    ]);

    let mut data = BTreeMap::new();
    data.insert(
        "projectId".to_string(),
        JsonValue::String(project_id.to_string()),
    );
    data.insert("from".to_string(), JsonValue::String(from.clone()));
    data.insert(
        "to".to_string(),
        JsonValue::String(request.target_agent_id.clone()),
    );
    data.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(new_epoch)),
    );
    if operator {
        mark_operator(
            &mut data,
            operator_transfer_note(&request.actor, &from, &request.target_agent_id),
        );
    }
    if replace_record {
        let event_id = format!("leader-transfer:{project_id}:{new_epoch}");
        let key = format!(
            "audit.obligation/{}",
            event_id
                .bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        data.insert("outboxKey".into(), JsonValue::String(key.clone()));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            &request.actor,
            "leadership.transfer",
            &JsonValue::String(format!("project:{project_id}")),
            &JsonValue::Null,
            &JsonValue::Object(data),
            &held_registry(),
        )?;
        let next_leader = leader_record(project_id, &request.target_agent_id);
        let record_change = match store.get(LEADER_RECORD, project_id)? {
            Some(mut row) => {
                row.fields = next_leader.fields;
                AuditedChange::Replace {
                    collection: LEADER_RECORD.into(),
                    record: row,
                }
            }
            None => AuditedChange::Insert {
                collection: LEADER_RECORD.into(),
                record: next_leader,
            },
        };
        attempt.write(authority_write_opt(state.store(), held, || {
            store.commit_audited_at_head(
                &[
                    AuditedChange::Replace {
                        collection: "leases".into(),
                        record: replacement,
                    },
                    record_change,
                ],
                &[AuditObligation {
                    key,
                    after_seq: 0,
                    event,
                }],
            )
        }))?;
    } else {
        pin_leader(store, project_id, &old_holder)?;
        attempt.write(authority_write_opt(state.store(), held, || {
            store.update(
                "leases",
                project_id,
                Some(replacement.version),
                &mut |row| {
                    row.fields.clone_from(&replacement.fields);
                    Ok(None)
                },
            )
        }))?;
        append_audit(
            state,
            &request.actor,
            "leadership.transfer",
            project_id,
            data,
        )?;
    }

    Ok(LeaseView {
        epoch: new_epoch,
        leader_id: request.target_agent_id.clone(),
        expires_at,
    })
}
