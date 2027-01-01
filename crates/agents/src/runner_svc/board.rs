use super::*;

use super::{BLOCKER_LINE_CAP_CHARS, WAITING_ON_HUMAN_NOTICE_KIND, WAITING_ON_HUMAN_UNAVAILABLE};

pub(super) const COLL_TASK_ROWS: &str = "tasks";

/// The tier's wall clock against the turn's own start: Some tier,
/// elapsed and limit minutes when this turn worked past its limit. The
/// one tier table is the dispatcher's; an unreadable tier or time reads
/// as not overdue, never as a failure. Queued and held time count for
/// nothing: only a working turn can be over its time.
fn tier_overdue(
    tier_name: Option<String>,
    turn_started: std::time::SystemTime,
    now: std::time::SystemTime,
) -> Option<(String, u64, u64)> {
    let tier_name = tier_name
        .unwrap_or_else(|| wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER.to_owned());
    let tier = wefton_dispatcher_rules::difficulty::Tier::parse(&tier_name)?;
    let limit = tier.wall_clock_minutes();
    let elapsed = now.duration_since(turn_started).ok()?.as_secs() / 60;
    (elapsed > limit).then_some((tier_name, elapsed, limit))
}

fn load_running(
    runner: &RunnerService,
    project_id: &str,
) -> Result<Vec<RunningSession>, WeftonError> {
    let rows = runner._state.store().list(COLL_RUNNING, &|r| {
        field_str(r, "project_id").as_deref() == Some(project_id)
    })?;
    let now = now_ms(runner, project_id)?;
    #[cfg(feature = "stall-zero-b")]
    let dispatches = if runner.typed_liveness {
        super::watchdog::snapshots(runner._state.project_store(project_id)?)?
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    for r in rows {
        // A turn whose process is gone is never shown as running, even while
        // its runner lives; the runner (or the next reap) settles it.
        if super::wake::turn_row_dead(runner, &r)? {
            continue;
        }
        let agent = field_str(&r, "agent_id").unwrap_or_default();
        let started = field_u64(&r, "started_at").unwrap_or(0);
        let legacy_activity = field_u64(&r, "last_activity_at").unwrap_or(started);
        #[cfg(feature = "stall-zero-b")]
        let observed = {
            use wefton_contracts::stall_zero::DispatchPhase;
            let run = field_str(&r, "run_id");
            let mut matches = dispatches.iter().filter(|snapshot| {
                let dispatch = &snapshot.dispatch;
                dispatch.project == project_id
                    && run.is_some()
                    && dispatch.run_id == run
                    && dispatch.phase == DispatchPhase::Running
                    && dispatch
                        .target
                        .strip_prefix("agent:")
                        .unwrap_or(&dispatch.target)
                        == agent
            });
            let observed = matches.next().and_then(|snapshot| {
                let started = snapshot.started_at?;
                Some(
                    snapshot
                        .last_progress
                        .as_ref()
                        .filter(|progress| progress.generation == snapshot.dispatch.generation)
                        .map_or(started, |progress| progress.observed_at),
                )
            });
            if matches.next().is_some() {
                None
            } else {
                observed
            }
        };
        #[cfg(feature = "stall-zero-b")]
        let activity = observed.unwrap_or(legacy_activity);
        #[cfg(feature = "stall-zero-b")]
        let has_verified_activity = observed.is_some();
        #[cfg(not(feature = "stall-zero-b"))]
        let (activity, has_verified_activity) = (legacy_activity, false);
        let idle = now.saturating_sub(activity);
        let pid = field_pid(&r, "pid").unwrap_or(0);
        // Clearing the display hint is best effort. Only suppress silence
        // while this run's compaction still has its initial receipt alone.
        let shortening_context = if field(&r, "shortening_context").and_then(|v| json_bool(&v))
            == Some(true)
            && let (Some(run), Some(message)) =
                (field_str(&r, "run_id"), field_str(&r, "message_id"))
        {
            wefton_usage::accounting::compaction_in_progress(
                runner._state.project_store(project_id)?,
                project_id,
                &agent,
                &run,
                &message,
            )?
        } else {
            false
        };
        let silent_too_long = !shortening_context
            && (!runner.typed_liveness || has_verified_activity)
            && idle >= super::stall::stalled_threshold_ms(runner);
        let turn_started = field_u64(&r, "started_ms")
            .or_else(|| field_u64(&r, "started_at"))
            .unwrap_or(0);
        // A tool call sends no message: a tree seen working is not stalled.
        let worked = silent_too_long
            && super::tree_activity::worked_ms(runner, project_id, &agent, pid, turn_started)?
                .is_some_and(|worked| {
                    worked > activity
                        && now.saturating_sub(worked) < super::stall::stalled_threshold_ms(runner)
                });
        let work = if silent_too_long {
            super::tree_activity::shows_work(
                runner,
                project_id,
                &agent,
                pid,
                turn_started,
                field_u64(&r, "tool_since_ms"),
                now,
            )?
        } else {
            None
        };
        let age = |name: &str| field_u64(&r, name).map(|at| now.saturating_sub(at));
        out.push(RunningSession {
            shortening_context,
            sign_age_ms: age("sign_ms"),
            tool_age_ms: age("tool_since_ms"),
            tool_label: field_str(&r, "tool_label"),
            agent_id: agent,
            pid,
            started_at: ms_to_system_time(started),
            last_activity_at: ms_to_system_time(activity),
            idle_ms: idle,
            stalled: silent_too_long && !worked,
            work,
            runtime: field_str(&r, "runtime"),
            container_name: field_str(&r, "container_name"),
            manual: field(&r, "manual")
                .and_then(|v| json_bool(&v))
                .unwrap_or(false),
        });
    }
    Ok(out)
}

fn blocker_first_line(summary: Option<&str>) -> String {
    let line = summary.and_then(|text| {
        let mut first: Option<&str> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if first.is_none() {
                first = Some(line);
            }
            if line.starts_with("BLOCKER:") {
                return Some(line);
            }
        }
        first
    });
    let scrubbed = wefton_foundation::redact::scrub_secrets(line.unwrap_or(""), &held());
    if scrubbed.chars().count() > BLOCKER_LINE_CAP_CHARS {
        let kept: String = scrubbed.chars().take(BLOCKER_LINE_CAP_CHARS).collect();
        format!("{kept}…")
    } else {
        scrubbed
    }
}

