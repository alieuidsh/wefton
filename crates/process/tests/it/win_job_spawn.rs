#![cfg(windows)]

use std::io::Read as _;
use std::time::{Duration, Instant};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::platform_tree_records::AssignmentStatus;
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_process::win_process::{
    JobObject, JobVerification, OwnedProcessHandle, assign_to_job, create_job, is_process_in_job,
    job_cpu_rate, owned_process_id, owned_process_priority_class, spawn_in_job_checked,
    terminate_job, verify_job, wait_process_bounded,
};

const INHERITED_NAMES: [&str; 7] = [
    "SystemRoot",
    "ComSpec",
    "PATH",
    "PATHEXT",
    "windir",
    "TEMP",
    "TMP",
];

struct TreeGuard {
    job: Option<JobObject>,
}

impl TreeGuard {
    fn create() -> Self {
        match create_job() {
            Ok(job) => Self { job: Some(job) },
            Err(error) => panic!("create_job failed: {error:?}"),
        }
    }

    fn job(&self) -> &JobObject {
        match self.job.as_ref() {
            Some(job) => job,
            None => panic!("test job was disarmed"),
        }
    }

    fn disarm(&mut self) -> JobObject {
        match self.job.take() {
            Some(job) => job,
            None => panic!("test job was disarmed"),
        }
    }
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            let _ = terminate_job(&job, Instant::now() + Duration::from_secs(60));
        }
    }
}

fn spawn_request(program: &str, argv: &[&str]) -> ProcessSpawnRequest {
    let mut environment = ChildEnvironment::new();
    for name in INHERITED_NAMES {
        if let Ok(value) = std::env::var(name) {
            environment.insert(name.to_string(), value);
        }
    }
    ProcessSpawnRequest {
        command: program.to_string(),
        argv: argv.iter().map(|arg| (*arg).to_string()).collect(),
        cwd: std::env::temp_dir(),
        environment,
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "w2-spawn-test".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

fn comspec() -> String {
    match std::env::var("ComSpec") {
        Ok(program) => program,
        Err(_) => panic!("ComSpec must be set on the Windows build host"),
    }
}

fn spawn(guard: &TreeGuard, argv: &[&str]) -> OwnedProcessHandle {
    let request = spawn_request(&comspec(), argv);
    match spawn_in_job_checked(guard.job(), &request, None) {
        Ok(handle) => handle,
        Err(error) => panic!("spawn_in_job_checked failed: {error:?}"),
    }
}

fn spawn_piped(guard: &TreeGuard, argv: &[&str]) -> OwnedProcessHandle {
    let request = spawn_request(&comspec(), argv);
    match spawn_in_job_checked(guard.job(), &request, None) {
        Ok(handle) => handle,
        Err(error) => panic!("spawn_in_job_checked failed: {error:?}"),
    }
}

fn read_all(stream: Option<std::fs::File>) -> Vec<u8> {
    let mut stream = match stream {
        Some(stream) => stream,
        None => panic!("captured stream was already taken"),
    };
    let mut kept = Vec::new();
    match stream.read_to_end(&mut kept) {
        Ok(_) => kept,
        Err(error) => panic!("captured stream read failed: {error:?}"),
    }
}

#[allow(unsafe_code)]
fn assert_parent_ends_not_inheritable(handle: &OwnedProcessHandle) {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    let check = |stream: Option<std::fs::File>, name: &str| {
        let stream = match stream {
            Some(stream) => stream,
            None => panic!("{name} reader was already taken"),
        };
        let mut flags = 0u32;
        // SAFETY: the file owns a live pipe handle; `flags` is stack-owned for the call.
        let queried = unsafe { GetHandleInformation(HANDLE(stream.as_raw_handle()), &mut flags) };
        if queried.is_err() {
            panic!("{name} handle flags could not be read");
        }
        assert_eq!(
            flags & HANDLE_FLAG_INHERIT.0,
            0,
            "{name} parent read end is still inheritable"
        );
    };
    check(handle.take_stdout(), "stdout");
    check(handle.take_stderr(), "stderr");
}

fn assert_no_process_left(guard: &TreeGuard) {
    match verify_job(guard.job()) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("test processes left behind: {other:?}"),
    }
}

#[test]
fn spawned_child_is_in_job() {
    let guard = TreeGuard::create();
    let handle = spawn(&guard, &["/C", "ping -n 6 127.0.0.1 >NUL"]);
    assert!(
        owned_process_id(&handle) > 0,
        "owned process id must be a live pid"
    );

    match is_process_in_job(guard.job(), &handle) {
        Ok(true) => {}
        other => panic!("child is not in the job: {other:?}"),
    }
    match assign_to_job(guard.job(), &handle) {
        Ok(AssignmentStatus::Verified) => {}
        other => panic!("re-assignment did not verify: {other:?}"),
    }
    assert_parent_ends_not_inheritable(&handle);
    match terminate_job(guard.job(), Instant::now() + Duration::from_secs(60)) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("terminate did not empty the job: {other:?}"),
    }
    assert_no_process_left(&guard);
}

