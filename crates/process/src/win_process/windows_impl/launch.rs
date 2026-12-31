use super::*;
use std::os::windows::io::FromRawHandle as _;

fn test_spawn_boundary_hook(child_pid: u32) {
    // Crash-fixture only: compiled out of default/production builds so no
    // environment variable can re-enable file writes or launch pauses there.
    #[cfg(feature = "test-runtime")]
    {
        if std::env::var("WEFTON_TEST_MXC_OS_CASE").as_deref() != Ok("crash-window") {
            return;
        }
        if let Ok(path) = std::env::var("WINLIFT_TEST_SPAWN_PID_FILE")
            && !path.is_empty()
        {
            let _ = std::fs::write(&path, child_pid.to_string());
        }
        if let Ok(pause) = std::env::var("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS")
            && let Ok(millis) = pause.parse::<u64>()
            && (1..=10_000).contains(&millis)
        {
            std::thread::sleep(std::time::Duration::from_millis(millis));
        }
    }
    #[cfg(not(feature = "test-runtime"))]
    let _ = child_pid;
}

pub(in crate::win_process) struct PrivateDesktop {
    pub(super) station: *mut std::ffi::c_void,
    pub(super) desktop: *mut std::ffi::c_void,
    pub(super) descriptor: *mut std::ffi::c_void,
    pub(super) desktop_descriptor: *mut std::ffi::c_void,
    pub(super) target: Vec<u16>,
    /// The desktop of a restricted launch tree (init failures are mapped to a refusal).
    pub(super) restricted: bool,
}

#[allow(unsafe_code)]
unsafe impl Send for PrivateDesktop {}

#[allow(unsafe_code)]
impl Drop for PrivateDesktop {
    fn drop(&mut self) {
        unsafe {
            if !self.desktop.is_null() {
                desktop::close_user_object(self.desktop, true);
            }
            if !self.station.is_null() {
                desktop::close_user_object(self.station, false);
            }
            for descriptor in [self.descriptor, self.desktop_descriptor] {
                if !descriptor.is_null() {
                    let _ = windows::Win32::Foundation::LocalFree(Some(
                        windows::Win32::Foundation::HLOCAL(descriptor),
                    ));
                }
            }
        }
    }
}

#[allow(unsafe_code)]
pub(in crate::win_process::windows_impl) fn user32_fn(
    lib: windows::Win32::Foundation::HMODULE,
    name: windows::core::PCSTR,
) -> Option<*const std::ffi::c_void> {
    unsafe {
        windows::Win32::System::LibraryLoader::GetProcAddress(lib, name)
            .map(|function| function as *const std::ffi::c_void)
    }
}

#[allow(unsafe_code)]
pub(in crate::win_process::windows_impl) fn load_system32(
    name: &str,
) -> Option<windows::Win32::Foundation::HMODULE> {
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::PCWSTR;
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok() }
}

#[allow(unsafe_code)]
fn peb_desktop_name(process: HANDLE) -> Option<String> {
    type NtQueryFn =
        unsafe extern "system" fn(HANDLE, i32, *mut std::ffi::c_void, u32, *mut u32) -> i32;
    type ReadFn = unsafe extern "system" fn(
        HANDLE,
        *const std::ffi::c_void,
        *mut std::ffi::c_void,
        usize,
        *mut usize,
    ) -> i32;
    unsafe {
        let existing_module = |name: &str| {
            let wide = super::super::mapping::encode_wide_null(name);
            windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::PCWSTR(
                wide.as_ptr(),
            ))
            .ok()
        };
        let lib = existing_module("ntdll.dll")?;
        let query_addr = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"NtQueryInformationProcess".as_ptr() as *const u8),
        )?;
        let read_addr = windows::Win32::System::LibraryLoader::GetProcAddress(
            existing_module("kernel32.dll")?,
            windows::core::PCSTR(c"ReadProcessMemory".as_ptr() as *const u8),
        )?;
        let query: NtQueryFn = std::mem::transmute_copy(&query_addr);
        let read: ReadFn = std::mem::transmute_copy(&read_addr);
        let mut basic = [0usize; 6];
        let mut returned = 0u32;
        if query(
            process,
            0,
            basic.as_mut_ptr().cast::<std::ffi::c_void>(),
            std::mem::size_of_val(&basic) as u32,
            &mut returned,
        ) != 0
        {
            return None;
        }
        let peb = basic[1] as *const std::ffi::c_void;
        if peb.is_null() {
            return None;
        }
        let read_ptr = |address: *const std::ffi::c_void| -> Option<usize> {
            let mut value = 0usize;
            let mut done = 0usize;
            if read(
                process,
                address,
                std::ptr::addr_of_mut!(value).cast::<std::ffi::c_void>(),
                std::mem::size_of::<usize>(),
                &mut done,
            ) == 0
            {
                return None;
            }
            Some(value)
        };
        let params = read_ptr(peb.byte_add(0x20))? as *const std::ffi::c_void;
        if params.is_null() {
            return None;
        }
        let mut unicode = [0u8; 16];
        let mut done = 0usize;
        if read(
            process,
            params.byte_add(0xC0),
            unicode.as_mut_ptr().cast::<std::ffi::c_void>(),
            16,
            &mut done,
        ) == 0
        {
            return None;
        }
        if unicode == [0u8; 16]
            && read(
                process,
                params.byte_add(0xE0),
                unicode.as_mut_ptr().cast::<std::ffi::c_void>(),
                16,
                &mut done,
            ) == 0
        {
            return None;
        }
        let length = u16::from_ne_bytes([unicode[0], unicode[1]]) as usize;
        let buffer =
            usize::from_ne_bytes(unicode[8..16].try_into().ok()?) as *const std::ffi::c_void;
        if buffer.is_null() || length == 0 || length > 1024 {
            return None;
        }
        let mut bytes = vec![0u8; length];
        if read(
            process,
            buffer,
            bytes.as_mut_ptr().cast::<std::ffi::c_void>(),
            length,
            &mut done,
        ) == 0
        {
            return None;
        }
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_ne_bytes(*pair))
            .collect();
        Some(String::from_utf16_lossy(&units))
    }
}

