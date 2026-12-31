//! Session record, start/stop lock, spawn helpers, and teardown sweep.
use super::{
    DesktopRoots, any_xserver_on, bus_addr_path, bus_sock_path, dbus_escape, dbus_pid_path,
    fixed_lock, fixed_socket, home_dir, io_error, lock_path, proc_running, run_dir,
    session_conf_path, session_path, xauthority_path, xml_escape,
};
use crate::{messages, state};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::WeftonError;

pub(super) fn ensure_owner_only_dir(path: &Path) -> Result<(), WeftonError> {
    ensure_dir_mode(path, 0o700)
}

/// Name of the inter-process start/stop lock file below the runtime dir.
pub(super) const LOCK_FILE_NAME: &str = ".lockfile";
/// Name of the lock directory of the former mkdir design, taken away
/// under the new lock when one is left behind.
const OLD_LOCK_DIR_NAME: &str = ".lock";
/// How long a start/stop waits for a live holder (a start takes up to two
/// 10 s server waits plus spawn overhead).
const LOCK_WAIT_SECS: u64 = 30;

/// The held start/stop lock; dropping closes the file, and the kernel
/// releases the lock, so a dead holder never blocks the next start.
#[derive(Debug)]
pub(super) struct DesktopLock {
    _file: std::fs::File,
}

/// Hold the runtime's start/stop lock across one operation, so concurrent
/// starts cannot pick one display twice and stop cannot race start. A
/// live holder is waited out; nothing is ever judged by age.
pub(super) fn acquire_desktop_lock(runtime: &Path) -> Result<DesktopLock, WeftonError> {
    acquire_desktop_lock_for(runtime, std::time::Duration::from_secs(LOCK_WAIT_SECS))
}

