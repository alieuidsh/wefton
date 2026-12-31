use crate::app_entry::runtime_fetch::{
    HostFetch, LoadedList, RuntimeListInputs, maintenance_list_warning, update_snapshot,
};
use crate::app_entry::runtime_updates::{Upstream, refresh_updates, reports};

use crate::n01_commands::shared::{
    Flags, agents_of, failure, inputs_of, io_failure, models_of, usage, with_services,
};
use std::io::Write;
use std::sync::Arc;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_maintenance::ops_maintenance::{MaintenanceCoordinator, maintenance_coordinator};
use wefton_maintenance::ops_maintenance_steps::{
    MaintenanceRunRequest, MaintenanceRunResult, MaintenanceStep, run_maintenance,
};

pub const PASS_ALIAS_NOTICE: &str = "notice: `maintenance pass` is deprecated and will be removed; use: wefton maintenance / 注意：`maintenance pass` 已停用，之後會移除；請改用：wefton maintenance";
pub const NO_PROJECT_NOTICE: &str = "notice: no project given, project parts skipped (add --project) / 注意：未指定專案，已略過需要專案的部分（請加 --project）";
pub const DRY_RUN_NOTICE: &str = "notice: dry run, nothing was changed (the counts show what a real pass would change) / 注意：試運行，未變更任何內容（數字顯示正式執行時的預期變更）";
const NO_ARGUMENTS: &str = "maintenance takes no arguments / maintenance 不接受位置參數";
const IF_DUE_NEEDS_PROJECT: &str =
    "maintenance --if-due needs --project <id> / 維護 --if-due 需要 --project <id>";
const BOTH_APPLY_FLAGS: &str = "choose either --apply-models or --no-apply-models / 請只選 --apply-models 或 --no-apply-models 其中之一";
const BAD_KIND: &str = "kind must be state, volume, worktree or container / --kind 只能是 state、volume、worktree 或 container";

pub fn maintenance(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if argv
        .iter()
        .any(|arg| arg == "system:runner" || arg == "--actor=system:runner")
        || context.actor.as_deref() == Some("system:runner")
    {
        return Err(failure(
            ErrorCode::Forbidden,
            "scheduled actor is reserved / 排程身分僅供系統使用",
            "scheduled_actor_reserved",
        ));
    }
    if argv.iter().any(|arg| arg == "--if-due") {
        return run_if_due(argv, context, out);
    }
    run_with_steps(
        argv,
        context,
        crate::maintenance_storage_step::installed_steps(),
        out,
    )
}

/// Run one durable due-check through the installed maintenance service:
/// report the outcome, and run exactly one scheduled pass only when due.
/// The human actor check is the normal maintenance one; the scheduled pass
/// itself runs as `system:maintenance`. This path spawns no resident process:
/// a due pass runs synchronously inside this call.
fn run_if_due(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut args = argv.get(1..).unwrap_or_default();
    if args.first().map(String::as_str) == Some("pass") {
        args = &args[1..];
    }
    let flags = Flags::parse(args, &["actor", "project"], &["if-due", "json"])?;
    if !flags.words.is_empty() {
        return Err(usage(NO_ARGUMENTS));
    }
    let project = flags
        .project(context)
        .filter(|project| !project.is_empty())
        .ok_or_else(|| usage(IF_DUE_NEEDS_PROJECT))?;
    let actor = flags.actor(context)?;
    // A1: the human-only maintenance gate reads the same binding verdict as
    // the review/integrate resolver: an agent-bound process cannot present a
    // human (or foreign) actor, and a malformed binding is refused outright.
    // With no binding nothing changes.
    match crate::context_command::check_bound_actor(
        &actor,
        &crate::context_command::agent_binding(),
    ) {
        crate::context_command::BoundActor::Allowed => {}
        crate::context_command::BoundActor::Forbidden => {
            return Err(failure(
                ErrorCode::Forbidden,
                "maintenance actor is forbidden for this agent-bound caller / 此代理繫結呼叫者不得使用該維護操作者",
                "maintenance_actor_forbidden",
            ));
        }
        crate::context_command::BoundActor::InvalidBinding(detail) => {
            return Err(failure(
                ErrorCode::Conflict,
                &format!("maintenance agent binding is refused: {detail} / 維護代理繫結無效"),
                "maintenance_agent_binding_invalid",
            ));
        }
    }
    let json = flags.has("json");
    let (outcome, host, host_last_failure) =
        with_services(context, Some(&project), |set, handles| {
            let agents = agents_of(handles)?;
            let (state, _) = inputs_of(set)?;
            wefton_maintenance::ops_maintenance::authorize_maintenance_actor(
                state.state.as_ref(),
                agents.as_ref(),
                Some(&project),
                &actor,
                std::time::SystemTime::now(),
            )?;
            let scheduled = match bound_service(handles, ServiceSlot::Maintenance)? {
                BoundService::Maintenance(service) => service.schedule_maintenance(&project)?,
                _ => {
                    return Err(failure(
                        ErrorCode::IntegrityFailure,
                        "the maintenance slot holds another service",
                        "slot_mismatch",
                    ));
                }
            };
            let (state, execution) = inputs_of(set)?;
            let data_dir = state.data_dir.clone();
            let host = match handles.get_project(&project) {
                Ok(project_record) => {
                    let lease_pin = wefton_storage::st_must_exist::pin_data_dir(&data_dir)?;
                    let lease_service = crate::store_lease::open_store_lease_service(&data_dir)
                        .with_pin(&lease_pin);
                    let probe = crate::store_lease::native_owner_probe();
                    let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
                        data_dir: data_dir.clone(),
                        project: project_record,
                        host_root: data_dir.clone(),
                        engine: None,
                        now: execution.clock.now(),
                    };
                    Some(
                        wefton_maintenance::ops_schedule::start_host_retention_if_due(
                            state.state.as_ref(),
                            execution.process.as_ref(),
                            execution.backend.as_ref(),
                            agents.as_ref(),
                            &lease_service,
                            probe.as_ref(),
                            &request,
                            &mut |line| {
                                wefton_foundation::eprintln_clean!(
                                    "{}",
                                    wefton_cli::text_table::localize("", line)
                                )
                            },
                        ),
                    )
                }
                Err(_) => None,
            };
            // A failure recorded by an earlier host-retention check stays
            // visible in later status via the durable record,
            // the only source of status. The read is infallible: an
            // absent or unreadable record degrades to an explicitly
            // unknown history, never to a silent fine.
            let mut warn = |line: &str| wefton_foundation::eprintln_clean!("{line}");
            let host_last_failure = wefton_maintenance::ops_schedule::host_failure_status(
                state.state.as_ref(),
                &data_dir,
                &mut warn,
            );
            Ok((scheduled, host, host_last_failure))
        })?;
    write_if_due(&outcome, json, out)?;
    if let Some(host) = host {
        write_host_if_due(&host, &host_last_failure, json, out)?;
    }
    Ok(ExitCode::Success)
}

