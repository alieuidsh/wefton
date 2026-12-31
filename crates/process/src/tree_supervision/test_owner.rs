//! A runner that a test started ends with the test program.
//!
//! The daemon leaves its starter's session on purpose, so a test run that is
//! cancelled cannot reach it: it would go on for hours. In builds for tests
//! the starter therefore looks for the test program among its own parents
//! and hands its id and start time to the daemon, which ends when that program
//! is gone. Not part of a release.

use std::collections::BTreeMap;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use crate::proc_ref::platform::{ReadOutcome, read_stat_at};

const OWNER_ENV: &str = "WEFTON_TEST_RUNNER_OWNER";

/// Name the test program for a daemon about to be started.
pub(crate) fn hand_on(environment: &mut BTreeMap<String, String>) {
    if let Some(owner) = std::env::var(OWNER_ENV).ok().or_else(find) {
        environment.insert(OWNER_ENV.into(), owner);
    }
}

/// Cargo puts test programs into a folder `deps`; the programs that they
/// start lie beside it.
fn find() -> Option<String> {
    let proc = std::path::Path::new("/proc");
    let mut pid = std::process::id();
    for _ in 0..32 {
        let ReadOutcome::Present(child) = read_stat_at(proc, pid) else {
            return None;
        };
        pid = child.ppid;
        if pid <= 1 {
            return None;
        }
        let program = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        if program
            .parent()
            .and_then(std::path::Path::file_name)
            .is_some_and(|folder| folder == "deps")
        {
            let ReadOutcome::Present(owner) = read_stat_at(proc, pid) else {
                return None;
            };
            return owner.live.then(|| format!("{pid}:{}", owner.start));
        }
    }
    None
}

/// In the daemon: end it once the test program that owns it is gone. Its
/// sandboxes end with it.
pub fn follow() {
    let Some(owner) = std::env::var_os(OWNER_ENV) else {
        return;
    };
    let parsed = owner.to_str().and_then(|owner| {
        let (pid, start) = owner.split_once(':')?;
        let raw = pid.parse::<i32>().ok().filter(|&pid| pid > 1)?;
        Some((Pid::from_raw(raw)?, start.parse::<u64>().ok()?))
    });
    let Some((pid, start)) = parsed else {
        exit(1);
    };
    // Open first. If this process exits during the stat read and its number
    // is reused, poll still observes the exit of the process we opened.
    let handle = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(handle) => handle,
        Err(Errno::SRCH) => exit(0),
        Err(_) => exit(1),
    };
    let pid = pid.as_raw_nonzero().get().unsigned_abs();
    match read_stat_at(std::path::Path::new("/proc"), pid) {
        ReadOutcome::Present(owner) if owner.start == start => {}
        ReadOutcome::Present(_) | ReadOutcome::Gone => exit(0),
        ReadOutcome::Unreadable => exit(1),
    }
    if std::thread::Builder::new()
        .name("test-owner".into())
        .spawn(move || {
            let mut watched = [PollFd::new(&handle, PollFlags::IN)];
            let slice = Timespec {
                tv_sec: 60,
                tv_nsec: 0,
            };
            loop {
                match poll(&mut watched, Some(&slice)) {
                    Ok(0) | Err(Errno::INTR) => {}
                    Ok(_)
                        if watched[0]
                            .revents()
                            .intersects(PollFlags::IN | PollFlags::HUP) =>
                    {
                        exit(0);
                    }
                    _ => exit(1),
                }
            }
        })
        .is_err()
    {
        exit(1);
    }
}

#[allow(unsafe_code)]
fn exit(code: i32) -> ! {
    // SAFETY: _exit ends only this process, without waiting on stdio or
    // cleanup locks that another daemon thread might hold.
    unsafe { libc::_exit(code) }
}
