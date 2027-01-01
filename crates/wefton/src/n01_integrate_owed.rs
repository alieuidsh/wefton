//! Owed (non-blocking) platform checks for `review integrate --json`.
//!
//! A merge never blocks on a platform the user marked non-blocking: the batch
//! gate records an owed check, status surfaces it, promotion proceeds, and
//! `run_owed` executes the check against the promoted tip once that platform is
//! available. A failing owed check creates or reopens a fix task row.

use std::collections::BTreeMap;
use std::path::PathBuf;

use wefton_cli::cli_output::ExitCode;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_review::verify_checks::{CheckDefinition, sandbox_check_executables};
use wefton_review::verify_exec::{RunChecksRequest, run_checks};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StatePorts, StoredRecord};

use super::super::{Git, Repo, repo_unavailable};
use super::{Request, hold_body, refusal, strings_field, text_field, u64_field};

#[derive(Debug, Clone)]
pub(super) struct OwedSpec {
    pub id: String,
    pub platform: String,
    pub argv: Vec<String>,
    pub timeout_s: u64,
}

fn valid_platform(value: &str) -> bool {
    matches!(value, "linux" | "windows" | "macos")
}

fn valid_check_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn parse_argv(value: Option<&JsonValue>) -> Vec<String> {
    let Some(JsonValue::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| match v {
            JsonValue::String(s) if !s.is_empty() && !s.contains('\0') => Some(s.clone()),
            _ => None,
        })
        .collect()
}

/// Extract non-blocking / post-promotion platform checks that the batch gate
/// on `current_platform` should record as owed instead of blocking on.
pub(super) fn owed_specs_for_policy(policy: &JsonValue, current_platform: &str) -> Vec<OwedSpec> {
    let mut specs = Vec::new();
    let Some(JsonValue::Object(root)) = Some(policy) else {
        return specs;
    };
    let Some(JsonValue::Object(integration)) = root.get("integration") else {
        return specs;
    };
    let mut covered_platforms = Vec::new();
    if let Some(JsonValue::Array(items)) = integration.get("owedChecks") {
        for item in items {
            let JsonValue::Object(obj) = item else {
                continue;
            };
            let id = match obj.get("id") {
                Some(JsonValue::String(s)) if valid_check_id(s) => s.clone(),
                _ => continue,
            };
            let platform = match obj.get("platform") {
                Some(JsonValue::String(s)) if valid_platform(s) => s.clone(),
                _ => continue,
            };
            let argv = parse_argv(obj.get("argv"));
            let timeout_s = match obj.get("timeout_s") {
                Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n > 0 => (*n).min(600),
                _ => 60,
            };
            covered_platforms.push(platform.clone());
            specs.push(OwedSpec {
                id,
                platform,
                argv,
                timeout_s,
            });
        }
    }
    if let Some(JsonValue::Array(platforms)) = integration.get("nonBlockingPlatforms") {
        for item in platforms {
            let JsonValue::String(platform) = item else {
                continue;
            };
            if !valid_platform(platform)
                || platform == current_platform
                || covered_platforms.contains(platform)
            {
                continue;
            }
            covered_platforms.push(platform.clone());
            specs.push(OwedSpec {
                id: format!("{platform}-gate"),
                platform: platform.clone(),
                argv: Vec::new(),
                timeout_s: 60,
            });
        }
    }
    specs
}

