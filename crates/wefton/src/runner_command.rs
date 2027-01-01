//! `runner` on Linux, and the runner composition every host shares
//! (`compose_runner`): wake, timers, stall and hold wiring for one project.
#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{inputs_of, with_services};
#[cfg(target_os = "linux")]
use crate::n01_commands::review_support::{Flags, canonical_actor_of, usage};
use crate::n01_commands::review_support::{agents_of, models_of};
use crate::n01_session_command::failure;
#[cfg(target_os = "linux")]
use crate::n01_session_command::io_failure;
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
#[cfg(target_os = "linux")]
use wefton_agents::runner_svc::RunnerRequest;
use wefton_agents::runner_svc::{self};
#[cfg(target_os = "linux")]
use wefton_cli::cli_output::ExitCode;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
#[cfg(target_os = "linux")]
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
use wefton_feature_ports::projects::ProjectService as _;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review_rules::review_directives::{
    DirectiveKind, ReviewDirective, Verdict, review_directives_of,
};

pub(crate) fn runner_cap(limits: &JsonValue, key: &str, fallback: u64) -> u64 {
    let capped = match limits {
        JsonValue::Object(top) => match top.get("runner") {
            Some(JsonValue::Object(section)) => match section.get(key) {
                Some(JsonValue::Number(number)) => match number.as_u64() {
                    Some(value) => value,
                    None => return fallback,
                },
                _ => return fallback,
            },
            _ => return fallback,
        },
        _ => return fallback,
    };
    if (1..=100).contains(&capped) {
        capped
    } else {
        fallback
    }
}

pub(crate) use wefton_policy_rules::policy_limits::message_failure_limit;

fn stall_config(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project: &str,
) -> Result<runner_svc::stall::StallConfig, WeftonError> {
    let limits = handles.effective_project_limits(project)?;
    Ok(runner_svc::stall::installed_stall_config_of(&limits))
}

/// What the project's runner acts as when it reads inboxes and wakes seats,
/// whoever started it. The starter is only checked and recorded.
pub(crate) const RUNNER_ACTOR: &str = "human:runner";

fn wake_config(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project: &str,
    snapshot: &wefton_execution_ports::runner_host::RunnerLaunchSnapshot,
    environment: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<runner_svc::wake::WakeConfig, WeftonError> {
    let limits = handles.effective_project_limits(project)?;
    let mut wake = runner_svc::wake::WakeConfig {
        exe: snapshot.executable.clone(),
        cwd: snapshot.cwd.clone(),
        data_dir: snapshot.data_root.clone(),
        environment: environment.clone(),
        actor: RUNNER_ACTOR.to_string(),
        max_concurrent: 1, // Filled by apply_wake_limits below.
        max_starts_per_round: runner_svc::wake::DEFAULT_MAX_STARTS_PER_ROUND,
        per_runtime: Default::default(),
        memory_floor_mb: None,
        turn_timeout_ms: 0,
    };
    apply_wake_limits(&mut wake, &limits, None);
    Ok(wake)
}

fn apply_wake_limits(
    wake: &mut runner_svc::wake::WakeConfig,
    limits: &JsonValue,
    cap: Option<u64>,
) {
    wake.turn_timeout_ms = wefton_policy_rules::policy_limits::session_turn_limits_of(
        limits,
        wefton_policy_rules::rbac::AgentRole::Worker,
    )
    .max_turn_ms
    .unwrap_or(45 * 60 * 1_000);
    wake.max_concurrent = super::concurrency(limits).0.min(cap.unwrap_or(100));
    wake.max_starts_per_round = runner_cap(
        limits,
        "maxStartsPerRound",
        runner_svc::wake::DEFAULT_MAX_STARTS_PER_ROUND,
    );
    wake.per_runtime = runtime_limits(limits);
    wake.memory_floor_mb = memory_floor(limits);
}

/// Turns at once per runtime, bounded by project settings and the sign-in.
pub(crate) fn runtime_limits(
    limits: &JsonValue,
) -> std::collections::BTreeMap<String, runner_svc::wake::RuntimeLimit> {
    use runner_svc::wake::RuntimeLimit;
    let mut out: std::collections::BTreeMap<String, RuntimeLimit> =
        std::collections::BTreeMap::new();
    // No vendor limit by default: every vendor runs side by side (private
    // seat copies carry renewals to the holder and back). Only the
    // person's own perRuntime setting caps a runtime.
    let own = match limits {
        JsonValue::Object(top) => match top.get("runner") {
            Some(JsonValue::Object(section)) => section.get("perRuntime"),
            _ => None,
        },
        _ => None,
    };
    if let Some(JsonValue::Object(own)) = own {
        for (runtime, turns) in own {
            let turns = match turns {
                JsonValue::Number(number) => number.as_u64().unwrap_or(0),
                _ => 0,
            };
            if (1..=100).contains(&turns) {
                out.entry(runtime.clone())
                    .and_modify(|limit| limit.turns = limit.turns.min(turns))
                    .or_insert(RuntimeLimit { turns });
            }
        }
    }
    out
}

fn memory_floor(limits: &JsonValue) -> Option<u64> {
    let JsonValue::Object(top) = limits else {
        return None;
    };
    let Some(JsonValue::Object(section)) = top.get("runner") else {
        return None;
    };
    match section.get("memory_floor_mb")? {
        JsonValue::Number(number) => number.as_u64(),
        _ => None,
    }
}

pub(crate) fn timer_minutes(limits: &JsonValue, key: &str, fallback: u64) -> u64 {
    let minutes = match limits {
        JsonValue::Object(top) => match top.get("runner") {
            Some(JsonValue::Object(section)) => match section.get(key) {
                Some(JsonValue::Number(number)) => match number.as_u64() {
                    Some(value) => value,
                    None => return fallback,
                },
                _ => return fallback,
            },
            _ => return fallback,
        },
        _ => return fallback,
    };
    if (1..=1440).contains(&minutes) {
        minutes
    } else {
        fallback
    }
}

#[path = "runner_review_timers.rs"]
mod review_timers;

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[path = "runner_soak_leak.rs"]
mod soak_leak;
use review_timers::{review_request_superseded, timer_verdict_retry};

#[allow(clippy::too_many_arguments)]
fn timers_config(
    handles: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    project: &str,
    clock: &Arc<dyn wefton_execution_ports::clock::ClockPort>,
    git: &Arc<dyn wefton_execution_ports::process::GitRunPort>,
    data_dir: &std::path::Path,
) -> Result<
    (
        runner_svc::timers::TimersConfig,
        Arc<wefton_review::review_assign::ReviewCoordinator>,
    ),
    WeftonError,
> {
    let limits = handles
        .effective_project_limits(project)
        .unwrap_or(JsonValue::Object(Default::default()));
    let first_minutes = timer_minutes(
        &limits,
        "alert_first_minutes",
        runner_svc::timers::DEFAULT_FIRST_MINUTES,
    );
    let repeat_cap_minutes = timer_minutes(
        &limits,
        "alert_repeat_cap_minutes",
        runner_svc::timers::DEFAULT_REPEAT_CAP_MINUTES,
    );
    let messages = match bound_service(handles, ServiceSlot::Messages)? {
        BoundService::Messages(messages) => messages,
        _ => {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "the messages slot holds another service",
                "slot_mismatch",
            ));
        }
    };
    let copies = wefton_review::review_copy::review_copies(
        state.clone(),
        project.to_string(),
        clock.clone(),
    )
    .with_git(git.clone());
    let owner = Arc::new(wefton_review::review_assign::review_coordinator(
        state.clone(),
        agents_of(handles)?,
        messages.clone(),
        Arc::new(copies),
        models_of(handles)?,
        handles.clone(),
        clock.clone(),
        git.clone(),
        crate::app_entry::n01_login::SignInState::native(state.clone(), data_dir),
    ));
    let review: Arc<dyn wefton_feature_ports::review::ReviewService> = owner.clone();
    let loop_owner = (data_dir.to_owned(), state.clone(), owner.clone());
    let loop_messages = messages.clone();
    let send_project = project.to_string();
    let send_state = state.clone();
    let send = Arc::new(
        move |alert: &runner_svc::timers::TimerAlert| -> Result<String, WeftonError> {
            if alert.item_kind == "review_request"
                && let Some(task_id) = alert.task_id.as_deref()
                && review_request_superseded(&send_state, &send_project, task_id, &alert.item_id)
            {
                return Ok(format!("suppressed:{}", alert.key));
            }
            let to = alert.to.clone().ok_or_else(|| {
                failure(
                    ErrorCode::IntegrityFailure,
                    "Timer recipient is missing. / 定時通知缺少收件人。",
                    "timer_recipient_missing",
                )
            })?;
            let body = BTreeMap::from([
                ("kind".to_string(), JsonValue::String("timer_alert".into())),
                ("text".to_string(), JsonValue::String(alert.text.clone())),
                (
                    "itemKind".to_string(),
                    JsonValue::String(alert.item_kind.clone()),
                ),
                (
                    "itemId".to_string(),
                    JsonValue::String(alert.item_id.clone()),
                ),
                (
                    "step".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(alert.step_minutes)),
                ),
                (
                    "clearCommand".to_string(),
                    JsonValue::String(alert.clear_command.clone()),
                ),
            ]);
            let sent = messages.send(&EnvelopeInput {
                project_id: send_project.clone(),
                from: alert.from.clone(),
                to,
                message_type: MessageType::Blocker,
                body,
                idempotency_key: alert.key.clone(),
                task_id: alert.task_id.clone(),
                thread_id: None,
                correlation_id: None,
                priority: None,
                response_required: Some(true),
                message_id: None,
                context_policy: None,
            })?;
            Ok(sent.message_id)
        },
    );
    let retry_state = state.clone();
    let retry = Arc::new(move |project: &str, task_id: &str, request_id: &str| {
        timer_verdict_retry(&retry_state, review.as_ref(), project, task_id, request_id)
    });
    let loop_state = state.clone();
    let loop_handles = handles.clone();
    #[cfg(target_os = "linux")]
    let check_root = data_dir.to_owned();
    #[cfg(not(target_os = "linux"))]
    let _ = data_dir;
    let verdicts_seen = std::sync::Mutex::new(None);
    let optimize_root = data_dir.to_owned();
    let optimize_clock = clock.clone();
    let loop_sweep = Arc::new(
        move |project: &str, now: std::time::SystemTime| -> Result<(), WeftonError> {
            let store = loop_state.project_store(project)?;
            #[cfg(target_os = "linux")]
            if let Err(error) = crate::n01_commands::project_checks_command::discovery::poll(
                loop_state.as_ref(),
                &check_root,
                project,
                None,
            ) {
                wefton_foundation::eprintln_clean!(
                    "Check discovery for {project}: {}",
                    error.message
                );
            }
            #[cfg(target_os = "linux")]
            crate::app_entry::n01_check_return::recover_project(
                &check_root,
                &loop_state,
                &loop_handles,
                project,
            )?;
            recover_reviews(loop_handles.as_ref(), store, project)?;
            if let Err(error) = loop_owner.2.sweep_second_looks(project) {
                wefton_foundation::eprintln_clean!(
                    "Independent review / 獨立審查: {}",
                    error.message
                );
            }
            retry_seat_waits(&loop_owner, loop_handles.as_ref(), store, project)?;
            #[cfg(target_os = "linux")]
            if let Err(error) = crate::commands::dispatch::dispatch_command::settle_dispatch_reviews(
                &check_root,
                store,
                project,
            ) {
                wefton_foundation::eprintln_clean!(
                    "dispatch review settlement for {project}: {}",
                    error.message
                );
            }
            if let Err(error) =
                wefton_feature_ports::compose::compose_dispatch::compose_auto_review::deliver_report_results(
                    loop_handles.as_ref(), project,
                )
            {
                wefton_foundation::eprintln_clean!("result delivery for {project}: {}", error.message);
            }
            if let Err(error) = wefton_messages::task_lifecycle::queue_dependency_choices(
                loop_state.as_ref(),
                project,
                now,
            ) {
                wefton_foundation::eprintln_clean!(
                    "dependency notices for {project}: {}",
                    error.message
                );
            }
            #[cfg(target_os = "linux")]
            recheck_repairs(&loop_owner, loop_handles.as_ref(), store, project)?;
            loop_owner
                .2
                .recover_repair_confirmations(store, project, now, std::process::id())?;
            if cfg!(feature = "stall-zero-c") {
                retry_waiting_reviews(loop_handles.as_ref(), store, project, now)?;
            }
            wefton_review::review::loop_sync::retry_owner_notices(
                store,
                loop_messages.as_ref(),
                project,
            )?;
            let due = wefton_review::review::loop_sync::due_loop_deadlines(store, now)?;
            for deadline in &due {
                wefton_review::review::loop_sync::apply_loop_deadline(
                    store,
                    loop_messages.as_ref(),
                    project,
                    &deadline.task,
                    deadline.kind,
                    deadline.round,
                    now,
                )?;
            }
            crate::optimizer::ledger::watch(
                &optimize_root,
                project,
                &verdicts_seen,
                optimize_clock.as_ref(),
            );
            Ok(())
        },
    );
    Ok((
        runner_svc::timers::TimersConfig {
            first_minutes,
            repeat_cap_minutes,
            send,
            retry,
            loop_sweep: Some(loop_sweep),
        },
        owner,
    ))
}

