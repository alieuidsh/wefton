use super::*;
pub fn run_worker_precheck_step(
    state: &dyn StatePorts,
    env: &dyn CheckEnvironmentPort,
    request: &WorkerPrecheckRequest,
) -> Result<JsonValue, WeftonError> {
    if request.project_id.is_empty()
        || request.task_id.is_empty()
        || request.project_id.chars().any(char::is_control)
        || request.task_id.chars().any(char::is_control)
    {
        return Err(bilingual_err(
            ErrorCode::InvalidInput,
            "precheck_invalid_input",
            None,
            "Invalid project or task identifier / 專案或任務識別碼無效",
        ));
    }

    let project_store = state.project_store(&request.project_id)?;
    let lock = project_lock(project_store, &request.project_id)?;

    let Some(project) = state.store().get("projects", &request.project_id)? else {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::NotFound,
            "project_not_found",
            None,
            "Project was not found / 找不到指定的專案",
        ));
    };
    let Some(task) = project_store.get("tasks", &request.task_id)? else {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::NotFound,
            "task_not_found",
            None,
            "Task was not found in this project / 在此專案中找不到該任務",
        ));
    };
    let task_project = field_str(&task, "projectId").or_else(|| field_str(&task, "project_id"));
    if task_project.as_deref() != Some(request.project_id.as_str()) {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::Forbidden,
            "cross_project_task_rejected",
            None,
            "Cross-project task access is forbidden / 禁止跨專案存取任務",
        ));
    }
    if let Some(expected_ver) = request.expected_version
        && task.version != expected_ver
    {
        let _ = lock.release();
        return Err(version_conflict(task.version, expected_ver));
    }
    let Some(assignee) = field_str(&task, "assignee") else {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::Forbidden,
            "precheck_actor_forbidden",
            None,
            "Only the assigned worker agent may run precheck / 僅限被指派的工人代理執行前置檢查",
        ));
    };
    let expected_actor = format!("agent:{assignee}");
    if request.actor != expected_actor {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::Forbidden,
            "precheck_actor_forbidden",
            None,
            "Only the assigned worker agent may run precheck / 僅限被指派的工人代理執行前置檢查",
        ));
    }
    let task_state = field_str(&task, "state").unwrap_or_default();
    if !matches!(task_state.as_str(), "ASSIGNED" | "IN_PROGRESS") {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::InvalidTransition,
            "task_not_open_for_precheck",
            None,
            "Task must be open and assigned before precheck / 任務必須處於進行中或已指派狀態才能執行前置檢查",
        ));
    }
    let Some(agent) = project_store.get("agents", &assignee)? else {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::Forbidden,
            "precheck_actor_forbidden",
            None,
            "Assigned worker agent was not found / 找不到被指派的工人代理",
        ));
    };
    if field_str(&agent, "projectId").as_deref() != Some(request.project_id.as_str())
        || field_str(&agent, "status").as_deref() == Some("RETIRED")
    {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::Forbidden,
            "precheck_actor_forbidden",
            None,
            "Assigned worker agent is inactive for this project / 被指派的工人代理在此專案中已停用或無效",
        ));
    }
    let worktree = field_str(&agent, "worktree")
        .or_else(|| field_str(&agent, "worktreePath"))
        .filter(|w| !w.is_empty())
        .ok_or_else(|| {
            bilingual_err(
                ErrorCode::InvalidTransition,
                "precheck_worktree_missing",
                None,
                "Worker has no worktree configured for precheck / 工人沒有可供前置檢查的工作區",
            )
        });
    let worktree = match worktree {
        Ok(w) => PathBuf::from(w),
        Err(err) => {
            let _ = lock.release();
            return Err(err);
        }
    };

    if let Some(tip) = request.tip.as_deref()
        && !valid_git_oid(tip)
    {
        let _ = lock.release();
        return Err(bilingual_err(
            ErrorCode::InvalidInput,
            "invalid_tip_oid",
            None,
            "Precheck tip must be a full 40-hex commit SHA / tip 必須是完整的 40 位十六進位 commit SHA",
        ));
    }

    let worker_gen = worker_generation_of(&task, Some(&agent));
    let intended_rev = intended_report_revision_of(&task)?;
    let base = field_str(&task, "assignedBase")
        .or_else(|| field_str(&task, "base"))
        .or_else(|| {
            wefton_feature_ports::main_ref::stored_main_ref(&project.fields)
                .ok()
                .flatten()
                .map(|r| wefton_feature_ports::main_ref::short_branch_name(r).to_owned())
                .or_else(|| field_str(&project, "baseBranch"))
        })
        .unwrap_or_default();
    let policy = project
        .fields
        .get("policy")
        .cloned()
        .unwrap_or_else(|| JsonValue::Object(BTreeMap::new()));
    let policy_dig = policy_digest(&policy);
    let task_json = task_record_as_json(&task);
    let whose = seat_repo_for(&worktree, &project, state);
    let current_head = env.resolve_worktree_head(&worktree, &whose)?;
    let current_profile = env.select_execution_profile(&worktree, &policy, &task_json)?;
    let current_manifest = resolve_manifest(&policy, &task, &current_profile)?;
    let request_fingerprint = json_sha256(&JsonValue::Object(BTreeMap::from([
        ("base".into(), JsonValue::String(base.clone())),
        ("head".into(), nullable_str(current_head.as_deref())),
        (
            "manifest".into(),
            JsonValue::String(current_manifest.manifest_digest),
        ),
        (
            "profile".into(),
            JsonValue::String(current_profile.profile_digest),
        ),
        (
            "revision".into(),
            JsonValue::Number(JsonNumber::Unsigned(intended_rev)),
        ),
        ("generation".into(), JsonValue::String(worker_gen.clone())),
        (
            "project".into(),
            JsonValue::String(request.project_id.clone()),
        ),
        ("task".into(), JsonValue::String(request.task_id.clone())),
        ("actor".into(), JsonValue::String(request.actor.clone())),
        (
            "version".into(),
            request.expected_version.map_or(JsonValue::Null, |v| {
                JsonValue::Number(JsonNumber::Unsigned(v))
            }),
        ),
        ("tip".into(), nullable_str(request.tip.as_deref())),
        (
            "payloadDigest".into(),
            nullable_str(request.payload_digest.as_deref()),
        ),
    ])));

    let idem = request.idempotency_key.as_deref().map(|key| {
        (
            key,
            idempotency_id(&request.project_id, &request.task_id, key),
        )
    });
    if let Some((_, id)) = &idem
        && let Some(replayed) = replay(
            project_store,
            id,
            &request_fingerprint,
            current_head.is_some(),
        )?
    {
        lock.release()?;
        return precheck_answer(replayed);
    }

    lock.release()?;

    let whose = seat_repo_for(&worktree, &project, state);
    let resolved_head = env.resolve_worktree_head(&worktree, &whose)?;
    let tip = match (request.tip.as_deref(), resolved_head.as_deref()) {
        (Some(req_tip), Some(live_head)) => {
            if req_tip != live_head {
                return Err(bilingual_err(
                    ErrorCode::InvalidTransition,
                    "tip_mismatch",
                    None,
                    &format!(
                        "Requested precheck tip {req_tip} does not match clean HEAD {live_head} / 請求的 tip {req_tip} 與乾淨 worktree HEAD {live_head} 不符"
                    ),
                ));
            }
            req_tip.to_owned()
        }
        (Some(req_tip), None) => {
            return Err(bilingual_err(
                ErrorCode::InvalidTransition,
                "tip_unverified",
                None,
                &format!(
                    "Cannot confirm commit tip {req_tip} in non-git worktree / 無法在非 git 工作區確認 commit tip {req_tip}"
                ),
            ));
        }
        (None, Some(live_head)) => live_head.to_owned(),
        (None, None) => String::new(),
    };

    let profile: ExecutionProfile = env.select_execution_profile(&worktree, &policy, &task_json)?;
    let manifest = resolve_manifest(&policy, &task, &profile)?;
    let executed = execute_manifest_steps(
        state,
        env,
        &request.project_id,
        &request.task_id,
        &worktree,
        &manifest,
    )?;

    let key = PrecheckKey {
        project_id: request.project_id.clone(),
        task_id: request.task_id.clone(),
        worker_generation: worker_gen.clone(),
        intended_report_revision: intended_rev,
        base,
        tip: tip.clone(),
        manifest_digest: manifest.manifest_digest.clone(),
        profile_digest: profile.profile_digest.clone(),
        phase: PHASE_WORKER_PRECHECK.into(),
    };
    let receipt_id = key.receipt_id();
    let response = build_response_json(&key, &receipt_id, &policy_dig, &manifest, &executed, false);

    let publish = || {
        let task_after = project_store.get("tasks", &request.task_id)?;
        if let (Some(expected), Some(row)) = (request.expected_version, &task_after)
            && row.version != expected
        {
            return Err(version_conflict(row.version, expected));
        }
        let project_after = state.store().get("projects", &request.project_id)?;
        let whose = seat_repo_for(&worktree, project_after.as_ref().unwrap_or(&project), state);
        let head_after = env.resolve_worktree_head(&worktree, &whose)?;
        let policy_after_dig = project_after
            .as_ref()
            .and_then(|p| p.fields.get("policy"))
            .map_or_else(
                || policy_digest(&JsonValue::Object(BTreeMap::new())),
                policy_digest,
            );
        let live = project_store.get("agents", &assignee)?;
        let unchanged = live.as_ref().is_some_and(|a| {
            a.fields.get("projectId") == agent.fields.get("projectId")
                && field_str(a, "status").as_deref() != Some("RETIRED")
                && field_str(a, "worktree")
                    .or_else(|| field_str(a, "worktreePath"))
                    .map(PathBuf::from)
                    .as_ref()
                    == Some(&worktree)
        }) && task_after.as_ref().is_some_and(|t| {
            field_str(t, "assignee").as_deref() == Some(assignee.as_str())
                && t.fields.get("assignedBase") == task.fields.get("assignedBase")
                && project_after.as_ref().is_some_and(|project| {
                    field_str(t, "assignedBase")
                        .or_else(|| field_str(t, "base"))
                        .or_else(|| {
                            wefton_feature_ports::main_ref::stored_main_ref(&project.fields)
                                .ok()
                                .flatten()
                                .map(|r| {
                                    wefton_feature_ports::main_ref::short_branch_name(r).to_owned()
                                })
                                .or_else(|| field_str(project, "baseBranch"))
                        })
                        .unwrap_or_default()
                        == key.base
                })
                && worker_generation_of(t, live.as_ref()) == worker_gen
                && intended_report_revision_of(t).ok() == Some(intended_rev)
                && matches!(
                    field_str(t, "state").as_deref(),
                    Some("ASSIGNED" | "IN_PROGRESS")
                )
        }) && policy_after_dig == policy_dig
            && (tip.is_empty() || head_after.as_deref() == Some(tip.as_str()));

        if !unchanged {
            return Err(bilingual_err(
                ErrorCode::Conflict,
                "precheck_input_changed",
                None,
                "Task assignment, candidate commit, or policy changed while precheck ran / 前置檢查執行期間任務指派、候選提交或策略已變更",
            ));
        }

        if let Some((_, id)) = &idem
            && let Some(replayed) = replay(
                project_store,
                id,
                &request_fingerprint,
                head_after.is_some(),
            )?
        {
            return Ok(replayed);
        }

        let rcpt_fields = build_receipt_fields(
            &key,
            &receipt_id,
            &policy_dig,
            &manifest,
            &executed,
            Some(&tip),
        );
        upsert_record(project_store, RECEIPT_COLLECTION, &receipt_id, rcpt_fields)?;
        record_index_entry(
            project_store,
            &request.task_id,
            &receipt_id,
            &key,
            &executed.status,
            None,
        )?;
        if let Some((idem_key, idem_record_id)) = &idem {
            let idem_fields = BTreeMap::from([
                (
                    "projectId".into(),
                    JsonValue::String(request.project_id.clone()),
                ),
                ("taskId".into(), JsonValue::String(request.task_id.clone())),
                ("key".into(), JsonValue::String((*idem_key).to_owned())),
                (
                    "requestFingerprint".into(),
                    JsonValue::String(request_fingerprint.clone()),
                ),
                ("receiptId".into(), JsonValue::String(receipt_id.clone())),
                ("response".into(), response.clone()),
            ]);
            upsert_record(
                project_store,
                IDEMPOTENCY_COLLECTION,
                idem_record_id,
                idem_fields,
            )?;
        }
        Ok(response.clone())
    };
    let answer = if request.expected_version.is_some() {
        // Bare: the precheck stages answer rows only, no chain row.
        wefton_state_ports::store::project_command_once_no_retry(
            project_store,
            &request.project_id,
            false,
            &["tasks", "agents"],
            publish,
        )?
    } else {
        wefton_state_ports::store::project_command(
            project_store,
            &request.project_id,
            false,
            publish,
        )?
    };
    precheck_answer(answer)
}

