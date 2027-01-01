use crate::n01_session_command::io_failure;
use std::io::Write;
use wefton_agents::runner_svc;
use wefton_agents::runner_svc::{BLOCKER_LINE_CAP_CHARS, WAITING_ON_HUMAN_UNAVAILABLE};
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::StatePorts;

#[path = "terminal_reply_display.rs"]
mod terminal_reply_display;

pub(super) type RunnerSnapshot = (
    runner_svc::RunnerStatus,
    Option<wefton_contracts::stall_zero::BoardSnapshotV1>,
);

/// What the status says for a review that could not be started: the reason,
/// plus why its notice never went out when the record keeps one.
fn unstarted_reason(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Option<String> {
    let (reason, _) = wefton_contracts::review_wait::start_failure(fields)?;
    match wefton_contracts::review_wait::notice_error(fields) {
        Some(notice) => Some(format!("{reason} (notice not sent: {notice})")),
        None => Some(reason.to_string()),
    }
}

use wefton_messages::reader::rows as board_rows;

/// Reported tasks whose review could not be started, with the reason.
fn unstarted_reviews(
    state: &dyn StatePorts,
    project: &str,
) -> Result<Vec<(String, String)>, WeftonError> {
    let rows = board_rows(state.project_store(project)?, "tasks", &|row| {
        wefton_feature_ports::task_wait::delivery_task(row)
            && row.fields.get("state")
                == Some(&wefton_foundation::core_error::JsonValue::String(
                    "REPORTED".into(),
                ))
            && wefton_contracts::review_wait::start_failure(&row.fields).is_some()
    })?;
    Ok(rows
        .into_iter()
        .filter_map(|row| unstarted_reason(&row.fields).map(|reason| (row.id.clone(), reason)))
        .collect())
}

/// A task the old program moved after its report: (task, assignee,
/// reporter).
type MovedAfterReport = (String, String, String);

/// Tasks the old program moved after their report, sorted by task and
/// display-capped; the count tells how many more the cap hides.
fn moved_after_report_tasks(
    state: &dyn StatePorts,
    project: &str,
) -> Result<(Vec<MovedAfterReport>, usize), WeftonError> {
    const SHOWN: usize = 32;
    let rows = board_rows(state.project_store(project)?, "tasks", &|row| {
        wefton_feature_ports::task_wait::delivery_task(row)
            && wefton_messages::task_lifecycle::moved_after_report(&row.fields).is_some()
    })?;
    let mut named: Vec<MovedAfterReport> = rows
        .into_iter()
        .filter_map(|row| {
            let reporter = wefton_messages::task_lifecycle::moved_after_report(&row.fields)?;
            let assignee = match row.fields.get("assignee") {
                Some(wefton_foundation::core_error::JsonValue::String(assignee)) => {
                    assignee.clone()
                }
                _ => "?".to_string(),
            };
            Some((row.id, assignee, reporter))
        })
        .collect();
    named.sort();
    let hidden = named.len().saturating_sub(SHOWN);
    named.truncate(SHOWN);
    Ok((named, hidden))
}

/// A review recovery put off ten times in a row: (task, kind, attempts).
type BlockedRecoveryRow = (String, String, u64);

/// Recoveries a busy store put off ten times in a row, still pending,
/// sorted by task and display-capped; the count tells how many more the
/// cap hides. Each is named once until it finishes.
fn blocked_recovery_tasks(
    state: &dyn StatePorts,
    project: &str,
) -> Result<(Vec<BlockedRecoveryRow>, usize, bool), WeftonError> {
    const SHOWN: usize = 32;
    let store = state.project_store(project)?;
    let (rows, incomplete) = wefton_review::review_assign::blocked_recoveries(store, project)?;
    let mut named: Vec<BlockedRecoveryRow> = rows
        .into_iter()
        .map(|blocked| (blocked.task_id, blocked.kind, blocked.attempts))
        .collect();
    named.sort();
    let hidden = named.len().saturating_sub(SHOWN);
    named.truncate(SHOWN);
    Ok((named, hidden, incomplete))
}

/// The human words for one blocked recovery kind, both languages.
fn blocked_recovery_kind(kind: &str) -> (&'static str, &'static str) {
    if kind == "half-recorded" {
        ("half-recorded review", "半完成記錄的審查")
    } else {
        ("split-review join", "分割審查的合併")
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write_status(
    (status, snapshot): RunnerSnapshot,
    ports: &std::sync::Arc<dyn StatePorts>,
    project: &str,
    since: Option<u64>,
    json_output: bool,
    #[cfg(target_os = "linux")]
    host_last_failure: wefton_maintenance::ops_schedule::HostFailureStatus,
    caller: &str,
    data_dir: &std::path::Path,
    data_source: &str,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    use wefton_maintenance::ops_schedule::HostFailureStatus;
    #[cfg(not(target_os = "linux"))]
    let host_last_failure = HostFailureStatus::Clear;
    let state = ports.as_ref();
    let store = state.project_store(project)?;
    let actor = match wefton_cli::caller::binding() {
        wefton_cli::caller::Binding::Agent(id) => format!("agent:{id}"),
        wefton_cli::caller::Binding::Absent => caller.to_string(),
        wefton_cli::caller::Binding::Broken(_) => String::new(),
    };
    let reader = crate::commands::inbox::inbox_command::reader(
        ports,
        project,
        &wefton_policy_rules::rbac::parse_principal(&actor),
    )?;
    let allowed = reader.may_read(None);
    let terminal = if allowed {
        terminal_reply_display::read_settled_replies(store, project, since, &status.running)
    } else {
        Ok(Vec::new())
    };
    let failure_detail = terminal
        .as_ref()
        .err()
        .map(|e| Screen::words(Outside::read(&e.message), None, 2048));
    let terminal = terminal.ok();
    let mut refused = if allowed {
        terminal_reply_display::read_refused_reports(state.audit(), project)?
    } else {
        Vec::new()
    };
    let mut current = Vec::new();
    for report in refused.drain(..) {
        if let Some(task) = store.get("tasks", &report.task_id)?
            && matches!(task.fields.get("state"), Some(wefton_foundation::core_error::JsonValue::String(s)) if matches!(s.as_str(),"REPORTED"|"VERIFIED"|"DONE"|"FAILED"|"CANCELLED"))
        {
            continue;
        }
        current.push(report);
    }
    current.truncate(terminal_reply_display::DEFAULT_LIMIT);
    let refused = current;
    let slowed = cpu_slowed_agents(data_dir, state, project, &status);
    let (failure, history_unknown) = match &host_last_failure {
        HostFailureStatus::Failed(failure) => (Some(failure), false),
        HostFailureStatus::Unknown { found } => (found.as_ref(), true),
        HostFailureStatus::Clear => (None, false),
    };
    #[cfg(not(feature = "stall-zero-c"))]
    let _ = snapshot;
    let unstarted = unstarted_reviews(state, project)?;
    let (moved, moved_hidden) = moved_after_report_tasks(state, project)?;
    let (blocked, blocked_hidden, blocked_incomplete) = blocked_recovery_tasks(state, project)?;
    let running_agents: std::collections::BTreeSet<&str> = status
        .running
        .iter()
        .map(|session| session.agent_id.as_str())
        .collect();
    let (task_assignees, unknown_failed, unknown_hidden) =
        unknown_failed_turn_tasks(state, project, &running_agents)?;
    // A failed turn identifies the task, not who can restart it now.
    // With no current seat, task show gives the hand-over or hire step.
    let show_task = |task: &str| {
        wefton_foundation::next_command::command(&crate::next_commands::show_words(
            task,
            project,
            caller,
            data_dir,
            data_source,
        ))
    };
    let restart = |task: &str| -> Result<_, WeftonError> {
        use wefton_foundation::core_error::JsonValue;
        if let Some(seat) = task_assignees.get(task)
            && let Some(agent) = store.get("agents", seat)?
            && matches!(agent.fields.get("projectId"), Some(JsonValue::String(id)) if id == project)
            && matches!(agent.fields.get("status"), Some(JsonValue::String(status)) if matches!(status.as_str(), "IDLE" | "BUSY"))
        {
            return Ok((
                Some(seat),
                restart_task_cmd(task, seat, project, caller, data_dir, data_source),
            ));
        }
        Ok((None, show_task(task)))
    };
    let reminders: Vec<_> = if allowed {
        wefton_state_ports::leader_inbox::peek_result(store, project)?
            .0
            .into_iter()
            .filter(|notice| wefton_state_ports::reminders::is_notice_kind(&notice.kind))
            .map(|notice| {
                let at = wefton_foundation::deadline::display(
                    i64::try_from(notice.at_ms).unwrap_or_default(),
                );
                let text = wefton_state_ports::reminders::notice_text(
                    &notice.kind,
                    &notice.text,
                    caller.starts_with("agent:"),
                );
                (notice.kind, at, text)
            })
            .collect()
    } else {
        Vec::new()
    };
    let give_back = |task: &str, reporter: &str| {
        let leader = crate::next_commands::leader_actor(store, project, caller);
        wefton_foundation::next_command::command(&crate::next_commands::handover_words(
            task,
            reporter,
            project,
            &leader,
            data_dir,
            data_source,
        ))
    };
    let prefixes = wefton_sessions::session_command::prompt_prefix::pending_notices(
        state.project_store(project)?,
    )?;
    #[cfg(target_os = "linux")]
    let copies = crate::worker_copy::status(data_dir, Some(project));
    let mut queue = if allowed {
        crate::leader_queue::collect(
            state.store(),
            store,
            project,
            Some(&actor),
            &reader,
            data_dir,
        )
    } else {
        Vec::new()
    };
    queue.retain(|item| {
        matches!(
            item.kind,
            "reported" | "error" | "message" | "request" | "project-missing"
        )
    });
    crate::leader_queue::at_data_dir(&mut queue, data_dir, data_source);
    use wefton_policy_rules::policy_limits::project_limits_value as limits_of;
    let row = state.store().get("projects", project)?;
    let policy = row.as_ref().and_then(|r| r.fields.get("policy"));
    let limits = policy.map_or(&wefton_foundation::core_error::JsonValue::Null, limits_of);
    let (count, source) = crate::commands::runner::concurrency(limits);
    if json_output {
        let mut status_json = runner_status_json(&status, &slowed, failure);
        status_json["maxConcurrent"] = count.into();
        status_json["maxConcurrentSource"] = source.into();
        #[cfg(target_os = "linux")]
        if !copies.is_empty() {
            status_json["workerCopies"] = copies.into();
        }
        if let Some(object) = status_json.as_object_mut() {
            if !queue.is_empty() {
                object.insert(
                    "leaderQueue".to_owned(),
                    serde_json::Value::Array(crate::leader_queue::queue_json(&queue).collect()),
                );
            }
            if let Some(replies) = terminal.as_ref() {
                object.insert(
                    "terminalReplies".to_string(),
                    terminal_reply_display::replies_json(replies),
                );
            }
            object.insert(
                "refusedReports".to_string(),
                terminal_reply_display::refused_json(&refused),
            );
            if !reminders.is_empty() {
                object.insert("reminders".into(), reminders.iter().map(|(kind, at, text)| {
                    serde_json::json!({"kind":kind,"atLocal":at,"text":text})
                }).collect());
            }
            if !unstarted.is_empty() {
                object.insert(
                    "reviewsNotStarted".to_string(),
                    unstarted
                        .iter()
                        .map(|(task, reason)| serde_json::json!({"taskId": task, "reason": reason}))
                        .collect(),
                );
            }
            if !moved.is_empty() {
                object.insert(
                    "movedAfterReport".to_string(),
                    moved
                        .iter()
                        .map(|(task, assignee, reporter)| {
                            serde_json::json!({
                                "taskId": task,
                                "assignee": assignee,
                                "reporter": reporter,
                                "giveBack": give_back(task, reporter),
                            })
                        })
                        .collect(),
                );
                if moved_hidden > 0 {
                    object.insert(
                        "movedAfterReportHidden".to_string(),
                        serde_json::json!(moved_hidden),
                    );
                }
            }
            if blocked_incomplete {
                object.insert(
                    "reviewRecoveryScanIncomplete".into(),
                    serde_json::json!(true),
                );
            }
            if !blocked.is_empty() {
                object.insert(
                    "reviewRecoveryBlocked".to_string(),
                    blocked
                        .iter()
                        .map(|(task, kind, attempts)| {
                            serde_json::json!({
                                "taskId": task,
                                "kind": kind,
                                "attempts": attempts,
                            })
                        })
                        .collect(),
                );
                if blocked_hidden > 0 {
                    object.insert(
                        "reviewRecoveryBlockedHidden".to_string(),
                        serde_json::json!(blocked_hidden),
                    );
                }
            }
            if !unknown_failed.is_empty() {
                let mut rows = Vec::new();
                for task in &unknown_failed {
                    let (seat, command) = restart(task)?;
                    rows.push(serde_json::json!({
                        "taskId": task,
                        "agent": seat,
                        "restart": command,
                    }));
                }
                object.insert(
                    "unknownFailedTurns".to_string(),
                    serde_json::Value::Array(rows),
                );
                if unknown_hidden > 0 {
                    object.insert(
                        "unknownFailedTurnsHidden".to_string(),
                        serde_json::json!(unknown_hidden),
                    );
                }
            }
            if let Some(prefixes) = &prefixes {
                object.insert(
                    "promptPrefixChanges".into(),
                    serde_json::Value::Array(
                        prefixes
                            .turns()
                            .map(|(agent, turn)| {
                                serde_json::json!({
                                    "agentId": agent,
                                    "turnId": turn,
                                    "reason": "prompt_prefix_changed",
                                })
                            })
                            .collect(),
                    ),
                );
            }
            if history_unknown {
                object.insert(
                    "hostFailureHistory".to_string(),
                    serde_json::Value::String("unknown".to_string()),
                );
            }
        }
        #[cfg(all(target_os = "linux", feature = "stall-zero-c"))]
        if let (Some(render), Some(snapshot)) = (crate::runner_board_ext::JSON, snapshot.as_ref()) {
            render(&mut status_json, snapshot)?;
        }
        writeln!(out, "{}", Screen::json(&status_json.to_string())).map_err(io_failure)?;
    } else {
        writeln!(out, "runner.maxConcurrent = {count} [{source}]").map_err(io_failure)?;
        if !status.runtime_holds.is_empty() {
            crate::guide_hint::held(Some(project));
        } else if !status.ended_turns.is_empty() || !unknown_failed.is_empty() {
            crate::guide_hint::interrupted();
        }
        let mut hinted_waiting: std::collections::BTreeSet<&str> =
            std::collections::BTreeSet::new();
        let bind = |cmd: String| {
            let cmd = if cmd == "wefton runner status --json" {
                wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
                    .raw("--json")
                    .flag("project", project)
                    .flag("actor", &actor)
                    .to_string()
            } else {
                cmd
            };
            crate::next_commands::command_at_data_dir(cmd, data_dir, data_source)
        };
        for mut line in runner_status_text(&status, &slowed, project, &actor, &bind) {
            if let Some(row) = status.waiting_on_human.iter().find(|row| {
                row.state != "ORPHANED"
                    && line.starts_with(&format!("{}:", Screen::label(Outside::read(&row.task_id))))
            }) {
                let command = show_task(&row.task_id);
                line.push_str(&format!("\nfull report / 完整報告：{command}"));
                if blocker_may_be_old_quota_unknown(&row.blocker_line) {
                    let (seat, retry_cmd) = restart(&row.task_id)?;
                    if seat.is_some() {
                        line.push_str(&format!(
                            "; if ended by quota as unknown, restart with / 若因配額以 unknown 結束，請手動重新啟動：{retry_cmd}"
                        ));
                    } else {
                        line.push_str(
                            "\ncheck the assignment before restarting / 重新啟動前請先確認指派對象",
                        );
                    }
                    hinted_waiting.insert(row.task_id.as_str());
                }
            }
            writeln!(out, "{line}").map_err(io_failure)?;
        }
        // The runner off: the next step starts it. The caller just passed
        // the status gate, so the same actor starts the runner too.
        if status.daemon.as_ref().is_none_or(|daemon| !daemon.alive) {
            let mut words = vec![
                "runner".to_string(),
                "start".to_string(),
                "--project".to_string(),
                project.to_string(),
                "--actor".to_string(),
                caller.to_string(),
            ];
            words.extend(wefton_foundation::next_command::data_dir_args(
                data_dir,
                data_source,
            ));
            let command = wefton_foundation::next_command::command(&words);
            writeln!(
                out,
                "Runner is off / 執行器未執行. Next / 下一步: {command}"
            )
            .map_err(io_failure)?;
            crate::guide_hint::printed();
        }
        for task_id in &unknown_failed {
            if hinted_waiting.contains(task_id.as_str()) {
                continue;
            }
            let (seat, retry_cmd) = restart(task_id)?;
            let task_id = Screen::label(Outside::read(task_id));
            if let Some(seat) = seat {
                let seat = Screen::label(Outside::read(seat));
                writeln!(
                    out,
                    "task ended as unknown (restart with) / 任務以 unknown 結束（請手動重新啟動）: {task_id} ({seat}): {retry_cmd}"
                )
            } else {
                writeln!(
                    out,
                    "task ended as unknown (check the assignment before restarting) / 任務以 unknown 結束（重新啟動前請先確認指派對象）: {task_id}: {retry_cmd}"
                )
            }
            .map_err(io_failure)?;
        }
        if unknown_hidden > 0 {
            writeln!(
                out,
                "task ended as unknown / 任務以 unknown 結束: +{unknown_hidden} more / 還有 {unknown_hidden} 個"
            )
            .map_err(io_failure)?;
        }
        if let Some(prefixes) = &prefixes {
            for (agent, turn) in prefixes.turns() {
                let agent = Screen::label(Outside::read(agent));
                let turn = Screen::label(Outside::read(turn));
                writeln!(out, "Prompt prefix changed with the same inputs for {agent} on turn {turn} / {agent} 的提示詞前綴在回合 {turn} 變更，但輸入來源相同")
                    .map_err(io_failure)?;
            }
        }
        #[cfg(target_os = "linux")]
        for copy in &copies {
            writeln!(
                out,
                "{}",
                Screen::line(crate::worker_copy::status_text(copy))
            )
            .map_err(io_failure)?;
        }
        if !queue.is_empty() {
            let queue = serde_json::json!({
                "leaderQueue": crate::leader_queue::queue_json(&queue).collect::<Vec<_>>()
            });
            for line in crate::leader_queue::human_status(&queue) {
                writeln!(out, "{line}").map_err(io_failure)?;
            }
        }
        for (_, at, text) in &reminders {
            writeln!(
                out,
                "{at}  {}",
                Screen::words(
                    Outside::read(text),
                    Some(Outside::read("reminder")),
                    usize::MAX
                )
            )
            .map_err(io_failure)?;
        }
        for (task, reason) in &unstarted {
            writeln!(
                out,
                "review not started / 審查尚未開始: {}:\n{}",
                Screen::label(Outside::read(task)),
                Screen::words(Outside::read(reason), None, usize::MAX)
            )
            .map_err(io_failure)?;
        }
        for (task, assignee, reporter) in &moved {
            let back = give_back(task, reporter);
            let task = Screen::label(Outside::read(task));
            let assignee = Screen::label(Outside::read(assignee));
            let reporter = Screen::label(Outside::read(reporter));
            writeln!(
                out,
                "task moved after its report / 任務在回報後被移走: {task}: assignee {assignee} never reported / 負責人 {assignee} 未曾回報，report belongs to {reporter} / 回報屬於 {reporter}。Give it back / 交還：{}",
                back
            )
            .map_err(io_failure)?;
        }
        if moved_hidden > 0 {
            writeln!(
                out,
                "task moved after its report / 任務在回報後被移走: +{moved_hidden} more / 還有 {moved_hidden} 個"
            )
            .map_err(io_failure)?;
        }
        if blocked_incomplete {
            writeln!(out, "Review recovery list incomplete. More tasks may be waiting. / 審查復原清單不完整，可能還有其他任務等待中。").map_err(io_failure)?;
        }
        for (task, kind, attempts) in &blocked {
            let (what, zh) = blocked_recovery_kind(kind);
            writeln!(
                out,
                "review recovery put off {attempts} times in a row / 審查復原已連續延後 {attempts} 次: {task} ({what} / {zh}), still retried / 仍在重試"
            )
            .map_err(io_failure)?;
        }
        if blocked_hidden > 0 {
            writeln!(
                out,
                "review recovery put off ten times in a row / 審查復原已連續延後十次: +{blocked_hidden} more / 還有 {blocked_hidden} 個"
            )
            .map_err(io_failure)?;
        }
        if let Some(failure) = failure {
            writeln!(
                out,
                "{}",
                Screen::line(
                    wefton_maintenance::ops_schedule::host_retention_last_failure_line(failure)
                )
            )
            .map_err(io_failure)?;
        }
        if history_unknown {
            writeln!(
                out,
                "{}",
                wefton_maintenance::ops_schedule::host_retention_history_unknown_line()
            )
            .map_err(io_failure)?;
        }
        #[cfg(feature = "stall-zero-c")]
        if let (Some(render), Some(snapshot)) = (crate::runner_board_ext::TEXT, snapshot.as_ref()) {
            render(out, snapshot)?;
        }
        if !refused.is_empty() {
            terminal_reply_display::write_refused_section(out, &refused).map_err(io_failure)?;
        }
        if let Some(replies) = terminal.as_ref() {
            terminal_reply_display::write_terminal_section(out, replies).map_err(io_failure)?;
        }
    }
    if let Some(prefixes) = prefixes {
        out.flush().map_err(io_failure)?;
        prefixes.acknowledge()?;
    }
    if terminal.is_none() {
        wefton_foundation::eprintln_clean!("{}", terminal_reply_display::unavailable_warning());
        if let Some(detail) = failure_detail {
            wefton_foundation::eprintln_clean!("{detail}");
        }
    }
    Ok(())
}

fn status_ms(time: std::time::SystemTime) -> Option<u64> {
    time.duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
}

/// What slows a running agent: its own cap (the line names that key and
/// its command) or the run slice (all agents together use the pool, with
/// the key for the pool).
#[derive(Debug, Clone, PartialEq)]
enum SlowedBy {
    OwnCap { command: String },
    Pool { pool: f64 },
}

/// Running agents the CPU limit slows: a fresh usage file with either slowed
/// flag. An own-cap throttle names its key; a slice throttle names the
/// pool. Never a command that does not lift the limit that bites.
fn cpu_slowed_agents(
    data_dir: &std::path::Path,
    state: &dyn StatePorts,
    project: &str,
    status: &runner_svc::RunnerStatus,
) -> Vec<(String, SlowedBy)> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0);
    let mut slowed = Vec::new();
    for session in &status.running {
        let file = crate::space_inventory::read_usage(data_dir, &session.agent_id)
            .filter(|file| crate::space_inventory::usage_fresh(file, now_ms));
        let Some(file) = file else {
            continue;
        };
        if file.cpu_slowed {
            slowed.push((
                session.agent_id.clone(),
                SlowedBy::OwnCap {
                    command: cpu_raise_command(state, project, &session.agent_id),
                },
            ));
        } else if file.cpu_slowed_pool {
            slowed.push((
                session.agent_id.clone(),
                SlowedBy::Pool {
                    pool: crate::space_inventory::pool_cores_for(
                        state,
                        project,
                        &session_role(state, project, &session.agent_id),
                    ),
                },
            ));
        }
    }
    slowed.sort_by(|left, right| left.0.cmp(&right.0));
    slowed
}

/// The role of one agent for the pool message.
fn session_role(state: &dyn StatePorts, project: &str, agent_id: &str) -> String {
    state
        .project_store(project)
        .ok()
        .and_then(|store| store.get("agents", agent_id).ok().flatten())
        .and_then(|record| match record.fields.get("role") {
            Some(wefton_foundation::core_error::JsonValue::String(role)) => Some(role.clone()),
            _ => None,
        })
        .unwrap_or_else(|| "worker".to_string())
}

fn slowed_command(slowed: &SlowedBy) -> String {
    use wefton_contracts::printed_commands::PrintedCommand;
    match slowed {
        SlowedBy::OwnCap { command } => command.clone(),
        SlowedBy::Pool { .. } => PrintedCommand::limits_set("cpu.total=<cores>").bare(),
    }
}

fn slowed_lines(slowed: &[(String, SlowedBy)]) -> Vec<String> {
    slowed
        .iter()
        .map(|(agent_id, slowed)| match slowed {
            SlowedBy::OwnCap { command } => format!(
                "{agent_id}: slowed by its CPU limit; raise with `{command}` / {agent_id}：受 CPU 限額拖慢；請以 `{command}` 調高"
            ),
            SlowedBy::Pool { pool } => format!(
                "{agent_id}: slowed: all agents together use the {pool:.1} cores that wefton may take; raise with `project limits set cpu.total=<cores>` / {agent_id}：拖慢：所有代理共用 wefton 可用的 {pool:.1} 核心；請以 `project limits set cpu.total=<核心數>` 調高"
            ),
        })
        .collect()
}

fn cpu_raise_command(state: &dyn StatePorts, project: &str, agent_id: &str) -> String {
    let role = session_role(state, project, agent_id);
    let key = match role.as_str() {
        "worker" | "engineer" | "researcher" => "worker",
        _ => "reviewer",
    };
    wefton_contracts::printed_commands::PrintedCommand::limits_set(&format!("cpu.{key}=<cores>"))
        .bare()
}

/// The recorded host-retention failure for runner status JSON: an object
/// with the reason, both human lines and the record time, or null when
/// nothing is recorded (always present, like `daemon`).
fn host_failure_json(
    failure: Option<&wefton_maintenance::ops_schedule::LastHostFailure>,
) -> serde_json::Value {
    failure.map_or(serde_json::Value::Null, |failure| {
        let (en, zh) = wefton_maintenance::ops_schedule::host_retention_human_text(
            &wefton_maintenance::ops_schedule::RetentionStart::StartupFailed {
                reason: failure.reason.clone(),
            },
        );
        serde_json::json!({
            "reason": failure.reason,
            "message": en,
            "messageZhTw": zh,
            "atMs": status_ms(failure.at),
        })
    })
}

fn runner_status_json(
    status: &runner_svc::RunnerStatus,
    slowed: &[(String, SlowedBy)],
    host_last_failure: Option<&wefton_maintenance::ops_schedule::LastHostFailure>,
) -> serde_json::Value {
    let holds = |class: &str| {
        status.runtime_holds.iter().filter(|h| h.class == class).map(|h| {
                serde_json::json!({"pool": h.pool, "quota_group": h.quota_group, "last_class": h.class, "note": h.note,
                    "next_eligible_ms": h.next_eligible.and_then(status_ms).map(|ms| serde_json::json!(ms))})
            }).collect::<Vec<_>>()
    };
    let quota_holds = holds("quota");
    let rate_holds = holds("rate");
    let daemon = status
        .daemon
        .as_ref()
        .map(|d| daemon_fields(d.pid, &d.status, d.alive, d.rounds_done, d.interval_ms));
    let last_end = status.last_end.as_ref().map(|end| {
        serde_json::json!({
            "end": end.end,
            "ended_ms": end.ended_ms,
            "idle_window_ms": end.idle_window_ms,
        })
    });
    let running: Vec<_> = status
        .running
        .iter()
        .map(|row| {
            serde_json::json!({
                "agent_id": row.agent_id,
                "pid": row.pid,
                "started_ms": status_ms(row.started_at),
                "last_activity_ms": status_ms(row.last_activity_at),
                "idle_ms": row.idle_ms,
                "stalled": row.stalled,
                "activity": work_text(row),
                "runtime": row.runtime,
                "container_name": row.container_name,
                "manual": row.manual,
                "sign_age_ms": row.sign_age_ms,
                "tool_age_ms": row.tool_age_ms,
                "tool_label": long_running_tool(row),
            })
        })
        .collect();
    let waiting: Vec<_> = status
        .waiting
        .iter()
        .map(|row| {
            serde_json::json!({
                "agent_id": row.agent_id,
                "runtime": row.runtime,
                "oldest_seq": row.oldest_seq,
                "reason": runner_svc::wake::waiting_reason_text(&row.reason),
                "error": row.error,
                "explanation": waiting_explanation(row),
            })
        })
        .collect();
    let waiting_on_human: Vec<_> = status
        .waiting_on_human
        .iter()
        .map(|row| {
            serde_json::json!({
                "taskId": row.task_id,
                "state": row.state,
                "blocked": row.blocked,
                "blockerLine": row.blocker_line,
                "reportRevision": row.report_revision,
                "updatedAt": row.updated_at,
            })
        })
        .collect();
    let waiting_on_human_error = status.waiting_on_human_error.as_ref().map_or(
        serde_json::Value::Null,
        |reason| serde_json::json!({"reason": reason}),
    );
    let tier_overdue: Vec<_> = status
        .tier_overdue
        .iter()
        .map(|row| {
            serde_json::json!({
                "taskId": row.task_id,
                "tier": row.tier,
                "elapsedMinutes": row.elapsed_minutes,
                "limitMinutes": row.limit_minutes,
            })
        })
        .collect();
    let mut value = serde_json::json!({
        "daemon": daemon,
        "lastEnd": last_end,
        "running": running,
        "tasks": {
            "open": status.tasks.open,
            "by_state": status.tasks.by_state,
            "oldest_open_task_idle_minutes": status.tasks.oldest_open_task_idle_minutes,
            "stalled": status.tasks.stalled,
        },
        "tierOverdue": tier_overdue,
        "stallKillByRuntime": status.stall_kill_by_runtime,
        "endedTurns": status.ended_turns,
        "quota_holds": quota_holds,
        "rate_holds": rate_holds,
        "waiting": waiting,
        "waitingOnHuman": waiting_on_human,
        "waitingOnHumanError": waiting_on_human_error,
        "cpuSlowed": slowed
            .iter()
            .map(|(agent_id, slowed)| {
                serde_json::json!({"agent_id": agent_id, "command": slowed_command(slowed)})
            })
            .collect::<Vec<_>>(),
        "hostMaintenanceLastFailure": host_failure_json(host_last_failure),
    });
    if let (Some(obj), Some(unit)) = (value.as_object_mut(), status.unit.as_ref()) {
        obj.insert(
            "unit".into(),
            serde_json::json!({
                "name": unit.unit,
                "activeState": unit.active_state,
                "subState": unit.sub_state,
                "result": unit.result,
                "mainPid": unit.main_pid,
                "nRestarts": unit.n_restarts,
                "exitTimestamp": unit.exit_timestamp,
                "killMode": unit.kill_mode,
            }),
        );
    }
    value
}

fn runner_status_text(
    status: &runner_svc::RunnerStatus,
    slowed: &[(String, SlowedBy)],
    project: &str,
    actor: &str,
    bind: &dyn Fn(String) -> String,
) -> Vec<String> {
    let mut lines = vec![format!(
        "Runner status / 執行器狀態: {} running, {} waiting / 執行中 {}，等待中 {}",
        status.running.len(),
        status.waiting.len(),
        status.running.len(),
        status.waiting.len(),
    )];
    let daemon_text = match (&status.daemon, &status.last_end) {
        (Some(d), _) => {
            daemon_fields(d.pid, &d.status, d.alive, d.rounds_done, d.interval_ms).to_string()
        }
        // An idle exit says when it ended and how long it stayed, and
        // how to start it again (live 12-28: it ended without a word).
        (None, Some(end)) if end.end == "orderly" && end.idle_window_ms.is_some() => {
            let clock = wefton_foundation::local_time::local_hhmm(end.ended_ms.div_ceil(1000));
            let minutes = end.idle_window_ms.unwrap_or(0).div_ceil(60_000);
            let start = bind(
                wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "start"])
                    .flag("project", project)
                    .flag("actor", actor)
                    .to_string(),
            );
            format!(
                "ended at {clock} after {minutes} minutes without work; starts again with `{start}` / 已於 {clock} 結束（閒置 {minutes} 分鐘無工作）；用 `{start}` 再次啟動"
            )
        }
        _ => "none / 無".to_string(),
    };
    lines.push(format!("Daemon / 常駐程序: {daemon_text}"));
    if let Some(unit) = status.unit.as_ref() {
        let kill_mode = unit.kill_mode.as_deref().unwrap_or("unknown");
        lines.push(format!(
            "Unit / 服務單元: {} ({}/{}, result={}, restarts={}, kill_mode={})",
            unit.unit, unit.active_state, unit.sub_state, unit.result, unit.n_restarts, kill_mode
        ));
    }
    let hold_rows = |class: &str| -> Vec<String> {
        status
            .runtime_holds
            .iter()
            .filter(|h| h.class == class)
            .map(|h| {
                let until_en = h.next_eligible.map_or_else(
                    || "held; reset time unknown".to_string(),
                    |at| {
                        let secs = at
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        format!(
                            "held until {} ({})",
                            wefton_usage_rules::present::quota_utc_timestamp(at),
                            wefton_foundation::local_time::local_text(secs)
                        )
                    },
                );
                let until_zh = h.next_eligible.map_or_else(
                    || "暫停；重設時間未知".to_string(),
                    |at| {
                        let secs = at
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        format!(
                            "暫停至 {} ({})",
                            wefton_usage_rules::present::quota_utc_timestamp(at),
                            wefton_foundation::local_time::local_text(secs)
                        )
                    },
                );
                let note = h.note.clone().map(bind).unwrap_or_default();
                let clear = bind(wefton_foundation::next_command::PrintedCommand::wefton(&["runtime-hold","clear"])
                    .flag("pool",&h.pool).flag("group",&h.quota_group).flag("actor",actor).to_string());
                let pool = Screen::label(Outside::read(&h.pool));
                let group = Screen::label(Outside::read(&h.quota_group));
                format!("{pool} ({group}) {until_en}; to release now: {clear} / {pool}（{group}）{until_zh}；立即清除：{clear} {note}")
            })
            .collect::<Vec<_>>()
    };
    let quota_rows = hold_rows("quota");
    let rate_rows = hold_rows("rate");
    lines.push(format!(
        "Quota holds / 配額保留: {}; rate holds / 速率保留: {}",
        if quota_rows.is_empty() {
            "none / 無".to_string()
        } else {
            quota_rows.join(" | ")
        },
        if rate_rows.is_empty() {
            "none / 無".to_string()
        } else {
            rate_rows.join(" | ")
        },
    ));
    // The signs a turn's host records are exact; the tree sample serves the rest.
    for row in &status.running {
        if row.shortening_context {
            let agent = &row.agent_id;
            lines.push(format!("{agent}: {SHORTENING_CONTEXT}"));
        } else if let Some(line) = working_line(row) {
            lines.push(line);
        } else if let Some(work) = work_text(row) {
            lines.push(format!("{}: {work}", row.agent_id));
        }
        // Since when THIS turn works: the turn's own start, never the
        // assignment and never the time queued or held.
        lines.push(format!(
            "{}: turn working since {} / {}：本回合自 {} 起工作",
            row.agent_id,
            wefton_usage_rules::present::quota_utc_timestamp(row.started_at),
            row.agent_id,
            wefton_usage_rules::present::quota_utc_timestamp(row.started_at)
        ));
    }
    let waiting_at = lines.len();
    let stalled: Vec<_> = status
        .running
        .iter()
        .filter(|row| row.stalled)
        .map(|row| {
            format!(
                "{} ({} min idle / {} 分鐘未活動)",
                row.agent_id,
                row.idle_ms / 60_000,
                row.idle_ms / 60_000
            )
        })
        .collect();
    if !stalled.is_empty() {
        lines.push(format!(
            "stalled sessions: {} / 停滯的工作階段：{}",
            stalled.join(", "),
            stalled.join("，")
        ));
    }
    lines.extend(slowed_lines(slowed));
    let idle_en = status
        .tasks
        .oldest_open_task_idle_minutes
        .map(|minutes| format!("{minutes} minutes"));
    let idle_zh = status
        .tasks
        .oldest_open_task_idle_minutes
        .map(|minutes| format!("{minutes} 分鐘"));
    let (idle, idle_zh) = match (idle_en, idle_zh) {
        (Some(en), Some(zh)) => (en, zh),
        _ => ("n/a / 無".to_string(), "n/a / 無".to_string()),
    };
    let marker = if status.tasks.stalled {
        " STALLED / 已停滯"
    } else {
        ""
    };
    let mut states: Vec<_> = [
        "PENDING",
        "READY",
        "ASSIGNED",
        "IN_PROGRESS",
        "REPORTED",
        "VERIFIED",
    ]
    .iter()
    .map(|state| {
        format!(
            "{state} {}",
            status.tasks.by_state.get(*state).unwrap_or(&0)
        )
    })
    .collect();
    states.sort();
    lines.push(format!(
        "tasks: {} open ({}), oldest open task idle for {idle}{marker} / 任務：{} 開啟（{}），最舊開啟任務已閒置 {idle_zh}{marker}",
        status.tasks.open,
        states.join(", "),
        status.tasks.open,
        states.join("，"),
        idle = idle,
        idle_zh = idle_zh,
        marker = marker
    ));
    for row in &status.tier_overdue {
        lines.push(format!(
            "overdue: {} ({}: turn worked {} min, over the {} min limit); nothing is ended by it / 超時：{}（{}：本回合已工作 {elapsed} 分鐘，超過 {limit} 分鐘上限）；不會因此中止任何工作",
            row.task_id,
            row.tier,
            row.elapsed_minutes,
            row.limit_minutes,
            row.task_id,
            row.tier,
            elapsed = row.elapsed_minutes,
            limit = row.limit_minutes
        ));
    }
    let mut runtimes: Vec<_> = status.stall_kill_by_runtime.iter().collect();
    runtimes.sort_by(|a, b| a.0.cmp(b.0));
    for (runtime, minutes) in runtimes {
        lines.push(format!(
            "stall kill {runtime}: {minutes} minutes / 停滯終止 {runtime}：{minutes} 分鐘"
        ));
    }
    let mut lines: Vec<_> = lines.into_iter().map(Screen::line).collect();
    lines.splice(
        waiting_at..waiting_at,
        status
            .waiting
            .iter()
            .map(|row| Screen::steps(&waiting_line(row), bind)),
    );
    for line in &status.ended_turns {
        lines.push(Screen::words(
            Outside::read(line),
            Some(Outside::read("runner")),
            usize::MAX,
        ));
    }
    lines.extend(waiting_on_human_text(
        &status.waiting_on_human,
        status.waiting_on_human_error.as_deref(),
    ));
    lines
}

