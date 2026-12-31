//! Start the runner after a composition queued work it serves.
//!
//! The runner exits on its own after ten minutes idle. Message and task
//! commits note their project in the composition's own queue recorder; the
//! composition exit drains it and calls [`ensure_runner_after_queue`] once
//! per noted project, whether the command succeeded or failed after its
//! commit. Two concurrent operations never affect each other: there is no
//! process-wide callback and nothing to suppress. A refused or read-only
//! command notes nothing and starts nothing. The ensure is an automatic
//! start: it never changes the wish in the project's runner-control
//! record. It does nothing when the wish is stopped or a live holder
//! exists, and hands the epoch it read to the child it spawns. For a
//! project whose record does not exist yet, the project limit
//! `runner.auto_start` is the user's default wish.

#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::Duration;
#[cfg(target_os = "linux")]
use wefton_agents::runner_svc::{self, RunnerRequest};
#[cfg(target_os = "linux")]
use wefton_cli::compose::ServiceSet;
#[cfg(target_os = "linux")]
use wefton_feature_ports::commands::GlobalContext;
#[cfg(target_os = "linux")]
use wefton_feature_ports::compose::ServiceHandles;
#[cfg(target_os = "linux")]
use wefton_feature_ports::projects::ProjectService as _;

#[cfg(target_os = "linux")]
use wefton_foundation::core_error::{JsonValue, WeftonError};

#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{inputs_of, io_failure};
#[cfg(target_os = "linux")]
use crate::runner_command::RunnerState;

#[cfg(target_os = "linux")]
enum EnsureLine {
    Started,
    ManualStart,
    WriteRefused(WeftonError),
    Silent,
    /// The environment override holds the runner off: unlike `Silent`, this
    /// says so, because queued work would otherwise wait with no word.
    EnvOff,
}

#[cfg(target_os = "linux")]
pub(crate) fn auto_start_enabled(limits: &JsonValue) -> bool {
    let JsonValue::Object(top) = limits else {
        return true;
    };
    let Some(JsonValue::Object(runner)) = top.get("runner") else {
        return true;
    };
    !matches!(runner.get("auto_start"), Some(JsonValue::Bool(false)))
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn ensure_inner(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    isolation: &Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    sessions: &Arc<ServiceHandles>,
    clock: &Arc<dyn wefton_execution_ports::clock::ClockPort>,
    probe: &Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    process: &Arc<dyn wefton_execution_ports::process::ProcessPort>,
    child_environment: &std::collections::BTreeMap<String, String>,
    data_dir: &std::path::PathBuf,
    project: &str,
    actor: &str,
) -> EnsureLine {
    // The testkit override wins over every other signal: `0` proves the
    // refusal path, so a queueing command in a fixture never starts a
    // real runner; any other value means no opinion.
    if std::env::var("WEFTON_RUNNER_AUTO_START").ok().as_deref() == Some("0")
        && !test_launch_configured()
    {
        return EnsureLine::EnvOff;
    }
    let service = match base_runner_service(
        state,
        isolation,
        sessions,
        clock,
        probe,
        process,
        child_environment,
        data_dir,
        project,
    ) {
        Ok(service) => service,
        Err(_) => return EnsureLine::ManualStart,
    };
    let request = RunnerRequest {
        project_id: project.to_string(),
        actor: actor.to_string(),
        once: false,
        interval: Some(Duration::from_secs(10)),
        grace: None,
        paused: false,
        restart: None,
    };
    pause_before_start_for_test();
    #[cfg(any(test, feature = "test-runtime"))]
    test_checkpoint(false);
    match runner_svc::ensure_runner_started_with_default(&service, &request, || {
        sessions
            .effective_project_limits(project)
            .map(|limits| auto_start_enabled(&limits))
    }) {
        Ok(runner_svc::EnsureRunner::Started) => {
            #[cfg(any(test, feature = "test-runtime"))]
            test_checkpoint(true);
            // The work is queued either way; a lost record must not undo it.
            let _ = runner_svc::record_start_cause(&service, project, actor);
            EnsureLine::Started
        }
        Ok(runner_svc::EnsureRunner::AlreadyRunning) => EnsureLine::Silent,
        Ok(runner_svc::EnsureRunner::Suppressed) => EnsureLine::Silent,
        Err(error) if wefton_foundation::core_error::is_schema_write_refusal(&error) => {
            EnsureLine::WriteRefused(error)
        }
        // A lost start still launched (every attempt spawned, nothing
        // claimed): the launch seam observes launches, not claims.
        #[cfg(any(test, feature = "test-runtime"))]
        Err(error) => {
            if runner_svc::is_start_lost(&error) {
                test_checkpoint(true);
            }
            EnsureLine::ManualStart
        }
        #[cfg(not(any(test, feature = "test-runtime")))]
        Err(_) => EnsureLine::ManualStart,
    }
}

/// Test seam for the stop-during-ensure race: when
/// `WEFTON_TEST_RUNNER_ENSURE_PAUSE` names a directory, write `paused` and
/// wait (bounded) for `release` before the automatic start, so the test
/// can run a full `runner stop` between this ensure's read and its spawn.
/// Only test builds have this seam.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn pause_before_start_for_test() {
    let Ok(dir) = std::env::var("WEFTON_TEST_RUNNER_ENSURE_PAUSE") else {
        return;
    };
    if dir.is_empty() {
        return;
    }
    let dir = std::path::PathBuf::from(dir);
    if std::fs::write(dir.join("paused"), "ensuring\n").is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if dir.join("release").exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(all(target_os = "linux", not(feature = "test-runtime")))]