#[allow(unsafe_code)]
fn set_memory_priority_low(process: HANDLE) -> bool {
    type SetFn = unsafe extern "system" fn(HANDLE, i32, *const std::ffi::c_void, u32) -> i32;
    type GetFn = unsafe extern "system" fn(HANDLE, i32, *mut std::ffi::c_void, u32) -> i32;
    unsafe {
        let Some(lib) = load_system32("kernel32.dll") else {
            return false;
        };
        let (Some(set_addr), Some(get_addr)) = (
            windows::Win32::System::LibraryLoader::GetProcAddress(
                lib,
                windows::core::PCSTR(c"SetProcessInformation".as_ptr() as *const u8),
            ),
            windows::Win32::System::LibraryLoader::GetProcAddress(
                lib,
                windows::core::PCSTR(c"GetProcessInformation".as_ptr() as *const u8),
            ),
        ) else {
            let _ = windows::Win32::Foundation::FreeLibrary(lib);
            return false;
        };
        let set_info: SetFn = std::mem::transmute_copy(&set_addr);
        let get_info: GetFn = std::mem::transmute_copy(&get_addr);
        let low: u32 = 2;
        if set_info(
            process,
            0,
            std::ptr::addr_of!(low).cast::<std::ffi::c_void>(),
            4,
        ) == 0
        {
            let _ = windows::Win32::Foundation::FreeLibrary(lib);
            return false;
        }
        let mut queried: u32 = 0;
        let ok = get_info(
            process,
            0,
            std::ptr::addr_of_mut!(queried).cast::<std::ffi::c_void>(),
            4,
        ) != 0
            && queried == 2;
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        ok
    }
}

#[allow(unsafe_code)]
fn child_image_matches_pinned(process: HANDLE, pinned: &std::fs::File) -> bool {
    type QueryFn = unsafe extern "system" fn(HANDLE, u32, *mut u16, *mut u32) -> i32;
    unsafe {
        let Some(lib) = load_system32("kernel32.dll") else {
            return false;
        };
        let Some(address) = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"QueryFullProcessImageNameW".as_ptr() as *const u8),
        ) else {
            let _ = windows::Win32::Foundation::FreeLibrary(lib);
            return false;
        };
        let query: QueryFn = std::mem::transmute_copy(&address);
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let ok = query(process, 0, buffer.as_mut_ptr(), &mut length);
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        if ok == 0 || length == 0 || length as usize > buffer.len() {
            return false;
        }
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        let Ok(named) = std::fs::File::open(std::path::Path::new(&path)) else {
            return false;
        };
        let (Ok(a), Ok(b)) = (
            winapi_util::file::information(pinned),
            winapi_util::file::information(&named),
        ) else {
            return false;
        };
        a.volume_serial_number() == b.volume_serial_number() && a.file_index() == b.file_index()
    }
}

#[allow(unsafe_code)]
pub(super) fn is_in_job_raw(job: &super::super::JobObject, process: HANDLE) -> bool {
    use windows::{Win32::System::JobObjects::IsProcessInJob, core::BOOL};
    let mut member = BOOL(0);
    unsafe { IsProcessInJob(process, Some(job.handle), &mut member) }.is_ok() && member.as_bool()
}

fn verify_suspended(
    job: &super::super::JobObject,
    process: HANDLE,
    desktop: &PrivateDesktop,
    pinned: Option<&std::fs::File>,
) -> Result<(), WeftonError> {
    let fail = |message: &str| super::super::mapping::job_error("policy_failed", message, None);
    if !is_in_job_raw(job, process) {
        return Err(fail("windows child is not in its job"));
    }
    let snapshot = job_snapshot(job)?;
    snapshot.limits.validate()?;
    if !snapshot.nfr_flags_verified {
        return Err(fail("windows job limits verification failed"));
    }
    if process_priority_class(process) != Some(0x4000) {
        return Err(fail("windows child priority verification failed"));
    }
    if !set_memory_priority_low(process) {
        return Err(fail("windows child memory priority verification failed"));
    }
    let expected = String::from_utf16_lossy(&desktop.target);
    let expected = expected.trim_end_matches('\0');
    if peb_desktop_name(process).as_deref() != Some(expected) {
        return Err(fail("windows child desktop verification failed"));
    }
    match desktop::station_flags(desktop.station) {
        Some(flags) if flags & 0x1 == 0 => {}
        _ => return Err(fail("windows child station visibility verification failed")),
    }
    if let Some(pinned) = pinned
        && !child_image_matches_pinned(process, pinned)
    {
        return Err(fail("windows child image identity verification failed"));
    }
    Ok(())
}

pub(in crate::win_process) struct SuspendedChild {
    info: windows::Win32::System::Threading::PROCESS_INFORMATION,
    desktop: PrivateDesktop,
    stdin_file: Option<std::fs::File>,
    stdout_file: Option<std::fs::File>,
    stderr_file: Option<std::fs::File>,
    spawn_start: std::time::Instant,
    deadline: wefton_contracts::platform_records::PlatformDeadline,
    resumed: bool,
}

impl SuspendedChild {
    pub(in crate::win_process) fn process(&self) -> HANDLE {
        self.info.hProcess
    }

    #[allow(unsafe_code)]
    pub(in crate::win_process) fn recovery_identity(
        &self,
        job: &super::super::JobObject,
    ) -> Result<(u32, u64), WeftonError> {
        use windows::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
        let denied = || {
            super::super::mapping::job_error(
                "job_binding_unavailable",
                "windows Job recovery evidence unavailable",
                None,
            )
        };
        let snapshot = job_snapshot(job)?;
        let mut flags = 0_u32;
        if !snapshot.nfr_flags_verified
            || !is_in_job_raw(job, self.info.hProcess)
            || unsafe { GetHandleInformation(job.handle, &mut flags) }.is_err()
            || flags & HANDLE_FLAG_INHERIT.0 != 0
        {
            return Err(denied());
        }
        let creation = super::super::identity::handle_creation(self.info.hProcess)
            .filter(|created| *created != 0)
            .ok_or_else(denied)?;
        if self.info.dwProcessId == 0 {
            return Err(denied());
        }
        Ok((self.info.dwProcessId, creation))
    }