fn if_due_outcome_name(
    outcome: wefton_feature_ports::maintenance::ScheduleOutcome,
) -> &'static str {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    match outcome {
        ScheduleOutcome::NotDue => "not_due",
        ScheduleOutcome::Ran => "ran",
        ScheduleOutcome::AlreadyRunning => "already_running",
        ScheduleOutcome::HistoryIncomplete => "history_incomplete",
    }
}

fn if_due_epoch(time: Option<std::time::SystemTime>) -> JsonValue {
    match time.and_then(|time| {
        time.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()
            .map(|elapsed| elapsed.as_secs())
    }) {
        Some(secs) => JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(secs)),
        None => JsonValue::Null,
    }
}

fn write_if_due(
    outcome: &wefton_feature_ports::maintenance::ScheduledMaintenance,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    if json {
        let mut fields: std::collections::BTreeMap<String, JsonValue> = [
            (
                "outcome".into(),
                JsonValue::String(if_due_outcome_name(outcome.outcome).into()),
            ),
            (
                "reason".into(),
                JsonValue::String(outcome.outcome.reason().into()),
            ),
            (
                "message".into(),
                JsonValue::String(outcome.outcome.message_en().into()),
            ),
            (
                "message_zh_tw".into(),
                JsonValue::String(outcome.outcome.message_zh_tw().into()),
            ),
            ("lastPassAt".into(), if_due_epoch(outcome.last_pass_at)),
            ("nextDueAt".into(), if_due_epoch(outcome.next_due_at)),
        ]
        .into();
        if let Some(pass) = &outcome.pass {
            fields.insert(
                "durationMs".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    pass.duration_ms,
                )),
            );
            fields.insert("modelsSynced".into(), JsonValue::Bool(pass.models_synced));
            fields.insert(
                "warnings".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    pass.warnings,
                )),
            );
        }
        return write_object(out, fields);
    }
    let time = |time: Option<std::time::SystemTime>| match time.and_then(|time| {
        time.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()
            .map(|elapsed| elapsed.as_secs())
    }) {
        Some(secs) => secs.to_string(),
        None => "none".to_string(),
    };
    writeln!(
        out,
        "{} / {} (lastPassAt {} nextDueAt {})",
        outcome.outcome.message_en(),
        outcome.outcome.message_zh_tw(),
        time(outcome.last_pass_at),
        time(outcome.next_due_at),
    )
    .map_err(io_failure)
}

fn host_if_due_outcome_name(
    outcome: &wefton_maintenance::ops_schedule::RetentionStart,
) -> &'static str {
    match outcome {
        wefton_maintenance::ops_schedule::RetentionStart::Started => "started",
        wefton_maintenance::ops_schedule::RetentionStart::AlreadyRunning => "already_running",
        wefton_maintenance::ops_schedule::RetentionStart::Initialized => "initialized",
        wefton_maintenance::ops_schedule::RetentionStart::NotDue => "not_due",
        wefton_maintenance::ops_schedule::RetentionStart::Deferred { .. } => "deferred",
        wefton_maintenance::ops_schedule::RetentionStart::Skipped { .. } => "skipped",
        wefton_maintenance::ops_schedule::RetentionStart::StartupFailed { .. } => "startup_failed",
    }
}

fn host_retry_at_epoch(time: Option<std::time::SystemTime>) -> JsonValue {
    match time.and_then(|time| {
        time.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()
            .map(|elapsed| elapsed.as_secs())
    }) {
        Some(secs) => JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(secs)),
        None => JsonValue::Null,
    }
}

