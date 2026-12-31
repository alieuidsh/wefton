//! ACCEPTANCE: the display lives inside the agent's own sandbox.
//!
//! Every test launches a real session through the production path
//! (`BubblewrapBackend::spawn`, the same builder the nonedns suite uses)
//! with a desktop or plain launch record, then drives the guest through the
//! fixture runtime's `command/exec`: launch shape (binaries, dirs, env,
//! channel), host display paths on isolated and full networks (the full
//! run re-enters through the Landlock helper), the worker CLI end to end,
//! the status mirror and its cross-talk, five session-end modes, and
//! two-session isolation.
//!
//! Like the other real-bwrap suites these are `#[ignore]`d: run them
//! explicitly with `--ignored` (`--run-ignored all` under nextest).
//! `WEFTON_REQUIRE_REAL_BWRAP=1` turns a missing bubblewrap, binary, or
//! helper into a failure instead of a skip. A test that launches nothing
//! is never a silent pass: it prints its SKIP line. They stay off the
//! `real_iso_` gate lane until the lane hosts carry the X binaries and
//! a runtime dir for the session records.
//! The two override-driven tests (Landlock scoping, refused marker) need
//! the library's `test-runtime` feature as well: run them with
//! `--features test-runtime`, else they skip with the reason.
#![cfg(target_os = "linux")]

/// Local copies of the library's test-override names: the library's own
/// constants exist only with `test-runtime`, but this suite must also
/// compile (and skip cleanly) without it.
const TEST_SELF_EXECUTABLE_ENV: &str = "WEFTON_TEST_SELF_EXECUTABLE";
const FORCE_NO_LANDLOCK_ENV: &str = "WEFTON_TEST_FORCE_NO_LANDLOCK";

/// False without the library's `test-runtime` feature: the overrides
/// below are compiled out then, so the test skips instead of failing.
fn test_runtime_overrides_available() -> bool {
    cfg!(feature = "test-runtime")
}

/// The host's display state for a session's data dir: the launch-time
/// decision plus session liveness, from the host's own record.
fn session_display(
    data: &std::path::Path,
) -> wefton_isolation_backends::desktop_launch::SessionDisplay {
    wefton_isolation_backends::desktop_launch::read_session_display(data)
}

/// Remove the session record a test's launch wrote; tests clean their own.
fn remove_session_record(data: &std::path::Path) {
    if let Some(path) = wefton_isolation_backends::desktop_launch::record_path(data) {
        let _ = std::fs::remove_file(path);
    }
}

/// Removes the session record for a borrowed data dir when the test ends
/// (success or panic): the status tests read the record after the session
/// closes, so `Session`'s own teardown must not remove it. The path
/// resolves eagerly: the data dir is already gone when the guard drops,
/// and the record path hashes the canonical dir.
struct RecordGuard {
    path: Option<PathBuf>,
}

impl RecordGuard {
    fn for_data(data: &Path) -> Self {
        Self {
            path: wefton_isolation_backends::desktop_launch::record_path(data),
        }
    }
}

impl Drop for RecordGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

use crate::common::{Script, spawn_request};
use crate::u_n01_linux_exec_lifecycle::real_iso_fixture::real_iso_fixture;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::{IsolationBackend, RetainedBackend};
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_foundation::core_error::WeftonError;
use wefton_isolation_backends::runtime_owner_common::RuntimeCatalog;

struct Catalog;

#[rustfmt::skip]
impl RuntimeCatalog for Catalog {
    fn profiles(&self) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        fn convert(v: serde_json::Value) -> wefton_foundation::core_error::JsonValue {
            use wefton_foundation::core_error::JsonValue as J;
            match v {
                serde_json::Value::Null => J::Null,
                serde_json::Value::String(s) => J::String(s),
                serde_json::Value::Array(v) => J::Array(v.into_iter().map(convert).collect()),
                serde_json::Value::Object(v) => J::Object(v.into_iter().map(|(k, v)| (k, convert(v))).collect()),
                serde_json::Value::Bool(flag) => J::Bool(flag),
                serde_json::Value::Number(number) => J::Number(
                    number
                        .as_i64()
                        .map(wefton_foundation::core_error::JsonNumber::Signed)
                        .or_else(|| {
                            number
                                .as_u64()
                                .map(wefton_foundation::core_error::JsonNumber::Unsigned)
                        })
                        .unwrap_or(wefton_foundation::core_error::JsonNumber::Float(
                            number.as_f64().unwrap_or(f64::NAN),
                        )),
                ),
            }
        }
        let data: serde_json::Value = serde_json::from_str(include_str!("../../../../assets/runtimes/runtime_records.json")).unwrap();
        Ok(data["profiles"].as_array().unwrap().iter().cloned().map(convert).collect())
    }
}

/// Serializes the sandbox desktop tests end to end (re-entrant per
/// thread): the guest paths are fixed per sandbox, so the leftover scans
/// below assume no sibling desktop session runs at the same instant.
/// Each test holds one for its whole body; launches take their own
/// nesting acquire.
struct DesktopLock {
    dir: Option<PathBuf>,
}