    #[allow(unsafe_code)]
    pub(in crate::win_process) fn assign_extra_job(
        &self,
        job: &super::super::JobObject,
    ) -> Result<(), WeftonError> {
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;
        unsafe { AssignProcessToJobObject(job.handle, self.info.hProcess) }.map_err(|error| {
            super::super::mapping::job_error(
                "assign_failed",
                "windows child job assignment failed",
                Some(error.code().0 as u32),
            )
        })?;
        if !is_in_job_raw(job, self.info.hProcess) {
            return Err(super::super::mapping::job_error(
                "assign_failed",
                "windows child job assignment unverified",
                None,
            ));
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    fn terminate(&mut self) -> bool {
        use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};
        unsafe {
            let _ = TerminateProcess(self.info.hProcess, 1);
            let millis = std::time::Duration::from_millis(self.deadline.remaining_ms)
                .saturating_sub(self.spawn_start.elapsed())
                .as_millis()
                .min(5000) as u32;
            WaitForSingleObject(self.info.hProcess, millis) == WAIT_OBJECT_0
        }
    }

    fn failed_resume(&self, terminated: bool, win32: Option<u32>) -> WeftonError {
        use wefton_foundation::core_error::JsonValue;
        let mut error =
            super::super::mapping::job_error("resume_failed", "windows child resume failed", win32);
        error.details.insert(
            "child_terminated".into(),
            JsonValue::String(terminated.to_string()),
        );
        if !terminated
            && let Some(created) = super::super::identity::handle_creation(self.info.hProcess)
        {
            error.details.insert(
                "child_pid".into(),
                JsonValue::String(self.info.dwProcessId.to_string()),
            );
            error.details.insert(
                "child_creation".into(),
                JsonValue::String(created.to_string()),
            );
        }
        error
    }

    #[allow(unsafe_code)]
    pub(in crate::win_process) fn resume(
        mut self,
    ) -> Result<super::super::OwnedProcessHandle, WeftonError> {
        if super::super::mapping::spawn_expired(
            &self.deadline,
            self.spawn_start.elapsed(),
            std::time::SystemTime::now(),
        ) {
            // The child was created but never resumed: report the timeout as
            // unconfirmed cleanup and retain the created identity so callers
            // can reconcile instead of certifying an unobserved death.
            use wefton_foundation::core_error::JsonValue;
            let mut error = super::super::mapping::timeout_error(
                "spawn_deadline_expired",
                "windows child spawn deadline expired before resume",
            );
            error
                .details
                .insert("child_terminated".into(), JsonValue::String("false".into()));
            if let Some(created) = super::super::identity::handle_creation(self.info.hProcess) {
                error.details.insert(
                    "child_pid".into(),
                    JsonValue::String(self.info.dwProcessId.to_string()),
                );
                error.details.insert(
                    "child_creation".into(),
                    JsonValue::String(created.to_string()),
                );
            }
            return Err(error);
        }
        #[cfg(feature = "test-runtime")]
        if super::super::test_boundary::spawn_suspended_unconfirmed() {
            return Err(self.failed_resume(false, None));
        }
        if unsafe { windows::Win32::System::Threading::ResumeThread(self.info.hThread) } == u32::MAX
        {
            let code = unsafe { windows::Win32::Foundation::GetLastError() }.0;
            let terminated = self.terminate();
            return Err(self.failed_resume(terminated, Some(code)));
        }
        self.resumed = true;
        unsafe {
            let _ = CloseHandle(self.info.hThread);
        }
        let desktop = std::mem::replace(
            &mut self.desktop,
            PrivateDesktop {
                station: std::ptr::null_mut(),
                desktop: std::ptr::null_mut(),
                descriptor: std::ptr::null_mut(),
                desktop_descriptor: std::ptr::null_mut(),
                target: Vec::new(),
                restricted: false,
            },
        );
        Ok(super::super::OwnedProcessHandle {
            state: ProcessState {
                process: self.info.hProcess,
                stdin: Mutex::new(self.stdin_file.take()),
                stdout: Mutex::new(self.stdout_file.take()),
                stderr: Mutex::new(self.stderr_file.take()),
                desktop: Some(desktop),
            },
        })
    }
}

#[allow(unsafe_code)]
impl Drop for SuspendedChild {
    fn drop(&mut self) {
        if !self.resumed {
            let _ = self.terminate();
            unsafe {
                let _ = CloseHandle(self.info.hThread);
                let _ = CloseHandle(self.info.hProcess);
            }
        }
    }
}

/// The parent's copies of the three ends a child is created with (stdin, stdout, stderr).
/// Created non-inheritable; closed on drop.
struct ChildEnds([HANDLE; 3]);

impl ChildEnds {
    #[allow(unsafe_code)]
    fn arm(&self) -> windows::core::Result<()> {
        let (mask, value) = super::super::mapping::set_inherit_args();
        debug_assert_eq!(mask, HANDLE_FLAG_INHERIT.0);
        for handle in self.0 {
            // SAFETY: each handle is a live end owned by this value.
            unsafe { SetHandleInformation(handle, mask, HANDLE_FLAGS(value)) }?;
        }
        Ok(())
    }
}

impl Drop for ChildEnds {
    fn drop(&mut self) {
        for handle in self.0 {
            close_raw(handle);
        }
    }
}

/// Runs the create call with the child's ends inheritable for exactly that call. The ends are
/// armed inside the listed spawn section and closed before it ends on every path (success,
/// refusal, failed arming), so no spawn that copies all inheritable handles can take them and
/// nothing but the child holds its output open once it is created.
fn create_with_ends(
    ends: ChildEnds,
    create: impl FnOnce() -> windows::core::Result<()>,
) -> Result<(), WeftonError> {
    let fail = |reason: &str, message: &str, error: windows::core::Error| {
        super::super::mapping::job_error(reason, message, Some(error.code().0 as u32))
    };
    let _section = wefton_foundation::spawn_gate::listed_section();
    // Bound after the section guard, so it is dropped (closed) before the section ends.
    let ends = ends;
    ends.arm()
        .map_err(|error| fail("pipe_failed", "windows capture pipe setup failed", error))?;
    let created =
        create().map_err(|error| fail("spawn_failed", "windows child spawn failed", error));
    drop(ends);
    created
}

#[allow(unsafe_code)]
pub(in crate::win_process) fn spawn_suspended_impl(
    job: &super::super::JobObject,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    policy: super::super::SpawnPolicy<'_>,
    pinned: Option<&std::fs::File>,
) -> Result<SuspendedChild, WeftonError> {
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_SUSPENDED,
        CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS, EXTENDED_STARTUPINFO_PRESENT,
        PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        STARTUPINFOW, TerminateProcess,
    };
    use windows::core::{PCWSTR, PWSTR};
    let spawn_start = std::time::Instant::now();
    let (pipe_stdin, appcontainer_sid, restricted_plan) = match policy {
        super::super::SpawnPolicy::NullStdin => (false, None, None),
        super::super::SpawnPolicy::Piped => (true, None, None),
        super::super::SpawnPolicy::AppContainer { sid, piped } => (piped, Some(sid), None),
        super::super::SpawnPolicy::Restricted { plan, ledger } => {
            (true, None, Some((plan, ledger)))
        }
    };
    let fail = |reason: &str, message: &str, error: windows::core::Error| {
        super::super::mapping::job_error(reason, message, Some(error.code().0 as u32))
    };
    if super::super::mapping::spawn_expired(
        &request.deadline,
        spawn_start.elapsed(),
        std::time::SystemTime::now(),
    ) {
        return Err(super::super::mapping::timeout_error(
            "spawn_deadline_expired",
            "windows child spawn deadline expired before creation",
        ));
    }
    // Restricted launch: the base token is checked and the token minted before any other object.
    let (restricted, window_ledger) = match restricted_plan {
        Some((plan, ledger)) => {
            let token = super::restricted_token::create_restricted_token(plan)?;
            super::restricted_token::verify_restricted_job(job.handle)?;
            (
                Some((plan, token, super::restricted_token::host_user_sid()?)),
                Some(ledger),
            )
        }
        None => (None, None),
    };
    let is_cmd = super::super::mapping::is_cmd_program(&request.command);
    let command_line = if is_cmd {
        super::super::mapping::build_command_line_cmd(&request.command, &request.argv)
    } else {
        super::super::mapping::build_command_line(&request.command, &request.argv)
    };
    let mut command_wide = super::super::mapping::encode_wide_null(&command_line);
    let program_wide = super::super::mapping::encode_wide_null(&request.command);