#[test]
fn grandchild_is_in_job_and_dies_on_terminate() {
    let guard = TreeGuard::create();
    let handle = spawn(
        &guard,
        &[
            "/C",
            "start \"\" ping -n 3600 127.0.0.1 >NUL & ping -n 3600 127.0.0.1 >NUL",
        ],
    );
    let mut saw_pair = false;
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        match verify_job(guard.job()) {
            Ok(JobVerification::ActiveProcesses(count)) if count >= 2 => {
                saw_pair = true;
                break;
            }
            Ok(JobVerification::ActiveProcesses(_)) => {}
            other => panic!("job verification failed while waiting: {other:?}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(saw_pair, "grandchild never appeared in the job");
    match terminate_job(guard.job(), Instant::now() + Duration::from_secs(60)) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("terminate did not empty the job: {other:?}"),
    }
    match wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60)) {
        Ok(_) => {}
        Err(error) => panic!("child wait after terminate failed: {error:?}"),
    }
    assert_no_process_left(&guard);
}

#[test]
fn dropping_job_kills_running_tree() {
    let mut guard = TreeGuard::create();
    let handle = spawn(&guard, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
    drop(guard.disarm());
    match wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60)) {
        Ok(_) => {}
        Err(error) => panic!("running child survived the job drop: {error:?}"),
    }
}

#[test]
fn captured_stdio_returns_exact_text() {
    let guard = TreeGuard::create();

    let handle = spawn(&guard, &["/C", "(echo out-line)&(1>&2 echo err-line)"]);
    let stdout = handle.take_stdout();
    let stderr = handle.take_stderr();
    assert!(stdout.is_some(), "stdout reader must be present");
    assert!(stderr.is_some(), "stderr reader must be present");
    assert!(
        handle.take_stdout().is_none(),
        "stdout reader must be single-take"
    );
    let out_thread = std::thread::spawn(move || read_all(stdout));
    let err_thread = std::thread::spawn(move || read_all(stderr));
    let out_text = match out_thread.join() {
        Ok(text) => text,
        Err(_) => panic!("stdout reader thread failed"),
    };
    let err_text = match err_thread.join() {
        Ok(text) => text,
        Err(_) => panic!("stderr reader thread failed"),
    };
    assert_eq!(out_text, b"out-line\r\n");
    assert_eq!(err_text, b"err-line\r\n");
    match wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60)) {
        Ok(0) => {}
        other => panic!("child exit was not zero: {other:?}"),
    }
    assert_no_process_left(&guard);
}

#[test]
#[allow(unsafe_code)]
fn spawn_does_not_inherit_unrelated_pipe() {
    use std::os::windows::io::FromRawHandle as _;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, TRUE};
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::System::Pipes::CreatePipe;
    let guard = TreeGuard::create();
    let inherit = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: TRUE,
    };
    let mut read_end = HANDLE(std::ptr::null_mut());
    let mut write_end = HANDLE(std::ptr::null_mut());
    // SAFETY: both ends are owned here; the read end moves into a `File` below
    let created = unsafe { CreatePipe(&mut read_end, &mut write_end, Some(&raw const inherit), 0) };
    if created.is_err() {
        panic!("unrelated inheritable pipe could not be created");
    }
    let _handle = spawn(&guard, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
    // SAFETY: `write_end` is still owned by this test at this point.
    unsafe {
        let _ = CloseHandle(write_end);
    }
    let (sender, receiver) = std::sync::mpsc::channel::<Vec<u8>>();

    let read_addr = read_end.0 as usize;
    std::thread::spawn(move || {
        // SAFETY: `read_addr` is a live pipe handle owned by this thread now.
        let mut file =
            unsafe { std::fs::File::from_raw_handle(read_addr as *mut std::ffi::c_void) };
        let mut kept = Vec::new();
        let _ = file.read_to_end(&mut kept);
        let _ = sender.send(kept);
    });
    match receiver.recv_timeout(Duration::from_secs(60)) {
        Ok(kept) => assert!(kept.is_empty(), "unrelated pipe carried unexpected bytes"),
        Err(_) => {
            let _ = terminate_job(guard.job(), Instant::now() + Duration::from_secs(60));
            let _ = receiver.recv_timeout(Duration::from_secs(60));
            panic!("spawned child kept an unrelated inheritable pipe writer open");
        }
    }
    match terminate_job(guard.job(), Instant::now() + Duration::from_secs(60)) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("terminate did not empty the job: {other:?}"),
    }
    assert_no_process_left(&guard);
}

