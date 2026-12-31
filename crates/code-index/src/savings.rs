//! Paired A/B(/C) savings experiment harness and Spec §9 pass-rule evaluator.
//!
//! Runs paired trials against a task-set JSON file with identical `(runtime, model, effort,
//! prompt, space_image)` per pair, `n >= 5` per task per arm, alternating arm order across
//! even/odd trials, and evaluates all four Spec §9 pass rules. Writes one JSON report and one
//! formatted table, stating plainly that the V1 pass rule is NOT evaluated until the real
//! 3-repo 24-task set with pinned commits and production runtimes exists.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
pub use crate::savings_report::{ExperimentReport, evaluate_trials, write_experiment_outputs};

/// Schema version of task-set input files and JSON reports.
pub const EXPERIMENT_SCHEMA_VERSION: &str = "code-index-experiment:1";

/// Minimum number of paired trials per task per arm (Spec §9).
pub const MIN_TRIALS_PER_TASK: usize = 5;

/// Minimum task count required before the real V1 pass rule may be considered evaluated.
pub const V1_MIN_TASK_COUNT: usize = 24;

/// Task category required by Spec §9.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskKind {
    Localization,
    Impact,
    Edit,
    /// Spec-to-code questions that must fuse the document and code
    /// corpora (the old three-kind set could not express them).
    CrossSource,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Localization => "localization",
            Self::Impact => "impact",
            Self::Edit => "edit",
            Self::CrossSource => "cross_source",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "localization" => Some(Self::Localization),
            "impact" => Some(Self::Impact),
            "edit" => Some(Self::Edit),
            "cross_source" | "cross-source" => Some(Self::CrossSource),
            _ => None,
        }
    }
}

/// Experiment arm (`A` = host tools only, `B` = old separated surface, `C` = new typed 3+1 surface).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExperimentArm {
    A,
    B,
    C,
}

impl ExperimentArm {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "A" => Some(Self::A),
            "B" => Some(Self::B),
            "C" => Some(Self::C),
            _ => None,
        }
    }
}

/// One task entry in a task-set JSON file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperimentTask {
    pub id: String,
    pub repo_url: String,
    pub commit: String,
    pub kind: TaskKind,
    pub prompt: String,
    pub answer_key_or_test_cmd: String,
}

/// Task-set JSON file format consumed by `wefton index experiment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSetFile {
    pub schema_version: String,
    pub is_smoke_set: bool,
    pub note: String,
    pub runtime: String,
    pub model: String,
    pub effort: String,
    pub space_image: String,
    pub trials_per_task: usize,
    pub arms: Vec<ExperimentArm>,
    pub tasks: Vec<ExperimentTask>,
}

fn req_str(val: &Value, field: &str) -> Result<String, WeftonError> {
    val.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_task_set_missing_field",
                &format!("task-set JSON missing string field `{field}`"),
                &format!("任務集 JSON 缺少字串欄位 `{field}`"),
            )
        })
}

