//! Reclaiming run-use rows once the install's exclusive lock says every run
//! on this install is of the past. Rows are only books on Linux: no expiry,
//! pid or process scan decides any more, so a free lock reclaims every
//! run-use row of the install whatever its time says, with one
//! `run_lease.reclaimed` audit event each (the event main has; the proof is
//! the free lock).
//!
//! The kernel lock itself lives outside this crate (layer rule: no adapter
//! dependency here). Callers pass an [`InstallExclusion`]: production injects
//! the data folder's lock file, tests a fake or the real one.

use super::{COLLECTION, decode_group, encode_group, group_key};
use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::{InstallationLease, LeasePurpose};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

/// Why an exclusive hold could not be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldError {
    /// A turn holds the install's shared lock.
    Busy,
    /// This machine cannot do OFD locks: an exclusive use is refused.
    Unsupported,
    /// The lock file failed.
    Unavailable,
}

/// An install's exclusive lock, held until dropped.
pub trait ExclusiveHold: Send + Sync {}

/// Takes an install's exclusive lock. One implementation per lock file.
///
/// [`hold_exclusive`](InstallExclusion::hold_exclusive) tries once: the
/// automatic uses (prune, tidy) take it and silently go on to the next
/// when busy. A person at a terminal waits through
/// [`hold_exclusive_waiting`](InstallExclusion::hold_exclusive_waiting)
/// (at most 2 s) and then reads a true sentence.
pub trait InstallExclusion: Send + Sync {
    fn hold_exclusive(
        &self,
        runtime: &str,
        install: &str,
    ) -> Result<Box<dyn ExclusiveHold>, HoldError>;

    /// Hold the exclusive, waiting at most `wait`, then busy. No clock
    /// lives on this layer, so the default retries every 10 ms, at most
    /// `wait` long; the production lock waits on one open file.
    fn hold_exclusive_waiting(
        &self,
        runtime: &str,
        install: &str,
        wait: std::time::Duration,
    ) -> Result<Box<dyn ExclusiveHold>, HoldError> {
        match self.hold_exclusive(runtime, install) {
            Err(HoldError::Busy) => {}
            outcome => return outcome,
        }
        let sleeps = wait.as_millis().min(10_000) / 10;
        for _ in 0..sleeps {
            std::thread::sleep(std::time::Duration::from_millis(10));
            match self.hold_exclusive(runtime, install) {
                Err(HoldError::Busy) => {}
                outcome => return outcome,
            }
        }
        Err(HoldError::Busy)
    }
}

/// How long a person at a terminal waits for a busy install, then reads
/// a true sentence instead.
pub const EXCLUSIVE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// At most this many lease groups per tidy round; the next round continues.
const TIDY_GROUP_CAP: usize = 1024;
/// Past this many rows in one group the record is corrupt, not big.
const GROUP_ROW_CAP: usize = 16_384;

