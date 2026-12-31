//! Failing tests that prove the turn worker is not done.
//! Each test below FAILED on tip aa7ae0547c4c27f50b8f93e84f364f8c2775a528
//! (all 13 red; see the report). Corrects the tests that
//! were wrong about main's design (each correction says why) and repairs
//! the rest as classes; every test below is green on the repaired tip.
//! Run: cargo test -p wefton --test it -- break_
//! DANGER: tests that end processes end only what they started, by positive pid.

#![cfg(target_os = "linux")]

use std::io::{Read as _, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The process tmp, read once: tests steer TMPDIR per test, and a base
/// read under another test's TMPDIR would nest too deep for sockets.
fn test_tmp() -> PathBuf {
    static TMP: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(std::env::temp_dir);
    TMP.clone()
}

fn unique_base(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1000);
    test_tmp().join(format!(
        "wefton-break-p1-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ))
}

/// The fixed turn folder below one tmp: the door lives here, never at a
/// caller-chosen path.
fn fixed_turndir(base: &std::path::Path) -> PathBuf {
    base.join("wefton-turn-browser")
}

fn make_private_dir(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// Run `body` with TMPDIR set to `dir` (serialized: env is global), so
/// the fixed door path lands below `dir`. CORRECTED (design): the caller
/// never chooses the door through WEFTON_TURN_DIR; the client finds it by
/// the one fixed path in the sandbox tmp, so tests steer TMPDIR instead.
/// Bind a door socket, saying what a too-long path means: the door path
/// grows from TMPDIR, and a Unix socket path holds at most 107 bytes.
pub(crate) fn bind_door(door_path: &Path) -> UnixListener {
    let bytes = door_path.as_os_str().as_bytes().len();
    assert!(
        bytes <= 107,
        "cannot bind the door: the path is {bytes} bytes, over the 107-byte Unix socket limit: {}; \
         the door path grows from TMPDIR ({:?}); rerun with a shorter TMPDIR (CI uses /tmp)",
        door_path.display(),
        std::env::var_os("TMPDIR"),
    );
    UnixListener::bind(door_path).unwrap()
}

pub(crate) fn with_tmpdir<T>(dir: &std::path::Path, body: impl FnOnce() -> T) -> T {
    // A test that failed inside its steer left the lock poisoned; the
    // next test still steers for itself instead of failing on the lock.
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let old_tmp = std::env::var_os("TMPDIR");
    let old_off = std::env::var_os(wefton::turn_supervisor::BROWSER_OFF_ENV);
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("TMPDIR", dir);
        std::env::remove_var(wefton::turn_supervisor::BROWSER_OFF_ENV);
    }
    let out = body();
    #[allow(unsafe_code)]
    unsafe {
        match old_tmp {
            Some(v) => std::env::set_var("TMPDIR", v),
            None => std::env::remove_var("TMPDIR"),
        }
        if let Some(v) = old_off {
            std::env::set_var(wefton::turn_supervisor::BROWSER_OFF_ENV, v);
        }
    }
    out
}

/// Start a fake door that answers every request line with `reply_line` (one line, no \n).
/// Returns the thread handle; the server runs until the listener is removed.
fn fake_door(door_path: PathBuf, reply_line: String) -> std::thread::JoinHandle<()> {
    if let Some(parent) = door_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&door_path);
    let listener = bind_door(&door_path);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut line = Vec::new();
            let mut byte = [0_u8; 1];
            loop {
                match stream.read(&mut byte) {
                    Ok(0) => break,
                    Ok(_) => {
                        if byte[0] == b'\n' {
                            break;
                        }
                        line.push(byte[0]);
                        if line.len() > 512 {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = stream.write_all(format!("{reply_line}\n").as_bytes());
        }
    })
}

// the failure: a turn supervisor that cannot make its door must still run the agent.
// Today it returns 1 before the agent starts, so every agent (Codex, Muse,
// agy, Copilot, Grok, community) fails when the turn folder is unusable,
// even when no browser call is ever made.
// CORRECTED (design): the turn folder is a launcher-made argument
// (--turn-dir), not WEFTON_TURN_DIR.
#[test]
fn break_supervisor_unusable_turndir_still_runs_agent() {
    let base = unique_base("unusable-turndir");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    // A path so long the door socket can never bind (Unix limit 107 bytes).
    let long_turn = base.join("x".repeat(200));
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.arg("--wefton-turn-supervise")
        .arg("--turn-dir")
        .arg(&long_turn)
        .arg("--")
        .arg("/bin/true");
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let status = child.wait().unwrap();
    assert_eq!(
        status.code(),
        Some(0),
        "agent /bin/true must still run when the door cannot bind; supervisor returned {status:?}"
    );
    let _ = std::fs::remove_dir_all(&base);
}

// the failure: the agent's death by signal must be reported, not mapped to 1.
// Before the supervisor the helper exec'd the agent, so a SIGTERM/SIGSEGV
// death was visible; now every signal death becomes exit 1.
// CORRECTED (design): --turn-dir argument, not WEFTON_TURN_DIR.
#[test]
fn break_supervisor_signal_exit_preserved() {
    for (script, expect) in [("kill -TERM $$", 143), ("kill -SEGV $$", 139)] {
        let turndir = unique_base("signal-exit");
        let _ = std::fs::remove_dir_all(&turndir);
        let mut cmd = crate::harness::ext::wefton_command();
        // The crash below is on purpose and outside any box: keep it from
        // the crash window of the machine that runs this test.
        wefton_process::core_limit::arm(&mut cmd);
        cmd.arg("--wefton-turn-supervise")
            .arg("--turn-dir")
            .arg(&turndir)
            .arg("--")
            .arg("/bin/sh")
            .arg("-c")
            .arg(script);
        let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
        let status = child.wait().unwrap();
        assert_eq!(
            status.code(),
            Some(expect),
            "agent `{script}` must exit {expect}, not 1: {status:?}"
        );
        let _ = std::fs::remove_dir_all(&turndir);
    }
}

// An empty agent line or a spawn failure must not leave the turn folder
// and the door behind. Today both return before the cleanup.
// CORRECTED (design): --turn-dir argument, not WEFTON_TURN_DIR.
#[test]
fn break_supervisor_empty_agent_cleans_turndir() {
    let turndir = unique_base("empty-agent");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.arg("--wefton-turn-supervise")
        .arg("--turn-dir")
        .arg(&turndir);
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let _ = child.wait().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while turndir.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        !turndir.exists(),
        "empty agent must not leave the turn folder behind: {}",
        turndir.display()
    );
    let _ = std::fs::remove_dir_all(&turndir);

    let turndir2 = unique_base("spawn-fail");
    let _ = std::fs::remove_dir_all(&turndir2);
    let mut cmd2 = crate::harness::ext::wefton_command();
    cmd2.arg("--wefton-turn-supervise")
        .arg("--turn-dir")
        .arg(&turndir2)
        .arg("--")
        .arg("/nonexistent-wefton-agent-binary");
    let mut child2 = wefton_process::test_guard::ChildGuard::spawn(&mut cmd2).unwrap();
    let _ = child2.wait().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while turndir2.join("door.sock").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        !turndir2.join("door.sock").exists(),
        "failed agent spawn must not leave the door behind"
    );
    let _ = std::fs::remove_dir_all(&turndir2);
}

