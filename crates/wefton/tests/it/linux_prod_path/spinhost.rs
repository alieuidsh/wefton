use super::*;
use crate::harness::spinhost::{CpuSample, ForeignProcesses, SAMPLE_TIME};
use std::process::Stdio;
use std::time::{Duration, Instant};
use wefton_process::test_guard::ChildGuard;

fn start(
    root: &Path,
    args: &[&str],
    log: &Path,
) -> (ChildGuard, wefton_testkit::testproc::NotedSpawn) {
    let output = fs::File::create(log).unwrap();
    let child = ChildGuard::spawn(
        crate::harness::ext::wefton_command()
            .args(args)
            .args(["--project", PROJECT, "--actor", "human:test", "--data-dir"])
            .arg(root)
            .env("HOME", root)
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output),
    )
    .unwrap();
    assert!(child.id() > 1);
    // The 100 ms finish poll races the orphan reaper's age gate: the note
    // travels with the guard and keeps the reaper from collecting it first.
    let noted = wefton_testkit::testproc::NotedSpawn::note_pid(child.id());
    (child, noted)
}

fn ready(child: &mut ChildGuard, log: &Path, mut probe: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !probe() {
        assert!(
            child.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "startup failed: {}",
            fs::read_to_string(log).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn finish(child: &mut ChildGuard, log: &Path) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "process did not finish: {}",
            fs::read_to_string(log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn real_iso_spinhost_quiet_turn_and_default_runner() {
    let executable = Path::new(env!("CARGO_BIN_EXE_wefton"));
    eprintln!(
        "spinhost session and runner executable: {}",
        executable.display()
    );
    let data = tempfile::tempdir_in(executable.parent().unwrap()).unwrap();
    let root = data.path().canonicalize().unwrap();
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let session_root = root.join("session");
    let daemon_root = root.join("daemon");
    for folder in [&session_root, &daemon_root] {
        let repo = folder.join("repo");
        fs::create_dir_all(&repo).unwrap();
        seed(folder, &repo, &bwrap, true);
    }
    let mut services = compose(&daemon_root);
    services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .delete("messages", MESSAGE, None)
        .unwrap();
    close(&mut services);

    let repo = session_root.join("repo");
    let mut hold = fs::File::create_new(repo.join("review-hold")).unwrap();
    std::io::Write::write_all(&mut hold, b"until-sampled").unwrap();
    hold.lock().unwrap();
    fs::write(repo.join("record-turns"), "").unwrap();
    let _pressure = ForeignProcesses::start();

    let daemon_log = root.join("daemon.log");
    let (mut daemon, _daemon_noted) = start(
        &daemon_root,
        &["runner", "start", "--daemon", "--no-restart"],
        &daemon_log,
    );
    let daemon_pid = daemon.id();
    ready(&mut daemon, &daemon_log, || {
        soak_common::holder_pid(&daemon_root, PROJECT) == Some(daemon_pid)
    });
    let session_log = root.join("session.log");
    let (mut session, _session_noted) = start(
        &session_root,
        &["session", "run", "--once", "--write", "--agent", AGENT],
        &session_log,
    );
    ready(&mut session, &session_log, || {
        fs::read_to_string(repo.join(TRACE))
            .is_ok_and(|trace| trace.contains("\"method\": \"turn/start\""))
    });
    // Observe several intervals: an earlier blocking wait must not hide a
    // thread that later starts spinning. The measured work is the number of
    // reads and scheduler events, not the host's elapsed-time CPU share.
    let (mut runner_reads, mut turn_reads) = (0, 0);
    let started = Instant::now();
    // Six complete five-second slices span three default runner intervals.
    // Keep the per-slice spin checks and charge twice the reads against
    // the minute budget. A full minute plus setup always hits the CI cap.
    for interval in 1..=6 {
        let runner = CpuSample::start(daemon_pid);
        let turn = CpuSample::start(session.id());
        let deadline = started + (SAMPLE_TIME / 12) * interval;
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        runner_reads += 2 * runner.finish("default idle runner").1;
        turn_reads += 2 * turn.finish("idle turn").1;
    }
    assert!(
        session.try_wait().unwrap().is_none(),
        "turn ended during the sample"
    );
    // The forked pressure children share this open file description.
    // Closing only our descriptor would leave the vendor blocked.
    hold.unlock().unwrap();

    std::thread::scope(|scope| {
        // This test is the direct parent. Reap as the stop command
        // confirms the daemon has gone, just like the normal launcher.
        let reaper = scope.spawn(|| finish(&mut daemon, &daemon_log));
        let stop = run_child(
            &daemon_root,
            [
                "runner",
                "stop",
                "--project",
                PROJECT,
                "--actor",
                "human:test",
                "--data-dir",
                daemon_root.to_str().unwrap(),
            ]
            .map(str::to_owned)
            .into(),
            30,
        );
        assert!(
            stop.status.success(),
            "{}",
            String::from_utf8_lossy(&stop.stderr)
        );
        reaper.join().unwrap();
    });
    let status = finish(&mut session, &session_log);
    assert!(
        status.success(),
        "{status}: {}",
        fs::read_to_string(session_log).unwrap()
    );
    // The same idle work took between 0.27 and 0.66 CPU seconds a minute on
    // one shared test host. The reads (3,400 and 6,000 today) hold the work
    // down, the time only stops a spin.
    assert!(
        runner_reads <= 5_000 && turn_reads <= 8_000,
        "reads per minute: runner {runner_reads} (5,000), turn {turn_reads} (8,000)"
    );
}
