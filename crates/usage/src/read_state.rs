use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::usage_records as rec;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;
use wefton_usage_rules::read_parse as parse;

mod apply;
mod codec;

use apply::{apply_read, commit_binding, forecast_quota, snapshot_binding};
use codec::{decode_binding, field_text};

const BINDINGS_COLLECTION: &str = "usage-read-bindings";
const PROJECTS_COLLECTION: &str = "usage-read-projects";
const COMMIT_ATTEMPTS: u32 = 16;
const ATTEMPT_CAP: usize = 1024;

#[derive(Clone)]
pub struct ReadState {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
}

impl ReadState {
    pub(crate) fn pool_catalog(&self) -> Vec<wefton_contracts::launch_answer::CatalogRow> {
        wefton_feature_ports::launch_judge::pool_catalog(
            wefton_state_ports::store::RecordReader::Store(self._state.store()),
        )
    }
}

impl std::fmt::Debug for ReadState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadState").finish_non_exhaustive()
    }
}

impl PartialEq for ReadState {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self._state, &other._state)
    }
}

impl Eq for ReadState {}

pub fn read_state(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::read_state::ReadState {
    crate::read_state::ReadState { _state }
}

/// An empty snapshot for a binding the store cannot even be asked
/// about: no readings, a failed latest attempt, nothing else.
pub fn empty_snapshot(
    binding: &rec::UsageBinding,
    now: std::time::SystemTime,
) -> rec::UsageReadSnapshot {
    rec::UsageReadSnapshot {
        binding: binding.clone(),
        readings: Vec::new(),
        last_good_readings: Vec::new(),
        attempts: Vec::new(),
        health: rec::UsageBindingHealth {
            project_id: binding.project_id.clone(),
            opaque_source_binding: binding.opaque_source_binding.clone(),
            latest_attempt: rec::ReadAttempt {
                attempt_id: String::new(),
                observed_at_utc: now,
                status: rec::ReadAttemptStatus::Failed,
                reason: None,
            },
            last_success_at: None,
            failure_episode_id: None,
        },
        history: Vec::new(),
        unknown_blocking_windows: Vec::new(),
        applicability_known: true,
        effective_check_minutes: 30,
        observed_at_utc: now,
    }
}

impl wefton_feature_ports::usage_reading::UsageRead for ReadState {
    fn snapshot(
        &self,
        _binding: &wefton_contracts::usage_records::UsageBinding,
    ) -> Result<
        wefton_contracts::usage_records::UsageReadSnapshot,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::read_state::snapshot_binding(&self._state, _binding)
    }
}