fn write_host_if_due(
    host: &Result<wefton_maintenance::ops_schedule::RetentionStart, WeftonError>,
    failure_status: &wefton_maintenance::ops_schedule::HostFailureStatus,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    use wefton_maintenance::ops_schedule::HostFailureStatus;
    // The recorded failure shows unless the current outcome already reports
    // a failure: a failed tick names its own failure, so no duplicate line.
    // An unknown history always shows its own marker, even then.
    let current_failed = matches!(
        host,
        Ok(wefton_maintenance::ops_schedule::RetentionStart::StartupFailed { .. }) | Err(_)
    );
    let show_recorded = match failure_status {
        HostFailureStatus::Failed(failure) if !current_failed => Some(failure),
        HostFailureStatus::Unknown {
            found: Some(failure),
        } if !current_failed => Some(failure),
        _ => None,
    };
    let show_unknown = matches!(failure_status, HostFailureStatus::Unknown { .. });
    let (outcome, reason, en, zh) = match host {
        Ok(started) => {
            let reason = started.reason().to_string();
            let (en, zh) = wefton_maintenance::ops_schedule::host_retention_human_text(started);
            (
                host_if_due_outcome_name(started).to_string(),
                reason,
                en.to_string(),
                zh.to_string(),
            )
        }
        Err(error) => {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(reason)) => reason.clone(),
                _ => "host_retention_worker_failed".to_string(),
            };
            let zh = match error.details.get("message_zh_tw") {
                Some(JsonValue::String(zh)) if !zh.is_empty() => zh.clone(),
                _ => wefton_maintenance::ops_schedule::host_retention_reason_text(&reason)
                    .map(|(_, zh)| zh.to_string())
                    .unwrap_or_else(|| "主機保留失敗".to_string()),
            };
            ("error".to_string(), reason, error.message.clone(), zh)
        }
    };
    // The text line is the shared host-retention status line, so the command
    // and the runner report the same outcome the same way; routine outcomes
    // fall back to the plain status line. A recorded failure from an earlier
    // tick follows on its own shared line, then the unknown-history marker
    // when the record could not be read.
    if !json {
        if let Some(line) = wefton_maintenance::ops_schedule::host_retention_status_line(host) {
            writeln!(out, "{line}").map_err(io_failure)?;
        } else {
            writeln!(out, "host retention: {en} / {zh}").map_err(io_failure)?;
        }
        if let Some(failure) = show_recorded {
            writeln!(
                out,
                "{}",
                wefton_maintenance::ops_schedule::host_retention_last_failure_line(failure)
            )
            .map_err(io_failure)?;
        }
        if show_unknown {
            writeln!(
                out,
                "{}",
                wefton_maintenance::ops_schedule::host_retention_history_unknown_line()
            )
            .map_err(io_failure)?;
        }
        return Ok(());
    }
    let mut fields: std::collections::BTreeMap<String, JsonValue> = [
        ("hostOutcome".into(), JsonValue::String(outcome)),
        ("hostReason".into(), JsonValue::String(reason)),
        ("hostMessage".into(), JsonValue::String(en)),
        ("hostMessageZhTw".into(), JsonValue::String(zh)),
    ]
    .into();
    if let Ok(wefton_maintenance::ops_schedule::RetentionStart::Deferred { retry_at, .. }) = host {
        fields.insert("hostRetryAt".into(), host_retry_at_epoch(*retry_at));
    }
    if let Some(failure) = show_recorded {
        let (failure_en, failure_zh) = wefton_maintenance::ops_schedule::host_retention_human_text(
            &wefton_maintenance::ops_schedule::RetentionStart::StartupFailed {
                reason: failure.reason.clone(),
            },
        );
        fields.insert(
            "hostLastFailureReason".into(),
            JsonValue::String(failure.reason.clone()),
        );
        fields.insert(
            "hostLastFailureMessage".into(),
            JsonValue::String(failure_en),
        );
        fields.insert(
            "hostLastFailureMessageZhTw".into(),
            JsonValue::String(failure_zh),
        );
        fields.insert(
            "hostLastFailureAt".into(),
            host_retry_at_epoch(Some(failure.at)),
        );
    }
    if show_unknown {
        fields.insert(
            "hostFailureHistory".into(),
            JsonValue::String("unknown".to_string()),
        );
    }
    write_object(out, fields)
}

fn kind_of(name: &str) -> Result<wefton_maintenance::ops_cleanup::LeftoverKind, WeftonError> {
    use wefton_maintenance::ops_cleanup::LeftoverKind;
    match name {
        "state" => Ok(LeftoverKind::State),
        "volume" => Ok(LeftoverKind::Volume),
        "worktree" => Ok(LeftoverKind::Worktree),
        "container" => Ok(LeftoverKind::Container),
        _ => Err(usage(BAD_KIND)),
    }
}

/// One wired coordinator for every production maintenance entry: the
/// manual pass and the scheduled pass share it, so a scheduled pass
/// refreshes the list and installs updates exactly like a manual one.
/// A bare coordinator installs nothing; no production path uses one.
#[allow(clippy::too_many_arguments)]
fn wired_coordinator(
    context: &GlobalContext,
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    handles: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    data_dir: &std::path::Path,
    actor: &str,
    selected: bool,
    dry_run_models: bool,
) -> Result<(MaintenanceCoordinator, Arc<InstalledRuntimeUpdates>), WeftonError> {
    let coordinator = base_coordinator(state, execution, handles, data_dir, dry_run_models)?;
    let updates = Arc::new(runtime_updates(
        context, state, execution, data_dir, actor, selected,
    )?);
    let coordinator = coordinator
        .with_runtime_list_refresh(updates.clone())
        .with_runtime_updates(updates.clone());
    Ok((coordinator, updates))
}

pub(crate) fn base_coordinator(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    handles: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    data_dir: &std::path::Path,
    dry_run_models: bool,
) -> Result<MaintenanceCoordinator, WeftonError> {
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

    let dir_pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let leases: Arc<dyn wefton_state_ports::store::object_lease::ObjectLeasePort> =
        Arc::new(crate::store_lease::open_store_lease_service(data_dir).with_pin(&dir_pin));

    let models: Arc<dyn wefton_feature_ports::models::ModelService> = if dry_run_models {
        let read_only: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(
            wefton_maintenance::ops_read_only::ReadOnlyStatePorts::new(state.state.clone()),
        );
        Arc::new(
            wefton_models::models_catalog::model_catalog_service(
                read_only.clone(),
                handles.clone(),
                handles.clone(),
                execution.backend.clone(),
            )
            .with_executor(wefton_models::models_sync_exec::DiscoveryExecutor {
                clock: execution.clock.clone(),
                process: execution.process.clone(),
                capture: crate::app_entry::n01_compose::discovery_capture(),
                environment: execution.child_environment.clone(),
                cwd: state.data_dir.clone(),
                data_dir: state.data_dir.clone(),
                #[cfg(target_os = "linux")]
                acp_session: Some(Arc::new(
                    crate::app_entry::acp_discovery::SessionListProbe::new(read_only.clone()),
                )),
                #[cfg(not(target_os = "linux"))]
                acp_session: None,
            }),
        )
    } else {
        models_of(handles)?
    };
    Ok(maintenance_coordinator(
        state.state.clone(),
        execution.process.clone(),
        agents_of(handles)?,
        (handles.clone(), models, execution.probe.clone(), messages),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        execution.clock.clone(),
    )
    .with_data_dir(data_dir.to_path_buf())
    .with_object_lease(leases))
}

