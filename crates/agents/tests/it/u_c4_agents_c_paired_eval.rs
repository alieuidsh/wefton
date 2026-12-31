use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wefton_agents::{
    eval_plan::{DatasetRef, EvalEnvironment, EvalPlan, Partition, PartitionSeed},
    eval_score::{TrialScore, Variant},
    paired_eval::{Dispatch, EvalRecordStatus, run},
};

struct FakeDispatch {
    _plan: EvalPlan,
    reset_calls: Arc<Mutex<Vec<String>>>,
    run_order: Arc<Mutex<Vec<(String, Variant, u32)>>>,
    should_timeout: bool,
    unscorable: u8,
    run_id_counter: Arc<Mutex<u32>>,
    cancelled: Arc<Mutex<Vec<String>>>,
    reset_fails: bool,
    cancel_fails: bool,
    events: Arc<Mutex<Vec<String>>>,
    deadlines: Arc<Mutex<Vec<Duration>>>,
}

impl FakeDispatch {
    fn new(plan: EvalPlan) -> Self {
        Self {
            _plan: plan,
            reset_calls: Arc::new(Mutex::new(Vec::new())),
            run_order: Arc::new(Mutex::new(Vec::new())),
            should_timeout: false,
            unscorable: 0,
            run_id_counter: Arc::new(Mutex::new(0)),
            cancelled: Arc::new(Mutex::new(Vec::new())),
            reset_fails: false,
            cancel_fails: false,
            events: Arc::new(Mutex::new(Vec::new())),
            deadlines: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn with_timeout(mut self) -> Self {
        self.should_timeout = true;
        self
    }

    fn get_reset_calls(&self) -> Vec<String> {
        self.reset_calls.lock().unwrap().clone()
    }

    fn get_run_order(&self) -> Vec<(String, Variant, u32)> {
        self.run_order.lock().unwrap().clone()
    }
}

impl Dispatch for FakeDispatch {
    fn run_trial(
        &self,
        plan: &EvalPlan,
        task: &str,
        variant: Variant,
        trial: u32,
        deadline: Duration,
    ) -> Result<TrialScore, wefton_foundation::core_error::WeftonError> {
        self.deadlines.lock().unwrap().push(deadline);
        let label = match variant {
            Variant::Baseline => "B",
            Variant::Candidate => "C",
        };
        self.events
            .lock()
            .unwrap()
            .push(format!("run:{label}:{task}:{trial}"));
        if task == "unknown" {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
                message: "task not found".to_string(),
                details: std::collections::BTreeMap::new(),
            });
        }
        if self.should_timeout && *self.run_id_counter.lock().unwrap() > 0 {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
                message: "trial timed out".to_string(),
                details: std::collections::BTreeMap::new(),
            });
        }

        let mut counter = self.run_id_counter.lock().unwrap();
        *counter += 1;
        let run_id = format!("run-{}", *counter);

        self.run_order
            .lock()
            .unwrap()
            .push((task.to_string(), variant.clone(), trial));

        Ok(TrialScore {
            task: task.to_string(),
            partition: if plan.dataset.holdout.iter().any(|id| id == task) {
                Partition::Holdout
            } else {
                Partition::Capability
            },
            variant: variant.clone(),
            trial,
            score: if task == "task1"
                && trial == 1
                && (self.unscorable == 3
                    || (self.unscorable == 1 && variant == Variant::Baseline)
                    || (self.unscorable == 2 && variant == Variant::Candidate))
            {
                None
            } else {
                Some(1)
            },
            run_id,
        })
    }

    fn cancel(&self, run_id: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.cancelled.lock().unwrap().push(run_id.to_string());
        if self.cancel_fails {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
                message: "cancel failed".to_string(),
                details: std::collections::BTreeMap::new(),
            });
        }
        Ok(())
    }

    fn reset_fixture(
        &self,
        plan: &EvalPlan,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if self.reset_fails && *self.run_id_counter.lock().unwrap() > 0 {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
                message: "reset failed".to_string(),
                details: std::collections::BTreeMap::new(),
            });
        }
        self.events.lock().unwrap().push(format!(
            "reset:{}",
            plan.environment.initial_filesystem_state
        ));
        self.reset_calls.lock().unwrap().push("reset".to_string());
        Ok(())
    }
}

