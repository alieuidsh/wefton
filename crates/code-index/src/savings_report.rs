//! Spec §9 pass-rule evaluation, table rendering, and report file persistence.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::savings::{
    ArmSummary, EXPERIMENT_SCHEMA_VERSION, ExperimentArm, PassRuleResult, PassRuleThresholds,
    PerTaskSummary, TaskSetFile, TrialRecord, V1_MIN_TASK_COUNT,
};

/// Full experiment report emitted as JSON and rendered as a single summary table.
#[derive(Debug, Clone, PartialEq)]
pub struct ExperimentReport {
    pub schema_version: String,
    pub v1_pass_rule_evaluated: bool,
    pub v1_notice: String,
    pub runtime: String,
    pub model: String,
    pub effort: String,
    pub space_image: String,
    pub task_count: usize,
    pub trials_per_task: usize,
    pub thresholds: PassRuleThresholds,
    pub arm_summaries: Vec<ArmSummary>,
    pub per_task: Vec<PerTaskSummary>,
    pub pass_rules: Vec<PassRuleResult>,
    pub all_rules_passed: bool,
    pub trials: Vec<TrialRecord>,
}

impl ExperimentReport {
    pub fn to_json(&self) -> Value {
        json!({
            "schema_version": self.schema_version,
            "v1_pass_rule_evaluated": self.v1_pass_rule_evaluated,
            "v1_notice": self.v1_notice,
            "controls": {
                "runtime": self.runtime,
                "model": self.model,
                "effort": self.effort,
                "space_image": self.space_image,
            },
            "task_count": self.task_count,
            "trials_per_task": self.trials_per_task,
            "thresholds": self.thresholds.to_json(),
            "arm_summaries": self.arm_summaries.iter().map(ArmSummary::to_json).collect::<Vec<_>>(),
            "per_task": self.per_task.iter().map(PerTaskSummary::to_json).collect::<Vec<_>>(),
            "pass_rules": self.pass_rules.iter().map(PassRuleResult::to_json).collect::<Vec<_>>(),
            "all_rules_passed": self.all_rules_passed,
            "trials": self.trials.iter().map(TrialRecord::to_json).collect::<Vec<_>>(),
        })
    }

    /// Render the experiment summary as ONE formatted Markdown/ASCII table with the plain V1 disclaimer.
    pub fn render_table(&self) -> String {
        let mut out = String::new();
        out.push_str("# Code Index Paired Savings Experiment Report\n\n");
        out.push_str(&format!(
            "- **V1 Pass Rule Evaluated:** `{}`\n- **Notice:** {}\n",
            self.v1_pass_rule_evaluated, self.v1_notice
        ));
        out.push_str(&format!(
            "- **Controls:** runtime=`{}`, model=`{}`, effort=`{}`, space_image=`{}`, tasks={}, trials_per_task={}\n\n",
            self.runtime,
            self.model,
            self.effort,
            self.space_image,
            self.task_count,
            self.trials_per_task
        ));
        out.push_str("| Scope | Kind | Pairs | A Med Tok | B Med Tok | Tok Saved % | A Med Wall ms | B Med Wall ms | Wall Ratio | A Pass % | B Pass % |\n");
        out.push_str("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
        for row in &self.per_task {
            out.push_str(&format!(
                "| {} | {} | {} | {:.0} | {:.0} | {:.1}% | {:.1} | {:.1} | {:.2}x | {:.1}% | {:.1}% |\n",
                row.task_id,
                row.kind.as_str(),
                row.pairs,
                row.arm_a.median_total_tokens,
                row.arm_b.median_total_tokens,
                row.token_reduction_pct,
                row.arm_a.median_wall_ms,
                row.arm_b.median_wall_ms,
                row.wall_time_ratio,
                row.arm_a.pass_rate * 100.0,
                row.arm_b.pass_rate * 100.0,
            ));
        }
        if let (Some(a), Some(b)) = (
            self.arm_summaries
                .iter()
                .find(|s| s.arm == ExperimentArm::A),
            self.arm_summaries
                .iter()
                .find(|s| s.arm == ExperimentArm::B),
        ) {
            let saved = token_reduction_pct(a.median_total_tokens, b.median_total_tokens);
            let ratio = wall_ratio(a.median_wall_ms, b.median_wall_ms);
            out.push_str(&format!(
                "| **OVERALL** | all | {} | {:.0} | {:.0} | {:.1}% | {:.1} | {:.1} | {:.2}x | {:.1}% | {:.1}% |\n",
                a.runs.min(b.runs),
                a.median_total_tokens,
                b.median_total_tokens,
                saved,
                a.median_wall_ms,
                b.median_wall_ms,
                ratio,
                a.pass_rate * 100.0,
                b.pass_rate * 100.0,
            ));
        }
        out.push_str("\n## Spec §9 Pass Rules\n\n");
        out.push_str("| Rule | Status | Observed | Threshold | Detail |\n");
        out.push_str("|---|---|---|---|---|\n");
        for rule in &self.pass_rules {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                rule.id,
                if rule.passed { "PASS" } else { "FAIL" },
                rule.observed,
                rule.threshold,
                rule.detail
            ));
        }
        out.push_str(&format!(
            "\nOverall harness rules passed: `{}` (V1 pass rule evaluated: `{}`)\n",
            self.all_rules_passed, self.v1_pass_rule_evaluated
        ));
        out
    }
}