fn waiting_row(row: &StoredRecord, project_id: &str) -> Option<crate::runner_svc::WaitingOnHuman> {
    if row.fields.contains_key("second_look_of") {
        return None;
    }
    if row
        .fields
        .get("projectId")
        .and_then(|value| json_str(value))
        .is_some_and(|owner| owner != project_id)
    {
        return None;
    }
    let state = field_str(row, "state").unwrap_or_default();
    if state != "ASSIGNED" && state != "IN_PROGRESS" {
        return None;
    }
    let blocked = field(row, "blocked")
        .and_then(|value| json_bool(&value))
        .unwrap_or(false);
    let partial = row.fields.get("partialReport");
    if !blocked && matches!(partial, None | Some(JsonValue::Null)) {
        return None;
    }
    if wefton_messages::task_lifecycle::loopguard::continuation_text(&row.fields).is_some() {
        return None;
    }
    // The blocker text lives on the task: recovery settlement stores it as
    // lastBlocker, and a PARTIAL report as partialReport.
    let last_blocker = match row.fields.get("lastBlocker") {
        Some(JsonValue::Object(blocker)) => blocker.get("text").and_then(json_str),
        _ => None,
    };
    let summary = last_blocker.or_else(|| {
        partial.and_then(|value| match value {
            JsonValue::Object(report) => {
                report.get("summary").and_then(|summary| json_str(summary))
            }
            _ => None,
        })
    });
    Some(crate::runner_svc::WaitingOnHuman {
        task_id: row.id.clone(),
        state,
        blocked,
        blocker_line: blocker_first_line(summary),
        report_revision: field_u64(row, "reportRevision").unwrap_or(0),
        updated_at: field_str(row, "updatedAt"),
    })
}

