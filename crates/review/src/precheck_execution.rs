use super::*;
use wefton_feature_ports::required_checks::{
    CARGO_COMPONENT_UNAVAILABLE, CARGO_TARGET_UNAVAILABLE, cargo_target_unavailable, command_digest,
};
/// Free room a cross-target step needs in every folder it writes to before it
/// is started. With less it is `not_run_here`; a step that starts and then
/// runs out fails, as its exit code says.
pub(super) const CROSS_MIN_FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// One line more for a failed step that ran out of room: which folder was
/// full, how much it had and what helps. A check writes to the data disk.
pub(super) fn full_disk_line(
    evidence: &CheckRunEvidence,
    folder: &Path,
    free: Option<u64>,
) -> Option<String> {
    let full = [&evidence.stdout_tail, &evidence.stderr_tail]
        .into_iter()
        .flatten()
        .any(|text| text.contains("No space left on device"));
    if !full {
        return None;
    }
    let folder = folder.display();
    let (had, had_zh) = free.map_or_else(
        || ("an unknown amount".to_owned(), "未知".to_owned()),
        |free| {
            let gib = format!("{:.1} GiB", free as f64 / 1_073_741_824.0);
            (gib.clone(), gib)
        },
    );
    Some(format!(
        "\nThe disk of the build folder `{folder}` was full; it had {had} free when the step started. Free room on that disk, or use a data folder on a larger one (`--data-dir` or WEFTON_DATA_DIR). / 建置資料夾 `{folder}` 所在磁碟已滿；步驟開始時可用空間為 {had_zh}。請清出該磁碟空間，或改用較大磁碟上的資料夾（`--data-dir` 或 WEFTON_DATA_DIR）。"
    ))
}

pub(super) fn parse_first_unsigned_before(text: &str, marker: &str) -> Option<u64> {
    let idx = text.find(marker)?;
    let prefix = text[..idx].trim_end();
    let digits_start = prefix
        .char_indices()
        .rfind(|(_, ch)| !ch.is_ascii_digit())
        .map_or(0, |(pos, ch)| pos + ch.len_utf8());
    prefix[digits_start..].parse::<u64>().ok()
}

pub(super) fn report_gate_accepts_status(status: &str) -> bool {
    matches!(status, "passed" | "not_run_here")
}

/// Free bytes of the disk that holds `path`; a folder not made yet is read at
/// its nearest existing parent. `None` when the disk could not be read.
pub(super) fn free_bytes_available(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
) -> Option<u64> {
    path.ancestors()
        .find_map(|at| filesystem.disk_space(at).ok())
        .map(|(_, free)| free)
}

/// Decide BEFORE the run whether a cross-target step can run here at all.
/// `free_bytes` is handed in so tests can fake a full disk without touching
/// the host. Returns the `not_run_here` reason when the step must not be
/// started.
pub(super) fn cross_prerun_unavailable(
    step: &CheckStepPlan,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
    dirs: &[PathBuf],
) -> Option<String> {
    if !step.cross {
        return None;
    }
    if let Some(reason) = &step.unavailable_reason {
        return Some(reason.clone());
    }
    for dir in dirs {
        match free_bytes(dir) {
            Some(free) if free >= CROSS_MIN_FREE_BYTES => {}
            Some(free) => {
                return Some(format!(
                    "only {free} bytes free in '{}' (at least {CROSS_MIN_FREE_BYTES} bytes / 2 GiB required); the cross step was not started",
                    dir.display()
                ));
            }
            None => {
                return Some(format!(
                    "free space in '{}' is unknown (at least {CROSS_MIN_FREE_BYTES} bytes / 2 GiB required); the cross step was not started",
                    dir.display()
                ));
            }
        }
    }
    None
}

pub(super) fn cross_not_run_here_detail(
    step: &CheckStepPlan,
    _evidence: Option<&CheckRunEvidence>,
) -> Option<String> {
    // Decided before the run: only the gate reason counts. After a run only
    // the exit code counts (0 passed, anything else failed), so output text
    // never turns a finished step into `not_run_here`.
    if !step.cross {
        return None;
    }
    step.unavailable_reason.clone()
}

