use super::*;
use wefton_execution_ports::{
    process::LocalProbePort,
    runner_host::{RunnerHostPort, StartComparison},
};

pub(super) fn self_pid(runner: &RunnerService, _project_id: &str) -> Result<u32, WeftonError> {
    runner._host.self_pid()
}

pub(super) fn pid_alive(runner: &RunnerService, pid: u32) -> Result<bool, WeftonError> {
    if pid == 0 {
        return Ok(false);
    }
    runner._probe.is_pid_alive(pid)
}

pub(super) fn query_process_started_at(
    runner: &RunnerService,
    pid: u32,
) -> Result<Option<u64>, WeftonError> {
    process_started_at(runner._host.as_ref(), pid)
}

fn process_started_at(host: &dyn RunnerHostPort, pid: u32) -> Result<Option<u64>, WeftonError> {
    host.process_start_identity(pid, Duration::from_secs(2))?
        .map(|time| {
            let elapsed = time.duration_since(UNIX_EPOCH).map_err(|_| {
                err(
                    ErrorCode::InvalidInput,
                    "process start time precedes epoch",
                    BTreeMap::new(),
                )
            })?;
            u64::try_from(elapsed.as_millis()).map_err(|_| {
                err(
                    ErrorCode::InvalidInput,
                    "process start time is out of range",
                    BTreeMap::new(),
                )
            })
        })
        .transpose()
}

pub(super) fn process_identity_status(
    runner: &RunnerService,
    pid: u32,
    process_started_at: Option<u64>,
) -> Result<ProcessIdentity, WeftonError> {
    observe_identity(
        runner._probe.as_ref(),
        runner._host.as_ref(),
        pid,
        process_started_at,
        if runner.typed_liveness { 0 } else { 2_000 },
    )
}

pub(super) fn observe_identity(
    probe: &dyn LocalProbePort,
    host: &dyn RunnerHostPort,
    pid: u32,
    recorded: Option<u64>,
    tolerance_ms: u64,
) -> Result<ProcessIdentity, WeftonError> {
    let alive = pid != 0 && probe.is_pid_alive(pid)?;
    if recorded.is_none() {
        return Ok(if alive {
            ProcessIdentity::PidOnlyAlive
        } else {
            ProcessIdentity::Dead
        });
    }
    if !alive {
        return Ok(ProcessIdentity::Dead);
    }
    let Some(started) = recorded else {
        return Ok(ProcessIdentity::Dead);
    };
    let q = match process_started_at(host, pid) {
        Ok(Some(q)) => q,
        Ok(None) | Err(_) => {
            return Ok(if probe.is_pid_alive(pid)? {
                ProcessIdentity::Unconfirmed
            } else {
                ProcessIdentity::Dead
            });
        }
    };
    Ok(match compare_start(host, started, q, tolerance_ms) {
        StartComparison::Same => ProcessIdentity::Match,
        StartComparison::Possible => ProcessIdentity::Possible,
        StartComparison::Other => ProcessIdentity::Mismatch,
    })
}

/// How a recorded start identity compares with the living process's. The host
/// decides for its own values (exactly, or with an earlier record after a
/// corrected clock); `tolerance_ms` serves the rest.
pub(super) fn compare_process(
    runner: &RunnerService,
    recorded_ms: u64,
    current_ms: u64,
    tolerance_ms: u64,
) -> StartComparison {
    compare_start(runner._host.as_ref(), recorded_ms, current_ms, tolerance_ms)
}

fn compare_start(
    host: &dyn RunnerHostPort,
    recorded_ms: u64,
    current_ms: u64,
    tolerance_ms: u64,
) -> StartComparison {
    let own = || {
        if current_ms.abs_diff(recorded_ms) <= tolerance_ms {
            StartComparison::Same
        } else {
            StartComparison::Other
        }
    };
    host.compare_start(recorded_ms, current_ms)
        .unwrap_or_else(own)
}

pub(super) fn stale_holder(identity: ProcessIdentity) -> bool {
    matches!(identity, ProcessIdentity::Dead | ProcessIdentity::Mismatch)
}

pub(super) fn record_audit(
    runner: &RunnerService,
    actor: &str,
    action: &str,
    project_id: &str,
    data: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let mut fields = data;
    fields.insert("actor".into(), JsonValue::String(actor.to_string()));
    fields.insert("action".into(), JsonValue::String(action.to_string()));
    fields.insert(
        "project_id".into(),
        JsonValue::String(project_id.to_string()),
    );
    let base = format!("{project_id}:{action}:{}", now_ms(runner, project_id)?);
    for suffix in 0u64..1_000 {
        let id = if suffix == 0 {
            base.clone()
        } else {
            format!("{base}:{suffix}")
        };
        match store_insert(runner, COLL_AUDIT, &id, fields.clone()) {
            Ok(()) => return Ok(()),
            Err(error) if error.code == ErrorCode::Conflict => continue,
            Err(error) => return Err(error),
        }
    }
    Err(err(
        ErrorCode::LimitExceeded,
        "audit identifier space exhausted",
        BTreeMap::new(),
    ))
}

pub(super) fn queue_leader_notice(
    runner: &RunnerService,
    project_id: &str,
    action: &str,
    actor: &str,
    reason: &str,
    data: BTreeMap<String, JsonValue>,
    notice: wefton_state_ports::leader_inbox::Notice,
) -> Result<(), WeftonError> {
    queue_notice_with_change(
        runner, project_id, action, actor, reason, data, notice, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn queue_notice_with_change(
    runner: &RunnerService,
    project_id: &str,
    action: &str,
    actor: &str,
    reason: &str,
    mut data: BTreeMap<String, JsonValue>,
    notice: wefton_state_ports::leader_inbox::Notice,
    source: Option<wefton_state_ports::store::AuditedChange>,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::AuditedChange;

    let store = runner._state.store();
    let id = format!("{project_id}:{}", notice.id);
    data.insert("reason".into(), JsonValue::String(reason.into()));
    data.entry("key".into())
        .or_insert_with(|| JsonValue::String(notice.id.clone()));
    data.insert("text".into(), JsonValue::String(notice.text.clone()));
    if store.get(COLL_ESCALATION, &id)?.is_some() {
        return Ok(());
    }
    let escalation = AuditedChange::Insert {
        collection: COLL_ESCALATION.into(),
        record: InsertRecord {
            id: id.clone(),
            fields: data.clone(),
        },
    };
    data.insert("actor".into(), JsonValue::String(actor.into()));
    data.insert("action".into(), JsonValue::String(action.into()));
    data.insert("project_id".into(), JsonValue::String(project_id.into()));
    // A cured condition that comes back fires again: the escalation row is
    // the dedup key (same id), but the audit row needs a fresh id, or the
    // second firing conflicts with the first one's audit and is lost.
    let audit_id = {
        let base = format!("{action}:{id}");
        if store.get(COLL_AUDIT, &base)?.is_none() {
            base
        } else {
            let now = now_ms(runner, project_id).unwrap_or(0);
            let stamped = format!("{base}:{now}");
            let mut free = stamped.clone();
            for suffix in 0u64..1_000 {
                let candidate = if suffix == 0 {
                    stamped.clone()
                } else {
                    format!("{stamped}:{suffix}")
                };
                if store.get(COLL_AUDIT, &candidate)?.is_none() {
                    free = candidate;
                    break;
                }
                free = candidate;
            }
            free
        }
    };
    let audit = AuditedChange::Insert {
        collection: COLL_AUDIT.into(),
        record: InsertRecord {
            id: audit_id,
            fields: data,
        },
    };
    let inbox = wefton_state_ports::leader_inbox::enqueue(store, project_id, notice)?;
    let mut changes = vec![escalation, audit, inbox];
    changes.extend(source);
    match store.commit_batch(&changes) {
        Err(error)
            if error.code == ErrorCode::Conflict && store.get(COLL_ESCALATION, &id)?.is_some() =>
        {
            Ok(())
        }
        result => result.map(|_| ()),
    }
}

pub(super) fn interval_ms(request: &RunnerRequest) -> u64 {
    request
        .interval
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(DEFAULT_INTERVAL_MS)
}

pub(super) fn holder_for(
    request: &RunnerRequest,
    pid: u32,
    process_started_at: Option<u64>,
    started_at: String,
) -> super::control_record::Holder {
    super::control_record::Holder {
        pid,
        started_ms: process_started_at,
        actor: request.actor.clone(),
        started_at,
        interval_ms: interval_ms(request),
        // A new holder has finished no rounds yet.
        rounds_done: 0,
        // The claim stamps the first last-alive; the end stays unsaid
        // while it runs.
        last_alive_ms: None,
        end: None,
        idle_end_window_ms: None,
    }
}

pub(super) const COLL_UNIT_CRASHES: &str = "runner-unit-crashes";
const MAX_OPEN_WORK_SUMMARY_ITEMS: usize = 20;

/// Summarize open tasks and currently recorded running turns for a runner
/// recovery or stop notice. Bounded to keep notices concise.
pub(super) fn open_work_summary(runner: &RunnerService, project_id: &str) -> String {
    let store = runner._state.store();
    let mut tasks = Vec::new();
    let mut more_tasks = 0usize;
    if let Ok(rows) = store.list(
        super::board::COLL_TASK_ROWS,
        &wefton_feature_ports::task_wait::delivery_task,
    ) {
        for row in rows {
            if field_str(&row, "projectId").as_deref() != Some(project_id) {
                continue;
            }
            let state = field_str(&row, "state").unwrap_or_default();
            if !matches!(
                state.as_str(),
                "READY" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED"
            ) {
                continue;
            }
            if tasks.len() < MAX_OPEN_WORK_SUMMARY_ITEMS {
                tasks.push(format!("{} ({state})", row.id));
            } else {
                more_tasks += 1;
            }
        }
    }
    let mut running = Vec::new();
    let mut more_running = 0usize;
    if let Ok(rows) = store.list(COLL_RUNNING, &|_| true) {
        for row in rows {
            if field_str(&row, "project_id").as_deref() != Some(project_id) {
                continue;
            }
            let agent = field_str(&row, "agent_id").unwrap_or_else(|| row.id.clone());
            if running.len() < MAX_OPEN_WORK_SUMMARY_ITEMS {
                running.push(agent);
            } else {
                more_running += 1;
            }
        }
    }
    let mut parts = Vec::new();
    if !tasks.is_empty() {
        let suffix = if more_tasks > 0 {
            format!(" (+{more_tasks} more)")
        } else {
            String::new()
        };
        parts.push(format!("tasks: {}{suffix}", tasks.join(", ")));
    }
    if !running.is_empty() {
        let suffix = if more_running > 0 {
            format!(" (+{more_running} more)")
        } else {
            String::new()
        };
        parts.push(format!("running: {}{suffix}", running.join(", ")));
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join("; ")
    }
}

pub(super) fn clear_unit_crashes_impl(runner: &RunnerService, project_id: &str) {
    let store = runner._state.store();
    if let Ok(Some(record)) = store.get(COLL_UNIT_CRASHES, project_id) {
        let _ = store.delete(COLL_UNIT_CRASHES, project_id, Some(record.version));
    }
}

fn read_crash_times(record: &StoredRecord) -> (Option<u64>, Option<u64>, Vec<u64>) {
    let episode = field_u64(record, "episode_ms");
    let last_stopped = field_u64(record, "last_stopped_ms");
    let times = match record.fields.get("crash_times_ms") {
        Some(JsonValue::Array(items)) => items.iter().filter_map(json_u64).collect(),
        _ => Vec::new(),
    };
    (episode, last_stopped, times)
}

fn crash_fields(
    episode_ms: u64,
    last_stopped_ms: u64,
    times: &[u64],
) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        (
            "episode_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(episode_ms)),
        ),
        (
            "last_stopped_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(last_stopped_ms)),
        ),
        (
            "crash_times_ms".into(),
            JsonValue::Array(
                times
                    .iter()
                    .copied()
                    .map(|t| JsonValue::Number(JsonNumber::Unsigned(t)))
                    .collect(),
            ),
        ),
    ])
}

/// Record a non-clean exit reported by systemd `ExecStopPost=`. Clean exits
/// (`success`) and intentional stops write nothing and send no notice. When
/// failures in the configured window hit `burst`, queues one leader notice.
pub(super) fn record_unit_stopped_impl(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    service_result: &str,
    exit_status: &str,
    burst: u32,
    window_secs: u64,
) -> Result<(), WeftonError> {
    if service_result == "success" {
        return Ok(());
    }
    let store = runner._state.store();
    if super::control_record::intentionally_stopped(store, project_id)?
        || super::control_record::halting(store, project_id)?
    {
        return Ok(());
    }
    let now = now_ms(runner, project_id)?;
    let window_ms = window_secs.clamp(1, 86_400).saturating_mul(1_000);
    let max_burst = burst.clamp(1, 100) as usize;
    let existing = store.get(COLL_UNIT_CRASHES, project_id)?;
    let (mut episode_ms, mut times) = match existing.as_ref() {
        Some(record) => {
            let (ep, _, mut t) = read_crash_times(record);
            t.retain(|ts| now.saturating_sub(*ts) <= window_ms);
            let ep = if t.is_empty() { now } else { ep.unwrap_or(now) };
            (ep, t)
        }
        None => (now, Vec::new()),
    };
    times.push(now);
    if times.len() > max_burst {
        let drop_n = times.len() - max_burst;
        times.drain(0..drop_n);
    }
    if times.len() == 1 {
        episode_ms = now;
    }
    let fields = crash_fields(episode_ms, now, &times);
    match existing {
        Some(record) => {
            let _ = store.update(
                COLL_UNIT_CRASHES,
                project_id,
                Some(record.version),
                &mut |cur| {
                    cur.fields = fields.clone();
                    Ok(Some(cur.clone()))
                },
            );
        }
        None => {
            let _ = store.insert(
                COLL_UNIT_CRASHES,
                &InsertRecord {
                    id: project_id.to_string(),
                    fields,
                },
            );
        }
    }
    record_audit(
        runner,
        actor,
        "runner.daemon_crashed",
        project_id,
        BTreeMap::from([
            (
                "service_result".into(),
                JsonValue::String(service_result.into()),
            ),
            ("exit_status".into(), JsonValue::String(exit_status.into())),
            (
                "count".into(),
                JsonValue::Number(JsonNumber::Unsigned(times.len() as u64)),
            ),
        ]),
    )?;
    if times.len() >= max_burst {
        let stopped_at = iso_from_time(ms_to_system_time(now)).unwrap_or_else(|| now.to_string());
        let open = open_work_summary(runner, project_id);
        let key = format!("runner-restart-limit:{project_id}:{episode_ms}");
        let text = format!(
            "restart_limit: runner stopped after {} crashes in a row (stopped at {stopped_at}; open: {open}) / 執行器連續崩潰 {} 次後已停止（停止時間 {stopped_at}；尚未完成：{open}）",
            times.len(),
            times.len()
        );
        let data = BTreeMap::from([
            ("key".into(), JsonValue::String(key.clone())),
            ("stopped_at".into(), JsonValue::String(stopped_at)),
            ("open".into(), JsonValue::String(open)),
            (
                "count".into(),
                JsonValue::Number(JsonNumber::Unsigned(times.len() as u64)),
            ),
            (
                "service_result".into(),
                JsonValue::String(service_result.into()),
            ),
            ("exit_status".into(), JsonValue::String(exit_status.into())),
        ]);
        queue_leader_notice(
            runner,
            project_id,
            "runner.restart_limit",
            actor,
            "restart_limit",
            data,
            wefton_state_ports::leader_inbox::Notice {
                id: key,
                kind: "restart_limit".into(),
                agent: "system:runner".into(),
                text,
                at_ms: now,
            },
        )?;
    }
    Ok(())
}

fn queue_recovery_notice(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    stopped_at: String,
    went_on_ms: u64,
    episode_key: String,
    open: String,
) {
    let went_on =
        iso_from_time(ms_to_system_time(went_on_ms)).unwrap_or_else(|| went_on_ms.to_string());
    let id = format!("runner-recovered:{project_id}:{episode_key}");
    let text = format!(
        "runner_recovered: runner stopped at {stopped_at}, went on at {went_on}; open: {open} / 執行器於 {stopped_at} 停止，於 {went_on} 繼續執行；尚未完成：{open}"
    );
    let data = BTreeMap::from([
        ("key".into(), JsonValue::String(id.clone())),
        ("stopped_at".into(), JsonValue::String(stopped_at)),
        ("went_on_at".into(), JsonValue::String(went_on)),
        ("open".into(), JsonValue::String(open)),
    ]);
    let _ = queue_leader_notice(
        runner,
        project_id,
        "runner.recovered",
        actor,
        "runner_recovered",
        data,
        wefton_state_ports::leader_inbox::Notice {
            id,
            kind: "runner_recovered".into(),
            agent: "system:runner".into(),
            text,
            at_ms: went_on_ms,
        },
    );
}

/// What spawning one runner child found: a fresh daemon (through the
/// project's unit or detached), or a unit whose main process already lives.
pub(super) enum SpawnOutcome {
    Started {
        record: DaemonRecord,
        via_unit: bool,
    },
    UnitAlreadyRunning {
        pid: u32,
    },
}

fn unit_already_running_pid(error: &WeftonError) -> Option<u32> {
    if error.details.get("reason") != Some(&JsonValue::String("runner_unit_already_running".into()))
    {
        return None;
    }
    match error.details.get("pid") {
        Some(value) => json_u64(value).and_then(|pid| pid.try_into().ok()),
        None => Some(0),
    }
}

