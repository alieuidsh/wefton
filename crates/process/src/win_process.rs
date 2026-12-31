#[cfg(windows)]
pub(crate) mod identity;
#[cfg_attr(not(windows), allow(dead_code))]
mod mapping;
#[doc(hidden)]
pub use mapping::{quote_windows_arg, serialize_windows_command};
#[cfg_attr(not(windows), allow(dead_code))]
mod restricted;
#[cfg_attr(not(windows), allow(dead_code))]
mod window_acl;
pub use restricted::{RestrictedTokenPlan, TokenField, WindowEntryLedger};
#[cfg(windows)]
#[path = "win_process/teardown.rs"]
mod teardown;
#[cfg(all(windows, feature = "test-runtime"))]
#[path = "win_process/test_boundary.rs"]
mod test_boundary;
#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
pub(crate) use windows_impl::{
    begin_terminate_job, job_members, query_job_once, terminate_timeout,
};

pub struct JobObject {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
    #[cfg(windows)]
    teardown: JobTeardown,
}

#[cfg(windows)]
enum JobTeardown {
    UnboundOwner,
    BoundOwner(u128),
    Duplicate,
}

impl JobObject {
    #[cfg(windows)]
    pub fn member_pids(&self) -> Result<Vec<u32>, wefton_foundation::core_error::WeftonError> {
        windows_impl::job_members(self)
    }
}

impl std::fmt::Debug for JobObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JobObject(..)")
    }
}

// SAFETY: an owned kernel job handle; Win32 job calls are safe from any thread and
#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Send for JobObject {}

pub struct OwnedProcessHandle {
    #[cfg(windows)]
    state: windows_impl::ProcessState,
}

// SAFETY: an owned kernel process handle plus mutex-guarded stream readers; the

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Send for OwnedProcessHandle {}
#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Sync for OwnedProcessHandle {}

impl std::fmt::Debug for OwnedProcessHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OwnedProcessHandle(..)")
    }
}

pub struct WaitHandle {
    #[cfg(windows)]
    pub(crate) handle: windows::Win32::Foundation::HANDLE,
}

impl std::fmt::Debug for WaitHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WaitHandle(..)")
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Send for WaitHandle {}

impl WaitHandle {
    pub fn signaled(&self, _timeout: std::time::Duration) -> bool {
        #[cfg(windows)]
        {
            windows_impl::wait_handle_signaled(self, _timeout)
        }
        #[cfg(not(windows))]
        {
            let _ = (_timeout, self);
            false
        }
    }
}

/// Refuses with `caller_in_space` when this process runs inside an agent space (a restricted,
/// AppContainer or below-medium-integrity token). Every other platform has no such space here.
pub fn refuse_caller_in_space() -> Result<(), wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::restricted_token::check_caller_outside_space()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

pub fn open_process_wait_handle(
    _pid: u32,
) -> Result<crate::win_process::WaitHandle, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::open_process_wait_handle(_pid)
    }
    #[cfg(not(windows))]
    {
        let _ = _pid;
        Err(mapping::windows_only("open_process_wait_handle"))
    }
}

pub fn owned_process_creation_time(
    _process: &crate::win_process::OwnedProcessHandle,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::owned_process_creation_time(_process)
    }
    #[cfg(not(windows))]
    {
        let _ = _process;
        Err(mapping::windows_only("owned_process_creation_time"))
    }
}

pub fn process_creation_time(
    _pid: u32,
) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::process_creation_time(_pid)
    }
    #[cfg(not(windows))]
    {
        let _ = _pid;
        Err(mapping::windows_only("process_creation_time"))
    }
}

pub fn process_priority_class_by_pid(
    _pid: u32,
) -> Result<u32, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::process_priority_class_by_pid(_pid)
    }
    #[cfg(not(windows))]
    {
        let _ = _pid;
        Err(mapping::windows_only("process_priority_class"))
    }
}

pub fn process_has_visible_window(
    _pid: u32,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::process_has_visible_window(_pid)
    }
    #[cfg(not(windows))]
    {
        let _ = _pid;
        Err(mapping::windows_only("process_has_visible_window"))
    }
}

pub fn child_processes(
    _ppid: u32,
) -> Result<Vec<(u32, String)>, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::child_processes(_ppid)
    }
    #[cfg(not(windows))]
    {
        let _ = _ppid;
        Err(mapping::windows_only("child_processes"))
    }
}

impl OwnedProcessHandle {
    pub fn take_stdin(&self) -> Option<std::fs::File> {
        #[cfg(windows)]
        {
            self.state
                .stdin
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
        }
        #[cfg(not(windows))]
        {
            let _ = self;
            None
        }
    }

