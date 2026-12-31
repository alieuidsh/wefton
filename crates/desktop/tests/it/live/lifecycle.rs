//! Start/stop lifecycle, failure unwind, locks, and runtime isolation.
use super::{
    Guard, TestDisplayLock, fs_socket_present, home_procs, kill_daemon_for_runtime,
    missing_binaries, not_run, runnable, x11_writable, xvfb_for_runtime, xvfb_in_proc,
};
use std::path::Path;
use std::time::{Duration, Instant};

/// A start that fails after spawning cleans up everything it started: no
/// display or bus may be left running without a stoppable record.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_failed_start_leaves_nothing() {
    require_live_x!();
    let guard = Guard::blank();
    std::fs::create_dir(guard.runtime.join("session.json")).unwrap();
    // Scoped: the retry below acquires the lock again through `Guard::start`
    // (the mkdir lock is not re-entrant; holding it here would self-deadlock
    // for the 120 s steal timeout).
    let error = {
        let _held = TestDisplayLock::acquire();
        wefton_desktop::start(&guard.roots(), Some("sleep 30"), None).unwrap_err()
    };
    assert!(
        error.message.contains("cannot write session"),
        "{}",
        error.message
    );
    assert!(home_procs(&guard.runtime).is_empty());
    assert!(xvfb_for_runtime(&guard.runtime).is_empty());
    // A retry after removing the blocker works: nothing squats the display.
    std::fs::remove_dir(guard.runtime.join("session.json")).unwrap();
    guard.start(Some("sleep 30"));
    assert!(fs_socket_present(&guard.x11, guard.number()));
    guard.stop();
}

/// A start that fails after writing the cookie unwinds everything: the
/// record, the cookie, the bus files, the caches, and the logs. (The
/// blocker sits past the cookie write, so the guard must run.)
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_failed_start_unwinds_cookie_caches_and_logs() {
    require_binaries!();
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    // A file where the sandbox home goes: the home step fails after the
    // cookie is written.
    std::fs::write(runtime.join("home"), b"blocker").unwrap();
    let x11 = temp.path().join("x11");
    let roots = wefton_desktop::resolve_roots(&runtime, &x11).unwrap();
    let error = wefton_desktop::start(&roots, None, None).unwrap_err();
    assert!(
        error.message.contains("home"),
        "unexpected failure point: {}",
        error.message
    );
    for gone in [
        "session.json",
        "Xauthority",
        "home",
        "run",
        "xvfb.log",
        "dbus.log",
        "app.log",
    ] {
        assert!(
            !runtime.join(gone).exists(),
            "{gone} survived a failed start"
        );
    }
}

/// `stop` clears the cookie with the record, so restarts never accumulate
/// stale cookies.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_stop_clears_cookie_with_record() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    assert!(guard.runtime.join("Xauthority").is_file());
    guard.stop();
    assert!(!guard.runtime.join("Xauthority").exists());
    assert!(!guard.runtime.join("session.json").exists());
}

/// Hold the engine's operation lock the way the engine takes it: an
/// exclusive flock on `runtime/.lockfile`. (The former mkdir `.lock`
/// form is dead weight the engine removes under its own lock and never
/// blocks on, so planting it proves nothing.)
fn hold_operation_lock(runtime: &Path) -> std::fs::File {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(runtime.join(".lockfile"))
        .unwrap();
    rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    file
}

/// `start` honors a held operation lock instead of starting beside it:
/// a fresh lock refuses with the bilingual reason after the wait, before
/// any display is touched.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_honors_held_operation_lock() {
    require_binaries!();
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let _fresh = hold_operation_lock(&runtime);
    let x11 = temp.path().join("x11");
    let roots = wefton_desktop::resolve_roots(&runtime, &x11).unwrap();
    match wefton_desktop::start(&roots, None, None) {
        Err(error) => {
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "engine_unavailable".into()
                )),
                "{error:?}"
            );
            assert!(error.message.contains("still running"), "{}", error.message);
        }
        Ok(started) => {
            // No lock honored (pre-fix shape): stop the stray display so
            // the failure leaves nothing behind, then fail.
            let _ = wefton_desktop::stop(&roots);
            panic!("start ignored the held lock: {started}");
        }
    }
    // Nothing was started beside the lock: no record, no cookie, no log.
    assert!(!runtime.join("session.json").exists());
    assert!(!runtime.join("Xauthority").exists());
    assert!(!runtime.join("xvfb.log").exists());
}