const SHORTENING_CONTEXT: &str = "working, shortening the conversation / 工作中，正在縮短對話";

/// What a silent session is busy with, as the newest sample shows it.
fn work_text(row: &runner_svc::RunningSession) -> Option<String> {
    if row.shortening_context {
        return Some(SHORTENING_CONTEXT.into());
    }
    let minutes = row.idle_ms / 60_000;
    Some(if row.work? {
        format!(
            "working in a tool, {minutes} min without a message / 工具執行中，已 {minutes} 分鐘沒有訊息"
        )
    } else {
        format!("working, {minutes} min without a message / 運作中，已 {minutes} 分鐘沒有訊息")
    })
}

/// What happens next to a waiting agent, or what a person does about it.
fn next_step(reason: &runner_svc::WaitingReason) -> (&'static str, &'static str) {
    use runner_svc::WaitingReason as Why;
    match reason {
        Why::RuntimeNotReady => (
            "the runner can retry once `wefton doctor` passes for the runtime",
            "`wefton doctor` 通過後，執行器才能重試",
        ),
        Why::SignInRequired => (
            "sign in with the command shown; then the runner can start it",
            "用所示指令登入後，執行器才能開始",
        ),
        Why::RateLimited => (
            "the runner can retry when the rate limit ends",
            "速率限制結束後，執行器才能重試",
        ),
        Why::QuotaExhausted => (
            "the runner can retry when the quota returns",
            "額度恢復後，執行器才能重試",
        ),
        Why::CredentialEnvMissing => (
            "set the named variable for the runner and start it again",
            "為執行器設定所列變數後重新啟動",
        ),
        Why::AgentPaused => (
            "`wefton runner start` or resume the agent",
            "用 `wefton runner start` 或恢復該代理",
        ),
        Why::SpawnFailed => (
            "the runner can retry at the next round",
            "下一輪執行器才能重試",
        ),
        Why::BudgetExhausted => (
            "the runner can retry when the budget window moves; or raise the budget",
            "預算時段更新後，執行器才能重試；或提高預算",
        ),
        Why::LimitGlobal | Why::LimitRuntime => (
            "the runner can start it when a running turn ends",
            "有回合結束後，執行器才能開始",
        ),
        Why::NextRound => (
            "the runner can start it at the next round",
            "下一輪執行器才能開始",
        ),
        Why::AgentBusy => (
            "the runner can start it when the agent's turn ends",
            "該代理目前回合結束後，執行器才能開始",
        ),
        Why::AgentRetired => ("assign the work to another agent", "請改派其他代理"),
        Why::AgentMissing => ("ask a human to withdraw the message", "請使用者撤回訊息"),
        Why::MessageFailed => (
            "use `wefton message retry <message-id> --actor <actor>` only when the request below says to",
            "僅在下方請求指示時使用 `wefton message retry <message-id> --actor <actor>`",
        ),
        Why::Held => (
            "each request says what ends its wait",
            "每個要求各自註明解除方式",
        ),
        Why::LeaderIdentityOnly => (
            "read it yourself with `wefton wait`",
            "請用 `wefton wait` 自行讀取",
        ),
        Why::LowMemory => (
            "the runner can start it when memory is free again",
            "記憶體足夠時，執行器才能開始",
        ),
        Why::LowDisk => (
            "the runner can start it when disk space is free again",
            "磁碟空間足夠時，執行器才能開始",
        ),
    }
}

