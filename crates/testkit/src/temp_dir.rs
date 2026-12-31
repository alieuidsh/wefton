//! Temporary directories owned by a single test.
//!
//! The one place that ends a test's folder: before removal the folder waits
//! (bounded, evented, never by process name) until no process holds it any
//! more, then removes it and fails the test loudly when anything stays
//! behind or comes back. Every folder carries the test's short name so a
//! leftover tells where it comes from.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self::allocate(&std::env::temp_dir(), prefix, &NEXT)
    }

    fn allocate(parent: &Path, prefix: &str, next: &AtomicU64) -> Self {
        let pid = std::process::id();
        // A previous process with this PID may have left a directory behind.
        // Only a successful, exclusive mkdir gives us permission to clean it up.
        for _ in 0..1000 {
            let id = next.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("{prefix}-{pid}-{id}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory {}: {e}", path.display()),
            }
        }
        panic!(
            "1000 test directories for {prefix}-{pid} already exist in {}",
            parent.display()
        );
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        remove_test_tree(&self.0);
    }
}

/// The one removal every test temp dir uses: owner-write first (so
/// read-only trees go), then the removal, then a LOUD failure when
/// anything stays — a silent leftover fills the disk of every test after.
/// Never follows links. Files keep their modes on Unix (unlinking needs
/// directory write only); Windows clears the read-only flag, where a
/// read-only file cannot be unlinked.
pub fn remove_test_tree(path: &Path) {
    force_remove_all_quiet(path);
    if std::fs::symlink_metadata(path).is_ok() {
        let mut left = Vec::new();
        if let Ok(rows) = std::fs::read_dir(path) {
            for row in rows.flatten().take(8) {
                left.push(row.file_name().to_string_lossy().into_owned());
            }
        }
        let message = format!(
            "test left {} behind ({}); the fixture must remove it",
            path.display(),
            if left.is_empty() {
                "unlistable".to_string()
            } else {
                left.join(", ")
            }
        );
        if std::thread::panicking() {
            eprintln!("WEFTON-TEST-LEAK: {message}");
        } else {
            panic!("{message}");
        }
    }
}

/// Make `path` removable without following links: every dir below it becomes
/// owner-writable first, so read-only trees (verified copies) do not survive
/// the test. Best effort; failures are ignored. Files keep their modes on
/// Unix (only directory write unlinks); prefer [`remove_test_tree`], which
/// fails loudly when anything stays.
pub fn force_remove_all(path: &Path) {
    force_remove_all_quiet(path);
}

/// The quiet core behind [`force_remove_all`] and [`remove_test_tree`].
fn force_remove_all_quiet(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        // A file or link is removed itself, never followed.
        make_writable_file(path);
        let _ = std::fs::remove_file(path);
        return;
    }
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        make_writable(&folder, true);
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                folders.push(entry.path());
            } else {
                make_writable_file(&entry.path());
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
}

/// Owner-write on a file only where unlinking needs it (Windows); on Unix
/// a file's mode is left alone, so a hard link to it elsewhere keeps it.
#[cfg(unix)]
fn make_writable_file(_path: &Path) {}

/// Owner-write on a file only where unlinking needs it (Windows); on Unix
/// a file's mode is left alone, so a hard link to it elsewhere keeps it.
#[cfg(not(unix))]
fn make_writable_file(path: &Path) {
    make_writable(path, false);
}

#[cfg(unix)]
fn make_writable(path: &Path, dir: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if dir { 0o700 } else { 0o600 };
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
// The lint's Unix concern (world-writable files) cannot apply: this branch
// never compiles on Unix, and clearing the read-only flag is the only
// Windows API that makes a read-only tree removable.
#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(path: &Path, _dir: bool) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    let mut permissions = meta.permissions();
    permissions.set_readonly(false);
    let _ = std::fs::set_permissions(path, permissions);
}

