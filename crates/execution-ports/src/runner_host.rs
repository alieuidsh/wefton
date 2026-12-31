#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerTerminationPolicy {
    RequireConfirmed,
    ForceUnconfirmedAudited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerTerminationOutcome {
    Terminated,
    AlreadyGone,
    IdentityMismatch,
    IdentityUnconfirmed,
}

/// How a recorded start identity (milliseconds) compares with the one the
/// process of that number has now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartComparison {
    /// The recorded process.
    Same,
    /// A record of an earlier form after a corrected clock: call it living,
    /// but it is no proof for a signal.
    Possible,
    /// Another process.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerUnitStart {
    pub unit: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerUnitStatus {
    pub unit: String,
    pub active_state: String,
    pub sub_state: String,
    pub result: String,
    pub main_pid: u32,
    pub n_restarts: u32,
    pub exit_timestamp: Option<String>,
    pub kill_mode: Option<String>,
}

/// Held across one runner start (look, decide, stop the stale unit, spawn,
/// wait for the claim), so two starters never interleave. Dropping releases.
/// Never sent across threads: it lives on the starter's stack.
pub trait RunnerStartGuard {}

/// Hosts without units need no serialization: every start holds this no-op.
#[derive(Debug, Default)]
pub struct NoRunnerStartGuard;

impl RunnerStartGuard for NoRunnerStartGuard {}

/// An install's shared run lock, held: while this lives, no round
/// tidy reaps the install's run-use rows. Dropping frees the hold.
pub trait InstallSharedHold: Send {}

pub trait RunnerHostPort: Send + Sync {
    /// `None` where the host has no rule of its own for these values; the
    /// caller then compares them itself.
    fn compare_start(&self, _recorded_ms: u64, _current_ms: u64) -> Option<StartComparison> {
        None
    }
    /// One start lock for the data folder, waited out bounded. A second
    /// starter blocks here until the first is done, then sees its holder.
    fn acquire_runner_start(
        &self,
    ) -> Result<Box<dyn RunnerStartGuard>, wefton_foundation::core_error::WeftonError> {
        Ok(Box::new(NoRunnerStartGuard))
    }
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<crate::process::ProcessSpawnRequest, wefton_foundation::core_error::WeftonError>;
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError>;
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError>;
    /// The birth identity of a process that can still own a delivery.
    /// A terminated process may still have a PID until its parent reaps it.
    fn route_process_start_identity(
        &self,
        pid: u32,
        timeout: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> {
        self.process_start_identity(pid, timeout)
    }
    fn owner_start_identity(
        &self,
        _pid: u32,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "owner process start identity is unavailable / 擁有者處理程序啟動識別無法使用"
                .into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "owner_start_identity_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
    fn validate_termination_target(
        &self,
        _pid: u32,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: crate::runner_host::RunnerTerminationPolicy,
        _timeout: std::time::Duration,
    ) -> Result<
        crate::runner_host::RunnerTerminationOutcome,
        wefton_foundation::core_error::WeftonError,
    >;
    /// Start the project's runner daemon as a systemd user unit when a user
    /// manager is available. Returns `Ok(None)` when no user manager is
    /// available so the caller can fall back to a detached child.
    fn start_runner_unit(
        &self,
        _project_id: &str,
        _request: &crate::process::ProcessSpawnRequest,
    ) -> Result<Option<RunnerUnitStart>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    /// Stop and reset the project's runner systemd user unit, if one exists.
    /// Returns `Ok(true)` when a user manager handled a loaded unit.
    fn stop_runner_unit(
        &self,
        _project_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }
    /// Read the state of the project's runner systemd user unit, if loaded.
    fn runner_unit_status(&self, _project_id: &str) -> Option<RunnerUnitStatus> {
        None
    }
    /// True when the current process was started inside its project's systemd
    /// runner user unit (`WEFTON_RUNNER_UNIT` is set).
    fn running_in_runner_unit(&self) -> bool {
        false
    }
    /// Hold the install's shared run lock for a launch in flight: the
    /// granted row stays from the grant to the spawn, while the slow
    /// steps (probes, bind) run. `None` where the host holds nothing
    /// (fakes, or a lock that cannot be taken): the launch then behaves
    /// as without the hold.
    fn hold_install_shared(
        &self,
        _data_dir: &std::path::Path,
        _runtime: &str,
        _install: &str,
    ) -> Option<Box<dyn crate::runner_host::InstallSharedHold>> {
        None
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct RunnerLaunchSnapshot {
    pub executable: std::path::PathBuf,
    pub cwd: std::path::PathBuf,
    pub environment: wefton_contracts::child_env::ChildEnvironment,
    pub data_root: std::path::PathBuf,
    pub project_id: String,
    pub actor: String,
    pub interval: std::time::Duration,
    pub paused: bool,
}

impl std::fmt::Debug for RunnerLaunchSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RunnerLaunchSnapshot { [REDACTED] }")
    }
}