fn replay(
    store: &dyn StorePort,
    id: &str,
    fingerprint: &str,
    verified_head: bool,
) -> Result<Option<JsonValue>, WeftonError> {
    let Some(existing) = store.get(IDEMPOTENCY_COLLECTION, id)? else {
        return Ok(None);
    };
    if field_str(&existing, "requestFingerprint").as_deref() != Some(fingerprint) || !verified_head
    {
        return Err(bilingual_err(
            ErrorCode::Conflict,
            "idempotency_conflict",
            None,
            "Idempotency key reused with different payload / 冪等鍵已用於不同內容",
        ));
    }
    let Some(JsonValue::Object(saved)) = existing.fields.get("response") else {
        return Ok(None);
    };
    let mut answer = saved.clone();
    answer.insert("replayed".into(), JsonValue::Bool(true));
    Ok(Some(JsonValue::Object(answer)))
}

fn precheck_answer(answer: JsonValue) -> Result<JsonValue, WeftonError> {
    let payload = as_object(&answer);
    if payload.and_then(|fields| fields.get("ok")) == Some(&JsonValue::Bool(true)) {
        return Ok(answer);
    }
    let code = match payload
        .and_then(|fields| fields.get("reason"))
        .and_then(as_str)
    {
        Some("check_unavailable") => ErrorCode::Unsupported,
        _ => ErrorCode::InvalidTransition,
    };
    Err(error_from_precheck_payload(&answer, code))
}

fn version_conflict(actual: u64, expected: u64) -> WeftonError {
    bilingual_err(
        ErrorCode::Conflict,
        "version_conflict",
        None,
        &format!(
            "Task version {actual} does not match expected version {expected} / 任務版本 {actual} 與預期版本 {expected} 不符"
        ),
    )
}
