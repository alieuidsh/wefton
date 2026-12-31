use super::{
    CandidateRequest, CollectorPaths, CollectorPlan, ErrorCode, MAX_BUNDLE_BYTES, WeftonError,
    refuse,
};
use std::{
    io::{self, Read},
    path::{Component, Path, PathBuf, Prefix},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_isolation_backends::win_mxc_os::{ObjectIdentity, capture_identity};
use wefton_isolation_backends::win_restricted_oneshot::{RestrictedOneShot, grants_are};
use wefton_isolation_backends::win_rt_acl::ops::{GrantAccess, LaunchGrant};
use wefton_process::win_process::{self, JobVerification};

#[derive(Clone, Copy, Debug)]
pub enum CollectorStep {
    Branch,
    Tip,
    Clean,
    Parent,
    Bundle,
}

impl CollectorStep {
    fn index_and_limit(self) -> (usize, usize) {
        match self {
            Self::Branch => (0, 256),
            Self::Tip => (1, 64),
            Self::Clean => (2, 4096),
            Self::Parent => (3, 128),
            Self::Bundle => (4, MAX_BUNDLE_BYTES),
        }
    }
}

fn capture_io(reason: &str) -> WeftonError {
    refuse(ErrorCode::IoError, reason)
}

fn git_exit(step: CollectorStep, status: u32, stderr: &[u8]) -> WeftonError {
    let mut error = capture_io("win_candidate_git_exit");
    let contains = |needle: &[u8]| {
        stderr
            .windows(needle.len())
            .any(|chunk| chunk.eq_ignore_ascii_case(needle))
    };
    let kind = if contains(b"dubious ownership") {
        "repository_ownership"
    } else if contains(b"this operation must be run in a work tree") {
        "worktree_open"
    } else if contains(b"not a git repository") {
        "repository_open"
    } else if contains(b"permission denied") || contains(b"access is denied") {
        "access_denied"
    } else if status == 0xc000_0135 {
        "runtime_dependency_missing"
    } else if status == 0xc000_0022 {
        "runtime_access_denied"
    } else {
        "unclassified"
    };
    error.details.extend([
        ("step".into(), JsonValue::String(format!("{step:?}"))),
        (
            "exit_code".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(status))),
        ),
        ("git_error".into(), JsonValue::String(kind.into())),
    ]);
    error
}

fn read_limited(mut stream: impl Read, limit: usize) -> Result<Vec<u8>, WeftonError> {
    let mut output = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let room = limit - output.len();
        let max = (room + 1).min(buffer.len());
        match stream.read(&mut buffer[..max]) {
            Ok(0) => return Ok(output),
            Ok(n) if n <= room => output.extend_from_slice(&buffer[..n]),
            Ok(_) => {
                return Err(refuse(
                    ErrorCode::LimitExceeded,
                    "win_candidate_output_exceeded",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(capture_io("win_candidate_pipe_read_failed")),
        }
    }
}

pub fn checked_git_dos_path(path: &Path) -> Result<PathBuf, WeftonError> {
    let invalid = || refuse(ErrorCode::Forbidden, "win_candidate_git_dos_path_invalid");
    if !path.is_absolute()
        || !matches!(
            path.components().next(),
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        )
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(invalid());
    }
    let canonical = path.canonicalize().map_err(|_| invalid())?;
    if !matches!(
        canonical.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_))
    ) {
        return Err(invalid());
    }
    let spelling = canonical
        .to_str()
        .and_then(|full| full.get(4..))
        .ok_or_else(invalid)?;
    let dos = PathBuf::from(spelling);
    if dos.canonicalize().map_err(|_| invalid())? != canonical {
        return Err(invalid());
    }
    Ok(dos)
}

