use launch::{load_system32, user32_fn};
use std::sync::Mutex;
use wefton_contracts::platform_tree_records::AssignmentStatus;
use wefton_foundation::core_error::WeftonError;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation, WAIT_FAILED,
    WAIT_OBJECT_0,
};
use windows::Win32::System::JobObjects::JOBOBJECT_BASIC_ACCOUNTING_INFORMATION;

mod desktop;
pub(super) mod restricted_token;
pub(super) use desktop::revoke_window_objects as revoke_restricted_window_objects;
pub(super) use desktop::window_entries_naming;

pub(super) struct ProcessState {
    pub(super) process: HANDLE,
    pub(super) stdin: Mutex<Option<std::fs::File>>,
    pub(super) stdout: Mutex<Option<std::fs::File>>,
    pub(super) stderr: Mutex<Option<std::fs::File>>,
    #[allow(dead_code)]
    pub(super) desktop: Option<PrivateDesktop>,
}

impl Drop for ProcessState {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.process);
        }
    }
}

impl Drop for super::JobObject {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[allow(unsafe_code)]
fn close_raw(handle: HANDLE) {
    unsafe {
        let _ = CloseHandle(handle);
    }
}

struct AttributeList(windows::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST);

impl Drop for AttributeList {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        use windows::Win32::System::Threading::DeleteProcThreadAttributeList;
        unsafe {
            DeleteProcThreadAttributeList(self.0);
        }
    }
}

#[allow(unsafe_code)]
fn verify_appcontainer_token(process: HANDLE) -> Result<(), WeftonError> {
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer};
    use windows::Win32::System::Threading::OpenProcessToken;
    // SAFETY: `process` is a live owned process handle; `token` is
    let mut token = HANDLE(std::ptr::null_mut());
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.map_err(|error| {
        super::mapping::job_error(
            "appcontainer_token_unverified",
            "windows child token query failed",
            Some(error.code().0 as u32),
        )
    })?;
    let mut is_container: u32 = 0;
    let mut returned = 0u32;
    let queried = unsafe {
        GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some(std::ptr::addr_of_mut!(is_container).cast::<std::ffi::c_void>()),
            std::mem::size_of::<u32>() as u32,
            &mut returned,
        )
    };
    unsafe {
        let _ = CloseHandle(token);
    }
    match queried {
        Ok(()) if is_container == 1 => Ok(()),
        Ok(()) => Err(super::mapping::job_error(
            "appcontainer_token_unverified",
            "windows child runs without an AppContainer token",
            None,
        )),
        Err(error) => Err(super::mapping::job_error(
            "appcontainer_token_unverified",
            "windows child token read failed",
            Some(error.code().0 as u32),
        )),
    }
}

#[allow(unsafe_code)]
pub(super) fn appcontainer_folder(sid: &[u8]) -> Option<String> {
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{HRESULT, PCWSTR, PWSTR};
    type FolderFn = unsafe extern "system" fn(PCWSTR, *mut PWSTR) -> HRESULT;
    type FreeFn = unsafe extern "system" fn(*mut std::ffi::c_void);
    let sid_text = super::mapping::sid_string(sid);
    if sid_text.is_empty() {
        return None;
    }
    let wide: Vec<u16> = sid_text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: every pointer below outlives its call; the returned string is
    unsafe {
        let load = |name: &str| {
            LoadLibraryExW(
                PCWSTR(
                    name.encode_utf16()
                        .chain(std::iter::once(0))
                        .collect::<Vec<u16>>()
                        .as_ptr(),
                ),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        let lib = load("userenv.dll").ok()?;
        let address = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"GetAppContainerFolderPath".as_ptr() as *const u8),
        );
        let folder = match address {
            Some(function) => {
                let get_folder: FolderFn = std::mem::transmute_copy(&function);
                let mut out = PWSTR(std::ptr::null_mut());
                if (get_folder)(PCWSTR(wide.as_ptr()), &mut out).is_ok() && !out.0.is_null() {
                    let mut len = 0usize;
                    while *out.0.add(len) != 0 {
                        len += 1;
                    }
                    let text = String::from_utf16_lossy(std::slice::from_raw_parts(out.0, len));
                    if let Ok(ole32) = load("ole32.dll") {
                        if let Some(free_addr) =
                            windows::Win32::System::LibraryLoader::GetProcAddress(
                                ole32,
                                windows::core::PCSTR(c"CoTaskMemFree".as_ptr() as *const u8),
                            )
                        {
                            let free: FreeFn = std::mem::transmute_copy(&free_addr);
                            free(out.0.cast::<std::ffi::c_void>());
                        }
                        let _ = windows::Win32::Foundation::FreeLibrary(ole32);
                    }
                    Some(text)
                } else {
                    None
                }
            }
            None => None,
        };
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        folder
    }
}

