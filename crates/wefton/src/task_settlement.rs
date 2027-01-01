use super::*;
use wefton_feature_ports::task_wait::{DeliveryStep, ReviewWait, delivery_step, review_statement};

// gitrepo-reviewed: git_text
pub(super) fn git_text(
    repo: &std::path::Path,
    args: &[&str],
    verified: Option<&wefton_foundation::git_repo::VerifiedGitFolder>,
) -> Option<String> {
    // The caller passes the project record's own repository and its verified folder.
    let whose =
        wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified.cloned(), repo);
    let output = wefton_foundation::spawn_gate::exclusive(|| {
        wefton_process::worktree_git::git_output_with_env(
            repo,
            ["-c", "maintenance.auto=false", "-c", "gc.auto=0"]
                .into_iter()
                .chain(args.iter().copied()),
            &[("LC_ALL", "C")],
            &whose,
        )
    })
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub(super) enum CloseMerge {
    Answer,
    Work(bool, Option<wefton_feature_ports::main_ref::ResolvedMain>),
}

pub(super) fn close_merged_to_main(
    root: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
) -> Result<CloseMerge, WeftonError> {
    let store = root.project_store(project)?;
    let task = store.get("tasks", task_id)?;
    if task.as_ref().map(delivery_step) == Some(DeliveryStep::AnswerSaved) {
        return Ok(CloseMerge::Answer);
    }
    let Some((repo, resolved, whose)) =
        crate::project_main::resolve_for_project(root.store(), project)?
    else {
        return Ok(CloseMerge::Work(false, None));
    };
    let Some(task) = task else {
        return Ok(CloseMerge::Work(false, Some(resolved)));
    };
    let merged =
        crate::project_main::classify_task_on_main(&repo, &resolved, &task, store, &whose)?
            == wefton_feature_ports::main_ref::WorkOnMain::Current;
    Ok(CloseMerge::Work(merged, Some(resolved)))
}

fn show_work(
    root_store: &dyn wefton_state_ports::store::StorePort,
    project_store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &wefton_state_ports::store::StoredRecord,
) -> wefton_feature_ports::main_ref::WorkOnMain {
    let Some((repo, resolved, whose)) =
        crate::project_main::resolve_for_project(root_store, project)
            .ok()
            .flatten()
    else {
        return wefton_feature_ports::main_ref::WorkOnMain::Absent;
    };
    crate::project_main::classify_task_on_main(&repo, &resolved, row, project_store, &whose)
        .unwrap_or(wefton_feature_ports::main_ref::WorkOnMain::Absent)
}

fn show_merged(
    root_store: &dyn wefton_state_ports::store::StorePort,
    project_store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &wefton_state_ports::store::StoredRecord,
) -> bool {
    matches!(
        show_work(root_store, project_store, project, row),
        wefton_feature_ports::main_ref::WorkOnMain::Current
    )
}

/// True when a REPORTED task already sits on current main with either a fresh
/// PASS review or a policy-skipped delivery receipt: its next step is `task
/// close`, not another `review promote`.
pub(crate) fn ready_to_close_on_main(
    root_store: &dyn wefton_state_ports::store::StorePort,
    project_store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &wefton_state_ports::store::StoredRecord,
    situation: &ReviewWait,
) -> bool {
    if delivery_step(row) != DeliveryStep::PromoteWork {
        return false;
    }
    let fresh = match row.fields.get("tip") {
        Some(JsonValue::String(tip)) => {
            wefton_feature_ports::review_freshness::compare(&row.fields, Some(tip)).state()
                == "fresh"
        }
        _ => false,
    };
    let unreviewed = matches!(situation, ReviewWait::DeliveredUnreviewed(_));
    (fresh
        || unreviewed
        || wefton_feature_ports::messages::review_waiver_for_current(&row.fields).is_some())
        && show_merged(root_store, project_store, project, row)
}

pub(crate) fn first_idle_worker(
    project_store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    first_idle_worker_except(project_store, project, None)
}

pub(crate) fn first_idle_worker_except(
    project_store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    exclude: Option<&str>,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    let occupied =
        wefton_agents::agent_lifecycle::occupied_seats(project_store, project, "worker")?;
    // Bounded: page the seats in ascending id order and stop at the
    // first idle worker, instead of listing and sorting every match.
    // The ascending page order picks the same seat the sort picked.
    // A failed page reads like the single read's error, never as empty.
    const PAGE: usize = 128;
    const SCAN_CAP: usize = 100_000;
    let mut after = String::new();
    let mut scanned: usize = 0;
    loop {
        let page = project_store
            .list_page("agents", &after, PAGE)
            .map_err(|e| wefton_messages::reader::read_error("agents", e))?;
        if page.is_empty() {
            return Ok(None);
        }
        scanned += page.len();
        for row in &page {
            if Some(row.id.as_str()) != exclude
                && wefton_feature_ports::task_wait::handover_candidate(row, project, "worker")
                && !occupied.contains(&row.id)
            {
                return Ok(Some(row.id.clone()));
            }
        }
        if page.len() < PAGE {
            return Ok(None);
        }
        if scanned >= SCAN_CAP {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
                message: "agents cannot be read: scan limit exceeded".into(),
                details: [(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String("wait_scan_limit".into()),
                )]
                .into(),
            });
        }
        after = page.last().map(|row| row.id.clone()).unwrap_or_default();
    }
}

pub(crate) fn read_failed(
    what: &str,
    error: wefton_foundation::core_error::WeftonError,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    use wefton_contracts::outside_text::{Outside, Screen};
    let doctor = wefton_foundation::next_command::command(&crate::next_commands::doctor_words(
        data_dir,
        data_source,
    ));
    vec![
        format!("{what} cannot be read:"),
        Screen::words(Outside::read(error.message), None, 1024),
        // The one command to look with; no other next step for this item.
        format!("Run `{doctor}` to inspect the store. / 請執行 `{doctor}` 檢查儲存。"),
    ]
}

/// The `next:`/`also:` lines for `task show`: the next command for the task's
/// state, complete and ready to be copied.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_next_lines(
    root_store: &dyn wefton_state_ports::store::StorePort,
    project_store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &wefton_state_ports::store::StoredRecord,
    caller: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> Vec<String> {
    // Open queue requests ride first, but they no longer hide the task's
    // own next step: a reported task with open requests and no runner
    // still says what the review needs after the runner starts.
    let id = row.id.as_str();
    if let Some(failure) = wefton_feature_ports::review_intake_failure::current(&row.fields)
        && let (Some(JsonValue::String(reason)), Some(JsonValue::String(reviewer))) =
            (failure.get("reason"), failure.get("reviewer"))
    {
        let leader = crate::next_commands::leader_actor(project_store, project, caller);
        let mut words = ["message", "send", reviewer,
            "Correct the rejected review and submit its verdict again. / 請修正被拒絕的審查內容並重新提交判定。",
            "--task", id, "--project", project, "--actor", &leader].map(str::to_owned).to_vec();
        words.extend(wefton_foundation::next_command::data_dir_args(
            data_dir,
            data_source,
        ));
        return vec![
            format!("Review cannot be recorded / 無法記錄審查: {reason}"),
            wefton_foundation::next_command::next_line(&words),
        ];
    }
    if wefton_feature_ports::task_wait::pending_handover_target(row).is_some() {
        let leader = crate::next_commands::leader_actor(project_store, project, caller);
        if let Some(mut item) =
            crate::leader_queue::unfinished_handover(project_store, project, row, Some(&leader))
        {
            crate::leader_queue::at_data_dir(
                std::slice::from_mut(&mut item),
                data_dir,
                data_source,
            );
            return item.text.lines().map(str::to_owned).collect();
        }
    }
    let restack = match row.fields.get("restack") {
        Some(JsonValue::Object(restack)) if matches!(restack.get("state"), Some(JsonValue::String(state)) if state == "pending") => {
            Some(restack)
        }
        _ => None,
    };
    let mut head: Vec<String> = Vec::new();
    let mut worker_next = None;
    match crate::leader_queue::request_lines(
        root_store,
        project_store,
        project,
        wefton_feature_ports::request::Selection::Task(id),
        None,
        Some(caller),
        data_dir,
        |request, running| {
            if matches!(
                field(row, "state"),
                Some("READY" | "PENDING" | "ASSIGNED" | "IN_PROGRESS")
            ) && field(row, "assignee") == Some(request.agent_id.as_str())
                && caller.strip_prefix("agent:") != Some(request.agent_id.as_str())
            {
                worker_next = Some(if running {
                    crate::leader_queue::runner_status_command(project, Some(caller))
                } else {
                    crate::leader_queue::start_runner(project, Some(caller))
                });
            }
        },
    ) {
        Ok(mut lines)
            if !lines.is_empty()
                && restack.is_none()
                && row.fields.get("blocked") != Some(&JsonValue::Bool(true)) =>
        {
            for item in &mut lines {
                if worker_next.is_some() && item.next == worker_next {
                    // The same action is printed as the task's own next step.
                    item.text = item.text.lines().next().unwrap_or_default().to_owned();
                    item.next = None;
                }
            }
            crate::leader_queue::at_data_dir(&mut lines, data_dir, data_source);
            head = lines
                .iter()
                .flat_map(|item| item.text.lines().map(str::to_owned))
                .collect();
        }
        Err(error) => return read_failed("requests", error, data_dir, data_source),
        _ => {}
    }
    let mut out = show_next_lines_inner(
        root_store,
        project_store,
        project,
        row,
        caller,
        data_dir,
        data_source,
        worker_next,
    );
    out.splice(..0, head);
    out
}

