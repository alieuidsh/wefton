use super::windows_impl::{begin_terminate_job, query_full_accounting, terminate_timeout};
use wefton_foundation::core_error::WeftonError;

#[allow(unsafe_code)]
pub(super) fn bind_for_teardown(job: &mut super::JobObject) -> Result<u128, WeftonError> {
    use windows::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    if !matches!(job.teardown, super::JobTeardown::UnboundOwner)
        || !query_full_accounting(job)
            .is_some_and(|i| i.TotalProcesses == 0 && i.ActiveProcesses == 0)
    {
        return Err(super::mapping::job_error(
            "job_binding_unavailable",
            "profile Job must be unused and owned by its launcher",
            None,
        ));
    }
    let mut nonce = [0u8; 16];
    // SAFETY: system-preferred RNG accepts no algorithm handle and a valid writable buffer.
    let result = unsafe { BCryptGenRandom(None, &mut nonce, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    let id = u128::from_ne_bytes(nonce);
    if result.is_err() || id == 0 {
        return Err(super::mapping::job_error(
            "job_binding_unavailable",
            "profile Job identity could not be generated",
            None,
        ));
    }
    job.teardown = super::JobTeardown::BoundOwner(id);
    Ok(id)
}

pub(super) fn stop_for_teardown(
    job: super::JobObject,
    deadline: std::time::Instant,
) -> Result<super::StoppedOwnedJob, WeftonError> {
    let id = job.teardown_id().ok_or_else(|| {
        super::mapping::job_error(
            "job_binding_unavailable",
            "profile Job has no binding",
            None,
        )
    })?;
    if std::time::Instant::now() >= deadline {
        return Err(terminate_timeout());
    }
    begin_terminate_job(&job)?;
    loop {
        let empty = query_full_accounting(&job).is_some_and(|info| info.ActiveProcesses == 0);
        let observed = std::time::Instant::now();
        let left = deadline.saturating_duration_since(observed);
        if left.is_zero() {
            return Err(terminate_timeout());
        }
        if empty {
            drop(job);
            return Ok(super::StoppedOwnedJob {
                id,
                observed,
                deadline,
            });
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(10)));
    }
}