/// One process that still holds a test's folder: its id, its command line
/// (short), and the paths below the folder it holds (short). Found purely
/// by kernel state (open files, cwd, root, exe), never by process name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// The holding process.
    pub pid: u32,
    /// Its command line, spaces for NULs, at most 300 chars.
    pub cmdline: String,
    /// What it holds below the folder (`fd:`/`cwd:`/`root:`/`exe:`), capped.
    pub paths: Vec<String>,
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pid={} cmd={:?} holds={}",
            self.pid,
            self.cmdline,
            self.paths.join(",")
        )
    }
}

/// Every live process except this one that holds `dir`: an open file below
/// it, its cwd, root or exe. Capped; best effort (a pid that exits mid-scan
/// simply drops out). Empty on non-Linux.
#[cfg(not(target_os = "linux"))]
pub fn holders_of(dir: &Path) -> Vec<Holder> {
    let _ = dir;
    Vec::new()
}

/// Every live process except this one that holds `dir`: an open file below
/// it, its cwd, root or exe. Capped; best effort (a pid that exits mid-scan
/// simply drops out).
#[cfg(target_os = "linux")]
pub fn holders_of(dir: &Path) -> Vec<Holder> {
    holders_of_linux(dir)
}

#[cfg(target_os = "linux")]
fn holders_of_linux(dir: &Path) -> Vec<Holder> {
    const MAX_HOLDERS: usize = 64;
    const MAX_PATHS: usize = 8;
    const MAX_FDS: usize = 256;
    let root = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let prefix = format!("{}/", root.display());
    let me = std::process::id();
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_HOLDERS {
            break;
        }
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid <= 1 || pid == me {
            continue;
        }
        let base = format!("/proc/{pid}");
        let mut paths: Vec<String> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut take = |link: &str, target: Option<PathBuf>| {
            let Some(target) = target else { return };
            let text = target.display().to_string();
            if (target == root || text.starts_with(&prefix))
                && paths.len() < MAX_PATHS
                && seen.insert(text.clone())
            {
                paths.push(format!("{link}:{text}"));
            }
        };
        for link in ["cwd", "root", "exe"] {
            take(link, std::fs::read_link(format!("{base}/{link}")).ok());
        }
        if let Ok(fds) = std::fs::read_dir(format!("{base}/fd")) {
            for (index, fd) in fds.flatten().enumerate() {
                if index >= MAX_FDS {
                    break;
                }
                // A removed file reads as "path (deleted)": the holder still
                // pins its bytes, but the folder itself is already gone, so
                // only live paths count. read_link fails on those anyway
                // (the target is gone); what it returns is live.
                take("fd", std::fs::read_link(fd.path()).ok());
            }
        }
        if paths.is_empty() {
            continue;
        }
        let raw = std::fs::read(format!("{base}/cmdline")).unwrap_or_default();
        let mut cmdline = String::from_utf8_lossy(&raw)
            .replace('\0', " ")
            .trim()
            .to_string();
        if cmdline.is_empty() {
            cmdline = format!("(pid {pid})");
        }
        if cmdline.len() > 300 {
            let mut end = 300;
            while !cmdline.is_char_boundary(end) {
                end -= 1;
            }
            cmdline.truncate(end);
        }
        out.push(Holder {
            pid,
            cmdline,
            paths,
        });
    }
    out.sort_by_key(|holder| holder.pid);
    out
}

/// Wait (bounded, evented) until no process holds `dir` any more. Each
/// holder is waited on through its pidfd, so the wait ends the moment the
/// last holder exits instead of after a fixed sleep; a fresh scan at the
/// end catches holders that appeared late. Returns who is still there at
/// the deadline (empty means quiet). Never signals: ending what belongs
/// to the folder is the caller's product path (`runner stop`, unit stop).
/// Empty on non-Linux.
#[cfg(not(target_os = "linux"))]
pub fn wait_for_holders_gone(dir: &Path, timeout: std::time::Duration) -> Vec<Holder> {
    let _ = (dir, timeout);
    Vec::new()
}