pub(crate) fn runtime_updates(
    context: &GlobalContext,
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    data_dir: &std::path::Path,
    actor: &str,
    selected: bool,
) -> Result<InstalledRuntimeUpdates, WeftonError> {
    #[cfg(target_os = "linux")]
    let isolated = crate::app_entry::n01_setup_ports::isolated_launch(context)?;
    #[cfg(target_os = "windows")]
    let isolated: Arc<dyn crate::app_entry::runtime_isolated::IsolatedRuntimePort> = Arc::new(
        crate::app_entry::runtime_isolated::WindowsMxcRuntimeLaunch::new(data_dir.to_path_buf()),
    );
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let isolated: Arc<dyn crate::app_entry::runtime_isolated::IsolatedRuntimePort> =
        Arc::new(crate::app_entry::runtime_isolated::NoIsolatedLaunch);
    let fetch_pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
    Ok(InstalledRuntimeUpdates {
        inputs: RuntimeListInputs::production(Arc::new(
            HostFetch::new(execution.http.clone(), context.data_dir.join("runtimes"))
                .with_pin(&fetch_pin),
        )),
        data_dir: data_dir.to_path_buf(),
        state: state.state.clone(),
        selected,
        pass: Default::default(),
        http: execution.http.clone(),
        isolated,
        clock: execution.clock.clone(),
        registry: wefton_transports::runtime_identity::production_table()
            .entries()
            .to_vec(),
        actor: actor.to_owned(),
        data_dir_identity: execution.platform_scope.data_dir_identity.clone(),
    })
}

pub fn run_with_steps(
    argv: &[String],
    context: &GlobalContext,
    steps: Vec<Box<dyn MaintenanceStep>>,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    #[cfg(target_os = "linux")]
    wefton_process::scope_unit::sweep_dead_units();
    // A SIGKILLed turn's folder on host tmp: sandbox turns die with their
    // own tmpfs; this sweeps a dead host-run turn (old folder, door
    // answers nothing). Best-effort, like the scope sweep above.
    #[cfg(target_os = "linux")]
    wefton_isolation_backends::bwrap_launch::sweep_dead_turn_folder(&std::env::temp_dir());
    let mut args = argv.get(1..).unwrap_or_default();
    if args.first().map(String::as_str) == Some("pass") {
        wefton_foundation::eprintln_clean!(
            "{}",
            wefton_cli::text_table::localize("", PASS_ALIAS_NOTICE)
        );
        args = &args[1..];
    }
    let flags = Flags::parse_declared(args, wefton_feature_ports::commands::flags::MAINTENANCE)?;
    let _ = flags.has("json");
    if !flags.words.is_empty() {
        return Err(usage(NO_ARGUMENTS));
    }
    if flags.has("apply-models") && flags.has("no-apply-models") {
        return Err(usage(BOTH_APPLY_FLAGS));
    }
    let kinds = match flags.all("kind").as_slice() {
        [] => wefton_maintenance::ops_cleanup::leftover_kinds(),
        names => names
            .iter()
            .map(|name| kind_of(name))
            .collect::<Result<Vec<_>, _>>()?,
    };
    let actor = flags.actor(context)?;
    let dry_run = flags.has("dry-run");
    let only = flags.all("only");
    // A read-only runtime-updates preview skips opening a live project
    // database; the top authority previews like a person.
    let read_only_updates = dry_run
        && only == ["runtime-updates"]
        && crate::red_list_command::authorize_leader(
            &context.data_dir,
            Some(actor.clone()),
            None,
            context.data_source == "worker-cli",
        )
        .is_ok();
    // Runtime updates are global. Inferring a project from cwd opens the live
    // SQLite database and can create sidecars even on a read-only connection.
    let project_id = if read_only_updates {
        flags
            .value("project")
            .map(str::to_owned)
            .or_else(|| context.project.clone())
    } else {
        flags.project(context)
    };
    let request = MaintenanceRunRequest {
        data_dir: context.data_dir.clone(),
        project_id,
        actor,
        apply_models: !flags.has("no-apply-models") && !dry_run,
        dry_run,
        kinds,
        agent_ids: Some(flags.all("agent")).filter(|ids| !ids.is_empty()),
        force: flags.has("force"),
        only,
        now: std::time::SystemTime::now(),
    };
    // A1: the step path records the same actor as the --if-due path, so it
    // reads the same binding verdict: an agent-bound process cannot present a
    // human (or foreign) actor, and a malformed binding is refused outright.
    match crate::context_command::check_bound_actor(
        &request.actor,
        &crate::context_command::agent_binding(),
    ) {
        crate::context_command::BoundActor::Allowed => {}
        crate::context_command::BoundActor::Forbidden => {
            return Err(failure(
                ErrorCode::Forbidden,
                "maintenance actor is forbidden for this agent-bound caller / 此代理繫結呼叫者不得使用該維護操作者",
                "maintenance_actor_forbidden",
            ));
        }
        crate::context_command::BoundActor::InvalidBinding(detail) => {
            return Err(failure(
                ErrorCode::Conflict,
                &format!("maintenance agent binding is refused: {detail} / 維護代理繫結無效"),
                "maintenance_agent_binding_invalid",
            ));
        }
    }

    let body = |set: &wefton_cli::compose::ServiceSet,
                handles: &Arc<wefton_feature_ports::compose::ServiceHandles>| {
        let (state, execution) = inputs_of(set)?;
        if !request.dry_run {
            // The user asks for freshness: set the look clock anew.
            crate::app_entry::list_look::note_look_event(state.state.as_ref(), request.now);
        }
        let lease_pin = wefton_storage::st_must_exist::pin_data_dir(&request.data_dir)?;

        let mut steps = crate::review_packets_step::install_review_packets_step(
            steps,
            state.state.clone(),
            handles.clone(),
            Arc::new(
                crate::store_lease::open_store_lease_service(&request.data_dir)
                    .with_pin(&lease_pin),
            ),
            dry_run,
        );
        steps.push(Box::new(ReviewCopiesStep {
            state: state.state.clone(),
            clock: execution.clock.clone(),
        }));
        let (coordinator, updates) = wired_coordinator(
            context,
            state,
            execution,
            handles,
            &request.data_dir,
            &request.actor,
            request.only.is_empty() || request.only.iter().any(|s| s == "runtime-updates"),
            request.dry_run,
        )?;
        let result = run_maintenance(
            &coordinator,
            Some(execution.backend.as_ref()),
            &request,
            &steps,
        )?;
        // What the list of this pass says about wefton itself.
        if !request.dry_run
            && let (Some(project), Some((list, _))) = (&request.project_id, updates.pass.get())
            && let Err(error) = crate::app_entry::client_notice::tell_leader(
                state.state.as_ref(),
                project,
                &list.merged,
                execution.clock.now(),
            )
        {
            wefton_foundation::eprintln_clean!("runtime list notice: {}", error.message);
        }
        Ok(result)
    };
    let result = if read_only_updates {
        crate::n01_commands::shared::with_services_inner(
            context,
            request.project_id.as_deref(),
            false,
            || Ok(crate::app_entry::n01_compose::update_check_factories()),
            body,
        )?
    } else if dry_run {
        crate::n01_commands::shared::with_services_inner(
            context,
            request.project_id.as_deref(),
            false,
            || Ok(crate::app_entry::n01_compose::preview_factories()),
            body,
        )?
    } else {
        with_services(context, request.project_id.as_deref(), body)?
    };
    for warning in &result.warnings {
        wefton_foundation::eprintln_clean!(
            "{}",
            wefton_cli::text_table::localize("", &warning.message)
        );
    }
    write_result(&result, out)?;

    Ok(if result.ok() {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

struct ReviewCopiesStep {
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

impl MaintenanceStep for ReviewCopiesStep {
    fn name(&self) -> &'static str {
        "review-copies"
    }
    fn scope(&self) -> wefton_maintenance::ops_maintenance_steps::StepScope {
        wefton_maintenance::ops_maintenance_steps::StepScope::Project
    }
    fn run(
        &self,
        ctx: &wefton_maintenance::ops_maintenance_steps::StepContext<'_>,
    ) -> wefton_maintenance::ops_maintenance_steps::StepOutcome {
        use wefton_maintenance::ops_maintenance_steps::StepOutcome;
        use wefton_review::review_copy::{
            SweepRequest, review_copies, review_copy_stale_ms, sweep_stale_review_copies,
        };
        use wefton_state_ports::store::{REVIEW_DECIDES, project_command_once_no_retry};
        let project = ctx.request.project_id.as_deref().unwrap_or_default();
        let copies = review_copies(self.state.clone(), project.into(), self.clock.clone());
        let request = SweepRequest {
            data_dir: ctx.request.data_dir.clone(),
            max_age_ms: review_copy_stale_ms(),
            now: ctx.request.now,
            dry_run: ctx.request.dry_run,
        };
        let sweep = || sweep_stale_review_copies(&copies, &request);
        let result = if request.dry_run {
            sweep()
        } else {
            self.state.project_store(project).and_then(|store| {
                project_command_once_no_retry(store, project, true, REVIEW_DECIDES, sweep)
            })
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => return StepOutcome::failure(&error),
        };
        let count = |n: usize| {
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                n as u64,
            ))
        };
        let mut outcome = StepOutcome::success(
            [
                ("removed".into(), count(result.removed.len())),
                ("kept".into(), count(result.retained.len())),
                ("skippedCopies".into(), count(result.skipped.len())),
                ("truncated".into(), JsonValue::Bool(result.truncated)),
            ]
            .into(),
        );
        if result.truncated {
            outcome.ok = false;
            outcome.fields.insert(
                "reason".into(),
                JsonValue::String("review_copy_scan_limit".into()),
            );
        }
        outcome
    }
}

fn write_object(
    out: &mut dyn Write,
    fields: std::collections::BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(fields))
    )
    .map_err(io_failure)
}