pub(super) fn spawn_runner_child(
    runner: &RunnerService,
    request: &RunnerRequest,
    mut launch: wefton_execution_ports::process::ProcessSpawnRequest,
    epoch: u64,
) -> Result<SpawnOutcome, WeftonError> {
    let started_at = ms_to_system_time(now_ms(runner, &request.project_id)?);
    launch.environment.insert(
        super::control_record::CONTROL_EPOCH_ENV.into(),
        epoch.to_string(),
    );
    match runner._host.start_runner_unit(&request.project_id, &launch) {
        Err(error) if unit_already_running_pid(&error).is_some() => {
            return Ok(SpawnOutcome::UnitAlreadyRunning {
                pid: unit_already_running_pid(&error).unwrap_or(0),
            });
        }
        Err(error) => return Err(error),
        Ok(Some(unit)) => {
            let pid = unit.pid;
            return Ok(SpawnOutcome::Started {
                record: DaemonRecord {
                    pid,
                    process_started_at: query_process_started_at(runner, pid)
                        .unwrap_or(None)
                        .map(ms_to_system_time),
                    project_id: request.project_id.clone(),
                    actor: request.actor.clone(),
                    started_at,
                    interval_ms: interval_ms(request),
                    status: "running".into(),
                },
                via_unit: true,
            });
        }
        Ok(None) => {}
    }
    let tree = runner._process.spawn_detached(&launch)?;
    let pid = tree.root_pid;
    // A command process may outlive the composition that queued this
    // runner. It still owns the child and must reap it when it exits.
    let process = runner._process.clone();
    let _ = std::thread::Builder::new()
        .name("wefton-runner-reap".into())
        .spawn(move || {
            let deadline = wefton_contracts::platform_records::PlatformDeadline {
                operation_id: launch.deadline.operation_id,
                phase: "runner_wait_exit".into(),
                remaining_ms: 1_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            };
            while let Ok(exit) = process.wait_exit(&tree, &deadline) {
                if exit.is_some() {
                    super::wake::close_child(
                        process.as_ref(),
                        &tree,
                        "runner_exit",
                        wefton_contracts::platform_tree_records::TreeCloseMode::Drain,
                    );
                    break;
                }
            }
        });
    Ok(SpawnOutcome::Started {
        record: DaemonRecord {
            pid,
            process_started_at: query_process_started_at(runner, pid)
                .unwrap_or(None)
                .map(ms_to_system_time),
            project_id: request.project_id.clone(),
            actor: request.actor.clone(),
            started_at,
            interval_ms: interval_ms(request),
            status: "running".into(),
        },
        via_unit: false,
    })
}

/// Write the Windows lock-owned runner record. Only `process_record`
/// uses this; the Linux daemon becomes holder through the
/// runner-control compare-and-set instead.
pub(super) fn write_daemon_pid(
    runner: &RunnerService,
    request: &RunnerRequest,
    pid: u32,
    process_started_at: Option<u64>,
    status: &str,
) -> Result<(), WeftonError> {
    let started_at = iso_from_time(runner._clock.now()).ok_or_else(|| {
        invalid_input(
            "runner start time is out of range",
            "invalid_runner_start_time",
        )
    })?;
    let mut fields = BTreeMap::new();
    fields.insert(
        "pid".into(),
        JsonValue::Number(JsonNumber::Unsigned(pid as u64)),
    );
    fields.insert(
        "processStartedAt".into(),
        process_started_at
            .map(|value| JsonValue::Number(JsonNumber::Unsigned(value)))
            .unwrap_or(JsonValue::Null),
    );
    fields.insert(
        "projectId".into(),
        JsonValue::String(request.project_id.clone()),
    );
    fields.insert("actor".into(), JsonValue::String(request.actor.clone()));
    fields.insert("startedAt".into(), JsonValue::String(started_at.clone()));
    fields.insert(
        "intervalMs".into(),
        JsonValue::Number(JsonNumber::Unsigned(interval_ms(request))),
    );
    fields.insert("status".into(), JsonValue::String(status.to_string()));
    if let Some(existing) = store_get(runner, COLL_PID, &request.project_id)? {
        runner._state.store().update(
            COLL_PID,
            &request.project_id,
            Some(existing.version),
            &mut |record| {
                let original_started = if status == "stopped" {
                    record.fields.get("startedAt").cloned()
                } else {
                    None
                };
                record.fields = fields.clone();
                if let Some(value) = original_started {
                    record.fields.insert("startedAt".into(), value);
                }
                Ok(Some(record.clone()))
            },
        )?;
        Ok(())
    } else {
        store_insert(runner, COLL_PID, &request.project_id, fields)
    }
}

pub(super) fn stop_requested(
    runner: &RunnerService,
    project_id: &str,
    owner_pid: u32,
    _started_ms: u64,
) -> Result<bool, WeftonError> {
    super::control_record::stop_requested(runner, project_id, owner_pid)
}

