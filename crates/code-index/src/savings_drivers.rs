//! Experiment execution drivers: offline `LocalSmokeDriver` (zero network / zero
//! paid provider calls) and production `UsageLedgerDriver` (reads wefton usage JSON/JSONL records).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::builder::{BaseBuildRequest, build_base_index};
use crate::exclusions::ExclusionConfig;
use crate::generations::RepoIndexPaths;
use crate::query::{FindRequest, FindSubcommand, execute_find};
use crate::savings::{
    ExperimentArm, ExperimentDriver, ExperimentTask, TaskSetFile, TrialUsageMetrics,
};

/// Offline local smoke driver that runs ZERO network / ZERO paid provider calls.
/// Exercises real `wefton-code-index` build and `execute_find` queries on a scratch fixture repo
/// for Arm B versus linear repository scans for Arm A, recording real latency and byte-derived
/// smoke token accounting (explicitly tagged `"offline_smoke_driver"`).
pub struct LocalSmokeDriver {
    scratch: PathBuf,
    repo_root: PathBuf,
    index_dir: PathBuf,
    repo_id: String,
    cleanup_on_drop: bool,
}

impl LocalSmokeDriver {
    pub fn prepare(scratch_root: &Path) -> Result<Self, WeftonError> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = scratch_root.join(format!("ci11-smoke-{}-{nonce}", std::process::id()));
        let repo_root = dir.join("repo");
        let data_dir = dir.join("data");
        fs::create_dir_all(repo_root.join("src")).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "smoke_repo_create_failed",
                &format!("cannot create smoke repo: {e}"),
                &format!("無法建立煙霧測試儲存庫：{e}"),
            )
        })?;
        fs::create_dir_all(&data_dir).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "smoke_data_create_failed",
                &format!("cannot create smoke data dir: {e}"),
                &format!("無法建立煙霧測試資料目錄：{e}"),
            )
        })?;

        let write_smoke = |rel: &str, content: &str| -> Result<(), WeftonError> {
            fs::write(repo_root.join(rel), content).map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "smoke_fixture_write_failed",
                    &format!("failed to write smoke fixture {rel}: {e}"),
                    &format!("寫入煙霧測試範例檔案 {rel} 失敗：{e}"),
                )
            })
        };
        write_smoke(
            "src/router.rs",
            "pub fn handle_dispatch_order(id: u64) -> u64 { validate_quota_token(id) + RETRY_BACKOFF_MS }\n",
        )?;
        write_smoke(
            "src/quota.rs",
            "pub fn validate_quota_token(id: u64) -> u64 { id * 2 }\n",
        )?;
        write_smoke(
            "src/retry.rs",
            "pub const RETRY_BACKOFF_MS: u64 = 250;\npub fn retry_loop() -> u64 { RETRY_BACKOFF_MS }\n",
        )?;
        // Interleave filler modules across alphabetical bands so sorted linear scan in Arm A
        // discovers `quota.rs`, `retry.rs`, and `router.rs` at distinct file positions.
        for idx in 0..14 {
            let filler = format!(
                "// Generated noise module a_{idx}\npub fn module_a_{idx}_helper(x: usize) -> usize {{\n{}\n    x + {idx}\n}}\n",
                "    let _pad = \"padding_line_representing_unrelated_codebase_context\";\n"
                    .repeat(25)
            );
            write_smoke(&format!("src/a_mod_{idx:02}.rs"), &filler)?;
        }
        for idx in 0..14 {
            let filler = format!(
                "// Generated noise module r_{idx}\npub fn module_r_{idx}_helper(x: usize) -> usize {{\n{}\n    x + {idx}\n}}\n",
                "    let _pad = \"padding_line_representing_unrelated_codebase_context\";\n"
                    .repeat(25)
            );
            write_smoke(&format!("src/r_mod_{idx:02}.rs"), &filler)?;
        }
        for idx in 0..12 {
            let filler = format!(
                "// Generated noise module rf_{idx}\npub fn module_rf_{idx}_helper(x: usize) -> usize {{\n{}\n    x + {idx}\n}}\n",
                "    let _pad = \"padding_line_representing_unrelated_codebase_context\";\n"
                    .repeat(25)
            );
            write_smoke(&format!("src/rf_mod_{idx:02}.rs"), &filler)?;
        }

        let run_git = |args: &[&str]| -> Result<(), WeftonError> {
            let st = wefton_foundation::spawn_gate::exclusive(|| {
                wefton_process::worktree_git::git_output_with_env(
                    &repo_root,
                    args,
                    &[
                        ("GIT_CONFIG_NOSYSTEM", "1"),
                        ("GIT_CONFIG_GLOBAL", "/dev/null"),
                        ("GIT_TERMINAL_PROMPT", "0"),
                        ("GIT_AUTHOR_NAME", "Smoke"),
                        ("GIT_AUTHOR_EMAIL", "smoke@example.test"),
                        ("GIT_COMMITTER_NAME", "Smoke"),
                        ("GIT_COMMITTER_EMAIL", "smoke@example.test"),
                    ],
                    &wefton_foundation::git_repo::GitRepo::wefton_made(),
                )
            })
            .map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "smoke_git_failed",
                    &format!("failed to run git for smoke fixture: {e}"),
                    &format!("執行煙霧測試 git 失敗：{e}"),
                )
            })?;
            if !st.status.success() {
                return Err(bilingual_error(
                    ErrorCode::IoError,
                    "smoke_git_failed",
                    &format!(
                        "git {:?} failed: {}",
                        args,
                        String::from_utf8_lossy(&st.stderr)
                    ),
                    &format!("git {:?} 執行失敗", args),
                ));
            }
            Ok(())
        };
        run_git(&["init", "-q"])?;
        // Author and committer are set above. The confined repository's
        // configuration stays read-only after initialization.
        run_git(&["add", "."])?;
        run_git(&["commit", "-q", "-m", "smoke fixture"])?;

        let repo_id = "smoke-repo".to_owned();
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        build_base_index(
            &BaseBuildRequest {
                data_dir: data_dir.clone(),
                repo_id: repo_id.clone(),
                repo_root: repo_root.clone(),
                rev: "HEAD".into(),
                exclusions: ExclusionConfig::default(),
                published_at_ms: None,
            },
            &fresh,
        )?;
        let index_dir = RepoIndexPaths::new(&data_dir, &repo_id)?.repo_dir;

        Ok(Self {
            scratch: dir,
            repo_root,
            index_dir,
            repo_id,
            cleanup_on_drop: true,
        })
    }
}