    pub fn take_stdout(&self) -> Option<std::fs::File> {
        #[cfg(windows)]
        {
            self.state
                .stdout
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
        }
        #[cfg(not(windows))]
        {
            let _ = self;
            None
        }
    }

    pub fn take_stderr(&self) -> Option<std::fs::File> {
        #[cfg(windows)]
        {
            self.state.stderr.lock().ok()?.take()
        }
        #[cfg(not(windows))]
        {
            let _ = self;
            None
        }
    }
}

pub fn create_job()
-> Result<crate::win_process::JobObject, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        create_job_with_limits(&JobLimits::retained_defaults())
    }
    #[cfg(not(windows))]
    {
        Err(mapping::windows_only("create_job"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobLimits {
    pub max_active_processes: u32,
    pub job_memory_bytes: u64,
    pub cpu_rate_basis_points: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobSnapshot {
    pub limits: JobLimits,
    pub active_processes: u32,
    pub peak_job_memory_bytes: u64,
    pub kill_on_close: bool,
    pub(crate) nfr_flags_verified: bool,
}

pub fn job_snapshot(
    _job: &crate::win_process::JobObject,
) -> Result<crate::win_process::JobSnapshot, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::job_snapshot(_job)
    }
    #[cfg(not(windows))]
    {
        let _ = _job;
        Err(mapping::windows_only("job_snapshot"))
    }
}

pub fn spawn_deadline_expired(
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
    elapsed: std::time::Duration,
    now: std::time::SystemTime,
) -> bool {
    mapping::spawn_expired(deadline, elapsed, now)
}

impl JobLimits {
    pub const WORKER_MEMORY_BYTES: u64 = 6 * 1024 * 1024 * 1024;
    pub const REVIEWER_MEMORY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
    pub const MEMORY_CEILING_BYTES: u64 = 32 * 1024 * 1024 * 1024;
    pub const MEMORY_FLOOR_BYTES: u64 = 256 * 1024 * 1024;
    pub const fn retained_defaults() -> Self {
        Self {
            max_active_processes: 32,
            job_memory_bytes: Self::WORKER_MEMORY_BYTES,
            cpu_rate_basis_points: 1250,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let ceiling = Self::retained_defaults();
        if self.max_active_processes == 0
            || self.max_active_processes > ceiling.max_active_processes
            || self.job_memory_bytes < Self::MEMORY_FLOOR_BYTES
            || self.job_memory_bytes > Self::MEMORY_CEILING_BYTES
            || self.cpu_rate_basis_points == 0
            || self.cpu_rate_basis_points > ceiling.cpu_rate_basis_points
        {
            return Err(mapping::job_error(
                "invalid_job_limits",
                "job limits must be nonzero and within the Windows background ceilings",
                None,
            ));
        }
        Ok(())
    }
}

pub fn job_oom_exceeded(peak_job_memory_bytes: u64, job_memory_bytes: u64) -> bool {
    job_memory_bytes > 0 && peak_job_memory_bytes >= job_memory_bytes
}

pub fn job_memory_for_role(role: &str) -> u64 {
    match role {
        "reviewer" | "dispatcher" | "integrator" => JobLimits::REVIEWER_MEMORY_BYTES,
        _ => JobLimits::WORKER_MEMORY_BYTES,
    }
}

pub fn create_job_with_limits(
    limits: &JobLimits,
) -> Result<crate::win_process::JobObject, wefton_foundation::core_error::WeftonError> {
    limits.validate()?;
    #[cfg(windows)]
    {
        windows_impl::create_job_capped(limits, false, None)
    }
    #[cfg(not(windows))]
    {
        let _ = limits;
        Err(mapping::windows_only("create_job_with_limits"))
    }
}

/// One job per restricted launch tree (spec 2.3): the retained limits plus kill-on-close, die on
/// unhandled exception, no breakaway and all eight UI restrictions.
pub fn create_restricted_job(
    limits: &JobLimits,
) -> Result<crate::win_process::JobObject, wefton_foundation::core_error::WeftonError> {
    limits.validate()?;
    #[cfg(windows)]
    {
        windows_impl::create_job_capped(limits, true, None)
    }
    #[cfg(not(windows))]
    {
        Err(mapping::windows_only("create_restricted_job"))
    }
}

#[cfg(windows)]
pub(crate) fn create_ref_writer_job(name: &str) -> std::io::Result<JobObject> {
    windows_impl::create_ref_writer_job(name).map_err(|error| std::io::Error::other(error.message))
}

#[cfg(windows)]
pub(crate) fn reopen_ref_writer_job(name: &str) -> std::io::Result<Option<JobObject>> {
    windows_impl::open_named_job(name)
}

/// A restricted job whose name reserves the host temp directory until the
/// Job and its processes are gone, including after an interrupted host.
#[cfg(windows)]
pub fn create_space_job(
    limits: &JobLimits,
    device: u64,
    inode: u64,
    agent: &str,
) -> Result<JobObject, wefton_foundation::core_error::WeftonError> {
    limits.validate()?;
    let key = wefton_foundation::sha256_hex(agent.to_ascii_lowercase().as_bytes());
    let name = format!(r"Global\WeftonScratch-{device:x}-{inode:x}-{key}");
    windows_impl::create_job_capped(limits, true, Some(&name))
}

#[derive(Debug, Clone, Copy)]
pub enum SpawnPolicy<'a> {
    NullStdin,
    Piped,
    AppContainer {
        sid: &'a [u8],
        piped: bool,
    },
    Restricted {
        plan: &'a RestrictedTokenPlan,
        ledger: &'a dyn WindowEntryLedger,
    },
}

fn spawn_with_policy(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    policy: SpawnPolicy<'_>,
    pinned: Option<&std::fs::File>,
) -> Result<SuspendedProcessHandle, wefton_foundation::core_error::WeftonError> {
    if !request.controls.is_none() {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "native spawn controls unavailable".into(),
            details: Default::default(),
        });
    }
    if let SpawnPolicy::AppContainer { sid, .. } = policy {
        mapping::validate_appcontainer_sid_bytes(sid)?;
    }
    #[cfg(windows)]
    {
        windows_impl::spawn_suspended_impl(job, request, policy, pinned)
            .map(|state| SuspendedProcessHandle { state })
    }
    #[cfg(not(windows))]
    {
        let _ = (job, pinned);
        let variant = match policy {
            SpawnPolicy::NullStdin => "spawn_in_job",
            SpawnPolicy::Piped => "spawn_in_job_piped",
            SpawnPolicy::AppContainer { piped: false, .. } => "spawn_in_job_with_appcontainer",
            SpawnPolicy::AppContainer { piped: true, .. } => "spawn_in_job_with_appcontainer_piped",
            SpawnPolicy::Restricted { .. } => "spawn_restricted_suspended",
        };
        Err(mapping::windows_only(variant))
    }
}