pub(super) fn run_daemon_impl(
    runner: &crate::runner_svc::RunnerService,
    request: &crate::runner_svc::RunnerRequest,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let project_id = &request.project_id;
    let holder = match claim_daemon(runner, request) {
        Ok(Some(holder)) => holder,
        Ok(None) => return Ok(()),
        Err(error) if wefton_foundation::core_error::is_schema_write_refusal(&error) => {
            report_write_refusal(project_id, &error);
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let pid = holder.pid;
    let process_started_at = holder.started_ms;
    let mut idle_exited = false;
    let result = (|| {
        let daemon_started = now_ms(runner, project_id)?;
        record_audit(
            runner,
            &request.actor,
            "runner.daemon_started",
            project_id,
            BTreeMap::from([(
                "interval_ms".into(),
                JsonValue::Number(JsonNumber::Unsigned(interval_ms(request))),
            )]),
        )?;
        #[cfg(feature = "stall-zero-b")]
        let safety = runner
            .typed_liveness
            .then(|| start_safety(runner, project_id, pid, process_started_at))
            .transpose()?;
        let boundary = RoundBoundary::default();
        let read_stop = || boundary.stop(stop_requested(runner, project_id, pid, daemon_started));
        let mut idle_since: Option<SystemTime> = None;
        let read_config = || super::wake::configuration_seen(runner._state.as_ref(), project_id);
        let seen_config = std::cell::RefCell::new(read_config());
        let interval = interval_ms(request);
        // Short rounds do too few stop checks to benefit from keeping a
        // database reader open during the wait.
        let reads = (interval >= 1_000)
            .then(|| runner._state.store().hold_read_connection())
            .flatten();
        let result = daemon_loop(
            runner._timer.as_deref(),
            &mut || read_stop(),
            &mut || {
                // Before the pause: a gone folder ends the daemon even while
                // failed rounds are waited out. A skipped round runs no
                // timer.
                if !boundary.data_dir(check_data_dir(runner))? {
                    return Ok(false);
                }
                if boundary.pause() {
                    return Ok(true);
                }
                seen_config.replace(read_config());
                match run_one_round(runner, request, Some((pid, daemon_started))) {
                    Ok(()) => {
                        // A success resets the streak and reports nothing;
                        // the next failure starts a new episode and notifies
                        // anew.
                        let _ = boundary.round(Ok(()))?;
                        // A finished round publishes its count; only a
                        // daemon that decides keeps the windows honest.
                        super::control_record::note_round_done(
                            runner,
                            project_id,
                            pid,
                            process_started_at,
                        );
                        Ok(true)
                    }
                    Err(error) => {
                        finish_failed_round(&boundary, runner, project_id, &request.actor, error)
                    }
                }
            },
            &mut || {
                let mut stopped = || stop_requested(runner, project_id, pid, daemon_started);
                super::round::wait_interval(runner, interval, &boundary, &mut stopped, || {
                    *seen_config.borrow() != read_config()
                })
            },
            &mut || {
                let exit = idle_exit_step(
                    runner,
                    request,
                    project_id,
                    pid,
                    daemon_started,
                    &boundary,
                    &mut idle_since,
                )?;
                idle_exited = exit;
                Ok(exit)
            },
        );
        drop(reads);
        #[cfg(feature = "stall-zero-b")]
        if let Some(stop) = safety
            && let Err(error) = stop()
        {
            wefton_foundation::eprintln_clean!("wefton runner {project_id}: {}", error.message);
        }
        // Children are closed also when the loop ends with an error: a
        // running turn is stopped by the normal stop first.
        let closed = if boundary.idle_stop_attempted.get() {
            super::wake::close_children(runner)
        } else {
            super::wake::stop_children(runner, project_id)
        };
        if let Some(unconfirmed) = unconfirmed_stop(&result, &closed) {
            let clean = wefton_foundation::redact::scrub_secrets(
                &unconfirmed.message,
                &wefton_foundation::redact::held_value_registry(),
            );
            wefton_foundation::eprintln_clean!("wefton runner {project_id}: {clean}");
        }
        result?;
        closed?;
        // An idle exit already finished and handed ownership over; finishing
        // again would overwrite the record of a runner that started since.
        if idle_exited {
            clear_unit_crashes_impl(runner, project_id);
        } else {
            finish_daemon_stopped(runner, request, project_id, pid, process_started_at)?;
        }
        Ok(())
    })();
    // An errored daemon did not end in order: the next runner announces
    // the gap. Only the ordered finish below says how it ended.
    let release =
        || super::control_record::retire_holder(runner, project_id, pid, process_started_at, None);
    match result {
        Ok(()) => Ok(()),
        Err(error) if matches!(super::classify_store_error(&error), super::StoreError::Gone) => {
            // The folder is gone: say so in one line and end. The running
            // turns were already stopped by the normal stop above; nothing
            // is written below the gone path, so no finish and no release.
            wefton_foundation::eprintln_clean!(
                "runner stopped: its data folder is gone / 執行器已停止：資料夾已消失"
            );
            Ok(())
        }
        Err(error) if wefton_foundation::core_error::is_schema_write_refusal(&error) => {
            // The loop has settled the timer and stopped its children. An old
            // runner cannot update its holder in the upgraded store. Its
            // process exit releases liveness, and a clean exit stops supervision.
            report_write_refusal(project_id, &error);
            Ok(())
        }
        Err(error) if unreadable_limit(&error) => {
            // Best effort (the store is unreadable); the limit error is
            // returned, not masked by the release.
            let _ = release();
            Err(error)
        }
        Err(error) => {
            release()?;
            Err(error)
        }
    }
}

fn claim_daemon(
    runner: &RunnerService,
    request: &RunnerRequest,
) -> Result<Option<super::control_record::Holder>, WeftonError> {
    let project = &request.project_id;
    super::control::authorize_runner(runner, project, &request.actor, true)?;
    let in_unit = runner._host.running_in_runner_unit();
    let unit_status = in_unit
        .then(|| runner._host.runner_unit_status(project))
        .flatten();
    // A systemd restart carries the epoch its first start read, which the
    // record has moved past since: it claims without the fence instead of
    // exiting, while a stop or a live holder still refuses it quietly.
    let is_unit_restart = unit_status.as_ref().is_some_and(|s| s.n_restarts > 0);
    let epoch = if is_unit_restart {
        if super::control_record::is_stopped_or_halting(runner, project)? {
            return Ok(None);
        }
        None
    } else if runner.control_epoch.is_none() && request.restart == Some(false) {
        let super::control_record::Launch::Epoch(epoch) =
            super::control_record::launch(runner, project, || Ok(true))?
        else {
            return Ok(None);
        };
        Some(epoch)
    } else if runner.control_epoch.is_none()
        && matches!(
            super::control_record::launch(runner, project, || Ok(true)),
            Ok(super::control_record::Launch::Stopped)
        )
    {
        // A direct daemon start carries no handed epoch: it is a
        // person's start this way, so it ends the stop under any actor
        // and takes the new epoch itself. A spawned child always
        // carries its epoch and never writes the wish; any other wish
        // claims below without writing first, so a refused claim leaves
        // the record untouched.
        //
        // The identity and round readiness are validated BEFORE the
        // wish is rewritten: a refused start must leave a stopped
        // record untouched.
        local_holder(runner, request)?;
        super::control::validate_round(runner)?;
        Some(super::control_record::request_run(runner, project)?)
    } else {
        runner.control_epoch
    };
    let holder = local_holder(runner, request)?;
    let claimed = match super::control_record::claim(runner, project, epoch, holder.clone(), || {
        super::control::validate_round(runner)
    }) {
        Ok(claimed) => claimed,
        // On a systemd unit restart, if another runner already holds the
        // project or the project was stopped concurrently, exit 0 quietly
        // instead of entering a restart loop.
        Err(error)
            if is_unit_restart
                && matches!(
                    error.details.get("reason"),
                    Some(JsonValue::String(r)) if r == "runner_already_running" || r == "runner_stopped"
                ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if claimed {
        announce_gap_once(runner, project, &request.actor);
    }
    Ok(claimed.then_some(holder))
}

/// After a won claim: when the replaced holder ended without order and
/// work is open, the leader hears once: since when, until when, what goes
/// on. A stop by the person and an orderly end stay silent. Best-effort:
/// a notice never fails the claim.
fn announce_gap_once(runner: &RunnerService, project_id: &str, actor: &str) {
    let Ok(Some(gap)) = super::control_record::unannounced_gap(runner, project_id) else {
        return;
    };
    if !has_open_work(runner, project_id) {
        return;
    }
    let stopped_at = gap
        .alive_ms
        .and_then(|ms| iso_from_time(ms_to_system_time(ms)))
        .unwrap_or_else(|| "unknown".to_string());
    let went_on_ms = now_ms(runner, project_id).unwrap_or(0);
    let episode_key = format!("{}:{}", gap.pid, gap.started_ms.unwrap_or(0));
    let open = open_work_summary(runner, project_id);
    queue_recovery_notice(
        runner,
        project_id,
        actor,
        stopped_at,
        went_on_ms,
        episode_key,
        open,
    );
}

/// Whether tasks are open or turns are recorded running: only then does a
/// gap earn its one notice.
fn has_open_work(runner: &RunnerService, project_id: &str) -> bool {
    let store = runner._state.store();
    if let Ok(rows) = store.list(
        super::board::COLL_TASK_ROWS,
        &wefton_feature_ports::task_wait::delivery_task,
    ) {
        for row in rows {
            if field_str(&row, "projectId").as_deref() != Some(project_id) {
                continue;
            }
            let state = field_str(&row, "state").unwrap_or_default();
            if matches!(
                state.as_str(),
                "READY" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED"
            ) {
                return true;
            }
        }
    }
    if let Ok(rows) = store.list(COLL_RUNNING, &|_| true) {
        for row in rows {
            if field_str(&row, "project_id").as_deref() == Some(project_id) {
                return true;
            }
        }
    }
    false
}

fn local_holder(
    runner: &RunnerService,
    request: &RunnerRequest,
) -> Result<super::control_record::Holder, WeftonError> {
    let pid = self_pid(runner, &request.project_id)?;
    let process_started_at = query_process_started_at(runner, pid)?;
    let started_at = iso_from_time(runner._clock.now()).ok_or_else(|| {
        invalid_input(
            "runner start time is out of range",
            "invalid_runner_start_time",
        )
    })?;
    Ok(holder_for(request, pid, process_started_at, started_at))
}

pub(super) fn run_single_round_registered(
    runner: &RunnerService,
    request: &RunnerRequest,
) -> Result<(), WeftonError> {
    let project = &request.project_id;
    super::control::authorize_runner(runner, project, &request.actor, true)?;
    super::control::validate_round(runner)?;
    #[cfg(windows)]
    {
        run_one_round(runner, request, None)
    }
    #[cfg(not(windows))]
    {
        let started = now_ms(runner, project)?;
        let holder = local_holder(runner, request)?;
        if !super::control_record::claim(runner, project, None, holder.clone(), || Ok(()))? {
            return Ok(());
        }
        let result = run_one_round(runner, request, Some((holder.pid, started)));
        result.and(super::control_record::release_holder(
            runner,
            project,
            holder.pid,
            holder.started_ms,
        ))
    }
}

/// What the safety sweep thread does about the data folder: sweep while
/// it is there, wait out an unreachable folder without sweeping, and
/// leave quietly once it is gone (the daemon itself says the farewell
/// line, so the thread adds no noise).
#[cfg(feature = "stall-zero-b")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SweepDue {
    Proceed,
    Skip,
    Exit,
}

#[cfg(feature = "stall-zero-b")]
fn sweep_due(check: &Result<(), WeftonError>) -> SweepDue {
    match check {
        Ok(()) => SweepDue::Proceed,
        Err(error) => match super::classify_store_error(error) {
            super::StoreError::Gone | super::StoreError::WriteRefused => SweepDue::Exit,
            super::StoreError::Unreachable | super::StoreError::Other => SweepDue::Skip,
        },
    }
}

/// What the safety thread does about one failed sweep: a folder that went
/// away mid-sweep leaves quietly (the daemon itself says the farewell
/// line), an unreachable one waits quietly, and anything else keeps the
/// daemon's noise. Returns whether the thread leaves.
#[cfg(feature = "stall-zero-b")]
fn report_sweep_error(project: &str, error: &WeftonError) -> bool {
    if error.code == ErrorCode::Conflict {
        return false;
    }
    match super::classify_store_error(error) {
        super::StoreError::Gone | super::StoreError::WriteRefused => true,
        super::StoreError::Unreachable => false,
        super::StoreError::Other => {
            wefton_foundation::eprintln_clean!(
                "wefton runner {project}: safety sweep failed ({:?})",
                error.code
            );
            false
        }
    }
}

#[cfg(feature = "stall-zero-b")]
fn start_safety(
    runner: &RunnerService,
    project: &str,
    pid: u32,
    started: Option<u64>,
) -> Result<impl FnOnce() -> Result<(), WeftonError>, WeftonError> {
    use wefton_contracts::stall_zero::RunnerPidV1;
    let identity = RunnerPidV1 {
        pid,
        started_at: started.ok_or_else(|| {
            invalid_input(
                "runner identity is unconfirmed",
                "runner_identity_unconfirmed",
            )
        })?,
    };
    let runner = runner.clone();
    let project = project.to_owned();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let (finished, completion) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("wefton-safety-sweep".into())
        .spawn(move || {
            loop {
                let elapsed = runner._clock.elapsed_origin();
                match sweep_due(&super::check_data_dir(&runner)) {
                    SweepDue::Exit => break,
                    SweepDue::Skip => {}
                    SweepDue::Proceed => {
                        let _reads = runner._state.store().hold_read_connection();
                        if let Err(error) =
                            super::watchdog::sweep(&runner, &project, Some(identity.clone()))
                            && report_sweep_error(&project, &error)
                        {
                            break;
                        }
                    }
                }
                let period = Duration::from_millis(wefton_contracts::stall_zero::SWEEP_MAX_MS);
                if !matches!(
                    stopped.recv_timeout(period.saturating_sub(elapsed())),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
            drop(runner);
            drop(finished);
        })
        .map_err(|_| {
            err(
                ErrorCode::IoError,
                "runner safety thread unavailable",
                BTreeMap::new(),
            )
        })?;
    Ok(move || {
        drop(stop);
        match completion.recv_timeout(Duration::from_secs(2)) {
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(conflict(
                "runner safety sweep shutdown timed out",
                "runner_safety_stop_timeout",
                BTreeMap::new(),
            )),
            _ => Ok(()),
        }
    })
}

/// Stop checks in a row that could not read the store before the runner gives up.
const UNREADABLE_LIMIT: u32 = 10;
/// The most rounds skipped after a failed one.
const ROUND_PAUSE_MAX: u32 = 30;

/// Disambiguates failure episodes that start in the same millisecond
/// (a frozen test clock, a clock jump back): each new streak takes the
/// next number, so its escalation row keys differ from every earlier one.
static FAILURE_EPISODE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The edge of one daemon round: an error inside it is reported and the next
/// round runs later, with a pause that grows while rounds keep failing. The
/// daemon ends only when it cannot run at all.
#[derive(Default)]
pub(super) struct RoundBoundary {
    failed: std::cell::Cell<u32>,
    skip: std::cell::Cell<u32>,
    unreadable: std::cell::Cell<u32>,
    counted_this_round: std::cell::Cell<bool>,
    idle_stop_attempted: std::cell::Cell<bool>,
    episode_ms: std::cell::Cell<u64>,
    episode_seq: std::cell::Cell<u64>,
}

impl RoundBoundary {
    fn pause(&self) -> bool {
        let left = self.skip.get();
        self.skip.set(left.saturating_sub(1));
        left > 0
    }

    /// Arms this failure round's episode id when it starts a new streak of
    /// consecutive failures: the round time plus a process-wide sequence.
    /// Call before `round` on the failure path; a round that is not
    /// counted (a stop, an unsupported part) leaves the streak at zero, so
    /// the next counted failure re-arms and only burns a number.
    fn begin_failure_episode(&self, now_ms: u64) {
        if self.failed.get() == 0 {
            self.episode_ms.set(now_ms);
            self.episode_seq
                .set(FAILURE_EPISODE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        }
    }

    /// The armed episode, for the escalation row key: one notice per
    /// episode, and a failure after a success notifies anew.
    fn episode_tag(&self) -> String {
        format!("{}:{}", self.episode_ms.get(), self.episode_seq.get())
    }

    /// `Ok(Some(error))` is a failed round to report.
    fn round(&self, ran: Result<(), WeftonError>) -> Result<Option<WeftonError>, WeftonError> {
        let Err(error) = ran else {
            self.failed.set(0);
            return Ok(None);
        };
        // A stop seen in the middle of a round: the loop reads it next.
        if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "runner_stopped")
        {
            return Ok(None);
        }
        // A part this program does not have will not appear by waiting.
        if error.code == ErrorCode::Unsupported {
            return Err(error);
        }
        let failed = self.failed.get().saturating_add(1);
        self.failed.set(failed);
        self.skip
            .set((1u32 << (failed - 1).min(5)).min(ROUND_PAUSE_MAX) - 1);
        Ok(Some(error))
    }

    /// The sleep between two rounds ran its full length: the next round
    /// counts its first unreachable read again. A stop or an error ends the
    /// loop, so only a finished sleep arms the next round.
    pub(super) fn begin_round(&self) {
        self.counted_this_round.set(false);
    }

    /// Counts one unreadable round toward the shared limit, at most once
    /// per round no matter how many reads failed in it. Returns whether
    /// this call counted (the first of the round); later reads of the same
    /// round stay silent.
    fn count_unreadable(&self) -> bool {
        if self.counted_this_round.get() {
            return false;
        }
        self.counted_this_round.set(true);
        self.unreadable.set(self.unreadable.get().saturating_add(1));
        true
    }

    /// The data-folder check of one round. A gone folder ends the daemon at
    /// once; a folder that cannot be reached for the moment waits out the
    /// round and counts toward the same unreadable limit as the stop reads,
    /// never a second one, and at most once per round. Returns whether the
    /// round runs. A successful check deliberately does not reset the
    /// counter: unreadable stop reads must still trip the limit on their own.
    fn data_dir(&self, check: Result<(), WeftonError>) -> Result<bool, WeftonError> {
        match check {
            Ok(()) => Ok(true),
            Err(error) => match super::classify_store_error(&error) {
                super::StoreError::Gone | super::StoreError::WriteRefused => Err(error),
                super::StoreError::Unreachable | super::StoreError::Other => {
                    if !self.count_unreadable() {
                        return Ok(false);
                    }
                    let unreadable = self.unreadable.get();
                    if unreadable < UNREADABLE_LIMIT {
                        wefton_foundation::eprintln_clean!(
                            "data folder unreachable, waiting ({unreadable}/{UNREADABLE_LIMIT}) / 資料夾暫時無法存取，等待中 ({unreadable}/{UNREADABLE_LIMIT})"
                        );
                        return Ok(false);
                    }
                    Err(err(
                        error.code,
                        &format!(
                            "runner stopped: its data folder cannot be reached ({}) / 執行器已停止：無法存取資料夾",
                            error.message
                        ),
                        BTreeMap::from([(
                            "reason".to_owned(),
                            JsonValue::String(STORE_UNREADABLE_REASON.to_owned()),
                        )]),
                    ))
                }
            },
        }
    }

    /// One stop read. A gone folder ends the daemon at once, never hidden
    /// as unreadable; an unreachable one counts toward the shared limit at
    /// most once per round, however many 250ms polls failed in the sleep.
    /// Anything else counts as before.
    pub(super) fn stop(&self, read: Result<bool, WeftonError>) -> Result<bool, WeftonError> {
        match read {
            Ok(stop) => {
                self.unreadable.set(0);
                Ok(stop)
            }
            Err(error) => match super::classify_store_error(&error) {
                super::StoreError::Gone | super::StoreError::WriteRefused => Err(error),
                super::StoreError::Unreachable => {
                    if !self.count_unreadable() {
                        return Ok(false);
                    }
                    let unreadable = self.unreadable.get();
                    if unreadable < UNREADABLE_LIMIT {
                        wefton_foundation::eprintln_clean!(
                            "data folder unreachable, waiting ({unreadable}/{UNREADABLE_LIMIT}) / 資料夾暫時無法存取，等待中 ({unreadable}/{UNREADABLE_LIMIT})"
                        );
                        return Ok(false);
                    }
                    Err(self.unreadable_limit_error(&error))
                }
                super::StoreError::Other => {
                    let unreadable = self.unreadable.get().saturating_add(1);
                    self.unreadable.set(unreadable);
                    if unreadable < UNREADABLE_LIMIT {
                        return Ok(false);
                    }
                    Err(self.unreadable_limit_error(&error))
                }
            },
        }
    }

    fn unreadable_limit_error(&self, error: &WeftonError) -> WeftonError {
        err(
            error.code,
            &format!(
                "runner stopped: its project store cannot be read ({}) / 執行器已停止：無法讀取專案儲存",
                error.message
            ),
            BTreeMap::from([(
                "reason".to_owned(),
                JsonValue::String(STORE_UNREADABLE_REASON.to_owned()),
            )]),
        )
    }
}

#[cfg(test)]
mod data_dir_tests {
    use super::*;

    fn unreachable() -> WeftonError {
        err(
            ErrorCode::IoError,
            "the data folder cannot be reached (os error 13) / 暫時無法存取資料夾",
            BTreeMap::from([(
                "reason".into(),
                JsonValue::String("data_dir_unreachable".into()),
            )]),
        )
    }

    fn gone() -> WeftonError {
        err(
            ErrorCode::NotFound,
            "the data folder is gone; not creating it / 資料夾已消失，不會重建",
            BTreeMap::from([("reason".into(), JsonValue::String("data_dir_gone".into()))]),
        )
    }

    #[test]
    fn gone_folder_passes_through_at_once() {
        let boundary = RoundBoundary::default();
        let error = boundary.data_dir(Err(gone())).unwrap_err();
        assert_eq!(classify_store_error(&error), StoreError::Gone);
        assert_eq!(boundary.unreadable.get(), 0);
    }

    #[test]
    fn unreachable_folder_waits_and_ends_at_the_unreadable_limit() {
        let boundary = RoundBoundary::default();
        // One round counts once, however many reads failed in it: the stop
        // read, the round edge and the idle check of the same round share
        // the one count.
        for _ in 1..UNREADABLE_LIMIT {
            assert!(!boundary.stop(Err(unreachable())).unwrap());
            assert!(!boundary.data_dir(Err(unreachable())).unwrap());
            assert!(!boundary.data_dir(Err(unreachable())).unwrap());
            boundary.begin_round();
        }
        let error = boundary.data_dir(Err(unreachable())).unwrap_err();
        assert!(error.message.contains("cannot be reached"));
        assert!(error.message.contains("無法存取資料夾"));
        assert_ne!(classify_store_error(&error), StoreError::Gone);
        assert!(unreadable_limit(&error));
        // The stop reads trip the same limit with the same reason.
        let boundary = RoundBoundary::default();
        for _ in 0..(UNREADABLE_LIMIT - 1) {
            assert!(!boundary.stop(Err(unreachable())).unwrap());
            boundary.begin_round();
        }
        let error = boundary.stop(Err(unreachable())).unwrap_err();
        assert!(unreadable_limit(&error));
        assert!(error.message.contains("cannot be read"));
        assert!(error.message.contains("無法讀取專案儲存"));
    }

    #[test]
    fn stop_reads_and_dir_checks_share_one_limit() {
        let boundary = RoundBoundary::default();
        for _ in 0..(UNREADABLE_LIMIT - 1) {
            assert!(!boundary.stop(Err(unreachable())).unwrap());
            boundary.begin_round();
        }
        assert!(boundary.data_dir(Err(unreachable())).is_err());
    }

    #[test]
    fn gone_stop_read_ends_at_once_and_is_never_rewritten() {
        let boundary = RoundBoundary::default();
        let error = boundary.stop(Err(gone())).unwrap_err();
        assert_eq!(classify_store_error(&error), StoreError::Gone);
        assert_eq!(boundary.unreadable.get(), 0);
        assert!(!unreadable_limit(&error));
        // Even with the counter nearly tripped, gone still passes through.
        for _ in 0..(UNREADABLE_LIMIT - 1) {
            assert!(!boundary.stop(Err(unreachable())).unwrap());
            boundary.begin_round();
        }
        let error = boundary.stop(Err(gone())).unwrap_err();
        assert_eq!(classify_store_error(&error), StoreError::Gone);
    }

    #[test]
    fn default_sleep_propagates_a_gone_stop_read_at_once() {
        use std::sync::Arc;
        let runner = round_runner(Arc::new(|_: &str| Ok(())), None).1;
        let boundary = RoundBoundary::default();
        // The production sleep is 10s (40 polls); the fake clock keeps it
        // instant. The folder vanishes mid-sleep: the first poll ends it.
        let mut polls = 0;
        let mut stopped = || -> Result<bool, WeftonError> {
            polls += 1;
            if polls < 3 { Ok(false) } else { Err(gone()) }
        };
        let error = super::round::wait_interval(
            &runner,
            DEFAULT_INTERVAL_MS,
            &boundary,
            &mut stopped,
            || false,
        )
        .unwrap_err();
        assert_eq!(classify_store_error(&error), StoreError::Gone);
        assert_eq!(polls, 3, "the sleep ends on the first gone poll");
        assert_eq!(boundary.unreadable.get(), 0);
    }

    #[test]
    fn default_sleep_counts_unreachable_once_per_round() {
        use std::sync::Arc;
        let runner = round_runner(Arc::new(|_: &str| Ok(())), None).1;
        let boundary = RoundBoundary::default();
        let polls_per_sleep = DEFAULT_INTERVAL_MS / 250 + 1;
        // Nine full default sleeps with every poll failing: each sleep
        // counts once, so the daemon is still waiting, not tripped.
        let mut polls = 0u64;
        for _ in 0..(UNREADABLE_LIMIT - 1) {
            let mut stopped = || -> Result<bool, WeftonError> {
                polls += 1;
                Err(unreachable())
            };
            assert!(
                !super::round::wait_interval(
                    &runner,
                    DEFAULT_INTERVAL_MS,
                    &boundary,
                    &mut stopped,
                    || false
                )
                .unwrap()
            );
        }
        assert_eq!(boundary.unreadable.get(), UNREADABLE_LIMIT - 1);
        assert_eq!(
            polls,
            u64::from(UNREADABLE_LIMIT - 1) * polls_per_sleep,
            "every poll ran but each sleep counted once"
        );
        // The tenth round trips the limit from inside the sleep.
        let mut stopped = || -> Result<bool, WeftonError> { Err(unreachable()) };
        let error = super::round::wait_interval(
            &runner,
            DEFAULT_INTERVAL_MS,
            &boundary,
            &mut stopped,
            || false,
        )
        .unwrap_err();
        assert!(unreadable_limit(&error));
    }

    #[test]
    fn sleep_recovery_does_not_count_unreachable_twice_in_one_round() {
        use std::sync::Arc;
        let runner = round_runner(Arc::new(|_: &str| Ok(())), None).1;
        let boundary = RoundBoundary::default();
        let mut polls = 0;
        let mut stopped = || {
            polls += 1;
            match polls {
                1 | 3 => Err(unreachable()),
                2 => Ok(false),
                _ => {
                    assert_eq!(
                        boundary.unreadable.get(),
                        0,
                        "the second failure must not count in the same round"
                    );
                    Ok(true)
                }
            }
        };
        assert!(
            super::round::wait_interval(
                &runner,
                DEFAULT_INTERVAL_MS,
                &boundary,
                &mut stopped,
                || false,
            )
            .unwrap()
        );
        assert_eq!(polls, 4);
    }

    #[test]
    fn daemon_sleep_recovers_without_counting_a_second_failure_in_the_round() {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestHost, TestProbe,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use wefton_state_ports::store::{StatePorts, StorePort};
        use wefton_testkit::store::FakeStore;

        struct State {
            store: Arc<FakeStore>,
            ports: Arc<MemState>,
        }
        impl StatePorts for State {
            fn store(&self) -> &dyn StorePort {
                self.store.as_ref()
            }
            fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
                Ok(self.store())
            }
            fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
                self.ports.audit()
            }
            fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
                self.ports.filesystem()
            }
            fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
                self.ports.credentials()
            }
        }
        struct Clock {
            store: Arc<FakeStore>,
            sleeps: AtomicUsize,
        }
        impl wefton_execution_ports::clock::ClockPort for Clock {
            fn now(&self) -> SystemTime {
                UNIX_EPOCH + Duration::from_millis(200_000)
            }
            fn sleep(&self, _: u64) {
                let n = self.sleeps.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(
                    n <= 500,
                    "daemon did not stop at its bounded unreadable limit"
                );
                match n {
                    1 | 3 => self.store.inject_error(unreachable()),
                    2 => self.store.clear_injected(),
                    _ => {}
                }
            }
            fn reconcile_clock(
                &self,
                _: &wefton_contracts::platform_policy_records::OperationClock,
            ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
            {
                Err(unreachable())
            }
        }
        let ports = Arc::new(MemState {
            store: MemStore::default(),
        });
        let store = Arc::new(FakeStore::new());
        let state = Arc::new(State {
            store: store.clone(),
            ports: ports.clone(),
        });
        let clock = Arc::new(Clock {
            store,
            sleeps: AtomicUsize::new(0),
        });
        let runner = crate::runner_svc::runner_service(
            state,
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(TestProbe {
                state: ports,
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        )
        .with_maintenance(Arc::new(|_| Ok(())))
        .with_data_dir_check(Arc::new(|| Ok(())));
        let request = crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: false,
            interval: None,
            grace: None,
            paused: false,
            restart: None,
        };
        let error = crate::runner_svc::run_daemon(&runner, &request).unwrap_err();
        assert!(unreadable_limit(&error), "{error:?}");
        let sleeps = clock.sleeps.load(Ordering::SeqCst);
        assert!(
            sleeps >= 380,
            "the recovered failure was counted twice: {sleeps} sleeps"
        );
    }

    #[test]
    fn unreachable_daemon_waits_through_rounds_until_stopped() {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use wefton_state_ports::store::StorePort;
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let maintenance_calls = Arc::new(AtomicUsize::new(0));
        let maintenance_count = maintenance_calls.clone();
        let checks = Arc::new(AtomicUsize::new(0));
        let check_count = checks.clone();
        let stop_state = state.clone();
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        )
        .with_maintenance(Arc::new(move |_: &str| {
            maintenance_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }))
        .with_data_dir_check(Arc::new(move || {
            // Past the second round a stop is requested, as a person
            // waiting out the blindness would ask for it.
            if check_count.fetch_add(1, Ordering::SeqCst) == 4 {
                stop_state
                    .store
                    .update("runner-control", "p", None, &mut |record| {
                        record
                            .fields
                            .insert("wanted".into(), JsonValue::String("stopped".into()));
                        Ok(None)
                    })
                    .unwrap();
            }
            Err(unreachable())
        }));
        let request = crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: false,
            interval: None,
            grace: None,
            paused: false,
            restart: None,
        };
        crate::runner_svc::run_daemon(&runner, &request).unwrap();
        assert_eq!(
            maintenance_calls.load(Ordering::SeqCst),
            0,
            "no round runs while the folder cannot be reached"
        );
        assert!(
            checks.load(Ordering::SeqCst) >= 5,
            "the daemon waited through rounds instead of tripping the limit"
        );
    }

    #[test]
    fn idle_exit_counts_an_unreachable_folder_and_reports_not_idle() {
        use std::sync::Arc;
        let (_state, runner) = round_runner(Arc::new(|_: &str| Ok(())), None);
        let runner = runner.with_data_dir_check(Arc::new(|| Err(unreachable())));
        let boundary = RoundBoundary::default();
        let mut since = None;
        assert!(
            !super::idle_exit_step(
                &runner,
                &round_request(),
                "p",
                1,
                200_000,
                &boundary,
                &mut since
            )
            .unwrap()
        );
        assert_eq!(boundary.unreadable.get(), 1);
        // The same round does not count twice.
        assert!(
            !super::idle_exit_step(
                &runner,
                &round_request(),
                "p",
                1,
                200_000,
                &boundary,
                &mut since
            )
            .unwrap()
        );
        assert_eq!(boundary.unreadable.get(), 1);
        assert!(since.is_none(), "a blind check starts no idle window");
    }

    #[test]
    fn idle_exit_survives_an_unreachable_verification_round() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (_state, runner) = round_runner(Arc::new(|_: &str| Ok(())), None);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let runner = runner
            .with_idle_exit(crate::runner_svc::idle_exit::IdleExitConfig {
                window_ms: 1,
                stay_resident: false,
            })
            .with_data_dir_check(Arc::new(move || {
                // The idle pre-check passes; the folder goes blind inside
                // the verification round.
                if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(())
                } else {
                    Err(unreachable())
                }
            }));
        let boundary = RoundBoundary::default();
        let mut since = Some(std::time::UNIX_EPOCH);
        assert!(
            !super::idle_exit_step(
                &runner,
                &round_request(),
                "p",
                1,
                200_000,
                &boundary,
                &mut since
            )
            .unwrap()
        );
        assert_eq!(boundary.unreadable.get(), 1);
        assert!(since.is_none(), "a blind round restarts the idle window");
    }

    #[test]
    fn idle_exit_propagates_other_probe_errors() {
        use std::sync::Arc;
        let (state, runner) = round_runner(Arc::new(|_: &str| Ok(())), None);
        state.store.fail_list_for("runner-running");
        let boundary = RoundBoundary::default();
        let mut since = None;
        let error = super::idle_exit_step(
            &runner,
            &round_request(),
            "p",
            1,
            200_000,
            &boundary,
            &mut since,
        )
        .unwrap_err();
        assert_eq!(classify_store_error(&error), StoreError::Other);
        assert_eq!(boundary.unreadable.get(), 0);
    }

    #[cfg(feature = "stall-zero-b")]
    #[test]
    fn sweep_error_leaves_quietly_when_gone_and_waits_when_unreachable() {
        assert!(super::report_sweep_error("p", &gone()));
        assert!(!super::report_sweep_error("p", &unreachable()));
        assert!(!super::report_sweep_error(
            "p",
            &err(ErrorCode::Conflict, "sweep conflict", BTreeMap::new())
        ));
    }

    #[test]
    fn gone_folder_ends_the_daemon_without_finish_writes() {
        gone_daemon_ends_without_finish_writes(Some(std::time::Duration::from_millis(10)));
    }

    #[test]
    fn gone_folder_ends_the_daemon_at_the_default_interval() {
        // The production sleep is 10s; the fake clock keeps it instant.
        gone_daemon_ends_without_finish_writes(None);
    }

    fn gone_daemon_ends_without_finish_writes(interval: Option<std::time::Duration>) {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let maintenance_calls = Arc::new(AtomicUsize::new(0));
        let maintenance_count = maintenance_calls.clone();
        let checks = Arc::new(AtomicUsize::new(0));
        let check_count = checks.clone();
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        )
        .with_maintenance(Arc::new(move |_: &str| {
            maintenance_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }))
        .with_data_dir_check(Arc::new(move || {
            if check_count.fetch_add(1, Ordering::SeqCst) < 2 {
                Ok(())
            } else {
                Err(gone())
            }
        }));
        let request = crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: false,
            interval,
            grace: None,
            paused: false,
            restart: None,
        };
        crate::runner_svc::run_daemon(&runner, &request).unwrap();
        assert_eq!(
            maintenance_calls.load(Ordering::SeqCst),
            1,
            "one round ran, then the gone folder ended the daemon"
        );
        assert!(
            checks.load(Ordering::SeqCst) >= 3,
            "the daemon kept checking until it saw the folder gone"
        );
        // No finish below the gone path: the holder is not released.
        let control = state.store.get_rec("runner-control", "p").unwrap();
        assert!(matches!(
            control.fields.get("holder_pid"),
            Some(JsonValue::Number(_))
        ));
        assert_ne!(control.fields.get("retiring"), Some(&JsonValue::Bool(true)));
        assert!(
            state
                .store
                .coll("runner-audit")
                .values()
                .all(|row| row.fields.get("action")
                    != Some(&JsonValue::String("runner.daemon_stopped".into()))),
            "no stopped audit below the gone path"
        );
    }

    #[test]
    fn gone_folder_skips_the_round_before_any_write() {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let maintenance_calls = Arc::new(AtomicUsize::new(0));
        let maintenance_count = maintenance_calls.clone();
        let hold_calls = Arc::new(AtomicUsize::new(0));
        let hold_count = hold_calls.clone();
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        )
        .with_maintenance(Arc::new(move |_: &str| {
            maintenance_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }))
        .with_holds(Arc::new(move |_| {
            hold_count.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }))
        .with_data_dir_check(Arc::new(|| Err(gone())));
        let request = crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: None,
            grace: None,
            paused: false,
            restart: None,
        };
        let error = super::control::run_one_round(&runner, &request, None).unwrap_err();
        assert_eq!(classify_store_error(&error), StoreError::Gone);
        assert_eq!(maintenance_calls.load(Ordering::SeqCst), 0);
        assert_eq!(hold_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn successful_check_keeps_unreadable_stop_reads_counted() {
        let boundary = RoundBoundary::default();
        assert!(!boundary.stop(Err(unreachable())).unwrap());
        assert!(boundary.data_dir(Ok(())).unwrap());
        boundary.begin_round();
        for _ in 1..(UNREADABLE_LIMIT - 1) {
            assert!(!boundary.stop(Err(unreachable())).unwrap());
            boundary.begin_round();
        }
        assert!(boundary.stop(Err(unreachable())).is_err());
    }

    fn round_runner(
        maintenance: std::sync::Arc<crate::runner_svc::RunnerMaintenance>,
        holds: Option<std::sync::Arc<crate::runner_svc::RunnerHolds>>,
    ) -> (
        std::sync::Arc<super::daemon_timer_fakes::MemState>,
        crate::runner_svc::RunnerService,
    ) {
        use super::daemon_timer_fakes::{
            MemState, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::Arc;
        let state = Arc::new(MemState {
            store: super::daemon_timer_fakes::MemStore::default(),
        });
        let mut runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: std::sync::Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        )
        .with_maintenance(maintenance)
        .with_wake(crate::runner_svc::wake::WakeConfig {
            exe: std::path::PathBuf::from("wefton-fixture-exe"),
            cwd: std::path::PathBuf::from("/work"),
            data_dir: std::path::PathBuf::from("/work"),
            environment: std::collections::BTreeMap::new(),
            actor: "human:test".into(),
            max_concurrent: 8,
            per_runtime: Default::default(),
            max_starts_per_round: 20,
            memory_floor_mb: Some(0),
            turn_timeout_ms: 5_000,
        });
        if let Some(holds) = holds {
            runner = runner.with_holds(holds);
        }
        (state, runner)
    }

    fn round_request() -> crate::runner_svc::RunnerRequest {
        crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: None,
            grace: None,
            paused: false,
            restart: None,
        }
    }

    #[test]
    fn daemon_does_not_count_a_round_fenced_during_maintenance() {
        use std::sync::Arc;
        use wefton_state_ports::store::StorePort;
        for (key, value) in [
            ("wanted", JsonValue::String("stopped".into())),
            ("halt_epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
            (
                "retiring_pid",
                JsonValue::Number(JsonNumber::Unsigned(1000)),
            ),
        ] {
            let (state, runner) = round_runner(Arc::new(|_| Ok(())), None);
            let stop = state.clone();
            let checks = std::sync::atomic::AtomicUsize::new(0);
            let runner = runner
                .with_data_dir_check(Arc::new(move || {
                    assert!(checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16);
                    Ok(())
                }))
                .with_maintenance(Arc::new(move |_| {
                    stop.store.update("runner-control", "p", None, &mut |row| {
                        if key == "retiring_pid" {
                            row.fields.remove("holder_pid");
                        }
                        row.fields.insert(key.into(), value.clone());
                        Ok(None)
                    })?;
                    Ok(())
                }));
            let mut request = round_request();
            request.once = false;
            crate::runner_svc::run_daemon(&runner, &request).unwrap();
            let row = state.store.get_rec("runner-control", "p").unwrap();
            assert_eq!(field_u64(&row, "holder_rounds_done"), Some(0), "{key}");
        }
    }

    #[cfg(feature = "stall-zero-b")]
    #[test]
    fn safety_round_propagates_a_failed_sweep_instead_of_counting_success() {
        use std::sync::Arc;
        let runner = round_runner(
            Arc::new(|_| Ok(())),
            Some(Arc::new(|_| {
                Err(conflict("failed sweep", "sweep_failed", BTreeMap::new()))
            })),
        )
        .1
        .with_dispatch_liveness();
        let error = super::control::run_one_round(&runner, &round_request(), Some((7, 8)))
            .expect_err("a failed sweep must reach the daemon boundary");
        assert_eq!(error.message, "failed sweep");
    }

    #[test]
    fn daemon_exits_cleanly_on_store_write_minimum_without_retrying() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let (state, runner) = round_runner(
            Arc::new(move |_| {
                assert_eq!(
                    count.fetch_add(1, Ordering::SeqCst),
                    0,
                    "runner retried the refusal"
                );
                Err(err(
                    ErrorCode::IoError,
                    "This data was upgraded by wefton 9.9. End this running wefton.",
                    BTreeMap::from([(
                        "reason".into(),
                        JsonValue::String(
                            wefton_foundation::core_error::SCHEMA_WRITE_TOO_NEW.into(),
                        ),
                    )]),
                ))
            }),
            None,
        );
        let mut request = round_request();
        request.once = false;
        crate::runner_svc::run_daemon(&runner, &request).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(state.store.coll("runner-audit").values().all(|row| {
            row.fields.get("action") != Some(&JsonValue::String("runner.round_failed".into()))
        }));
    }

    #[test]
    fn legacy_round_propagates_a_gone_maintenance() {
        use std::sync::Arc;
        let (state, runner) = round_runner(Arc::new(|_: &str| Err(gone())), None);
        let error = super::control::run_legacy_round(&runner, &round_request(), None)
            .expect_err("a gone folder ends the round");
        assert_eq!(classify_store_error(&error), StoreError::Gone, "{error:?}");
        assert!(
            state.store.coll("runner-audit").is_empty(),
            "no maintenance-failed audit is written below a gone folder"
        );
    }

    #[test]
    fn legacy_round_propagates_gone_holds() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Gone in the pass, fine in the later steps (which read holds
        // again): only the pass may end the round here.
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let (_, runner) = round_runner(
            Arc::new(|_: &str| Ok(())),
            Some(Arc::new(move |_| {
                if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(gone())
                } else {
                    Ok(Vec::new())
                }
            })),
        );
        let error = super::control::run_legacy_round(&runner, &round_request(), None)
            .expect_err("gone holds end the round");
        assert_eq!(classify_store_error(&error), StoreError::Gone, "{error:?}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "the round ends in the pass"
        );
    }

    #[test]
    fn legacy_round_propagates_an_unreachable_maintenance() {
        use std::sync::Arc;
        let (state, runner) = round_runner(Arc::new(|_: &str| Err(unreachable())), None);
        let error = super::control::run_legacy_round(&runner, &round_request(), None)
            .expect_err("an unreachable folder ends the round");
        assert_eq!(
            classify_store_error(&error),
            StoreError::Unreachable,
            "{error:?}"
        );
        assert!(
            state.store.coll("runner-audit").is_empty(),
            "no maintenance-failed audit is written while unreachable"
        );
    }

    #[cfg(feature = "stall-zero-b")]
    #[test]
    fn safety_round_propagates_a_gone_data_folder() {
        use std::sync::Arc;
        let runner = round_runner(Arc::new(|_: &str| Err(gone())), None).1;
        let runner = runner.with_dispatch_liveness();
        let error = super::control::run_one_round(&runner, &round_request(), Some((7, 8)))
            .expect_err("a gone folder ends the safety round");
        assert_eq!(classify_store_error(&error), StoreError::Gone, "{error:?}");
    }

    #[cfg(feature = "stall-zero-b")]
    #[test]
    fn safety_round_propagates_an_unreachable_data_folder() {
        use std::sync::Arc;
        let runner = round_runner(Arc::new(|_: &str| Err(unreachable())), None).1;
        let runner = runner.with_dispatch_liveness();
        let error = super::control::run_one_round(&runner, &round_request(), Some((7, 8)))
            .expect_err("an unreachable folder ends the safety round");
        assert_eq!(
            classify_store_error(&error),
            StoreError::Unreachable,
            "{error:?}"
        );
    }

    #[cfg(feature = "stall-zero-b")]
    #[test]
    fn safety_sweep_waits_out_unreachable_and_leaves_when_gone() {
        assert_eq!(super::sweep_due(&Ok(())), super::SweepDue::Proceed);
        assert_eq!(super::sweep_due(&Err(unreachable())), super::SweepDue::Skip);
        assert_eq!(super::sweep_due(&Err(gone())), super::SweepDue::Exit);
    }

    #[test]
    fn unconfirmed_stop_is_said_only_for_a_gone_loop() {
        let stopped: Result<(), WeftonError> = Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "child shutdown unconfirmed".into(),
            details: std::collections::BTreeMap::new(),
        });
        let ok: Result<(), WeftonError> = Ok(());
        let loop_gone: Result<(), WeftonError> = Err(gone());
        let loop_other: Result<(), WeftonError> = Err(unreachable());
        assert!(super::unconfirmed_stop(&loop_gone, &stopped).is_some());
        assert!(super::unconfirmed_stop(&loop_gone, &ok).is_none());
        assert!(super::unconfirmed_stop(&loop_other, &stopped).is_none());
        assert!(super::unconfirmed_stop(&Ok(()), &stopped).is_none());
    }

    #[test]
    fn failed_round_rechecks_the_folder_before_reporting() {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::Arc;
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: std::sync::Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        );
        // A gone error ends at once.
        let boundary = super::RoundBoundary::default();
        assert!(super::finish_failed_round(&boundary, &runner, "p", "human:test", gone()).is_err());
        // An unreachable error counts toward the shared limit and skips
        // the timer, without a round-failed report.
        let boundary = super::RoundBoundary::default();
        assert_eq!(
            super::finish_failed_round(&boundary, &runner, "p", "human:test", unreachable()),
            Ok(false)
        );
        // A generic error with a healthy folder reports and runs the timer.
        let boundary = super::RoundBoundary::default();
        let generic = WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "wake failed".into(),
            details: std::collections::BTreeMap::new(),
        };
        assert_eq!(
            super::finish_failed_round(&boundary, &runner, "p", "human:test", generic),
            Ok(true)
        );
        // A generic error with a folder that vanished mid-round ends at
        // once, with no report.
        let runner = runner.with_data_dir_check(Arc::new(|| Err(gone())));
        let boundary = super::RoundBoundary::default();
        let generic = WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "wake failed".into(),
            details: std::collections::BTreeMap::new(),
        };
        let error =
            super::finish_failed_round(&boundary, &runner, "p", "human:test", generic).unwrap_err();
        assert_eq!(classify_store_error(&error), StoreError::Gone, "{error:?}");
    }

    /// The same round error in two episodes notifies twice —
    /// once per cause until a success changes it — while consecutive
    /// failures of one episode still notify once.
    #[test]
    fn leaselife_w63_failed_round_notifies_anew_after_success() {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::Arc;
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: std::sync::Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        );
        let generic = || WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "wake failed".into(),
            details: std::collections::BTreeMap::new(),
        };
        let boundary = super::RoundBoundary::default();
        // One episode: two consecutive failures of the same error notify
        // once.
        assert_eq!(
            super::finish_failed_round(&boundary, &runner, "p", "human:test", generic()),
            Ok(true)
        );
        assert_eq!(
            super::finish_failed_round(&boundary, &runner, "p", "human:test", generic()),
            Ok(true)
        );
        let escalations = state.store.coll("runner-escalation");
        assert_eq!(escalations.len(), 1, "one episode notifies once");
        // A success ends the episode; the same error notifies anew, under
        // a different key although the clock stands still.
        assert!(
            boundary.round(Ok(())).unwrap().is_none(),
            "a success reports nothing"
        );
        assert_eq!(
            super::finish_failed_round(&boundary, &runner, "p", "human:test", generic()),
            Ok(true)
        );
        let escalations = state.store.coll("runner-escalation");
        assert_eq!(escalations.len(), 2, "the new episode notifies anew");
        let mut ids: Vec<&str> = escalations.keys().map(String::as_str).collect();
        ids.sort_unstable();
        assert_ne!(ids[0], ids[1]);
        assert!(
            ids.iter().all(|id| id.contains("runner-round-failed:")),
            "both rows are round failures: {ids:?}"
        );
        let (pending, _) = wefton_state_ports::leader_inbox::peek(&state.store, "p");
        assert_eq!(
            pending
                .iter()
                .filter(|notice| notice.kind == "runner_round_failed")
                .count(),
            2,
            "the leader hears both episodes"
        );
    }

    fn fail(message: &str) -> WeftonError {
        WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: message.into(),
            details: std::collections::BTreeMap::new(),
        }
    }

    fn live_tree() -> wefton_contracts::platform_tree_records::ProcessTreeIdentity {
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
        wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: Some("p".into()),
            },
            reason_code: "test".into(),
            tree_id: "tree".into(),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 4242,
            root_start_identity: "start".into(),
            supervision_ref: "supervision".into(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "evidence".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "backend".into(),
            launch_version_ref: "launch".into(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        }
    }

    /// A child that closes cleanly the normal way, recording the pids.
    struct ClosingProcess {
        closes: std::sync::Mutex<Vec<u32>>,
    }

    impl wefton_execution_ports::process::ProcessPort for ClosingProcess {
        fn wait_exit(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
            Err(fail("unavailable"))
        }
        fn spawn_detached(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>
        {
            Err(fail("unavailable"))
        }
        fn spawn(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
            Err(fail("unavailable"))
        }
        fn check_fresh_identity(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            Err(fail("unavailable"))
        }
        fn sample_activity(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(fail("unavailable"))
        }
        fn close_tree(
            &self,
            request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            use wefton_contracts::platform_tree_records::TreeCloseStatus;
            self.closes.lock().unwrap().push(request.tree.root_pid);
            Ok(wefton_contracts::platform_tree_records::TreeCloseResult {
                interface_revision: "1".into(),
                schema_version: 1,
                request_id: "request".into(),
                scope: request.tree.scope.clone(),
                reason_code: "runner_stop".into(),
                status: TreeCloseStatus::VerifiedDead,
                tree_id: "tree".into(),
                verified_scopes: Vec::new(),
                unconfirmed_scopes: Vec::new(),
                exit_code: Some(0),
                signal: None,
                pending_operation_id: None,
            })
        }
    }

    #[test]
    fn gone_daemon_stops_a_running_turn_by_the_normal_stop() {
        gone_daemon_stops_a_running_turn(Some(Duration::from_millis(10)));
    }

    #[test]
    fn gone_daemon_stops_a_running_turn_at_the_default_interval() {
        gone_daemon_stops_a_running_turn(None);
    }

    fn gone_daemon_stops_a_running_turn(interval: Option<Duration>) {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::Arc;
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let process = Arc::new(ClosingProcess {
            closes: std::sync::Mutex::new(Vec::new()),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: std::sync::Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            process.clone(),
        )
        .with_data_dir_check(Arc::new(|| Err(gone())))
        .with_maintenance(Arc::new(|_: &str| Ok(())))
        .with_idle_exit(crate::runner_svc::idle_exit::IdleExitConfig {
            window_ms: 10_000,
            stay_resident: true,
        });
        // A running turn: listed, not exited.
        runner.wake_trees.lock().unwrap().push((live_tree(), false));
        let request = crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: false,
            interval,
            grace: None,
            paused: false,
            restart: None,
        };
        super::run_daemon(&runner, &request).unwrap();
        assert_eq!(*process.closes.lock().unwrap(), vec![4242]);
        assert!(
            runner.stopping.load(std::sync::atomic::Ordering::SeqCst),
            "the normal stop marks the runner stopping"
        );
    }

    #[test]
    fn daemon_loop_skips_the_timer_when_the_round_does_not_run() {
        use std::sync::{Arc, Mutex};
        struct Counting(Arc<Mutex<usize>>);
        impl crate::runner_svc::RoundTimer for Counting {
            fn tick(&mut self) {
                *self.0.lock().unwrap() += 1;
            }
            fn settle(&mut self) {}
        }
        let ticks = Arc::new(Mutex::new(0));
        let timer: Box<dyn crate::runner_svc::RoundTimer> = Box::new(Counting(ticks.clone()));
        let timer = Mutex::new(timer);
        let mut stopped = || Ok(false);
        // The round was skipped (an unreachable folder): nothing ran.
        let mut round = || Ok(false);
        let mut wait = || Ok(true);
        let mut idle_exit = || Ok(true);
        super::daemon_loop(
            Some(&timer),
            &mut stopped,
            &mut round,
            &mut wait,
            &mut idle_exit,
        )
        .unwrap();
        assert_eq!(
            *ticks.lock().unwrap(),
            0,
            "no timer while the round is skipped"
        );
        // A round that ran ticks once.
        let mut round = || Ok(true);
        super::daemon_loop(
            Some(&timer),
            &mut stopped,
            &mut round,
            &mut wait,
            &mut idle_exit,
        )
        .unwrap();
        assert_eq!(*ticks.lock().unwrap(), 1, "a round that ran ticks");
    }
}

