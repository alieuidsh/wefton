use sha2::{Digest, Sha256};
use wefton_contracts::model_ids::{SeatPool, scope_models};
use wefton_contracts::vendor_fault::{QuotaDeadline, QuotaLimit, quota_limits, window_binds_model};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;
use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldStatus {
    pub quota: Vec<RuntimeHold>,
    pub rate: Vec<RuntimeHold>,
}

pub fn status(
    store: &dyn StorePort,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<HoldStatus, WeftonError> {
    let mut status = HoldStatus {
        quota: Vec::new(),
        rate: Vec::new(),
    };
    for hold in runtime_holds::load_all(store, now, relay)? {
        match hold.kind {
            HoldKind::Quota { .. } => status.quota.push(hold),
            HoldKind::Rate { .. } => status.rate.push(hold),
        }
    }
    Ok(status)
}

pub fn admit(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    admit_for_plan(store, pool, now, false, relay)
}

pub(crate) fn admit_for_plan(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    paid_headroom: bool,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    let mut holds = if pool.account().is_some() {
        wefton_usage::vendor_accounts::account_holds(store, pool, now, relay)?
    } else {
        let mut holds = Vec::new();
        for key in covering_keys(store, pool)? {
            if let Some(hold) = runtime_holds::load(store, &key, now, relay)? {
                holds.push(hold);
            }
        }
        holds
    };
    if paid_headroom && pool.account().is_none() {
        holds.retain(|hold| hold.reason != runtime_holds::MEASURED_PLAN_LIMIT);
    }
    judge_hold(longest(holds))
}

fn covering_keys(store: &dyn StorePort, pool: &SeatPool) -> Result<Vec<HoldKey>, WeftonError> {
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(store),
    );
    let mut names = pool.group_names(&catalog);
    if pool.covers_group(&catalog, "default") && !names.iter().any(|g| g == "default") {
        names.push("default".into());
    }
    let mut keys = Vec::new();
    for name in std::iter::once(pool.hold_pool()).chain(pool.legacy_hold_pool()) {
        for group in &names {
            keys.push(HoldKey::new(&name, group)?);
        }
    }
    Ok(keys)
}

// This is a seat's wait for display and scheduling only. The selected
// row always supplies both the reason and the time.
fn longest(holds: Vec<RuntimeHold>) -> Option<RuntimeHold> {
    holds
        .into_iter()
        .max_by_key(|h| runtime_holds::deadline(h).unwrap_or(u64::MAX))
}

pub(crate) fn covering_hold(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    keep: impl Fn(&RuntimeHold) -> bool,
) -> Result<Option<RuntimeHold>, WeftonError> {
    let mut holds = Vec::new();
    for key in covering_keys(store, pool)? {
        if let Some(hold) = runtime_holds::peek(store, &key, now)?.filter(&keep) {
            holds.push(hold);
        }
    }
    Ok(longest(holds))
}

pub fn judge_hold(hold: Option<RuntimeHold>) -> Result<(), WeftonError> {
    if let Some(hold) = hold {
        let (reason, next) = match hold.kind {
            HoldKind::Quota { reset_at } => ("runtime_quota_held", reset_at),
            HoldKind::Rate {
                next_eligible,
                retry_after,
                ..
            } => (
                "runtime_rate_held",
                Some(next_eligible.max(retry_after.unwrap_or(0))),
            ),
        };
        let mut error = WeftonError {
            code: ErrorCode::Conflict,
            message: "Runtime pool is held / 執行環境資源池已暫停".into(),
            details: [
                ("reason".into(), JsonValue::String(reason.into())),
                ("pool".into(), JsonValue::String(hold.key.pool().into())),
                (
                    "quota_group".into(),
                    JsonValue::String(hold.key.quota_group().into()),
                ),
                (
                    "next_eligible_ms".into(),
                    next.map_or(JsonValue::Null, |n| {
                        JsonValue::Number(JsonNumber::Unsigned(n))
                    }),
                ),
            ]
            .into_iter()
            .collect(),
        };
        if hold.reason == "quota_provisional" {
            error
                .details
                .insert("quota_reset_unreported".into(), JsonValue::Bool(true));
        }
        if hold.reason == runtime_holds::MEASURED_PLAN_LIMIT {
            error
                .details
                .insert("quota_measured".into(), JsonValue::Bool(true));
        }
        return Err(error);
    }
    Ok(())
}