/// Wait (bounded, evented) until no process holds `dir` any more. Each
/// holder is waited on through its pidfd, so the wait ends the moment the
/// last holder exits instead of after a fixed sleep; a fresh scan at the
/// end catches holders that appeared late. Returns who is still there at
/// the deadline (empty means quiet). Never signals: ending what belongs
/// to the folder is the caller's product path (`runner stop`, unit stop).
#[cfg(target_os = "linux")]
pub fn wait_for_holders_gone(dir: &Path, timeout: std::time::Duration) -> Vec<Holder> {
    let deadline = std::time::Instant::now() + timeout;
    // A holder that exits and whose pid is reused mid-wait must not
    // extend the wait: the pidfd pins the original process, and a
    // start-time check drops reused pids from the first scan.
    let start_of = |pid: u32| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| stat.rsplit_once(')').map(|(_, rest)| rest.to_string()))
            .and_then(|rest| rest.split_whitespace().nth(19).map(str::to_owned))
    };
    let mut seen: std::collections::BTreeMap<u32, Option<String>> =
        std::collections::BTreeMap::new();
    for holder in holders_of(dir) {
        seen.insert(holder.pid, start_of(holder.pid));
    }
    for (pid, start) in seen {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        if start_of(pid) != start {
            continue;
        }
        wait_pid_exit(pid, deadline - now);
    }
    holders_of(dir)
        .into_iter()
        .filter(|holder| start_of(holder.pid).is_some())
        .collect()
}

/// Block until `pid` exits or `timeout` passes, through its pidfd: the
/// kernel wakes us at the exit, no polling. An unwaitable pid (gone,
/// refused, or a kernel without pidfd) falls back to one bounded
/// existence recheck.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn wait_pid_exit(pid: u32, timeout: std::time::Duration) {
    use std::os::fd::{AsFd, FromRawFd, OwnedFd};
    if pid <= 1 || timeout.is_zero() {
        return;
    }
    let raw = pidfd_of(pid);
    let Some(fd) = raw else {
        // No pidfd (gone already, or refused): a single bounded recheck
        // so a slow exiter is still caught without sleeping blindly.
        let deadline = std::time::Instant::now() + timeout.min(std::time::Duration::from_secs(2));
        while std::fs::read_link(format!("/proc/{pid}")).is_ok()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        return;
    };
    // SAFETY: pidfd_of returns an owned, open pidfd; from_raw_fd takes
    // exactly that ownership once.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    poll_fd_exit(owned.as_fd(), timeout);
}

/// True when the process behind the pidfd `fd` has exited (a zombie counts:
/// it is dead) before `timeout` passes. The kernel wakes the poll at the
/// exit; a zero timeout only looks. Shared with the descendant wait.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(crate) fn poll_fd_exit(fd: std::os::fd::BorrowedFd<'_>, timeout: std::time::Duration) -> bool {
    use std::os::fd::AsRawFd;
    let mut pollfd = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = timeout.as_millis().min(i64::from(i32::MAX) as u128) as libc::c_int;
    // SAFETY: poll on one valid pidfd with a bounded timeout; it only
    // writes revents of our own struct.
    let rc = unsafe { libc::poll(&mut pollfd, 1, ms) };
    rc > 0 && pollfd.revents & libc::POLLIN != 0
}

/// A pidfd for `pid`, or `None` when it is gone, refused, or the kernel
/// has no pidfd. Raw syscall: this crate stays free of a runtime dep.
/// Shared with the descendant wait and the pinned-signal helper.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(crate) fn pidfd_of(pid: u32) -> Option<std::os::fd::RawFd> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    if pid <= 1 {
        return None;
    }
    // SAFETY: pidfd_open with no flags only returns a descriptor (or -1);
    // it signals nothing and touches no memory.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::c_int, 0) };
    if fd < 0 { None } else { Some(fd as _) }
}