/// Print a failed round and tell the leader once for each cause.
fn report_write_refusal(project: &str, error: &WeftonError) {
    let clean = wefton_foundation::redact::scrub_secrets(
        &error.message,
        &wefton_foundation::redact::held_value_registry(),
    );
    wefton_foundation::eprintln_clean!("wefton runner {project}: {clean}");
}

fn report_round_failure(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    error: &WeftonError,
    episode: &str,
) {
    let clean_error = wefton_foundation::redact::scrub_secrets(
        &error.message,
        &wefton_foundation::redact::held_value_registry(),
    );
    wefton_foundation::eprintln_clean!(
        "wefton runner {project_id}: round failed, will try again / 這一輪失敗，稍後重試: {}",
        clean_error
    );
    let digest = wefton_foundation::sha256_hex::sha256_hex(error.message.as_bytes());
    let at_ms = now_ms(runner, project_id).unwrap_or(0);
    let told = queue_leader_notice(
        runner,
        project_id,
        "runner.round_failed",
        actor,
        "runner_round_failed",
        BTreeMap::new(),
        wefton_state_ports::leader_inbox::Notice {
            id: format!("runner-round-failed:{digest:.32}:{episode}"),
            kind: "runner_round_failed".to_string(),
            agent: "system:runner".to_string(),
            text: format!(
                "a runner round failed and will be tried again: {} / 執行器有一輪失敗，稍後會重試：{}",
                clean_error, clean_error
            ),
            at_ms,
        },
    );
    if told.is_err() {
        wefton_foundation::eprintln_clean!(
            "runner round notice not written / 執行器失敗通知未寫入"
        );
    }
}