pub(super) fn acquire_desktop_lock_for(
    runtime: &Path,
    wait: std::time::Duration,
) -> Result<DesktopLock, WeftonError> {
    use rustix::fs::{FlockOperation, flock};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(runtime.join(LOCK_FILE_NAME))
        .map_err(|error| io_error(format!("cannot lock desktop start/stop: {error}")))?;
    let deadline = std::time::Instant::now() + wait;
    loop {
        if flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok() {
            // The new lock is held: the former mkdir form below it is
            // dead weight, even mid-write without its pid note.
            let _ = std::fs::remove_dir_all(runtime.join(OLD_LOCK_DIR_NAME));
            return Ok(DesktopLock { _file: file });
        }
        if std::time::Instant::now() >= deadline {
            return Err(messages::engine_unavailable(
                "another desktop start or stop is still running",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

pub(super) fn random_bytes<const N: usize>() -> Result<[u8; N], WeftonError> {
    use std::io::Read;
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|e| io_error(format!("cannot read /dev/urandom: {e}")))?;
    Ok(bytes)
}

pub(super) fn fresh_cookie() -> Result<String, WeftonError> {
    let bytes = random_bytes::<16>()?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) fn write_xauthority(
    xauth_bin: &Path,
    xauth: &Path,
    display_number: u32,
    cookie: &str,
) -> Result<(), WeftonError> {
    let status = std::process::Command::new(xauth_bin)
        .arg("-f")
        .arg(xauth)
        .arg("add")
        .arg(format!(":{display_number}"))
        .arg(".")
        .arg(cookie)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| io_error(format!("cannot run xauth: {e}")))?;
    if !status.success() {
        return Err(messages::engine_unavailable("xauth refused the cookie"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(xauth, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| io_error(format!("cannot chmod Xauthority: {e}")))?;
    }
    Ok(())
}

/// Both bus rendezvous files are published: a non-empty address and a
/// parseable daemon pid. The holder script writes the address first, so
/// waiting on the address alone can record a missing pid.
pub(super) fn bus_files_ready(addr_file: &Path, pid_file: &Path) -> bool {
    std::fs::read_to_string(addr_file).is_ok_and(|text| !text.trim().is_empty())
        && std::fs::read_to_string(pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .is_some()
}

pub(super) fn wait_for(mut ready: impl FnMut() -> bool, timeout_ms: u64) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed().as_millis() < u128::from(timeout_ms) {
        if ready() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    ready()
}

fn signal(pid: u32, name: &str) {
    if pid <= 1 || pid > i32::MAX as u32 {
        return;
    }
    let _ = std::process::Command::new("/bin/kill")
        .arg(format!("-{name}"))
        .arg(pid.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Direct kill of freshly spawned children on the `start` abort path. The pids
/// are our own unreaped children, so the kernel cannot have recycled them;
/// no identity check is needed or possible yet.
fn kill_pids(live: &[u32]) {
    for pid in live {
        signal(*pid, "TERM");
    }
    wait_for(|| live.iter().all(|pid| !state::pid_alive(*pid)), 2000);
    for pid in live {
        if state::pid_alive(*pid) {
            signal(*pid, "KILL");
        }
    }
    wait_for(|| live.iter().all(|pid| !state::pid_alive(*pid)), 2000);
}

/// Kill of pids read back from the session record. Every pid must still be
/// the process recorded at spawn (same kernel starttime, expected program):
/// a forged or stale record, or plain PID reuse, must never cause an
/// unrelated process to be signalled.
pub(super) fn kill_tree_verified(
    starts: &std::collections::BTreeMap<u32, u64>,
    roles: &[(Option<u32>, Option<&str>)],
) {
    let mut live = Vec::new();
    for (pid, comm) in roles {
        let Some(pid) = pid else { continue };
        if !state::pid_verified(*pid, starts, *comm) {
            continue;
        }
        live.push(*pid);
    }
    kill_pids(&live);
}

/// Parse `unix:path=/tmp/dbus-XXX,guid=…` to its socket path.
pub(super) fn bus_socket_path(bus_address: &str) -> Option<PathBuf> {
    bus_address
        .strip_prefix("unix:path=")?
        .split(',')
        .next()
        .map(PathBuf::from)
}

/// Find OUR Xvfb child serving `:<N>`: the program must be `Xvfb` itself, on
/// our display, with our Xauthority. A bare display match could latch onto
/// another server sharing the number.
pub(super) fn find_own_xvfb_pid(display_number: u32, xauth: &Path) -> Option<u32> {
    let display = format!(":{display_number}");
    let cookie = xauth.to_string_lossy();
    let procs = std::fs::read_dir("/proc").ok()?;
    for entry in procs.flatten() {
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        if !proc_running(pid) {
            continue;
        }
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        let mut words = text.split_whitespace();
        let program = words.next().unwrap_or_default();
        let base = program.rsplit('/').next().unwrap_or(program);
        if base == "Xvfb" && words.any(|word| word == display) && text.contains(cookie.as_ref()) {
            return Some(pid);
        }
    }
    None
}

pub(super) fn write_session(runtime: &Path, value: &serde_json::Value) -> Result<(), WeftonError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| io_error(format!("cannot encode session: {e}")))?;
    atomic_write(&session_path(runtime), &text)
        .map_err(|e| io_error(format!("cannot write session: {e}")))?;
    Ok(())
}

/// Write a record atomically: a tmp file in the same dir, then rename, so
/// readers never see a torn file however the writer dies. Stale tmp files
/// from crashed writers (older than a minute; a live write takes moments)
/// are swept along the way.
pub(super) fn atomic_write(path: &Path, text: &str) -> std::io::Result<()> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "record".into());
    let parent = path.parent().unwrap_or(Path::new("."));
    let prefix = format!(".{name}.tmp-");
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.take(4096).flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            if !file.starts_with(&prefix) {
                continue;
            }
            let stale = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| std::time::SystemTime::now().duration_since(modified).ok())
                .is_some_and(|age| age.as_secs() > 60);
            if stale {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let tmp = parent.join(format!(
        "{prefix}{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if let Err(error) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

pub(super) fn ensure_dir_mode(path: &Path, mode: u32) -> Result<(), WeftonError> {
    std::fs::create_dir_all(path)
        .map_err(|e| io_error(format!("cannot create {}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| io_error(format!("cannot chmod {}: {e}", path.display())))?;
    }
    Ok(())
}

/// Outcome of checking an existing real shared directory (never a symlink or
/// non-directory). Pure so tests cover root-owned WSL (0777) and foreign
/// owners without needing root.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SharedDirAction {
    UseAsIs,
    UseWithWarning(String),
    ChmodTo(u32),
}

pub(super) fn shared_dir_policy(
    path: &Path,
    stat_uid: u32,
    stat_mode: u32,
    euid: u32,
    desired_mode: u32,
    writable: bool,
) -> Result<SharedDirAction, WeftonError> {
    let current_mode = stat_mode & 0o7777;
    let is_owner = stat_uid == euid;
    let is_root_owned = stat_uid == 0;
    if !is_owner && !is_root_owned {
        return Err(messages::shared_dir_refused(
            path,
            &format!("is owned by another user (uid {stat_uid})"),
            &format!("屬於其他使用者（uid {stat_uid}）"),
            "remove it and run",
            "請移除後執行",
            "desktop_shared_dir_owner",
        ));
    }
    if is_owner {
        if current_mode != desired_mode {
            return Ok(SharedDirAction::ChmodTo(desired_mode));
        }
        if !writable {
            return Err(messages::shared_dir_refused(
                path,
                "is not writable",
                "無法寫入",
                "fix with",
                "請執行",
                "desktop_shared_dir_not_writable",
            ));
        }
        return Ok(SharedDirAction::UseAsIs);
    }
    // Root-owned and not ours: never change permissions.
    if !writable {
        return Err(messages::shared_dir_refused(
            path,
            &format!("is owned by root (mode {current_mode:04o}) and not writable"),
            &format!("屬於 root（權限 {current_mode:04o}）且無法寫入"),
            "fix with",
            "請執行",
            "desktop_shared_dir_not_writable",
        ));
    }
    if desired_mode & 0o1000 != 0 && current_mode & 0o1000 == 0 {
        return Ok(SharedDirAction::UseWithWarning(format!(
            "warning: {} is owned by root without the sticky bit (mode {current_mode:04o}); continuing without changing permissions / 警告：{} 屬於 root 但缺少 sticky 位元（權限 {current_mode:04o}）；不變更權限並繼續使用",
            path.display(),
            path.display(),
        )));
    }
    Ok(SharedDirAction::UseAsIs)
}

/// Ensure a shared directory (such as `/tmp/.X11-unix`) is usable without
/// trying to `chmod` a directory we do not own.
///
/// - If missing: create it with `mode` (and fix umask bits on the same handle).
/// - If present: check through a single `O_PATH | O_NOFOLLOW` handle that it
///   is a real directory, owned by root or `euid`, and writable for us.
/// - Only change mode when the directory is owned by `euid` and its mode
///   differs from `mode`.
/// - A root-owned writable directory without the sticky bit (0777, e.g. WSL)
///   is accepted with one warning line.
pub(super) fn ensure_shared_dir(path: &Path, mode: u32) -> Result<(), WeftonError> {
    let euid = rustix::process::geteuid().as_raw();
    ensure_shared_dir_with_warn(path, mode, euid, &mut |line| {
        wefton_foundation::eprintln_clean!("{line}");
    })
}

fn strip_trailing_slashes(path: &Path) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    let mut end = bytes.len();
    while end > 1 && bytes[end - 1] == b'/' {
        end -= 1;
    }
    PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..end]))
}

fn fd_is_writable_dir(fd: &impl rustix::fd::AsFd) -> bool {
    use std::os::fd::AsRawFd;
    if rustix::fs::fstatvfs(fd)
        .is_ok_and(|vfs| vfs.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
    {
        return false;
    }
    let proc_fd = format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd());
    rustix::fs::accessat(
        rustix::fs::CWD,
        proc_fd.as_str(),
        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::EACCESS,
    )
    .is_ok()
}

fn chmod_dir_handle(fd: &impl rustix::fd::AsFd, mode: u32) -> Result<(), rustix::io::Errno> {
    use std::os::fd::AsRawFd;
    let proc_fd = format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd());
    rustix::fs::chmod(proc_fd.as_str(), rustix::fs::Mode::from_raw_mode(mode))
}

pub(super) fn ensure_shared_dir_with_warn(
    path: &Path,
    mode: u32,
    euid: u32,
    warn: &mut impl FnMut(&str),
) -> Result<(), WeftonError> {
    use rustix::fs::{CWD, FileType, Mode, OFlags, fstat, mkdir, openat};
    // Trailing slashes force symlink resolution even with O_NOFOLLOW.
    let target = strip_trailing_slashes(path);
    for attempt in 0..2 {
        let fd = match openat(
            CWD,
            &target,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) if attempt == 0 => {
                if let Some(parent) = target.parent()
                    && !parent.as_os_str().is_empty()
                    && let Err(e) = std::fs::create_dir_all(parent)
                {
                    return Err(messages::shared_dir_refused(
                        path,
                        &format!("cannot be created ({e})"),
                        &format!("無法建立（{e}）"),
                        "fix with",
                        "請執行",
                        "desktop_shared_dir_create_failed",
                    ));
                }
                match mkdir(&target, Mode::from_raw_mode(mode)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => continue,
                    Err(e) => {
                        return Err(messages::shared_dir_refused(
                            path,
                            &format!("cannot be created ({e})"),
                            &format!("無法建立（{e}）"),
                            "fix with",
                            "請執行",
                            "desktop_shared_dir_create_failed",
                        ));
                    }
                }
            }
            Err(e) => {
                return Err(messages::shared_dir_refused(
                    path,
                    &format!("cannot be inspected ({e})"),
                    &format!("無法檢查（{e}）"),
                    "fix with",
                    "請執行",
                    "desktop_shared_dir_stat_failed",
                ));
            }
        };
        let stat = fstat(&fd).map_err(|e| {
            messages::shared_dir_refused(
                path,
                &format!("cannot be inspected ({e})"),
                &format!("無法檢查（{e}）"),
                "fix with",
                "請執行",
                "desktop_shared_dir_stat_failed",
            )
        })?;
        let file_type = FileType::from_raw_mode(stat.st_mode);
        if file_type.is_symlink() {
            return Err(messages::shared_dir_refused(
                path,
                "is a symbolic link, not a real directory",
                "是符號連結，不是真實目錄",
                "remove it and run",
                "請移除後執行",
                "desktop_shared_dir_symlink",
            ));
        }
        if !file_type.is_dir() {
            return Err(messages::shared_dir_refused(
                path,
                "is not a directory",
                "不是目錄",
                "remove it and run",
                "請移除後執行",
                "desktop_shared_dir_not_dir",
            ));
        }
        let writable = fd_is_writable_dir(&fd);
        match shared_dir_policy(path, stat.st_uid, stat.st_mode, euid, mode, writable)? {
            SharedDirAction::UseAsIs => return Ok(()),
            SharedDirAction::UseWithWarning(message) => {
                warn(&message);
                return Ok(());
            }
            SharedDirAction::ChmodTo(target_mode) => {
                if let Err(e) = chmod_dir_handle(&fd, target_mode) {
                    return Err(messages::shared_dir_refused(
                        path,
                        &format!("cannot be chmodded ({e})"),
                        &format!("無法變更權限（{e}）"),
                        "fix with",
                        "請執行",
                        "desktop_shared_dir_chmod_failed",
                    ));
                }
                if !fd_is_writable_dir(&fd) {
                    return Err(messages::shared_dir_refused(
                        path,
                        "is not writable",
                        "無法寫入",
                        "fix with",
                        "請執行",
                        "desktop_shared_dir_not_writable",
                    ));
                }
                return Ok(());
            }
        }
    }
    Err(messages::shared_dir_refused(
        path,
        "changed while being checked",
        "檢查期間發生變更",
        "fix with",
        "請執行",
        "desktop_shared_dir_stat_failed",
    ))
}

/// Session-bus config for the private daemon: a filesystem socket under the
/// runtime `run/` dir (never an abstract socket), standard service dirs (for
/// `at-spi-bus-launcher`), and the stock session policy.
pub(super) fn write_session_conf(runtime: &Path) -> Result<PathBuf, WeftonError> {
    let conf = session_conf_path(runtime);
    let text = format!(
        "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN\"\n \
         \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
         <busconfig>\n  <type>session</type>\n  <keep_umask/>\n  \
         <listen>unix:path={}</listen>\n  <auth>EXTERNAL</auth>\n  \
         <standard_session_servicedirs />\n  <policy context=\"default\">\n    \
         <allow send_destination=\"*\" eavesdrop=\"true\"/>\n    <allow eavesdrop=\"true\"/>\n    \
         <allow own=\"*\"/>\n  </policy>\n</busconfig>\n",
        xml_escape(&dbus_escape(&bus_sock_path(runtime).to_string_lossy())),
    );
    std::fs::write(&conf, text).map_err(|e| io_error(format!("cannot write bus config: {e}")))?;
    Ok(conf)
}

/// The sandbox-private session record (`session.json` under the runtime dir).
pub(super) struct SessionRecord {
    pub(super) display: String,
    pub(super) display_number: u32,
    pub(super) xvfb_pid: Option<u32>,
    pub(super) dbus_pid: Option<u32>,
    pub(super) dbus_run_pid: Option<u32>,
    pub(super) app_pid: Option<u32>,
    pub(super) bus_address: String,
    pub(super) starts: std::collections::BTreeMap<u32, u64>,
}

fn opt_pid(value: &serde_json::Value, key: &str) -> Option<u32> {
    value
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .and_then(|pid| {
            if pid == 0 || pid > u32::MAX as u64 {
                None
            } else {
                Some(pid as u32)
            }
        })
}

/// Read the session record. `None` when missing or unparseable (a corrupt
/// record reads as no session; the next start overwrites it).
pub(super) fn read_session(runtime: &Path) -> Option<SessionRecord> {
    let bytes =
        wefton_foundation::fs_probe::read_regular_file_bounded(&session_path(runtime), 64 * 1024)
            .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let display = value.get("display")?.as_str()?.to_owned();
    let display_number = u32::try_from(value.get("display_number")?.as_u64()?).ok()?;
    if display != format!(":{display_number}") {
        return None;
    }
    let bus_address = value.get("bus_address")?.as_str()?.to_owned();
    let mut starts = std::collections::BTreeMap::new();
    if let Some(map) = value.get("starts").and_then(serde_json::Value::as_object) {
        for (pid, start) in map {
            if let (Ok(pid), Some(start)) = (pid.parse::<u32>(), start.as_u64()) {
                starts.insert(pid, start);
            }
        }
    }
    Some(SessionRecord {
        display,
        display_number,
        xvfb_pid: opt_pid(&value, "xvfb_pid"),
        dbus_pid: opt_pid(&value, "dbus_pid"),
        dbus_run_pid: opt_pid(&value, "dbus_run_pid"),
        app_pid: opt_pid(&value, "app_pid"),
        bus_address,
        starts,
    })
}

/// The record's session is live iff its Xvfb is alive: the tracked pid,
/// its recorded starttime (so a reused pid never verifies), and its
/// executable. Nothing else counts: no socket file (stale after a crash),
/// no bus, no app.
pub(super) fn session_live(session: &SessionRecord) -> bool {
    session.xvfb_pid.is_some_and(|pid| {
        state::pid_alive(pid)
            && session.starts.get(&pid).is_some_and(|expected| {
                state::proc_identity(pid).is_some_and(|(_, start)| start == *expected)
            })
            && state::proc_exe_name(pid).as_deref() == Some("Xvfb")
    })
}

pub fn running(roots: &DesktopRoots) -> bool {
    live_session(roots).is_ok()
}

/// A live session for tree/find/act/shot, else `not_running`.
pub(super) fn live_session(roots: &DesktopRoots) -> Result<SessionRecord, WeftonError> {
    let Some(session) = read_session(&roots.runtime) else {
        return Err(messages::not_running());
    };
    if !session_live(&session) {
        return Err(messages::not_running());
    }
    Ok(session)
}

/// Abort guard for `start`: any error after the first spawn kills everything
/// started so far and removes the half-written record, so a failed start
/// never leaves a display or bus running without a stoppable record. The
/// runtime dir itself is host-owned and is never removed.
pub(super) struct StartGuard<'a> {
    pub(super) runtime: &'a Path,
    pub(super) x11: &'a Path,
    pub(super) number: Option<u32>,
    pub(super) pids: Vec<u32>,
    pub(super) armed: bool,
}

impl StartGuard<'_> {
    pub(super) fn track(&mut self, pid: u32) {
        self.pids.push(pid);
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        kill_pids(
            &self
                .pids
                .iter()
                .copied()
                .filter(|pid| state::pid_alive(*pid))
                .collect::<Vec<_>>(),
        );
        // The bus daemon is a grandchild (never tracked): without the same
        // sweep `stop` does, a failed start strands it.
        kill_home_children(self.runtime);
        // A failed start leaves no session behind: the record, the cookie,
        // the bus files, the app caches, and the half-written logs.
        let _ = std::fs::remove_file(session_path(self.runtime));
        let _ = std::fs::remove_file(xauthority_path(self.runtime));
        let _ = std::fs::remove_file(bus_addr_path(self.runtime));
        let _ = std::fs::remove_file(dbus_pid_path(self.runtime));
        let _ = std::fs::remove_file(bus_sock_path(self.runtime));
        // Whatever sits at the home/run paths (a dir, a blocking file, a
        // link): only the link itself goes, never its target.
        for dir in [home_dir(self.runtime), run_dir(self.runtime)] {
            if std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
                let _ = std::fs::remove_dir_all(&dir);
            } else {
                let _ = std::fs::remove_file(&dir);
            }
        }
        for log in ["xvfb.log", "dbus.log", "app.log"] {
            let _ = std::fs::remove_file(self.runtime.join(log));
        }
        if let Some(number) = self.number
            && !any_xserver_on(number)
        {
            let _ = std::fs::remove_file(self.x11.join(format!("X{number}")));
            let _ = std::fs::remove_file(lock_path(self.x11, number));
            let _ = std::fs::remove_file(fixed_socket(number));
            let _ = std::fs::remove_file(fixed_lock(number));
        }
    }
}