fn write_result(result: &MaintenanceRunResult, out: &mut dyn Write) -> Result<(), WeftonError> {
    let mut summary = Vec::new();
    for part in &result.parts {
        let mut fields = part.outcome.fields.clone();
        fields.insert("part".into(), JsonValue::String(part.part.clone()));
        fields.insert("ok".into(), JsonValue::Bool(part.outcome.ok));
        if result.dry_run {
            fields.insert("dryRun".into(), JsonValue::Bool(true));
        }
        if let Some(skipped) = &part.skipped {
            fields.insert("skipped".into(), JsonValue::String(skipped.clone()));
        }
        write_object(out, fields)?;
        summary.push(JsonValue::Object(
            [
                ("part".into(), JsonValue::String(part.part.clone())),
                ("ok".into(), JsonValue::Bool(part.outcome.ok)),
            ]
            .into(),
        ));
    }
    if result
        .parts
        .iter()
        .any(|part| part.skipped.as_deref() == Some("no_project"))
    {
        wefton_foundation::eprintln_clean!(
            "{}",
            wefton_cli::text_table::localize("", NO_PROJECT_NOTICE)
        );
    }
    if result.dry_run {
        wefton_foundation::eprintln_clean!(
            "{}",
            wefton_cli::text_table::localize("", DRY_RUN_NOTICE)
        );
    }
    let mut summary_fields: std::collections::BTreeMap<String, JsonValue> = [
        ("ok".into(), JsonValue::Bool(result.ok())),
        ("parts".into(), JsonValue::Array(summary)),
    ]
    .into();
    if result.dry_run {
        summary_fields.insert("dryRun".into(), JsonValue::Bool(true));
    }
    write_object(out, summary_fields)
}

