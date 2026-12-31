//! ACCEPTANCE:
use super::Duration;

pub(super) struct RuntimeGroup {
    pub(super) child: std::process::Child,
    exited: bool,
}

impl RuntimeGroup {
    pub(super) fn new(child: std::process::Child) -> Self {
        Self {
            child,
            exited: false,
        }
    }

    pub(super) fn observed_exit(&mut self, descendant: u32, timeout: Duration) -> bool {
        let end = std::time::Instant::now() + timeout;
        let path = format!("/proc/{descendant}/stat");
        loop {
            let root_gone = self.child.try_wait().unwrap().is_some();
            let child_gone = match std::fs::read_to_string(&path) {
                Ok(stat) => matches!(
                    stat.rsplit_once(')')
                        .and_then(|(_, r)| r.split_whitespace().next()),
                    Some("Z" | "X")
                ),
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
            if root_gone && child_gone {
                self.exited = true;
                return true;
            }
            if std::time::Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for RuntimeGroup {
    fn drop(&mut self) {
        if !self.exited {
            if let Some(pid) = rustix::process::Pid::from_raw(self.child.id() as i32) {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            let _ = self.child.wait();
        }
    }
}

#[test]
fn pmg17_stop_descendant() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    let mut group = RuntimeGroup::new(
        Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let mut survivor = Command::new("/bin/sleep")
        .arg("30")
        .process_group(group.child.id() as i32)
        .spawn()
        .unwrap();
    group.child.kill().unwrap();
    let observed = group.observed_exit(survivor.id(), Duration::from_millis(10));
    drop(group);
    let _ = survivor.kill();
    survivor.wait().unwrap();
    assert!(
        !observed,
        "root-only cleanup passed the installed stop assertion"
    );
}
