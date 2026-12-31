use wefton_agents::eval_plan::{DatasetRef, EvalEnvironment, EvalPlan, Partition, PartitionSeed};
use wefton_agents::eval_score::{
    TrialScore, Variant, bootstrap_interval, bootstrap_resamples, min_gain_points, score,
};
use wefton_agents::prompt_ab::{OptimizationReason, OptimizationStatus};

fn make_tasks(n: usize, prefix: &str) -> Vec<String> {
    (0..n).map(|i| format!("{}{}", prefix, i)).collect()
}

fn valid_plan() -> EvalPlan {
    let cap = make_tasks(20, "cap");
    let hold = make_tasks(20, "hold");
    EvalPlan {
        change_id: "c1".to_string(),
        baseline: "base".to_string(),
        candidate: "cand".to_string(),
        dataset: DatasetRef {
            version: "v1".to_string(),
            hash: "h".to_string(),
            example_ids: vec![],
            tuning: vec![],
            capability: cap,
            holdout: hold,
            regression: vec![],
            scorer_version: "sv".to_string(),
            rubric_version: "rv".to_string(),
            units: "points".to_string(),
            direction: "higher".to_string(),
            threshold: "5".to_string(),
            environment_fixture: "fx".to_string(),
            run_budget: "b".to_string(),
            scorer_calibrated: true,
        },
        environment: EvalEnvironment {
            code: "code".to_string(),
            runtime: "rt".to_string(),
            protocol: "proto".to_string(),
            model: "m".to_string(),
            effort: "e".to_string(),
            grader: "g".to_string(),
            auth_scope: "a".to_string(),
            os: "linux".to_string(),
            backend: "be".to_string(),
            resource_settings: "rs".to_string(),
            initial_filesystem_state: "ifs".to_string(),
        },
        seeds: vec![
            PartitionSeed {
                partition: Partition::Capability,
                seed: 1,
            },
            PartitionSeed {
                partition: Partition::Holdout,
                seed: 2,
            },
        ],
        trials: 3,
        pair_deadline: std::time::Duration::from_secs(7200),
        accepted_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

fn uniform_trials(plan: &EvalPlan) -> Vec<TrialScore> {
    let mut trials = vec![];
    let mut all_tasks: Vec<(String, Partition)> = vec![];
    for t in &plan.dataset.capability {
        all_tasks.push((t.clone(), Partition::Capability));
    }
    for t in &plan.dataset.holdout {
        all_tasks.push((t.clone(), Partition::Holdout));
    }
    for t in &plan.dataset.regression {
        all_tasks.push((t.clone(), Partition::Regression));
    }
    for (task, part) in &all_tasks {
        for trial in 1..=3u32 {
            trials.push(TrialScore {
                task: task.clone(),
                partition: part.clone(),
                variant: Variant::Baseline,
                trial,
                score: Some(0),
                run_id: format!("r{}b{}", task, trial),
            });
            trials.push(TrialScore {
                task: task.clone(),
                partition: part.clone(),
                variant: Variant::Candidate,
                trial,
                score: Some(1),
                run_id: format!("r{}c{}", task, trial),
            });
        }
    }
    trials
}

#[test]
fn a2_eval_score_resamples() {
    assert_eq!(bootstrap_resamples(), 10000);
}

#[test]
fn a2_eval_score_min_gain() {
    assert_eq!(min_gain_points(), 5.0);
}

#[test]
fn a2_eval_score_missing_pair() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    trials.retain(|t| !(t.task == "cap0" && t.trial == 1));
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::IncompletePairs));
    assert_eq!(report.expected, 120);
    assert_eq!(report.completed, 119);
    assert_eq!(report.missing, 1);
}

#[test]
fn a3_eval_score_insufficient() {
    let mut plan = valid_plan();
    plan.dataset.capability = make_tasks(19, "cap");
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::InsufficientData));
}

#[test]
fn t04_eval_score_uniform() {
    let plan = valid_plan();
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::ReviewPending);
    assert_eq!(report.partitions.len(), 2);
    for p in &report.partitions {
        assert_eq!(p.delta, 100.0);
        assert_eq!(p.interval, (100.0, 100.0));
    }
}

#[test]
fn t04_eval_score_zero_gain() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if plan.dataset.holdout.contains(&t.task) && t.variant == Variant::Candidate {
            t.score = Some(0);
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn t04_eval_score_nineteen() {
    let mut plan = valid_plan();
    plan.dataset.capability = make_tasks(19, "cap");
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::InsufficientData));
}

#[test]
fn t04_eval_score_hung() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    if let Some(t) = trials
        .iter_mut()
        .find(|t| t.task == "cap0" && t.trial == 1 && t.variant == Variant::Candidate)
    {
        t.score = None;
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::IncompletePairs));
}

