//! ACCEPTANCE: a corrected wall clock neither makes the runner daemon read
//! as dead nor lets a second one start.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use crate::runner_autostart::{PROJECT, runner_running, seed_project, stop_by_decision, temp_root};
use std::time::Duration;
use wefton_state_ports::store::StorePort;

/// The wall clock of a running machine gets corrected: the daemon must still
/// read as running, no second one starts, and a stop reaches the first.
#[test]
fn a_clock_step_neither_loses_nor_doubles_the_daemon() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    stop_by_decision(dir);
    // The step is simulated in the looking command only; no clock is touched.
    let typed = |words: &[&str], step: &str| {
        let stdout = tempfile::tempfile().unwrap();
        let stderr = tempfile::tempfile().unwrap();
        let child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(words)
            .arg("--data-dir")
            .arg(dir)
            .env("WEFTON_RUNNER_AUTO_START", "1")
            .env("WEFTON_TEST_CLOCK_STEP_SECS", step)
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap())
            .spawn()
            .unwrap();
        // Wait for the command's exit event, leaving the detached daemon alone.
        let (status, expired) =
            crate::harness::ext::wait_for_command(child, Duration::from_secs(60));
        assert!(!expired, "{words:?} did not return");
        let read = |file| {
            String::from_utf8_lossy(&crate::harness::ext::command_output(file, 1 << 20))
                .into_owned()
        };
        (status, read(stdout), read(stderr))
    };
    let holder = || {
        crate::harness::review_loop::bind(&dir.join("projects").join(PROJECT))
            .get("runner-control", PROJECT)
            .unwrap()
            .and_then(|row| row.fields.get("holder_pid").cloned())
    };
    let start = ["runner", "start", "--project", PROJECT, "--daemon"];
    let (started, _, error) = typed(&start, "0");
    assert!(started.success(), "{error}");
    let begin = std::time::Instant::now();
    while !runner_running(dir) && begin.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(runner_running(dir), "detached daemon did not come up");
    let first = holder();
    for step in ["3", "-3", "28800", "-28800"] {
        let (_, status, _) = typed(&["runner", "status", "--project", PROJECT], step);
        assert!(
            status.contains("\"status\":\"running\"") && status.contains("\"alive\":true"),
            "step {step}: {status}"
        );
        // The second start must have seen the live holder under the start lock.
        let (duplicate, _, error) = typed(&start, step);
        assert!(
            !duplicate.success() && error.contains("runner_already_running"),
            "step {step}: {error}"
        );
        assert_eq!(holder(), first, "step {step}: a second daemon took over");
    }
    let (stopped, _, error) = typed(&["runner", "stop", "--project", PROJECT], "28800");
    assert!(stopped.success(), "{error}");
    let begin = std::time::Instant::now();
    while runner_running(dir) && begin.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(!runner_running(dir), "the stop did not reach the daemon");
}
