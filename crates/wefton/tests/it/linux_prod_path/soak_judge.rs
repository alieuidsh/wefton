//! Growth compares the medians of the first and last thirds after two
//! warm-up samples. Normalize the change by the turns between those windows.

use serde_json::Value;
use std::collections::BTreeMap;

const WARMUP_SAMPLES: usize = 2;
const MIN_JUDGED_SAMPLES: usize = 6;
pub const IDLE_WARMUP_MS: u64 = 60_000;
pub const IDLE_CPU_LIMIT: f64 = 2.0;

type ReadMetric = fn(&Value) -> Option<u64>;

struct Limit {
    name: &'static str,
    units: &'static str,
    per_100_turns: f64,
    peak: u64,
    read: ReadMetric,
}

const LIMITS: &[Limit] = &[
    Limit {
        name: "fds",
        units: "descriptors",
        per_100_turns: 60.0,
        peak: 2048,
        read: |line| process_total(line, "fds"),
    },
    Limit {
        name: "procs",
        units: "processes",
        per_100_turns: 40.0,
        peak: 64,
        read: |line| line["proc_count"].as_u64().filter(|count| *count > 0),
    },
    Limit {
        name: "rss",
        units: "KiB",
        per_100_turns: 262_144.0,
        peak: 1_048_576,
        read: |line| process_total(line, "rss_kb"),
    },
    Limit {
        name: "dir",
        units: "bytes",
        per_100_turns: 67_108_864.0,
        peak: 2_147_483_648,
        read: |line| {
            line["dirs"]
                .as_object()?
                .values()
                .try_fold(0_u64, |sum, value| sum.checked_add(value.as_u64()?))
        },
    },
];

fn process_total(line: &Value, key: &str) -> Option<u64> {
    let rows = line["processes"].as_array()?;
    if rows.is_empty() {
        return None;
    }
    rows.iter()
        .try_fold(0_u64, |sum, row| sum.checked_add(row[key].as_u64()?))
}

fn median(values: &[u64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (sorted[middle - 1] as f64 + sorted[middle] as f64) / 2.0
    } else {
        sorted[middle] as f64
    }
}

/// Compare RSS or descriptors for a cohort that survives both windows in
/// full. A runner reaped partway through the second window can contribute its
/// warmed RSS there even though its replacement supplied the rest of that
/// window, and a replacement can inherit one descriptor more than the runner
/// before it. The peak still covers every sample of every process.
fn cohort_growth(first: &[Value], last: &[Value], metric: &str) -> Option<f64> {
    fn window(lines: &[Value], metric: &str) -> Option<BTreeMap<(u64, u64), Vec<u64>>> {
        let mut observations = BTreeMap::<_, Vec<_>>::new();
        for line in lines {
            for row in line["processes"].as_array()? {
                let key = (row["pid"].as_u64()?, row["start"].as_u64()?);
                observations
                    .entry(key)
                    .or_default()
                    .push(row[metric].as_u64()?);
            }
        }
        Some(observations)
    }
    let first_len = first.len();
    let last_len = last.len();
    let first = window(first, metric)?;
    let last = window(last, metric)?;
    Some(
        first
            .iter()
            .filter_map(|(key, before)| {
                let after = last.get(key)?;
                (before.len() == first_len && after.len() == last_len)
                    .then(|| median(after) - median(before))
            })
            .sum(),
    )
}

pub fn judge(lines: &[Value]) -> Vec<String> {
    let Some(judged) = lines
        .get(WARMUP_SAMPLES..)
        .filter(|samples| samples.len() >= MIN_JUDGED_SAMPLES)
    else {
        return vec![format!(
            "not judged: {} samples, need two warm-up and at least six measured",
            lines.len()
        )];
    };
    let Some(turns) = judged
        .iter()
        .map(|line| line["turns"].as_u64())
        .collect::<Option<Vec<_>>>()
    else {
        return vec!["not judged: missing turn count".into()];
    };
    if !turns.is_sorted() {
        return vec!["not judged: turn count went backwards".into()];
    }
    let third = judged.len() / 3;
    let growth =
        |values: &[u64]| median(&values[values.len() - third..]) - median(&values[..third]);
    let turns = growth(&turns).max(1.0);
    let mut errors = Vec::new();
    for limit in LIMITS {
        let Some(values) = judged.iter().map(limit.read).collect::<Option<Vec<_>>>() else {
            errors.push(format!("{} missing or non-finite", limit.name));
            continue;
        };
        let of_a_process = match limit.name {
            "rss" => Some("rss_kb"),
            "fds" => Some("fds"),
            _ => None,
        };
        let change = if let Some(metric) = of_a_process {
            let last = &judged[judged.len() - third..];
            let Some(change) = cohort_growth(&judged[..third], last, metric) else {
                errors.push(format!("{} missing process identity", limit.name));
                continue;
            };
            change
        } else {
            growth(&values)
        };
        let per_100 = 100.0 * change / turns;
        if per_100 > limit.per_100_turns {
            errors.push(format!(
                "{} grew {per_100:.1} {} per 100 turns (limit {})",
                limit.name, limit.units, limit.per_100_turns
            ));
        }
        let peak = values.into_iter().max().unwrap();
        if peak > limit.peak {
            errors.push(format!(
                "{} peak {peak} {} (limit {})",
                limit.name, limit.units, limit.peak
            ));
        }
    }
    errors
}