    let environment_map = match appcontainer_sid {
        Some(sid) => {
            let parent: wefton_contracts::child_env::ChildEnvironment = std::env::vars_os()
                .map(|(name, value)| {
                    (
                        name.to_string_lossy().into_owned(),
                        value.to_string_lossy().into_owned(),
                    )
                })
                .collect();
            let folder = appcontainer_folder(sid);
            // A new profile folder holds only INetCache, INetCookies, INetHistory and Temp; the
            // child's APPDATA names a folder under it that must exist.
            if let Some(folder) = &folder {
                let _ = std::fs::create_dir_all(
                    std::path::Path::new(folder).join(r"LocalCache\Roaming"),
                );
            }
            super::super::mapping::ensure_appcontainer_environment(
                &request.environment,
                &parent,
                folder.as_deref(),
            )
        }
        None => request.environment.clone(),
    };
    let environment = super::super::mapping::build_environment_block(&environment_map);
    let cwd_wide = super::super::mapping::encode_wide_null(&request.cwd.to_string_lossy());
    let wait = std::time::Duration::from_millis(request.deadline.remaining_ms)
        .saturating_sub(spawn_start.elapsed())
        .min(std::time::Duration::from_secs(15));
    let station = super::super::lock_session_station(wait)?;
    let mut desktop = match &restricted {
        Some((plan, _, owner)) => {
            // Write-ahead: the ledger names this install before any window entry is written.
            window_ledger
                .ok_or_else(|| {
                    super::super::mapping::job_error(
                        "desktop_failed",
                        "a restricted launch needs a window-entry ledger",
                        None,
                    )
                })?
                .record(plan.environment_sid())?;
            desktop::create_restricted_desktop(owner, plan.agent_sid(), plan.environment_sid())?
        }
        None => {
            let desktop = desktop::create_private_desktop(appcontainer_sid)?;
            // Private launches have finished switching stations and have no shared
            // grant to confirm. Restricted launches keep the lock through confirmation.
            drop(station);
            desktop
        }
    };
    if let Some((_, token, _)) = &restricted {
        super::restricted_token::preflight_window_access(token, desktop.station, desktop.desktop)?;
    }
    // Every end is created non-inheritable. The child's three ends become inheritable only for its
    // own create call (`create_with_ends`), so no other spawn can copy them.
    let mut in_read = HANDLE(std::ptr::null_mut());
    let mut in_write = HANDLE(std::ptr::null_mut());
    if pipe_stdin {
        unsafe { CreatePipe(&mut in_read, &mut in_write, None, 65536) }
            .map_err(|error| fail("pipe_failed", "windows stdin pipe creation failed", error))?;
    }

    let mut null_read = HANDLE(std::ptr::null_mut());
    if !pipe_stdin {
        null_read = open_null_stdin()
            .map_err(|error| fail("spawn_failed", "windows null stdin open failed", error))?;
    }
    let mut out_read = HANDLE(std::ptr::null_mut());
    let mut out_write = HANDLE(std::ptr::null_mut());
    let mut err_read = HANDLE(std::ptr::null_mut());
    let mut err_write = HANDLE(std::ptr::null_mut());
    unsafe { CreatePipe(&mut out_read, &mut out_write, None, 65536) }.map_err(|error| {
        if pipe_stdin {
            close_raw(in_read);
            close_raw(in_write);
        } else {
            close_raw(null_read);
        }
        fail("pipe_failed", "windows capture pipe creation failed", error)
    })?;
    unsafe { CreatePipe(&mut err_read, &mut err_write, None, 65536) }.map_err(|error| {
        if pipe_stdin {
            close_raw(in_read);
            close_raw(in_write);
        } else {
            close_raw(null_read);
        }
        close_raw(out_read);
        close_raw(out_write);
        fail("pipe_failed", "windows capture pipe creation failed", error)
    })?;