fn summary_of(record: &StoredRecord) -> JsonValue {
    let mut item = BTreeMap::new();
    item.insert("id".into(), JsonValue::String(record.id.clone()));
    item.insert(
        "batch".into(),
        JsonValue::String(text_field(record, "batch").unwrap_or("").to_string()),
    );
    item.insert(
        "platform".into(),
        JsonValue::String(text_field(record, "platform").unwrap_or("").to_string()),
    );
    item.insert(
        "checkId".into(),
        JsonValue::String(text_field(record, "checkId").unwrap_or("").to_string()),
    );
    item.insert(
        "tip".into(),
        JsonValue::String(text_field(record, "tip").unwrap_or("").to_string()),
    );
    item.insert(
        "state".into(),
        JsonValue::String(text_field(record, "state").unwrap_or("owed").to_string()),
    );
    if let Some(promoted) = text_field(record, "promotedMain").filter(|s| !s.is_empty()) {
        item.insert(
            "promotedMain".into(),
            JsonValue::String(promoted.to_string()),
        );
    }
    if let Some(fix_id) = text_field(record, "fixTaskId").filter(|s| !s.is_empty()) {
        item.insert("fixTaskId".into(), JsonValue::String(fix_id.to_string()));
    }
    JsonValue::Object(item)
}

/// Record owed non-blocking platform checks for a gated batch.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_owed_for_batch(
    state: &dyn StatePorts,
    project: &str,
    batch_id: &str,
    integration_ref: &str,
    stacked_tip: &str,
    members: &[String],
    policy: &JsonValue,
    actor: &str,
) -> Result<Vec<JsonValue>, WeftonError> {
    let (_, specs) = super::receipt::plan(policy)?;
    let mut out = Vec::new();
    for spec in specs {
        let digest = wefton_foundation::sha256_hex(
            format!(
                "{project}:{batch_id}:{}:{}:{stacked_tip}",
                spec.platform, spec.id
            )
            .as_bytes(),
        );
        let id = format!("owed_{}", &digest[..16]);
        let existing = wefton_review::integration_queue::load_owed(state, project, &id)?;
        if let Some(record) = existing {
            out.push(summary_of(&record));
            continue;
        }
        let mut fields = BTreeMap::new();
        fields.insert("projectId".into(), JsonValue::String(project.to_string()));
        fields.insert(
            "policyDigest".into(),
            JsonValue::String(policy_hash(policy)),
        );
        fields.insert("batch".into(), JsonValue::String(batch_id.to_string()));
        fields.insert(
            "integrationRef".into(),
            JsonValue::String(integration_ref.to_string()),
        );
        fields.insert("tip".into(), JsonValue::String(stacked_tip.to_string()));
        fields.insert("platform".into(), JsonValue::String(spec.platform));
        fields.insert("checkId".into(), JsonValue::String(spec.id));
        fields.insert(
            "argv".into(),
            JsonValue::Array(spec.argv.into_iter().map(JsonValue::String).collect()),
        );
        fields.insert(
            "timeoutS".into(),
            JsonValue::Number(JsonNumber::Unsigned(spec.timeout_s)),
        );
        fields.insert("state".into(), JsonValue::String("owed".into()));
        fields.insert("promotedMain".into(), JsonValue::String(String::new()));
        fields.insert("fixTaskId".into(), JsonValue::String(String::new()));
        fields.insert(
            "members".into(),
            JsonValue::Array(members.iter().cloned().map(JsonValue::String).collect()),
        );
        fields.insert("updatedBy".into(), JsonValue::String(actor.to_string()));
        let saved = wefton_review::integration_queue::save_owed(state, project, &id, fields)?;
        out.push(summary_of(&saved));
    }
    Ok(out)
}

/// Summaries of owed checks for `status`.
pub(super) fn owed_summaries(
    state: &dyn StatePorts,
    project: &str,
    batch_id_filter: Option<&str>,
) -> Result<Vec<JsonValue>, WeftonError> {
    let records = wefton_review::integration_queue::list_owed(state, project, batch_id_filter)?;
    Ok(records.iter().map(summary_of).collect())
}