/// Why an agent waits and what comes next, in both languages.
fn waiting_explanation(row: &runner_svc::WaitingAgent) -> String {
    let why = runner_svc::wake::waiting_reason_human(&row.reason);
    let (en, zh) = next_step(&row.reason);
    match row
        .until
        .and_then(wefton_messages::msg_send::message_time::format_time)
    {
        Some(at) => format!(
            "{why}. Automatic retry from {at} requires the runner to be on / {at} 起可自動重試，須先啟動執行器"
        ),
        None => format!("{why}; {en} / {zh}"),
    }
}

/// How many reasons of one agent the text names; `--json` names them all.
const NAMED_REASONS: usize = 5;

fn named_reasons(error: &str) -> String {
    let parts: Vec<&str> = error.split(" | ").collect();
    let more = parts.len().saturating_sub(NAMED_REASONS);
    let mut screen = Screen::default();
    screen.outside(
        Outside::read(parts[..parts.len().min(NAMED_REASONS)].join(" | ")),
        None,
        usize::MAX,
    );
    if more > 0 {
        screen.ours(format!("and {more} more, named by `wefton runner status --json` / 另有 {more} 個，見 `wefton runner status --json`"));
    }
    screen.render()
}

fn long_running_tool(row: &runner_svc::RunningSession) -> Option<&str> {
    row.tool_label
        .as_deref()
        .filter(|_| row.tool_age_ms.is_some_and(|age| age >= 10 * 60_000))
}

