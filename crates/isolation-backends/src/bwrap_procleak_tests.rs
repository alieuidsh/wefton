use super::*;
use std::os::unix::process::CommandExt;
use std::time::Instant;

fn assert_dead(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(Instant::now() < deadline, "pid {pid} survived");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn stop_kills_forked_grandchild() {
    let dir = std::env::temp_dir().join(format!("wefton-bwrap-procleak-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!(
        "sleep 3600 & echo $! > '{}'; echo $$ > '{}'; wait",
        dir.join("grandchild").display(),
        dir.join("root").display()
    );
    let child = Command::new("sh")
        .args(["-c", &script])
        .process_group(0)
        .spawn()
        .unwrap();
    let mut child = BwrapChild {
        child: wefton_process::reap::Waited::of_new(child),
        stdout: None,
        stderr: None,
        exited: std::cell::Cell::new(false),
        left: None,
        fail_next_kill: std::cell::Cell::new(false),
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    // Both pid files: the shell writes `root` after `grandchild`, and a
    // stop between the two left `root` missing and the folder behind.
    while !dir.join("grandchild").exists() || !dir.join("root").exists() {
        assert!(Instant::now() < deadline, "grandchild never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    child.stop().unwrap();
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stop_after_reaped_root_is_idempotent() {
    let child = Command::new("sh")
        .args(["-c", "exit 0"])
        .process_group(0)
        .spawn()
        .unwrap();
    let mut child = BwrapChild {
        child: wefton_process::reap::Waited::of_new(child),
        stdout: None,
        stderr: None,
        exited: std::cell::Cell::new(false),
        left: None,
        fail_next_kill: std::cell::Cell::new(false),
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "root never exited");
        std::thread::sleep(Duration::from_millis(10));
    }
    child.stop().unwrap();
    child.stop().unwrap();
}
