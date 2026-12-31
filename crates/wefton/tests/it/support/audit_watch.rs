//! Watch complete attempts on a private fixture's audit lock. Successful
//! owners write the lock token. A contended try_lock just closes the file,
//! then the store backs off before reopening it.
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_process::test_guard::ChildGuard;

pub struct AuditWatch(OwnedFd);

impl AuditWatch {
    pub fn new(data: &Path) -> Self {
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(
            &fd,
            data.join("audit.log.lock"),
            WatchFlags::OPEN | WatchFlags::MODIFY | WatchFlags::CLOSE_WRITE,
        )
        .expect("watch private audit lock");
        Self(fd)
    }

    pub fn wait(self, child: &mut ChildGuard, contended: bool, deadline: Instant) {
        let mut buf = [MaybeUninit::uninit(); 512];
        let mut events = inotify::Reader::new(self.0, &mut buf);
        let mut opened = false;
        let mut modified = false;
        let mut completed = 0;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("child exited before audit barrier: {status}");
            }
            assert!(
                Instant::now() < deadline,
                "audit barrier timeout after {completed} attempts"
            );
            match events.next() {
                Ok(event) => match event.events() {
                    ReadFlags::OPEN => {
                        opened = true;
                        modified = false;
                    }
                    ReadFlags::MODIFY => modified = true,
                    ReadFlags::CLOSE_WRITE => {
                        if opened {
                            assert_ne!(modified, contended, "unexpected audit lock ownership");
                            completed += 1;
                        }
                        opened = false;
                    }
                    flags => panic!("unexpected audit lock event: {flags:?}"),
                },
                Err(rustix::io::Errno::WOULDBLOCK) => {
                    // Two contended closes prove a retry. For wait, read_tail
                    // captures the head and read_since scans the first poll.
                    // Require the subsequent idle sleep as well.
                    if completed >= 2 && !opened && (contended || in_poll_sleep(child.id())) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("audit lock watch failed: {error}"),
            }
        }
    }
}

fn in_poll_sleep(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/wchan"))
        .is_ok_and(|name| name.trim().contains("nanosleep"))
}