    let stdin_end = if pipe_stdin { in_read } else { null_read };
    let child_ends = ChildEnds([stdin_end, out_write, err_write]);
    let stdin_file = pipe_stdin.then(|| unsafe { std::fs::File::from_raw_handle(in_write.0) });
    let stdout_file = unsafe { std::fs::File::from_raw_handle(out_read.0) };
    let stderr_file = unsafe { std::fs::File::from_raw_handle(err_read.0) };

    use windows::Win32::Security::{IsValidSid, PSID, SECURITY_CAPABILITIES};
    use windows::Win32::System::Threading::{
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, UpdateProcThreadAttribute,
    };
    let attr_count: u32 = super::super::mapping::spawn_attribute_count(appcontainer_sid.is_some());
    let mut attr_size: usize = 0;
    let _ = unsafe { InitializeProcThreadAttributeList(None, attr_count, Some(0), &mut attr_size) };
    if attr_size == 0 {
        return Err(super::super::mapping::job_error(
            "attribute_failed",
            "windows attribute list sizing failed",
            None,
        ));
    }
    let mut attr_storage = vec![0u8; attr_size];
    let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_storage.as_mut_ptr() as *mut _);
    if let Err(error) = unsafe {
        InitializeProcThreadAttributeList(Some(attr_list), attr_count, Some(0), &mut attr_size)
    } {
        return Err(fail(
            "attribute_failed",
            "windows attribute list init failed",
            error,
        ));
    }
    let attributes = AttributeList(attr_list);
    let inherited = child_ends.0;
    if let Err(error) = unsafe {
        UpdateProcThreadAttribute(
            attributes.0,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(inherited.as_ptr().cast::<std::ffi::c_void>()),
            std::mem::size_of_val(&inherited),
            None,
            None,
        )
    } {
        return Err(fail(
            "attribute_failed",
            "windows handle list attribute failed",
            error,
        ));
    }
    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: PSID(std::ptr::null_mut()),
        Capabilities: std::ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    if let Some(sid_bytes) = appcontainer_sid {
        let sid = PSID(sid_bytes.as_ptr() as *mut std::ffi::c_void);
        if !unsafe { IsValidSid(sid) }.as_bool() {
            return Err(super::super::mapping::job_error(
                "invalid_appcontainer_sid",
                "appcontainer SID failed OS validation",
                None,
            ));
        }
        capabilities.AppContainerSid = sid;
        if let Err(error) = unsafe {
            UpdateProcThreadAttribute(
                attributes.0,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                Some(std::ptr::addr_of!(capabilities).cast::<std::ffi::c_void>()),
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
                None,
                None,
            )
        } {
            return Err(fail(
                "attribute_failed",
                "windows appcontainer attribute failed",
                error,
            ));
        }
    }
    let job_handle = job.handle;
    if let Err(error) = unsafe {
        UpdateProcThreadAttribute(
            attributes.0,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            Some(std::ptr::addr_of!(job_handle).cast::<std::ffi::c_void>()),
            std::mem::size_of::<HANDLE>(),
            None,
            None,
        )
    } {
        return Err(fail(
            "attribute_failed",
            "windows job list attribute failed",
            error,
        ));
    }
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    startup.StartupInfo.wShowWindow = 0;
    startup.StartupInfo.lpDesktop = PWSTR(desktop.target.as_mut_ptr());
    startup.StartupInfo.hStdInput = stdin_end;
    startup.StartupInfo.hStdOutput = out_write;
    startup.StartupInfo.hStdError = err_write;
    startup.lpAttributeList = attributes.0;
    let mut child: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    if super::super::mapping::spawn_expired(
        &request.deadline,
        spawn_start.elapsed(),
        std::time::SystemTime::now(),
    ) {
        return Err(super::super::mapping::timeout_error(
            "spawn_deadline_expired",
            "windows child spawn deadline expired before creation",
        ));
    }
    // cmd needs a console to relay redirected stdin to the program it runs.
    // Give the host shell a hidden, private console while other piped jobs stay detached.
    let console = if pipe_stdin {
        if is_cmd && appcontainer_sid.is_none() {
            CREATE_NEW_CONSOLE
        } else {
            DETACHED_PROCESS
        }
    } else {
        CREATE_NO_WINDOW
    };
    let created = create_with_ends(child_ends, || {
        if let Some((_, token, _)) = &restricted {
            // Fixed flags only (CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, never
            // DETACHED_PROCESS); the three stdio pipes are the only inherited handles.
            super::restricted_token::create_process_as_user(
                token,
                program_wide.as_ptr(),
                command_wide.as_mut_ptr(),
                environment.as_ptr().cast::<std::ffi::c_void>(),
                cwd_wide.as_ptr(),
                std::ptr::addr_of!(startup).cast::<STARTUPINFOW>(),
                &mut child,
            )
        } else {
            unsafe {
                CreateProcessW(
                    PCWSTR(program_wide.as_ptr()),
                    Some(PWSTR(command_wide.as_mut_ptr())),
                    None,
                    None,
                    true,
                    CREATE_SUSPENDED
                        | CREATE_UNICODE_ENVIRONMENT
                        | console
                        | BELOW_NORMAL_PRIORITY_CLASS
                        | EXTENDED_STARTUPINFO_PRESENT,
                    Some(environment.as_ptr().cast::<std::ffi::c_void>()),
                    PCWSTR(cwd_wide.as_ptr()),
                    std::ptr::addr_of!(startup).cast::<STARTUPINFOW>(),
                    &mut child,
                )
            }
        }
    });
    created?;
    test_spawn_boundary_hook(child.dwProcessId);

    let kill_child = |child: &PROCESS_INFORMATION| -> bool {
        use windows::Win32::System::Threading::WaitForSingleObject;
        unsafe {
            let _ = TerminateProcess(child.hProcess, 1);
            let millis = std::time::Duration::from_millis(request.deadline.remaining_ms)
                .saturating_sub(spawn_start.elapsed())
                .as_millis()
                .min(5000) as u32;
            let terminated = WaitForSingleObject(child.hProcess, millis) == WAIT_OBJECT_0;
            let _ = CloseHandle(child.hThread);
            let _ = CloseHandle(child.hProcess);
            terminated
        }
    };
    let fail_child = |child: &PROCESS_INFORMATION, error: &mut WeftonError| {
        use wefton_foundation::core_error::JsonValue;
        let created = super::super::identity::handle_creation(child.hProcess);
        let terminated = kill_child(child);
        error.details.insert(
            "child_terminated".into(),
            JsonValue::String(terminated.to_string()),
        );
        if !terminated && let Some(created) = created {
            error.details.insert(
                "child_pid".into(),
                JsonValue::String(child.dwProcessId.to_string()),
            );
            error.details.insert(
                "child_creation".into(),
                JsonValue::String(created.to_string()),
            );
        }
    };
    // A restricted tree owns its fresh job: on a refusal after creation the whole job (the child
    // and the console host it already got) is ended within the spawn bound, not only the child.
    let empty_restricted_job = |error: &mut WeftonError| {
        if restricted.is_some() {
            let bound = std::time::Duration::from_millis(request.deadline.remaining_ms)
                .saturating_sub(spawn_start.elapsed())
                .min(std::time::Duration::from_secs(5));
            let emptied = matches!(
                terminate_job(job, std::time::Instant::now() + bound),
                Ok(super::super::JobVerification::ActiveProcesses(0))
            );
            error.details.insert(
                "job_emptied".into(),
                wefton_foundation::core_error::JsonValue::String(emptied.to_string()),
            );
        }
    };
    if let Some((plan, _, _)) = &restricted
        && let Err(mut error) =
            super::restricted_token::verify_child_token(child.hProcess, job.handle, plan)
    {
        fail_child(&child, &mut error);
        empty_restricted_job(&mut error);
        return Err(error);
    }
    if appcontainer_sid.is_some()
        && let Err(mut error) = verify_appcontainer_token(child.hProcess)
    {
        fail_child(&child, &mut error);
        return Err(error);
    }
    if let Err(mut error) = verify_suspended(job, child.hProcess, &desktop, pinned) {
        fail_child(&child, &mut error);
        empty_restricted_job(&mut error);
        return Err(error);
    }
    if let Some((plan, _, owner)) = &restricted
        && let Err(mut error) =
            desktop::confirm_session_station(&desktop, owner, plan.environment_sid())
    {
        fail_child(&child, &mut error);
        empty_restricted_job(&mut error);
        return Err(error);
    }
    Ok(SuspendedChild {
        info: child,
        desktop,
        stdin_file,
        stdout_file: Some(stdout_file),
        stderr_file: Some(stderr_file),
        spawn_start,
        deadline: request.deadline.clone(),
        resumed: false,
    })
}