#[allow(unsafe_code)]
fn create_job_handle(name: Option<&str>) -> Result<HANDLE, WeftonError> {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::JobObjects::CreateJobObjectW;
    use windows::core::PCWSTR;
    let units = name.map(|name| name.encode_utf16().chain([0]).collect::<Vec<_>>());
    let pointer = units
        .as_ref()
        .map_or(PCWSTR::null(), |units| PCWSTR(units.as_ptr()));
    let handle = unsafe { CreateJobObjectW(None, pointer) }.map_err(|error| {
        super::mapping::job_error(
            "job_create_failed",
            "windows job creation failed",
            Some(error.code().0 as u32),
        )
    })?;
    if name.is_some() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        close_raw(handle);
        return Err(super::mapping::job_error(
            "windows_space_scratch_busy",
            "an earlier Job still owns this Windows temp directory",
            None,
        ));
    }
    Ok(handle)
}

// The named job remains while it has members, so recovery can terminate
// it. In the meantime, closing the owner's pipes allows Git to abort on EOF.
pub(super) fn create_ref_writer_job(name: &str) -> Result<super::JobObject, WeftonError> {
    Ok(super::JobObject {
        handle: create_job_handle(Some(name))?,
        teardown: super::JobTeardown::UnboundOwner,
    })
}

#[allow(unsafe_code)]
pub(super) fn open_named_job(name: &str) -> std::io::Result<Option<super::JobObject>> {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::JobObjects::OpenJobObjectW;
    use windows::core::PCWSTR;
    const JOB_OBJECT_QUERY: u32 = 0x0004;
    const JOB_OBJECT_TERMINATE: u32 = 0x0008;
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name is NUL terminated, and a successful handle is owned.
    match unsafe {
        OpenJobObjectW(
            JOB_OBJECT_QUERY | JOB_OBJECT_TERMINATE,
            false,
            PCWSTR(name.as_ptr()),
        )
    } {
        Ok(handle) => Ok(Some(super::JobObject {
            handle,
            teardown: super::JobTeardown::Duplicate,
        })),
        Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
        Err(error) => Err(std::io::Error::other(error.to_string())),
    }
}

#[repr(C)]
struct CpuRateControl {
    flags: u32,
    rate: u32,
}