pub(super) fn not_run_here_message(skipped: &[(String, String)]) -> String {
    let listed = skipped
        .iter()
        .map(|(id, why)| format!("`{id}` ({why})"))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "Precheck complete. Step {listed} was not run here. You can report COMPLETE / 前置檢查已完成；步驟 {listed} 未在此執行。可以回報 COMPLETE"
    )
}

pub(super) fn combine_outcome(
    passed_count: u64,
    not_run_here_count: u64,
    not_run_here_steps: &[(String, String)],
    first_failure: Option<(String, &'static str, String)>,
) -> (String, String, Option<String>, String) {
    match first_failure {
        None if not_run_here_count > 0 && passed_count == 0 => {
            let (first_id, _) = not_run_here_steps
                .first()
                .cloned()
                .unwrap_or_else(|| ("profile".into(), String::new()));
            (
                "check_unavailable".into(),
                "check_unavailable".into(),
                Some(first_id),
                nothing_could_run_message(not_run_here_steps),
            )
        }
        None if not_run_here_count > 0 => (
            "passed".into(),
            "passed".into(),
            None,
            not_run_here_message(not_run_here_steps),
        ),
        None => (
            "passed".into(),
            "passed".into(),
            None,
            "All precheck steps passed / 所有前置檢查步驟均已通過".into(),
        ),
        Some((step_id, "check_unavailable", detail)) => (
            "check_unavailable".into(),
            "check_unavailable".into(),
            Some(step_id.clone()),
            format!(
                "Precheck unavailable at step `{step_id}` ({detail}) / 前置檢查在步驟 `{step_id}` 無法執行（{detail}）"
            ),
        ),
        Some((step_id, "precheck_timed_out", detail)) => (
            "timed_out".into(),
            "precheck_timed_out".into(),
            Some(step_id.clone()),
            format!(
                "Precheck timed out at step `{step_id}` ({detail}) / 前置檢查在步驟 `{step_id}` 逾時（{detail}）"
            ),
        ),
        Some((step_id, _, detail)) => (
            "failed".into(),
            "precheck_failed".into(),
            Some(step_id.clone()),
            format!(
                "Precheck failed at step `{step_id}` ({detail}) / 前置檢查在步驟 `{step_id}` 失敗（{detail}）"
            ),
        ),
    }
}

pub(super) fn nothing_could_run_message(skipped: &[(String, String)]) -> String {
    let listed = skipped
        .iter()
        .map(|(id, why)| format!("`{id}` ({why})"))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "Precheck could not run here: step {listed} was not run here and no other step ran / 前置檢查無法在此執行：步驟 {listed} 未在此執行，且沒有其他步驟實際執行"
    )
}

pub(super) fn parse_step_counts(
    step: &CheckStepPlan,
    evidence: Option<&CheckRunEvidence>,
) -> JsonValue {
    let Some(row) = evidence else {
        return JsonValue::Object(BTreeMap::from([
            ("passed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("failed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("ignored".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            (
                "unavailable".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(
                    step.unavailable_reason.is_some(),
                ))),
            ),
        ]));
    };
    let mut combined = String::new();
    if let Some(out) = &row.stdout_tail {
        combined.push_str(out);
        combined.push('\n');
    }
    if let Some(err) = &row.stderr_tail {
        combined.push_str(err);
    }
    let mut passed = parse_first_unsigned_before(&combined, " passed;");
    let mut failed = parse_first_unsigned_before(&combined, " failed;");
    let ignored = parse_first_unsigned_before(&combined, " ignored;").unwrap_or(0);
    if passed.is_none() && failed.is_none() {
        let ok = !row.infra_error && !row.timed_out && row.exit_code == Some(0);
        passed = Some(u64::from(ok));
        failed = Some(u64::from(!ok));
    }
    let warning_count = combined.matches("warning:").count() as u64;
    let error_count = combined.matches("error:").count() as u64;
    JsonValue::Object(BTreeMap::from([
        (
            "passed".into(),
            JsonValue::Number(JsonNumber::Unsigned(passed.unwrap_or(0))),
        ),
        (
            "failed".into(),
            JsonValue::Number(JsonNumber::Unsigned(failed.unwrap_or(0))),
        ),
        (
            "ignored".into(),
            JsonValue::Number(JsonNumber::Unsigned(ignored)),
        ),
        (
            "warnings".into(),
            JsonValue::Number(JsonNumber::Unsigned(warning_count)),
        ),
        (
            "errors".into(),
            JsonValue::Number(JsonNumber::Unsigned(error_count)),
        ),
    ]))
}