pub(super) fn capture_starts(pids: &[Option<u32>]) -> std::collections::BTreeMap<u32, u64> {
    let mut starts = std::collections::BTreeMap::new();
    for pid in pids.iter().flatten() {
        if let Some((_, start)) = state::proc_identity(*pid) {
            starts.insert(*pid, start);
        }
    }
    starts
}

/// Bus children D-Bus activation spawned outside the record (the AT-SPI
/// launcher and registry die with no one tracking them): kill the ones
/// provably ours — our private HOME plus a known bus program name. Anything
/// else with our HOME is left alone.
/// Sweep unrecorded strays: every process carrying our private HOME is ours
/// (the bus daemon, activated at-spi services, the app's children after
/// `sh -c` forks). Safe because the sweep runs either under the sandbox's
/// own PID namespace (production worker) or with a unique runtime dir per
/// test; a bystander shell that merely mentions the dir keeps its own HOME
/// and is spared, as is this process itself. Xvfb is never swept (it keeps
/// the starter's HOME); it dies by its verified pid.
pub(super) fn kill_home_children(runtime: &Path) {
    // Joined, never formatted: a trailing slash on the runtime must not
    // produce a double slash the children's real HOME never has.
    let home_want = format!("HOME={}", home_dir(runtime).display());
    let me = std::process::id();
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == me || !state::pid_alive(pid) {
            continue;
        }
        let environ = std::fs::read(entry.path().join("environ")).unwrap_or_default();
        if environ
            .split(|byte| *byte == 0)
            .any(|var| var == home_want.as_bytes())
        {
            found.push(pid);
        }
    }
    kill_pids(&found);
}
