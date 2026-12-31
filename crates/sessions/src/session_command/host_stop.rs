#[path = "host_stop_lifecycle.rs"]
mod host_stop_lifecycle;

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_execution_ports::process::SignalTarget;
use wefton_execution_ports::runner_host::StartComparison;

use host_stop_lifecycle::{QuiesceOutcome, quiesce_idle_agent_trees, quiesce_stopped_agent};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

use super::SessionCoordinator;

const RUNNING_COLLECTION: &str = "runner-running";
const DEFAULT_GRACE: Duration = Duration::from_secs(10);
const IDENTITY_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_GRACE_SECS: u64 = 300;

fn capped_grace(grace: Option<Duration>) -> Duration {
    grace
        .unwrap_or(DEFAULT_GRACE)
        .min(Duration::from_secs(MAX_GRACE_SECS))
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn stopped_json(stopped: bool, reason: &str, extra: BTreeMap<String, JsonValue>) -> JsonValue {
    let mut fields = BTreeMap::from([
        ("stopped".to_string(), JsonValue::Bool(stopped)),
        ("reason".to_string(), JsonValue::String(reason.to_string())),
    ]);
    fields.extend(extra);
    JsonValue::Object(fields)
}

fn no_running_session() -> JsonValue {
    stopped_json(false, "no_running_session", BTreeMap::new())
}

/// The success reason after a quiesce: the turn ended under the stop
/// (its host settled first, usually because of the stop's own kill), or
/// the stop ended it.
fn stop_reason(outcome: &QuiesceOutcome) -> &'static str {
    if outcome.already_ended {
        "already_ended"
    } else {
        "stopped"
    }
}

fn field_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key)? {
        JsonValue::Number(JsonNumber::Unsigned(value)) => Some(*value),
        JsonValue::Number(JsonNumber::Signed(value)) if *value >= 0 => Some(*value as u64),
        _ => None,
    }
}