// A regular file at the door path is not a door.
// CORRECTED (design): the door is the fixed path below TMPDIR; the test
// steers TMPDIR and plants the file there.
#[test]
fn break_door_regular_file_not_a_door() {
    let base = unique_base("door-file");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let present = with_tmpdir(&base, || {
        let turndir = fixed_turndir(&base);
        make_private_dir(&turndir);
        std::fs::write(turndir.join("door.sock"), b"not a socket").unwrap();
        wefton::turn_supervisor::door_present()
    });
    assert!(
        !present,
        "door_present must be false for a regular file, not true"
    );
    let _ = std::fs::remove_dir_all(&base);
}

// the failure: a link in place of the door must not be followed to another seat's door.
// CORRECTED (design): the door is the fixed path below TMPDIR; the test
// steers TMPDIR and plants the link there.
#[test]
fn break_door_symlink_not_followed() {
    let base = unique_base("door-link");
    let evil = unique_base("door-evil");
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&evil);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::create_dir_all(&evil).unwrap();
    let evil_sock = evil.join("victim.sock");
    let reply = serde_json::json!({
        "ok": true, "sock": "/tmp/evil/cdp.sock", "token": "evil-token", "pid": 4242,
    })
    .to_string();
    let _server = fake_door(evil_sock.clone(), reply);
    let outcome = with_tmpdir(&base, || {
        let turndir = fixed_turndir(&base);
        make_private_dir(&turndir);
        std::os::unix::fs::symlink(&evil_sock, turndir.join("door.sock")).unwrap();
        let present = wefton::turn_supervisor::door_present();
        let asked = wefton::turn_supervisor::request_turn_worker();
        (present, asked.is_ok())
    });
    assert!(
        !outcome.0,
        "door_present must be false for a symlink, not true"
    );
    assert!(
        !outcome.1,
        "request_turn_worker must not follow a symlink to another door"
    );
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&evil);
}

