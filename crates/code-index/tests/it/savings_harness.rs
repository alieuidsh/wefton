//! ACCEPTANCE: savings_harness.
//! Verifies the paired A/B savings experiment harness against the shipped 3-task smoke set,
//! checks the JSON report schema, summary table output, pairing & even/odd alternation,
//! `UsageLedgerDriver`, Arm C default-off refusal, and proves each of the four Spec §9 pass
//! rules independently flips from PASS to FAIL on crafted inputs.

use std::path::Path;

use wefton_code_index::savings::{
    ExperimentArm, PassRuleThresholds, TaskSetFile, TrialRecord, TrialUsageMetrics,
    alternating_arm_order, evaluate_trials, run_experiment, write_experiment_outputs,
};
use wefton_code_index::savings_drivers::{LocalSmokeDriver, UsageLedgerDriver};

use crate::support::ScratchDir;

fn smoke_task_set_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/smoke_task_set.json")
}

fn rule_passed(report: &wefton_code_index::savings::ExperimentReport, id: &str) -> bool {
    report
        .pass_rules
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("missing rule {id}"))
        .passed
}

fn synthetic_baseline_trials(task_set: &TaskSetFile) -> Vec<TrialRecord> {
    let mut out = Vec::new();
    for task in &task_set.tasks {
        for trial_index in 0..task_set.trials_per_task {
            let order = alternating_arm_order(&task_set.arms, trial_index);
            for (slot, &arm) in order.iter().enumerate() {
                let metrics = match arm {
                    ExperimentArm::A => TrialUsageMetrics {
                        turns: 6,
                        tool_calls: 12,
                        wrong_tool_calls: 0,
                        tool_error_calls: 0,
                        input_tokens: 10_000,
                        output_tokens: 1_000,
                        cached_tokens: 2_000,
                        wall_ms: 4_000,
                        passed: true,
                        usage_record_source: "wefton_usage_record".into(),
                    },
                    ExperimentArm::B | ExperimentArm::C => TrialUsageMetrics {
                        turns: 3,
                        tool_calls: 4,
                        wrong_tool_calls: 0,
                        tool_error_calls: 0,
                        input_tokens: 5_000,
                        output_tokens: 800,
                        cached_tokens: 1_500,
                        wall_ms: 3_200,
                        passed: true,
                        usage_record_source: "wefton_usage_record".into(),
                    },
                };
                out.push(TrialRecord {
                    task_id: task.id.clone(),
                    task_kind: task.kind,
                    trial_index,
                    arm,
                    execution_slot: slot,
                    pair_order: order.clone(),
                    runtime: task_set.runtime.clone(),
                    model: task_set.model.clone(),
                    effort: task_set.effort.clone(),
                    prompt: task.prompt.clone(),
                    space_image: task_set.space_image.clone(),
                    metrics,
                });
            }
        }
    }
    out
}