#[cfg(test)]
mod tests {
    use crate::win_process::{JobLimits, SpawnPolicy, create_job_with_limits, identity};
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    static ENV_LOCK: Mutex<()> = Mutex::new(());
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct SavedEnv {
        pid_file: Option<String>,
        pause: Option<String>,
        case: Option<String>,
        _guard: MutexGuard<'static, ()>,
    }

    impl SavedEnv {
        fn take() -> Self {
            let guard = ENV_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Self {
                pid_file: std::env::var("WINLIFT_TEST_SPAWN_PID_FILE").ok(),
                pause: std::env::var("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS").ok(),
                case: std::env::var("WEFTON_TEST_MXC_OS_CASE").ok(),
                _guard: guard,
            }
        }
    }

    impl Drop for SavedEnv {
        fn drop(&mut self) {
            restore("WINLIFT_TEST_SPAWN_PID_FILE", self.pid_file.take());
            restore(
                "WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS",
                self.pause.take(),
            );
            restore("WEFTON_TEST_MXC_OS_CASE", self.case.take());
        }
    }

    #[allow(unsafe_code)]
    fn restore(name: &str, value: Option<String>) {
        // SAFETY: every caller holds ENV_LOCK, so the process environment is
        // mutated by one test thread at a time.
        unsafe {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }

    fn sentinel() -> std::path::PathBuf {
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!("crprocess-01-hook-{}-{id}.txt", std::process::id()))
    }

    fn comspec() -> String {
        std::env::var("ComSpec").expect("ComSpec must be set on the Windows test host")
    }

    fn spawn_request(deadline_ms: u64) -> wefton_execution_ports::process::ProcessSpawnRequest {
        use wefton_contracts::child_env::ChildEnvironment;
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        let mut environment = ChildEnvironment::new();
        for name in [
            "SystemRoot",
            "ComSpec",
            "PATH",
            "PATHEXT",
            "windir",
            "TEMP",
            "TMP",
        ] {
            if let Ok(value) = std::env::var(name) {
                environment.insert(name.to_string(), value);
            }
        }
        wefton_execution_ports::process::ProcessSpawnRequest {
            command: comspec(),
            argv: vec!["/C".to_string(), "exit 0".to_string()],
            cwd: std::env::temp_dir(),
            environment,
            controls: wefton_execution_ports::process::SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "crprocess-01".to_string(),
                phase: "spawn".to_string(),
                remaining_ms: deadline_ms,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        }
    }

