use super::*;
pub fn verify_precheck_before_report(
    state: &dyn StatePorts,
    env: &dyn CheckEnvironmentPort,
    req: &VerifyPrecheckBeforeReportRequest,
) -> Result<PrecheckReportDecision, WeftonError> {
    let project_store = state.project_store(&req.project_id)?;
    let lock = project_lock(project_store, &req.project_id)?;

    let Some(project) = state.store().get("projects", &req.project_id)? else {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::NotFound,
            "project_not_found",
            None,
            "Project was not found / 找不到指定的專案",
        ));
    };
    let Some(task) = project_store.get("tasks", &req.task_id)? else {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::NotFound,
            "task_not_found",
            None,
            "Task was not found / 找不到指定的任務",
        ));
    };
    let policy = project
        .fields
        .get("policy")
        .cloned()
        .unwrap_or_else(|| JsonValue::Object(BTreeMap::new()));
    let policy_dig = policy_digest(&policy);
    let task_json = task_record_as_json(&task);
    lock.release()?;

    let profile = env.select_execution_profile(&req.worktree_path, &policy, &task_json)?;
    let manifest = resolve_manifest(&policy, &task, &profile)?;

    if let Some(unavailable_reason) = &manifest.unavailable_reason {
        let step_name = manifest.unavailable_step.as_deref();
        let cross_only = step_name.is_some_and(|id| {
            manifest
                .steps
                .iter()
                .any(|step| step.step_id == id && step.cross)
        });
        if !cross_only {
            let detail = manifest
                .unavailable_detail
                .as_deref()
                .unwrap_or("required check support is unavailable");
            return Err(bilingual_err(
                ErrorCode::Unsupported,
                unavailable_reason,
                step_name,
                &format!(
                    "Cannot report task because precheck step `{}` is unavailable: {} / 由於前置檢查步驟 `{}` 無法執行，無法提交報告：{}",
                    step_name.unwrap_or("profile"),
                    detail,
                    step_name.unwrap_or("profile"),
                    detail
                ),
            ));
        }
    }

    if manifest.steps.is_empty() {
        return Ok(PrecheckReportDecision {
            checked: false,
            checks: Vec::new(),
            runner_evidence: JsonValue::Null,
            worker_receipt_id: None,
            host_receipt_id: None,
            manifest_digest: manifest.manifest_digest,
            profile_digest: profile.profile_digest,
            policy_digest: policy_dig,
        });
    }

    let worker = field_str(&task, "assignee").ok_or_else(|| {
        bilingual_err(
            ErrorCode::Conflict,
            "worker_precheck_stale",
            None,
            "Missing worker",
        )
    })?;
    let agent = project_store.get("agents", &worker)?;
    if worker_generation_of(&task, agent.as_ref()) != req.worker_generation
        || field_str(&task, "assignedBase").is_some_and(|base| base != req.base)
        || req.tip.is_empty()
        || env
            .resolve_worktree_head(
                &req.worktree_path,
                &seat_repo_for(&req.worktree_path, &project, state),
            )?
            .as_deref()
            != Some(&req.tip)
    {
        return Err(bilingual_err(
            ErrorCode::Conflict,
            "worker_precheck_stale",
            None,
            "Precheck assignment or tip changed / 前置檢查指派或提交已變更",
        ));
    }
    let worker_key = PrecheckKey {
        project_id: req.project_id.clone(),
        task_id: req.task_id.clone(),
        worker_generation: req.worker_generation.clone(),
        intended_report_revision: req.intended_report_revision,
        base: req.base.clone(),
        tip: req.tip.clone(),
        manifest_digest: manifest.manifest_digest.clone(),
        profile_digest: profile.profile_digest.clone(),
        phase: PHASE_WORKER_PRECHECK.into(),
    };
    let worker_receipt_id = worker_key.receipt_id();
    let host_key = PrecheckKey {
        phase: PHASE_HOST_PRECHECK.into(),
        ..worker_key.clone()
    };
    let host_receipt_id = host_key.receipt_id();

    let lock = project_lock(project_store, &req.project_id)?;
    let worker_receipt = project_store.get(RECEIPT_COLLECTION, &worker_receipt_id)?;
    let Some(worker_receipt) = worker_receipt else {
        let idx_opt = project_store.get(INDEX_COLLECTION, &index_id(&req.task_id))?;
        let had_prior = idx_opt
            .as_ref()
            .and_then(|idx| idx.fields.get("receiptIds"))
            .is_some_and(|v| matches!(v, JsonValue::Array(items) if !items.is_empty()));
        let _ = lock.release();
        if had_prior {
            let _ = invalidate_receipts(state, &req.project_id, &req.task_id);
            return Err(bilingual_err(
                ErrorCode::InvalidTransition,
                "worker_precheck_stale",
                None,
                "Prior worker precheck receipt does not match the current candidate, revision, assignment, or manifest; run `wefton task precheck` again / 先前的工人前置檢查憑證與目前的候選提交、修訂版、指派或清單不符；請重新執行 `wefton task precheck`",
            ));
        }
        return Err(bilingual_err(
            ErrorCode::InvalidTransition,
            "worker_precheck_missing",
            None,
            "Worker precheck receipt is missing; run `wefton task precheck` before reporting / 缺少工人前置檢查憑證；回報前請先執行 `wefton task precheck`",
        ));
    };

    let worker_invalidated = worker_receipt
        .fields
        .get("invalidated")
        .is_some_and(|v| *v == JsonValue::Bool(true));
    let worker_status = field_str(&worker_receipt, "status").unwrap_or_default();
    if worker_invalidated || !report_gate_accepts_status(&worker_status) {
        let failing_step = field_str(&worker_receipt, "failingStep");
        let _ = lock.release();
        let reason = if worker_invalidated {
            "worker_precheck_stale"
        } else {
            field_str(&worker_receipt, "reason")
                .as_deref()
                .map(|r| match r {
                    "check_unavailable" => "check_unavailable",
                    "precheck_timed_out" => "precheck_timed_out",
                    _ => "precheck_failed",
                })
                .unwrap_or("precheck_failed")
        };
        return Err(bilingual_err(
            ErrorCode::InvalidTransition,
            reason,
            failing_step.as_deref(),
            &format!(
                "Worker precheck did not pass (`{reason}`); fix the failing step and rerun `wefton task precheck` / 工人前置檢查未通過（`{reason}`）；請修復失敗步驟並重新執行 `wefton task precheck`"
            ),
        ));
    }

    if let Some(existing_host) = project_store.get(RECEIPT_COLLECTION, &host_receipt_id)? {
        let host_status = field_str(&existing_host, "status").unwrap_or_default();
        let invalidated = existing_host
            .fields
            .get("invalidated")
            .is_some_and(|v| *v == JsonValue::Bool(true));
        if !invalidated
            && field_str(&existing_host, "candidateDigest").as_deref()
                == req.candidate_digest.as_deref().or(Some(req.tip.as_str()))
            && report_gate_accepts_status(&host_status)
        {
            let checks = match existing_host.fields.get("checks") {
                Some(JsonValue::Array(items)) => items.clone(),
                _ => Vec::new(),
            };
            let source_hash = field_str(&existing_host, "sourceHash");
            let invocation_count = existing_host
                .fields
                .get("invocationCount")
                .and_then(json_u64)
                .unwrap_or(0);
            let steps_val = existing_host
                .fields
                .get("steps")
                .map(crate::check_plan::normalize_stored_steps_json)
                .unwrap_or_else(|| JsonValue::Array(Vec::new()));
            let _ = lock.release();
            let runner_evidence = build_runner_evidence_json(
                &req.tip,
                req.intended_report_revision,
                &host_status,
                source_hash.as_deref(),
                &manifest,
                &profile,
                &worker_receipt_id,
                &host_receipt_id,
                invocation_count,
                steps_val,
            );
            return Ok(PrecheckReportDecision {
                checked: true,
                checks,
                runner_evidence,
                worker_receipt_id: Some(worker_receipt_id),
                host_receipt_id: Some(host_receipt_id),
                manifest_digest: manifest.manifest_digest,
                profile_digest: profile.profile_digest,
                policy_digest: policy_dig,
            });
        }
    }

    record_index_entry(
        project_store,
        &req.task_id,
        &host_receipt_id,
        &host_key,
        "running",
        Some(PHASE_HOST_PRECHECK),
    )?;
    lock.release()?;

    let executed = execute_manifest_steps(
        state,
        env,
        &req.project_id,
        &req.task_id,
        &req.worktree_path,
        &manifest,
    )?;

    let published = wefton_state_ports::store::project_command(
        project_store,
        &req.project_id,
        false,
        || {
            let task_after = project_store.get("tasks", &req.task_id)?;
            let project_after = state.store().get("projects", &req.project_id)?;
            let whose = seat_repo_for(
                &req.worktree_path,
                project_after.as_ref().unwrap_or(&project),
                state,
            );
            let head_after = env.resolve_worktree_head(&req.worktree_path, &whose)?;
            let policy_after_dig = project_after
                .as_ref()
                .and_then(|p| p.fields.get("policy"))
                .map_or_else(
                    || policy_digest(&JsonValue::Object(BTreeMap::new())),
                    policy_digest,
                );
            let expected_assignee = req
                .actor
                .strip_prefix("agent:")
                .unwrap_or(req.actor.as_str());
            let still_valid = task_after.as_ref().is_some_and(|t| {
                t.version == req.expected_task_version
                    && field_str(t, "assignee").as_deref() == Some(expected_assignee)
                    && intended_report_revision_of(t).ok() == Some(req.intended_report_revision)
            }) && policy_after_dig == policy_dig
                && (req.tip.is_empty() || head_after.as_deref() == Some(req.tip.as_str()));

            if !still_valid {
                return Err(bilingual_err(
                    ErrorCode::Conflict,
                    "precheck_input_changed",
                    None,
                    "Candidate commit, assignment, or policy changed during host precheck; receipts invalidated / 宿主前置檢查期間候選提交、指派或策略已變更，憑證已作廢",
                ));
            }

            let rcpt_fields = build_receipt_fields(
                &host_key,
                &host_receipt_id,
                &policy_dig,
                &manifest,
                &executed,
                req.candidate_digest.as_deref().or(Some(req.tip.as_str())),
            );
            upsert_record(
                project_store,
                RECEIPT_COLLECTION,
                &host_receipt_id,
                rcpt_fields,
            )?;
            record_index_entry(
                project_store,
                &req.task_id,
                &host_receipt_id,
                &host_key,
                &executed.status,
                None,
            )?;
            Ok(())
        },
    );
    if let Err(error) = &published
        && error.details.get("reason").and_then(as_str) == Some("precheck_input_changed")
    {
        let _ = invalidate_receipts(state, &req.project_id, &req.task_id);
    }
    published?;

    if !report_gate_accepts_status(&executed.status) {
        let response = build_response_json(
            &host_key,
            &host_receipt_id,
            &policy_dig,
            &manifest,
            &executed,
            false,
        );
        let code = if executed.status == "check_unavailable" {
            ErrorCode::Unsupported
        } else {
            ErrorCode::InvalidTransition
        };
        return Err(error_from_precheck_payload(&response, code));
    }

    let runner_evidence = build_runner_evidence_json(
        &req.tip,
        req.intended_report_revision,
        &executed.status,
        executed.source_hash.as_deref(),
        &manifest,
        &profile,
        &worker_receipt_id,
        &host_receipt_id,
        executed.invocation_count,
        JsonValue::Array(executed.steps_json),
    );
    Ok(PrecheckReportDecision {
        checked: true,
        checks: executed.check_rows,
        runner_evidence,
        worker_receipt_id: Some(worker_receipt_id),
        host_receipt_id: Some(host_receipt_id),
        manifest_digest: manifest.manifest_digest,
        profile_digest: profile.profile_digest,
        policy_digest: policy_dig,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_runner_evidence_json(
    tip: &str,
    report_revision: u64,
    outcome: &str,
    source_hash: Option<&str>,
    manifest: &CheckManifest,
    profile: &ExecutionProfile,
    worker_receipt_id: &str,
    host_receipt_id: &str,
    invocation_count: u64,
    steps: JsonValue,
) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("outcome".into(), JsonValue::String(outcome.into())),
        (
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(report_revision)),
        ),
        ("sourceHash".into(), nullable_str(source_hash)),
        ("precheckVerified".into(), JsonValue::Bool(true)),
        ("checkedCommit".into(), JsonValue::String(tip.into())),
        (
            "manifestVersion".into(),
            JsonValue::Number(JsonNumber::Unsigned(manifest.manifest_version)),
        ),
        (
            "manifestDigest".into(),
            JsonValue::String(manifest.manifest_digest.clone()),
        ),
        (
            "profileId".into(),
            JsonValue::String(profile.profile_id.clone()),
        ),
        (
            "profileDigest".into(),
            JsonValue::String(profile.profile_digest.clone()),
        ),
        (
            "workerReceiptId".into(),
            JsonValue::String(worker_receipt_id.to_owned()),
        ),
        (
            "hostReceiptId".into(),
            JsonValue::String(host_receipt_id.to_owned()),
        ),
        (
            "invocationCount".into(),
            JsonValue::Number(JsonNumber::Unsigned(invocation_count)),
        ),
        ("steps".into(), steps),
    ]))
}