fn failure(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

/// Who files a reclaim: the runner's round is the only actor that reclaims,
/// so the event says so. The key says WHAT was reclaimed (group and lease),
/// never who filed it: whoever comes next after a cut-off reclaim files the
/// same key with the same content, the audit log answers "already told",
/// and the work goes on instead of failing forever on a collision.
const RECLAIM_ACTOR: &str = "system:runner";

/// One audit record per reclaimed run lease, keyed by the lease so a replay
/// is idempotent. The twin of the launch commit's `reclaim_obligation`.
fn reclaim_event(
    group_id: &str,
    lease: &InstallationLease,
) -> Result<wefton_state_ports::audit::SanitizedAuditEvent, WeftonError> {
    let opaque = format!("run_lease.reclaimed/{group_id}/{}", lease.lease_id);
    let encoded: String = opaque.bytes().map(|b| format!("{b:02x}")).collect();
    let key = format!("audit.obligation/{encoded}");
    let expires_ms = lease
        .expires_at_utc
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    let held = wefton_foundation::redact::held_value_registry();
    wefton_state_ports::audit::sanitize_audit_event(
        RECLAIM_ACTOR,
        "run_lease.reclaimed",
        &JsonValue::String(lease.scope.project_id.clone().unwrap_or_default()),
        &JsonValue::String(lease.lease_id.clone()),
        &JsonValue::Object(BTreeMap::from([
            ("outboxKey".into(), JsonValue::String(key)),
            ("install".into(), JsonValue::String(group_id.into())),
            ("lease".into(), JsonValue::String(lease.lease_id.clone())),
            (
                "expiresAtMs".into(),
                JsonValue::Number(JsonNumber::Unsigned(expires_ms)),
            ),
            (
                "proof".into(),
                JsonValue::String("install_lock_free".into()),
            ),
        ])),
        &held,
    )
}

/// Remove every run-use row of `(runtime, install)` in the scope's project
/// store, whatever its time or contents say. The caller holds the install's
/// exclusive lock: every run on this install is of the past.
///
/// First filter, then limit: only rows of `scope` go, and only those count
/// toward the row cap; rows of other purposes or scopes stay and never block
/// this reclaim. One audit event per removed row, filed before the removal
/// with an idempotent what-key, so a crash between filing and removal is
/// finished by whoever comes next, and the removal itself is one store
/// write. A group with nothing left stays as an empty record (its
/// counters must only grow). Returns how many rows went.
pub(crate) fn reclaim_run_use_for_exclusive(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    runtime: &str,
    install: &str,
) -> Result<usize, WeftonError> {
    let project = scope
        .project_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| failure(ErrorCode::InvalidInput, "reclaim project is missing"))?;
    if runtime.is_empty() || install.is_empty() {
        return Err(failure(
            ErrorCode::InvalidInput,
            "reclaim identity is missing",
        ));
    }
    let key = group_key(runtime, install)?;
    let store = state.project_store(project)?;
    let mut retries = 16;
    loop {
        let Some(record) = store.get(COLLECTION, &key)? else {
            return Ok(0);
        };
        if record.id != key {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "run-use lease group is invalid",
            ));
        }
        let (high, generation, leases) = decode_group(record.fields.clone())?;
        if leases.iter().any(|lease| {
            lease.runtime_id != runtime || lease.install_id != install || lease.lease_id.is_empty()
        }) {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "run-use lease group is invalid",
            ));
        }
        let gone: Vec<InstallationLease> = leases
            .iter()
            .filter(|lease| lease.purpose == LeasePurpose::RunUse && lease.scope == *scope)
            .cloned()
            .collect();
        if gone.is_empty() {
            return Ok(0);
        }
        if gone.len() > GROUP_ROW_CAP {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "run-use lease group is invalid",
            ));
        }
        for lease in &gone {
            let event = reclaim_event(&key, lease)?;
            state.audit().append(&event, &mut |_| {})?;
        }
        let kept: Vec<InstallationLease> = leases
            .into_iter()
            .filter(|lease| !(lease.purpose == LeasePurpose::RunUse && lease.scope == *scope))
            .collect();
        let removed = gone.len();
        // An emptied group stays as an empty record: its counters
        // (`next_seq`, the row generations) must only grow.
        let fields = encode_group(high, generation, &kept)?;
        let result = store.update(COLLECTION, &key, Some(record.version), &mut |row| {
            row.fields = fields.clone();
            Ok(Some(row.clone()))
        });
        match result {
            Err(error) if error.code == ErrorCode::Conflict && retries > 0 => {
                retries -= 1;
            }
            Err(error) => return Err(error),
            Ok(_) => return Ok(removed),
        }
    }
}

/// The runner's round tidies up: for every lease group of `project` with
/// Linux run-use rows, take the install's exclusive lock for a moment; got
/// it means no turn runs on this install, so its rows go by
/// [`reclaim_run_use_for_exclusive`]. Best effort: a busy or lockless
/// install, or any store failure, skips its group and the next round tries
/// again, silently. Returns how many rows went.
///
/// First filter, then limit: a group is judged by ALL its rows of this
/// project's Linux scopes, never by its first row. Empty and busy groups
/// never count toward the round's cap (emptied groups stay as empty
/// records), so the round always reaches past them.
pub fn tidy_idle_install_leases(
    state: &dyn StatePorts,
    project: &str,
    exclusion: &dyn InstallExclusion,
) -> usize {
    fn own_scopes(project: &str, leases: &[InstallationLease]) -> Vec<PlatformScope> {
        let mut scopes: Vec<PlatformScope> = Vec::new();
        for lease in leases {
            if lease.purpose != LeasePurpose::RunUse
                || lease.scope.os != "linux"
                || lease.scope.project_id.as_deref() != Some(project)
            {
                continue;
            }
            if !scopes.contains(&lease.scope) {
                scopes.push(lease.scope.clone());
            }
        }
        scopes
    }

    let mut removed = 0_usize;
    let store = match state.project_store(project) {
        Ok(store) => store,
        Err(_) => return 0,
    };
    let groups = match store.list(COLLECTION, &|_| true) {
        Ok(groups) => groups,
        Err(_) => return 0,
    };
    let mut worked = 0_usize;
    for record in groups {
        if worked >= TIDY_GROUP_CAP {
            break;
        }
        let Some((runtime, install)) = super::components(&record.id) else {
            continue;
        };
        let leases = match decode_group(record.fields.clone()) {
            Ok((_, _, leases)) => leases,
            Err(_) => continue,
        };
        let scopes = own_scopes(project, &leases);
        if scopes.is_empty() {
            continue;
        }
        let _held = match exclusion.hold_exclusive(runtime, install) {
            Ok(held) => held,
            Err(_) => continue,
        };
        worked = worked.saturating_add(1);
        for scope in &scopes {
            match reclaim_run_use_for_exclusive(state, scope, runtime, install) {
                Ok(count) => removed = removed.saturating_add(count),
                Err(_) => continue,
            }
        }
    }
    removed
}
