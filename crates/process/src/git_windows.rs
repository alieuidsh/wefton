#[cfg(windows)]
pub(crate) fn run_git_windows(
    command: &std::process::Command,
    cwd: &std::path::Path,
    timeout: std::time::Duration,
    input: Option<&[u8]>,
    message: &str,
) -> Result<wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError>
{
    let environment = crate::bounded::command_env(command);
    let path = environment
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| std::ffi::OsString::from(value));
    let inherited_path = std::env::var_os("PATH");
    let executable = path
        .iter()
        .chain(inherited_path.iter())
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git.exe"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| git_error(message, "git.exe not found on PATH"))?;
    // Git is wefton's own short host-side work that the command waits on: normal priority.
    let spec = crate::bounded::BoundedSpec {
        program: executable.to_string_lossy().into_owned(),
        args: crate::bounded::command_args(command),
        env: environment,
        cwd: command
            .get_current_dir()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| cwd.to_path_buf()),
        stdin: match input {
            Some(data) => crate::bounded::BoundedStdin::Bytes(data.to_vec()),
            None => crate::bounded::BoundedStdin::Null,
        },
        timeout,
        cleanup: std::time::Duration::from_secs(1),
        appcontainer_sid: None,
        max_output: crate::worktree_git::git_capture_limit(),
        stdout_cap: crate::worktree_git::git_capture_limit(),
        stderr_cap: crate::worktree_git::git_capture_limit(),
    };
    let outcome =
        crate::bounded::run_bounded_as(spec, crate::bounded::ChildPriority::HostHelper, None);
    if outcome.cleanup != crate::bounded::BoundedCleanup::VerifiedDead {
        return Err(git_error(message, "cleanup_unconfirmed"));
    }
    if outcome.spawn_error.is_some() {
        return Err(git_error(message, "SPAWN_ERROR"));
    }
    if outcome.timed_out {
        return Err(git_error(message, "deadline"));
    }
    if outcome.output_overflow {
        return Err(git_error(message, "output_overflow"));
    }
    Ok(wefton_execution_ports::process::GitRunOutput {
        exit_code: outcome.exit.and_then(|status| status.code()).unwrap_or(-1),
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    })
}

#[cfg(windows)]
fn git_error(message: &str, reason: &str) -> wefton_foundation::core_error::WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.chars().take(500).collect()),
    );
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::IoError,
        message,
        &details,
        &held,
    )
}

#[cfg(windows)]
pub(crate) fn run_monitored(
    cwd: &std::path::Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    timeout: std::time::Duration,
    sample: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
) -> Result<wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError>
{
    use crate::bounded::{
        BoundedCleanup, BoundedSpec, BoundedStdin, ChildPriority, spawn_bounded_as,
    };
    use std::time::{Duration, Instant};
    let message = "monitored private Git clone failed";
    let path = env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value)
        .ok_or_else(|| git_error(message, "git_path_missing"))?;
    let executable = std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git.exe"))
        .find(|path| path.is_file() && !path.starts_with(cwd))
        .and_then(|path| path.canonicalize().ok())
        .ok_or_else(|| git_error(message, "git_path_missing"))?;
    let program = executable
        .to_str()
        .ok_or_else(|| git_error(message, "git_path_invalid"))?;
    let program = program.strip_prefix(r"\\?\").unwrap_or(program).to_owned();
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| git_error(message, "deadline"))?;
    sample()?;
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Err(git_error(message, "deadline"));
    }
    let mut environment = env.clone();
    wefton_contracts::child_env::git_message_locale(&mut environment);
    let spec = BoundedSpec {
        program,
        cwd: cwd.into(),
        args: args.to_vec(),
        env: environment,
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(2),
        max_output: 64 * 1024,
        stdout_cap: 64 * 1024,
        stderr_cap: 64 * 1024,
        appcontainer_sid: None,
    };
    let mut sample_error = None;
    let mut next = Instant::now() + Duration::from_secs(2);
    let result = match spawn_bounded_as(spec, ChildPriority::HostHelper, None) {
        Ok(child) => child.wait_sampled(&mut || {
            if Instant::now() >= next {
                sample_error = sample().err();
                next = Instant::now() + Duration::from_secs(2);
            }
            sample_error.is_none()
        }),
        Err(outcome) => outcome,
    };
    if result.cleanup != BoundedCleanup::VerifiedDead {
        return Err(git_error(message, "cleanup_unconfirmed"));
    }
    if let Some(error) = sample_error {
        return Err(error);
    }
    if result.timed_out || result.output_overflow || result.spawn_error.is_some() {
        return Err(git_error(message, "git_run_unconfirmed"));
    }
    sample()?;
    Ok(wefton_execution_ports::process::GitRunOutput {
        exit_code: result.exit_code().unwrap_or(-1),
        stdout: result.stdout,
        stderr: result.stderr,
    })
}