#[allow(unsafe_code)]
pub(super) fn create_job_capped(
    policy: &super::JobLimits,
    restricted: bool,
    name: Option<&str>,
) -> Result<super::JobObject, WeftonError> {
    use windows::Win32::System::JobObjects::{
        JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOBOBJECTINFOCLASS, SetInformationJobObject,
    };
    let handle = create_job_handle(name)?;
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_JOB_MEMORY;
    if restricted {
        limits.BasicLimitInformation.LimitFlags.0 |=
            super::restricted::JOB_DIE_ON_UNHANDLED_EXCEPTION;
    }
    limits.BasicLimitInformation.ActiveProcessLimit = policy.max_active_processes;
    limits.JobMemoryLimit = policy.job_memory_bytes as usize;
    let set = unsafe {
        SetInformationJobObject(
            handle,
            JOBOBJECTINFOCLASS(9),
            std::ptr::addr_of!(limits).cast::<std::ffi::c_void>(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if let Err(error) = set {
        let code = error.code().0 as u32;
        close_raw(handle);
        return Err(super::mapping::job_error(
            "job_limit_failed",
            "windows job extended limits failed",
            Some(code),
        ));
    }
    let control = CpuRateControl {
        flags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE.0 | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP.0,
        rate: policy.cpu_rate_basis_points,
    };
    let set = unsafe {
        SetInformationJobObject(
            handle,
            JOBOBJECTINFOCLASS(15),
            std::ptr::addr_of!(control).cast::<std::ffi::c_void>(),
            std::mem::size_of::<CpuRateControl>() as u32,
        )
    };
    if let Err(error) = set {
        let code = error.code().0 as u32;
        close_raw(handle);
        return Err(super::mapping::job_error(
            "job_limit_failed",
            "windows job cpu rate cap failed",
            Some(code),
        ));
    }
    let ui = super::restricted::JOB_UI_RESTRICTIONS;
    let set = if restricted {
        unsafe {
            SetInformationJobObject(
                handle,
                JOBOBJECTINFOCLASS(4),
                std::ptr::addr_of!(ui).cast::<std::ffi::c_void>(),
                std::mem::size_of::<u32>() as u32,
            )
        }
    } else {
        Ok(())
    };
    if let Err(error) = set {
        let code = error.code().0 as u32;
        close_raw(handle);
        return Err(super::mapping::job_error(
            "job_limit_failed",
            "windows job ui restrictions failed",
            Some(code),
        ));
    }
    Ok(super::JobObject {
        handle,
        teardown: super::JobTeardown::UnboundOwner,
    })
}

#[allow(unsafe_code)]
pub(super) fn job_cpu_rate(job: &super::JobObject) -> Option<(u32, u32)> {
    use windows::Win32::System::JobObjects::{
        JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECTINFOCLASS, QueryInformationJobObject,
    };
    // SAFETY: `info` is stack-owned and the job handle is live.
    unsafe {
        let mut info: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = std::mem::zeroed();
        QueryInformationJobObject(
            Some(job.handle),
            JOBOBJECTINFOCLASS(15),
            std::ptr::addr_of_mut!(info).cast::<std::ffi::c_void>(),
            std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            None,
        )
        .ok()?;
        Some((info.ControlFlags.0, info.Anonymous.CpuRate))
    }
}

#[allow(unsafe_code)]
pub(super) fn job_limits(job: &super::JobObject) -> Option<(u32, u32, usize)> {
    use windows::Win32::System::JobObjects::{
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS, QueryInformationJobObject,
    };
    // SAFETY: `info` is stack-owned and the job handle is live.
    unsafe {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        QueryInformationJobObject(
            Some(job.handle),
            JOBOBJECTINFOCLASS(9),
            std::ptr::addr_of_mut!(info).cast::<std::ffi::c_void>(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            None,
        )
        .ok()?;
        Some((
            info.BasicLimitInformation.LimitFlags.0,
            info.BasicLimitInformation.ActiveProcessLimit,
            info.JobMemoryLimit,
        ))
    }
}

#[allow(unsafe_code)]
pub(super) fn process_priority_class(process: HANDLE) -> Option<u32> {
    // SAFETY: the process handle is owned and live in the caller.
    let value = unsafe { windows::Win32::System::Threading::GetPriorityClass(process) };
    (value != 0).then_some(value)
}

/// Moves a checked, still suspended child to normal priority and reports whether it is there.
#[allow(unsafe_code)]
pub(super) fn raise_to_normal_priority(process: HANDLE) -> bool {
    use windows::Win32::System::Threading::{NORMAL_PRIORITY_CLASS, SetPriorityClass};
    // SAFETY: the process handle is the suspended child's own handle, open with full access.
    let _ = unsafe { SetPriorityClass(process, NORMAL_PRIORITY_CLASS) };
    process_priority_class(process) == Some(NORMAL_PRIORITY_CLASS.0)
}

#[allow(unsafe_code)]
fn open_null_stdin() -> Result<HANDLE, windows::core::Error> {
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows::core::w;
    // Not inheritable: the launch makes it inheritable only for the create call that lists it.
    // SAFETY: `w!` yields a valid NUL-terminated literal; the returned handle is owned
    unsafe {
        CreateFileW(
            w!("NUL"),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
}

mod launch;
use launch::is_in_job_raw;
pub(super) use launch::{PrivateDesktop, SuspendedChild, spawn_suspended_impl};

/// Confirms nested job containment on a real child: the child is created suspended in one job
/// through the same spawn path as every child (below-normal priority, CPU-capped job, private
/// desktop), assigned to a second job, found in both, and then both jobs are terminated and
/// confirmed empty. The child is never resumed. Started, it would need processor time at below
/// normal priority, which it does not get while normal-priority work keeps every processor busy,
/// so a healthy check ran out of time on a busy machine; running it proved nothing about the
/// jobs that the membership and termination checks do not.
/// Owns every object the nested-job check creates: the jobs in creation order and the suspended
/// child. Every exit goes through `finish` (or, on a panic, `Drop`), which ends each job, the
/// second one also when the first could not be confirmed, and counts the check as cleaned up
/// only when every job reports no live process.
struct NestedProbe {
    jobs: Vec<super::JobObject>,
    child: Option<SuspendedChild>,
    expires: std::time::Instant,
    ended: bool,
}

impl NestedProbe {
    fn new(expires: std::time::Instant) -> Self {
        Self {
            jobs: Vec::new(),
            child: None,
            expires,
            ended: false,
        }
    }

    /// Ends both jobs and returns the check's evidence: the step's own cause when a step failed,
    /// with the cleanup refusal appended when the jobs could not be confirmed empty.
    fn finish(mut self, outcome: Result<(), String>) -> Result<(), String> {
        let confirmed = self.end_all();
        match (outcome, confirmed) {
            (Ok(()), true) => Ok(()),
            (Ok(()), false) => Err("jobobject-nesting-cleanup-unconfirmed".into()),
            (Err(cause), true) => Err(cause),
            (Err(cause), false) => Err(format!("{cause}; jobobject-nesting-cleanup-unconfirmed")),
        }
    }

    fn end_all(&mut self) -> bool {
        self.ended = true;
        let mut confirmed = true;
        // Innermost first; a failure on one job never skips the next.
        for job in self.jobs.iter().rev() {
            confirmed &= matches!(
                terminate_job(job, self.expires),
                Ok(super::JobVerification::ActiveProcesses(0))
            );
        }
        // The child is already ended with its jobs; this only closes its handles.
        drop(self.child.take());
        confirmed
    }
}

impl Drop for NestedProbe {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.end_all();
        }
    }
}

pub(super) fn probe_nested_assignment(
    command: &str,
    budget: std::time::Duration,
) -> Result<(), String> {
    let mut probe = NestedProbe::new(std::time::Instant::now() + budget);
    let outcome = nested_assignment_steps(&mut probe, command, budget);
    probe.finish(outcome)
}

/// The steps of the nested-job check. Every job and the child go into `probe` as soon as they
/// exist, so an early return here leaves nothing that `finish` does not end and confirm.
fn nested_assignment_steps(
    probe: &mut NestedProbe,
    command: &str,
    budget: std::time::Duration,
) -> Result<(), String> {
    probe
        .jobs
        .push(super::create_job().map_err(|_| "jobobject-create-failed")?);
    probe
        .jobs
        .push(super::create_job().map_err(|_| "jobobject-nested-create-failed")?);
    let (parent, nested) = (&probe.jobs[0], &probe.jobs[1]);
    let system_root = std::path::Path::new(command)
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or("jobobject-nesting-spawn-unavailable")?
        .to_string_lossy()
        .into_owned();
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: command.into(),
        argv: vec!["/D".into(), "/C".into(), "exit".into(), "0".into()],
        cwd: std::env::temp_dir(),
        environment: [
            ("SystemRoot".to_owned(), system_root.clone()),
            ("windir".to_owned(), system_root),
        ]
        .into_iter()
        .collect(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "nested-probe".into(),
            phase: "probe".into(),
            remaining_ms: budget.as_millis().min(u128::from(u64::MAX)) as u64,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let child = probe.child.insert(
        spawn_suspended_impl(nested, &request, super::SpawnPolicy::NullStdin, None)
            .map_err(|error| format!("jobobject-nesting-spawn: {}", error.message))?,
    );
    child
        .assign_extra_job(parent)
        .map_err(|_| "jobobject-nesting-assign-unavailable")?;
    if !is_in_job_raw(nested, child.process()) || !is_in_job_raw(parent, child.process()) {
        return Err("jobobject-nesting-check-unavailable".into());
    }
    Ok(())
}

#[allow(unsafe_code)]
pub(super) fn is_process_in_job(
    job: &super::JobObject,
    process: &super::OwnedProcessHandle,
) -> Result<bool, WeftonError> {
    use windows::{Win32::System::JobObjects::IsProcessInJob, core::BOOL};
    // SAFETY: both handles are live owned handles; `member` is stack-owned for the call.
    let mut member = BOOL(0);
    let checked = unsafe { IsProcessInJob(process.state.process, Some(job.handle), &mut member) };
    checked.map(|()| member.as_bool()).map_err(|error| {
        super::mapping::job_error(
            "membership_failed",
            "windows job membership check failed",
            Some(error.code().0 as u32),
        )
    })
}

#[allow(unsafe_code)]
pub(super) fn duplicate_for_wait(
    process: &super::OwnedProcessHandle,
) -> Result<super::OwnedProcessHandle, WeftonError> {
    use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut duplicate = HANDLE(std::ptr::null_mut());
    unsafe {
        let current = GetCurrentProcess();
        DuplicateHandle(
            current,
            process.state.process,
            current,
            &mut duplicate,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
    }
    .map_err(|error| {
        super::mapping::job_error(
            "process_wait_handle_unavailable",
            "windows child handle duplication failed",
            Some(error.code().0 as u32),
        )
    })?;
    Ok(super::OwnedProcessHandle {
        state: ProcessState {
            process: duplicate,
            stdin: Mutex::new(None),
            stdout: Mutex::new(None),
            stderr: Mutex::new(None),
            desktop: None,
        },
    })
}

#[allow(unsafe_code)]
pub(crate) fn duplicate_job(job: &super::JobObject) -> Result<super::JobObject, WeftonError> {
    use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let duplicated = unsafe {
        let current = GetCurrentProcess();
        let mut target = HANDLE(std::ptr::null_mut());
        DuplicateHandle(
            current,
            job.handle,
            current,
            &mut target,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
        .map(|()| target)
    };
    duplicated
        .map(|handle| super::JobObject {
            handle,
            teardown: super::JobTeardown::Duplicate,
        })
        .map_err(|error| {
            super::mapping::job_error(
                "job_duplicate_failed",
                "windows job handle duplication failed",
                Some(error.code().0 as u32),
            )
        })
}

#[allow(unsafe_code)]
pub(crate) fn job_snapshot(job: &super::JobObject) -> Result<super::JobSnapshot, WeftonError> {
    use windows::Win32::System::JobObjects::{
        JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS, QueryInformationJobObject,
    };
    let mut extended: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    let queried = unsafe {
        QueryInformationJobObject(
            Some(job.handle),
            JOBOBJECTINFOCLASS(9),
            std::ptr::addr_of_mut!(extended).cast::<std::ffi::c_void>(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            None,
        )
    };
    if queried.is_err() {
        return Err(super::mapping::job_error(
            "job_snapshot_unavailable",
            "windows job limit query failed",
            None,
        ));
    }
    let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    let queried = unsafe {
        QueryInformationJobObject(
            Some(job.handle),
            JOBOBJECTINFOCLASS(1),
            std::ptr::addr_of_mut!(accounting).cast::<std::ffi::c_void>(),
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            None,
        )
    };
    if queried.is_err() {
        return Err(super::mapping::job_error(
            "job_snapshot_unavailable",
            "windows job accounting query failed",
            None,
        ));
    }
    let mut control = CpuRateControl { flags: 0, rate: 0 };
    let queried = unsafe {
        QueryInformationJobObject(
            Some(job.handle),
            JOBOBJECTINFOCLASS(15),
            std::ptr::addr_of_mut!(control).cast::<std::ffi::c_void>(),
            std::mem::size_of::<CpuRateControl>() as u32,
            None,
        )
    };
    if queried.is_err() {
        return Err(super::mapping::job_error(
            "job_snapshot_unavailable",
            "windows job cpu rate query failed",
            None,
        ));
    }
    let flags = extended.BasicLimitInformation.LimitFlags.0;
    let required = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.0
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS.0
        | JOB_OBJECT_LIMIT_JOB_MEMORY.0;
    let breakaway = JOB_OBJECT_LIMIT_BREAKAWAY_OK.0 | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK.0;
    let hard_cap = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE.0 | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP.0;
    Ok(super::JobSnapshot {
        limits: super::JobLimits {
            max_active_processes: extended.BasicLimitInformation.ActiveProcessLimit,
            job_memory_bytes: extended.JobMemoryLimit as u64,
            cpu_rate_basis_points: control.rate,
        },
        active_processes: accounting.ActiveProcesses,
        peak_job_memory_bytes: extended.PeakJobMemoryUsed as u64,
        kill_on_close: flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.0 != 0,
        nfr_flags_verified: flags & required == required
            && flags & breakaway == 0
            && control.flags == hard_cap,
    })
}

#[allow(unsafe_code)]
pub(super) fn assign_to_job(
    job: &super::JobObject,
    process: &super::OwnedProcessHandle,
) -> Result<AssignmentStatus, WeftonError> {
    use windows::Win32::System::JobObjects::AssignProcessToJobObject;
    // SAFETY: both handles are live owned handles.
    let _ = unsafe { AssignProcessToJobObject(job.handle, process.state.process) };
    match is_process_in_job(job, process) {
        Ok(true) => Ok(AssignmentStatus::Verified),
        _ => Ok(AssignmentStatus::Failed),
    }
}

const JOB_SETTLE_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

pub(crate) fn query_job_once(
    job: &super::JobObject,
) -> Result<crate::win_process::JobVerification, WeftonError> {
    let info = query_full_accounting(job);
    Ok(super::mapping::verification_from_query(
        info.is_some(),
        info.map_or(0, |info| info.ActiveProcesses),
    ))
}

#[allow(unsafe_code)]
fn query_accounting(
    job: &super::JobObject,
) -> Option<(JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, u32)> {
    use windows::Win32::System::JobObjects::{JOBOBJECTINFOCLASS, QueryInformationJobObject};
    // SAFETY: `info` is stack-owned and only written by the kernel for the call.
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    let mut returned = 0u32;
    let queried = unsafe {
        QueryInformationJobObject(
            Some(job.handle),
            JOBOBJECTINFOCLASS(1),
            std::ptr::addr_of_mut!(info).cast::<std::ffi::c_void>(),
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            Some(&mut returned),
        )
    };
    queried.is_ok().then_some((info, returned))
}

/// User and kernel time of every process the job has held, in milliseconds.
pub(super) fn job_cpu_ms(job: &super::JobObject) -> Option<u64> {
    let info = query_full_accounting(job)?;
    let ticks = info.TotalUserTime.checked_add(info.TotalKernelTime)?;
    // The job counts in units of 100 ns.
    u64::try_from(ticks / 10_000).ok()
}

pub(super) fn query_full_accounting(
    job: &super::JobObject,
) -> Option<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
    let (info, returned) = query_accounting(job)?;
    (returned as usize == std::mem::size_of_val(&info)).then_some(info)
}

pub(super) fn verify_job(
    job: &super::JobObject,
) -> Result<crate::win_process::JobVerification, WeftonError> {
    let first = query_job_once(job)?;
    if !matches!(
        first,
        crate::win_process::JobVerification::ActiveProcesses(count) if count > 0
    ) {
        return Ok(first);
    }
    let deadline = std::time::Instant::now() + JOB_SETTLE_WINDOW;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let latest = query_job_once(job)?;
        if !matches!(
            latest,
            crate::win_process::JobVerification::ActiveProcesses(count) if count > 0
        ) {
            return Ok(latest);
        }
        if std::time::Instant::now() >= deadline {
            return Ok(latest);
        }
    }
}

#[allow(unsafe_code)]
pub(crate) fn begin_terminate_job(job: &super::JobObject) -> Result<(), WeftonError> {
    use windows::Win32::System::JobObjects::TerminateJobObject;
    // SAFETY: `job.handle` is a live owned job handle.
    unsafe { TerminateJobObject(job.handle, 1) }.map_err(|error| {
        super::mapping::job_error(
            "terminate_failed",
            "windows job termination failed",
            Some(error.code().0 as u32),
        )
    })
}

pub(crate) fn terminate_timeout() -> WeftonError {
    super::mapping::timeout_error(
        "terminate_timeout",
        "windows job termination timed out with processes still active",
    )
}

pub(super) fn terminate_job(
    job: &super::JobObject,
    deadline: std::time::Instant,
) -> Result<crate::win_process::JobVerification, WeftonError> {
    begin_terminate_job(job)?;
    loop {
        match query_job_once(job)? {
            done @ crate::win_process::JobVerification::ActiveProcesses(0) => return Ok(done),
            _ => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Err(terminate_timeout());
                }
                std::thread::sleep(left.min(std::time::Duration::from_millis(10)));
            }
        }
    }
}

#[allow(unsafe_code)]
pub(super) fn process_id(process: &super::OwnedProcessHandle) -> u32 {
    // SAFETY: `process.state.process` is a live owned process handle.
    unsafe { windows::Win32::System::Threading::GetProcessId(process.state.process) }
}

#[allow(unsafe_code)]
pub(super) fn wait_process_bounded(
    process: &super::OwnedProcessHandle,
    deadline: std::time::Instant,
) -> Result<u32, WeftonError> {
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let millis = super::mapping::wait_timeout_millis(remaining);
    // SAFETY: `process.state.process` is a live owned process handle; `code` is stack-owned.
    let waited = unsafe { WaitForSingleObject(process.state.process, millis) };
    if waited == WAIT_OBJECT_0 {
        let mut code = 0u32;
        unsafe { GetExitCodeProcess(process.state.process, &mut code) }.map_err(|error| {
            super::mapping::job_error(
                "wait_failed",
                "windows child exit code read failed",
                Some(error.code().0 as u32),
            )
        })?;
        // A restricted child that ends with STATUS_DLL_INIT_FAILED (what user32 / win32k give a
        // process they cannot attach to its station and desktop) is reported as a named refusal,
        // never a silent dead child. The code alone cannot prove the child ran nothing of its
        // own (a child may exit with it), and the refusal text says only that.
        if let Some(desktop) = process
            .state
            .desktop
            .as_ref()
            .filter(|desktop| desktop.restricted)
            && code == super::restricted::STATUS_DLL_INIT_FAILED
        {
            let target = String::from_utf16_lossy(&desktop.target);
            return Err(super::restricted::restricted_child_init_failed(
                code,
                target.trim_end_matches('\0'),
            ));
        }
        return Ok(code);
    }
    if waited == WAIT_FAILED {
        let code = unsafe { windows::Win32::Foundation::GetLastError() }.0;
        return Err(super::mapping::job_error(
            "wait_failed",
            "windows child wait failed",
            Some(code),
        ));
    }
    Err(super::mapping::timeout_error(
        "wait_timeout",
        "bounded process wait timed out before the child exited",
    ))
}

#[allow(unsafe_code)]
pub(crate) fn job_members(job: &super::JobObject) -> Result<Vec<u32>, WeftonError> {
    use windows::Win32::System::JobObjects::{JOBOBJECTINFOCLASS, QueryInformationJobObject};
    let mut capacity = 16usize;
    loop {
        let mut buffer = vec![0usize; capacity + 2];
        let result = unsafe {
            QueryInformationJobObject(
                Some(job.handle),
                JOBOBJECTINFOCLASS(3),
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(buffer.as_slice()) as u32,
                None,
            )
        };
        if result.is_ok() {
            let counts = buffer.as_ptr().cast::<u32>();
            let (assigned, listed) = unsafe { (*counts, *counts.add(1)) };
            if assigned == listed && listed as usize <= capacity {
                let pids = unsafe { counts.add(2).cast::<usize>() };
                return (0..listed as usize)
                    .map(|i| {
                        u32::try_from(unsafe { *pids.add(i) }).map_err(|_| {
                            super::mapping::job_error(
                                "job_members_invalid",
                                "invalid Windows job pid",
                                None,
                            )
                        })
                    })
                    .collect();
            }
        } else if result.as_ref().is_err_and(|error| {
            error.code()
                != windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_MORE_DATA.0)
        }) {
            return Err(super::mapping::job_error(
                "job_members_unavailable",
                "windows job member query failed",
                None,
            ));
        }
        capacity *= 2;
        if capacity > 65_536 {
            return Err(super::mapping::job_error(
                "job_members_unavailable",
                "windows job member query grew beyond bound",
                None,
            ));
        }
    }
}

#[allow(unsafe_code)]
pub(crate) fn open_process_wait_handle(pid: u32) -> Result<super::WaitHandle, WeftonError> {
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    }
    .map_err(|error| {
        super::mapping::job_error(
            "process_probe_failed",
            "windows process wait handle open failed",
            Some(error.code().0 as u32),
        )
    })?;
    Ok(super::WaitHandle { handle })
}

#[allow(unsafe_code)]
pub(crate) fn wait_handle_signaled(
    handle: &super::WaitHandle,
    timeout: std::time::Duration,
) -> bool {
    use windows::Win32::System::Threading::WaitForSingleObject;
    let millis = super::mapping::wait_timeout_millis(timeout);
    unsafe { WaitForSingleObject(handle.handle, millis) == WAIT_OBJECT_0 }
}

impl Drop for super::WaitHandle {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

pub(crate) fn owned_process_creation_time(
    process: &super::OwnedProcessHandle,
) -> Result<u64, WeftonError> {
    super::identity::owned_creation(process)
}

#[allow(unsafe_code)]
pub(crate) fn process_creation_time(pid: u32) -> Result<Option<u64>, WeftonError> {
    use windows::Win32::Foundation::{FILETIME, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        WaitForSingleObject,
    };
    let handle = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    } {
        Ok(handle) => handle,
        Err(error) if super::mapping::process_absent_hresult(error.code().0) => {
            return Ok(None);
        }
        Err(error) => {
            return Err(super::mapping::job_error(
                "process_probe_failed",
                "windows process creation query failed",
                Some(error.code().0 as u32),
            ));
        }
    };
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    let queried = unsafe { GetProcessTimes(handle, created, exited, kernel, user) };
    let exited_already = unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0;
    let creation = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    unsafe {
        let _ = CloseHandle(handle);
    }
    queried.map_err(|error| {
        super::mapping::job_error(
            "process_probe_failed",
            "windows process creation query failed",
            Some(error.code().0 as u32),
        )
    })?;
    if exited_already {
        return Ok(None);
    }
    Ok(Some(creation))
}

#[allow(unsafe_code)]
pub(crate) fn process_priority_class_by_pid(pid: u32) -> Result<u32, WeftonError> {
    use windows::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.map_err(|error| {
            super::mapping::job_error(
                "process_probe_failed",
                "windows process priority query failed",
                Some(error.code().0 as u32),
            )
        })?;
    let class = unsafe { GetPriorityClass(handle) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    Ok(class)
}

#[allow(unsafe_code)]
unsafe extern "system" fn enum_visible_cb(
    hwnd: windows::Win32::Foundation::HWND,
    param: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    let ctx = unsafe { &mut *(param.0 as *mut VisibleCtx) };
    let mut pid = 0u32;
    unsafe { (ctx.pid_of)(hwnd, &mut pid) };
    if pid == ctx.target && unsafe { (ctx.visible)(hwnd) }.as_bool() {
        ctx.found = true;
    }
    windows::core::BOOL(1)
}

struct VisibleCtx {
    target: u32,
    found: bool,
    visible: unsafe extern "system" fn(windows::Win32::Foundation::HWND) -> windows::core::BOOL,
    pid_of: unsafe extern "system" fn(windows::Win32::Foundation::HWND, *mut u32) -> u32,
}

#[allow(unsafe_code)]
pub(crate) fn process_has_visible_window(pid: u32) -> Result<bool, WeftonError> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::core::{BOOL, PCWSTR};
    type EnumWindowsFn = unsafe extern "system" fn(
        Option<unsafe extern "system" fn(HWND, LPARAM) -> BOOL>,
        LPARAM,
    ) -> BOOL;
    let fail = |reason: &str| super::mapping::job_error("window_check_failed", reason, None);
    let wide: Vec<u16> = "user32.dll"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let user32 = LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|_| fail("user32 is unavailable"))?;
        let load = |bytes: &[u8]| GetProcAddress(user32, windows::core::PCSTR(bytes.as_ptr()));
        let enumerator: EnumWindowsFn = std::mem::transmute_copy(
            &load(c"EnumWindows".to_bytes_with_nul())
                .ok_or_else(|| fail("EnumWindows is unavailable"))?,
        );
        let visible: VisibleCtxVisible = std::mem::transmute_copy(
            &load(c"IsWindowVisible".to_bytes_with_nul())
                .ok_or_else(|| fail("IsWindowVisible is unavailable"))?,
        );
        let pid_of: VisibleCtxPid = std::mem::transmute_copy(
            &load(c"GetWindowThreadProcessId".to_bytes_with_nul())
                .ok_or_else(|| fail("GetWindowThreadProcessId is unavailable"))?,
        );
        let mut ctx = VisibleCtx {
            target: pid,
            found: false,
            visible,
            pid_of,
        };
        let enumerated = enumerator(
            Some(enum_visible_cb),
            LPARAM(&mut ctx as *mut VisibleCtx as isize),
        );
        let _ = windows::Win32::Foundation::FreeLibrary(user32);
        super::mapping::visible_window_result(enumerated.as_bool(), ctx.found)
    }
}