#[test]
fn savings_harness_smoke_run_schema_alternation_and_four_pass_rule_flips() {
    let tmp = ScratchDir::new("ci11-savings");
    let task_set = TaskSetFile::load_from_path(&smoke_task_set_path()).expect("load smoke set");
    assert!(task_set.is_smoke_set);
    assert_eq!(task_set.tasks.len(), 3);
    assert_eq!(task_set.trials_per_task, 5);

    // 1. Run the 3-task smoke set offline through the real experiment driver (`LocalSmokeDriver`).
    let mut driver = LocalSmokeDriver::prepare(&tmp.path).expect("prepare smoke driver");
    let thresholds = PassRuleThresholds::default();
    let report = run_experiment(&task_set, &mut driver, &thresholds).expect("run smoke experiment");

    // Plain V1 disclaimer must be present and `v1_pass_rule_evaluated` must stay false on smoke set.
    assert!(!report.v1_pass_rule_evaluated);
    assert!(
        report.v1_notice.contains("NOT been evaluated"),
        "report must plainly state V1 pass rule is not evaluated: {}",
        report.v1_notice
    );
    assert_eq!(report.trials.len(), 3 * 5 * 2);
    assert_eq!(report.per_task.len(), 3);
    assert_eq!(report.pass_rules.len(), 4);

    // Verify exact pairing and even/odd alternation across every trial.
    for task in &task_set.tasks {
        for trial_idx in 0..5 {
            let pair: Vec<&TrialRecord> = report
                .trials
                .iter()
                .filter(|r| r.task_id == task.id && r.trial_index == trial_idx)
                .collect();
            assert_eq!(pair.len(), 2);
            let expected = if trial_idx % 2 == 0 {
                vec![ExperimentArm::A, ExperimentArm::B]
            } else {
                vec![ExperimentArm::B, ExperimentArm::A]
            };
            assert_eq!(pair[0].pair_order, expected);
            assert_eq!(pair[1].pair_order, expected);
            assert_eq!(pair[0].execution_slot, 0);
            assert_eq!(pair[1].execution_slot, 1);
            assert_eq!(pair[0].arm, expected[0]);
            assert_eq!(pair[1].arm, expected[1]);
            assert_eq!(pair[0].runtime, pair[1].runtime);
            assert_eq!(pair[0].model, pair[1].model);
            assert_eq!(pair[0].effort, pair[1].effort);
            assert_eq!(pair[0].prompt, pair[1].prompt);
            assert_eq!(pair[0].space_image, pair[1].space_image);
        }
    }

    // Write JSON + table outputs and validate schema.
    let out_json = tmp.path.join("out/smoke_report.json");
    let out_table = tmp.path.join("out/smoke_table.md");
    write_experiment_outputs(&report, &out_json, &out_table).expect("write outputs");
    let parsed_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out_json).unwrap()).expect("valid JSON");
    assert_eq!(parsed_json["schema_version"], "code-index-experiment:1");
    assert_eq!(parsed_json["v1_pass_rule_evaluated"], false);
    assert_eq!(parsed_json["pass_rules"].as_array().unwrap().len(), 4);
    assert_eq!(parsed_json["trials"].as_array().unwrap().len(), 30);

    let table = std::fs::read_to_string(&out_table).unwrap();
    assert!(table.contains("V1 Pass Rule Evaluated:** `false`"));
    assert!(table.contains("smoke-loc-01"));
    assert!(table.contains("smoke-imp-02"));
    assert!(table.contains("smoke-edt-03"));
    assert!(table.contains("OVERALL"));
    assert!(table.contains("rule_1_median_token_reduction"));
    assert!(table.contains("rule_4_paired_sample_and_alternation"));

    // 2. Verify all 4 Spec §9 pass rules pass on a healthy paired baseline, then verify EACH
    //    individual rule flips to FAIL independently on crafted inputs.
    let healthy_trials = synthetic_baseline_trials(&task_set);
    let healthy = evaluate_trials(&task_set, healthy_trials.clone(), &thresholds);
    assert!(healthy.all_rules_passed, "baseline must pass all 4 rules");

    // Flip Rule 1 only (token reduction < 20%: B uses 10,000 vs A 11,000 = 9.1%).
    let mut r1_trials = healthy_trials.clone();
    for rec in &mut r1_trials {
        if rec.arm == ExperimentArm::B {
            rec.metrics.input_tokens = 9_200;
            rec.metrics.output_tokens = 800;
        }
    }
    let r1 = evaluate_trials(&task_set, r1_trials, &thresholds);
    assert!(!rule_passed(&r1, "rule_1_median_token_reduction"));
    assert!(rule_passed(&r1, "rule_2_no_pass_rate_regression"));
    assert!(rule_passed(&r1, "rule_3_no_wall_time_regression"));
    assert!(rule_passed(&r1, "rule_4_paired_sample_and_alternation"));
    assert!(!r1.all_rules_passed);

    // Flip Rule 2 only (Arm B pass rate regresses below Arm A).
    let mut r2_trials = healthy_trials.clone();
    if let Some(first_b) = r2_trials.iter_mut().find(|r| r.arm == ExperimentArm::B) {
        first_b.metrics.passed = false;
    }
    let r2 = evaluate_trials(&task_set, r2_trials, &thresholds);
    assert!(rule_passed(&r2, "rule_1_median_token_reduction"));
    assert!(!rule_passed(&r2, "rule_2_no_pass_rate_regression"));
    assert!(rule_passed(&r2, "rule_3_no_wall_time_regression"));
    assert!(rule_passed(&r2, "rule_4_paired_sample_and_alternation"));
    assert!(!r2.all_rules_passed);

    // Flip Rule 3 only (Arm B median wall time regresses to 2.0x Arm A).
    let mut r3_trials = healthy_trials.clone();
    for rec in &mut r3_trials {
        if rec.arm == ExperimentArm::B {
            rec.metrics.wall_ms = 8_000;
        }
    }
    let r3 = evaluate_trials(&task_set, r3_trials, &thresholds);
    assert!(rule_passed(&r3, "rule_1_median_token_reduction"));
    assert!(rule_passed(&r3, "rule_2_no_pass_rate_regression"));
    assert!(!rule_passed(&r3, "rule_3_no_wall_time_regression"));
    assert!(rule_passed(&r3, "rule_4_paired_sample_and_alternation"));
    assert!(!r3.all_rules_passed);

    // Flip Rule 4a (sample size n < 5 per task).
    let r4_small: Vec<TrialRecord> = healthy_trials
        .iter()
        .filter(|r| r.trial_index < 4)
        .cloned()
        .collect();
    let r4a = evaluate_trials(&task_set, r4_small, &thresholds);
    assert!(rule_passed(&r4a, "rule_1_median_token_reduction"));
    assert!(rule_passed(&r4a, "rule_2_no_pass_rate_regression"));
    assert!(rule_passed(&r4a, "rule_3_no_wall_time_regression"));
    assert!(!rule_passed(&r4a, "rule_4_paired_sample_and_alternation"));

    // Flip Rule 4b (non-alternating arm order: always [A, B]).
    let mut r4_no_alt = healthy_trials.clone();
    for rec in &mut r4_no_alt {
        rec.pair_order = vec![ExperimentArm::A, ExperimentArm::B];
        rec.execution_slot = if rec.arm == ExperimentArm::A { 0 } else { 1 };
    }
    let r4b = evaluate_trials(&task_set, r4_no_alt, &thresholds);
    assert!(!rule_passed(&r4b, "rule_4_paired_sample_and_alternation"));

    // Flip Rule 4c (control mismatch inside one pair).
    let mut r4_mismatch = healthy_trials.clone();
    r4_mismatch[0].model = "different-model".into();
    let r4c = evaluate_trials(&task_set, r4_mismatch, &thresholds);
    assert!(!rule_passed(&r4c, "rule_4_paired_sample_and_alternation"));

    // 3. Verify `UsageLedgerDriver` reads JSONL usage records cleanly.
    let mut jsonl = String::new();
    for rec in &healthy_trials {
        let line = serde_json::json!({
            "task_id": rec.task_id,
            "trial_index": rec.trial_index,
            "arm": rec.arm.as_str(),
            "turns": rec.metrics.turns,
            "tool_calls": rec.metrics.tool_calls,
            "input_tokens": rec.metrics.input_tokens,
            "output_tokens": rec.metrics.output_tokens,
            "cached_tokens": rec.metrics.cached_tokens,
            "wall_ms": rec.metrics.wall_ms,
            "passed": rec.metrics.passed,
        });
        jsonl.push_str(&line.to_string());
        jsonl.push('\n');
    }
    let usage_path = tmp.path.join("usage.jsonl");
    std::fs::write(&usage_path, jsonl).unwrap();
    let mut ledger = UsageLedgerDriver::load_from_path(&usage_path).expect("load usage ledger");
    let ledger_rep = run_experiment(&task_set, &mut ledger, &thresholds).expect("run ledger");
    assert!(ledger_rep.all_rules_passed);
    assert!(!ledger_rep.v1_pass_rule_evaluated);
    assert!(
        ledger_rep
            .trials
            .iter()
            .all(|t| t.metrics.usage_record_source == "recorded_trial_summary")
    );

    // 4. Arm C is the new typed interface surface (three-arm
    // experiment); it validates without any vector gate.
    let mut arm_c_set = task_set.clone();
    arm_c_set.arms = vec![ExperimentArm::A, ExperimentArm::B, ExperimentArm::C];
    arm_c_set
        .validate(false)
        .expect("arm C (new interface surface) must validate");
}