type Step<'a, T> = &'a mut dyn FnMut() -> Result<T, WeftonError>;

/// After a failed round the folder is re-checked: a folder that vanished
/// mid-round ends the daemon at once instead of after a report and a
/// backoff, and an unreachable folder counts toward the shared unreadable
/// limit without running the timer. Returns whether the round ran (for
/// the timer): a skipped round reports false.
fn finish_failed_round(
    boundary: &RoundBoundary,
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    error: WeftonError,
) -> Result<bool, WeftonError> {
    match super::classify_store_error(&error) {
        super::StoreError::Gone | super::StoreError::WriteRefused => return Err(error),
        // Tagged by the round itself: count it like an edge check and
        // skip the timer.
        super::StoreError::Unreachable => return boundary.data_dir(Err(error)).map(|_| false),
        super::StoreError::Other => {}
    }
    match check_data_dir(runner) {
        Ok(()) => {}
        Err(check) => match super::classify_store_error(&check) {
            super::StoreError::Gone | super::StoreError::WriteRefused => return Err(check),
            super::StoreError::Unreachable | super::StoreError::Other => {
                return boundary.data_dir(Err(check)).map(|_| false);
            }
        },
    }
    let now = now_ms(runner, project_id).unwrap_or(0);
    boundary.begin_failure_episode(now);
    if let Some(error) = boundary.round(Err(error))? {
        report_round_failure(runner, project_id, actor, &error, &boundary.episode_tag());
    }
    Ok(true)
}

/// When the loop ends because the folder is gone, an unconfirmed child
/// stop is said, not lost: returns the stop error to report, if any.
fn unconfirmed_stop<'a, T>(
    result: &'a Result<T, WeftonError>,
    closed: &'a Result<(), WeftonError>,
) -> Option<&'a WeftonError> {
    match (result, closed) {
        (Err(loop_error), Err(stop_error))
            if matches!(
                super::classify_store_error(loop_error),
                super::StoreError::Gone | super::StoreError::WriteRefused
            ) =>
        {
            Some(stop_error)
        }
        _ => None,
    }
}

/// End the children and retire the holder on every non-idle exit, saying
/// how it ended: a person's stop stays silent, any other ordered end too.
fn finish_daemon_stopped(
    runner: &RunnerService,
    request: &crate::runner_svc::RunnerRequest,
    project_id: &str,
    pid: u32,
    process_started_at: Option<u64>,
) -> Result<(), WeftonError> {
    let children = super::wake::close_children(runner);
    let end = if super::control_record::intentionally_stopped(runner._state.store(), project_id)
        .unwrap_or(false)
    {
        super::control_record::HolderEnd::PersonStopped
    } else {
        super::control_record::HolderEnd::Orderly
    };
    let retired = super::control_record::retire_holder(
        runner,
        project_id,
        pid,
        process_started_at,
        Some(end),
    );
    children.and(retired)?;
    record_audit(
        runner,
        &request.actor,
        "runner.daemon_stopped",
        project_id,
        BTreeMap::new(),
    )?;
    Ok(())
}

/// One fallible read of the idle exit: a gone folder ends at once, an
/// unreachable one counts toward the shared limit like a skipped round and
/// reports not-idle (`None`), and anything else behaves as before.
fn idle_read<T>(
    boundary: &RoundBoundary,
    step: Result<T, WeftonError>,
) -> Result<Option<T>, WeftonError> {
    match step {
        Ok(value) => Ok(Some(value)),
        Err(error) => match super::classify_store_error(&error) {
            super::StoreError::Gone | super::StoreError::WriteRefused => Err(error),
            super::StoreError::Unreachable => boundary.data_dir(Err(error)).map(|_| None),
            super::StoreError::Other => Err(error),
        },
    }
}

/// Verify the idle window with a final round before attempting handover.
fn idle_exit_step(
    runner: &RunnerService,
    request: &crate::runner_svc::RunnerRequest,
    project_id: &str,
    pid: u32,
    daemon_started: u64,
    boundary: &RoundBoundary,
    idle_since: &mut Option<SystemTime>,
) -> Result<bool, WeftonError> {
    // Before anything: a gone folder ends the daemon even from the idle
    // check; a folder blind for the moment is not idle, just waited out,
    // counting toward the shared limit at most once per round.
    if !boundary.data_dir(check_data_dir(runner))? {
        return Ok(false);
    }
    let config = super::idle_exit::idle_config_of(runner);
    if config.stay_resident {
        return Ok(false);
    }
    if idle_read(
        boundary,
        super::idle_exit::daemon_has_work(runner, project_id),
    )?
    .is_none_or(|work| work)
    {
        *idle_since = None;
        return Ok(false);
    }
    let now = runner._clock.now();
    let since = *idle_since.get_or_insert(now);
    if now.duration_since(since).unwrap_or_default().as_millis() < u128::from(config.window_ms) {
        return Ok(false);
    }
    if idle_read(
        boundary,
        run_one_round(runner, request, Some((pid, daemon_started))),
    )?
    .is_none()
    {
        *idle_since = None;
        return Ok(false);
    }
    if idle_read(
        boundary,
        super::idle_exit::daemon_has_work(runner, project_id),
    )?
    .is_none_or(|work| work)
    {
        *idle_since = None;
        return Ok(false);
    }
    let process_started_at = query_process_started_at(runner, pid)?;
    boundary.idle_stop_attempted.set(true);
    let exit = idle_release_or_exit(
        runner,
        request,
        project_id,
        pid,
        process_started_at,
        config.window_ms,
        idle_since,
    );
    if matches!(exit, Ok(false)) {
        boundary.idle_stop_attempted.set(false);
    }
    exit
}

fn idle_release_or_exit(
    runner: &RunnerService,
    request: &crate::runner_svc::RunnerRequest,
    project_id: &str,
    pid: u32,
    process_started_at: Option<u64>,
    window_ms: u64,
    idle_since: &mut Option<SystemTime>,
) -> Result<bool, WeftonError> {
    super::wake::stop_children(runner, project_id)?;
    let exited = super::control_record::release_if_idle(
        runner,
        project_id,
        pid,
        process_started_at,
        window_ms,
    )?;
    if !exited {
        *idle_since = None;
    }
    record_audit(
        runner,
        &request.actor,
        if exited {
            "runner.daemon_idle_exit"
        } else {
            "runner.daemon_idle_continued"
        },
        project_id,
        BTreeMap::from([(
            "idle_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(window_ms)),
        )]),
    )?;
    Ok(exited)
}

fn daemon_loop(
    timer: Option<&std::sync::Mutex<Box<dyn RoundTimer>>>,
    stopped: Step<'_, bool>,
    round: Step<'_, bool>,
    wait: Step<'_, bool>,
    idle_exit: Step<'_, bool>,
) -> Result<(), WeftonError> {
    let with_timer = |work: &mut dyn FnMut(&mut dyn RoundTimer)| {
        if let Some(timer) = timer {
            let mut timer = timer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            work(&mut **timer);
        }
    };
    let result = (|| loop {
        if stopped()? {
            return Ok(());
        }
        // A skipped round (an unreachable folder) runs no timer: the
        // round reports whether it ran.
        if round()? {
            with_timer(&mut |timer| timer.tick());
        }
        if idle_exit()? {
            return Ok(());
        }
        if wait()? {
            return Ok(());
        }
    })();
    with_timer(&mut |timer| timer.settle());
    result
}

pub(super) fn prepare_launch(
    runner: &RunnerService,
    project: &str,
) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
    self_pid(runner, project)?;
    runner._state.verify_write_format()?;
    runner._host.daemon_spawn_request(project)
}

pub(super) fn start_runner_impl(
    runner: &crate::runner_svc::RunnerService,
    request: &crate::runner_svc::RunnerRequest,
) -> Result<crate::runner_svc::DaemonRecord, wefton_foundation::core_error::WeftonError> {
    // Who may start is asked before anything about a running daemon is said.
    super::control::authorize_runner(runner, &request.project_id, &request.actor, true)?;
    let _start = runner._host.acquire_runner_start()?;
    let epoch = super::control_record::launch_epoch(runner, &request.project_id)?;
    let launch = prepare_launch(runner, &request.project_id)?;
    match spawn_runner_child(runner, request, launch, epoch)
        .map_err(|error| super::stopped_after_start_timeout(runner, &request.project_id, error))?
    {
        SpawnOutcome::Started { record, .. } => Ok(record),
        SpawnOutcome::UnitAlreadyRunning { pid } => {
            Err(super::control_record::already_running(pid))
        }
    }
}

/// Wait (bounded) for a live holder after a unit start: "started" is said
/// only when the daemon that lives holds the project. Returns the live
/// holder's pid, or `None` when nobody holds after the wait.
pub(super) fn wait_live_holder(
    runner: &RunnerService,
    project_id: &str,
    own_pid: u32,
) -> Result<Option<u32>, WeftonError> {
    let live_now = || {
        super::control_record::daemon_status(runner, project_id).map(|status| {
            status
                .filter(|daemon| daemon.alive)
                .map(|daemon| daemon.pid)
        })
    };
    for _ in 0..200 {
        if let Some(pid) = live_now()? {
            return Ok(Some(pid));
        }
        // Our own child is gone and nobody holds: no waiting out the rest.
        if !pid_alive(runner, own_pid)? {
            return live_now();
        }
        runner._clock.sleep(50);
    }
    live_now()
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../tests/it/common/runner_svc_fakes.rs"]
pub(crate) mod daemon_timer_fakes;

#[cfg(test)]
mod timer_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Counting(Arc<Mutex<Vec<&'static str>>>);
    impl RoundTimer for Counting {
        fn tick(&mut self) {
            self.0.lock().unwrap().push("tick");
        }
        fn settle(&mut self) {
            self.0.lock().unwrap().push("settle");
        }
    }

    fn timer(log: &Arc<Mutex<Vec<&'static str>>>) -> Mutex<Box<dyn RoundTimer>> {
        Mutex::new(Box::new(Counting(log.clone())))
    }

    #[test]
    fn built_runner_supplies_timer_to_daemon_loop() {
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state,
                always_dead: false,
            }),
            Arc::new(TestHost { available: false }),
            Arc::new(NoProcess),
        );
        let log = Arc::new(Mutex::new(Vec::new()));
        let runner = crate::runner_svc::with_round_timer(runner, Box::new(Counting(log.clone())));
        daemon_loop(
            runner._timer.as_deref(),
            &mut || Ok(false),
            &mut || Ok(true),
            &mut || Ok(true),
            &mut || Ok(false),
        )
        .unwrap();
        assert_eq!(*log.lock().unwrap(), ["tick", "settle"]);
    }

    struct MaintenanceAdapter {
        passes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl RoundTimer for MaintenanceAdapter {
        fn tick(&mut self) {
            use std::sync::atomic::Ordering;
            self.passes.fetch_add(1, Ordering::SeqCst);
        }
        fn settle(&mut self) {}
    }
    #[test]
    fn daemon_loop_ticks_built_maintenance_timer() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let clock = Arc::new(Mutex::new(std::time::UNIX_EPOCH));
        let passes = Arc::new(AtomicUsize::new(0));
        // The daemon drives the round timer once per round; the real
        // maintenance timer's own policy is pinned in the maintenance
        // crate, so this adapter only counts the ticks the loop performs.
        // (A direct dependency on the maintenance crate here would cycle
        // through its normal dependency on this crate.)
        let timer = MaintenanceAdapter {
            passes: passes.clone(),
        };
        use super::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state,
                always_dead: false,
            }),
            Arc::new(TestHost { available: false }),
            Arc::new(NoProcess),
        );
        let runner = crate::runner_svc::with_round_timer(runner, Box::new(timer));
        daemon_loop(
            runner._timer.as_deref(),
            &mut || Ok(false),
            &mut || {
                *clock.lock().unwrap() += std::time::Duration::from_secs(3600);
                Ok(true)
            },
            &mut || Ok(true),
            &mut || Ok(false),
        )
        .unwrap();
        assert_eq!(passes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a11_daemon_ticks_the_timer_after_every_round_and_settles_at_the_end() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let timer = timer(&log);
        let rounds = Mutex::new(0);
        daemon_loop(
            Some(&timer),
            &mut || Ok(false),
            &mut || {
                *rounds.lock().unwrap() += 1;
                log.lock().unwrap().push("round");
                Ok(true)
            },
            &mut || Ok(*rounds.lock().unwrap() == 3),
            &mut || Ok(false),
        )
        .unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            ["round", "tick", "round", "tick", "round", "tick", "settle"]
        );

        let failed = Arc::new(Mutex::new(Vec::new()));
        let timer = self::timer(&failed);
        let error = daemon_loop(
            Some(&timer),
            &mut || Ok(false),
            &mut || Err(err(ErrorCode::Unsupported, "round failed", BTreeMap::new())),
            &mut || Ok(false),
            &mut || Ok(false),
        )
        .unwrap_err();
        assert_eq!(error.message, "round failed");
        assert_eq!(*failed.lock().unwrap(), ["settle"]);
        daemon_loop(
            None,
            &mut || Ok(true),
            &mut || unreachable!(),
            &mut || unreachable!(),
            &mut || unreachable!(),
        )
        .unwrap();
    }

    #[test]
    fn idle_exit_step_true_ends_the_loop_between_round_and_wait() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let timer = timer(&log);
        let mut exited = false;
        daemon_loop(
            Some(&timer),
            &mut || Ok(false),
            &mut || {
                log.lock().unwrap().push("round");
                Ok(true)
            },
            &mut || {
                exited = true;
                Ok(true)
            },
            &mut || Ok(true),
        )
        .unwrap();
        assert!(!exited, "idle exit skips the wait");
        assert_eq!(*log.lock().unwrap(), ["round", "tick", "settle"]);
    }
}