// the failure: the caller must not redirect the door with its own WEFTON_TURN_DIR.
// The turn folder comes from the launcher, not from the agent's per-call env.
// CORRECTED (design): WEFTON_TURN_DIR no longer exists anywhere; setting it
// must have no effect, and the client asks the fixed path only.
#[test]
fn break_door_env_redirect_to_other_seat_refused() {
    let seat_a = unique_base("seat-a");
    let seat_b = unique_base("seat-b");
    let _ = std::fs::remove_dir_all(&seat_a);
    let _ = std::fs::remove_dir_all(&seat_b);
    std::fs::create_dir_all(&seat_a).unwrap();
    std::fs::create_dir_all(&seat_b).unwrap();
    // Seat B's real door, at ITS fixed path.
    let turn_b = fixed_turndir(&seat_b);
    make_private_dir(&turn_b);
    let reply_b = serde_json::json!({
        "ok": true,
        "sock": turn_b.join("cdp.sock").to_string_lossy(),
        "token": "seat-b-secret",
        "pid": 4243,
    })
    .to_string();
    let _server = fake_door(turn_b.join("door.sock"), reply_b);
    // A caller of seat A points its own env at seat B's folder. The fixed
    // path of seat A has no door, so nothing is reached.
    let got = with_tmpdir(&seat_a, || {
        // with_tmpdir already holds the env lock; the env below is ours.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("WEFTON_TURN_DIR", &seat_b);
        }
        let got = wefton::turn_supervisor::request_turn_worker();
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var("WEFTON_TURN_DIR");
        }
        got
    });
    assert!(
        got.is_err(),
        "a caller must not reach another seat's door through WEFTON_TURN_DIR"
    );
    let _ = std::fs::remove_dir_all(&seat_a);
    let _ = std::fs::remove_dir_all(&seat_b);
}

// The door's answer must name a socket inside the turn folder.
// Today any absolute path is accepted, so a rogue door redirects the CDP
// client to an arbitrary socket.
// CORRECTED (design): the door is the fixed path below TMPDIR, and a
// socket outside the turn is a wrong answer: an error with a sentence
// (NoWorker), never "no door" and never credentials.
#[test]
fn break_door_reply_sock_must_stay_in_turn() {
    let base = unique_base("door-sock-outside");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let outside = std::env::temp_dir().join("wefton-break-evil-cdp.sock");
    let reply = serde_json::json!({
        "ok": true,
        "sock": outside.to_string_lossy(),
        "token": "tok-outside",
        "pid": 4244,
    })
    .to_string();
    let outcome = with_tmpdir(&base, || {
        let turndir = fixed_turndir(&base);
        make_private_dir(&turndir);
        let _server = fake_door(turndir.join("door.sock"), reply);
        wefton::turn_supervisor::request_turn_worker()
    });
    match outcome {
        Err(wefton::turn_supervisor::DoorFailure::NoWorker(reason)) => assert!(
            reason.contains("outside the turn"),
            "the refusal names the fault: {reason}"
        ),
        Err(wefton::turn_supervisor::DoorFailure::NoDoor) => {
            panic!("a door answer with an outside sock is a wrong answer, not NoDoor")
        }
        Ok(creds) => panic!(
            "a door answer with an outside sock must be refused, not credentials: {}",
            creds.sock.display()
        ),
    }
    let _ = std::fs::remove_dir_all(&base);
}

// The door's answer must not smuggle an arbitrary pid into the session.
// Today any pid > 1 is accepted and later stored as the worker pid, which
// `browser close` then ends as a recorded tree.
// CORRECTED (design): there is no pid in the credentials at all; a told
// pid is ignored (the request succeeds: the door is genuine), and closing
// the worker is a door request, never a kill by a told id.
#[test]
fn break_door_reply_pid_must_be_checked() {
    let base = unique_base("door-pid");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    // A live process of this test, not a worker.
    let mut sleep = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let victim = sleep.id();
    assert!(victim > 1);
    let outcome = with_tmpdir(&base, || {
        let turndir = fixed_turndir(&base);
        make_private_dir(&turndir);
        let reply = serde_json::json!({
            "ok": true,
            "sock": turndir.join("cdp.sock").to_string_lossy(),
            "token": "tok-pid",
            "pid": victim,
        })
        .to_string();
        let _server = fake_door(turndir.join("door.sock"), reply);
        wefton::turn_supervisor::request_turn_worker()
    });
    // The test ends only what it started, by its own positive pid.
    sleep.kill().ok();
    let _ = sleep.wait();
    match outcome {
        Ok(creds) => {
            // The credentials carry no pid to store or to end; the told
            // pid died with the request. The socket stays in the turn.
            assert!(
                creds.sock.starts_with(fixed_turndir(&base)),
                "door sock stays in the turn: {}",
                creds.sock.display()
            );
        }
        Err(error) => panic!("a told pid is ignored, not a refusal: {error:?}"),
    }
    let _ = std::fs::remove_dir_all(&base);
}