fn pause_before_start_for_test() {}

/// Outcome of resuming one project's runner during `wefton runner resume`.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResumeOutcome {
    Started,
    AlreadyRunning,
    SkippedStopped,
    Failed,
}

/// Start one project's runner if its wanted state is `run` and it is not
/// already running. Uses the same base runner service and start path as
/// automatic starts.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resume_project_runner(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    isolation: &Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    sessions: &Arc<ServiceHandles>,
    clock: &Arc<dyn wefton_execution_ports::clock::ClockPort>,
    probe: &Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    process: &Arc<dyn wefton_execution_ports::process::ProcessPort>,
    child_environment: &std::collections::BTreeMap<String, String>,
    data_dir: &std::path::PathBuf,
    project: &str,
    actor: &str,
) -> ResumeOutcome {
    let service = match base_runner_service(
        state,
        isolation,
        sessions,
        clock,
        probe,
        process,
        child_environment,
        data_dir,
        project,
    ) {
        Ok(service) => service,
        Err(_) => return ResumeOutcome::Failed,
    };
    let request = RunnerRequest {
        project_id: project.to_string(),
        actor: actor.to_string(),
        once: false,
        interval: Some(Duration::from_secs(10)),
        grace: None,
        paused: false,
        restart: None,
    };
    match runner_svc::ensure_runner_started_with_default(&service, &request, || {
        sessions
            .effective_project_limits(project)
            .map(|limits| auto_start_enabled(&limits))
    }) {
        Ok(runner_svc::EnsureRunner::Started) => {
            let _ = runner_svc::record_start_cause(&service, project, actor);
            ResumeOutcome::Started
        }
        Ok(runner_svc::EnsureRunner::AlreadyRunning) => ResumeOutcome::AlreadyRunning,
        Ok(runner_svc::EnsureRunner::Suppressed) => ResumeOutcome::SkippedStopped,
        Err(_) => ResumeOutcome::Failed,
    }
}

/// Start the runner when queued work needs one, and print the one plain
/// product line to standard error (standard output stays machine-readable).
/// Never fails: a failed start still leaves the queued work in place. The
/// composition exit calls this once per noted project, with that
/// composition's own service set and data directory.
#[cfg(target_os = "linux")]
pub fn ensure_runner_after_queue(
    set: &ServiceSet,
    handles: &Arc<ServiceHandles>,
    context: &GlobalContext,
    project: &str,
    actor: &str,
) {
    let start = wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "start"])
        .flag("project", project);
    let Ok((state, execution)) = inputs_of(set) else {
        wefton_foundation::eprintln_clean!(
            "the runner is not running; start it by hand: {start} / 執行器未在執行；請手動啟動：{start}"
        );
        return;
    };
    let line = match ensure_inner(
        &state.state,
        &execution.backend,
        handles,
        &execution.clock,
        &execution.probe,
        &execution.process,
        &execution.child_environment,
        &context.data_dir,
        project,
        actor,
    ) {
        EnsureLine::Silent => return,
        EnsureLine::EnvOff => {
            format!(
                "the runner stays off (WEFTON_RUNNER_AUTO_START=0); unset it or start it by hand: {start} / 執行器因 WEFTON_RUNNER_AUTO_START=0 而關閉；請取消設定或手動啟動：{start}"
            )
        }
        EnsureLine::Started => {
            format!("started the runner for project {project} / 已為專案 {project} 啟動執行器")
        }
        EnsureLine::WriteRefused(error) => wefton_foundation::redact::scrub_secrets(
            &error.message,
            &wefton_foundation::redact::held_value_registry(),
        ),
        EnsureLine::ManualStart => format!(
            "the runner is not running; start it by hand: {start} / 執行器未在執行；請手動啟動：{start}"
        ),
    };
    wefton_foundation::eprintln_clean!("{line}");
}

/// The runner daemon is Linux-only, so there is nothing to ensure elsewhere.
#[cfg(not(target_os = "linux"))]
pub fn ensure_runner_after_queue(
    _set: &wefton_cli::compose::ServiceSet,
    _handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    _context: &wefton_feature_ports::commands::GlobalContext,
    _project: &str,
    _actor: &str,
) {
}

#[cfg(target_os = "linux")]
fn test_launch_configured() -> bool {
    #[cfg(any(test, feature = "test-runtime"))]
    return TEST_LAUNCH.with(|slot| slot.borrow().is_some());
    #[cfg(not(any(test, feature = "test-runtime")))]
    false
}

