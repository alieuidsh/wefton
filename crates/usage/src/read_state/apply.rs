use super::Whole;
use super::codec::{encode_binding, millis_to_time, time_to_millis};
use super::*;
use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_contracts::usage_outcome_records as outcome;
use wefton_foundation::core_ids as ids;
use wefton_state_ports::store::{InsertRecord, StoredRecord};

pub(super) fn commit_binding(
    state: &Arc<dyn StatePorts>,
    key: &str,
    version: Option<u64>,
    data: &BindingData,
) -> Result<CommitOutcome, WeftonError> {
    let fields = encode_binding(data);
    let store = state.project_store(&data.project_id)?;
    if version.is_none() {
        match store.insert(
            BINDINGS_COLLECTION,
            &InsertRecord {
                id: key.to_string(),
                fields,
            },
        ) {
            Ok(_) => Ok(CommitOutcome::Done),
            Err(error) if error.code == ErrorCode::Conflict => Ok(CommitOutcome::Conflict),
            Err(error) => Err(error),
        }
    } else {
        match store.update(
            BINDINGS_COLLECTION,
            key,
            version,
            &mut |record: &mut StoredRecord| {
                record.fields = fields.clone();
                Ok(Some(record.clone()))
            },
        ) {
            Ok(_) => Ok(CommitOutcome::Done),
            Err(error) if error.code == ErrorCode::Conflict => Ok(CommitOutcome::Conflict),
            Err(error) => Err(error),
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The ticket and its health flag travel with the six read arguments; a struct would hide them."
)]
pub(super) fn apply_read(
    data: &mut BindingData,
    binding: &rec::UsageBinding,
    read: &parse::NormalizedRead,
    observed_at: SystemTime,
    check_minutes: u64,
    cause: Option<&str>,
    whole: Option<&Whole>,
    preserve_health: bool,
) -> Result<rec::UsageReadSnapshot, WeftonError> {
    // An accepted answer may have no window that counts.
    let failed = read.reason.is_some() || (read.windows.is_empty() && whole.is_none());
    let reason = match (&read.reason, cause) {
        (Some(parse::ReadFailureReason::ReadFailure), Some(cause)) => {
            Some(format!("read_failure:{cause}"))
        }
        (Some(reason), _) => Some(reason_code(reason).to_string()),
        (None, _) if read.windows.is_empty() => {
            Some(reason_code(&parse::ReadFailureReason::NoData).to_string())
        }
        (None, _) => None,
    };
    let status = if failed {
        rec::ReadAttemptStatus::Failed
    } else if read.completeness == rec::ReadingCompleteness::Complete {
        rec::ReadAttemptStatus::Success
    } else {
        rec::ReadAttemptStatus::Partial
    };
    let attempt = rec::ReadAttempt {
        attempt_id: id_text("attempt")?,
        observed_at_utc: observed_at,
        status,
        reason,
    };
    // A success older than the newest failure brings its rows but keeps that
    // failure's health: the attempt below says nothing then.
    let mut health = match data.health.take() {
        Some(health) => health,
        None => rec::UsageBindingHealth {
            project_id: binding.project_id.clone(),
            opaque_source_binding: binding.opaque_source_binding.clone(),
            latest_attempt: attempt.clone(),
            last_success_at: None,
            failure_episode_id: None,
        },
    };
    if !preserve_health {
        health.latest_attempt = attempt.clone();
        if !failed {
            health.last_success_at = Some(observed_at);
        }
    } else if !failed && health.last_success_at.is_none_or(|at| at < observed_at) {
        // A success with an older ticket keeps the newer failure's
        // attempt, but the success still happened: without it the fresh
        // rows it brought would read Invalid and could never bind.
        health.last_success_at = Some(observed_at);
    }
    data.health = Some(health.clone());
    if !preserve_health {
        data.attempts.push(attempt);
    }
    if data.attempts.len() > ATTEMPT_CAP {
        let excess = data.attempts.len() - ATTEMPT_CAP;
        data.attempts.drain(..excess);
    }
    data.last_observed_ms = Some(time_to_millis(observed_at));
    data.unknown_blocking = read.missing.clone();
    data.project_id = binding.project_id.clone();
    data.runtime_or_route_id = binding.runtime_or_route_id.clone();
    data.opaque_source_binding = binding.opaque_source_binding.clone();
    if !failed {
        let mut fresh: Vec<rec::QuotaReading> = Vec::new();
        let mut overflow = false;
        for window in &read.windows {
            let key = history_key(&window.quota);
            let previous = data
                .readings
                .iter()
                .find(|reading| same_quota(&reading.quota, &window.quota))
                .or_else(|| {
                    data.last_good
                        .iter()
                        .find(|reading| same_quota(&reading.quota, &window.quota))
                });
            let previous_episode = previous.map(|reading| reading.quota_episode_id.clone());
            let is_new = previous_episode.is_none()
                || crate::read_state::starts_new_episode(previous, window, false);
            let episode = if is_new {
                data.history.remove(&key);
                id_text("episode")?
            } else {
                previous_episode.unwrap_or_default()
            };
            let sequence = next_sequence(data);
            let context = ReadContext {
                binding,
                health: &health,
                completeness: read.completeness.clone(),
                observed_at,
                check_minutes,
            };
            let candidate = new_reading(window, episode, sequence, &context)?;
            data.history
                .entry(history_key(&window.quota))
                .or_default()
                .push(candidate.clone());
            fresh.push(candidate);
        }
        for reading in &fresh {
            if let Some(samples) = data.history.get_mut(&history_key(&reading.quota)) {
                while samples.len() as u64 > crate::read_state::history_sample_cap() {
                    samples.remove(0);
                    overflow = true;
                }
            }
        }
        if overflow {
            let marked: Vec<String> = fresh.iter().map(|item| item.record_id.clone()).collect();
            for reading in fresh.iter_mut() {
                reading.history_incomplete = true;
            }
            for samples in data.history.values_mut() {
                for sample in samples.iter_mut() {
                    if marked.iter().any(|id| id == &sample.record_id) {
                        sample.history_incomplete = true;
                    }
                }
            }
        }
        for reading in fresh {
            if let Some(slot) = data
                .last_good
                .iter_mut()
                .find(|kept| same_quota(&kept.quota, &reading.quota))
            {
                *slot = reading.clone();
            } else {
                data.last_good.push(reading.clone());
            }
        }
        data.readings = data
            .last_good
            .iter()
            .filter(|reading| {
                read.windows
                    .iter()
                    .any(|window| same_quota(&reading.quota, &window.quota))
            })
            .cloned()
            .collect();
        if let Some(whole) = whole {
            take_place(data, read, whole);
            data.pay_as_you_go_attempt = (!preserve_health
                && data.pay_as_you_go_used_cents.is_some())
            .then(|| health.latest_attempt.attempt_id.clone());
        }
    }
    Ok(render_snapshot(
        binding,
        data,
        data.last_observed_ms
            .map(millis_to_time)
            .unwrap_or(UNIX_EPOCH),
        check_minutes,
    ))
}

/// An accepted whole answer is all the account has now: only its rows are
/// kept, so only they can hold a turn. A row of an older answer is never merged
/// in, whatever became of its group (disabled, unreadable, without its ids,
/// not listed). Where part of the answer could not be read, what was last known
/// is written beside it as words, for a person to see and for nothing to act on:
/// only for a pool this answer names as unreadable.
fn take_place(data: &mut BindingData, read: &parse::NormalizedRead, whole: &Whole) {
    let answered = |quota: &rec::QuotaIdentity| {
        read.windows
            .iter()
            .any(|window| same_quota(quota, &window.quota))
    };
    let mut known: BTreeMap<String, String> = BTreeMap::new();
    if !whole.unreadable.is_empty() {
        for row in &data.last_good {
            let pool = &row.quota.pool;
            if read.windows.iter().any(|window| &window.quota.pool == pool) {
                continue;
            }
            if let Some(used) = row.used_percent {
                let text = format!(
                    " (last known: {} used, read at {})",
                    wefton_usage_rules::present::shown_percent(used),
                    wefton_usage_rules::present::quota_utc_timestamp(row.observed_at_utc)
                );
                known.entry(pool.clone()).or_insert(text);
            }
        }
        for said in &data.unreadable {
            if let Some((entry, last)) = said.split_once(" (last known: ") {
                let pool = entry.rsplit_once(": ").map_or(entry, |(pool, _)| pool);
                known
                    .entry(pool.to_string())
                    .or_insert_with(|| format!(" (last known: {last}"));
            }
        }
    }
    data.unreadable = whole
        .unreadable
        .iter()
        .map(|unread| {
            let pool = unread.pool.as_deref().unwrap_or("?");
            let last = known.remove(pool).unwrap_or_default();
            format!("{pool}: {}{last}", unread.field)
        })
        .collect();
    data.last_good.retain(|reading| answered(&reading.quota));
    data.readings.retain(|reading| answered(&reading.quota));
    data.history
        .retain(|_, samples| samples.iter().all(|sample| answered(&sample.quota)));
    data.pay_as_you_go = whole
        .billing
        .as_ref()
        .map(|mode| mode.chars().take(32).collect());
    data.pay_as_you_go_used_cents = whole.used_cents.filter(|_| whole.billing.is_some());
    // An accepted whole answer says what the account has now: unlimited
    // or not, every time, so a later limited answer clears the flag.
    data.unlimited = whole.unlimited;
}

struct ReadContext<'a> {
    binding: &'a rec::UsageBinding,
    health: &'a rec::UsageBindingHealth,
    completeness: rec::ReadingCompleteness,
    observed_at: SystemTime,
    check_minutes: u64,
}