/// Evaluate recorded paired trials against all four Spec §9 pass rules.
pub fn evaluate_trials(
    task_set: &TaskSetFile,
    trials: Vec<TrialRecord>,
    thresholds: &PassRuleThresholds,
) -> ExperimentReport {
    let arm_a: Vec<&TrialRecord> = trials
        .iter()
        .filter(|t| t.arm == ExperimentArm::A)
        .collect();
    let arm_b: Vec<&TrialRecord> = trials
        .iter()
        .filter(|t| t.arm == ExperimentArm::B)
        .collect();
    let arm_c: Vec<&TrialRecord> = trials
        .iter()
        .filter(|t| t.arm == ExperimentArm::C)
        .collect();

    let summary_a = summarize_arm(ExperimentArm::A, &arm_a);
    let summary_b = summarize_arm(ExperimentArm::B, &arm_b);
    let mut arm_summaries = vec![summary_a.clone(), summary_b.clone()];
    if !arm_c.is_empty() {
        arm_summaries.push(summarize_arm(ExperimentArm::C, &arm_c));
    }

    let mut per_task = Vec::new();
    for task in &task_set.tasks {
        let ta: Vec<&TrialRecord> = trials
            .iter()
            .filter(|t| t.task_id == task.id && t.arm == ExperimentArm::A)
            .collect();
        let tb: Vec<&TrialRecord> = trials
            .iter()
            .filter(|t| t.task_id == task.id && t.arm == ExperimentArm::B)
            .collect();
        let sa = summarize_arm(ExperimentArm::A, &ta);
        let sb = summarize_arm(ExperimentArm::B, &tb);
        per_task.push(PerTaskSummary {
            task_id: task.id.clone(),
            kind: task.kind,
            pairs: ta.len().min(tb.len()),
            token_reduction_pct: token_reduction_pct(
                sa.median_total_tokens,
                sb.median_total_tokens,
            ),
            wall_time_ratio: wall_ratio(sa.median_wall_ms, sb.median_wall_ms),
            arm_a: sa,
            arm_b: sb,
        });
    }

    let overall_reduction =
        token_reduction_pct(summary_a.median_total_tokens, summary_b.median_total_tokens);
    let rule1 = PassRuleResult {
        id: "rule_1_median_token_reduction".into(),
        title: "Arm B median token reduction vs Arm A".into(),
        passed: summary_a.median_total_tokens > 0.0
            && overall_reduction >= thresholds.min_token_reduction_pct,
        observed: format!("{overall_reduction:.2}%"),
        threshold: format!(">= {:.2}%", thresholds.min_token_reduction_pct),
        detail: format!(
            "A median={:.0} tok, B median={:.0} tok",
            summary_a.median_total_tokens, summary_b.median_total_tokens
        ),
    };

    let pass_drop = summary_a.pass_rate - summary_b.pass_rate;
    let rule2 = PassRuleResult {
        id: "rule_2_no_pass_rate_regression".into(),
        title: "Arm B pass rate does not regress vs Arm A".into(),
        passed: summary_a.runs > 0
            && summary_b.runs > 0
            && pass_drop <= thresholds.max_pass_rate_drop + 1e-9,
        observed: format!(
            "A={:.1}%, B={:.1}% (delta={:+.1}%)",
            summary_a.pass_rate * 100.0,
            summary_b.pass_rate * 100.0,
            (summary_b.pass_rate - summary_a.pass_rate) * 100.0
        ),
        threshold: format!("drop <= {:.1}%", thresholds.max_pass_rate_drop * 100.0),
        detail: format!("runs A={}, B={}", summary_a.runs, summary_b.runs),
    };

    let overall_wall_ratio = wall_ratio(summary_a.median_wall_ms, summary_b.median_wall_ms);
    let rule3 = PassRuleResult {
        id: "rule_3_no_wall_time_regression".into(),
        title: "Arm B median wall time does not regress vs Arm A".into(),
        passed: summary_a.runs > 0
            && summary_b.runs > 0
            && overall_wall_ratio <= thresholds.max_wall_time_ratio + 1e-9,
        observed: format!("{overall_wall_ratio:.3}x"),
        threshold: format!("<= {:.2}x", thresholds.max_wall_time_ratio),
        detail: format!(
            "A median={:.1}ms, B median={:.1}ms",
            summary_a.median_wall_ms, summary_b.median_wall_ms
        ),
    };

    let (rule4_pass, rule4_obs, rule4_detail) =
        check_pairing_and_alternation(task_set, &trials, thresholds.min_trials_per_task);
    let rule4 = PassRuleResult {
        id: "rule_4_paired_sample_and_alternation".into(),
        title: "Paired sample size n>=5, identical pair controls, and alternating arm order".into(),
        passed: rule4_pass,
        observed: rule4_obs,
        threshold: format!(
            "n >= {} paired alternating trials per task",
            thresholds.min_trials_per_task
        ),
        detail: rule4_detail,
    };

    let mut pass_rules = vec![rule1, rule2, rule3, rule4];
    if !arm_c.is_empty() {
        // Dual-layer interface rules: backend value of the
        // new surface against host tools alone, then interface advantage
        // against the old surface on the same backend.
        let summary_c = summarize_arm(ExperimentArm::C, &arm_c);
        let tool_ratio = if summary_a.median_tool_calls > 0.0 {
            summary_c.median_tool_calls / summary_a.median_tool_calls
        } else {
            1.0
        };
        let token_ratio = if summary_a.median_total_tokens > 0.0 {
            summary_c.median_total_tokens / summary_a.median_total_tokens
        } else {
            1.0
        };
        let mut worst_task_ratio = 0.0f64;
        for task in &task_set.tasks {
            let ta: Vec<&TrialRecord> = trials
                .iter()
                .filter(|r| r.task_id == task.id && r.arm == ExperimentArm::A)
                .collect();
            let tc: Vec<&TrialRecord> = trials
                .iter()
                .filter(|r| r.task_id == task.id && r.arm == ExperimentArm::C)
                .collect();
            if ta.is_empty() || tc.is_empty() {
                continue;
            }
            let a_tok = summarize_arm(ExperimentArm::A, &ta).median_total_tokens;
            let c_tok = summarize_arm(ExperimentArm::C, &tc).median_total_tokens;
            if a_tok > 0.0 {
                worst_task_ratio = worst_task_ratio.max(c_tok / a_tok);
            }
        }
        pass_rules.push(PassRuleResult {
            id: "interface_backend_value_c_vs_a".into(),
            title: "Arm C (new surface) backend value vs Arm A (host tools only)".into(),
            passed: tool_ratio <= 0.70 && token_ratio <= 0.80 && worst_task_ratio <= 1.50,
            observed: format!(
                "tool ratio={tool_ratio:.2}, token ratio={token_ratio:.2}, worst task token ratio={worst_task_ratio:.2}"
            ),
            threshold: "tool <= 0.70, tokens <= 0.80, no task > 1.50".into(),
            detail: format!(
                "A median tool calls={:.0}, C median tool calls={:.0}",
                summary_a.median_tool_calls, summary_c.median_tool_calls
            ),
        });
        let wrong_ok = summary_c.median_wrong_tool_calls
            <= 0.50 * summary_b.median_wrong_tool_calls
            || (summary_b.median_wrong_tool_calls == 0.0
                && summary_c.median_wrong_tool_calls == 0.0);
        let token_ok = summary_c.median_total_tokens <= 0.95 * summary_b.median_total_tokens
            || summary_c.median_turns < summary_b.median_turns;
        pass_rules.push(PassRuleResult {
            id: "interface_advantage_c_vs_b".into(),
            title: "Arm C interface advantage vs Arm B (old surface)".into(),
            passed: summary_c.pass_rate >= summary_b.pass_rate && wrong_ok && token_ok,
            observed: format!(
                "pass B={:.1}%, C={:.1}%; wrong B={:.1}, C={:.1}; tokens B={:.0}, C={:.0}",
                summary_b.pass_rate * 100.0,
                summary_c.pass_rate * 100.0,
                summary_b.median_wrong_tool_calls,
                summary_c.median_wrong_tool_calls,
                summary_b.median_total_tokens,
                summary_c.median_total_tokens
            ),
            threshold: "pass C >= B, wrong C <= 0.50*B, tokens C <= 0.95*B or fewer turns".into(),
            detail: format!(
                "error calls B={:.1}, C={:.1}",
                summary_b.median_tool_error_calls, summary_c.median_tool_error_calls
            ),
        });
    }
    let all_rules_passed = pass_rules.iter().all(|r| r.passed);
    let is_real_v1 = !task_set.is_smoke_set
        && !trials.is_empty()
        && task_set.tasks.len() >= V1_MIN_TASK_COUNT
        && trials
            .iter()
            .all(|t| t.metrics.usage_record_source == "wefton_usage_record");
    let v1_notice = if is_real_v1 {
        "Real V1 task set evaluated from wefton usage records. / 已以真實 V1 任務集與 wefton 用量紀錄完成評估。".into()
    } else {
        "V1 pass rule has NOT been evaluated until the real 3-repo 24-task set with pinned commits and production runtimes exists (this run demonstrates harness behavior only). / V1 通過規則尚未評估：在真實 3 儲存庫 24 任務集與正式執行環境到位前，本次僅驗證實驗框架行為。".into()
    };

    ExperimentReport {
        schema_version: EXPERIMENT_SCHEMA_VERSION.into(),
        v1_pass_rule_evaluated: is_real_v1,
        v1_notice,
        runtime: task_set.runtime.clone(),
        model: task_set.model.clone(),
        effort: task_set.effort.clone(),
        space_image: task_set.space_image.clone(),
        task_count: task_set.tasks.len(),
        trials_per_task: task_set.trials_per_task,
        thresholds: thresholds.clone(),
        arm_summaries,
        per_task,
        pass_rules,
        all_rules_passed,
        trials,
    }
}