#[cfg(test)]
mod idle_step_tests {
    use super::super::idle_exit::{IdleExitConfig, daemon_has_work};
    use super::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
    };
    use super::{daemon_loop, finish_daemon_stopped, idle_exit_step};
    use std::sync::{Arc, Mutex};
    use wefton_execution_ports::clock::ClockPort;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::{InsertRecord, StorePort};

    struct AdvClock {
        ms: Mutex<u64>,
    }

    impl AdvClock {
        fn set(&self, ms: u64) {
            *self.ms.lock().unwrap() = ms;
        }
    }

    impl ClockPort for AdvClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(*self.ms.lock().unwrap())
        }

        fn sleep(&self, _ms: u64) {}

        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "unavailable".into(),
                details: std::collections::BTreeMap::new(),
            })
        }
    }

    struct Fixture {
        state: Arc<MemState>,
        runner: crate::runner_svc::RunnerService,
        clock: Arc<AdvClock>,
    }

    fn request() -> crate::runner_svc::RunnerRequest {
        crate::runner_svc::RunnerRequest {
            project_id: "p".to_string(),
            actor: "a".to_string(),
            once: false,
            interval: Some(std::time::Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        }
    }

    fn fixture(idle: IdleExitConfig, maintenance: Arc<super::RunnerMaintenance>) -> Fixture {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(200_000),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: false }),
            Arc::new(NoProcess),
        )
        .with_maintenance(maintenance)
        .with_idle_exit(idle);
        Fixture {
            state,
            runner,
            clock,
        }
    }

    fn short_window() -> IdleExitConfig {
        IdleExitConfig {
            window_ms: 1_000,
            stay_resident: false,
        }
    }

    fn insert_row(store: &MemStore, collection: &str, id: &str, project: &str) {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.to_string(),
                    fields: std::collections::BTreeMap::from([(
                        "project_id".to_string(),
                        JsonValue::String(project.to_string()),
                    )]),
                },
            )
            .unwrap();
    }

    #[test]
    fn quiet_probe_starts_window_but_does_not_exit() {
        let fixture = fixture(short_window(), Arc::new(|_: &str| Ok(())));
        let mut since = None;
        let exited = idle_exit_step(
            &fixture.runner,
            &request(),
            "p",
            1,
            200_000,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(!exited);
        assert!(since.is_some());
    }

    #[test]
    fn running_row_blocks_exit_even_past_window() {
        let fixture = fixture(short_window(), Arc::new(|_: &str| Ok(())));
        insert_row(&fixture.state.store, "runner-running", "r1", "p");
        fixture.clock.set(200_000 + 60_000);
        let mut since = None;
        let exited = idle_exit_step(
            &fixture.runner,
            &request(),
            "p",
            1,
            200_000,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(!exited);
        assert!(since.is_none());
    }

    #[test]
    fn waiting_row_blocks_exit_even_past_window() {
        let fixture = fixture(short_window(), Arc::new(|_: &str| Ok(())));
        insert_row(
            &fixture.state.store,
            super::super::wake::WAITING_COLLECTION,
            "p:a1",
            "p",
        );
        fixture.clock.set(200_000 + 60_000);
        let mut since = None;
        let exited = idle_exit_step(
            &fixture.runner,
            &request(),
            "p",
            1,
            200_000,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(!exited);
    }

    #[test]
    fn quiet_past_window_runs_a_verification_round_then_exits() {
        let rounds = Arc::new(Mutex::new(0u32));
        let count = rounds.clone();
        let fixture = fixture(
            short_window(),
            Arc::new(move |_: &str| {
                *count.lock().unwrap() += 1;
                Ok(())
            }),
        );
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(200_000));
        fixture.clock.set(200_000 + 60_000);
        let exited = idle_exit_step(
            &fixture.runner,
            &request(),
            "p",
            1,
            200_000,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(exited);
        assert_eq!(*rounds.lock().unwrap(), 1);
        let audit = fixture.state.store.coll("runner-audit");
        assert!(
            audit.values().any(|row| row.fields.get("action")
                == Some(&JsonValue::String("runner.daemon_idle_exit".into()))),
            "idle exit is audited"
        );
    }

    #[test]
    fn raced_work_found_by_verification_prevents_exit() {
        let state_for_round = Arc::new(MemState {
            store: MemStore::default(),
        });
        let seed = state_for_round.clone();
        let fixture = {
            let clock = Arc::new(AdvClock {
                ms: Mutex::new(200_000 + 60_000),
            });
            let runner = crate::runner_svc::runner_service(
                state_for_round.clone(),
                Arc::new(NoBackend),
                Arc::new(NoSessions),
                clock.clone(),
                Arc::new(TestProbe {
                    state: state_for_round.clone(),
                    always_dead: true,
                }),
                Arc::new(TestHost { available: false }),
                Arc::new(NoProcess),
            )
            .with_maintenance(Arc::new(move |_: &str| {
                insert_row(
                    &seed.store,
                    super::super::wake::WAITING_COLLECTION,
                    "p:a1",
                    "p",
                );
                Ok(())
            }))
            .with_idle_exit(short_window());
            Fixture {
                state: state_for_round,
                runner,
                clock,
            }
        };
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(200_000));
        let exited = idle_exit_step(
            &fixture.runner,
            &request(),
            "p",
            1,
            200_000,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(
            !exited,
            "work raced in during verification is served, not lost"
        );
        assert!(
            daemon_has_work(&fixture.runner, "p").unwrap(),
            "the raced waiting row is still queued after the prevented exit"
        );
    }

    #[test]
    fn stay_resident_never_exits() {
        let fixture = fixture(
            IdleExitConfig {
                window_ms: 1,
                stay_resident: true,
            },
            Arc::new(|_: &str| panic!("no round runs while resident")),
        );
        fixture.clock.set(200_000 + 3_600_000);
        let mut since = None;
        let exited = idle_exit_step(
            &fixture.runner,
            &request(),
            "p",
            1,
            200_000,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(!exited);
    }

    #[test]
    fn fixed_clock_never_believes_idle_has_passed() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let runner = crate::runner_svc::runner_service(
            state,
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: Arc::new(MemState {
                    store: MemStore::default(),
                }),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: Arc::new(MemState {
                    store: MemStore::default(),
                }),
                always_dead: true,
            }),
            Arc::new(TestHost { available: false }),
            Arc::new(NoProcess),
        )
        .with_maintenance(Arc::new(|_: &str| Ok(()))
            as Arc<dyn Fn(&str) -> Result<(), WeftonError> + Send + Sync>)
        .with_idle_exit(short_window());
        let mut since = None;
        for _ in 0..3 {
            assert!(
                !idle_exit_step(
                    &runner,
                    &request(),
                    "p",
                    1,
                    0,
                    &super::RoundBoundary::default(),
                    &mut since
                )
                .unwrap()
            );
        }
    }

    #[test]
    fn stopped_finish_gives_up_only_its_own_holder() {
        use wefton_foundation::core_error::JsonNumber;
        let fixture = fixture(short_window(), Arc::new(|_: &str| Ok(())));
        let seed_holder = |pid: u64| {
            fixture.state.store.put(
                "runner-control",
                wefton_state_ports::store::StoredRecord {
                    id: "p".into(),
                    version: 7,
                    fields: std::collections::BTreeMap::from([
                        ("wanted".to_string(), JsonValue::String("run".into())),
                        (
                            "epoch".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(7)),
                        ),
                        (
                            "holder_pid".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(pid)),
                        ),
                        (
                            "holder_started_ms".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(10_000)),
                        ),
                    ]),
                },
            );
        };
        seed_holder(1);
        finish_daemon_stopped(&fixture.runner, &request(), "p", 1, Some(10_000)).unwrap();
        let control = fixture
            .state
            .store
            .get_rec("runner-control", "p")
            .expect("control record survives");
        assert_eq!(
            control.fields.get("holder_pid"),
            Some(&JsonValue::Null),
            "a stopped finish gives its holder up"
        );
        // A fresh holder is never released by this daemon's finish.
        seed_holder(999);
        finish_daemon_stopped(&fixture.runner, &request(), "p", 1, Some(10_000)).unwrap();
        let control = fixture
            .state
            .store
            .get_rec("runner-control", "p")
            .expect("control record survives");
        assert_eq!(
            control.fields.get("holder_pid"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(999))),
            "a fresh holder survives another daemon's finish"
        );
    }

    #[test]
    fn leaselife_r5_unpromoted_pass_blocks_exit_between_reminders() {
        use wefton_foundation::core_error::JsonNumber;
        let seed = |store: &MemStore, extra: Vec<(String, JsonValue)>| {
            let mut fields = std::collections::BTreeMap::from([
                ("projectId".to_string(), JsonValue::String("p".into())),
                ("state".to_string(), JsonValue::String("REPORTED".into())),
                (
                    "reportRevision".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                ("assignee".to_string(), JsonValue::String("worker_w".into())),
                (
                    "updatedAt".to_string(),
                    JsonValue::String("1970-01-01T00:00:00.000Z".into()),
                ),
                (
                    "reviews".to_string(),
                    JsonValue::Array(vec![JsonValue::Object(std::collections::BTreeMap::from([
                        (
                            "reviewerAgentId".to_string(),
                            JsonValue::String("reviewer_r".into()),
                        ),
                        (
                            "reportRevision".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("verdict".to_string(), JsonValue::String("PASS".into())),
                    ]))]),
                ),
            ]);
            fields.extend(extra);
            store.put(
                "tasks",
                wefton_state_ports::store::StoredRecord {
                    id: "task_pass".into(),
                    version: 1,
                    fields,
                },
            );
        };
        // The clock starts at 200 s; the PASS is minutes old, so its first
        // reminder (30 min) is still outstanding: the runner stays.
        let live = fixture(short_window(), Arc::new(|_: &str| Ok(())));
        seed(&live.state.store, vec![]);
        assert!(
            daemon_has_work(&live.runner, "p").unwrap(),
            "a young unpromoted PASS is work until its reminder fires"
        );
        live.clock.set(31 * 60_000);
        live.state.store.put(
            "runner-alerts",
            wefton_state_ports::store::StoredRecord {
                id: "unpromoted_pass:task_pass:1:30".into(),
                version: 1,
                fields: Default::default(),
            },
        );
        assert!(
            daemon_has_work(&live.runner, "p").unwrap(),
            "minute 270 is still owed"
        );
        // Promoted already: no reminder outstanding, no work.
        let done = fixture(short_window(), Arc::new(|_: &str| Ok(())));
        seed(
            &done.state.store,
            vec![(
                "integratedBatch".to_string(),
                JsonValue::String("batch_done".into()),
            )],
        );
        assert!(
            !daemon_has_work(&done.runner, "p").unwrap(),
            "a promoted task is no timer work"
        );
    }

    #[test]
    fn idle_daemon_loop_serves_then_exits_without_wait() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let mut calls = 0u32;
        daemon_loop(
            None,
            &mut || Ok(false),
            &mut || {
                seen.lock().unwrap().push("round");
                Ok(true)
            },
            &mut || {
                seen.lock().unwrap().push("wait");
                Ok(false)
            },
            &mut || {
                calls += 1;
                Ok(calls >= 2)
            },
        )
        .unwrap();
        assert_eq!(*log.lock().unwrap(), ["round", "wait", "round"]);
    }
}
#[cfg(test)]
pub(super) mod review_probe_tests {
    use super::super::idle_exit::IdleExitConfig;
    use super::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoSessions, TestHost, TestProbe,
    };
    use super::{idle_exit_step, run_one_round};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use wefton_contracts::platform_records::PlatformDeadline;
    use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
    use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessSpawnRequest};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
    use wefton_state_ports::store::StoredRecord;

    const T0: u64 = 200_000;

    fn fail(message: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: message.into(),
            details: BTreeMap::new(),
        }
    }

    struct AdvClock {
        ms: Mutex<u64>,
    }

    impl AdvClock {
        fn set(&self, ms: u64) {
            *self.ms.lock().unwrap() = ms;
        }
    }

    impl wefton_execution_ports::clock::ClockPort for AdvClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(*self.ms.lock().unwrap())
        }
        fn sleep(&self, _ms: u64) {}
        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(fail("unavailable"))
        }
    }

    pub(in crate::runner_svc) fn tree() -> ProcessTreeIdentity {
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
        ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: Some("p".into()),
            },
            reason_code: "test".into(),
            tree_id: "tree".into(),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 4242,
            root_start_identity: "start".into(),
            supervision_ref: "supervision".into(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "evidence".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "backend".into(),
            launch_version_ref: "launch".into(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        }
    }

    /// A turn child that starts and exits at once with status 0.
    struct ExitingProcess {
        spawns: AtomicUsize,
    }

    impl wefton_execution_ports::process::ProcessPort for ExitingProcess {
        fn wait_exit(
            &self,
            _tree: &ProcessTreeIdentity,
            _deadline: &PlatformDeadline,
        ) -> Result<Option<ChildExit>, WeftonError> {
            Ok(Some(ChildExit {
                exit_code: Some(0),
                signal: None,
            }))
        }
        fn spawn_detached(
            &self,
            _request: &ProcessSpawnRequest,
        ) -> Result<ProcessTreeIdentity, WeftonError> {
            Err(fail("spawn_detached unavailable"))
        }
        fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
            self.spawns.fetch_add(1, Ordering::SeqCst);
            Ok(ChildHandle {
                tree: tree(),
                stdin: Box::new(std::io::sink()),
                stdout: Box::new(std::io::empty()),
                stderr: Box::new(std::io::empty()),
            })
        }
        fn check_fresh_identity(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            Err(fail("unavailable"))
        }
        fn sample_activity(
            &self,
            _tree: &ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(fail("unavailable"))
        }
        fn close_tree(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            Err(fail("unavailable"))
        }
    }

    fn put(store: &MemStore, collection: &str, id: &str, pairs: &[(&str, JsonValue)]) {
        store.put(
            collection,
            StoredRecord {
                id: id.into(),
                version: 1,
                fields: pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), v.clone()))
                    .collect(),
            },
        );
    }

    fn s(text: &str) -> JsonValue {
        JsonValue::String(text.into())
    }

    fn seed_agent(store: &MemStore) {
        put(
            store,
            "agents",
            "agent_a",
            &[("projectId", s("p")), ("runtimePluginId", s("runtime_a"))],
        );
    }

    fn seed_message(store: &MemStore, id: &str) {
        let body = JsonValue::Object(BTreeMap::from([("text".to_string(), s("do the thing"))]));
        put(
            store,
            "messages",
            id,
            &[
                ("project_id", s("p")),
                ("message_id", s(id)),
                ("delivery_state", s("QUEUED")),
                ("from", s("human:test")),
                ("to", s("agent_a")),
                ("type", s("TASK_ASSIGN")),
                ("body", body),
                ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
    }

    fn request(once: bool) -> crate::runner_svc::RunnerRequest {
        crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once,
            interval: Some(std::time::Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        }
    }

    fn runner(
        state: &Arc<MemState>,
        clock: &Arc<AdvClock>,
        process: &Arc<ExitingProcess>,
        holds: Option<Arc<crate::runner_svc::RunnerHolds>>,
    ) -> crate::runner_svc::RunnerService {
        let service = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: false }),
            process.clone(),
        )
        .with_maintenance(Arc::new(|_: &str| Ok(())))
        .with_wake(crate::runner_svc::wake::WakeConfig {
            exe: std::path::PathBuf::from("wefton-fixture-exe"),
            cwd: std::path::PathBuf::from("/work"),
            data_dir: std::path::PathBuf::from("/work"),
            environment: BTreeMap::new(),
            actor: "human:test".into(),
            max_concurrent: 8,
            per_runtime: Default::default(),
            max_starts_per_round: 20,
            memory_floor_mb: Some(0),
            turn_timeout_ms: 5_000,
        })
        .with_idle_exit(IdleExitConfig {
            window_ms: 1_000,
            stay_resident: false,
        });
        match holds {
            Some(holds) => service.with_holds(holds),
            None => service,
        }
    }

    fn delivery(store: &MemStore, id: &str) -> Option<JsonValue> {
        store
            .get_rec("messages", id)
            .and_then(|record| record.fields.get("delivery_state").cloned())
    }

    /// After the daemon has served a single turn it can never idle-exit,
    /// because the tree of every started child stays in the busy set.
    #[test]
    fn probe_daemon_exits_when_idle_after_serving_one_turn() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed_agent(&state.store);
        seed_message(&state.store, "msg_a");
        let clock = Arc::new(AdvClock { ms: Mutex::new(T0) });
        let process = Arc::new(ExitingProcess {
            spawns: AtomicUsize::new(0),
        });
        let runner = runner(&state, &clock, &process, None);
        run_one_round(&runner, &request(true), None).unwrap();
        assert_eq!(process.spawns.load(Ordering::SeqCst), 1, "one turn started");
        let mut message = state.store.get_rec("messages", "msg_a").unwrap();
        message
            .fields
            .insert("delivery_state".into(), s("ACKNOWLEDGED"));
        message.version += 1;
        state.store.put("messages", message);
        run_one_round(&runner, &request(false), None).unwrap();
        assert!(state.store.coll("runner-running").is_empty(), "turn ended");
        assert!(
            state.store.coll("runner-waiting").is_empty(),
            "nothing queued"
        );
        let mut since = None;
        assert!(
            !idle_exit_step(
                &runner,
                &request(false),
                "p",
                1,
                T0,
                &super::RoundBoundary::default(),
                &mut since
            )
            .unwrap()
        );
        clock.set(T0 + 60_000);
        let exited = idle_exit_step(
            &runner,
            &request(false),
            "p",
            1,
            T0,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(
            exited,
            "idle 60 s past a 1 s window, no running row, no waiting row: the daemon must exit"
        );
    }

    /// A message queued after the verification round scanned messages
    /// (here: committed while the round runs its later sweeps) is left QUEUED
    /// while the daemon exits; nothing starts a fresh runner for it.
    #[test]
    fn probe_message_queued_after_the_verification_scan_is_served_or_restarts() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed_agent(&state.store);
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(T0 + 60_000),
        });
        let process = Arc::new(ExitingProcess {
            spawns: AtomicUsize::new(0),
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let hook_state = state.clone();
        let hook_calls = calls.clone();
        let holds: Arc<crate::runner_svc::RunnerHolds> = Arc::new(move |_now| {
            // call 1: round pass, call 2: wake scan, call 3: loop-guard sweep
            if hook_calls.fetch_add(1, Ordering::SeqCst) == 2 {
                seed_message(&hook_state.store, "msg_b");
            }
            Ok(Vec::new())
        });
        let runner = runner(&state, &clock, &process, Some(holds));
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
        let exited = idle_exit_step(
            &runner,
            &request(false),
            "p",
            1,
            T0,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        assert!(
            calls.load(Ordering::SeqCst) >= 3,
            "hook reached the late sweep"
        );
        assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
        assert!(
            !(exited && delivery(&state.store, "msg_b") == Some(s("QUEUED"))),
            "daemon exited (exited={exited}) while msg_b is still QUEUED and no runner is left"
        );
    }

    /// A vendor-default seat can have a reported model and a held follow-up.
    #[test]
    fn idle_exit_task_on_reported_quota_hold_keeps_the_daemon() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed_agent(&state.store);
        put(
            &state.store,
            wefton_feature_ports::launch_judge::RUN_RECORDS,
            "reported-turn",
            &[
                ("agentId", s("agent_a")),
                ("runtimeId", s("runtime_a")),
                ("action", s("send_turn")),
                ("at", s("2026-01-01T00:00:00Z")),
                ("tokensModel", s("served")),
            ],
        );
        put(
            &state.store,
            "tasks",
            "t1",
            &[
                ("projectId", s("p")),
                ("state", s("IN_PROGRESS")),
                ("lastTurnOutcome", s("partial")),
                ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
                ("assignee", s("agent_a")),
                ("dispatchedBy", s("agent_lead")),
            ],
        );
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(T0 + 60_000),
        });
        let process = Arc::new(ExitingProcess {
            spawns: AtomicUsize::new(0),
        });
        let hold_active = Arc::new(AtomicBool::new(true));
        let hold_flag = hold_active.clone();
        let holds: Arc<crate::runner_svc::RunnerHolds> = Arc::new(move |_now| {
            Ok(if hold_flag.load(Ordering::SeqCst) {
                vec![crate::runner_svc::RunnerHold {
                    pool: "runtime_a".into(),
                    quota_group: "served".into(),
                    class: "quota".into(),
                    next_eligible: Some(
                        std::time::UNIX_EPOCH + std::time::Duration::from_secs(7_200),
                    ),
                    agent: None,
                    note: None,
                }]
            } else {
                Vec::new()
            })
        });
        let runner = runner(&state, &clock, &process, Some(holds));
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
        let exited = idle_exit_step(
            &runner,
            &request(false),
            "p",
            1,
            T0,
            &super::RoundBoundary::default(),
            &mut since,
        )
        .unwrap();
        hold_active.store(false, Ordering::SeqCst);
        run_one_round(&runner, &request(false), None).unwrap();
        let followup = state.store.coll("messages").values().any(|record| {
            record.fields.get("task_id") == Some(&s("t1"))
                && record.fields.get("delivery_state") == Some(&s("QUEUED"))
        });
        assert!(
            followup,
            "fixture: once the hold clears a round queues the follow-up"
        );
        assert!(
            !exited,
            "daemon exited while task t1 waited only for its quota hold to clear"
        );
    }
}