pub fn spawn_in_job(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
) -> Result<OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_with_policy(job, request, SpawnPolicy::NullStdin, None)?.resume()
}

#[cfg(windows)]
pub fn spawn_in_job_checked_null_stdin(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    pinned: &std::fs::File,
) -> Result<OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_with_policy(job, request, SpawnPolicy::NullStdin, Some(pinned))?.resume()
}

pub fn spawn_in_job_with_appcontainer(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    sid: &[u8],
) -> Result<OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_with_policy(
        job,
        request,
        SpawnPolicy::AppContainer { sid, piped: false },
        None,
    )?
    .resume()
}

pub fn terminate_process_identity(
    _pid: u32,
    _creation: u64,
    _deadline: std::time::Instant,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        identity::terminate_identity(_pid, _creation, _deadline)
    }
    #[cfg(not(windows))]
    {
        let _ = (_pid, _creation, _deadline);
        Err(mapping::windows_only("terminate_process_identity"))
    }
}

pub fn owned_process_creation(
    process: &crate::win_process::OwnedProcessHandle,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        identity::owned_creation(process)
    }
    #[cfg(not(windows))]
    {
        let _ = process;
        Err(mapping::windows_only("owned_process_creation"))
    }
}

#[cfg(windows)]
pub(crate) fn duplicate_for_wait(
    process: &crate::win_process::OwnedProcessHandle,
) -> Result<crate::win_process::OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    windows_impl::duplicate_for_wait(process)
}

pub fn spawn_in_job_piped(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
) -> Result<OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_in_job_checked(job, request, None)
}

pub fn spawn_in_job_with_appcontainer_piped(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    sid: &[u8],
) -> Result<OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_in_job_checked_appcontainer(job, request, sid, None)
}

#[cfg(windows)]
pub fn probe_nested_assignment(command: &str, budget: std::time::Duration) -> Result<(), String> {
    windows_impl::probe_nested_assignment(command, budget)
}

pub fn assign_to_job(
    _job: &crate::win_process::JobObject,
    _process: &crate::win_process::OwnedProcessHandle,
) -> Result<
    wefton_contracts::platform_tree_records::AssignmentStatus,
    wefton_foundation::core_error::WeftonError,
> {
    #[cfg(windows)]
    {
        windows_impl::assign_to_job(_job, _process)
    }
    #[cfg(not(windows))]
    {
        let _ = (_job, _process);
        Err(mapping::windows_only("assign_to_job"))
    }
}

pub fn duplicate_job(
    _job: &crate::win_process::JobObject,
) -> Result<crate::win_process::JobObject, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::duplicate_job(_job)
    }
    #[cfg(not(windows))]
    {
        let _ = _job;
        Err(mapping::windows_only("duplicate_job"))
    }
}