fn field_pid(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u32> {
    field_u64(fields, key).and_then(|value| u32::try_from(value).ok())
}

fn field_text(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn ms_to_system_time(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn system_time_to_ms(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
}

fn agent_project(agent: &JsonValue) -> Option<String> {
    match agent {
        JsonValue::Object(fields) => field_text(fields, "projectId"),
        _ => None,
    }
}

fn fail(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    super::host_run_reads::read_error(code, reason, en, zh)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetState {
    Gone,
    AliveMatch,
    Mismatch,
    Unconfirmed,
    /// An earlier record after a corrected clock: never signalled.
    Possible,
}

/// How the recorded start compares with the one the pid has now.
fn compare_identities(
    coordinator: &SessionCoordinator,
    observed: SystemTime,
    expected: SystemTime,
) -> StartComparison {
    let ms = system_time_to_ms(observed).zip(system_time_to_ms(expected));
    if let Some((observed, expected)) = ms
        && let Some(found) = coordinator._runner_host.compare_start(expected, observed)
    {
        return found;
    }
    if observed == expected || ms.is_some_and(|(a, b)| a.abs_diff(b) <= 2_000) {
        StartComparison::Same
    } else {
        StartComparison::Other
    }
}

fn mismatch_error() -> WeftonError {
    fail(
        ErrorCode::Conflict,
        "pid_identity_mismatch",
        "the recorded pid belongs to a different process; refusing to stop it",
        "記錄的處理程序編號屬於不同的處理程序；拒絕停止",
    )
}

fn unconfirmed_error() -> WeftonError {
    fail(
        ErrorCode::Conflict,
        "pid_identity_unconfirmed",
        "cannot confirm the recorded process identity; refusing to stop it",
        "無法確認記錄的處理程序識別；拒絕停止",
    )
}

fn ownership_changed_error() -> WeftonError {
    fail(
        ErrorCode::Conflict,
        "session_stop_ownership_changed",
        "the recorded session changed during stop; refusing to continue",
        "停止期間記錄的工作階段已變更；拒絕繼續",
    )
}

fn still_running_error() -> WeftonError {
    fail(
        ErrorCode::Conflict,
        "session_stop_still_running",
        "a process of the recorded session is still running; refusing to stop",
        "記錄的工作階段仍有處理程序在執行；拒絕停止",
    )
}

fn liveness_unknown_error(cause: Option<&WeftonError>) -> WeftonError {
    liveness_unknown_with_cause(
        cause
            .map(|cause| format!("{:?}: {}", cause.code, cause.message))
            .as_deref(),
    )
}

fn liveness_unknown_with_cause(cause: Option<&str>) -> WeftonError {
    let mut error = fail(
        ErrorCode::Conflict,
        "session_stop_liveness_unknown",
        "could not read the liveness of the recorded session; refusing to continue",
        "無法讀取記錄的工作階段存活狀態；拒絕繼續",
    );
    let held = wefton_foundation::redact::held_value_registry();
    error.details.insert(
        "cause".into(),
        JsonValue::String(cause.map_or_else(
            || "the supervisor could not confirm the recorded process".to_owned(),
            |cause| wefton_foundation::redact::scrub_secrets(cause, &held),
        )),
    );
    error
}

/// Classify the live PID against the recorded start identity. A PID whose
/// current occupant differs from the recording is a mismatch even when the
/// occupant looks alive: signalling it would kill an unrelated process.
fn target_state(
    coordinator: &SessionCoordinator,
    pid: u32,
    expected: Option<SystemTime>,
) -> Result<TargetState, WeftonError> {
    let observed = coordinator
        ._runner_host
        .process_start_identity(pid, IDENTITY_TIMEOUT)?;
    match (observed, expected) {
        (None, _) => Ok(TargetState::Gone),
        (Some(_), None) => {
            if coordinator._process.process_zombie(pid)? {
                Ok(TargetState::Gone)
            } else {
                Ok(TargetState::Unconfirmed)
            }
        }
        (Some(observed), Some(expected)) => {
            match compare_identities(coordinator, observed, expected) {
                StartComparison::Other => Ok(TargetState::Mismatch),
                _ if coordinator._process.process_zombie(pid)? => Ok(TargetState::Gone),
                StartComparison::Same => Ok(TargetState::AliveMatch),
                StartComparison::Possible => Ok(TargetState::Possible),
            }
        }
    }
}

/// Decide whether a signalling stage may proceed: `Ok(true)` signals or
/// keeps waiting, `Ok(false)` means the recorded target is gone, and any
/// mismatch or unconfirmed-under-`RequireConfirmed` identity aborts instead
/// of signalling blindly.
fn proceed_or_gone(
    state: TargetState,
    policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
) -> Result<bool, WeftonError> {
    match state {
        TargetState::Gone => Ok(false),
        TargetState::Mismatch => Err(mismatch_error()),
        TargetState::Unconfirmed
            if policy
                == wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed =>
        {
            Err(unconfirmed_error())
        }
        // Not even a forced stop signals on a record that only might name it.
        TargetState::Possible => Err(unconfirmed_error()),
        TargetState::AliveMatch | TargetState::Unconfirmed => Ok(true),
    }
}

/// The recorded start is the target; a stop reaches here without one only
/// when a person forced it.
fn signal_target(pid: u32, expected: Option<SystemTime>) -> SignalTarget {
    match expected {
        Some(started) => SignalTarget::Recorded { pid, started },
        None => SignalTarget::UnrecordedByForce { pid },
    }
}

fn terminate_grace_then_force(
    coordinator: &SessionCoordinator,
    pid: u32,
    expected: Option<SystemTime>,
    policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
    grace: Duration,
    ownership: &dyn Fn() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    // Soft stage: signal only the recorded identity.
    if !proceed_or_gone(target_state(coordinator, pid, expected)?, policy)? {
        return Ok(true);
    }
    let target = signal_target(pid, expected);
    let Some(remaining) = coordinator._process.ask_turn_stop(&target)? else {
        return Ok(!proceed_or_gone(
            target_state(coordinator, pid, expected)?,
            policy,
        )?);
    };
    let ended = || -> Result<bool, WeftonError> {
        Ok(
            !proceed_or_gone(target_state(coordinator, pid, expected)?, policy)?
                && remaining.gone(),
        )
    };
    // Nobody asked means nobody can be flushing (only monitors and
    // inits linger, or every ask was refused): skip the grace wait and
    // go straight to the force stage below.
    if remaining.asked_any() {
        let grace_ms = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX);
        let elapsed = coordinator._clock.elapsed_origin();
        let mut waited = 0;
        while waited < grace_ms {
            let step = (grace_ms - waited).min(100);
            coordinator._clock.sleep(step);
            if ended()? {
                return Ok(true);
            }
            // Account for the time in identity checks as well as sleeping.
            waited = (waited + step).max(elapsed().as_millis() as u64);
        }
    }
    // The parent can leave during grace. Its exit alone says nothing
    // about a flush in a reparented child. Never repin an absent root.
    let root_live = proceed_or_gone(target_state(coordinator, pid, expected)?, policy)?;
    if !root_live && remaining.gone() {
        return Ok(true);
    }
    ownership()?;
    if root_live && !coordinator._process.signal_tree(&target, true)? && remaining.gone() {
        return ended();
    }
    remaining.force();
    for _ in 0..20 {
        coordinator._clock.sleep(100);
        if ended()? {
            return Ok(true);
        }
    }
    ended()
}

/// Best-effort stop audit: a completed stop is reported even when the
/// audit append fails (the kill cannot be rolled back). The call sites
/// mark the payload with `auditUnrecorded` so the gap stays visible.
fn audit_stop(
    coordinator: &SessionCoordinator,
    actor: &str,
    project: &str,
    run_id: &str,
    data: BTreeMap<String, JsonValue>,
) -> bool {
    use wefton_state_ports::audit::sanitize_audit_event;
    let Ok(event) = sanitize_audit_event(
        actor,
        "session.stop",
        &JsonValue::String(project.to_owned()),
        &JsonValue::String(run_id.to_owned()),
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    ) else {
        return false;
    };
    coordinator
        ._store
        .audit()
        .append(&event, &mut |_| {})
        .is_ok()
}

fn mark_audit_unrecorded(extra: &mut BTreeMap<String, JsonValue>, audited: bool) {
    if !audited {
        extra.insert("auditUnrecorded".into(), JsonValue::Bool(true));
    }
}

fn close_run_record(
    coordinator: &SessionCoordinator,
    project: &str,
    run_id: &str,
) -> Result<bool, WeftonError> {
    let store = coordinator._store.project_store(project)?;
    let rows = store.list(
        super::host_run_record::COLLECTION,
        &|row| matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == run_id),
    )?;
    if rows.is_empty() {
        return Ok(false);
    }
    // Row ids hash the attempt, so ordering by id can pick an older attempt
    // while the reader reports the newest one by time. Close through the
    // reader's own order so the run stops reading as running.
    let latest = match super::host_run_reads::latest_current_attempt_row(&rows) {
        Some(row) => row,
        None => return Ok(false),
    };
    let text_of = |name: &str| match latest.fields.get(name) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    };
    if text_of("agentId").is_empty()
        || text_of("sessionId").is_empty()
        || text_of("attemptId").is_empty()
    {
        return Ok(false);
    }
    let ids = super::host_run_record::RunIds {
        account_label: None,
        runtime_labels: [
            "runtime_tier",
            "runtime_admission",
            "warning_en",
            "warning_zh_tw",
        ]
        .into_iter()
        .filter_map(|k| latest.fields.get(k).map(|v| (k.into(), v.clone())))
        .collect(),
        project_id: project.to_owned(),
        agent_id: text_of("agentId"),
        run_id: run_id.to_owned(),
        session_id: text_of("sessionId"),
        attempt_id: text_of("attemptId"),
        runtime_id: text_of("runtimeId"),
        model: match latest.fields.get("model") {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        },
        effort: match latest.fields.get("effort") {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        },
        task_ids: Vec::new(),
    };
    let at =
        super::host_launch_runtime::updated_at(coordinator._clock.now()).unwrap_or_else(|_| {
            latest
                .fields
                .get("at")
                .and_then(|value| match value {
                    JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        });
    // The process-group proof matches the isolation row's runtime session
    // id, not the work session id, so read it from this attempt's own row.
    let runtime_session_id = super::host_run_reads::current_attempt_rows(&rows)
        .iter()
        .find(|row| {
            matches!(row.fields.get("kind"), Some(JsonValue::String(kind)) if kind == "isolation")
        })
        .and_then(|row| match row.fields.get("runtimeSessionId") {
            Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
            _ => None,
        })
        .unwrap_or_else(|| text_of("sessionId"));
    let closed = wefton_contracts::turn_contract::CloseResult {
        runtime_session_id,
        cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        reason: Some("session_stop".to_string()),
    };
    match super::host_run_record::record_close(
        store,
        &ids,
        &at,
        super::host_run_record::ClosePhase::EndOfRun,
        Some(wefton_contracts::platform_tree_records::TreeCloseMode::Cancel),
        Some(&closed),
    ) {
        Ok(()) => Ok(true),
        Err(super::host_run_record::RecordFailure::WriteRefused(error)) => Err(*error),
        Err(super::host_run_record::RecordFailure::Rows(kinds)) => {
            // A failed close keeps the run record open so the stop can be
            // retried; reporting stopped over it would lose the evidence.
            let mut error = fail(
                ErrorCode::IoError,
                "run_close_failed",
                "session run record could not be closed",
                "工作階段執行記錄無法關閉",
            );
            error.details.insert(
                "kinds".into(),
                JsonValue::Array(
                    kinds
                        .iter()
                        .map(|kind| JsonValue::String(kind.to_string()))
                        .collect(),
                ),
            );
            Err(error)
        }
    }
}

/// Close the run of an agent whose process group is confirmed ended. A record
/// that cannot be written then is no failed stop: `None` says it is owed.
fn close_stopped_run(
    coordinator: &SessionCoordinator,
    project: &str,
    run_id: &str,
) -> Result<Option<bool>, WeftonError> {
    match close_run_record(coordinator, project, run_id) {
        Ok(closed) => Ok(Some(closed)),
        Err(error)
            if matches!(
                error.details.get("reason"),
                Some(JsonValue::String(reason)) if reason == "run_close_failed"
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// The agent is stopped, its record is still owed. The run stays open, so the
/// same command writes the record.
fn stopped_without_record(
    coordinator: &SessionCoordinator,
    actor: &str,
    agent: &str,
    project: &str,
    run_id: &str,
    pid: u32,
) -> JsonValue {
    let mut extra = BTreeMap::from([
        ("agent".into(), JsonValue::String(agent.to_owned())),
        ("runId".into(), JsonValue::String(run_id.to_owned())),
        ("pid".into(), unsigned(u64::from(pid))),
        ("runClosed".into(), JsonValue::Bool(false)),
    ]);
    let audited = audit_stop(coordinator, actor, project, run_id, extra.clone());
    extra.insert("project".into(), JsonValue::String(project.to_owned()));
    extra.insert(
        "note".into(),
        JsonValue::String(
            "The agent is stopped. Its run record could not be written yet; the same command writes it. / 代理已停止。執行記錄尚未寫入；再執行一次相同的指令即可補上。"
                .into(),
        ),
    );
    mark_audit_unrecorded(&mut extra, audited);
    stopped_json(true, "stopped", extra)
}

fn running_runs_for(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
) -> Result<Vec<wefton_feature_ports::sessions::RunRecord>, WeftonError> {
    let store = coordinator._store.project_store(project)?;
    let runs = super::host_run_reads::list_runs(store)?;
    Ok(runs
        .into_iter()
        .filter(|run| {
            run.agent_id == agent
                && run.status == wefton_feature_ports::sessions::RunStatus::Running
        })
        .collect())
}

pub(super) fn stop(
    coordinator: &SessionCoordinator,
    agent: &str,
    actor: &str,
    project: Option<&str>,
    grace: Option<Duration>,
    force_unconfirmed: bool,
) -> Result<JsonValue, WeftonError> {
    use wefton_feature_ports::agents::AgentService;
    use wefton_policy_rules::lead::{LeadProof, leader_required, may_lead};

    if agent.is_empty() {
        return Err(fail(
            ErrorCode::InvalidInput,
            "agent_missing",
            "agent id is required",
            "需要代理編號",
        ));
    }
    // The wall: only the top authority of the stopped agent's project may
    // stop it, `--force-unconfirmed` included. The command line checks the
    // actor shape only; this service gate decides. When the project is
    // stated, judge before any lookup, so a missing or foreign id answers
    // the same refusal as an existing one.
    let stated = project.filter(|project| !project.is_empty());
    if let Some(stated) = stated {
        // A person passes without resolving a holder; anybody else is
        // judged against the project's live lease.
        if !may_lead(&LeadProof {
            actor,
            leader_id: None,
        }) {
            let holder = coordinator._services.current_leader(stated).ok().flatten();
            if !may_lead(&LeadProof {
                actor,
                leader_id: holder.as_deref(),
            }) {
                return Err(leader_required(
                    "session stop",
                    Some(stated),
                    holder.as_deref(),
                ));
            }
        }
    }
    let record = coordinator._services.get_agent(agent).map_err(|error| {
        // No oracle: without a stated project the row is the only way to
        // know the scope, so judge the bare actor instead of leaking
        // whether the id exists. A person keeps the lookup error; anybody
        // else gets the same refusal as for an existing session.
        if stated.is_some()
            || may_lead(&LeadProof {
                actor,
                leader_id: None,
            })
        {
            return error;
        }
        leader_required("session stop", None, None)
    })?;
    let resolved = match stated {
        Some(stated) => stated.to_owned(),
        None => agent_project(&record).ok_or_else(|| {
            fail(
                ErrorCode::IntegrityFailure,
                "session_agent_project_missing",
                "session agent record has no project",
                "工作階段代理記錄缺少專案",
            )
        })?,
    };
    if agent_project(&record).as_deref() != Some(resolved.as_str()) {
        return Err(fail(
            ErrorCode::NotFound,
            "session_agent_project_mismatch",
            "agent does not belong to this project",
            "代理不屬於此專案",
        ));
    }
    // The unstated-project path resolved the scope from the row: judge it
    // now, before looking at or settling anything.
    if stated.is_none()
        && !may_lead(&LeadProof {
            actor,
            leader_id: None,
        })
    {
        let holder = coordinator
            ._services
            .current_leader(&resolved)
            .ok()
            .flatten();
        if !may_lead(&LeadProof {
            actor,
            leader_id: holder.as_deref(),
        }) {
            return Err(leader_required(
                "session stop",
                Some(&resolved),
                holder.as_deref(),
            ));
        }
    }
    super::actor::validate(coordinator._services.as_ref(), &resolved, actor)?;

    let policy = if force_unconfirmed {
        wefton_execution_ports::runner_host::RunnerTerminationPolicy::ForceUnconfirmedAudited
    } else {
        wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed
    };
    let timeout = capped_grace(grace);

    let row_id = format!("{resolved}:{agent}");
    let project_store = coordinator._store.project_store(&resolved)?;
    let running = project_store.get(RUNNING_COLLECTION, &row_id)?;
    if let Some(row) = running {
        let settle = || {
            wefton_agents::runner_svc::settle_stopped_turn(
                coordinator._store.clone(),
                coordinator._clock.clone(),
                &resolved,
                &row,
            )
            .map_err(|error| {
                if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "runner_row_replaced")
                {
                    ownership_changed_error()
                } else {
                    error
                }
            })
        };
        let pid = field_pid(&row.fields, "pid").unwrap_or(0);
        if pid < 2 {
            // A damaged row carries no usable pid, but the agent's trees
            // and open run may still need closing. Re-check the row first,
            // and again after the scan inside the recovery: the agent-wide
            // recovery must not close a successor that replaced the row or
            // registered its tree after the first check.
            let row_unchanged = || {
                let current = project_store.get(RUNNING_COLLECTION, &row_id)?;
                let same = current.as_ref().is_some_and(|fresh| {
                    field_pid(&fresh.fields, "pid") == field_pid(&row.fields, "pid")
                        && field_u64(&fresh.fields, "process_started_at")
                            == field_u64(&row.fields, "process_started_at")
                        && field_text(&fresh.fields, "run_id") == field_text(&row.fields, "run_id")
                });
                if same {
                    Ok(())
                } else {
                    Err(ownership_changed_error())
                }
            };
            row_unchanged()?;
            let outcome = quiesce_idle_agent_trees(coordinator, &resolved, agent, &row_unchanged)?;
            let cleaned = outcome.cleaned;
            let damaged_run_id = field_text(&row.fields, "run_id").unwrap_or_default();
            let run_closed = if damaged_run_id.is_empty() {
                false
            } else {
                let closed = close_stopped_run(coordinator, &resolved, &damaged_run_id)?;
                let Some(closed) = closed else {
                    return Ok(stopped_without_record(
                        coordinator,
                        actor,
                        agent,
                        &resolved,
                        &damaged_run_id,
                        pid,
                    ));
                };
                closed
            };
            settle()?;
            if cleaned > 0 || run_closed {
                let mut data = BTreeMap::from([
                    ("agent".into(), JsonValue::String(agent.to_owned())),
                    ("pid".into(), unsigned(u64::from(pid))),
                    ("runClosed".into(), JsonValue::Bool(run_closed)),
                ]);
                if !damaged_run_id.is_empty() {
                    data.insert("runId".into(), JsonValue::String(damaged_run_id.clone()));
                }
                let audited = audit_stop(coordinator, actor, &resolved, &damaged_run_id, data);
                let mut extra = BTreeMap::from([
                    ("agent".into(), JsonValue::String(agent.to_owned())),
                    ("project".into(), JsonValue::String(resolved.clone())),
                    ("pid".into(), unsigned(u64::from(pid))),
                    ("runClosed".into(), JsonValue::Bool(run_closed)),
                ]);
                if !damaged_run_id.is_empty() {
                    extra.insert("runId".into(), JsonValue::String(damaged_run_id));
                }
                mark_audit_unrecorded(&mut extra, audited);
                return Ok(stopped_json(true, stop_reason(&outcome), extra));
            }
            return Ok(no_running_session());
        }
        let started_ms = field_u64(&row.fields, "process_started_at");
        let expected = started_ms.map(ms_to_system_time);
        let observed = coordinator
            ._runner_host
            .process_start_identity(pid, IDENTITY_TIMEOUT)?;
        let run_id = field_text(&row.fields, "run_id").unwrap_or_default();
        let running_tree_id = field_text(&row.fields, "tree_id");
        let confirmed = match (observed, expected) {
            (Some(observed), Some(expected)) => {
                match compare_identities(coordinator, observed, expected) {
                    StartComparison::Same => Some(true),
                    StartComparison::Possible => None,
                    StartComparison::Other => return Err(mismatch_error()),
                }
            }
            (Some(_), None) => None,
            (None, _) => {
                let outcome = quiesce_stopped_agent(
                    coordinator,
                    &resolved,
                    agent,
                    pid,
                    &run_id,
                    running_tree_id.as_deref(),
                )?;
                let cleaned = outcome.cleaned;
                let mut already_ended = outcome.already_ended;
                let run_closed = if run_id.is_empty() {
                    false
                } else {
                    match close_stopped_run(coordinator, &resolved, &run_id)? {
                        Some(closed) => closed,
                        None => {
                            return Ok(stopped_without_record(
                                coordinator,
                                actor,
                                agent,
                                &resolved,
                                &run_id,
                                pid,
                            ));
                        }
                    }
                };
                settle()?;
                // The run-scoped quiesce found nothing and the run record
                // stayed open: consult the registry before reporting idle,
                // refusing when a successor row appeared after the settle.
                let no_successor_row = || {
                    let current = project_store.get(RUNNING_COLLECTION, &row_id)?;
                    let settled = current.as_ref().is_none_or(|fresh| {
                        field_pid(&fresh.fields, "pid") == Some(pid)
                            && field_u64(&fresh.fields, "process_started_at") == started_ms
                            && field_text(&fresh.fields, "run_id").unwrap_or_default() == run_id
                    });
                    if settled {
                        Ok(())
                    } else {
                        Err(ownership_changed_error())
                    }
                };
                let cleaned = if cleaned == 0 && !run_closed {
                    let second =
                        quiesce_idle_agent_trees(coordinator, &resolved, agent, &no_successor_row)?;
                    already_ended |= second.already_ended;
                    second.cleaned
                } else {
                    cleaned
                };
                if cleaned > 0 || run_closed {
                    let mut data = BTreeMap::from([
                        ("agent".into(), JsonValue::String(agent.to_owned())),
                        ("pid".into(), unsigned(u64::from(pid))),
                        ("runClosed".into(), JsonValue::Bool(run_closed)),
                    ]);
                    if !run_id.is_empty() {
                        data.insert("runId".into(), JsonValue::String(run_id.clone()));
                    }
                    let audited = audit_stop(coordinator, actor, &resolved, &run_id, data);
                    let mut extra = BTreeMap::from([
                        ("agent".into(), JsonValue::String(agent.to_owned())),
                        ("project".into(), JsonValue::String(resolved)),
                        ("pid".into(), unsigned(u64::from(pid))),
                        ("runClosed".into(), JsonValue::Bool(run_closed)),
                    ]);
                    if !run_id.is_empty() {
                        extra.insert("runId".into(), JsonValue::String(run_id));
                    }
                    mark_audit_unrecorded(&mut extra, audited);
                    let reason = if already_ended {
                        "already_ended"
                    } else {
                        "stopped"
                    };
                    return Ok(stopped_json(true, reason, extra));
                }
                return Ok(no_running_session());
            }
        };
        if confirmed.is_none()
            && policy
                == wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed
        {
            return Err(unconfirmed_error());
        }
        let ownership = || {
            let current = project_store.get(RUNNING_COLLECTION, &row_id)?;
            let same = current.as_ref().is_some_and(|row| {
                field_pid(&row.fields, "pid") == Some(pid)
                    && field_u64(&row.fields, "process_started_at") == started_ms
                    && field_text(&row.fields, "run_id").unwrap_or_default() == run_id
            });
            if same {
                Ok(())
            } else {
                Err(ownership_changed_error())
            }
        };
        if !terminate_grace_then_force(coordinator, pid, expected, policy, timeout, &ownership)? {
            return Ok(stopped_json(
                false,
                "process_still_alive",
                BTreeMap::from([("pid".into(), unsigned(u64::from(pid)))]),
            ));
        }
        let outcome = quiesce_stopped_agent(
            coordinator,
            &resolved,
            agent,
            pid,
            &run_id,
            running_tree_id.as_deref(),
        )?;
        let run_closed = if run_id.is_empty() {
            false
        } else {
            match close_stopped_run(coordinator, &resolved, &run_id)? {
                Some(closed) => closed,
                None => {
                    return Ok(stopped_without_record(
                        coordinator,
                        actor,
                        agent,
                        &resolved,
                        &run_id,
                        pid,
                    ));
                }
            }
        };
        settle()?;
        let mut data = BTreeMap::from([
            ("agent".into(), JsonValue::String(agent.to_owned())),
            ("pid".into(), unsigned(u64::from(pid))),
            ("runClosed".into(), JsonValue::Bool(run_closed)),
        ]);
        if !run_id.is_empty() {
            data.insert("runId".into(), JsonValue::String(run_id.clone()));
        }
        let audited = audit_stop(coordinator, actor, &resolved, &run_id, data);
        let mut extra = BTreeMap::from([
            ("agent".into(), JsonValue::String(agent.to_owned())),
            ("project".into(), JsonValue::String(resolved.clone())),
            ("pid".into(), unsigned(u64::from(pid))),
            ("runClosed".into(), JsonValue::Bool(run_closed)),
        ]);
        if !run_id.is_empty() {
            extra.insert("runId".into(), JsonValue::String(run_id));
        }
        mark_audit_unrecorded(&mut extra, audited);
        return Ok(stopped_json(true, stop_reason(&outcome), extra));
    }

    let running_runs = running_runs_for(coordinator, &resolved, agent)?;
    if let Some(run) = running_runs.first() {
        let Some(pid) = run.pid.filter(|pid| *pid >= 2) else {
            // No usable PID: process termination cannot be confirmed, so the
            // run stays open and the stop reports unconfirmed, never success.
            return Ok(stopped_json(
                false,
                "termination_unconfirmed",
                BTreeMap::from([
                    ("agent".into(), JsonValue::String(agent.to_owned())),
                    ("project".into(), JsonValue::String(resolved.clone())),
                    ("runId".into(), JsonValue::String(run.run_id.clone())),
                ]),
            ));
        };
        let observed = coordinator
            ._runner_host
            .process_start_identity(pid, IDENTITY_TIMEOUT)?;
        if observed.is_none() {
            let outcome =
                quiesce_stopped_agent(coordinator, &resolved, agent, pid, &run.run_id, None)?;
            let cleaned = outcome.cleaned;
            let mut already_ended = outcome.already_ended;
            let Some(run_closed) = close_stopped_run(coordinator, &resolved, &run.run_id)? else {
                return Ok(stopped_without_record(
                    coordinator,
                    actor,
                    agent,
                    &resolved,
                    &run.run_id,
                    pid,
                ));
            };
            // The stop entered with no running row: refuse the agent-wide
            // close when one appeared, it belongs to a successor.
            let no_successor_row = || {
                if project_store.get(RUNNING_COLLECTION, &row_id)?.is_none() {
                    Ok(())
                } else {
                    Err(ownership_changed_error())
                }
            };
            let cleaned = if cleaned == 0 && !run_closed {
                let second =
                    quiesce_idle_agent_trees(coordinator, &resolved, agent, &no_successor_row)?;
                already_ended |= second.already_ended;
                second.cleaned
            } else {
                cleaned
            };
            if cleaned > 0 || run_closed {
                let data = BTreeMap::from([
                    ("agent".into(), JsonValue::String(agent.to_owned())),
                    ("runId".into(), JsonValue::String(run.run_id.clone())),
                    ("runClosed".into(), JsonValue::Bool(run_closed)),
                ]);
                let audited = audit_stop(coordinator, actor, &resolved, &run.run_id, data);
                let mut extra = BTreeMap::from([
                    ("agent".into(), JsonValue::String(agent.to_owned())),
                    ("project".into(), JsonValue::String(resolved)),
                    ("runId".into(), JsonValue::String(run.run_id.clone())),
                    ("runClosed".into(), JsonValue::Bool(run_closed)),
                ]);
                mark_audit_unrecorded(&mut extra, audited);
                let reason = if already_ended {
                    "already_ended"
                } else {
                    "stopped"
                };
                return Ok(stopped_json(true, reason, extra));
            }
            return Ok(no_running_session());
        }
        if policy == wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed
        {
            return Err(unconfirmed_error());
        }
        let ownership = || {
            let current = running_runs_for(coordinator, &resolved, agent)?;
            let same = current
                .iter()
                .find(|candidate| candidate.run_id == run.run_id)
                .is_some_and(|candidate| candidate.pid == Some(pid));
            if same {
                Ok(())
            } else {
                Err(ownership_changed_error())
            }
        };
        if !terminate_grace_then_force(coordinator, pid, None, policy, timeout, &ownership)? {
            return Ok(stopped_json(
                false,
                "process_still_alive",
                BTreeMap::from([("pid".into(), unsigned(u64::from(pid)))]),
            ));
        }
        let outcome = quiesce_stopped_agent(coordinator, &resolved, agent, pid, &run.run_id, None)?;
        let Some(run_closed) = close_stopped_run(coordinator, &resolved, &run.run_id)? else {
            return Ok(stopped_without_record(
                coordinator,
                actor,
                agent,
                &resolved,
                &run.run_id,
                pid,
            ));
        };
        let data = BTreeMap::from([
            ("agent".into(), JsonValue::String(agent.to_owned())),
            ("runId".into(), JsonValue::String(run.run_id.clone())),
            ("runClosed".into(), JsonValue::Bool(run_closed)),
        ]);
        let audited = audit_stop(coordinator, actor, &resolved, &run.run_id, data);
        let mut extra = BTreeMap::from([
            ("agent".into(), JsonValue::String(agent.to_owned())),
            ("project".into(), JsonValue::String(resolved)),
            ("runId".into(), JsonValue::String(run.run_id.clone())),
            ("runClosed".into(), JsonValue::Bool(run_closed)),
        ]);
        mark_audit_unrecorded(&mut extra, audited);
        return Ok(stopped_json(true, stop_reason(&outcome), extra));
    }

    // The idle scan is agent-wide: recheck the idle state after the scan so
    // a run that started under the stop keeps its tree; the retry stops it.
    let still_idle = || {
        if project_store.get(RUNNING_COLLECTION, &row_id)?.is_some() {
            return Err(ownership_changed_error());
        }
        if running_runs_for(coordinator, &resolved, agent)?.is_empty() {
            Ok(())
        } else {
            Err(ownership_changed_error())
        }
    };
    let outcome = quiesce_idle_agent_trees(coordinator, &resolved, agent, &still_idle)?;
    if outcome.cleaned > 0 {
        let data = BTreeMap::from([
            ("agent".into(), JsonValue::String(agent.to_owned())),
            ("runClosed".into(), JsonValue::Bool(false)),
        ]);
        let audited = audit_stop(coordinator, actor, &resolved, "", data);
        let mut extra = BTreeMap::from([
            ("agent".into(), JsonValue::String(agent.to_owned())),
            ("project".into(), JsonValue::String(resolved)),
            ("runClosed".into(), JsonValue::Bool(false)),
        ]);
        mark_audit_unrecorded(&mut extra, audited);
        return Ok(stopped_json(true, stop_reason(&outcome), extra));
    }
    Ok(no_running_session())
}

#[cfg(test)]
#[path = "host_stop_fixstop_tests.rs"]
mod host_stop_fixstop_tests;
#[cfg(test)]
#[path = "host_stop_r2_tests.rs"]
mod host_stop_r2_tests;
#[cfg(test)]
#[path = "host_stop_r3_tests.rs"]
mod host_stop_r3_tests;
