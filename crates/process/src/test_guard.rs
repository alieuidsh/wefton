use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

pub const MARKER_ENV: &str = "WEFTON_P0_MARKER";

static LIVE: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

fn live() -> &'static Mutex<HashSet<u32>> {
    LIVE.get_or_init(|| Mutex::new(HashSet::new()))
}

static MARKER: OnceLock<String> = OnceLock::new();

fn child_marker() -> &'static str {
    MARKER.get_or_init(|| {
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("p0-{pid}-{nanos}")
    })
}

#[allow(unsafe_code)]
pub fn marker_value() -> &'static str {
    static EXPORT: std::sync::Once = std::sync::Once::new();
    let marker = child_marker();
    EXPORT.call_once(|| {
        // SAFETY: the value is fixed once per process; every caller sets the
        unsafe {
            std::env::set_var(MARKER_ENV, marker);
        }
    });
    marker
}

pub fn init_marker() -> &'static str {
    marker_value()
}

fn track(pid: u32) {
    if let Ok(mut set) = live().lock() {
        set.insert(pid);
    }
}

fn untrack(pid: u32) {
    if let Ok(mut set) = live().lock() {
        set.remove(&pid);
    }
}

pub struct ChildGuard(pub crate::reap::Waited);

impl ChildGuard {
    pub fn spawn(cmd: &mut std::process::Command) -> std::io::Result<Self> {
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        cmd.env(MARKER_ENV, child_marker());
        let mut tracked = live().lock().unwrap_or_else(|poison| poison.into_inner());
        let child = crate::process_group::spawn_grouped(cmd)?;
        #[cfg(windows)]
        assign_to_job(child.id_for_words());
        tracked.insert(child.id_for_words());
        Ok(Self(child))
    }

    pub fn wrap(child: std::process::Child) -> Self {
        track(child.id());
        Self(crate::reap::Waited::of_new(child))
    }

    pub fn id(&self) -> u32 {
        self.0.id_for_words()
    }

    /// Stands before [`std::process::Child::wait`]: the group ends before
    /// the root is reaped ([`crate::reap`]). An end that is not proven
    /// comes back from [`Self::wait_group`].
    pub fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.wait_group().map(|reaped| reaped.status)
    }

    pub fn wait_group(&mut self) -> std::io::Result<crate::reap::Reaped> {
        crate::reap::wait_group(&mut self.0, crate::reap::GROUP_END_LIMIT)
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        crate::reap::try_wait_group(&mut self.0, crate::reap::GROUP_END_LIMIT)
            .map(|reaped| reaped.map(|reaped| reaped.status))
    }

    pub fn wait_with_output(&mut self) -> std::io::Result<std::process::Output> {
        use std::io::Read as _;

        let stdout_handle = self.0.take_stdout().map(|mut out| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = out.read_to_end(&mut bytes);
                bytes
            })
        });
        let stderr_handle = self.0.take_stderr().map(|mut err| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = err.read_to_end(&mut bytes);
                bytes
            })
        });
        let status = self.wait()?;
        let stdout = stdout_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    }
}

impl std::ops::Deref for ChildGuard {
    type Target = crate::reap::Waited;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let pid = self.0.id_for_words();
        crate::kill_tree::kill_tree(Some(&mut self.0), true);
        let _ = self.wait();
        untrack(pid);
    }
}

#[cfg(windows)]
mod job {
    use std::sync::OnceLock;

    static JOB: OnceLock<isize> = OnceLock::new();

    pub fn handle() -> Option<windows::Win32::Foundation::HANDLE> {
        JOB.get()
            .map(|raw| windows::Win32::Foundation::HANDLE(*raw as *mut std::ffi::c_void))
    }

