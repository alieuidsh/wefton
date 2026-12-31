//! ACCEPTANCE:
//! Restricted-token launch primitive (WIN-RESTRICTED-TOKEN-SPEC 2.2-2.4), proven natively: the
//! child reads its own token, desktop and handle table and reports them over its stdout pipe.

#![cfg(windows)]
#![allow(unsafe_code)]

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_process::win_process::{
    JobLimits, JobObject, JobVerification, OwnedProcessHandle, RestrictedTokenPlan, TokenField,
    WindowEntryLedger, child_processes, create_job_with_limits, create_restricted_job,
    open_process_wait_handle, owned_process_id, revoke_window_objects, spawn_restricted_suspended,
    terminate_job, verify_job, wait_process_bounded, with_restricted_token_fault,
};

type RawHandle = *mut std::ffi::c_void;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
    fn GetTokenInformation(
        token: RawHandle,
        class: i32,
        info: *mut std::ffi::c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
    fn IsTokenRestricted(token: RawHandle) -> i32;
    fn ConvertSidToStringSidW(sid: RawHandle, text: *mut *mut u16) -> i32;
    fn GetSidSubAuthorityCount(sid: RawHandle) -> *const u8;
    fn GetSidSubAuthority(sid: RawHandle, index: u32) -> *const u32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut RawHandle,
        size: *mut u32,
    ) -> i32;
    fn GetSecurityDescriptorDacl(
        descriptor: RawHandle,
        present: *mut i32,
        acl: *mut RawHandle,
        defaulted: *mut i32,
    ) -> i32;
    fn GetSecurityDescriptorSacl(
        descriptor: RawHandle,
        present: *mut i32,
        acl: *mut RawHandle,
        defaulted: *mut i32,
    ) -> i32;
    fn GetSecurityInfo(
        handle: RawHandle,
        kind: i32,
        info: u32,
        owner: *mut RawHandle,
        group: *mut RawHandle,
        dacl: *mut RawHandle,
        sacl: *mut RawHandle,
        descriptor: *mut RawHandle,
    ) -> u32;
    fn SetSecurityInfo(
        handle: RawHandle,
        kind: i32,
        info: u32,
        owner: RawHandle,
        group: RawHandle,
        dacl: RawHandle,
        sacl: RawHandle,
    ) -> u32;
    fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
        descriptor: RawHandle,
        revision: u32,
        info: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> i32;
    fn SetNamedSecurityInfoW(
        name: *const u16,
        kind: i32,
        info: u32,
        owner: RawHandle,
        group: RawHandle,
        dacl: RawHandle,
        sacl: RawHandle,
    ) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> RawHandle;
    fn GetCurrentThreadId() -> u32;
    fn CloseHandle(handle: RawHandle) -> i32;
    fn LocalFree(memory: RawHandle) -> RawHandle;
    fn IsProcessInJob(process: RawHandle, job: RawHandle, result: *mut i32) -> i32;
    fn GetHandleInformation(handle: RawHandle, flags: *mut u32) -> i32;
    fn GetFileType(handle: RawHandle) -> u32;
    fn GetStdHandle(which: u32) -> RawHandle;
    fn GetConsoleCP() -> u32;
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetFinalPathNameByHandleW(handle: RawHandle, path: *mut u16, length: u32, flags: u32)
    -> u32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const SecurityAttributes,
        disposition: u32,
        flags: u32,
        template: RawHandle,
    ) -> RawHandle;
    fn GlobalAlloc(flags: u32, bytes: usize) -> RawHandle;
    fn GlobalLock(memory: RawHandle) -> RawHandle;
    fn GlobalUnlock(memory: RawHandle) -> i32;
    fn GlobalAddAtomW(name: *const u16) -> u16;
    fn GlobalFindAtomW(name: *const u16) -> u16;
    fn CreatePipe(
        read: *mut RawHandle,
        write: *mut RawHandle,
        security: *const SecurityAttributes,
        size: u32,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetThreadDesktop(thread: u32) -> RawHandle;
    fn GetProcessWindowStation() -> RawHandle;
    fn GetUserObjectInformationW(
        object: RawHandle,
        index: i32,
        info: *mut std::ffi::c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
    fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, sa: RawHandle) -> RawHandle;
    fn CloseWindowStation(station: RawHandle) -> i32;
    fn OpenWindowStationW(name: *const u16, inherit: i32, access: u32) -> RawHandle;
    fn SetProcessWindowStation(station: RawHandle) -> i32;
    fn OpenDesktopW(name: *const u16, flags: u32, inherit: i32, access: u32) -> RawHandle;
    fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> RawHandle;
    fn CloseDesktop(desktop: RawHandle) -> i32;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: RawHandle,
        menu: RawHandle,
        instance: RawHandle,
        param: RawHandle,
    ) -> RawHandle;
    fn OpenClipboard(owner: RawHandle) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, memory: RawHandle) -> RawHandle;
    fn GetClipboardData(format: u32) -> RawHandle;
    fn CloseClipboard() -> i32;
    fn EnumDesktopsW(
        station: RawHandle,
        callback: unsafe extern "system" fn(*const u16, isize) -> i32,
        param: isize,
    ) -> i32;
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: RawHandle,
    inherit: i32,
}

