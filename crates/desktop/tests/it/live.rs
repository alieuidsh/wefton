//! Live desktop engine tests (Linux only): Xvfb plus private D-Bus plus
//! AT-SPI, driven directly on temp roots (no sandbox here; sandbox
//! integration lives in the session-run acceptance tests).
//!
//! Each test owns a temp runtime dir; Xvfb itself always serves from the
//! host `/tmp/.X11-unix` here (its path is fixed), so display allocation
//! across parallel test processes is serialized by a test-only mkdir lock.
//! The production engine needs none (one display per sandbox). Every test
//! stops its session; a `Guard` stops again on drop (idempotent).
//!
//! Every test that needs the engine or a sandbox is `real_iso_*` and
//! `#[ignore]`d, so the plain run skips it and only the equipped run takes
//! it (`cargo test -p wefton-desktop -- real_iso_ --include-ignored`). A
//! `real_iso_*` test that cannot run on its host says
//! `NOT RUN <test>: <why>` and returns; nothing returns early silently.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Test-only display lock: one directory all test processes share, stolen
/// when stale (a killed test must not wedge the suite).
pub(super) struct TestDisplayLock {
    dir: PathBuf,
    owned: bool,
}

impl TestDisplayLock {
    pub(super) fn acquire() -> Self {
        let dir = Path::new("/tmp").join("wefton-desktop-test-lock");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    let _ = std::fs::write(dir.join("pid"), std::process::id().to_string());
                    return Self { dir, owned: true };
                }
                Err(_) => {
                    if Self::stolen(&dir) {
                        continue;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for the test display lock"
                    );
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    fn stolen(dir: &Path) -> bool {
        // Steal by DIR age, never by pid-file absence: between another
        // acquirer's mkdir and its pid write the file is missing, and
        // stealing there hands the lock to two tests at once (two Xvfbs on
        // one display). A crashed holder's dir ages out just the same.
        let stale = std::fs::metadata(dir)
            .and_then(|meta| meta.modified())
            .map(|modified| modified.elapsed().unwrap_or_default() > Duration::from_secs(120))
            .unwrap_or(false);
        if !stale {
            return false;
        }
        let _ = std::fs::remove_dir_all(dir);
        true
    }
}

impl Drop for TestDisplayLock {
    fn drop(&mut self) {
        if self.owned {
            let mine = std::fs::read_to_string(self.dir.join("pid"))
                .map(|text| text.trim() == std::process::id().to_string())
                .unwrap_or(false);
            if mine {
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }
    }
}

pub(super) struct Guard {
    _temp: tempfile::TempDir,
    pub(super) runtime: PathBuf,
    pub(super) x11: PathBuf,
}

impl Guard {
    /// Fresh temp roots; `Drop` stops the session, so a panicking test
    /// never orphans Xvfb or the D-Bus holder.
    pub(super) fn blank() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let runtime = temp.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let x11 = Path::new("/tmp/.X11-unix").to_path_buf();
        std::fs::create_dir_all(&x11).unwrap();
        Self {
            _temp: temp,
            runtime,
            x11,
        }
    }

    pub(super) fn roots(&self) -> wefton_desktop::DesktopRoots {
        wefton_desktop::resolve_roots(&self.runtime, &self.x11).unwrap()
    }

    pub(super) fn start(&self, app: Option<&str>) -> serde_json::Value {
        let _held = TestDisplayLock::acquire();
        match wefton_desktop::start(&self.roots(), app, None) {
            Ok(value) => value,
            Err(error) => {
                // The engine error names the stage; the server log says why.
                let text =
                    std::fs::read_to_string(self.runtime.join("xvfb.log")).unwrap_or_default();
                eprintln!(
                    "START-FAIL xvfb.log ({} lines):\n{text}",
                    text.lines().count()
                );
                eprintln!(
                    "START-FAIL x11 dir: {:?}",
                    std::fs::read_dir(&self.x11).map(|entries| entries
                        .flatten()
                        .map(|entry| entry.file_name())
                        .collect::<Vec<_>>())
                );
                eprintln!(
                    "START-FAIL own Xvfb alive now: {:?}",
                    xvfb_for_runtime(&self.runtime)
                );
                panic!("desktop start: {error:?}");
            }
        }
    }