pub(crate) fn reported_model(
    result: &Result<wefton_contracts::turn_contract::TurnResult, WeftonError>,
) -> Option<&str> {
    match result {
        Ok(turn) => turn.usage.as_ref().and_then(|usage| usage.model.as_deref()),
        Err(error) => match error.details.get("reportedModel") {
            Some(JsonValue::String(model)) => Some(model),
            _ => None,
        },
    }
}

pub(crate) fn quota_reset_at(now: u64, reset_at: Option<u64>) -> u64 {
    reset_at
        .unwrap_or_else(|| {
            now.saturating_add(wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS)
        })
        .max(now)
}

pub(crate) fn quota_hold(
    key: HoldKey,
    now: u64,
    reset_at: Option<u64>,
    reason: &str,
) -> RuntimeHold {
    RuntimeHold {
        key,
        set_at: now,
        reason: reason.into(),
        kind: HoldKind::Quota {
            reset_at: Some(quota_reset_at(now, reset_at)),
        },
        notice_sent: false,
    }
}

/// Translate vendor scopes into storage keys before combining any dates.
/// A reading can name several models sharing a single window. A refusal
/// without a named limit keeps the ordinary route or failover seat key.
pub(crate) fn quota_rows(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    limits: &[QuotaDeadline],
    reason: Option<&str>,
) -> Result<Vec<RuntimeHold>, WeftonError> {
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(store),
    );
    let mut rows = Vec::new();
    for limit in limits {
        let reset = limit
            .resets_at
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| u64::try_from(d.as_millis()).ok());
        let reason = reason.unwrap_or(if reset.is_some() {
            "quota"
        } else {
            "quota_provisional"
        });
        let mut add = |seat: &SeatPool, scope| -> Result<(), WeftonError> {
            let key = HoldKey::new(&seat.hold_pool(), &seat.quota_group(&catalog, scope))?;
            rows.push(quota_hold(key, now, reset, reason));
            Ok(())
        };
        if let Some(scope) = limit.model_scope.as_deref() {
            for name in scope_models(Some(scope)) {
                add(&pool.with_report(Some(name)), QuotaLimit::Side)?;
            }
        } else if pool.runtime() == "openai.codex" && !limit.unqualified() {
            add(
                &SeatPool::new(pool.runtime(), pool.account(), None, None),
                QuotaLimit::Account,
            )?;
        } else {
            add(pool, QuotaLimit::Account)?;
        }
    }
    Ok(rows)
}

/// A probe sees the whole sign-in, including limits that were not full
/// on the original turn. A measured limit cannot remove the protection
/// of an actual refusal. Room is handled by the reader on its own key.
pub fn record_probe(
    store: &dyn StorePort,
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
    asked: std::time::SystemTime,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    use wefton_contracts::vendor_fault::QuotaWindowSample;
    let samples: Vec<_> = snapshot
        .readings
        .iter()
        .filter(|r| r.observed_at_utc >= asked)
        .map(QuotaWindowSample::from)
        .collect();
    let limits = quota_limits(&samples, asked, false, |_| true);
    if limits.is_empty() {
        return Ok(());
    }
    let seat = SeatPool::new(&snapshot.binding.runtime_or_route_id, None, None, None);
    let now = asked
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    let rows = quota_rows(
        store,
        &seat,
        now,
        &limits,
        Some(runtime_holds::MEASURED_PLAN_LIMIT),
    )?;
    runtime_holds::set_batch(store, rows, "system:usage", None, None, relay)?;
    Ok(())
}

pub fn peek_admit(
    store: &dyn StorePort,
    key: &HoldKey,
    now: u64,
    ignore_quota: bool,
    skip_day_hold: bool,
) -> Result<(), WeftonError> {
    peek_for_plan(store, key, now, ignore_quota, skip_day_hold, false)
}