/// A held fresh lock refuses before any display work even with a stale
/// pair planted where the start would look: the answer stays "still
/// running", never an Xvfb failure.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_honors_held_lock_over_stale_pair() {
    require_binaries!();
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let _fresh = hold_operation_lock(&runtime);
    // The stale pair a crashed session leaves, where this start would
    // bind: it must never be reached.
    let x11 = temp.path().join("x11");
    std::fs::create_dir_all(&x11).unwrap();
    std::fs::write(x11.join("X10"), b"stale").unwrap();
    std::fs::write(temp.path().join(".X10-lock"), b"99999999\n").unwrap();
    let roots = wefton_desktop::resolve_roots(&runtime, &x11).unwrap();
    match wefton_desktop::start(&roots, None, None) {
        Err(error) => {
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "engine_unavailable".into()
                )),
                "{error:?}"
            );
            assert!(error.message.contains("still running"), "{}", error.message);
        }
        Ok(started) => {
            let _ = wefton_desktop::stop(&roots);
            panic!("start ignored the held lock: {started}");
        }
    }
}

/// A pid that has certainly exited (a reaped `/bin/true`), for planting
/// a stale lock of a dead process.
fn dead_pid() -> u32 {
    for _ in 0..10 {
        let mut child = std::process::Command::new("/bin/true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn /bin/true");
        let pid = child.id();
        let _ = child.wait();
        if pid > 1 && !wefton_desktop::pid_alive(pid) {
            return pid;
        }
    }
    panic!("no dead pid found (pid reuse won ten times)");
}

/// A display number with no live X server and no socket or lock files,
/// for planting a stale pair on.
fn free_display_without_files() -> u32 {
    for number in 10..100 {
        if xvfb_in_proc(number) || xserver_in_proc(number) {
            continue;
        }
        let socket = Path::new("/tmp/.X11-unix").join(format!("X{number}"));
        let lock = Path::new("/tmp").join(format!(".X{number}-lock"));
        if !socket.exists() && !lock.exists() {
            return number;
        }
    }
    panic!("no free display number 10-99");
}

/// Any live X server (`Xvfb`, `Xorg`, or `Xwayland`) serving `:<N>`,
/// mirroring the engine's own scan.
fn xserver_in_proc(number: u32) -> bool {
    let want = format!(":{number}");
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_name().to_string_lossy().parse::<u32>().is_ok()
            && std::fs::read(entry.path().join("cmdline"))
                .map(|raw| {
                    let text = String::from_utf8_lossy(&raw).replace('\0', " ");
                    let mut words = text.split_whitespace();
                    let program = words.next().unwrap_or_default();
                    let base = program.rsplit('/').next().unwrap_or(program);
                    matches!(base, "Xvfb" | "Xorg" | "Xwayland")
                        && text.split_whitespace().any(|word| word == want)
                })
                .unwrap_or(false)
    })
}

/// A start that fails after picking its number still takes the fixed
/// pair away: with a stale pair planted for the explicit number and a
/// blocker past the pick (no server is spawned), the unwind removes the
/// fixed socket and lock the server would have bound.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_failed_start_clears_fixed_stale_pair() {
    require_live_x!();
    let _held = TestDisplayLock::acquire();
    std::fs::create_dir_all("/tmp/.X11-unix").unwrap();
    let number = free_display_without_files();
    let socket = Path::new("/tmp/.X11-unix").join(format!("X{number}"));
    let lock = Path::new("/tmp").join(format!(".X{number}-lock"));
    std::fs::write(&lock, format!("{}\n", dead_pid())).unwrap();
    std::fs::write(&socket, b"stale").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    // A file where the sandbox home goes: the home step fails after the
    // number is picked, before any server is spawned.
    std::fs::write(runtime.join("home"), b"blocker").unwrap();
    let x11 = temp.path().join("x11");
    let roots = wefton_desktop::resolve_roots(&runtime, &x11).unwrap();
    let error = wefton_desktop::start(&roots, None, Some(number)).unwrap_err();
    assert!(
        error.message.contains("home"),
        "unexpected failure point: {}",
        error.message
    );
    assert!(
        !socket.exists() && !lock.exists(),
        "the failed start left the fixed stale pair behind"
    );
}

