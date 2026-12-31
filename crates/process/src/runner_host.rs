use std::time::{Duration, Instant, SystemTime};
use wefton_execution_ports::runner_host::{
    InstallSharedHold, RunnerHostPort, RunnerLaunchSnapshot, RunnerTerminationOutcome,
    RunnerTerminationPolicy, StartComparison,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub struct NativeRunnerHost {
    launch: Option<RunnerLaunchSnapshot>,
}

fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

pub fn native_runner_host(
    launch: Option<&RunnerLaunchSnapshot>,
) -> Result<NativeRunnerHost, WeftonError> {
    if let Some(value) = launch {
        let path_ok = |p: &std::path::Path| p.is_absolute() && p.to_str().is_some();
        if !path_ok(&value.executable)
            || !path_ok(&value.cwd)
            || !path_ok(&value.data_root)
            || !text_ok(&value.project_id)
            || !text_ok(&value.actor)
            || value.interval.is_zero()
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "Invalid runner launch profile",
                "runner_profile_invalid",
            ));
        }
    }
    Ok(NativeRunnerHost {
        launch: launch.cloned(),
    })
}

fn text_ok(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\0', '\r', '\n'])
}

fn seconds(interval: Duration) -> String {
    let mut result = interval.as_secs().to_string();
    if interval.subsec_nanos() != 0 {
        let fraction = format!("{:09}", interval.subsec_nanos());
        result.push('.');
        result.push_str(fraction.trim_end_matches('0'));
    }
    result
}

#[cfg_attr(all(target_os = "linux", not(test)), allow(dead_code))]
fn unavailable() -> WeftonError {
    error(
        ErrorCode::Unsupported,
        "Runner tree termination unavailable",
        "runner_termination_unavailable",
    )
}

fn invalid() -> WeftonError {
    error(
        ErrorCode::InvalidInput,
        "Invalid runner host input",
        "runner_host_input_invalid",
    )
}

fn deadline_error() -> WeftonError {
    error(
        ErrorCode::IoError,
        "Runner host deadline exceeded",
        "deadline",
    )
}

fn deadline(pid: u32, timeout: Duration) -> Result<Instant, WeftonError> {
    if pid == 0 || timeout.is_zero() {
        return Err(invalid());
    }
    Instant::now().checked_add(timeout).ok_or_else(invalid)
}

#[derive(Clone, Copy)]
enum Observation {
    #[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
    Gone,
    Present(Option<SystemTime>),
    Unknown,
}

#[rustfmt::skip]
fn observe_with<T>(
    end: Instant,
    now: impl Fn() -> Instant,
    start: impl FnOnce() -> Option<T>,
    receive: impl FnOnce(T, Duration) -> Result<Observation, WeftonError>,
) -> Result<Observation, WeftonError> {
    let remaining = || end.checked_duration_since(now()).filter(|d| !d.is_zero()).ok_or_else(deadline_error);
    remaining()?;
    let worker = start();
    let bound = remaining()?;
    let Some(worker) = worker else { return Ok(Observation::Unknown) };
    let observed = receive(worker, bound)?;
    remaining()?;
    Ok(observed)
}

#[rustfmt::skip]
fn receive_observation(rx: std::sync::mpsc::Receiver<Observation>, bound: Duration) -> Result<Observation, WeftonError> {
    match rx.recv_timeout(bound) {
        Ok(observation) => Ok(observation),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(Observation::Unknown),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(deadline_error()),
    }
}

#[rustfmt::skip]
fn observe_process(
    end: Instant,
    query: impl FnOnce() -> Observation + Send + 'static,
) -> Result<Observation, WeftonError> {
    observe_with(end, Instant::now, || {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new().spawn(move || {
            let _ = tx.send(query());
        }).ok().map(|_| rx)
    }, receive_observation)
}

