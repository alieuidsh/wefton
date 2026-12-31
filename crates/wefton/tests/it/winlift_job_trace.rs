#![allow(unsafe_code)]
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

type Handle = *mut std::ffi::c_void;
type Dword = u32;
type Bool = i32;
const TRUE: Bool = 1;

const DEBUG_PROCESS: Dword = 1;
const CREATE_SUSPENDED: Dword = 0x0000_0004;
const CREATE_NO_WINDOW: Dword = 0x0800_0000;
const CREATE_UNICODE_ENVIRONMENT: Dword = 0x0000_0400;
const BELOW_NORMAL_PRIORITY_CLASS: Dword = 0x0000_4000;
const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: Dword = 0x0000_0008;
const JOB_OBJECT_LIMIT_JOB_MEMORY: Dword = 0x0000_0200;
const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION: i32 = 15;
const STARTF_USESTDHANDLES: Dword = 0x0000_0100;
const HANDLE_FLAG_INHERIT: Dword = 0x0000_0001;
const JOB_OBJECT_MSG_NEW_PROCESS: Dword = 6;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: Dword = 0x0000_2000;
const JOBOBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const JOBOBJECT_ASSOCIATE_COMPLETION_PORT: i32 = 7;
const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
const WAIT_OBJECT_0: Dword = 0;
const GQCS_TIMEOUT_MS: Dword = 200;

#[repr(C)]
struct SecurityAttributes {
    length: Dword,
    descriptor: *mut std::ffi::c_void,
    inherit: Bool,
}

#[repr(C)]
struct StartupInfoW {
    cb: Dword,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: Dword,
    y: Dword,
    x_size: Dword,
    y_size: Dword,
    x_count: Dword,
    y_count: Dword,
    fill_attribute: Dword,
    flags: Dword,
    show_window: u16,
    reserved2: u16,
    reserved2_ptr: *mut u8,
    std_input: Handle,
    std_output: Handle,
    std_error: Handle,
}

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    pid: Dword,
    tid: Dword,
}

#[repr(C)]
#[derive(Default)]
struct JobBasicLimit {
    per_process_time: i64,
    per_job_time: i64,
    limit_flags: Dword,
    minimum_working_set: usize,
    maximum_working_set: usize,
    active_process_limit: Dword,
    affinity: usize,
    priority_class: Dword,
    scheduling_class: Dword,
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_op: u64,
    write_op: u64,
    other_op: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}

