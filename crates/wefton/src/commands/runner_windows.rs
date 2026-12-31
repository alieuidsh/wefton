//! `runner` on Windows: `run --once` runs one round and exits, `status` reports
//! the recorded runner against the live process table. `start`, `stop` and
//! `watchdog` are still Linux-only on Windows.
//!
//! One runner per project: the runner holds an OS file lock for its whole
//! life. The kernel drops the lock when the process ends, however it ends, so
//! a crashed runner never blocks the next one. Every turn of a round is a
//! `session run --once` child that the process port starts in a job owned by
//! the runner; when the runner dies, closing that job ends the turn tree.
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "runner_windows/instance.rs"]
mod instance;

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn runner_lock_held(
    data_dir: &std::path::Path,
    project: &str,
) -> Result<bool, WeftonError> {
    wefton_foundation::core_ids::validate_id(project)?;
    instance::RunnerLock::is_held(&served::lock_path(data_dir, project))
}

pub fn runner_route(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    match argv.get(1).map(String::as_str) {
        #[cfg(all(windows, target_arch = "x86_64"))]
        Some("run") => served::run(argv, context, out).map_err(served::bilingual),
        #[cfg(all(windows, target_arch = "x86_64"))]
        Some("status") => served::status(argv, context, out).map_err(served::bilingual),
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        Some("run") => Err(crate::win_check::turns_unavailable(
            wefton_cli::ui_text::pick(
                "runner turns are not available on this Windows build",
                "此 Windows 版本無法執行執行器回合",
            ),
        )),
        _ => crate::n01_commands::linux_only(argv, context, out),
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod served {
    use super::instance::RunnerLock;
    use crate::n01_commands::review_support::Flags;
    use crate::runner_command::{RunnerInputs, compose_runner, status_snapshot};
    use crate::win_check::{win_inputs_of, win_with_services};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use wefton_agents::runner_svc::{self, RunnerRequest};
    use wefton_cli::cli_output::ExitCode;
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_feature_ports::projects::ProjectService as _;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    /// On this build a session child holds a data-root scope, so the runner
    /// starts one turn at a time.
    const MAX_CONCURRENT_TURNS: u64 = 1;

    fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
        WeftonError {
            code,
            message: format!("{en} / {zh}"),
            details: [("reason".into(), JsonValue::String(reason.into()))].into(),
        }
    }

    const RUNNER_REFUSALS: &[(&str, &str, &str)] = &[
        (
            "runner_actor_invalid",
            "the runner actor is not a valid human or agent principal",
            "執行器的操作者不是有效的人員或代理身分",
        ),
        (
            "runner_agent_unknown",
            "the runner actor names an agent this data folder does not have",
            "執行器的操作者指定了此資料夾中不存在的代理",
        ),
        (
            "runner_agent_project",
            "the runner actor names an agent of another project",
            "執行器的操作者指定了其他專案的代理",
        ),
        (
            "runner_agent_not_live",
            "the runner actor names a retired, revoked or stopped agent",
            "執行器的操作者指定了已退役、已撤銷或已停止的代理",
        ),
        (
            "runner_actor_not_main",
            "only a person or the project's leader with a live lease may run the runner",
            "只有人員或持有有效租約的專案領導者可以執行執行器",
        ),
        (
            "runner_read_forbidden",
            "only a person or the project's leader may read the runner status",
            "只有人員或專案領導者可以讀取執行器狀態",
        ),
    ];

    /// One bilingual line per runner refusal, with the reason kept as is.
    pub(super) fn bilingual(error: WeftonError) -> WeftonError {
        crate::win_check::win_bilingual(error, RUNNER_REFUSALS)
    }

    struct Parsed {
        flags: Flags,
        project: String,
        actor: String,
        interval: Duration,
        since: Option<u64>,
    }

    fn parse(argv: &[String], context: &GlobalContext) -> Result<Parsed, WeftonError> {
        let flags = Flags::parse_declared(
            argv.get(1..).unwrap_or_default(),
            wefton_feature_ports::commands::flags::RUNNER,
        )?;
        if flags.words.len() != 1 {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "runner takes one subcommand and no other words",
                "runner 只接受一個子命令，不接受其他字詞",
                "usage_error",
            ));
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
                refusal(
                    ErrorCode::InvalidInput,
                    "invalid interval",
                    "間隔無效",
                    "invalid_interval",
                )
            })?;
        let since = match flags.value("since") {
            None => None,
            Some(raw) => Some(raw.parse::<u64>().map_err(|_| {
                refusal(
                    ErrorCode::InvalidInput,
                    "invalid since",
                    "since 無效",
                    "invalid_since",
                )
            })?),
        };
        Ok(Parsed {
            flags,
            project,
            actor,
            interval: Duration::from_secs_f64(seconds),
            since,
        })
    }

    pub(super) fn lock_path(data_dir: &Path, project: &str) -> PathBuf {
        data_dir
            .join("locks")
            .join(format!("runner-{project}.lock"))
    }

    /// The project must exist before anything is locked or written.
    fn known_project(
        handles: &wefton_feature_ports::compose::ServiceHandles,
        project: &str,
    ) -> Result<(), WeftonError> {
        if wefton_foundation::core_ids::validate_id(project).is_err() {
            return Err(refusal(
                ErrorCode::InvalidInput,
                &format!("project id {project:?} is not a valid id"),
                &format!("專案 ID {project:?} 不是有效的 ID"),
                "project_id_invalid",
            ));
        }
        match handles.get_project(project) {
            Ok(_) => Ok(()),
            Err(error) if error.code == ErrorCode::NotFound => Err(refusal(
                ErrorCode::NotFound,
                &format!("project {project} was not found in this data folder"),
                &format!("此資料夾中找不到專案 {project}"),
                "project_not_found",
            )),
            Err(error) => Err(error),
        }
    }

    fn compose<'a>(
        set: &'a wefton_cli::compose::ServiceSet,
        handles: &'a std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
        context: &GlobalContext,
        parsed: &Parsed,
        read_only_status: bool,
    ) -> Result<
        (
            runner_svc::RunnerService,
            &'a std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        ),
        WeftonError,
    > {
        let (state, execution) = win_inputs_of(set)?;
        let io = crate::n01_session_command::io_failure;
        let snapshot = wefton_execution_ports::runner_host::RunnerLaunchSnapshot {
            executable: std::env::current_exe().map_err(io)?,
            cwd: std::env::current_dir().map_err(io)?,
            environment: execution.child_environment.clone(),
            // No `\\?\` form: the turn children compare this root with their own.
            data_root: std::path::absolute(&context.data_dir).map_err(io)?,
            project_id: parsed.project.clone(),
            actor: parsed.actor.clone(),
            interval: parsed.interval,
            paused: parsed.flags.has("paused"),
        };
        let service = compose_runner(&RunnerInputs {
            handles,
            state: &state.state,
            execution,
            data_dir: &context.data_dir,
            project: &parsed.project,
            snapshot: &snapshot,
            read_only_status,
            max_concurrent: Some(MAX_CONCURRENT_TURNS),
        })?
        .with_scheduled_maintenance(crate::runner_command::scheduled_maintenance(
            context, state, execution, handles, false, None,
        ));
        Ok((service, &state.state))
    }

    pub(super) fn run(
        argv: &[String],
        context: &GlobalContext,
        _out: &mut dyn Write,
    ) -> Result<ExitCode, WeftonError> {
        let parsed = parse(argv, context)?;
        if parsed.flags.has("daemon") {
            return Err(refusal(
                ErrorCode::Unsupported,
                "runner run --daemon is not available on Windows yet; use runner run --once",
                "Windows 尚不支援 runner run --daemon；請使用 runner run --once",
                "linux_only",
            ));
        }
        if !parsed.flags.has("once") {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "runner run needs --once (it runs one round and exits)",
                "runner run 需要 --once（執行一輪後結束）",
                "once_required",
            ));
        }
        let request = RunnerRequest {
            project_id: parsed.project.clone(),
            actor: parsed.actor.clone(),
            once: true,
            interval: Some(parsed.interval),
            grace: None,
            paused: parsed.flags.has("paused"),
            restart: parsed.flags.has("no-restart").then_some(false),
        };
        win_with_services(context, None, |set, handles| {
            known_project(handles, &parsed.project)?;
            let (service, _) = compose(set, handles, context, &parsed, false)?;
            runner_svc::authorize_runner_run(&service, &parsed.project, &parsed.actor)?;
            let path = lock_path(&context.data_dir, &parsed.project);
            let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
            let Some(lock) = RunnerLock::acquire(&pin, &path)? else {
                // The refusal changes nothing: it only reads which pid the record names.
                let pid = match runner_svc::recorded_running_pid(&service, &parsed.project) {
                    Ok(Some(pid)) => format!(" (pid {pid})"),
                    _ => String::new(),
                };
                return Err(refusal(
                    ErrorCode::Conflict,
                    &format!(
                        "a runner is already running for project {}{pid}; nothing was started",
                        parsed.project
                    ),
                    &format!(
                        "專案 {} 已有執行器在執行{pid}；未啟動任何回合",
                        parsed.project
                    ),
                    "runner_already_running",
                ));
            };
            runner_svc::run_runner_once(&service, &request)?;
            drop(lock);
            Ok(ExitCode::Success)
        })
    }

    pub(super) fn status(
        argv: &[String],
        context: &GlobalContext,
        out: &mut dyn Write,
    ) -> Result<ExitCode, WeftonError> {
        let json = context.json_output || argv.iter().any(|arg| arg == "--json");
        let result = status_inner(argv, context, out);
        if result.is_err() && json {
            writeln!(
                out,
                "{}",
                serde_json::json!({"error": "runner_status_failed"})
            )
            .map_err(crate::n01_session_command::io_failure)?;
        }
        result
    }

    // Order matters for no-phantom: authorize, then reconcile the record against
    // the process table and the runner lock, then read the status.
    fn status_inner(
        argv: &[String],
        context: &GlobalContext,
        out: &mut dyn Write,
    ) -> Result<ExitCode, WeftonError> {
        let parsed = parse(argv, context)?;
        win_with_services(context, None, |set, handles| {
            known_project(handles, &parsed.project)?;
            // Status reconciles the runner record before it reads, so it is never
            // a read-only composition here.
            let (service, state) = compose(set, handles, context, &parsed, false)?;
            runner_svc::authorize_runner_read(&service, &parsed.project, &parsed.actor)?;
            let path = lock_path(&context.data_dir, &parsed.project);
            // When no runner holds the lock, status holds it while it settles
            // the stopped runner's record and turns, so no runner can start and
            // own them in between. A held lock is never taken here.
            let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
            let held = RunnerLock::try_hold(&pin, &path)?;
            runner_svc::reconcile_runner_record(&service, &parsed.project, held.is_some())?;
            if held.is_some() {
                // A runner killed mid-turn leaves its turns behind: each is
                // settled (its work returns to the queue) and removed.
                runner_svc::reap_orphan_turns(&service, &parsed.project)?;
            }
            drop(held);
            // While a runner lives, the board still hides a turn whose process
            // is gone.
            let status = status_snapshot(service, handles, &parsed.project, &parsed.actor)?;
            crate::runner_board::write_status(
                status,
                state,
                &parsed.project,
                parsed.since,
                context.json_output || parsed.flags.has("json"),
                &parsed.actor,
                &context.data_dir,
                &context.data_source,
                out,
            )?;
            Ok(ExitCode::Success)
        })
    }
}
