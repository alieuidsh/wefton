//! The agent comes before the browser. The supervisor runs its
//! agent with exactly the exit code, signals, output and descriptors the
//! agent has without a turn; the door is second. Host-level, no sandbox,
//! no engine: the supervisor binary is the real entry in every test.
//! DANGER: tests that end processes end only what they started, by positive pid.

#![cfg(target_os = "linux")]

use std::path::PathBuf;

/// The process tmp, read once: other tests steer TMPDIR per test, and
/// a base read under another test's TMPDIR would nest too deep.
fn test_tmp() -> PathBuf {
    static TMP: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(std::env::temp_dir);
    TMP.clone()
}

fn unique_base(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(5000);
    test_tmp().join(format!(
        "wefton-parity-{}-{}-{name}",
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

fn run_supervised(turndir: &std::path::Path, agent: &[&str]) -> std::process::Output {
    let mut cmd = supervise(turndir, agent);
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    child.wait_with_output().unwrap()
}

/// Exit codes pass through exactly: 0 and 3, like without a turn.
#[test]
fn parity_exit_codes_pass_through() {
    for code in [0, 3] {
        let turndir = unique_base("exit-code");
        let _ = std::fs::remove_dir_all(&turndir);
        let output = run_supervised(&turndir, &["/bin/sh", "-c", &format!("exit {code}")]);
        assert_eq!(
            output.status.code(),
            Some(code),
            "agent exit {code} must pass through"
        );
        assert!(
            !turndir.exists(),
            "the turn folder is removed after exit {code}"
        );
        let _ = std::fs::remove_dir_all(&turndir);
    }
}

/// Death by signal is 128+n, the way a shell reports it (the break tests
/// pin TERM and SEGV; here HUP, INT, QUIT and KILL).
#[test]
fn parity_signals_map_to_128_plus() {
    for (signal, expect) in [("HUP", 129), ("INT", 130), ("QUIT", 131), ("KILL", 137)] {
        let turndir = unique_base("signal-map");
        let _ = std::fs::remove_dir_all(&turndir);
        let output = run_supervised(&turndir, &["/bin/sh", "-c", &format!("kill -{signal} $$")]);
        assert_eq!(
            output.status.code(),
            Some(expect),
            "agent SIG{signal} must exit {expect}"
        );
        assert!(
            !turndir.exists(),
            "the turn folder is removed after SIG{signal}"
        );
        let _ = std::fs::remove_dir_all(&turndir);
    }
}

/// A stopped agent does not end the turn: STOP is not death, and after
/// CONT the agent runs on with its output intact.
#[test]
fn parity_stopped_agent_resumes() {
    let turndir = unique_base("stop-resume");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut cmd = supervise(&turndir, &["/bin/sh", "-c", "kill -STOP $$; echo resumed"]);
    cmd.stdout(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let sup_pid = child.id();
    assert!(sup_pid > 1);
    // The agent: the supervisor's child, found by parent pid.
    let agent_pid = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut found = 0;
        while std::time::Instant::now() < deadline {
            found = child_pid_of(sup_pid);
            if found > 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(found > 1, "the agent started below the supervisor");
        found
    };
    // Wait until the agent stopped itself (state T).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while proc_state(agent_pid) != Some('T') {
        assert!(
            std::time::Instant::now() < deadline,
            "the agent never stopped itself"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "the turn must not end while its agent is merely stopped"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        child.try_wait().unwrap().is_none(),
        "a stopped agent is not a dead one"
    );
    // Continue only the agent this turn started, by its own number.
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(agent_pid as libc::pid_t, libc::SIGCONT);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "resumed",
        "the resumed agent's output is intact"
    );
    let _ = std::fs::remove_dir_all(&turndir);
}

/// The time limit: TERM to the supervisor forwards to the agent, ends the
/// turn with 143, and removes the turn folder.
#[test]
fn parity_time_limit_ends_turn_143() {
    let turndir = unique_base("time-limit");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut cmd = supervise(&turndir, &["/bin/sleep", "3600"]);
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let sup_pid = child.id();
    assert!(sup_pid > 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !turndir.join("door.sock").exists() {
        assert!(std::time::Instant::now() < deadline, "the turn never began");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(sup_pid as libc::pid_t, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    assert_eq!(
        status.code(),
        Some(143),
        "the stopped turn reports its stop: {status:?}"
    );
    assert!(!turndir.exists(), "the stopped turn removed its folder");
    let _ = std::fs::remove_dir_all(&turndir);
}

/// Children that hold the output pipes do not hang the turn: the agent
/// exits, the supervisor reports its code at once, and the grandchild is
/// reparented away, still holding the pipes.
#[test]
fn parity_pipe_holding_grandchild_does_not_hang() {
    let base = unique_base("pipe-hold");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("turn");
    let pidfile = base.join("grandchild.pid");
    let script = format!(
        "sleep 3600 & echo $! > {}; exec /bin/sh -c 'exit 7'",
        pidfile.display()
    );
    let mut cmd = supervise(&turndir, &["/bin/sh", "-c", &script]);
    // The grandchild inherits this real pipe; the supervisor must still
    // report the agent's code at once (the pipe is drained only after the
    // grandchild is ended below, so `wait`, not `wait_with_output`).
    cmd.stdout(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let begin = std::time::Instant::now();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(7), "the agent's code passes through");
    assert!(
        begin.elapsed() < std::time::Duration::from_secs(60),
        "the supervisor did not wait for the pipe-holding grandchild"
    );
    // The grandchild this turn started, by the number its own parent wrote.
    let grandchild: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(grandchild > 1 && grandchild != std::process::id());
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(grandchild as libc::pid_t, libc::SIGKILL);
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// A zombie grandchild is reaped by the supervisor: dead before its parent
/// died, orphaned to the turn, gone without lingering.
#[test]
fn parity_zombie_grandchild_reaped() {
    let base = unique_base("zombie");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("turn");
    let pidfile = base.join("bg.pid");
    // The background child dies at once; the shell carries it as a zombie
    // until it execs, which orphans it to the supervisor.
    let script = format!(
        "sh -c 'exit 9' & echo $! > {}; sleep 1; exec /bin/true",
        pidfile.display()
    );
    let output = run_supervised(&turndir, &["/bin/sh", "-c", &script]);
    assert_eq!(output.status.code(), Some(0));
    let bg: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(bg > 1 && bg != std::process::id());
    // Reaped: the number names nothing anymore, and no zombie lingers.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while proc_state(bg).is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "the zombie grandchild {bg} was never reaped (state {:?})",
            proc_state(bg)
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// A worker that died before it ever answered is reaped, not left as a
/// zombie: the door says why there is no worker, and no Z-state child of
/// the supervisor lingers. No engine is needed: the boot fails fast
/// without one, which is exactly the reaping path. The agent itself runs
/// the real `wefton browser open`, so the door sees its real caller.
#[test]
fn parity_dead_worker_reaped_no_zombie() {
    let base = unique_base("dead-worker");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("wefton-turn-browser");
    // Space-local page: without a project only pages below the space root
    // open, and the supervisor clears the folder at startup, so the agent
    // waits for this test to plant it after the door exists.
    let page = turndir.join("browser/agent/page.html");
    let marker = base.join("asked.done");
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let script = format!(
        "while [ ! -f {} ]; do sleep 0.05; done; {} browser open --data-dir {} file://{}; echo done > {}; exec /bin/sleep 3600",
        page.display(),
        wefton,
        turndir.display(),
        page.display(),
        marker.display()
    );
    let mut cmd = supervise(&turndir, &["/bin/sh", "-c", &script]);
    cmd.env("TMPDIR", &base)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let sup_pid = child.id();
    assert!(sup_pid > 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !turndir.join("door.sock").exists() {
        assert!(std::time::Instant::now() < deadline, "the turn never began");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::fs::create_dir_all(page.parent().unwrap()).unwrap();
    std::fs::write(&page, "<html><body>hi</body></html>").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the agent never asked through the door"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "the turn ended before the agent asked"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // No zombie child of the supervisor lingers after the failed boot.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let zombies = zombie_children_of(sup_pid);
        if zombies.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "zombie worker children linger: {zombies:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(sup_pid as libc::pid_t, libc::SIGTERM);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(143));
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(
        text.contains("did not start"),
        "the door says why there is no worker: {text}"
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// Closing the worker is a door request: with no worker it answers
/// closed and removes the turn session. The agent itself runs the real
/// `wefton browser close`, so the door sees its real caller.
#[test]
fn parity_close_without_worker_answers_closed() {
    let base = unique_base("close-idle");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("wefton-turn-browser");
    let session = turndir.join("browser-control/agent/session.json");
    let marker = base.join("closed.done");
    let wefton = env!("CARGO_BIN_EXE_wefton");
    // The agent waits for the session this test plants (the supervisor
    // clears the folder at startup, so it cannot be planted earlier).
    let script = format!(
        "while [ ! -f {} ]; do sleep 0.05; done; {} browser close --data-dir {}; echo done > {}; exec /bin/sleep 3600",
        session.display(),
        wefton,
        turndir.display(),
        marker.display()
    );
    let mut cmd = supervise(&turndir, &["/bin/sh", "-c", &script]);
    cmd.env("TMPDIR", &base)
        .stdout(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    assert!(child.id() > 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !turndir.join("door.sock").exists() {
        assert!(std::time::Instant::now() < deadline, "the turn never began");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::fs::create_dir_all(session.parent().unwrap()).unwrap();
    std::fs::write(
        &session,
        serde_json::json!({"cdp_token": "old"}).to_string(),
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the agent never closed through the door"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        !session.exists(),
        "the turn session is removed by the close"
    );
    let sup_pid = child.id();
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(sup_pid as libc::pid_t, libc::SIGTERM);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(143));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        text.contains("\"closed\":true") || text.contains("\"closed\": true"),
        "the close reports closed: {text}"
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// `browser close` in a turn ends nothing by a told id: through the real
/// CLI, with a session that even carries a stale pid, the victim lives.
/// The door is served by this same test process, so the peer check passes
/// the way it passes a supervisor above the caller.
#[test]
fn parity_close_ends_nothing_by_a_told_id() {
    let base = unique_base("close-told");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let turndir = base.join("wefton-turn-browser");
    make_private_dir(&turndir);
    // A live process of this test, planted as a stale recorded pid.
    let mut sleep = std::process::Command::new("/bin/sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let victim = sleep.id();
    assert!(victim > 1);
    // The door answers every line closed.
    let door_path = turndir.join("door.sock");
    let _ = std::fs::remove_file(&door_path);
    let listener = std::os::unix::net::UnixListener::bind(&door_path).unwrap();
    std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0_u8; 1];
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            loop {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) if buf[0] == b'\n' => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            let _ = stream.write_all(b"{\"ok\": true}\n");
        }
    });
    // The turn session, stale pid and all: with --data-dir at the turn
    // folder the close verb looks exactly here.
    let session = turndir.join("browser-control/agent/session.json");
    std::fs::create_dir_all(session.parent().unwrap()).unwrap();
    std::fs::write(
        &session,
        serde_json::json!({"cdp_token": "old", "pid": victim, "pid_start": 1}).to_string(),
    )
    .unwrap();
    let mut cmd = crate::harness::ext::wefton_command();
    // The CLI is this test's child, so the door's peer check sees the
    // serving parent the way it sees a supervisor above a caller: the
    // close goes through the door, and still ends nothing by the told id.
    cmd.arg("browser")
        .arg("close")
        .arg("--data-dir")
        .arg(&turndir)
        .env("TMPDIR", &base)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "browser close through the door: {text}"
    );
    assert!(
        text.contains("\"closed\":true") || text.contains("\"closed\": true"),
        "the close reports closed: {text}"
    );
    assert!(
        !session.exists(),
        "the turn session is removed by the close"
    );
    assert!(
        proc_state(victim).is_some() && proc_state(victim) != Some('Z'),
        "the told pid {victim} was never ended by the close: {text}"
    );
    sleep.kill().ok();
    let _ = sleep.wait();
    let _ = std::fs::remove_dir_all(&base);
}

/// Outside a turn the page tool is never off: no supervisor ancestor, no
/// sentence. (Pins that the off check cannot misfire on a plain host.)
#[test]
fn parity_browser_off_never_fires_outside_a_turn() {
    assert!(
        !wefton::turn_supervisor::in_supervised_turn(),
        "the test runner is not below a supervisor"
    );
    assert_eq!(wefton::turn_supervisor::browser_off_reason(), None);
}

/// The maintenance sweep removes only a dead turn folder: nothing without
/// the fixed name, nothing starting, nothing with a live door, a held
/// lock, or a live worker.
/// CORRECTED (round 5 design): a dead folder is swept promptly by the
/// next round, not after a day; the grace only covers a supervisor that
/// is still starting, and the lock and the worker pin guard live turns.
#[test]
fn parity_sweep_removes_only_dead_turn_folders() {
    use std::os::fd::AsRawFd as _;
    use wefton_isolation_backends::bwrap_launch::sweep_dead_turn_folder;
    // Nothing there: nothing removed.
    let base = unique_base("sweep-missing");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    assert!(!sweep_dead_turn_folder(&base));
    // A fresh folder with a dead door: left alone (its supervisor may
    // still be starting).
    let young = base.join("wefton-turn-browser");
    make_private_dir(&young);
    std::fs::write(young.join("door.sock"), b"stale").unwrap();
    assert!(!sweep_dead_turn_folder(&base));
    assert!(young.exists(), "a starting turn is never swept");
    // A settled folder with a dead door: removed promptly now.
    age_beyond_grace(&young);
    assert!(sweep_dead_turn_folder(&base));
    assert!(!young.exists(), "a dead folder is swept");
    // A settled folder with a LIVE door: left alone. (Every entry
    // change refreshes the folder's time, so the folder is aged last.)
    make_private_dir(&young);
    let door = young.join("door.sock");
    let _ = std::fs::remove_file(&door);
    let held = std::os::unix::net::UnixListener::bind(&door).unwrap();
    age_beyond_grace(&young);
    assert!(!sweep_dead_turn_folder(&base));
    assert!(young.exists(), "a live turn is never swept");
    drop(held);
    // A settled folder with a dead door but a HELD lock: left alone.
    let _ = std::fs::remove_file(&door);
    std::fs::write(&door, b"stale").unwrap();
    let lock_path = young.join("supervisor.lock");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    #[allow(unsafe_code)]
    unsafe {
        assert_eq!(
            libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB),
            0
        );
    }
    age_beyond_grace(&lock_path);
    age_beyond_grace(&young);
    assert!(!sweep_dead_turn_folder(&base));
    assert!(young.exists(), "a locked turn is never swept");
    drop(lock);
    assert!(sweep_dead_turn_folder(&base));
    assert!(!young.exists(), "an unlocked dead folder is swept");
    // A settled folder with a dead door but a LIVE worker pin: left
    // alone (its idle time ends it; the next round sweeps then).
    make_private_dir(&young);
    std::fs::write(young.join("door.sock"), b"stale").unwrap();
    let mut sleep = std::process::Command::new("/bin/sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let worker = sleep.id();
    assert!(worker > 1);
    let start = wefton::browser_session::proc_start_time(worker).unwrap();
    std::fs::write(young.join("worker.pin"), format!("{worker} {start}\n")).unwrap();
    age_beyond_grace(&young);
    assert!(!sweep_dead_turn_folder(&base));
    assert!(young.exists(), "a turn with a live worker is never swept");
    // The test ends only what it started, by its own positive pid.
    sleep.kill().ok();
    let _ = sleep.wait();
    assert!(sweep_dead_turn_folder(&base));
    assert!(!young.exists(), "the folder goes once its worker is dead");
    let _ = std::fs::remove_dir_all(&base);
}

fn make_private_dir(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// Age a path past the sweep grace, so the sweep treats it as settled.
fn age_beyond_grace(path: &std::path::Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let old = libc::timespec {
        tv_sec: 100_000,
        tv_nsec: 0,
    };
    let times = [old, old];
    #[allow(unsafe_code)]
    unsafe {
        assert_eq!(
            libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), 0),
            0
        );
    }
}

/// The state letter of one process (`RSDZTW`), or `None` when it is gone.
fn proc_state(pid: u32) -> Option<char> {
    if pid <= 1 {
        return None;
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    stat[close + 2..].split_whitespace().next()?.chars().next()
}

/// One child of `parent`, by parent-pid scan (this test's own tree only).
fn child_pid_of(parent: u32) -> u32 {
    children_of(parent).into_iter().next().unwrap_or(0)
}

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
            .and_then(|w| w.parse::<u32>().ok())
            .unwrap_or(0);
        if ppid == parent {
            out.push(pid);
        }
    }
    out
}

/// Zombie-state children of `parent`, by parent-pid scan.
fn zombie_children_of(parent: u32) -> Vec<u32> {
    children_of(parent)
        .into_iter()
        .filter(|pid| proc_state(*pid) == Some('Z'))
        .collect()
}