/// The `next:`/`also:` lines for `task show`: the next command for the task's
/// state, complete and ready to be copied.
#[allow(clippy::too_many_arguments)]
fn show_next_lines_inner(
    root_store: &dyn wefton_state_ports::store::StorePort,
    project_store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &wefton_state_ports::store::StoredRecord,
    caller: &str,
    data_dir: &std::path::Path,
    data_source: &str,
    worker_next: Option<String>,
) -> Vec<String> {
    use wefton_foundation::next_command::{also_line, next_line, next_none};
    if !wefton_feature_ports::task_wait::delivery_task(row) {
        return vec![next_none("Independent review only", "僅供獨立審查")];
    }
    let id = row.id.as_str();
    let restack = match row.fields.get("restack") {
        Some(JsonValue::Object(restack)) if matches!(restack.get("state"), Some(JsonValue::String(state)) if state == "pending") => {
            Some(restack)
        }
        _ => None,
    };
    let leader = crate::next_commands::leader_actor(project_store, project, caller);
    if wefton_feature_ports::messages::answer_unconfirmed(&row.fields)
        && let Some(cmd) =
            wefton_feature_ports::messages::answer_retry_command(row, project, Some(&leader))
    {
        return vec![format!(
            "next: {}",
            crate::next_commands::command_at_data_dir(cmd.to_string(), data_dir, data_source)
        )];
    }
    // A task the old program moved after its report: the assignee never
    // filed one, the stored report belongs to another seat. No automatic
    // repair; the next line gives it back.
    if let Some(reporter) = wefton_messages::task_lifecycle::moved_after_report(&row.fields) {
        let words = crate::next_commands::handover_words(
            id,
            &reporter,
            project,
            &leader,
            data_dir,
            data_source,
        );
        return vec![next_line(&words)];
    }
    let state = field(row, "state").unwrap_or("");
    if state == "PENDING" {
        // An ask may already have assigned the seat. Only the worker's
        // start releases a pending task, so it cannot report yet.
        let decision = match wefton_messages::task_lifecycle::task_dependency_decision(
            root_store,
            wefton_state_ports::store::RecordReader::Store(project_store),
            row,
        ) {
            Ok(decision) => decision,
            Err(e) => return read_failed("task dependencies", e, data_dir, data_source),
        };
        let bind = |args: &[&str], actor: &str| {
            let mut words = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
            words.extend(["--project", project, "--actor", actor].map(str::to_owned));
            words.extend(wefton_foundation::next_command::data_dir_args(
                data_dir,
                data_source,
            ));
            words
        };
        if !decision.can_start() {
            let mut lines = Vec::new();
            for (index, upstream) in decision.closed.iter().chain(&decision.waiting).enumerate() {
                let closed = index < decision.closed.len();
                lines.push(if closed {
                    "This prerequisite closed without reaching main. Inspect it before deciding whether to waive it or cancel this task. / 前置任務未進 main 即已關閉。請先查看，再決定是否豁免或取消本任務。".into()
                } else {
                    "Waiting for this prerequisite to reach main. / 正在等待前置任務進入 main。".into()
                });
                let show = crate::next_commands::show_words(
                    upstream,
                    project,
                    caller,
                    data_dir,
                    data_source,
                );
                lines.push(if index == 0 {
                    next_line(&show)
                } else {
                    also_line(&show)
                });
                if closed {
                    let waive = bind(
                        &["task", "waive-dependency", id, "--depends-on", upstream],
                        &leader,
                    );
                    lines.push(also_line(&waive));
                }
            }
            lines.push(also_line(&crate::next_commands::cancel_words(
                id,
                project,
                &leader,
                data_dir,
                data_source,
            )));
            return lines;
        }
        if field(row, "assignee").is_some_and(|id| !id.is_empty())
            && crate::next_commands::retired_assignee(project_store, row).is_none()
        {
            return vec![next_line(&bind(&["runner", "status"], caller))];
        }
    }
    // A task may still name a retired seat: the task waits for a new
    // worker or reviewer, and the next step hands it over instead of
    // asking the gone seat. A reported task whose worker is gone but
    // whose merge is settled needs no worker — until its review says
    // FAIL. Without a free seat the line uses words, never a command
    // with a placeholder.
    if matches!(
        state,
        "READY" | "PENDING" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED"
    ) && crate::next_commands::retired_assignee(project_store, row).is_some()
        && (!matches!(state, "REPORTED") || crate::next_commands::restack_pending(row))
    {
        let show = also_line(&crate::next_commands::show_words(
            id,
            project,
            caller,
            data_dir,
            data_source,
        ));
        match first_idle_worker(project_store, project) {
            Ok(Some(target)) => {
                let words = crate::next_commands::handover_words(
                    id,
                    &target,
                    project,
                    &leader,
                    data_dir,
                    data_source,
                );
                return vec![next_line(&words), show];
            }
            Ok(None) => {
                return vec![
                    next_none(
                        "no idle worker is free; free or spawn one, then hand the task over to it",
                        "沒有空閒的工人；請先釋出或新增一位工人，再將任務移交給它",
                    ),
                    show,
                ];
            }
            // A seat scan that cannot be read is not "nobody is
            // free": the leader must look, not spawn.
            Err(e) => return read_failed("agents", e, data_dir, data_source),
        }
    }
    if matches!(state, "REPORTED")
        && crate::next_commands::retired_reviewer_awaited(project_store, row).is_some()
    {
        let target = crate::next_commands::first_idle_reviewer(project_store, project);
        let words = crate::next_commands::assign_round_words(
            id,
            project,
            &leader,
            target.as_deref(),
            data_dir,
            data_source,
        );
        return vec![
            next_line(&words),
            also_line(&crate::next_commands::show_words(
                id,
                project,
                caller,
                data_dir,
                data_source,
            )),
        ];
    }
    // The review said FAIL and the worker seat is gone: the rework goes
    // to a live worker, never back to the gone seat.
    if matches!(state, "REPORTED")
        && crate::next_commands::fail_with_worker_gone(project_store, row).is_some()
    {
        let show = also_line(&crate::next_commands::show_words(
            id,
            project,
            caller,
            data_dir,
            data_source,
        ));
        match first_idle_worker(project_store, project) {
            Ok(Some(target)) => {
                let words = crate::next_commands::handover_words(
                    id,
                    &target,
                    project,
                    &leader,
                    data_dir,
                    data_source,
                );
                return vec![next_line(&words), show];
            }
            Ok(None) => {
                return vec![
                    next_none(
                        "the worker is gone and no idle worker is free; free or spawn one, then give it the rework",
                        "工人已退役且沒有空閒的工人；請先釋出或新增一位工人，再將返工交給它",
                    ),
                    show,
                ];
            }
            // A seat scan that cannot be read is not "nobody is
            // free": the leader must look, not spawn.
            Err(e) => return read_failed("agents", e, data_dir, data_source),
        }
    }
    match field(row, "state").unwrap_or("") {
        "READY" | "PENDING" if field(row, "assignee").is_none() => {
            let cancel =
                crate::next_commands::cancel_words(id, project, &leader, data_dir, data_source);
            match first_idle_worker(project_store, project) {
                Err(e) => read_failed("agents", e, data_dir, data_source),
                Ok(Some(worker)) => {
                    // An ask never assigns; the seat takes the task by hand-over.
                    let words = crate::next_commands::handover_words(
                        id,
                        &worker,
                        project,
                        &leader,
                        data_dir,
                        data_source,
                    );
                    vec![next_line(&words), also_line(&cancel)]
                }
                // Nobody there to do it: the next step hires. The re-shown
                // task then names the hand-over to the new seat.
                Ok(None) => vec![
                    next_line(&crate::next_commands::hire_words(
                        project,
                        &leader,
                        data_dir,
                        data_source,
                    )),
                    also_line(&cancel),
                ],
            }
        }
        "READY" | "PENDING" | "ASSIGNED" | "IN_PROGRESS" => {
            if let Some(next) =
                wefton_messages::task_lifecycle::loopguard::continuation_text(&row.fields)
            {
                return vec![format!("next: none ({next})")];
            }
            if row.fields.get("blocked") == Some(&JsonValue::Bool(true))
                && let Some(assignee) = field(row, "assignee")
            {
                let mut words = vec![
                    "message".into(),
                    "send".into(),
                    assignee.into(),
                    "<answer>".into(),
                    "--task".into(),
                    id.into(),
                    "--project".into(),
                    project.into(),
                    "--actor".into(),
                    leader.clone(),
                ];
                words.extend(wefton_foundation::next_command::data_dir_args(
                    data_dir,
                    data_source,
                ));
                return vec![next_line(&words)];
            }
            let restack_target = match &restack {
                Some(restack) => match restack.get("target") {
                    Some(JsonValue::String(target)) => Some(target.as_str()),
                    _ => None,
                },
                _ => None,
            };
            // A join merges; a rebase restack rebases. The named command
            // must be the step the seat really runs.
            let join = restack.as_ref().is_some_and(|restack| {
                matches!(restack.get("kind"), Some(JsonValue::String(kind)) if kind == "join")
            });
            let step = if join {
                crate::next_commands::merge_line
            } else {
                crate::next_commands::rebase_line
            };
            let summary = match restack_target {
                Some(target) => crate::next_commands::report_summary(
                    id,
                    &format!(
                        "{} {target}",
                        if join {
                            "joined with"
                        } else {
                            "restacked onto"
                        }
                    ),
                ),
                None => crate::next_commands::report_summary(id, "<what changed>"),
            };
            if let Some(command) = worker_next
                && restack.is_none()
            {
                // A pending request is never a reason for the reader to
                // report COMPLETE on behalf of the worker.
                return vec![format!(
                    "next: {}",
                    crate::next_commands::command_at_data_dir(command, data_dir, data_source)
                )];
            }
            match field(row, "assignee") {
                Some(assignee) => {
                    let epoch = crate::next_commands::task_epoch(&row.fields);
                    let words = crate::next_commands::report_words(
                        id,
                        project,
                        &format!("agent:{assignee}"),
                        &summary,
                        epoch,
                        data_dir,
                        data_source,
                    );
                    let show = also_line(&crate::next_commands::show_words(
                        id,
                        project,
                        caller,
                        data_dir,
                        data_source,
                    ));
                    // A pending restack restacks first: the seat's own
                    // step is the next step, the re-report follows it.
                    match restack_target {
                        Some(target) => {
                            match crate::next_commands::seat_worktree(project_store, assignee) {
                                Some(worktree) => {
                                    vec![step(&worktree, target), also_line(&words), show]
                                }
                                None => vec![
                                    crate::next_commands::missing_restack_worktree_line(),
                                    show,
                                ],
                            }
                        }
                        // A leader following an ask is waiting for the worker.
                        // Reporting as that worker would claim its work is done.
                        None if matches!(state, "ASSIGNED" | "IN_PROGRESS")
                            && caller
                                .strip_prefix("agent:")
                                .is_some_and(|id| id != assignee) =>
                        {
                            let mut wait = vec![
                                "wait".into(),
                                "--project".into(),
                                project.into(),
                                "--actor".into(),
                                caller.into(),
                                "--agent".into(),
                                assignee.into(),
                                "--timeout".into(),
                                "30".into(),
                            ];
                            wait.extend(wefton_foundation::next_command::data_dir_args(
                                data_dir,
                                data_source,
                            ));
                            vec![next_line(&wait), show]
                        }
                        None => vec![next_line(&words), show],
                    }
                }
                // Assigned or running with nobody on it: somebody free takes
                // it by hand-over, nobody there hires first.
                None => match first_idle_worker(project_store, project) {
                    Ok(Some(worker)) => vec![next_line(&crate::next_commands::handover_words(
                        id,
                        &worker,
                        project,
                        &leader,
                        data_dir,
                        data_source,
                    ))],
                    // A seat scan that cannot be read is not "hire
                    // somebody": the leader must look, not hire.
                    Err(e) => read_failed("agents", e, data_dir, data_source),
                    Ok(None) => vec![next_line(&crate::next_commands::hire_words(
                        project,
                        &leader,
                        data_dir,
                        data_source,
                    ))],
                },
            }
        }
        "REPORTED"
            if wefton_feature_ports::messages::review_waiver_for_current(&row.fields).is_some() =>
        {
            if !show_merged(root_store, project_store, project, row)
                && let Some(main) = crate::next_commands::main_oid(root_store, project)
            {
                vec![next_line(&crate::next_commands::promote_words(
                    id,
                    project,
                    &leader,
                    &main,
                    data_dir,
                    data_source,
                ))]
            } else {
                vec![next_line(&crate::next_commands::close_words(
                    id,
                    project,
                    &leader,
                    data_dir,
                    data_source,
                ))]
            }
        }
        "REPORTED" => {
            // A spent round budget: the leader's return or re-assign opens
            // one more round, the same step the owner notice and the assign
            // refusal name. Past the leader's extra rounds the ways left
            // are dropping the task or showing it for the full step.
            let budget =
                match wefton_review::review::loop_sync::spent_round_budget(project_store, id) {
                    Ok(budget) => budget,
                    Err(e) => return read_failed("review rounds", e, data_dir, data_source),
                };
            if let Some((_, limit)) = budget {
                let exhausted =
                    match wefton_review::review::loop_sync::leader_round_extras_exhausted(
                        project_store,
                        id,
                        limit,
                    ) {
                        Ok(exhausted) => exhausted,
                        Err(e) => return read_failed("review rounds", e, data_dir, data_source),
                    };
                if exhausted {
                    return vec![
                        next_line(&crate::next_commands::drop_words(
                            id,
                            project,
                            &leader,
                            "rounds-exhausted",
                            data_dir,
                            data_source,
                        )),
                        also_line(&crate::next_commands::show_words(
                            id,
                            project,
                            &leader,
                            data_dir,
                            data_source,
                        )),
                    ];
                }
                let reviewer = field(row, "reviewerAgentId");
                return vec![
                    next_line(&crate::next_commands::return_round_words(
                        id,
                        project,
                        &leader,
                        data_dir,
                        data_source,
                    )),
                    also_line(&crate::next_commands::assign_round_words(
                        id,
                        project,
                        &leader,
                        reviewer,
                        data_dir,
                        data_source,
                    )),
                ];
            }
            // On main already, the state says REPORTED but the step is close:
            // a fresh PASS or policy-skipped delivery at the tip closes
            // straight to DONE. Without one the review comes first.
            let situation =
                match crate::leader_queue::observed_review(project_store, project, row, data_dir) {
                    Ok(view) => view,
                    Err(e) => return read_failed("review", e, data_dir, data_source),
                };
            if ready_to_close_on_main(root_store, project_store, project, row, &situation) {
                vec![next_line(&crate::next_commands::close_words(
                    id,
                    project,
                    &leader,
                    data_dir,
                    data_source,
                ))]
            } else {
                // Showing the task again cannot confirm a repair. The record
                // command works even before the leader has supplied a reason.
                let command = if matches!(situation, ReviewWait::NoReviewer) {
                    crate::leader_queue::Advice::new(project, data_dir, Some(&leader))
                        .statement(id, Some(row))
                        .1
                } else if let ReviewWait::RepairConfirmation {
                    reviewer,
                    leader_reason: None,
                } = &situation
                {
                    let reviewer = if reviewer.trim().is_empty() {
                        "-"
                    } else {
                        reviewer
                    };
                    let (_, command) = wefton_feature_ports::task_wait::repair_leader_statement(
                        id,
                        project,
                        reviewer,
                        "repair needs confirmation / 修補需要確認",
                        Some(&leader),
                    );
                    Some(command)
                } else {
                    let (_, command) = review_statement(
                        &situation,
                        id,
                        Some(row),
                        project,
                        Some(&leader),
                        &|| crate::next_commands::main_oid(root_store, project),
                    );
                    command
                };
                command
                    .into_iter()
                    .map(|command| {
                        format!(
                            "next: {}",
                            crate::next_commands::command_at_data_dir(
                                command,
                                data_dir,
                                data_source
                            ),
                        )
                    })
                    .collect()
            }
        }
        "VERIFIED" if delivery_step(row) == DeliveryStep::CloseAnswer => vec![next_line(
            &crate::next_commands::close_words(id, project, &leader, data_dir, data_source),
        )],
        "VERIFIED" => match crate::next_commands::project_main(root_store, project) {
            Ok(Some(resolved)) => vec![next_line(&crate::next_commands::promote_words(
                id,
                project,
                &leader,
                &resolved.oid,
                data_dir,
                data_source,
            ))],
            Err(_) => vec![next_line(&crate::next_commands::set_main_branch_words(
                project,
                &leader,
                data_dir,
                data_source,
            ))],
            // Verified, but the project records no repo to promote into: no
            // complete promote step can be built until it is opened again.
            Ok(None) => vec![next_none(
                "the project has no repo recorded; open it again with `wefton project open`",
                "專案未記錄儲存庫；請用 `wefton project open` 重新開啟",
            )],
        },
        "DONE" if delivery_step(row) == DeliveryStep::AnswerSaved => {
            vec![next_none("answer saved", "已儲存回答")]
        }
        "DONE" => {
            match show_work(root_store, project_store, project, row) {
                wefton_feature_ports::main_ref::WorkOnMain::Current => {
                    let branch = root_store
                        .get("projects", project)
                        .ok()
                        .flatten()
                        .and_then(|r| {
                            wefton_feature_ports::main_ref::effective_branch_name(
                                wefton_feature_ports::main_ref::stored_main_ref(&r.fields)
                                    .ok()
                                    .flatten(),
                            )
                            .ok()
                        })
                        .unwrap_or_else(|| "main".to_owned());
                    let zh = if branch == "main" {
                        "工作已在主分支".to_owned()
                    } else {
                        format!("工作已在主分支 {branch}")
                    };
                    vec![next_none(&format!("work is on {branch}"), &zh)]
                }
                wefton_feature_ports::main_ref::WorkOnMain::Older { branch } => {
                    let line =
                        wefton_feature_ports::main_ref::merged_on_older_branch_line(id, &branch);
                    match crate::next_commands::project_main(root_store, project) {
                        Ok(Some(resolved)) => vec![
                            next_none(&line, &line),
                            also_line(&crate::next_commands::promote_words(
                                id,
                                project,
                                &leader,
                                &resolved.oid,
                                data_dir,
                                data_source,
                            )),
                        ],
                        _ => vec![next_none(&line, &line)],
                    }
                }
                wefton_feature_ports::main_ref::WorkOnMain::Absent => {
                    // Closed before the merge: the merge step is still pending.
                    match crate::next_commands::project_main(root_store, project) {
                        Ok(Some(resolved)) => {
                            vec![next_line(&crate::next_commands::promote_words(
                                id,
                                project,
                                &leader,
                                &resolved.oid,
                                data_dir,
                                data_source,
                            ))]
                        }
                        Err(_) => vec![next_line(&crate::next_commands::set_main_branch_words(
                            project,
                            &leader,
                            data_dir,
                            data_source,
                        ))],
                        Ok(None) => vec![next_none("task is done", "任務已完成")],
                    }
                }
            }
        }
        "CANCELLED" => vec![next_none("task is cancelled", "任務已取消")],
        "FAILED" => vec![next_none("task has failed", "任務已失敗")],
        _ => {
            // A state this program does not know has no step it can name;
            // showing the task again moves nothing.
            let state = field(row, "state").unwrap_or("?");
            vec![next_none(
                &format!("unknown task state {state:?}"),
                &format!("未知的任務狀態 {state:?}"),
            )]
        }
    }
}