/// What a running turn is doing now, from the signs its host records.
fn working_line(row: &runner_svc::RunningSession) -> Option<String> {
    let ago = row.sign_age_ms? / 60_000;
    let (tool, tool_zh) = row.tool_age_ms.map_or_else(Default::default, |ms| {
        let minutes = ms / 60_000;
        let label = long_running_tool(row).map_or(String::new(), |label| format!(" ({label})"));
        (
            format!(", tool running since {minutes} min{label}"),
            format!("，工具已執行 {minutes} 分鐘{label}"),
        )
    });
    let agent = &row.agent_id;
    Some(format!(
        "{agent}: working, last sign of life {ago} min ago{tool} / {agent}：工作中，{ago} 分鐘前仍有動靜{tool_zh}"
    ))
}

fn waiting_line(row: &runner_svc::WaitingAgent) -> String {
    let base = format!(
        "{}: {} ({})",
        row.agent_id,
        waiting_explanation(row),
        runner_svc::wake::waiting_reason_text(&row.reason)
    );
    let base = Screen::line(base);
    match row
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(detail) => format!("{base}:\n{}", named_reasons(detail)),
        None => base,
    }
}

fn waiting_on_human_text(
    waiting: &[runner_svc::WaitingOnHuman],
    error: Option<&str>,
) -> Vec<String> {
    if let Some(reason) = error {
        debug_assert_eq!(reason, WAITING_ON_HUMAN_UNAVAILABLE);
        return vec![format!(
            "Waiting for the leader / 等待負責人: unavailable ({reason}) / 無法使用 ({reason})"
        )];
    }
    let count = waiting.len();
    if count == 0 {
        return vec![
            "Waiting for the leader / 等待負責人: none waiting / 無等待中的任務".to_string(),
        ];
    }
    let mut lines = vec![format!(
        "Waiting for the leader / 等待負責人: {count} waiting / {count} 等待中 (BLOCKER lines capped at {BLOCKER_LINE_CAP_CHARS} chars / BLOCKER 行上限 {BLOCKER_LINE_CAP_CHARS} 字)"
    )];
    // A separate short line only when a password or secret is really needed.
    for row in waiting
        .iter()
        .filter(|row| blocker_needs_person(&row.blocker_line))
    {
        lines.push(format!(
            "needs a person: {} waits for a password or secret / 需要本人：{} 等待密碼或密鑰",
            Screen::label(Outside::read(&row.task_id)),
            Screen::label(Outside::read(&row.task_id))
        ));
    }
    for row in waiting {
        if row.blocker_line.is_empty() {
            lines.push(format!(
                "{}: (no BLOCKER line / 無 BLOCKER 行)",
                Screen::label(Outside::read(&row.task_id))
            ));
        } else {
            lines.push(format!(
                "{}:\n{}",
                Screen::label(Outside::read(&row.task_id)),
                Screen::words(Outside::read(&row.blocker_line), None, usize::MAX)
            ));
        }
    }
    lines
}