/// Short tag from the test's own thread name (libtest names each test
/// thread after the test): the last two `::` segments, sanitized.
fn thread_tag() -> String {
    let name = std::thread::current().name().unwrap_or("test").to_owned();
    let mut parts: Vec<&str> = name.rsplit("::").take(2).collect();
    parts.reverse();
    sanitize_tag(&parts.join("-"))
}

/// Folder-safe tag: lowercase ASCII, `-` for the rest, at most 32 chars.
fn sanitize_tag(tag: &str) -> String {
    let mut out: String = tag
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let out = out.trim_matches('-').to_owned();
    let mut short: String = out.chars().take(32).collect();
    while short.ends_with('-') {
        short.pop();
    }
    if short.is_empty() { "t".into() } else { short }
}

/// Folders removed so far, with their tags: the next folder created
/// sweeps this list, and a folder that came back after removal (a
/// process of the product went on writing after its test had ended)
/// is reported loudly with the test it came from.
static CEMETERY: std::sync::Mutex<Vec<(PathBuf, String)>> = std::sync::Mutex::new(Vec::new());

fn remember_removed(path: PathBuf, tag: &str) {
    let Ok(mut kept) = CEMETERY.lock() else {
        return;
    };
    kept.push((path, tag.to_owned()));
    while kept.len() > 256 {
        kept.remove(0);
    }
}

fn sweep_cemetery() {
    let back: Vec<(PathBuf, String)> = CEMETERY
        .lock()
        .map(|mut kept| {
            kept.retain(|(path, _)| path.exists());
            kept.clone()
        })
        .unwrap_or_default();
    for (path, tag) in back {
        let holders = holders_of(&path);
        eprintln!(
            "TESTLEFT-RECREATED tag={tag} dir={} holders=[{}]",
            path.display(),
            holders
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        );
    }
    if let Ok(mut kept) = CEMETERY.lock() {
        kept.retain(|(path, _)| path.exists());
    }
}

