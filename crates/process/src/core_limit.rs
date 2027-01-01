//! No crash report from inside a sandbox: every launch into a box sets
//! `RLIMIT_CORE` to 1/1 (the kernel skips a piped helper for limit 1).

/// The core limit inside a box: exactly one byte.
#[cfg(target_os = "linux")]
pub const BOX_CORE_LIMIT: u64 = 1;

/// Set the core limit of `command`'s child. Best-effort, never fatal.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn arm(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: only getrlimit/setrlimit, between fork and exec.
    unsafe {
        command.pre_exec(|| {
            let mut current = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(libc::RLIMIT_CORE, &mut current) != 0 {
                return Ok(());
            }
            // A hard 0 is the host forbidding cores; 1 would raise it.
            if current.rlim_max == 0 {
                return Ok(());
            }
            // When core_pattern pipes to a program the kernel ignores RLIMIT_CORE,
            // 0 included, and hands the crashed process's memory to that program
            // (core(5), do_coredump). Only the value 1 makes the kernel abort
            // the dump, so a soft 0 is raised to 1 wherever the hard limit
            // allows it.
            current.rlim_cur = BOX_CORE_LIMIT;
            current.rlim_max = BOX_CORE_LIMIT;
            let _ = libc::setrlimit(libc::RLIMIT_CORE, &current);
            Ok(())
        });
    }
}

/// The host's own hard core limit, when it can be read. `Some(0)` means
/// the host forbids cores, so a box stays 0/0 and doctor says what that
/// means; `None` is unreadable (or not Linux), never a fault.
#[cfg(target_os = "linux")]
pub fn host_hard_limit() -> Option<u64> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit only reads the calling process.
    #[allow(unsafe_code)]
    let read = unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut current) };
    (read == 0).then_some(current.rlim_max)
}

/// No core limit outside Linux: there is no hard 0 to report.
#[cfg(not(target_os = "linux"))]
pub fn host_hard_limit() -> Option<u64> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn arm(_command: &mut std::process::Command) {}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn host_core_hard() -> u64 {
        let mut current = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit only reads the calling process.
        #[allow(unsafe_code)]
        let read = unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut current) };
        assert_eq!(read, 0);
        current.rlim_max
    }

    /// The core limit in bytes, soft and hard: `ulimit` prints 512-byte
    /// blocks and reads 1 byte back as 0, so only the kernel's own file
    /// says 1. Builtins only, so it also runs inside a box.
    const READ_CORE_LIMIT: &str = "while read -r a b c d e f rest; do if [ \"$a $b $c $d\" = \"Max core file size\" ]; then echo \"$e $f\"; fi; done </proc/self/limits";

    #[test]
    fn armed_child_holds_one_unless_the_host_forbids_cores() {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", READ_CORE_LIMIT]);
        arm(&mut command);
        let output = command.output().expect("spawn");
        assert!(output.status.success());
        let expected = if host_core_hard() == 0 {
            "0 0\n"
        } else {
            "1 1\n"
        };
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    }

    #[test]
    fn host_hard_limit_reads_the_same_hard_limit() {
        assert_eq!(host_hard_limit(), Some(host_core_hard()));
    }

    #[test]
    fn a_second_pre_exec_hook_keeps_the_first() {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new("/bin/sh");
        command.args([
            "-c",
            &format!(
                "while read -r a b c d e rest; do if [ \"$a $b $c\" = \"Max file size\" ]; then echo \"$d $e\"; fi; done </proc/self/limits; {READ_CORE_LIMIT}"
            ),
        ]);
        // SAFETY: setrlimit only touches the child, between fork and exec.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(|| {
                let limit = libc::rlimit {
                    rlim_cur: 5120,
                    rlim_max: 5120,
                };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        arm(&mut command);
        let output = command.output().expect("spawn");
        assert!(output.status.success());
        let core = if host_core_hard() == 0 { "0 0" } else { "1 1" };
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("5120 5120\n{core}\n")
        );
    }
}
