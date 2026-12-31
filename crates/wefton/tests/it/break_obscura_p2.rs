//! Failing tests that prove the supervisor door is not done.
//! Each test below FAILS on tip d1bcca919d59147158d998e79044510e207d77db.
//! Host-level, no sandbox, no engine: the supervisor binary or the public
//! door client is the real entry in every test.
//! Run: cargo test -p wefton --test it -- break_p2_
//! DANGER: tests that end processes end only what they started, by positive pid.

#![cfg(target_os = "linux")]

use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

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
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(9000);
    test_tmp().join(format!(
        "wefton-break-p2-{}-{}-{name}",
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

fn wait_for_door(turndir: &std::path::Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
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
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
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

/// Start a fake door that answers one request line, then runs `answer` for
/// the reply. The server is this test process itself, so the client's peer
/// check (self or ancestor) passes and only the reply is under test.
fn fake_door_once(
    door_path: PathBuf,
    answer: impl FnOnce(&mut UnixStream) + Send + 'static,
) -> std::thread::JoinHandle<()> {
    if let Some(parent) = door_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&door_path);
    let listener = bind_door(&door_path);
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
        let mut line = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            match stream.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    if byte[0] == b'\n' || line.len() > 512 {
                        break;
                    }
                    line.push(byte[0]);
                }
                Err(_) => break,
            }
        }
        answer(&mut stream);
    })
}

