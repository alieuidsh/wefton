use super::{Duration, Instant, Slot, WeftonError, lock, win_process};
use win_process::{JobObject, JobVerification};

pub(super) enum Job {
    Owned {
        handle: JobObject,
        terminating: bool,
    },
    Verified,
    Released,
}

impl Job {
    pub(super) fn new(handle: JobObject) -> Self {
        Self::Owned {
            handle,
            terminating: false,
        }
    }

    pub(super) fn release(&mut self) {
        if matches!(self, Self::Owned { .. }) {
            *self = Self::Released;
        }
    }

    pub(super) fn members(&self) -> Result<Vec<u32>, WeftonError> {
        match self {
            Self::Owned { handle, .. } => win_process::job_members(handle),
            _ => Ok(vec![]),
        }
    }

    fn termination_step(&mut self) -> Result<Option<bool>, WeftonError> {
        let Self::Owned {
            handle,
            terminating,
        } = self
        else {
            return Ok(Some(matches!(self, Self::Verified)));
        };
        if !*terminating {
            win_process::begin_terminate_job(handle)?;
            *terminating = true;
        }
        if win_process::query_job_once(handle)? == JobVerification::ActiveProcesses(0) {
            *self = Self::Verified;
            return Ok(Some(true));
        }
        Ok(None)
    }
}

pub(super) fn terminate(slot: &Slot, end: Instant) -> Result<bool, WeftonError> {
    loop {
        if let Some(verified) = lock(slot, end)?.job.termination_step()? {
            return Ok(verified);
        }
        if Instant::now() >= end {
            return Err(win_process::terminate_timeout());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_the_job_is_not_verification() {
        let mut job = Job::new(win_process::create_job().unwrap());
        job.release();
        assert_eq!(job.termination_step().unwrap(), Some(false));
    }

    #[test]
    fn zero_active_processes_is_stable_across_repeated_cleanup() {
        let mut job = Job::new(win_process::create_job().unwrap());
        assert_eq!(job.termination_step().unwrap(), Some(true));
        job.release();
        assert_eq!(job.termination_step().unwrap(), Some(true));
    }
}