// A new adapter is composed for each command. Only the locked refresh can
// populate this pass. Dry runs and lock contention read a disk snapshot.
pub(crate) struct InstalledRuntimeUpdates {
    pub(crate) inputs: RuntimeListInputs,
    pub(crate) data_dir: std::path::PathBuf,
    pub(crate) state: Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) selected: bool,
    pub(crate) pass: std::sync::OnceLock<(LoadedList, Option<Upstream>)>,
    pub(crate) http: Arc<dyn wefton_execution_ports::http::HttpPort>,
    pub(crate) isolated: Arc<dyn crate::app_entry::runtime_isolated::IsolatedRuntimePort>,
    pub(crate) clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    pub(crate) registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    pub(crate) actor: String,
    pub(crate) data_dir_identity: String,
}

impl wefton_maintenance::ops_maintenance::RuntimeListRefresh for InstalledRuntimeUpdates {
    fn refresh(
        &self,
        _: &std::path::Path,
    ) -> Option<wefton_maintenance::ops_maintenance::MaintenanceWarning> {
        if self.inputs.source.is_none() && self.inputs.fetch.embedded_envelope().is_none() {
            return None;
        }
        // A look that just happened is not repeated: the pass below serves
        // the cached list, and the recorded backoff survives offline runs.
        if !crate::app_entry::list_look::opportunistic_look_due(
            self.state.as_ref(),
            std::time::SystemTime::now(),
        ) {
            // The skip replays the stored list when the last look succeeded
            // recently; after a failed look the cached list stays offline
            // under its backoff.
            if crate::app_entry::list_look::recent_successful_look(
                self.state.as_ref(),
                std::time::SystemTime::now(),
            ) {
                let mut replayed = update_snapshot(&self.inputs, &self.data_dir);
                replayed.notice = Some((
                    wefton_contracts::runtime_list::LIST_OFFLINE,
                    wefton_contracts::runtime_list::refresh::REPLAYED_RECENT.into(),
                ));
                let _ = self.pass.set((replayed, None));
            }
            return None;
        }
        let (list, upstream) = refresh_updates(&self.inputs, self.state.as_ref(), self.selected);
        let warning = maintenance_list_warning(&list, std::time::SystemTime::now());
        let _ = self.pass.set((list, upstream));
        warning
    }
}

impl wefton_maintenance::ops_maintenance::RuntimeUpdatesPort for InstalledRuntimeUpdates {
    fn check_updates(
        &self,
        plugins: &dyn wefton_feature_ports::plugins::PluginService,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        let table_text = crate::app_entry::setup_fetch::installed_fetch_table_text()?;
        let entries = plugins
            .manifest_inventory()
            .map_err(|error| crate::app_entry::setup_fetch_ports::registry_read_error(&error))?;
        let offline;
        let (list, upstream) = match self.pass.get() {
            Some((list, upstream)) => (list, upstream.as_ref()),
            None => {
                offline = update_snapshot(&self.inputs, &self.data_dir);
                (&offline, None)
            }
        };
        Ok(reports(
            &self.data_dir,
            &[],
            &table_text,
            &entries,
            &self.inputs,
            list,
            upstream,
        )?
        .iter()
        .map(|r| r.json())
        .collect())
    }

    fn install_updates(
        &self,
        plugins: &dyn wefton_feature_ports::plugins::PluginService,
        _project: Option<&str>,
        dry_run: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(self
            .install(plugins, dry_run)?
            .iter()
            .map(|row| row.json())
            .collect())
    }
}

impl InstalledRuntimeUpdates {
    pub(crate) fn install(
        &self,
        plugins: &dyn wefton_feature_ports::plugins::PluginService,
        dry_run: bool,
    ) -> Result<Vec<crate::app_entry::runtime_install::InstallOutcome>, WeftonError> {
        #[cfg(target_os = "linux")]
        let _setup = (!dry_run)
            .then(|| crate::app_entry::setup_files::hold(&self.data_dir))
            .transpose()?;
        let table_text = crate::app_entry::setup_fetch::installed_fetch_table_text()?;
        let entries = plugins
            .manifest_inventory()
            .map_err(|error| crate::app_entry::setup_fetch_ports::registry_read_error(&error))?;
        let offline;
        let list = match self.pass.get() {
            Some((list, _)) => list,
            None => {
                offline = update_snapshot(&self.inputs, &self.data_dir);
                &offline
            }
        };
        let ports = crate::app_entry::runtime_install::InstallPorts {
            inputs: &self.inputs,
            data_dir: &self.data_dir,
            http: self.http.clone(),
            isolated: self.isolated.clone(),
            clock: self.clock.clone(),
            registry: self.registry.clone(),
            actor: Some(self.actor.as_str()),
            data_dir_identity: self.data_dir_identity.clone(),
            timeout: std::time::Duration::from_secs(60),
            dry_run,
        };
        Ok(crate::app_entry::runtime_install::install_updates_for(
            &ports,
            self.state.as_ref(),
            list,
            &table_text,
            &entries,
            std::time::SystemTime::now(),
            crate::app_entry::paid_models::stored_consent(ports.data_dir),
        ))
    }
}

// This fixture configures the Linux bubblewrap backend.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, service_graph_with_profile, service_handles,
    };

    /// The manual step path attaches its list refresh and installer.
    #[test]
    fn manual_coordinator_attaches_list_and_installer() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        )
        .unwrap();
        let context = GlobalContext {
            data_dir: root.path().to_path_buf(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
        let handles = Arc::new(service_handles(&graph));
        let mock = wefton_testkit::slot_fixture::new_mock();
        for (slot, service) in wefton_testkit::slot_fixture::services_of(&mock) {
            if matches!(
                slot,
                ServiceSlot::Agents | ServiceSlot::Messages | ServiceSlot::Models
            ) {
                wefton_feature_ports::compose::bind_service(&handles, service).unwrap();
            }
        }
        let (state, _) = crate::app_entry::state_inputs::state_inputs(&context, &handles).unwrap();
        let (execution, _) =
            crate::app_entry::execution_inputs::create(&handles, &context, &state, None).unwrap();
        let (wired, _) = wired_coordinator(
            &context,
            &state,
            &execution,
            &handles,
            &state.data_dir,
            "system:maintenance",
            true,
            false,
        )
        .unwrap();
        assert!(wired.list_refresh_attached());
        assert!(wired.runtime_updates_attached());
        let bare = maintenance_coordinator(
            state.state.clone(),
            execution.process.clone(),
            agents_of(&handles).unwrap(),
            (
                handles.clone(),
                models_of(&handles).unwrap(),
                execution.probe.clone(),
                match bound_service(&handles, ServiceSlot::Messages).unwrap() {
                    BoundService::Messages(messages) => messages,
                    _ => unreachable!(),
                },
            ),
            handles.clone(),
            handles.clone(),
            handles.clone(),
            execution.clock.clone(),
        );
        assert!(!bare.list_refresh_attached());
        assert!(!bare.runtime_updates_attached());
    }
}