/// Return the highest calibrated per-runner CPU rate. A new process
/// contributes its CPU since birth, including work between samples.
pub fn idle_cpu_percent(lines: &[Value], warmup_ms: u64, reference_work_ns: u64) -> Option<f64> {
    type ProcessCpu = BTreeMap<(u64, u64), u64>;
    let baseline = (reference_work_ns > 0).then_some(reference_work_ns)? as f64;
    let cpu = |line: &Value| {
        let runners = line["runner_pids"].as_array()?;
        if runners.is_empty() {
            return None;
        }
        let all = line["processes"]
            .as_array()?
            .iter()
            .filter(|row| runners.contains(&row["pid"]))
            .map(|row| {
                Some((
                    (row["pid"].as_u64()?, row["start"].as_u64()?),
                    row["cpu_ms"].as_u64()?,
                ))
            })
            .collect::<Option<BTreeMap<_, _>>>()?;
        (all.len() == runners.len()).then_some(all)
    };
    let mut started = None;
    let mut previous: Option<(u64, ProcessCpu, f64, bool)> = None;
    let mut totals = BTreeMap::<(u64, u64), (f64, u64)>::new();
    let mut correction_range = (f64::INFINITY, 0.0_f64);
    for line in lines {
        if line["idle"].as_bool()? {
            let time = line["unix_ms"].as_u64()?;
            let since = *started.get_or_insert(time);
            if time.checked_sub(since)? >= warmup_ms {
                let current = cpu(line)?;
                let work = line["cpu_work_ns"].as_u64().filter(|value| *value > 0)? as f64;
                if current.is_empty() {
                    return None;
                }
                if let Some((before, old, old_work, probed)) = previous.take()
                    && !probed
                {
                    let elapsed = time.checked_sub(before)?;
                    // A slow initial reference must not inflate later CPU use.
                    let correction = ((old_work + work) / (2.0 * baseline)).clamp(1.0, 2.0);
                    correction_range.0 = correction_range.0.min(correction);
                    correction_range.1 = correction_range.1.max(correction);
                    for (id, total) in &current {
                        let delta = total.saturating_sub(*old.get(id).unwrap_or(&0));
                        let entry = totals.entry(*id).or_default();
                        entry.0 += delta as f64 / correction;
                        entry.1 = entry.1.checked_add(elapsed)?;
                    }
                }
                let probed = !line["status_ms"].is_null() || !line["task_create_ms"].is_null();
                previous = Some((time, current, work, probed));
            }
        } else {
            started = None;
            previous = None;
        }
    }
    eprintln!(
        "idle cpu calibration: baseline={baseline} ns, correction={correction_range:?}, totals={totals:?}"
    );
    totals
        .values()
        .filter(|entry| entry.1 > 0)
        .map(|(used, elapsed)| 100.0 * used / *elapsed as f64)
        .reduce(f64::max)
}

