//! The hardened form every host git command of wefton is started in.
//! wefton 在主機上啟動 git 指令的統一強化形式。

#[cfg(windows)]
use super::spawn_input_refusal;
#[cfg(unix)]
use super::strip_verbatim;
#[cfg(not(unix))]
use super::{EmptyHooks, strip_verbatim};
use super::{check_cwd, reason_error, short_reason, spawn_env};
use std::path::{Path, PathBuf};

/// A host git command ready to be given its input and output.
pub(super) struct Command {
    pub(super) command: std::process::Command,
    /// The filter `command` inherits, for a run that builds the command anew.
    #[cfg(target_os = "linux")]
    pub(super) filter: Option<std::sync::Arc<crate::sealed_filter::SealedFilter>>,
    pub(super) resolved_cwd: PathBuf,
    pub(super) confined: bool,
    pub(super) message: String,
    pub(super) neutralized_filters: Vec<crate::git_drivers::NeutralizedFilter>,
    pub(super) neutralized_merge_drivers: Vec<String>,
    pub(super) display_args: Vec<String>,
    #[cfg(not(unix))]
    pub(super) hooks: EmptyHooks,
}

pub(super) fn prepare_command(
    cwd: &Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<Command, wefton_foundation::core_error::WeftonError> {
    prepare_inner(cwd, args, env, repo)
}

fn prepare_inner(
    cwd: &Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<Command, wefton_foundation::core_error::WeftonError> {
    let operation = args
        .chunks(2)
        .find(|pair| pair[0] != "-c")
        .map_or("git", |pair| pair[0].as_str());
    let message = format!("git {operation} failed");
    check_cwd(cwd, &message)?;
    #[cfg(not(unix))]
    let hooks = EmptyHooks::new().map_err(|error| {
        reason_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            &message,
            &short_reason(error.to_string().trim()),
        )
    })?;
    let resolved_cwd = if cwd.as_os_str().is_empty() || cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|base| base.join(cwd))
            .unwrap_or_else(|_| cwd.to_path_buf())
    };
    let mut hooks_config = std::ffi::OsString::from("core.hooksPath=");
    #[cfg(unix)]
    hooks_config.push("/dev/null");
    #[cfg(not(unix))]
    hooks_config.push(strip_verbatim(hooks.0.clone()));
    let mut words: Vec<std::ffi::OsString> =
        vec!["-C".into(), strip_verbatim(resolved_cwd.clone()).into()];
    // The same neutered words the no-sandbox fallback carries, from the
    // one list, so the two paths can never disagree.
    let owned: Vec<std::ffi::OsString> = args.iter().map(|arg| arg.into()).collect();
    words.extend(crate::host_git::neuter_words(hooks_config, &owned));
    let confined = crate::host_git::host_git(&resolved_cwd, words, &spawn_env(env), repo);
    let prepared = confined.map_err(|error| {
        // A boundary refusal is already the one sentence the person must read
        // (what changed, and the repair); it becomes the message itself, so the
        // command line shows it instead of the operation name. A Wall 0
        // refusal keeps its machine reason so promotion can hold the batch.
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            #[cfg(target_os = "linux")]
            if crate::git_drivers::is_driver_refusal(&error.to_string()) {
                return reason_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    error.to_string().trim(),
                    crate::git_drivers::DRIVER_REFUSAL_REASON,
                );
            }
            if error.to_string().starts_with("cannot run git in") {
                return reason_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    error.to_string().trim(),
                    &message,
                );
            }
        }
        reason_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            &message,
            &short_reason(error.to_string().trim()),
        )
    })?;
    let confined = prepared.confined;
    let neutralized_filters = prepared.neutralized_filters.clone();
    let neutralized_merge_drivers = prepared.neutralized_merge_drivers.clone();
    let display_args = prepared.display_args.clone();
    #[cfg(target_os = "linux")]
    let filter = prepared.filter.clone();
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = prepared.unplaced_command();
    #[cfg(windows)]
    if let Some(reason) = spawn_input_refusal(&command) {
        return Err(reason_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            &message,
            reason,
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    Ok(Command {
        command,
        #[cfg(target_os = "linux")]
        filter,
        resolved_cwd,
        confined,
        message,
        neutralized_filters,
        neutralized_merge_drivers,
        display_args,
        #[cfg(not(unix))]
        hooks,
    })
}