thread_local! {
    static DESKTOP_LOCK_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl DesktopLock {
    fn acquire() -> Self {
        let depth = DESKTOP_LOCK_DEPTH.with(|held| held.get());
        if depth > 0 {
            DESKTOP_LOCK_DEPTH.with(|held| held.set(depth + 1));
            return Self { dir: None };
        }
        let dir = std::env::temp_dir().join("wefton-desktop-sandbox-lock");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    DESKTOP_LOCK_DEPTH.with(|held| held.set(1));
                    return Self { dir: Some(dir) };
                }
                Err(_) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for the sandbox desktop lock"
                    );
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

impl Drop for DesktopLock {
    fn drop(&mut self) {
        let depth = DESKTOP_LOCK_DEPTH.with(|held| held.get());
        if depth > 1 {
            DESKTOP_LOCK_DEPTH.with(|held| held.set(depth - 1));
            return;
        }
        DESKTOP_LOCK_DEPTH.with(|held| held.set(0));
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir(&dir);
        }
    }
}

/// The real-bwrap gate: skip (loudly) when the sandbox tooling is
/// missing, unless the run requires it. Names the missing piece, so a
/// remote host without it fails with its cause attached.
fn require_real_bwrap() -> bool {
    let mut missing: Vec<&str> = Vec::new();
    if !std::process::Command::new("/usr/bin/bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .status()
        .is_ok_and(|status| status.success())
    {
        missing.push("bubblewrap-userns");
    }
    for path in [
        "/usr/bin/python3",
        "/usr/bin/Xvfb",
        "/usr/bin/xwd",
        "/usr/bin/xauth",
    ] {
        if !Path::new(path).exists() {
            missing.push(path);
        }
    }
    if missing.is_empty() {
        return true;
    }
    let detail = missing.join(", ");
    assert!(
        !real_bwrap_required(),
        "real bubblewrap, python3 and the X binaries are required (missing: {detail})"
    );
    eprintln!("SKIP: real bubblewrap, python3 or the X binaries unavailable (missing: {detail})");
    false
}

/// Whether the run requires the real sandbox tooling (then a missing
/// piece fails instead of skipping).
fn real_bwrap_required() -> bool {
    std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1")
}

/// The freshly built `wefton` binary next to the test executable (the
/// whole-workspace gate builds it; a bare `-p` run may not have it), or a
/// loud skip — a failure when the run requires the real tooling.
fn require_wefton_binary() -> Option<PathBuf> {
    let binary = wefton_binary();
    if binary.is_none() {
        assert!(
            !real_bwrap_required(),
            "the wefton binary is required but not built next to the test executable"
        );
        eprintln!("SKIP: the wefton binary is not built next to the test executable");
    }
    binary
}

/// The engine's session helper must exist for CLI-driven tests (start
/// refuses without it), or a loud skip — a failure when required.
fn require_desktop_engine() -> bool {
    if !require_real_bwrap() {
        return false;
    }
    if !Path::new("/usr/bin/dbus-run-session").exists() {
        assert!(
            !real_bwrap_required(),
            "dbus-run-session is required for the desktop engine tests"
        );
        eprintln!("SKIP: /usr/bin/dbus-run-session is not installed");
        return false;
    }
    true
}

/// The freshly built `wefton` binary next to the test executable (the
/// whole-workspace gate builds it; a bare `-p` run may not have it).
fn wefton_binary() -> Option<PathBuf> {
    let mut dir = std::env::current_exe().ok()?;
    dir.pop();
    if dir.file_name().is_some_and(|name| name == "deps") {
        dir.pop();
    }
    let candidate = dir.join("wefton");
    candidate.is_file().then_some(candidate)
}

/// A desktop space on a shared network without Landlock scoping still runs
/// its session, but the display is masked with the refused marker, so the
/// worker refuses with the reason instead of running unisolated. Runs in a
/// child process: the force-off override is env, and this crate forbids
/// setting env in-process.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_refused_marker_without_landlock() {
    const MARKER: &str = "WEFTON_DESKTOP_REFUSED_CHILD";
    if !test_runtime_overrides_available() {
        eprintln!(
            "SKIP accept_refused_marker_without_landlock: rerun with --features test-runtime (the force-off override is compiled out otherwise)"
        );
        return;
    }
    if std::env::var_os(MARKER).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "desktop_sandbox_acceptance::accept_refused_marker_without_landlock",
                "--ignored",
                "--nocapture",
            ])
            .env(MARKER, "1")
            .env(FORCE_NO_LANDLOCK_ENV, "1")
            .output()
            .expect("re-exec the refused test with scoping forced off");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch(
        "refused",
        "desktop",
        NetworkMode::Full,
        LinuxNetworkControl::Full,
    );
    session.write_probe("probe.py", SHAPE_PROBE);
    let code = session.exec("refused-shape", vec!["/usr/bin/python3", "/work/probe.py"]);
    assert_eq!(code, 0, "shape probe: {}", session.read_probe());
    let found = session.read_probe();
    assert_eq!(found["enabled_marker"], Value::Null, "{found}");
    assert_eq!(found["refused_marker"], "ro", "{found}");
    assert_eq!(found["runtime_dir"], false, "{found}");
    assert_eq!(found["refused"], false, "{found}");
    session.close();
}

