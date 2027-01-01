use super::*;

/// Whether waiting can cure a deferred row, and if not, the command that
/// does. `wait` is named only where time itself cures the row (work or a
/// review still running, a larger row landing first); every other row
/// names the command that cures it, so nobody waits on a stuck row.
fn deferred_cure(
    entry: &DeferredEntry,
    project: &str,
    actor: &str,
    expect_main: &str,
    data_dir: &str,
) -> (&'static str, Option<String>) {
    let task = entry.task.as_str();
    let with_dir = |command: wefton_foundation::next_command::PrintedCommand| {
        if data_dir.is_empty() {
            command.to_string()
        } else {
            command.flag("data-dir", data_dir).to_string()
        }
    };
    let show = || {
        with_dir(
            wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                .arg(task)
                .flag("project", project)
                .flag("actor", actor),
        )
    };
    match entry.reason.as_str() {
        // Time cures these: the worker, the reviewer, or the row ahead.
        "not_reported" | "restack_unsettled" | "join_review_needed" | "join_sent"
        | "protect_large" | "large_deferred" | "large_first" | "budget_overflow" => ("wait", None),
        "review_stale" | "promote_needs_review" => (
            "review",
            Some(with_dir(
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .flag("task", task)
                    .flag("project", project)
                    .flag("actor", actor),
            )),
        ),
        // The worker's commit is no longer the reviewed one: promote again
        // reads the same task tip and lands back here. The cure is to
        // return the task so the worker reports again, then a fresh
        // review; the printed command is that return, not promote.
        "promote_review_mismatch" if entry.cause.as_deref() == Some("worker_commit_moved") => {
            let instruction = format!(
                "Your seat's commit is no longer the reviewed one for {task}: report again (TASK_REPORT {task}: COMPLETE with the new commit), then the leader assigns a fresh review / 你的工作區提交已不是受審的那一個：請重新回報，之後由負責人指派新的審查"
            );
            (
                "report",
                Some(with_dir(
                    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
                        .arg(task)
                        .flag("reason", &instruction)
                        .flag("project", project)
                        .flag("actor", actor),
                )),
            )
        }
        "promote_review_mismatch" => (
            "inspect",
            Some({
                let mut words = wefton_feature_ports::task_wait::promote_words(
                    task,
                    project,
                    Some(actor),
                    expect_main,
                );
                if !data_dir.is_empty() {
                    words.extend(["--data-dir".into(), data_dir.into()]);
                }
                wefton_foundation::next_command::command(&words)
            }),
        ),
        _ => ("inspect", Some(show())),
    }
}