pub fn is_process_in_job(
    _job: &crate::win_process::JobObject,
    _process: &crate::win_process::OwnedProcessHandle,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::is_process_in_job(_job, _process)
    }
    #[cfg(not(windows))]
    {
        let _ = (_job, _process);
        Err(mapping::windows_only("is_process_in_job"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobVerification {
    ActiveProcesses(u32),
    VerificationUnavailable,
}

pub fn verify_job(
    _job: &crate::win_process::JobObject,
) -> Result<crate::win_process::JobVerification, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::verify_job(_job)
    }
    #[cfg(not(windows))]
    {
        let _ = _job;
        Err(mapping::windows_only("verify_job"))
    }
}

pub fn terminate_job(
    _job: &crate::win_process::JobObject,
    _deadline: std::time::Instant,
) -> Result<crate::win_process::JobVerification, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        #[cfg(feature = "test-runtime")]
        if let Some(done) = test_boundary::close_with_restriction(_job, _deadline)? {
            return Ok(done);
        }
        windows_impl::terminate_job(_job, _deadline)
    }
    #[cfg(not(windows))]
    {
        let _ = (_job, _deadline);
        Err(mapping::windows_only("terminate_job"))
    }
}

pub struct SuspendedProcessHandle {
    #[cfg(windows)]
    state: windows_impl::SuspendedChild,
}

impl std::fmt::Debug for SuspendedProcessHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SuspendedProcessHandle(..)")
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Send for SuspendedProcessHandle {}

impl SuspendedProcessHandle {
    pub fn recovery_identity(
        &self,
        _job: &JobObject,
    ) -> Result<(u32, u64), wefton_foundation::core_error::WeftonError> {
        #[cfg(windows)]
        {
            self.state.recovery_identity(_job)
        }
        #[cfg(not(windows))]
        {
            let _ = _job;
            Err(mapping::windows_only("suspended_recovery_identity"))
        }
    }

    /// Moves this checked, still suspended child from below-normal to normal priority, for
    /// wefton's own short host-side helper runs (Git) that a command waits on. Agent children
    /// stay below normal. Below normal, a child gets processor time only from the scheduler's
    /// starvation boost while normal-priority work keeps every processor busy, so a Git call
    /// that takes well under a second took a minute or more and ran into its deadline. The job
    /// and its limits, the CPU hard cap included, stay as checked. Returns whether the child is
    /// now at normal priority; if not, it runs below normal as before.
    #[cfg(windows)]
    pub(crate) fn run_as_host_helper(&self) -> bool {
        windows_impl::raise_to_normal_priority(self.state.process())
    }

    pub fn resume(
        self,
    ) -> Result<crate::win_process::OwnedProcessHandle, wefton_foundation::core_error::WeftonError>
    {
        #[cfg(windows)]
        {
            let child = self.state.resume()?;
            #[cfg(feature = "test-runtime")]
            test_boundary::check_created_child(&child)?;
            Ok(child)
        }
        #[cfg(not(windows))]
        {
            let _ = self;
            Err(mapping::windows_only("suspended_resume"))
        }
    }

    pub fn assign_extra_job(
        &self,
        _job: &crate::win_process::JobObject,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        #[cfg(windows)]
        {
            self.state.assign_extra_job(_job)
        }
        #[cfg(not(windows))]
        {
            let _ = _job;
            Err(mapping::windows_only("suspended_assign"))
        }
    }
}

pub fn spawn_in_job_suspended_checked(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    pinned: Option<&std::fs::File>,
) -> Result<SuspendedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_with_policy(job, request, SpawnPolicy::Piped, pinned)
}

#[cfg(windows)]
pub fn checked_appcontainer_profile(
    sid: &[u8],
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    mapping::validate_appcontainer_sid_bytes(sid)?;
    windows_impl::appcontainer_folder(sid)
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .ok_or_else(|| {
            mapping::job_error(
                "profile_unverified",
                "the checked AppContainer profile is unavailable",
                None,
            )
        })
}

pub fn spawn_in_job_suspended_checked_appcontainer(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    sid: &[u8],
    pinned: Option<&std::fs::File>,
) -> Result<SuspendedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_with_policy(
        job,
        request,
        SpawnPolicy::AppContainer { sid, piped: true },
        pinned,
    )
}

pub fn spawn_in_job_checked_appcontainer(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    sid: &[u8],
    pinned: Option<&std::fs::File>,
) -> Result<OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_in_job_suspended_checked_appcontainer(job, request, sid, pinned)?.resume()
}