/// Bytes of regular files below `path`, stopping early once the total
/// passes `cap`: the TMPLEFT size guard measures a fixture's data dir with
/// this and fails the test past 50 MiB, so a test that copies the person's
/// installed programs turns red instead of filling the disk. Never follows
/// links; unreadable entries count zero; at most a million entries are
/// listed.
pub fn tree_bytes_capped(path: &Path, cap: u64) -> u64 {
    let mut total = 0u64;
    let mut seen = 0u64;
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if total > cap || seen > 1_000_000 {
            return total;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                folders.push(entry.path());
            } else if let Ok(meta) = entry.metadata() {
                // Symlinks were skipped above, so this length is the
                // file itself, never a link target.
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// A `tempfile::TempDir` that also removes read-only trees on drop: tests
/// whose data dir holds verified (read-only) copies use this so nothing is
/// left behind. Path access matches `tempfile::TempDir`.
///
/// The folder carries the test's short name (`wt-<tag>-??????`, from the
/// test thread or [`ForceTempDir::named`]), so a leftover tells where it
/// comes from. On drop the folder first waits (bounded, evented) until no
/// owned descendant of the test is left (a writer between two writes holds
/// nothing, so open files cannot be the gate), then until no process holds
/// it any more, then removes it; what stays behind fails the test loudly
/// with the descendants' and holders' names.
pub struct ForceTempDir {
    inner: tempfile::TempDir,
    tag: String,
    quiet_timeout: std::time::Duration,
    /// This folder stays registered while it lives (fields drop after
    /// `Drop::drop`), so a sibling guard's scan reads it as a neighbour's.
    _guarded: super::testproc::GuardedDirNote,
}

/// How long a drop waits for holders before it fails loudly.
const DEFAULT_QUIET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

impl ForceTempDir {
    fn build(dir: std::io::Result<tempfile::TempDir>, tag: String) -> std::io::Result<Self> {
        // Before the first start: orphans of this test come back here, so no
        // descendant that loses its parent can get lost before the drop.
        super::testproc::become_subreaper();
        sweep_cemetery();
        let inner = dir?;
        let guarded = super::testproc::note_guarded_dir(inner.path());
        Ok(Self {
            inner,
            tag,
            quiet_timeout: DEFAULT_QUIET_TIMEOUT,
            _guarded: guarded,
        })
    }

    pub fn new() -> std::io::Result<Self> {
        let tag = thread_tag();
        let dir = tempfile::Builder::new()
            .prefix(&format!("wt-{tag}-"))
            .tempdir();
        Self::build(dir, tag)
    }

    /// As [`Self::new`], with an explicit short tag instead of the test
    /// thread's name. Fixtures shared by many tests name their module.
    pub fn named(tag: &str) -> std::io::Result<Self> {
        let tag = sanitize_tag(tag);
        let dir = tempfile::Builder::new()
            .prefix(&format!("wt-{tag}-"))
            .tempdir();
        Self::build(dir, tag)
    }

    /// As [`Self::new`], in a folder the test names.
    pub fn new_in(parent: &Path) -> std::io::Result<Self> {
        let tag = thread_tag();
        let dir = tempfile::Builder::new()
            .prefix(&format!("wt-{tag}-"))
            .tempdir_in(parent);
        Self::build(dir, tag)
    }

    /// As [`Self::named`], in a folder the test names.
    pub fn named_in(parent: &Path, tag: &str) -> std::io::Result<Self> {
        let tag = sanitize_tag(tag);
        let dir = tempfile::Builder::new()
            .prefix(&format!("wt-{tag}-"))
            .tempdir_in(parent);
        Self::build(dir, tag)
    }

    /// How long the drop waits for holders before it fails loudly.
    /// Tests plant a stuck holder with a short timeout to cover the
    /// loud path without waiting out the default.
    pub fn with_quiet_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.quiet_timeout = timeout;
        self
    }

    pub fn tag(&self) -> &str {
        &self.tag
    }

    pub fn path(&self) -> &Path {
        self.inner.path()
    }
}

impl AsRef<Path> for ForceTempDir {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl Drop for ForceTempDir {
    fn drop(&mut self) {
        let path = self.inner.path().to_path_buf();
        let tag = self.tag.clone();
        let timeout = if std::thread::panicking() {
            self.quiet_timeout.min(std::time::Duration::from_secs(10))
        } else {
            self.quiet_timeout
        };
        // The primary gate is the test's own processes, not its open files:
        // a writer between two writes holds nothing. What is still alive at
        // the deadline is ended through its pidfd (children of this test
        // only) and fails the test with name, command line and folder.
        let scope = super::testproc::auto_scope();
        let mut owned = super::testproc::owned_descendants_in(&path, scope);
        if !owned.is_empty() {
            eprintln!(
                "TESTLEFT-DESCENDANTS tag={tag} dir={} owned=[{}]",
                path.display(),
                owned
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            owned = super::testproc::wait_for_descendants_gone(&path, scope, timeout);
            if !owned.is_empty() {
                let alive =
                    super::testproc::kill_descendants(&owned, std::time::Duration::from_secs(5));
                // Ended or not, a descendant alive at the deadline is a
                // writer that outlived its test: `owned` keeps their names
                // for the loud failure below, plus whoever survived the kill.
                for survivor in &alive {
                    if !owned.iter().any(|owned| owned.pid == survivor.pid) {
                        owned.push(survivor.clone());
                    }
                }
            }
        }
        // The holder scan stays as a diagnostic and a backstop: an empty
        // scan no longer means quiet (see above), but a live holder at the
        // drop is still a leaver that fails the test.
        let mut holders = holders_of(&path);
        if !holders.is_empty() {
            eprintln!(
                "TESTLEFT-HOLDERS tag={tag} dir={} holders=[{}]",
                path.display(),
                holders
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            holders = wait_for_holders_gone(&path, timeout);
        }
        force_remove_all(&path);
        remember_removed(path.clone(), &tag);
        // What stays fills the disk of everybody after this test.
        if path.exists() || !holders.is_empty() || !owned.is_empty() {
            let message = format!(
                "TESTLEFT-LEFTOVER tag={tag} dir={} stays behind; descendants=[{}]; holders=[{}]",
                path.display(),
                owned
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; "),
                holders
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            if std::thread::panicking() {
                eprintln!("{message}");
            } else {
                panic!("{message}");
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn holder_with_multibyte_command_at_truncation_boundary() {
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().unwrap();
    let script = "read line";
    let prefix = format!("/bin/sh -c {script} ");
    let argument = format!("{}é", "x".repeat(299 - prefix.len()));
    let mut child = Command::new("/bin/sh")
        .args(["-c", script, &argument])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let _noted = super::testproc::NotedSpawn::note(&child);
    let holders = holders_of(dir.path());
    assert!(holders.iter().any(|holder| holder.pid == child.id()));
    drop(child.stdin.take());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "child did not exit");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn a_forced_temp_dir_goes_with_read_only_folders_also_after_a_panic() {
    use std::os::unix::fs::PermissionsExt;
    let plant = |root: &Path| {
        let deep = root.join("copies/work/files");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("one"), b"one").unwrap();
        for folder in [
            deep.as_path(),
            &root.join("copies/work"),
            &root.join("copies"),
        ] {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
    };
    let dir = ForceTempDir::new().unwrap();
    let kept = dir.path().to_path_buf();
    plant(&kept);
    drop(dir);
    assert!(!kept.exists());
    let (send, sent) = std::sync::mpsc::channel();
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dir = ForceTempDir::new().unwrap();
        plant(dir.path());
        send.send(dir.path().to_path_buf()).unwrap();
        panic!("intentional: the folder goes with a failed test too");
    }));
    assert!(ended.is_err());
    assert!(!sent.recv().unwrap().exists());
}

#[test]
fn a_named_folder_carries_its_short_tag() {
    let dir = ForceTempDir::named("Rehearsal X!").unwrap();
    assert_eq!(dir.tag(), "rehearsal-x");
    let name = dir.path().file_name().unwrap().to_string_lossy();
    assert!(
        name.starts_with("wt-rehearsal-x-"),
        "leftover must tell where it comes from: {name}"
    );
}

#[test]
fn an_empty_tag_falls_back_to_a_short_default() {
    let dir = ForceTempDir::named("!!!").unwrap();
    assert_eq!(dir.tag(), "t");
}

/// A child is found purely by the folder it holds (its cwd here), with
/// its pid and command line named; once it exits the wait ends at once.
#[cfg(target_os = "linux")]
#[test]
fn holders_find_a_child_by_its_open_folder() {
    let dir = ForceTempDir::named("testleft").unwrap();
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .current_dir(dir.path())
        .spawn()
        .unwrap();
    let _noted = super::testproc::NotedSpawn::note(&child);
    assert!(child.id() > 1);
    let holders = holders_of(dir.path());
    assert!(
        holders.iter().any(|holder| holder.pid == child.id()),
        "the sleeping child must be listed: {holders:?}"
    );
    let shown = holders
        .iter()
        .find(|holder| holder.pid == child.id())
        .unwrap();
    assert!(
        shown.cmdline.contains("sleep"),
        "the listing names the command: {shown}"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    let start = std::time::Instant::now();
    assert!(wait_for_holders_gone(dir.path(), std::time::Duration::from_secs(5)).is_empty());
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "the wait ends at the exit, not at the deadline"
    );
}

/// A holder that exits on its own is awaited (evented), not failed.
#[cfg(target_os = "linux")]
#[test]
fn an_exiting_holder_is_awaited_not_failed() {
    let dir = ForceTempDir::named("testleft").unwrap();
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 1"])
        .current_dir(dir.path())
        .spawn()
        .unwrap();
    let _noted = super::testproc::NotedSpawn::note(&child);
    assert!(child.id() > 1);
    drop(dir);
    child.wait().unwrap();
}

/// A folder dropped with a live holder fails LOUDLY with the holder's
/// name: that is what turns a silent leftover into a red test. Red on
/// main (the old drop removed silently and never panicked); green here.
#[cfg(target_os = "linux")]
#[test]
fn a_live_holder_fails_the_drop_loudly() {
    let dir = ForceTempDir::named("testleft")
        .unwrap()
        .with_quiet_timeout(std::time::Duration::from_secs(2));
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .current_dir(dir.path())
        .spawn()
        .unwrap();
    let _noted = super::testproc::NotedSpawn::note(&child);
    assert!(child.id() > 1);
    let pid = child.id();
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drop(dir);
    }));
    child.kill().unwrap();
    child.wait().unwrap();
    let message = out.expect_err("a folder dropped with a live holder must fail loudly");
    let text = message
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| message.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default();
    assert!(
        text.contains("TESTLEFT-LEFTOVER") && text.contains(&pid.to_string()),
        "the failure names the leftover and its holder: {text}"
    );
}

#[test]
fn tree_bytes_capped_counts_files_stops_at_the_cap_and_skips_links() {
    let dir = TempDir::new("wefton-tree-bytes");
    std::fs::write(dir.join("a"), vec![1u8; 100]).unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub").join("b"), vec![2u8; 50]).unwrap();
    assert_eq!(tree_bytes_capped(&dir, u64::MAX), 150);
    assert!(tree_bytes_capped(&dir, 10) > 10);
    assert_eq!(tree_bytes_capped(&dir.join("missing"), u64::MAX), 0);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("a"), dir.join("link")).unwrap();
        assert_eq!(tree_bytes_capped(&dir, u64::MAX), 150);
    }
}

#[test]
fn temp_dir_removes_a_read_only_tree() {
    let kept = {
        let dir = TempDir::new("wefton-temp-readonly");
        let kept = dir.0.clone();
        let deep = kept.join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("one"), b"one").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for folder in [&deep, &kept.join("a")] {
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o500)).unwrap();
            }
        }
        #[cfg(not(unix))]
        {
            for folder in [&deep, &kept.join("a")] {
                let mut permissions = std::fs::symlink_metadata(folder).unwrap().permissions();
                permissions.set_readonly(true);
                std::fs::set_permissions(folder, permissions).unwrap();
            }
        }
        kept
    };
    assert!(!kept.exists(), "a read-only tree leaves nothing");
}