fn native_observe(pid: u32, end: Instant) -> Result<Observation, WeftonError> {
    observe_process(end, move || {
        #[cfg(target_os = "linux")]
        {
            let start = crate::process_identity::query_process_start_time(pid);
            if start.is_some() {
                Observation::Present(start)
            } else {
                match std::fs::metadata(format!("/proc/{pid}")) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Observation::Gone,
                    Ok(_) => Observation::Present(None),
                    Err(_) => Observation::Unknown,
                }
            }
        }
        #[cfg(target_os = "windows")]
        match crate::win_process::identity::live_creation(pid) {
            Ok(None) => Observation::Gone,
            Ok(Some(ticks)) => {
                Observation::Present(crate::process_identity::windows_ticks_to_system_time(ticks))
            }
            Err(_) => Observation::Unknown,
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        crate::process_identity::query_process_start_time(pid)
            .map_or(Observation::Unknown, |s| Observation::Present(Some(s)))
    })
}

#[cfg(target_os = "linux")]
fn pid_owned_by_euid(pid: u32, euid: u32) -> Result<bool, WeftonError> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(format!("/proc/{pid}")) {
        Ok(meta) => Ok(meta.uid() == euid),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(error(
            ErrorCode::IoError,
            "Runner tree termination failed",
            "runner_termination_failed",
        )),
    }
}

#[cfg(target_os = "linux")]
fn is_ancestor(pid: u32, of: u32) -> bool {
    let parent = |child: u32| {
        let stat = std::fs::read_to_string(format!("/proc/{child}/stat")).ok()?;
        stat.rsplit(')')
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse::<u32>()
            .ok()
    };
    std::iter::successors(parent(of), |&next| parent(next))
        .take_while(|&next| next > 1)
        .any(|next| next == pid)
}

