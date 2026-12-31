//! Refusals and containment: regex, paths, host state, masked binaries.
use super::{Guard, TestDisplayLock, home_procs, missing_binaries, not_run, x11_writable};
use std::path::Path;
use std::time::{Duration, Instant};

/// D-Bus activation runs on the private bus: the AT-SPI launcher the tree
/// call activates carries our private HOME, and stop reaps it.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_dbus_services_activate_on_private_bus() {
    fn home_proc_named(runtime: &Path, want: &str) -> Option<u32> {
        let home_want = format!("HOME={}", runtime.join("home").display());
        let entries = std::fs::read_dir("/proc").ok()?;
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if !wefton_desktop::pid_alive(pid) {
                continue;
            }
            let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
            let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
            let base = text
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .rsplit('/')
                .next()
                .unwrap_or_default();
            if base != want {
                continue;
            }
            let environ = std::fs::read(entry.path().join("environ")).unwrap_or_default();
            if environ
                .split(|byte| *byte == 0)
                .any(|var| var == home_want.as_bytes())
            {
                return Some(pid);
            }
        }
        None
    }

    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    // The tree call activates the at-spi launcher on the private bus.
    wefton_desktop::tree(&guard.roots()).expect("tree");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if home_proc_named(&guard.runtime, "at-spi-bus-launcher").is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "at-spi launcher never activated on the private bus"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(home_proc_named(&guard.runtime, "dbus-daemon").is_some());
    guard.stop();
    assert!(home_procs(&guard.runtime).is_empty());
}

/// The state mirror: `start` writes the state file to the given state dir
/// and host `status` reads it live; `stop` removes it.
/// A bad `/regex/` is a usage error even with no apps to match: the
/// pattern compiles before the snapshot, not per node.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_find_rejects_bad_regex_on_empty_tree() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(None);
    let error = wefton_desktop::find(&guard.roots(), "/(/").unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "usage_error".into()
        )),
        "{error:?}"
    );
    guard.stop();
}

/// A trailing slash on the runtime changes nothing: the stop sweep joins
/// paths, so an unrecorded child of the sandbox home is still reaped. (The
/// recorded app dies through the record either way; the sweep is the only
/// thing that sees this sleeper.)
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_stop_with_trailing_slash_runtime_reaps_home_child() {
    require_live_x!();
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let slashed = std::path::PathBuf::from(format!("{}/", runtime.display()));
    assert!(
        slashed.to_string_lossy().ends_with('/'),
        "the test needs the slash to survive"
    );
    let x11 = Path::new("/tmp/.X11-unix").to_path_buf();
    let roots = wefton_desktop::resolve_roots(&slashed, &x11).unwrap();
    struct StopOnDrop(wefton_desktop::DesktopRoots);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            let _ = wefton_desktop::stop(&self.0);
        }
    }
    let _held = TestDisplayLock::acquire();
    let stopper = StopOnDrop(roots.clone());
    wefton_desktop::start(&roots, Some("sleep 3600"), None).expect("start");
    // An unrecorded child with the session's real HOME, as D-Bus
    // activation would spawn it.
    let home = runtime.join("home");
    let mut command = std::process::Command::new("/bin/sleep");
    command
        .arg("3600")
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    struct SleeperGuard(std::process::Child);
    impl Drop for SleeperGuard {
        fn drop(&mut self) {
            if self.0.id() > 1 {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    let sleeper = SleeperGuard(command.spawn().expect("sleeper"));
    let stray = sleeper.0.id();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !home_procs(&runtime).contains(&stray) {
        assert!(Instant::now() < deadline, "the home child never appeared");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stopper);
    let deadline = Instant::now() + Duration::from_secs(60);
    while wefton_desktop::pid_alive(stray) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !wefton_desktop::pid_alive(stray),
        "stray {stray} survived stop"
    );
}

#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_writes_no_host_state() {
    require_live_x!();
    // The engine writes nothing for the host: host status reads only the
    // host's own session record, so the state bind stays empty across a
    // start/stop cycle.
    let guard = Guard::blank();
    let state_dir = guard.runtime.join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let roots = wefton_desktop::DesktopRoots {
        runtime: guard.runtime.clone(),
        x11: guard.x11.clone(),
        state: Some(state_dir.clone()),
    };
    let _held = TestDisplayLock::acquire();
    wefton_desktop::start(&roots, Some("sleep 30"), None).expect("start");
    assert_eq!(std::fs::read_dir(&state_dir).unwrap().count(), 0);
    wefton_desktop::stop(&roots).expect("stop");
    assert_eq!(std::fs::read_dir(&state_dir).unwrap().count(), 0);
}

