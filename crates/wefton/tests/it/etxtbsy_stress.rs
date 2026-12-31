#![cfg(target_os = "linux")]

use std::sync::{
    Arc, Barrier,
    atomic::{AtomicU64, Ordering},
};

const WRITER_ROUNDS: u64 = 20;
const FORKERS: usize = 4;
const FORKER_SPAWNS: u64 = 40;

#[test]
fn single_writer_spawn_survives_fork_storm() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("storm-fixture");
    wefton_testkit::exec_fixture::write_executable(&fixture, b"#!/bin/sh\necho ready\n", 0o755)
        .unwrap();
    let barrier = Arc::new(Barrier::new(1 + FORKERS));
    let completed = Arc::new(AtomicU64::new(0));
    let padding = "x".repeat(64 * 1024);
    std::thread::scope(|scope| {
        {
            let barrier = barrier.clone();
            let completed = completed.clone();
            let fixture = fixture.clone();
            let padding = padding.clone();
            scope.spawn(move || {
                barrier.wait();
                for round in 0..WRITER_ROUNDS {
                    let body = format!("#!/bin/sh\necho round-{round}\n# {padding}\n");
                    wefton_testkit::exec_fixture::write_executable(
                        &fixture,
                        body.as_bytes(),
                        0o755,
                    )
                    .unwrap();
                    let mut command = wefton_testkit::command_from(&fixture);
                    let output = wefton_testkit::exec_fixture::output_retry(&mut command).unwrap();
                    assert!(output.status.success());
                    assert!(!output.stdout.is_empty());
                }
                completed.fetch_add(1, Ordering::SeqCst);
            });
        }
        for _ in 0..FORKERS {
            let barrier = barrier.clone();
            scope.spawn(move || {
                barrier.wait();
                for _ in 0..FORKER_SPAWNS {
                    assert!(
                        std::process::Command::new("/bin/true")
                            .status()
                            .unwrap()
                            .success()
                    );
                }
            });
        }
    });
    assert_eq!(completed.load(Ordering::SeqCst), 1);
}

#[test]
fn forked_child_write_fd_blocks_exec_until_exit() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("held-fixture");
    wefton_testkit::exec_fixture::write_executable(&fixture, b"#!/bin/sh\necho held-ok\n", 0o755)
        .unwrap();
    let holder = std::fs::OpenOptions::new()
        .write(true)
        .open(&fixture)
        .unwrap();
    let mut sleeper = std::process::Command::new("/bin/sleep")
        .arg("30")
        .stdout(std::process::Stdio::from(holder))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let busy = wefton_testkit::command_from(&fixture).output().unwrap_err();
    assert!(wefton_testkit::exec_fixture::is_text_file_busy(&busy));
    sleeper.kill().unwrap();
    let status = sleeper.wait().unwrap();
    assert!(!status.success());
    let mut command = wefton_testkit::command_from(&fixture);
    let output = wefton_testkit::exec_fixture::output_retry(&mut command).unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"held-ok\n");
}

#[test]
fn helper_republish_unblocks_exec_while_old_holder_lives() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("republished-fixture");
    wefton_testkit::exec_fixture::write_executable(&fixture, b"#!/bin/sh\necho old\n", 0o755)
        .unwrap();
    let holder = std::fs::OpenOptions::new()
        .write(true)
        .open(&fixture)
        .unwrap();
    let mut sleeper = std::process::Command::new("/bin/sleep")
        .arg("30")
        .stdout(std::process::Stdio::from(holder))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wefton_testkit::exec_fixture::write_executable(&fixture, b"#!/bin/sh\necho new\n", 0o755)
        .unwrap();
    let output = wefton_testkit::command_from(&fixture).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"new\n");
    sleeper.kill().unwrap();
    let _ = sleeper.wait();
}