// Reports record the active review intent before creating any part requests.
// Scan those intents so a part can be replaced even after dispatch completes.
/// Run the same recovery at startup and on every runner round. Each delivery
/// has its own transaction, so a bad assignment cannot starve its peers.
pub fn recover_reviews(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
) -> Result<(), WeftonError> {
    wefton_sessions::session_command::recover_review_rotations(handles, store, project)?;
    wefton_review::review_assign::recover_takeovers(store, handles, project)?;
    wefton_feature_ports::review::ReviewService::finish_half_recorded(handles, project)?;
    use wefton_state_ports::store::Bounded;
    const PENDING: &str = "review-part-dispatch-pending";
    let rows = match store.list_bounded(PENDING, &|_| true, 4096, 4096)? {
        Bounded::Complete(rows) => rows,
        Bounded::Exceeded { .. } => {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "too many pending review part dispatches / 待派送的審查分區過多".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("review_parts_recovery_overflow".into()),
                )]),
            });
        }
    };
    for row in rows {
        let _dispatch = wefton_feature_ports::messages::MessageService::lock_dispatch_replies(
            handles, project,
        )?;
        let decides = wefton_state_ports::store::REVIEW_DECIDES;
        // Auto-review assigns, so it stages the seal's chain entry: a lost
        // number runs again. Notices are staged under idempotency keys.
        let result = wefton_state_ports::store::project_command_retry_on_conflict(
            store,
            project,
            true,
            decides,
            || {
                let Some(row) = store.get(PENDING, &row.id)? else {
                    return Ok(());
                };
                let field = |key| match row.fields.get(key) {
                    Some(JsonValue::String(value)) => Some(value.as_str()),
                    _ => None,
                };
                if field("projectId") != Some(project) || field("taskId") != Some(row.id.as_str()) {
                    // This marker cannot identify a matching generation. Retire only
                    // the marker and leave any task named by its contents alone.
                    store.delete(PENDING, &row.id, Some(row.version))?;
                    return Ok(());
                }
                let task = store.get("tasks", &row.id)?;
                let valid = task.as_ref().is_some_and(|task| {
                    task.fields.get("projectId") == Some(&JsonValue::String(project.into()))
                        && task.fields.get("state") == Some(&JsonValue::String("REPORTED".into()))
                        && task.fields.get("reportRevision") == row.fields.get("reportRevision")
                        && task.fields.get("assignee") == row.fields.get("assignee")
                        && ["workerGeneration", "generation", "tip", "assignedBase"]
                            .iter()
                            .all(|key| {
                                row.fields
                                    .get(*key)
                                    .is_none_or(|v| Some(v) == task.fields.get(*key))
                            })
                        && !task.fields.contains_key("integratedBatch")
                        && wefton_feature_ports::messages::report_revision(&task.fields)
                            .is_some_and(|revision| {
                                wefton_feature_ports::messages::report_delivery(
                                    &task.fields,
                                    revision,
                                )
                                .is_none()
                            })
                        && wefton_feature_ports::review_freshness::selected_pass(&task.fields)
                            .is_none()
                });
                if !valid {
                    store.delete(PENDING, &row.id, Some(row.version))?;
                    return Ok(());
                }
                let Some(task) = task else { return Ok(()) };
                use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
                    AutoReviewOutcome, after_report_under_dispatch_lock,
                    after_verdict_under_dispatch_lock,
                };
                let parts = automatic_parts(&task.fields);
                if let Some(pass) =
                    wefton_feature_ports::review_freshness::selected_pass(&task.fields)
                {
                    if parts.is_some()
                        && let Some(JsonValue::String(reviewer)) = pass.get("reviewerAgentId")
                        && matches!(
                            after_verdict_under_dispatch_lock(
                                handles,
                                project,
                                &row.id,
                                &format!("agent:{reviewer}"),
                                reviewer,
                            )?,
                            AutoReviewOutcome::Waiting(_)
                        )
                    {
                        return Ok(());
                    }
                    store.delete(PENDING, &row.id, Some(row.version))?;
                    return Ok(());
                }
                if let Some(parts) = parts {
                    if task.fields.get("reviewPartsSuperseded") == task.fields.get("reportRevision")
                        || parts.keys().all(|part| part_decided(&task.fields, part))
                    {
                        store.delete(PENDING, &row.id, Some(row.version))?;
                        return Ok(());
                    }
                    if !part_dispatch_needed(store, &task.fields, parts)? {
                        return Ok(());
                    }
                }
                let Some(assignee) = field("assignee").filter(|id| !id.is_empty()) else {
                    return Err(WeftonError {
                        code: ErrorCode::IntegrityFailure,
                        message: "invalid pending review assignee / 待審查受派人無效".into(),
                        details: BTreeMap::from([(
                            "reason".into(),
                            JsonValue::String("review_parts_recovery_invalid".into()),
                        )]),
                    });
                };
                let outcome = after_report_under_dispatch_lock(
                    handles,
                    project,
                    &row.id,
                    &format!("agent:{assignee}"),
                )?;
                if !matches!(
                    outcome,
                    AutoReviewOutcome::Waiting(_) | AutoReviewOutcome::ReviewAssignedParts { .. }
                ) && let Some(live) = store.get(PENDING, &row.id)?
                    && live.version == row.version
                {
                    store.delete(PENDING, &row.id, Some(live.version))?;
                }
                Ok(())
            },
        );
        if let Err(error) = result {
            if matches!(
                error.code,
                ErrorCode::Forbidden
                    | ErrorCode::InvalidInput
                    | ErrorCode::IntegrityFailure
                    | ErrorCode::NotFound
                    | ErrorCode::Unsupported
            ) {
                let rev = match row.fields.get("reportRevision") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
                    _ => 0,
                };
                // `review assign` refuses without an actor.
                let actor = wefton_state_ports::leader_inbox::leader_of_record(store, project)
                    .ok()
                    .flatten()
                    .map_or_else(|| "human:<name>".to_string(), |id| format!("agent:{id}"));
                let way_on =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                        .arg(&row.id)
                        .flag("project", project)
                        .flag_or_placeholder("actor", &actor, "human:<name>")
                        .to_string();
                let text = format!(
                    "review part dispatch recovery stopped for {} ({:?}): {}; not retrying at future starts. Next: `{way_on}` / 任務 {} 的審查分區派送恢復已停止（{:?}）：{}；之後啟動不再重試。下一步：`{way_on}`",
                    row.id, error.code, error.message, row.id, error.code, error.message
                );
                let stopped_now = wefton_state_ports::store::project_command_retry_on_conflict(
                    store,
                    project,
                    true,
                    decides,
                    || {
                        let Some(live) = store.get(PENDING, &row.id)? else {
                            return Ok(false);
                        };
                        if live.version != row.version {
                            return Ok(false);
                        }
                        let notice = wefton_state_ports::leader_inbox::enqueue(
                            store,
                            project,
                            wefton_state_ports::leader_inbox::Notice {
                                id: format!("review-parts-recovery-stopped:{}:{rev}", row.id),
                                kind: "review_parts_recovery_stopped".to_string(),
                                agent: String::new(),
                                text: text.clone(),
                                at_ms: 0,
                            },
                        )?;
                        store.commit_batch(&[
                            wefton_state_ports::store::AuditedChange::Delete {
                                collection: PENDING.into(),
                                id: live.id,
                                version: live.version,
                            },
                            notice,
                        ])?;
                        Ok(true)
                    },
                );
                if matches!(stopped_now, Ok(true)) {
                    wefton_foundation::eprintln_clean!("{text}");
                }
            } else {
                wefton_foundation::eprintln_clean!(
                    "review part dispatch recovery failed for {}: {:?}",
                    row.id,
                    error.code
                );
            }
        }
    }
    Ok(())
}