#[test]
fn piped_stdin_echoes_line_on_stdout() {
    let guard = TreeGuard::create();
    let deadline = Instant::now() + Duration::from_secs(60);
    let handle = spawn_piped(&guard, &["/C", "findstr ."]);
    super::winsw_stdin_acceptance::assert_echo(
        guard.job(),
        &handle,
        deadline,
        b"piped-stdin-line\r\n",
    );
    assert_no_process_left(&guard);
}

#[test]
#[allow(unsafe_code)]
fn parent_stdin_writer_is_not_inheritable_after_spawn() {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    let guard = TreeGuard::create();
    let handle = spawn_piped(&guard, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
    let stdin = match handle.take_stdin() {
        Some(stdin) => stdin,
        None => panic!("stdin writer must be present"),
    };
    let mut flags = 0u32;
    // SAFETY: the file owns a live pipe handle; `flags` is stack-owned for the call.
    let queried = unsafe { GetHandleInformation(HANDLE(stdin.as_raw_handle()), &mut flags) };
    if queried.is_err() {
        panic!("stdin handle flags could not be read");
    }
    assert_eq!(
        flags & HANDLE_FLAG_INHERIT.0,
        0,
        "parent stdin write end is still inheritable"
    );
    drop(stdin);
    match terminate_job(guard.job(), Instant::now() + Duration::from_secs(60)) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("terminate did not empty the job: {other:?}"),
    }
    assert_no_process_left(&guard);
}

#[test]
fn concurrent_spawns_do_not_share_pipe_writers() {
    use std::sync::{Barrier, mpsc};
    const ROUNDS: usize = 10;
    for round in 0..ROUNDS {
        let barrier = Barrier::new(2);
        let barrier_ref = &barrier;
        let (done_tx, done_rx) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let guard_long = TreeGuard::create();
                barrier_ref.wait();
                let handle = spawn(&guard_long, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
                let _ = done_rx.recv_timeout(Duration::from_secs(120));
                drop(handle);
                match terminate_job(guard_long.job(), Instant::now() + Duration::from_secs(60)) {
                    Ok(JobVerification::ActiveProcesses(0)) => {}
                    other => {
                        panic!("round {round}: terminate did not empty the job: {other:?}")
                    }
                }
                assert_no_process_left(&guard_long);
            });
            scope.spawn(|| {
                let guard_quick = TreeGuard::create();
                barrier_ref.wait();
                let handle = spawn(&guard_quick, &["/C", "(echo quick-line)"]);
                let stdout = handle.take_stdout();
                let _ = handle.take_stderr();
                let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
                std::thread::spawn(move || {
                    let _ = out_tx.send(read_all(stdout));
                });
                let out_text = match out_rx.recv_timeout(Duration::from_secs(60)) {
                    Ok(text) => text,
                    Err(_) => {
                        let _ = done_tx.send(());
                        panic!(
                            "round {round}: quick stdout never reached EOF while the long child lived"
                        );
                    }
                };
                assert_eq!(out_text, b"quick-line\r\n", "round {round}");
                let _ = done_tx.send(());
                match wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60)) {
                    Ok(0) => {}
                    other => panic!("round {round}: quick child exit was not zero: {other:?}"),
                }
                assert_no_process_left(&guard_quick);
            });
        });
    }
}