    pub(super) fn stop(&self) -> serde_json::Value {
        // Locked like start: an unlocked stop can unlink another test's
        // just-bound socket when the shared X11 dir reuses the number.
        let _held = TestDisplayLock::acquire();
        wefton_desktop::stop(&self.roots()).expect("desktop stop")
    }

    /// Stop while holding the display lock: for absence censuses, so no
    /// other test process can reuse this display number in between. Keep
    /// the returned lock alive through the census.
    pub(super) fn stop_locked(&self) -> (serde_json::Value, TestDisplayLock) {
        let held = TestDisplayLock::acquire();
        let value = wefton_desktop::stop(&self.roots()).expect("desktop stop");
        (value, held)
    }

    pub(super) fn session(&self) -> serde_json::Value {
        let bytes = std::fs::read(self.runtime.join("session.json")).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    pub(super) fn display(&self) -> String {
        self.session()["display"].as_str().unwrap().to_owned()
    }

    pub(super) fn number(&self) -> u32 {
        self.session()["display_number"].as_u64().unwrap() as u32
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(roots) = wefton_desktop::resolve_roots(&self.runtime, &self.x11) {
            let _ = wefton_desktop::stop(&roots);
        }
    }
}

/// Wait until `path` exists and contains `needle` (files are created before
/// they are filled, so existence alone races the writer).
pub(super) fn wait_until(path: &Path, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.contains(needle)
        {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {} to contain {needle:?}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub(super) fn fs_socket_present(x11: &Path, number: u32) -> bool {
    x11.join(format!("X{number}")).exists()
}

pub(super) fn xvfb_in_proc(number: u32) -> bool {
    let want = format!("Xvfb :{number}");
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_name().to_string_lossy().parse::<u32>().is_ok()
            && std::fs::read(entry.path().join("cmdline"))
                .map(|raw| {
                    String::from_utf8_lossy(&raw)
                        .replace('\0', " ")
                        .contains(&want)
                })
                .unwrap_or(false)
    })
}

/// Any live process attributed to this runtime via its private HOME.
/// Mirrors the stop kill; anything listed here outlived its session.
pub(super) fn home_procs(runtime: &Path) -> Vec<u32> {
    let home_want = format!("HOME={}", runtime.join("home").display());
    let me = std::process::id();
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == me || !wefton_desktop::pid_alive(pid) {
            continue;
        }
        let environ = std::fs::read(entry.path().join("environ")).unwrap_or_default();
        if environ
            .split(|byte| *byte == 0)
            .any(|var| var == home_want.as_bytes())
        {
            out.push(pid);
        }
    }
    out
}

/// Any Xvfb whose cmdline names this runtime dir (its `-auth` file).
/// KILL the bus daemon serving `runtime` (a grandchild the session record
/// never names; KILLing dbus-run-session first can orphan it still serving).
pub(super) fn kill_daemon_for_runtime(runtime: &Path) {
    let marker = runtime.to_string_lossy().into_owned();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        let base = text
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap_or_default();
        if base == "dbus-daemon" && text.contains(&marker) {
            let _ = std::process::Command::new("/bin/kill")
                .arg("-KILL")
                .arg(pid.to_string())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

pub(super) fn xvfb_for_runtime(runtime: &Path) -> Vec<u32> {
    let marker = runtime.to_string_lossy().into_owned();
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        let base = text
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap_or_default();
        if base == "Xvfb" && text.contains(&marker) && wefton_desktop::pid_alive(pid) {
            out.push(pid);
        }
    }
    out
}

/// Check the encoded file itself. Blank screens compress very well.
fn decode_png(shot: &serde_json::Value) -> image::RgbImage {
    let path = Path::new(shot["path"].as_str().unwrap());
    assert_eq!(path.extension().unwrap(), "png");
    let bytes =
        wefton_foundation::fs_probe::read_regular_file_bounded(path, 5 * 1024 * 1024).unwrap();
    assert_eq!(shot["format"], "png");
    assert_eq!(shot["bytes"], bytes.len());
    let rgb = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .unwrap()
        .to_rgb8();
    assert_eq!(rgb.dimensions(), (1280, 800));
    assert_eq!(shot["width"], rgb.width());
    assert_eq!(shot["height"], rgb.height());
    assert_eq!(
        shot["nonblank"],
        rgb.pixels().any(|p| p != rgb.get_pixel(0, 0))
    );
    rgb
}

/// Screenshot until the screen is provably non-blank (paint races the first
/// capture; poll instead of sleeping fixed).
pub(super) fn shot_until_drawn(guard: &Guard, timeout: Duration) -> PathBuf {
    let deadline = Instant::now() + timeout;
    loop {
        let shot = wefton_desktop::shot(&guard.roots(), None).expect("shot");
        let path = PathBuf::from(shot["path"].as_str().unwrap());
        let rgb = decode_png(&shot);
        if rgb.pixels().any(|p| p != rgb.get_pixel(0, 0)) {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "screen never drew; last shot {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// This host mounts /tmp/.X11-unix read-only (host-display protection),
/// so bare-host live X is impossible here; the sandbox acceptance tests
/// cover the real path. Skip instead of failing when the X11 dir cannot
/// take a socket. Run under `bwrap --dev-bind / / --tmpfs /tmp` for real.
pub(super) fn x11_writable() -> bool {
    let dir = Path::new("/tmp/.X11-unix");
    // Missing is fine (a fresh private /tmp); read-only is the stop sign.
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".g21-writable-probe");
    match std::fs::write(&probe, b"x") {
        Ok(()) => {
            let _ = std::fs::remove_file(probe);
            true
        }
        Err(_) => false,
    }
}

pub(super) fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Engine binaries among `names` that do not resolve as runnable files in
/// `/usr/bin` or `/bin` (the engine's own lookup).
pub(super) fn missing_binaries(names: &[&str]) -> Vec<String> {
    names
        .iter()
        .filter(|name| {
            !["/usr/bin", "/bin"]
                .iter()
                .any(|dir| runnable(&Path::new(dir).join(name)))
        })
        .map(|name| (*name).to_owned())
        .collect()
}

/// A `real_iso_*` test that cannot run on this host says so and returns:
/// `NOT RUN <test>: <why>`. Written to the process stream, not through
/// `eprintln!`, so that the harness does not hold the line back for a
/// passing test. Nothing returns early silently.
pub(super) fn not_run(why: &str) {
    use std::io::Write;
    let current = std::thread::current();
    let test = current.name().unwrap_or("?");
    let _ = writeln!(std::io::stderr(), "NOT RUN {test}: {why}");
}

macro_rules! require_live_x {
    () => {
        let missing = missing_binaries(&["Xvfb", "xauth", "dbus-run-session"]);
        if !missing.is_empty() {
            not_run(&format!("missing {}", missing.join(", ")));
            return;
        }
        if !x11_writable() {
            not_run("/tmp/.X11-unix is not writable on this host");
            return;
        }
    };
}

/// The engine binaries resolve and run, without needing a display: for
/// tests that fail before any server starts.
macro_rules! require_binaries {
    () => {
        let missing = missing_binaries(&["Xvfb", "xauth", "dbus-run-session"]);
        if !missing.is_empty() {
            not_run(&format!("missing {}", missing.join(", ")));
            return;
        }
    };
}

/// `shot` screenshots through `xwd`: for tests that capture the screen.
macro_rules! require_xwd {
    () => {
        if !missing_binaries(&["xwd"]).is_empty() {
            not_run("missing xwd");
            return;
        }
    };
}

/// The graphical program the test starts, at its fixed path.
macro_rules! require_app {
    ($path:literal) => {
        if !runnable(std::path::Path::new($path)) {
            not_run(&format!("missing {}", $path));
            return;
        }
    };
}

pub(super) fn stale_ref_reason(error: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "stale_ref".into()
        )),
        "{}",
        error.message,
    );
}

/// Start a graphical program, screenshot it (provably non-blank), snapshot
/// its tree, find, then stop.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_shot_tree_find_stop() {
    require_live_x!();
    require_app!("/usr/bin/xclock");
    require_xwd!();
    let guard = Guard::blank();
    let started = guard.start(Some("/usr/bin/xclock -geometry 150x150+10+10"));
    assert_eq!(started["ok"], true);
    let display = guard.display();
    assert!(started["display"].as_str() == Some(display.as_str()));
    shot_until_drawn(&guard, Duration::from_secs(15));
    let jpg = guard.runtime.join("clock.jpg");
    std::fs::write(&jpg, b"keep").unwrap();
    let err = wefton_desktop::shot(&guard.roots(), Some(&jpg)).unwrap_err();
    assert!(err.message.contains(".png"));
    assert_eq!(std::fs::read(&jpg).unwrap(), b"keep");
    let out = guard.runtime.join("clock.png");
    std::fs::write(&out, b"old").unwrap();
    let png = wefton_desktop::shot(&guard.roots(), Some(&out)).unwrap();
    assert_eq!(png["path"], out.to_str().unwrap());
    decode_png(&png);
    let link = guard.runtime.join("link.png");
    std::os::unix::fs::symlink(&out, &link).unwrap();
    assert!(wefton_desktop::shot(&guard.roots(), Some(&link)).is_err());
    decode_png(&png);
    let tree = wefton_desktop::tree(&guard.roots()).expect("tree");
    assert_eq!(tree["ok"], true);
    let hint = tree["hint"].as_str().expect("xclock does not register");
    assert!(hint.contains("desktop shot") && hint.contains("desktop act 40,60 click"));
    assert!(wefton_desktop::act(&guard.roots(), "1280,800", "click").is_err());
    let found = wefton_desktop::find(&guard.roots(), "clock").expect("find");
    assert_eq!(found["ok"], true);
    let stopped = guard.stop();
    assert_eq!(stopped["stopped"], true);
    assert!(!guard.runtime.join("session.json").exists());
}

