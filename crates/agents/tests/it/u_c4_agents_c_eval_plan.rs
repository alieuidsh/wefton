use std::time::{Duration, UNIX_EPOCH};

use wefton_agents::eval_plan::{
    DatasetRef, EvalEnvironment, EvalRequest, Partition, PartitionSeed, evaluation_end_deadline,
    min_partition_tasks, pair_deadline_minutes, plan, trials_per_variant,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn dataset() -> DatasetRef {
    let mut example_ids = Vec::new();
    let mut capability = Vec::new();
    let mut holdout = Vec::new();
    for i in 0..20 {
        let id = format!("task-{i}");
        example_ids.push(id.clone());
        capability.push(id);
    }
    for i in 0..20 {
        let id = format!("holdout-{i}");
        example_ids.push(id.clone());
        holdout.push(id);
    }
    DatasetRef {
        version: "v1".to_string(),
        hash: "hash-1".to_string(),
        example_ids,
        tuning: Vec::new(),
        capability,
        holdout,
        regression: Vec::new(),
        scorer_version: "scorer-1".to_string(),
        rubric_version: "rubric-1".to_string(),
        units: "percentage_points".to_string(),
        direction: "higher_is_better".to_string(),
        threshold: "5".to_string(),
        environment_fixture: "fixture-1".to_string(),
        run_budget: "budget-1".to_string(),
        scorer_calibrated: true,
    }
}

fn environment() -> EvalEnvironment {
    EvalEnvironment {
        code: "code-1".to_string(),
        runtime: "runtime-1".to_string(),
        protocol: "protocol-1".to_string(),
        model: "model-1".to_string(),
        effort: "effort-1".to_string(),
        grader: "grader-1".to_string(),
        auth_scope: "auth-1".to_string(),
        os: "os-1".to_string(),
        backend: "backend-1".to_string(),
        resource_settings: "resources-1".to_string(),
        initial_filesystem_state: "fs-1".to_string(),
    }
}

fn request() -> EvalRequest {
    EvalRequest {
        project_id: "project-1".to_string(),
        actor: "principal-1".to_string(),
        change_id: "change-1".to_string(),
        dataset: dataset(),
        key: "key-1".to_string(),
        baseline: "baseline-1".to_string(),
        candidate: "candidate-1".to_string(),
        environment: environment(),
        seeds: vec![PartitionSeed {
            partition: Partition::Capability,
            seed: 7,
        }],
        accepted_at: UNIX_EPOCH + Duration::from_secs(1_000),
    }
}

#[test]
fn a2_eval_plan_trials() {
    assert_eq!(trials_per_variant(), 3);
}

#[test]
fn a2_eval_plan_minimum() {
    assert_eq!(min_partition_tasks(), 20);
}

#[test]
fn a3_eval_plan_pair_deadline() {
    assert_eq!(pair_deadline_minutes(), 120);
    let pinned = plan(&request());
    assert!(pinned.is_ok());
    let plan = pinned.expect("valid request pins a plan");
    assert_eq!(plan.pair_deadline, Duration::from_secs(7_200));
}

#[test]
fn a3_eval_plan_end_deadline() {
    let pinned = plan(&request());
    assert!(pinned.is_ok());
    let plan = pinned.expect("valid request pins a plan");
    let deadline = evaluation_end_deadline(&plan, 2);
    assert_eq!(deadline, UNIX_EPOCH + Duration::from_secs(1_000 + 187_200));
}

#[test]
fn t04_eval_plan_no_reference() {
    let mut input = request();
    let missing = input.dataset.capability[0].clone();
    input.dataset.example_ids.retain(|id| id != &missing);
    let result = plan(&input);
    assert!(result.is_err());
    let error = result.expect_err("capability task lacks a reference solution");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("task_invalid".to_string()))
    );
}