impl wefton_feature_ports::usage_notice::ForecastSource for ReadState {
    fn forecast(
        &self,
        _quota: &wefton_contracts::usage_records::QuotaIdentity,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageForecast,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::read_state::forecast_quota(&self._state, _quota)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowSource {
    Measured,
    Cache,
    Never,
}

pub fn record_read(
    _state: &crate::read_state::ReadState,
    _binding: &wefton_contracts::usage_records::UsageBinding,
    _read: &wefton_usage_rules::read_parse::NormalizedRead,
    _observed_at: std::time::SystemTime,
) -> Result<
    wefton_contracts::usage_records::UsageReadSnapshot,
    wefton_foundation::core_error::WeftonError,
> {
    store_read(
        _state,
        _binding,
        _read,
        _observed_at,
        false,
        None,
        None,
        None,
    )
    .map(|(snapshot, _)| snapshot)
}

pub(crate) fn record_turn_sample(
    state: &ReadState,
    binding: &rec::UsageBinding,
    read: &parse::NormalizedRead,
    at: std::time::SystemTime,
) -> Result<(), WeftonError> {
    store_read(state, binding, read, at, true, None, None, None).map(|_| ())
}

pub(crate) fn record_query_failure(
    state: &ReadState,
    binding: &rec::UsageBinding,
    read: &parse::NormalizedRead,
    at: std::time::SystemTime,
    cause: Option<&str>,
    ticket: Option<u64>,
) -> Result<bool, WeftonError> {
    store_read(state, binding, read, at, false, cause, None, ticket).map(|(_, taken)| taken)
}

/// A ticket for a whole question: one versioned write raises `asked_seq` in
/// the stored state of that vendor's account by one and returns it. The
/// number travels with the question to where its answer is stored, so no
/// clock is read to order answers: records of an older program without the
/// numbers count as 0.
pub(crate) fn take_asked_ticket(
    _state: &ReadState,
    _binding: &rec::UsageBinding,
) -> Result<u64, WeftonError> {
    let key = binding_key(_binding);
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let store = _state._state.project_store(&_binding.project_id)?;
        let current = store.get(BINDINGS_COLLECTION, &key)?;
        let version = current.as_ref().map(|record| record.version);
        let mut data = decode_binding(current.as_ref())?;
        data.project_id = _binding.project_id.clone();
        data.runtime_or_route_id = _binding.runtime_or_route_id.clone();
        data.opaque_source_binding = _binding.opaque_source_binding.clone();
        data.asked_seq = data.asked_seq.saturating_add(1);
        let ticket = data.asked_seq;
        match commit_binding(&_state._state, &key, version, &data)? {
            CommitOutcome::Done => return Ok(ticket),
            CommitOutcome::Conflict if attempt < COMMIT_ATTEMPTS => continue,
            CommitOutcome::Conflict => {
                return Err(port_error(
                    ErrorCode::Conflict,
                    "usage read state ticket conflicts with a concurrent save",
                ));
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The ticket travels with the seven store arguments; a struct would hide the check."
)]
pub(crate) fn store_read(
    _state: &ReadState,
    _binding: &rec::UsageBinding,
    _read: &parse::NormalizedRead,
    _observed_at: std::time::SystemTime,
    turn_sample: bool,
    cause: Option<&str>,
    whole: Option<&Whole>,
    ticket: Option<u64>,
) -> Result<(rec::UsageReadSnapshot, bool), WeftonError> {
    let key = binding_key(_binding);
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let current = _state
            ._state
            .project_store(&_binding.project_id)?
            .get(BINDINGS_COLLECTION, &key)?;
        let version = current.as_ref().map(|record| record.version);
        let mut data = decode_binding(current.as_ref())?;
        // A turn can finish after another agent has refreshed this binding.
        // Check inside the versioned retry loop so a concurrent winner is respected.
        if (turn_sample || ticket.is_none())
            && data.health.as_ref().is_some_and(|health| {
                health.latest_attempt.observed_at_utc > _observed_at
                    || health.last_success_at.is_some_and(|at| at > _observed_at)
            })
        {
            return Ok((snapshot_binding(&_state._state, _binding)?, false));
        }
        // Two questions can be on their way at once: what the account has is
        // told by the one asked last, however the answers are stored. The
        // ticket decides; the retry checks again against the record read
        // there. A question that dies between ticket and answer leaves a hole
        // in the numbers: harmless.
        if let Some(number) = ticket {
            let newest = data.answered_seq.max(data.failed_seq);
            let stale = if whole.is_some() {
                number <= data.answered_seq
            } else {
                number <= newest
            };
            if stale {
                return Ok((snapshot_binding(&_state._state, _binding)?, false));
            }
        }
        // A success with a ticket below the newest failure brings its rows
        // but keeps that failure's health.
        let preserve_health = match (ticket, whole.is_some()) {
            (Some(number), true) => number < data.failed_seq,
            _ => false,
        };
        let check_minutes = load_check_minutes(&_state._state, &_binding.project_id)?;
        // A complete query describes the current plan. Turn events can
        // describe just one limit, even if all its fields were supplied.
        if !turn_sample
            && whole.is_none()
            && _read.reason.is_none()
            && _read.completeness == rec::ReadingCompleteness::Complete
            && _read.missing.is_empty()
            && !_read.windows.is_empty()
            && _read.windows.iter().all(|w| {
                w.basis == rec::MeasurementBasis::Measured
                    && w.reset_at_utc.is_some_and(|reset| reset > _observed_at)
                    && w.remaining_percent.is_some()
                    && w.used_percent.is_some()
            })
        {
            let current = |r: &rec::QuotaReading| {
                _read.windows.iter().any(|w| same_quota(&r.quota, &w.quota))
            };
            data.last_good.retain(current);
            data.readings.retain(current);
            data.history
                .retain(|_, samples| samples.iter().all(current));
        }
        let snapshot = apply_read(
            &mut data,
            _binding,
            _read,
            _observed_at,
            check_minutes,
            cause,
            whole,
            preserve_health,
        )?;
        if turn_sample && !_read.windows.is_empty() {
            data.last_turn_ms = data.last_observed_ms;
        }
        if let (Some(number), Some(_)) = (ticket, whole) {
            data.answered_seq = number;
            // Age belongs to the accepted answer even if a newer failure
            // kept its health. Tickets alone decide which answer wins.
            data.whole_asked_ms = data.last_observed_ms;
        }
        if whole.is_none()
            && !turn_sample
            && let Some(number) = ticket
        {
            data.failed_seq = number.max(data.failed_seq);
        }
        match commit_binding(&_state._state, &key, version, &data)? {
            CommitOutcome::Done => {
                if !preserve_health && _read.reason.is_none() {
                    crate::runtime_holds::reconcile_measured(
                        _state._state.store(),
                        &snapshot,
                        _observed_at,
                        !turn_sample,
                    )?;
                }
                return Ok((snapshot, true));
            }
            CommitOutcome::Conflict if attempt < COMMIT_ATTEMPTS => continue,
            CommitOutcome::Conflict => {
                return Err(port_error(
                    ErrorCode::Conflict,
                    "usage read state write conflicts with a concurrent save",
                ));
            }
        }
    }
}

pub fn starts_new_episode(
    _previous: Option<&wefton_contracts::usage_records::QuotaReading>,
    _current: &wefton_usage_rules::read_parse::NormalizedWindow,
    _reset_credit: bool,
) -> bool {
    if _reset_credit {
        return true;
    }
    let Some(previous) = _previous else {
        return true;
    };
    if previous.quota.opaque_source_id != _current.quota.opaque_source_id {
        return true;
    }
    if previous.quota.window != _current.quota.window {
        return true;
    }
    if previous.reset_at_utc != _current.reset_at_utc {
        return true;
    }
    matches!(
        (previous.used_percent, _current.used_percent),
        (Some(before), Some(now)) if now < before
    )
}

#[allow(missing_docs)]
pub fn reading_validity(
    _reading: &wefton_contracts::usage_records::QuotaReading,
    _health: &wefton_contracts::usage_records::UsageBindingHealth,
    _check_minutes: u64,
    _now: std::time::SystemTime,
) -> wefton_contracts::usage_records::ReadingValidity {
    if _health.latest_attempt.status == rec::ReadAttemptStatus::Failed
        && _health.last_success_at.is_none()
    {
        return rec::ReadingValidity::Invalid;
    }
    let age = match _now.duration_since(_reading.observed_at_utc) {
        Ok(age) => age,
        Err(_) => return rec::ReadingValidity::Unknown,
    };
    if age > Duration::from_secs(GOOD_READING_SECS)
        || age >= Duration::from_secs(freshness_bound_minutes(_check_minutes).saturating_mul(60))
    {
        return rec::ReadingValidity::Stale;
    }
    match _reading.reset_at_utc {
        Some(reset) if reset > _now => {}
        _ => return rec::ReadingValidity::Stale,
    }
    if _reading.basis != Some(rec::MeasurementBasis::Measured) {
        return rec::ReadingValidity::Unknown;
    }
    rec::ReadingValidity::Valid
}

/// How long a reading counts.
pub(crate) const GOOD_READING_SECS: u64 = 3600;

/// The newest good reading of every window of a pool: the one number that
/// admission, pacing and the status go by. A reading is good while it is
/// measured, younger than an hour and its window has not reset, also when a
/// later try to read failed.
pub fn good_readings(
    snapshot: &rec::UsageReadSnapshot,
    now: std::time::SystemTime,
) -> Vec<&rec::QuotaReading> {
    let mut newest: Vec<&rec::QuotaReading> = Vec::new();
    for row in snapshot.readings.iter().chain(&snapshot.last_good_readings) {
        if row.completeness == rec::ReadingCompleteness::Unknown
            || row.used_percent.is_none()
            || row.remaining_percent.is_none()
            || row.observed_at_utc > now
        {
            continue;
        }
        match newest
            .iter_mut()
            .find(|seen| same_quota(&seen.quota, &row.quota))
        {
            Some(seen) if seen.observed_at_utc < row.observed_at_utc => *seen = row,
            Some(_) => {}
            None => newest.push(row),
        }
    }
    newest.retain(|row| {
        reading_validity(row, &snapshot.health, snapshot.effective_check_minutes, now)
            == rec::ReadingValidity::Valid
    });
    newest
}

/// Failed tries since the last one that answered, and when the last try was.
pub(crate) fn failed_streak(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
) -> Result<(u32, Option<std::time::SystemTime>), WeftonError> {
    let record = state
        .project_store(&binding.project_id)?
        .get(BINDINGS_COLLECTION, &binding_key(binding))?;
    let data = decode_binding(record.as_ref())?;
    let failures = data
        .attempts
        .iter()
        .rev()
        .take_while(|attempt| attempt.status == rec::ReadAttemptStatus::Failed)
        .count();
    Ok((
        u32::try_from(failures).unwrap_or(u32::MAX),
        data.attempts.last().map(|attempt| attempt.observed_at_utc),
    ))
}

/// The account's pay-as-you-go setting as last reported (`mode`, `usedCents`),
/// including `"off"` / `"none"` so `usage` can display the account setting.
pub fn pay_as_you_go_setting(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
) -> Result<Option<(String, Option<u64>)>, WeftonError> {
    let record = state
        .project_store(&binding.project_id)?
        .get(BINDINGS_COLLECTION, &binding_key(binding))?;
    let data = decode_binding(record.as_ref())?;
    Ok(data
        .pay_as_you_go
        .map(|mode| (mode, data.pay_as_you_go_used_cents)))
}

/// The pay-as-you-go mode of the last accepted answer, when it is on.
pub(crate) fn paid_beyond_plan(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    binding: &wefton_contracts::usage_records::UsageBinding,
) -> Result<Option<String>, WeftonError> {
    Ok(
        pay_as_you_go_setting(state, binding)?.and_then(|(mode, _)| {
            wefton_usage_rules::answers::pay_as_you_go_is_on(&mode).then_some(mode)
        }),
    )
}

/// A reported charge can block spending even after a failed refresh.
/// Only a counter from this very attempt can authorize extra spending.
pub(crate) fn pay_as_you_go_for_attempt(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
    attempt: &str,
) -> Result<Option<(String, u64, bool)>, WeftonError> {
    let record = state
        .project_store(&binding.project_id)?
        .get(BINDINGS_COLLECTION, &binding_key(binding))?;
    let data = decode_binding(record.as_ref())?;
    let current = data.pay_as_you_go_attempt.as_deref() == Some(attempt)
        && data
            .attempts
            .last()
            .is_some_and(|latest| latest.attempt_id == attempt);
    Ok(data
        .pay_as_you_go
        .zip(data.pay_as_you_go_used_cents)
        .map(|(mode, cents)| (mode, cents, current)))
}

/// An unlimited answer has no window to age out. Count its good hour
/// from the last success, even if the vendor has since stopped answering.
pub fn unlimited_answer(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
    now: std::time::SystemTime,
) -> Result<bool, WeftonError> {
    let record = state
        .project_store(&binding.project_id)?
        .get(BINDINGS_COLLECTION, &binding_key(binding))?;
    let data = decode_binding(record.as_ref())?;
    Ok(data.unlimited
        && data
            .whole_asked_ms
            .and_then(|at| codec::time_to_millis(now).checked_sub(at))
            .is_some_and(|age| (0..GOOD_READING_SECS as i64 * 1_000).contains(&age)))
}

/// The pools of the last accepted answer that could not be read.
pub(crate) fn unreadable_pools(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
) -> Result<Vec<String>, WeftonError> {
    let record = state
        .project_store(&binding.project_id)?
        .get(BINDINGS_COLLECTION, &binding_key(binding))?;
    Ok(decode_binding(record.as_ref())?.unreadable)
}

/// Since when a binding has been unreadable: the oldest attempt of the
/// trailing failed streak, with the latest cause. `None` unless the
/// latest attempt failed. Worked out from the recorded attempts each
/// time, never stored.
pub fn unreadable_since(
    snapshot: &rec::UsageReadSnapshot,
) -> Option<(std::time::SystemTime, Option<String>)> {
    if snapshot.health.latest_attempt.status != rec::ReadAttemptStatus::Failed {
        return None;
    }
    Some((
        unreadable_streak_start(
            &snapshot.attempts,
            snapshot.health.latest_attempt.observed_at_utc,
        ),
        snapshot.health.latest_attempt.reason.clone(),
    ))
}

fn unreadable_streak_start(
    attempts: &[rec::ReadAttempt],
    latest: std::time::SystemTime,
) -> std::time::SystemTime {
    let mut since = latest;
    for attempt in attempts.iter().rev() {
        if attempt.status != rec::ReadAttemptStatus::Failed {
            break;
        }
        since = attempt.observed_at_utc;
    }
    since
}

/// One stored binding's readability, for `usage` and `doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingReadability {
    pub runtime: String,
    pub opaque_source_binding: String,
    pub readable: bool,
    pub since: Option<std::time::SystemTime>,
    pub cause: Option<String>,
    pub observed_at: std::time::SystemTime,
    /// The last accepted whole answer said the account holds no limited
    /// pool at all: shown as "no limit".
    pub unlimited: bool,
}

/// Every stored binding's readability in one project (at most 64 rows).
/// Only what was recorded; never launches a reader. Bindings without a
/// recorded attempt yet stay out.
pub fn binding_readabilities(
    state: &Arc<dyn StatePorts>,
    project_id: &str,
) -> Result<Vec<BindingReadability>, WeftonError> {
    let store = state.project_store(project_id)?;
    let mut rows = store.list(BINDINGS_COLLECTION, &|_| true)?;
    rows.sort_by(|left, right| left.id.cmp(&right.id));
    rows.truncate(64);
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let data = decode_binding(Some(row))?;
        let Some(health) = data.health.as_ref() else {
            continue;
        };
        let readable = health.latest_attempt.status != rec::ReadAttemptStatus::Failed;
        let (since, cause) = if readable {
            (None, None)
        } else {
            (
                Some(unreadable_streak_start(
                    &data.attempts,
                    health.latest_attempt.observed_at_utc,
                )),
                health.latest_attempt.reason.clone(),
            )
        };
        out.push(BindingReadability {
            runtime: data.runtime_or_route_id.clone(),
            opaque_source_binding: data.opaque_source_binding.clone(),
            readable,
            since,
            cause,
            observed_at: data
                .last_observed_ms
                .map(codec::millis_to_time)
                .unwrap_or(health.latest_attempt.observed_at_utc),
            unlimited: data.unlimited,
        });
    }
    Ok(out)
}