    fn detail(error: &wefton_foundation::core_error::WeftonError, key: &str) -> Option<String> {
        match error.details.get(key) {
            Some(wefton_foundation::core_error::JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        }
    }

    #[test]
    #[allow(unsafe_code)]
    fn crprocess_01_prod_hook_inert_without_harness() {
        let _saved = SavedEnv::take();
        let path = sentinel();
        std::fs::write(&path, b"untouched").expect("sentinel must be writable");
        // In default builds the hook is compiled out even when the crash case
        // variable is set; under test-runtime an unrelated case stays inert.
        // SAFETY: SavedEnv holds ENV_LOCK for exclusive environment access.
        unsafe {
            std::env::set_var("WINLIFT_TEST_SPAWN_PID_FILE", &path);
            std::env::set_var("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS", "5000");
            if cfg!(feature = "test-runtime") {
                std::env::set_var("WEFTON_TEST_MXC_OS_CASE", "other-case");
            } else {
                std::env::set_var("WEFTON_TEST_MXC_OS_CASE", "crash-window");
            }
        }
        let start = Instant::now();
        super::test_spawn_boundary_hook(424242);
        let elapsed = start.elapsed();
        let body = std::fs::read(&path).expect("sentinel must survive the hook");
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            body, b"untouched",
            "default build must leave the sentinel alone"
        );
        assert!(
            elapsed < Duration::from_secs(60),
            "default build must not sleep for the injected pause (took {elapsed:?})"
        );
    }

    #[test]
    fn crprocess_01_resume_expiry() {
        let job = create_job_with_limits(&JobLimits::retained_defaults())
            .expect("job creation must succeed");
        let mut suspended =
            super::spawn_suspended_impl(&job, &spawn_request(60_000), SpawnPolicy::NullStdin, None)
                .expect("suspended creation must succeed");
        let pid = suspended.info.dwProcessId;
        assert!(pid > 0, "created child must have a pid");
        let created = identity::handle_creation(suspended.info.hProcess);
        // Expire the deadline after creation but before resume.
        suspended.deadline.remaining_ms = 0;
        let error = match suspended.resume() {
            Ok(_) => panic!("expired resume must not succeed"),
            Err(error) => error,
        };
        assert_eq!(
            detail(&error, "reason").as_deref(),
            Some("spawn_deadline_expired"),
            "expired resume must keep the timeout reason: {error:?}"
        );
        assert_eq!(
            detail(&error, "child_terminated").as_deref(),
            Some("false"),
            "created-but-unresumed child must be reported unconfirmed: {error:?}"
        );
        assert_eq!(
            detail(&error, "child_pid").as_deref(),
            Some(pid.to_string()).as_deref(),
            "expired resume must retain the child pid: {error:?}"
        );
        match (detail(&error, "child_creation"), created) {
            (Some(reported), Some(observed)) => assert_eq!(
                reported,
                observed.to_string(),
                "expired resume must retain the creation identity"
            ),
            (None, None) => {}
            (reported, observed) => {
                panic!("creation identity mismatch: reported={reported:?} observed={observed:?}")
            }
        }
        assert_eq!(
            crate::bounded::spawn_cleanup_for_error(&error),
            crate::bounded::BoundedCleanup::Unconfirmed(error.message.clone()),
            "bounded caller must see unconfirmed cleanup, not verified death"
        );
    }

    #[test]
    fn crprocess_01_resume_expiry_controls() {
        let job = create_job_with_limits(&JobLimits::retained_defaults())
            .expect("job creation must succeed");
        // Pre-create expiry: no child exists, so no identity details are kept
        // and the bounded caller still sees verified absence.
        let error = match super::spawn_suspended_impl(
            &job,
            &spawn_request(0),
            SpawnPolicy::NullStdin,
            None,
        ) {
            Ok(_) => panic!("pre-create expiry must not create a child"),
            Err(error) => error,
        };
        assert_eq!(
            detail(&error, "reason").as_deref(),
            Some("spawn_deadline_expired"),
            "pre-create expiry must keep the timeout reason: {error:?}"
        );
        assert!(
            detail(&error, "child_terminated").is_none(),
            "pre-create expiry must not invent termination evidence: {error:?}"
        );
        assert_eq!(
            crate::bounded::spawn_cleanup_for_error(&error),
            crate::bounded::BoundedCleanup::VerifiedDead,
            "pre-create expiry stays verified absence"
        );
        // Success control: a generous deadline resumes normally.
        let suspended =
            super::spawn_suspended_impl(&job, &spawn_request(60_000), SpawnPolicy::NullStdin, None)
                .expect("suspended creation must succeed");
        match suspended.resume() {
            Ok(_) => {}
            Err(error) => panic!("generous resume must succeed: {error:?}"),
        }
    }

