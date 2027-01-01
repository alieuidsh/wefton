//! A child whose output is read piece by piece by the caller.
//! 由呼叫端逐段讀取輸出的子行程。

use super::{BoundedChild, BoundedCleanup, close_verified, poll_until, read_capped_cancelled};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::{Arc, atomic::AtomicBool, atomic::AtomicU64, atomic::Ordering};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::WeftonError;

const STDERR_CAP: usize = 64 * 1024;
/// Give even whole-repository pack and index commands two hours of
/// transfer time. Progress renews the shorter stall timer only.
const TRANSFER_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

/// How long a git stopped at its limit gets after SIGTERM to clean up
/// after itself before SIGKILL follows.
#[cfg(target_os = "linux")]
const TERM_GRACE: Duration = Duration::from_secs(2);

/// Asks our own child to end: SIGTERM by its kernel handle, never by name,
/// scan or number. A failure to signal is nothing: the SIGKILL
/// below follows either way.
#[cfg(target_os = "linux")]
fn term_own_child(child: &crate::reap::Waited) {
    child.signal(rustix::process::Signal::TERM);
}

/// How a streamed child ended.
pub struct Streamed {
    /// Its own exit code; `None` when it had to be stopped.
    pub exit: Option<i32>,
    pub stderr: Vec<u8>,
    /// The stall timer or the cumulative transfer budget expired.
    pub stalled: bool,
    pub cleanup_verified: bool,
    pub read: Result<(), WeftonError>,
}

/// A full stdin pipe must not keep the scoped writer alive past cancellation,
/// even if another process still has the read end open.
struct Feed<'a> {
    stdin: std::process::ChildStdin,
    cancelled: &'a AtomicBool,
    taken: &'a AtomicU64,
    since: Instant,
}

impl Write for Feed<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        while !self.cancelled.load(Ordering::Relaxed) {
            match self.stdin.write(buffer) {
                Ok(count) => {
                    let now = u64::try_from(self.since.elapsed().as_millis()).unwrap_or(u64::MAX);
                    self.taken.store(now, Ordering::Relaxed);
                    return Ok(count);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            let mut fd = libc::pollfd {
                fd: self.stdin.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: one valid pollfd for the held pipe.
            #[allow(unsafe_code)]
            if unsafe { libc::poll(&mut fd, 1, 50) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stdin.flush()
    }
}

struct StopInput<'a>(&'a AtomicBool);

impl Drop for StopInput<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct Pipe<'a> {
    out: std::process::ChildStdout,
    stall: Duration,
    left: Duration,
    stalled: bool,
    taken: &'a AtomicU64,
    since: Instant,
}

impl Pipe<'_> {
    /// Nothing given and nothing taken for the whole stall time.
    fn stuck(&self, waiting: Instant) -> bool {
        let taken = self.since + Duration::from_millis(self.taken.load(Ordering::Relaxed));
        waiting.max(taken).elapsed() >= self.stall
    }
}

impl Read for Pipe<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        // Only charge time inside Read. Between calls the consumer may
        // be checking objects or writing extracted files to a slow disk.
        let waiting = Instant::now();
        let result = loop {
            let left = self.left.saturating_sub(waiting.elapsed());
            if self.stalled || left.is_zero() {
                break Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            let timeout = left.as_millis().clamp(1, 50) as i32;
            let mut fd = libc::pollfd {
                fd: self.out.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd for a descriptor this struct owns.
            #[allow(unsafe_code)]
            let ready = unsafe { libc::poll(&mut fd, 1, timeout) };
            if ready > 0 {
                break self.out.read(buffer);
            }
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    break Err(error);
                }
            }
            if self.stuck(waiting) {
                self.stalled = true;
                break Err(io::Error::from(io::ErrorKind::TimedOut));
            }
        };
        self.left = self.left.saturating_sub(waiting.elapsed());
        if self.left.is_zero() || self.stalled {
            self.stalled = true;
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        result
    }
}

