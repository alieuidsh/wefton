#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolRuntimeRule {
    pub runtime: String,
    pub usage_total: Option<crate::usage_normalize::CounterSchema>,
    pub models: Vec<String>,
    pub unknown_models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstimatedPool {
    pub pool: String,
    pub windows: Vec<String>,
    pub runtimes: Vec<crate::estimate::PoolRuntimeRule>,
}

pub fn estimated_pools() -> Vec<crate::estimate::EstimatedPool> {
    Vec::new()
}

pub fn pools_for_turn(
    pools: &[crate::estimate::EstimatedPool],
    runtime: &str,
    model: Option<&str>,
) -> Vec<String> {
    let Some(model) = model.filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    let model = model.to_lowercase();
    pools
        .iter()
        .filter(|pool| {
            pool.runtimes.iter().any(|rule| {
                rule.runtime == runtime
                    && rule.models.iter().any(|pattern| {
                        let pattern = pattern.to_lowercase();
                        if let Some(prefix) = pattern.strip_suffix('*') {
                            model.starts_with(prefix)
                        } else {
                            model == pattern
                        }
                    })
            })
        })
        .map(|pool| pool.pool.clone())
        .collect()
}

pub fn validate_calibration(
    pools: &[crate::estimate::EstimatedPool],
    pool: &str,
    window: &str,
    used_percent: f64,
    resets_at: Option<std::time::SystemTime>,
    now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let valid = pools
        .iter()
        .find(|entry| entry.pool == pool)
        .is_some_and(|entry| entry.windows.iter().any(|item| item == window))
        && used_percent.is_finite()
        && (0.0..=100.0).contains(&used_percent)
        && resets_at.is_none_or(|reset| reset > now);
    if valid {
        Ok(())
    } else {
        Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Invalid calibration / 校準資料無效".to_string(),
            details: Default::default(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolTurn {
    pub id: Option<String>,
    pub hash: Option<String>,
    pub ts: std::time::SystemTime,
    pub usage_pools: Vec<String>,
    pub usage_pools_unknown: Vec<String>,
    pub total_count: Option<u64>,
    pub usage_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceReading {
    pub path: String,
    pub local: bool,
    pub events: Vec<crate::estimate::PoolTurn>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerSnapshot {
    pub total: u64,
    pub unknown: u64,
    pub by_model: std::collections::BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLedger {
    pub path: String,
    pub total: u64,
    pub unknown: u64,
    pub by_model: std::collections::BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolSnapshot {
    pub total: u64,
    pub unknown: u64,
    pub by_model: std::collections::BTreeMap<String, u64>,
    pub source_set: Vec<String>,
    pub sources_complete: bool,
    pub per_source: Vec<crate::estimate::SourceLedger>,
}

pub fn ledger_snapshot(
    turns: &[crate::estimate::PoolTurn],
    pool: &str,
) -> crate::estimate::LedgerSnapshot {
    let mut result = LedgerSnapshot {
        total: 0,
        unknown: 0,
        by_model: Default::default(),
    };
    for turn in turns {
        if turn.usage_pools_unknown.iter().any(|p| p == pool) {
            result.unknown += 1;
            continue;
        }
        if !turn.usage_pools.iter().any(|p| p == pool) {
            continue;
        }
        match turn.total_count.filter(|n| *n <= 9_007_199_254_740_991) {
            Some(count) => {
                result.total += count;
                *result
                    .by_model
                    .entry(
                        turn.usage_model
                            .clone()
                            .unwrap_or_else(|| "unknown".to_string()),
                    )
                    .or_insert(0) += count;
            }
            None => result.unknown += 1,
        }
    }
    result
}

pub fn pool_snapshot(
    pool: &str,
    sources: &[crate::estimate::SourceReading],
) -> crate::estimate::PoolSnapshot {
    let sources = unique_sources(pool, sources);
    let mut source_set: Vec<_> = sources
        .iter()
        .filter(|s| !s.local)
        .map(|s| s.path.clone())
        .collect();
    source_set.sort();
    let mut turns = Vec::new();
    let mut per_source = Vec::new();
    for source in &sources {
        turns.extend(source.events.iter().cloned());
        let ledger = ledger_snapshot(&source.events, pool);
        per_source.push(SourceLedger {
            path: source.path.clone(),
            total: ledger.total,
            unknown: ledger.unknown,
            by_model: ledger.by_model,
        });
    }
    let ledger = ledger_snapshot(&turns, pool);
    PoolSnapshot {
        total: ledger.total,
        unknown: ledger.unknown,
        by_model: ledger.by_model,
        source_set,
        sources_complete: sources.iter().all(|s| s.warning.is_none()),
        per_source,
    }
}

fn unique_sources(pool: &str, sources: &[SourceReading]) -> Vec<SourceReading> {
    use std::collections::HashSet;
    let mut paths = HashSet::new();
    let mut hashes = HashSet::new();
    let mut ids = HashSet::new();
    let mut result = Vec::new();
    for source in sources
        .iter()
        .filter(|s| s.local)
        .chain(sources.iter().filter(|s| !s.local))
    {
        if !paths.insert(source.path.clone()) {
            continue;
        }
        let mut accepted = source.clone();
        accepted.events.clear();
        if source.warning.is_none() {
            for turn in &source.events {
                if !source.local
                    && !turn
                        .usage_pools
                        .iter()
                        .chain(&turn.usage_pools_unknown)
                        .any(|p| p == pool)
                {
                    continue;
                }
                let hash = turn.hash.as_ref().filter(|s| !s.is_empty());
                let id = turn.id.as_ref().filter(|s| !s.is_empty());
                if hash.is_some_and(|s| hashes.contains(s)) || id.is_some_and(|s| ids.contains(s)) {
                    continue;
                }
                if let Some(hash) = hash {
                    hashes.insert(hash.clone());
                }
                if let Some(id) = id {
                    ids.insert(id.clone());
                }
                accepted.events.push(turn.clone());
            }
        }
        result.push(accepted);
    }
    result
}

#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationRecord {
    pub pool: String,
    pub window: String,
    pub used_percent: f64,
    pub resets_at: Option<std::time::SystemTime>,
    pub snapshot: crate::estimate::PoolSnapshot,
    pub automatic: bool,
    pub membership_uncertain: bool,
    pub ts: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceWarning {
    pub path: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEstimate {
    pub path: String,
    pub local: bool,
    pub warning: Option<String>,
    pub tokens_since_calibration: Option<u64>,
    pub unknown_turns_since_calibration: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EstimatedRow {
    pub pool: String,
    pub window: String,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub resets_at: Option<std::time::SystemTime>,
    pub measured_at: std::time::SystemTime,
    pub points: u64,
    pub age_ms: u64,
    pub tokens_per_percent: Option<f64>,
    pub tokens_per_percent_by_model: std::collections::BTreeMap<String, f64>,
    pub unknown_turns_since_calibration: Option<u64>,
    pub reset_passed: bool,
    pub source_count: u64,
    pub sources: Vec<crate::estimate::SourceEstimate>,
    pub source_warnings: Vec<crate::estimate::SourceWarning>,
    pub source_incomplete: bool,
    pub estimated: bool,
    pub source: String,
}

pub fn estimate_pools(
    pools: &[crate::estimate::EstimatedPool],
    calibrations: &[crate::estimate::CalibrationRecord],
    sources: &[crate::estimate::SourceReading],
    now: std::time::SystemTime,
) -> Vec<crate::estimate::EstimatedRow> {
    use std::collections::BTreeMap;
    use std::time::Duration;
    let mut rows = Vec::new();
    for pool in pools {
        let mut before_now = unique_sources(&pool.pool, sources);
        for source in &mut before_now {
            source.events.retain(|turn| turn.ts <= now);
        }
        let current = pool_snapshot(&pool.pool, &before_now);
        for window in &pool.windows {
            let points: Vec<_> = calibrations
                .iter()
                .filter(|c| c.pool == pool.pool && c.window == *window && c.ts <= now)
                .collect();
            let Some(latest) = points.last().copied() else {
                continue;
            };
            let mut rates = Vec::new();
            let mut model_rates: BTreeMap<String, Vec<f64>> = BTreeMap::new();
            for pair in points[points.len().saturating_sub(10)..].windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if a.resets_at != b.resets_at
                    || b.used_percent <= a.used_percent
                    || a.snapshot.unknown != b.snapshot.unknown
                    || !a.snapshot.sources_complete
                    || !b.snapshot.sources_complete
                    || a.snapshot.source_set != b.snapshot.source_set
                    || b.snapshot.source_set != latest.snapshot.source_set
                    || b.snapshot.total <= a.snapshot.total
                {
                    continue;
                }
                let rate = (b.snapshot.total - a.snapshot.total) as f64
                    / (b.used_percent - a.used_percent);
                rates.push(rate);
                let changed: Vec<_> = b
                    .snapshot
                    .by_model
                    .iter()
                    .filter(|(name, count)| **count > *a.snapshot.by_model.get(*name).unwrap_or(&0))
                    .collect();
                if let [(name, _)] = changed.as_slice() {
                    model_rates.entry((*name).clone()).or_default().push(rate);
                }
            }
            let average = |values: &[f64]| values.iter().sum::<f64>() / values.len() as f64;
            let mut fit = (!rates.is_empty()).then(|| average(&rates));
            let mut fitted_models: BTreeMap<String, f64> = model_rates
                .into_iter()
                .map(|(name, values)| (name, average(&values)))
                .collect();
            let reset_passed = latest.resets_at.is_some_and(|reset| reset <= now);
            let mut reset = latest.resets_at;
            let mut current_values = current.clone();
            let mut baseline = latest.snapshot.clone();
            let mut starting = latest.used_percent;
            if reset_passed && window == "weekly" {
                let old_reset = latest.resets_at.expect("reset checked above");
                let elapsed = now.duration_since(old_reset).unwrap_or_default().as_secs();
                let start = old_reset + Duration::from_secs(elapsed / 604_800 * 604_800);
                reset = start.checked_add(Duration::from_secs(604_800));
                let mut since_start = before_now.clone();
                for source in &mut since_start {
                    source.events.retain(|turn| turn.ts >= start);
                }
                current_values = pool_snapshot(&pool.pool, &since_start);
                baseline.total = 0;
                baseline.unknown = 0;
                baseline.by_model.clear();
                starting = 0.0;
            }
            let delta = i128::from(current_values.total) - i128::from(baseline.total);
            let unknown = i128::from(current_values.unknown) - i128::from(baseline.unknown);
            let model_deltas: Vec<_> = current_values
                .by_model
                .iter()
                .filter_map(|(name, count)| {
                    let old = baseline.by_model.get(name).copied().unwrap_or(0);
                    (*count > old).then_some((name, *count - old))
                })
                .collect();
            let weighted = (!model_deltas.is_empty()
                && model_deltas
                    .iter()
                    .all(|(name, _)| fitted_models.contains_key(*name)))
            .then(|| {
                model_deltas
                    .iter()
                    .map(|(name, count)| *count as f64 / fitted_models[*name])
                    .sum::<f64>()
            });
            let used = if delta == 0 && unknown == 0 {
                Some(starting)
            } else if delta >= 0 && unknown == 0 {
                fit.map(|rate| (starting + weighted.unwrap_or(delta as f64 / rate)).min(100.0))
            } else {
                None
            };
            let round = |value: f64| (value * 100.0 + 0.5).floor() / 100.0;
            let mut used_percent = used.map(round);
            let mut remaining_percent = used.map(|value| round(100.0 - value));
            let mut unknown_since = u64::try_from(unknown).ok();
            if reset_passed && window != "weekly" {
                used_percent = None;
                remaining_percent = None;
                reset = None;
                fit = None;
                fitted_models.clear();
                unknown_since = None;
            }
            let mut source_warnings: Vec<_> = before_now
                .iter()
                .filter_map(|source| {
                    source.warning.as_ref().map(|reason| SourceWarning {
                        path: Some(source.path.clone()),
                        reason: reason.clone(),
                    })
                })
                .collect();
            let changed = current.source_set != latest.snapshot.source_set;
            let source_incomplete =
                !current.sources_complete || !latest.snapshot.sources_complete || changed;
            if source_incomplete {
                used_percent = None;
                remaining_percent = None;
                if changed {
                    source_warnings.push(SourceWarning {
                        path: None,
                        reason: "sources_changed_recalibrate".into(),
                    });
                } else if !latest.snapshot.sources_complete {
                    source_warnings.push(SourceWarning {
                        path: None,
                        reason: "incomplete_calibration_recalibrate".into(),
                    });
                }
            }
            let mut fallback_sources = before_now.clone();
            for source in &mut fallback_sources {
                source.events.retain(|turn| turn.ts > latest.ts);
            }
            let fallback = pool_snapshot(&pool.pool, &fallback_sources);
            let source_details = current
                .per_source
                .iter()
                .map(|source| {
                    let input = before_now
                        .iter()
                        .find(|input| input.path == source.path)
                        .expect("source was supplied");
                    let previous = latest
                        .snapshot
                        .per_source
                        .iter()
                        .find(|old| old.path == source.path);
                    let after = fallback
                        .per_source
                        .iter()
                        .find(|after| after.path == source.path);
                    let totals = if let Some(old) = previous {
                        (
                            source.total.saturating_sub(old.total),
                            source.unknown.saturating_sub(old.unknown),
                        )
                    } else {
                        after
                            .map(|row| (row.total, row.unknown))
                            .unwrap_or_default()
                    };
                    SourceEstimate {
                        path: source.path.clone(),
                        local: input.local,
                        warning: input.warning.clone(),
                        tokens_since_calibration: input.warning.is_none().then_some(totals.0),
                        unknown_turns_since_calibration: input
                            .warning
                            .is_none()
                            .then_some(totals.1),
                    }
                })
                .collect();
            rows.push(EstimatedRow {
                pool: pool.pool.clone(),
                window: window.clone(),
                used_percent,
                remaining_percent,
                resets_at: reset,
                measured_at: latest.ts,
                points: points.len() as u64,
                age_ms: now
                    .duration_since(latest.ts)
                    .unwrap_or_default()
                    .as_millis()
                    .min(u64::MAX as u128) as u64,
                tokens_per_percent: fit,
                tokens_per_percent_by_model: fitted_models,
                unknown_turns_since_calibration: unknown_since,
                reset_passed,
                source_count: current.per_source.len() as u64,
                sources: source_details,
                source_warnings,
                source_incomplete,
                estimated: true,
                source: "estimated".into(),
            });
        }
    }
    rows
}
