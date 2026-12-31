#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Variant {
    Baseline,
    Candidate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialScore {
    pub task: String,
    pub partition: crate::eval_plan::Partition,
    pub variant: crate::eval_score::Variant,
    pub trial: u32,
    pub score: Option<u8>,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartitionGain {
    pub partition: crate::eval_plan::Partition,
    pub delta: f64,
    pub interval: (f64, f64),
    pub regressed: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GainReport {
    pub status: crate::prompt_ab::OptimizationStatus,
    pub reason: Option<crate::prompt_ab::OptimizationReason>,
    pub partitions: Vec<crate::eval_score::PartitionGain>,
    pub expected: u64,
    pub completed: u64,
    pub missing: u64,
    pub version: String,
}

pub fn score(
    plan: &crate::eval_plan::EvalPlan,
    trials: &[crate::eval_score::TrialScore],
) -> Result<crate::eval_score::GainReport, wefton_foundation::core_error::WeftonError> {
    use crate::eval_plan::Partition;
    use crate::prompt_ab::{OptimizationReason, OptimizationStatus};
    use std::collections::BTreeSet;

    let cap_tasks = &plan.dataset.capability;
    let holdout_tasks = &plan.dataset.holdout;
    let reg_tasks = &plan.dataset.regression;

    let expected: u64 = 3 * (cap_tasks.len() as u64 + holdout_tasks.len() as u64);

    let mut completed: u64 = 0;
    let mut missing: u64 = 0;
    for task in cap_tasks.iter().chain(holdout_tasks.iter()) {
        for trial in 1u32..=3 {
            let base_ok = trials.iter().any(|t| {
                t.task == *task
                    && t.trial == trial
                    && t.variant == Variant::Baseline
                    && t.score.is_some()
            });
            let cand_ok = trials.iter().any(|t| {
                t.task == *task
                    && t.trial == trial
                    && t.variant == Variant::Candidate
                    && t.score.is_some()
            });
            if base_ok && cand_ok {
                completed += 1;
            } else {
                missing += 1;
            }
        }
    }

    let mk = |status, reason, partitions: Vec<PartitionGain>| GainReport {
        status,
        reason,
        partitions,
        expected,
        completed,
        missing,
        version: "1".to_string(),
    };

    if !plan.dataset.scorer_calibrated {
        return Ok(mk(OptimizationStatus::Unverified, None, Vec::new()));
    }
    if plan.dataset.threshold.is_empty() {
        return Ok(mk(OptimizationStatus::Unverified, None, Vec::new()));
    }
    let distinct_cap = cap_tasks.iter().collect::<BTreeSet<_>>().len();
    let distinct_hold = holdout_tasks.iter().collect::<BTreeSet<_>>().len();
    if distinct_cap < 20 || distinct_hold < 20 {
        return Ok(mk(
            OptimizationStatus::Unverified,
            Some(OptimizationReason::InsufficientData),
            Vec::new(),
        ));
    }
    if missing > 0 {
        return Ok(mk(
            OptimizationStatus::Unverified,
            Some(OptimizationReason::IncompletePairs),
            Vec::new(),
        ));
    }

    fn median_u8(mut v: Vec<u8>) -> u8 {
        if v.is_empty() {
            return 0;
        }
        v.sort();
        let mid = v.len() / 2;
        if v.len() % 2 == 1 { v[mid] } else { v[mid - 1] }
    }

    fn seed_for(plan: &crate::eval_plan::EvalPlan, p: Partition) -> u64 {
        plan.seeds
            .iter()
            .find(|s| s.partition == p)
            .map(|s| s.seed)
            .unwrap_or(0)
    }

    fn compute_partition(
        tasks: &[String],
        partition: Partition,
        trials: &[crate::eval_score::TrialScore],
        seed: u64,
    ) -> PartitionGain {
        let mut deltas: Vec<f64> = Vec::new();
        let mut regressed: u64 = 0;
        for task in tasks {
            let base: Vec<u8> = trials
                .iter()
                .filter(|t| t.task == *task && t.variant == Variant::Baseline)
                .filter_map(|t| t.score)
                .collect();
            let cand: Vec<u8> = trials
                .iter()
                .filter(|t| t.task == *task && t.variant == Variant::Candidate)
                .filter_map(|t| t.score)
                .collect();
            let base_median = median_u8(base);
            let cand_median = median_u8(cand);
            let delta = (cand_median as f64 - base_median as f64) * 100.0;
            deltas.push(delta);
            if cand_median < base_median {
                regressed += 1;
            }
        }
        let mean = if deltas.is_empty() {
            0.0
        } else {
            deltas.iter().sum::<f64>() / deltas.len() as f64
        };
        let interval = bootstrap_interval(&deltas, seed);
        PartitionGain {
            partition,
            delta: mean,
            interval,
            regressed,
        }
    }

    let mut partitions: Vec<PartitionGain> = Vec::new();
    if !cap_tasks.is_empty() {
        partitions.push(compute_partition(
            cap_tasks,
            Partition::Capability,
            trials,
            seed_for(plan, Partition::Capability),
        ));
    }
    if !holdout_tasks.is_empty() {
        partitions.push(compute_partition(
            holdout_tasks,
            Partition::Holdout,
            trials,
            seed_for(plan, Partition::Holdout),
        ));
    }
    if !reg_tasks.is_empty() {
        partitions.push(compute_partition(
            reg_tasks,
            Partition::Regression,
            trials,
            seed_for(plan, Partition::Regression),
        ));
    }

    let min_gain = min_gain_points();
    let mut no_gain = partitions.iter().any(|p| p.regressed > 0);
    if let Some(c) = partitions
        .iter()
        .find(|p| p.partition == Partition::Capability)
    {
        if c.delta < min_gain {
            no_gain = true;
        }
        if c.interval.0 <= 0.0 {
            no_gain = true;
        }
    }
    if let Some(h) = partitions
        .iter()
        .find(|p| p.partition == Partition::Holdout)
    {
        if h.delta < min_gain {
            no_gain = true;
        }
        if h.interval.0 <= 0.0 {
            no_gain = true;
        }
    }

    if no_gain {
        return Ok(mk(
            OptimizationStatus::NoGain,
            Some(OptimizationReason::NoGain),
            partitions,
        ));
    }
    Ok(mk(OptimizationStatus::ReviewPending, None, partitions))
}

pub fn bootstrap_interval(deltas: &[f64], seed: u64) -> (f64, f64) {
    struct ChaCha8 {
        key: [u32; 8],
        counter: u32,
        nonce: [u32; 3],
        buffer: [u8; 64],
        pos: usize,
    }
    impl ChaCha8 {
        fn new(seed: u64) -> Self {
            let mut key = [0u32; 8];
            let bytes = seed.to_le_bytes();
            key[0] = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            key[1] = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            Self {
                key,
                counter: 0,
                nonce: [0, 0, 0],
                buffer: [0; 64],
                pos: 64,
            }
        }
        fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
            state[a] = state[a].wrapping_add(state[b]);
            state[d] ^= state[a];
            state[d] = state[d].rotate_left(16);
            state[c] = state[c].wrapping_add(state[d]);
            state[b] ^= state[c];
            state[b] = state[b].rotate_left(12);
            state[a] = state[a].wrapping_add(state[b]);
            state[d] ^= state[a];
            state[d] = state[d].rotate_left(8);
            state[c] = state[c].wrapping_add(state[d]);
            state[b] ^= state[c];
            state[b] = state[b].rotate_left(7);
        }
        fn block(&mut self) -> [u8; 64] {
            let mut state = [0u32; 16];
            state[0] = 0x61707865;
            state[1] = 0x3320646e;
            state[2] = 0x79622d32;
            state[3] = 0x6b206574;
            state[4..12].copy_from_slice(&self.key);
            state[12] = self.counter;
            state[13] = self.nonce[0];
            state[14] = self.nonce[1];
            state[15] = self.nonce[2];
            let mut working = state;
            for _ in 0..4 {
                Self::quarter_round(&mut working, 0, 4, 8, 12);
                Self::quarter_round(&mut working, 1, 5, 9, 13);
                Self::quarter_round(&mut working, 2, 6, 10, 14);
                Self::quarter_round(&mut working, 3, 7, 11, 15);
                Self::quarter_round(&mut working, 0, 5, 10, 15);
                Self::quarter_round(&mut working, 1, 6, 11, 12);
                Self::quarter_round(&mut working, 2, 7, 8, 13);
                Self::quarter_round(&mut working, 3, 4, 9, 14);
            }
            for i in 0..16 {
                working[i] = working[i].wrapping_add(state[i]);
            }
            let mut out = [0u8; 64];
            for i in 0..16 {
                out[i * 4..i * 4 + 4].copy_from_slice(&working[i].to_le_bytes());
            }
            self.counter = self.counter.wrapping_add(1);
            out
        }
        fn next_u64(&mut self) -> u64 {
            if self.pos + 8 > 64 {
                self.buffer = self.block();
                self.pos = 0;
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&self.buffer[self.pos..self.pos + 8]);
            self.pos += 8;
            u64::from_le_bytes(bytes)
        }
    }

    let n = deltas.len();
    if n == 0 {
        return (0.0, 0.0);
    }
    const RESAMPLES: usize = 10000;
    let mut rng = ChaCha8::new(seed);
    let mut means = vec![0.0f64; RESAMPLES];
    for mean in means.iter_mut() {
        let mut sum = 0.0;
        for _ in 0..n {
            let idx = (rng.next_u64() as usize) % n;
            sum += deltas[idx];
        }
        *mean = sum / n as f64;
    }
    means.sort_by(f64::total_cmp);
    (means[249], means[9749])
}

pub fn bootstrap_resamples() -> u32 {
    10000
}

pub fn min_gain_points() -> f64 {
    5.0
}