fn check_pairing_and_alternation(
    task_set: &TaskSetFile,
    trials: &[TrialRecord],
    min_n: usize,
) -> (bool, String, String) {
    let mut issues = Vec::new();
    let mut min_pairs_seen = usize::MAX;
    let mut a_first_total = 0usize;
    let mut b_first_total = 0usize;

    for task in &task_set.tasks {
        let mut by_trial: BTreeMap<usize, Vec<&TrialRecord>> = BTreeMap::new();
        for rec in trials.iter().filter(|r| r.task_id == task.id) {
            by_trial.entry(rec.trial_index).or_default().push(rec);
        }
        let mut valid_pairs = 0usize;
        let mut task_a_first = 0usize;
        let mut task_b_first = 0usize;
        for (trial_idx, group) in &by_trial {
            let a = group.iter().find(|r| r.arm == ExperimentArm::A);
            let b = group.iter().find(|r| r.arm == ExperimentArm::B);
            let (Some(a), Some(b)) = (a, b) else {
                issues.push(format!("{}:trial {trial_idx} missing arm A or B", task.id));
                continue;
            };
            if a.runtime != b.runtime
                || a.model != b.model
                || a.effort != b.effort
                || a.prompt != b.prompt
                || a.space_image != b.space_image
            {
                issues.push(format!("{}:trial {trial_idx} control mismatch", task.id));
                continue;
            }
            if a.pair_order != b.pair_order || a.execution_slot == b.execution_slot {
                issues.push(format!(
                    "{}:trial {trial_idx} invalid order metadata",
                    task.id
                ));
                continue;
            }
            if a.execution_slot < b.execution_slot {
                task_a_first += 1;
                a_first_total += 1;
            } else {
                task_b_first += 1;
                b_first_total += 1;
            }
            let expected_a_first = trial_idx % 2 == 0;
            if (a.execution_slot < b.execution_slot) != expected_a_first {
                issues.push(format!(
                    "{}:trial {trial_idx} did not alternate order",
                    task.id
                ));
                continue;
            }
            valid_pairs += 1;
        }
        min_pairs_seen = min_pairs_seen.min(valid_pairs);
        if valid_pairs < min_n {
            issues.push(format!(
                "{}: only {valid_pairs} valid pairs (< {min_n})",
                task.id
            ));
        }
        if task_a_first == 0 || task_b_first == 0 {
            issues.push(format!(
                "{}: order not alternated (A-first={task_a_first}, B-first={task_b_first})",
                task.id
            ));
        }
    }
    if min_pairs_seen == usize::MAX {
        min_pairs_seen = 0;
    }
    let obs =
        format!("min_pairs={min_pairs_seen}, A-first={a_first_total}, B-first={b_first_total}");
    let detail = if issues.is_empty() {
        "all tasks satisfied n>=5, matched controls, and even/odd alternation".into()
    } else {
        issues.join("; ")
    };
    (issues.is_empty(), obs, detail)
}