/// A stop through temp roots after a real start still takes the fixed
/// pair away: the server bound the fixed X paths, so the stop clears
/// them whatever roots name. The server is KILLed first (a crash leaves
/// its pair; a TERM lets it clean itself and proves nothing).
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_temp_stop_clears_fixed_pair() {
    require_live_x!();
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let live_roots = wefton_desktop::resolve_roots(&runtime, Path::new("/tmp/.X11-unix")).unwrap();
    struct StopOnDrop(wefton_desktop::DesktopRoots);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            let _ = wefton_desktop::stop(&self.0);
        }
    }
    let _held = TestDisplayLock::acquire();
    let stopper = StopOnDrop(live_roots.clone());
    let started = wefton_desktop::start(&live_roots, Some("sleep 30"), None).expect("live start");
    let number = started["display_number"].as_u64().unwrap() as u32;
    let xvfb = started["xvfb_pid"].as_u64().unwrap() as u32;
    let socket = Path::new("/tmp/.X11-unix").join(format!("X{number}"));
    let lock = Path::new("/tmp").join(format!(".X{number}-lock"));
    assert!(socket.exists(), "the live server bound the fixed socket");
    // Crash our own server: only the pid this start recorded, checked.
    assert!(xvfb > 1, "a test ends only a child it started, id {xvfb}");
    let _ = std::process::Command::new("/bin/kill")
        .args(["-KILL", &xvfb.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let deadline = Instant::now() + Duration::from_secs(60);
    while wefton_desktop::pid_alive(xvfb) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!wefton_desktop::pid_alive(xvfb));
    assert!(socket.exists(), "the crashed server left its pair");
    // Stop through temp roots naming the same record: the fixed pair
    // goes all the same.
    let x11 = temp.path().join("x11");
    let temp_roots = wefton_desktop::resolve_roots(&runtime, &x11).unwrap();
    wefton_desktop::stop(&temp_roots).expect("temp stop");
    assert!(
        !socket.exists() && !lock.exists(),
        "the temp stop left the fixed pair behind"
    );
    drop(stopper);
}

/// A stale socket+lock pair of a dead process on N blocks no explicit
/// start on N: the pair is cleared, the display serves, and the stop
/// takes both files away again.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_clears_stale_pair_on_explicit_display() {
    require_live_x!();
    let _held = TestDisplayLock::acquire();
    std::fs::create_dir_all("/tmp/.X11-unix").unwrap();
    let number = free_display_without_files();
    let socket = Path::new("/tmp/.X11-unix").join(format!("X{number}"));
    let lock = Path::new("/tmp").join(format!(".X{number}-lock"));
    // Plant the stale pair of a dead process, as a crashed session
    // leaves it: a lock naming a dead pid, a lingering socket file.
    std::fs::write(&lock, format!("{}\n", dead_pid())).unwrap();
    std::fs::write(&socket, b"stale").unwrap();
    struct Clean {
        socket: std::path::PathBuf,
        lock: std::path::PathBuf,
    }
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.socket);
            let _ = std::fs::remove_file(&self.lock);
        }
    }
    // If the start fails, the planted pair still goes: a red test must
    // not wedge the numbers after it. (A green stop takes the live pair;
    // these removes then find nothing.)
    let _clean = Clean {
        socket: socket.clone(),
        lock: lock.clone(),
    };
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let roots = wefton_desktop::resolve_roots(&runtime, Path::new("/tmp/.X11-unix")).unwrap();
    struct StopOnDrop(wefton_desktop::DesktopRoots);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            let _ = wefton_desktop::stop(&self.0);
        }
    }
    let stopper = StopOnDrop(roots.clone());
    let started =
        wefton_desktop::start(&roots, None, Some(number)).expect("start clears the stale pair");
    assert_eq!(
        started["display"],
        serde_json::Value::String(format!(":{number}"))
    );
    assert!(fs_socket_present(Path::new("/tmp/.X11-unix"), number));
    drop(stopper);
    assert!(
        !socket.exists() && !lock.exists(),
        "the stop takes both files away"
    );
}

/// `start` heals a missing runtime dir (the enabled marker, not the dir,
/// is the launch's promise).
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_heals_missing_runtime_dir() {
    require_live_x!();
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let x11 = Path::new("/tmp/.X11-unix").to_path_buf();
    let roots = wefton_desktop::DesktopRoots {
        runtime: runtime.clone(),
        x11,
        state: None,
    };
    struct StopOnDrop(wefton_desktop::DesktopRoots);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            let _ = wefton_desktop::stop(&self.0);
        }
    }
    let _held = TestDisplayLock::acquire();
    let stopper = StopOnDrop(roots.clone());
    let started = wefton_desktop::start(&roots, None, None).expect("start heals");
    assert!(runtime.is_dir());
    assert!(started["display"].as_str().unwrap().starts_with(':'));
    drop(stopper);
}