fn waiting_on_human_impl(
    runner: &crate::runner_svc::RunnerService,
    project_id: &str,
) -> Result<Vec<crate::runner_svc::WaitingOnHuman>, WeftonError> {
    let mut waiting: Vec<crate::runner_svc::WaitingOnHuman> = runner
        ._state
        .store()
        .list(COLL_TASK_ROWS, &|_| true)?
        .iter()
        .filter_map(|row| waiting_row(row, project_id))
        .collect();
    waiting.sort_by(|left, right| left.task_id.cmp(&right.task_id));
    Ok(waiting)
}

fn notify_waiting_on_human(
    runner: &crate::runner_svc::RunnerService,
    project_id: &str,
    actor: &str,
    waiting: &crate::runner_svc::WaitingOnHuman,
    at_ms: u64,
) -> Result<(), WeftonError> {
    let command = wefton_foundation::next_command::command(&[
        "task".into(),
        "show".into(),
        waiting.task_id.clone(),
        "--project".into(),
        project_id.into(),
        "--actor".into(),
        actor.into(),
    ]);
    let text = format!(
        "{}: Task {} worker replied (revision {}): {} / 任務 {} 工作者已回覆（版本 {}）：{}。The leader decides / 等待領導者決定; full report / 完整報告：{command}",
        WAITING_ON_HUMAN_NOTICE_KIND,
        waiting.task_id,
        waiting.report_revision,
        waiting.blocker_line,
        waiting.task_id,
        waiting.report_revision,
        waiting.blocker_line,
    );
    let data = BTreeMap::from([
        (
            "taskId".to_string(),
            JsonValue::String(waiting.task_id.clone()),
        ),
        (
            "state".to_string(),
            JsonValue::String(waiting.state.clone()),
        ),
        (
            "reportRevision".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(waiting.report_revision)),
        ),
        ("blocked".to_string(), JsonValue::Bool(waiting.blocked)),
    ]);
    super::daemon::queue_leader_notice(
        runner,
        project_id,
        "runner.waiting_on_human",
        actor,
        WAITING_ON_HUMAN_NOTICE_KIND,
        data,
        wefton_state_ports::leader_inbox::Notice {
            id: format!(
                "waiting-on-human:{}:{}",
                waiting.task_id, waiting.report_revision
            ),
            kind: WAITING_ON_HUMAN_NOTICE_KIND.to_string(),
            agent: "system:runner".to_string(),
            text,
            at_ms,
        },
    )
}