#[test]
fn verify_job_settles_to_zero_after_child_exit() {
    let guard = TreeGuard::create();
    let handle = spawn(&guard, &["/C", "echo settle-line"]);
    let stdout = handle.take_stdout();
    let stderr = handle.take_stderr();
    let out_thread = std::thread::spawn(move || read_all(stdout));
    let err_thread = std::thread::spawn(move || read_all(stderr));
    if out_thread.join().is_err() || err_thread.join().is_err() {
        panic!("captured stream reader thread failed");
    }
    match wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60)) {
        Ok(0) => {}
        other => panic!("child exit was not zero: {other:?}"),
    }
    match verify_job(guard.job()) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("job did not settle to zero after child exit: {other:?}"),
    }
    assert_no_process_left(&guard);
}

#[test]
fn bounded_wait_times_out_with_named_error() {
    let guard = TreeGuard::create();
    let handle = spawn(&guard, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
    let started = Instant::now();
    let error = match wait_process_bounded(&handle, started + Duration::from_secs(2)) {
        Ok(code) => panic!("bounded wait returned early with exit {code}"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("wait_timeout".to_string())),
        "timeout must carry the named reason"
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "bounded wait did not stay inside its bound"
    );
    match terminate_job(guard.job(), Instant::now() + Duration::from_secs(60)) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("terminate did not empty the job: {other:?}"),
    }
    assert_no_process_left(&guard);
}

#[test]
#[allow(unsafe_code)]
fn piped_spawn_does_not_inherit_unrelated_pipe() {
    use std::os::windows::io::FromRawHandle as _;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, TRUE};
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::System::Pipes::CreatePipe;
    let guard = TreeGuard::create();
    let inherit = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: TRUE,
    };
    let mut read_end = HANDLE(std::ptr::null_mut());
    let mut write_end = HANDLE(std::ptr::null_mut());
    // SAFETY: both ends are owned here; the read end moves into a `File` below
    let created = unsafe { CreatePipe(&mut read_end, &mut write_end, Some(&raw const inherit), 0) };
    if created.is_err() {
        panic!("unrelated inheritable pipe could not be created");
    }
    let handle = spawn_piped(&guard, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
    let _ = handle.take_stdin();
    // SAFETY: `write_end` is still owned by this test at this point.
    unsafe {
        let _ = CloseHandle(write_end);
    }
    let (sender, receiver) = std::sync::mpsc::channel::<Vec<u8>>();

    let read_addr = read_end.0 as usize;
    std::thread::spawn(move || {
        // SAFETY: `read_addr` is a live pipe handle owned by this thread now.
        let mut file =
            unsafe { std::fs::File::from_raw_handle(read_addr as *mut std::ffi::c_void) };
        let mut kept = Vec::new();
        let _ = file.read_to_end(&mut kept);
        let _ = sender.send(kept);
    });
    match receiver.recv_timeout(Duration::from_secs(60)) {
        Ok(kept) => assert!(kept.is_empty(), "unrelated pipe carried unexpected bytes"),
        Err(_) => {
            let _ = terminate_job(guard.job(), Instant::now() + Duration::from_secs(60));
            let _ = receiver.recv_timeout(Duration::from_secs(60));
            panic!("piped child kept an unrelated inheritable pipe writer open");
        }
    }
    match terminate_job(guard.job(), Instant::now() + Duration::from_secs(60)) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("terminate did not empty the job: {other:?}"),
    }
    assert_no_process_left(&guard);
}