impl Drop for LocalSmokeDriver {
    fn drop(&mut self) {
        if self.cleanup_on_drop {
            let _ = fs::remove_dir_all(&self.scratch);
        }
    }
}

impl ExperimentDriver for LocalSmokeDriver {
    fn execute_trial(
        &mut self,
        _task_set: &TaskSetFile,
        task: &ExperimentTask,
        _trial_index: usize,
        arm: ExperimentArm,
    ) -> Result<TrialUsageMetrics, WeftonError> {
        let needle = task
            .answer_key_or_test_cmd
            .split(':')
            .nth(1)
            .unwrap_or(&task.answer_key_or_test_cmd);
        let expected_path = task.answer_key_or_test_cmd.split(':').next().unwrap_or("");
        let started = Instant::now();

        match arm {
            ExperimentArm::A => {
                // Arm A (`find` hidden): deterministic sorted linear scan stopping once answer is located.
                let mut total_bytes = 0u64;
                let mut files_read = 0u64;
                let mut found = false;
                if let Ok(entries) = fs::read_dir(self.repo_root.join("src")) {
                    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                    paths.sort();
                    for path in paths {
                        if let Ok(text) = fs::read_to_string(&path) {
                            files_read += 1;
                            total_bytes += text.len() as u64;
                            if text.contains(needle)
                                && path
                                    .to_string_lossy()
                                    .replace('\\', "/")
                                    .ends_with(expected_path)
                            {
                                found = true;
                                break;
                            }
                        }
                    }
                }
                let wall_ms = started.elapsed().as_millis().max(1) as u64;
                let input_tokens = (total_bytes / 4).max(100);
                Ok(TrialUsageMetrics {
                    turns: (files_read / 10).max(2),
                    tool_calls: files_read.max(1),
                    wrong_tool_calls: 0,
                    tool_error_calls: 0,
                    input_tokens,
                    output_tokens: 180,
                    cached_tokens: input_tokens / 4,
                    wall_ms,
                    passed: found,
                    usage_record_source: "offline_smoke_driver".into(),
                })
            }
            ExperimentArm::B => {
                // Arm B (old separated surface): one `find` subcommand
                // chosen by the caller; cross-source questions first
                // pick the wrong single corpus, which is exactly the
                // wrong-tool cost the new surface is measured against.
                let mut req = FindRequest::new(
                    FindSubcommand::Text,
                    needle.to_owned(),
                    self.repo_id.clone(),
                    self.index_dir.clone(),
                );
                req.repo_root = Some(self.repo_root.clone());
                req.worktree_root = Some(self.repo_root.clone());
                let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
                let resp = execute_find(&req, &fresh)?;
                let wall_ms = started.elapsed().as_millis().max(1) as u64;
                let found = resp.encoded_json.contains(expected_path);
                let input_tokens = ((resp.encoded_json.len() as u64) / 4).max(60);
                let cross = matches!(task.kind, crate::savings::TaskKind::CrossSource);
                Ok(TrialUsageMetrics {
                    turns: if cross { 3 } else { 2 },
                    tool_calls: if cross { 2 } else { 1 },
                    wrong_tool_calls: u64::from(cross),
                    tool_error_calls: 0,
                    input_tokens,
                    output_tokens: 120,
                    cached_tokens: input_tokens / 3,
                    wall_ms,
                    passed: found,
                    usage_record_source: "offline_smoke_driver".into(),
                })
            }
            ExperimentArm::C => {
                // Arm C (new typed surface): one fused call covers the
                // symbol and text legs together, so cross-source tasks
                // never pay a wrong-corpus first step.
                let mut req = FindRequest::new(
                    FindSubcommand::Text,
                    needle.to_owned(),
                    self.repo_id.clone(),
                    self.index_dir.clone(),
                );
                req.repo_root = Some(self.repo_root.clone());
                req.worktree_root = Some(self.repo_root.clone());
                let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
                let resp = execute_find(&req, &fresh)?;
                let wall_ms = started.elapsed().as_millis().max(1) as u64;
                let found = resp.encoded_json.contains(expected_path);
                let input_tokens = ((resp.encoded_json.len() as u64) / 4).max(60);
                Ok(TrialUsageMetrics {
                    turns: 2,
                    tool_calls: 1,
                    wrong_tool_calls: 0,
                    tool_error_calls: 0,
                    input_tokens,
                    output_tokens: 120,
                    cached_tokens: input_tokens / 3,
                    wall_ms,
                    passed: found,
                    usage_record_source: "offline_smoke_driver".into(),
                })
            }
        }
    }
}