/// Restricted-token launch (spec 2.2-2.4) into a fresh job from `create_restricted_job`, left
/// suspended. Refuses `elevated_session` / `caller_in_space` before any object exists and
/// `token_verify_failed` (child terminated) when the read-back token differs from `plan`. There is
/// no creation-flag parameter: the child always gets a hidden console, never DETACHED_PROCESS.
/// `ledger` must hold the durable record of the window-object entries the launch writes for the
/// plan's environment SID; it is asked before the first entry is written.
pub fn spawn_restricted_suspended(
    job: &JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    plan: &RestrictedTokenPlan,
    ledger: &dyn WindowEntryLedger,
    pinned: Option<&std::fs::File>,
) -> Result<SuspendedProcessHandle, wefton_foundation::core_error::WeftonError> {
    restricted::validate_request(request)?;
    spawn_with_policy(
        job,
        request,
        SpawnPolicy::Restricted { plan, ledger },
        pinned,
    )
}

/// How many access entries naming install SID `environment_sid` this logon session's window
/// objects carry (WinSta0, WinSta0\Default, the alternate station). Reads only.
pub fn window_entries_naming(
    environment_sid: &str,
) -> Result<u32, wefton_foundation::core_error::WeftonError> {
    restricted::validate_environment_sid(environment_sid)?;
    #[cfg(windows)]
    {
        windows_impl::window_entries_naming(environment_sid)
    }
    #[cfg(not(windows))]
    {
        Err(mapping::windows_only("window_entries_naming"))
    }
}

/// The name of this logon session's alternate window station, which restricted launches share.
pub fn session_station_name() -> Result<String, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::restricted_token::logon_session_station_name()
    }
    #[cfg(not(windows))]
    {
        Err(mapping::windows_only("session_station_name"))
    }
}

/// A thread owns the station mutex from planning through suspended creation and
/// confirmation, or for the duration of a ledger change or revocation.
#[cfg(windows)]
pub struct StationLock {
    handle: std::os::windows::io::OwnedHandle,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(windows)]
impl Drop for StationLock {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::Threading::ReleaseMutex};
        // SAFETY: the non-Send guard owns one acquisition on this thread.
        unsafe {
            let _ = ReleaseMutex(HANDLE(self.handle.as_raw_handle()));
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn lock_session_station(
    wait: std::time::Duration,
) -> Result<StationLock, wefton_foundation::core_error::WeftonError> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::{
        Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0},
        System::Threading::{CreateMutexW, WaitForSingleObject},
    };
    // Local is scoped to the Windows session. The station name includes the logon LUID.
    let name =
        mapping::encode_wide_null(&format!(r"Local\Wefton-Window-{}", session_station_name()?));
    let failed = || {
        mapping::job_error(
            "window_ledger_busy",
            "could not lock this session's window station",
            None,
        )
    };
    let millis = wait.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: name is NUL terminated, the handle is owned once and outlives the wait.
    unsafe {
        let raw = CreateMutexW(None, false, windows::core::PCWSTR(name.as_ptr()))
            .map_err(|_| failed())?;
        let handle = OwnedHandle::from_raw_handle(raw.0);
        match WaitForSingleObject(raw, millis) {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(StationLock {
                handle,
                _thread: std::marker::PhantomData,
            }),
            _ => Err(failed()),
        }
    }
}

/// Per install SID in `sids`, one live process of this user (any session, suspended included)
/// holding it as a restricting SID. A failed walk or token read: `install_holder_unknown`.
pub fn install_sid_holders(
    sids: &[String],
) -> Result<Vec<(String, u32)>, wefton_foundation::core_error::WeftonError> {
    for sid in sids {
        restricted::validate_environment_sid(sid)?;
    }
    #[cfg(windows)]
    {
        windows_impl::install_sid_holders(sids)
    }
    #[cfg(not(windows))]
    {
        Err(mapping::windows_only("install_sid_holders"))
    }
}

/// Removes every ACE naming install SID `environment_sid` (E) that restricted launches stamped on
/// this logon session's window objects, plus the owner's WRITE_OWNER grant and the alternate
/// station's Low label (agent retire, install removal). Never creates an object; re-reads and
/// fails `window_revoke_incomplete` when an E ACE is left. Returns the number removed.
pub fn revoke_window_objects(
    environment_sid: &str,
) -> Result<u32, wefton_foundation::core_error::WeftonError> {
    restricted::validate_environment_sid(environment_sid)?;
    #[cfg(windows)]
    {
        let owner = windows_impl::restricted_token::host_user_sid()?;
        let _guard = lock_session_station(std::time::Duration::from_secs(15))?;
        windows_impl::revoke_restricted_window_objects(&owner, environment_sid)
    }
    #[cfg(not(windows))]
    {
        Err(mapping::windows_only("revoke_window_objects"))
    }
}