pub fn idle_violation(rate: Option<f64>) -> Option<String> {
    match rate.filter(|value| value.is_finite()) {
        Some(rate) if rate <= IDLE_CPU_LIMIT => None,
        Some(rate) => Some(format!(
            "idle cpu {rate:.2}% of a core (limit {IDLE_CPU_LIMIT}%)"
        )),
        None => Some("idle cpu not judged: missing measured intervals".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<Value> {
        (0..8).map(|nth| serde_json::json!({
            "turns": nth, "idle": true, "unix_ms": nth * 20_000, "cpu_work_ns": 100, "runner_pids": [42],
            "proc_count": 1,
            "processes": [{"pid": 42, "start": 1, "fds": 20, "rss_kb": 50_000, "cpu_ms": nth * 200}],
            "dirs": {"tmp": 10_000},
        })).collect()
    }

    #[test]
    fn soak_judge_requires_six_samples_after_warmup() {
        let flat = lines();
        assert!(judge(&flat[..7])[0].contains("not judged"));
        assert!(judge(&flat).is_empty());
    }

    #[test]
    fn soak_judge_counts_descriptors_of_the_same_process_only() {
        let mut samples = lines();
        for line in &mut samples[4..] {
            line["turns"] = 1.into();
            line["processes"][0]["fds"] = 21.into();
        }
        for line in &mut samples[..4] {
            line["turns"] = 0.into();
        }
        let grew = |samples: &[Value]| judge(samples).iter().any(|hit| hit.starts_with("fds"));
        assert!(grew(&samples), "one more in the same process is a leak");
        for line in &mut samples[4..] {
            line["processes"][0]["pid"] = 43.into();
        }
        assert!(!grew(&samples), "another process took over");
    }

    #[test]
    fn soak_judge_names_growth_in_each_metric() {
        let mut samples = lines();
        for (nth, line) in samples.iter_mut().enumerate() {
            line["processes"][0]["fds"] = (20 + nth).into();
            line["proc_count"] = (1 + nth).into();
            line["processes"][0]["rss_kb"] = (50_000 + 10_000 * nth).into();
            line["dirs"]["tmp"] = (10_000 + 2_000_000 * nth).into();
        }
        let violations = judge(&samples);
        for name in ["fds", "procs", "rss", "dir"] {
            assert!(
                violations.iter().any(|hit| hit.starts_with(name)),
                "{violations:?}"
            );
        }
    }

    #[test]
    fn soak_judge_rss_distinguishes_a_restart_from_growth() {
        let mut samples = lines();
        // The old runner still contributes one sample to the last window.
        // Its later replacement leaves neither generation in both windows.
        for line in &mut samples[6..] {
            line["processes"][0]["rss_kb"] = 100_000.into();
        }
        samples[7]["processes"][0]["start"] = 2.into();
        assert!(judge(&samples).is_empty(), "{:?}", judge(&samples));
        samples[7]["processes"][0]["rss_kb"] = 2_000_000.into();
        assert!(
            judge(&samples)
                .iter()
                .any(|hit| hit.starts_with("rss peak"))
        );
    }

    #[test]
    fn soak_judge_missing_resource_and_nonfinite_idle_are_red() {
        let mut samples = lines();
        samples[4]["processes"][0]["fds"] = Value::Null;
        assert!(judge(&samples).iter().any(|hit| hit.starts_with("fds")));
        assert!(idle_violation(Some(f64::NAN)).is_some());
        assert!(idle_violation(None).is_some());
    }

    #[test]
    fn soak_judge_idle_excludes_first_minute() {
        let mut samples = lines();
        for line in &mut samples[3..] {
            line["processes"][0]["cpu_ms"] =
                (line["processes"][0]["cpu_ms"].as_u64().unwrap() + 30_000).into();
        }
        assert_eq!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100), Some(1.0));
        assert!(idle_violation(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100)).is_none());
        samples[7]["processes"][0]["cpu_ms"] = 50_000.into();
        assert!(
            idle_violation(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100))
                .unwrap()
                .starts_with("idle cpu")
        );
    }

    #[test]
    fn soak_judge_corrects_idle_cpu_and_caps_the_correction() {
        let mut samples = lines();
        for line in &mut samples[1..] {
            line["cpu_work_ns"] = 50.into();
        }
        assert_eq!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100), Some(1.0));
        for line in &mut samples[1..] {
            line["cpu_work_ns"] = 200.into();
        }
        assert_eq!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100), Some(0.5));
        for line in &mut samples[1..] {
            line["cpu_work_ns"] = 400.into();
            line["processes"][0]["cpu_ms"] =
                (line["processes"][0]["cpu_ms"].as_u64().unwrap() * 10).into();
        }
        assert_eq!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100), Some(5.0));
        assert!(idle_violation(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100)).is_some());
        assert!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 0).is_none());
        samples[7]["cpu_work_ns"] = Value::Null;
        assert!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100).is_none());
    }

    #[test]
    fn soak_judge_idle_counts_runners_not_probe_processes() {
        let mut samples = lines();
        for (nth, line) in samples.iter_mut().enumerate() {
            line["processes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "pid": 99, "start": 1, "cpu_ms": nth * 100_000
                }));
        }
        assert_eq!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100), Some(1.0));
        samples[7]["runner_pids"] = serde_json::json!([42, 123]);
        assert!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100).is_none());
        samples[7]["runner_pids"] = Value::Null;
        assert!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100).is_none());
    }

    #[test]
    fn soak_judge_idle_checks_each_runner_against_one_core() {
        let mut samples = lines();
        for (nth, line) in samples.iter_mut().enumerate() {
            line["runner_pids"] = serde_json::json!([42, 43]);
            line["processes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "pid": 43, "start": 1, "cpu_ms": nth * 300
                }));
        }
        assert_eq!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100), Some(1.5));
        assert!(idle_violation(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100)).is_none());
        samples[7]["processes"][1]["cpu_ms"] = 100_000.into();
        assert!(idle_violation(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100)).is_some());
    }

    #[test]
    fn soak_judge_idle_excludes_intervals_containing_probe_work() {
        let mut samples = lines();
        samples[4]["status_ms"] = 50.into();
        for line in &mut samples[5..] {
            line["processes"][0]["cpu_ms"] =
                (line["processes"][0]["cpu_ms"].as_u64().unwrap() + 20_000).into();
        }
        assert_eq!(idle_cpu_percent(&samples, IDLE_WARMUP_MS, 100), Some(1.0));
    }
}

#[cfg(feature = "test-runtime")]
#[path = "soak_live_judge.rs"]
mod live;