const CHILD_TEST: &str = "wrt01_restricted_launch_acceptance::wrt01_restricted_child";
const BOUND: Duration = Duration::from_secs(30);

static SERIAL: Mutex<()> = Mutex::new(());

/// The fixed test install: one E for every run, as in a real install.
const TEST_TRIPLE: &str = "424242-424242-7000";

/// One restricted launch at a time, so the desktop census below sees only this test's objects.
/// When the test ends, passed or failed, what its launches stamped on this logon session's
/// window stations for the test install is removed: an entry left for it refuses every other
/// install's launches in this session (`session_station_unsafe`) until the next sign-in.
struct Serial(#[allow(dead_code)] MutexGuard<'static, ()>);

/// The test install's window-entry ledger: a durable marker naming E, written before a launch
/// writes any window entry (the restricted spawn asks it first). `Serial` removes the entries
/// and then the marker; a marker found when a test starts means an earlier run ended holding
/// them, so they are removed before anything else.
#[derive(Debug)]
struct TestWindowLedger;

fn window_marker() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("wrt01-window-ledger.held")
}

impl WindowEntryLedger for TestWindowLedger {
    fn record(&self, environment_sid: &str) -> Result<(), WeftonError> {
        let mut file = std::fs::File::create(window_marker()).expect("window ledger marker");
        file.write_all(environment_sid.as_bytes())
            .and_then(|()| file.sync_all())
            .expect("window ledger marker is durable");
        Ok(())
    }
}

fn settle_window_entries() -> Result<(), WeftonError> {
    if let Ok(named) = std::fs::read_to_string(window_marker())
        && named.starts_with("S-1-5-21-")
    {
        revoke_window_objects(named.trim())?;
    }
    revoke_window_objects(&format!("S-1-5-21-{TEST_TRIPLE}-1000"))?;
    let _ = std::fs::remove_file(window_marker());
    Ok(())
}

impl Drop for Serial {
    fn drop(&mut self) {
        let revoked = settle_window_entries();
        if let Err(error) = revoked
            && !std::thread::panicking()
        {
            panic!("the test install's window entries were not removed: {error:?}");
        }
    }
}

fn serial() -> Serial {
    let guard = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if window_marker().exists() {
        settle_window_entries().expect("an earlier run's window entries are removed first");
    }
    Serial(guard)
}

fn plan(login: bool) -> RestrictedTokenPlan {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    static TRIPLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    // One fixed test install triple: one E for every run, as in a real install (the shared
    // station refuses any other principal, including another install's E).
    let triple = TRIPLE.get_or_init(|| TEST_TRIPLE.to_string());
    let login_sid = format!("S-1-5-21-{triple}-2000");
    RestrictedTokenPlan::new(
        &format!("S-1-5-21-{triple}-{}", 100_000 + n),
        &format!("S-1-5-21-{triple}-1000"),
        login.then_some(login_sid.as_str()),
    )
    .expect("test plan is well formed")
}

fn system_root() -> String {
    std::env::var("SystemRoot").expect("SystemRoot is set on the Windows test host")
}