fn automatic_parts(fields: &BTreeMap<String, JsonValue>) -> Option<&BTreeMap<String, JsonValue>> {
    if fields.contains_key("reviewPartsFiles")
        && fields.get("reviewPartsRevision") == fields.get("reportRevision")
        && let Some(JsonValue::Object(parts)) = fields.get("reviewParts")
        && (2..=wefton_review::review::parts::MAX_PARTS).contains(&parts.len())
    {
        return Some(parts);
    }
    None
}

fn part_decided(fields: &BTreeMap<String, JsonValue>, part: &str) -> bool {
    matches!(fields.get("reviewPartVerdicts"), Some(JsonValue::Object(done)) if done.contains_key(part))
}

fn part_dispatch_needed(
    store: &dyn wefton_state_ports::store::StorePort,
    fields: &BTreeMap<String, JsonValue>,
    parts: &BTreeMap<String, JsonValue>,
) -> Result<bool, WeftonError> {
    for (name, entry) in parts {
        if part_decided(fields, name) {
            continue;
        }
        let JsonValue::Object(entry) = entry else {
            return Ok(true);
        };
        let Some(JsonValue::String(id)) = entry.get("reviewer") else {
            return Ok(true);
        };
        if id.is_empty()
            || store.get("agents", id)?.is_none_or(|agent| {
                agent.fields.get("projectId") != fields.get("projectId")
                    || agent.fields.get("role") != Some(&JsonValue::String("reviewer".into()))
                    || agent.fields.get("status") == Some(&JsonValue::String("RETIRED".into()))
                    || fields.get("assignee") == Some(&JsonValue::String(id.clone()))
            })
        {
            return Ok(true);
        }
        let Some(JsonValue::String(run)) = entry.get("runId") else {
            return Ok(true);
        };
        if store.get("runs", run)?.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Run the required checks a reviewer's repair commit owes, and deliver the
/// PASS that waited for them. One task that fails does not stop the others.
#[cfg(target_os = "linux")]
fn recheck_repairs(
    (data_dir, state, _): &(
        std::path::PathBuf,
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<wefton_review::review_assign::ReviewCoordinator>,
    ),
    handles: &wefton_feature_ports::compose::ServiceHandles,
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
) -> Result<(), WeftonError> {
    let owed = store.list("tasks", &|row| {
        row.fields
            .contains_key(wefton_review::review_assign::REPAIR_RECHECK)
    })?;
    for task in owed {
        let done = crate::app_entry::n01_check_return::recheck_repair(
            data_dir,
            state.clone(),
            project,
            &task.id,
        )
        .and_then(|_| {
            let reviewer = match task.fields.get("reviewerAgentId") {
                Some(JsonValue::String(reviewer)) => reviewer.clone(),
                _ => return Ok(()),
            };
            wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_verdict(
                handles,
                &task.id,
                &format!("agent:{reviewer}"),
                &reviewer,
            )
            .map(|_| ())
        });
        if let Err(error) = done {
            wefton_foundation::eprintln_clean!(
                "checks after the reviewer's repair of {} failed: {}",
                task.id,
                error.message
            );
        }
    }
    Ok(())
}

/// Start every review that waits for a seat as soon as one can take it, the
/// way the command does. One task that cannot be assigned does not stop the
/// others.
fn retry_seat_waits(
    (data_dir, state, owner): &(
        std::path::PathBuf,
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<wefton_review::review_assign::ReviewCoordinator>,
    ),
    handles: &wefton_feature_ports::compose::ServiceHandles,
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
) -> Result<(), WeftonError> {
    let waiting = store.list("tasks", &|row| {
        row.fields.contains_key("reviewSeatWait")
            && row.fields.get("state") == Some(&JsonValue::String("REPORTED".into()))
    })?;
    for task in waiting {
        let text = |key| match task.fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        let Some(assignee) = text("assignee") else {
            continue;
        };
        let Some(JsonValue::Object(wish)) = task.fields.get("reviewSeatWait") else {
            continue;
        };
        // A wish of an earlier report asks for nothing.
        if wish.get("revision") != task.fields.get("reportRevision") {
            continue;
        }
        if wefton_review::review_assign::assign_refused_for_current_state(store, project, &task) {
            continue;
        }
        match wefton_feature_ports::compose::compose_dispatch::compose_auto_review::release_waiting_report(
            handles, project, &task.id,
        ) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => {
                wefton_foundation::eprintln_clean!(
                    "waiting review of {}: {}",
                    task.id,
                    error.message
                );
                continue;
            }
        }
        let failed = wefton_contracts::review_wait::start_failure(&task.fields);
        #[cfg(target_os = "linux")]
        let dispatch_wait = wefton_contracts::review_wait::dispatch_wait(&task.fields).is_some();
        #[cfg(not(target_os = "linux"))]
        let dispatch_wait = false;
        // The runner looked at this wish this round: count the look, so
        // waits observe looking (not the clock) before they conclude
        // anything. The dispatch failure notice counts actual failures
        // itself, so rounds during a retry pause do not raise its backoff.
        if !dispatch_wait || failed.is_none() {
            let _ = store.update("tasks", &task.id, None, &mut |record| {
                if record.fields.get("reportRevision") == task.fields.get("reportRevision")
                    && let Some(JsonValue::Object(wish)) = record.fields.get_mut("reviewSeatWait")
                {
                    let tries = match wish.get("tries") {
                        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
                        _ => 0,
                    }
                    .saturating_add(1);
                    wish.insert(
                        "tries".into(),
                        JsonValue::Number(JsonNumber::Unsigned(tries)),
                    );
                }
                Ok(Some(record.clone()))
            });
        }
        // A review that could not start waits out its pause.
        if !dispatch_wait && failed.is_some_and(|(_, next)| {
            next > wefton_state_ports::stall_zero_results::epoch_ms(std::time::SystemTime::now())
        }) {
            continue;
        }
        let word = |key| match wish.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        let part = word("part").zip(word("area"));
        #[cfg(target_os = "linux")]
        if dispatch_wait {
            if let Err(error) = crate::commands::dispatch::dispatch_command::retry_dispatch_review(
                data_dir,
                owner,
                state.as_ref(),
                handles,
                store,
                project,
                &task,
            ) {
                wefton_foundation::eprintln_clean!(
                    "waiting review of {} not started: {}",
                    task.id,
                    error.message
                );
            }
            continue;
        }
        // A hand assignment that failed is tried the same way again; only a
        // dispatched task has an automatic review to repeat.
        let automatic = wefton_contracts::review_wait::start_failure(&task.fields).is_none()
            || text("dispatchedBy").is_some();
        if part.is_none()
            && automatic
            && matches!(task.fields.get("reviewPlan"), Some(JsonValue::Object(_)))
        {
            if let Err(error) =
                wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_report(
                    handles,
                    project,
                    &task.id,
                    &format!("agent:{assignee}"),
                )
            {
                wefton_foundation::eprintln_clean!(
                    "waiting review of {} not started: {}",
                    task.id,
                    error.message
                );
            }
            continue;
        }
        let Some(actor) = word("actor") else {
            continue;
        };
        // Who reviews is the one review-vendor decision, asked fresh
        // every round: the choice names the seat to try. A tell instead
        // re-tells, so a new kind of notice (a seat to make, an answer
        // to give) reaches the leader while the runner looks again.
        let seat = match owner.choose_reviewer(&task.id) {
            Ok(decision) => match decision.choice {
                wefton_contracts::review_choice::ReviewChoice::Assign { seat, .. }
                | wefton_contracts::review_choice::ReviewChoice::Wait { seat } => Some(seat),
                wefton_contracts::review_choice::ReviewChoice::Tell { .. } => {
                    let _ = owner.retell_seat_wait(&task.id);
                    None
                }
            },
            Err(_) => None,
        };
        let Some(seat) = seat else {
            continue;
        };
        // A seat that cannot take it says why; the wish stays.
        if let Err(error) = crate::n01_commands::review_commands::assign_by_command(
            &crate::n01_commands::review_commands::ByCommand {
                data_dir,
                state: state.as_ref(),
                owner,
                sessions: handles,
                project,
                task: &task.id,
                actor,
                reviewer: &seat,
                focus: None,
                override_diversity: false,
                audit_of: None,
                part,
            },
        ) {
            wefton_foundation::eprintln_clean!(
                "waiting review of {} not started by {}: {}",
                task.id,
                seat,
                error.message
            );
        }
    }
    Ok(())
}

fn retry_waiting_reviews(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    use wefton_contracts::stall_zero::*;
    use wefton_state_ports::stall_zero::{CONSUMPTION, DispatchLedger, EVENTS, decode};
    let now = wefton_state_ports::stall_zero_results::epoch_ms(now);
    let clock = DispatchLedger::new(store, project);
    for row in wefton_messages::reader::rows(store, CONSUMPTION, &|_| true)? {
        let report: PendingConsumptionV1 = decode(&row)?;
        if report.kind != ResultKind::Report
            || report.project != project
            || matches!(
                report.disposition,
                Some(
                    ResultDisposition::Closed
                        | ResultDisposition::Reworked
                        | ResultDisposition::Superseded
                )
            )
        {
            continue;
        }
        let Some(task) = store.get("tasks", &report.task_id)? else {
            continue;
        };
        let text = |key| match task.fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        if text("state") != Some("REPORTED")
            || text("stallReportResult") != Some(&report.result_id)
            || text("reviewRequestMessageId").is_some()
            || !matches!(task.fields.get("reviewPlan"), Some(JsonValue::Object(plan))
                if plan.get("review") == Some(&JsonValue::String("full".into())))
            || wefton_review::review_assign::assign_refused_for_current_state(store, project, &task)
        {
            continue;
        }
        let Some(assignee) = text("assignee") else {
            continue;
        };
        let id = format!("review-capacity:{}", report.result_id);
        if store.get(EVENTS, &id)?.is_some() {
            continue;
        }
        if now.saturating_sub(report.recorded_at) < ADMISSION_MAX_MS {
            // Leave a refused report pending without holding up other tasks
            // or the review deadlines that follow this sweep.
            if let Err(error) =
                wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_report(
                    handles,
                    project,
                    &report.task_id,
                    &format!("agent:{assignee}"),
                )
            {
                wefton_foundation::eprintln_clean!(
                    "waiting review of {} not started: {}",
                    report.task_id,
                    error.message
                );
            }
        } else {
            clock.append_event(
                ProjectEventV1 {
                    event_id: id,
                    project_seq: 0,
                    schema_version: SCHEMA_VERSION,
                    project: project.into(),
                    observed_at: now,
                    kind: ProjectEventKind::OwnerEscalation,
                    audience: EventAudienceV1 {
                        principals: Vec::new(),
                        owner: true,
                    },
                    dispatch_id: None,
                    result_id: Some(report.result_id),
                    prompt_ref: Some(format!(
                        "Task {} needs an available cross-vendor reviewer",
                        report.task_id
                    )),
                },
                &[],
            )?;
        }
    }
    Ok(())
}

#[path = "runner_command/resident_maintenance.rs"]
mod resident_maintenance;
pub(crate) use resident_maintenance::scheduled_maintenance;
pub use resident_maintenance::scheduled_steps;

/// Stale session-probed lists (older than 24 h, or another binary)
/// are asked again right after the runner starts, in a background
/// thread: the start never waits for a 30 s probe. Only models sync
/// runs (young lists skip their probe inside sync); a failed look
/// keeps the old list with its age. The `run` one-shot does not
/// refresh: its process exits with the round.
#[cfg(target_os = "linux")]
fn refresh_reviewed_lists_in_background(context: &GlobalContext, project: &str, actor: &str) {
    // A setup opt-out of CLI updates covers background work too: with
    // updates off, no list is fetched behind the runner's back. An
    // absent setup record keeps the default (on); a damaged one fetches
    // nothing, the same rule the scheduled steps use.
    let updates_on = crate::web_fetch::open_state_ports(&context.data_dir).is_ok_and(|state| {
        crate::app_entry::list_look::setup_cli_updates_enabled(state.as_ref()) == Ok(true)
    });
    if !updates_on {
        return;
    }
    let context = context.clone();
    let project = project.to_owned();
    let actor = actor.to_owned();
    let _ = std::thread::Builder::new()
        .name("reviewed-list-refresh".into())
        .spawn(move || {
            let args = vec![
                "maintenance".to_owned(),
                "--project".to_owned(),
                project,
                "--actor".to_owned(),
                actor,
                "--only".to_owned(),
                "models".to_owned(),
            ];
            let _ = crate::maintenance_command::run_with_steps(
                &args,
                &context,
                wefton_maintenance::ops_maintenance_steps::default_steps(),
                &mut Vec::new(),
            );
        });
}

#[cfg(target_os = "linux")]
pub fn runner(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    run_with_clock(argv, context, out, None)
}

/// Run a command using a supplied clock for the runner service.
#[cfg(target_os = "linux")]
pub fn runner_with_clock(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> Result<ExitCode, WeftonError> {
    run_with_clock(argv, context, out, Some(clock))
}

#[cfg(target_os = "linux")]
fn run_with_clock(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    clock: Option<Arc<dyn wefton_execution_ports::clock::ClockPort>>,
) -> Result<ExitCode, WeftonError> {
    let result = run_inner(argv, context, out, clock);
    if let Err(error) = &result
        && argv.get(1).is_some_and(|arg| arg == "status")
        && (context.json_output || argv.iter().any(|arg| arg == "--json"))
    {
        let reason = match error.details.get("reason") {
            Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.as_str(),
            _ => "runner_status_failed",
        };
        let exit = if error.code == ErrorCode::InvalidInput && reason == "usage_error" {
            2
        } else {
            1
        };
        let mut message = error.message.replace(['\n', '\r'], " ");
        if !message.contains(" / ") {
            message.push_str(" / 執行 runner 失敗");
        }
        writeln!(
            out,
            "{}",
            crate::refusal_shape::refusal(
                exit,
                reason,
                &message,
                serde_json::json!({"error": "runner_status_failed"}),
            )
        )
        .map_err(io_failure)?;
    }
    result.map_err(|mut error| {
        error.message = error.message.replace(['\n', '\r'], " ");
        if !error.message.contains(" / ") {
            error.message = format!("{} / 執行 runner 失敗", error.message);
        }
        error
    })
}

#[cfg(target_os = "linux")]
const MAX_RESUME_PROJECTS: usize = 100;
#[cfg(target_os = "linux")]
const MAX_RESUME_DURATION: Duration = Duration::from_secs(60);

#[cfg(target_os = "linux")]
fn run_resume(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let actor = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .unwrap_or_else(|| RUNNER_ACTOR.into());
    let json = context.json_output || flags.has("json");
    with_services(context, None, |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let mut projects: Vec<String> = state
            .state
            .store()
            .list_page("projects", "", MAX_RESUME_PROJECTS + 1)?
            .into_iter()
            .map(|record| record.id)
            .collect();
        projects.sort();
        projects.dedup();
        let capped = projects.len() > MAX_RESUME_PROJECTS;
        if capped {
            projects.truncate(MAX_RESUME_PROJECTS);
        }
        let deadline = std::time::Instant::now() + MAX_RESUME_DURATION;
        let mut started = Vec::new();
        let mut already_running = Vec::new();
        let mut skipped_stopped = Vec::new();
        let mut failed = Vec::new();
        let mut timed_out = false;
        for project in projects {
            if std::time::Instant::now() >= deadline {
                timed_out = true;
                break;
            }
            match crate::runner_ensure::resume_project_runner(
                &state.state,
                &execution.backend,
                handles,
                &execution.clock,
                &execution.probe,
                &execution.process,
                &execution.child_environment,
                &context.data_dir,
                &project,
                &actor,
            ) {
                crate::runner_ensure::ResumeOutcome::Started => started.push(project),
                crate::runner_ensure::ResumeOutcome::AlreadyRunning => {
                    already_running.push(project)
                }
                crate::runner_ensure::ResumeOutcome::SkippedStopped => {
                    skipped_stopped.push(project)
                }
                crate::runner_ensure::ResumeOutcome::Failed => failed.push(project),
            }
        }
        // Clear any queued notes produced by this command itself.
        wefton_feature_ports::compose::take_queued_projects(handles.as_ref());
        let ok = failed.is_empty() && !capped && !timed_out;
        if json {
            let value = serde_json::json!({
                "ok": ok,
                "started": started,
                "alreadyRunning": already_running,
                "skippedStopped": skipped_stopped,
                "failed": failed,
                "capped": capped,
                "timedOut": timed_out,
            });
            writeln!(out, "{value}").map_err(io_failure)?;
        } else {
            writeln!(
                out,
                "Resumed runners / 已恢復執行器: started={}, already_running={}, skipped_stopped={}, failed={}{}{}",
                started.len(),
                already_running.len(),
                skipped_stopped.len(),
                failed.len(),
                if capped { " (capped)" } else { "" },
                if timed_out { " (timed_out)" } else { "" },
            )
            .map_err(io_failure)?;
            if !ok {
                writeln!(out, "Check wefton runner status --project <id> and use wefton runner start --project <id> for missing runners. / 請檢查各專案的執行器狀態並啟動缺少的執行器。").map_err(io_failure)?;
            }
        }
        Ok(if ok {
            ExitCode::Success
        } else {
            ExitCode::RuntimeFailure
        })
    })
}

#[cfg(target_os = "linux")]
fn run_unit_stopped(flags: &Flags, context: &GlobalContext) -> Result<ExitCode, WeftonError> {
    let project = match flags.project(context) {
        Some(project) => project,
        None => return Ok(ExitCode::Success),
    };
    let actor = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .unwrap_or_else(|| RUNNER_ACTOR.into());
    let service_result = std::env::var("SERVICE_RESULT").unwrap_or_default();
    let exit_status = std::env::var("EXIT_STATUS").unwrap_or_default();
    if service_result == "success" || !context.data_dir.is_dir() {
        return Ok(ExitCode::Success);
    }
    let _ = with_services(context, Some(&project), |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let snapshot = wefton_execution_ports::runner_host::RunnerLaunchSnapshot {
            executable: std::env::current_exe().map_err(io_failure)?,
            cwd: std::fs::canonicalize(&context.data_dir).map_err(io_failure)?,
            environment: execution.child_environment.clone(),
            data_root: std::fs::canonicalize(&context.data_dir).map_err(io_failure)?,
            project_id: project.clone(),
            actor: RUNNER_ACTOR.to_owned(),
            interval: Duration::from_secs(10),
            paused: false,
        };
        let inputs = RunnerInputs {
            handles,
            state: &state.state,
            execution,
            data_dir: &context.data_dir,
            project: &project,
            snapshot: &snapshot,
            read_only_status: false,
            max_concurrent: None,
        };
        let service = compose_runner(&inputs)?;
        let _ = runner_svc::record_unit_stopped(
            &service,
            &project,
            &actor,
            &service_result,
            &exit_status,
            wefton_process::runner_unit::RUNNER_START_LIMIT_BURST,
            wefton_process::runner_unit::RUNNER_START_LIMIT_INTERVAL_SECS,
        );
        wefton_feature_ports::compose::take_queued_projects(handles.as_ref());
        Ok(ExitCode::Success)
    });
    Ok(ExitCode::Success)
}

