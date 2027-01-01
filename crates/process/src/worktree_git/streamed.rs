//! Git output that is read while git writes it, never held as a whole.
//! 邊產生邊讀取的 git 輸出，不整份放進記憶體。

use super::{Command, plain_error, prepare_command, reason_error, short_reason, stopped_by_limit};
use std::path::Path;
use std::time::Duration;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{GitInput, GitReader, GitRunOutput};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

/// How long git may neither take nor give anything before it counts as stuck. The
/// commands that compress or index work a long while without a word.
fn stall_limit(args: &[String]) -> Duration {
    let silent = args
        .iter()
        .any(|arg| arg == "pack-objects" || arg == "index-pack");
    Duration::from_secs(if silent { 600 } else { 120 })
}

pub(super) fn read_git(
    cwd: &Path,
    args: &[String],
    env: &ChildEnvironment,
    input: Option<&mut GitInput<'_>>,
    read: &mut GitReader<'_>,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<GitRunOutput, WeftonError> {
    let stall = stall_limit(args);
    let Command {
        mut command,
        resolved_cwd,
        confined,
        message,
        neutralized_filters,
        neutralized_merge_drivers,
        display_args,
        ..
    } = prepare_command(cwd, args, env, repo)?;
    if command.get_current_dir().is_none() {
        command.current_dir(&resolved_cwd);
    }
    let failed = |what: &str, reason: &str| {
        reason_error(ErrorCode::IoError, &format!("{message}{what}"), reason)
    };
    let outcome = crate::bounded::stream::run(command, input, stall, read)
        .map_err(|error| failed("", &short_reason(error.to_string().trim())))?;
    if !outcome.cleanup_verified {
        return Err(failed("", "cleanup_unconfirmed"));
    }
    if outcome.stalled {
        return Err(failed(
            ": git exceeded the stall or transfer time limit / git 超過停滯或傳輸時間上限",
            "deadline",
        ));
    }
    // What git itself says comes first: a cut stream makes the reader fail too.
    if let Some(code) = outcome.exit
        && code != 0
    {
        let mut stderr = outcome.stderr;
        if let Some(refusal) = crate::git_drivers::detect_neutralized_filter_stop(
            &stderr,
            &neutralized_filters,
            &display_args,
        ) {
            return Err(reason_error(
                ErrorCode::IoError,
                &refusal,
                crate::git_drivers::DRIVER_REFUSAL_REASON,
            ));
        }
        crate::git_drivers::maybe_append_merge_driver_note(
            &mut stderr,
            &[],
            code,
            &neutralized_merge_drivers,
            &display_args,
        );
        if confined && stopped_by_limit(code, &stderr) {
            return Err(failed(
                ": git reached a limit of memory, disk or processor time / git 達到記憶體、磁碟或處理器時間上限",
                "git_resource_limit",
            ));
        }
        outcome.read?;
        return Ok(GitRunOutput {
            exit_code: code,
            stdout: Vec::new(),
            stderr,
        });
    }
    outcome.read?;
    let Some(code) = outcome.exit else {
        return Err(plain_error(ErrorCode::IoError, &message));
    };
    Ok(GitRunOutput {
        exit_code: code,
        stdout: Vec::new(),
        stderr: outcome.stderr,
    })
}