/// Allowlisted environment (spec 2.5 pass-through set) plus a System32-only PATH.
fn environment(extra: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    let mut env = std::collections::BTreeMap::new();
    for name in [
        "SystemRoot",
        "windir",
        "SystemDrive",
        "ComSpec",
        "PATHEXT",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "OS",
        "USERNAME",
        "USERDOMAIN",
        "USERPROFILE",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "CommonProgramFiles",
        "PSModulePath",
    ] {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.to_string(), value);
        }
    }
    let root = system_root();
    env.insert(
        "PATH".to_string(),
        format!(r"{root}\System32;{root};{root}\System32\WindowsPowerShell\v1.0"),
    );
    for (name, value) in extra {
        env.insert((*name).to_string(), (*value).to_string());
    }
    env
}

/// A working folder every restricted token can traverse (under the cargo target dir).
fn workdir(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wrt01-{tag}-"))
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("test work folder")
}

fn request(
    command: String,
    argv: Vec<String>,
    cwd: PathBuf,
    env: std::collections::BTreeMap<String, String>,
) -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command,
        argv,
        cwd,
        environment: env,
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "wrt01-acceptance".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 20_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

fn child_request(role: &str, cwd: PathBuf, extra: &[(&str, &str)]) -> ProcessSpawnRequest {
    let mut extra = extra.to_vec();
    extra.push(("WRT01_ROLE", role));
    request(
        std::env::current_exe()
            .expect("test exe path")
            .to_string_lossy()
            .into_owned(),
        vec![
            "--exact".to_string(),
            CHILD_TEST.to_string(),
            "--nocapture".to_string(),
            "--test-threads=1".to_string(),
        ],
        cwd,
        environment(&extra),
    )
}

struct Running {
    job: Option<JobObject>,
    child: OwnedProcessHandle,
    lines: mpsc::Receiver<String>,
    stderr: std::sync::Arc<Mutex<String>>,
}

impl Running {
    fn job(&self) -> &JobObject {
        self.job.as_ref().expect("job is still held")
    }

    fn line(&self, prefix: &str) -> String {
        let deadline = Instant::now() + BOUND;
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                // libtest prints `test <name> ... ` on the same line before the child's report.
                Ok(line) if line.contains(prefix) => {
                    return line[line.find(prefix).unwrap_or_default()..].to_string();
                }
                Ok(line) => seen.push(line),
                Err(error) => panic!(
                    "no `{prefix}` line from the restricted child ({error:?}); seen: {seen:?}; exit: {}; {}; stderr: {}",
                    match wait_process_bounded(
                        &self.child,
                        Instant::now() + Duration::from_secs(60)
                    ) {
                        Ok(code) => format!("{code:#010x}"),
                        Err(error) => format!("{error:?}"),
                    },
                    station_census(),
                    self.stderr
                        .lock()
                        .map(|text| text.clone())
                        .unwrap_or_default()
                ),
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            let _ = terminate_job(&job, Instant::now() + Duration::from_secs(60));
        }
    }
}

fn launch(job: JobObject, plan: &RestrictedTokenPlan, request: &ProcessSpawnRequest) -> Running {
    let suspended = match spawn_restricted_suspended(&job, request, plan, &TestWindowLedger, None) {
        Ok(suspended) => suspended,
        Err(error) => panic!("restricted spawn failed: {error:?}"),
    };
    let child = suspended.resume().expect("restricted child resumes");
    attach(job, child)
}

fn attach(job: JobObject, child: OwnedProcessHandle) -> Running {
    let stdout = child.take_stdout().expect("stdout pipe");
    let stderr_pipe = child.take_stderr().expect("stderr pipe");
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let stderr = std::sync::Arc::new(Mutex::new(String::new()));
    let sink = stderr.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr_pipe).lines() {
            let Ok(line) = line else { break };
            if let Ok(mut text) = sink.lock()
                && text.len() < 16 * 1024
            {
                text.push_str(&line);
                text.push('\n');
            }
        }
    });
    Running {
        job: Some(job),
        child,
        lines,
        stderr,
    }
}

fn owner_sid() -> String {
    let mut token = std::ptr::null_mut();
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), 0x8, &mut token) },
        0
    );
    let user = token_buffer(token, 1);
    unsafe { CloseHandle(token) };
    sid_text(unsafe { *user.as_ptr().cast::<RawHandle>() })
}