fn bwrap_available() -> bool {
    std::process::Command::new("bwrap")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// True when bwrap can actually start a sandbox here: presence alone is
/// not enough, since some hosts refuse user namespaces.
fn bwrap_sandbox_works() -> bool {
    std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--", "/bin/true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Run the child above under bwrap with `masks` (`(guest path, host source)`
/// pairs; sources that do not exist on the host are skipped, exactly like
/// the launch skips absent binaries) plus a PATH of working trap binaries.
fn run_masked_child(case: &str, masks: &[(&str, &str)]) {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    // Working traps: if PATH is ever consulted, they run and mark the dir.
    let evil = temp.path().join("evil");
    std::fs::create_dir_all(&evil).unwrap();
    for name in ["Xvfb", "xauth", "dbus-run-session"] {
        let fake = evil.join(name);
        std::fs::write(
            &fake,
            format!("#!/bin/sh\ntouch {}/pwned\nexit 0\n", work.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let noexec = temp.path().join("noexec");
    std::fs::write(&noexec, "not executable\n").unwrap();
    std::fs::set_permissions(&noexec, std::fs::Permissions::from_mode(0o644)).unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut command = std::process::Command::new("bwrap");
    command
        .arg("--dev-bind")
        .arg("/")
        .arg("/")
        .arg("--tmpfs")
        .arg("/tmp")
        .arg("--proc")
        .arg("/proc")
        .arg("--dev")
        .arg("/dev");
    for (guest, source) in masks {
        let source = source.replace("$TMP", &temp.path().to_string_lossy());
        // Both ends must exist: a mask onto a missing guest path would make
        // bwrap create it (and fail on the read-only system dirs).
        if std::fs::symlink_metadata(&source).is_ok() && std::fs::symlink_metadata(guest).is_ok() {
            command.arg("--ro-bind").arg(&source).arg(guest);
        }
    }
    command
        .arg("--ro-bind")
        .arg(&exe)
        .arg(&exe)
        .arg("--bind")
        .arg(temp.path())
        .arg(temp.path())
        .arg("--clearenv")
        .arg("--setenv")
        .arg("PATH")
        .arg(format!("{}:/usr/bin:/bin", evil.display()))
        .arg("--setenv")
        .arg("G21_MASKED_CHILD")
        .arg(case)
        .arg("--setenv")
        .arg("G21_MASKED_WORK")
        .arg(work.display().to_string())
        .arg("--setenv")
        .arg("RUST_BACKTRACE")
        .arg("1")
        .arg("--")
        .arg(&exe)
        .arg("live::masked_binaries_child")
        .arg("--exact")
        .arg("--nocapture");
    let out = command.output().expect("run masked child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "child failed: {stdout}\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("child-ok")).unwrap(),
        case,
        "child asserts did not run: {stdout}\n{stderr}"
    );
}

/// With every engine binary masked, `start` refuses before creating
/// anything, ignores the PATH trap, and reports the bilingual reason.
#[test]
#[ignore = "needs a working bwrap sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_masked_binaries_refuse_without_mutation() {
    if !bwrap_available() {
        not_run("missing bwrap");
        return;
    }
    if !bwrap_sandbox_works() {
        not_run("bwrap is present but cannot start a sandbox here (user namespaces refused)");
        return;
    }
    require_binaries!();
    let mut masks = Vec::new();
    for name in ["Xvfb", "xauth", "dbus-run-session"] {
        for dir in ["/usr/bin", "/bin"] {
            masks.push((format!("{dir}/{name}"), "/dev/null".to_owned()));
        }
    }
    let refs: Vec<(&str, &str)> = masks
        .iter()
        .map(|(guest, source)| (guest.as_str(), source.as_str()))
        .collect();
    run_masked_child("all", &refs);
}

/// A non-executable file at a fixed path reads as missing (never a bare
/// I/O error), still before any mutation and still ignoring PATH.
#[test]
#[ignore = "needs a working bwrap sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_nonexec_binary_refuses_without_mutation() {
    if !bwrap_available() {
        not_run("missing bwrap");
        return;
    }
    if !bwrap_sandbox_works() {
        not_run("bwrap is present but cannot start a sandbox here (user namespaces refused)");
        return;
    }
    require_binaries!();
    run_masked_child(
        "noexec",
        &[
            ("/usr/bin/xauth", "$TMP/noexec"),
            ("/bin/xauth", "$TMP/noexec"),
            ("/usr/bin/dbus-run-session", "/dev/null"),
            ("/bin/dbus-run-session", "/dev/null"),
        ],
    );
}