type VisibleCtxVisible =
    unsafe extern "system" fn(windows::Win32::Foundation::HWND) -> windows::core::BOOL;
type VisibleCtxPid = unsafe extern "system" fn(windows::Win32::Foundation::HWND, *mut u32) -> u32;

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    ppid: u32,
    base_priority: i32,
    flags: u32,
    exe: [u16; 260],
}

pub(crate) fn install_sid_holders(sids: &[String]) -> Result<Vec<(String, u32)>, WeftonError> {
    if sids.is_empty() {
        return Ok(Vec::new());
    }
    let mut pids = Vec::new();
    walk_processes(&mut |entry| pids.push(entry.pid))
        .map_err(|_| super::restricted::install_holder_unknown("process_walk", 0))?;
    let me = std::process::id();
    let mut live: Vec<(String, u32)> = Vec::new();
    for pid in pids.into_iter().filter(|pid| *pid != 0 && *pid != me) {
        let held = restricted_token::process_restricting_sids(pid)
            .map_err(|code| super::restricted::install_holder_unknown("process_token", code))?;
        for sid in sids {
            if held
                .as_ref()
                .is_some_and(|held| held.iter().any(|item| item.eq_ignore_ascii_case(sid)))
                && !live.iter().any(|(known, _)| known == sid)
            {
                live.push((sid.clone(), pid));
            }
        }
    }
    Ok(live)
}