#[cfg(target_os = "linux")]
fn run_inner(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    clock: Option<Arc<dyn wefton_execution_ports::clock::ClockPort>>,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::RUNNER,
    )?;
    let operation = flags.words.first().map(String::as_str).unwrap_or("");
    if operation == "resume" {
        flags.refuse_unlisted(wefton_feature_ports::commands::flags::RUNNER_RESUME).map_err(|mut error| {
            error.message.push_str(". Resume checks all projects. For one project use wefton runner start --project <id> / 若只要啟動單一專案，請用 wefton runner start --project <id>。");
            error
        })?;
        if flags.words.len() != 1 {
            return Err(usage(
                "runner resume takes no project. Use wefton runner start --project <id> / 請用 wefton runner start --project <id> 啟動單一專案",
            ));
        }
        return run_resume(&flags, context, out);
    }
    if flags.words.len() > 1 {
        return Err(usage(
            "runner takes one subcommand. Select a project with --project <id> / runner 只接受一個子命令，請用 --project <id> 選擇專案",
        ));
    }
    if operation == "unit-stopped" {
        return run_unit_stopped(&flags, context);
    }
    // Each verb takes only the flags it obeys; the catalog shows the same
    // lists. The watchdog re-parses with its own list downstream.
    match operation {
        "start" => flags.refuse_unlisted(wefton_feature_ports::commands::flags::RUNNER_START)?,
        "run" => flags.refuse_unlisted(wefton_feature_ports::commands::flags::RUNNER_RUN)?,
        "status" => {
            flags.refuse_unlisted(wefton_feature_ports::commands::flags::RUNNER_STATUS)?;
        }
        "stop" => flags.refuse_unlisted(wefton_feature_ports::commands::flags::RUNNER_STOP)?,
        _ => {}
    }
    let project = flags.project_required(context)?;
    let actor = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .unwrap_or_else(|| "human:runner".into());
    let seconds = flags
        .value("interval")
        .unwrap_or("10")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0 && *v < 86400.0)
        .ok_or_else(|| {
            failure(
                ErrorCode::InvalidInput,
                "invalid interval / 間隔無效",
                "invalid_interval",
            )
        })?;
    let since = match flags.value("since") {
        None => None,
        Some(raw) => Some(raw.parse::<u64>().map_err(|_| {
            failure(
                ErrorCode::InvalidInput,
                "invalid since / since 無效",
                "invalid_since",
            )
        })?),
    };
    let request = RunnerRequest {
        project_id: project.clone(),
        actor: actor.clone(),
        once: flags.has("once"),
        interval: Some(Duration::from_secs_f64(seconds)),
        grace: None,
        paused: flags.has("paused"),
        restart: if flags.has("no-restart") {
            Some(false)
        } else {
            None
        },
    };
    if operation == "watchdog" {
        #[cfg(feature = "stall-zero-b")]
        if let Some(watchdog) = crate::runner_watchdog::HANDLER {
            return watchdog(argv, context, out);
        }
        let mut error = wefton_feature_ports::stall_zero::unavailable();
        error.message.push_str(
            ". Use wefton runner status --project <id> / 請用 wefton runner status --project <id>",
        );
        return Err(error);
    }
    #[cfg(all(feature = "test-runtime", target_os = "linux"))]
    if operation == "start" && flags.has("daemon") && flags.has("no-restart") {
        wefton_process::tree_supervision::test_owner::follow();
    }
    with_services(context, Some(&project), |set, handles| {
        let (state, execution) = inputs_of(set)?;
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        let mut request = request.clone();
        request.actor = actor.clone();
        let snapshot = wefton_execution_ports::runner_host::RunnerLaunchSnapshot {
            executable: std::env::current_exe().map_err(io_failure)?,
            cwd: std::fs::canonicalize(&context.data_dir).map_err(io_failure)?,
            environment: crate::app_entry::runtime_fetch::runner_list_environment(
                execution.child_environment.clone(),
            ),
            data_root: std::fs::canonicalize(&context.data_dir).map_err(io_failure)?,
            project_id: project.clone(),
            actor: RUNNER_ACTOR.to_owned(),
            interval: request.interval.unwrap(),
            paused: request.paused,
        };
        let store = state.state.project_store(&project)?;
        if matches!(operation, "run" | "start") {
            recover_reviews(handles.as_ref(), store, &project)?;
        }
        let read_only_status = cfg!(feature = "stall-zero-c") && operation == "status";
        let inputs = RunnerInputs {
            handles,
            state: &state.state,
            execution,
            data_dir: &context.data_dir,
            project: &project,
            snapshot: &snapshot,
            read_only_status,
            max_concurrent: None,
        };
        let service = match clock.clone() {
            Some(clock) => compose_runner_with_clock(&inputs, Some(clock))?,
            None => compose_runner(&inputs)?,
        }
        .with_scheduled_maintenance(scheduled_maintenance(
            context,
            state,
            execution,
            handles,
            operation == "start",
            clock,
        ))
        .with_idle_exit(runner_svc::idle_exit::resolve_idle_exit_config(
            &handles.effective_project_limits(&project)?,
        ));
        #[cfg(feature = "stall-zero-b")]
        let service = service.with_replay_git(execution.git_run.clone());
        match operation {
            // Only the process the host itself starts as the daemon runs here
            // until it is stopped; a person's `--daemon` starts it detached and
            // returns, like a plain start.
            "start" if flags.has("daemon") && flags.has("no-restart") => {
                // A spawned child never writes the wish: it becomes
                // holder only for the epoch it was handed, and ends
                // quietly when that race is lost. A direct start with
                // no handed epoch is a person's start this way: it ends
                // the stop under any actor (see claim_daemon).
                let epoch =
                    std::env::var(wefton_agents::runner_svc::control_record::CONTROL_EPOCH_ENV)
                        .ok()
                        .and_then(|value| value.parse::<u64>().ok());
                let service = service.with_control_epoch(epoch);
                #[cfg(all(target_os = "linux", feature = "test-runtime"))]
                let (service, _soak_guard) = soak_leak::arm(service, &snapshot.data_root);
                // The persistent daemon child re-enters here: refresh
                // behind it, then loop forever. (A plain `start`
                // spawns this child, so it is covered too.)
                refresh_reviewed_lists_in_background(context, &project, &actor);
                let result = runner_svc::run_daemon(&service, &request);
                // This process IS the runner: its rounds' notes die with it
                // instead of starting a second runner at the composition
                // exit. Queued work left behind is noted fresh by the next
                // command that commits it.
                wefton_feature_ports::compose::take_queued_projects(handles.as_ref());
                result?;
            }
            "start" => {
                // A person's start: what a crash left (empty slices
                // whose data folder is gone) goes now, silently, before
                // the new runner makes its own slice again. This
                // installation's own slice stays: while its data folder
                // exists it is never taken away.
                wefton_isolation_backends::bwrap_launch::sweep_orphaned_pool_slices();
                // A person's start: authorize and validate inside the
                // start, which then sets the wish to run in one
                // transaction and spawns the child for the new epoch.
                let result = runner_svc::start_runner_by_person(&service, &request);
                // A runner command never ensures after itself; the parent
                // notes nothing, but drop defensively so a future send in
                // this path cannot resurrect a second runner.
                wefton_feature_ports::compose::take_queued_projects(handles.as_ref());
                let record = result?;
                // Without a systemd user manager the child above is
                // detached: say so, and what that costs. Stderr in
                // both modes, so machine output on stdout stays parseable.
                if let Some(missing) = wefton_process::runner_unit::missing_user_manager() {
                    wefton_foundation::eprintln_clean!(
                        "{}",
                        wefton_process::runner_unit::detached_without_manager_line(&missing)
                    );
                }
                let _ = runner_svc::record_start_cause(&service, &project, &actor);
                // One line: it runs, how long it stays, and how to see it.
                let see =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
                        .flag("project", &project)
                        .flag("actor", &actor);
                let see = wefton_foundation::next_command::data_dir_args(
                    &context.data_dir,
                    &context.data_source,
                )
                .iter()
                .fold(see, |command, arg| command.arg(arg))
                .to_string();
                let stay = runner_svc::idle_exit::resolve_idle_exit_config(
                    &handles.effective_project_limits(&project)?,
                );
                let (stay_en, stay_zh) = if stay.stay_resident {
                    ("stays resident".to_string(), "長駐不結束".to_string())
                } else {
                    let minutes = stay.window_ms.div_ceil(60_000);
                    (
                        format!("exits after {minutes} minutes without work"),
                        format!("閒置 {minutes} 分鐘後結束"),
                    )
                };
                if context.json_output || flags.has("json") {
                    writeln!(
                        out,
                        "{{\"started\":true,\"pid\":{},\"see\":{see:?}}}",
                        record.pid
                    )
                    .map_err(io_failure)?;
                } else {
                    writeln!(
                        out,
                        "Runner started (process {}); {stay_en}; see it with `{see}` / 執行器已啟動（程序 {}）；{stay_zh}；請用 `{see}` 查看",
                        record.pid, record.pid
                    )
                    .map_err(io_failure)?;
                }
            }
            "stop" => {
                // A person's stop sets the wish to stopped in one
                // transaction, then ends the holder it read there. This
                // runs even when no runner is alive, so a later queue
                // starts nothing.
                let result = runner_svc::stop_runner_intent(
                    &service,
                    &project,
                    &actor,
                    Duration::from_secs(10),
                    wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed,
                    flags.has("keep-auto-start"),
                );
                wefton_feature_ports::compose::take_queued_projects(handles.as_ref());
                // The end of `runner stop`: the run slice stays. While
                // its data folder exists it is never taken away; only
                // uninstall (after the folder is gone) and the sweep of
                // crash leftovers take slices.
                return crate::runner_board::write_stop(
                    &result?,
                    &project,
                    context.json_output || flags.has("json"),
                    out,
                );
            }
            "run" => {
                let result = runner_svc::run_runner_once(&service, &request);
                // This process ran the round itself: its notes die with it
                // instead of starting a second runner at the composition
                // exit. Turns the round started already saw this process
                // registered as the live runner.
                wefton_feature_ports::compose::take_queued_projects(handles.as_ref());
                result?;
                // No release here: this process exits next, and the exit
                // guard takes the run slice when it is empty. A runner
                // that runs keeps its slice until `runner stop`.
            }
            "status" => {
                let status = status_snapshot(service, handles, &project, &actor)?;
                let host_last_failure = wefton_maintenance::ops_schedule::host_failure_status(
                    state.state.as_ref(),
                    &context.data_dir,
                    &mut |_| {},
                );
                crate::runner_board::write_status(
                    status,
                    &state.state,
                    &project,
                    since,
                    context.json_output || flags.has("json"),
                    host_last_failure,
                    &actor,
                    &context.data_dir,
                    &context.data_source,
                    out,
                )?;
            }
            _ => {
                return Err(failure(
                    ErrorCode::InvalidInput,
                    "unknown runner command / 未知的 runner 命令",
                    "usage_error",
                ));
            }
        }
        Ok(ExitCode::Success)
    })
}

