//! Die with the starter, without a gap.
//!
//! Every sandbox launch passes `--die-with-parent --unshare-pid`, so nothing
//! of a sandbox outlives the process that started it. Between the fork and
//! the wrapper's own death watch there is still a short gap: a starter
//! killed in it leaves the child alive. It is closed where the child is
//! made: the death signal is set before exec, and the parent is checked
//! afterwards (a starter already dead reparented the child, so the child
//! ends itself instead of running on).

/// The starter's own pid, for the check after the death signal is set.
#[cfg(target_os = "linux")]
pub fn parent_pid() -> i32 {
    rustix::process::getpid().as_raw_nonzero().get()
}

/// Set the death signal and check the parent afterwards.
///
/// # Safety
///
/// Call only between fork and exec (a `pre_exec` hook). Uses only
/// async-signal-safe calls and never allocates.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub unsafe fn arm_in_child(parent: i32) -> std::io::Result<()> {
    // SAFETY: prctl, getppid and _exit are async-signal-safe; the caller
    // runs this only between fork and exec.
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::getppid() != parent {
            libc::_exit(127);
        }
    }
    Ok(())
}

/// Arm "die with the starter" on a command with no other `pre_exec` hook.
/// Commands that already set one compose [`arm_in_child`] into it instead:
/// a second `pre_exec` would replace the first.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn arm(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    let parent = parent_pid();
    // SAFETY: the hook only calls `arm_in_child`, which is safe there.
    unsafe {
        command.pre_exec(move || arm_in_child(parent));
    }
}

/// No sandbox outlives its starter on other systems either; there is no
/// gap to close without fork.
#[cfg(not(target_os = "linux"))]
pub fn arm(_command: &mut std::process::Command) {}