#[test]
fn skips_occupied_directory_and_removes_only_its_own() {
    let parent = TempDir::new("wefton-temp-test");
    let pid = std::process::id();
    let stale = parent.join(format!("stage-{pid}-0"));
    std::fs::create_dir(&stale).unwrap();
    let sentinel = stale.join("keep");
    std::fs::write(&sentinel, b"previous run").unwrap();

    let fresh = parent.join(format!("stage-{pid}-1"));
    {
        let dir = TempDir::allocate(&parent, "stage", &AtomicU64::new(0));
        assert_eq!(&*dir, fresh);
        std::fs::write(dir.join("download"), b"fixture").unwrap();
    }
    assert!(!fresh.exists());
    assert_eq!(std::fs::read(sentinel).unwrap(), b"previous run");
}

/// A folder that all tests of this user share, whatever `TMPDIR` their run
/// was given: for a lock between runs, or a folder that must stand as long as
/// something outside the test names it. It lives in the user's runtime folder,
/// which the system empties at sign-out, and is private.
#[cfg(target_os = "linux")]
pub fn shared_by_this_user(name: &str) -> std::path::PathBuf {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let uid = std::fs::metadata("/proc/self").map_or(0, |meta| meta.uid());
    let runtime = std::path::PathBuf::from(format!("/run/user/{uid}"));
    let base = if runtime.is_dir() {
        runtime
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(name);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
    dir
}