pub(super) fn worker_refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "worker_task_refused: Worker task command refused / 工人任務指令遭拒".into(),
        details: [(
            "reason".into(),
            JsonValue::String("worker_task_refused".into()),
        )]
        .into_iter()
        .collect(),
    }
}

pub(super) fn worker_task_owned(
    row: &wefton_state_ports::store::StoredRecord,
    project: &str,
    agent: &str,
) -> bool {
    let field_is = |key, expected: &str| matches!(row.fields.get(key), Some(JsonValue::String(value)) if value == expected);
    wefton_feature_ports::task_wait::delivery_task(row)
        && field_is("projectId", project)
        && field_is("assignee", agent)
}

/// Human task view. Machine and worker-channel callers retain the JSON row.
pub(super) fn write_task_text(
    row: &wefton_state_ports::store::StoredRecord,
    whole_replies: &std::collections::BTreeMap<usize, String>,
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    let held = wefton_foundation::redact::held_value_registry();
    let redacted = wefton_foundation::redact::redact_for_sink(
        wefton_foundation::redact::RedactionDestination::Ui,
        &JsonValue::Object(row.fields.clone()),
        &held,
    );
    let mut row = row.clone();
    if let JsonValue::Object(fields) = wefton_foundation::redact::redacted_event_value(&redacted) {
        row.fields.clone_from(fields);
    }
    use wefton_contracts::outside_text::{Outside, Screen};
    let mut screen = Screen::default();
    let worker = field(&row, "assignee").unwrap_or("worker");
    let reviewer = field(&row, "reviewerAgentId").unwrap_or("reviewer");
    let nested = |key: &str, member: &str| match row.fields.get(key) {
        Some(JsonValue::Object(fields)) => match fields.get(member) {
            Some(JsonValue::String(text)) => Some(text.as_str()),
            _ => None,
        },
        _ => None,
    };
    let report = nested("partialReport", "summary").or_else(|| field(&row, "summary"));
    let blocker = nested("lastBlocker", "text");
    screen.ours(format!(
        "Task / 任務: {}",
        Screen::label(Outside::read(&row.id))
    ));
    for (name, key) in [("State / 狀態", "state"), ("Assignee / 負責人", "assignee")] {
        screen.ours(format!(
            "{name}: {}",
            Screen::label(Outside::read(field(&row, key).unwrap_or("none")))
        ));
    }
    screen.ours("Last report / 最後報告:");
    if let Some(report) = report {
        screen.outside(
            Outside::read(report),
            Some(Outside::read(worker)),
            usize::MAX,
        );
    } else {
        screen.ours("none / 無");
    }
    if let Some(blocker) = blocker.filter(|b| Some(*b) != report) {
        screen.ours("Blocker / 阻礙:");
        screen.outside(
            Outside::read(blocker),
            Some(Outside::read(worker)),
            usize::MAX,
        );
    }
    // A waiver for the present report: the leader sees at once that the
    // work was never reviewed and who excused it.
    let plain = |text: &str| {
        wefton_contracts::outside_text::OutsideText::new(text).plain_for_person(
            &held,
            wefton_contracts::outside_text::PersonStyle::MultiLine,
            usize::MAX,
        )
    };
    if let Some((by, reason)) =
        wefton_feature_ports::messages::review_waiver_for_current(&row.fields)
    {
        screen.ours(format!(
            "Review / 審查: not reviewed: waived by {}: {} / 未審查：{} 豁免：{}",
            plain(by),
            plain(reason),
            plain(by),
            plain(reason)
        ));
    }
    // The whole question behind a shortened blocker preview, resolved
    // from the settled reply: a person reads it here in full.
    if let Some(JsonValue::String(whole)) = row.fields.get("wholeQuestionReply") {
        screen.ours("Whole question / 完整問題:");
        screen.outside(
            Outside::read(whole),
            Some(Outside::read(reviewer)),
            usize::MAX,
        );
    }
    // Words a seat has not heard, in full, each labeled with its seat.
    if let Some(JsonValue::Array(words)) = row.fields.get("unheardLeaderWords") {
        for word in words {
            if let JsonValue::String(word) = word {
                screen.ours(format!("Unheard / 尚未聽到: {}", plain(word)));
            }
        }
    }
    // The brief is what the work is: a person reads it here.
    if let Some(brief) = field(&row, "description") {
        screen.ours("Brief / 簡述:");
        screen.outside(
            Outside::read(brief),
            Some(Outside::read("task")),
            usize::MAX,
        );
    }
    // The current acceptance summary, notes and command outcomes ride
    // the shown row: a retry reads current evidence beside the next step.
    if let Some(status) = field(&row, "acceptance") {
        screen.ours(format!("acceptance: {}", plain(status)));
        use wefton_feature_ports::required_checks::{self as checks, CheckOutcome, acceptance};
        for (name, _) in acceptance::commands(&row.fields) {
            if let Some(command) = acceptance::display(&row.fields, name)
                && let Some(evidence) = checks::evidence_row(&row.fields, name)
            {
                let outcome = match checks::check_outcome("", &checks::row_facts(evidence)) {
                    CheckOutcome::Passed => "passed".to_owned(),
                    CheckOutcome::Failed { code } => format!("exit {code}"),
                    CheckOutcome::CouldNotRun { reason } => format!("could not run: {reason}"),
                    CheckOutcome::Unfinished { limit, .. } => format!("unfinished: {limit}"),
                };
                screen.ours(format!(
                    "acceptance command: {} — {}",
                    plain(command),
                    plain(&outcome)
                ));
            }
        }
        if let Some(JsonValue::Array(notes)) = row.fields.get("acceptanceNotes") {
            for note in notes {
                if let JsonValue::String(note) = note {
                    screen.ours(format!("acceptance: {}", plain(note)));
                }
            }
        }
    }
    // The show command computes this once for the text and JSON views.
    if let Some(summary) = field(&row, "checkSummary") {
        screen.ours(format!("Checks / 檢查: {}", plain(summary)));
    }
    // Past reviews stay one line each: whose vendor reviewed matters to a
    // person. The full entries stay in --json.
    if field(&row, "state") != Some("IN_PROGRESS")
        && let Some(JsonValue::Array(reviews)) = row.fields.get("reviews")
    {
        let shown: Vec<&JsonValue> = reviews.iter().rev().take(32).collect();
        for entry in shown.iter().rev() {
            let JsonValue::Object(entry) = entry else {
                continue;
            };
            let str_of = |key: &str| match entry.get(key) {
                Some(JsonValue::String(text)) => text.as_str(),
                _ => "?",
            };
            let reviewer = match entry
                .get("reviewerAgentId")
                .or_else(|| entry.get("reviewer_agent_id"))
            {
                Some(JsonValue::String(id)) => id.as_str(),
                _ => "?",
            };
            let verdict = plain(str_of("verdict"));
            let reviewer = plain(reviewer);
            let independence = plain(str_of("independence"));
            let commit = match entry.get("reviewedOid") {
                Some(JsonValue::String(oid)) => format!(" on {}", plain(oid)),
                _ => String::new(),
            };
            screen.ours(format!(
                "Review / 審查: {verdict} by {reviewer} ({independence}){commit} / {verdict}（審查者 {reviewer}，{independence}）"
            ));
        }
        if reviews.len() > shown.len() {
            screen.ours(format!(
                "…and {} earlier reviews (--json shows all) / 另有 {} 條較早的審查（--json 可看全部）",
                reviews.len() - shown.len(),
                reviews.len() - shown.len()
            ));
        }
    }
    // A new string or nested field is foreign by default, even if this
    // version of the CLI has never seen the field's name.
    for (key, value) in &row.fields {
        if matches!(
            key.as_str(),
            "state"
                | "assignee"
                | "winCandidate"
                | "wholeQuestionReply"
                | "unheardLeaderWords"
                | "description"
                | "reviews"
                | "reportRevision"
                | "blocked"
        ) || (key == "summary" && field(&row, key) == report)
            || (key == "checkSummary" && field(&row, key).is_some())
            || (key == "acceptance" && field(&row, key).is_some())
            || (key == "acceptanceNotes" && matches!(value, JsonValue::Array(_)))
        {
            continue;
        }
        if key == wefton_contracts::review_wait::UNREVIEWED_FILES_FIELD
            && let JsonValue::Array(names) = value
            && names
                .iter()
                .all(|name| matches!(name, JsonValue::String(path) if !path.is_empty()))
        {
            for sentence in wefton_contracts::review_wait::unreviewed_sentences(&row.fields) {
                screen.outside(Outside::read(sentence), None, usize::MAX);
            }
            continue;
        }
        if key == "workerTurnReplies"
            && let JsonValue::Array(replies) = value
        {
            for (index, reply) in replies.iter().enumerate() {
                screen.ours("Worker reply / 工作者回覆:");
                if let JsonValue::Object(fields) = reply
                    && let Some(JsonValue::String(body)) = fields.get("reply")
                {
                    screen.outside(Outside::read(body), Some(Outside::read(worker)), usize::MAX);
                    if let Some(command) = whole_replies.get(&index) {
                        screen.ours(format!("Full report / 完整報告：{command}"));
                    }
                    if let Some(JsonValue::String(reference)) = fields.get("storedReference") {
                        screen.outside(
                            Outside::read(reference),
                            Some(Outside::read(worker)),
                            usize::MAX,
                        );
                    }
                } else {
                    screen.outside(
                        Outside::read(wefton_storage::st_audit_log::canonical_json(reply)),
                        None,
                        usize::MAX,
                    );
                }
            }
            continue;
        }
        let value = match (key.as_str(), value) {
            ("lastBlocker" | "partialReport", JsonValue::Object(fields)) => {
                let mut rest = fields.clone();
                rest.remove(if key == "partialReport" {
                    "summary"
                } else {
                    "text"
                });
                if rest.is_empty() {
                    continue;
                }
                Outside::read(wefton_storage::st_audit_log::canonical_json(
                    &JsonValue::Object(rest),
                ))
            }
            (_, JsonValue::String(text)) => Outside::read(text),
            _ => Outside::read(wefton_storage::st_audit_log::canonical_json(value)),
        };
        let source = match key.as_str() {
            "lastReworkFindings" | "wholeQuestionReply" => reviewer,
            "partialReport" | "lastBlocker" => worker,
            _ => "task",
        };
        screen.ours(format!("{}:", Screen::label(Outside::read(key))));
        screen.outside(value, Some(Outside::read(source)), usize::MAX);
    }
    writeln!(out, "{}", screen.render()).map_err(crate::n01_session_command::io_failure)
}