/// Test fixture standing in for the restricted space (spec 2.5): A full, inherited, labelled
/// Low, with work, tmp, home and appdata folders. The product launch itself writes no ACL.
fn space(plan: &RestrictedTokenPlan, tag: &str) -> tempfile::TempDir {
    let root = workdir(tag);
    let path = wide(&root.path().to_string_lossy());
    for (sddl, info, label) in [
        (
            format!(
                "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)(A;OICI;FA;;;{})",
                owner_sid(),
                plan.agent_sid()
            ),
            0x8000_0004u32,
            false,
        ),
        ("S:(ML;OICI;NW;;;LW)".to_string(), 0x10u32, true),
    ] {
        let mut descriptor = std::ptr::null_mut();
        assert_ne!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide(&sddl).as_ptr(),
                    1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                )
            },
            0
        );
        let (mut present, mut defaulted, mut acl) = (0i32, 0i32, std::ptr::null_mut());
        let read = unsafe {
            if label {
                GetSecurityDescriptorSacl(descriptor, &mut present, &mut acl, &mut defaulted)
            } else {
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted)
            }
        };
        assert!(read != 0 && present != 0);
        let null = std::ptr::null_mut();
        let code = unsafe {
            if label {
                SetNamedSecurityInfoW(path.as_ptr(), 1, info, null, null, null, acl)
            } else {
                SetNamedSecurityInfoW(path.as_ptr(), 1, info, null, null, acl, null)
            }
        };
        unsafe { LocalFree(descriptor) };
        assert_eq!(code, 0, "space fixture ACL ({sddl})");
    }
    for sub in ["work", "tmp", "home", r"appdata\Local", r"appdata\Roaming"] {
        std::fs::create_dir_all(root.path().join(sub)).expect("space folder");
    }
    root
}

fn space_environment(space: &Path) -> std::collections::BTreeMap<String, String> {
    let at = |sub: &str| space.join(sub).to_string_lossy().into_owned();
    let (tmp, home, local, roaming) = (
        at("tmp"),
        at("home"),
        at(r"appdata\Local"),
        at(r"appdata\Roaming"),
    );
    environment(&[
        ("TEMP", tmp.as_str()),
        ("TMP", tmp.as_str()),
        ("HOME", home.as_str()),
        ("LOCALAPPDATA", local.as_str()),
        ("APPDATA", roaming.as_str()),
    ])
}

fn restricted_job() -> JobObject {
    create_restricted_job(&JobLimits::retained_defaults()).expect("restricted job")
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split(' ')
        .find_map(|part| part.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("`{key}` missing in `{line}`"))
}

fn reason(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        other => panic!("reason missing: {other:?} in {error:?}"),
    }
}

fn wait_gone(pid: u32) {
    let Ok(handle) = open_process_wait_handle(pid) else {
        return;
    };
    assert!(
        handle.signaled(Duration::from_secs(5)),
        "process {pid} survived the job for 5 seconds"
    );
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn user_object_name(object: RawHandle) -> String {
    let mut buffer = [0u16; 256];
    let mut needed = 0u32;
    if object.is_null()
        || unsafe {
            GetUserObjectInformationW(object, 2, buffer.as_mut_ptr().cast(), 512, &mut needed)
        } == 0
    {
        return String::new();
    }
    let len = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
    String::from_utf16_lossy(&buffer[..len])
}

/// Name of this logon session's alternate station (from the token's AuthenticationId).
fn alternate_station_name() -> String {
    let mut token = std::ptr::null_mut();
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), 0x8, &mut token) },
        0
    );
    let statistics = token_buffer(token, 10);
    unsafe { CloseHandle(token) };
    let (low, high) = unsafe {
        let words = statistics.as_ptr().cast::<u32>();
        (*words.add(2), *words.add(3))
    };
    format!("Service-0x{high:x}-{low:x}$")
}