static HOOK_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
#[allow(unsafe_code)]
fn crprocess_01_prod_hook() {
    // The parent carries a stray crash-fixture hook configuration, but the
    // child environment does not and the harness case is not opted in. A
    // default build must launch on time and leave the sentinel untouched.
    let _env = HOOK_ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = std::env::temp_dir().join(format!("crprocess-01-prod-hook-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir must exist");
    let sentinel = dir.join("spawned.pid");
    std::fs::write(&sentinel, b"untouched").expect("sentinel must be writable");
    let saved_pid = std::env::var("WINLIFT_TEST_SPAWN_PID_FILE").ok();
    let saved_pause = std::env::var("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS").ok();
    let saved_case = std::env::var("WEFTON_TEST_MXC_OS_CASE").ok();
    let guard = TreeGuard::create();
    // SAFETY: HOOK_ENV_LOCK is held for exclusive environment access.
    unsafe {
        std::env::set_var("WINLIFT_TEST_SPAWN_PID_FILE", &sentinel);
        std::env::set_var("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS", "5000");
        std::env::remove_var("WEFTON_TEST_MXC_OS_CASE");
    }
    let restore = || {
        // SAFETY: HOOK_ENV_LOCK is still held for exclusive environment access.
        unsafe {
            match saved_pid {
                Some(ref value) => std::env::set_var("WINLIFT_TEST_SPAWN_PID_FILE", value),
                None => std::env::remove_var("WINLIFT_TEST_SPAWN_PID_FILE"),
            }
            match saved_pause {
                Some(ref value) => {
                    std::env::set_var("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS", value)
                }
                None => std::env::remove_var("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS"),
            }
            match saved_case {
                Some(ref value) => std::env::set_var("WEFTON_TEST_MXC_OS_CASE", value),
                None => std::env::remove_var("WEFTON_TEST_MXC_OS_CASE"),
            }
        }
    };
    // The sentinel detects an accidentally active hook; the generous budget
    // allows ordinary launch to complete under load.
    let mut request = spawn_request(&comspec(), &["/C", "exit 0"]);
    request.deadline.remaining_ms = 60_000;
    let start = Instant::now();
    let launched = spawn_in_job_checked(guard.job(), &request, None);
    let elapsed = start.elapsed();
    restore();
    let handle = match launched {
        Ok(handle) => handle,
        Err(error) => panic!("ordinary launch must succeed despite stray hook vars: {error:?}"),
    };
    match wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60)) {
        Ok(0) => {}
        other => panic!("child exit was not zero: {other:?}"),
    }
    assert!(
        elapsed < Duration::from_secs(60),
        "launch must not wait out the injected pause (took {elapsed:?})"
    );
    let body = std::fs::read(&sentinel).expect("sentinel must survive the launch");
    assert_eq!(body, b"untouched", "launch must leave the sentinel alone");
    let _ = std::fs::remove_dir_all(&dir);
    assert_no_process_left(&guard);
}

/// D16: expired work must report a deadline before any child starts, even
/// with a generous cleanup budget; a positive budget still runs the helper.
#[test]
fn crprocess_05_work_deadline() {
    use wefton_process::bounded::{
        BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded, spawn_bounded,
    };
    let root = wefton_process::win_process::windows_system_root().expect("Windows directory");
    let dir = std::env::temp_dir().join(format!(
        "wefton-work-deadline-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir must exist");
    let marker = dir.join("started");
    let env: ChildEnvironment = [
        ("SystemRoot".to_string(), root.clone()),
        ("PATH".to_string(), format!(r"{root}\System32")),
    ]
    .into_iter()
    .collect();
    let spec = |timeout: Duration| BoundedSpec {
        program: format!(r"{root}\System32\cmd.exe"),
        args: vec![
            "/D".into(),
            "/C".into(),
            format!("echo started > {}", marker.display()),
        ],
        env: env.clone(),
        cwd: dir.clone(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(5),
        appcontainer_sid: None,
        max_output: 1 << 20,
        stdout_cap: 1 << 20,
        stderr_cap: 1 << 20,
    };
    match spawn_bounded(spec(Duration::ZERO)) {
        Ok(_) => panic!("expired work must not start a child"),
        Err(outcome) => {
            assert!(outcome.timed_out, "expired work reports a deadline");
            assert!(
                outcome.spawn_error.is_none(),
                "a deadline is not a spawn error"
            );
            assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
        }
    }
    assert!(!marker.exists(), "no child may have written the marker");
    // Positive control: the same helper with a real budget runs to exit.
    let outcome = run_bounded(spec(Duration::from_secs(30)));
    assert_eq!(outcome.exit_code(), Some(0));
    assert!(marker.exists(), "budgeted work runs the helper");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn spawned_child_has_below_normal_priority_and_job_cpu_cap() {
    let guard = TreeGuard::create();
    let handle = spawn_piped(&guard, &["/C", "ping -n 5 127.0.0.1 >NUL"]);
    assert_eq!(
        owned_process_priority_class(&handle),
        Some(0x0000_4000),
        "spawned child must run at below-normal priority"
    );
    let (flags, rate) = job_cpu_rate(guard.job()).expect("job CPU rate must be queryable");
    assert_eq!(flags & 0x1, 0x1, "job CPU rate control must be enabled");
    assert_eq!(flags & 0x4, 0x4, "job CPU rate must be a hard cap");
    assert_eq!(rate, 1250, "job CPU rate must be 1250 (12.5 percent)");
    match terminate_job(guard.job(), Instant::now() + Duration::from_secs(60)) {
        Ok(JobVerification::ActiveProcesses(0)) => {}
        other => panic!("terminate did not empty the job: {other:?}"),
    }
    drop(handle);
}
