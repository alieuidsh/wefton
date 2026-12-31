use wefton_foundation::core_error::WeftonError;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    WaitForSingleObject,
};

#[allow(unsafe_code)]
fn creation(handle: HANDLE) -> Result<u64, WeftonError> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: handle remains owned by the caller; all outputs are valid stack storage.
    unsafe { GetProcessTimes(handle, created, exited, kernel, user) }.map_err(|error| {
        super::mapping::job_error(
            "creation_time_unavailable",
            "windows process identity query failed",
            Some(error.code().0 as u32),
        )
    })?;
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

pub(crate) fn owned_creation(process: &super::OwnedProcessHandle) -> Result<u64, WeftonError> {
    creation(process.state.process)
}

pub(crate) fn handle_creation(handle: HANDLE) -> Option<u64> {
    creation(handle).ok()
}

#[allow(unsafe_code)]
pub(crate) fn terminate_identity(
    pid: u32,
    expected: u64,
    deadline: std::time::Instant,
) -> Result<(), WeftonError> {
    use windows::Win32::System::Threading::{PROCESS_TERMINATE, TerminateProcess};
    let handle = match unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    } {
        Ok(handle) => handle,
        Err(error)
            if error.code() == windows::core::HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) =>
        {
            return Ok(());
        }
        Err(error) => {
            return Err(super::mapping::job_error(
                "process_probe_failed",
                "windows process probe failed",
                Some(error.code().0 as u32),
            ));
        }
    };
    let result = (|| {
        if creation(handle)? != expected {
            return Err(super::mapping::job_error(
                "child_identity_mismatch",
                "windows child identity did not match the retained process",
                None,
            ));
        }
        unsafe { TerminateProcess(handle, 1) }.map_err(|error| {
            super::mapping::job_error(
                "terminate_failed",
                "windows child termination failed",
                Some(error.code().0 as u32),
            )
        })?;
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let millis = remaining.as_millis().min(u128::from(u32::MAX)) as u32;
        match unsafe { WaitForSingleObject(handle, millis) } {
            WAIT_OBJECT_0 => Ok(()),
            _ => Err(super::mapping::timeout_error(
                "terminate_timeout",
                "windows child termination timed out",
            )),
        }
    })();
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

#[allow(unsafe_code)]
pub(crate) fn live_creation(pid: u32) -> Result<Option<u64>, WeftonError> {
    // SAFETY: no borrowed pointers; this handle is closed on every path below.
    let handle = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    } {
        Ok(handle) => handle,
        Err(error)
            if error.code() == windows::core::HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(super::mapping::job_error(
                "process_probe_failed",
                "windows process probe failed",
                Some(error.code().0 as u32),
            ));
        }
    };
    let result =
        creation(handle).and_then(|created| match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_OBJECT_0 => Ok(None),
            WAIT_TIMEOUT => Ok(Some(created)),
            _ => Err(super::mapping::job_error(
                "process_probe_failed",
                "windows process wait query failed",
                None,
            )),
        });
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}