#[test]
fn incomplete_pairs_table() {
    const CASES: &[(&str, &str, u32)] = &[
        ("t04_eval_score_cancelled", "cap0", 2),
        ("t04_eval_score_missing", "hold0", 1),
        ("a2_eval_score_start_failure", "cap3", 3),
    ];
    for (name, task, trial) in CASES {
        let _case_name = crate::CaseName(name);
        let plan = valid_plan();
        let mut trials = uniform_trials(&plan);
        trials.retain(|t| !(t.task == *task && t.trial == *trial));
        let report = score(&plan, &trials).unwrap();
        assert_eq!(report.status, OptimizationStatus::Unverified, "case {name}");
        assert_eq!(
            report.reason,
            Some(OptimizationReason::IncompletePairs),
            "case {name}"
        );
    }
}

#[test]
fn a2_eval_score_majority() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if t.task == "cap1" && t.variant == Variant::Baseline {
            if t.trial == 1 {
                t.score = Some(0);
            } else {
                t.score = Some(1);
            }
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::ReviewPending);
}

#[test]
fn a2_eval_score_regression() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if t.task == "cap2" {
            if t.variant == Variant::Baseline {
                t.score = Some(1);
            } else {
                t.score = Some(0);
            }
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn a2_eval_score_lower_bound() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if plan.dataset.capability.contains(&t.task) && t.variant == Variant::Candidate {
            t.score = Some(0);
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn a2_eval_score_low_gain() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if plan.dataset.capability.contains(&t.task) {
            t.score = Some(0);
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn a2_eval_score_unscorable() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    if let Some(t) = trials
        .iter_mut()
        .find(|t| t.task == "cap4" && t.trial == 1 && t.variant == Variant::Baseline)
    {
        t.score = None;
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::IncompletePairs));
}

#[test]
fn a2_eval_score_holdout_regression() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if t.task == "hold5" {
            if t.variant == Variant::Baseline {
                t.score = Some(1);
            } else {
                t.score = Some(0);
            }
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn a2_eval_score_holdout_lower_bound() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if plan.dataset.holdout.contains(&t.task) && t.variant == Variant::Candidate {
            t.score = Some(0);
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn a2_eval_score_holdout_low_gain() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if plan.dataset.holdout.contains(&t.task) {
            t.score = Some(0);
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn a3_eval_score_nineteen_holdout() {
    let mut plan = valid_plan();
    plan.dataset.holdout = make_tasks(19, "hold");
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::InsufficientData));
}

#[test]
fn t04_eval_score_disagreeing_grades() {
    let plan = valid_plan();
    let mut trials = uniform_trials(&plan);
    if let Some(t) = trials
        .iter_mut()
        .find(|t| t.task == "cap5" && t.trial == 1 && t.variant == Variant::Candidate)
    {
        t.score = None;
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::IncompletePairs));
}

#[test]
fn a2_eval_score_bootstrap_uniform() {
    let interval = bootstrap_interval(&[100.0; 5], 42);
    assert_eq!(interval, (100.0, 100.0));
}

#[test]
fn a2_eval_score_regression_set() {
    let mut plan = valid_plan();
    plan.dataset.regression = make_tasks(5, "reg");
    let mut trials = uniform_trials(&plan);
    for t in trials.iter_mut() {
        if t.task == "reg0" {
            if t.variant == Variant::Baseline {
                t.score = Some(1);
            } else {
                t.score = Some(0);
            }
        }
    }
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::NoGain);
}

#[test]
fn a2_eval_score_missing_threshold() {
    let mut plan = valid_plan();
    plan.dataset.threshold = "".to_string();
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
}

#[test]
fn a3_eval_score_pass() {
    let plan = valid_plan();
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::ReviewPending);
}

#[test]
fn a2_eval_score_tuning_empty() {
    let plan = valid_plan();
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::ReviewPending);
}

#[test]
fn a2_eval_score_five_points() {
    let plan = valid_plan();
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert!(!report.partitions.is_empty());
    for p in &report.partitions {
        assert!(p.delta >= 5.0);
    }
}

#[test]
fn a2_eval_score_uncalibrated() {
    let mut plan = valid_plan();
    plan.dataset.scorer_calibrated = false;
    let trials = uniform_trials(&plan);
    let report = score(&plan, &trials).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
}

#[test]
fn edge_score_trials_empty() {
    let plan = valid_plan();
    let report = score(&plan, &[]).unwrap();
    assert_eq!(report.status, OptimizationStatus::Unverified);
    assert_eq!(report.reason, Some(OptimizationReason::IncompletePairs));
    assert_eq!(report.missing, report.expected);
}

#[test]
fn edge_bootstrap_empty() {
    assert_eq!(bootstrap_interval(&[], 7), (0.0, 0.0));
}

#[test]
fn edge_bootstrap_seed_zero() {
    assert_eq!(bootstrap_interval(&[100.0], 0), (100.0, 100.0));
}

#[test]
fn edge_bootstrap_seed_one() {
    let (lo, hi) = bootstrap_interval(&[100.0, 50.0], 1);
    assert!(lo <= hi);
}