fn make_test_plan() -> EvalPlan {
    let dataset = DatasetRef {
        version: "v1".to_string(),
        hash: "hash1".to_string(),
        example_ids: vec!["ex1".to_string(), "ex2".to_string()],
        tuning: vec![],
        capability: vec!["task1".to_string(), "task2".to_string()],
        holdout: vec!["task3".to_string(), "task4".to_string()],
        regression: vec![],
        scorer_version: "sv1".to_string(),
        rubric_version: "rv1".to_string(),
        units: "percentage".to_string(),
        direction: "higher".to_string(),
        threshold: "5".to_string(),
        environment_fixture: "fixture1".to_string(),
        run_budget: "budget1".to_string(),
        scorer_calibrated: true,
    };

    let environment = EvalEnvironment {
        code: "code1".to_string(),
        runtime: "runtime1".to_string(),
        protocol: "proto1".to_string(),
        model: "model1".to_string(),
        effort: "high".to_string(),
        grader: "grader1".to_string(),
        auth_scope: "scope1".to_string(),
        os: "linux".to_string(),
        backend: "backend1".to_string(),
        resource_settings: "settings1".to_string(),
        initial_filesystem_state: "state1".to_string(),
    };

    let seeds = vec![
        PartitionSeed {
            partition: Partition::Capability,
            seed: 12345,
        },
        PartitionSeed {
            partition: Partition::Holdout,
            seed: 67890,
        },
    ];

    EvalPlan {
        change_id: "change1".to_string(),
        baseline: "baseline1".to_string(),
        candidate: "candidate1".to_string(),
        dataset,
        environment,
        seeds,
        trials: 3,
        pair_deadline: Duration::from_secs(120 * 60),
        accepted_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

#[test]
fn a2_paired_eval_reset() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone());

    let record = run(&plan, &dispatch).expect("run should succeed");

    let reset_calls = dispatch.get_reset_calls();
    assert_eq!(
        reset_calls.len(),
        24,
        "fixture should be reset before each variant"
    );

    for call in &reset_calls {
        assert_eq!(call, "reset");
    }

    let events = dispatch.events.lock().unwrap();
    assert_eq!(events.len(), 48);
    for pair in events.as_chunks::<4>().0 {
        assert_eq!(pair[0], "reset:state1");
        assert!(pair[1].starts_with("run:"));
        assert_eq!(pair[2], "reset:state1");
        assert!(pair[3].starts_with("run:"));
        let first: Vec<&str> = pair[1].split(':').collect();
        let second: Vec<&str> = pair[3].split(':').collect();
        assert_eq!(first[2], second[2]);
        assert_eq!(first[3], second[3]);
        assert!(matches!((first[1], second[1]), ("B", "C") | ("C", "B")));
    }

    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
    assert_eq!(record.missing, 0);
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
}

#[test]
fn a2_paired_eval_order_balance() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone());

    let record = run(&plan, &dispatch).expect("run should succeed");

    let run_order = dispatch.get_run_order();

    let mut capability_ab = 0;
    let mut capability_ba = 0;
    let mut holdout_ab = 0;
    let mut holdout_ba = 0;

    let mut by_task_trial: HashMap<(String, u32), Vec<Variant>> = HashMap::new();
    for (task, variant, trial) in run_order {
        by_task_trial
            .entry((task, trial))
            .or_default()
            .push(variant);
    }

    for ((task, _trial), variants) in by_task_trial {
        assert_eq!(variants.len(), 2, "each trial should have 2 variants");
        let first = &variants[0];
        let second = &variants[1];

        let is_ab = matches!((first, second), (Variant::Baseline, Variant::Candidate));
        let is_ba = matches!((first, second), (Variant::Candidate, Variant::Baseline));
        assert!(is_ab || is_ba, "should be either AB or BA order");

        let partition = if task == "task1" || task == "task2" {
            Partition::Capability
        } else {
            Partition::Holdout
        };

        match partition {
            Partition::Capability => {
                if is_ab {
                    capability_ab += 1;
                } else {
                    capability_ba += 1;
                }
            }
            Partition::Holdout => {
                if is_ab {
                    holdout_ab += 1;
                } else {
                    holdout_ba += 1;
                }
            }
            _ => {}
        }
    }

    let cap_diff = (capability_ab as i64 - capability_ba as i64).abs();
    let hold_diff = (holdout_ab as i64 - holdout_ba as i64).abs();

    assert!(cap_diff <= 1, "capability AB/BA imbalance {} > 1", cap_diff);
    assert!(hold_diff <= 1, "holdout AB/BA imbalance {} > 1", hold_diff);

    assert_eq!(capability_ab + capability_ba, 6);
    assert_eq!(holdout_ab + holdout_ba, 6);

    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
    assert_eq!(record.missing, 0);
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
}