#[cfg(test)]
mod idle_handover_tests {
    use super::super::idle_exit::IdleExitConfig;
    use super::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoProcess, NoSessions, TestHost, TestProbe,
    };
    use super::idle_exit_step;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
    use wefton_state_ports::store::StoredRecord;

    const T0: u64 = 200_000;

    fn fail(message: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: message.into(),
            details: BTreeMap::new(),
        }
    }

    pub(super) struct AdvClock {
        pub(super) ms: Mutex<u64>,
    }

    impl AdvClock {
        fn set(&self, ms: u64) {
            *self.ms.lock().unwrap() = ms;
        }
    }

    impl wefton_execution_ports::clock::ClockPort for AdvClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(*self.ms.lock().unwrap())
        }
        fn sleep(&self, _ms: u64) {}
        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(fail("unavailable"))
        }
    }

    fn s(text: &str) -> JsonValue {
        JsonValue::String(text.into())
    }

    fn put(store: &MemStore, collection: &str, id: &str, pairs: &[(&str, JsonValue)]) {
        store.put(
            collection,
            StoredRecord {
                id: id.into(),
                version: 1,
                fields: pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), v.clone()))
                    .collect(),
            },
        );
    }

    pub(super) fn seed_agent(store: &MemStore, id: &str, extra: &[(&str, JsonValue)]) {
        let mut fields: Vec<(&str, JsonValue)> =
            vec![("projectId", s("p")), ("runtimePluginId", s("runtime_a"))];
        fields.extend(extra.iter().cloned());
        put(store, "agents", id, &fields);
    }

    pub(super) fn seed_message(store: &MemStore, id: &str, to: &str) {
        let body = JsonValue::Object(BTreeMap::from([("text".to_string(), s("do the thing"))]));
        put(
            store,
            "messages",
            id,
            &[
                ("project_id", s("p")),
                ("message_id", s(id)),
                ("delivery_state", s("QUEUED")),
                ("from", s("human:test")),
                ("to", s(to)),
                ("type", s("TASK_ASSIGN")),
                ("body", body),
                ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
    }

    pub(super) fn request() -> crate::runner_svc::RunnerRequest {
        crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: false,
            interval: Some(std::time::Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        }
    }

    pub(super) fn runner(
        state: &Arc<MemState>,
        clock: &Arc<AdvClock>,
    ) -> crate::runner_svc::RunnerService {
        crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: false }),
            Arc::new(NoProcess),
        )
        .with_maintenance(Arc::new(|_: &str| Ok(())))
        .with_wake(crate::runner_svc::wake::WakeConfig {
            exe: std::path::PathBuf::from("wefton-fixture-exe"),
            cwd: std::path::PathBuf::from("/work"),
            data_dir: std::path::PathBuf::from("/work"),
            environment: BTreeMap::new(),
            actor: "human:test".into(),
            max_concurrent: 8,
            per_runtime: Default::default(),
            max_starts_per_round: 20,
            memory_floor_mb: Some(0),
            turn_timeout_ms: 5_000,
        })
        .with_idle_exit(IdleExitConfig {
            window_ms: 1_000,
            stay_resident: false,
        })
    }

    #[test]
    fn servable_queued_message_counts_but_retired_and_paused_do_not() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(T0 + 60_000),
        });
        let service = runner(&state, &clock);
        seed_agent(&state.store, "live", &[]);
        seed_message(&state.store, "msg_live", "live");
        assert!(
            super::super::idle_exit::daemon_has_work(&service, "p").unwrap(),
            "a queued message to a live agent is work"
        );
        for (id, extra) in [
            (
                "retired",
                vec![("retiredAt", s("2026-01-01T00:00:00.000Z"))],
            ),
            ("paused", vec![("paused", JsonValue::Bool(true))]),
        ] {
            let alone = Arc::new(MemState {
                store: MemStore::default(),
            });
            let alone_service = runner(&alone, &clock);
            seed_agent(&alone.store, id, &extra);
            seed_message(&alone.store, "msg_alone", id);
            assert!(
                !super::super::idle_exit::daemon_has_work(&alone_service, "p").unwrap(),
                "a queued message to a {id} agent is not work"
            );
        }
        let unknown = Arc::new(MemState {
            store: MemStore::default(),
        });
        let unknown_service = runner(&unknown, &clock);
        seed_message(&unknown.store, "msg_unknown", "ghost");
        assert!(
            !super::super::idle_exit::daemon_has_work(&unknown_service, "p").unwrap(),
            "a queued message to an unknown agent is not work"
        );
    }

    #[test]
    fn retired_and_paused_waiting_rows_do_not_block_exit() {
        for (id, extra) in [
            (
                "retired",
                vec![("retiredAt", s("2026-01-01T00:00:00.000Z"))],
            ),
            ("paused", vec![("paused", JsonValue::Bool(true))]),
        ] {
            let state = Arc::new(MemState {
                store: MemStore::default(),
            });
            let clock = Arc::new(AdvClock {
                ms: Mutex::new(T0 + 60_000),
            });
            let service = runner(&state, &clock);
            seed_agent(&state.store, id, &extra);
            seed_message(&state.store, "msg_wait", id);
            let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
            let exited = idle_exit_step(
                &service,
                &request(),
                "p",
                1,
                T0,
                &super::RoundBoundary::default(),
                &mut since,
            )
            .unwrap();
            assert!(
                exited,
                "a {id} agent rewrites its waiting row every round but must not block the exit"
            );
            let waiting = state.store.coll("runner-waiting");
            assert_eq!(waiting.len(), 1, "the {id} notice is still written");
        }
    }

    #[test]
    fn undeliverable_review_timer_does_not_keep_the_runner_awake() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock { ms: Mutex::new(T0) });
        let service = runner(&state, &clock);
        put(
            &state.store,
            "tasks",
            "t9",
            &[
                ("projectId", s("p")),
                ("state", s("REPORTED")),
                ("reviewRequestMessageId", s("req1")),
                ("reviewerAgentId", s("agent_r")),
                ("updatedAt", s("1970-01-01T00:00:00.000Z")),
            ],
        );
        put(
            &state.store,
            "messages",
            "req1",
            &[
                ("from", s("  ")),
                ("delivery_state", s("QUEUED")),
                ("queued_at", s("1970-01-01T00:00:00.000Z")),
                (
                    "body",
                    JsonValue::Object(BTreeMap::from([("kind".into(), s("review_request"))])),
                ),
            ],
        );
        assert!(
            !super::super::timers::timer_work_pending(
                &service,
                wefton_state_ports::store::RecordReader::Store(&state.store),
                "p",
            )
            .unwrap()
        );
        put(&state.store, "messages", "req1", &[("from", s(""))]);
        assert!(!super::super::idle_exit::daemon_has_work(&service, "p").unwrap());
        put(&state.store, "messages", "req1", &[("from", s("lead"))]);
        assert!(super::super::idle_exit::daemon_has_work(&service, "p").unwrap());
    }

    #[test]
    fn reported_task_without_verdict_blocks_exit_until_alert_fires() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let created = T0 + 3_000_000;
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(created + 5 * 60_000),
        });
        let service = runner(&state, &clock);
        let created_iso =
            super::iso_from_time(std::time::UNIX_EPOCH + std::time::Duration::from_millis(created))
                .unwrap();
        put(
            &state.store,
            "tasks",
            "t9",
            &[
                ("projectId", s("p")),
                ("state", s("REPORTED")),
                ("creator", s("lead")),
                ("reviewRequestMessageId", s("req1")),
                ("reviewerAgentId", s("agent_r")),
                ("updatedAt", s(&created_iso)),
            ],
        );
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
        assert!(
            !idle_exit_step(
                &service,
                &request(),
                "p",
                1,
                T0,
                &super::RoundBoundary::default(),
                &mut since
            )
            .unwrap(),
            "a reported task younger than the first timer step keeps the runner resident"
        );
        clock.set(created + 16 * 60_000);
        put(
            &state.store,
            "runner-alerts",
            "review_request:req1:15",
            &[
                ("kind", s("review_request")),
                ("item", s("req1")),
                ("step", JsonValue::Number(JsonNumber::Unsigned(15))),
            ],
        );
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
        assert!(
            idle_exit_step(
                &service,
                &request(),
                "p",
                1,
                T0,
                &super::RoundBoundary::default(),
                &mut since
            )
            .unwrap(),
            "once the due alert has fired the reported task no longer blocks the exit"
        );
    }

    pub(super) fn seed_holder(store: &MemStore, pid: u64) {
        put(
            store,
            "runner-control",
            "p",
            &[
                ("wanted", s("run")),
                ("epoch", JsonValue::Number(JsonNumber::Unsigned(5))),
                ("holder_pid", JsonValue::Number(JsonNumber::Unsigned(pid))),
                (
                    "holder_started_ms",
                    JsonValue::Number(JsonNumber::Unsigned(10_000)),
                ),
            ],
        );
    }

    fn holder_pid(store: &MemStore) -> Option<JsonValue> {
        store
            .get_rec("runner-control", "p")
            .and_then(|row| row.fields.get("holder_pid").cloned())
    }

    #[test]
    fn idle_exit_gives_the_holder_up_when_quiet() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(T0 + 60_000),
        });
        let service = runner(&state, &clock);
        seed_holder(&state.store, 1);
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
        assert!(
            idle_exit_step(
                &service,
                &request(),
                "p",
                1,
                T0,
                &super::RoundBoundary::default(),
                &mut since
            )
            .unwrap()
        );
        assert_eq!(
            holder_pid(&state.store),
            Some(JsonValue::Null),
            "a quiet idle exit gives the holder up"
        );
    }

    #[test]
    fn idle_release_keeps_serving_when_work_races_in() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed_agent(&state.store, "agent_a", &[]);
        seed_message(&state.store, "msg_b", "agent_a");
        seed_holder(&state.store, 1);
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(T0 + 60_000),
        });
        let service = runner(&state, &clock);
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
        assert!(
            !super::idle_release_or_exit(
                &service,
                &request(),
                "p",
                1,
                Some(10_000),
                1_000,
                &mut since
            )
            .unwrap(),
            "work found after the handover keeps the daemon serving"
        );
        assert!(since.is_none(), "the idle window restarts");
        assert_eq!(
            holder_pid(&state.store),
            Some(JsonValue::Number(JsonNumber::Unsigned(1))),
            "the daemon is the holder again while it keeps serving"
        );
    }

    struct LiveProbe;

    impl wefton_execution_ports::process::LocalProbePort for LiveProbe {
        fn probe_local_executable(
            &self,
            _request: &wefton_execution_ports::process::LocalProbeRequest,
        ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
            Err(fail("unavailable"))
        }
        fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
            Ok(true)
        }
    }

    #[test]
    fn idle_release_exits_when_a_fresh_runner_is_the_holder() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        seed_agent(&state.store, "agent_a", &[]);
        seed_message(&state.store, "msg_b", "agent_a");
        seed_holder(&state.store, 999);
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(T0 + 60_000),
        });
        let service = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock,
            Arc::new(LiveProbe),
            Arc::new(TestHost { available: false }),
            Arc::new(NoProcess),
        )
        .with_maintenance(Arc::new(|_: &str| Ok(())))
        .with_idle_exit(IdleExitConfig {
            window_ms: 1_000,
            stay_resident: false,
        });
        let mut since = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(T0));
        assert!(
            super::idle_release_or_exit(
                &service,
                &request(),
                "p",
                1,
                Some(10_000),
                1_000,
                &mut since
            )
            .unwrap(),
            "when a fresh runner is the holder this daemon exits and the fresh runner serves"
        );
        assert_eq!(
            holder_pid(&state.store),
            Some(JsonValue::Number(JsonNumber::Unsigned(999))),
            "the idle release never touches a holder owned by another pid"
        );
    }

    type OnSpawn = Arc<dyn Fn(&wefton_execution_ports::process::ProcessSpawnRequest) + Send + Sync>;

    #[derive(Default)]
    pub(super) struct SpawnDetachedOk {
        pub(super) on_spawn: Option<OnSpawn>,
        pub(super) pid: Option<u32>,
    }

    impl wefton_execution_ports::process::ProcessPort for SpawnDetachedOk {
        fn wait_exit(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
            Err(fail("unavailable"))
        }
        fn spawn_detached(
            &self,
            request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>
        {
            if let Some(on_spawn) = &self.on_spawn {
                on_spawn(request);
            }
            use wefton_contracts::platform_records::PlatformScope;
            use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
            Ok(
                wefton_contracts::platform_tree_records::ProcessTreeIdentity {
                    interface_revision: "1".into(),
                    schema_version: 1,
                    request_id: "request".into(),
                    scope: PlatformScope {
                        os: "test".into(),
                        user_identity: "test".into(),
                        data_dir_identity: "test".into(),
                        project_id: Some("p".into()),
                    },
                    reason_code: "test".into(),
                    tree_id: "tree".into(),
                    work_identity_ref: "work".into(),
                    owner_epoch: 1,
                    boot_identity: "boot".into(),
                    root_pid: self.pid.unwrap_or(4242),
                    root_start_identity: "start".into(),
                    supervision_ref: "supervision".into(),
                    supervision_mechanism: SupervisionMechanism::Job,
                    assignment_status: AssignmentStatus::Verified,
                    mechanism_evidence_ref: "evidence".into(),
                    lifecycle_claim_ref: "claim".into(),
                    backend_invocation_id: "backend".into(),
                    launch_version_ref: "launch".into(),
                    created_at: std::time::UNIX_EPOCH,
                    last_verified_at: std::time::UNIX_EPOCH,
                },
            )
        }
        fn spawn(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
            Err(fail("unavailable"))
        }
        fn check_fresh_identity(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            Err(fail("unavailable"))
        }
        fn sample_activity(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(fail("unavailable"))
        }
        fn close_tree(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            Err(fail("unavailable"))
        }
    }

    pub(super) struct StartHost;

    impl wefton_execution_ports::runner_host::RunnerHostPort for StartHost {
        fn daemon_spawn_request(
            &self,
            _project_id: &str,
        ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
            Ok(wefton_execution_ports::process::ProcessSpawnRequest {
                command: "wefton-fixture-exe".into(),
                argv: Vec::new(),
                cwd: std::path::PathBuf::from("/work"),
                environment: BTreeMap::new(),
                controls: wefton_execution_ports::process::SpawnControls::none(),
                deadline: wefton_contracts::platform_records::PlatformDeadline {
                    operation_id: "test".into(),
                    phase: "test".into(),
                    remaining_ms: 30_000,
                    absolute_not_after_utc: None,
                    clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
                },
            })
        }
        fn self_pid(&self) -> Result<u32, WeftonError> {
            Ok(1000)
        }
        fn process_start_identity(
            &self,
            _pid: u32,
            _timeout: std::time::Duration,
        ) -> Result<Option<std::time::SystemTime>, WeftonError> {
            Ok(Some(
                std::time::UNIX_EPOCH + std::time::Duration::from_millis(10_000),
            ))
        }
        fn terminate_tree(
            &self,
            _pid: u32,
            _expected_start: Option<std::time::SystemTime>,
            _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
            _timeout: std::time::Duration,
        ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError>
        {
            Err(fail("unavailable"))
        }
    }

    fn ensure_request() -> crate::runner_svc::RunnerRequest {
        crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: false,
            interval: Some(std::time::Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        }
    }

    #[test]
    fn ensure_starts_a_fresh_runner_through_the_start_path() {
        use super::daemon_timer_fakes::SharedProbe;
        use std::sync::atomic::AtomicBool;
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock { ms: Mutex::new(T0) });
        // "Started" is said only when a holder stands, so the spawned
        // child claims through the start path, as a real child does; the
        // parent itself records no holder.
        let child = state.clone();
        let service = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock,
            Arc::new(SharedProbe {
                alive: Arc::new(AtomicBool::new(true)),
            }),
            Arc::new(StartHost),
            Arc::new(SpawnDetachedOk {
                pid: Some(1000),
                on_spawn: Some(Arc::new(move |launch| {
                    let epoch = launch.environment[super::super::control_record::CONTROL_EPOCH_ENV]
                        .parse()
                        .unwrap();
                    let child = crate::runner_svc::runner_service(
                        child.clone(),
                        Arc::new(NoBackend),
                        Arc::new(NoSessions),
                        Arc::new(AdvClock { ms: Mutex::new(T0) }),
                        Arc::new(TestProbe {
                            state: child.clone(),
                            always_dead: true,
                        }),
                        Arc::new(StartHost),
                        Arc::new(NoProcess),
                    )
                    .with_control_epoch(Some(epoch))
                    .with_maintenance(Arc::new(|_| Ok(())));
                    let _ = super::claim_daemon(&child, &ensure_request());
                })),
            }),
        );
        assert_eq!(
            crate::runner_svc::ensure_runner_started(&service, &ensure_request()),
            Ok(crate::runner_svc::EnsureRunner::Started)
        );
        assert_eq!(
            holder_pid(&state.store),
            Some(JsonValue::Number(JsonNumber::Unsigned(1000))),
            "the spawned child claims the hold through the start path"
        );
    }

    #[test]
    fn ensure_leaves_a_live_runner_alone() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock { ms: Mutex::new(T0) });
        let service = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock,
            Arc::new(LiveProbe),
            Arc::new(StartHost),
            Arc::new(SpawnDetachedOk::default()),
        );
        seed_holder(&state.store, 1001);
        assert_eq!(
            crate::runner_svc::ensure_runner_started(&service, &ensure_request()),
            Ok(crate::runner_svc::EnsureRunner::AlreadyRunning)
        );
    }

    #[test]
    fn ensure_propagates_a_failed_start() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock { ms: Mutex::new(T0) });
        let service = runner(&state, &clock);
        let error =
            crate::runner_svc::ensure_runner_started(&service, &ensure_request()).unwrap_err();
        assert_ne!(
            error.code,
            ErrorCode::Conflict,
            "a failed spawn is not a lost race"
        );
    }

    #[test]
    fn ensure_suppressed_by_a_stopped_wish_spawns_nothing() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock { ms: Mutex::new(T0) });
        let service = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(StartHost),
            Arc::new(NoProcess),
        );
        put(
            &state.store,
            "runner-control",
            "p",
            &[
                ("wanted", s("stopped")),
                ("epoch", JsonValue::Number(JsonNumber::Unsigned(3))),
                ("holder_pid", JsonValue::Null),
            ],
        );
        assert_eq!(
            crate::runner_svc::ensure_runner_started(&service, &ensure_request()),
            Ok(crate::runner_svc::EnsureRunner::Suppressed)
        );
        assert_eq!(
            holder_pid(&state.store),
            Some(JsonValue::Null),
            "a suppressed ensure records no holder"
        );
    }

    #[test]
    fn identity_only_leader_work_does_not_block_the_idle_exit() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        // A queued message whose only recipient is a leader (an agent
        // kind that never runs a turn) is identity-only work: the daemon
        // must idle-exit, not stay resident for it.
        seed_agent(&state.store, "leader_a", &[("role", s("leader"))]);
        seed_message(&state.store, "msg_leader", "leader_a");
        let clock = Arc::new(AdvClock { ms: Mutex::new(T0) });
        let service = runner(&state, &clock);
        assert!(
            !super::super::idle_exit::daemon_has_work(&service, "p").unwrap(),
            "identity-only leader work is not waiting work"
        );
        // The same message to a worker is waiting work.
        seed_agent(&state.store, "worker_a", &[("role", s("worker"))]);
        seed_message(&state.store, "msg_worker", "worker_a");
        assert!(
            super::super::idle_exit::daemon_has_work(&service, "p").unwrap(),
            "worker work is waiting work"
        );
    }

    #[test]
    fn release_leaves_a_fresh_holder_alone() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(AdvClock {
            ms: Mutex::new(T0 + 60_000),
        });
        let service = runner(&state, &clock);
        seed_holder(&state.store, 999);
        super::super::control_record::release_holder(&service, "p", 1, Some(10_000)).unwrap();
        assert_eq!(
            holder_pid(&state.store),
            Some(JsonValue::Number(JsonNumber::Unsigned(999))),
            "a holder owned by another pid survives the release"
        );
    }
}
#[cfg(test)]
mod review_r2_probe_tests {
    use super::super::idle_exit::IdleExitConfig;
    use super::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoSessions, TestHost, TestProbe,
    };
    use super::run_one_round;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use wefton_contracts::platform_records::PlatformDeadline;
    use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
    use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessSpawnRequest};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
    use wefton_state_ports::store::StoredRecord;

    const T0: u64 = 200_000;

    fn fail(message: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: message.into(),
            details: BTreeMap::new(),
        }
    }

    /// Wall clock that moves forward when the daemon sleeps between rounds.
    struct SleepClock {
        ms: Mutex<u64>,
    }

    impl wefton_execution_ports::clock::ClockPort for SleepClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(*self.ms.lock().unwrap())
        }
        fn sleep(&self, ms: u64) {
            *self.ms.lock().unwrap() += ms;
        }
        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(fail("unavailable"))
        }
    }

    fn tree() -> ProcessTreeIdentity {
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
        ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: Some("p".into()),
            },
            reason_code: "test".into(),
            tree_id: "tree".into(),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 4242,
            root_start_identity: "start".into(),
            supervision_ref: "supervision".into(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "evidence".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "backend".into(),
            launch_version_ref: "launch".into(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        }
    }

    fn put(store: &MemStore, collection: &str, id: &str, pairs: &[(&str, JsonValue)]) {
        store.put(
            collection,
            StoredRecord {
                id: id.into(),
                version: 1,
                fields: pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), v.clone()))
                    .collect(),
            },
        );
    }

    fn s(text: &str) -> JsonValue {
        JsonValue::String(text.into())
    }

    fn n(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    /// Turn children exit at once. Closing a tree is the hook: the second
    /// close happens after the idle handover already released ownership, at
    /// the moment a fresh `runner start` takes the project over (it holds the
    /// start lock and has written its own running pid record).
    struct TakeoverProcess {
        state: Arc<MemState>,
        closes: AtomicUsize,
        took_over: std::sync::atomic::AtomicBool,
    }

    impl wefton_execution_ports::process::ProcessPort for TakeoverProcess {
        fn wait_exit(
            &self,
            _tree: &ProcessTreeIdentity,
            _deadline: &PlatformDeadline,
        ) -> Result<Option<ChildExit>, WeftonError> {
            Ok(Some(ChildExit {
                exit_code: Some(0),
                signal: None,
            }))
        }
        fn spawn_detached(
            &self,
            _request: &ProcessSpawnRequest,
        ) -> Result<ProcessTreeIdentity, WeftonError> {
            Err(fail("spawn_detached unavailable"))
        }
        fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
            Ok(ChildHandle {
                tree: tree(),
                stdin: Box::new(std::io::sink()),
                stdout: Box::new(std::io::empty()),
                stderr: Box::new(std::io::empty()),
            })
        }
        fn check_fresh_identity(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            Err(fail("unavailable"))
        }
        fn sample_activity(
            &self,
            _tree: &ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(fail("unavailable"))
        }
        fn close_tree(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            self.closes.fetch_add(1, Ordering::SeqCst);
            // A fresh runner can only take over once this one has handed over.
            let handed_over = self
                .state
                .store
                .get_rec("runner-control", "p")
                .is_some_and(|row| row.fields.get("holder_pid") == Some(&JsonValue::Null));
            if handed_over {
                self.took_over
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                put(
                    &self.state.store,
                    "runner-control",
                    "p",
                    &[
                        ("wanted", s("run")),
                        ("epoch", n(9)),
                        ("holder_pid", n(2000)),
                        ("holder_started_ms", n(10_000)),
                    ],
                );
            }
            Err(fail("already gone"))
        }
    }

    fn request(once: bool) -> crate::runner_svc::RunnerRequest {
        crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once,
            interval: Some(std::time::Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        }
    }

    /// After the idle handover released ownership, a fresh runner that took
    /// the project over must keep its running owner record. The exiting
    /// daemon must not overwrite it with its own `stopped` record.
    #[test]
    fn probe_exiting_daemon_keeps_a_fresh_runners_owner_record() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        put(
            &state.store,
            "agents",
            "agent_a",
            &[("projectId", s("p")), ("runtimePluginId", s("runtime_a"))],
        );
        put(
            &state.store,
            "messages",
            "msg_a",
            &[
                ("project_id", s("p")),
                ("message_id", s("msg_a")),
                ("delivery_state", s("QUEUED")),
                ("from", s("human:test")),
                ("to", s("agent_a")),
                ("type", s("TASK_ASSIGN")),
                (
                    "body",
                    JsonValue::Object(BTreeMap::from([("text".to_string(), s("x"))])),
                ),
                ("seq", n(1)),
            ],
        );
        let clock = Arc::new(SleepClock { ms: Mutex::new(T0) });
        let process = Arc::new(TakeoverProcess {
            state: state.clone(),
            closes: AtomicUsize::new(0),
            took_over: Default::default(),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock,
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            process.clone(),
        )
        .with_maintenance(Arc::new(|_: &str| Ok(())))
        .with_wake(crate::runner_svc::wake::WakeConfig {
            exe: std::path::PathBuf::from("wefton-fixture-exe"),
            cwd: std::path::PathBuf::from("/work"),
            data_dir: std::path::PathBuf::from("/work"),
            environment: BTreeMap::new(),
            actor: "human:test".into(),
            max_concurrent: 8,
            per_runtime: Default::default(),
            max_starts_per_round: 20,
            memory_floor_mb: Some(0),
            turn_timeout_ms: 5_000,
        })
        .with_idle_exit(IdleExitConfig {
            window_ms: 1_000,
            stay_resident: false,
        });
        run_one_round(&runner, &request(true), None).unwrap();
        let mut message = state.store.get_rec("messages", "msg_a").unwrap();
        message
            .fields
            .insert("delivery_state".into(), s("ACKNOWLEDGED"));
        message.version += 1;
        state.store.put("messages", message);
        crate::runner_svc::run_daemon(&runner, &request(false)).unwrap();
        let exit_audits = state
            .store
            .coll("runner-audit")
            .values()
            .filter(|row| {
                matches!(
                    row.fields.get("action"),
                    Some(action) if action == &s("runner.daemon_stopped")
                        || action == &s("runner.daemon_idle_exit")
                )
            })
            .count();
        assert_eq!(exit_audits, 1, "the exiting daemon finishes once");
        let owner = state.store.get_rec("runner-control", "p").unwrap();
        if process.took_over.load(Ordering::SeqCst) {
            // A cleanup ran after the idle release, while a fresh runner
            // held the project: its holder record must survive.
            assert_eq!(
                owner.fields.get("holder_pid"),
                Some(&n(2000)),
                "the fresh runner's holder was released by the exiting daemon"
            );
        } else {
            assert_eq!(
                owner.fields.get("holder_pid"),
                Some(&JsonValue::Null),
                "the idle exit leaves no holder behind"
            );
        }
    }
}