#[cfg(target_os = "linux")]
fn validate_termination_target(pid: u32) -> Result<(), WeftonError> {
    let own = std::process::id();
    if pid < 2 || pid == own {
        return Err(invalid());
    }
    // Ending a process we descend from would end this command with it.
    // The pin already refuses our parents; this stays as a second lock.
    if is_ancestor(pid, own) {
        return Err(error(
            ErrorCode::Conflict,
            "Runner process is running this command",
            "runner_termination_ancestor",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn member_must_live(member: u32, own: u32) -> bool {
    // A tree member that is our own ancestor (a reused number) must not
    // be ended: ending it would end this command with it.
    member < 2 || member == own || is_ancestor(member, own)
}

#[cfg(target_os = "linux")]
fn native_issue_for(
    target: &crate::proc_ref::ProcRef,
    expected_start: Option<SystemTime>,
    end: Instant,
) -> Result<(), WeftonError> {
    let pid = target.pid();
    validate_termination_target(pid)?;
    let own = std::process::id();
    if Instant::now() >= end {
        return Err(deadline_error());
    }
    let euid = rustix::process::geteuid().as_raw();
    match std::fs::metadata(format!("/proc/{pid}")) {
        Ok(meta) => {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != euid {
                return Err(error(
                    ErrorCode::Forbidden,
                    "Runner process is not owned by current user",
                    "runner_not_owned",
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {
            return Err(error(
                ErrorCode::IoError,
                "Runner tree termination failed",
                "runner_termination_failed",
            ));
        }
    }
    let members = crate::pid_signal::tree_members(target)?;
    if members.is_empty() {
        return Ok(());
    }
    if let Some(expected) = expected_start {
        match crate::process_identity::query_process_start_time(pid) {
            Some(actual)
                if crate::process_identity::compare_start_times(expected, actual, None)
                    == StartComparison::Other =>
            {
                return Err(error(
                    ErrorCode::Conflict,
                    "Runner process identity mismatch",
                    "runner_identity_mismatch",
                ));
            }
            Some(actual)
                if crate::process_identity::process_start_times_match(expected, actual, None) => {}
            Some(_) => {
                return Err(error(
                    ErrorCode::Conflict,
                    "Runner process identity unconfirmed before termination",
                    "runner_identity_unconfirmed",
                ));
            }
            None => match std::fs::metadata(format!("/proc/{pid}")) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                _ => {
                    return Err(error(
                        ErrorCode::Conflict,
                        "Runner process identity unconfirmed before termination",
                        "runner_identity_unconfirmed",
                    ));
                }
            },
        }
    }
    // Keep the same ownership boundary for both stages. The original
    // members remain targets even when the first signal reparented them.
    let mut owned = Vec::new();
    for member in &members {
        if !member_must_live(member.pid(), own) && pid_owned_by_euid(member.pid(), euid)? {
            owned.push(*member);
        }
    }
    crate::pid_signal::wait_turn_stop(&owned, end)?;
    let mut targets = std::collections::BTreeSet::new();
    let mut failure = None;
    let mut kill_owned = |member: &crate::proc_ref::ProcRef| {
        let pid = member.pid();
        if member_must_live(pid, own) {
            return;
        }
        if targets.contains(&pid) {
            return;
        }
        match pid_owned_by_euid(pid, euid) {
            Ok(true) => {
                targets.insert(pid);
                if let Err(err) = crate::pid_signal::signal_process(member, true)
                    && failure.is_none()
                {
                    failure = Some(err);
                }
            }
            Ok(false) => {}
            Err(err) => {
                if failure.is_none() {
                    failure = Some(err);
                }
            }
        }
    };
    // Kill root first to prevent further forking, then all snapshotted descendants.
    kill_owned(target);
    for member in members.iter().rev() {
        if member.pid() != pid {
            kill_owned(member);
        }
    }
    // Re-scan once for any child forked just before root received SIGKILL.
    if let Ok(extra) = crate::pid_signal::tree_members(target) {
        for member in extra.iter().rev() {
            kill_owned(member);
        }
    }
    if failure.is_some() {
        return Err(error(
            ErrorCode::IoError,
            "Runner tree termination failed",
            "runner_termination_failed",
        ));
    }
    loop {
        let all_done = targets.iter().all(|&member| {
            !crate::process_identity::process_exists(member)
                || crate::pid_signal::process_zombie(member).unwrap_or(false)
        });
        if all_done {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(deadline_error());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(not(target_os = "linux"))]
fn native_issue_for(
    _pid: u32,
    _expected_start: Option<SystemTime>,
    _end: Instant,
) -> Result<(), WeftonError> {
    Err(unavailable())
}

fn identity_with(
    pid: u32,
    end: Instant,
    observe: &dyn Fn(u32, Instant) -> Result<Observation, WeftonError>,
) -> Result<Option<SystemTime>, WeftonError> {
    match observe(pid, end)? {
        Observation::Present(Some(start)) => Ok(Some(start)),
        Observation::Gone => Ok(None),
        Observation::Present(None) | Observation::Unknown => Err(error(
            ErrorCode::IoError,
            "Runner process identity unavailable",
            "runner_identity_unavailable",
        )),
    }
}

fn terminate_with(
    pid: u32,
    expected: Option<SystemTime>,
    policy: RunnerTerminationPolicy,
    end: Instant,
    observe: &dyn Fn(u32, Instant) -> Result<Observation, WeftonError>,
    now: &dyn Fn() -> Instant,
    issue: &dyn Fn(u32) -> Result<(), WeftonError>,
) -> Result<RunnerTerminationOutcome, WeftonError> {
    use RunnerTerminationOutcome::*;
    let observation = observe(pid, end)?;
    if now() >= end {
        return Err(deadline_error());
    }
    match (observation, expected) {
        (Observation::Gone, _) => return Ok(AlreadyGone),
        (Observation::Present(Some(actual)), Some(expected))
            if crate::process_identity::compare_start_times(expected, actual, None)
                == StartComparison::Other =>
        {
            return Ok(IdentityMismatch);
        }
        // A record that only might name this process gets no signal, forced
        // or not.
        (Observation::Present(Some(actual)), Some(expected))
            if !crate::process_identity::process_start_times_match(expected, actual, None) =>
        {
            return Ok(IdentityUnconfirmed);
        }
        (Observation::Present(Some(_)), Some(_)) => {}
        _ if policy == RunnerTerminationPolicy::RequireConfirmed => return Ok(IdentityUnconfirmed),
        _ => {}
    }
    issue(pid)?;
    if now() >= end {
        return Err(deadline_error());
    }
    Ok(Terminated)
}

fn checked_identity(
    pid: u32,
    timeout: Duration,
    observe: &dyn Fn(u32, Instant) -> Result<Observation, WeftonError>,
) -> Result<Option<SystemTime>, WeftonError> {
    identity_with(pid, deadline(pid, timeout)?, observe)
}

#[cfg(test)]
fn checked_termination(
    pid: u32,
    expected: Option<SystemTime>,
    policy: RunnerTerminationPolicy,
    timeout: Duration,
    observe: &dyn Fn(u32, Instant) -> Result<Observation, WeftonError>,
    now: &dyn Fn() -> Instant,
    issue: &dyn Fn(u32) -> Result<(), WeftonError>,
) -> Result<RunnerTerminationOutcome, WeftonError> {
    terminate_with(
        pid,
        expected,
        policy,
        deadline(pid, timeout)?,
        observe,
        now,
        issue,
    )
}

impl RunnerHostPort for NativeRunnerHost {
    fn compare_start(&self, recorded_ms: u64, current_ms: u64) -> Option<StartComparison> {
        let at = |ms| std::time::UNIX_EPOCH.checked_add(Duration::from_millis(ms));
        let (recorded, current) = (at(recorded_ms)?, at(current_ms)?);
        crate::start_identity::is_identity(current)
            .then(|| crate::process_identity::compare_start_times(recorded, current, None))
    }

    fn daemon_spawn_request(
        &self,
        project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        if !text_ok(project_id) {
            return Err(error(
                ErrorCode::InvalidInput,
                "Invalid runner host input",
                "runner_host_input_invalid",
            ));
        }
        let profile = self
            .launch
            .as_ref()
            .filter(|p| p.project_id == project_id)
            .ok_or_else(|| {
                error(
                    ErrorCode::NotFound,
                    "Runner launch profile unavailable",
                    "runner_profile_missing",
                )
            })?;
        let command = profile.executable.to_str().ok_or_else(|| {
            error(
                ErrorCode::InvalidInput,
                "Invalid runner launch profile",
                "runner_profile_invalid",
            )
        })?;
        let root = profile.data_root.to_str().ok_or_else(|| {
            error(
                ErrorCode::InvalidInput,
                "Invalid runner launch profile",
                "runner_profile_invalid",
            )
        })?;
        let mut argv: Vec<String> = [
            "runner",
            "start",
            "--no-restart",
            "--daemon",
            "--project",
            project_id,
            "--actor",
            &profile.actor,
            "--interval",
            &seconds(profile.interval),
            "--data-dir",
            root,
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        if profile.paused {
            argv.push("--paused".to_string());
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Ok(wefton_execution_ports::process::ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls {
                stdio_null: true,
                ..Default::default()
            },
            command: command.to_string(),
            argv,
            cwd: profile.cwd.clone(),
            environment: profile.environment.clone(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: format!(
                    "runner-spawn-{}",
                    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                ),
                phase: "spawn".to_string(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        })
    }

    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(std::process::id())
    }

    fn owner_start_identity(&self, pid: u32) -> Result<Option<String>, WeftonError> {
        if pid == 0 {
            return Err(error(
                ErrorCode::InvalidInput,
                "Invalid runner host input",
                "runner_host_input_invalid",
            ));
        }
        Ok(crate::owner_process::start_identity(pid))
    }

    fn process_start_identity(
        &self,
        pid: u32,
        timeout: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        checked_identity(pid, timeout, &native_observe)
    }

    #[cfg(target_os = "linux")]
    fn route_process_start_identity(
        &self,
        pid: u32,
        timeout: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        checked_identity(pid, timeout, &|pid, end| {
            observe_process(
                end,
                move || match crate::process_identity::route_process_start(pid) {
                    Ok(Some(start)) => Observation::Present(Some(start)),
                    Ok(None) => Observation::Gone,
                    Err(_) => Observation::Unknown,
                },
            )
        })
    }

    fn validate_termination_target(&self, pid: u32) -> Result<(), WeftonError> {
        #[cfg(target_os = "linux")]
        validate_termination_target(pid)?;
        let _ = pid;
        Ok(())
    }

    fn hold_install_shared(
        &self,
        data_dir: &std::path::Path,
        runtime: &str,
        install: &str,
    ) -> Option<Box<dyn InstallSharedHold>> {
        // Held for its close: dropping frees the install's shared lock.
        struct Hold(#[allow(dead_code)] wefton_host_state::run_locks::RunLock);
        impl InstallSharedHold for Hold {}
        // Opportunistic, never waited: wherever the lock cannot be taken
        // (busy, unsupported, unusable folder) the round tidy cannot take
        // its exclusive either, so the rows are safe without the hold.
        wefton_host_state::run_locks::take_shared(
            data_dir,
            &wefton_host_state::run_locks::run_key(runtime, install),
            Duration::ZERO,
        )
        .ok()
        .map(|held| Box::new(Hold(held)) as Box<dyn InstallSharedHold>)
    }

    fn terminate_tree(
        &self,
        pid: u32,
        expected_start: Option<SystemTime>,
        policy: RunnerTerminationPolicy,
        timeout: Duration,
    ) -> Result<RunnerTerminationOutcome, WeftonError> {
        let end = deadline(pid, timeout)?;
        terminate_with(
            pid,
            expected_start,
            policy,
            end,
            &native_observe,
            &Instant::now,
            &|target| {
                // The one boundary check first; then on Linux the core
                // speaks ProcRef (a number gone since the observation
                // needs no signal), while other platforms run their own
                // call unchanged, Unsupported included.
                if crate::pid_signal::boundary_refused(target) {
                    return Err(invalid());
                }
                #[cfg(target_os = "linux")]
                {
                    match crate::proc_ref::ProcRef::adopt_current(target) {
                        crate::proc_ref::AdoptResult::Live(pinned) => {
                            native_issue_for(&pinned, expected_start, end)
                        }
                        crate::proc_ref::AdoptResult::Gone => Ok(()),
                        crate::proc_ref::AdoptResult::Refused => Err(invalid()),
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    native_issue_for(target, expected_start, end)
                }
            },
        )
    }

    #[cfg(target_os = "linux")]
    fn acquire_runner_start(
        &self,
    ) -> Result<Box<dyn wefton_execution_ports::runner_host::RunnerStartGuard>, WeftonError> {
        struct FileStartGuard {
            _lock: crate::runner_unit::RunnerStartLock,
        }
        impl wefton_execution_ports::runner_host::RunnerStartGuard for FileStartGuard {}
        let Some(profile) = self.launch.as_ref() else {
            return Ok(Box::new(
                wefton_execution_ports::runner_host::NoRunnerStartGuard,
            ));
        };
        Ok(Box::new(FileStartGuard {
            _lock: crate::runner_unit::acquire_runner_start_lock(&profile.data_root)?,
        }))
    }

    #[cfg(target_os = "linux")]
    fn start_runner_unit(
        &self,
        project_id: &str,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<Option<wefton_execution_ports::runner_host::RunnerUnitStart>, WeftonError> {
        let Some(profile) = self.launch.as_ref().filter(|p| p.project_id == project_id) else {
            return Ok(None);
        };
        crate::runner_unit::start_runner_unit(&profile.data_root, project_id, request)
    }

    #[cfg(target_os = "linux")]
    fn stop_runner_unit(&self, project_id: &str) -> Result<bool, WeftonError> {
        let Some(profile) = self.launch.as_ref().filter(|p| p.project_id == project_id) else {
            return Ok(false);
        };
        crate::runner_unit::stop_runner_unit(&profile.data_root, project_id)
    }

    #[cfg(target_os = "linux")]
    fn runner_unit_status(
        &self,
        project_id: &str,
    ) -> Option<wefton_execution_ports::runner_host::RunnerUnitStatus> {
        let profile = self
            .launch
            .as_ref()
            .filter(|p| p.project_id == project_id)?;
        crate::runner_unit::query_runner_unit(&profile.data_root, project_id)
    }

    #[cfg(target_os = "linux")]
    fn running_in_runner_unit(&self) -> bool {
        std::env::var_os(crate::runner_unit::RUNNER_UNIT_ENV).is_some_and(|v| !v.is_empty())
    }
}

#[cfg(test)]
#[rustfmt::skip]
mod native_tests {
    use super::*;
    use std::cell::Cell;
    use RunnerTerminationOutcome::*;
    use RunnerTerminationPolicy::*;

    #[test]
    fn runner_disconnected_observation() {
        let end = Instant::now() + Duration::from_secs(10);
        let now = || end - Duration::from_secs(1);
        let observe = |_, deadline| observe_with(deadline, now, || { let (tx, rx) = std::sync::mpsc::sync_channel(1); drop(tx); Some(rx) }, receive_observation);
        let kills = Cell::new(0);
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        assert!(identity_with(1, end, &observe).is_err());
        assert_eq!(terminate_with(1, None, RequireConfirmed, end, &observe, &now, &issue), Ok(IdentityUnconfirmed));
        assert_eq!(kills.get(), 0);
    }

    #[test]
    fn runner_observation_worker_budget() {
        let end = Instant::now() + Duration::from_secs(1);
        let clock = Cell::new(end - Duration::from_millis(1));
        let receives = Cell::new(0);
        let observe = |_, deadline| observe_with(deadline, || clock.get(), || { clock.set(end); Some(()) }, |(), _| { receives.set(receives.get() + 1); Ok(Observation::Unknown) });
        assert_eq!(identity_with(1, end, &observe), Err(whole(ErrorCode::IoError, "Runner host deadline exceeded", "deadline")));
        assert_eq!(receives.get(), 0);
        clock.set(end - Duration::from_millis(1));
        let failed = |_, deadline| observe_with(deadline, || clock.get(), || None::<()>, |(), _| { receives.set(receives.get() + 1); Ok(Observation::Unknown) });
        assert!(identity_with(1, end, &failed).is_err());
        assert_eq!(receives.get(), 0);
    }

    #[test]
    fn install_hold_blocks_the_exclusive_while_it_lives() {
        let dir = tempfile::tempdir().unwrap();
        let host = native_runner_host(None).unwrap();
        let hold = host.hold_install_shared(dir.path(), "openai.codex", "host-fixture");
        #[cfg(target_os = "linux")]
        {
            let hold = hold.expect("the launch holds its install");
            let key = wefton_host_state::run_locks::run_key("openai.codex", "host-fixture");
            // The round tidy takes this exclusive: while the launch runs it is busy.
            assert!(matches!(
                wefton_host_state::run_locks::take_exclusive(dir.path(), &key),
                Err(wefton_host_state::run_locks::TakeError::Busy)
            ));
            drop(hold);
            // Freed with the hold: the tidy goes through at once.
            wefton_host_state::run_locks::take_exclusive(dir.path(), &key)
                .expect("free at once after the launch");
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(hold.is_none());
        }
    }

    #[test]
    fn runner_native_deadline() {
        let end = Instant::now();
        let expired = |_, _| Err(deadline_error());
        assert_eq!(identity_with(1, end, &expired), Err(deadline_error()));
        let kills = Cell::new(0);
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        assert_eq!(terminate_with(1, None, ForceUnconfirmedAudited, end, &|_, _| Ok(Observation::Unknown), &|| end, &issue), Err(deadline_error()));
        assert_eq!(kills.get(), 0);
    }

    #[test]
    fn runner_identity_unavailable() {
        assert!(identity_with(1, Instant::now(), &|_, _| Ok(Observation::Unknown)).is_err());
    }

    #[test]
    fn crprocess_03_unknown() {
        let end = Instant::now() + Duration::from_secs(10);
        let now = || end - Duration::from_secs(1);
        let missing_worker = |_, deadline| {
            observe_with(deadline, now, || None::<()>, |(), _| Ok(Observation::Unknown))
        };
        let disconnected = |_, deadline| {
            observe_with(
                deadline,
                now,
                || {
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    drop(tx);
                    Some(rx)
                },
                receive_observation,
            )
        };
        assert_eq!(
            checked_identity(1, Duration::from_secs(1), &|_, _| Ok(Observation::Gone)),
            Ok(None)
        );
        for (label, probe) in [
            ("missing_worker", &missing_worker as &dyn Fn(u32, Instant) -> Result<Observation, WeftonError>),
            ("disconnected", &disconnected),
            ("unreadable_present", &|_, _| Ok(Observation::Present(None))),
            ("unknown", &|_, _| Ok(Observation::Unknown)),
        ] {
            let err = checked_identity(1, Duration::from_secs(1), probe)
                .expect_err(&format!("{label} must fail instead of returning Ok(None)"));
            assert_eq!(err.code, ErrorCode::IoError, "{label}");
        }
    }

    #[test]
    fn runner_termination_cases() {
        let end = Instant::now() + Duration::from_secs(10);
        let now = || end - Duration::from_secs(1);
        let kills = Cell::new(0);
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        let actual = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let present = |_, _| Ok(Observation::Present(Some(actual)));
        for policy in [RequireConfirmed, ForceUnconfirmedAudited] {
            assert_eq!(terminate_with(1, Some(SystemTime::UNIX_EPOCH), policy, end, &present, &now, &issue), Ok(IdentityMismatch));
        }
        assert_eq!(terminate_with(1, None, RequireConfirmed, end, &present, &now, &issue), Ok(IdentityUnconfirmed));
        assert_eq!(terminate_with(1, Some(actual), RequireConfirmed, end, &|_, _| Ok(Observation::Unknown), &now, &issue), Ok(IdentityUnconfirmed));
        assert_eq!(terminate_with(1, None, RequireConfirmed, end, &|_, _| Ok(Observation::Gone), &now, &issue), Ok(AlreadyGone));
        assert_eq!(kills.get(), 0);
        assert_eq!(terminate_with(1, Some(actual), RequireConfirmed, end, &present, &now, &|_| Err(unavailable())), Err(error(ErrorCode::Unsupported, "Runner tree termination unavailable", "runner_termination_unavailable")));
        assert_eq!(kills.get(), 0);
        let failed = |_| { kills.set(kills.get() + 1); Err(error(ErrorCode::IoError, "Runner tree termination failed", "runner_termination_failed")) };
        assert_eq!(terminate_with(1, Some(actual), RequireConfirmed, end, &present, &now, &failed), Err(error(ErrorCode::IoError, "Runner tree termination failed", "runner_termination_failed")));
        assert_eq!(kills.get(), 1);
        assert_eq!(terminate_with(1, Some(actual), RequireConfirmed, end, &present, &now, &issue), Ok(Terminated));
        assert_eq!(kills.get(), 2);
    }

    fn whole(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
        WeftonError { code, message: message.into(), details: [("reason".into(), JsonValue::String(reason.into()))].into() }
    }

    #[test]
    fn runner_deadline_whole_value() {
        let end = Instant::now();
        let expected = whole(ErrorCode::IoError, "Runner host deadline exceeded", "deadline");
        let expired = |_, _| Err(deadline_error());
        assert_eq!(identity_with(1, end, &expired), Err(expected.clone()));
        let kills = Cell::new(0);
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        assert_eq!(terminate_with(1, None, ForceUnconfirmedAudited, end, &expired, &|| end, &issue), Err(expected));
        assert_eq!(kills.get(), 0);
    }

    #[test]
    fn runner_identity_mismatch() {
        let end = Instant::now() + Duration::from_secs(10);
        let kills = Cell::new(0);
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        let actual = SystemTime::UNIX_EPOCH + Duration::from_millis(2001);
        for policy in [RequireConfirmed, ForceUnconfirmedAudited] {
            assert_eq!(terminate_with(1, Some(SystemTime::UNIX_EPOCH), policy, end, &|_, _| Ok(Observation::Present(Some(actual))), &|| end - Duration::from_secs(1), &issue), Ok(IdentityMismatch));
        }
        assert_eq!(kills.get(), 0);
    }

    #[test]
    fn runner_identity_unconfirmed() {
        let end = Instant::now() + Duration::from_secs(10);
        let kills = Cell::new(0);
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        for (observation, expected) in [(Observation::Unknown, Some(SystemTime::UNIX_EPOCH)), (Observation::Present(None), Some(SystemTime::UNIX_EPOCH)), (Observation::Present(Some(SystemTime::UNIX_EPOCH)), None)] {
            assert_eq!(terminate_with(1, expected, RequireConfirmed, end, &|_, _| Ok(observation), &|| end - Duration::from_secs(1), &issue), Ok(IdentityUnconfirmed));
        }
        assert_eq!(kills.get(), 0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_record_that_only_might_name_it_is_never_signalled() {
        let pid = std::process::id();
        let current = crate::process_identity::query_process_start_time(pid).unwrap();
        // What an earlier program wrote, five seconds of clock correction ago.
        let btime: u64 = std::fs::read_to_string("/proc/stat").unwrap().lines().find_map(|l| l.strip_prefix("btime ")).unwrap().parse().unwrap();
        let ticks: u64 = std::fs::read_to_string("/proc/self/stat").unwrap().rsplit(')').next().unwrap().split_whitespace().nth(19).unwrap().parse().unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_millis((btime + 5) * 1000 + ticks * 10);
        let end = Instant::now() + Duration::from_secs(10);
        let kills = Cell::new(0);
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        for policy in [RequireConfirmed, ForceUnconfirmedAudited] {
            assert_eq!(terminate_with(pid, Some(old), policy, end, &|_, _| Ok(Observation::Present(Some(current))), &|| end - Duration::from_secs(1), &issue), Ok(IdentityUnconfirmed));
        }
        assert_eq!(kills.get(), 0);
    }

    #[test]
    fn runner_already_gone() {
        let end = Instant::now() + Duration::from_secs(10);
        let kills = Cell::new(0);
        assert_eq!(terminate_with(1, None, RequireConfirmed, end, &|_, _| Ok(Observation::Gone), &|| end - Duration::from_secs(1), &|_| { kills.set(kills.get() + 1); Ok(()) }), Ok(AlreadyGone));
        assert_eq!(kills.get(), 0);
    }

    #[test]
    fn runner_termination_capability() {
        let end = Instant::now() + Duration::from_secs(10);
        let kills = Cell::new(0);
        assert_eq!(terminate_with(1, None, ForceUnconfirmedAudited, end, &|_, _| Ok(Observation::Unknown), &|| end - Duration::from_secs(1), &|_| Err(unavailable())), Err(whole(ErrorCode::Unsupported, "Runner tree termination unavailable", "runner_termination_unavailable")));
        assert_eq!(kills.get(), 0);
    }

    #[test]
    fn runner_termination_failure() {
        let end = Instant::now() + Duration::from_secs(10);
        let kills = Cell::new(0);
        let failure = whole(ErrorCode::IoError, "Runner tree termination failed", "runner_termination_failed");
        assert_eq!(terminate_with(1, None, ForceUnconfirmedAudited, end, &|_, _| Ok(Observation::Unknown), &|| end - Duration::from_secs(1), &|_| { kills.set(kills.get() + 1); Err(whole(ErrorCode::IoError, "Runner tree termination failed", "runner_termination_failed")) }), Err(failure));
        assert_eq!(kills.get(), 1);
    }

    #[test]
    fn runner_termination_issued() {
        let end = Instant::now() + Duration::from_secs(10);
        let kills = Cell::new(0);
        let surviving_descendants = Cell::new(2);
        assert_eq!(terminate_with(1, None, ForceUnconfirmedAudited, end, &|_, _| Ok(Observation::Unknown), &|| end - Duration::from_secs(1), &|_| { kills.set(kills.get() + 1); Ok(()) }), Ok(Terminated));
        assert_eq!(kills.get(), 1);
        assert_eq!(surviving_descendants.get(), 2);
    }

    #[test]
    fn runner_request_shape_has_no_effects() {
        let observations = Cell::new(0);
        let kills = Cell::new(0);
        let observe = |_, _| { observations.set(observations.get() + 1); Ok(Observation::Unknown) };
        let issue = |_| { kills.set(kills.get() + 1); Ok(()) };
        let expected = whole(ErrorCode::InvalidInput, "Invalid runner host input", "runner_host_input_invalid");
        for (pid, timeout) in [(0, Duration::from_secs(1)), (1, Duration::ZERO), (1, Duration::MAX)] {
            assert_eq!(checked_identity(pid, timeout, &observe), Err(expected.clone()));
            assert_eq!(checked_termination(pid, None, RequireConfirmed, timeout, &observe, &Instant::now, &issue), Err(expected.clone()));
        }
        assert_eq!(observations.get(), 0);
        assert_eq!(kills.get(), 0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn our_parent_must_live_but_we_are_not_our_own_ancestor() {
        let own = std::process::id();
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let ppid: u32 = stat
            .rsplit(')')
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        assert!(ppid >= 1 && ppid != own);
        // Adopted by init, the walk cannot name our parent; the production
        // spare below (`member_must_live(1, own)`) still covers that case.
        if ppid > 1 {
            assert!(super::is_ancestor(ppid, own));
        }
        assert!(!super::is_ancestor(own, own));
        assert!(super::member_must_live(ppid, own));
        assert!(super::member_must_live(own, own));
        assert!(super::member_must_live(1, own));
        // A stranger must not be spared: the stop still ends its tree.
        assert!(!super::member_must_live(u32::MAX, own));
    }

}