#[test]
fn plan_rejects_overlapping_partitions() {
    let mut input = request();
    let shared = input.dataset.capability[0].clone();
    input.dataset.holdout.push(shared);
    let result = plan(&input);
    assert!(result.is_err());
    let error = result.expect_err("overlapping capability and holdout ids are refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn plan_rejects_tuning_holdout_overlap() {
    let mut input = request();
    input.dataset.tuning.push(input.dataset.holdout[0].clone());
    let error = plan(&input).expect_err("tuning and holdout overlap is refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn plan_rejects_tuning_capability_overlap() {
    let mut input = request();
    input
        .dataset
        .tuning
        .push(input.dataset.capability[0].clone());
    let error = plan(&input).expect_err("tuning and capability overlap is refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn plan_rejects_regression_overlap_with_each_partition() {
    for id in ["tuning-1", "task-0", "holdout-0"] {
        let mut input = request();
        input.dataset.tuning.push("tuning-1".to_string());
        input.dataset.regression.push(id.to_string());
        let error = plan(&input).expect_err("regression overlap is refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn a_eval_plan_missing_contract() {
    let mut input = request();
    input.dataset.threshold.clear();
    let result = plan(&input);
    assert!(result.is_err());
    let error = result.expect_err("missing dataset contract is UNVERIFIED");
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn a_eval_plan_missing_example_ids() {
    let mut input = request();
    input.dataset.example_ids.clear();
    let result = plan(&input);
    assert!(result.is_err());
    let error = result.expect_err("empty example_ids leaves required tasks without references");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("task_invalid".to_string()))
    );
}

#[test]
fn plan_empty_example_ids_without_required_tasks_is_missing_contract() {
    let mut input = request();
    input.dataset.example_ids.clear();
    input.dataset.capability.clear();
    input.dataset.holdout.clear();
    let error = plan(&input).expect_err("empty example_ids is a missing contract");
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn a_eval_plan_empty_diff() {
    let mut input = request();
    input.candidate = input.baseline.clone();
    let result = plan(&input);
    assert!(result.is_err());
    let error = result.expect_err("empty candidate diff is refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_plan_valid() {
    let pinned = plan(&request());
    assert!(pinned.is_ok());
    let plan = pinned.expect("valid request pins a plan");
    assert_eq!(plan.trials, 3);
    assert_eq!(plan.pair_deadline, Duration::from_secs(7_200));
}

#[test]
fn edge_plan_empty_lists() {
    let mut input = request();
    input.dataset.capability.clear();
    input.dataset.holdout.clear();
    let pinned = plan(&input);
    assert!(pinned.is_ok());
    let plan = pinned.expect("empty partitions still pin");
    assert_eq!(plan.trials, 3);
    assert!(plan.dataset.capability.is_empty());
    assert!(plan.dataset.holdout.is_empty());
}

#[test]
fn edge_plan_whitespace() {
    let mut input = request();
    input.project_id = "  ".to_string();
    input.change_id = " ".to_string();
    let pinned = plan(&input);
    assert!(pinned.is_ok());
    let plan = pinned.expect("whitespace ids pin verbatim");
    assert_eq!(plan.change_id, " ");
}

#[test]
fn edge_plan_empty_text() {
    let mut input = request();
    input.project_id.clear();
    input.change_id.clear();
    let pinned = plan(&input);
    assert!(pinned.is_ok());
    let plan = pinned.expect("empty ids pin verbatim");
    assert_eq!(plan.change_id, "");
}

#[test]
fn edge_plan_non_ascii() {
    let mut input = request();
    input.project_id = "專案-1".to_string();
    input.change_id = "變更-1".to_string();
    let pinned = plan(&input);
    assert!(pinned.is_ok());
    let plan = pinned.expect("non-ASCII ids pin verbatim");
    assert_eq!(plan.change_id, "變更-1");
}

#[test]
fn edge_end_valid() {
    let pinned = plan(&request());
    assert!(pinned.is_ok());
    let plan = pinned.expect("valid request pins a plan");
    let deadline = evaluation_end_deadline(&plan, 3);
    assert_eq!(
        deadline,
        UNIX_EPOCH + Duration::from_secs(1_000 + 21_600 + 172_800)
    );
}

#[test]
fn a3_eval_plan_end_deadline_boundary() {
    let pinned = plan(&request());
    assert!(pinned.is_ok());
    let plan = pinned.expect("valid request pins a plan");
    let far = evaluation_end_deadline(&plan, u64::MAX);
    assert!(far >= plan.accepted_at);
    assert!(far > plan.accepted_at + Duration::from_secs(172_800));
    let mut near = plan;
    let mut lo: u64 = 0;
    let mut hi: u64 = u64::MAX;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if UNIX_EPOCH.checked_add(Duration::from_secs(mid)).is_some() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    assert!(lo > 1);
    near.accepted_at = UNIX_EPOCH + Duration::from_secs(lo - 1);
    let capped = evaluation_end_deadline(&near, u64::MAX);
    assert!(capped >= near.accepted_at);
    assert!(capped.checked_add(Duration::from_nanos(100)).is_none());
    assert!(capped >= UNIX_EPOCH + Duration::from_secs(lo));
}

#[test]
fn t04_eval_plan_null_limits() {
    assert_eq!(pair_deadline_minutes(), 120);
    let pinned = plan(&request());
    assert!(pinned.is_ok());
    let plan = pinned.expect("valid request pins a plan");
    assert_eq!(plan.pair_deadline, Duration::from_secs(7_200));
    let deadline = evaluation_end_deadline(&plan, 0);
    assert_eq!(deadline, UNIX_EPOCH + Duration::from_secs(1_000 + 172_800));
}