impl TaskSetFile {
    pub fn load_from_path(path: &Path) -> Result<Self, WeftonError> {
        let raw = fs::read_to_string(path).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "experiment_task_set_read_failed",
                &format!("cannot read task-set file {}: {e}", path.display()),
                &format!("無法讀取任務集檔案 {}：{e}", path.display()),
            )
        })?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_task_set_invalid_json",
                &format!("invalid task-set JSON: {e}"),
                &format!("任務集 JSON 格式錯誤：{e}"),
            )
        })?;
        Self::from_json(&val)
    }

    pub fn from_json(val: &Value) -> Result<Self, WeftonError> {
        let schema_version = req_str(val, "schema_version")?;
        let is_smoke_set = val
            .get("is_smoke_set")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let note = val
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let runtime = req_str(val, "runtime")?;
        let model = req_str(val, "model")?;
        let effort = req_str(val, "effort")?;
        let space_image = req_str(val, "space_image")?;
        let trials_per_task = val
            .get("trials_per_task")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "experiment_task_set_missing_field",
                    "task-set JSON missing integer `trials_per_task`",
                    "任務集 JSON 缺少整數欄位 `trials_per_task`",
                )
            })? as usize;

        let arm_arr = val.get("arms").and_then(Value::as_array).ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_task_set_missing_field",
                "task-set JSON missing array `arms`",
                "任務集 JSON 缺少陣列欄位 `arms`",
            )
        })?;
        let mut arms = Vec::new();
        for item in arm_arr {
            let s = item.as_str().unwrap_or("");
            let arm = ExperimentArm::parse(s).ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "experiment_invalid_arm",
                    &format!("invalid experiment arm `{s}`; expected A, B, or C"),
                    &format!("無效的實驗臂 `{s}`；預期為 A、B 或 C"),
                )
            })?;
            arms.push(arm);
        }

        let task_arr = val.get("tasks").and_then(Value::as_array).ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_task_set_missing_field",
                "task-set JSON missing array `tasks`",
                "任務集 JSON 缺少陣列欄位 `tasks`",
            )
        })?;
        let mut tasks = Vec::new();
        for item in task_arr {
            let kind_s = req_str(item, "kind")?;
            let kind = TaskKind::parse(&kind_s).ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "experiment_invalid_kind",
                    &format!(
                        "invalid task kind `{kind_s}`; expected localization, impact, edit, or cross_source"
                    ),
                    &format!("無效的任務類型 `{kind_s}`；預期為 localization、impact 或 edit"),
                )
            })?;
            tasks.push(ExperimentTask {
                id: req_str(item, "id")?,
                repo_url: req_str(item, "repo_url")?,
                commit: req_str(item, "commit")?,
                kind,
                prompt: req_str(item, "prompt")?,
                answer_key_or_test_cmd: req_str(item, "answer_key_or_test_cmd")?,
            });
        }

        let parsed = Self {
            schema_version,
            is_smoke_set,
            note,
            runtime,
            model,
            effort,
            space_image,
            trials_per_task,
            arms,
            tasks,
        };
        parsed.validate(false)?;
        Ok(parsed)
    }

    pub fn validate(&self, vectors_enabled: bool) -> Result<(), WeftonError> {
        if self.schema_version != EXPERIMENT_SCHEMA_VERSION {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_schema_mismatch",
                &format!(
                    "unsupported experiment schema_version `{}`; expected `{EXPERIMENT_SCHEMA_VERSION}`",
                    self.schema_version
                ),
                &format!(
                    "不支援的實驗 schema_version `{}`；預期 `{EXPERIMENT_SCHEMA_VERSION}`",
                    self.schema_version
                ),
            ));
        }
        if self.tasks.is_empty() {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_empty_tasks",
                "task-set must contain at least one task",
                "任務集至少須包含一項任務",
            ));
        }
        if self.runtime.trim().is_empty()
            || self.model.trim().is_empty()
            || self.effort.trim().is_empty()
            || self.space_image.trim().is_empty()
        {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_missing_pair_controls",
                "runtime, model, effort, and space_image must all be non-empty",
                "runtime、model、effort 與 space_image 皆不可為空",
            ));
        }
        if !self.arms.contains(&ExperimentArm::A) || !self.arms.contains(&ExperimentArm::B) {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_missing_arms",
                "task-set arms must include both A and B",
                "任務集必須同時包含 A 與 B 兩組實驗臂",
            ));
        }
        // Arm C is the new typed interface surface (three-arm
        // experiment); it no longer means "vectors on", so no vector
        // gate applies. `vectors_enabled` is retained for callers that
        // still record the library configuration alongside the run.
        let _ = vectors_enabled;
        Ok(())
    }
}

/// Metrics recorded for a single `(task, trial, arm)` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialUsageMetrics {
    pub turns: u64,
    pub tool_calls: u64,
    /// Calls that picked the wrong tool or corpus, re-asked after an
    /// ambiguity, or duplicated a host search (counted from the MCP
    /// audit log in real runs).
    pub wrong_tool_calls: u64,
    /// Calls that failed on schema, argument, or cursor errors.
    pub tool_error_calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub wall_ms: u64,
    pub passed: bool,
    pub usage_record_source: String,
}

impl TrialUsageMetrics {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "turns": self.turns,
            "tool_calls": self.tool_calls,
            "wrong_tool_calls": self.wrong_tool_calls,
            "tool_error_calls": self.tool_error_calls,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cached_tokens": self.cached_tokens,
            "total_tokens": self.total_tokens(),
            "wall_ms": self.wall_ms,
            "passed": self.passed,
            "usage_record_source": self.usage_record_source,
        })
    }
}

/// One recorded trial run with explicit pairing identity and execution order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialRecord {
    pub task_id: String,
    pub task_kind: TaskKind,
    pub trial_index: usize,
    pub arm: ExperimentArm,
    pub execution_slot: usize,
    pub pair_order: Vec<ExperimentArm>,
    pub runtime: String,
    pub model: String,
    pub effort: String,
    pub prompt: String,
    pub space_image: String,
    pub metrics: TrialUsageMetrics,
}

impl TrialRecord {
    pub fn to_json(&self) -> Value {
        let order: Vec<&str> = self.pair_order.iter().map(|a| a.as_str()).collect();
        json!({
            "task_id": self.task_id,
            "task_kind": self.task_kind.as_str(),
            "trial_index": self.trial_index,
            "arm": self.arm.as_str(),
            "execution_slot": self.execution_slot,
            "pair_order": order,
            "runtime": self.runtime,
            "model": self.model,
            "effort": self.effort,
            "prompt": self.prompt,
            "space_image": self.space_image,
            "metrics": self.metrics.to_json(),
        })
    }
}