/// Test hook: on this thread the named read-back field compares as a mismatch, so the launch must
/// refuse `token_verify_failed`. It can only add a refusal, never accept a child.
#[doc(hidden)]
pub fn with_restricted_token_fault<R>(field: TokenField, f: impl FnOnce() -> R) -> R {
    #[cfg(windows)]
    {
        windows_impl::restricted_token::with_verify_fault(field, f)
    }
    #[cfg(not(windows))]
    {
        let _ = field;
        f()
    }
}

pub fn spawn_in_job_checked(
    _job: &crate::win_process::JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    _pinned: Option<&std::fs::File>,
) -> Result<crate::win_process::OwnedProcessHandle, wefton_foundation::core_error::WeftonError> {
    spawn_in_job_suspended_checked(_job, request, _pinned)?.resume()
}

pub fn job_cpu_rate(_job: &crate::win_process::JobObject) -> Option<(u32, u32)> {
    #[cfg(windows)]
    {
        windows_impl::job_cpu_rate(_job)
    }
    #[cfg(not(windows))]
    {
        let _ = _job;
        None
    }
}

pub fn owned_process_priority_class(
    _process: &crate::win_process::OwnedProcessHandle,
) -> Option<u32> {
    #[cfg(windows)]
    {
        windows_impl::process_priority_class(_process.state.process)
    }
    #[cfg(not(windows))]
    {
        let _ = _process;
        None
    }
}

pub fn job_cpu_ms(_job: &crate::win_process::JobObject) -> Option<u64> {
    #[cfg(windows)]
    {
        windows_impl::job_cpu_ms(_job)
    }
    #[cfg(not(windows))]
    {
        let _ = _job;
        None
    }
}

pub fn job_limits(_job: &crate::win_process::JobObject) -> Option<(u32, u32, usize)> {
    #[cfg(windows)]
    {
        windows_impl::job_limits(_job)
    }
    #[cfg(not(windows))]
    {
        let _ = _job;
        None
    }
}

#[cfg(windows)]
pub struct StoppedOwnedJob {
    id: u128,
    observed: std::time::Instant,
    deadline: std::time::Instant,
}

#[cfg(windows)]
impl StoppedOwnedJob {
    pub fn id(&self) -> u128 {
        self.id
    }

    pub fn is_fresh(&self) -> bool {
        self.observed < self.deadline && std::time::Instant::now() < self.deadline
    }
}

#[cfg(windows)]
impl JobObject {
    pub fn bind_for_teardown(
        &mut self,
    ) -> Result<u128, wefton_foundation::core_error::WeftonError> {
        teardown::bind_for_teardown(self)
    }

    pub fn teardown_id(&self) -> Option<u128> {
        match self.teardown {
            JobTeardown::BoundOwner(id) => Some(id),
            JobTeardown::UnboundOwner | JobTeardown::Duplicate => None,
        }
    }

    pub fn stop_for_teardown(
        self,
        deadline: std::time::Instant,
    ) -> Result<StoppedOwnedJob, wefton_foundation::core_error::WeftonError> {
        teardown::stop_for_teardown(self, deadline)
    }
}

pub fn with_retained_close<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(all(windows, feature = "test-runtime"))]
    {
        test_boundary::with_retained_close(f)
    }
    #[cfg(not(all(windows, feature = "test-runtime")))]
    {
        f()
    }
}

pub fn with_spawn_fault<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(all(windows, feature = "test-runtime"))]
    {
        test_boundary::with_spawn_fault(f)
    }
    #[cfg(not(all(windows, feature = "test-runtime")))]
    {
        f()
    }
}

pub fn owned_process_id(_process: &crate::win_process::OwnedProcessHandle) -> u32 {
    #[cfg(windows)]
    {
        windows_impl::process_id(_process)
    }
    #[cfg(not(windows))]
    {
        let _ = _process;
        0
    }
}