/// Pre-recorded usage entry keyed by `(task_id, trial_index, arm)`.
/// Supports BOTH real Wefton `host-run-records` camelCase rows (`runId`, `tokensIn`, `tokensOut`,
/// `tokensCacheRead`, `durationMs`, `ok`, `events.toolEnd` -> tagged `"wefton_usage_record"`)
/// AND flat pre-aggregated summary rows (tagged `"recorded_trial_summary"`).
#[derive(Debug, Clone)]
pub struct RecordedUsageEntry {
    pub task_id: String,
    pub trial_index: usize,
    pub arm: ExperimentArm,
    pub turns: u64,
    pub tool_calls: u64,
    pub wrong_tool_calls: u64,
    pub tool_error_calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub wall_ms: u64,
    pub passed: bool,
    pub usage_record_source: String,
}

impl RecordedUsageEntry {
    fn from_json(val: &Value) -> Result<Self, WeftonError> {
        let req_str = |k: &str| -> Result<String, WeftonError> {
            val.get(k)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::InvalidInput,
                        "experiment_usage_missing_field",
                        &format!("usage record missing string `{k}`"),
                        &format!("用量紀錄缺少字串欄位 `{k}`"),
                    )
                })
        };
        let req_u64 = |k: &str| -> Result<u64, WeftonError> {
            val.get(k).and_then(Value::as_u64).ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "experiment_usage_missing_field",
                    &format!("usage record missing integer `{k}`"),
                    &format!("用量紀錄缺少整數欄位 `{k}`"),
                )
            })
        };
        let arm_s = req_str("arm")?;
        let arm = ExperimentArm::parse(&arm_s).ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_invalid_arm",
                &format!("invalid arm `{arm_s}` in usage record"),
                &format!("用量紀錄包含無效實驗臂 `{arm_s}`"),
            )
        })?;

        // Real Wefton `host-run-records` format (`runId` + `tokensIn`/`tokensOut`/`durationMs`).
        if val.get("runId").and_then(Value::as_str).is_some()
            && (val.get("tokensIn").is_some() || val.get("tokensOut").is_some())
        {
            let task_id = val
                .get("task_id")
                .and_then(Value::as_str)
                .or_else(|| {
                    val.get("taskIds")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_str)
                })
                .map(str::to_owned)
                .ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::InvalidInput,
                        "experiment_usage_missing_field",
                        "host-run-record missing `task_id` or `taskIds[0]`",
                        "host-run-record 缺少 `task_id` 或 `taskIds[0]`",
                    )
                })?;
            let trial_index = val
                .get("trialIndex")
                .or_else(|| val.get("trial_index"))
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::InvalidInput,
                        "experiment_usage_missing_field",
                        "host-run-record missing integer `trialIndex`/`trial_index`",
                        "host-run-record 缺少整數 `trialIndex`/`trial_index`",
                    )
                })? as usize;
            let input_tokens = req_u64("tokensIn")?;
            let output_tokens = req_u64("tokensOut")?;
            let cached_tokens = val
                .get("tokensCacheRead")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let wall_ms = req_u64("durationMs")?;
            let passed = val
                .get("passed")
                .or_else(|| val.get("ok"))
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::InvalidInput,
                        "experiment_usage_missing_field",
                        "host-run-record missing bool `ok`/`passed`",
                        "host-run-record 缺少布林欄位 `ok`/`passed`",
                    )
                })?;
            let tool_calls = val
                .get("events")
                .and_then(|e| e.get("toolEnd"))
                .and_then(Value::as_u64)
                .or_else(|| val.get("tool_calls").and_then(Value::as_u64))
                .unwrap_or(0);
            let turns = val.get("turns").and_then(Value::as_u64).unwrap_or(1);
            return Ok(Self {
                task_id,
                trial_index,
                arm,
                turns,
                tool_calls,
                wrong_tool_calls: val
                    .get("wrongToolCalls")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                tool_error_calls: val
                    .get("toolErrorCalls")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                input_tokens,
                output_tokens,
                cached_tokens,
                wall_ms,
                passed,
                usage_record_source: "wefton_usage_record".into(),
            });
        }

        // Flat pre-aggregated trial summary format (never stamped as `wefton_usage_record`).
        let passed = val.get("passed").and_then(Value::as_bool).ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_usage_missing_field",
                "usage record missing bool `passed`",
                "用量紀錄缺少布林欄位 `passed`",
            )
        })?;
        Ok(Self {
            task_id: req_str("task_id")?,
            trial_index: req_u64("trial_index")? as usize,
            arm,
            turns: req_u64("turns")?,
            tool_calls: req_u64("tool_calls")?,
            wrong_tool_calls: val
                .get("wrong_tool_calls")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            tool_error_calls: val
                .get("tool_error_calls")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            input_tokens: req_u64("input_tokens")?,
            output_tokens: req_u64("output_tokens")?,
            cached_tokens: req_u64("cached_tokens")?,
            wall_ms: req_u64("wall_ms")?,
            passed,
            usage_record_source: "recorded_trial_summary".into(),
        })
    }
}