fn summarize_arm(arm: ExperimentArm, records: &[&TrialRecord]) -> ArmSummary {
    let runs = records.len();
    if runs == 0 {
        return ArmSummary {
            arm,
            runs: 0,
            pass_rate: 0.0,
            median_turns: 0.0,
            median_tool_calls: 0.0,
            median_input_tokens: 0.0,
            median_output_tokens: 0.0,
            median_cached_tokens: 0.0,
            median_total_tokens: 0.0,
            median_wall_ms: 0.0,
            median_wrong_tool_calls: 0.0,
            median_tool_error_calls: 0.0,
        };
    }
    let passed = records.iter().filter(|r| r.metrics.passed).count();
    ArmSummary {
        arm,
        runs,
        pass_rate: passed as f64 / runs as f64,
        median_turns: median_u64(records.iter().map(|r| r.metrics.turns).collect()),
        median_tool_calls: median_u64(records.iter().map(|r| r.metrics.tool_calls).collect()),
        median_input_tokens: median_u64(records.iter().map(|r| r.metrics.input_tokens).collect()),
        median_output_tokens: median_u64(records.iter().map(|r| r.metrics.output_tokens).collect()),
        median_cached_tokens: median_u64(records.iter().map(|r| r.metrics.cached_tokens).collect()),
        median_total_tokens: median_u64(records.iter().map(|r| r.metrics.total_tokens()).collect()),
        median_wall_ms: median_u64(records.iter().map(|r| r.metrics.wall_ms).collect()),
        median_wrong_tool_calls: median_u64(
            records.iter().map(|r| r.metrics.wrong_tool_calls).collect(),
        ),
        median_tool_error_calls: median_u64(
            records.iter().map(|r| r.metrics.tool_error_calls).collect(),
        ),
    }
}