fn new_reading(
    window: &parse::NormalizedWindow,
    episode: String,
    sequence: u64,
    context: &ReadContext,
) -> Result<rec::QuotaReading, WeftonError> {
    let mut candidate = rec::QuotaReading {
        quota: window.quota.clone(),
        record_id: id_text("read")?,
        sequence,
        observed_at_utc: context.observed_at,
        used_percent: window.used_percent,
        remaining_percent: window.remaining_percent,
        reset_at_utc: window.reset_at_utc,
        reset_semantics: window.reset_semantics.clone(),
        quota_episode_id: episode,
        source_evidence: rec::UsageSourceEvidence {
            source_id: context.binding.runtime_or_route_id.clone(),
            source_version: None,
            runtime_version: None,
            probed_at: None,
            evidence_refs: Vec::new(),
        },
        basis: Some(window.basis.clone()),
        completeness: context.completeness.clone(),
        validity: rec::ReadingValidity::Unknown,
        reason: None,
        history_incomplete: false,
    };
    candidate.validity = crate::read_state::reading_validity(
        &candidate,
        context.health,
        context.check_minutes,
        context.observed_at,
    );
    Ok(candidate)
}

fn next_sequence(data: &mut BindingData) -> u64 {
    let sequence = data.next_sequence;
    data.next_sequence = sequence.saturating_add(1);
    sequence
}