fn policy_hash(policy: &JsonValue) -> String {
    wefton_foundation::sha256_hex(wefton_storage::st_audit_log::canonical_json(policy).as_bytes())
}
pub(super) fn matches_spec(row: &StoredRecord, spec: &OwedSpec, policy: &JsonValue) -> bool {
    text_field(row, "policyDigest") == Some(&policy_hash(policy))
        && row.fields.get("argv")
            == Some(&JsonValue::Array(
                spec.argv.iter().cloned().map(JsonValue::String).collect(),
            ))
        && u64_field(row, "timeoutS") == Some(spec.timeout_s)
}
fn resolve_owed_check_def(
    policy: &JsonValue,
    owed: &StoredRecord,
) -> Result<CheckDefinition, WeftonError> {
    let check_id = text_field(owed, "checkId").unwrap_or("owed-check");
    let platform = text_field(owed, "platform").unwrap_or("");
    let allowed = sandbox_check_executables();
    let (_, specs) = super::receipt::plan(policy)?;
    let spec = specs
        .into_iter()
        .find(|s| s.id == check_id && s.platform == platform)
        .ok_or_else(|| {
            refusal(
                "owed_check_unconfigured",
                "Owed check no longer configured",
                "待補檢查未設定",
            )
        })?;
    if !matches_spec(owed, &spec, policy) {
        return Err(refusal(
            "owed_policy_changed",
            "Owed check policy changed.",
            "待補檢查政策已變更。",
        ));
    }
    let argv = spec.argv;
    let timeout_s = spec.timeout_s;
    if argv.is_empty() || !allowed.iter().any(|exe| exe == &argv[0]) {
        return Err(refusal(
            "owed_check_unconfigured",
            "Owed check has no trusted executable command in project policy.",
            "待補檢查在專案政策中沒有受信任的執行指令。",
        ));
    }
    // The check keeps its own limits on an owed run too: the owed
    // entry's timeout stays the wall clock, and the definition carries
    // the rest when one names this check.
    let own = wefton_review::verify_checks::check_definition_of(policy, &spec.id);
    let limits = own.map_or(
        wefton_review::verify_checks::CheckLimitsSpec {
            wall_s: timeout_s,
            cpu_s: timeout_s,
            memory: None,
            processes: None,
            write: None,
            measured_ms: None,
        },
        |definition| wefton_review::verify_checks::CheckLimitsSpec {
            wall_s: timeout_s,
            cpu_s: definition.limits.cpu_s,
            memory: definition.limits.memory,
            processes: definition.limits.processes,
            write: definition.limits.write,
            measured_ms: None,
        },
    );
    Ok(CheckDefinition {
        name: check_id.to_string(),
        argv,
        sandbox: true,
        timeout_s,
        limits,
    })
}