#[cfg(target_os = "linux")]
fn runner_executable() -> Result<std::path::PathBuf, WeftonError> {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(exe) =
        TEST_LAUNCH.with(|slot| slot.borrow().as_ref().map(|launch| launch.exe.clone()))
    {
        return Ok(exe);
    }
    std::env::current_exe().map_err(io_failure)
}

#[cfg(all(target_os = "linux", any(test, feature = "test-runtime")))]
struct TestLaunch {
    exe: std::path::PathBuf,
    checkpoint: Box<dyn Fn(bool)>,
}

#[cfg(all(target_os = "linux", any(test, feature = "test-runtime")))]
std::thread_local! {
    static TEST_LAUNCH: std::cell::RefCell<Option<TestLaunch>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(target_os = "linux", any(test, feature = "test-runtime")))]
fn test_checkpoint(started: bool) {
    TEST_LAUNCH.with(|slot| {
        if let Some(launch) = slot.borrow().as_ref() {
            (launch.checkpoint)(started);
        }
    });
}

/// Substitute the executable within one test composition and observe its launch.
#[cfg(all(target_os = "linux", any(test, feature = "test-runtime")))]
pub fn with_test_runner_launch<T>(
    exe: std::path::PathBuf,
    checkpoint: impl Fn(bool) + 'static,
    body: impl FnOnce() -> T,
) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_LAUNCH.with(|slot| slot.take());
        }
    }
    TEST_LAUNCH.with(|slot| {
        let launch = TestLaunch {
            exe,
            checkpoint: Box::new(checkpoint),
        };
        assert!(slot.replace(Some(launch)).is_none());
    });
    let _reset = Reset;
    body()
}

/// The same base runner service `runner start` starts with: the project
/// store, the execution ports, and the native runner host. Wake, timer, and
/// hold wiring are unnecessary here because the start path only spawns the
/// daemon and records its ownership.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn base_runner_service(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    isolation: &Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    sessions: &Arc<ServiceHandles>,
    clock: &Arc<dyn wefton_execution_ports::clock::ClockPort>,
    probe: &Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    process: &Arc<dyn wefton_execution_ports::process::ProcessPort>,
    child_environment: &std::collections::BTreeMap<String, String>,
    data_dir: &std::path::PathBuf,
    project: &str,
) -> Result<runner_svc::RunnerService, WeftonError> {
    let snapshot = wefton_execution_ports::runner_host::RunnerLaunchSnapshot {
        executable: runner_executable()?,
        // Not the folder of whoever queued the work.
        cwd: std::fs::canonicalize(data_dir).map_err(io_failure)?,
        environment: crate::app_entry::runtime_fetch::runner_list_environment(
            child_environment.clone(),
        ),
        data_root: std::fs::canonicalize(data_dir).map_err(io_failure)?,
        project_id: project.to_string(),
        // The daemon is the project's runner, not whoever queued the work.
        actor: crate::runner_command::RUNNER_ACTOR.to_string(),
        interval: Duration::from_secs(10),
        paused: false,
    };
    let host = Arc::new(wefton_process::native_runner_host(Some(&snapshot))?);
    state.project_store(project)?;
    let scoped = Arc::new(RunnerState {
        base: state.clone(),
        project: project.to_string(),
    });
    let service = runner_svc::runner_service(
        scoped,
        isolation.clone(),
        sessions.clone(),
        clock.clone(),
        probe.clone(),
        host,
        process.clone(),
    );
    #[cfg(target_os = "linux")]
    let service = {
        let data_dir = data_dir.clone();
        runner_svc::with_sign_in_fingerprint(
            service,
            std::sync::Arc::new(move |runtime| {
                wefton_isolation_backends::login_holder::fingerprint_for(&data_dir, runtime)
            }),
        )
    };
    #[cfg(all(target_os = "linux", feature = "test-runtime"))]
    let service = {
        let data_dir = data_dir.clone();
        service.with_test_control_checkpoint(move |point| {
            crate::runner_command::test_control_checkpoint(&data_dir, point)
        })
    };
    Ok(service)
}

#[cfg(test)]
mod supervision_tests {
    const UNIT: &str = include_str!("../../../scripts/supervision/wefton-runner@.service");

    #[test]
    fn idle_exit_leaves_supervised_unit_inactive_until_work_queues() {
        assert!(
            UNIT.contains("Restart=on-failure"),
            "a clean idle exit (status 0) must not restart the unit"
        );
        assert!(
            !UNIT.contains("Restart=always"),
            "always would resurrect the runner right after its idle exit"
        );
        assert!(
            UNIT.contains("idle exit"),
            "the unit comment explains why a clean exit stays stopped"
        );
    }

    #[test]
    fn supervision_unit_explains_idle_exit_and_stay_resident() {
        assert!(
            UNIT.contains("runner.stay_resident=true"),
            "the unit comment names the always-on opt-out"
        );
    }

    #[test]
    fn supervision_stop_keeps_auto_start() {
        let stop = UNIT
            .lines()
            .find(|line| line.starts_with("ExecStop="))
            .expect("the unit stops the runner");
        assert!(
            stop.contains("runner stop --keep-auto-start"),
            "service shutdown preserves the wanted state: {stop}"
        );
    }
}