    #[allow(unsafe_code)]
    pub fn ensure() {
        JOB.get_or_init(|| {
            use windows::Win32::System::JobObjects::{
                CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS, SetInformationJobObject,
            };
            use windows::core::PCWSTR;
            // SAFETY: null attributes and name; the handle lives for the
            let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
                .unwrap_or(windows::Win32::Foundation::HANDLE::default());
            if handle.is_invalid() {
                return handle.0 as isize;
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: owned job handle; `JOBOBJECTINFOCLASS(9)` is
            let _ = unsafe {
                SetInformationJobObject(
                    handle,
                    JOBOBJECTINFOCLASS(9),
                    std::ptr::addr_of!(limits).cast::<std::ffi::c_void>(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            handle.0 as isize
        });
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn assign_to_job(pid: u32) {
    job::ensure();
    let Some(handle) = job::handle() else {
        return;
    };
    if handle.is_invalid() {
        return;
    }
    unsafe {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        // SAFETY: `pid` is our live just-spawned child; the opened handle is
        if let Ok(process) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) {
            let _ = AssignProcessToJobObject(handle, process);
            let _ = CloseHandle(process);
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
fn leftover_message(pids: &[u32]) -> String {
    let mut message = String::from("leftover test children:");
    for pid in pids {
        message.push_str(&format!("\n pid {pid}"));
    }
    message
}

#[cfg(target_os = "linux")]
mod linux_scan {
    use std::collections::{HashMap, HashSet};

    fn read_bytes(path: &str) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    fn environ_has_marker(pid: u32, marker: &str) -> bool {
        let path = format!("/proc/{pid}/environ");
        let Some(bytes) = read_bytes(&path) else {
            return false;
        };
        let needle = format!("{}={marker}", super::MARKER_ENV);
        bytes
            .split(|b| *b == 0)
            .any(|entry| entry == needle.as_bytes())
    }

    pub fn environ_has_entry(pid: u32, entry: &str) -> bool {
        let path = format!("/proc/{pid}/environ");
        let Some(bytes) = read_bytes(&path) else {
            return false;
        };
        bytes.split(|b| *b == 0).any(|e| e == entry.as_bytes())
    }

    fn parent_group_start(pid: u32) -> Option<(u32, u32, u64)> {
        let path = format!("/proc/{pid}/stat");
        let text = std::fs::read_to_string(path).ok()?;
        let (_, rest) = text.rsplit_once(") ")?;
        let mut fields = rest.split_whitespace().skip(1);
        let ppid = fields.next()?.parse().ok()?;
        let pgid = fields.next()?.parse().ok()?;
        let start = fields.nth(16)?.parse().ok()?;
        Some((ppid, pgid, start))
    }

    fn all_pids() -> Vec<u32> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return out;
        };
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && let Ok(pid) = name.parse::<u32>()
            {
                out.push(pid);
            }
        }
        out
    }

    pub fn marked_leftovers(
        marker: &str,
        live: &HashSet<u32>,
    ) -> Vec<crate::proc_ref::Signallable> {
        let me = std::process::id();
        let pids = all_pids();
        let mut relations = HashMap::new();
        let mut starts = HashMap::new();
        for pid in &pids {
            if let Some((parent, group, start)) = parent_group_start(*pid) {
                relations.insert(*pid, (parent, group));
                starts.insert(*pid, start);
            }
        }
        let mut out = Vec::new();
        for pid in pids {
            if pid == me {
                continue;
            }
            if !environ_has_marker(pid, marker) {
                continue;
            }
            let mut cursor = Some(pid);
            let mut sheltered = false;
            while let Some(current) = cursor {
                let relation = relations.get(&current);
                if live.contains(&current)
                    || relation.is_some_and(|(_, group)| live.contains(group))
                {
                    sheltered = true;
                    break;
                }
                cursor = relation.map(|(parent, _)| *parent);
            }
            if sheltered {
                continue;
            }
            // Adopt under the scanned start: a number that died or
            // recycled since the scan is dropped, never signalled.
            if let Some(start) = starts.get(&pid).copied()
                && let Some(pinned) = crate::proc_ref::Signallable::adopt_recorded(pid, start)
            {
                out.push(pinned);
            }
        }
        out.sort_unstable();
        out
    }

    pub fn kill_all(leftovers: &[crate::proc_ref::Signallable]) {
        for target in leftovers {
            target.signal(rustix::process::Signal::KILL);
        }
    }
}

#[cfg(target_os = "linux")]
fn marked_leftovers(marker: &str) -> Vec<crate::proc_ref::Signallable> {
    let tracked = live().lock().unwrap_or_else(|poison| poison.into_inner());
    linux_scan::marked_leftovers(marker, &tracked)
}

#[cfg(target_os = "linux")]
pub fn assert_no_leftover_children() {
    let Some(marker) = MARKER.get().cloned() else {
        return;
    };
    let mut leftovers = marked_leftovers(&marker);
    if !leftovers.is_empty() {
        std::thread::sleep(std::time::Duration::from_secs(5));
        leftovers = marked_leftovers(&marker);
    }
    if leftovers.is_empty() {
        return;
    }
    linux_scan::kill_all(&leftovers);
    let pids: Vec<u32> = leftovers.iter().map(|target| target.pid()).collect();
    panic!("{}", leftover_message(&pids));
}

#[cfg(target_os = "linux")]
pub fn kill_marked_with_env(entry: &str) -> usize {
    let Some(marker) = MARKER.get().cloned() else {
        return 0;
    };
    let leftovers: Vec<crate::proc_ref::Signallable> = marked_leftovers(&marker)
        .into_iter()
        .filter(|target| linux_scan::environ_has_entry(target.pid(), entry))
        .collect();
    let count = leftovers.len();
    linux_scan::kill_all(&leftovers);
    count
}

#[cfg(not(target_os = "linux"))]
pub fn kill_marked_with_env(_entry: &str) -> usize {
    0
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn assert_no_leftover_children() {
    let _ = MARKER.get().cloned().unwrap_or_default();
    job::ensure();
    let Some(handle) = job::handle() else {
        return;
    };
    if handle.is_invalid() {
        return;
    }
    unsafe {
        use windows::Win32::System::JobObjects::{JOBOBJECTINFOCLASS, QueryInformationJobObject};
        let mut buffer = vec![0usize; 512 + 2];
        let ok = QueryInformationJobObject(
            Some(handle),
            JOBOBJECTINFOCLASS(3),
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(buffer.as_slice()) as u32,
            None,
        );
        if ok.is_err() {
            return;
        }
        let counts = buffer.as_ptr().cast::<u32>();
        let (assigned, listed) = ((*counts), (*counts.add(1)));
        if assigned != listed || listed as usize > 512 {
            return;
        }
        let pids = counts.add(2).cast::<usize>();
        let live_now = live().lock().map(|set| set.clone()).unwrap_or_default();
        let mut leftovers = Vec::new();
        for i in 0..listed as usize {
            let Ok(pid) = u32::try_from(*pids.add(i)) else {
                continue;
            };
            if live_now.contains(&pid) {
                continue;
            }
            leftovers.push(pid);
        }
        if leftovers.is_empty() {
            return;
        }
        for &pid in &leftovers {
            use windows::Win32::Foundation::CloseHandle;
            use windows::Win32::System::Threading::{
                OpenProcess, PROCESS_TERMINATE, TerminateProcess,
            };
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(process, 1);
                let _ = CloseHandle(process);
            }
        }
        panic!("{}", leftover_message(&leftovers));
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn assert_no_leftover_children() {}

#[cfg(test)]
mod tests {
    #[test]
    fn zzz_p0_zero_children() {
        super::assert_no_leftover_children();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn leftover_diagnostics_hide_arguments() {
        const PROBE: &str = "WEFTON_P0_DIAGNOSTICS_PROBE";
        const DUMMY_ARG: &str = "p03-synthetic-private-argument";
        const TEST: &str = "test_guard::tests::leftover_diagnostics_hide_arguments";
        if std::env::var_os(PROBE).is_some() {
            use std::io::Read as _;
            use std::os::{fd::OwnedFd, unix::net::UnixStream};

            let (mut ready, signal) = UnixStream::pair().unwrap();
            ready
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args(["-c", "printf r && read -r line", "fixture", DUMMY_ARG])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::from(OwnedFd::from(signal)));
            let fixture = super::ChildGuard::spawn(&mut command).unwrap();
            drop(command);
            let mut byte = [0];
            ready
                .read_exact(&mut byte)
                .expect("fixture readiness signal missing");
            assert_eq!(byte, *b"r");
            super::untrack(fixture.id());
            super::assert_no_leftover_children();
            return;
        }

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(PROBE, "1")
            .env_remove(super::MARKER_ENV)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(101));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            !stderr.contains(DUMMY_ARG),
            "harness exposed a fixture argument"
        );
        assert!(stderr.contains("leftover test children:"));
        assert!(stderr.lines().any(|line| {
            line.strip_prefix(" pid ")
                .is_some_and(|pid| pid.parse::<u32>().is_ok())
        }));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn panic_mid_run_reaps_guard_child() {
        let mut cmd = std::process::Command::new("/bin/sleep");
        cmd.arg("30");
        let guard = super::ChildGuard::spawn(&mut cmd).unwrap();
        let pid = guard.id();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _owned = guard;
            panic!("boom");
        }));
        assert!(result.is_err(), "the probe panic was caught");
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "panicked guard child {pid} is gone"
        );
        super::assert_no_leftover_children();
    }
}