/// The existing command that starts a failed task's turn again on its seat.
fn restart_task_cmd(
    task_id: &str,
    seat: &str,
    project: &str,
    caller: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> String {
    let mut words = vec![
        "agent".to_string(),
        "ask".to_string(),
        "--agent".to_string(),
        seat.to_string(),
        "--task".to_string(),
        task_id.to_string(),
        "--project".to_string(),
        project.to_string(),
        "--actor".to_string(),
        caller.to_string(),
    ];
    words.extend(wefton_foundation::next_command::data_dir_args(
        data_dir,
        data_source,
    ));
    wefton_foundation::next_command::command(&words)
}

/// Open tasks whose latest `native-rpc` turn failed as `"unknown"` (covers
/// older quota stops that left no `lastBlocker` or `partialReport` on the task).
type UnknownTurns = (
    std::collections::BTreeMap<String, String>,
    Vec<String>,
    usize,
);

fn unknown_failed_turn_tasks(
    state: &dyn StatePorts,
    project: &str,
    running_agents: &std::collections::BTreeSet<&str>,
) -> Result<UnknownTurns, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let store = state.project_store(project)?;
    let tasks = board_rows(store, "tasks", &|row| {
        row.fields
            .get("projectId")
            .and_then(|v| match v {
                JsonValue::String(s) => Some(s.as_str()),
                _ => None,
            })
            .is_none_or(|owner| owner == project)
            && matches!(
                row.fields.get("state"),
                Some(JsonValue::String(s)) if s == "ASSIGNED" || s == "IN_PROGRESS"
            )
    })?;
    let assignees: std::collections::BTreeMap<String, String> = tasks
        .iter()
        .filter_map(|row| match row.fields.get("assignee") {
            Some(JsonValue::String(s)) if !s.is_empty() => Some((row.id.clone(), s.clone())),
            _ => None,
        })
        .collect();
    if tasks.is_empty() {
        return Ok((assignees, Vec::new(), 0));
    }
    let records = board_rows(store, "host-run-records", &|row| {
        row.fields.get("kind") == Some(&JsonValue::String("native-rpc".into()))
            && row
                .fields
                .get("projectId")
                .and_then(|v| match v {
                    JsonValue::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .is_none_or(|owner| owner == project)
    })?;
    let (failed, hidden) = unknown_failed_turns_from_rows(&tasks, &records, running_agents);
    Ok((assignees, failed, hidden))
}

fn unknown_failed_turns_from_rows(
    tasks: &[wefton_state_ports::store::StoredRecord],
    records: &[wefton_state_ports::store::StoredRecord],
    running_agents: &std::collections::BTreeSet<&str>,
) -> (Vec<String>, usize) {
    use wefton_foundation::core_error::JsonValue;
    const SHOWN: usize = 32;
    fn json_str(v: Option<&JsonValue>) -> Option<&str> {
        match v {
            Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
            _ => None,
        }
    }
    let open: std::collections::BTreeMap<&str, Option<&str>> = tasks
        .iter()
        .filter(|row| {
            matches!(
                json_str(row.fields.get("state")),
                Some("ASSIGNED" | "IN_PROGRESS")
            )
        })
        .map(|row| (row.id.as_str(), json_str(row.fields.get("assignee"))))
        .collect();
    if open.is_empty() {
        return (Vec::new(), 0);
    }
    struct LatestTurn<'a> {
        at_ms: Option<i128>,
        at_raw: &'a str,
        result: &'a str,
        failure_class: Option<&'a str>,
        reason: Option<&'a str>,
    }
    let mut latest: std::collections::BTreeMap<&str, LatestTurn<'_>> =
        std::collections::BTreeMap::new();
    for row in records {
        if json_str(row.fields.get("kind")) != Some("native-rpc") {
            continue;
        }
        let Some(result) = json_str(row.fields.get("result")) else {
            continue;
        };
        let at_raw = json_str(row.fields.get("at")).unwrap_or("");
        let at_ms = wefton_foundation::runtime_time::parse_iso_time(at_raw).and_then(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_nanos() as i128)
        });
        let failure_class = json_str(row.fields.get("failure_class"));
        let reason = json_str(row.fields.get("reason"));
        let mut task_ids: Vec<&str> = Vec::new();
        if let Some(JsonValue::Array(items)) = row.fields.get("taskIds") {
            for item in items {
                if let Some(id) = json_str(Some(item))
                    && !task_ids.contains(&id)
                {
                    task_ids.push(id);
                }
            }
        }
        if let Some(id) = json_str(row.fields.get("taskId"))
            && !task_ids.contains(&id)
        {
            task_ids.push(id);
        }
        for task_id in task_ids {
            if !open.contains_key(task_id) {
                continue;
            }
            let newer = match latest.get(task_id) {
                None => true,
                Some(prev) => match (at_ms, prev.at_ms) {
                    (Some(a), Some(b)) => a > b || (a == b && at_raw > prev.at_raw),
                    _ => at_raw > prev.at_raw,
                },
            };
            if newer {
                latest.insert(
                    task_id,
                    LatestTurn {
                        at_ms,
                        at_raw,
                        result,
                        failure_class,
                        reason,
                    },
                );
            }
        }
    }
    let mut out: Vec<String> = latest
        .into_iter()
        .filter_map(|(task_id, turn)| {
            if !matches!(turn.result, "failed" | "error") {
                return None;
            }
            if turn.failure_class != Some("unknown") && turn.reason != Some("unknown") {
                return None;
            }
            if open
                .get(task_id)
                .copied()
                .flatten()
                .is_some_and(|seat| running_agents.contains(seat))
            {
                return None;
            }
            Some(task_id.to_string())
        })
        .collect();
    let hidden = out.len().saturating_sub(SHOWN);
    out.truncate(SHOWN);
    (out, hidden)
}