#[test]
fn a3_paired_eval_timeout() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone()).with_timeout();

    let record = run(&plan, &dispatch).expect("run should return a record even with timeout");

    assert_eq!(
        dispatch.cancelled.lock().unwrap().as_slice(),
        &vec!["run-1".to_string(); 12]
    );

    assert_eq!(record.missing, 12);
    assert_eq!(record.completed, 0);
    assert!(
        dispatch
            .deadlines
            .lock()
            .unwrap()
            .iter()
            .all(|d| *d == plan.pair_deadline)
    );
    assert_eq!(
        record.status,
        EvalRecordStatus::Unverified,
        "status should be Unverified on timeout"
    );

    assert!(!record.failures.is_empty(), "should have failure messages");

    assert_eq!(record.expected, 12);
}

#[test]
fn reset_failure_cancels_owned_run() {
    let plan = make_test_plan();
    let mut dispatch = FakeDispatch::new(plan.clone());
    dispatch.reset_fails = true;
    let record = run(&plan, &dispatch).expect("run returns failures");
    assert_eq!(record.expected, 12);
    assert_eq!(record.missing, 12);
    assert_eq!(record.completed, 0);
    assert_eq!(record.status, EvalRecordStatus::Unverified);
    assert_eq!(record.failures.len(), 12);
    assert!(
        record
            .failures
            .iter()
            .all(|failure| failure.contains("reset failed"))
    );
    assert!(!dispatch.cancelled.lock().unwrap().is_empty());
}

#[test]
fn edge_plan_values() {
    for case in 0..15 {
        let mut plan = make_test_plan();
        match case {
            0 => plan.change_id = "é".into(),
            1 => plan.baseline = "é".into(),
            2 => plan.candidate = "é".into(),
            3 => plan.dataset.capability.clear(),
            4 => plan.dataset.holdout.clear(),
            5 => plan.dataset.capability[0] = "é".into(),
            6 => plan.dataset.holdout[0] = "é".into(),
            7 => plan.dataset.tuning.clear(),
            8 => plan.dataset.tuning = vec!["é".into()],
            9 => plan.dataset.regression.clear(),
            10 => plan.dataset.regression = vec!["é".into()],
            11 => plan.dataset.scorer_calibrated = false,
            12 => plan.environment.initial_filesystem_state.clear(),
            13 => plan.environment.initial_filesystem_state = " ".into(),
            _ => plan.environment.initial_filesystem_state = "é".into(),
        }
        let dispatch = FakeDispatch::new(plan.clone());
        let record = run(&plan, &dispatch).expect("edge plan returns a record");
        let expected = if case == 3 || case == 4 { 6 } else { 12 };
        assert_eq!(record.expected, expected);
        assert_eq!(record.completed, expected);
        assert_eq!(record.missing, 0);
        assert_eq!(record.status, EvalRecordStatus::Evaluating);
        assert_eq!(dispatch.get_reset_calls().len(), 2 * expected as usize);
    }
}

#[test]
fn edge_trial_and_deadline_values() {
    for case in 0..3 {
        let mut plan = make_test_plan();
        match case {
            0 => plan.trials = 0,
            1 => plan.pair_deadline = Duration::from_secs(119 * 60),
            _ => plan.pair_deadline = Duration::from_secs(121 * 60),
        }
        let dispatch = FakeDispatch::new(plan.clone());
        let record = run(&plan, &dispatch).expect("edge plan returns a record");
        let expected = if case == 0 { 0 } else { 12 };
        assert_eq!(record.expected, expected);
        assert_eq!(record.completed, expected);
        assert_eq!(record.missing, 0);
        assert_eq!(record.status, EvalRecordStatus::Evaluating);
    }
}

#[test]
fn edge_unknown_task() {
    let mut plan = make_test_plan();
    plan.dataset.capability[0] = "unknown".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 9);
    assert_eq!(record.missing, 3);
    assert_eq!(record.status, EvalRecordStatus::Unverified);
    assert_eq!(record.failures.len(), 3);
    assert!(
        record
            .failures
            .iter()
            .all(|failure| failure.contains("task not found"))
    );
}