pub(super) fn write_task(
    stored: wefton_state_ports::store::StoredRecord,
    redact: bool,
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    let mut row = stored;
    wefton_review::review_copy::omit_cached_patches(&mut row.fields);
    write_task_view(row, redact, out)
}

pub(super) fn write_task_view(
    stored: wefton_state_ports::store::StoredRecord,
    redact: bool,
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    let mut fields = stored.fields;
    fields.remove("winCandidate");
    fields.insert("id".into(), JsonValue::String(stored.id));
    fields.insert(
        "version".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            stored.version,
        )),
    );
    use wefton_foundation::redact::{
        RedactionDestination, held_value_registry, redact_for_sink, redacted_event_value,
    };
    let task = JsonValue::Object(fields);
    let redacted =
        redact.then(|| redact_for_sink(RedactionDestination::Ui, &task, &held_value_registry()));
    let value = redacted.as_ref().map_or(&task, redacted_event_value);
    writeln!(
        out,
        "{}",
        wefton_contracts::outside_text::Screen::json(
            &wefton_storage::st_audit_log::canonical_json(value)
        )
    )
    .map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })
}
pub(super) fn error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: [("reason".into(), JsonValue::String("usage_error".into()))]
            .into_iter()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::store::{InsertRecord, StatePorts};

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn linked_project(root: &std::path::Path) -> (std::path::PathBuf, String) {
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        std::fs::write(main.join("file.txt"), "v\n").unwrap();
        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-qm", "base"]);
        let linked = root.join("linked");
        git(
            &main,
            &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
        );
        assert!(linked.join(".git").is_file(), "a linked worktree");
        let head = git(&linked, &["rev-parse", "HEAD"]);
        (linked.canonicalize().unwrap(), head)
    }

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.to_owned())
    }

    #[test]
    fn review_failure_shows_reason_and_one_scoped_correction_command() {
        use wefton_feature_ports::review_intake_failure as failure;
        use wefton_state_ports::store::StorePort;
        use wefton_storage::st_store::{FileStoreOptions, open_file_store};
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("projects/project/locks")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: temp.path().join("projects/project"),
            lock_timeout: std::time::Duration::from_secs(1),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task".into(),
                    fields: [
                        ("projectId".into(), text("project")),
                        ("state".into(), text("REPORTED")),
                        (
                            "reportRevision".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                1,
                            )),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let observed = store.get("tasks", "task").unwrap().unwrap();
        failure::remember(
            &store,
            ("project", &observed),
            ("input", "reviewer", "missing evidence_ref"),
        )
        .unwrap();
        let task = store.get("tasks", "task").unwrap().unwrap();
        assert_eq!(
            failure::blocked(&task.fields, "input"),
            Some("missing evidence_ref")
        );
        let lines = show_next_lines(
            &store,
            &store,
            "project",
            &task,
            "human:test",
            temp.path(),
            "flag",
        );
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("evidence_ref") && lines[0].contains("無法記錄"));
        assert!(
            lines[1].starts_with("next: wefton message send reviewer "),
            "{lines:?}"
        );
        assert!(lines[1].contains("--task task") && lines[1].contains("--project project"));
        assert!(lines[1].contains("--data-dir"));
        assert!(failure::blocked(&task.fields, "corrected").is_none());
        let mut next = task.fields.clone();
        next.insert(
            "reviewPartVerdicts".into(),
            JsonValue::Object(Default::default()),
        );
        assert!(failure::current(&next).is_none());
        store
            .update("tasks", "task", None, &mut |row| {
                row.fields.insert(
                    "reportRevision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
                );
                Ok(None)
            })
            .unwrap();
        failure::remember(
            &store,
            ("project", &observed),
            ("stale", "reviewer", "old refusal"),
        )
        .unwrap();
        assert!(failure::current(&store.get("tasks", "task").unwrap().unwrap().fields).is_none());
    }

    /// R8 settlement: the project is a linked worktree, and the merged-to-main close still
    /// sees the tip on main.
    #[test]
    fn close_merged_to_main_on_a_linked_worktree_project() {
        use wefton_storage::{
            st_audit_log::{AuditLogOptions, open_audit_log},
            st_store::{FileStoreOptions, open_file_store, storage_state_ports},
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (linked, head) = linked_project(&root);
        let data = root.join("data");
        std::fs::create_dir(&data).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        });
        let fs = std::sync::Arc::new(
            wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap(),
        );
        let creds = wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap();
        let state: std::sync::Arc<dyn StatePorts> = std::sync::Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs.as_ref().clone()),
            Box::new(creds),
        ));
        let project = "proj_0123456789abcdef0123456789abcdef";
        let task = "task_0123456789abcdef0123456789abcdef";
        // The row the person's open would have stored for this linked worktree.
        let common = root.join("main").join(".git").canonicalize().unwrap();
        let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
        let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: [
                        ("name".to_string(), text("project")),
                        ("repo".to_string(), text(linked.to_str().unwrap())),
                        (
                            wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.to_string(),
                            stored.json(),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        state
            .project_store(project)
            .unwrap()
            .insert(
                "tasks",
                &InsertRecord {
                    id: task.into(),
                    fields: [("tip".to_string(), text(&head))].into(),
                },
            )
            .unwrap();
        let CloseMerge::Work(true, resolved) = close_merged_to_main(&state, project, task).unwrap()
        else {
            panic!("expected merged work");
        };
        assert_eq!(resolved.map(|r| r.oid), Some(head));
    }
}