/// Runtimes with spaces and shell metacharacters start verbatim: paths are
/// quoted into the holder script and escaped into the bus config, never
/// executed.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_with_spaces_in_runtime_path() {
    require_live_x!();
    require_xwd!();
    let parent = tempfile::tempdir().unwrap();
    let spaced = parent.path().join("g21 with space &'$(x)");
    let runtime = spaced.join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let x11 = Path::new("/tmp/.X11-unix").to_path_buf();
    let roots = wefton_desktop::resolve_roots(&runtime, &x11).unwrap();
    struct StopOnDrop(wefton_desktop::DesktopRoots);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            let _ = wefton_desktop::stop(&self.0);
        }
    }
    // Lock first: locals drop in reverse order, so the stop-on-drop still
    // holds the lock when it stops.
    let _held = TestDisplayLock::acquire();
    let _stop = StopOnDrop(roots.clone());
    wefton_desktop::start(&roots, Some("sleep 30"), None).expect("start with spaces");
    let tree = wefton_desktop::tree(&roots).expect("tree");
    assert_eq!(tree["ok"], true);
    let shot = wefton_desktop::shot(&roots, None).expect("shot");
    super::decode_png(&shot);
    let stopped = wefton_desktop::stop(&roots).expect("stop");
    assert_eq!(stopped["stopped"], true);
    // Nothing executed the metacharacters: no stray files beside the runtime.
    assert!(!parent.path().join("x").exists());
}

/// A dead session bus is an engine failure, not a successful empty tree.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_tree_reports_dead_bus_as_engine_failure() {
    fn kill_bus_side(runtime: &Path, session: &serde_json::Value) {
        for key in ["dbus_pid", "dbus_run_pid"] {
            if let Some(pid) = session.get(key).and_then(serde_json::Value::as_u64) {
                let _ = std::process::Command::new("/bin/kill")
                    .arg("-KILL")
                    .arg(pid.to_string())
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
        // The daemon itself is a grandchild: KILLing dbus-run-session first
        // can orphan it still serving, which flakes the test under load.
        kill_daemon_for_runtime(runtime);
    }

    require_live_x!();
    require_xwd!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    kill_bus_side(&guard.runtime, &guard.session());
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let error = wefton_desktop::tree(&guard.roots()).unwrap_err();
        let reason = error.details.get("reason").map(|reason| match reason {
            wefton_foundation::core_error::JsonValue::String(text) => text.as_str(),
            _ => "",
        });
        // The bus death races the tree call: either the engine failure or a
        // last good tree; never a silent empty one.
        if reason == Some("engine_unavailable") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "dead bus never surfaced as engine failure"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // The display itself is unaffected: screenshots still serve.
    let shot = wefton_desktop::shot(&guard.roots(), None).expect("shot");
    super::decode_png(&shot);
    guard.stop();
}

/// Running is the Xvfb of the session, nothing else: with the Xvfb dead
/// but the bus, the app, and the stale socket still there, the verbs
/// report not running instead of serving a dead display.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_dead_xvfb_with_live_bus_reads_as_stopped() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    let number = guard.number();
    let (xvfb, app) = {
        let session = guard.session();
        (
            session["xvfb_pid"].as_u64().unwrap() as u32,
            session["app_pid"].as_u64().unwrap() as u32,
        )
    };
    assert_eq!(xvfb_for_runtime(&guard.runtime), vec![xvfb]);
    // Hold the display lock from here to the asserts: with our Xvfb dead,
    // a sibling start could otherwise claim the number and clear the stale
    // socket under us. (The lock is not re-entrant, so it covers neither
    // the start above nor the stop below, which lock internally.)
    let _held = TestDisplayLock::acquire();
    let _ = std::process::Command::new("/bin/kill")
        .args(["-KILL", &xvfb.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let deadline = Instant::now() + Duration::from_secs(60);
    while wefton_desktop::pid_alive(xvfb) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!wefton_desktop::pid_alive(xvfb));
    // The stale shape holds: socket file lingers, bus and app live on.
    assert!(fs_socket_present(&guard.x11, number));
    assert!(wefton_desktop::pid_alive(app));
    let error = wefton_desktop::tree(&guard.roots()).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "desktop_not_running".into()
        )),
        "{error:?}"
    );
    drop(_held);
    guard.stop();
}

