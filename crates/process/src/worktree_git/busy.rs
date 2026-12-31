//! Git that may take as long as the repository is large.
//! 可依儲存庫大小長時間執行的 git。

use super::{check_cwd, reason_error};
use std::path::Path;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{GitCopyObserver, GitCopyTiming, GitRunOutput};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

/// Settings that name no program, whatever the repository says.
const HARDENED: [&str; 4] = [
    "core.sshCommand=false",
    "core.askPass=false",
    "credential.helper=",
    "protocol.ext.allow=never",
];

pub(super) fn run(
    cwd: &Path,
    args: &[String],
    env: &ChildEnvironment,
    timing: GitCopyTiming,
    observe: &mut GitCopyObserver<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<GitRunOutput, WeftonError> {
    let message = "git failed";
    check_cwd(cwd, message)?;
    // A boundary refusal is already the one sentence the person must read; it
    // becomes the message itself, as in the command road. A Wall 0 refusal
    // keeps its machine reason so promotion can hold the batch for it.
    let failed = |reason: &str| {
        if reason.starts_with("cannot run git in") {
            return reason_error(ErrorCode::IoError, reason, message);
        }
        #[cfg(target_os = "linux")]
        if crate::git_drivers::is_driver_refusal(reason) {
            return reason_error(
                ErrorCode::IoError,
                reason.trim(),
                crate::git_drivers::DRIVER_REFUSAL_REASON,
            );
        }
        reason_error(ErrorCode::IoError, message, reason)
    };
    let words: Vec<String> = HARDENED
        .iter()
        .flat_map(|setting| ["-c".to_string(), (*setting).to_string()])
        .chain(args.iter().cloned())
        .collect();
    let mut prepared = crate::host_git::host_git(cwd, words, env, whose)
        .map_err(|error| failed(&error.to_string()))?;
    if prepared.confined {
        // Only this watched copy grows its CPU and single-file limits. The
        // mount policy, memory cap and wall-clock supervision still apply.
        let limits = prepared
            .args
            .iter_mut()
            .skip_while(|arg| arg.as_os_str() != "/usr/bin/prlimit")
            .skip(1)
            .take_while(|arg| arg.as_os_str() != "--");
        for limit in limits {
            if limit.to_string_lossy().starts_with("--cpu=") {
                *limit = format!("--cpu={}", timing.remaining.as_secs().saturating_add(1)).into();
            } else if limit.to_string_lossy().starts_with("--fsize=") {
                *limit = format!("--fsize={}", timing.max_file_bytes).into();
            }
        }
    }
    let neutralized_filters = prepared.neutralized_filters.clone();
    let neutralized_merge_drivers = prepared.neutralized_merge_drivers.clone();
    let display_args = prepared.display_args.clone();
    let command = prepared.command(cwd);
    use crate::bounded::watched::Deadline;
    #[cfg(target_os = "linux")]
    let pack = PackDirectory::new(cwd);
    let ran = crate::bounded::watched::run(command, timing, &mut |chunk| {
        #[cfg(target_os = "linux")]
        let bytes = chunk.is_empty().then(|| pack.bytes()).flatten();
        #[cfg(not(target_os = "linux"))]
        let bytes = None;
        observe(chunk, bytes)
    })
    .map_err(|error| failed(&error.to_string()))?;
    if !ran.cleanup_verified {
        return Err(failed("cleanup_unconfirmed"));
    }
    match ran.deadline {
        Some(Deadline::Idle) => return Err(failed("git_copy_idle")),
        Some(Deadline::Total) => return Err(failed("git_copy_total")),
        None => {}
    }
    let exit_code = ran.exit.unwrap_or(-1);
    let mut stderr = ran.stderr;
    if exit_code != 0 {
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
            &ran.stdout,
            exit_code,
            &neutralized_merge_drivers,
            &display_args,
        );
    }
    Ok(GitRunOutput {
        exit_code,
        stdout: ran.stdout,
        stderr,
    })
}

/// Inspect Git's temporary pack through directory descriptors pinned before spawn.
#[cfg(target_os = "linux")]
struct PackDirectory(Option<std::os::fd::OwnedFd>);

#[cfg(target_os = "linux")]
impl PackDirectory {
    fn new(cwd: &Path) -> Self {
        Self(pack_directory(cwd))
    }

    fn bytes(&self) -> Option<u64> {
        use rustix::fs::{Dir, FileType, Mode, OFlags, fstat, openat};
        let parent = self.0.as_ref()?;
        let entries = Dir::read_from(parent).ok()?;
        let mut bytes = 0_u64;
        for entry in entries.take(512) {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let name_bytes = name.to_bytes();
            if !name_bytes.starts_with(b"tmp_pack_") && !name_bytes.ends_with(b".pack") {
                continue;
            }
            let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let Ok(file) = openat(parent, name, flags, Mode::empty()) else {
                continue;
            };
            let stat = fstat(&file).ok()?;
            if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile {
                bytes = bytes.saturating_add(u64::try_from(stat.st_size).ok()?);
            }
        }
        Some(bytes)
    }
}

#[cfg(target_os = "linux")]
fn pack_directory(cwd: &Path) -> Option<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let root = open(cwd, flags, Mode::empty()).ok()?;
    let git = openat(&root, ".git", flags, Mode::empty()).ok()?;
    let objects = openat(&git, "objects", flags, Mode::empty()).ok()?;
    openat(&objects, "pack", flags, Mode::empty()).ok()
}

#[cfg(target_os = "linux")]
pub(super) fn snapshot(
    _source: &Path,
    _destination: &Path,
    _verify: &mut dyn FnMut() -> Result<bool, WeftonError>,
) -> Result<bool, WeftonError> {
    // The agent-written list is deleted (every repository may have been
    // written by an agent), so no fast path can prove its source trusted:
    // the caller falls back to the verified fetch.
    Ok(false)
}
