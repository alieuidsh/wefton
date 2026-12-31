use super::*;
use crate::win_process::{self, JobObject, JobVerification, OwnedProcessHandle};
use std::sync::atomic::{AtomicU64, Ordering};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};

pub(super) struct Child {
    process: OwnedProcessHandle,
    job: JobObject,
}

fn job_name(identity: &str) -> String {
    format!(r"Global\WeftonRefWriter-{identity}")
}

pub(super) fn spawn(
    prepared: crate::host_git::HostGit,
    cwd: &Path,
    deadline: Instant,
) -> io::Result<(Child, String)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let identity = format!(
        "{}-{now}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let job = win_process::create_ref_writer_job(&job_name(&identity))?;
    let path = prepared
        .env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| std::ffi::OsString::from(value));
    let inherited = std::env::var_os("PATH");
    let executable = path
        .iter()
        .chain(inherited.iter())
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git.exe"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| io::Error::other("git.exe not found on PATH"))?;
    let process = win_process::spawn_in_job_piped(
        &job,
        &ProcessSpawnRequest {
            command: executable.to_string_lossy().into_owned(),
            argv: prepared
                .args
                .into_iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
            cwd: cwd.to_owned(),
            environment: prepared.env,
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: identity.clone(),
                phase: "git ref transaction".into(),
                remaining_ms: deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        },
    )
    .map_err(|error| io::Error::other(error.message))?;
    drop(process.take_stderr());
    Ok((Child { process, job }, identity))
}

impl Child {
    pub(super) fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.process.take_stdin().map(|pipe| Box::new(pipe) as _)
    }

    pub(super) fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.process.take_stdout().map(|pipe| Box::new(pipe) as _)
    }

    pub(super) fn exited(&self) -> Option<bool> {
        if win_process::owned_process_running(&self.process) {
            return None;
        }
        win_process::wait_process_bounded(&self.process, Instant::now() + Duration::from_millis(10))
            .ok()
            .map(|status| status == 0)
    }

    pub(super) fn end(&mut self, kill: bool, deadline: Instant) -> bool {
        let result = if kill {
            win_process::terminate_job(&self.job, deadline)
        } else {
            win_process::query_job_once(&self.job)
        };
        result.is_ok_and(|state| state == JobVerification::ActiveProcesses(0))
    }
}

pub(super) fn recover(identity: &str, deadline: Instant) -> bool {
    if identity.len() > 100
        || !identity
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'-')
    {
        return false;
    }
    match win_process::reopen_ref_writer_job(&job_name(identity)) {
        Ok(None) => true,
        Ok(Some(job)) => {
            let grace = deadline.min(Instant::now() + Duration::from_millis(250));
            loop {
                if win_process::query_job_once(&job)
                    .is_ok_and(|state| state == JobVerification::ActiveProcesses(0))
                {
                    return true;
                }
                if Instant::now() >= grace {
                    return win_process::terminate_job(&job, deadline)
                        .is_ok_and(|state| state == JobVerification::ActiveProcesses(0));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Err(_) => false,
    }
}
