//! The user manager forgets a successful scope immediately. Stay inside it
//! until the payload exits and send one bit of kernel evidence to the owner.
//! Neither the box nor any other launch inherits the write end.
#![allow(unsafe_code)]

use std::io::{self, PipeReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

const FLAG: &str = "--wefton-scope-holder";
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Called by the executable before it marks inherited descriptors private.
pub fn enter() {
    ENABLED.store(true, Ordering::Release);
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new(FLAG)) {
        std::process::exit(run(args).unwrap_or(125));
    }
}

// This crate's own test binary has libtest's main: opt it into the holder
// here. A downstream test binary needs the very same static in its own
// crate: the linker drops this one with the rlib, so without its own copy
// the holder never engages there and an OOM that empties the scope leaves
// no proof behind.
#[cfg(any(test, feature = "test-runtime"))]
#[used]
#[unsafe(link_section = ".init_array")]
static TEST_ENTRY: extern "C" fn() = {
    extern "C" fn start() {
        enter();
    }
    start
};

pub(crate) fn configure(
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    command: &mut Command,
) -> io::Result<Option<PipeReader>> {
    let args = &request.argv;
    let prefix = args.iter().take_while(|arg| *arg != "--");
    let unit = prefix
        .clone()
        .find_map(|arg| arg.strip_prefix("--unit="))
        .filter(|unit| crate::scope_unit::is_own_unit(unit));
    let marker = prefix.count() + 4;
    let Some(unit) = unit.filter(|_| {
        ENABLED.load(Ordering::Acquire)
            && request.controls.systemd_scope_oom
            && request.command == "/usr/bin/systemd-run"
            && args.get(marker).is_some_and(|s| s == "wefton-scope")
            && args[..marker]
                .iter()
                .any(|s| s == "--property=OOMPolicy=continue")
    }) else {
        command.args(args);
        return Ok(None);
    };
    let mut payload = marker + 6;
    if args.get(payload).is_some_and(|s| s == "wefton-seat-cpu") {
        payload += 4;
    }
    if payload >= args.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (read, write) = io::pipe()?;
    let controls = request
        .controls
        .inherited_fds
        .iter()
        .map(|fd| fd.target.to_string())
        .collect::<Vec<_>>()
        .join(",");
    command
        .args(&args[..payload])
        .arg(format!("/proc/{}/exe", std::process::id()))
        .arg(FLAG)
        .arg(unit)
        .arg(write.as_raw_fd().to_string())
        .arg(controls)
        .args(&args[payload..]);
    // SAFETY: the closure owns this pipe. Only this child inherits it.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(write.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(Some(read))
}

/// Poll without consuming. EOF alone (a crash or an ordinary exit) says nothing.
pub(crate) fn positive(reader: &PipeReader) -> bool {
    let mut fd = libc::pollfd {
        fd: reader.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: fd describes one live descriptor and poll returns immediately.
    unsafe { libc::poll(&mut fd, 1, 0) == 1 && fd.revents & libc::POLLIN != 0 }
}

static CHILD: AtomicI32 = AtomicI32::new(-1);
static TERMINATING: AtomicBool = AtomicBool::new(false);
extern "C" fn forward_term(_: i32) {
    TERMINATING.store(true, Ordering::Release);
    let fd = CHILD.load(Ordering::Acquire);
    if fd >= 0 {
        // SAFETY: this is a pidfd for our own child. It is never reused.
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd,
                libc::SIGTERM,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            );
        }
    }
}

fn run(mut args: impl Iterator<Item = std::ffi::OsString>) -> Option<i32> {
    let unit = args.next()?.into_string().ok()?;
    if !crate::scope_unit::is_own_unit(&unit) || std::process::id() <= 1 {
        return None;
    }
    let path = crate::tree_supervision::native::scope_cgroup_for_pid(std::process::id(), "")?;
    if path.file_name()?.to_str()? != format!("{unit}.scope") {
        return None;
    }
    let mut events = std::fs::File::open(path.join("memory.events")).ok()?;
    let fd = args
        .next()?
        .to_str()?
        .parse::<i32>()
        .ok()
        .filter(|fd| *fd > 2)?;
    // SAFETY: verify the inherited pipe before taking ownership. The caller's
    // private control descriptors are disjoint from this pipe.
    let mut receipt = unsafe {
        if fd == events.as_raw_fd() || libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
            return None;
        }
        std::fs::File::from_raw_fd(fd)
    };
    use std::os::unix::fs::FileTypeExt;
    if !receipt.metadata().ok()?.file_type().is_fifo() {
        return None;
    }
    // Take only descriptors that were already open and inheritable
    // before spawning the payload. Invalid input must not name a new
    // descriptor created by the child supervisor.
    let controls = args.next()?.into_string().ok()?;
    let mut inherited = std::collections::BTreeMap::new();
    for number in controls.split(',').filter(|s| !s.is_empty()) {
        let target = number.parse::<i32>().ok()?;
        // SAFETY: the launch controls are the only inherited descriptors
        // above stderr without CLOEXEC. Take each one exactly once.
        unsafe {
            if target <= 2
                || inherited.contains_key(&target)
                || libc::fcntl(target, libc::F_GETFD) != 0
            {
                return None;
            }
            inherited.insert(target, OwnedFd::from_raw_fd(target));
        }
    }
    let mut payload = Command::new(args.next()?);
    payload.args(args);
    crate::die_with_parent::arm(&mut payload);
    // SAFETY: one thread, and the handler only writes atomics and forwards
    // through a kernel process handle. Exec resets caught signals.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            forward_term as *const () as libc::sighandler_t,
        );
    }
    let mut child = crate::reap::Waited::spawn(&mut payload).ok()?;
    let pid = child.id_for_words();
    if pid <= 1 {
        return None;
    }
    // SAFETY: no other thread can reap this newly spawned child.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if raw < 0 {
        return None;
    }
    // SAFETY: pidfd_open just returned this owned handle.
    let handle = unsafe { OwnedFd::from_raw_fd(raw) };
    CHILD.store(handle.as_raw_fd(), Ordering::Release);
    if TERMINATING.load(Ordering::Acquire) {
        forward_term(libc::SIGTERM);
    }
    drop(inherited);
    // The enclosing supervisor owns the deadline and cancellation of this
    // scope. Its death also ends the holder and the child via PDEATHSIG.
    let status = child.wait().ok()?;
    CHILD.store(-1, Ordering::Release);
    let mut bytes = [0; 4096];
    if let Ok(n) = events.read(&mut bytes)
        && n < bytes.len()
        && let Ok(body) = std::str::from_utf8(&bytes[..n])
        && crate::cgroup_oom::memory_events_oom_kill_count(body).is_some_and(|n| n > 0)
    {
        let _ = receipt.write_all(&[1]);
    }
    if let Some(signal) = status.signal() {
        // SAFETY: this is the child status from waitpid. Reproduce its
        // signal on this process only, never turn an exit 137 into SIGKILL.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
    status.code()
}