/// Failure diagnostics: session id, host station, the alternate station and how many desktops
/// it holds (all of them, and this process's wefton-rt-* ones), opened without creating it.
fn station_census() -> String {
    unsafe extern "system" fn count(_name: *const u16, param: isize) -> i32 {
        unsafe { *(param as *mut usize) += 1 };
        1
    }
    let mut session = 0u32;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    let name = alternate_station_name();
    let station = unsafe { OpenWindowStationW(wide(&name).as_ptr(), 0, 0x0001) };
    let total = if station.is_null() {
        format!(
            "absent (err {})",
            unsafe { windows::Win32::Foundation::GetLastError() }.0
        )
    } else {
        let mut desktops = 0usize;
        unsafe {
            EnumDesktopsW(station, count, std::ptr::addr_of_mut!(desktops) as isize);
            CloseWindowStation(station);
        }
        desktops.to_string()
    };
    format!(
        "session={session} host_station={} alternate_station={name} desktops_on_it={total} own_wefton_desktops={}",
        user_object_name(unsafe { GetProcessWindowStation() }),
        own_desktops().len()
    )
}

/// Desktops named for this test process that still exist on the logon-session station.
fn own_desktops() -> Vec<String> {
    unsafe extern "system" fn collect(name: *const u16, param: isize) -> i32 {
        let names = unsafe { &mut *(param as *mut Vec<String>) };
        let mut len = 0usize;
        while unsafe { *name.add(len) } != 0 && len < 256 {
            len += 1;
        }
        names.push(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(name, len)
        }));
        1
    }
    // Open by name, never create: an absent station holds no desktop.
    let station =
        unsafe { OpenWindowStationW(wide(&alternate_station_name()).as_ptr(), 0, 0x0001) };
    if station.is_null() {
        return Vec::new();
    }
    let mut names: Vec<String> = Vec::new();
    unsafe { EnumDesktopsW(station, collect, std::ptr::addr_of_mut!(names) as isize) };
    unsafe { CloseWindowStation(station) };
    let prefix = format!("wefton-rt-{}-", std::process::id());
    names.retain(|name| name.starts_with(&prefix));
    names
}

fn no_own_desktop_left() {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = own_desktops();
        if left.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "restricted desktops left behind: {left:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn host_elevated() -> bool {
    let mut token = std::ptr::null_mut();
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), 0x8, &mut token) },
        0
    );
    let mut elevated = 0u32;
    let mut needed = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            20,
            std::ptr::addr_of_mut!(elevated).cast(),
            4,
            &mut needed,
        )
    };
    unsafe { CloseHandle(token) };
    assert_ne!(ok, 0, "TokenElevation readable");
    elevated != 0
}

// ---- child side: runs inside the restricted token -------------------------------------------

fn token_buffer(token: RawHandle, class: i32) -> Vec<u64> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    let ok = unsafe {
        GetTokenInformation(
            token,
            class,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut needed,
        )
    };
    assert_ne!(ok, 0, "token class {class} readable in the child");
    buffer
}

fn sid_text(sid: RawHandle) -> String {
    let mut text = std::ptr::null_mut();
    assert_ne!(unsafe { ConvertSidToStringSidW(sid, &mut text) }, 0);
    let mut len = 0usize;
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe { LocalFree(text.cast()) };
    value
}

#[test]
fn wrt01_restricted_child() {
    let Ok(role) = std::env::var("WRT01_ROLE") else {
        return;
    };
    let line = match role.as_str() {
        "report" => child_report(),
        "nested" => child_nested(),
        "clip" => child_clip(),
        "own_station" => child_own_station(),
        "grandchild" => {
            let mut grandchild = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CHILD_TEST, "--nocapture"])
                .env("WRT01_ROLE", "sleep")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("restricted child starts a grandchild");
            report_line(&format!("WRT01 grandchild={}", grandchild.id()));
            // The grandchild sleeps 60 s; closing the job must end both long before that.
            let _ = grandchild.wait();
            return;
        }
        "sleep" => {
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        other => panic!("unknown role {other}"),
    };
    report_line(&line);
    if std::env::var("WRT01_HOLD").is_ok() {
        // Writers keep their clipboard window and atoms alive until the job is closed.
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn report_line(line: &str) {
    let mut out = std::io::stdout();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
}

mod child_probes;
mod launch_proofs;
mod station_security;
use child_probes::{child_clip, child_nested, child_own_station, child_report};
