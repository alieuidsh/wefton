use std::collections::HashMap;

struct Xorshift64Star {
    state: u64,
}

impl Xorshift64Star {
    fn new(seed: u64, stream_id: u64) -> Self {
        let mut state = seed.wrapping_add(stream_id.wrapping_mul(0x9E3779B97F4A7C15));
        if state == 0 {
            state = 0x9E3779B97F4A7C15;
        }
        Self { state }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
}

pub trait Dispatch {
    fn run_trial(
        &self,
        _plan: &crate::eval_plan::EvalPlan,
        _task: &str,
        _variant: crate::eval_score::Variant,
        _trial: u32,
        _deadline: std::time::Duration,
    ) -> Result<crate::eval_score::TrialScore, wefton_foundation::core_error::WeftonError>;
    fn cancel(&self, _run_id: &str) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn reset_fixture(
        &self,
        _plan: &crate::eval_plan::EvalPlan,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalRecordStatus {
    Evaluating,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalRecord {
    pub scores: Vec<crate::eval_score::TrialScore>,
    pub failures: Vec<String>,
    pub usage_evidence: Vec<String>,
    pub run_ids: Vec<String>,
    pub transcripts: Vec<String>,
    pub expected: u64,
    pub completed: u64,
    pub missing: u64,
    pub status: crate::paired_eval::EvalRecordStatus,
}

pub fn run(
    plan: &crate::eval_plan::EvalPlan,
    dispatch: &dyn crate::paired_eval::Dispatch,
) -> Result<crate::paired_eval::EvalRecord, wefton_foundation::core_error::WeftonError> {
    let mut scores = Vec::new();
    let mut failures = Vec::new();
    let usage_evidence = Vec::new();
    let mut run_ids: Vec<String> = Vec::new();
    let transcripts = Vec::new();
    let mut expected: u64 = 0;
    let mut completed: u64 = 0;
    let mut missing: u64 = 0;
    let mut status = EvalRecordStatus::Evaluating;

    let trials_per_variant = plan.trials;
    let pair_deadline = plan.pair_deadline;

    let mut tasks_by_partition: HashMap<String, Vec<String>> = HashMap::new();
    for task_id in &plan.dataset.capability {
        tasks_by_partition
            .entry("capability".to_string())
            .or_default()
            .push(task_id.clone());
    }
    for task_id in &plan.dataset.holdout {
        tasks_by_partition
            .entry("holdout".to_string())
            .or_default()
            .push(task_id.clone());
    }

    let mut partition_seeds: HashMap<String, u64> = HashMap::new();
    for ps in &plan.seeds {
        let key = match ps.partition {
            crate::eval_plan::Partition::Capability => "capability",
            crate::eval_plan::Partition::Holdout => "holdout",
            crate::eval_plan::Partition::Tuning => "tuning",
            crate::eval_plan::Partition::Regression => "regression",
        };
        partition_seeds.insert(key.to_string(), ps.seed);
    }

    let partitions_order = [
        ("capability", crate::eval_plan::Partition::Capability),
        ("holdout", crate::eval_plan::Partition::Holdout),
    ];

    for (partition_key, _partition) in partitions_order {
        let Some(task_ids) = tasks_by_partition.get(partition_key) else {
            continue;
        };

        let seed = partition_seeds.get(partition_key).copied().unwrap_or(0);
        let mut rng = Xorshift64Star::new(seed, 1);

        let total_trials = task_ids.len() * trials_per_variant as usize;
        let mut ab_ba_sequence: Vec<bool> = Vec::with_capacity(total_trials);
        for i in 0..total_trials {
            ab_ba_sequence.push(i % 2 == 0);
        }
        for i in (1..total_trials).rev() {
            let j = (rng.next_u64() as usize) % (i + 1);
            ab_ba_sequence.swap(i, j);
        }
        let mut seq_idx = 0;

        for task_id in task_ids {
            for trial in 1..=trials_per_variant {
                expected += 1;

                let is_ab = ab_ba_sequence[seq_idx];
                seq_idx += 1;

                let (first_variant, second_variant) = if is_ab {
                    (
                        crate::eval_score::Variant::Baseline,
                        crate::eval_score::Variant::Candidate,
                    )
                } else {
                    (
                        crate::eval_score::Variant::Candidate,
                        crate::eval_score::Variant::Baseline,
                    )
                };

                if let Err(error) = dispatch.reset_fixture(plan) {
                    failures.push(format!(
                        "reset_fixture failed for task={}: {}",
                        task_id, error.message
                    ));
                    missing += 1;
                    status = EvalRecordStatus::Unverified;
                    for rid in &run_ids {
                        if let Err(error) = dispatch.cancel(rid) {
                            failures.push(format!("cancel failed: {}", error.message));
                        }
                    }
                    continue;
                }

                let first_score = match dispatch.run_trial(
                    plan,
                    task_id,
                    first_variant.clone(),
                    trial,
                    pair_deadline,
                ) {
                    Ok(score) => score,
                    Err(e) => {
                        failures.push(format!(
                            "task={} variant={:?} trial={}: {}",
                            task_id, first_variant, trial, e.message
                        ));
                        missing += 1;
                        status = EvalRecordStatus::Unverified;
                        for rid in &run_ids {
                            if let Err(error) = dispatch.cancel(rid) {
                                failures.push(format!("cancel failed: {}", error.message));
                            }
                        }
                        continue;
                    }
                };
                scores.push(first_score.clone());
                run_ids.push(first_score.run_id.clone());

                if let Err(e) = dispatch.reset_fixture(plan) {
                    failures.push(format!(
                        "reset_fixture failed for task={}: {}",
                        task_id, e.message
                    ));
                    missing += 1;
                    status = EvalRecordStatus::Unverified;
                    for rid in &run_ids {
                        if let Err(error) = dispatch.cancel(rid) {
                            failures.push(format!("cancel failed: {}", error.message));
                        }
                    }
                    continue;
                }

                let second_score = match dispatch.run_trial(
                    plan,
                    task_id,
                    second_variant.clone(),
                    trial,
                    pair_deadline,
                ) {
                    Ok(score) => score,
                    Err(e) => {
                        failures.push(format!(
                            "task={} variant={:?} trial={}: {}",
                            task_id, second_variant, trial, e.message
                        ));
                        missing += 1;
                        status = EvalRecordStatus::Unverified;
                        for rid in &run_ids {
                            if let Err(error) = dispatch.cancel(rid) {
                                failures.push(format!("cancel failed: {}", error.message));
                            }
                        }
                        continue;
                    }
                };
                scores.push(second_score.clone());
                run_ids.push(second_score.run_id.clone());

                if first_score.score.is_some() && second_score.score.is_some() {
                    completed += 1;
                } else {
                    missing += 1;
                    status = EvalRecordStatus::Unverified;
                }
            }
        }
    }

    if missing > 0 {
        status = EvalRecordStatus::Unverified;
    }

    Ok(EvalRecord {
        scores,
        failures,
        usage_evidence,
        run_ids,
        transcripts,
        expected,
        completed,
        missing,
        status,
    })
}