pub fn wait_process_bounded(
    _process: &crate::win_process::OwnedProcessHandle,
    _deadline: std::time::Instant,
) -> Result<u32, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        windows_impl::wait_process_bounded(_process, _deadline)
    }
    #[cfg(not(windows))]
    {
        let _ = (_process, _deadline);
        Err(mapping::windows_only("wait_process_bounded"))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn owned_process_running(process: &OwnedProcessHandle) -> bool {
    use windows::Win32::{Foundation::WAIT_TIMEOUT, System::Threading::WaitForSingleObject};
    // SAFETY: the borrowed owned process retains its kernel handle for the zero-time query.
    unsafe { WaitForSingleObject(process.state.process, 0) == WAIT_TIMEOUT }
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn windows_system_root() -> Option<String> {
    use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut buffer = [0u16; 260];
    // SAFETY: the wrapper supplies the writable array and its length.
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if n == 0 || n >= buffer.len() {
        return None;
    }
    String::from_utf16(&buffer[..n]).ok()
}

#[cfg(all(test, not(windows)))]
mod non_windows_tests {
    use super::{
        JobLimits, JobObject, OwnedProcessHandle, child_processes, create_job,
        create_job_with_limits, duplicate_job, is_process_in_job, job_memory_for_role,
        job_oom_exceeded, job_snapshot, open_process_wait_handle, owned_process_creation_time,
        owned_process_id, process_creation_time, process_has_visible_window,
        process_priority_class_by_pid, spawn_in_job, spawn_in_job_checked, spawn_in_job_piped,
        spawn_in_job_with_appcontainer_piped, terminate_job, verify_job, wait_process_bounded,
    };
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    fn request() -> ProcessSpawnRequest {
        ProcessSpawnRequest {
            command: "child".to_string(),
            argv: Vec::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            environment: wefton_contracts::child_env::ChildEnvironment::new(),
            controls: SpawnControls::none(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "w2-test".to_string(),
                phase: "spawn".to_string(),
                remaining_ms: 1_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        }
    }

    #[test]
    fn non_windows_supervision_is_unavailable() {
        let job = JobObject {};
        assert_eq!(create_job().unwrap_err().code, ErrorCode::Unsupported);
        assert_eq!(
            spawn_in_job(&job, &request()).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(verify_job(&job).unwrap_err().code, ErrorCode::Unsupported);
        assert_eq!(
            is_process_in_job(&job, &OwnedProcessHandle {})
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            terminate_job(&job, std::time::Instant::now())
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            wait_process_bounded(&OwnedProcessHandle {}, std::time::Instant::now())
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        assert_eq!(owned_process_id(&OwnedProcessHandle {}), 0);
        assert_eq!(
            spawn_in_job_piped(&job, &request()).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert!(OwnedProcessHandle {}.take_stdin().is_none());
    }

    #[test]
    fn spawn_controls_still_refused_off_windows() {
        let mut guarded = request();
        guarded.controls.stdio_null = true;
        let job = JobObject {};
        let error = spawn_in_job_checked(&job, &guarded, None).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "native spawn controls unavailable");
    }

    #[test]
    fn appcontainer_spawn_validates_its_sid_before_any_os_call() {
        use super::spawn_in_job_checked_appcontainer;
        let job = JobObject {};
        for bad in [vec![], vec![9u8, 9, 9], vec![2u8, 0, 0, 0, 0, 0, 0, 5]] {
            let error =
                spawn_in_job_checked_appcontainer(&job, &request(), &bad, None).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("invalid_appcontainer_sid".to_string()))
            );
        }

        let valid = [1u8, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0];
        let error = spawn_in_job_checked_appcontainer(&job, &request(), &valid, None).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("windows_only".to_string()))
        );
    }

    #[test]
    fn piped_appcontainer_spawn_validates_sid_and_refuses_controls() {
        let job = JobObject {};
        let bad = vec![9u8, 9, 9];
        let error = spawn_in_job_with_appcontainer_piped(&job, &request(), &bad).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("invalid_appcontainer_sid".to_string()))
        );

        let valid = [1u8, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0];
        let error = spawn_in_job_with_appcontainer_piped(&job, &request(), &valid).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("windows_only".to_string()))
        );

        let mut guarded = request();
        guarded.controls.stdio_null = true;
        let error = spawn_in_job_with_appcontainer_piped(&job, &guarded, &valid).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "native spawn controls unavailable");
    }

    #[test]
    fn restricted_launch_validates_input_then_reports_windows_only() {
        use super::{
            RestrictedTokenPlan, TokenField, WindowEntryLedger, create_restricted_job,
            spawn_restricted_suspended, with_restricted_token_fault,
        };
        #[derive(Debug)]
        struct TestWindowLedger;
        impl WindowEntryLedger for TestWindowLedger {
            fn record(&self, _: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
                Ok(())
            }
        }
        let plan = RestrictedTokenPlan::new("S-1-5-21-1-2-3-100000", "S-1-5-21-1-2-3-1000", None)
            .expect("valid plan");
        let job = JobObject {};
        let mut bad = request();
        bad.argv.push("a\0b".to_string());
        let error =
            spawn_restricted_suspended(&job, &bad, &plan, &TestWindowLedger, None).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("restricted_request_invalid".to_string()))
        );
        let error = spawn_restricted_suspended(&job, &request(), &plan, &TestWindowLedger, None)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("windows_only".to_string()))
        );
        assert!(error.message.contains("spawn_restricted_suspended"));
        let error = create_restricted_job(&JobLimits::retained_defaults()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        let invalid = JobLimits {
            max_active_processes: 0,
            ..JobLimits::retained_defaults()
        };
        assert_eq!(
            create_restricted_job(&invalid)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&JsonValue::String("invalid_job_limits".to_string()))
        );
        assert_eq!(with_restricted_token_fault(TokenField::Job, || 7), 7);
        let error = super::revoke_window_objects("S-1-5-21-1-2-3-1000").unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        let error = super::revoke_window_objects("S-1-5-21-1-2-3-100000").unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn retained_job_defaults_match_the_switch_order_caps() {
        let limits = JobLimits::retained_defaults();
        assert_eq!(limits.max_active_processes, 32);
        assert_eq!(limits.job_memory_bytes, 6 * 1024 * 1024 * 1024);
        assert_eq!(limits.cpu_rate_basis_points, 1250);
        limits.validate().expect("order caps validate");
    }

    #[test]
    fn worker_memory_exceeded_matches_linux_parity() {
        assert_eq!(JobLimits::WORKER_MEMORY_BYTES, 6 * 1024 * 1024 * 1024);
        assert_eq!(JobLimits::REVIEWER_MEMORY_BYTES, 2 * 1024 * 1024 * 1024);
        assert_eq!(job_memory_for_role("worker"), 6 * 1024 * 1024 * 1024);
        assert_eq!(job_memory_for_role("reviewer"), 2 * 1024 * 1024 * 1024);
        assert_eq!(job_memory_for_role("dispatcher"), 2 * 1024 * 1024 * 1024);
        assert!(job_oom_exceeded(
            2 * 1024 * 1024 * 1024,
            2 * 1024 * 1024 * 1024
        ));
        assert!(job_oom_exceeded(
            3 * 1024 * 1024 * 1024,
            2 * 1024 * 1024 * 1024
        ));
        assert!(!job_oom_exceeded(1024, 2 * 1024 * 1024 * 1024));
        assert!(!job_oom_exceeded(0, 0));
    }

    #[test]
    fn capped_job_limits_are_validated_before_any_os_call() {
        for bad in [
            JobLimits {
                max_active_processes: 0,
                ..JobLimits::retained_defaults()
            },
            JobLimits {
                job_memory_bytes: 0,
                ..JobLimits::retained_defaults()
            },
            JobLimits {
                max_active_processes: 33,
                ..JobLimits::retained_defaults()
            },
            JobLimits {
                job_memory_bytes: 128 * 1024 * 1024,
                ..JobLimits::retained_defaults()
            },
            JobLimits {
                job_memory_bytes: 64 * 1024 * 1024 * 1024,
                ..JobLimits::retained_defaults()
            },
            JobLimits {
                cpu_rate_basis_points: 0,
                ..JobLimits::retained_defaults()
            },
            JobLimits {
                cpu_rate_basis_points: 1251,
                ..JobLimits::retained_defaults()
            },
        ] {
            let error = create_job_with_limits(&bad).unwrap_err();
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("invalid_job_limits".to_string()))
            );
        }

        let error = create_job_with_limits(&JobLimits::retained_defaults()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("windows_only".to_string()))
        );

        let error = duplicate_job(&JobObject {}).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("windows_only".to_string()))
        );

        for error in [
            open_process_wait_handle(1).unwrap_err(),
            owned_process_creation_time(&OwnedProcessHandle {}).unwrap_err(),
            process_creation_time(1).unwrap_err(),
            process_priority_class_by_pid(1).unwrap_err(),
            process_has_visible_window(1).unwrap_err(),
            child_processes(1).unwrap_err(),
            job_snapshot(&JobObject {}).unwrap_err(),
        ] {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("windows_only".to_string()))
            );
        }
    }
}

