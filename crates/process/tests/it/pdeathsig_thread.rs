//! PR_SET_PDEATHSIG follows the creating thread: a child the product arms
//! dies when that thread ends, even while the process lives. Turn-send
//! (`sessions/src/turn_dispatch.rs`, thread "turn-send") is such a short
//! thread — and stays safe only because no persistent child is ever made
//! on it: one-shot children are spawned and waited there, and the one
//! spawn of a persistent child there (the ACP effort restart) is refused
//! for the retained backends production Linux turns use
//! (`transports/src/acp_config.rs`, `ensure_restartable`). This test pins
//! the mechanism that decision rests on: the thread ends first, unwanting,
//! and the armed child dies.
#![cfg(target_os = "linux")]

use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};

/// The signal number the kernel delivers for PR_SET_PDEATHSIG here (Linux
/// SIGKILL, always 9): no libc in test scope, so it is spelled out.
const DEATH_SIGNAL: i32 = 9;

#[test]
fn an_armed_child_dies_when_its_creating_thread_ends_first() {
    // Spawn an armed `sleep` on a thread that exits at once without
    // waiting; the child's handle travels back to this thread.
    let (tx, rx) = std::sync::mpsc::channel();
    let spawner = std::thread::Builder::new()
        .name("short-spawner".into())
        .spawn(move || {
            let mut command = std::process::Command::new("/bin/sleep");
            command
                .arg("30")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            wefton_process::die_with_parent::arm(&mut command);
            let child = command.spawn().expect("sleep starts");
            tx.send(child).expect("the handle travels back");
            // The thread ends here, first: no wait for the child.
        })
        .unwrap();
    spawner.join().expect("the spawner thread joins");
    let mut child = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("the handle arrives");
    assert!(child.id() > 1, "a real child pid");
    // The death signal fires on thread exit: the child is gone within
    // seconds, killed by the kernel, never reaped twice.
    let end = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait().expect("the wait reads") {
            Some(status) => break Some(status),
            None if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(20));
            }
            None => break None,
        }
    };
    let Some(status) = status else {
        // The mechanism is absent on this kernel: end our own child, its
        // id checked, reap it, then fail loud — never leave it behind.
        assert!(child.id() > 1);
        let _ = child.kill();
        let _ = child.wait();
        panic!("an armed child outlived its creating thread");
    };
    assert_eq!(
        status.signal(),
        Some(DEATH_SIGNAL),
        "the kernel killed the orphaned child: {status}"
    );
}