fn dos_plan(
    request: &CandidateRequest<'_>,
    paths: &CollectorPaths<'_>,
) -> Result<(CollectorPlan, PathBuf), WeftonError> {
    let cwd = checked_git_dos_path(paths.scratch)?;
    let closure = paths
        .closure_path
        .iter()
        .map(|path| checked_git_dos_path(path))
        .collect::<Result<Vec<_>, _>>()?;
    let git = checked_git_dos_path(paths.git)?;
    if git.starts_with(&cwd) || closure.iter().any(|path| path.starts_with(&cwd)) {
        return Err(refuse(
            ErrorCode::Forbidden,
            "win_candidate_git_runtime_in_writable_scratch",
        ));
    }
    let plan = CollectorPlan::build(
        request,
        &CollectorPaths {
            git: &git,
            git_dir: &checked_git_dos_path(paths.git_dir)?,
            work_tree: &checked_git_dos_path(paths.work_tree)?,
            empty_hooks: &checked_git_dos_path(paths.empty_hooks)?,
            empty_config: &checked_git_dos_path(paths.empty_config)?,
            scratch: &cwd,
            temp: &checked_git_dos_path(paths.temp)?,
            system_root: &checked_git_dos_path(paths.system_root)?,
            com_spec: &checked_git_dos_path(paths.com_spec)?,
            closure_path: &closure,
        },
    )?;
    Ok((plan, cwd))
}

pub struct GitCollectorJob {
    run: RestrictedOneShot,
    roots: Vec<(PathBuf, ObjectIdentity)>,
}

impl GitCollectorJob {
    pub fn acquire(
        data_root: &Path,
        work_tree: &Path,
        scratch: &Path,
        images: &[PathBuf],
        deadline: Instant,
    ) -> Result<Self, WeftonError> {
        let roots = [work_tree, scratch]
            .into_iter()
            .map(|path| Ok((path.to_path_buf(), capture_identity(path)?)))
            .collect::<Result<Vec<_>, WeftonError>>()?;
        let mut grants = vec![
            LaunchGrant {
                path: work_tree.into(),
                access: GrantAccess::Read,
            },
            LaunchGrant {
                path: scratch.into(),
                access: GrantAccess::Write,
            },
        ];
        grants.extend(images.iter().map(|path| LaunchGrant {
            path: path.clone(),
            access: GrantAccess::Execute,
        }));
        let run = RestrictedOneShot::acquire(data_root, "git-collector", grants, deadline)?;
        Ok(Self { run, roots })
    }