#[cfg(test)]
mod host_status_tests {
    use super::*;
    use wefton_maintenance::ops_schedule::HostFailureStatus;

    fn deferred() -> Result<wefton_maintenance::ops_schedule::RetentionStart, WeftonError> {
        Ok(wefton_maintenance::ops_schedule::RetentionStart::Deferred {
            reason: "maintenance_running".to_string(),
            retry_at: Some(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            ),
        })
    }

    #[test]
    fn deferred_text_names_outcome_reason_and_retry() {
        let mut out = Vec::new();
        write_host_if_due(&deferred(), &HostFailureStatus::Clear, false, &mut out)
            .expect("write deferred text");
        let line = String::from_utf8(out).expect("text is utf8");
        assert!(
            line.starts_with("host retention deferred: "),
            "text names the deferred outcome: {line}"
        );
        assert!(
            line.contains("maintenance deferred while another maintenance run holds the lock"),
            "text carries the English reason: {line}"
        );
        assert!(
            line.contains("維護已延後"),
            "text carries 繁體中文 after the English: {line}"
        );
        assert!(
            line.contains("(retryAt 1700000000)"),
            "text carries the retry time: {line}"
        );
    }

    #[test]
    fn deferred_json_carries_outcome_reason_and_retry() {
        let mut out = Vec::new();
        write_host_if_due(&deferred(), &HostFailureStatus::Clear, true, &mut out)
            .expect("write deferred json");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json parses");
        assert_eq!(
            value.get("hostOutcome").and_then(|value| value.as_str()),
            Some("deferred")
        );
        assert_eq!(
            value.get("hostReason").and_then(|value| value.as_str()),
            Some("maintenance_running")
        );
        assert_eq!(
            value.get("hostRetryAt").and_then(|value| value.as_u64()),
            Some(1_700_000_000)
        );
        let en = value
            .get("hostMessage")
            .and_then(|value| value.as_str())
            .expect("message");
        let zh = value
            .get("hostMessageZhTw")
            .and_then(|value| value.as_str())
            .expect("message_zh_tw");
        assert!(
            en.chars().all(|c| (c as u32) < 0x80),
            "message is ASCII: {en}"
        );
        assert!(
            zh.chars().any(|c| (c as u32) > 0x7F),
            "message_zh_tw carries CJK: {zh}"
        );
    }

    #[test]
    fn skipped_json_carries_outcome_and_reason() {
        let skipped = Ok(wefton_maintenance::ops_schedule::RetentionStart::Skipped {
            reason: "project_store_unavailable".to_string(),
        });
        let mut out = Vec::new();
        write_host_if_due(&skipped, &HostFailureStatus::Clear, true, &mut out)
            .expect("write skipped json");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json parses");
        assert_eq!(
            value.get("hostOutcome").and_then(|value| value.as_str()),
            Some("skipped")
        );
        assert_eq!(
            value.get("hostReason").and_then(|value| value.as_str()),
            Some("project_store_unavailable")
        );
        assert!(
            value.get("hostRetryAt").is_none(),
            "a permanent skip carries no retry time"
        );
        let mut text = Vec::new();
        write_host_if_due(&skipped, &HostFailureStatus::Clear, false, &mut text)
            .expect("write skipped text");
        let line = String::from_utf8(text).expect("text is utf8");
        assert!(
            line.starts_with("host retention skipped: "),
            "text names the skipped outcome: {line}"
        );
        assert!(
            line.contains("專案存放區無法使用"),
            "text shows the reason in 繁體中文: {line}"
        );
    }

    #[test]
    fn failure_json_keeps_startup_failed_with_reason() {
        let failed = Ok(
            wefton_maintenance::ops_schedule::RetentionStart::StartupFailed {
                reason: "host_retention_worker_failed".to_string(),
            },
        );
        let mut out = Vec::new();
        write_host_if_due(&failed, &HostFailureStatus::Clear, true, &mut out)
            .expect("write failure json");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json parses");
        assert_eq!(
            value.get("hostOutcome").and_then(|value| value.as_str()),
            Some("startup_failed")
        );
        assert_eq!(
            value.get("hostReason").and_then(|value| value.as_str()),
            Some("host_retention_worker_failed")
        );
    }

