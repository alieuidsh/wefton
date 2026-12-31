//! The check side of a systemd scope. A check's scope is held by a small
//! shell that starts the check as its child and writes the kernel facts of
//! its own cgroup to a pipe before and after the check. With OOMPolicy=continue
//! only this counter proves a memory kill. Match the exact unit of the check.
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use wefton_execution_ports::isolation_backend::CheckScopeFacts;
use wefton_process::scope_unit::{self, UnitEnd};

/// Most bytes ever read from the channel: two short lines are expected.
const MAX_FACTS_BYTES: usize = 16 * 1024;

/// The holder's own way back: a pipe whose write end stays with this
/// process. The holder opens it by path, so the check never inherits it.
pub struct FactsChannel {
    read: std::fs::File,
    write: OwnedFd,
    text: Vec<u8>,
}

impl FactsChannel {
    #[allow(unsafe_code)]
    pub fn new() -> io::Result<Self> {
        let mut fds = [0_i32; 2];
        // SAFETY: fds has room for the two descriptors pipe2 returns.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both descriptors were just returned and are owned here.
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        // SAFETY: fcntl changes only the status flags of our own read end.
        if unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            read: read.into(),
            write,
            text: Vec::new(),
        })
    }

    pub fn path(&self) -> String {
        format!("/proc/{}/fd/{}", std::process::id(), self.write.as_raw_fd())
    }

    /// The facts written before the check and after it, as far as they
    /// have arrived. Only complete lines count.
    pub fn read(&mut self) -> (Option<CheckScopeFacts>, Option<CheckScopeFacts>) {
        let mut chunk = [0_u8; 1024];
        while self.text.len() < MAX_FACTS_BYTES {
            match self.read.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => self.text.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        parse(&String::from_utf8_lossy(&self.text))
    }
}

fn parse(text: &str) -> (Option<CheckScopeFacts>, Option<CheckScopeFacts>) {
    let (mut start, mut end) = (None, None);
    for line in text
        .split_inclusive('\n')
        .filter_map(|line| line.strip_suffix('\n'))
    {
        let mut words = line.split(' ');
        let kind = words.next();
        let mut facts = CheckScopeFacts::default();
        for (key, value) in words.filter_map(|word| word.split_once('=')) {
            if key == "cgroup" {
                facts.cgroup = Some(value.into());
                continue;
            }
            let slot = match key {
                "memory.max" => &mut facts.memory_max,
                "memory.current" => &mut facts.memory_current,
                "memory.peak" => &mut facts.memory_peak,
                "pids.max" => &mut facts.pids_max,
                "pids.current" => &mut facts.pids_current,
                "pids.peak" => &mut facts.pids_peak,
                "oom_kill" => &mut facts.oom_kill,
                "pids_max_events" => &mut facts.pids_max_events,
                "cpu_usec" => &mut facts.cpu_used_usec,
                "cpu_quota" => &mut facts.cpu_quota,
                "cpu_period" => &mut facts.cpu_period,
                "cpu_weight" => &mut facts.cpu_weight,
                _ => continue,
            };
            // `max` and `-` are no number: not capped, or not readable.
            *slot = value.parse().ok();
        }
        match kind {
            Some("start") => start = Some(facts),
            Some("end") => end = Some(facts),
            _ => {}
        }
    }
    (start, end)
}

/// The unit of one check launch. A failed unit is cleared on every way out:
/// by [`CheckUnit::settle`], or when this is dropped.
pub struct CheckUnit {
    scoped: String,
    cleared: bool,
}

impl CheckUnit {
    pub fn new(unit: &str) -> Self {
        Self {
            scoped: format!("{unit}.scope"),
            cleared: false,
        }
    }

    /// Match the kernel facts to this exact check scope.
    pub fn owns(&self, facts: &CheckScopeFacts) -> bool {
        facts.cgroup.as_deref().is_some_and(|path| {
            path.starts_with("/sys/fs/cgroup")
                && path.file_name().and_then(|s| s.to_str()) == Some(self.scoped.as_str())
        })
    }

    /// The holder ended by itself: its scope cannot have failed.
    pub fn ended(&mut self) {
        self.cleared = true;
    }

    /// Wait briefly for the manager to see the empty scope, read why it
    /// ended, and clear it. True only for a memory breach.
    pub fn settle(&mut self) -> bool {
        self.cleared = true;
        scope_unit::settle(&self.scoped) == UnitEnd::MemoryKill
    }
}

impl Drop for CheckUnit {
    fn drop(&mut self) {
        if !self.cleared {
            scope_unit::reset_failed(&self.scoped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn facts_lines_parse_and_partial_lines_do_not_count() {
        let (start, end) = parse(
            "start cgroup=/sys/fs/cgroup/a.scope memory.max=10 cpu_quota=max oom_kill=0\n\
             end cgroup=/sys/fs/cgroup/a.scope memory.max=10 oom_kill=",
        );
        let start = start.expect("start line");
        assert_eq!(start.memory_max, Some(10));
        assert_eq!(start.cpu_quota, None);
        assert_eq!(start.oom_kill, Some(0));
        assert!(end.is_none(), "an unfinished line is not a fact");
    }
}