/// Saves an accepted answer as the whole of what the account has now, unless
/// a newer ticket is stored already: then nothing is written and the second
/// value is false.
pub(crate) fn record_whole(
    state: &ReadState,
    binding: &rec::UsageBinding,
    read: &parse::NormalizedRead,
    at: std::time::SystemTime,
    whole: &Whole,
    ticket: u64,
) -> Result<(rec::UsageReadSnapshot, bool), WeftonError> {
    store_read(
        state,
        binding,
        read,
        at,
        false,
        None,
        Some(whole),
        Some(ticket),
    )
}

/// What goes with an accepted answer of a source asked between turns. An answer
/// is accepted whole when `answers::read_answer` gives one, and only there.
pub(crate) struct Whole {
    pub unreadable: Vec<wefton_usage_rules::answers::Unread>,
    pub billing: Option<String>,
    pub used_cents: Option<u64>,
    pub unlimited: bool,
}

/// When a turn last reported the use of this source.
pub(crate) fn last_turn_report(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
) -> Result<Option<std::time::SystemTime>, WeftonError> {
    let record = state
        .project_store(&binding.project_id)?
        .get(BINDINGS_COLLECTION, &binding_key(binding))?;
    Ok(decode_binding(record.as_ref())?
        .last_turn_ms
        .and_then(|ms| u64::try_from(ms).ok())
        .map(|ms| UNIX_EPOCH + Duration::from_millis(ms)))
}