#[allow(unsafe_code)]
pub(crate) fn child_processes(ppid: u32) -> Result<Vec<(u32, String)>, WeftonError> {
    let mut out = Vec::new();
    walk_processes(&mut |entry| {
        if entry.ppid == ppid {
            let len = entry
                .exe
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(entry.exe.len());
            out.push((entry.pid, String::from_utf16_lossy(&entry.exe[..len])));
        }
    })?;
    Ok(out)
}

#[allow(unsafe_code)]
fn walk_processes(visit: &mut dyn FnMut(&ProcessEntry)) -> Result<(), WeftonError> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::core::PCWSTR;
    type SnapshotFn = unsafe extern "system" fn(u32, u32) -> HANDLE;
    type WalkFn = unsafe extern "system" fn(HANDLE, *mut ProcessEntry) -> windows::core::BOOL;
    const SNAPSHOT_PROCESS: u32 = 2;
    let fail = |reason: &str| super::mapping::job_error("descendant_check_failed", reason, None);
    let wide: Vec<u16> = "kernel32.dll"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let kernel32 = LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|_| fail("kernel32 is unavailable"))?;
        let load = |bytes: &[u8]| GetProcAddress(kernel32, windows::core::PCSTR(bytes.as_ptr()));
        let snapshot: SnapshotFn = std::mem::transmute_copy(
            &load(c"CreateToolhelp32Snapshot".to_bytes_with_nul())
                .ok_or_else(|| fail("toolhelp snapshot is unavailable"))?,
        );
        let first: WalkFn = std::mem::transmute_copy(
            &load(c"Process32FirstW".to_bytes_with_nul())
                .ok_or_else(|| fail("toolhelp walk is unavailable"))?,
        );
        let next: WalkFn = std::mem::transmute_copy(
            &load(c"Process32NextW".to_bytes_with_nul())
                .ok_or_else(|| fail("toolhelp walk is unavailable"))?,
        );
        let handle = snapshot(SNAPSHOT_PROCESS, 0);
        if handle.is_invalid() {
            let _ = windows::Win32::Foundation::FreeLibrary(kernel32);
            return Err(fail("toolhelp snapshot failed"));
        }
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = std::mem::size_of::<ProcessEntry>() as u32;
        if first(handle, &mut entry).as_bool() {
            loop {
                visit(&entry);
                if !next(handle, &mut entry).as_bool() {
                    break;
                }
            }
        }
        let _ = CloseHandle(handle);
        let _ = windows::Win32::Foundation::FreeLibrary(kernel32);
        Ok(())
    }
}