/// `stop` kills every recorded process and clears the socket, lock, and
/// record; the absence census holds the display lock so no other test
/// process can reuse the number in between.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_stop_leaves_nothing() {
    require_live_x!();
    require_app!("/usr/bin/xclock");
    let guard = Guard::blank();
    guard.start(Some("/usr/bin/xclock"));
    let number = guard.number();
    let session = guard.session();
    let pids: Vec<u32> = ["xvfb_pid", "dbus_pid", "dbus_run_pid", "app_pid"]
        .into_iter()
        .filter_map(|key| {
            session
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .map(|pid| pid as u32)
        })
        .collect();
    assert!(!pids.is_empty());
    assert!(fs_socket_present(&guard.x11, number));
    let (stopped, _held) = guard.stop_locked();
    assert_eq!(stopped["stopped"], true);
    for pid in pids {
        assert!(!wefton_desktop::pid_alive(pid), "pid {pid} survived");
    }
    assert!(!fs_socket_present(&guard.x11, number));
    assert!(!xvfb_in_proc(number));
    assert!(home_procs(&guard.runtime).is_empty());
    assert!(!guard.runtime.join("session.json").exists());
    assert!(!Path::new("/tmp").join(format!(".X{number}-lock")).exists());
}

/// The stop kill must never touch a bystander whose command line merely
/// mentions the runtime dir (an operator shell): only verified record pids
/// and bus children with our private HOME are signalled.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_stop_spares_bystander_shell() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    // Bystander: runtime dir stays in argv (trailing comment), normal HOME.
    struct OwnedChild(std::process::Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            if self.0.id() > 1 {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    let bystander = OwnedChild(
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("sleep 3600 # {}", guard.runtime.display()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("bystander"),
    );
    let pid = bystander.0.id();
    std::thread::sleep(Duration::from_millis(300));
    assert!(wefton_desktop::pid_alive(pid));
    guard.stop();
    assert!(
        wefton_desktop::pid_alive(pid),
        "stop killed a bystander shell"
    );
    drop(bystander);
}

/// Two runtimes sharing one X11 dir are isolated: stopping one display
/// leaves the sibling's display serving (its record, processes and
/// screenshots all survive).
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_two_runtimes_are_isolated() {
    require_live_x!();
    require_xwd!();
    let first = Guard::blank();
    let second = Guard::blank();
    first.start(Some("sleep 30"));
    second.start(Some("sleep 30"));
    assert_ne!(first.display(), second.display());
    first.stop();
    assert!(!first.runtime.join("session.json").exists());
    assert!(
        !xvfb_for_runtime(&first.runtime)
            .into_iter()
            .any(wefton_desktop::pid_alive)
    );
    let tree = wefton_desktop::tree(&second.roots()).expect("sibling tree");
    assert_eq!(tree["ok"], true);
    let shot = wefton_desktop::shot(&second.roots(), None).expect("sibling shot");
    super::decode_png(&shot);
    second.stop();
}

/// A stale record (dead pids, gone socket) is replaced by the next start.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_stale_record_is_replaced_by_next_start() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    // Simulate a crash: kill everything recorded without stopping.
    let session = guard.session();
    let mut dead = Vec::new();
    for key in ["xvfb_pid", "dbus_pid", "dbus_run_pid", "app_pid"] {
        if let Some(pid) = session.get(key).and_then(serde_json::Value::as_u64) {
            let pid = pid as u32;
            let _ = std::process::Command::new("/bin/kill")
                .arg("-KILL")
                .arg(pid.to_string())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            dead.push(pid);
        }
    }
    // Plus the unrecorded bus daemon, or it keeps the bus socket bound and
    // the replacement start fails to bind.
    kill_daemon_for_runtime(&guard.runtime);
    // The socket file stays behind (stale); the pids must be gone so the
    // record reads as not running.
    let deadline = Instant::now() + Duration::from_secs(60);
    for pid in dead {
        while wefton_desktop::pid_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!wefton_desktop::pid_alive(pid), "pid {pid} survived");
    }
    // The stale record reads as not running, and the next start replaces it.
    let error = wefton_desktop::tree(&guard.roots()).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "desktop_not_running".into()
        )),
    );
    let started = guard.start(Some("sleep 30"));
    assert_eq!(started["ok"], true);
    assert_ne!(started["display"], serde_json::Value::Null);
    let tree = wefton_desktop::tree(&guard.roots()).expect("tree after replace");
    assert_eq!(tree["ok"], true);
    guard.stop();
}