/// Thresholds for the four Spec §9 pass rules.
#[derive(Debug, Clone, PartialEq)]
pub struct PassRuleThresholds {
    /// Rule 1: minimum median total-token reduction from Arm A to Arm B (default `20.0`%).
    pub min_token_reduction_pct: f64,
    /// Rule 2: maximum allowed pass-rate drop from Arm A to Arm B (`0.0` = no regression).
    pub max_pass_rate_drop: f64,
    /// Rule 3: maximum allowed Arm B / Arm A median wall-time ratio (`1.05` = <= 5% overhead).
    pub max_wall_time_ratio: f64,
    /// Rule 4: minimum paired alternating trials per task per arm (`5`).
    pub min_trials_per_task: usize,
}

impl Default for PassRuleThresholds {
    fn default() -> Self {
        Self {
            min_token_reduction_pct: 20.0,
            max_pass_rate_drop: 0.0,
            max_wall_time_ratio: 1.05,
            min_trials_per_task: MIN_TRIALS_PER_TASK,
        }
    }
}

impl PassRuleThresholds {
    pub fn to_json(&self) -> Value {
        json!({
            "min_token_reduction_pct": self.min_token_reduction_pct,
            "max_pass_rate_drop": self.max_pass_rate_drop,
            "max_wall_time_ratio": self.max_wall_time_ratio,
            "min_trials_per_task": self.min_trials_per_task,
        })
    }
}

/// Outcome of one of the four Spec §9 pass rules.
#[derive(Debug, Clone, PartialEq)]
pub struct PassRuleResult {
    pub id: String,
    pub title: String,
    pub passed: bool,
    pub observed: String,
    pub threshold: String,
    pub detail: String,
}

impl PassRuleResult {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "passed": self.passed,
            "observed": self.observed,
            "threshold": self.threshold,
            "detail": self.detail,
        })
    }
}

/// Aggregated metrics for one arm across all trials (or one task).
#[derive(Debug, Clone, PartialEq)]
pub struct ArmSummary {
    pub arm: ExperimentArm,
    pub runs: usize,
    pub pass_rate: f64,
    pub median_turns: f64,
    pub median_tool_calls: f64,
    pub median_input_tokens: f64,
    pub median_output_tokens: f64,
    pub median_cached_tokens: f64,
    pub median_total_tokens: f64,
    pub median_wall_ms: f64,
    pub median_wrong_tool_calls: f64,
    pub median_tool_error_calls: f64,
}

impl ArmSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "arm": self.arm.as_str(),
            "runs": self.runs,
            "pass_rate": self.pass_rate,
            "median_turns": self.median_turns,
            "median_tool_calls": self.median_tool_calls,
            "median_input_tokens": self.median_input_tokens,
            "median_output_tokens": self.median_output_tokens,
            "median_cached_tokens": self.median_cached_tokens,
            "median_total_tokens": self.median_total_tokens,
            "median_wall_ms": self.median_wall_ms,
            "median_wrong_tool_calls": self.median_wrong_tool_calls,
            "median_tool_error_calls": self.median_tool_error_calls,
        })
    }
}

/// Per-task side-by-side summary comparing Arm A and Arm B.
#[derive(Debug, Clone, PartialEq)]
pub struct PerTaskSummary {
    pub task_id: String,
    pub kind: TaskKind,
    pub pairs: usize,
    pub arm_a: ArmSummary,
    pub arm_b: ArmSummary,
    pub token_reduction_pct: f64,
    pub wall_time_ratio: f64,
}

impl PerTaskSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "task_id": self.task_id,
            "kind": self.kind.as_str(),
            "pairs": self.pairs,
            "arm_a": self.arm_a.to_json(),
            "arm_b": self.arm_b.to_json(),
            "token_reduction_pct": self.token_reduction_pct,
            "wall_time_ratio": self.wall_time_ratio,
        })
    }
}

/// Execution driver invoked by `run_experiment` for each `(task, trial_index, arm)`.
pub trait ExperimentDriver {
    fn execute_trial(
        &mut self,
        task_set: &TaskSetFile,
        task: &ExperimentTask,
        trial_index: usize,
        arm: ExperimentArm,
    ) -> Result<TrialUsageMetrics, WeftonError>;
}

/// Deterministic alternating arm order: even trials run declared order (`[A, B]`), odd trials reverse (`[B, A]`).
pub fn alternating_arm_order(arms: &[ExperimentArm], trial_index: usize) -> Vec<ExperimentArm> {
    let mut order = arms.to_vec();
    if trial_index % 2 == 1 {
        order.reverse();
    }
    order
}

/// Run the full paired experiment through `driver`, evaluate all 4 Spec §9 rules, and return the report.
pub fn run_experiment(
    task_set: &TaskSetFile,
    driver: &mut dyn ExperimentDriver,
    thresholds: &PassRuleThresholds,
) -> Result<ExperimentReport, WeftonError> {
    task_set.validate(false)?;
    let mut trials = Vec::new();
    for task in &task_set.tasks {
        for trial_index in 0..task_set.trials_per_task {
            let order = alternating_arm_order(&task_set.arms, trial_index);
            for (slot, &arm) in order.iter().enumerate() {
                let metrics = driver.execute_trial(task_set, task, trial_index, arm)?;
                trials.push(TrialRecord {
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
    Ok(evaluate_trials(task_set, trials, thresholds))
}