pub(crate) fn peek_for_plan(
    store: &dyn StorePort,
    key: &HoldKey,
    now: u64,
    ignore_quota: bool,
    skip_day_hold: bool,
    paid_headroom: bool,
) -> Result<(), WeftonError> {
    let keep = |hold: &RuntimeHold| {
        !(ignore_quota && matches!(hold.kind, HoldKind::Quota { .. }))
            && !(skip_day_hold && wefton_usage::api_route::is_day_hold(hold))
            && (!paid_headroom || hold.reason != runtime_holds::MEASURED_PLAN_LIMIT)
    };
    let mut holds = Vec::new();
    for candidate in [
        Some(key.clone()),
        (key.quota_group() != "default")
            .then(|| HoldKey::new(key.pool(), "default"))
            .transpose()?,
    ]
    .into_iter()
    .flatten()
    {
        if let Some(hold) = runtime_holds::peek(store, &candidate, now)?.filter(keep) {
            holds.push(hold);
        }
    }
    judge_hold(longest(holds))
}

#[allow(clippy::too_many_arguments)]
pub fn record_turn(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: std::time::SystemTime,
    turn_id: &str,
    result: &Result<wefton_contracts::turn_contract::TurnResult, WeftonError>,
    attempt: u32,
    cap_ms: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    use wefton_contracts::turn_contract::TurnStatus;
    use wefton_contracts::vendor_fault::VendorFault;
    use wefton_session_rules::runtime_failure::turn_failure;
    let pool = pool.with_report(reported_model(result));
    if let Ok(value) = result
        && value.ok
        && value.status == TurnStatus::Completed
    {
        runtime_holds::reset_rate_streak(store, &HoldKey::of_seat(store, &pool)?, relay)?;
        return Ok(false);
    }
    let classified = match result {
        Ok(value) => turn_failure(
            &VendorFault::from_turn(value),
            &value.quota_windows,
            pool.model(),
            value.failure_retry_after_ms,
            now,
        ),
        Err(error) => turn_failure(
            &VendorFault::from_error_record(error),
            &[],
            pool.model(),
            None,
            now,
        ),
    };
    let ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Turn context is unavailable".into(),
            details: [(
                "reason".into(),
                JsonValue::String("runtime_hold_clock_invalid".into()),
            )]
            .into_iter()
            .collect(),
        })
        .and_then(|duration| {
            u64::try_from(duration.as_millis()).map_err(|_| WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "Turn context is unavailable".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("runtime_hold_clock_invalid".into()),
                )]
                .into_iter()
                .collect(),
            })
        })?;
    let digest = Sha256::digest(turn_id.as_bytes());
    let sample =
        u64::from_be_bytes(digest[..8].try_into().expect("digest length")) as f64 / u64::MAX as f64;
    let limits = if classified.class
        == wefton_session_rules::runtime_failure::FailureClass::QuotaExhausted
    {
        let windows = result
            .as_ref()
            .map_or(&[][..], |turn| turn.quota_windows.as_slice());
        quota_limits(windows, now, true, |w| window_binds_model(w, pool.model()))
    } else {
        Vec::new()
    };
    failure_from_turn(
        store,
        &pool,
        ms,
        &classified,
        attempt.max(1),
        cap_ms,
        sample,
        Some(turn_id),
        &limits,
        relay,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn failure(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    failure: &wefton_session_rules::runtime_failure::TurnFailure,
    attempt: u32,
    cap_ms: u64,
    random: f64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    failure_from_turn(
        store,
        pool,
        now,
        failure,
        attempt,
        cap_ms,
        random,
        None,
        &[],
        relay,
    )
}

#[allow(clippy::too_many_arguments)]
fn failure_from_turn(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    failure: &wefton_session_rules::runtime_failure::TurnFailure,
    attempt: u32,
    cap_ms: u64,
    random: f64,
    turn: Option<&str>,
    limits: &[QuotaDeadline],
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    use wefton_session_rules::runtime_failure::FailureClass;
    let key = HoldKey::of_seat(store, pool)?;
    let (kind, exhausted_without_deadline) = match failure.class {
        FailureClass::QuotaExhausted => {
            let rows = if limits.is_empty() {
                vec![quota_hold(
                    HoldKey::of_quota_seat(store, pool, QuotaLimit::Account)?,
                    now,
                    failure.reset_after_ms.map(|ms| now.saturating_add(ms)),
                    if failure.reset_after_ms.is_some() {
                        "quota"
                    } else {
                        "quota_provisional"
                    },
                )]
            } else {
                quota_rows(store, pool, now, limits, None)?
            };
            runtime_holds::set_batch(store, rows, "system", turn, None, relay)?;
            let Some(hold) = covering_hold(store, pool, now, |h| {
                matches!(h.kind, HoldKind::Quota { .. })
            })?
            else {
                return Ok(false);
            };
            return runtime_holds::claim_notice(store, &hold.key, now, relay);
        }
        FailureClass::RateLimited => {
            relay()?;

            let streak = runtime_holds::next_rate_attempt(store, &key)?.max(attempt);
            let attempt = streak.min(3);
            // A Retry-After comes only from a typed field or header,
            // carried on the failure; words never set one.
            let provider_delay = failure.retry_after_ms;
            let schedule = wefton_session_rules::turn_retry::schedule_rate_retry(
                u64::from(attempt),
                3,
                2000,
                cap_ms,
                provider_delay,
                random,
            );
            // A retryable hold must still exist at the millisecond it was
            // set, even if full jitter rounds the delay down to zero.
            let mut delay_ms = schedule.delay_ms.max(u64::from(schedule.retry));
            if streak > 3 && provider_delay.is_none() {
                let pool = wefton_session_rules::turn_retry::schedule_rate_retry(
                    u64::from(streak),
                    u64::from(streak) + 1,
                    2000,
                    cap_ms,
                    None,
                    random,
                );
                let ceiling = wefton_session_rules::turn_retry::schedule_rate_retry(
                    u64::from(streak),
                    u64::from(streak) + 1,
                    2000,
                    cap_ms,
                    None,
                    1.0,
                );
                delay_ms = pool.delay_ms;
                if delay_ms == 0 {
                    delay_ms = ceiling.delay_ms;
                }
            }
            let exhausted_without_deadline =
                !schedule.retry && provider_delay.is_none() && streak <= 3;
            let delay_ms = if exhausted_without_deadline {
                delay_ms
            } else {
                minimum_unknown_rate_delay(delay_ms, provider_delay)
            };
            (
                HoldKind::Rate {
                    attempt: streak,
                    next_eligible: now.saturating_add(delay_ms),
                    retry_after: provider_delay.map(|ms| now.saturating_add(ms)),
                },
                exhausted_without_deadline,
            )
        }
        _ => return Ok(false),
    };
    let hold = RuntimeHold {
        key: key.clone(),
        set_at: now,
        reason: "rate".into(),
        kind,
        notice_sent: false,
    };
    runtime_holds::advance_rate_from_turn(store, hold, turn, relay)?;
    if exhausted_without_deadline {
        let notice = runtime_holds::claim_immediate_notice(store, &key, relay)?;
        runtime_holds::load(store, &key, now, relay)?;
        return Ok(notice);
    }
    runtime_holds::claim_notice(store, &key, now, relay)
}

fn minimum_unknown_rate_delay(delay_ms: u64, provider_delay: Option<u64>) -> u64 {
    if provider_delay.is_none() {
        delay_ms.max(250)
    } else {
        delay_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wefton_state_ports::store::{AuditedChange, InsertRecord, StoredRecord};

    #[derive(Default)]
    struct ReadOnlyHoldStore {
        row: Mutex<Option<StoredRecord>>,
    }

    impl StorePort for ReadOnlyHoldStore {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            let guard = self.row.lock().unwrap();
            Ok(guard
                .as_ref()
                .filter(|r| collection == "runtime-holds" && r.id == id)
                .cloned())
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            let guard = self.row.lock().unwrap();
            Ok(guard
                .iter()
                .filter(|r| collection == "runtime-holds" && predicate(r))
                .cloned()
                .collect())
        }
        fn insert(
            &self,
            _: &str,
            _: &InsertRecord,
        ) -> Result<wefton_state_ports::store::DurableCommit<StoredRecord>, WeftonError> {
            panic!("peek_admit must never insert");
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<wefton_state_ports::store::DurableCommit<StoredRecord>, WeftonError> {
            panic!("peek_admit must never update");
        }
        fn update_many(
            &self,
            _: &str,
            _: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<wefton_state_ports::store::DurableCommit<Vec<StoredRecord>>, WeftonError>
        {
            panic!("peek_admit must never update_many");
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
            panic!("peek_admit must never delete");
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            panic!("peek_admit must never prune");
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
            panic!("peek_admit must never archive_and_prune");
        }
        fn commit_batch(
            &self,
            _: &[AuditedChange],
        ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
            panic!("peek_admit must never commit");
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
            panic!("peek_admit must never commit audited changes");
        }
        fn commit_audited_at_head(
            &self,
            _: &[AuditedChange],
            _: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
            panic!("peek_admit must never commit audited changes");
        }
        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            panic!("peek_admit must never acquire file locks");
        }
    }

    #[test]
    fn unknown_rate_deadline_has_a_quarter_second_floor() {
        assert_eq!(minimum_unknown_rate_delay(0, None), 250);
        assert_eq!(minimum_unknown_rate_delay(251, None), 251);
        assert_eq!(minimum_unknown_rate_delay(0, Some(0)), 0);
    }

    #[test]
    fn peek_admit_matches_admit_without_writing_or_relaying() {
        let store = ReadOnlyHoldStore::default();
        let key = HoldKey::for_model("openai.codex", Some("gpt-5.6-mini")).unwrap();
        let mut id = String::from("pool-");
        let raw = format!("{}:{}\0{}", key.pool().len(), key.pool(), key.quota_group());
        for byte in raw.bytes() {
            id.push_str(&format!("{byte:02x}"));
        }
        *store.row.lock().unwrap() = Some(StoredRecord {
            id,
            version: 1,
            fields: [
                ("pool".into(), JsonValue::String("openai.codex".into())),
                (
                    "quota_group".into(),
                    JsonValue::String("gpt-5.6-mini".into()),
                ),
                ("active".into(), JsonValue::Bool(true)),
                ("class".into(), JsonValue::String("quota".into())),
                (
                    "set_at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(100)),
                ),
                ("reason".into(), JsonValue::String("quota".into())),
                ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                (
                    "next".into(),
                    JsonValue::Number(JsonNumber::Unsigned(9_000)),
                ),
                ("retry_after".into(), JsonValue::Null),
                ("notice_sent".into(), JsonValue::Bool(false)),
            ]
            .into_iter()
            .collect(),
        });

        let peek_err = peek_admit(&store, &key, 1_000, false, false).unwrap_err();
        let mut relays = 0usize;
        let seat = SeatPool::new("openai.codex", None, Some("gpt-5.6-mini"), None);
        let admit_err = admit(&store, &seat, 1_000, &mut || {
            relays += 1;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(relays, 2); // The model and its shared account.
        assert_eq!(peek_err, admit_err);
        assert!(peek_for_plan(&store, &key, 1_000, false, false, true).is_err());
        store.row.lock().unwrap().as_mut().unwrap().fields.insert(
            "reason".into(),
            JsonValue::String(runtime_holds::MEASURED_PLAN_LIMIT.into()),
        );
        assert!(peek_admit(&store, &key, 1_000, false, false).is_err());
        assert!(peek_for_plan(&store, &key, 1_000, false, false, true).is_ok());
        assert!(peek_admit(&store, &key, 1_000, true, false).is_ok());
        // Expired hold returns Ok without calling expire/commit on ReadOnlyHoldStore.
        assert!(peek_admit(&store, &key, 10_000, false, false).is_ok());
    }
}