/// Whether a BLOCKER line may be an older unknown/quota stop that needs a
/// printed manual restart command (nothing automatic runs for old rows).
fn blocker_may_be_old_quota_unknown(blocker: &str) -> bool {
    let lower = blocker.to_lowercase();
    lower.contains("subscription quota exhausted")
        || lower.contains("api error 429")
        || lower.contains("individual quota reached")
        || lower.contains("\"reason\": \"unknown\"")
        || lower.contains("reason: unknown")
}

/// Whether a BLOCKER line asks for what only a person has: typing a password
/// or second factor, or pasting a secret.
fn blocker_needs_person(blocker: &str) -> bool {
    let lower = blocker.to_lowercase();
    [
        "password",
        "secret",
        "2fa",
        "two-factor",
        "passcode",
        "passphrase",
        "api key",
        "apikey",
        "密碼",
        "密鑰",
        "金鑰",
        "權杖",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// The result of `runner stop`. It fails when anything is left running, and
/// says which processes and what ends them.
#[cfg(target_os = "linux")]
pub(crate) fn write_stop(
    receipt: &runner_svc::DaemonStopReceipt,
    project: &str,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    use wefton_cli::cli_output::ExitCode;
    let daemon_left = matches!(
        receipt.reason.as_deref(),
        Some("pid_identity_unconfirmed" | "process_still_alive")
    );
    let left = &receipt.children_not_stopped;
    let again = wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "stop"])
        .flag("project", project)
        .to_string();
    let end = |pids: &str| {
        if cfg!(windows) {
            format!("taskkill /F /T /PID {pids}")
        } else {
            format!("kill -9 {pids}")
        }
    };
    let text = if json {
        let mut value = serde_json::json!({
            "stopped": receipt.stopped,
            "method": receipt.method,
            "reason": receipt.reason,
            "pid": receipt.pid,
            "children_not_stopped": left,
        });
        if daemon_left || !left.is_empty() {
            value["next"] = again.clone().into();
        }
        value.to_string()
    } else {
        let mut lines = vec![if daemon_left {
            let pid = receipt.pid.map_or_else(String::new, |pid| pid.to_string());
            format!(
                "The runner (process {pid}) could not be stopped. Run `{again}` again; if it stays, `{}` / 無法停止執行器（程序 {pid}）。請再執行一次 `{again}`；若仍存在，請執行 `{}`",
                end(&pid),
                end(&pid)
            )
        } else if receipt.stopped {
            "Runner stopped / 執行器已停止".to_owned()
        } else {
            "No runner was running / 沒有執行中的執行器".to_owned()
        }];
        if !left.is_empty() {
            let pids = left.join(" ");
            lines.push(format!(
                "Turns still running, processes {pids}. Run `{again}` again; if they stay, `{}` / 回合仍在執行，程序 {pids}。請再執行一次 `{again}`；若仍存在，請執行 `{}`",
                end(&pids),
                end(&pids)
            ));
        }
        lines.join("\n")
    };
    writeln!(out, "{text}").map_err(|error| wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })?;
    Ok(if daemon_left || !left.is_empty() {
        ExitCode::RuntimeFailure
    } else {
        ExitCode::Success
    })
}

/// A daemon recorded as running whose process is gone did not stop, it died.
fn daemon_fields(
    pid: impl serde::Serialize,
    status: &str,
    alive: impl serde::Serialize + Into<bool> + Copy,
    rounds_done: u64,
    interval_ms: u64,
) -> serde_json::Value {
    let status = if status == "running" && !alive.into() {
        "died"
    } else {
        status
    };
    serde_json::json!({"pid": pid, "status": status, "alive": alive, "rounds_done": rounds_done, "interval_ms": interval_ms})
}

#[cfg(test)]
mod stale_notice_status_tests {
    use super::*;
    use wefton_state_ports::store::StoredRecord;

    const PROJECT: &str = "project_stale_status";
    const SEAT: &str = "agent_working_seat";