#[repr(C)]
struct JobExtendedLimit {
    basic: JobBasicLimit,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

#[repr(C)]
struct DebugEvent {
    code: Dword,
    pid: Dword,
    tid: Dword,
    payload: [usize; 32],
}

#[repr(C)]
struct JobAssociateCompletionPort {
    key: *mut std::ffi::c_void,
    port: Handle,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FileTime {
    low: Dword,
    high: Dword,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *mut SecurityAttributes, name: *const u16) -> Handle;
    fn SetInformationJobObject(
        job: Handle,
        class: i32,
        info: *const std::ffi::c_void,
        len: Dword,
    ) -> Bool;
    fn CreateIoCompletionPort(file: Handle, existing: Handle, key: usize, threads: Dword)
    -> Handle;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
    fn CreatePipe(
        read: *mut Handle,
        write: *mut Handle,
        attributes: *mut SecurityAttributes,
        size: Dword,
    ) -> Bool;
    fn SetHandleInformation(handle: Handle, mask: Dword, flags: Dword) -> Bool;
    fn CreateProcessW(
        app: *const u16,
        command: *mut u16,
        process_attributes: *mut SecurityAttributes,
        thread_attributes: *mut SecurityAttributes,
        inherit: Bool,
        flags: Dword,
        env: *const std::ffi::c_void,
        dir: *const u16,
        startup: *const StartupInfoW,
        info: *mut ProcessInformation,
    ) -> Bool;
    fn ResumeThread(thread: Handle) -> Dword;
    fn WaitForDebugEvent(event: *mut DebugEvent, millis: Dword) -> Bool;
    fn ContinueDebugEvent(pid: Dword, tid: Dword, status: Dword) -> Bool;
    fn WaitForSingleObject(handle: Handle, millis: Dword) -> Dword;
    fn GetExitCodeProcess(process: Handle, code: *mut Dword) -> Bool;
    fn ReadFile(
        file: Handle,
        buf: *mut u8,
        len: Dword,
        read: *mut Dword,
        overlapped: *mut std::ffi::c_void,
    ) -> Bool;
    fn CloseHandle(handle: Handle) -> Bool;
    fn GetQueuedCompletionStatus(
        port: Handle,
        code: *mut Dword,
        key: *mut usize,
        overlapped: *mut *mut std::ffi::c_void,
        millis: Dword,
    ) -> Bool;
    fn OpenProcess(access: Dword, inherit: Bool, pid: Dword) -> Handle;
    fn QueryFullProcessImageNameW(
        process: Handle,
        flags: Dword,
        name: *mut u16,
        size: *mut Dword,
    ) -> Bool;
    fn GetProcessTimes(
        process: Handle,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> Bool;
    fn GetPriorityClass(process: Handle) -> Dword;
    fn GetLastError() -> Dword;
    fn GetLogicalDrives() -> Dword;
    fn GetEnvironmentStringsW() -> *mut u16;
    fn FreeEnvironmentStringsW(block: *mut u16) -> Bool;
    fn GetSystemDirectoryW(buffer: *mut u16, size: Dword) -> Dword;
    fn GetWindowsDirectoryW(buffer: *mut u16, size: Dword) -> Dword;
    fn QueryDosDeviceW(device: *const u16, target: *mut u16, size: Dword) -> Dword;
    fn GetDriveTypeW(root: *const u16) -> Dword;
    fn GetVolumeInformationW(
        root: *const u16,
        volume_name: *mut u16,
        volume_len: Dword,
        serial: *mut Dword,
        max_component: *mut Dword,
        flags: *mut Dword,
        fs_name: *mut u16,
        fs_len: Dword,
    ) -> Bool;
    fn QueryInformationJobObject(
        job: Handle,
        class: i32,
        info: *mut std::ffi::c_void,
        len: Dword,
        returned: *mut Dword,
    ) -> Bool;
}

/// The traced child's environment block: this process's own block, entry
/// for entry and in its order (what a null block would inherit), with the
/// fixture trust of the data root its argv names (`--data-dir`) set
/// explicitly, or removed when that root holds no fixture key. The same
/// rule as `win_verified_endpoints::apply_fixture_trust` for
/// `std::process::Command`, so every Windows launch path in the tests gets
/// the trust one way; inheriting would hand the child whatever a sibling
/// fixture last left in this process.
fn child_environment(args: &[String]) -> Vec<u16> {
    let (seam, trust) = super::win_verified_endpoints::fixture_trust_override(
        super::win_verified_endpoints::data_dir_arg(args),
    );
    let prefix_text = format!("{seam}=");
    let prefix: Vec<u16> = prefix_text.encode_utf16().collect();
    let is_seam = |entry: &[u16]| {
        entry.len() >= prefix.len()
            && String::from_utf16_lossy(&entry[..prefix.len()]).eq_ignore_ascii_case(&prefix_text)
    };
    let mut block = Vec::new();
    unsafe {
        let start = GetEnvironmentStringsW();
        assert!(!start.is_null(), "GetEnvironmentStringsW: {}", last_error());
        let mut at = start;
        while *at != 0 {
            let mut len = 0;
            while *at.add(len) != 0 {
                len += 1;
            }
            let entry = std::slice::from_raw_parts(at, len);
            if !is_seam(entry) {
                block.extend_from_slice(entry);
                block.push(0);
            }
            at = at.add(len + 1);
        }
        FreeEnvironmentStringsW(start);
    }
    if let Some(dir) = trust {
        block.extend(prefix);
        block.extend(dir.as_os_str().encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error() -> Dword {
    unsafe { GetLastError() }
}

fn close(handle: Handle) {
    if !handle.is_null() {
        unsafe { CloseHandle(handle) };
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ProcessEvent {
    pid: Dword,
    image: String,
    creation: u64,
}

fn bind_identity(pid: Dword) -> Option<ProcessEvent> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let event = bind_process_handle(pid, process);
    close(process);
    event
}

fn bind_process_handle(pid: Dword, process: Handle) -> Option<ProcessEvent> {
    unsafe {
        let mut size: Dword = 1024;
        let mut name: Vec<u16> = vec![0; size as usize];
        if QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut size) != TRUE {
            return None;
        }
        let image = String::from_utf16_lossy(&name[..size as usize]);
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        if GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) != TRUE {
            return None;
        }
        let creation = ((creation.high as u64) << 32) | (creation.low as u64);
        (!image.is_empty() && creation != 0).then_some(ProcessEvent {
            pid,
            image,
            creation,
        })
    }
}

fn traced_starts(job: Handle, deadline: std::time::Instant) -> Vec<ProcessEvent> {
    let mut starts = Vec::new();
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "process-start trace deadline expired"
        );
        unsafe {
            let mut event: DebugEvent = std::mem::zeroed();
            if WaitForDebugEvent(&mut event, 50) != TRUE {
                let code = last_error();
                assert!(
                    matches!(code, 121 | 1460),
                    "process-start trace failed: {code}"
                );
                if job_active_processes(job) == Some(0) {
                    return starts.into_iter().flatten().collect();
                }
                continue;
            }
            match event.code {
                3 => {
                    close(event.payload[0] as Handle);
                    starts.push(bind_process_handle(event.pid, event.payload[1] as Handle));
                }
                6 => close(event.payload[0] as Handle),
                _ => {}
            }
            let status = if event.code == 1 && event.payload[0] as u32 != 0x8000_0003 {
                0x8001_0001
            } else {
                0x0001_0002
            };
            assert_eq!(
                ContinueDebugEvent(event.pid, event.tid, status),
                TRUE,
                "debug event continuation failed: {}",
                last_error()
            );
            if starts.last().is_some_and(Option::is_none) {
                panic!(
                    "process-start trace could not bind image and creation time for PID {}",
                    event.pid
                );
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct JobBasicAccounting {
    total_user: i64,
    total_kernel: i64,
    period_user: i64,
    period_kernel: i64,
    page_faults: Dword,
    total_processes: Dword,
    active_processes: Dword,
    terminated_processes: Dword,
}

fn job_active_processes(job: Handle) -> Option<Dword> {
    unsafe {
        let mut info = JobBasicAccounting::default();
        let mut returned: Dword = 0;
        let ok = QueryInformationJobObject(
            job,
            1,
            &mut info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<JobBasicAccounting>() as Dword,
            &mut returned,
        );
        if ok == TRUE {
            Some(info.active_processes)
        } else {
            None
        }
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateDesktopW(
        desktop: *const u16,
        device: *const u16,
        devmode: *mut std::ffi::c_void,
        flags: Dword,
        access: Dword,
        attributes: *mut std::ffi::c_void,
    ) -> Handle;
    fn CloseDesktop(desktop: Handle) -> Bool;
    fn GetProcessWindowStation() -> Handle;
    fn GetThreadDesktop(thread: Dword) -> Handle;
    fn GetUserObjectInformationW(
        object: Handle,
        index: i32,
        info: *mut std::ffi::c_void,
        length: Dword,
        needed: *mut Dword,
    ) -> Bool;
}

fn system_directory() -> String {
    unsafe {
        let mut buffer = vec![0u16; 1024];
        let written = GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as Dword);
        if written == 0 || written as usize >= buffer.len() {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..written as usize])
    }
}

fn windows_directory() -> String {
    unsafe {
        let mut buffer = vec![0u16; 1024];
        let written = GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as Dword);
        if written == 0 || written as usize >= buffer.len() {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..written as usize])
    }
}

fn normalize_image(image: &str) -> String {
    let lowered = image.to_lowercase().replace('/', "\\");
    let without = lowered.strip_prefix("\\\\?\\").unwrap_or(&lowered);
    let without = without.strip_prefix("\\??\\").unwrap_or(without);
    without.to_string()
}

fn raw_object_name(object: Handle) -> Option<String> {
    unsafe {
        let mut needed: Dword = 0;
        let _ = GetUserObjectInformationW(object, 2, std::ptr::null_mut(), 0, &mut needed);
        if needed < 2 {
            return None;
        }
        let mut buffer = vec![0u16; (needed as usize).div_ceil(2)];
        let ok = GetUserObjectInformationW(
            object,
            2,
            buffer.as_mut_ptr().cast::<std::ffi::c_void>(),
            needed,
            &mut needed,
        );
        if ok != TRUE {
            return None;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

struct PrivateDesktop {
    handle: Handle,
    name: String,
    desktop_wide: Vec<u16>,
}

impl Drop for PrivateDesktop {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = CloseDesktop(self.handle);
            }
        }
    }
}

fn private_desktop() -> PrivateDesktop {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let station = raw_object_name(unsafe { GetProcessWindowStation() })
        .expect("window station name unavailable");
    let name = format!(
        "wefton-trace-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let name_wide = wide(&name);
    let handle = unsafe {
        CreateDesktopW(
            name_wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
            0x000f_01ff,
            std::ptr::null_mut(),
        )
    };
    assert!(
        !handle.is_null(),
        "private desktop failed: {}",
        last_error()
    );
    let full = format!("{station}\\{name}");
    PrivateDesktop {
        handle,
        name,
        desktop_wide: wide(&full),
    }
}

fn job_total_processes(job: Handle) -> Option<Dword> {
    unsafe {
        let mut info = JobBasicAccounting::default();
        let mut returned: Dword = 0;
        let ok = QueryInformationJobObject(
            job,
            1,
            &mut info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<JobBasicAccounting>() as Dword,
            &mut returned,
        );
        if ok == TRUE {
            Some(info.total_processes)
        } else {
            None
        }
    }
}

fn merge_events(port: Vec<ProcessEvent>, observed: Vec<ProcessEvent>) -> Vec<ProcessEvent> {
    let mut merged: Vec<ProcessEvent> = Vec::new();
    for event in port.iter().chain(observed.iter()) {
        if event.creation != 0
            && merged
                .iter()
                .any(|existing| existing.pid == event.pid && existing.creation == event.creation)
        {
            continue;
        }
        if event.creation == 0
            && merged
                .iter()
                .any(|existing| existing.pid == event.pid && existing.creation != 0)
        {
            continue;
        }
        if event.creation != 0 {
            merged.retain(|existing| !(existing.pid == event.pid && existing.creation == 0));
        }
        merged.push(event.clone());
    }
    merged
}

fn corroborate_starts(port: &[ProcessEvent], starts: &[ProcessEvent]) {
    for start in starts {
        let unique = starts.iter().filter(|other| other.pid == start.pid).count() == 1;
        assert!(
            port.iter().any(|event| event.pid == start.pid
                && (event.creation == start.creation || (event.creation == 0 && unique))),
            "process start has no matching Job notification: {start:?}"
        );
    }
    for event in port {
        let matching = starts
            .iter()
            .filter(|start| {
                start.pid == event.pid && (start.creation == event.creation || event.creation == 0)
            })
            .count();
        assert!(
            matching == 1 || (matching == 0 && is_console_infrastructure(&event.image)),
            "Job notification has no unambiguous process-start record: {event:?}"
        );
    }
}

fn is_console_infrastructure(image: &str) -> bool {
    let dir = system_directory();
    !dir.is_empty() && normalize_image(image) == normalize_image(&format!("{dir}\\conhost.exe"))
}

fn trace_completeness_error(events: &[ProcessEvent], total: Dword) -> Option<String> {
    let mut distinct: Vec<(Dword, u64)> = Vec::new();
    let mut unbound: Vec<Dword> = Vec::new();
    for event in events {
        if event.creation == 0 || event.image.is_empty() {
            if !unbound.contains(&event.pid) {
                unbound.push(event.pid);
            }
        } else if !distinct.contains(&(event.pid, event.creation)) {
            distinct.push((event.pid, event.creation));
        }
    }
    if !unbound.is_empty() || distinct.len() as Dword != total {
        Some(format!(
            "process trace incomplete: bound {} of job total {total}, unbound pids {unbound:?}, events {events:?}",
            distinct.len()
        ))
    } else {
        None
    }
}

fn assert_trace_complete(events: &[ProcessEvent], total: Dword) {
    if let Some(error) = trace_completeness_error(events, total) {
        panic!("{error}");
    }
}

fn trace_unknowns(
    events: &[ProcessEvent],
    exact_allowed: &[String],
    allow_git: bool,
    allow_console: bool,
) -> Vec<String> {
    let mut unknown = Vec::new();
    for event in events {
        if event.image.is_empty() || event.creation == 0 {
            unknown.push(format!("pid {}: image query failed", event.pid));
            continue;
        }
        let normalized = normalize_image(&event.image);
        if !exact_allowed
            .iter()
            .any(|allowed| normalize_image(allowed) == normalized)
            && !(allow_git && is_git_tool(&event.image))
            && !(allow_console && is_console_tool(&event.image))
        {
            unknown.push(format!(
                "pid {}: unexpected image {}",
                event.pid, event.image
            ));
        }
    }
    unknown
}

fn basename(image: &str) -> String {
    image
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(image)
        .to_lowercase()
}

pub(crate) struct JobRunner {
    job: Handle,
    port: Handle,
}

impl JobRunner {
    pub(crate) fn create() -> Self {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            assert!(!job.is_null(), "CreateJobObjectW failed: {}", last_error());
            let mut limit = JobExtendedLimit {
                basic: JobBasicLimit::default(),
                io: IoCounters::default(),
                process_memory_limit: 0,
                job_memory_limit: 0,
                peak_process_memory: 0,
                peak_job_memory: 0,
            };
            limit.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_JOB_MEMORY;
            limit.basic.active_process_limit = 32;
            limit.job_memory_limit = 2 * 1024 * 1024 * 1024;
            let ok = SetInformationJobObject(
                job,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                &limit as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JobExtendedLimit>() as Dword,
            );
            assert!(ok == TRUE, "capped Job limit failed: {}", last_error());
            #[repr(C)]
            struct CpuRateControl {
                control_flags: Dword,
                cpu_rate: Dword,
            }
            let cpu_rate = CpuRateControl {
                control_flags: 0x1 | 0x4,
                cpu_rate: 1250,
            };
            let cpu_ok = SetInformationJobObject(
                job,
                JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
                &cpu_rate as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<CpuRateControl>() as Dword,
            );
            assert!(cpu_ok == TRUE, "Job CPU cap failed: {}", last_error());
            let mut queried = JobExtendedLimit {
                basic: JobBasicLimit::default(),
                io: IoCounters::default(),
                process_memory_limit: 0,
                job_memory_limit: 0,
                peak_process_memory: 0,
                peak_job_memory: 0,
            };
            let mut returned: Dword = 0;
            let query_ok = QueryInformationJobObject(
                job,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                &mut queried as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<JobExtendedLimit>() as Dword,
                &mut returned,
            );
            assert!(
                query_ok == TRUE
                    && queried.basic.limit_flags
                        == (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                            | JOB_OBJECT_LIMIT_JOB_MEMORY)
                    && queried.basic.active_process_limit == 32
                    && queried.job_memory_limit == 2 * 1024 * 1024 * 1024,
                "test Job is not capped as queried"
            );
            let port = CreateIoCompletionPort((-1isize) as Handle, std::ptr::null_mut(), 0, 1);
            assert!(!port.is_null(), "completion port failed: {}", last_error());
            let associate = JobAssociateCompletionPort {
                key: std::ptr::null_mut(),
                port,
            };
            let ok = SetInformationJobObject(
                job,
                JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
                &associate as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JobAssociateCompletionPort>() as Dword,
            );
            assert!(ok == TRUE, "Job completion port failed: {}", last_error());
            Self { job, port }
        }
    }

    pub(crate) fn run_traced(
        &self,
        binary: &Path,
        args: &[String],
    ) -> (super::winlift_route::ChildResult, Vec<ProcessEvent>) {
        unsafe {
            let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<ProcessEvent>::new()));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut desktop = private_desktop();
            let port_addr = self.port as usize;
            let collector_events = events.clone();
            let collector_stop = stop.clone();
            let collector = std::thread::spawn(move || {
                let port = port_addr as Handle;
                let mut last_event = std::time::Instant::now();
                loop {
                    let mut code: Dword = 0;
                    let mut key: usize = 0;
                    let mut overlapped: *mut std::ffi::c_void = std::ptr::null_mut();
                    let ok = GetQueuedCompletionStatus(
                        port,
                        &mut code,
                        &mut key,
                        &mut overlapped,
                        GQCS_TIMEOUT_MS,
                    );
                    if ok == TRUE && code == JOB_OBJECT_MSG_NEW_PROCESS && !overlapped.is_null() {
                        last_event = std::time::Instant::now();
                        let pid = overlapped as usize as Dword;
                        match bind_identity(pid) {
                            Some(event) => collector_events.lock().unwrap().push(event),
                            None => collector_events.lock().unwrap().push(ProcessEvent {
                                pid,
                                image: String::new(),
                                creation: 0,
                            }),
                        }
                    } else if (ok == TRUE && code == 0xFFFF_FFFF)
                        || (collector_stop.load(std::sync::atomic::Ordering::SeqCst)
                            && last_event.elapsed() >= std::time::Duration::from_millis(750))
                    {
                        break;
                    }
                }
            });

            let mut sa = SecurityAttributes {
                length: std::mem::size_of::<SecurityAttributes>() as Dword,
                descriptor: std::ptr::null_mut(),
                inherit: TRUE,
            };
            let mut out_read: Handle = std::ptr::null_mut();
            let mut out_write: Handle = std::ptr::null_mut();
            let mut err_read: Handle = std::ptr::null_mut();
            let mut err_write: Handle = std::ptr::null_mut();
            assert!(
                CreatePipe(&mut out_read, &mut out_write, &mut sa, 0) == TRUE,
                "stdout pipe: {}",
                last_error()
            );
            assert!(
                CreatePipe(&mut err_read, &mut err_write, &mut sa, 0) == TRUE,
                "stderr pipe: {}",
                last_error()
            );
            assert!(
                SetHandleInformation(out_read, HANDLE_FLAG_INHERIT, 0) == TRUE,
                "stdout read handle: {}",
                last_error()
            );
            assert!(
                SetHandleInformation(err_read, HANDLE_FLAG_INHERIT, 0) == TRUE,
                "stderr read handle: {}",
                last_error()
            );

            let mut command: Vec<u16> = wide(&format!(
                "\"{}\" {}",
                binary.display(),
                args.iter()
                    .map(|a| format!("\"{a}\""))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
            let startup = StartupInfoW {
                cb: std::mem::size_of::<StartupInfoW>() as Dword,
                reserved: std::ptr::null_mut(),
                desktop: desktop.desktop_wide.as_mut_ptr(),
                title: std::ptr::null_mut(),
                x: 0,
                y: 0,
                x_size: 0,
                y_size: 0,
                x_count: 0,
                y_count: 0,
                fill_attribute: 0,
                flags: STARTF_USESTDHANDLES | 0x0000_0001,
                show_window: 0,
                reserved2: 0,
                reserved2_ptr: std::ptr::null_mut(),
                std_input: std::ptr::null_mut(),
                std_output: out_write,
                std_error: err_write,
            };
            let mut info = ProcessInformation {
                process: std::ptr::null_mut(),
                thread: std::ptr::null_mut(),
                pid: 0,
                tid: 0,
            };
            let environment = child_environment(args);
            let created = CreateProcessW(
                std::ptr::null(),
                command.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                TRUE,
                CREATE_SUSPENDED
                    | CREATE_NO_WINDOW
                    | BELOW_NORMAL_PRIORITY_CLASS
                    | DEBUG_PROCESS
                    | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                std::ptr::null(),
                &startup,
                &mut info,
            );
            assert!(created == TRUE, "CreateProcessW failed: {}", last_error());
            let root_pid = info.pid;
            let root_creation = {
                let mut creation = FileTime::default();
                let mut exit = FileTime::default();
                let mut kernel = FileTime::default();
                let mut user = FileTime::default();
                assert!(
                    GetProcessTimes(
                        info.process,
                        &mut creation,
                        &mut exit,
                        &mut kernel,
                        &mut user
                    ) == TRUE,
                    "root creation time: {}",
                    last_error()
                );
                ((creation.high as u64) << 32) | (creation.low as u64)
            };
            assert!(root_creation != 0, "root creation time is zero");
            assert!(
                AssignProcessToJobObject(self.job, info.process) == TRUE,
                "AssignProcessToJobObject failed: {}",
                last_error()
            );
            assert_eq!(
                GetPriorityClass(info.process),
                BELOW_NORMAL_PRIORITY_CLASS,
                "traced root is not below-normal"
            );
            assert!(
                raw_object_name(desktop.handle)
                    .is_some_and(|name| name.eq_ignore_ascii_case(&desktop.name)),
                "private desktop object is not queryable before resume"
            );
            assert!(
                raw_object_name(GetThreadDesktop(info.tid))
                    .is_none_or(|name| name.eq_ignore_ascii_case(&desktop.name)),
                "traced root thread is on another desktop before resume"
            );
            assert_ne!(
                ResumeThread(info.thread),
                u32::MAX,
                "ResumeThread: {}",
                last_error()
            );
            let starts = traced_starts(
                self.job,
                std::time::Instant::now() + std::time::Duration::from_secs(120),
            );
            let wait = WaitForSingleObject(info.process, 0);
            assert!(wait == WAIT_OBJECT_0, "child wait: {wait}");
            let mut code: Dword = 0;
            assert!(
                GetExitCodeProcess(info.process, &mut code) == TRUE,
                "exit code: {}",
                last_error()
            );
            close(info.thread);
            close(info.process);
            close(out_write);
            close(err_write);
            let stdout = read_all(out_read);
            let stderr = read_all(err_read);
            close(out_read);
            close(err_read);
            let empty_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                match job_active_processes(self.job) {
                    Some(0) => break,
                    Some(active) => {
                        assert!(
                            std::time::Instant::now() < empty_deadline,
                            "job not empty before trace ends: {active} active processes remain after root {root_pid} exited"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    None => panic!(
                        "job accounting query failed before trace ends: {}",
                        last_error()
                    ),
                }
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            collector.join().expect("collector thread");
            assert_eq!(
                job_active_processes(self.job),
                Some(0),
                "job not proved empty before process trace ends"
            );
            let total = job_total_processes(self.job)
                .expect("job total processes query failed before trace ends");
            let notifications = events.lock().unwrap().clone();
            corroborate_starts(&notifications, &starts);
            let drained = merge_events(notifications, starts);
            assert_trace_complete(&drained, total);
            assert!(
                drained
                    .iter()
                    .any(|event| event.pid == root_pid && event.creation == root_creation),
                "root process event lost for pid {root_pid} creation {root_creation}: {drained:?}"
            );
            drop(desktop);
            (
                super::winlift_route::ChildResult {
                    status: code as i32,
                    stdout: String::from_utf8_lossy(&stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&stderr).into_owned(),
                },
                drained,
            )
        }
    }
}

impl Drop for JobRunner {
    fn drop(&mut self) {
        close(self.port);
        close(self.job);
    }
}

fn read_all(handle: Handle) -> Vec<u8> {
    unsafe {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let mut read: Dword = 0;
            let ok = ReadFile(
                handle,
                buf.as_mut_ptr(),
                buf.len() as Dword,
                &mut read,
                std::ptr::null_mut(),
            );
            if ok != TRUE || read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
            if read as usize > 1024 * 1024 * 64 {
                break;
            }
        }
        out
    }
}

fn allowed_images(binary: &Path) -> Vec<String> {
    let child = std::fs::canonicalize(binary)
        .unwrap_or_else(|_| binary.to_path_buf())
        .to_string_lossy()
        .into_owned();
    vec![child, format!("{}\\conhost.exe", system_directory())]
}

fn git_roots() -> &'static Vec<String> {
    static ROOTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(|| {
        let mut roots = Vec::new();
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let candidate = dir.join("git.exe");
                if candidate.is_file() {
                    if let Ok(canonical) = std::fs::canonicalize(&candidate) {
                        let mut dir = canonical.parent();
                        for _ in 0..2 {
                            if let Some(current) = dir {
                                let raw = current.to_string_lossy().to_lowercase();
                                let clean = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
                                roots.push(format!("{clean}\\"));
                                dir = current.parent();
                            }
                        }
                    }
                    break;
                }
            }
        }
        roots
    })
}

fn is_git_tool(image: &str) -> bool {
    let lowered = image.to_lowercase();
    let name = basename(image);
    matches!(
        name.as_str(),
        "git.exe" | "git-upload-pack.exe" | "git-receive-pack.exe" | "sh.exe"
    ) && git_roots()
        .iter()
        .any(|root| lowered.starts_with(root.as_str()))
}

pub(crate) fn run_allowed(binary: &Path, args: &[String]) -> super::winlift_route::ChildResult {
    let allowed = allowed_images(binary);
    let (result, _) = run_in_test_job(binary, args, &allowed, true, false);
    result
}

pub(crate) fn run_setup(binary: &Path, args: &[String]) -> super::winlift_route::ChildResult {
    let allowed = allowed_images(binary);
    let (result, _) = run_in_test_job(binary, args, &allowed, true, true);
    result
}

pub(crate) fn run_refused(binary: &Path, args: &[String]) -> super::winlift_route::ChildResult {
    let allowed = allowed_images(binary);
    let (result, events) = run_in_test_job(binary, args, &allowed, false, false);
    let spawned: Vec<&ProcessEvent> = events
        .iter()
        .filter(|e| {
            normalize_image(&e.image) != normalize_image(&allowed[0])
                && normalize_image(&e.image) != normalize_image(&allowed[1])
        })
        .collect();
    assert!(
        spawned.is_empty(),
        "refusal spawned descendants: {spawned:?} (all: {events:?})"
    );
    assert!(
        !events.iter().any(|e| basename(&e.image) == "git.exe"),
        "refusal spawned git: {events:?}"
    );
    result
}

fn is_console_tool(image: &str) -> bool {
    if basename(image) != "cmd.exe" {
        return false;
    }
    let dir = system_directory();
    !dir.is_empty() && normalize_image(image) == normalize_image(&format!("{dir}\\cmd.exe"))
}

pub(crate) fn run_in_test_job(
    binary: &Path,
    args: &[String],
    allow_images: &[String],
    allow_git: bool,
    allow_console: bool,
) -> (super::winlift_route::ChildResult, Vec<ProcessEvent>) {
    let runner = JobRunner::create();
    let (result, events) = runner.run_traced(binary, args);
    let unknown = trace_unknowns(&events, allow_images, allow_git, allow_console);
    assert!(
        unknown.is_empty(),
        "process trace: {unknown:?} (all: {events:?})"
    );
    for event in &events {
        println!(
            "WINLIFT_TRACE pid={} creation={} image={}",
            event.pid, event.creation, event.image
        );
    }
    (result, events)
}

pub(crate) fn positive_control_git() {
    let runner = JobRunner::create();
    let git = Path::new("git.exe");
    let args = ["--version".to_string()];
    let (result, events) = runner.run_traced(git, &args);
    assert_eq!(result.status, 0, "git --version: {}", result.stderr);
    let git_events: Vec<&ProcessEvent> = events
        .iter()
        .filter(|e| basename(&e.image) == "git.exe")
        .collect();
    assert!(
        !git_events.is_empty(),
        "no git.exe start event observed; trace unavailable, not a pass: {events:?}"
    );
    for event in git_events {
        assert!(event.creation != 0, "missing creation time: {event:?}");
        println!(
            "WINLIFT_TRACE positive-control pid={} creation={} image={}",
            event.pid, event.creation, event.image
        );
    }
}

fn volume_serial(root: &str) -> Option<(String, Dword)> {
    unsafe {
        let root_w = wide(root);
        let mut serial: Dword = 0;
        let mut volume: Vec<u16> = vec![0; 256];
        let mut fs: Vec<u16> = vec![0; 256];
        let mut component: Dword = 0;
        let mut flags: Dword = 0;
        let ok = GetVolumeInformationW(
            root_w.as_ptr(),
            volume.as_mut_ptr(),
            256,
            &mut serial,
            &mut component,
            &mut flags,
            fs.as_mut_ptr(),
            256,
        );
        if ok != TRUE {
            return None;
        }
        let len = volume.iter().position(|c| *c == 0).unwrap_or(volume.len());
        Some((String::from_utf16_lossy(&volume[..len]), serial))
    }
}

fn is_subst_drive(letter: char) -> bool {
    unsafe {
        let device = wide(&format!("{letter}:"));
        let mut target: Vec<u16> = vec![0; 1024];
        let written = QueryDosDeviceW(device.as_ptr(), target.as_mut_ptr(), 1024);
        assert_ne!(
            written, 0,
            "fixed drive {letter}: mapping could not be queried"
        );
        let text = String::from_utf16_lossy(&target[..written as usize]);
        text.starts_with("\\??\\")
    }
}

pub(crate) fn second_drive(data_dir: &Path) -> Option<String> {
    let drives = unsafe { GetLogicalDrives() };
    assert_ne!(drives, 0, "logical drive enumeration failed");
    let data_root = data_dir
        .ancestors()
        .last()
        .map(|a| a.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let data_serial = match volume_serial(&data_root) {
        Some((_, serial)) => serial,
        None => {
            panic!("data volume serial unreadable for {data_root}; refusing volume identity proof")
        }
    };
    let mut data_volume_seen = false;
    for index in 0..26u32 {
        if drives & (1 << index) == 0 {
            continue;
        }
        let letter = (b'A' + index as u8) as char;
        let root = format!("{letter}:\\");
        let drive_type = unsafe { GetDriveTypeW(wide(&root).as_ptr()) };
        let subst = drive_type == 3 && is_subst_drive(letter);
        let serial = volume_serial(&root).map(|(_, serial)| serial);
        println!(
            "WINLIFT_VOLUME_CANDIDATE root={root} subst={subst} type={drive_type} serial={serial:?} data_serial={data_serial}"
        );
        if subst || drive_type != 3 {
            continue;
        }
        if serial.expect("native fixed drive serial unavailable") != data_serial {
            return Some(root);
        }
        data_volume_seen = true;
    }
    assert!(
        data_volume_seen,
        "the data volume was not observed as a fixed native drive"
    );
    None
}

#[test]
fn job_trace_captures_descendant_started_after_root_exit() {
    let root = tempfile::TempDir::new().expect("trace root");
    let inner = root.path().join("inner.cmd");
    std::fs::write(
        &inner,
        "@echo off\r\nping -n 3 127.0.0.1 >nul 2>nul\r\ngit --version >nul 2>nul\r\n",
    )
    .unwrap();
    let script = root.path().join("launch.ps1");
    std::fs::write(&script, format!("$p = New-Object System.Diagnostics.ProcessStartInfo\n$p.FileName = 'C:\\Windows\\System32\\cmd.exe'\n$p.Arguments = '/c {}'\n$p.UseShellExecute = $false\n$p.RedirectStandardOutput = $true\n$p.RedirectStandardError = $true\n$p.CreateNoWindow = $true\n[System.Diagnostics.Process]::Start($p) | Out-Null\n", inner.display())).unwrap();
    let powershell = format!(
        "{}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
        windows_directory()
    );
    let runner = JobRunner::create();
    // A default Windows client refuses `-File` scripts (execution policy Restricted); allow this
    // one fixture script for this process only.
    let args = vec![
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-ExecutionPolicy".to_string(),
        "Bypass".to_string(),
        "-File".to_string(),
        script.to_string_lossy().into_owned(),
    ];
    let (result, events) = runner.run_traced(Path::new(&powershell), &args);
    assert_eq!(
        result.status, 0,
        "delayed descendant root: {}",
        result.stderr
    );
    assert!(
        events
            .iter()
            .any(|event| basename(&event.image) == "git.exe"),
        "descendant started after root exit was missed: {events:?}"
    );
}

#[test]
#[should_panic(expected = "data volume serial unreadable")]
fn second_drive_refuses_unreadable_data_serial() {
    let _ = second_drive(Path::new("?:\\winlift-data"));
}

#[test]
fn git_tool_requires_resolved_git_install_root() {
    assert!(!is_git_tool("C:\\winlift-evil\\git.exe"));
    assert!(!is_git_tool("C:\\winlift-evil\\git\\git.exe"));
}

#[test]
#[should_panic(expected = "process trace incomplete")]
fn trace_completeness_rejects_lost_event() {
    let events = vec![ProcessEvent {
        pid: 41,
        image: "C:\\build\\wefton.exe".to_string(),
        creation: 99,
    }];
    assert_trace_complete(&events, 2);
}

#[test]
#[should_panic(expected = "Job notification has no unambiguous process-start record")]
fn trace_rejects_job_notification_without_independent_start() {
    let event = ProcessEvent {
        pid: 42,
        image: "C:\\build\\wefton.exe".into(),
        creation: 100,
    };
    corroborate_starts(&[event], &[]);
}

#[test]
fn trace_exact_image_identity_rejects_same_basename() {
    let allowed = vec!["C:\\build\\wefton.exe".to_string()];
    let evil = vec![ProcessEvent {
        pid: 42,
        image: "C:\\evil\\wefton.exe".to_string(),
        creation: 100,
    }];
    assert_eq!(trace_unknowns(&evil, &allowed, false, false).len(), 1);
    let exact = vec![ProcessEvent {
        pid: 43,
        image: "c:\\BUILD\\wefton.exe".to_string(),
        creation: 101,
    }];
    assert!(trace_unknowns(&exact, &allowed, false, false).is_empty());
}

#[test]
fn job_trace_counts_fast_lived_child() {
    let cmd = format!("{}\\cmd.exe", system_directory());
    let runner = JobRunner::create();
    let args = vec!["/c".to_string(), "git".to_string(), "--version".to_string()];
    let (result, events) = runner.run_traced(Path::new(&cmd), &args);
    assert_eq!(result.status, 0, "fast child root: {}", result.stderr);
    assert!(
        events
            .iter()
            .any(|event| basename(&event.image) == "git.exe" && event.creation != 0),
        "fast-lived git child was not bound: {events:?}"
    );
}

#[test]
fn job_trace_reports_unexpected_child() {
    let cmd = format!("{}\\cmd.exe", system_directory());
    let ping = format!("{}\\ping.exe", system_directory());
    let runner = JobRunner::create();
    let args = vec![
        "/c".to_string(),
        ping,
        "-n".to_string(),
        "1".to_string(),
        "127.0.0.1".to_string(),
    ];
    let (result, events) = runner.run_traced(Path::new(&cmd), &args);
    assert_eq!(result.status, 0, "unexpected child root: {}", result.stderr);
    let allowed = vec![cmd.clone(), format!("{}\\conhost.exe", system_directory())];
    let unknown = trace_unknowns(&events, &allowed, false, false);
    assert!(
        unknown
            .iter()
            .any(|line| line.to_lowercase().contains("ping.exe")),
        "unexpected ping child not reported: {unknown:?} events {events:?}"
    );
}

pub(crate) fn report_volume(data_dir: &Path, repo: &Path) {
    let second = second_drive(data_dir);
    match second {
        Some(root) => {
            let (name, serial) = volume_serial(&root).unwrap();
            println!(
                "WINLIFT_VOLUME second drive {root} volume={name} serial={serial:08X} data={} repo={}",
                data_dir.display(),
                repo.display()
            );
        }
        None => println!("WINLIFT_VOLUME_UNAVAILABLE no second native volume on this host"),
    }
}
