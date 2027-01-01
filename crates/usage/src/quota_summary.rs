use std::collections::BTreeMap;
use std::sync::Arc;
#[cfg(test)]
use std::time::UNIX_EPOCH;
use wefton_contracts::usage_records::{
    QuotaGroup, QuotaReading, ReadingCompleteness, ReadingValidity, UsageBinding,
};
use wefton_feature_ports::usage_reading::UsageRead;
use wefton_state_ports::store::StatePorts;

fn latest_windows<'a>(readings: &'a [QuotaReading], runtime: &str) -> Vec<&'a QuotaReading> {
    let mut latest = BTreeMap::new();
    for reading in readings
        .iter()
        .filter(|row| row.quota.runtime_or_route_id == runtime)
    {
        let key = (reading.quota.group(), reading.quota.window.as_str());
        let entry = latest.entry(key).or_insert(reading);
        if (
            reading.observed_at_utc,
            reading.sequence,
            &reading.record_id,
        ) > (entry.observed_at_utc, entry.sequence, &entry.record_id)
        {
            *entry = reading;
        }
    }
    let mut windows: Vec<_> = latest.into_values().collect();
    windows.sort_by(|a, b| {
        used_percent(b)
            .unwrap_or(f64::NEG_INFINITY)
            .total_cmp(&used_percent(a).unwrap_or(f64::NEG_INFINITY))
    });
    windows
}

/// A reading whose completeness or validity is unknown, or with no used
/// percent, is reported as unknown -- never as an available percent.
fn used_percent(reading: &QuotaReading) -> Option<f64> {
    if reading.completeness == ReadingCompleteness::Unknown
        || reading.validity == ReadingValidity::Unknown
    {
        return None;
    }
    reading.used_percent.filter(|n| n.is_finite())
}

fn reset_label(reading: &QuotaReading) -> String {
    reading.reset_at_utc.map_or_else(
        || "unknown".into(),
        wefton_usage_rules::present::quota_utc_timestamp,
    )
}

pub fn render_quota(runtimes: &[String], readings: &[QuotaReading]) -> String {
    render_with_pace(runtimes, readings, |_| None)
}

fn render_with_pace<'a>(
    runtimes: &[String],
    readings: &[QuotaReading],
    pace: impl Fn(&str) -> Option<&'a str>,
) -> String {
    let mut lines = Vec::new();
    for runtime in runtimes {
        let windows = latest_windows(readings, runtime);
        if windows.is_empty() {
            lines.push(format!("{runtime} unknown"));
            continue;
        }
        let groups: std::collections::BTreeSet<QuotaGroup> =
            windows.iter().map(|row| row.quota.group()).collect();
        let paced = pace(runtime).map_or_else(String::new, |value| format!(" pace {value}"));
        for reading in &windows {
            let group = reading.quota.group();
            let mut label = runtime.clone();
            if groups.len() > 1 || group.model_scope.is_some() {
                label.push_str(&format!(" group={}", group.label()));
            }
            let used = used_percent(reading);
            if windows.len() > groups.len() || runtime == "openai.codex" {
                label.push(' ');
                label.push_str(&reading.quota.window);
            }
            let used = used.map_or_else(|| "unknown".into(), |pct| format!("{pct}%"));
            lines.push(format!(
                "{label} used {used} reset {}{paced}",
                reset_label(reading)
            ));
        }
    }
    lines.join("\n")
}

fn collect_runtimes_and_readings(
    state: &Arc<dyn StatePorts>,
    bindings: &[UsageBinding],
) -> (Vec<String>, Vec<QuotaReading>) {
    let reads = crate::read_state::read_state(state.clone());
    let mut runtimes: Vec<String> = bindings
        .iter()
        .map(|b| b.runtime_or_route_id.clone())
        .collect();
    runtimes.sort();
    runtimes.dedup();
    // An unbound seat asks for every source of its runtime in this project.
    // Repeat a failed read, but include a successful scan only once.
    let mut discovered = std::collections::BTreeSet::new();
    let readings: Vec<_> = bindings
        .iter()
        .flat_map(|b| {
            if b.opaque_source_binding.is_empty() {
                let key = (&b.project_id, &b.runtime_or_route_id);
                if !discovered.insert(key) {
                    return Vec::new();
                }
                crate::read_state::saved_runtime_readings(state.as_ref(), key.0, key.1)
                    .unwrap_or_else(|_| {
                        discovered.remove(&key);
                        Vec::new()
                    })
            } else {
                reads
                    .snapshot(b)
                    .map(|s| s.last_good_readings)
                    .unwrap_or_default()
            }
        })
        .collect();
    (runtimes, readings)
}

pub struct RoutingWindow {
    pub reading: QuotaReading,
    pub hold: Option<wefton_usage_rules::default_pools::WindowHold>,
}