#[test]
fn savings_rejects_duplicates_empty_v1_and_distinguishes_host_run_records() {
    let tmp = ScratchDir::new("ci11-r3-red");
    let smoke_set = TaskSetFile::load_from_path(&smoke_task_set_path()).expect("load smoke set");
    let thresholds = PassRuleThresholds::default();

    // 1. Non-smoke 24-task set with ZERO trials must NEVER report `v1_pass_rule_evaluated: true`!
    let mut big_set = smoke_set.clone();
    big_set.is_smoke_set = false;
    big_set.tasks.clear();
    for i in 0..24 {
        let mut t = smoke_set.tasks[i % 3].clone();
        t.id = format!("real-task-{i:02}");
        big_set.tasks.push(t);
    }
    let empty_rep = evaluate_trials(&big_set, Vec::new(), &thresholds);
    assert!(
        !empty_rep.v1_pass_rule_evaluated,
        "empty trials must NEVER evaluate V1 pass rule as true"
    );

    // 2. Duplicate `(task_id, trial_index, arm)` records MUST be rejected!
    let dup_jsonl = concat!(
        "{\"task_id\":\"smoke-loc-01\",\"trial_index\":0,\"arm\":\"A\",\"turns\":2,\"tool_calls\":3,\"input_tokens\":500,\"output_tokens\":100,\"cached_tokens\":0,\"wall_ms\":100,\"passed\":true}\n",
        "{\"task_id\":\"smoke-loc-01\",\"trial_index\":0,\"arm\":\"A\",\"turns\":2,\"tool_calls\":3,\"input_tokens\":600,\"output_tokens\":100,\"cached_tokens\":0,\"wall_ms\":100,\"passed\":true}\n"
    );
    let dup_path = tmp.path.join("dup.jsonl");
    std::fs::write(&dup_path, dup_jsonl).unwrap();
    let dup_err = UsageLedgerDriver::load_from_path(&dup_path)
        .err()
        .expect("duplicate (task_id, trial_index, arm) must be refused");
    assert_eq!(
        dup_err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("experiment_duplicate_usage_record")
    );

    // 3. Flat pre-aggregated summary JSONL must tag `recorded_trial_summary` (NOT `wefton_usage_record`),
    //    whereas real camelCase Wefton `host-run-records` rows tag `wefton_usage_record`.
    let mut flat_jsonl = String::new();
    let mut host_jsonl = String::new();
    for rec in synthetic_baseline_trials(&smoke_set) {
        flat_jsonl.push_str(
            &serde_json::json!({
                "task_id": rec.task_id,
                "trial_index": rec.trial_index,
                "arm": rec.arm.as_str(),
                "turns": rec.metrics.turns,
                "tool_calls": rec.metrics.tool_calls,
                "input_tokens": rec.metrics.input_tokens,
                "output_tokens": rec.metrics.output_tokens,
                "cached_tokens": rec.metrics.cached_tokens,
                "wall_ms": rec.metrics.wall_ms,
                "passed": rec.metrics.passed,
            })
            .to_string(),
        );
        flat_jsonl.push('\n');

        host_jsonl.push_str(
            &serde_json::json!({
                "projectId": "demo",
                "agentId": "eng-1",
                "runId": format!("run-{}-{}-{}", rec.task_id, rec.trial_index, rec.arm.as_str()),
                "taskIds": [rec.task_id],
                "trialIndex": rec.trial_index,
                "arm": rec.arm.as_str(),
                "turns": rec.metrics.turns,
                "events": { "toolEnd": rec.metrics.tool_calls },
                "tokensIn": rec.metrics.input_tokens,
                "tokensOut": rec.metrics.output_tokens,
                "tokensCacheRead": rec.metrics.cached_tokens,
                "durationMs": rec.metrics.wall_ms,
                "ok": rec.metrics.passed,
            })
            .to_string(),
        );
        host_jsonl.push('\n');
    }
    let flat_path = tmp.path.join("flat.jsonl");
    std::fs::write(&flat_path, flat_jsonl).unwrap();
    let mut flat_driver = UsageLedgerDriver::load_from_path(&flat_path).unwrap();
    let flat_rep = run_experiment(&smoke_set, &mut flat_driver, &thresholds).unwrap();
    assert!(
        flat_rep
            .trials
            .iter()
            .all(|t| t.metrics.usage_record_source == "recorded_trial_summary"),
        "flat summary rows must not claim wefton_usage_record: {:?}",
        flat_rep.trials[0].metrics.usage_record_source
    );

    let host_path = tmp.path.join("host_run_records.jsonl");
    std::fs::write(&host_path, host_jsonl).unwrap();
    let mut host_driver = UsageLedgerDriver::load_from_path(&host_path).unwrap();
    let host_rep = run_experiment(&smoke_set, &mut host_driver, &thresholds).unwrap();
    assert!(
        host_rep
            .trials
            .iter()
            .all(|t| t.metrics.usage_record_source == "wefton_usage_record"),
        "real host-run-records rows must tag wefton_usage_record"
    );

    // 4. LocalSmokeDriver Arm A median tokens must vary across the 3 tasks (not an identical constant!).
    let mut smoke_driver = LocalSmokeDriver::prepare(&tmp.path).unwrap();
    let smoke_rep = run_experiment(&smoke_set, &mut smoke_driver, &thresholds).unwrap();
    let a_medians: std::collections::BTreeSet<u64> = smoke_rep
        .per_task
        .iter()
        .map(|t| t.arm_a.median_total_tokens.round() as u64)
        .collect();
    assert!(
        a_medians.len() >= 2,
        "Arm A tokens must not be an identical constant across all tasks: {a_medians:?}"
    );
}