/// No runtime dir: every verb refuses as disabled with one bilingual line.
#[test]
fn accept_disabled_has_no_display() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("no-runtime");
    let error = wefton_desktop::resolve_roots(&missing, temp.path()).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "desktop_not_enabled".into()
        )),
    );
    assert!(!error.message.contains('\n'));
    assert!(error.message.contains(" / "));
}

/// A refused marker (shared network without Landlock scoping) refuses with
/// the reason instead of running unisolated.
#[test]
fn accept_refused_marker_needs_isolation() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(runtime.join("refused")).unwrap();
    let error = wefton_desktop::resolve_roots(&runtime, temp.path()).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "desktop_needs_isolation".into()
        )),
    );
    assert!(!error.message.contains('\n'));
    assert!(error.message.contains(" / "));
}

/// Child entry for the masked-binary probes below: re-executed under bwrap
/// with the engine binaries masked. A no-op without the child env (so the
/// normal suite run passes through it).
#[test]
fn masked_binaries_child() {
    let case = std::env::var("G21_MASKED_CHILD").unwrap_or_default();
    if case.is_empty() {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    }
    let work = std::path::PathBuf::from(std::env::var("G21_MASKED_WORK").unwrap());
    let runtime = work.join("rt");
    let x11 = work.join("x11parent").join("x11");
    // Explicit roots (nothing exists yet): start must fail at the binaries
    // before creating anything.
    let roots = wefton_desktop::DesktopRoots {
        runtime: runtime.clone(),
        x11: x11.clone(),
        state: None,
    };
    let error = wefton_desktop::start(&roots, None, None).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "engine_unavailable".into()
        )),
        "{error:?}"
    );
    assert!(!error.message.contains('\n'), "{}", error.message);
    assert!(error.message.contains(" / "), "{}", error.message);
    assert!(!runtime.exists(), "runtime dir created despite refusal");
    assert!(!x11.exists(), "x11 dir created despite refusal");
    assert!(!work.join("pwned").exists(), "a PATH trap binary ran");
    std::fs::write(work.join("child-ok"), &case).unwrap();
}

mod hardening;
mod lifecycle;
mod session;