fn fix_change(
    state: &dyn StatePorts,
    project: &str,
    owed: &StoredRecord,
    promoted_tip: &str,
    actor: &str,
) -> Result<(String, Option<AuditedChange>), WeftonError> {
    let batch = text_field(owed, "batch").unwrap_or("");
    let platform = text_field(owed, "platform").unwrap_or("");
    let check_id = text_field(owed, "checkId").unwrap_or("");
    let digest = wefton_foundation::sha256_hex(
        format!("owed-fix:{project}:{batch}:{platform}:{check_id}").as_bytes(),
    );
    let task_id = format!("task_{}", &digest[..32]);
    let store = state
        .project_store(project)
        .map_err(|_| repo_unavailable())?;
    let now = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    if let Some(existing) = store
        .get("tasks", &task_id)
        .map_err(|_| repo_unavailable())?
    {
        if text_field(&existing, "owedCheckId") != Some(&owed.id)
            || text_field(&existing, "projectId") != Some(project)
        {
            return Err(repo_unavailable());
        }
        if !matches!(
            text_field(&existing, "state"),
            Some("DONE" | "CANCELLED" | "FAILED" | "CLOSED")
        ) {
            return Ok((task_id, None));
        }
        if existing.fields.contains_key("integratedBatch")
            || wefton_feature_ports::review_freshness::selected_pass(&existing.fields).is_some()
            || store
                .get(wefton_review::integration_queue::QUEUE, &task_id)?
                .is_some()
            || wefton_review::integration_queue::active_batches(state, project)?
                .iter()
                .any(|batch| strings_field(batch, "members").contains(&task_id))
        {
            return Ok((task_id, None));
        }
        let owner = if let Some(id) = text_field(&existing, "assignee")
            && let Some(agent) = store.get("agents", id)?
            && text_field(&agent, "projectId") == Some(project)
            && text_field(&agent, "role") == Some("worker")
            && text_field(&agent, "status") != Some("RETIRED")
        {
            Some(id.to_owned())
        } else {
            None
        };
        let reopen_count = u64_field(&existing, "reopenCount")
            .unwrap_or(0)
            .saturating_add(1);
        let mut record = existing;
        for key in [
            "tip",
            "reviews",
            "integratedBatch",
            "report",
            "checks",
            "workerGeneration",
        ] {
            record.fields.remove(key);
        }
        let next = if let Some(owner) = owner {
            wefton_state_ports::assignee::set_holder(
                &mut record.fields,
                &owner,
                JsonValue::String(promoted_tip.to_owned()),
                None,
            )?;
            "ASSIGNED"
        } else {
            wefton_state_ports::assignee::clear_assignee(&mut record.fields)?;
            "READY"
        };
        record.fields.extend([
            ("state".into(), JsonValue::String(next.into())),
            ("sourceTip".into(), JsonValue::String(promoted_tip.into())),
            (
                "reopenCount".into(),
                JsonValue::Number(JsonNumber::Unsigned(reopen_count)),
            ),
            ("updatedAt".into(), JsonValue::String(now)),
        ]);
        return Ok((
            task_id,
            Some(AuditedChange::Replace {
                collection: "tasks".into(),
                record,
            }),
        ));
    }
    let members = strings_field(owed, "members");
    let mut fields = BTreeMap::new();
    fields.insert("projectId".into(), JsonValue::String(project.to_string()));
    fields.insert("state".into(), JsonValue::String("READY".into()));
    fields.insert("kind".into(), JsonValue::String("owed_check_fix".into()));
    fields.insert(
        "title".into(),
        JsonValue::String(format!(
            "Fix owed {platform} check `{check_id}` for {batch}"
        )),
    );
    fields.insert(
        "description".into(),
        JsonValue::String(format!(
            "Post-promotion owed check `{check_id}` failed on platform `{platform}` at promoted tip {promoted_tip} (batch {batch})."
        )),
    );
    fields.insert("sourceBatch".into(), JsonValue::String(batch.to_string()));
    fields.insert(
        "sourceTip".into(),
        JsonValue::String(promoted_tip.to_string()),
    );
    fields.insert("owedCheckId".into(), JsonValue::String(owed.id.clone()));
    fields.insert("platform".into(), JsonValue::String(platform.to_string()));
    fields.insert("checkId".into(), JsonValue::String(check_id.to_string()));
    fields.insert(
        "members".into(),
        JsonValue::Array(members.into_iter().map(JsonValue::String).collect()),
    );
    fields.insert("createdBy".into(), JsonValue::String(actor.to_string()));
    fields.insert("createdAt".into(), JsonValue::String(now.clone()));
    fields.insert("updatedAt".into(), JsonValue::String(now));
    fields.insert(
        "reopenCount".into(),
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    let record = InsertRecord {
        id: task_id.clone(),
        fields,
    };
    Ok((
        task_id,
        Some(AuditedChange::Insert {
            collection: "tasks".into(),
            record,
        }),
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn op_run_owed(
    state: &std::sync::Arc<dyn StatePorts>,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    actor: &str,
    request: &Request,
    _owner: super::OwnerCap,
) -> Result<(ExitCode, String), WeftonError> {
    let project = project_row.id.clone();
    let owed = if let Some(owed_id) = request.text("owed") {
        wefton_review::integration_queue::load_owed(state.as_ref(), &project, owed_id)?.ok_or_else(
            || {
                refusal(
                    "owed_check_unknown",
                    "Owed check is unknown.",
                    "待補檢查不存在。",
                )
            },
        )?
    } else if let Some(batch_id) = request.text("batch") {
        let records =
            wefton_review::integration_queue::list_owed(state.as_ref(), &project, Some(batch_id))?;
        records
            .into_iter()
            .find(|r| matches!(text_field(r, "state"), Some("owed" | "failed")))
            .ok_or_else(|| {
                refusal(
                    "owed_check_unknown",
                    "No open owed check for this batch.",
                    "此批次沒有未完成的待補檢查。",
                )
            })?
    } else {
        return Err(refusal(
            "integrate_bad_request",
            "run_owed needs an owed check id or batch id.",
            "執行待補檢查需要待補編號或批次編號。",
        ));
    };

    let batch_id = text_field(&owed, "batch").unwrap_or("").to_string();
    let platform = text_field(&owed, "platform").unwrap_or("").to_string();
    let check_id = text_field(&owed, "checkId").unwrap_or("").to_string();
    let promoted_tip = text_field(&owed, "promotedMain")
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let Some(promoted_tip) = promoted_tip else {
        return Err(super::hold_error(
            Some(&batch_id),
            None,
            "owed",
            "owed_not_promoted",
            "Owed check waits until the batch is promoted.",
            "待補檢查須等批次推進完成後再執行。",
            "promote",
            true,
            BTreeMap::from([("owed".into(), JsonValue::String(owed.id.clone()))]),
        ));
    };

    if platform != std::env::consts::OS || cfg!(windows) {
        return Err(super::hold_error(
            Some(&batch_id),
            None,
            "owed",
            "owed_platform_unavailable",
            "A check owed for another platform can only run there; this release runs owed checks on Linux only.",
            "欠其他平台的檢查只能在該平台執行；本版只在 Linux 上執行欠檢。",
            "inspect",
            false,
            BTreeMap::from([
                ("owed".into(), JsonValue::String(owed.id.clone())),
                ("platform".into(), JsonValue::String(platform)),
                ("checkId".into(), JsonValue::String(check_id)),
            ]),
        ));
    }

    let policy = project_row
        .fields
        .get("policy")
        .cloned()
        .unwrap_or(JsonValue::Object(BTreeMap::new()));
    let check_def = resolve_owed_check_def(&policy, &owed)?;

    // Check out the promoted tip in an isolated scratch clone and run the check.
    let root = state
        .filesystem()
        .bound_data_root()
        .map_err(|_| repo_unavailable())?;
    let tmp = root.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(|_| repo_unavailable())?;
    let scratch_dir = tempfile::Builder::new()
        .prefix("wefton-owed-")
        .tempdir_in(&tmp)
        .map_err(|_| repo_unavailable())?;
    let scratch: PathBuf = scratch_dir.path().to_path_buf();
    // Until the checks start, only wefton writes in this folder.
    let filling = git
        .port
        .filling_folder(&scratch)
        .map_err(|_| repo_unavailable())?;
    let source = repo.path.to_str().ok_or_else(repo_unavailable)?;
    repo.check()?;
    if !git.ok(
        &scratch,
        &[
            "clone",
            // A full copy: it borrows nothing from the project's object store,
            // and nothing run in it can reach that store through a hard link.
            "--no-hardlinks",
            "--no-checkout",
            "--no-tags",
            "--quiet",
            "--",
            source,
            ".",
        ],
    ) {
        return Err(repo_unavailable());
    }
    if !git.ok(&scratch, &["checkout", "--detach", &promoted_tip]) {
        return Err(repo_unavailable());
    }
    drop(filling);
    let leader = crate::n01_commands::review_support::agents_of(handles)
        .ok()
        .and_then(|agents| agents.current_leader(&project).ok().flatten())
        .unwrap_or_else(|| "leader".to_string());
    let executor = crate::app_entry::n01_checks::compose_batch_executor(
        &root,
        state.clone(),
        &project,
        &leader,
    )
    .map_err(|_| repo_unavailable())?;
    let results = run_checks(
        &executor,
        &RunChecksRequest {
            hidden: None,
            space_id: leader.clone(),
            root: scratch.clone(),
            temp_parent: tmp.clone(),
            cwd: scratch.to_string_lossy().into_owned(),
            commands: vec![check_def.clone()],
            timeout_ms: check_def.timeout_s * 1000,
            log_dir: PathBuf::from("verify"),
            allowed_executables: sandbox_check_executables(),
            sandbox_work_read_write: true,
            data_dir: None,
            project_id: Some(project.clone()),
            refs: Vec::new(),
            cancel_ref: None,
            cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::Reported,
        },
    )
    .map_err(|_| repo_unavailable())?;
    let [result] = results.as_slice() else {
        return Err(repo_unavailable());
    };
    use wefton_review::verify_exec::{CheckOutcome, check_outcome};
    let passed = match check_outcome(&project, result) {
        CheckOutcome::Passed => true,
        CheckOutcome::Failed { .. } => {
            // Partial evidence never blames the worker: the owed record
            // stays open for re-collection.
            if !super::receipt::complete(result) {
                return Err(refusal(
                    "owed_evidence_incomplete",
                    "Owed check did not produce complete evidence",
                    "待補檢查證據不完整",
                ));
            }
            false
        }
        CheckOutcome::Unfinished {
            limit,
            value,
            unit,
            command,
        } => {
            // A limit stopped the run: not a failure, so no repair task. The
            // owed record stays open for re-collection, and the evidence keeps
            // the limit with the command that raises it.
            let (en, zh) = unfinished_message(&check_id, &limit, value, &unit, &command);
            let owed_id = owed.id.clone();
            let mut row = owed;
            row.fields.extend([
                ("updatedBy".into(), JsonValue::String(actor.into())),
                ("state".into(), JsonValue::String("owed".into())),
                ("outcome".into(), JsonValue::String("unfinished".into())),
                ("evidence".into(), super::receipt::attempt(&project, result)),
            ]);
            let changes = vec![AuditedChange::Replace {
                collection: wefton_review::integration_queue::OWED.into(),
                record: row,
            }];
            let extra = BTreeMap::from([
                ("owed".into(), JsonValue::String(owed_id)),
                ("platform".into(), JsonValue::String(platform)),
                ("checkId".into(), JsonValue::String(check_id)),
                ("tip".into(), JsonValue::String(promoted_tip.clone())),
            ]);
            let body = hold_body(
                &project,
                Some(&batch_id),
                None,
                "owed",
                "owed_check_unfinished",
                &en,
                &zh,
                "raise",
                true,
                extra,
            );
            return super::machine::commit_result(
                state.as_ref(),
                &project,
                request,
                changes,
                (ExitCode::RuntimeFailure, body),
            );
        }
        CheckOutcome::CouldNotRun { .. } => {
            // Nothing judged the run: the owed record stays open for
            // re-collection, never a repair task.
            return Err(refusal(
                "owed_evidence_incomplete",
                "Owed check did not produce complete evidence",
                "待補檢查證據不完整",
            ));
        }
    };
    let mut changes = Vec::new();
    let mut extra = BTreeMap::from([
        ("owed".into(), JsonValue::String(owed.id.clone())),
        ("platform".into(), JsonValue::String(platform)),
        ("checkId".into(), JsonValue::String(check_id)),
        ("tip".into(), JsonValue::String(promoted_tip.clone())),
    ]);
    let mut row = owed;
    let (code, status, reason, en, zh, next) = if passed {
        (
            ExitCode::Success,
            "passed",
            "owed_check_passed",
            "Owed platform check passed.",
            "待補平台檢查已通過。",
            "done",
        )
    } else {
        let (id, fix) = fix_change(state.as_ref(), &project, &row, &promoted_tip, actor)?;
        changes.extend(fix);
        row.fields
            .insert("fixTaskId".into(), JsonValue::String(id.clone()));
        extra.insert("fixTaskId".into(), JsonValue::String(id));
        (
            ExitCode::RuntimeFailure,
            "failed",
            "owed_check_failed",
            "Owed platform check failed. Inspect the linked repair task.",
            "待補平台檢查失敗，請查看相關修復任務。",
            "fix",
        )
    };
    row.fields.extend([
        ("updatedBy".into(), JsonValue::String(actor.into())),
        ("state".into(), JsonValue::String(status.into())),
        ("outcome".into(), JsonValue::String(status.into())),
        ("evidence".into(), super::receipt::attempt(&project, result)),
    ]);
    changes.push(AuditedChange::Replace {
        collection: wefton_review::integration_queue::OWED.into(),
        record: row,
    });
    let body = hold_body(
        &project,
        Some(&batch_id),
        None,
        status,
        reason,
        en,
        zh,
        next,
        false,
        extra,
    );
    super::machine::commit_result(state.as_ref(), &project, request, changes, (code, body))
}

/// The collect message when a limit stopped the owed run: the limit and
/// the command that raises it, in both languages.
fn unfinished_message(
    check_id: &str,
    limit: &str,
    value: u64,
    unit: &str,
    command: &str,
) -> (String, String) {
    use wefton_feature_ports::required_checks::limit_words;
    let words = limit_words(limit);
    (
        format!(
            "Owed platform check `{check_id}` could not finish: {} limit {value} {unit} reached; {command}.",
            words.0,
        ),
        format!(
            "待補平台檢查 `{check_id}` 無法完成：{}上限 {value} {unit}已達；{command}。",
            words.1,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::super::receipt;
    use super::unfinished_message;
    use wefton_execution_ports::isolation_backend::{CheckLimitKind, CheckLimitRaise};
    use wefton_foundation::core_error::JsonValue;
    use wefton_review::verify_exec::{CheckIsolation, CheckLimitHit, CheckRunEvidence};

    #[test]
    fn owed_required_checks_accept_camel_case_policy() {
        let text = format!(
            r#"{{"requiredChecks":["check"],"integration":{{"owedChecks":[{{"id":"check","platform":"{}"}}]}}}}"#,
            std::env::consts::OS
        );
        let policy = wefton_storage::st_state_files::parse_json_text(&text).unwrap();
        assert_eq!(receipt::ignored_owed(&policy), vec!["check"]);
    }

    fn budget_memory() -> CheckLimitHit {
        CheckLimitHit {
            kind: CheckLimitKind::Memory,
            value: 1024,
            raise: CheckLimitRaise {
                own: false,
                key: "memory",
            },
            role: "worker".into(),
        }
    }

    fn evidence(hit: CheckLimitHit) -> CheckRunEvidence {
        CheckRunEvidence {
            name: "test".into(),
            argv: vec!["sh".into()],
            exit_code: Some(137),
            timed_out: false,
            duration_ms: 1,
            log_path: String::new(),
            log_sha256: String::new(),
            run_id: String::new(),
            spawn_error: None,
            isolation: CheckIsolation::Native,
            infra_error: false,
            stdout_tail: None,
            stderr_tail: None,
            hidden: None,
            output_truncated: false,
            source_hash: None,
            applied: None,
            limit: Some(hit),
        }
    }

    #[test]
    fn owed_unfinished_message_names_the_raise_command() {
        let answer = wefton_review::verify_exec::check_outcome("blog", &evidence(budget_memory()));
        let wefton_review::verify_exec::CheckOutcome::Unfinished {
            limit,
            value,
            unit,
            command,
        } = answer
        else {
            panic!("a limit hit is unfinished: {answer:?}");
        };
        let (en, zh) = unfinished_message("cargo-test", &limit, value, &unit, &command);
        assert!(en.contains("could not finish"), "{en}");
        assert!(en.contains("memory limit 1024 bytes reached"), "{en}");
        assert!(
            en.contains("wefton project limits set 'memory.worker=<size>' --project blog"),
            "{en}"
        );
        assert!(zh.contains("待補平台檢查"), "{zh}");
        assert!(zh.contains("記憶體上限 1024 bytes已達"), "{zh}");
    }

    #[test]
    fn owed_run_keeps_the_check_s_own_limits() {
        use super::{policy_hash, resolve_owed_check_def};
        use wefton_foundation::core_error::JsonNumber;
        use wefton_state_ports::store::StoredRecord;
        let policy = JsonValue::Object(
            [
                (
                    "sandbox_checks".to_string(),
                    JsonValue::Object(
                        [(
                            "t".to_string(),
                            JsonValue::Object(
                                [
                                    (
                                        "argv".to_string(),
                                        JsonValue::Array(vec![JsonValue::String("sh".into())]),
                                    ),
                                    (
                                        "wall_s".to_string(),
                                        JsonValue::Number(JsonNumber::Unsigned(300)),
                                    ),
                                    (
                                        "cpu_s".to_string(),
                                        JsonValue::Number(JsonNumber::Unsigned(111)),
                                    ),
                                    ("memory".to_string(), JsonValue::String("1g".into())),
                                    (
                                        "processes".to_string(),
                                        JsonValue::Number(JsonNumber::Unsigned(7)),
                                    ),
                                    ("write".to_string(), JsonValue::String("2g".into())),
                                ]
                                .into_iter()
                                .collect(),
                            ),
                        )]
                        .into_iter()
                        .collect(),
                    ),
                ),
                (
                    "integration".to_string(),
                    JsonValue::Object(
                        [(
                            "owedChecks".to_string(),
                            JsonValue::Array(vec![JsonValue::Object(
                                [
                                    ("id".to_string(), JsonValue::String("t".into())),
                                    ("platform".to_string(), JsonValue::String("linux".into())),
                                    (
                                        "argv".to_string(),
                                        JsonValue::Array(vec![JsonValue::String("sh".into())]),
                                    ),
                                    (
                                        "timeout_s".to_string(),
                                        JsonValue::Number(JsonNumber::Unsigned(60)),
                                    ),
                                ]
                                .into_iter()
                                .collect(),
                            )]),
                        )]
                        .into_iter()
                        .collect(),
                    ),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let owed = StoredRecord {
            id: "owed-1".into(),
            version: 1,
            fields: [
                ("checkId".to_string(), JsonValue::String("t".into())),
                ("platform".to_string(), JsonValue::String("linux".into())),
                (
                    "argv".to_string(),
                    JsonValue::Array(vec![JsonValue::String("sh".into())]),
                ),
                (
                    "timeoutS".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(60)),
                ),
                (
                    "policyDigest".to_string(),
                    JsonValue::String(policy_hash(&policy)),
                ),
            ]
            .into_iter()
            .collect(),
        };
        let def = resolve_owed_check_def(&policy, &owed).expect("owed def resolves");
        assert_eq!(def.timeout_s, 60);
        assert_eq!(def.limits.wall_s, 60);
        assert_eq!(def.limits.cpu_s, 111);
        assert_eq!(def.limits.memory.as_deref(), Some("1g"));
        assert_eq!(def.limits.processes, Some(7));
        assert_eq!(def.limits.write.as_deref(), Some("2g"));
    }

    #[test]
    fn owed_attempt_keeps_the_limit_with_its_raise_key() {
        let kept = receipt::attempt("p", &evidence(budget_memory()));
        let JsonValue::Object(fields) = &kept else {
            panic!("{kept:?}");
        };
        let Some(JsonValue::Object(hit)) = fields.get("limit") else {
            panic!("{kept:?}");
        };
        assert_eq!(
            hit.get("scope"),
            Some(&JsonValue::String("budget".into())),
            "{kept:?}"
        );
        assert_eq!(
            hit.get("key"),
            Some(&JsonValue::String("memory".into())),
            "{kept:?}"
        );
        assert_eq!(
            hit.get("role"),
            Some(&JsonValue::String("worker".into())),
            "{kept:?}"
        );
    }
}