pub(super) fn runner_status_impl(
    runner: &crate::runner_svc::RunnerService,
    project_id: &str,
    _actor: &str,
) -> Result<crate::runner_svc::RunnerStatus, wefton_foundation::core_error::WeftonError> {
    super::control::authorize_runner(runner, project_id, _actor, false)?;
    let running = load_running(runner, project_id)?;
    let stalled = running.iter().any(|s| s.stalled);
    // The counts come from the live task rows: no writer ever maintained the
    // old runner-tasks summary record, so the status always showed 0 open.
    // An unreadable store fails closed to zero here; the waiting list below
    // reads the same store and names the outage visibly.
    let mut by_state = BTreeMap::new();
    let mut open = 0;
    let mut oldest: Option<std::time::SystemTime> = None;
    let task_rows = runner
        ._state
        .store()
        .list(COLL_TASK_ROWS, &|_| true)
        .unwrap_or_default();
    // A task with a running turn is not idle: its activity is the
    // turn's last activity, not the task row's update time (which no
    // turn writes while it works).
    let mut turn_activity: BTreeMap<String, std::time::SystemTime> = BTreeMap::new();
    // Every working turn's own start, by task: the tier clock runs from
    // here, not from the assignment.
    let mut turn_starts: BTreeMap<String, std::time::SystemTime> = BTreeMap::new();
    {
        let store = runner._state.store();
        for row in store.list(COLL_RUNNING, &|row| {
            field_str(row, "project_id").as_deref() == Some(project_id)
        })? {
            if super::wake::turn_row_dead(runner, &row)? {
                continue;
            }
            let task = field_str(&row, "message_id")
                .and_then(|id| store.get("messages", &id).ok().flatten())
                .and_then(|message| field_str(&message, "task_id"));
            let Some(task) = task else {
                continue;
            };
            let started = field_u64(&row, "started_at").unwrap_or(0);
            let seen_ms = field_u64(&row, "last_activity_at")
                .or_else(|| field_u64(&row, "last_activity_ms"))
                .unwrap_or(started)
                .max(started);
            let seen = std::time::UNIX_EPOCH + std::time::Duration::from_millis(seen_ms);
            turn_activity
                .entry(task.clone())
                .and_modify(|at| {
                    if seen > *at {
                        *at = seen;
                    }
                })
                .or_insert(seen);
            let turn_start = std::time::UNIX_EPOCH + std::time::Duration::from_millis(started);
            turn_starts
                .entry(task)
                .and_modify(|at| {
                    if turn_start < *at {
                        *at = turn_start;
                    }
                })
                .or_insert(turn_start);
        }
    }
    // A running turn past its task's tier wall clock is named in this
    // read, never told anywhere else: there is no watch outside it, so
    // no notice is queued and no delivery is claimed.
    let mut overdue: Vec<(String, String, u64, u64)> = Vec::new();
    for row in &task_rows {
        if field_str(row, "projectId").as_deref() != Some(project_id)
            || row.fields.contains_key("second_look_of")
            || !wefton_state_ports::reminders::task_open(&row.fields)
        {
            continue;
        }
        let state = field_str(row, "state").unwrap_or_default();
        open += 1;
        // Every open state counts by name: only rows past the open filter
        // reach here, so ASSIGNED and READY tasks stand beside IN_PROGRESS
        // and REPORTED ones instead of hiding in the total.
        *by_state.entry(state.clone()).or_insert(0) += 1;
        let mut activity = field_str(row, "updatedAt").and_then(|at| time_from_iso(&at));
        if let Some(seen) = turn_activity.get(&row.id) {
            activity = Some(activity.map_or(*seen, |at| at.max(*seen)));
        }
        match (oldest, activity) {
            (_, None) => {}
            (None, some) => oldest = some,
            (Some(known), Some(seen)) => {
                if seen < known {
                    oldest = Some(seen);
                }
            }
        }
        if let Some(turn_start) = turn_starts.get(&row.id)
            && let Some((tier, elapsed, limit)) =
                tier_overdue(field_str(row, "tier"), *turn_start, runner._clock.now())
        {
            overdue.push((row.id.clone(), tier, elapsed, limit));
        }
    }
    let now = runner._clock.now();
    let tasks = RunnerTaskSummary {
        open,
        by_state,
        oldest_open_task_activity_at: oldest,
        oldest_open_task_idle_minutes: oldest
            .and_then(|at| now.duration_since(at).ok().map(|idle| idle.as_secs() / 60)),
        stalled,
    };
    // Oldest first, by task for ties. Nothing is told and nothing is
    // ended by it: the overdue turn is only named.
    overdue.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut tier_overdue = Vec::new();
    for (task_id, tier, elapsed, limit) in &overdue {
        tier_overdue.push(TierOverdueTask {
            task_id: task_id.clone(),
            tier: tier.clone(),
            elapsed_minutes: *elapsed,
            limit_minutes: *limit,
        });
    }
    let quota_rec = store_get(runner, COLL_QUOTA, project_id)?;
    let quota = if let Some(rec) = quota_rec {
        let mut other = BTreeMap::new();
        for key in [
            "checked_at",
            "check",
            "estimated_pools",
            "estimated_sources",
            "runtimes",
            "wefton_turns",
            "usage_attribution",
            "idle_reminder",
            "note",
        ] {
            if let Some(v) = field(&rec, key) {
                other.insert(key.to_string(), v);
            }
        }
        let exhausted = super::round::quota_exhausted(runner, project_id)?;
        RunnerQuota {
            rows: vec![],
            exhausted,
            other,
        }
    } else {
        RunnerQuota {
            rows: vec![],
            exhausted: super::round::quota_exhausted(runner, project_id)?,
            other: BTreeMap::new(),
        }
    };
    let daemon = super::control_record::daemon_status(runner, project_id)?;
    let last_end = super::control_record::last_end(runner, project_id)?;
    let holds = match &runner.holds {
        Some(holds) => holds(runner._clock.now())?,
        None => vec![],
    };
    let rate_limit_holds = holds
        .iter()
        .filter(|hold| hold.class == "rate")
        .filter_map(|hold| {
            hold.next_eligible.map(|until| RateLimitHold {
                runtime: hold.pool.clone(),
                until,
            })
        })
        .collect();
    let quota_holds = holds
        .iter()
        .filter(|hold| hold.class == "quota")
        .cloned()
        .collect();
    let (waiting_on_human, waiting_on_human_error) = match waiting_on_human_impl(runner, project_id)
    {
        Ok(waiting) => {
            let at_ms = now_ms(runner, project_id).unwrap_or(0);
            for entry in &waiting {
                if entry.state == "ORPHANED" {
                    continue;
                }
                // A failed notice keeps the entry listed; the next status read
                // retries the notice instead of failing the read.
                let _ = notify_waiting_on_human(runner, project_id, _actor, entry, at_ms);
            }
            (waiting, None)
        }
        Err(_) => (Vec::new(), Some(WAITING_ON_HUMAN_UNAVAILABLE.to_string())),
    };
    let mut waiting = super::wake::load_waiting(runner, project_id);
    waiting.extend(super::wake::missing_recipient_waiting(
        runner, project_id, _actor,
    )?);
    // A wait for another reason also says when the sign-in could not be checked.
    for row in &mut waiting {
        if matches!(row.reason, WaitingReason::AgentMissing) {
            continue;
        }
        // A stored row need not name the runtime; the agent record does.
        let runtime = match &row.runtime {
            Some(runtime) => Some(runtime.clone()),
            None => store_get(runner, "agents", &row.agent_id)?
                .and_then(|agent| field_str(&agent, "runtimePluginId")),
        };
        let note = holds
            .iter()
            .filter(|hold| !hold.blocks() && runtime.as_deref() == Some(hold.pool.as_str()))
            .find_map(|hold| hold.note.as_deref());
        if let Some(note) = note {
            row.error = Some(match row.error.take() {
                Some(error) => format!("{error}; {note}"),
                None => note.to_owned(),
            });
        }
    }
    for login in super::wake::sign_in_waiting(runner, project_id, &holds)? {
        waiting.retain(|row| row.agent_id != login.agent_id);
        waiting.push(login);
    }
    let unit = runner._host.runner_unit_status(project_id);
    Ok(RunnerStatus {
        ended_turns: super::ended_turns::ended_turns(runner, project_id)?,
        running,
        waiting,
        tasks,
        waiting_on_human,
        waiting_on_human_error,
        stall_kill_by_runtime: super::stall::stall_kill_by_runtime(runner, project_id)?,
        rate_limit_holds,
        runtime_holds: holds,
        quota_holds,
        quota,
        daemon,
        last_end,
        unit,
        tier_overdue,
    })
}