fn id_text(prefix: &str) -> Result<String, WeftonError> {
    ids::new_id(prefix).map(|id| ids::opaque_id_text(&id).to_string())
}

pub(super) fn snapshot_binding(
    state: &Arc<dyn StatePorts>,
    binding: &rec::UsageBinding,
) -> Result<rec::UsageReadSnapshot, WeftonError> {
    let check_minutes = load_check_minutes(state, &binding.project_id)?;
    let key = binding_key(binding);
    let current = state
        .project_store(&binding.project_id)?
        .get(BINDINGS_COLLECTION, &key)?;
    let data = decode_binding(current.as_ref())?;
    Ok(render_snapshot(
        binding,
        &data,
        data.last_observed_ms
            .map(millis_to_time)
            .unwrap_or(binding.selected_at),
        check_minutes,
    ))
}

fn render_snapshot(
    binding: &rec::UsageBinding,
    data: &BindingData,
    observed_at: SystemTime,
    check_minutes: u64,
) -> rec::UsageReadSnapshot {
    let health = data.health.clone().unwrap_or(rec::UsageBindingHealth {
        project_id: binding.project_id.clone(),
        opaque_source_binding: binding.opaque_source_binding.clone(),
        latest_attempt: rec::ReadAttempt {
            attempt_id: String::new(),
            observed_at_utc: binding.selected_at,
            status: rec::ReadAttemptStatus::Failed,
            reason: None,
        },
        last_success_at: None,
        failure_episode_id: None,
    });
    let mut history: Vec<rec::QuotaReading> = Vec::new();
    for samples in data.history.values() {
        history.extend(samples.iter().cloned());
    }
    let readings = |rows: &[rec::QuotaReading]| {
        rows.iter()
            .cloned()
            .map(|mut reading| {
                if health.latest_attempt.status == rec::ReadAttemptStatus::Failed {
                    reading.validity = crate::read_state::reading_validity(
                        &reading,
                        &health,
                        check_minutes,
                        observed_at,
                    );
                }
                reading
            })
            .collect()
    };
    rec::UsageReadSnapshot {
        binding: binding.clone(),
        readings: readings(&data.readings),
        last_good_readings: readings(&data.last_good),
        attempts: data.attempts.clone(),
        health,
        history,
        unknown_blocking_windows: data.unknown_blocking.clone(),
        applicability_known: data.unknown_blocking.is_empty(),
        effective_check_minutes: check_minutes,
        observed_at_utc: observed_at,
    }
}