fn median_u64(mut vals: Vec<u64>) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_unstable();
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[mid] as f64
    } else {
        (vals[mid - 1] as f64 + vals[mid] as f64) / 2.0
    }
}

fn token_reduction_pct(a_med: f64, b_med: f64) -> f64 {
    if a_med <= 0.0 {
        0.0
    } else {
        ((a_med - b_med) / a_med) * 100.0
    }
}

fn wall_ratio(a_med: f64, b_med: f64) -> f64 {
    if a_med <= 0.0 {
        if b_med <= 0.0 { 1.0 } else { f64::INFINITY }
    } else {
        b_med / a_med
    }
}

/// Write the JSON report and Markdown/ASCII table to the requested output paths.
pub fn write_experiment_outputs(
    report: &ExperimentReport,
    out_json: &Path,
    out_table: &Path,
) -> Result<(), WeftonError> {
    for path in [out_json, out_table] {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "experiment_out_dir_failed",
                    &format!("cannot create output directory {}: {e}", parent.display()),
                    &format!("無法建立輸出目錄 {}：{e}", parent.display()),
                )
            })?;
        }
    }
    let json_text = serde_json::to_string_pretty(&report.to_json()).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "experiment_json_encode_failed",
            &format!("cannot encode experiment JSON report: {e}"),
            &format!("無法編碼實驗 JSON 報告：{e}"),
        )
    })?;
    fs::write(out_json, format!("{json_text}\n")).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "experiment_json_write_failed",
            &format!("cannot write {}: {e}", out_json.display()),
            &format!("無法寫入 {}：{e}", out_json.display()),
        )
    })?;
    fs::write(out_table, report.render_table()).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "experiment_table_write_failed",
            &format!("cannot write {}: {e}", out_table.display()),
            &format!("無法寫入 {}：{e}", out_table.display()),
        )
    })?;
    Ok(())
}