/// Acceptance 2 on a full network, where the Landlock wrap really runs:
/// the desktop session re-enters through the helper (the test binary owns
/// no dispatch, so the helper override points at the freshly built
/// `wefton` binary), and the host's live abstract canary is refused with
/// EACCES or EPERM — the kernel refused the connect. A host connection
/// verifies the canary before both worker sessions try it. Hostile display environment rides the
/// re-exec and must not leak in. Runs in a child process: the helper
/// override and the pollution are env, and this crate forbids setting env
/// in-process.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_landlock_scopes_abstract_sockets_on_full_network() {
    const MARKER: &str = "WEFTON_DESKTOP_LANDLOCK_CHILD";
    if !test_runtime_overrides_available() {
        eprintln!(
            "SKIP accept_landlock_scopes_abstract_sockets_on_full_network: rerun with --features test-runtime (the helper override is compiled out otherwise)"
        );
        return;
    }
    if std::env::var_os(MARKER).is_none() {
        if !require_real_bwrap() {
            return;
        }
        let Some(binary) = require_wefton_binary() else {
            return;
        };
        if !wefton_isolation_backends::desktop_launch::landlock_scoping_available() {
            eprintln!("SKIP: this kernel has no Landlock abstract-socket scoping");
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "desktop_sandbox_acceptance::accept_landlock_scopes_abstract_sockets_on_full_network",
                "--ignored",
                "--nocapture",
            ])
            .env(MARKER, "1")
            .env(TEST_SELF_EXECUTABLE_ENV, &binary)
            .env("DISPLAY", ":99")
            .env("WAYLAND_DISPLAY", "wayland-99")
            .env("XAUTHORITY", "/tmp/stolen-Xauthority")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/tmp/stolen-bus,guid=dead",
            )
            .env("XDG_RUNTIME_DIR", "/tmp/stolen-runtime")
            .output()
            .expect("re-exec the landlock test with the helper override");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    use std::os::linux::net::SocketAddrExt as _;
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    // A host service on an abstract socket: the backlog takes the connect,
    // so only the sandbox boundary can refuse the guest.
    let canary = format!("wefton-abstract-full-{}", std::process::id());
    let address = std::os::unix::net::SocketAddr::from_abstract_name(canary.as_bytes()).unwrap();
    let _host_service = std::os::unix::net::UnixListener::bind_addr(&address).unwrap();
    // Even a recorded plain variant is scoped on a shared network.
    let _control_connection = std::os::unix::net::UnixStream::connect_addr(&address).unwrap();
    let mut control = Session::launch(
        "landplain",
        "plain",
        NetworkMode::Full,
        LinuxNetworkControl::Full,
    );
    control.write_probe("probe.py", HOST_PROBE);
    let code = control.exec(
        "land-control",
        vec!["/usr/bin/python3", "/work/probe.py", canary.as_str()],
    );
    assert_eq!(code, 0, "control probe: {}", control.read_probe());
    let found = control.read_probe();
    assert_host_probe_unreachable(&found, &[libc::EACCES, libc::EPERM]);
    control.close();
    // The desktop variant must enforce the same boundary.
    let mut session = Session::launch(
        "landlock",
        "desktop",
        NetworkMode::Full,
        LinuxNetworkControl::Full,
    );
    session.write_probe("probe.py", HOST_PROBE);
    let code = session.exec(
        "land-probe",
        vec!["/usr/bin/python3", "/work/probe.py", canary.as_str()],
    );
    assert_eq!(code, 0, "landlock probe: {}", session.read_probe());
    let found = session.read_probe();
    assert_host_probe_unreachable(&found, &[libc::EACCES, libc::EPERM]);
    // The wrap ran on an enabled shape (not a refused one): the display
    // binaries stay visible under the wrap.
    session.write_probe("shape.py", SHAPE_PROBE);
    let code = session.exec("land-shape", vec!["/usr/bin/python3", "/work/shape.py"]);
    assert_eq!(code, 0, "landlock shape: {}", session.read_probe());
    let found = session.read_probe();
    assert_eq!(found["xvfb"], true, "{found}");
    assert_eq!(found["xwd"], true, "{found}");
    assert_eq!(found["xauth"], true, "{found}");
    assert_eq!(found["enabled_marker"], "ro", "{found}");
    assert_eq!(found["refused_marker"], Value::Null, "{found}");
    session.close();
    assert!(leaked_bare_xvfb().is_empty());
}

mod launch_shape_and_host_paths;
mod session_fixture;
mod worker_cli_status_end_isolation;

use launch_shape_and_host_paths::{HOST_PROBE, SHAPE_PROBE, assert_host_probe_unreachable};
use session_fixture::{
    Session, descends_from_own_bwrap, host_procs_with, kill9, leaked_bare_xvfb, leaked_worker_xvfb,
    live_pids_with, poll_empty, poll_gone, scratch_dir,
};