pub(super) fn forecast_quota(
    state: &Arc<dyn StatePorts>,
    quota: &rec::QuotaIdentity,
) -> Result<outcome::UsageForecast, WeftonError> {
    let check_minutes = load_check_minutes(state, &quota.project_id)?;
    let bound = freshness_bound_minutes(check_minutes).saturating_mul(60);
    let records = state
        .project_store(&quota.project_id)?
        .list(BINDINGS_COLLECTION, &|record| {
            field_text(record, "project_id").is_some_and(|project| project == quota.project_id)
        })?;
    let mut owned: Option<StoredRecord> = None;
    for record in records {
        let runtime = field_text(&record, "runtime_or_route_id").unwrap_or_default();
        let source = field_text(&record, "opaque_source_binding").unwrap_or_default();
        if runtime == quota.runtime_or_route_id && source == quota.opaque_source_id {
            owned = Some(record);
            break;
        }
    }
    let not_ready = |episode: &str,
                     snapshot_at: SystemTime,
                     measurement_at: Option<SystemTime>,
                     reason: outcome::NotProjectableReason| {
        outcome::UsageForecast {
            quota: quota.clone(),
            quota_episode_id: episode.to_string(),
            snapshot_at,
            measurement_at,
            selected_sample_ids: Vec::new(),
            rate_points_per_hour: None,
            projected_percent: None,
            exhaustion_at: None,
            status: outcome::ForecastStatus::NotProjectable,
            reason: Some(reason),
        }
    };
    let Some(record) = owned else {
        return Ok(not_ready(
            "",
            UNIX_EPOCH,
            None,
            outcome::NotProjectableReason::InsufficientHistory,
        ));
    };
    let data = decode_binding(Some(&record))?;
    let key = history_key(quota);
    let empty: Vec<rec::QuotaReading> = Vec::new();
    let series = data.history.get(&key).unwrap_or(&empty);
    let snapshot_at = data
        .last_observed_ms
        .map(millis_to_time)
        .unwrap_or(UNIX_EPOCH);
    if series.is_empty() {
        return Ok(not_ready(
            "",
            snapshot_at,
            None,
            outcome::NotProjectableReason::InsufficientHistory,
        ));
    }
    let latest = series
        .last()
        .map(|reading| (reading.quota_episode_id.clone(), reading.observed_at_utc));
    let Some((episode, measured_at)) = latest else {
        return Ok(not_ready(
            "",
            snapshot_at,
            None,
            outcome::NotProjectableReason::InsufficientHistory,
        ));
    };
    if series.iter().any(|reading| reading.history_incomplete) {
        return Ok(not_ready(
            &episode,
            snapshot_at,
            Some(measured_at),
            outcome::NotProjectableReason::TruncatedHistory,
        ));
    }
    let age = snapshot_at
        .duration_since(measured_at)
        .unwrap_or(Duration::MAX);
    if age >= Duration::from_secs(bound) {
        return Ok(not_ready(
            &episode,
            snapshot_at,
            Some(measured_at),
            outcome::NotProjectableReason::StaleLatestRead,
        ));
    }
    if let Some(health) = &data.health
        && health.latest_attempt.status == rec::ReadAttemptStatus::Failed
    {
        return Ok(not_ready(
            &episode,
            snapshot_at,
            Some(measured_at),
            outcome::NotProjectableReason::FailedLatestRead,
        ));
    }
    Err(port_error(
        ErrorCode::Unsupported,
        "usage forecast estimator is not available",
    ))
}