    fn stamp(secs: u64) -> String {
        wefton_messages::msg_send::message_time::format_time(
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs),
        )
        .expect("stamp formats")
    }

    fn status_with_running(agent: &str, started_secs: u64) -> runner_svc::RunnerStatus {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(started_secs);
        runner_svc::RunnerStatus {
            running: vec![runner_svc::RunningSession {
                agent_id: agent.into(),
                pid: 2,
                started_at: at,
                last_activity_at: at,
                idle_ms: 0,
                stalled: false,
                runtime: None,
                container_name: None,
                manual: false,
                sign_age_ms: None,
                tool_age_ms: None,
                tool_label: None,
                shortening_context: false,
                work: Some(false),
            }],
            waiting: vec![],
            tasks: runner_svc::RunnerTaskSummary {
                open: 0,
                by_state: Default::default(),
                oldest_open_task_activity_at: None,
                oldest_open_task_idle_minutes: None,
                stalled: false,
            },
            waiting_on_human: vec![],
            waiting_on_human_error: None,
            ended_turns: vec![],
            stall_kill_by_runtime: Default::default(),
            rate_limit_holds: vec![],
            runtime_holds: vec![],
            quota_holds: vec![],
            quota: runner_svc::RunnerQuota {
                rows: vec![],
                exhausted: vec![],
                other: Default::default(),
            },
            daemon: None,
            last_end: None,
            unit: None,
            tier_overdue: vec![],
        }
    }

    fn render(
        status: runner_svc::RunnerStatus,
        state: &std::sync::Arc<dyn StatePorts>,
        json: bool,
    ) -> String {
        let mut out = Vec::new();
        write_status(
            (status, None),
            state,
            PROJECT,
            None,
            json,
            #[cfg(target_os = "linux")]
            wefton_maintenance::ops_schedule::HostFailureStatus::Clear,
            "human:op",
            std::path::Path::new("test-status-no-such-dir"),
            "test",
            &mut out,
        )
        .expect("status writes");
        String::from_utf8(out).expect("status is UTF-8")
    }

    #[test]
    fn solo_status_retry_needs_a_runner_in_text_and_json() {
        use std::time::{Duration, UNIX_EPOCH};
        let mut status = status_with_running("worker", 1_700_000_000);
        status.running.clear();
        status.waiting.push(runner_svc::WaitingAgent {
            until: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            agent_id: "worker".into(),
            runtime: None,
            oldest_seq: 0,
            reason: runner_svc::WaitingReason::QuotaExhausted,
            error: None,
            refused_ms: 0,
        });
        let text = runner_status_text(&status, &[], PROJECT, "human:test", &|cmd| cmd).join("\n");
        let json = runner_status_json(&status, &[], None);
        let explanation = json["waiting"][0]["explanation"].as_str().unwrap();
        assert!(text.contains(explanation), "{text}");
        assert!(
            explanation.contains("2023-11-14T22:13:20")
                && explanation.contains("requires the runner to be on"),
            "{explanation}"
        );
    }

    #[test]
    fn solo_status_retry_without_a_time_names_who_retries() {
        // A waiting row without a retry time stays on screen after the
        // runner stopped (only wake rounds rewrite waiting rows), so no
        // arm may promise that the wait ends by itself: the arms that
        // wait on the runner name it, in both languages.
        let runner_reasons = [
            runner_svc::WaitingReason::RuntimeNotReady,
            runner_svc::WaitingReason::SignInRequired,
            runner_svc::WaitingReason::RateLimited,
            runner_svc::WaitingReason::QuotaExhausted,
            runner_svc::WaitingReason::SpawnFailed,
            runner_svc::WaitingReason::BudgetExhausted,
            runner_svc::WaitingReason::LimitGlobal,
            runner_svc::WaitingReason::LimitRuntime,
            runner_svc::WaitingReason::NextRound,
            runner_svc::WaitingReason::AgentBusy,
            runner_svc::WaitingReason::LowMemory,
            runner_svc::WaitingReason::LowDisk,
        ];
        let person_reasons = [
            runner_svc::WaitingReason::CredentialEnvMissing,
            runner_svc::WaitingReason::AgentPaused,
            runner_svc::WaitingReason::AgentRetired,
            runner_svc::WaitingReason::AgentMissing,
            runner_svc::WaitingReason::MessageFailed,
            runner_svc::WaitingReason::Held,
            runner_svc::WaitingReason::LeaderIdentityOnly,
        ];
        let mut status = status_with_running("worker", 1_700_000_000);
        status.running.clear();
        for reason in runner_reasons.iter().chain(person_reasons.iter()) {
            status.waiting.push(runner_svc::WaitingAgent {
                until: None,
                agent_id: "worker".into(),
                runtime: None,
                oldest_seq: 0,
                reason: reason.clone(),
                error: None,
                refused_ms: 0,
            });
        }
        let text = runner_status_text(&status, &[], PROJECT, "human:test", &|cmd| cmd).join("\n");
        let json = runner_status_json(&status, &[], None);
        let waiting = json["waiting"].as_array().unwrap();
        assert_eq!(waiting.len(), runner_reasons.len() + person_reasons.len());
        for (row, explanation) in status.waiting.iter().zip(waiting.iter()) {
            let explanation = explanation["explanation"].as_str().unwrap();
            assert!(text.contains(explanation), "{text}");
            assert!(
                !explanation.contains("by itself") && !explanation.contains("自動"),
                "{explanation}"
            );
            if runner_reasons.contains(&row.reason) {
                assert!(
                    explanation.contains("the runner can") && explanation.contains("執行器才能"),
                    "{explanation}"
                );
            }
        }
    }

    #[test]
    fn status_hides_the_old_notice_while_the_seat_works_again() {
        let state = wefton_testkit::state::FakeStatePorts::new();
        let notice = serde_json::json!({
            "text": format!("{SEAT}: the turn was ended by the limit on silence. STATUS-STALE-7m"),
            "inReplyTo": "msg_old",
            "reason": "turn_limit",
            "attempts": 1,
            "agentId": SEAT,
        })
        .to_string();
        let mut fields = std::collections::BTreeMap::new();
        for (key, value) in [
            ("project_id", PROJECT),
            ("agent_id", SEAT),
            ("message_id", "msg_old"),
            ("reply", notice.as_str()),
        ] {
            fields.insert(
                key.to_string(),
                wefton_foundation::core_error::JsonValue::String(value.into()),
            );
        }
        fields.insert(
            "settled_at".to_string(),
            wefton_foundation::core_error::JsonValue::String(stamp(1_700_000_000)),
        );
        state.store.seed(
            "settled-replies",
            StoredRecord {
                id: "reply:old-notice".into(),
                version: 1,
                fields,
            },
        );
        let state: std::sync::Arc<dyn StatePorts> = std::sync::Arc::new(state);
        let human = render(status_with_running(SEAT, 1_700_000_100), &state, false);
        assert!(human.contains("working"), "seat shown running: {human}");
        assert!(
            !human.contains("STATUS-STALE-7m"),
            "old notice dropped from text: {human}"
        );
        let json = render(status_with_running(SEAT, 1_700_000_100), &state, true);
        let value: serde_json::Value = serde_json::from_str(&json).expect("one JSON object");
        assert_eq!(
            value["terminalReplies"].as_array().map(Vec::len),
            Some(0),
            "old notice dropped from JSON: {value}"
        );
    }
}

#[cfg(test)]
mod waiting_on_human_tests {
    use super::*;

    fn row(task_id: &str, blocker_line: &str) -> runner_svc::WaitingOnHuman {
        runner_svc::WaitingOnHuman {
            task_id: task_id.to_string(),
            state: "ASSIGNED".to_string(),
            blocked: true,
            blocker_line: blocker_line.to_string(),
            report_revision: 3,
            updated_at: None,
        }
    }

    #[test]
    fn a_running_turn_says_when_it_last_moved_and_for_how_long_its_tool_runs() {
        let mut row = runner_svc::RunningSession {
            agent_id: "w".into(),
            pid: 2,
            started_at: std::time::UNIX_EPOCH,
            last_activity_at: std::time::UNIX_EPOCH,
            idle_ms: 0,
            stalled: false,
            runtime: None,
            container_name: None,
            manual: false,
            shortening_context: false,
            sign_age_ms: Some(125_000),
            tool_age_ms: Some(180_000),
            tool_label: Some("cargo test --workspace".into()),
            work: None,
        };
        let line = working_line(&row).expect("line");
        assert!(
            line.contains("last sign of life 2 min ago, tool running since 3 min"),
            "{line}"
        );
        assert!(!line.contains("cargo test"));
        row.tool_age_ms = Some(600_001);
        assert!(
            working_line(&row)
                .unwrap()
                .contains("cargo test --workspace")
        );
        row.tool_age_ms = None;
        assert!(!working_line(&row).expect("line").contains("tool running"));
        row.sign_age_ms = None;
        assert_eq!(working_line(&row), None);
    }