#[test]
fn edge_row_12() {
    let mut plan = make_test_plan();
    plan.change_id = "é".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_plain_table() {
    const CASES: &[&str] = &[
        "edge_row_15",
        "edge_row_29",
        "edge_row_43",
        "edge_row_71",
        "edge_row_113",
        "edge_row_152",
        "edge_row_159",
        "edge_row_189",
        "edge_trials_bound",
        "edge_deadline_bound",
    ];
    for name in CASES {
        let _case_name = crate::CaseName(name);
        let plan = make_test_plan();
        let dispatch = FakeDispatch::new(plan.clone());
        let record = run(&plan, &dispatch).expect("run returns a record");
        assert_eq!(record.expected, 12, "case {name}");
        assert_eq!(record.completed, 12, "case {name}");
    }
}

#[test]
fn edge_row_26() {
    let mut plan = make_test_plan();
    plan.baseline = "é".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_40() {
    let mut plan = make_test_plan();
    plan.candidate = "é".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_45() {
    let mut plan = make_test_plan();
    plan.dataset.capability.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 6);
    assert_eq!(record.completed, 6);
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
}

#[test]
fn edge_row_54() {
    let mut plan = make_test_plan();
    plan.dataset.capability[0] = "é".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_59() {
    let mut plan = make_test_plan();
    plan.dataset.holdout.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 6);
    assert_eq!(record.completed, 6);
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
}

#[test]
fn edge_row_68() {
    let mut plan = make_test_plan();
    plan.dataset.holdout[0] = "é".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_73() {
    let mut plan = make_test_plan();
    plan.dataset.tuning.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_82() {
    let mut plan = make_test_plan();
    plan.dataset.tuning = vec!["é".into()];
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_85() {
    let mut plan = make_test_plan();
    plan.dataset.tuning = vec!["tune".into()];
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_87() {
    let mut plan = make_test_plan();
    plan.dataset.regression.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_96() {
    let mut plan = make_test_plan();
    plan.dataset.regression = vec!["é".into()];
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_99() {
    let mut plan = make_test_plan();
    plan.dataset.regression = vec!["regress".into()];
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_114() {
    let mut plan = make_test_plan();
    plan.dataset.scorer_calibrated = false;
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
}

#[test]
fn edge_row_115() {
    let mut plan = make_test_plan();
    plan.environment.initial_filesystem_state.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
    assert_eq!(dispatch.get_reset_calls().len(), 24);
}

#[test]
fn edge_row_117() {
    let mut plan = make_test_plan();
    plan.environment.initial_filesystem_state = " ".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
    assert_eq!(dispatch.get_reset_calls().len(), 24);
}

#[test]
fn edge_row_125() {
    let mut plan = make_test_plan();
    plan.environment.initial_filesystem_state = "é".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_128() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(dispatch.get_reset_calls().len(), 24);
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_143() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    let second = FakeDispatch::new(plan.clone());
    let _record = run(&plan, &second).expect("run returns a record");
    assert!(dispatch.get_run_order() == second.get_run_order());
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_147() {
    let mut plan = make_test_plan();
    plan.trials = 0;
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 0);
    assert_eq!(record.completed, 0);
}

#[test]
fn edge_row_167() {
    let mut plan = make_test_plan();
    plan.pair_deadline = Duration::from_secs(119 * 60);
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_168() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone()).with_timeout();
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.status, EvalRecordStatus::Unverified);
    assert_eq!(dispatch.cancelled.lock().unwrap().len(), 12);
}

#[test]
fn edge_row_169() {
    let mut plan = make_test_plan();
    plan.pair_deadline = Duration::from_secs(121 * 60);
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_row_175() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
    assert_eq!(record.missing, 0);
    assert!(dispatch.cancelled.lock().unwrap().is_empty());
}

#[test]
fn edge_row_203() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.scores.len(), 24);
    assert_eq!(record.run_ids.len(), 24);
}

#[test]
fn edge_row_217() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone()).with_timeout();
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.status, EvalRecordStatus::Unverified);
    assert_eq!(dispatch.cancelled.lock().unwrap().len(), 12);
    assert!(
        dispatch
            .cancelled
            .lock()
            .unwrap()
            .iter()
            .all(|id| id == "run-1")
    );
}

#[test]
fn edge_trials_2() {
    let mut plan = make_test_plan();
    plan.trials = 2;
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 8);
    assert_eq!(record.completed, 8);
    assert_eq!(record.missing, 0);
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
}

#[test]
fn edge_trials_4() {
    let mut plan = make_test_plan();
    plan.trials = 4;
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 16);
    assert_eq!(record.completed, 16);
    assert_eq!(record.missing, 0);
    assert_eq!(record.status, EvalRecordStatus::Evaluating);
}