/// Finish a measured release interrupted after the project reading landed
/// but before the host hold batch committed. Never use a stale snapshot.
pub fn resume_release(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    let snapshot = snapshot_binding(state, binding)?;
    let complete =
        last_turn_report(state, binding)? != Some(snapshot.health.latest_attempt.observed_at_utc);
    crate::runtime_holds::reconcile_measured(state.store(), &snapshot, now, complete)
}

pub fn history_retention_minutes(_check_minutes: u64) -> u64 {
    let lookback = 60u64.max(_check_minutes.saturating_mul(2));
    1440u64.max(lookback.saturating_add(_check_minutes))
}

pub fn history_sample_cap() -> u64 {
    1024
}

pub fn prune_history(
    _state: &crate::read_state::ReadState,
    _project_id: &str,
    _removed_bindings: &[String],
    _now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let store = _state._state.project_store(_project_id)?;
    let retention = history_retention_minutes(load_check_minutes(&_state._state, _project_id)?);
    let threshold = _now
        .checked_sub(Duration::from_secs(retention.saturating_mul(60)))
        .unwrap_or(UNIX_EPOCH);
    let records = store.list(BINDINGS_COLLECTION, &|record| {
        field_text(record, "project_id").is_some_and(|project| project == _project_id)
    })?;
    for record in records {
        let Some(source) = field_text(&record, "opaque_source_binding") else {
            continue;
        };
        if _removed_bindings.iter().any(|removed| removed == &source) {
            store.delete(BINDINGS_COLLECTION, &record.id, None)?;
            continue;
        }
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let current = store.get(BINDINGS_COLLECTION, &record.id)?;
            let Some(current) = current else {
                break;
            };
            let version = current.version;
            let mut data = decode_binding(Some(&current))?;
            let mut changed = false;
            for samples in data.history.values_mut() {
                let kept = samples.len();
                samples.retain(|sample| sample.observed_at_utc >= threshold);
                changed = changed || samples.len() != kept;
            }
            let kept = data.attempts.len();
            data.attempts
                .retain(|attempt| attempt.observed_at_utc >= threshold);
            changed = changed || data.attempts.len() != kept;
            if !changed {
                break;
            }
            match commit_binding(&_state._state, &record.id, Some(version), &data)? {
                CommitOutcome::Done => break,
                CommitOutcome::Conflict if attempt < COMMIT_ATTEMPTS => continue,
                CommitOutcome::Conflict => {
                    return Err(port_error(
                        ErrorCode::Conflict,
                        "usage read state prune conflicts with a concurrent save",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn has_saved_runtime(
    state: &dyn StatePorts,
    project: &str,
    runtime: &str,
) -> Result<bool, WeftonError> {
    let rows = state
        .project_store(project)?
        .list(BINDINGS_COLLECTION, &|row| {
            field_text(row, "project_id").as_deref() == Some(project)
                && field_text(row, "runtime_or_route_id").as_deref() == Some(runtime)
        })?;
    Ok(!rows.is_empty())
}

pub(crate) fn saved_runtime_readings(
    state: &dyn StatePorts,
    project: &str,
    runtime: &str,
) -> Result<Vec<rec::QuotaReading>, WeftonError> {
    let rows = state
        .project_store(project)?
        .list(BINDINGS_COLLECTION, &|row| {
            field_text(row, "project_id").as_deref() == Some(project)
                && field_text(row, "runtime_or_route_id").as_deref() == Some(runtime)
        })?;
    let mut readings = Vec::new();
    for row in rows {
        readings.extend(decode_binding(Some(&row))?.last_good);
    }
    Ok(readings)
}

fn freshness_bound_minutes(check_minutes: u64) -> u64 {
    60u64.max(check_minutes.saturating_mul(2))
}

enum CommitOutcome {
    Done,
    Conflict,
}

struct BindingData {
    project_id: String,
    runtime_or_route_id: String,
    opaque_source_binding: String,
    history: BTreeMap<String, Vec<rec::QuotaReading>>,
    readings: Vec<rec::QuotaReading>,
    last_good: Vec<rec::QuotaReading>,
    attempts: Vec<rec::ReadAttempt>,
    health: Option<rec::UsageBindingHealth>,
    unknown_blocking: Vec<String>,
    next_sequence: u64,
    /// The ticket of the newest whole question asked of this account.
    asked_seq: u64,
    /// The ticket of the newest whole answer taken in.
    answered_seq: u64,
    /// The ticket of the newest failure taken in.
    failed_seq: u64,
    last_observed_ms: Option<i64>,
    /// When a turn last reported this source's use itself.
    last_turn_ms: Option<i64>,
    /// When the accepted whole answer was requested, for its age only.
    whole_asked_ms: Option<i64>,
    /// How the plan bills work beyond it, where the source says.
    pay_as_you_go: Option<String>,
    /// Cents already billed under pay-as-you-go, where the source says.
    pay_as_you_go_used_cents: Option<u64>,
    /// The read attempt that measured the cents counter.
    pay_as_you_go_attempt: Option<String>,
    /// The pools of the last answer that could not be read: `pool: field`.
    unreadable: Vec<String>,
    /// The last accepted whole answer said the account holds no limited
    /// pool at all: shown as "no limit", never a failure.
    unlimited: bool,
}

impl BindingData {
    fn fresh() -> BindingData {
        BindingData {
            project_id: String::new(),
            runtime_or_route_id: String::new(),
            opaque_source_binding: String::new(),
            history: BTreeMap::new(),
            readings: Vec::new(),
            last_good: Vec::new(),
            attempts: Vec::new(),
            health: None,
            unknown_blocking: Vec::new(),
            next_sequence: 1,
            asked_seq: 0,
            answered_seq: 0,
            failed_seq: 0,
            last_observed_ms: None,
            last_turn_ms: None,
            whole_asked_ms: None,
            pay_as_you_go: None,
            pay_as_you_go_used_cents: None,
            pay_as_you_go_attempt: None,
            unreadable: Vec::new(),
            unlimited: false,
        }
    }
}

fn port_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn binding_key(binding: &rec::UsageBinding) -> String {
    source_key(&binding.project_id, &binding.opaque_source_binding)
}

fn source_key(project: &str, source: &str) -> String {
    format!("v1:{}:{project}:{}:{source}", project.len(), source.len())
}

pub(crate) fn signin_rows(
    state: &dyn StatePorts,
    project: &str,
    runtime: &str,
) -> Result<Vec<rec::QuotaReading>, WeftonError> {
    let key = source_key(project, &rec::signin_source_binding(runtime));
    let row = state
        .project_store(project)?
        .get(BINDINGS_COLLECTION, &key)?;
    Ok(decode_binding(row.as_ref())?.last_good)
}

fn history_key(quota: &rec::QuotaIdentity) -> String {
    let scope = quota.model_scope.as_deref().unwrap_or("");
    format!(
        "v1:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        quota.project_id.len(),
        quota.project_id,
        quota.runtime_or_route_id.len(),
        quota.runtime_or_route_id,
        quota.opaque_source_id.len(),
        quota.opaque_source_id,
        quota.pool.len(),
        quota.pool,
        quota.window.len(),
        quota.window,
        scope
    )
}

fn same_quota(left: &rec::QuotaIdentity, right: &rec::QuotaIdentity) -> bool {
    left.project_id == right.project_id
        && left.runtime_or_route_id == right.runtime_or_route_id
        && left.opaque_source_id == right.opaque_source_id
        && left.pool == right.pool
        && left.window == right.window
        && left.model_scope == right.model_scope
}

fn reason_code(reason: &parse::ReadFailureReason) -> &'static str {
    match reason {
        parse::ReadFailureReason::ReadFailure => "read_failure",
        parse::ReadFailureReason::ParseFailure => "parse_failure",
        parse::ReadFailureReason::Timeout => "timeout",
        parse::ReadFailureReason::CredentialAccess => "credential_access",
        parse::ReadFailureReason::Unsupported => "unsupported",
        parse::ReadFailureReason::Unverified => "unverified",
        parse::ReadFailureReason::NoData => "no_data",
    }
}

fn load_check_minutes(state: &Arc<dyn StatePorts>, project_id: &str) -> Result<u64, WeftonError> {
    let record = state
        .project_store(project_id)?
        .get(PROJECTS_COLLECTION, project_id)?;
    let Some(record) = record else {
        return Ok(30);
    };
    match record.fields.get("check_minutes") {
        Some(JsonValue::Number(JsonNumber::Unsigned(minutes))) => Ok(*minutes),
        _ => Ok(30),
    }
}