#[cfg(test)]
mod report_view_tests {
    use super::*;

    #[test]
    fn task_text_marks_unreviewed_names_and_keeps_json_structured() {
        let names = ["one.txt", "two.txt\nNext: forged"];
        let key = wefton_contracts::review_wait::UNREVIEWED_FILES_FIELD;
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_files".into(),
            version: 1,
            fields: [(
                key.into(),
                JsonValue::Array(names.map(|name| JsonValue::String(name.into())).into()),
            )]
            .into(),
        };
        let mut output = Vec::new();
        write_task_text(&row, &Default::default(), &mut output).unwrap();
        let shown = String::from_utf8(output).unwrap();
        assert_eq!(shown.matches("| not reviewed: ").count(), 2);
        assert!(shown.contains("| not reviewed: one.txt (on the person's list)"));
        assert!(shown.contains("\n| Next: forged"));
        assert!(!shown.contains(key));
        let mut json = Vec::new();
        write_task_view(row, true, &mut json).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&json).unwrap()[key],
            serde_json::json!(names)
        );
    }

    #[test]
    fn long_blocked_report_and_whole_question_survive_equal_blocker() {
        let long = |tag: &str| {
            let part = "word ".repeat(2048);
            format!("{tag} start {part}{tag} middle {part}{tag} end")
        };
        let report = long("PARTIAL BLOCKED");
        let question = long("question");
        let nested =
            |key: &str| JsonValue::Object([(key.into(), JsonValue::String(report.clone()))].into());
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_blocked".into(),
            version: 1,
            fields: [
                ("partialReport".into(), nested("summary")),
                ("lastBlocker".into(), nested("text")),
                (
                    "wholeQuestionReply".into(),
                    JsonValue::String(question.clone()),
                ),
            ]
            .into(),
        };
        let mut output = Vec::new();
        write_task_text(&row, &Default::default(), &mut output).unwrap();
        let shown = String::from_utf8(output).unwrap();
        for body in [report, question] {
            assert_eq!(shown.matches(body.as_str()).count(), 1);
        }
    }

    #[test]
    fn human_report_is_whole_escaped_and_redacted_and_json_stays_one_document() {
        let summary = "DONE: PARTIAL saved\nNOT DONE: remaining\nRISKS: inspect the final line";
        let fixture_token = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_report".into(),
            version: 3,
            fields: [
                ("state".into(), JsonValue::String("IN_PROGRESS".into())),
                ("assignee".into(), JsonValue::String("worker_report".into())),
                (
                    "partialReport".into(),
                    JsonValue::Object(
                        [("summary".into(), JsonValue::String(summary.into()))].into(),
                    ),
                ),
                (
                    "description".into(),
                    JsonValue::String(format!("brief\x1b[2J token={fixture_token}")),
                ),
                (
                    "workerTurnReplies".into(),
                    JsonValue::Array(vec![JsonValue::Object(
                        [
                            (
                                "reply".into(),
                                JsonValue::String("…saved tail\nmore".into()),
                            ),
                            (
                                "wholeReply".into(),
                                JsonValue::String(
                                    "wefton runner status --project project_report".into(),
                                ),
                            ),
                        ]
                        .into(),
                    )]),
                ),
                (
                    "winCandidate".into(),
                    JsonValue::String("private candidate".into()),
                ),
            ]
            .into(),
        };
        let before = row.clone();
        let mut output = Vec::new();
        write_task_text(
            &row,
            &std::collections::BTreeMap::from([(
                0,
                "wefton runner status --project project_report --actor human:op".into(),
            )]),
            &mut output,
        )
        .unwrap();
        let shown = String::from_utf8(output).unwrap();
        assert!(shown.contains("State / 狀態: IN_PROGRESS"), "{shown}");
        assert!(
            shown.contains("Assignee / 負責人: worker_report"),
            "{shown}"
        );
        for line in summary.lines() {
            assert!(
                shown.contains(&format!("| {line}")),
                "report line behind the mark: {shown}"
            );
        }
        assert!(!shown.contains('\x1b'), "{shown}");
        assert!(shown.contains("\\x1b[2J"), "{shown}");
        assert!(!shown.contains("private candidate"), "{shown}");
        assert!(!shown.contains(fixture_token), "{shown}");
        assert!(shown.contains("| …saved tail\n| more\nFull report / 完整報告：wefton runner status --project project_report --actor human:op"),"{shown}");
        let mut json = Vec::new();
        write_task(row.clone(), true, &mut json).unwrap();
        let document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(document["partialReport"]["summary"], summary);
        assert_eq!(document["id"], "task_report");
        assert_eq!(document["version"], 3);
        assert_eq!(
            document["workerTurnReplies"][0]["wholeReply"],
            "wefton runner status --project project_report"
        );
        assert_eq!(row, before, "presentation never changes stored fields");
    }

    #[test]
    fn blocked_next_command_keeps_the_reader_actor_and_selected_data_root() {
        let store = wefton_testkit::store::FakeStore::new();
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_report".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("IN_PROGRESS".into())),
                ("assignee".into(), JsonValue::String("worker_report".into())),
                ("blocked".into(), JsonValue::Bool(true)),
            ]
            .into(),
        };
        let lines = show_next_lines(
            &store,
            &store,
            "project_report",
            &row,
            "human:ops team",
            std::path::Path::new("/tmp/report root"),
            "flag",
        );
        assert_eq!(
            lines,
            [
                "next: wefton message send worker_report '<answer>' --task task_report --project project_report --actor 'human:ops team' --data-dir '/tmp/report root'"
            ]
        );
    }

    // A failed agents page must read as an error, never
    // as "hire". Three of the four first_idle_worker callers swallow Err as
    // hire/no-idle; only the READY/PENDING unassigned site propagates via
    // read_failed. This task hits the ASSIGNED-with-nobody hire site.
    #[test]
    fn break_joinfive_p1_failed_agents_page_is_not_hire() {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        use wefton_state_ports::store::{
            AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
            StorePort, StoredRecord, VersionedPatch,
        };
        struct AgentsListFails<'a>(&'a dyn StorePort);
        fn injected() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "injected agents list failure".to_string(),
                details: Default::default(),
            }
        }
        impl StorePort for AgentsListFails<'_> {
            fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
                self.0.get(collection, id)
            }
            fn list(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
            ) -> Result<Vec<StoredRecord>, WeftonError> {
                if collection == "agents" {
                    return Err(injected());
                }
                self.0.list(collection, predicate)
            }
            fn insert(
                &self,
                collection: &str,
                record: &InsertRecord,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.insert(collection, record)
            }
            fn update(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
                mutator: &mut dyn FnMut(
                    &mut StoredRecord,
                )
                    -> Result<Option<StoredRecord>, WeftonError>,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.update(collection, id, expected, mutator)
            }
            fn update_many(
                &self,
                collection: &str,
                patches: &[VersionedPatch],
            ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
                self.0.update_many(collection, patches)
            }
            fn delete(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
            ) -> Result<DurableCommit<bool>, WeftonError> {
                self.0.delete(collection, id, expected)
            }
            fn prune(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                dry_run: bool,
            ) -> Result<Vec<String>, WeftonError> {
                self.0.prune(collection, predicate, dry_run)
            }
            fn archive_and_prune(
                &self,
                collection: &str,
                archive: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
            ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
                self.0
                    .archive_and_prune(collection, archive, predicate, summarize)
            }
            fn commit_audited(
                &self,
                changes: &[AuditedChange],
                obligations: &[AuditObligation],
            ) -> Result<DurableCommit<()>, WeftonError> {
                self.0.commit_audited(changes, obligations)
            }
            fn acquire_file_lock(
                &self,
                lock_file: &std::path::Path,
                options: &LockOptions,
            ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
                self.0.acquire_file_lock(lock_file, options)
            }
        }
        let store = wefton_testkit::store::FakeStore::new();
        let failing = AgentsListFails(&store);
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_hire".into(),
            version: 1,
            fields: [("state".into(), JsonValue::String("ASSIGNED".into()))].into(),
        };
        let lines = show_next_lines(
            &store,
            &failing,
            "project_hire",
            &row,
            "human:lead",
            std::path::Path::new("/tmp/data"),
            "default",
        );
        assert!(
            lines.iter().any(|l| l.contains("cannot be read")),
            "a failed agents page must surface as read_failed, not hire: {lines:?}"
        );
    }

    // Same class at the retired-assignee site: Err must
    // not read as "no idle worker is free".
    #[test]
    fn break_joinfive_p1_failed_agents_page_is_not_no_idle_for_retired_assignee() {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        use wefton_state_ports::store::{
            AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
            StorePort, StoredRecord, VersionedPatch,
        };
        struct AgentsListFails<'a>(&'a dyn StorePort);
        fn injected() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "injected agents list failure".to_string(),
                details: Default::default(),
            }
        }
        impl StorePort for AgentsListFails<'_> {
            fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
                self.0.get(collection, id)
            }
            fn list(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
            ) -> Result<Vec<StoredRecord>, WeftonError> {
                if collection == "agents" {
                    return Err(injected());
                }
                self.0.list(collection, predicate)
            }
            fn insert(
                &self,
                collection: &str,
                record: &InsertRecord,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.insert(collection, record)
            }
            fn update(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
                mutator: &mut dyn FnMut(
                    &mut StoredRecord,
                )
                    -> Result<Option<StoredRecord>, WeftonError>,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.update(collection, id, expected, mutator)
            }
            fn update_many(
                &self,
                collection: &str,
                patches: &[VersionedPatch],
            ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
                self.0.update_many(collection, patches)
            }
            fn delete(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
            ) -> Result<DurableCommit<bool>, WeftonError> {
                self.0.delete(collection, id, expected)
            }
            fn prune(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                dry_run: bool,
            ) -> Result<Vec<String>, WeftonError> {
                self.0.prune(collection, predicate, dry_run)
            }
            fn archive_and_prune(
                &self,
                collection: &str,
                archive: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
            ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
                self.0
                    .archive_and_prune(collection, archive, predicate, summarize)
            }
            fn commit_audited(
                &self,
                changes: &[AuditedChange],
                obligations: &[AuditObligation],
            ) -> Result<DurableCommit<()>, WeftonError> {
                self.0.commit_audited(changes, obligations)
            }
            fn acquire_file_lock(
                &self,
                lock_file: &std::path::Path,
                options: &LockOptions,
            ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
                self.0.acquire_file_lock(lock_file, options)
            }
        }
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "agents",
            wefton_state_ports::store::StoredRecord {
                id: "worker-gone".into(),
                version: 1,
                fields: [
                    ("status".into(), JsonValue::String("RETIRED".into())),
                    ("projectId".into(), JsonValue::String("project_ret".into())),
                    ("role".into(), JsonValue::String("worker".into())),
                ]
                .into(),
            },
        );
        let failing = AgentsListFails(&store);
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_ret".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("READY".into())),
                ("assignee".into(), JsonValue::String("worker-gone".into())),
            ]
            .into(),
        };
        let lines = show_next_lines(
            &store,
            &failing,
            "project_ret",
            &row,
            "human:lead",
            std::path::Path::new("/tmp/data"),
            "default",
        );
        assert!(
            lines.iter().any(|l| l.contains("cannot be read")),
            "a failed agents page must surface as read_failed, not no-idle: {lines:?}"
        );
    }

    // A failed review read must not render as
    // "review assign". retired_reviewer_awaited maps Err to Some (awaited),
    // so task show hides corruption as a reassign step.
    #[test]
    fn break_joinfive_p1_failed_review_read_is_not_assign() {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        use wefton_state_ports::store::{
            AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
            StorePort, StoredRecord, VersionedPatch,
        };
        struct ReviewReadsFail<'a>(&'a dyn StorePort);
        fn injected() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "injected review read failure".to_string(),
                details: Default::default(),
            }
        }
        impl StorePort for ReviewReadsFail<'_> {
            fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
                if collection == "review-records" {
                    return Err(injected());
                }
                self.0.get(collection, id)
            }
            fn list(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
            ) -> Result<Vec<StoredRecord>, WeftonError> {
                self.0.list(collection, predicate)
            }
            fn insert(
                &self,
                collection: &str,
                record: &InsertRecord,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.insert(collection, record)
            }
            fn update(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
                mutator: &mut dyn FnMut(
                    &mut StoredRecord,
                )
                    -> Result<Option<StoredRecord>, WeftonError>,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.update(collection, id, expected, mutator)
            }
            fn update_many(
                &self,
                collection: &str,
                patches: &[VersionedPatch],
            ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
                self.0.update_many(collection, patches)
            }
            fn delete(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
            ) -> Result<DurableCommit<bool>, WeftonError> {
                self.0.delete(collection, id, expected)
            }
            fn prune(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                dry_run: bool,
            ) -> Result<Vec<String>, WeftonError> {
                self.0.prune(collection, predicate, dry_run)
            }
            fn archive_and_prune(
                &self,
                collection: &str,
                archive: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
            ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
                self.0
                    .archive_and_prune(collection, archive, predicate, summarize)
            }
            fn commit_audited(
                &self,
                changes: &[AuditedChange],
                obligations: &[AuditObligation],
            ) -> Result<DurableCommit<()>, WeftonError> {
                self.0.commit_audited(changes, obligations)
            }
            fn acquire_file_lock(
                &self,
                lock_file: &std::path::Path,
                options: &LockOptions,
            ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
                self.0.acquire_file_lock(lock_file, options)
            }
        }
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "agents",
            wefton_state_ports::store::StoredRecord {
                id: "reviewer-gone".into(),
                version: 1,
                fields: [
                    ("status".into(), JsonValue::String("RETIRED".into())),
                    ("projectId".into(), JsonValue::String("project_rev".into())),
                    ("role".into(), JsonValue::String("reviewer".into())),
                ]
                .into(),
            },
        );
        let failing = ReviewReadsFail(&store);
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_rev".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("REPORTED".into())),
                (
                    "reviewerAgentId".into(),
                    JsonValue::String("reviewer-gone".into()),
                ),
                (
                    "reviewRequestMessageId".into(),
                    JsonValue::String("msg-1".into()),
                ),
                ("projectId".into(), JsonValue::String("project_rev".into())),
            ]
            .into(),
        };
        let lines = show_next_lines(
            &store,
            &failing,
            "project_rev",
            &row,
            "human:lead",
            std::path::Path::new("/tmp/data"),
            "default",
        );
        assert!(
            lines.iter().any(|l| l.contains("cannot be read")),
            "a failed review read must surface as read_failed, not assign: {lines:?}"
        );
    }

    // One corrupt batched read must not poison a clean
    // task. ReviewStateTables::collect stores the first list_ids error and
    // review_situation_indexed returns it for EVERY task, while the single
    // path only fails the affected task. Here list_ids fails but get
    // succeeds: single says Verdict, indexed says Err for the same clean row.
    #[test]
    fn break_joinfive_p1_batched_read_error_does_not_poison_clean_task() {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        use wefton_state_ports::store::{
            AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
            StorePort, StoredRecord, VersionedPatch,
        };
        struct ListIdsFail<'a>(&'a dyn StorePort);
        fn injected() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "injected batched read failure".to_string(),
                details: Default::default(),
            }
        }
        impl StorePort for ListIdsFail<'_> {
            fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
                self.0.get(collection, id)
            }
            fn list(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
            ) -> Result<Vec<StoredRecord>, WeftonError> {
                self.0.list(collection, predicate)
            }
            fn list_ids(
                &self,
                collection: &str,
                ids: &std::collections::HashSet<&str>,
            ) -> Result<Vec<StoredRecord>, WeftonError> {
                if collection == "review-records" {
                    return Err(injected());
                }
                self.0.list_ids(collection, ids)
            }
            fn insert(
                &self,
                collection: &str,
                record: &InsertRecord,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.insert(collection, record)
            }
            fn update(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
                mutator: &mut dyn FnMut(
                    &mut StoredRecord,
                )
                    -> Result<Option<StoredRecord>, WeftonError>,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.update(collection, id, expected, mutator)
            }
            fn update_many(
                &self,
                collection: &str,
                patches: &[VersionedPatch],
            ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
                self.0.update_many(collection, patches)
            }
            fn delete(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
            ) -> Result<DurableCommit<bool>, WeftonError> {
                self.0.delete(collection, id, expected)
            }
            fn prune(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                dry_run: bool,
            ) -> Result<Vec<String>, WeftonError> {
                self.0.prune(collection, predicate, dry_run)
            }
            fn archive_and_prune(
                &self,
                collection: &str,
                archive: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
            ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
                self.0
                    .archive_and_prune(collection, archive, predicate, summarize)
            }
            fn commit_audited(
                &self,
                changes: &[AuditedChange],
                obligations: &[AuditObligation],
            ) -> Result<DurableCommit<()>, WeftonError> {
                self.0.commit_audited(changes, obligations)
            }
            fn acquire_file_lock(
                &self,
                lock_file: &std::path::Path,
                options: &LockOptions,
            ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
                self.0.acquire_file_lock(lock_file, options)
            }
        }
        let store = wefton_testkit::store::FakeStore::new();
        let digest = wefton_foundation::sha256_hex("msg-b".as_bytes());
        let derived = format!("review_{}", &digest[..32]);
        store.seed(
            "review-records",
            wefton_state_ports::store::StoredRecord {
                id: derived,
                version: 1,
                fields: [
                    ("verdict".into(), JsonValue::String("PASS".into())),
                    (
                        "reviewerAgentId".into(),
                        JsonValue::String("reviewer-1".into()),
                    ),
                ]
                .into(),
            },
        );
        let failing = ListIdsFail(&store);
        let task_a = wefton_state_ports::store::StoredRecord {
            id: "task-a".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("REPORTED".into())),
                (
                    "reviewerAgentId".into(),
                    JsonValue::String("reviewer-1".into()),
                ),
                (
                    "reviewRequestMessageId".into(),
                    JsonValue::String("msg-a".into()),
                ),
                ("projectId".into(), JsonValue::String("proj-1".into())),
                ("assignee".into(), JsonValue::String("worker-1".into())),
            ]
            .into(),
        };
        let task_b = wefton_state_ports::store::StoredRecord {
            id: "task-b".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("REPORTED".into())),
                (
                    "reviewerAgentId".into(),
                    JsonValue::String("reviewer-1".into()),
                ),
                (
                    "reviewRequestMessageId".into(),
                    JsonValue::String("msg-b".into()),
                ),
                ("projectId".into(), JsonValue::String("proj-1".into())),
                ("assignee".into(), JsonValue::String("worker-1".into())),
            ]
            .into(),
        };
        let tables = wefton_feature_ports::task_wait::ReviewStateTables::collect(
            &failing,
            &[&task_a, &task_b],
        );
        let single = wefton_feature_ports::task_wait::review_situation(&failing, &task_b);
        let indexed =
            wefton_feature_ports::task_wait::review_situation_indexed(&failing, &task_b, &tables);
        assert!(
            single.is_ok(),
            "single path must read the clean task: {single:?}"
        );
        assert!(
            indexed.is_ok(),
            "a batched failure for another id must not poison this task (single={single:?}, indexed={indexed:?})"
        );
    }

    // A request row that cannot be read is unknown, never
    // pending: pending would read as still progressing.
    #[test]
    fn joinreads_stalled_check_with_unreadable_request_is_unknown() {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        use wefton_state_ports::store::{
            AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
            StorePort, StoredRecord, VersionedPatch,
        };
        struct MessagesGetFail<'a>(&'a dyn StorePort);
        fn injected() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "injected messages read failure".to_string(),
                details: Default::default(),
            }
        }
        impl StorePort for MessagesGetFail<'_> {
            fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
                if collection == "messages" {
                    return Err(injected());
                }
                self.0.get(collection, id)
            }
            fn list(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
            ) -> Result<Vec<StoredRecord>, WeftonError> {
                self.0.list(collection, predicate)
            }
            fn insert(
                &self,
                collection: &str,
                record: &InsertRecord,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.insert(collection, record)
            }
            fn update(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
                mutator: &mut dyn FnMut(
                    &mut StoredRecord,
                )
                    -> Result<Option<StoredRecord>, WeftonError>,
            ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
                self.0.update(collection, id, expected, mutator)
            }
            fn update_many(
                &self,
                collection: &str,
                patches: &[VersionedPatch],
            ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
                self.0.update_many(collection, patches)
            }
            fn delete(
                &self,
                collection: &str,
                id: &str,
                expected: Option<u64>,
            ) -> Result<DurableCommit<bool>, WeftonError> {
                self.0.delete(collection, id, expected)
            }
            fn prune(
                &self,
                collection: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                dry_run: bool,
            ) -> Result<Vec<String>, WeftonError> {
                self.0.prune(collection, predicate, dry_run)
            }
            fn archive_and_prune(
                &self,
                collection: &str,
                archive: &str,
                predicate: &dyn Fn(&StoredRecord) -> bool,
                summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
            ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
                self.0
                    .archive_and_prune(collection, archive, predicate, summarize)
            }
            fn commit_audited(
                &self,
                changes: &[AuditedChange],
                obligations: &[AuditObligation],
            ) -> Result<DurableCommit<()>, WeftonError> {
                self.0.commit_audited(changes, obligations)
            }
            fn acquire_file_lock(
                &self,
                lock_file: &std::path::Path,
                options: &LockOptions,
            ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
                self.0.acquire_file_lock(lock_file, options)
            }
        }
        let store = wefton_testkit::store::FakeStore::new();
        let failing = MessagesGetFail(&store);
        let task = wefton_state_ports::store::StoredRecord {
            id: "task_stall".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("REPORTED".into())),
                (
                    "reviewerAgentId".into(),
                    JsonValue::String("reviewer-1".into()),
                ),
                (
                    "reviewRequestMessageId".into(),
                    JsonValue::String("msg-1".into()),
                ),
                ("projectId".into(), JsonValue::String("proj-1".into())),
                ("assignee".into(), JsonValue::String("worker-1".into())),
            ]
            .into(),
        };
        let situation = wefton_feature_ports::task_wait::review_situation(&failing, &task);
        assert!(
            matches!(
                situation,
                Ok(wefton_feature_ports::task_wait::ReviewWait::ReviewUncertain { .. })
            ),
            "an unreadable request row must read as unknown, not progressing: {situation:?}"
        );
    }
}