#[cfg(test)]
mod control_race_tests {
    use super::super::control_record::{CAS_HOOK, Holder, claim, inspect};
    use super::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
    };
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    fn runner(state: &Arc<MemState>) -> RunnerService {
        crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: state.clone(),
                always_dead: true,
            }),
            Arc::new(TestHost { available: true }),
            Arc::new(NoProcess),
        )
    }

    fn holder(pid: u32) -> Holder {
        Holder {
            pid,
            started_ms: Some(10_000),
            actor: "human:test".into(),
            started_at: "2026-01-01T00:00:00.000Z".into(),
            interval_ms: 1_000,
            rounds_done: 0,
            last_alive_ms: None,
            end: None,
            idle_end_window_ms: None,
        }
    }

    #[test]
    fn daemon_shutdown_waits_for_wake_watcher_after_its_tree_is_gone() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let service = runner(&state)
            .with_maintenance(Arc::new(|_| Ok(())))
            .with_data_dir_check(Arc::new(|| {
                Err(conflict(
                    "fixture folder vanished",
                    DATA_DIR_GONE_REASON,
                    BTreeMap::new(),
                ))
            }));
        let watcher = service.child_wake.watch();
        let (finished, done) = std::sync::mpsc::channel();
        let returned_early = std::thread::scope(|scope| {
            scope.spawn(|| {
                let result =
                    crate::runner_svc::run_daemon(&service, &super::idle_handover_tests::request());
                finished.send(result).unwrap();
            });
            let elapsed = service._clock.elapsed_origin();
            while !service.stopping.load(Ordering::SeqCst) && elapsed() < Duration::from_secs(2) {
                std::thread::yield_now();
            }
            let stopping = service.stopping.load(Ordering::SeqCst);
            let returned_early = done.recv_timeout(Duration::from_millis(100)).is_ok();
            drop(watcher);
            assert!(stopping, "daemon did not begin shutdown");
            returned_early
        });
        assert!(
            !returned_early,
            "daemon returned while a wake watcher was active"
        );
        done.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    }

    #[test]
    fn daemon_retires_its_holder_when_initialization_fails_after_claim() {
        use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
        use wefton_execution_ports::clock::ClockPort;

        struct RegressingClock(AtomicBool);
        impl ClockPort for RegressingClock {
            fn now(&self) -> SystemTime {
                if self.0.load(Ordering::SeqCst) {
                    SystemTime::UNIX_EPOCH - Duration::from_secs(1)
                } else {
                    SystemTime::UNIX_EPOCH + Duration::from_secs(1)
                }
            }
            fn sleep(&self, _: u64) {
                unreachable!("no round started")
            }
            fn reconcile_clock(
                &self,
                _: &OperationClock,
            ) -> Result<ClockReconcileResult, WeftonError> {
                unreachable!("no round started")
            }
        }

        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(RegressingClock(AtomicBool::new(false)));
        let mut service = runner(&state).with_maintenance(Arc::new(|_| Ok(())));
        service._clock = clock.clone();
        CAS_HOOK.with(|slot| {
            slot.replace(Some(Arc::new(move |point, committed| {
                if point == "become_holder" && committed {
                    clock.0.store(true, Ordering::SeqCst);
                }
            })));
        });
        let result = run_daemon_impl(&service, &super::idle_handover_tests::request());
        CAS_HOOK.with(|slot| slot.take());
        assert_eq!(result.unwrap_err().message, "clock time precedes the epoch");
        let record = state
            .store
            .get_rec("runner-control", "p")
            .expect("the daemon claimed");
        assert_eq!(record.fields.get("holder_pid"), Some(&JsonValue::Null));
        assert_eq!(
            record.fields.get("retiring_pid"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(1000)))
        );
    }

    #[test]
    fn stop_ends_the_child_that_won_the_cas() {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let service = runner(&state);
        let competitor = service.clone();
        let fired = AtomicBool::new(false);
        let raced = Arc::new(fired);
        let signal = raced.clone();
        CAS_HOOK.with(|slot| {
            slot.replace(Some(Arc::new(move |point, committed| {
                if point == "stop" && !committed && !signal.swap(true, Ordering::SeqCst) {
                    assert!(claim(&competitor, "p", Some(0), holder(222), || Ok(())).unwrap());
                }
            })))
        });
        let receipt = super::super::stop_runner(&service, "p", "human:test", Duration::ZERO);
        CAS_HOOK.with(|slot| slot.take());
        assert!(raced.load(Ordering::SeqCst));
        assert_eq!(receipt.unwrap().pid, Some(222));
    }

    #[test]
    fn idle_exit_cannot_give_up_the_holder_with_work_waiting() {
        use super::idle_handover_tests as fixture;
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        fixture::seed_holder(&state.store, 111);
        fixture::seed_agent(&state.store, "agent_a", &[]);
        let clock = Arc::new(fixture::AdvClock {
            ms: Mutex::new(260_000),
        });
        let service = fixture::runner(&state, &clock);
        let competitor = service.clone();
        let race_state = state.clone();
        let entered = AtomicBool::new(false);
        let stole = Arc::new(AtomicBool::new(false));
        let split = stole.clone();
        CAS_HOOK.with(|slot| {
            slot.replace(Some(Arc::new(move |point, committed| {
                if point == "release_holder" && !committed && !entered.swap(true, Ordering::SeqCst)
                {
                    fixture::seed_message(&race_state.store, "msg_raced", "agent_a");
                }
                if committed && entered.load(Ordering::SeqCst) && !split.load(Ordering::SeqCst) {
                    let (_, epoch, owner) = inspect(&competitor, "p");
                    if owner.is_none() {
                        split.store(true, Ordering::SeqCst);
                        assert!(
                            claim(&competitor, "p", Some(epoch), holder(222), || Ok(())).unwrap()
                        );
                    }
                }
            })))
        });
        let exited = idle_release_or_exit(
            &service,
            &fixture::request(),
            "p",
            111,
            Some(10_000),
            1_000,
            &mut None,
        )
        .unwrap();
        CAS_HOOK.with(|slot| slot.take());
        assert!(
            !stole.load(Ordering::SeqCst),
            "idle exit released while work was waiting"
        );
        assert!(!exited);
        assert_eq!(inspect(&service, "p").2, Some(111));
    }

    #[test]
    fn refused_direct_daemon_start_leaves_stopped_record_untouched() {
        use std::collections::BTreeMap;
        use wefton_state_ports::store::StoredRecord;

        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        // A person's explicit stop: wanted=stopped, stopped_by set, epoch 5.
        state.store.put(
            "runner-control",
            StoredRecord {
                id: "p".into(),
                version: 1,
                fields: BTreeMap::from([
                    ("wanted".to_string(), JsonValue::String("stopped".into())),
                    (
                        "stopped_by".to_string(),
                        JsonValue::String("human:owner".into()),
                    ),
                    (
                        "epoch".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(5)),
                    ),
                ]),
            },
        );
        // No maintenance port: validate_round fails with Unsupported,
        // while the host identity is available so local_holder succeeds.
        let service = runner(&state);
        assert!(service.maintenance.is_none());
        let request = crate::runner_svc::RunnerRequest {
            project_id: "p".into(),
            actor: "human:runner".into(),
            once: false,
            interval: Some(std::time::Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        };
        let error = run_daemon_impl(&service, &request).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        let record = state
            .store
            .get_rec("runner-control", "p")
            .expect("the stopped record stays");
        assert_eq!(
            (
                record.fields.get("wanted").cloned(),
                record.fields.get("stopped_by").cloned(),
                record.fields.get("epoch").cloned()
            ),
            (
                Some(JsonValue::String("stopped".into())),
                Some(JsonValue::String("human:owner".into())),
                Some(JsonValue::Number(JsonNumber::Unsigned(5)))
            ),
            "refused direct daemon start must leave stopped control record untouched"
        );
    }
}

#[cfg(test)]
#[path = "control_interleavings.rs"]
mod control_interleavings;
