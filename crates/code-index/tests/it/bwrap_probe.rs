//! Shared precondition for G15's real_iso_ tests in the Linux REAL-BWRAP job.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wefton_process::test_guard::ChildGuard;

pub(crate) fn available() -> bool {
    match probe() {
        Ok(()) => true,
        Err(reason) => {
            if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
                panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but {reason}");
            }
            eprintln!("SKIP code-index real bubblewrap: {reason}");
            false
        }
    }
}

fn probe() -> Result<(), String> {
    let mut command = Command::new("/usr/bin/bwrap");
    command
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--unshare-net",
            "--unshare-ipc",
            "--unshare-uts",
            "--ro-bind",
            "/",
            "/",
            "--",
            "/bin/true",
        ])
        .stderr(Stdio::piped());
    let mut child = match ChildGuard::spawn(&mut command) {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("/usr/bin/bwrap unavailable: {e}"));
        }
        Err(e) => panic!("bwrap namespace probe could not start: {e}"),
    };
    let start = Instant::now();
    loop {
        match child.try_wait().expect("wait for bwrap namespace probe") {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                let output = child.wait_with_output().expect("read bwrap diagnostic");
                let stderr = String::from_utf8_lossy(&output.stderr);
                let detail = stderr.trim();
                // Match bwrap_launch's namespace errors and the ENOSPC diagnostic
                // from nesting inside --disable-userns. Other setup errors must fail.
                assert!(
                    detail.contains("kernel does not allow non-privileged user namespaces")
                        || detail.contains("kernel does not support user namespaces")
                        || detail.contains("bwrap: unshare failed: Operation not permitted")
                        || detail.contains("bwrap: Creating new namespace failed:"),
                    "unexpected bwrap probe failure ({status}): {detail}"
                );
                return Err(format!("bwrap namespaces unavailable ({status}): {detail}"));
            }
            None if start.elapsed() >= Duration::from_secs(60) => {
                panic!("bwrap namespace probe timed out after 60 s");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}