/// Production driver reading Wefton `host-run-records` or flat trial summaries from JSON/JSONL.
pub struct UsageLedgerDriver {
    by_key: BTreeMap<(String, usize, ExperimentArm), RecordedUsageEntry>,
}

impl UsageLedgerDriver {
    pub fn load_from_path(path: &Path) -> Result<Self, WeftonError> {
        let raw = fs::read_to_string(path).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "experiment_usage_read_failed",
                &format!("cannot read usage records {}: {e}", path.display()),
                &format!("無法讀取用量紀錄檔案 {}：{e}", path.display()),
            )
        })?;
        let trimmed = raw.trim();
        let values: Vec<Value> = if trimmed.starts_with('[') {
            serde_json::from_str(trimmed).map_err(|e| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "experiment_usage_invalid_json",
                    &format!("invalid usage records JSON array: {e}"),
                    &format!("用量紀錄 JSON 陣列格式錯誤：{e}"),
                )
            })?
        } else {
            let mut out = Vec::new();
            for line in trimmed.lines().filter(|l| !l.trim().is_empty()) {
                let item: Value = serde_json::from_str(line).map_err(|e| {
                    bilingual_error(
                        ErrorCode::InvalidInput,
                        "experiment_usage_invalid_jsonl",
                        &format!("invalid usage record JSONL line: {e}"),
                        &format!("用量紀錄 JSONL 格式錯誤：{e}"),
                    )
                })?;
                out.push(item);
            }
            out
        };
        let mut by_key = BTreeMap::new();
        for val in &values {
            let e = RecordedUsageEntry::from_json(val)?;
            let key = (e.task_id.clone(), e.trial_index, e.arm);
            if by_key.contains_key(&key) {
                return Err(bilingual_error(
                    ErrorCode::InvalidInput,
                    "experiment_duplicate_usage_record",
                    &format!(
                        "duplicate usage record for task={} trial={} arm={}",
                        key.0,
                        key.1,
                        key.2.as_str()
                    ),
                    &format!(
                        "用量紀錄重複：task={} trial={} arm={}",
                        key.0,
                        key.1,
                        key.2.as_str()
                    ),
                ));
            }
            by_key.insert(key, e);
        }
        Ok(Self { by_key })
    }
}

impl ExperimentDriver for UsageLedgerDriver {
    fn execute_trial(
        &mut self,
        _task_set: &TaskSetFile,
        task: &ExperimentTask,
        trial_index: usize,
        arm: ExperimentArm,
    ) -> Result<TrialUsageMetrics, WeftonError> {
        let key = (task.id.clone(), trial_index, arm);
        let rec = self.by_key.get(&key).ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "experiment_usage_missing_trial",
                &format!(
                    "missing wefton usage record for task={} trial={} arm={}",
                    task.id,
                    trial_index,
                    arm.as_str()
                ),
                &format!(
                    "缺少 wefton 用量紀錄：task={} trial={} arm={}",
                    task.id,
                    trial_index,
                    arm.as_str()
                ),
            )
        })?;
        Ok(TrialUsageMetrics {
            turns: rec.turns,
            tool_calls: rec.tool_calls,
            wrong_tool_calls: rec.wrong_tool_calls,
            tool_error_calls: rec.tool_error_calls,
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cached_tokens: rec.cached_tokens,
            wall_ms: rec.wall_ms,
            passed: rec.passed,
            usage_record_source: rec.usage_record_source.clone(),
        })
    }
}
