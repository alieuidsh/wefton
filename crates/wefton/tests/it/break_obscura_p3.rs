//! Failing tests that prove the file rules are not done.
//! Each test below FAILS on tip 5f5b0b5cd5db5e5199b59b3c96fde2baab34b5e1.
//! Host-level, no sandbox, no engine: the supervisor binary or the public
//! door client is the real entry in every test.
//! Run: cargo test -p wefton --test it -- break_p3_
//! DANGER: tests that end processes end only what they started, by positive pid.

#![cfg(target_os = "linux")]

use std::io::Read as _;
use std::path::PathBuf;

// TMPDIR steering shares break_obscura_p1's lock and helper: the lock is
// process-global, so two private locks would interleave steers and break
// ambient-path tests running in parallel.
use crate::break_obscura_p1::{bind_door, with_tmpdir};

/// The process tmp, read once: tests steer TMPDIR per test, and a base
/// read under another test's TMPDIR would nest too deep for sockets.
fn test_tmp() -> PathBuf {
    static TMP: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(std::env::temp_dir);
    TMP.clone()
}

fn unique_base(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(31000);
    test_tmp().join(format!(
        "wefton-break-p3-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ))
}

fn supervise(turndir: &std::path::Path, agent: &[&str]) -> std::process::Command {
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.arg("--wefton-turn-supervise")
        .arg("--turn-dir")
        .arg(turndir)
        .arg("--");
    for word in agent {
        cmd.arg(word);
    }
    cmd
}

// Hold the exact agent identity so cleanup still works after its parent dies.
struct AgentGuard(std::os::fd::OwnedFd);

impl AgentGuard {
    fn new(pid: u32) -> Self {
        assert!(pid > 1, "refusing to guard pid {pid}");
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        Self(rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap())
    }

    fn kill(&self) {
        let _ = rustix::process::pidfd_send_signal(&self.0, rustix::process::Signal::KILL);
    }
}

impl Drop for AgentGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

fn wait_for_door(turndir: &std::path::Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !turndir.join("door.sock").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the turn never served its door"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Children of `parent`, by parent-pid scan. Only the test's own tree is
/// ever signalled with these numbers, and only after a >1 check.
fn children_of(parent: u32) -> Vec<u32> {
    let mut out = Vec::new();
    if parent <= 1 {
        return out;
    }
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid <= 1 || pid == std::process::id() {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let ppid = stat[close + 2..]
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<u32>().ok())
            .unwrap_or(0);
        if ppid == parent {
            out.push(pid);
        }
    }
    out
}

fn child_pid_of(parent: u32) -> u32 {
    children_of(parent).into_iter().next().unwrap_or(0)
}

#[allow(unsafe_code)]
fn signal(pid: u32, number: libc::c_int) {
    assert!(pid > 1, "never signal 0, 1 or a group");
    assert!(pid != std::process::id(), "never signal this test");
    unsafe {
        libc::kill(pid as libc::pid_t, number);
    }
}

fn wait_agent_of(sup_pid: u32) -> u32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let found = child_pid_of(sup_pid);
        if found > 1 {
            return found;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the agent never started below the supervisor"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn make_private_dir(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
}

// P2 (door socket mode): the sheet and the report say the socket is 0600,
// but the live door is 0700. `fchmod` on the listener fd returns success on
// Linux yet changes nothing for a unix socket, so the path-chmod fallback
// never runs (turn_supervisor.rs, bind path). Owner-only either way, but
// the specified mode and the engine-gated 0600 assertion disagree.
#[test]
fn break_p3_door_sock_is_0600() {
    use std::os::unix::fs::MetadataExt as _;
    let turndir = unique_base("mode");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut sup = wefton_process::test_guard::ChildGuard::spawn(&mut supervise(
        &turndir,
        &["/bin/sleep", "3600"],
    ))
    .unwrap();
    let sup_pid = sup.id();
    assert!(sup_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(sup_pid);
    let _agent_guard = AgentGuard::new(agent_pid);

    let dir_mode = std::fs::metadata(&turndir).unwrap().mode() & 0o777;
    let sock_mode = std::fs::metadata(turndir.join("door.sock")).unwrap().mode() & 0o777;

    _agent_guard.kill();
    let _ = sup.wait();
    let _ = std::fs::remove_dir_all(&turndir);

    assert_eq!(dir_mode, 0o700, "control: the turn folder is 0700");
    assert_eq!(
        sock_mode, 0o600,
        "the door socket must be 0600, not born-0700 left as is"
    );
}

// P1 (silent door misreported): a door that accepts and never answers must
// fail as NoWorker ("did not answer in time"), never as NoDoor. On Linux a
// read timeout surfaces as WouldBlock, not TimedOut, so the TimedOut arm in
// `read_reply` is dead and the silent door falls back to NoDoor — the
// caller silently runs a second worker instead of reporting the reason.
#[test]
fn break_p3_silent_door_is_no_worker_not_no_door() {
    use std::time::Duration;
    use wefton::turn_supervisor::{DoorFailure, REQUEST_LINE, request_turn_worker_with_timeout};
    let base = unique_base("silent");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("wefton-turn-browser");
    make_private_dir(&turndir);
    let door = turndir.join("door.sock");
    // Keep the real peer check, request and kernel read timeout. No
    // worker boots here, so the client needs no worker startup budget.
    let listener = bind_door(&door);
    let server = std::thread::spawn(move || {
        use rustix::event::{PollFd, PollFlags, poll};
        let limit = Duration::from_secs(30);
        let mut ready = [PollFd::new(&listener, PollFlags::IN)];
        assert_eq!(
            poll(&mut ready, Some(&limit.try_into().unwrap())).unwrap(),
            1
        );
        listener.set_nonblocking(true).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(limit)).unwrap();
        let mut request = [0; REQUEST_LINE.len() + 1];
        stream.read_exact(&mut request).unwrap();
        assert_eq!(&request[..], format!("{REQUEST_LINE}\n").as_bytes());
        // No reply. The client must give up and close its end first.
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    });
    let outcome = with_tmpdir(&base, || {
        request_turn_worker_with_timeout(Duration::from_millis(250))
    });
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&base);
    assert!(
        matches!(&outcome, Err(DoorFailure::NoWorker(reason)) if reason.contains("did not answer in time")),
        "a silent door is a late answer (NoWorker), never NoDoor, got {outcome:?}"
    );
}

// P2 (ignored-stop exit code): the report documents an ignored-stop
// fallback of 143 for TERM, but a TERM-ignoring agent yields 137. The
// fallback only fires when the agent is still unreaped 200ms after the
// tree kill, which never happens: the KILLed status is reaped and wins.
#[test]
fn break_p3_term_ignored_agent_exits_143() {
    let turndir = unique_base("term-ign");
    let _ = std::fs::remove_dir_all(&turndir);
    let ready_dir = tempfile::tempdir().unwrap();
    let ready = ready_dir.path().join("ready");
    let mut sup = wefton_process::test_guard::ChildGuard::spawn(&mut supervise(
        &turndir,
        &[
            "/bin/sh",
            "-c",
            "trap '' TERM; : > \"$1\"; sleep 3600",
            "fixture",
            ready.to_str().unwrap(),
        ],
    ))
    .unwrap();
    let sup_pid = sup.id();
    assert!(sup_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(sup_pid);
    let _agent_guard = AgentGuard::new(agent_pid);
    assert!(
        std::path::Path::new(&format!("/proc/{agent_pid}")).exists(),
        "the agent runs"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !ready.is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "agent did not install its traps"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    signal(sup_pid, libc::SIGTERM);
    let status = sup.wait().unwrap();
    let _ = std::fs::remove_dir_all(&turndir);
    assert_eq!(
        status.code(),
        Some(143),
        "a TERM-ignoring agent must exit as the documented ignored-stop 143"
    );
}

// P2 (ignored-stop exit code): the report documents an ignored-stop
// fallback of 130 for INT, but an INT-ignoring agent yields 143. Same dead
// fallback: the escalation TERM kills the agent and the reaped 143 wins.
#[test]
fn break_p3_int_ignored_agent_exits_130() {
    let turndir = unique_base("int-ign");
    let _ = std::fs::remove_dir_all(&turndir);
    let ready_dir = tempfile::tempdir().unwrap();
    let ready = ready_dir.path().join("ready");
    let mut sup = wefton_process::test_guard::ChildGuard::spawn(&mut supervise(
        &turndir,
        &[
            "/bin/sh",
            "-c",
            "trap '' INT; : > \"$1\"; sleep 3600",
            "fixture",
            ready.to_str().unwrap(),
        ],
    ))
    .unwrap();
    let sup_pid = sup.id();
    assert!(sup_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(sup_pid);
    let _agent_guard = AgentGuard::new(agent_pid);
    assert!(
        std::path::Path::new(&format!("/proc/{agent_pid}")).exists(),
        "the agent runs"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !ready.is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "agent did not install its traps"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    signal(sup_pid, libc::SIGINT);
    let status = sup.wait().unwrap();
    let _ = std::fs::remove_dir_all(&turndir);
    assert_eq!(
        status.code(),
        Some(130),
        "an INT-ignoring agent must exit as the documented ignored-stop 130"
    );
}