    #[test]
    fn unavailable_section_fails_closed_with_stable_reason() {
        let lines = waiting_on_human_text(
            &[row("task_x", "BLOCKER: stuck")],
            Some(WAITING_ON_HUMAN_UNAVAILABLE),
        );
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("unavailable"));
        assert!(lines[0].contains("無法使用"));
        assert!(lines[0].contains(WAITING_ON_HUMAN_UNAVAILABLE));
        assert!(
            !lines[0].contains("task_x"),
            "unreadable store never prints task rows"
        );
    }

    #[test]
    fn slowed_lines_name_the_agent_and_the_raise_command() {
        assert!(slowed_lines(&[]).is_empty());
        let lines = slowed_lines(&[(
            "agent_1".to_string(),
            SlowedBy::OwnCap {
                command: "project limits set cpu.worker=<cores>".to_string(),
            },
        )]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("agent_1"), "{}", lines[0]);
        assert!(lines[0].contains("slowed by its CPU limit"), "{}", lines[0]);
        assert!(
            lines[0].contains("`project limits set cpu.worker=<cores>`"),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("受 CPU 限額拖慢"), "{}", lines[0]);
    }

    #[test]
    fn pool_slowed_lines_name_the_pool_and_the_total_key() {
        let lines = slowed_lines(&[("agent_2".to_string(), SlowedBy::Pool { pool: 6.0 })]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("agent_2"), "{}", lines[0]);
        assert!(
            lines[0].contains("all agents together use the 6.0 cores that wefton may take"),
            "{}",
            lines[0]
        );
        assert!(
            lines[0].contains("`project limits set cpu.total=<cores>`"),
            "{}",
            lines[0]
        );
        assert!(
            lines[0].contains("共用 wefton 可用的 6.0 核心"),
            "{}",
            lines[0]
        );
        assert_eq!(
            slowed_command(&SlowedBy::Pool { pool: 6.0 }),
            "project limits set 'cpu.total=<cores>'"
        );
    }

    #[test]
    fn empty_section_prints_explicit_none_waiting_line() {
        let lines = waiting_on_human_text(&[], None);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("none waiting"));
        assert!(lines[0].contains("無等待中的任務"));
    }

    #[test]
    fn entries_print_task_id_and_blocker_line() {
        let lines = waiting_on_human_text(&[row("task_x", "BLOCKER: need owner decision")], None);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("1 waiting") && lines[0].contains("1 等待中"));
        assert_eq!(lines[1], "task_x:\n| BLOCKER: need owner decision");
    }

    #[test]
    fn missing_blocker_line_uses_bilingual_marker() {
        let lines = waiting_on_human_text(&[row("task_x", "")], None);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("no BLOCKER line") && lines[1].contains("無 BLOCKER 行"));
    }

    #[test]
    fn every_reason_says_its_own_next_step_in_both_languages() {
        use runner_svc::WaitingReason as Why;
        for reason in [
            Why::RuntimeNotReady,
            Why::SignInRequired,
            Why::RateLimited,
            Why::QuotaExhausted,
            Why::CredentialEnvMissing,
            Why::AgentPaused,
            Why::SpawnFailed,
            Why::BudgetExhausted,
            Why::LimitGlobal,
            Why::LimitRuntime,
            Why::NextRound,
            Why::AgentBusy,
            Why::AgentRetired,
            Why::AgentMissing,
            Why::MessageFailed,
            Why::Held,
            Why::LeaderIdentityOnly,
            Why::LowMemory,
            Why::LowDisk,
        ] {
            let (en, zh) = next_step(&reason);
            assert!(en.is_ascii() && !en.is_empty(), "{reason:?}: {en}");
            assert!(!zh.is_ascii(), "{reason:?}: {zh}");
        }
        assert!(next_step(&Why::MessageFailed).0.contains("message retry"));
        assert!(!next_step(&Why::AgentRetired).0.contains("by itself"));
    }

    #[test]
    fn the_text_names_five_reasons_and_points_at_the_rest() {
        let all = (1..=7)
            .map(|n| format!("msg_{n}"))
            .collect::<Vec<_>>()
            .join(" | ");
        let text = named_reasons(&all);
        assert!(text.contains("msg_5") && !text.contains("msg_6"), "{text}");
        assert!(text.contains("and 2 more, named by `wefton runner status --json`"));
        assert_eq!(named_reasons("msg_1 | msg_2"), "| msg_1 | msg_2");
    }

    #[test]
    fn waiting_line_includes_error_detail_when_present() {
        let row = |error: Option<&str>| runner_svc::WaitingAgent {
            until: None,
            agent_id: "worker_1".into(),
            runtime: None,
            oldest_seq: 0,
            reason: runner_svc::WaitingReason::MessageFailed,
            error: error.map(str::to_owned),
            refused_ms: 0,
        };
        assert_eq!(
            waiting_line(&row(Some(
                "wefton message retry msg_1 --actor human:<name>"
            ))),
            "worker_1: message failed / 訊息失敗; use `wefton message retry <message-id> --actor <actor>` only when the request below says to / 僅在下方請求指示時使用 `wefton message retry <message-id> --actor <actor>` (message_failed):\n| wefton message retry msg_1 --actor human:<name>"
        );
        assert_eq!(
            waiting_line(&row(None)),
            "worker_1: message failed / 訊息失敗; use `wefton message retry <message-id> --actor <actor>` only when the request below says to / 僅在下方請求指示時使用 `wefton message retry <message-id> --actor <actor>` (message_failed)"
        );
    }

    #[test]
    fn quota_hold_line_names_wall_clock_and_release_command() {
        use std::time::{Duration, UNIX_EPOCH};
        let status = runner_svc::RunnerStatus {
            running: vec![],
            waiting: vec![],
            tasks: runner_svc::RunnerTaskSummary {
                open: 0,
                by_state: Default::default(),
                oldest_open_task_activity_at: None,
                oldest_open_task_idle_minutes: None,
                stalled: false,
            },
            waiting_on_human: vec![],
            waiting_on_human_error: None,
            ended_turns: vec![],
            stall_kill_by_runtime: Default::default(),
            rate_limit_holds: vec![],
            runtime_holds: vec![runner_svc::RunnerHold {
                pool: "codex".into(),
                quota_group: "default".into(),
                class: "quota".into(),
                next_eligible: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
                note: None,
                agent: None,
            }],
            quota_holds: vec![],
            quota: runner_svc::RunnerQuota {
                rows: vec![],
                exhausted: vec![],
                other: Default::default(),
            },
            daemon: None,
            last_end: None,
            unit: None,
            tier_overdue: vec![],
        };
        let lines = runner_status_text(&status, &[], "project_test", "human:test", &|cmd| cmd);
        let line = lines
            .iter()
            .find(|line| line.starts_with("Quota holds"))
            .expect("quota holds line");
        assert!(
            line.contains("held until 2023-11-14T22:13:20"),
            "wall-clock deadline like usage status: {line}"
        );
        assert!(
            line.contains("2023-11-14 22:13"),
            "local time shown beside UTC: {line}"
        );
        assert!(
            line.contains("wefton runtime-hold clear --pool codex --group default"),
            "exact release command: {line}"
        );
        assert!(
            !line.contains("quota_group") && !line.contains("last_class"),
            "no inner key names: {line}"
        );
        assert!(
            line.contains("rate holds / 速率保留: none / 無"),
            "empty class says none: {line}"
        );
    }

    #[test]
    fn old_quota_unknown_blocker_is_detected() {
        assert!(blocker_may_be_old_quota_unknown(
            "BLOCKER: turn failed with API error 429: Subscription quota exhausted."
        ));
        assert!(blocker_may_be_old_quota_unknown(
            "BLOCKER: {\"reason\": \"unknown\"}"
        ));
        assert!(!blocker_may_be_old_quota_unknown(
            "BLOCKER: need API design choice"
        ));
    }

    #[test]
    fn unknown_failed_turns_found_without_blocker_text() {
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::StoredRecord;

        let task = |id: &str, state: &str, assignee: Option<&str>| {
            let mut fields = std::collections::BTreeMap::from([(
                "state".to_string(),
                JsonValue::String(state.to_string()),
            )]);
            if let Some(seat) = assignee {
                fields.insert("assignee".to_string(), JsonValue::String(seat.to_string()));
            }
            StoredRecord {
                id: id.to_string(),
                version: 1,
                fields,
            }
        };
        let turn = |id: &str,
                    task_id: &str,
                    agent: &str,
                    at: &str,
                    result: &str,
                    failure_class: Option<&str>,
                    reason: &str| {
            let mut fields = std::collections::BTreeMap::from([
                ("kind".to_string(), JsonValue::String("native-rpc".into())),
                ("taskId".to_string(), JsonValue::String(task_id.into())),
                (
                    "taskIds".to_string(),
                    JsonValue::Array(vec![JsonValue::String(task_id.into())]),
                ),
                ("agentId".to_string(), JsonValue::String(agent.into())),
                ("at".to_string(), JsonValue::String(at.into())),
                ("result".to_string(), JsonValue::String(result.into())),
                ("reason".to_string(), JsonValue::String(reason.into())),
            ]);
            if let Some(class) = failure_class {
                fields.insert("failure_class".to_string(), JsonValue::String(class.into()));
            }
            StoredRecord {
                id: id.to_string(),
                version: 1,
                fields,
            }
        };

        let tasks = vec![
            task("t_unknown", "ASSIGNED", Some("w6")),
            task("t_reason_unknown", "IN_PROGRESS", Some("w7")),
            task("t_recovered", "ASSIGNED", Some("w8")),
            task("t_auth", "ASSIGNED", Some("w9")),
            task("t_reported", "REPORTED", Some("w10")),
            task("t_running", "ASSIGNED", Some("w_busy")),
        ];
        let records = vec![
            // Failed as unknown (failure_class="unknown", no lastBlocker).
            turn(
                "r1",
                "t_unknown",
                "w6",
                "2026-12-27T23:05:24Z",
                "failed",
                Some("unknown"),
                "rate_limited",
            ),
            // Failed with reason="unknown".
            turn(
                "r2",
                "t_reason_unknown",
                "w7",
                "2026-12-27T23:06:00Z",
                "error",
                None,
                "unknown",
            ),
            // Failed earlier as unknown, later completed -> not listed.
            turn(
                "r3a",
                "t_recovered",
                "w8",
                "2026-12-27T23:06:00Z",
                "failed",
                Some("unknown"),
                "unknown",
            ),
            turn(
                "r3b",
                "t_recovered",
                "w8",
                "2026-12-28T00:05:00Z",
                "completed",
                None,
                "none",
            ),
            // Failed with known non-unknown class -> not listed.
            turn(
                "r4",
                "t_auth",
                "w9",
                "2026-12-27T23:07:00Z",
                "failed",
                Some("auth_failed"),
                "auth_failed",
            ),
            // Task already REPORTED -> not listed.
            turn(
                "r5",
                "t_reported",
                "w10",
                "2026-12-27T23:07:00Z",
                "failed",
                Some("unknown"),
                "unknown",
            ),
            // Seat currently running -> not listed.
            turn(
                "r6",
                "t_running",
                "w_busy",
                "2026-12-27T23:07:00Z",
                "failed",
                Some("unknown"),
                "unknown",
            ),
        ];
        let running = std::collections::BTreeSet::from(["w_busy"]);
        let (found, hidden) = unknown_failed_turns_from_rows(&tasks, &records, &running);
        assert_eq!(hidden, 0);
        assert_eq!(found, vec!["t_reason_unknown", "t_unknown"]);
        let cmd = restart_task_cmd(
            "t_unknown",
            "w6",
            "proj_1",
            "human:alice",
            std::path::Path::new("/tmp/d"),
            "default",
        );
        assert!(cmd.contains("agent ask"), "{cmd}");
        assert!(cmd.contains("--agent w6"), "{cmd}");
        assert!(cmd.contains("--task t_unknown"), "{cmd}");
        assert!(!cmd.contains("hand-over"), "{cmd}");
    }
}

#[cfg(test)]
mod unstarted_reason_tests {
    use super::*;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    fn fields(notice: Option<&str>) -> std::collections::BTreeMap<String, JsonValue> {
        let mut wish = std::collections::BTreeMap::from([
            ("failed".to_string(), JsonValue::Bool(true)),
            (
                "reason".to_string(),
                JsonValue::String("the data disk is full".to_string()),
            ),
            (
                "nextAt".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(7)),
            ),
        ]);
        if let Some(notice) = notice {
            wish.insert(
                "noticeError".to_string(),
                JsonValue::String(notice.to_string()),
            );
        }
        std::collections::BTreeMap::from([(
            wefton_contracts::review_wait::SEAT_WAIT.to_string(),
            JsonValue::Object(wish),
        )])
    }

    #[test]
    fn a_kept_notice_error_is_shown_with_the_reason() {
        let line = unstarted_reason(&fields(Some("agent not found in project"))).expect("a reason");
        assert!(line.contains("the data disk is full"), "{line}");
        assert!(
            line.contains("notice not sent: agent not found in project"),
            "{line}"
        );
        assert_eq!(
            unstarted_reason(&fields(None)).as_deref(),
            Some("the data disk is full")
        );
    }
}

#[cfg(test)]
mod host_failure_tests {
    use super::*;

    #[test]
    fn absent_failure_renders_null() {
        assert_eq!(host_failure_json(None), serde_json::Value::Null);
    }

    #[test]
    fn recorded_failure_renders_reason_lines_and_time() {
        let value = host_failure_json(Some(&wefton_maintenance::ops_schedule::LastHostFailure {
            reason: "host_retention_projects_capped".to_string(),
            at: std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_001),
        }));
        assert_eq!(
            value.get("reason").and_then(|value| value.as_str()),
            Some("host_retention_projects_capped")
        );
        let en = value
            .get("message")
            .and_then(|value| value.as_str())
            .expect("message");
        let zh = value
            .get("messageZhTw")
            .and_then(|value| value.as_str())
            .expect("messageZhTw");
        assert!(
            en.contains("project scan capped"),
            "message names the failure: {en}"
        );
        assert!(
            zh.contains("專案掃描"),
            "messageZhTw carries CJK text: {zh}"
        );
        assert_eq!(
            value.get("atMs").and_then(|value| value.as_u64()),
            Some(1_700_000_001_000)
        );
    }
}
