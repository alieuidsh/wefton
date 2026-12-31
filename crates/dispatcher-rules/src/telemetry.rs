/// Whether an attempt was the worker doing the task or a review of it.
/// Only review verdicts decide a task's first-pass result; a worker
/// reporting PASS is task completion, never a review verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptKind {
    Worker,
    Review,
}

impl AttemptKind {
    pub fn name(&self) -> &'static str {
        match self {
            AttemptKind::Worker => "worker",
            AttemptKind::Review => "review",
        }
    }
    pub fn parse(text: &str) -> Option<AttemptKind> {
        match text {
            "worker" => Some(AttemptKind::Worker),
            "review" => Some(AttemptKind::Review),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttemptRecord {
    pub goal_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub kind: AttemptKind,
    pub runtime: String,
    pub model: String,
    pub effort: Option<String>,
    pub tier: String,
    pub wall_seconds: u64,
    pub verdict: String,
    pub quota_pct: Option<f64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FirstPass {
    pub tasks: u64,
    pub pass: u64,
    pub fail: u64,
    pub inconclusive: u64,
    /// Every INCONCLUSIVE attempt, including retries on tasks that
    /// later reached a conclusive verdict. Never dropped.
    pub inconclusive_attempts: u64,
    pub rate_percent: Option<f64>,
}

pub fn first_pass(records: &[AttemptRecord]) -> FirstPass {
    first_pass_scoped(records.iter().map(|record| (None, record)))
}

/// Task labels are local to their project. Rows with no project are
/// legacy or global attempts and occupy their own namespace.
pub fn first_pass_scoped<'a>(
    records: impl IntoIterator<Item = (Option<&'a str>, &'a AttemptRecord)>,
) -> FirstPass {
    let mut by_task = std::collections::BTreeMap::new();
    let mut inconclusive_attempts = 0;
    for (project, record) in records {
        if record.kind != AttemptKind::Review {
            continue;
        }
        let first = by_task.entry((project, &record.task_id)).or_insert(None);
        match record.verdict.as_str() {
            result @ ("PASS" | "FAIL") => {
                first.get_or_insert(result);
            }
            _ => inconclusive_attempts += 1,
        }
    }
    let (mut pass, mut fail, mut inconclusive) = (0, 0, 0);
    for result in by_task.values() {
        match result {
            Some("PASS") => pass += 1,
            Some(_) => fail += 1,
            None => inconclusive += 1,
        }
    }
    let conclusive = pass + fail;
    FirstPass {
        tasks: by_task.len() as u64,
        pass,
        fail,
        inconclusive,
        inconclusive_attempts,
        rate_percent: (conclusive > 0).then(|| (pass as f64) * 100.0 / (conclusive as f64)),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptimiserRow {
    pub tier: String,
    pub runtime: String,
    pub model: String,
    pub effort: String,
    pub attempts: u64,
    pub pass: u64,
    pub fail: u64,
    pub inconclusive: u64,
    pub avg_wall_seconds: f64,
    /// Mean subscription quota % over attempts that reported one.
    pub avg_quota_pct: Option<f64>,
    /// Total money cost over attempts that reported one. Kept
    /// separate from quota %; never merged into one number.
    pub total_cost_usd: Option<f64>,
}

pub fn optimiser_table(records: &[AttemptRecord]) -> Vec<OptimiserRow> {
    let mut groups: std::collections::BTreeMap<
        (String, String, String, String),
        Vec<&AttemptRecord>,
    > = std::collections::BTreeMap::new();
    for record in records {
        groups
            .entry((
                record.tier.clone(),
                record.runtime.clone(),
                record.model.clone(),
                record.effort.clone().unwrap_or_else(|| "unset".into()),
            ))
            .or_default()
            .push(record);
    }
    groups
        .into_iter()
        .map(|((tier, runtime, model, effort), rows)| {
            let attempts = rows.len() as u64;
            let wall: u128 = rows.iter().map(|r| u128::from(r.wall_seconds)).sum();
            OptimiserRow {
                tier,
                runtime,
                model,
                effort,
                attempts,
                // Pass/fail are review outcomes; worker completion is
                // counted in `attempts` only, never as a verdict.
                pass: rows
                    .iter()
                    .filter(|r| r.kind == AttemptKind::Review && r.verdict == "PASS")
                    .count() as u64,
                fail: rows
                    .iter()
                    .filter(|r| r.kind == AttemptKind::Review && r.verdict == "FAIL")
                    .count() as u64,
                inconclusive: rows
                    .iter()
                    .filter(|r| {
                        r.kind == AttemptKind::Review
                            && !matches!(r.verdict.as_str(), "PASS" | "FAIL")
                    })
                    .count() as u64,
                avg_wall_seconds: if attempts > 0 {
                    wall as f64 / attempts as f64
                } else {
                    0.0
                },
                avg_quota_pct: {
                    let vals: Vec<f64> = rows.iter().filter_map(|r| r.quota_pct).collect();
                    (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64)
                },
                total_cost_usd: {
                    let vals: Vec<f64> = rows.iter().filter_map(|r| r.cost_usd).collect();
                    (!vals.is_empty()).then(|| vals.iter().sum())
                },
            }
        })
        .collect()
}

/// Durations are measured between telemetry observations, in Unix milliseconds.
/// The clocks reset when demand or matching idle capacity disappears.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapacityClocks {
    pub queued_since: Option<u64>,
    pub idle_since: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub struct CapacityThresholds {
    pub idle_minutes: u64,
    pub throughput_window_minutes: u64,
    pub throughput_minimum: usize,
}

impl Default for CapacityThresholds {
    fn default() -> Self {
        Self {
            idle_minutes: 15,
            throughput_window_minutes: 60,
            throughput_minimum: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapacitySignals {
    pub clocks: CapacityClocks,
    pub idle: bool,
    pub low_throughput: bool,
    pub completions: usize,
}

/// Count successful worker tasks once per project in (now - window, now].
/// Demand must persist for a full window before judging throughput. Review
/// verdicts, untimed legacy rows and worker elapsed time cannot start a clock.
pub fn capacity_signals<'a>(
    now_ms: u64,
    previous: CapacityClocks,
    thresholds: CapacityThresholds,
    queued: usize,
    idle_seats: usize,
    attempts: impl Iterator<Item = (Option<&'a str>, &'a AttemptRecord, Option<u64>)>,
) -> CapacitySignals {
    let since = |condition: bool, prior: Option<u64>| {
        condition.then(|| prior.filter(|&start| start <= now_ms).unwrap_or(now_ms))
    };
    let clocks = CapacityClocks {
        queued_since: since(queued > 0, previous.queued_since),
        idle_since: since(queued > 0 && idle_seats > 0, previous.idle_since),
    };
    let window = thresholds.throughput_window_minutes.saturating_mul(60_000);
    let completions = attempts
        .filter(|(_, attempt, timestamp)| {
            attempt.kind == AttemptKind::Worker
                && attempt.verdict == "PASS"
                && timestamp.is_some_and(|at| at <= now_ms && now_ms - at < window)
        })
        .map(|(project, attempt, _)| (project, &attempt.task_id))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    CapacitySignals {
        clocks,
        idle: clocks
            .idle_since
            .is_some_and(|start| now_ms - start >= thresholds.idle_minutes.saturating_mul(60_000)),
        low_throughput: completions < thresholds.throughput_minimum
            && clocks
                .queued_since
                .is_some_and(|start| now_ms - start >= window),
        completions,
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    #[test]
    fn idle_throughput_thresholds_fire_silent_clear() {
        let defaults = CapacityThresholds::default();
        let observe = |time, clocks, queued, seats| {
            capacity_signals(time, clocks, defaults, queued, seats, std::iter::empty())
        };
        let start = observe(0, CapacityClocks::default(), 1, 1);
        let minute = 60_000;
        assert!(!observe(15 * minute - 1, start.clocks, 1, 1).idle);
        let idle = observe(15 * minute, start.clocks, 1, 1);
        assert!(idle.idle && !idle.low_throughput);
        assert!(!observe(60 * minute - 1, idle.clocks, 1, 1).low_throughput);
        let both = observe(60 * minute, idle.clocks, 1, 1);
        assert!(both.idle && both.low_throughput);
        let busy = observe(61 * minute, both.clocks, 1, 0);
        assert!(!busy.idle && busy.low_throughput);
        assert_eq!(busy.clocks.idle_since, None);
        let clear = observe(61 * minute, both.clocks, 0, 1);
        assert!(!clear.idle && !clear.low_throughput);
        assert_eq!(clear.clocks, CapacityClocks::default());
        let reset = observe(
            1,
            CapacityClocks {
                queued_since: Some(2),
                idle_since: Some(2),
            },
            1,
            1,
        );
        assert_eq!(reset.clocks.idle_since, Some(1));
    }

    #[test]
    fn throughput_counts_only_distinct_recent_worker_completions() {
        let pass = AttemptRecord {
            goal_id: "g".into(),
            task_id: "t".into(),
            attempt_id: "a".into(),
            kind: AttemptKind::Worker,
            runtime: "r".into(),
            model: "m".into(),
            effort: None,
            tier: "T1".into(),
            wall_seconds: 10000,
            verdict: "PASS".into(),
            quota_pct: None,
            cost_usd: None,
        };
        let review = AttemptRecord {
            kind: AttemptKind::Review,
            ..pass.clone()
        };
        let fail = AttemptRecord {
            verdict: "FAIL".into(),
            ..pass.clone()
        };
        let clocks = CapacityClocks {
            queued_since: Some(0),
            idle_since: None,
        };
        let thresholds = CapacityThresholds {
            idle_minutes: 2,
            throughput_minimum: 2,
            throughput_window_minutes: 1,
        };
        let result = capacity_signals(
            60_000,
            clocks,
            thresholds,
            2,
            0,
            [
                (Some("a"), &pass, Some(0)),
                (Some("b"), &pass, Some(60_001)),
                (Some("c"), &pass, None),
                (Some("d"), &review, Some(1)),
                (Some("e"), &fail, Some(1)),
                (Some("f"), &pass, Some(1)),
                (Some("f"), &pass, Some(2)),
            ]
            .into_iter(),
        );
        assert_eq!(result.completions, 1);
        assert!(result.low_throughput);
        let cleared = capacity_signals(
            60_000,
            clocks,
            thresholds,
            2,
            0,
            [
                (Some("a"), &pass, Some(1)),
                (Some("b"), &pass, Some(60_000)),
            ]
            .into_iter(),
        );
        assert_eq!(cleared.completions, 2);
        assert!(!cleared.low_throughput);
    }
}
