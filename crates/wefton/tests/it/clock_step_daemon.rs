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
        let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(words)
            .arg("--data-dir")
            .arg(dir)
            .env("WEFTON_RUNNER_AUTO_START", "1")
            .env("WEFTON_TEST_CLOCK_STEP_SECS", step)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // The 200 ms poll below outlasts the orphan reaper's age gate: only
        // the note keeps the reaper from collecting the exited child first.
        let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
        let begin = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(
                begin.elapsed() < Duration::from_secs(60),
                "{words:?} did not return"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned()
    };
    let holder = || {
        crate::harness::review_loop::bind(&dir.join("projects").join(PROJECT))
            .get("runner-control", PROJECT)
            .unwrap()
            .and_then(|row| row.fields.get("holder_pid").cloned())
    };
    typed(&["runner", "start", "--project", PROJECT, "--daemon"], "0");
    let begin = std::time::Instant::now();
    while !runner_running(dir) && begin.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(runner_running(dir), "detached daemon did not come up");
    let first = holder();
    for step in ["3", "-3", "28800", "-28800"] {
        let status = typed(&["runner", "status", "--project", PROJECT], step);
        assert!(
            status.contains("\"status\":\"running\"") && status.contains("\"alive\":true"),
            "step {step}: {status}"
        );
        typed(&["runner", "start", "--project", PROJECT, "--daemon"], step);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(holder(), first, "step {step}: a second daemon took over");
    }
    typed(&["runner", "stop", "--project", PROJECT], "28800");
    let begin = std::time::Instant::now();
    while runner_running(dir) && begin.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(!runner_running(dir), "the stop did not reach the daemon");
}