#[allow(clippy::too_many_arguments)]
pub(in super::super) fn op_plan(
    state: &std::sync::Arc<dyn StatePorts>,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    actor: &str,
    request: &Request,
    owner: Option<super::OwnerCap>,
) -> Result<(ExitCode, String), WeftonError> {
    let project = project_row.id.clone();
    let main_branch = repo.main_branch();
    let main_title = wefton_feature_ports::main_ref::title_branch(main_branch);
    let main_zh = wefton_feature_ports::main_ref::zh_branch(main_branch);
    let expect_main = request
        .text("expectMain")
        .filter(|oid| is_oid(oid))
        .ok_or_else(|| {
            refusal(
                "integrate_bad_request",
                &format!("Plan needs the expected {main_branch} commit."),
                &format!("規劃需要預期的{main_zh}提交。"),
            )
        })?;
    let current_main = repo.main_commit(git)?;
    if current_main != expect_main {
        return Err(super::super::hold_error(
            None,
            None,
            "held",
            "plan_main_moved",
            &format!("{main_title} moved since the plan was requested."),
            &format!("{main_zh}已在規劃請求後移動。"),
            "plan",
            true,
            BTreeMap::new(),
        ));
    }
    let read = ReadOnly::new(state.as_ref());
    if request.op == super::super::Operation::Restack {
        if cfg!(windows) {
            return Err(windows_reset_refusal());
        }
        let mismatch = super::super::super::reviewed_mismatch;
        let [Some(id), Some(base), Some(tip)] =
            ["task", "expectBase", "expectTip"].map(|field| request.text(field))
        else {
            return Err(mismatch());
        };
        let task = load_task(&read, &project, id)?.ok_or_else(mismatch)?;
        if !is_oid(base)
            || !is_oid(tip)
            || text_field(&task, "assignedBase") != Some(base)
            || fresh_reviewed(&task).as_deref() != Some(tip)
            // Recheck queue eligibility before installing anything in the
            // worker. A previous landing only counts on the current main.
            || !wefton_review::integration_queue::admission_eligible_on_main(
                &task, &project, report_promoted(&read, &project, repo, git, &task, &current_main)?,
            )
        {
            return Err(mismatch());
        }
        let (branch, source) = worker_branch(&read, &project, &task, base)?;
        if canonical_ancestor(repo, git, base, &current_main)? {
            return Err(mismatch());
        }
        source.deliver_target(git, &repo.path, &branch, base, tip, &current_main)?;
        if git.commit_ref(&repo.path, repo.main_ref()).as_deref() != Some(expect_main) {
            return Err(mismatch());
        }
        let JsonValue::Object(mut body) =
            wefton_messages::task_lifecycle::request_restack_under_project_lock(
                tasks,
                id,
                actor,
                base,
                tip,
                &current_main,
                true,
            )?
        else {
            return Err(repo_unavailable());
        };
        body.insert(
            "reason".into(),
            JsonValue::String("restack_requested".into()),
        );
        return Ok((ExitCode::Success, super::super::result_body(&project, body)));
    }
    // Owner-only side effects need the capability: without it (an
    // integrator's plan) an interrupted leader promotion is never
    // reconciled — finalized, rolled back, re-attached, or dequeued — here.
    // A batch stuck in `publishing` holds the plan with a coded reason
    // without even calling `validate()` on it.
    if let Some(owner) = owner {
        // Reconcile any interrupted promotion intents before rebuilding queue truth.
        super::promote::reconcile_project_promotions(state.as_ref(), &project, repo, git, owner)?;
    }
    // One active batch per project: a live batch blocks a new plan.
    reconcile_queue(state.as_ref(), &project)?;
    let existing = wefton_review::integration_queue::active_batches(state.as_ref(), &project)?;
    for batch in &existing {
        if text_field(batch, "state") == Some("publishing") && owner.is_none() {
            return Err(super::super::hold_error(
                Some(&batch.id),
                Some(batch.version),
                "publishing",
                "batch_promoting",
                "Batch promotion is in progress.",
                "批次正在推進中。",
                "status",
                false,
                BTreeMap::new(),
            ));
        }
        if !matches!(text_field(batch, "state"), Some("superseded" | "promoted"))
            && validate(state.as_ref(), project_row, repo, git, batch, None)?
        {
            let mut extra = BTreeMap::new();
            let mut next = "status";
            if let Some((op, command)) = super::super::leader::step(&project, Some(actor), batch) {
                next = op;
                extra.insert(
                    "command".into(),
                    JsonValue::String(super::super::leader::bound(state.as_ref(), command)?),
                );
            }
            return Err(super::super::hold_error(
                Some(&batch.id),
                Some(batch.version),
                text_field(batch, "state").unwrap_or("unknown"),
                "batch_active",
                "Active batch exists",
                "已有進行中的批次",
                next,
                false,
                extra,
            ));
        }
    }
    let budget = line_budget(project_row);
    // Validate the policy before starting a batch. Snapshot comparison itself
    // must still work when the replacement policy is malformed.
    if let Some(policy) = project_row.fields.get("policy") {
        super::super::receipt::plan(policy)?;
    }
    let (protected_large, unknown_large) =
        scan_protected_large(&read, project_row, repo, git, budget, &current_main)?;
    if !unknown_large.is_empty() {
        let mut extra = BTreeMap::new();
        extra.insert(
            "tasks".into(),
            JsonValue::Array(
                unknown_large
                    .iter()
                    .map(|id| JsonValue::String(id.clone()))
                    .collect(),
            ),
        );
        return Err(super::super::hold_error(
            None,
            None,
            "held",
            "large_tip_unknown",
            "Waiting for a committed checkpoint from a reserved large task.",
            "正在等待保留大型任務的已提交檢查點。",
            "checkpoint",
            true,
            extra,
        ));
    }
    let protected_ids: Vec<String> = protected_large
        .iter()
        .map(|row| row.task_id.clone())
        .collect();
    let mut ready: Vec<Ready> = Vec::new();
    let mut deferred: Vec<DeferredEntry> = Vec::new();
    let mut join_sent: Option<(String, Vec<String>, usize)> = None;
    let mut join_invalid: Option<(String, String)> = None;
    let mut join_limited: Option<String> = None;
    let mut reset = None;
    for row in wefton_review::integration_queue::queue_rows(state.as_ref(), &project)? {
        if request.text("task").is_some_and(|only| only != row.task) {
            continue;
        }
        let Some(task) = load_task(&read, &project, &row.task)? else {
            deferred.push(DeferredEntry {
                task: row.task.clone(),
                reason: "task_missing".into(),
                against: None,
                cause: None,
            });
            continue;
        };
        if report_promoted(&read, &project, repo, git, &task, &current_main)?
            || task.fields.contains_key("resolutionBatch")
        {
            continue;
        }
        if !matches!(text_field(&task, "state"), Some("REPORTED" | "DONE")) {
            deferred.push(DeferredEntry {
                task: row.task.clone(),
                reason: "not_reported".into(),
                against: None,
                cause: None,
            });
            continue;
        }
        if matches!(task.fields.get("restack"),Some(JsonValue::Object(r)) if r.get("state")==Some(&JsonValue::String("reported".into())))
        {
            deferred.push(DeferredEntry {
                task: row.task.clone(),
                reason: "restack_unsettled".into(),
                against: None,
                cause: None,
            });
            continue;
        }
        let Some(_tip) = promotion_tip(&task) else {
            deferred.push(DeferredEntry {
                task: row.task.clone(),
                reason: if join_review_needed(&task) {
                    "join_review_needed"
                } else {
                    "review_stale"
                }
                .into(),
                against: None,
                cause: None,
            });
            continue;
        };
        let (lines, singleton, files) = match measure(&read, project_row, repo, git, &task) {
            Ok(measured) => measured,
            Err(error) => {
                let reason = error
                    .details
                    .get("reason")
                    .and_then(|v| match v {
                        JsonValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "measure_unavailable".into());
                let cause = match error.details.get("cause") {
                    Some(JsonValue::String(s)) => Some(s.clone()),
                    _ => None,
                };
                deferred.push(DeferredEntry {
                    task: row.task.clone(),
                    reason,
                    against: None,
                    cause,
                });
                continue;
            }
        };
        let base = text_field(&task, "assignedBase").unwrap_or("").to_string();
        let tip = text_field(&task, "tip").unwrap_or("").to_string();
        if !canonical_ancestor(repo, git, &base, &current_main)? {
            reset.get_or_insert((row.task.clone(), base, tip));
            deferred.push(DeferredEntry {
                task: row.task.clone(),
                reason: "merge_base_unclear".into(),
                against: None,
                cause: None,
            });
            continue;
        }
        // The host sends the task back to its worker as a join step by
        // itself: merge main in, resolve the named files by hand. It is
        // no failed review and opens no new round limit. Shared by the
        // conflict path and the invalid-join path below.
        let mut send_join = |files: Vec<String>, unnamed: usize| -> Result<(), WeftonError> {
            let (branch, source) = worker_branch(&read, &project, &task, &base)?;
            if source
                .deliver_target(git, &repo.path, &branch, &base, &tip, &current_main)
                .is_err()
            {
                deferred.push(DeferredEntry {
                    task: row.task.clone(),
                    reason: "restack_transfer_failed".into(),
                    against: None,
                    cause: None,
                });
                return Ok(());
            }
            let reviewer = wefton_feature_ports::review_freshness::selected_pass(&task.fields)
                .and_then(|pass| match pass.get("reviewerAgentId") {
                    Some(JsonValue::String(id)) => Some(id.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            match wefton_messages::task_lifecycle::request_join_under_project_lock(
                tasks,
                &row.task,
                actor,
                &base,
                &tip,
                &current_main,
                files.clone(),
                unnamed,
                &reviewer,
            ) {
                Ok(_) => {
                    join_sent = Some((row.task.clone(), files, unnamed));
                    deferred.push(DeferredEntry {
                        task: row.task.clone(),
                        reason: "join_sent".into(),
                        against: None,
                        cause: None,
                    });
                }
                Err(error)
                    if error.details.get("reason")
                        == Some(&JsonValue::String("join_limit".into())) =>
                {
                    join_limited = Some(row.task.clone());
                    deferred.push(DeferredEntry {
                        task: row.task.clone(),
                        reason: "join_limit".into(),
                        against: None,
                        cause: None,
                    });
                }
                Err(error) => return Err(error),
            }
            Ok(())
        };
        match conflict_files_with_main(repo, git, &base, &current_main, &tip)? {
            Some((files, unnamed)) => {
                send_join(files, unnamed)?;
            }
            None => {
                // Promotion never trusts the report: a task landing a
                // join merge proves the join rule again here. A stale
                // proof never lands: the worker must report a proper
                // merge, which the report verifies again. The leader
                // asks it with the complete command below.
                if let Some(detail) = join_invalid_for_promotion(repo, git, &task, &current_main)? {
                    join_invalid = Some((
                        row.task.clone(),
                        invalid_return_command(
                            &task,
                            &row.task,
                            actor,
                            &current_main,
                            main_branch,
                            &detail,
                        ),
                    ));
                    deferred.push(DeferredEntry {
                        task: row.task.clone(),
                        reason: "join_invalid".into(),
                        against: None,
                        cause: None,
                    });
                    continue;
                }
                let mut blocked_by: Option<String> = None;
                for large in &protected_large {
                    if !large.clean_on_main {
                        continue;
                    }
                    if conflicts_with_protected(
                        repo,
                        git,
                        &current_main,
                        &base,
                        &tip,
                        &large.base,
                        &large.tip,
                    )? {
                        blocked_by = Some(large.task_id.clone());
                        break;
                    }
                }
                if let Some(against) = blocked_by {
                    deferred.push(DeferredEntry {
                        task: row.task.clone(),
                        reason: "protect_large".into(),
                        against: Some(against),
                        cause: None,
                    });
                } else {
                    ready.push(Ready {
                        task,
                        task_id: row.task.clone(),
                        base,
                        tip,
                        priority: row.priority,
                        sequence: row.sequence,
                        lines,
                        singleton,
                        files,
                    });
                }
            }
        }
    }
    let candidates: Vec<QueueCandidate> = ready
        .iter()
        .map(|row| QueueCandidate {
            task: row.task_id.clone(),
            priority: row.priority,
            sequence: row.sequence,
            lines: row.lines,
            singleton: row.singleton,
        })
        .collect();
    let (selected_members, selected_deferred) = select_prefix(&candidates, budget);
    for entry in selected_deferred {
        deferred.push(DeferredEntry {
            task: entry.task,
            reason: entry.reason,
            against: None,
            cause: None,
        });
    }
    // Cumulative forecast: verify the combined selected prefix against each
    // protected in-flight large row.
    let mut members = Vec::new();
    let mut cumulative_commit = current_main.clone();
    let active_protected: Vec<&ProtectedLarge> = protected_large
        .iter()
        .filter(|row| row.clean_on_main)
        .collect();
    for member in selected_members {
        if active_protected.is_empty() {
            members.push(member);
            continue;
        }
        let Some(row) = ready.iter().find(|r| r.task_id == member.task) else {
            continue;
        };
        let next_commit = simulate_apply(repo, git, &cumulative_commit, &row.base, &row.tip)?;
        if let Some(next_commit) = next_commit {
            let mut blocked_by: Option<String> = None;
            for large in &active_protected {
                if merge_tree_probe(repo, git, &large.base, &next_commit, &large.tip)?.is_none() {
                    blocked_by = Some(large.task_id.clone());
                    break;
                }
            }
            if let Some(against) = blocked_by {
                deferred.push(DeferredEntry {
                    task: member.task,
                    reason: "protect_large".into(),
                    against: Some(against),
                    cause: None,
                });
            } else {
                cumulative_commit = next_commit;
                members.push(member);
            }
        } else {
            // Batch-internal conflict is owned by the integrator during `run`,
            // so keep the member in the batch.
            members.push(member);
        }
    }
    let data_dir = state
        .filesystem()
        .bound_data_root()
        .map(|root| root.to_string_lossy().into_owned())
        .unwrap_or_default();
    let deferred_json: Vec<JsonValue> = deferred
        .iter()
        .map(|entry| {
            let (next, command) = deferred_cure(entry, &project, actor, &current_main, &data_dir);
            let JsonValue::Object(mut item) = entry.to_json() else {
                unreachable!()
            };
            item.insert("next".into(), JsonValue::String(next.into()));
            if let Some(command) = command {
                item.insert("command".into(), JsonValue::String(command));
            }
            JsonValue::Object(item)
        })
        .collect();
    let protected_json: Vec<JsonValue> = protected_ids
        .iter()
        .map(|id| JsonValue::String(id.clone()))
        .collect();
    if members.is_empty() {
        let mut extra = BTreeMap::new();
        extra.insert("deferred".into(), JsonValue::Array(deferred_json));
        extra.insert("protectedLarge".into(), JsonValue::Array(protected_json));
        if let Some((task, base, tip)) = reset {
            if cfg!(windows) {
                return Err(windows_reset_refusal());
            }
            let leader = if owner.is_some() {
                actor.to_owned()
            } else {
                crate::next_commands::leader_actor(state.project_store(&project)?, &project, actor)
            };
            let key = wefton_foundation::sha256_hex(
                format!("restack:{task}:{current_main}:{base}:{tip}").as_bytes(),
            );
            let payload = serde_json::json!({
                "v": 1, "op": "restack", "task": task, "key": key,
                "expectMain": current_main, "expectBase": base, "expectTip": tip
            });
            let root = state.filesystem().bound_data_root()?;
            let data_dir = root.to_str().ok_or_else(repo_unavailable)?;
            let left = wefton_foundation::next_command::PrintedCommand::new("printf", &["%s"])
                .arg(payload.to_string());
            let right =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "integrate"])
                    .arg("--json")
                    .flag("project", &project)
                    .flag("actor", &leader)
                    .flag("data-dir", data_dir);
            let command =
                wefton_foundation::next_command::PrintedCommand::pipeline(&[&left, &right]);
            extra.extend([
                ("actor".into(), JsonValue::String(leader)),
                ("command".into(), JsonValue::String(command)),
            ]);
            return Ok((
                ExitCode::RuntimeFailure,
                hold_body(
                    &project,
                    None,
                    None,
                    "held",
                    "merge_base_unclear",
                    "Main was set back behind the task's base. For each other task deferred with merge_base_unclear, plan it separately using the current main commit.",
                    "主分支已退回至任務的基準之前。其餘因 merge_base_unclear 暫緩的任務，請使用當前主分支提交逐一重新規劃。",
                    "restack",
                    false,
                    extra,
                ),
            ));
        }
        // A named task sent back for rework is not ready for promotion.
        // Name the worker and the inspect command instead of a generic batch hold.
        if let Some(only) = request.text("task")
            && let Ok(Some(task)) = load_task(&read, &project, only)
            && matches!(text_field(&task, "state"), Some("ASSIGNED" | "IN_PROGRESS"))
            && matches!(task.fields.get("reworkRound"), Some(JsonValue::Number(n)) if n.as_u64().is_some_and(|round| round > 0))
        {
            let worker = text_field(&task, "assignee").unwrap_or("-");
            let root = state.filesystem().bound_data_root()?;
            let data_dir = root.to_str().ok_or_else(repo_unavailable)?;
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                    .arg(only)
                    .flag("project", &project)
                    .flag("actor", actor)
                    .flag("data-dir", data_dir)
                    .to_string();
            extra.insert("actor".into(), JsonValue::String(worker.to_owned()));
            extra.insert("command".into(), JsonValue::String(command.clone()));
            return Ok((
                ExitCode::RuntimeFailure,
                hold_body(
                    &project,
                    None,
                    None,
                    "held",
                    "promote_task_in_rework",
                    &format!(
                        "Task {only} is in rework with {worker}; wait for its report. Look: `{command}`."
                    ),
                    &format!("任務 {only} 正由 {worker} 返工；請等待回報。查看：`{command}`。"),
                    "wait",
                    false,
                    extra,
                ),
            ));
        }
        // One named task that only waits for its review says so: "no ready
        // rows" sends the leader waiting when a `review assign` is the step.
        // The task is read directly: a task that never had a PASS has no
        // queue row and no deferral at all.
        if let Some(only) = request.text("task")
            && let Ok(Some(task)) = load_task(&read, &project, only)
            && wefton_feature_ports::task_wait::delivery_task(&task)
            && matches!(text_field(&task, "state"), Some("REPORTED" | "DONE"))
            && (promotion_tip(&task).is_none() || join_review_needed(&task))
        {
            use wefton_feature_ports::task_wait::{DeliveryStep, delivery_step, review_statement};
            if delivery_step(&task) != DeliveryStep::PromoteWork {
                // A missing tip on an answer is not evidence of a missing
                // review. Return the same next command to people and tools.
                let store = state.project_store(&project)?;
                let leader = crate::next_commands::leader_actor(store, &project, actor);
                let root = state.filesystem().bound_data_root()?;
                let situation =
                    crate::leader_queue::observed_review(store, &project, &task, &root)?;
                let (_, command) = review_statement(
                    &situation,
                    only,
                    Some(&task),
                    &project,
                    Some(&leader),
                    &|| None,
                );
                let next = if let Some(command) = command {
                    let command = crate::next_commands::command_at_data_dir(command, &root, "flag");
                    extra.insert("command".into(), JsonValue::String(command));
                    "command"
                } else {
                    "none"
                };
                return Ok((
                    ExitCode::RuntimeFailure,
                    hold_body(
                        &project,
                        None,
                        None,
                        "held",
                        "answer_no_change",
                        &format!("Task {only} has an answer and no changes to promote."),
                        &format!("任務 {only} 已有回答，沒有要推進的變更。"),
                        next,
                        false,
                        extra,
                    ),
                ));
            }
            // A reported join waits for its join review, not for a word
            // from the leader: the host asks the reviewer by itself.
            if join_review_needed(&task) {
                let reviewer = match task.fields.get("restack") {
                    Some(JsonValue::Object(restack)) => match restack.get("reviewer") {
                        Some(JsonValue::String(reviewer)) => reviewer.clone(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                extra.insert("actor".into(), JsonValue::String(reviewer.clone()));
                return Ok((
                    ExitCode::RuntimeFailure,
                    hold_body(
                        &project,
                        None,
                        None,
                        "held",
                        "join_review_needed",
                        &format!(
                            "Task {only} reported its join merge and waits for the join review by {reviewer}; no leader action needed.",
                        ),
                        &format!(
                            "任務 {only} 已回報合併提交，等待 {reviewer} 的合併審查；負責人不必動作。",
                        ),
                        "wait",
                        false,
                        extra,
                    ),
                ));
            }
            if super::super::super::waiver_without_tip(&task) {
                let root = state.filesystem().bound_data_root()?;
                let command = wefton_foundation::next_command::command(
                    &crate::next_commands::show_words(only, &project, actor, &root, "flag"),
                );
                extra.insert("command".into(), JsonValue::String(command));
                return Ok((
                    ExitCode::RuntimeFailure,
                    hold_body(
                        &project,
                        None,
                        None,
                        "held",
                        "promote_review_mismatch",
                        &format!(
                            "Task {only} has no valid commit to promote. Inspect the task and obtain a report with a commit before retrying."
                        ),
                        &format!(
                            "任務 {only} 沒有可推進的有效提交。請查看任務，取得包含提交的回報後再試。"
                        ),
                        "inspect",
                        false,
                        extra,
                    ),
                ));
            }
            // A stored waiver that does not count for this report
            // (stale, or without the proof an old store never wrote):
            // the text says to waive again, with the command that does
            // it — on a DONE task it rewrites the waiver with fresh
            // proof, on a REPORTED task it waive-closes.
            if wefton_feature_ports::messages::review_waiver_stale(&task.fields) {
                let reason = crate::next_commands::waive_again_reason(&task);
                let root = state.filesystem().bound_data_root()?;
                let data_dir = root.to_str().ok_or_else(repo_unavailable)?;
                let command =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
                        .arg(only)
                        .raw("--force")
                        .flag("waive-review", &reason)
                        .flag("project", &project)
                        .flag("actor", actor)
                        .flag("data-dir", data_dir)
                        .to_string();
                extra.insert("actor".into(), JsonValue::String(actor.to_owned()));
                extra.insert("command".into(), JsonValue::String(command.clone()));
                return Ok((
                    ExitCode::RuntimeFailure,
                    hold_body(
                        &project,
                        None,
                        None,
                        "held",
                        "promote_needs_review",
                        &format!(
                            "Task {only} has no passing review; its stored waiver does not count for this report: waive again with `{command}`."
                        ),
                        &format!(
                            "任務 {only} 尚無通過的審查；其儲存的豁免不適用此報告：請以 `{command}` 重新豁免。"
                        ),
                        "review",
                        true,
                        extra,
                    ),
                ));
            }
            return Ok((
                ExitCode::RuntimeFailure,
                hold_body(
                    &project,
                    None,
                    None,
                    "held",
                    "promote_needs_review",
                    &format!("Task {only} has no passing review; assign one before promote."),
                    &format!("任務 {only} 尚無通過的審查；請先指派審查再推進。"),
                    "review",
                    true,
                    extra,
                ),
            ));
        }
        // The single named task reported a merge that is not the join
        // that was asked for: it never lands. The leader's answer names
        // who acts now (the worker, through the leader's return) and the
        // complete return command, whose reason carries the redo
        // instruction; the worker's next report is verified again.
        if let Some(only) = request.text("task")
            && let Some((sent, command)) = &join_invalid
            && sent == only
        {
            let worker = load_task(&read, &project, only)
                .ok()
                .flatten()
                .and_then(|task| match task.fields.get("assignee") {
                    Some(JsonValue::String(assignee)) => Some(format!("agent:{assignee}")),
                    _ => None,
                })
                .unwrap_or_default();
            extra.insert("actor".into(), JsonValue::String(worker));
            extra.insert("command".into(), JsonValue::String(command.clone()));
            return Ok((
                ExitCode::RuntimeFailure,
                hold_body(
                    &project,
                    None,
                    None,
                    "held",
                    "join_invalid",
                    &format!(
                        "Task {only} reported a merge that is not the join that was asked for; it never lands as is. Return it to the worker with the redo instruction: `{command}`.",
                    ),
                    &format!(
                        "任務 {only} 回報的合併不是所要求的合併；這樣絕不會落地。請用重做指示退回給工人：`{command}`。",
                    ),
                    "inspect",
                    true,
                    extra,
                ),
            ));
        }
        // The host just sent the single named task back to its worker as a
        // join step: the leader's answer says that it was sent, names the
        // conflicting files, and names who acts now (the worker).
        if let Some(only) = request.text("task")
            && let Some((sent, files, unnamed)) = &join_sent
            && sent == only
        {
            let worker = load_task(&read, &project, only)
                .ok()
                .flatten()
                .and_then(|task| match task.fields.get("assignee") {
                    Some(JsonValue::String(assignee)) => Some(format!("agent:{assignee}")),
                    _ => None,
                })
                .unwrap_or_default();
            extra.insert("actor".into(), JsonValue::String(worker.clone()));
            // At most twenty conflicts travel in the answer; the count
            // says how many more git lists in the seat.
            let (shown, rest) = wefton_foundation::git_path::display_list(files);
            let rest = rest + *unnamed;
            extra.insert(
                "conflicts".into(),
                JsonValue::Array(
                    shown
                        .iter()
                        .map(|file| JsonValue::String(file.clone()))
                        .collect(),
                ),
            );
            extra.insert(
                "conflictsTotal".into(),
                JsonValue::Number(JsonNumber::Unsigned(
                    files.len().saturating_add(*unnamed) as u64
                )),
            );
            let list = "git diff --name-only --diff-filter=U";
            let naming = if files.is_empty() && *unnamed == 0 {
                "no single file git can name (this branch and main were merged into each other more than once: merge main once more / 分支與主分支互相合併過不只一次，請再合併一次主分支)".to_string()
            } else if rest == 0 {
                shown.join(", ")
            } else {
                format!(
                    "{}; and {rest} more (the worker lists them all after merging with `{list}`)",
                    shown.join(", ")
                )
            };
            return Ok((
                ExitCode::RuntimeFailure,
                hold_body(
                    &project,
                    None,
                    None,
                    "held",
                    "join_sent",
                    &format!(
                        "Task {only} conflicts with {main_branch} in {naming}; sent back to {worker} as a join step (merge {main_branch} in, resolve by hand, report). No leader action needed.",
                    ),
                    &format!(
                        "任務 {only} 與{main_zh}衝突（{naming}）；已退回 {worker} 進行合併步驟（合併{main_zh}、手工解決、回報）。負責人不必動作。",
                    ),
                    "wait",
                    false,
                    extra,
                ),
            ));
        }
        // Three joins and the worker still could not join: the leader hears
        // it, with the complete command to look and decide.
        if let Some(only) = request.text("task")
            && join_limited.as_deref() == Some(only)
        {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                    .arg(only)
                    .flag("project", &project)
                    .flag("actor", actor)
                    .to_string();
            extra.insert("actor".into(), JsonValue::String(actor.to_string()));
            extra.insert("command".into(), JsonValue::String(command.clone()));
            return Ok((
                ExitCode::RuntimeFailure,
                hold_body(
                    &project,
                    None,
                    None,
                    "held",
                    "join_limit",
                    &format!(
                        "Task {only} already joined 3 times and still conflicts with {main_branch}; the worker could not join it. Look: `{command}`.",
                    ),
                    &format!(
                        "任務 {only} 已合併 3 次仍與{main_zh}衝突；工人無法合併。請查看：`{command}`。",
                    ),
                    "inspect",
                    false,
                    extra,
                ),
            ));
        }
        // No dead end: the wait names who acts now (the deferred rows'
        // workers), so nobody idles without knowing.
        let mut actors = Vec::new();
        for entry in &deferred {
            if let Ok(Some(task)) = load_task(&read, &project, &entry.task)
                && let Some(JsonValue::String(assignee)) = task.fields.get("assignee")
            {
                let actor = format!("agent:{assignee}");
                if !actors.contains(&actor) {
                    actors.push(actor);
                }
            }
        }
        extra.insert(
            "actors".into(),
            JsonValue::Array(
                actors
                    .iter()
                    .map(|actor| JsonValue::String(actor.clone()))
                    .collect(),
            ),
        );
        // `wait` only when every deferred row is cured by time; the first
        // row time cannot cure names its curing command instead.
        let (next, cure) = deferred
            .iter()
            .map(|entry| deferred_cure(entry, &project, actor, &current_main, &data_dir))
            .find(|(next, _)| *next != "wait")
            .unwrap_or(("wait", None));
        if let Some(command) = cure {
            extra.insert("command".into(), JsonValue::String(command));
        }
        return Ok((
            ExitCode::RuntimeFailure,
            hold_body(
                &project,
                None,
                None,
                "held",
                "plan_nothing_fits",
                "No ready rows fit the current batch.",
                "沒有就緒列符合目前批次。",
                next,
                false,
                extra,
            ),
        ));
    }
    let member_ids: Vec<String> = members.iter().map(|m| m.task.clone()).collect();
    let total_lines: u64 = members.iter().map(|m| m.lines).sum();
    let batch_suffix = wefton_foundation::sha256_hex(
        format!(
            "{project}:{current_main}:{}:{}",
            member_ids.join(","),
            request.key
        )
        .as_bytes(),
    );
    let integration = format!("refs/heads/integration/batch_{}", &batch_suffix[..16]);
    let mut fields = BTreeMap::new();
    fields.insert("projectId".into(), JsonValue::String(project.clone()));
    fields.insert(
        "integrationRef".into(),
        JsonValue::String(integration.clone()),
    );
    fields.insert("base".into(), JsonValue::String(current_main.clone()));
    fields.insert(
        "members".into(),
        JsonValue::Array(
            member_ids
                .iter()
                .map(|id| JsonValue::String(id.clone()))
                .collect(),
        ),
    );
    fields.insert(
        "reviewedOids".into(),
        JsonValue::Array(
            members
                .iter()
                .map(|m| {
                    let row = ready.iter().find(|r| r.task_id == m.task);
                    JsonValue::String(row.map(|r| r.tip.clone()).unwrap_or_default())
                })
                .collect(),
        ),
    );
    fields.insert(
        "memberBases".into(),
        JsonValue::Array(
            members
                .iter()
                .map(|m| {
                    let row = ready.iter().find(|r| r.task_id == m.task);
                    JsonValue::String(row.map(|r| r.base.clone()).unwrap_or_default())
                })
                .collect(),
        ),
    );
    fields.insert(
        "memberLines".into(),
        JsonValue::Array(
            members
                .iter()
                .map(|m| JsonValue::Number(JsonNumber::Unsigned(m.lines)))
                .collect(),
        ),
    );
    fields.insert(
        "lines".into(),
        JsonValue::Number(JsonNumber::Unsigned(total_lines)),
    );
    fields.insert("state".into(), JsonValue::String("planned".into()));
    fields.insert(
        "gateRuns".into(),
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    fields.insert("stackedTip".into(), JsonValue::String(String::new()));
    fields.insert(
        "generation".into(),
        JsonValue::Number(JsonNumber::Unsigned(
            wefton_review::integration_queue::queue_meta(state.as_ref(), &project)?.generation,
        )),
    );
    fields.insert("deferred".into(), JsonValue::Array(deferred_json.clone()));
    fields.insert(
        "protectedLarge".into(),
        JsonValue::Array(protected_json.clone()),
    );
    fields.insert("resolutions".into(), JsonValue::Object(BTreeMap::new()));
    fields.insert("conflicts".into(), JsonValue::Array(Vec::new()));
    fields.insert("updatedBy".into(), JsonValue::String(actor.to_string()));
    if git.ok(
        &repo.path,
        &["show-ref", "--verify", "--quiet", &integration],
    ) {
        return Err(refusal(
            "integrate_ref_moved",
            "Ref already exists",
            "參照已存在",
        ));
    }
    fields.insert("requestKey".into(), JsonValue::String(request.key.clone()));
    let snapshot = snapshot(&read, project_row, &member_ids, &protected_large)?;
    fields.insert("snapshot".into(), snapshot);
    let mut extra = BTreeMap::new();
    extra.insert(
        "batch".into(),
        JsonValue::String(wefton_review::integration_queue::batch_id(&integration)),
    );
    extra.insert(
        "members".into(),
        JsonValue::Array(
            member_ids
                .iter()
                .map(|id| JsonValue::String(id.clone()))
                .collect(),
        ),
    );
    extra.insert("deferred".into(), JsonValue::Array(deferred_json));
    extra.insert("protectedLarge".into(), JsonValue::Array(protected_json));
    extra.insert(
        "lines".into(),
        JsonValue::Number(JsonNumber::Unsigned(total_lines)),
    );
    extra.insert("version".into(), JsonValue::Number(JsonNumber::Unsigned(1)));
    extra.insert("state".into(), JsonValue::String("planned".into()));
    extra.insert("reason".into(), JsonValue::String("batch_planned".into()));
    let protected_count = deferred
        .iter()
        .filter(|d| d.reason == "protect_large")
        .count();
    let (mut en, mut zh) = if protected_count > 0 {
        (
            format!(
                "Batch planned with {} members ({total_lines} lines); {protected_count} row(s) deferred to protect in-flight large work.",
                member_ids.len()
            ),
            format!(
                "已規劃批次，包含 {} 個成員（{total_lines} 行）；另有 {protected_count} 列因保護進行中的大型任務而暫緩。",
                member_ids.len()
            ),
        )
    } else {
        (
            format!(
                "Batch planned with {} members ({total_lines} lines).",
                member_ids.len()
            ),
            format!(
                "已規劃批次，包含 {} 個成員（{total_lines} 行）。",
                member_ids.len()
            ),
        )
    };
    // Running this batch changes expectMain. A restack request made
    // now would be stale by the time the leader could use it.
    for entry in deferred
        .iter()
        .filter(|entry| entry.reason == "merge_base_unclear")
    {
        let task = &entry.task;
        if cfg!(windows) {
            en.push_str(&format!(
                " Main was reset (merge_base_unclear). Cancel {task} and open a new task with the same brief."
            ));
            zh.push_str(&format!(
                " 主分支已退回（merge_base_unclear）。請取消 {task}，並以相同簡述開新任務。"
            ));
        } else {
            en.push_str(&format!(" After promotion, run plan separately for the deferred task {task} (merge_base_unclear). Set expectMain to the new main commit to get its restack command."));
            zh.push_str(&format!(
                " 推進後，請為暫緩的任務 {task}（merge_base_unclear）單獨執行 plan，將 task 設為該任務編號，expectMain 設為新的主分支提交，即可取得 restack 指令。"
            ));
        }
    }
    extra.insert("en".into(), JsonValue::String(en));
    extra.insert("zh".into(), JsonValue::String(zh));
    extra.insert("next".into(), JsonValue::String("run".into()));
    let command = super::super::leader::run(
        &project,
        Some(actor),
        &wefton_review::integration_queue::batch_id(&integration),
        1,
    );
    extra.insert(
        "command".into(),
        JsonValue::String(super::super::leader::bound(state.as_ref(), command)?),
    );
    extra.insert("retryable".into(), JsonValue::Bool(false));
    let insert = wefton_state_ports::store::AuditedChange::Insert {
        collection: wefton_review::integration_queue::BATCHES.into(),
        record: wefton_state_ports::store::InsertRecord {
            id: wefton_review::integration_queue::batch_id(&integration),
            fields,
        },
    };
    super::machine::commit_result(
        state.as_ref(),
        &project,
        request,
        vec![insert],
        (ExitCode::Success, super::result_body(&project, extra)),
    )
}

/// True when the task reported its join merge and now waits for the join
/// review: a join restack in `reported` state bound to the current tip.
/// An empty merge settles at the report (the PASS holds, or an ordinary
/// review judges the content), and a linear tip demotes to a rebase row,
/// so neither reaches the join review. A superseded verification (the tip
/// moved on) needs an ordinary review.
fn join_review_needed(task: &StoredRecord) -> bool {
    matches!(task.fields.get("restack"), Some(JsonValue::Object(restack))
        if matches!(restack.get("kind"), Some(JsonValue::String(kind)) if kind == "join")
            && matches!(restack.get("state"), Some(JsonValue::String(state)) if state == "reported")
            && restack
                .get("joinTip")
                .is_some_and(|tip| Some(tip) == task.fields.get("tip")))
}

/// True when `ancestor` is an ancestor of `head` in the project's own
/// repository. Exit 1 (not an ancestor) and 128 (unknown commit) both
/// mean false; anything else fails closed with the repo unavailable.
fn canonical_ancestor(
    repo: &Repo,
    git: &Git<'_>,
    ancestor: &str,
    head: &str,
) -> Result<bool, WeftonError> {
    let out = git
        .run(&repo.path, &["merge-base", "--is-ancestor", ancestor, head])
        .map_err(|_| super::super::repo_unavailable())?;
    match out.exit_code {
        0 => Ok(true),
        1 | 128 => Ok(false),
        _ => Err(super::super::repo_unavailable()),
    }
}

/// Promotion never trusts the report: a task that lands a join merge
/// proves the join rule again here, against the project's own main.
/// `Ok(None)` means valid (or no join to check); `Ok(Some(detail))`
/// names why the merge is not the join that was asked for.
fn join_invalid_for_promotion(
    repo: &Repo,
    git: &Git<'_>,
    task: &StoredRecord,
    current_main: &str,
) -> Result<Option<String>, WeftonError> {
    let restack = match task.fields.get("restack") {
        Some(JsonValue::Object(restack)) => restack,
        _ => return Ok(None),
    };
    if !matches!(restack.get("kind"), Some(JsonValue::String(kind)) if kind == "join") {
        return Ok(None);
    }
    let state = match restack.get("state") {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => return Ok(None),
    };
    if !matches!(state, "reported" | "settled") {
        // A pending join lands nothing yet; anything else is ordinary work.
        return Ok(None);
    }
    let tip = text_field(task, "tip").unwrap_or("").to_string();
    let out = git
        .run(
            &repo.path,
            &["rev-list", "--parents", "-n", "1", tip.as_str()],
        )
        .map_err(|_| super::super::repo_unavailable())?;
    if out.exit_code != 0 {
        return Err(super::super::repo_unavailable());
    }
    let text = std::str::from_utf8(&out.stdout).map_err(|_| super::super::repo_unavailable())?;
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() == 2 {
        // A linear tip is ordinary work: a rebase answers the join
        // request with the normal content diff, so no join proof applies.
        return Ok(None);
    }
    let bound = restack.get("joinTip") == task.fields.get("tip");
    if state == "settled" && !bound {
        // The worker built on the carried join: ordinary work landing.
        return Ok(None);
    }
    if !bound {
        return Ok(Some("it is not the verified join tip".to_string()));
    }
    let target = match restack.get("target") {
        Some(JsonValue::String(target)) => target.as_str(),
        _ => return Ok(Some("its restack row is incomplete".to_string())),
    };
    if !canonical_ancestor(repo, git, target, current_main)? {
        return Ok(Some(
            "the join target is not on the current main branch".to_string(),
        ));
    }
    let field = |key: &str| match restack.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    let (Some(reviewed), Some(target)) = (field("reviewed"), field("target")) else {
        return Ok(Some("its restack row is incomplete".to_string()));
    };
    let [_, p1, p2] = parts.as_slice() else {
        return Ok(Some("it does not have exactly two parents".to_string()));
    };
    if *p1 != reviewed
        && !(canonical_ancestor(repo, git, reviewed, p1)?
            && !canonical_ancestor(repo, git, p1, current_main)?)
    {
        return Ok(Some(format!(
            "its first parent {p1} is not the passed commit {reviewed}"
        )));
    }
    if *p2 != target
        && !(canonical_ancestor(repo, git, target, p2)?
            && canonical_ancestor(repo, git, p2, current_main)?)
    {
        return Ok(Some(format!(
            "its second parent {p2} is not the requested {branch} {target} or later",
            branch = repo.main_branch()
        )));
    }
    Ok(None)
}

/// The complete leader command after a stale join proof: a `task
/// return` reopens the task and hands the worker the redo instruction.
/// The worker's next report is verified again, so the invalid tip is
/// never trusted.
fn invalid_return_command(
    task: &StoredRecord,
    task_id: &str,
    actor: &str,
    current_main: &str,
    branch: &str,
    detail: &str,
) -> String {
    let tip = text_field(task, "tip").unwrap_or("").to_string();
    let reviewed = match task.fields.get("restack") {
        Some(JsonValue::Object(restack)) => match restack.get("reviewed") {
            Some(JsonValue::String(reviewed)) => Some(reviewed.clone()),
            _ => None,
        },
        _ => None,
    };
    let main_word = wefton_foundation::next_command::quote(current_main);
    let instruction = match reviewed {
        Some(reviewed) => {
            let reviewed_word = wefton_foundation::next_command::quote(&reviewed);
            format!(
                "Your reported merge {tip} is not the join that was asked for ({detail}). Redo it with: git fetch origin && git branch -f join-backup && git reset --hard {reviewed_word} && git merge {main_word}; resolve the conflicting files by hand; run the CHECKS; report the merge commit."
            )
        }
        None => format!(
            "Your reported merge {tip} is not the join that was asked for ({detail}). Ask the leader for the passed commit and the {branch} commit, then merge {branch} into a branch from the passed commit, resolve by hand, run the CHECKS, report the merge commit."
        ),
    };
    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
        .arg(task_id)
        .flag("reason", &instruction)
        .flag("actor", actor)
        .to_string()
}

fn windows_reset_refusal() -> WeftonError {
    refusal(
        "merge_base_unclear",
        "Main was set back. Cancel the task and open a new one with the same brief.",
        "主分支已退回。請取消任務，並以相同簡述開新任務。",
    )
}

#[cfg(test)]
mod deferred_cure_tests {
    use super::*;

    fn entry(reason: &str, cause: Option<&str>) -> DeferredEntry {
        DeferredEntry {
            task: "task_1".into(),
            reason: reason.into(),
            against: None,
            cause: cause.map(str::to_owned),
        }
    }

    #[test]
    fn a_moved_worker_is_cured_by_report_then_review_not_promote() {
        let (next, command) = deferred_cure(
            &entry("promote_review_mismatch", Some("worker_commit_moved")),
            "proj",
            "agent:lead",
            "aabbcc",
            "/data/store",
        );
        assert_eq!(next, "report");
        let command = command.expect("a curing command");
        assert!(command.contains("task return"), "{command}");
        assert!(command.contains("report again"), "{command}");
        assert!(command.contains("--data-dir /data/store"), "{command}");
        assert!(!command.contains("review promote"), "{command}");
        // The other mismatch keeps its promote retry, aimed at this store.
        let (next, command) = deferred_cure(
            &entry("promote_review_mismatch", None),
            "proj",
            "agent:lead",
            "aabbcc",
            "/data/store",
        );
        assert_eq!(next, "inspect");
        let command = command.expect("a retry command");
        assert!(command.contains("review promote"), "{command}");
        assert!(command.contains("--data-dir /data/store"), "{command}");
        // A review cure also reaches the caller's store.
        let (next, command) = deferred_cure(
            &entry("review_stale", None),
            "proj",
            "agent:lead",
            "aabbcc",
            "/data/store",
        );
        assert_eq!(next, "review");
        assert!(
            command
                .expect("a review command")
                .contains("--data-dir /data/store")
        );
    }
}