pub(super) fn step_result_json(
    step: &CheckStepPlan,
    evidence: Option<&CheckRunEvidence>,
) -> JsonValue {
    step_result_with_target(step, evidence, false)
}

fn step_result_with_target(
    step: &CheckStepPlan,
    evidence: Option<&CheckRunEvidence>,
    missing_target: bool,
) -> JsonValue {
    let not_run_here = if missing_target {
        step.unavailable_reason.clone()
    } else {
        cross_not_run_here_detail(step, evidence)
    };
    let (
        status,
        rsn,
        executed,
        exit_code,
        timed_out,
        duration_ms,
        log_path,
        log_sha256,
        source_hash,
        stdout_tail,
        stderr_tail,
    ) = if let Some(detail) = not_run_here.clone() {
        if let Some(row) = evidence {
            (
                "not_run_here",
                Some("not_run_here"),
                true,
                row.exit_code.map_or(JsonValue::Null, |c| {
                    JsonValue::Number(JsonNumber::from_i64(i64::from(c)))
                }),
                row.timed_out,
                row.duration_ms,
                row.log_path.clone(),
                row.log_sha256.clone(),
                row.source_hash.clone(),
                row.stdout_tail.clone(),
                row.stderr_tail.clone(),
            )
        } else {
            (
                "not_run_here",
                Some("not_run_here"),
                false,
                JsonValue::Null,
                false,
                0u64,
                String::new(),
                String::new(),
                None,
                None,
                Some(detail),
            )
        }
    } else if let Some(unavailable) = &step.unavailable_reason {
        (
            "check_unavailable",
            Some("check_unavailable"),
            false,
            JsonValue::Null,
            false,
            0u64,
            String::new(),
            String::new(),
            None,
            None,
            Some(unavailable.clone()),
        )
    } else if let Some(row) = evidence {
        let (st, rsn) = if row.infra_error {
            ("check_unavailable", Some("check_unavailable"))
        } else if row.timed_out {
            ("timed_out", Some("precheck_timed_out"))
        } else if row.exit_code == Some(0) {
            ("passed", None)
        } else {
            ("failed", Some("precheck_failed"))
        };
        (
            st,
            rsn,
            true,
            row.exit_code.map_or(JsonValue::Null, |c| {
                JsonValue::Number(JsonNumber::from_i64(i64::from(c)))
            }),
            row.timed_out,
            row.duration_ms,
            row.log_path.clone(),
            row.log_sha256.clone(),
            row.source_hash.clone(),
            row.stdout_tail.clone(),
            row.stderr_tail.clone(),
        )
    } else {
        (
            "skipped",
            None,
            false,
            JsonValue::Null,
            false,
            0u64,
            String::new(),
            String::new(),
            None,
            None,
            None,
        )
    };
    let step_counts = if status == "not_run_here" {
        JsonValue::Object(BTreeMap::from([
            ("passed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("failed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("ignored".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            (
                "notRunHere".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
        ]))
    } else {
        parse_step_counts(step, evidence)
    };
    let unavailable_reason_out = not_run_here
        .clone()
        .or_else(|| step.unavailable_reason.clone());
    JsonValue::Object(BTreeMap::from([
        ("stepId".into(), JsonValue::String(step.step_id.clone())),
        (
            "order".into(),
            JsonValue::Number(JsonNumber::Unsigned(step.order as u64)),
        ),
        ("kind".into(), JsonValue::String(step.kind.clone())),
        (
            "argv".into(),
            JsonValue::Array(step.argv.iter().cloned().map(JsonValue::String).collect()),
        ),
        ("status".into(), JsonValue::String(status.into())),
        ("reason".into(), nullable_str(rsn)),
        ("executed".into(), JsonValue::Bool(executed)),
        ("exitCode".into(), exit_code),
        ("timedOut".into(), JsonValue::Bool(timed_out)),
        (
            "durationMs".into(),
            JsonValue::Number(JsonNumber::Unsigned(duration_ms)),
        ),
        ("target".into(), JsonValue::String(step.target.clone())),
        ("cross".into(), JsonValue::Bool(step.cross)),
        ("linked".into(), JsonValue::Bool(step.linked)),
        (
            "toolchainDigest".into(),
            nullable_str(step.toolchain_digest.as_deref()),
        ),
        (
            "imageDigest".into(),
            nullable_str(step.image_digest.as_deref()),
        ),
        ("logPath".into(), JsonValue::String(log_path)),
        ("logSha256".into(), JsonValue::String(log_sha256)),
        ("sourceHash".into(), nullable_str(source_hash.as_deref())),
        ("counts".into(), step_counts),
        (
            "unavailableReason".into(),
            nullable_str(unavailable_reason_out.as_deref()),
        ),
        (
            "failureMapping".into(),
            JsonValue::String(step.failure_mapping.clone()),
        ),
        ("stdoutTail".into(), nullable_str(stdout_tail.as_deref())),
        ("stderrTail".into(), nullable_str(stderr_tail.as_deref())),
    ]))
}

pub(super) struct ExecutedManifest {
    pub(super) status: String,
    pub(super) reason: String,
    pub(super) failing_step: Option<String>,
    pub(super) message: String,
    pub(super) steps_json: Vec<JsonValue>,
    pub(super) check_rows: Vec<JsonValue>,
    pub(super) counts_json: JsonValue,
    pub(super) invocation_count: u64,
    pub(super) source_hash: Option<String>,
}

pub(super) fn execute_manifest_steps(
    state: &dyn StatePorts,
    env: &dyn CheckEnvironmentPort,
    project_id: &str,
    task_id: &str,
    worktree_path: &Path,
    manifest: &CheckManifest,
) -> Result<ExecutedManifest, WeftonError> {
    if let Some(reason) = &manifest.unavailable_reason {
        let cross_only = manifest.unavailable_step.as_deref().is_some_and(|id| {
            manifest
                .steps
                .iter()
                .any(|step| step.step_id == id && step.cross)
        });
        if !cross_only {
            let steps_json: Vec<JsonValue> = manifest
                .steps
                .iter()
                .map(|step| step_result_json(step, None))
                .collect();
            let detail = manifest
                .unavailable_detail
                .as_deref()
                .unwrap_or("required check environment is unavailable");
            let step_label = manifest.unavailable_step.as_deref().unwrap_or("profile");
            let message = format!(
                "Precheck unavailable for step `{step_label}`: {detail} / 檢查步驟 `{step_label}` 無法執行：{detail}"
            );
            let counts_json = JsonValue::Object(BTreeMap::from([
                (
                    "total".into(),
                    JsonValue::Number(JsonNumber::Unsigned(manifest.steps.len() as u64)),
                ),
                ("passed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                ("failed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                (
                    "unavailable".into(),
                    JsonValue::Number(JsonNumber::Unsigned(
                        manifest
                            .steps
                            .iter()
                            .filter(|s| s.unavailable_reason.is_some())
                            .count()
                            .max(1) as u64,
                    )),
                ),
                (
                    "notRunHere".into(),
                    JsonValue::Number(JsonNumber::Unsigned(0)),
                ),
            ]));
            return Ok(ExecutedManifest {
                status: reason.clone(),
                reason: reason.clone(),
                failing_step: manifest.unavailable_step.clone(),
                message,
                steps_json,
                check_rows: Vec::new(),
                counts_json,
                invocation_count: 0,
                source_hash: None,
            });
        }
    }

    if manifest.steps.is_empty() {
        let counts_json = JsonValue::Object(BTreeMap::from([
            ("total".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("passed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("failed".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            (
                "unavailable".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            ),
            (
                "notRunHere".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            ),
        ]));
        return Ok(ExecutedManifest {
            status: "passed".into(),
            reason: "passed".into(),
            failing_step: None,
            message: "Precheck passed with no configured steps / 前置檢查通過（無設定步驟）".into(),
            steps_json: Vec::new(),
            check_rows: Vec::new(),
            counts_json,
            invocation_count: 0,
            source_hash: None,
        });
    }

    let executor = env.check_executor(project_id)?;
    let temp_parent = state.filesystem().bound_data_root()?.join("tmp");
    // Decide before any run whether each cross step can run here at all: a
    // step the gate rejects is never started and keeps its reason, so the
    // remaining steps run as if it were not there.
    let mut steps = manifest.steps.clone();
    // The seat whose sandbox limits and folders these checks run with.
    let space_id = state
        .project_store(project_id)?
        .get("tasks", task_id)?
        .and_then(|task| match task.fields.get("assignee") {
            Some(JsonValue::String(id)) => Some(id.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let filesystem = state.filesystem();
    let folders = filesystem.sandbox_write_folders(project_id, &space_id)?;
    // Where the builds go, and the room there before anything runs.
    let build_folder = folders.first().cloned().unwrap_or_default();
    let build_room = free_bytes_available(filesystem, &build_folder);
    for step in &mut steps {
        if step.cross && step.unavailable_reason.is_none() {
            step.unavailable_reason = cross_prerun_unavailable(
                step,
                &|folder| free_bytes_available(filesystem, folder),
                &folders,
            );
        }
    }
    let mut evidence: Vec<CheckRunEvidence> = Vec::with_capacity(steps.len());
    let mut step_by_name: BTreeMap<String, CheckRunEvidence> = BTreeMap::new();
    let mut unavailable_error: Option<(String, String)> = None;
    let mut missing_targets = std::collections::BTreeSet::new();

    for step in &mut steps {
        if step.cross && step.unavailable_reason.is_some() {
            continue;
        }
        let def = CheckDefinition {
            name: step.step_id.clone(),
            argv: step.argv.clone(),
            sandbox: step.sandbox,
            timeout_s: (step.limits.timeout_ms / 1000).max(1),
            limits: crate::verify_checks::CheckLimitsSpec {
                wall_s: (step.limits.timeout_ms / 1000).max(1),
                cpu_s: (step.limits.timeout_ms / 1000).max(1),
                memory: None,
                processes: None,
                write: None,
                measured_ms: None,
            },
        };
        let cwd = if step.cwd == "." || step.cwd.is_empty() {
            worktree_path.to_string_lossy().into_owned()
        } else {
            worktree_path.join(&step.cwd).to_string_lossy().into_owned()
        };
        let req = RunChecksRequest {
            space_id: space_id.clone(),
            root: worktree_path.to_path_buf(),
            temp_parent: temp_parent.clone(),
            cwd,
            commands: vec![def],
            timeout_ms: step.limits.timeout_ms,
            log_dir: PathBuf::from("verify"),
            allowed_executables: step.allowed_executables.clone(),
            sandbox_work_read_write: true,
            data_dir: None,
            project_id: Some(project_id.to_owned()),
            refs: Vec::new(),
            cancel_ref: Some(task_id.to_owned()),
            cancel_phase: crate::verify_copy_holds::CheckTaskPhase::BeforeReport,
            hidden: None,
        };
        match run_checks(executor.as_ref(), &req) {
            Ok(mut rows) => {
                for row in rows.drain(..) {
                    step_by_name.insert(row.name.clone(), row.clone());
                    evidence.push(row);
                }
            }
            Err(err) if cargo_target_unavailable(&err) => {
                missing_targets.insert(step.step_id.clone());
                step.unavailable_reason = Some(err.message);
            }
            Err(err)
                if step.cross
                    && err.code == ErrorCode::Unsupported
                    && err.details.get("reason").and_then(as_str)
                        == Some(CARGO_COMPONENT_UNAVAILABLE) =>
            {
                step.unavailable_reason = Some(err.message);
            }
            Err(err) => {
                let reason_text = err.message.clone();
                let synthetic = CheckRunEvidence {
                    name: step.step_id.clone(),
                    argv: step.argv.clone(),
                    hidden: None,
                    exit_code: None,
                    timed_out: false,
                    duration_ms: 0,
                    log_path: String::new(),
                    log_sha256: String::new(),
                    run_id: String::new(),
                    spawn_error: Some(reason_text.clone()),
                    isolation: crate::verify_exec::CheckIsolation::Process,
                    infra_error: true,
                    stdout_tail: None,
                    stderr_tail: Some(reason_text.clone()),
                    output_truncated: false,
                    source_hash: None,
                    applied: None,
                    limit: None,
                };
                step_by_name.insert(step.step_id.clone(), synthetic.clone());
                evidence.push(synthetic);
                unavailable_error = Some((step.step_id.clone(), reason_text));
                break;
            }
        }
    }

    let mut steps_json = Vec::with_capacity(manifest.steps.len());
    let mut passed_count = 0u64;
    let mut failed_count = 0u64;
    let mut unavailable_count = 0u64;
    let mut not_run_here_count = 0u64;
    let mut not_run_here_steps: Vec<(String, String)> = Vec::new();
    let mut first_failure: Option<(String, &'static str, String)> = None;

    for step in &steps {
        let ev = step_by_name.get(&step.step_id);
        let missing_target = missing_targets.contains(&step.step_id);
        let mut row_json = step_result_with_target(step, ev, missing_target);
        if missing_target && let JsonValue::Object(row) = &mut row_json {
            row.insert(
                "unavailableCode".into(),
                JsonValue::String(CARGO_TARGET_UNAVAILABLE.into()),
            );
            if let Some(digest) = row.get("argv").and_then(command_digest) {
                row.insert("commandDigest".into(), JsonValue::String(digest));
            }
        }
        match as_object(&row_json)
            .and_then(|m| m.get("status"))
            .and_then(as_str)
        {
            Some("passed") => passed_count += 1,
            Some("not_run_here") => {
                not_run_here_count += 1;
                let why = as_object(&row_json)
                    .and_then(|m| m.get("unavailableReason"))
                    .and_then(as_str)
                    .unwrap_or("not runnable here")
                    .to_owned();
                not_run_here_steps.push((step.step_id.clone(), why));
            }
            Some("check_unavailable") => {
                unavailable_count += 1;
                if first_failure.is_none() {
                    let detail = unavailable_error
                        .as_ref()
                        .filter(|(id, _)| id == &step.step_id)
                        .map(|(_, msg)| msg.clone())
                        .unwrap_or_else(|| "check runtime unavailable".into());
                    first_failure = Some((step.step_id.clone(), "check_unavailable", detail));
                }
            }
            Some("timed_out") => {
                failed_count += 1;
                if first_failure.is_none() {
                    first_failure = Some((
                        step.step_id.clone(),
                        "precheck_timed_out",
                        "step timed out".into(),
                    ));
                }
            }
            Some("failed") => {
                failed_count += 1;
                if first_failure.is_none() {
                    let code = ev
                        .and_then(|e| e.exit_code)
                        .map_or_else(|| "unknown".into(), |c| format!("exit {c}"));
                    first_failure = Some((step.step_id.clone(), "precheck_failed", code));
                }
            }
            _ => {}
        }
        steps_json.push(row_json);
    }

    let (status, reason, failing_step, message) = if first_failure.is_none()
        && !missing_targets.is_empty()
        && (passed_count > 0 || missing_targets.len() as u64 == not_run_here_count)
    {
        (
            "not_run_here".into(),
            "not_run_here".into(),
            None,
            not_run_here_message(&not_run_here_steps),
        )
    } else {
        combine_outcome(
            passed_count,
            not_run_here_count,
            &not_run_here_steps,
            first_failure,
        )
    };
    let full = failing_step
        .as_ref()
        .filter(|_| status == "failed")
        .and_then(|id: &String| step_by_name.get(id))
        .and_then(|row| full_disk_line(row, &build_folder, build_room));
    let message: String = match full {
        Some(line) => format!("{message}{line}"),
        None => message,
    };

    let counts_json = JsonValue::Object(BTreeMap::from([
        (
            "total".into(),
            JsonValue::Number(JsonNumber::Unsigned(manifest.steps.len() as u64)),
        ),
        (
            "passed".into(),
            JsonValue::Number(JsonNumber::Unsigned(passed_count)),
        ),
        (
            "failed".into(),
            JsonValue::Number(JsonNumber::Unsigned(failed_count)),
        ),
        (
            "unavailable".into(),
            JsonValue::Number(JsonNumber::Unsigned(unavailable_count)),
        ),
        (
            "notRunHere".into(),
            JsonValue::Number(JsonNumber::Unsigned(not_run_here_count)),
        ),
    ]));

    let check_rows = evidence.iter().map(check_row).collect();
    let invocation_count = evidence.len() as u64;
    let source_hash = evidence.iter().find_map(|entry| entry.source_hash.clone());
    Ok(ExecutedManifest {
        status,
        reason,
        failing_step,
        message,
        steps_json,
        check_rows,
        counts_json,
        invocation_count,
        source_hash,
    })
}

#[cfg(test)]
#[path = "precheck_execution_tests.rs"]
mod precheck_not_run_here_tests;
