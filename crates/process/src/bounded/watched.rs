//! Monitor a child with independent idle and total deadlines.

use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};
use wefton_execution_ports::process::GitCopyTiming;

#[derive(Debug, PartialEq, Eq)]
pub enum Deadline {
    Idle,
    Total,
}

const KEPT: usize = 64 * 1024;

/// How a watched child ended.
pub struct Watched {
    /// Its own exit code; `None` when it had to be stopped.
    pub exit: Option<i32>,
    pub stdout: Vec<u8>,
    /// The end of its error output.
    pub stderr: Vec<u8>,
    pub deadline: Option<Deadline>,
    pub cleanup_verified: bool,
}

fn keep(into: &mut Vec<u8>, chunk: &[u8]) {
    into.extend_from_slice(chunk);
    let over = into.len().saturating_sub(KEPT);
    into.drain(..over);
}

/// Read what is there now; `false` at the end of the stream.
fn take<'a>(from: &mut impl Read, block: &'a mut [u8]) -> (&'a [u8], bool) {
    match from.read(block) {
        Ok(0) => (&[], false),
        Ok(count) => (&block[..count], true),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => (&[], true),
        Err(_) => (&[], false),
    }
}

/// Own the child until its root was reaped. The group is used only to
/// recognize descendants of this invocation. Every signal targets one PID.
struct WatchedChild {
    child: crate::reap::Waited,
    #[cfg(target_os = "linux")]
    root: Option<crate::proc_ref::ProcRef>,
    closed: bool,
}

impl WatchedChild {
    fn new(child: Child) -> Self {
        let child = crate::reap::Waited::of_new(child);
        #[cfg(target_os = "linux")]
        let root = crate::proc_ref::ProcRef::from_child(&child)
            .or_else(|| crate::proc_ref::ProcRef::from_unreaped_child(&child));
        Self {
            child,
            #[cfg(target_os = "linux")]
            root,
            closed: false,
        }
    }

    fn close(&mut self, stop: bool) -> (Option<ExitStatus>, bool) {
        let end = Instant::now() + crate::process_group::drain_grace();
        if stop && self.child.id_for_words() > 1 {
            let _ = self.child.kill();
        }
        #[cfg(target_os = "linux")]
        let tree_closed = self
            .root
            .as_ref()
            .is_some_and(|root| super::descendants::cleanup_tree(root, &[], end).is_ok());
        #[cfg(not(target_os = "linux"))]
        let tree_closed = true;
        let retired = loop {
            match self.child.try_wait() {
                Ok(None) if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => break result.ok().flatten(),
            }
        };
        self.closed = true;
        (retired, tree_closed && retired.is_some())
    }
}

impl Drop for WatchedChild {
    fn drop(&mut self) {
        if !self.closed {
            self.close(true);
        }
    }
}

/// Read bounded output and sample for an advance every two seconds.
pub fn run(
    mut command: std::process::Command,
    timing: GitCopyTiming,
    observe: &mut dyn FnMut(&[u8]) -> bool,
) -> io::Result<Watched> {
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    crate::die_with_parent::arm(&mut command);
    let start = Instant::now();
    let total_end = start
        .checked_add(timing.remaining)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let grace = crate::process_group::drain_grace();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = wefton_foundation::spawn_gate::exclusive(|| command.spawn())?;
    let mut guard = WatchedChild::new(child);
    let (Some(mut out), Some(mut err)) = (guard.child.take_stdout(), guard.child.take_stderr())
    else {
        return Err(io::Error::from(io::ErrorKind::BrokenPipe));
    };
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut block = vec![0_u8; 8192];
    let (mut out_open, mut err_open) = (true, true);
    let mut last_advance = start;
    let interval = (timing.idle / 4).min(Duration::from_secs(2));
    let mut next_sample = start + interval;
    let mut advanced = false;
    let mut ended_at = None;
    let deadline = loop {
        let now = Instant::now();
        if now >= total_end {
            break Some(Deadline::Total);
        }
        if now >= next_sample {
            advanced |= observe(&[]);
            if advanced {
                last_advance = now;
                advanced = false;
            }
            next_sample = now + interval;
        }
        let ended = matches!(
            crate::process_group::grouped_root_exited(&mut guard.child),
            Ok(true)
        );
        if ended {
            let since = *ended_at.get_or_insert_with(Instant::now);
            // A helper it left behind may hold the streams open.
            if (!out_open && !err_open) || since.elapsed() >= grace {
                break None;
            }
        } else if now.duration_since(last_advance) >= timing.idle {
            break Some(Deadline::Idle);
        }
        let mut fds = [
            libc::pollfd {
                fd: if out_open { out.as_raw_fd() } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if err_open { err.as_raw_fd() } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: two valid pollfd entries for descriptors this function owns.
        #[allow(unsafe_code)]
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, 50) };
        if ready <= 0 {
            continue;
        }
        if fds[0].revents != 0 {
            let (chunk, open) = take(&mut out, &mut block);
            out_open = open;
            if !chunk.is_empty() {
                keep(&mut stdout, chunk);
            }
        }
        if fds[1].revents != 0 {
            let (chunk, open) = take(&mut err, &mut block);
            err_open = open;
            if !chunk.is_empty() {
                keep(&mut stderr, chunk);
                advanced |= observe(chunk);
            }
        }
    };
    let (status, cleanup_verified) = guard.close(deadline.is_some());
    let exit = if deadline.is_none() && cleanup_verified {
        status.and_then(|status| status.code())
    } else {
        None
    };
    Ok(Watched {
        exit,
        stdout,
        stderr,
        deadline,
        cleanup_verified,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn sh(script: &str) -> std::process::Command {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    fn timing(idle_ms: u64, total_ms: u64) -> GitCopyTiming {
        GitCopyTiming {
            idle: Duration::from_millis(idle_ms),
            remaining: Duration::from_millis(total_ms),
            max_file_bytes: 4 << 30,
        }
    }

    #[test]
    fn advancing_copy_outlives_idle() {
        let mut said = Vec::new();
        let ran = run(
            sh("for n in 1 2 3 4 5 6; do printf $n >&2; sleep 0.2; done; echo done"),
            timing(700, 5000),
            &mut |chunk| {
                said.extend_from_slice(chunk);
                !chunk.is_empty()
            },
        )
        .expect("start");
        assert!(ran.deadline.is_none() && ran.cleanup_verified);
        assert_eq!(
            (ran.exit, said, ran.stdout),
            (Some(0), b"123456".to_vec(), b"done\n".to_vec())
        );
    }

    #[test]
    fn repeated_output_cannot_extend_idle() {
        let ran = run(
            sh("while :; do echo unchanged >&2; done"),
            timing(600, 3000),
            &mut |_| false,
        )
        .expect("start");
        assert_eq!(ran.deadline, Some(Deadline::Idle));
        assert!(ran.exit.is_none() && ran.cleanup_verified);
    }

    #[test]
    fn advancing_copy_cannot_exceed_total_budget() {
        let ran = run(
            sh("while :; do echo moving >&2; done"),
            timing(1000, 1700),
            &mut |chunk| !chunk.is_empty(),
        )
        .expect("start");
        assert_eq!(ran.deadline, Some(Deadline::Total));
        assert!(ran.exit.is_none() && ran.cleanup_verified);
    }
}
