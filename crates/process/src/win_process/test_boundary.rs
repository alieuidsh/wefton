use super::JobObject;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use wefton_foundation::core_error::WeftonError;
use windows::Win32::Foundation::{DUPLICATE_HANDLE_OPTIONS, DuplicateHandle, HANDLE};
use windows::Win32::System::Threading::GetCurrentProcess;

std::thread_local! {
    static RETAINED_CLOSE: Cell<bool> = const { Cell::new(false) };
    static SPAWN_FAULT: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn with_retained_close<R>(f: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            RETAINED_CLOSE.set(false);
        }
    }
    RETAINED_CLOSE.set(true);
    let _reset = Reset;
    f()
}

pub(super) fn with_spawn_fault<R>(f: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SPAWN_FAULT.set(false);
        }
    }
    SPAWN_FAULT.set(true);
    let _reset = Reset;
    f()
}

pub(super) fn retained_close_restriction(
    job: &JobObject,
) -> Result<Option<JobObject>, WeftonError> {
    if !RETAINED_CLOSE.get() {
        return Ok(None);
    }
    restricted_cleanup_job(job)
}

fn test_case() -> Option<String> {
    std::env::var("WEFTON_TEST_MXC_OS_CASE").ok()
}

pub(super) fn spawn_suspended_unconfirmed() -> bool {
    SPAWN_FAULT.get() && test_case().as_deref() == Some("spawn-unconfirmed")
}

pub(super) fn spawn_child_unconfirmed() -> bool {
    SPAWN_FAULT.get() && test_case().as_deref() == Some("spawn-child-unconfirmed")
}

pub(super) fn hold_query_until_deadline() -> bool {
    test_case().as_deref() == Some("job-deadline")
}

pub(super) fn query_before_termination() -> bool {
    test_case().as_deref() == Some("job-query-once")
}

#[allow(unsafe_code)]
pub(super) fn restricted_cleanup_job(job: &JobObject) -> Result<Option<JobObject>, WeftonError> {
    const JOB_OBJECT_QUERY: u32 = 0x0004;
    const JOB_OBJECT_TERMINATE: u32 = 0x0008;
    static FIRST_QUERY: AtomicBool = AtomicBool::new(true);
    let rights = match test_case().as_deref() {
        Some("job-query" | "job-deadline") => JOB_OBJECT_TERMINATE,
        Some("job-query-once") if FIRST_QUERY.swap(false, Ordering::Relaxed) => {
            JOB_OBJECT_TERMINATE
        }
        Some("job-terminate") => JOB_OBJECT_QUERY,
        _ => return Ok(None),
    };
    let mut handle = HANDLE(std::ptr::null_mut());
    // SAFETY: the original Job and the out parameter are live for the call.
    unsafe {
        let process = GetCurrentProcess();
        DuplicateHandle(
            process,
            job.handle,
            process,
            &mut handle,
            rights,
            false,
            DUPLICATE_HANDLE_OPTIONS(0),
        )
    }
    .map_err(|error| {
        super::mapping::job_error(
            "test_job_duplicate_failed",
            "windows test job capability could not be restricted",
            Some(error.code().0 as u32),
        )
    })?;
    Ok(Some(JobObject {
        handle,
        teardown: super::JobTeardown::Duplicate,
    }))
}

pub(super) fn close_with_restriction(
    job: &JobObject,
    deadline: std::time::Instant,
) -> Result<Option<super::JobVerification>, WeftonError> {
    use super::windows_impl;
    let Some(restricted) = retained_close_restriction(job)? else {
        return Ok(None);
    };
    if query_before_termination() {
        return windows_impl::query_job_once(&restricted).map(Some);
    }
    if let Err(error) = windows_impl::begin_terminate_job(&restricted) {
        eprintln!("test MXC boundary: kernel Job termination failed");
        return Err(error);
    }
    match windows_impl::query_job_once(&restricted)? {
        unconfirmed @ super::JobVerification::VerificationUnavailable => {
            if hold_query_until_deadline() {
                while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                    std::thread::sleep(left.min(std::time::Duration::from_millis(10)));
                }
                eprintln!("test MXC boundary: Job query still unconfirmed at deadline");
                return Err(windows_impl::terminate_timeout());
            }
            eprintln!("test MXC boundary: kernel Job query failed");
            Ok(Some(unconfirmed))
        }
        done @ super::JobVerification::ActiveProcesses(0) => Ok(Some(done)),
        super::JobVerification::ActiveProcesses(_) => {
            windows_impl::terminate_job(&restricted, deadline).map(Some)
        }
    }
}

pub(super) fn check_created_child(child: &super::OwnedProcessHandle) -> Result<(), WeftonError> {
    if !spawn_child_unconfirmed() {
        return Ok(());
    }
    if let Some(path) = std::env::var_os("WEFTON_TEST_MXC_CHILD_READY") {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(250);
        while std::time::Instant::now() < end
            && !std::fs::metadata(&path).is_ok_and(|entry| entry.is_file() && entry.len() > 0)
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    use wefton_foundation::core_error::JsonValue;
    let mut error = super::mapping::job_error(
        "spawn_child_unconfirmed",
        "retained child termination unconfirmed",
        None,
    );
    error
        .details
        .insert("child_terminated".into(), JsonValue::String("false".into()));
    error.details.insert(
        "child_pid".into(),
        JsonValue::String(super::owned_process_id(child).to_string()),
    );
    if let Ok(created) = super::owned_process_creation(child) {
        error.details.insert(
            "child_creation".into(),
            JsonValue::String(created.to_string()),
        );
    }
    Err(error)
}