fn make_private_dir(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn stranger_refused(door: &Path, request: &[u8]) -> io::Result<bool> {
    let mut stranger = UnixStream::connect(door)?;
    let timeout = Some(Duration::from_secs(5));
    stranger.set_write_timeout(timeout)?;
    stranger.set_read_timeout(timeout)?;
    let mut reply = [0; 1];
    match stranger
        .write_all(request)
        .and_then(|()| stranger.read(&mut reply))
    {
        Ok(bytes) => Ok(bytes == 0),
        // The door can refuse the peer before reading its request.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

// The supervisor's door never checks who asks.
// Any same-uid process that can connect (a second seat on a shared host
// tmp, a buggy helper child, or untrusted page code that escaped into the
// sandbox) ends the turn's worker with one close request.
#[test]
fn break_p2_door_stranger_close_is_dropped() {
    let turndir = unique_base("stranger-close");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut sup = supervise(&turndir, &["/bin/sleep", "60"]).spawn().unwrap();
    let sup_pid = sup.id();
    assert!(sup_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(sup_pid);

    // A stranger: this test process is a sibling of the agent, not the
    // supervisor's child, and speaks the raw protocol without any token.
    let refused = stranger_refused(
        &turndir.join("door.sock"),
        b"wefton-turn-browser-close-v1\n",
    );

    signal(agent_pid, libc::SIGKILL);
    let _ = sup.wait();
    let _ = std::fs::remove_dir_all(&turndir);

    assert!(
        refused.expect("stranger close probe"),
        "a stranger's close must be dropped without a reply"
    );
}

// Close is not the only unauthenticated
// request. Stranger requests burn the restart budget: after a few, the
// turn's browser is permanently dead for its own agent.
#[test]
fn break_p2_door_stranger_requests_do_not_burn_budget() {
    let base = tempfile::Builder::new()
        .prefix("p2-budget-")
        .tempdir_in(test_tmp())
        .unwrap();
    let turndir = base.path().join("turn");
    let door = turndir.join("door.sock");
    let agent = r#"
import select, socket, sys
if not select.select([sys.stdin.buffer], [], [], 50)[0] or sys.stdin.buffer.read(1) != b'!':
    sys.exit('no request from test')
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as door:
    door.settimeout(5)
    door.connect(sys.argv[1])
    door.sendall(b'wefton-turn-browser-v1\n')
    with door.makefile('rb') as reply:
        sys.stdout.buffer.write(reply.readline(4096))
"#;
    let mut command = supervise(
        &turndir,
        &["python3", "-I", "-c", agent, door.to_str().unwrap()],
    );
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut sup = wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap();
    wait_for_door(&turndir);

    // Make a start attempt fail immediately, without running an engine.
    std::fs::File::create_new(turndir.join("browser-control")).unwrap();
    for _ in 0..7 {
        assert!(
            stranger_refused(&door, b"wefton-turn-browser-v1\n").expect("stranger start probe"),
            "a stranger's start must be dropped without a reply"
        );
    }

    sup.take_stdin().unwrap().write_all(b"!").unwrap();
    let output = sup.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the supervised agent must reach the door: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reply: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the supervised agent received a door reply");
    assert!(
        reply["reason"]
            .as_str()
            .is_some_and(|reason| reason
                .starts_with("the turn's browser worker did not start: control folder:")),
        "the agent must still get a fresh start attempt after seven strangers, got {reply}"
    );
}

// P1 (door reply validation): the worker's socket must lie in the turn
// folder, but a dotdot path passes the lexical starts_with check, so a
// rogue answer redirects the client to an arbitrary socket.
#[test]
fn break_p2_door_reply_sock_dotdot_refused() {
    use wefton::turn_supervisor::{DoorFailure, request_turn_worker};
    let base = unique_base("dotdot");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("wefton-turn-browser");
    make_private_dir(&turndir);
    let door = turndir.join("door.sock");
    let outside = format!("{}/../evil.sock", turndir.display());
    let server = fake_door_once(door, move |stream| {
        let line =
            serde_json::json!({"ok": true, "sock": outside, "token": "t"}).to_string() + "\n";
        let _ = stream.write_all(line.as_bytes());
    });
    let outcome = with_tmpdir(&base, request_turn_worker);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(&base);
    assert!(
        matches!(&outcome, Err(DoorFailure::NoWorker(reason)) if reason.contains("outside")),
        "a dotdot socket must be refused as outside the turn, got {outcome:?}"
    );
}

// P1 (door reply validation): a broken answer is an error with a sentence,
// never "no door". A truncated reply (bytes, then EOF) is broken, but the
// client reports NoDoor and silently falls back to a second worker.
#[test]
fn break_p2_door_truncated_reply_is_not_no_door() {
    use wefton::turn_supervisor::{DoorFailure, request_turn_worker};
    let base = unique_base("truncated");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("wefton-turn-browser");
    make_private_dir(&turndir);
    let door = turndir.join("door.sock");
    let server = fake_door_once(door, |stream| {
        let _ = stream.write_all(b"{\"ok\": tru");
        let _ = stream.flush();
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    let outcome = with_tmpdir(&base, request_turn_worker);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(&base);
    assert!(
        matches!(outcome, Err(DoorFailure::NoWorker(_))),
        "a truncated reply is a broken answer (NoWorker), never NoDoor, got {outcome:?}"
    );
}

// P1 (signal fidelity): the supervisor installs one stop handler for TERM
// and INT but always forwards TERM, so an agent that handles INT (graceful
// cancel) never sees it.
#[test]
fn break_p2_supervisor_int_forwarded_as_int() {
    let turndir = unique_base("int-fwd");
    let _ = std::fs::remove_dir_all(&turndir);
    let ready_dir = tempfile::tempdir().unwrap();
    let ready = ready_dir.path().join("ready");
    let mut sup = wefton_process::test_guard::ChildGuard::spawn(&mut supervise(
        &turndir,
        &[
            "/bin/sh",
            "-c",
            "trap 'exit 10' INT; trap 'exit 11' TERM; : > \"$1\"; sleep 3600",
            "fixture",
            ready.to_str().unwrap(),
        ],
    ))
    .unwrap();
    let sup_pid = sup.id();
    assert!(sup_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(sup_pid);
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
        Some(10),
        "SIGINT to the supervisor must reach the agent as SIGINT"
    );
}

// P1 (door by launcher path): the client must find the door by the one
// fixed path the launcher made, but it recomputes it from ambient TMPDIR.
// An agent (or child) that legitimately sets TMPDIR gets "page tool is
// off" although the door is healthy.
#[test]
fn break_p2_tmpdir_change_keeps_door() {
    let base = unique_base("tmpdir-door");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    // The launcher's shape: TMPDIR=<sandbox tmp>, turn folder fixed below it.
    let sandbox_tmp = base.join("sandbox-tmp");
    std::fs::create_dir_all(&sandbox_tmp).unwrap();
    let turndir = sandbox_tmp.join("wefton-turn-browser");
    let other_tmp = base.join("other-tmp");
    std::fs::create_dir_all(&other_tmp).unwrap();
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    // Control first: TMPDIR as the launcher set it, the door is found and
    // the call fails only for lack of an open page, never as "off".
    let control = supervise(
        &turndir,
        &[
            "/bin/sh",
            "-c",
            &format!(
                "TMPDIR={} exec {wefton} browser snap --data-dir {}",
                sandbox_tmp.display(),
                data_dir.display()
            ),
        ],
    )
    .output()
    .unwrap();
    let control_text = format!(
        "{}{}",
        String::from_utf8_lossy(&control.stdout),
        String::from_utf8_lossy(&control.stderr)
    );
    assert!(
        !control_text.contains("turn_browser_off") && !control_text.contains("page tool is off"),
        "control: with TMPDIR intact the door must be found, got {control_text:?}"
    );
    // The same call with TMPDIR pointed elsewhere must not report "off".
    let moved = supervise(
        &turndir,
        &[
            "/bin/sh",
            "-c",
            &format!(
                "TMPDIR={} exec {wefton} browser snap --data-dir {}",
                other_tmp.display(),
                data_dir.display()
            ),
        ],
    )
    .output()
    .unwrap();
    let moved_text = format!(
        "{}{}",
        String::from_utf8_lossy(&moved.stdout),
        String::from_utf8_lossy(&moved.stderr)
    );
    let _ = std::fs::remove_dir_all(&base);
    assert!(
        !moved_text.contains("turn_browser_off") && !moved_text.contains("page tool is off"),
        "a changed TMPDIR must not fake 'page tool is off', got {moved_text:?}"
    );
}

// P1 (turn exclusivity): a second supervisor on the same turn folder wipes
// the live turn's door, socket and session at startup instead of leaving
// the live turn alone.
#[test]
fn break_p2_second_supervisor_leaves_live_turn_alone() {
    let turndir = unique_base("second-sup");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut first = supervise(&turndir, &["/bin/sleep", "60"]).spawn().unwrap();
    let first_pid = first.id();
    assert!(first_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(first_pid);

    let second = supervise(&turndir, &["/bin/true"]).output().unwrap();
    assert!(second.status.success(), "the second turn runs: {second:?}");

    let door_gone = !turndir.join("door.sock").exists();
    let first_outlived = first.try_wait().unwrap().is_none();
    // Cleanup ends only what this test started, by positive pid.
    signal(agent_pid, libc::SIGKILL);
    let _ = first.wait();
    let _ = std::fs::remove_dir_all(&turndir);

    assert!(first_outlived, "the first supervisor stays alive");
    assert!(
        !door_gone,
        "a second supervisor must not wipe the live turn's door"
    );
}

// P2 (no prompt reclaim): SIGKILL to the supervisor only leaves the door,
// the socket and the turn folder behind; nothing on the host reclaims
// them (the sweep needs a 24h age and a due maintenance run).
#[test]
fn break_p2_killed_supervisor_turn_reclaimed() {
    let turndir = unique_base("killed-sup");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut sup = supervise(&turndir, &["/bin/sleep", "60"]).spawn().unwrap();
    let sup_pid = sup.id();
    assert!(sup_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(sup_pid);

    signal(sup_pid, libc::SIGKILL);
    let _ = sup.wait();
    // The orphaned agent is this test's own descendant: end it after the
    // observation, by its known positive pid.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while turndir.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let left = turndir.exists();
    signal(agent_pid, libc::SIGKILL);
    let _ = std::fs::remove_dir_all(&turndir);
    assert!(
        !left,
        "a killed supervisor's turn folder must be reclaimed promptly"
    );
}

// P2 (no prompt reclaim): SIGKILL to the whole turn tree still leaves the
// turn folder behind on the host.
#[test]
fn break_p2_kill_tree_host_turn_reclaimed() {
    let turndir = unique_base("kill-tree");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut sup = supervise(&turndir, &["/bin/sleep", "60"]).spawn().unwrap();
    let sup_pid = sup.id();
    assert!(sup_pid > 1);
    wait_for_door(&turndir);
    let agent_pid = wait_agent_of(sup_pid);

    signal(sup_pid, libc::SIGKILL);
    signal(agent_pid, libc::SIGKILL);
    let _ = sup.wait();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while turndir.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let left = turndir.exists();
    let _ = std::fs::remove_dir_all(&turndir);
    assert!(
        !left,
        "a killed turn's folder must be reclaimed promptly on the host"
    );
}