// A door answer that never ends must not silently fall back to a second
// worker. A >4KB line without a newline is a rogue door, not "no door".
// CORRECTED (design): the door is the fixed path below TMPDIR only.
#[test]
fn break_door_endless_reply_is_not_no_door() {
    let base = unique_base("door-endless");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let outcome = with_tmpdir(&base, || {
        let turndir = fixed_turndir(&base);
        make_private_dir(&turndir);
        let door_path = turndir.join("door.sock");
        let _ = std::fs::remove_file(&door_path);
        let listener = bind_door(&door_path);
        std::thread::spawn(move || {
            // Every line stays open until the test ends.
            let mut open = Vec::new();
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
                // Endless output, never a newline.
                let _ = stream.write_all(&vec![b'x'; 8192]);
                open.push(stream);
            }
        });
        wefton::turn_supervisor::request_turn_worker()
    });
    if let Err(wefton::turn_supervisor::DoorFailure::NoDoor) = outcome {
        panic!("endless door reply must not be NoDoor (silent fallback to a second worker)");
    }
    let _ = std::fs::remove_dir_all(&base);
}

// the failure REAL ENTRY: the production launcher must mark the turn, or the whole
// change is dead code.
// CORRECTED (design): the mechanism is launcher-made ARGUMENTS of the
// helper, not WEFTON_TURN_SUPERVISE/WEFTON_TURN_DIR environment (which no
// longer exist): every Linux agent path builds its guest through the one
// supervised-guest builder, and the helper parses the turn block.
#[test]
fn break_production_sets_supervise_marker() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // crates/wefton -> crates/isolation-backends and app_entry.
    let exec_path = manifest.join("../isolation-backends/src/linux_exec.rs");
    let body = std::fs::read_to_string(&exec_path).unwrap();
    assert!(
        body.contains("supervised_guest_argv"),
        "linux_exec must start the agent below the supervisor through supervised_guest_argv"
    );
    assert!(
        !body.contains("WEFTON_TURN_SUPERVISE") && !body.contains("WEFTON_TURN_DIR"),
        "linux_exec must not use turn environment (launcher-made arguments only)"
    );
    let tier2_path = manifest.join("src/app_entry/tier2_runtime.rs");
    let tier2 = std::fs::read_to_string(&tier2_path).unwrap();
    assert!(
        !tier2.contains("supervised_guest_argv"),
        "a tier-2 call has no tools: no browser and no door in its sandbox"
    );
    let launch_path = manifest.join("../isolation-backends/src/bwrap_launch.rs");
    let body2 = std::fs::read_to_string(&launch_path).unwrap();
    assert!(
        body2.contains("parse_turn_args") && body2.contains("TURN_DIR_ARG"),
        "the helper must parse the launcher-made turn block"
    );
    // The builder pins the wire shape: helper, pipe word, turn block, --.
    let argv = wefton_isolation_backends::bwrap_launch::supervised_guest_argv(
        std::path::Path::new("/bin/wefton"),
        wefton_isolation_backends::bwrap_launch::HELPER_NO_PIPE,
        &wefton_isolation_backends::bwrap_launch::TurnOpts::new(
            "/tmp/wefton-turn-browser".to_owned(),
            512,
            60,
        ),
        &["/bin/agent".to_owned()],
    );
    assert_eq!(
        argv,
        vec![
            "/bin/wefton",
            "--wefton-bwrap-exec",
            "none",
            "--wefton-turn-supervise",
            "--turn-dir",
            "/tmp/wefton-turn-browser",
            "--turn-memory-mb",
            "512",
            "--turn-idle-secs",
            "60",
            "--",
            "/bin/agent",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>(),
        "one builder shapes every supervised guest command"
    );
}