/// Start `command` in its own process group and give its output to `read`. A child that
/// gives nothing for `stall` is stopped; the time `read` itself needs does not count.
pub fn run(
    command: std::process::Command,
    input: Option<&mut (dyn Read + Send + '_)>,
    stall: Duration,
    read: &mut dyn FnMut(&mut dyn Read) -> Result<(), WeftonError>,
) -> io::Result<Streamed> {
    run_with_budget(command, input, stall, TRANSFER_LIMIT, read)
}

fn run_with_budget(
    mut command: std::process::Command,
    input: Option<&mut (dyn Read + Send + '_)>,
    stall: Duration,
    budget: Duration,
    read: &mut dyn FnMut(&mut dyn Read) -> Result<(), WeftonError>,
) -> io::Result<Streamed> {
    command
        .stdin(if input.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let start = Instant::now();
    let spawn_end = start + Duration::from_secs(60);
    let grace = crate::process_group::drain_grace();
    #[cfg(target_os = "linux")]
    let mut child =
        crate::process_group::spawn_grouped_bounded(&mut command, spawn_end, spawn_end + grace)
            .map_err(|(error, _)| error)?;
    #[cfg(not(target_os = "linux"))]
    let mut child = crate::reap::Waited::spawn(&mut command)?;
    let stdout = child.take_stdout();
    let stderr = child.take_stderr();
    let cancelled = Arc::new(AtomicBool::new(false));
    // Dropping the guard stops the whole group, also when `read` panics.
    let mut guard = BoundedChild {
        child: Some(child),
        readers: Vec::new(),
        cancelled: Arc::clone(&cancelled),
        overflow: Arc::new(AtomicBool::new(false)),
        work_end: spawn_end,
        cleanup_end: spawn_end + grace,
        done: false,
        root_pin: None,
    };
    guard.pin_root();
    let pin = guard.root_pin;
    let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
        return Err(io::Error::from(io::ErrorKind::BrokenPipe));
    };
    let feed = input.and_then(|input| {
        let stdin = guard.child.as_mut()?.take_stdin()?;
        Some((input, stdin))
    });
    if let Some((_, stdin)) = &feed {
        let fd = stdin.as_raw_fd();
        // SAFETY: the parent owns this pipe end exclusively, and both
        // fcntl commands take integer arguments only.
        #[allow(unsafe_code)]
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    let error_fd = stderr.as_raw_fd();
    let error_cancelled = Arc::clone(&cancelled);
    let errors = std::thread::spawn(move || {
        read_capped_cancelled(stderr, error_fd, STDERR_CAP, &error_cancelled).0
    });
    let taken = AtomicU64::new(0);
    let stop_input = AtomicBool::new(false);
    let (answer, stalled, cleanup, exit) = std::thread::scope(|scope| {
        // Cancel before the scope joins its writer, including on unwind.
        let cancel = StopInput(&stop_input);
        if let Some((input, stdin)) = feed {
            let taken = &taken;
            let cancelled = &stop_input;
            // Ends when the input is given or the child is gone.
            scope.spawn(move || {
                let mut feed = Feed {
                    stdin,
                    cancelled,
                    taken,
                    since: start,
                };
                let _ = io::copy(input, &mut feed);
            });
        }
        let mut pipe = Pipe {
            out: stdout,
            stall,
            left: budget,
            stalled: false,
            taken: &taken,
            since: start,
        };
        let mut answer = read(&mut pipe);
        if answer.is_ok() && !pipe.stalled {
            // Whatever follows what the reader wanted, so that git can finish.
            if io::copy(&mut pipe, &mut io::sink()).is_err() && !pipe.stalled {
                answer = Err(super::port_uncertain_error(
                    "git_output_unread".into(),
                    None,
                ));
            }
        }
        let stalled = pipe.stalled;
        let child = guard
            .child
            .as_mut()
            .ok_or_else(|| io::Error::other("no child"))?;
        // After a failure of the reader git may have ended by itself already, or be blocked
        // on the pipe: a short look tells which.
        let patience = if stalled {
            Duration::ZERO
        } else if answer.is_ok() {
            stall
        } else {
            Duration::from_millis(500)
        };
        let ended = poll_until(
            || matches!(crate::process_group::grouped_root_exited(child), Ok(true)),
            Instant::now() + patience.min(pipe.left),
        );
        // A graceful exit during cleanup cannot turn a deadline into success.
        let stalled = stalled || (!ended && answer.is_ok());
        drop(cancel);
        // A git stopped at its limit (or stall) cleans up after itself
        // first: SIGTERM to our own child by its handle, up to 2 s, then
        // the SIGKILL in the close below.
        #[cfg(target_os = "linux")]
        let ended = if ended {
            true
        } else {
            term_own_child(child);
            poll_until(
                || matches!(crate::process_group::grouped_root_exited(child), Ok(true)),
                Instant::now() + TERM_GRACE,
            )
        };
        let cleanup = close_verified(child, pin.as_ref(), Instant::now() + grace);
        let exit = if !stalled && ended && cleanup == BoundedCleanup::VerifiedDead {
            child
                .try_wait()
                .ok()
                .flatten()
                .and_then(|status| status.code())
        } else {
            None
        };
        Ok::<_, io::Error>((answer, stalled, cleanup, exit))
    })?;
    cancelled.store(true, Ordering::Relaxed);
    guard.done = true;
    let stderr = errors.join().unwrap_or_default();
    Ok(Streamed {
        exit,
        stderr,
        stalled,
        cleanup_verified: cleanup == BoundedCleanup::VerifiedDead,
        read: answer,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_trickling_stream_cannot_renew_the_whole_transfer_budget() {
        for drain in [false, true] {
            let mut got = Vec::new();
            let ran = run_with_budget(
                sh("for n in 1 2 3 4 5 6 7 8; do printf x; sleep 0.1; done"),
                None,
                Duration::from_secs(3),
                Duration::from_millis(350),
                &mut |out| if drain { Ok(()) } else { all(out, &mut got) },
            )
            .unwrap();
            assert!(ran.stalled && ran.exit.is_none() && ran.cleanup_verified);
            assert!(got.len() < 8);
        }
    }

    #[test]
    fn transfer_budget_covers_exit_after_eof_with_a_full_input_pipe() {
        let mut input = io::repeat(b'x').take(16 << 20);
        let ran = run_with_budget(
            sh("exec 1>&-; exec sleep 2"),
            Some(&mut input),
            Duration::from_secs(5),
            Duration::from_millis(300),
            &mut |_| Ok(()),
        )
        .unwrap();
        assert!(ran.stalled && ran.exit.is_none() && ran.cleanup_verified);
        assert!(input.limit() > 0);
    }

    #[test]
    fn streaming_budget_excludes_the_consumers_own_work() {
        let mut got = Vec::new();
        let ran = run_with_budget(
            sh("printf first; printf second"),
            None,
            Duration::from_secs(3),
            Duration::from_secs(1),
            &mut |out| {
                std::thread::sleep(Duration::from_millis(1100));
                all(out, &mut got)
            },
        )
        .unwrap();
        assert!(!ran.stalled && ran.cleanup_verified);
        assert_eq!((ran.exit, got.as_slice()), (Some(0), &b"firstsecond"[..]));
    }

    fn sh(script: &str) -> std::process::Command {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    fn all(out: &mut dyn Read, into: &mut Vec<u8>) -> Result<(), WeftonError> {
        out.read_to_end(into)
            .map(drop)
            .map_err(|_| super::super::port_uncertain_error("read".into(), None))
    }

    #[test]
    fn a_child_that_stops_in_the_middle_is_stopped() {
        let mut got = Vec::new();
        let ran = run(
            sh("printf half; exec sleep 3600"),
            None,
            Duration::from_millis(500),
            &mut |out| all(out, &mut got),
        )
        .expect("start");
        assert!(ran.stalled && ran.exit.is_none() && ran.read.is_err());
        assert!(ran.cleanup_verified);
        assert_eq!(got, b"half");
    }

    #[test]
    fn a_slow_child_that_goes_on_is_not_stopped_and_its_failure_is_kept() {
        // Five one-second gaps under a three-second stall: the whole run
        // (5 s) outlasts the stall, so only steady progress keeps it alive.
        let mut got = Vec::new();
        let ran = run(
            sh("for n in 1 2 3 4 5; do printf $n; sleep 1; done; echo no >&2; exit 3"),
            None,
            Duration::from_secs(3),
            &mut |out| all(out, &mut got),
        )
        .expect("start");
        assert!(!ran.stalled);
        assert_eq!(
            (ran.exit, got.as_slice(), ran.stderr.as_slice()),
            (Some(3), &b"12345"[..], &b"no\n"[..])
        );
    }

    #[test]
    fn the_input_is_given_while_the_output_is_read() {
        let given = vec![b'x'; 4 * 1024 * 1024];
        let mut input = given.as_slice();
        let mut got = Vec::new();
        let ran = run(
            sh("exec cat"),
            Some(&mut input),
            Duration::from_secs(60),
            &mut |out| all(out, &mut got),
        )
        .expect("start");
        assert_eq!((ran.exit, got), (Some(0), given));
    }

    #[test]
    fn a_reader_that_refuses_ends_a_child_that_has_more_to_say() {
        let ran = run(sh("exec yes"), None, Duration::from_secs(60), &mut |_| {
            Err(super::super::port_uncertain_error("no".into(), None))
        })
        .expect("start");
        assert!(ran.read.is_err() && ran.exit.is_none() && ran.cleanup_verified);
    }

    #[test]
    fn a_stopped_child_is_asked_first_with_sigterm() {
        // A child that traps TERM and leaves a marker: the reader stalls,
        // the child gets SIGTERM first (the marker appears) and is gone
        // after, by its own exit or the SIGKILL below.
        let dir = tempfile::tempdir().expect("temp dir");
        let marker = dir.path().join("termed");
        // The shell waits on a background sleep, so a trapped TERM runs
        // the trap at once (a foreground child would defer it): the trap
        // leaves the marker and ends the sleep, and the shell exits.
        let marker_arg = marker.to_string_lossy().replace('\'', "'\\''");
        let script = format!(
            "sleep 3600 & S=$!; trap 'touch \"$1\"; [ \"$S\" -gt 1 ] && kill \"$S\" 2>/dev/null' TERM; set -- '{}'; printf half; wait $S",
            marker_arg
        );
        let mut got = Vec::new();
        let ran = run(sh(&script), None, Duration::from_millis(500), &mut |out| {
            all(out, &mut got)
        })
        .expect("start");
        assert!(ran.stalled && ran.read.is_err());
        assert!(ran.cleanup_verified);
        assert_eq!(got, b"half");
        assert!(
            marker.exists(),
            "the stopped child got SIGTERM before SIGKILL"
        );
    }
}