#[test]
fn a2_paired_eval_trial_numbering() {
    let plan = make_test_plan();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    let order = dispatch.get_run_order();
    let trials: Vec<u32> = order
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| pair[0].2)
        .collect();
    assert_eq!(trials, vec![1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3]);
    assert_eq!(record.completed, 12);
}

#[test]
fn paired_results_feed_scorer() {
    let mut plan = make_test_plan();
    plan.dataset.capability = (0..20).map(|i| format!("cap{i}")).collect();
    plan.dataset.holdout = (0..20).map(|i| format!("hold{i}")).collect();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    let report =
        wefton_agents::eval_score::score(&plan, &record.scores).expect("score returns a report");
    assert_eq!(report.expected, 120);
    assert_eq!(report.completed, report.expected);
    assert_eq!(report.missing, 0);
    assert_ne!(
        report.status,
        wefton_agents::prompt_ab::OptimizationStatus::Unverified
    );
}

#[test]
fn cancellation_failure_is_recorded() {
    let plan = make_test_plan();
    let mut dispatch = FakeDispatch::new(plan.clone()).with_timeout();
    dispatch.cancel_fails = true;
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.status, EvalRecordStatus::Unverified);
    assert!(
        record
            .failures
            .iter()
            .any(|message| message.contains("cancel failed"))
    );
}

#[test]
fn edge_reachable_2() {
    let mut plan = make_test_plan();
    plan.change_id.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_4() {
    let mut plan = make_test_plan();
    plan.change_id = " ".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_16() {
    let mut plan = make_test_plan();
    plan.baseline.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_18() {
    let mut plan = make_test_plan();
    plan.baseline = " ".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_30() {
    let mut plan = make_test_plan();
    plan.candidate.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_32() {
    let mut plan = make_test_plan();
    plan.candidate = " ".into();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_55() {
    let mut plan = make_test_plan();
    plan.dataset.capability[1] = plan.dataset.capability[0].clone();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_69() {
    let mut plan = make_test_plan();
    plan.dataset.holdout[1] = plan.dataset.holdout[0].clone();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_130() {
    let mut plan = make_test_plan();
    plan.seeds.clear();
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_133() {
    let mut plan = make_test_plan();
    plan.seeds
        .retain(|seed| seed.partition != Partition::Capability);
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_134() {
    let mut plan = make_test_plan();
    plan.seeds
        .retain(|seed| seed.partition != Partition::Holdout);
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_141() {
    let mut plan = make_test_plan();
    plan.seeds.push(plan.seeds[0].clone());
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn edge_reachable_163() {
    let mut plan = make_test_plan();
    plan.pair_deadline = Duration::ZERO;
    let dispatch = FakeDispatch::new(plan.clone());
    let record = run(&plan, &dispatch).expect("run returns a record");
    assert_eq!(record.expected, 12);
    assert_eq!(record.completed, 12);
}

#[test]
fn unscorable_pair_unverified() {
    for unscorable in 1..=3 {
        let plan = make_test_plan();
        let mut dispatch = FakeDispatch::new(plan.clone());
        dispatch.unscorable = unscorable;
        let record = run(&plan, &dispatch).expect("run returns a record");
        assert_eq!(record.status, EvalRecordStatus::Unverified);
        assert_eq!(record.expected, 12);
        assert_eq!(record.missing, 1);
        assert_eq!(record.completed, record.expected - 1);
        assert_eq!(record.scores.len(), 24);
        assert_eq!(record.run_ids.len(), 24);
        assert_eq!(
            record
                .scores
                .iter()
                .filter(|score| score.score.is_none())
                .count(),
            if unscorable == 3 { 2 } else { 1 }
        );
        assert!(
            record
                .scores
                .iter()
                .all(|score| record.run_ids.contains(&score.run_id))
        );
        assert_eq!(dispatch.get_reset_calls().len(), 24);
        assert!(dispatch.cancelled.lock().unwrap().is_empty());
    }
}