    fn recorded_failure() -> wefton_maintenance::ops_schedule::LastHostFailure {
        wefton_maintenance::ops_schedule::LastHostFailure {
            reason: "host_retention_projects_capped".to_string(),
            at: std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_001),
        }
    }

    #[test]
    fn recorded_failure_text_appends_last_failure_line() {
        let started = Ok(wefton_maintenance::ops_schedule::RetentionStart::Started);
        let failure = recorded_failure();
        let mut out = Vec::new();
        write_host_if_due(
            &started,
            &HostFailureStatus::Failed(failure),
            false,
            &mut out,
        )
        .expect("write started text with a recorded failure");
        let text = String::from_utf8(out).expect("text is utf8");
        let mut lines = text.lines();
        let current = lines.next().expect("current outcome line");
        assert!(
            current.starts_with("host retention: "),
            "routine outcome keeps its plain line: {current}"
        );
        let recorded = lines.next().expect("recorded failure line");
        assert!(
            recorded.starts_with("host retention last failure: "),
            "recorded failure follows on its own line: {recorded}"
        );
        assert!(
            recorded.contains("host retention project scan capped")
                && recorded.contains("主機保留專案掃描已達上限"),
            "recorded line shows the reason in both languages: {recorded}"
        );
        assert!(
            recorded.contains("(at 1700000001)"),
            "recorded line carries the record time: {recorded}"
        );
        assert!(
            !recorded.contains("host_retention_projects_capped"),
            "reason codes stay in JSON, not text: {recorded}"
        );
        assert_eq!(lines.next(), None, "no further lines");
    }

    #[test]
    fn recorded_failure_json_carries_reason_and_time() {
        let started = Ok(wefton_maintenance::ops_schedule::RetentionStart::Started);
        let failure = recorded_failure();
        let mut out = Vec::new();
        write_host_if_due(
            &started,
            &HostFailureStatus::Failed(failure),
            true,
            &mut out,
        )
        .expect("write started json with a recorded failure");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json parses");
        assert_eq!(
            value.get("hostOutcome").and_then(|value| value.as_str()),
            Some("started")
        );
        assert_eq!(
            value
                .get("hostLastFailureReason")
                .and_then(|value| value.as_str()),
            Some("host_retention_projects_capped")
        );
        assert_eq!(
            value
                .get("hostLastFailureAt")
                .and_then(|value| value.as_u64()),
            Some(1_700_000_001)
        );
        let en = value
            .get("hostLastFailureMessage")
            .and_then(|value| value.as_str())
            .expect("failure message");
        let zh = value
            .get("hostLastFailureMessageZhTw")
            .and_then(|value| value.as_str())
            .expect("failure zh-TW message");
        assert!(
            en.contains("project scan capped"),
            "JSON message names the failure: {en}"
        );
        assert!(
            zh.contains("專案掃描"),
            "JSON zh-TW message carries CJK text: {zh}"
        );
    }

    #[test]
    fn current_failure_suppresses_recorded_duplicate() {
        // A failed tick names its own failure, so the recorded failure from
        // the same tick is not repeated in either mode.
        let failed = Ok(
            wefton_maintenance::ops_schedule::RetentionStart::StartupFailed {
                reason: "host_retention_projects_capped".to_string(),
            },
        );
        let status = HostFailureStatus::Failed(recorded_failure());
        let mut text = Vec::new();
        write_host_if_due(&failed, &status, false, &mut text).expect("write failure text");
        let text = String::from_utf8(text).expect("text is utf8");
        assert_eq!(
            text.lines().count(),
            1,
            "a failed tick prints only its own line: {text}"
        );
        assert!(
            !text.contains("last failure"),
            "no recorded duplicate in text: {text}"
        );
        let mut out = Vec::new();
        write_host_if_due(&failed, &status, true, &mut out).expect("write failure json");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json parses");
        assert!(
            value.get("hostLastFailureReason").is_none(),
            "no recorded duplicate in JSON"
        );
    }

    #[test]
    fn unknown_text_marks_history_without_failure_line() {
        let started = Ok(wefton_maintenance::ops_schedule::RetentionStart::Started);
        let status = HostFailureStatus::Unknown { found: None };
        let mut out = Vec::new();
        write_host_if_due(&started, &status, false, &mut out)
            .expect("write started text with unknown history");
        let text = String::from_utf8(out).expect("text is utf8");
        let mut lines = text.lines();
        lines.next().expect("current outcome line");
        let unknown = lines.next().expect("unknown history line");
        assert!(
            unknown.starts_with("host retention history incomplete: "),
            "unknown history follows on its own line: {unknown}"
        );
        assert!(
            unknown.contains("unknown") && unknown.contains("未知"),
            "unknown line states unknown in both languages: {unknown}"
        );
        assert!(
            !text.contains("last failure"),
            "no failure line without a found failure: {text}"
        );
        assert_eq!(lines.next(), None, "no further lines");
    }

    #[test]
    fn unknown_with_found_failure_shows_both_lines() {
        let started = Ok(wefton_maintenance::ops_schedule::RetentionStart::Started);
        let status = HostFailureStatus::Unknown {
            found: Some(recorded_failure()),
        };
        let mut out = Vec::new();
        write_host_if_due(&started, &status, false, &mut out)
            .expect("write started text with unknown history and a found failure");
        let text = String::from_utf8(out).expect("text is utf8");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "current, failure and unknown lines: {text}");
        assert!(
            lines[1].starts_with("host retention last failure: "),
            "a scan-found failure still shows: {text}"
        );
        assert!(
            lines[2].starts_with("host retention history incomplete: "),
            "the unknown history stays explicit: {text}"
        );
    }

    #[test]
    fn unknown_json_carries_explicit_history_field() {
        let started = Ok(wefton_maintenance::ops_schedule::RetentionStart::Started);
        let status = HostFailureStatus::Unknown { found: None };
        let mut out = Vec::new();
        write_host_if_due(&started, &status, true, &mut out)
            .expect("write started json with unknown history");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json parses");
        assert_eq!(
            value
                .get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "unknown history is an explicit JSON value, never a silent null"
        );
        assert!(
            value.get("hostLastFailureReason").is_none(),
            "no failure fields without a found failure"
        );
        let failed = Ok(
            wefton_maintenance::ops_schedule::RetentionStart::StartupFailed {
                reason: "host_retention_projects_capped".to_string(),
            },
        );
        let status = HostFailureStatus::Unknown {
            found: Some(recorded_failure()),
        };
        let mut out = Vec::new();
        write_host_if_due(&failed, &status, true, &mut out)
            .expect("write failure json with unknown history");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json parses");
        assert_eq!(
            value
                .get("hostFailureHistory")
                .and_then(|value| value.as_str()),
            Some("unknown"),
            "a failed tick still marks the unknown history"
        );
        assert!(
            value.get("hostLastFailureReason").is_none(),
            "a failed tick names its own failure, so no duplicate fields"
        );
    }
}