    /// The nested-job check's guard, in the state each failure site leaves it: whatever exists
    /// is ended and confirmed empty, and the site's own cause comes back unchanged (an
    /// unconfirmed cleanup would append "; jobobject-nesting-cleanup-unconfirmed").
    #[test]
    fn nested_probe_ends_and_confirms_every_job_at_each_failure_site() {
        use super::super::NestedProbe;
        let expires = || Instant::now() + Duration::from_secs(30);
        let job = || {
            create_job_with_limits(&JobLimits::retained_defaults())
                .expect("job creation must succeed")
        };
        let suspended = |nested: &crate::win_process::JobObject| {
            super::spawn_suspended_impl(
                nested,
                &spawn_request(60_000),
                SpawnPolicy::NullStdin,
                None,
            )
            .expect("suspended creation must succeed")
        };

        // (a) the nested job could not be created: only the parent exists.
        let mut probe = NestedProbe::new(expires());
        probe.jobs.push(job());
        assert_eq!(
            probe.finish(Err("jobobject-nested-create-failed".into())),
            Err("jobobject-nested-create-failed".into())
        );

        // (b) both jobs exist, the child could not be created.
        let mut probe = NestedProbe::new(expires());
        probe.jobs.extend([job(), job()]);
        assert_eq!(
            probe.finish(Err("jobobject-nesting-spawn: refused".into())),
            Err("jobobject-nesting-spawn: refused".into())
        );

        // (c) the suspended child is only in the nested job (adding the parent failed).
        let mut probe = NestedProbe::new(expires());
        probe.jobs.extend([job(), job()]);
        probe.child = Some(suspended(&probe.jobs[1]));
        assert_eq!(
            probe.finish(Err("jobobject-nesting-assign-unavailable".into())),
            Err("jobobject-nesting-assign-unavailable".into())
        );

        // (d) the child is in both jobs (the membership check failed).
        let mut probe = NestedProbe::new(expires());
        probe.jobs.extend([job(), job()]);
        let child = suspended(&probe.jobs[1]);
        child
            .assign_extra_job(&probe.jobs[0])
            .expect("the child must join the parent job");
        probe.child = Some(child);
        assert_eq!(
            probe.finish(Err("jobobject-nesting-check-unavailable".into())),
            Err("jobobject-nesting-check-unavailable".into())
        );

        // Success: both jobs ended and confirmed.
        let mut probe = NestedProbe::new(expires());
        probe.jobs.extend([job(), job()]);
        let child = suspended(&probe.jobs[1]);
        child
            .assign_extra_job(&probe.jobs[0])
            .expect("the child must join the parent job");
        probe.child = Some(child);
        assert_eq!(probe.finish(Ok(())), Ok(()));

        // A job that cannot be confirmed in time is reported, and the next job is still ended:
        // with the budget already spent, ending the inner job may stay unconfirmed, and the
        // parent's own suspended child (which never exits by itself) must still be killed.
        let mut probe = NestedProbe::new(Instant::now());
        probe.jobs.extend([job(), job()]);
        probe.child = Some(suspended(&probe.jobs[1]));
        let other = suspended(&probe.jobs[0]);
        let parent = super::super::duplicate_job(&probe.jobs[0]).expect("job duplicate");
        let outcome = probe.finish(Ok(()));
        assert!(
            matches!(&outcome, Ok(()))
                || outcome == Err("jobobject-nesting-cleanup-unconfirmed".into()),
            "a spent budget may only add the cleanup refusal: {outcome:?}"
        );
        let ended_by = Instant::now() + Duration::from_secs(10);
        while !matches!(
            super::super::query_job_once(&parent),
            Ok(crate::win_process::JobVerification::ActiveProcesses(0))
        ) {
            assert!(
                Instant::now() < ended_by,
                "the parent job must be ended even when the inner one was not confirmed"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(other);
    }

    /// The check itself at the failure sites reachable from outside: after both jobs exist (no
    /// system folder above the command) and at the spawn (no such program). Each returns its own
    /// cause with no cleanup refusal, and a healthy run still passes.
    #[test]
    fn nested_probe_failure_sites_return_their_cause_after_cleanup() {
        let budget = Duration::from_secs(30);
        assert_eq!(
            super::super::probe_nested_assignment("cmd.exe", budget),
            Err("jobobject-nesting-spawn-unavailable".into())
        );
        let missing = std::env::temp_dir()
            .join(format!("nested-probe-missing-{}", std::process::id()))
            .join("System32")
            .join("cmd.exe");
        let outcome = super::super::probe_nested_assignment(&missing.to_string_lossy(), budget);
        match outcome {
            Err(cause) => assert!(
                cause.starts_with("jobobject-nesting-spawn: ")
                    && !cause.contains("cleanup-unconfirmed"),
                "a failed spawn must keep its own cause: {cause}"
            ),
            Ok(()) => panic!("a missing program must not pass the check"),
        }
        assert_eq!(
            super::super::probe_nested_assignment(&comspec(), budget),
            Ok(())
        );
    }

    /// The child's ends are inheritable only inside the create call, no spawn that copies all
    /// inheritable handles can run meanwhile, and the ends are closed when the call returns,
    /// whether it failed or succeeded.
    #[test]
    #[allow(unsafe_code)]
    fn child_ends_are_inheritable_only_inside_the_create_call_and_closed_on_every_path() {
        use std::io::Read as _;
        use std::os::windows::io::FromRawHandle as _;
        use windows::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
        use windows::Win32::System::Pipes::CreatePipe;
        let inheritable = |handle: HANDLE| {
            let mut flags = 0_u32;
            // SAFETY: the handle is a live pipe end owned by this test until the create returns.
            unsafe { GetHandleInformation(handle, &mut flags) }.is_ok()
                && flags & HANDLE_FLAG_INHERIT.0 != 0
        };
        for fails in [true, false] {
            let mut readers = Vec::new();
            let mut writers = [HANDLE(std::ptr::null_mut()); 3];
            for writer in &mut writers {
                let mut read = HANDLE(std::ptr::null_mut());
                // SAFETY: both out-pointers are stack-owned; the ends are owned below.
                unsafe { CreatePipe(&mut read, writer, None, 0) }.expect("pipe");
                // SAFETY: `read` is a fresh pipe end owned only by this file from here on.
                readers.push(unsafe { std::fs::File::from_raw_handle(read.0) });
            }
            assert!(writers.iter().all(|end| !inheritable(*end)));
            let (sender, receiver) = std::sync::mpsc::channel();
            let created = super::create_with_ends(super::ChildEnds(writers), || {
                assert!(
                    writers.iter().all(|end| inheritable(*end)),
                    "the ends must be inheritable for the create call"
                );
                let sender = sender.clone();
                std::thread::spawn(move || {
                    let _section = wefton_foundation::spawn_gate::inherit_all_section();
                    let _ = sender.send(());
                });
                assert!(
                    receiver.recv_timeout(Duration::from_millis(200)).is_err(),
                    "no spawn that copies all inheritable handles may run during the create call"
                );
                if fails {
                    Err(windows::Win32::Foundation::E_FAIL.into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(created.is_err(), fails);
            if fails {
                assert_eq!(
                    detail(&created.expect_err("refused"), "reason").as_deref(),
                    Some("spawn_failed")
                );
            }
            receiver
                .recv_timeout(Duration::from_secs(10))
                .expect("the waiting spawn must run once the create call is over");
            let (closed, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for mut reader in readers {
                    let mut rest = Vec::new();
                    let read = reader.read_to_end(&mut rest);
                    let _ = closed.send(read.is_ok() && rest.is_empty());
                }
            });
            for _ in 0..3 {
                assert!(
                    ended
                        .recv_timeout(Duration::from_secs(10))
                        .expect("every write end must be closed when the create call returns"),
                    "the pipe must end with nothing written"
                );
            }
        }
    }
}
