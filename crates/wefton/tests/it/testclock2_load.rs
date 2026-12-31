//! Run the named scenarios repeatedly beside a busy machine.
//!
//! Each test keeps twice as many threads spinning as there are CPUs, for
//! minutes. Beside other tests that starves them and makes them fail by time,
//! so these are no part of the `real_iso_` set: run them alone and by name,
//! `cargo nextest run -p wefton --features test-runtime --run-ignored all -E 'test(load_proof_)'`.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Pressure {
    stop: Arc<AtomicBool>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl Pressure {
    fn start() -> Self {
        let cpus = std::thread::available_parallelism().unwrap().get();
        let mut pressure = Self {
            stop: Arc::new(AtomicBool::new(false)),
            workers: Vec::with_capacity(2 * cpus),
        };
        let started = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 * cpus {
            let stop = Arc::clone(&pressure.stop);
            let started = Arc::clone(&started);
            pressure.workers.push(std::thread::spawn(move || {
                started.fetch_add(1, Ordering::Relaxed);
                while !stop.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            }));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while started.load(Ordering::Relaxed) != pressure.workers.len() {
            assert!(
                std::time::Instant::now() < deadline,
                "load workers did not start"
            );
            std::thread::yield_now();
        }
        eprintln!(
            "TESTCLOCK2 load: {} workers for {cpus} available CPUs",
            pressure.workers.len()
        );
        pressure
    }
}

impl Drop for Pressure {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn run_once(executable: &std::path::Path, name: &str) {
    use std::io::{Read, Seek};
    use std::process::Stdio;

    let mut output = tempfile::tempfile().unwrap();
    let mut command = wefton_testkit::command_from(executable);
    command
        .args([name, "--exact", "--test-threads=1"])
        .stdin(Stdio::null())
        .stdout(output.try_clone().unwrap())
        .stderr(output.try_clone().unwrap());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap();
    assert!(child.id() > 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1_200);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{name} did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    output.rewind().unwrap();
    let mut bytes = Vec::new();
    output.take(1_048_577).read_to_end(&mut bytes).unwrap();
    assert!(bytes.len() <= 1_048_576, "{name} produced too much output");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        status.success() && text.contains("test result: ok. 1 passed;"),
        "{name} did not pass exactly once ({status}): {text}"
    );
}

#[test]
#[ignore = "explicit long-running TESTCLOCK2 load proof"]
fn load_proof_testclock2_under_load() {
    eprintln!("TESTCLOCK2 program: {}", env!("CARGO_BIN_EXE_wefton"));
    assert!(
        wefton_process::runner_unit::is_available(),
        "a user manager is required"
    );
    assert!(
        std::env::var_os("WEFTON_PI_ARCHIVE")
            .is_some_and(|path| std::path::Path::new(&path).is_file()),
        "the reviewed pi archive is required"
    );
    let cases = [
        "retention_real_fs::reply_evidence_retention_inventories_ten_thousand",
        "real_iso_redteam::real_iso_redteam_u1_real_scopes_bound_two_agents",
        "real_iso_stayup::real_iso_r3_stop_during_person_start_stays_stopped",
        "linux_prod_path::rehearsal::review_waits::real_iso_rvz_question_then_yes",
        "runner_autostart::real_iso_queuing_commands_restart_an_idle_exited_runner",
        "pi_real_turn::real_iso_pi_fetch_admits_the_reviewed_archive",
        "linux_prod_path::rehearsal::real_iso_rehearsal_of_a_run_in_both_directions",
        "linux_prod_path::retry_effect::real_iso_retry_reviewer_stops",
        "real_iso_stayup::real_iso_r3_start_while_runner_ending_leaves_a_runner",
        "linux_prod_path::spinhost::real_iso_spinhost_quiet_turn_and_default_runner",
    ];
    let executable = std::env::current_exe().unwrap();
    run_once(
        &executable,
        "harness::spinhost::spinhost_detects_an_unblocked_cpu_thread",
    );
    eprintln!("TESTCLOCK2 planted-spin detector passed");
    let _pressure = Pressure::start();
    let failures = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for name in cases {
            let executable = &executable;
            handles.push((
                name,
                scope.spawn(move || {
                    for pass in 1..=5 {
                        eprintln!("TESTCLOCK2 {name}: starting {pass}/5");
                        run_once(executable, name);
                        eprintln!("TESTCLOCK2 {name}: passed {pass}/5");
                    }
                }),
            ));
        }
        let mut failures = Vec::new();
        for (name, handle) in handles {
            if handle.join().is_err() {
                eprintln!("TESTCLOCK2 {name}: failed");
                failures.push(name);
            }
        }
        failures
    });
    assert!(failures.is_empty(), "load cases failed: {failures:?}");
}

#[test]
#[ignore = "explicit long-running TESTCLOCK2 pi load proof"]
fn load_proof_testclock2_pi_under_load() {
    eprintln!("TESTCLOCK2 program: {}", env!("CARGO_BIN_EXE_wefton"));
    assert!(wefton_process::runner_unit::is_available());
    assert!(
        std::env::var_os("WEFTON_PI_ARCHIVE")
            .is_some_and(|path| std::path::Path::new(&path).is_file()),
        "the reviewed pi archive is required"
    );
    let executable = std::env::current_exe().unwrap();
    let _pressure = Pressure::start();
    let name = "pi_real_turn::real_iso_pi_fetch_admits_the_reviewed_archive";
    for pass in 1..=30 {
        eprintln!("TESTCLOCK2 {name}: starting {pass}/30");
        run_once(&executable, name);
        eprintln!("TESTCLOCK2 {name}: passed {pass}/30");
    }
}