/// What one project's runner is composed from on any host.
pub(crate) struct RunnerInputs<'a> {
    pub(crate) handles: &'a Arc<wefton_feature_ports::compose::ServiceHandles>,
    pub(crate) state: &'a Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) execution: &'a wefton_execution_ports::compose::ExecutionInputs,
    pub(crate) data_dir: &'a std::path::Path,
    pub(crate) project: &'a str,
    pub(crate) snapshot: &'a wefton_execution_ports::runner_host::RunnerLaunchSnapshot,
    /// `runner status` reads holds without relaying audit obligations.
    pub(crate) read_only_status: bool,
    /// A host cap on turns started at once (below the project limit).
    pub(crate) max_concurrent: Option<u64>,
}

/// The runner service for one project: holds, wake, timers and stall wiring.
/// The caller adds its maintenance choice (`with_maintenance` or
/// `without_maintenance`) before a round runs.
pub(crate) fn compose_runner(
    inputs: &RunnerInputs<'_>,
) -> Result<runner_svc::RunnerService, WeftonError> {
    compose_runner_with_clock(inputs, None)
}

fn compose_runner_with_clock(
    inputs: &RunnerInputs<'_>,
    clock: Option<Arc<dyn wefton_execution_ports::clock::ClockPort>>,
) -> Result<runner_svc::RunnerService, WeftonError> {
    let RunnerInputs {
        handles,
        state,
        execution,
        data_dir,
        project,
        snapshot,
        read_only_status,
        max_concurrent,
    } = inputs;
    let host = Arc::new(wefton_process::native_runner_host(Some(snapshot))?);
    state.project_store(project)?;
    let scoped = Arc::new(RunnerState {
        base: (*state).clone(),
        project: (*project).to_owned(),
    });
    let hold_state = (*state).clone();
    let hold_handles = (*handles).clone();
    let hold_barrier = data_dir.join("locks/audit-obligations.lock");
    let hold_clock = execution.clock.clone();
    let login_health = crate::app_entry::n01_login::RuntimeLoginHealth::new(
        (*state).clone(),
        execution.process.clone(),
        execution.clock.clone(),
        data_dir.to_path_buf(),
    );
    let login_project = (*project).to_owned();
    let read_only_status = *read_only_status;
    let holds = Arc::new(move |now: std::time::SystemTime| {
        let now_ms = u64::try_from(
            now.duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| {
                    failure(
                        ErrorCode::IntegrityFailure,
                        "invalid clock / 時鐘無效",
                        "runtime_hold_clock_invalid",
                    )
                })?
                .as_millis(),
        )
        .unwrap_or(u64::MAX);
        let elapsed = hold_clock.elapsed_origin();
        let mut budget = wefton_state_ports::audit::AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 64,
            max_steps: 512,
            max_elapsed: Duration::from_secs(10),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let mut relay = || {
            wefton_state_ports::audit::relay_audit_obligations(
                hold_state.as_ref(),
                &hold_barrier,
                None,
                &wefton_foundation::redact::held_value_registry(),
                &mut budget,
                elapsed.as_ref(),
            )
        };
        if !read_only_status {
            crate::app_entry::n01_status::settle_dead_attempts(hold_state.store())?;
            // A message that cannot go out now is due again next round.
            let now = now_ms / 1_000;
            let ports = hold_state.as_ref();
            for sent in [
                wefton_sessions::route_notices::send_untold(ports, &hold_handles, now),
                wefton_sessions::route_notices::tell_of_waits(
                    ports,
                    &hold_handles,
                    &login_project,
                    now,
                ),
            ] {
                if let Err(error) = sent {
                    wefton_foundation::eprintln_clean!(
                        "api_route_notice_not_sent: {}",
                        error.message
                    );
                }
            }
            wefton_usage::api_route::refresh_all(hold_state.store(), now_ms, &mut relay)?;
        }
        let current = if read_only_status {
            wefton_usage::runtime_holds::peek_all(hold_state.store(), now_ms)?
        } else {
            let status = wefton_sessions::runtime_pool_holds::status(
                hold_state.store(),
                now_ms,
                &mut relay,
            )?;
            status.quota.into_iter().chain(status.rate).collect()
        };
        let mut result: Vec<_> = current
            .into_iter()
            .map(|hold| {
                let note = wefton_usage::quota_note::for_hold(
                    hold_state.as_ref(),
                    &login_project,
                    &hold,
                    now,
                );
                let (class, next) = match hold.kind {
                    wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
                        ("quota", reset_at)
                    }
                    wefton_usage::runtime_holds::HoldKind::Rate {
                        next_eligible,
                        retry_after,
                        ..
                    } => ("rate", Some(next_eligible.max(retry_after.unwrap_or(0)))),
                };
                runner_svc::RunnerHold {
                    pool: hold.key.pool().to_owned(),
                    quota_group: hold.key.quota_group().to_owned(),
                    class: class.into(),
                    next_eligible: next.and_then(|ms| {
                        std::time::UNIX_EPOCH.checked_add(Duration::from_millis(ms))
                    }),
                    agent: None,
                    note,
                }
            })
            .collect();
        result.extend(login_health.queued_holds(&login_project));
        // An agent whose turn ended at the turn limit waits for a raise.
        result.extend(
            wefton_usage::api_route::turn_stops(hold_state.store())?
                .into_iter()
                .filter(|stop| stop.project == login_project)
                .map(|stop| runner_svc::RunnerHold {
                    pool: wefton_usage::api_route::RUNTIME.to_owned(),
                    quota_group: stop.route,
                    class: "quota".into(),
                    next_eligible: None,
                    agent: Some(stop.agent),
                    note: None,
                }),
        );
        Ok(result)
    });
    let mut wake = wake_config(
        handles.as_ref(),
        project,
        snapshot,
        &execution.child_environment,
    )?;
    // The debug runner re-enters this executable for session run. Carry only
    // the same data root's explicitly selected fixture trust to that host.
    #[cfg(all(windows, debug_assertions))]
    {
        const FIXTURE: &str = "WEFTON_TEST_NPM_FIXTURE";
        if let Some(selected) = std::env::var_os(FIXTURE)
            && let Ok(root) = wake.data_dir.canonicalize()
            && selected == root.join("npm-fixture").as_os_str()
            && let Ok(path) = selected.into_string()
        {
            wake.environment.insert(FIXTURE.into(), path);
        }
    }
    let wake_handles = (*handles).clone();
    let wake_project = (*project).to_owned();
    let wake_cap = *max_concurrent;
    let wake_limits: std::sync::Arc<runner_svc::wake::WakeLimits> =
        std::sync::Arc::new(move |wake| {
            let limits = wake_handles.effective_project_limits(&wake_project)?;
            apply_wake_limits(wake, &limits, wake_cap);
            Ok(())
        });
    wake_limits(&mut wake)?;
    let (timers, reviews) = timers_config(
        handles,
        state,
        project,
        &execution.clock,
        &execution.git_run,
        data_dir,
    )?;
    let limits = handles.effective_project_limits(project)?;
    let policy = wefton_policy_rules::policy_limits::stall_zero_policy(&limits);
    // The folder this runner serves, pinned at its start: every round
    // re-checks that the same folder is still there.
    let data_dir_pin = wefton_storage::st_must_exist::pin_data_dir(&snapshot.data_root)?;
    let data_dir_check: std::sync::Arc<runner_svc::RunnerDataDirCheck> =
        std::sync::Arc::new(move || data_dir_pin.check());
    let wake_on_child = clock.is_none();
    let service = runner_svc::runner_service(
        scoped,
        execution.backend.clone(),
        (*handles).clone(),
        clock.unwrap_or_else(|| execution.clock.clone()),
        execution.probe.clone(),
        host,
        execution.process.clone(),
    )
    .with_data_dir_check(data_dir_check)
    .with_lease_tidy(crate::app_entry::install_exclusion::lease_tidy_hook(
        data_dir.to_path_buf(),
    ))
    .with_holds(holds)
    .with_wake(wake)
    .with_max_message_failures(message_failure_limit(&limits))
    .with_wake_on_child(wake_on_child)
    .with_wake_limits(Arc::new({
        let project = (*project).to_owned();
        move |wake| {
            wake_limits(wake)?;
            // Runs before the wake scan, including the first round after a restart.
            reviews.expire_second_looks(&project)
        }
    }))
    .with_dispatch_liveness()
    .with_timers(timers)
    .with_consumption_minutes(policy.consumption_reminder_minutes)
    .with_stall(stall_config(handles.as_ref(), project)?);
    #[cfg(target_os = "linux")]
    let service = {
        let data_dir = data_dir.to_path_buf();
        runner_svc::with_sign_in_fingerprint(
            service,
            std::sync::Arc::new(move |runtime| {
                wefton_isolation_backends::login_holder::fingerprint_for(&data_dir, runtime)
            }),
        )
    };
    #[cfg(all(target_os = "linux", feature = "test-runtime"))]
    let service = {
        let data_dir = data_dir.to_path_buf();
        service.with_test_control_checkpoint(move |point| test_control_checkpoint(&data_dir, point))
    };
    Ok(service)
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub(crate) fn test_control_checkpoint(data_dir: &std::path::Path, point: &str) {
    let folder = data_dir.join("locks/testclock-retirement");
    let Ok(file) = std::fs::File::open(folder.join(point)) else {
        return;
    };
    if std::fs::write(folder.join(format!("{point}.ready")), b"ready").is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    while file.try_lock().is_err() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn status_snapshot(
    service: runner_svc::RunnerService,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project: &str,
    actor: &str,
) -> Result<crate::runner_board::RunnerSnapshot, WeftonError> {
    #[cfg(feature = "stall-zero-c")]
    {
        let owner = handles.project_owner(project)?;
        let live_leader = match actor.strip_prefix("agent:") {
            Some(agent) => agents_of(handles)?.current_leader(project)?.as_deref() == Some(agent),
            None => false,
        };
        if owner.as_deref() == Some(actor) || live_leader {
            return runner_svc::runner_board(
                &service.with_project_owner(project, owner),
                project,
                actor,
            );
        }
    }
    #[cfg(not(feature = "stall-zero-c"))]
    let _ = handles;
    Ok((runner_svc::runner_status(&service, project, actor)?, None))
}

pub(crate) struct RunnerState {
    pub(crate) base: Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) project: String,
}

