#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Partition {
    Tuning,
    Capability,
    Holdout,
    Regression,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetRef {
    pub version: String,
    pub hash: String,
    pub example_ids: Vec<String>,
    pub tuning: Vec<String>,
    pub capability: Vec<String>,
    pub holdout: Vec<String>,
    pub regression: Vec<String>,
    pub scorer_version: String,
    pub rubric_version: String,
    pub units: String,
    pub direction: String,
    pub threshold: String,
    pub environment_fixture: String,
    pub run_budget: String,
    pub scorer_calibrated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalEnvironment {
    pub code: String,
    pub runtime: String,
    pub protocol: String,
    pub model: String,
    pub effort: String,
    pub grader: String,
    pub auth_scope: String,
    pub os: String,
    pub backend: String,
    pub resource_settings: String,
    pub initial_filesystem_state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionSeed {
    pub partition: crate::eval_plan::Partition,
    pub seed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalRequest {
    pub project_id: String,
    pub actor: String,
    pub change_id: String,
    pub dataset: crate::eval_plan::DatasetRef,
    pub key: String,
    pub baseline: String,
    pub candidate: String,
    pub environment: crate::eval_plan::EvalEnvironment,
    pub seeds: Vec<crate::eval_plan::PartitionSeed>,
    pub accepted_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalPlan {
    pub change_id: String,
    pub baseline: String,
    pub candidate: String,
    pub dataset: crate::eval_plan::DatasetRef,
    pub environment: crate::eval_plan::EvalEnvironment,
    pub seeds: Vec<crate::eval_plan::PartitionSeed>,
    pub trials: u32,
    pub pair_deadline: std::time::Duration,
    pub accepted_at: std::time::SystemTime,
}

pub fn plan(
    input: &crate::eval_plan::EvalRequest,
) -> Result<crate::eval_plan::EvalPlan, wefton_foundation::core_error::WeftonError> {
    if input.baseline == input.candidate {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "empty candidate diff".to_string(),
            details: std::collections::BTreeMap::new(),
        });
    }
    let dataset = &input.dataset;
    let contract_missing = dataset.version.is_empty()
        || dataset.hash.is_empty()
        || (dataset.example_ids.is_empty()
            && dataset.capability.is_empty()
            && dataset.holdout.is_empty())
        || dataset.scorer_version.is_empty()
        || dataset.rubric_version.is_empty()
        || dataset.units.is_empty()
        || dataset.direction.is_empty()
        || dataset.threshold.is_empty()
        || dataset.environment_fixture.is_empty()
        || dataset.run_budget.is_empty();
    if contract_missing {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "missing dataset contract".to_string(),
            details: std::collections::BTreeMap::new(),
        });
    }
    let partitions = [
        &dataset.tuning,
        &dataset.capability,
        &dataset.holdout,
        &dataset.regression,
    ];
    for (index, partition) in partitions.iter().enumerate() {
        for other in &partitions[index + 1..] {
            if partition.iter().any(|id| other.contains(id)) {
                return Err(wefton_foundation::core_error::WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                    message: "overlapping partition ids".to_string(),
                    details: std::collections::BTreeMap::new(),
                });
            }
        }
    }
    for id in dataset.capability.iter().chain(dataset.holdout.iter()) {
        if !dataset.example_ids.contains(id) {
            let mut details = std::collections::BTreeMap::new();
            details.insert(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String("task_invalid".to_string()),
            );
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "task without passing reference solution".to_string(),
                details,
            });
        }
    }
    Ok(crate::eval_plan::EvalPlan {
        change_id: input.change_id.clone(),
        baseline: input.baseline.clone(),
        candidate: input.candidate.clone(),
        dataset: input.dataset.clone(),
        environment: input.environment.clone(),
        seeds: input.seeds.clone(),
        trials: trials_per_variant(),
        pair_deadline: std::time::Duration::from_secs(pair_deadline_minutes() * 60),
        accepted_at: input.accepted_at,
    })
}

pub fn trials_per_variant() -> u32 {
    3
}

pub fn min_partition_tasks() -> usize {
    20
}

pub fn pair_deadline_minutes() -> u64 {
    120
}

pub fn evaluation_end_deadline(
    plan: &crate::eval_plan::EvalPlan,
    required_pairs: u64,
) -> std::time::SystemTime {
    let pair_seconds = pair_deadline_minutes() * 60;
    let review_seconds: u64 = 48 * 60 * 60;
    let extra_seconds =
        u128::from(required_pairs) * u128::from(pair_seconds) + u128::from(review_seconds);
    let requested_nanos = extra_seconds * 1_000_000_000;
    let max_nanos = u128::from(u64::MAX) * 1_000_000_000 + 999_999_999;
    let mut low = 0_u128;
    let mut high = requested_nanos.min(max_nanos);
    let mut latest = plan.accepted_at;
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        let duration =
            std::time::Duration::new((mid / 1_000_000_000) as u64, (mid % 1_000_000_000) as u32);
        if let Some(deadline) = plan.accepted_at.checked_add(duration) {
            low = mid;
            latest = deadline;
        } else {
            high = mid - 1;
        }
    }
    latest
}