    fn holds(&self, paths: &CollectorPaths<'_>) -> Result<bool, WeftonError> {
        if !grants_are(self.run.grants(), paths.work_tree, paths.scratch) {
            return Ok(false);
        }
        for path in [paths.work_tree, paths.scratch] {
            let now = capture_identity(path)?;
            if !self
                .roots
                .iter()
                .any(|(root, id)| root == path && *id == now)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn close(self, deadline: Instant) -> Result<(), WeftonError> {
        self.run.close(deadline)
    }
}

pub fn capture_candidate_step(
    request: &CandidateRequest<'_>,
    paths: &CollectorPaths<'_>,
    owner: &mut GitCollectorJob,
    step: CollectorStep,
    deadline: Instant,
) -> Result<Vec<u8>, WeftonError> {
    capture_candidate_step_with_diagnostic(request, paths, owner, step, deadline, |_| {})
}

#[doc(hidden)]
pub fn capture_candidate_step_with_diagnostic(
    request: &CandidateRequest<'_>,
    paths: &CollectorPaths<'_>,
    owner: &mut GitCollectorJob,
    step: CollectorStep,
    deadline: Instant,
    diagnostic_sink: impl FnOnce(&[u8]),
) -> Result<Vec<u8>, WeftonError> {
    if let Some(job) = owner.run.job() {
        verify_empty(job)?;
    }
    let denied = || {
        refuse(
            ErrorCode::Forbidden,
            "win_candidate_collector_grant_invalid",
        )
    };
    if !owner.holds(paths)? {
        return Err(denied());
    }
    let (plan, cwd) = dos_plan(request, paths)?;
    let (index, limit) = step.index_and_limit();
    let text = |value: &std::ffi::OsStr| {
        value
            .to_str()
            .filter(|value| !value.as_bytes().contains(&0))
            .map(str::to_owned)
            .ok_or_else(denied)
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let spawn_time = remaining.min(Duration::from_secs(10));
    if spawn_time.as_millis() == 0 {
        return Err(refuse(
            ErrorCode::LimitExceeded,
            "win_candidate_capture_deadline",
        ));
    }
    let spawn = ProcessSpawnRequest {
        command: text(&plan.program)?,
        argv: plan.commands[index]
            .iter()
            .map(|value| text(value))
            .collect::<Result<_, _>>()?,
        cwd,
        environment: {
            let mut env = plan
                .env
                .iter()
                .map(|(&name, value)| Ok((name.to_owned(), text(value)?)))
                .collect::<Result<_, WeftonError>>()?;
            wefton_contracts::child_env::git_message_locale(&mut env);
            env
        },
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: format!("win-candidate-{}", request.task_id),
            phase: "collector_spawn".into(),
            remaining_ms: spawn_time.as_millis() as u64,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let child = owner.run.spawn(&spawn, deadline)?;
    let result = (|| {
        drop(
            child
                .take_stdin()
                .ok_or_else(|| capture_io("win_candidate_pipe_missing"))?,
        );
        let stdout = child
            .take_stdout()
            .ok_or_else(|| capture_io("win_candidate_pipe_missing"))?;
        let stderr = child
            .take_stderr()
            .ok_or_else(|| capture_io("win_candidate_pipe_missing"))?;
        let (send, receive) = mpsc::channel();
        for (stream, cap, is_stdout) in [(stdout, limit, true), (stderr, 64 * 1024, false)] {
            let send = send.clone();
            thread::Builder::new()
                .name("wefton-git-capture".into())
                .spawn(move || {
                    let _ = send.send((is_stdout, read_limited(stream, cap)));
                })
                .map_err(|_| capture_io("win_candidate_pipe_reader_failed"))?;
        }
        drop(send);
        let mut output = None;
        let mut diagnostic = Vec::new();
        for _ in 0..2 {
            let left = deadline.saturating_duration_since(Instant::now());
            let (is_stdout, bytes) = receive.recv_timeout(left).map_err(|error| match error {
                RecvTimeoutError::Timeout => {
                    refuse(ErrorCode::LimitExceeded, "win_candidate_capture_deadline")
                }
                RecvTimeoutError::Disconnected => capture_io("win_candidate_pipe_reader_failed"),
            })?;
            let bytes = bytes?;
            if is_stdout {
                output = Some(bytes);
            } else {
                diagnostic = bytes;
            }
        }
        let status = win_process::wait_process_bounded(&child, deadline)?;
        if status != 0 {
            diagnostic_sink(&diagnostic);
            return Err(git_exit(step, status, &diagnostic));
        }
        output.ok_or_else(|| capture_io("win_candidate_pipe_reader_failed"))
    })();
    verify_empty(owner.run.job().ok_or_else(denied)?)?;
    if Instant::now() >= deadline {
        return Err(refuse(
            ErrorCode::LimitExceeded,
            "win_candidate_capture_deadline",
        ));
    }
    if !owner.holds(paths)? {
        return Err(denied());
    }
    result
}

fn verify_empty(job: &win_process::JobObject) -> Result<(), WeftonError> {
    if win_process::verify_job(job)? != JobVerification::ActiveProcesses(0) {
        return Err(capture_io("win_candidate_job_death_unconfirmed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_failure_reports_step_without_exposing_worker_stderr() {
        let error = git_exit(
            CollectorStep::Branch,
            128,
            b"fatal: not a git repository: private",
        );
        assert_eq!(
            error.details.get("git_error"),
            Some(&JsonValue::String("repository_open".into()))
        );
        assert!(!format!("{error:?}").contains("private"));
    }

    #[test]
    fn native_binary_pipe_reader_rejects_overflow_and_keeps_nul() {
        let bytes = [0, b'\r', b'\n', 255];
        assert_eq!(read_limited(bytes.as_slice(), bytes.len()).unwrap(), bytes);
        assert_eq!(
            read_limited(bytes.as_slice(), bytes.len() - 1)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded,
        );
    }
}