impl wefton_state_ports::store::StatePorts for RunnerState {
    fn set_wake_note(&self, note: Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>) {
        self.base.set_wake_note(note);
    }
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        // Validated when the runner was composed; the cached node is used
        // without revalidating, so a folder that vanished or cannot be
        // reached fails in the operations themselves instead of panicking
        // here, and the data-dir check ends the runner cleanly.
        self.base
            .project_store_cached(&self.project)
            .expect("project store validated")
    }
    fn root_store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.base.root_store()
    }
    fn machine_store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.base.machine_store()
    }

    fn verify_write_format(&self) -> Result<(), WeftonError> {
        self.base.verify_write_format()?;
        self.store().verify_write_format()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.base.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.base.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.base.credentials()
    }
    fn project_store(
        &self,
        id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.base.project_store(id)
    }
}

/// Test seam (test-runtime only): the review timer's verdict retry, so
/// integration tests can drive the real retry without a whole runner.
#[cfg(feature = "test-runtime")]
pub fn timer_verdict_retry_for_test(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    review: &dyn wefton_feature_ports::review::ReviewService,
    project: &str,
    task: &str,
    request: &str,
) -> runner_svc::timers::VerdictRetry {
    timer_verdict_retry(state, review, project, task, request)
}

#[cfg(all(test, target_os = "linux"))]
mod refusal_regression_tests {
    #[test]
    fn runner_status_usage_error_reports_actual_reason() {
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: std::path::PathBuf::new(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".into(),
        };
        let args = ["runner", "status", "--bogus", "--json"].map(str::to_owned);
        let mut output = Vec::new();
        let error = super::runner(&args, &context, &mut output).unwrap_err();
        let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(json["code"], "usage_error");
        assert_eq!(json["reason"], "usage_error");
        assert!(json["message"].as_str().unwrap().contains("bogus"));
        assert!(error.message.contains("bogus"));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod recovery_tests {
    use super::*;
    use serde_json::json;
    use wefton_state_ports::store::{InsertRecord, StorePort};

    const PROJECT: &str = "project_00000000000000000000000000000001";

    fn seed(store: &dyn StorePort, collection: &str, id: &str, value: serde_json::Value) {
        let JsonValue::Object(fields) =
            wefton_storage::st_state_files::parse_json_text(&value.to_string()).unwrap()
        else {
            panic!("expected an object");
        };
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }

    fn project(root: &std::path::Path) -> Arc<dyn wefton_state_ports::store::StatePorts> {
        let state = crate::web_fetch::open_state_ports(root).unwrap();
        seed(
            state.store(),
            "projects",
            PROJECT,
            json!({
                "name": "test", "openedBy": "human:test", "createdAt": "2026-01-01T00:00:00.000Z",
                "policy": {},
            }),
        );
        state
    }

    fn command(root: &std::path::Path, args: &[&str]) -> String {
        let context = GlobalContext {
            data_dir: root.into(),
            data_source: "flag".into(),
            actor: Some("human:test".into()),
            project: Some(PROJECT.into()),
            json_output: false,
            platform: "linux".into(),
        };
        let mut output = Vec::new();
        let argv = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        super::runner(&argv, &context, &mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[cfg(feature = "stall-zero-c")]
    #[test]
    fn runner_once_continues_after_review_start_error() {
        use wefton_contracts::stall_zero::{PendingConsumptionV1, ResultKind};
        use wefton_state_ports::stall_zero::{CONSUMPTION, EVENTS, encode};
        let root = tempfile::tempdir().unwrap();
        let state = project(root.path());
        let store = state.project_store(PROJECT).unwrap();
        let now = wefton_state_ports::stall_zero_results::epoch_ms(std::time::SystemTime::now());
        // The first report has an invalid revision, so after_report refuses it.
        for (id, recorded_at, revision) in [("a", now, 0), ("b", 1, 1)] {
            let task = format!("task_{id}");
            seed(
                store,
                "tasks",
                &task,
                json!({
                    "state": "REPORTED", "projectId": PROJECT, "assignee": "worker",
                    "reviewPlan": {"review": "full"}, "stallReportResult": id,
                    "reportRevision": revision,
                }),
            );
            let row = PendingConsumptionV1 {
                result_id: id.into(),
                project: PROJECT.into(),
                task_id: task,
                kind: ResultKind::Report,
                revision: 1,
                recorded_at,
                leader_role: "leader".into(),
                disposition: None,
                actor: None,
                decided_at: None,
                reason: None,
            };
            store
                .insert(CONSUMPTION, &encode(id, &row).unwrap())
                .unwrap();
        }
        command(root.path(), &["runner", "run", "--once"]);
        let event = store.get(EVENTS, "review-capacity:b").unwrap().unwrap();
        command(root.path(), &["runner", "run", "--once"]);
        assert_eq!(store.get(EVENTS, "review-capacity:b").unwrap(), Some(event));
        assert!(store.get(EVENTS, "review-capacity:a").unwrap().is_none());
    }

    #[test]
    fn runner_status_only_restarts_the_current_live_assignee() {
        let root = tempfile::tempdir().unwrap();
        let state = project(root.path());
        let store = state.project_store(PROJECT).unwrap();
        for (id, status) in [("former", "RETIRED"), ("current", "IDLE")] {
            seed(
                store,
                "agents",
                id,
                json!({"projectId": PROJECT, "status": status, "role": "worker"}),
            );
        }
        for (id, seat) in [
            ("unassigned", None),
            ("retired", Some("former")),
            ("missing", Some("absent")),
            ("live", Some("current")),
        ] {
            seed(
                store,
                "tasks",
                id,
                json!({
                    "projectId": PROJECT, "state": "ASSIGNED", "assignee": seat,
                    "blocked": id == "retired",
                    "lastBlocker": {"text": "BLOCKER: API error 429"},
                }),
            );
            seed(
                store,
                "host-run-records",
                id,
                json!({
                    "projectId": PROJECT, "kind": "native-rpc", "result": "failed",
                    "reason": "unknown", "taskId": id, "agentId": "former",
                    "at": "2026-01-02T00:00:00.000Z",
                }),
            );
        }
        let text = command(root.path(), &["runner", "status"]);
        let output = command(root.path(), &["runner", "status", "--json"]);
        let data: serde_json::Value = serde_json::from_str(&output).unwrap();
        let rows = data["unknownFailedTurns"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(text.matches("agent ask --agent").count(), 1, "{text}");
        assert!(text.contains("重新啟動前請先確認指派對象"), "{text}");
        for row in rows {
            let task = row["taskId"].as_str().unwrap();
            let next = row["restart"].as_str().unwrap();
            assert!(text.contains(next), "{text}");
            if task == "live" {
                assert_eq!(row["agent"], "current");
                assert!(next.contains("agent ask --agent current"), "{next}");
            } else {
                assert!(row["agent"].is_null());
                assert!(next.contains(&format!("task show {task}")), "{next}");
            }
        }
    }
}

#[cfg(test)]
mod twomuse_limits_tests {
    /// TWOMUSE: no vendor carries a default one-at-a-time limit any
    /// more (the false raise advice stays cured by absence); only the
    /// person's own perRuntime setting caps a runtime.
    #[test]
    fn twomuse_no_default_per_runtime_limit() {
        use std::collections::BTreeMap;
        use wefton_foundation::core_error::{JsonNumber, JsonValue};
        let defaults = super::runtime_limits(&JsonValue::Null);
        assert!(defaults.is_empty(), "no default limits: {defaults:?}");
        let own = JsonValue::Object(BTreeMap::from([(
            "runner".to_owned(),
            JsonValue::Object(BTreeMap::from([(
                "perRuntime".to_owned(),
                JsonValue::Object(BTreeMap::from([(
                    "xai.grok".to_owned(),
                    JsonValue::Number(JsonNumber::Unsigned(2)),
                )])),
            )])),
        )]));
        let capped = super::runtime_limits(&own);
        assert_eq!(capped.get("xai.grok").map(|r| r.turns), Some(2));
        assert_eq!(capped.len(), 1);
    }
}