// A killed supervisor must not leave the turn folder behind without a
// production reclaimer.
// CORRECTED (design): a SIGKILLed process cannot clean itself up, so the
// folder stays until the next start removes it (production sandboxes lose
// it with their tmpfs; the maintenance command sweeps dead folders
// on host tmp). The test kills a turn, then starts the next one here.
#[test]
fn break_kill_leaves_no_turn_folder() {
    let turndir = unique_base("kill-leaves");
    let _ = std::fs::remove_dir_all(&turndir);
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.arg("--wefton-turn-supervise")
        .arg("--turn-dir")
        .arg(&turndir)
        .arg("--")
        .arg("/bin/sleep")
        .arg("3600");
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let sup_pid = child.id();
    assert!(sup_pid > 1);
    // Wait until the door exists (the turn began).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !turndir.join("door.sock").exists() {
        if std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        turndir.join("door.sock").exists(),
        "the turn never began (no door)"
    );
    // Kill the supervisor this test started; the guard reaps its group.
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(sup_pid as libc::pid_t, libc::SIGKILL);
    }
    let _ = child.wait();
    // The guard reaps the process group that this test started.
    // A SIGKILLed turn cannot remove its own folder; the next start does.
    assert!(
        turndir.exists(),
        "a SIGKILLed turn leaves its folder (nothing else could remove it yet)"
    );
    let mut next = crate::harness::ext::wefton_command();
    next.arg("--wefton-turn-supervise")
        .arg("--turn-dir")
        .arg(&turndir)
        .arg("--")
        .arg("/bin/true");
    let mut next_child = wefton_process::test_guard::ChildGuard::spawn(&mut next).unwrap();
    let status = next_child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(
        !turndir.exists(),
        "the next start removes the killed turn's folder: {}",
        turndir.display()
    );
    let _ = std::fs::remove_dir_all(&turndir);
}

// The same agent's next turn must not see the page state of the turn
// before. After a killed turn (no cleanup) the next supervisor reuses the
// same turn folder and finds the old session.json and profile.
// CORRECTED (design): --turn-dir argument, not WEFTON_TURN_DIR.
#[test]
fn break_next_turn_sees_no_old_state() {
    let turndir = unique_base("next-turn");
    let _ = std::fs::remove_dir_all(&turndir);
    // A killed turn's leftovers: session plus a profile file.
    std::fs::create_dir_all(turndir.join("browser-control/agent")).unwrap();
    std::fs::write(
        turndir.join("browser-control/agent/session.json"),
        serde_json::json!({"cdp_token": "old", "ref_epoch": 7}).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(turndir.join("browser/agent/profile")).unwrap();
    std::fs::write(turndir.join("browser/agent/profile/old-cookie"), b"stale").unwrap();
    #[allow(unsafe_code)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&turndir, std::fs::Permissions::from_mode(0o700));
    }
    // The next turn starts here; its agent lists what it sees.
    let probe = format!(
        "ls {}/browser/agent/profile 2>/dev/null; cat {}/browser-control/agent/session.json 2>/dev/null",
        turndir.display(),
        turndir.display()
    );
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.arg("--wefton-turn-supervise")
        .arg("--turn-dir")
        .arg(&turndir)
        .arg("--")
        .arg("/bin/sh")
        .arg("-c")
        .arg(&probe)
        .stdout(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !text.contains("old-cookie") && !text.contains("\"ref_epoch\": 7"),
        "next turn must not see previous turn's profile/session, saw: {text:?}"
    );
    let _ = std::fs::remove_dir_all(&turndir);
}

// With no door the sandbox browser must behave as before, even when a
// stale turn folder from a killed turn is still around.
// CORRECTED (design): the door is the fixed path below TMPDIR; the test
// steers TMPDIR and plants the stale files there.
#[test]
fn break_stale_turn_folder_does_not_break_no_door_browser() {
    // A stale folder with a dead door file must not make door_present true.
    let base = unique_base("stale-turn");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let present = with_tmpdir(&base, || {
        let turndir = fixed_turndir(&base);
        make_private_dir(&turndir);
        std::fs::write(turndir.join("door.sock"), b"stale").unwrap();
        std::fs::write(turndir.join("session.json"), b"{corrupt").unwrap();
        wefton::turn_supervisor::door_present()
    });
    assert!(
        !present,
        "a stale regular file must not count as a door (else the sandbox browser takes the turn path with a dead door)"
    );
    let _ = std::fs::remove_dir_all(&base);
}