#[cfg(all(test, windows))]
mod windows_job_tests {
    use super::{create_job, job_oom_exceeded, job_snapshot};

    #[test]
    fn space_scratch_stays_reserved_until_the_job_handles_close() {
        use super::{JobLimits, create_space_job, duplicate_job};
        use wefton_foundation::core_error::JsonValue;
        let create = || {
            create_space_job(
                &JobLimits::retained_defaults(),
                0,
                u64::from(std::process::id()),
                "space-scratch-test",
            )
        };
        let job = create().unwrap();
        let observer = duplicate_job(&job).unwrap();
        drop(job);
        assert_eq!(
            create().unwrap_err().details.get("reason"),
            Some(&JsonValue::String("windows_space_scratch_busy".into()))
        );
        drop(observer);
        create().unwrap();
    }

    #[test]
    fn live_job_snapshot_shows_limit_without_oom() {
        let job = create_job().expect("create job");
        let snapshot = job_snapshot(&job).expect("snapshot job");
        assert_eq!(
            snapshot.limits.job_memory_bytes,
            6 * 1024 * 1024 * 1024,
            "live Job carries the worker limit"
        );
        assert!(
            !job_oom_exceeded(
                snapshot.peak_job_memory_bytes,
                snapshot.limits.job_memory_bytes
            ),
            "fresh job claims no OOM"
        );
    }
}