/// Evaluate the same saved window evidence as admission, without refreshing
/// usage or recording a hold.
pub fn routing_windows(
    state: Arc<dyn StatePorts>,
    bindings: &[UsageBinding],
    settings: &wefton_usage_rules::pacing_settings::UsageSettings,
    now: std::time::SystemTime,
) -> Result<Vec<RoutingWindow>, wefton_foundation::core_error::WeftonError> {
    use std::collections::BTreeSet;
    use wefton_usage_rules::{default_pools, pacing_settings};
    let reads = crate::read_state::read_state(state.clone());
    let mut visited = BTreeSet::new();
    let mut discovered = BTreeSet::new();
    let mut windows = Vec::new();
    for binding in bindings {
        if binding
            .statuses
            .get("plugin")
            .is_some_and(|state| state == "REMOVED")
        {
            continue;
        }
        let runtime = &binding.runtime_or_route_id;
        let project = &binding.project_id;
        let sources = if binding.opaque_source_binding.is_empty() {
            if !discovered.insert((project, runtime)) {
                continue;
            }
            crate::read_state::saved_runtime_readings(state.as_ref(), project, runtime)?
                .into_iter()
                .map(|row| row.quota.opaque_source_id)
                .collect::<BTreeSet<_>>()
        } else {
            BTreeSet::from([binding.opaque_source_binding.clone()])
        };
        for source in sources {
            if !visited.insert((project, runtime, source.clone())) {
                continue;
            }
            let mut query = binding.clone();
            query.opaque_source_binding = source;
            let snapshot = reads.snapshot(&query)?;
            let paid = crate::pacing_compose::extra_plan_allowed(&state, &snapshot, settings, now)?;

            let reserve = f64::from(pacing_settings::reserve_percent_for(
                &settings.pacing,
                runtime,
            ));
            let automatic = default_pools::automatic_pacing(runtime, settings);
            let lifted =
                crate::pacing_compose::pacing_lifted(state.as_ref(), project, runtime, now)?;
            for mut row in snapshot.last_good_readings.iter().cloned() {
                if row.quota.project_id != *project
                    || row.quota.runtime_or_route_id != *runtime
                    || row.quota.opaque_source_id != query.opaque_source_binding
                {
                    continue;
                }
                row.validity = crate::read_state::reading_validity(
                    &row,
                    &snapshot.health,
                    snapshot.effective_check_minutes,
                    now,
                );
                let hold = (!paid
                    || !row.used_percent.is_some_and(|used| used >= 100.0)
                        && !row
                            .remaining_percent
                            .is_some_and(|remaining| remaining <= 0.0))
                .then(|| {
                    crate::pacing_compose::saved_window_hold(
                        &row, &snapshot, &query, reserve, automatic, lifted, now,
                    )
                })
                .flatten()
                .filter(|hold| {
                    settings.block_on_exhausted
                        || hold.reason == default_pools::HoldReason::Exhausted
                })
                .or_else(|| {
                    (settings.block_on_exhausted
                        && row.validity == ReadingValidity::Valid
                        && row.completeness != ReadingCompleteness::Unknown)
                        .then(|| {
                            crate::pacing_compose::configured_pace_hold(
                                &row, &snapshot, settings, reserve, lifted, now,
                            )
                        })
                        .flatten()
                });
                windows.push(RoutingWindow { reading: row, hold });
            }
        }
    }
    Ok(windows)
}

pub fn quota_lines(state: Arc<dyn StatePorts>, bindings: &[UsageBinding]) -> String {
    let (runtimes, readings) = collect_runtimes_and_readings(&state, bindings);
    render_with_pace(&runtimes, &readings, |runtime| {
        Some(
            bindings
                .iter()
                .filter(|binding| binding.runtime_or_route_id == runtime)
                .filter_map(|binding| binding.statuses.get("pace"))
                .map(String::as_str)
                .find(|pace| !pace.trim().is_empty())
                .unwrap_or("unknown"),
        )
    })
}

pub fn saved_quota(state: Arc<dyn StatePorts>, bindings: &[UsageBinding]) -> String {
    let (runtimes, readings) = collect_runtimes_and_readings(&state, bindings);
    render_quota(&runtimes, &readings)
}

pub fn review_windows(
    state: Arc<dyn StatePorts>,
    bindings: &[UsageBinding],
    usage: Option<&wefton_foundation::core_error::JsonValue>,
    now: std::time::SystemTime,
) -> Result<Vec<RoutingWindow>, wefton_foundation::core_error::WeftonError> {
    let settings = wefton_usage_rules::pacing_settings::resolve_usage_settings(usage)?;
    routing_windows(state, bindings, &settings, now)
}

pub use wefton_usage_rules::present::quota_utc_timestamp as reset_label_at;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quota_line_from_readings() {
        use wefton_contracts::usage_records::*;
        let reading = QuotaReading {
            quota: QuotaIdentity {
                project_id: "p".into(),
                runtime_or_route_id: "one".into(),
                opaque_source_id: "s".into(),
                pool: "p".into(),
                window: "w".into(),
                model_scope: None,
            },
            record_id: "r".into(),
            sequence: 1,
            observed_at_utc: UNIX_EPOCH,
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
            reset_at_utc: Some(UNIX_EPOCH),
            reset_semantics: ResetSemantics::Unknown,
            quota_episode_id: "e".into(),
            source_evidence: UsageSourceEvidence {
                source_id: "s".into(),
                source_version: None,
                runtime_version: None,
                probed_at: None,
                evidence_refs: vec![],
            },
            basis: Some(MeasurementBasis::Measured),
            completeness: ReadingCompleteness::Complete,
            validity: ReadingValidity::Valid,
            reason: None,
            history_incomplete: false,
        };
        let mut older = reading.clone();
        older.used_percent = Some(10.0);
        older.observed_at_utc = UNIX_EPOCH;
        let mut newer = reading;
        newer.observed_at_utc = UNIX_EPOCH + std::time::Duration::from_secs(1);
        let mut tied = newer.clone();
        tied.sequence = 0;
        tied.used_percent = Some(20.0);
        let lines = render_quota(&["one".into(), "two".into()], &[tied, newer, older]);
        assert_eq!(
            lines,
            "one used 42% reset 1970-01-01T00:00:00.000Z\ntwo unknown"
        );
    }
}
