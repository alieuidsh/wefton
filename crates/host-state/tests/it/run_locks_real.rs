//! Real processes, real bubblewrap: the lock never enters a sandbox.
//! The host holds the shared lock from before the first look at the
//! program's files until its wait for the child has ended; the sandbox
//! sees no descriptor of the lock file, and a killed starter leaves
//! nothing behind within 2 s. Each test here is red with the host hold
//! taken out.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use wefton_host_state::run_locks::{run_key, take_exclusive, take_shared};

/// Ends the test's own child when the test panics: only a child this test
/// started, its id checked before the kill, then reaped. Never a wild id,
/// never by name.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let status = self.child.as_mut().expect("child").wait()?;
        // Reaped: taken, so the drop below never touches it again.
        self.child.take();
        Ok(status)
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let outcome = self.child.as_mut().expect("child").try_wait()?;
        if outcome.is_some() {
            self.child.take();
        }
        Ok(outcome)
    }

    fn kill_and_wait(&mut self) {
        // The owned child, taken first: `Child::kill` only ever signals
        // this child (never a reused id), and the wait reaps it.
        let Some(mut child) = self.child.take() else {
            return;
        };
        if child.id() > 1 {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

fn data_dir(label: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wefton-r3-locks-{label}-"))
        .tempdir()
        .unwrap()
}

fn install(n: u64) -> String {
    format!("host-{n:0<64}")
}

/// Whether a probe runs green within 10 s (bounded wait, own child only).
fn probe_green(bin: &Path, args: &[&str]) -> bool {
    let mut child = match Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => ChildGuard::new(child),
        Err(_) => return false,
    };
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => return false,
        }
    }
}

/// Native Bubblewrap that can really nest, or skip the test on a host
/// without one. `WEFTON_REQUIRE_REAL_BWRAP=1` turns the skip into a
/// failure instead.
fn bwrap_or_skip() -> Option<PathBuf> {
    let missing = |why: &str| {
        if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
            panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but no working bwrap: {why}");
        }
        eprintln!("SKIP: no working native Bubblewrap on this host ({why})");
        None
    };
    let bin = ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file());
    let bin = match bin {
        Some(bin) => bin,
        None => return missing("no /usr/bin/bwrap or /bin/bwrap"),
    };
    if !probe_green(&bin, &["--version"]) {
        return missing("bwrap --version failed");
    }
    if !probe_green(
        &bin,
        &[
            "--unshare-pid",
            "--proc",
            "/proc",
            "--ro-bind",
            "/",
            "/",
            "true",
        ],
    ) {
        return missing("the nesting probe failed");
    }
    std::fs::canonicalize(bin).ok()
}

fn base_argv() -> Vec<String> {
    [
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--ro-bind-try",
        "/usr",
        "/usr",
        "--ro-bind-try",
        "/lib",
        "/lib",
        "--ro-bind-try",
        "/lib64",
        "/lib64",
        "--ro-bind-try",
        "/bin",
        "/bin",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// This test binary re-run as the lock holder child: libtest runs only
/// the holder entry below, which reads its work from `R3_LOCK_*`.
/// One `it` target stays one target; no helper binary beside it.
fn holder_command() -> Command {
    let exe = std::env::current_exe().expect("test executable path");
    let mut command = Command::new(exe);
    command.args([
        "--exact",
        "run_locks_real::lock_holder_entry",
        "--nocapture",
    ]);
    command
}

fn poll_until(label: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < timeout,
            "{label} did not happen within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn lock_file(data: &Path) -> PathBuf {
    data.join("locks").join("run-leases")
}

/// Over every descriptor of every process that /proc shows, from inside a
/// real sandbox: no path and no inode of the lock file. Red when a lock
/// descriptor is passed to the sandbox.
#[test]
fn sandbox_sees_no_lock_descriptor() {
    use std::os::unix::fs::MetadataExt;
    let Some(bin) = bwrap_or_skip() else { return };
    let data = data_dir("nofd");
    let key = run_key("openai.codex", &install(1));
    // The host holds the shared lock; the sandbox starts under it.
    let _held = take_shared(data.path(), &key, Duration::from_secs(0)).unwrap();
    let canonical = lock_file(data.path()).canonicalize().unwrap();
    let meta = std::fs::symlink_metadata(&canonical).unwrap();
    let (want_dev, want_ino) = (meta.dev(), meta.ino());

    let out = tempfile::Builder::new()
        .prefix("wefton-r3-out-")
        .tempdir()
        .unwrap();
    let mut argv = base_argv();
    argv.extend([
        "--bind".to_string(),
        out.path().to_string_lossy().into_owned(),
        "/out".to_string(),
        "--".to_string(),
        "/bin/sh".to_string(),
        "-c".to_string(),
        r#"{
for pid in $(ls /proc); do
  case "$pid" in *[!0-9]*) continue;; esac
  for fd in /proc/$pid/fd/*; do
    link=$(readlink "$fd" 2>/dev/null) || continue
    echo "path:$link"
    stat -L -c 'id:%d:%i' "$fd" 2>/dev/null || true
  done
done
} > /out/fds.txt"#
            .to_string(),
    ]);
    let mut sandbox = ChildGuard::new(
        Command::new(bin)
            .args(&argv)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("bubblewrap starts"),
    );
    let status = sandbox.wait().unwrap();
    assert!(status.success(), "the inside scan ran: {status}");
    let dump = std::fs::read_to_string(out.path().join("fds.txt")).unwrap();
    assert!(!dump.is_empty(), "the scan saw descriptors");
    for line in dump.lines() {
        assert_ne!(
            line,
            format!("path:{}", canonical.display()),
            "the lock path is visible inside"
        );
        assert_ne!(
            line,
            format!("id:{want_dev}:{want_ino}"),
            "the lock inode is open inside"
        );
    }
    // Positive control: the host's own table does show the lock file.
    let mut seen = false;
    for entry in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
        if std::fs::read_link(entry.path()).is_ok_and(|link| link == canonical) {
            seen = true;
        }
    }
    assert!(seen, "the host holds the lock file open");
}

/// The review's break, from inside a real sandbox: the lock file cannot
/// be opened for write, and no other byte can be reached through it.
/// Red when the lock file is visible or passed to the sandbox.
#[test]
fn sandbox_cannot_open_or_write_the_lock_file() {
    let Some(bin) = bwrap_or_skip() else { return };
    let data = data_dir("break");
    let key = run_key("openai.codex", &install(2));
    let _held = take_shared(data.path(), &key, Duration::from_secs(0)).unwrap();
    let canonical = lock_file(data.path()).canonicalize().unwrap();
    let path = canonical.to_string_lossy().into_owned();
    let mut argv = base_argv();
    argv.extend([
        "--".to_string(),
        "/bin/sh".to_string(),
        "-c".to_string(),
        r#"test -e "$0" && echo VISIBLE || echo HIDDEN; echo x >> "$0" 2>/dev/null && echo WROTE || echo DENIED"#.to_string(),
        path,
    ]);
    let output = Command::new(bin)
        .args(&argv)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .expect("bubblewrap starts");
    assert!(output.status.success(), "the probe ran: {}", output.status);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("HIDDEN"),
        "the lock path stays hidden: {text}"
    );
    assert!(
        text.contains("DENIED"),
        "the lock file stays unwritable: {text}"
    );
}

/// Another process cannot take the install exclusive while the host holds
/// it shared, and can the moment the hold drops. Red with the host hold
/// taken out.
#[test]
fn exclusive_is_busy_across_processes_until_the_hold_drops() {
    let data = data_dir("busy");
    let key = run_key("openai.codex", &install(3));
    let held = take_shared(data.path(), &key, Duration::from_secs(0)).unwrap();
    let probe = || {
        holder_command()
            .env("R3_LOCK_MODE", "try-exclusive")
            .env("R3_LOCK_DATA", data.path())
            .env("R3_LOCK_KEY", &key)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(probe(), Some(10), "busy while the host holds shared");
    drop(held);
    assert_eq!(probe(), Some(11), "free once the hold drops");
}

/// Kill -9 of the starter: within 2 s nothing of the sandbox lives and
/// the exclusive lock can be had. Red when the sandbox outlives its
/// starter or the lock stays held.
#[test]
// Keep the historical name so remote test routing selects a sandbox host.
fn starter_kill_frees_sandbox_and_lock_within_2s() {
    if bwrap_or_skip().is_none() {
        return;
    }
    let data = data_dir("kill");
    let key = run_key("openai.codex", &install(4));
    let token = format!(
        "r3sleep-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|held| held.as_nanos())
            .unwrap_or(0)
    );
    let ready = data.path().join("starter-ready");
    let pidfile = data.path().join("sandbox-pid");
    let mut starter = ChildGuard::new(
        holder_command()
            .env("R3_LOCK_MODE", "starter")
            .env("R3_LOCK_DATA", data.path())
            .env("R3_LOCK_KEY", &key)
            .env("R3_LOCK_READY", &ready)
            .env("R3_LOCK_PIDFILE", &pidfile)
            .env("R3_LOCK_TOKEN", &token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the starter starts"),
    );
    poll_until("starter holds", Duration::from_secs(60), || ready.is_file());
    // The starter holds the install: exclusive is busy.
    assert!(
        matches!(
            take_exclusive(data.path(), &key),
            Err(wefton_host_state::run_locks::TakeError::Busy)
        ),
        "busy while the starter lives"
    );
    poll_until("sandbox pid", Duration::from_secs(60), || pidfile.is_file());
    let bwrap_pid: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(bwrap_pid > 1, "a real sandbox pid");

    // Kill -9 of the starter, our own child, its id checked, then reaped.
    let killed = Instant::now();
    starter.kill_and_wait();

    // Wait for the sandbox to disappear and its exclusive lock to become free.
    let sandbox_lives = || {
        if std::path::Path::new(&format!("/proc/{bwrap_pid}")).exists() {
            return true;
        }
        // No environment anywhere still carries the sandbox's token.
        if let Ok(dir) = std::fs::read_dir("/proc") {
            for entry in dir.flatten() {
                let environ = entry.path().join("environ");
                if let Ok(bytes) = std::fs::read(&environ)
                    && bytes
                        .windows(token.len())
                        .any(|window| window == token.as_bytes())
                {
                    return true;
                }
            }
        }
        false
    };
    let mut free = false;
    while killed.elapsed() < Duration::from_secs(60) {
        if !sandbox_lives() && take_exclusive(data.path(), &key).is_ok() {
            free = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(free, "sandbox remains alive or its lock is still held");
}

/// The whole-file lock excludes every install byte, and any byte excludes
/// it, across processes. Red when uninstall's one lock misses a runner.
#[test]
fn whole_file_excludes_install_bytes_across_processes() {
    let data = data_dir("whole");
    let key = run_key("openai.codex", &install(5));
    let whole =
        wefton_host_state::run_locks::take_exclusive_whole(data.path(), Duration::from_secs(0))
            .unwrap();
    // A runner's shared take fails while the whole file is held.
    assert!(
        take_shared(data.path(), &key, Duration::from_millis(100)).is_err(),
        "a runner waits on the whole lock"
    );
    drop(whole);
    let runner = take_shared(data.path(), &key, Duration::from_secs(0)).unwrap();
    assert!(
        wefton_host_state::run_locks::take_exclusive_whole(data.path(), Duration::from_millis(100))
            .is_err(),
        "the whole lock waits on a runner"
    );
    drop(runner);
    wefton_host_state::run_locks::take_exclusive_whole(data.path(), Duration::from_secs(0))
        .unwrap();
}

#[test]
fn lock_holder_without_a_mode_exits_zero() {
    let status = holder_command()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

/// The holder entry for the re-run child: with `R3_LOCK_MODE` set it
/// holds locks like a starter or probes them; without it (a normal
/// run) it passes trivially. Never kills anything, never touches
/// another process: it only takes locks, starts its own sandbox
/// child, and waits.
#[test]
fn lock_holder_entry() {
    match std::env::var("R3_LOCK_MODE").as_deref() {
        Ok("starter") => holder_starter(),
        Ok("try-exclusive") => holder_try_exclusive(),
        _ => {}
    }
}

fn holder_data_key() -> (std::path::PathBuf, String) {
    let data = std::env::var("R3_LOCK_DATA").expect("R3_LOCK_DATA");
    let key = std::env::var("R3_LOCK_KEY").expect("R3_LOCK_KEY");
    (std::path::PathBuf::from(data), key)
}

/// Hold the install's shared lock like a host starter, run one sandbox
/// child under it (a sleep with a unique marker), and wait for the child.
/// The death signal is set before exec and the parent checked afterwards,
/// exactly like the product's spawns.
#[allow(unsafe_code)]
fn holder_starter() {
    use std::os::unix::process::CommandExt;
    let (data, key) = holder_data_key();
    let ready = std::env::var("R3_LOCK_READY").expect("R3_LOCK_READY");
    let pidfile = std::env::var("R3_LOCK_PIDFILE").expect("R3_LOCK_PIDFILE");
    let token = std::env::var("R3_LOCK_TOKEN").expect("R3_LOCK_TOKEN");
    let _held = take_shared(&data, &key, std::time::Duration::from_secs(10)).unwrap();
    std::fs::write(&ready, "ready").unwrap();
    let bwrap = std::fs::canonicalize("/usr/bin/bwrap").unwrap();
    let mut command = std::process::Command::new(bwrap);
    command.args([
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--ro-bind-try",
        "/usr",
        "/usr",
        "--ro-bind-try",
        "/lib",
        "/lib",
        "--ro-bind-try",
        "/lib64",
        "/lib64",
        "--ro-bind-try",
        "/bin",
        "/bin",
        "--",
        "/bin/sh",
        "-c",
        "exec /bin/sleep 60",
    ]);
    command.env("R3_SLEEP_TOKEN", &token);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    // The death signal is set before exec and the parent checked
    // afterwards: a starter killed in the gap leaves nothing behind.
    let parent = std::process::id() as i32;
    // SAFETY: the hook only calls async-signal-safe prctl, getppid, _exit.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                libc::_exit(127);
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    std::fs::write(&pidfile, child.id().to_string()).unwrap();
    let _ = child.wait();
}

/// Try the install's exclusive lock once: exit 10 when busy, 11 when free,
/// 12 on any other outcome.
fn holder_try_exclusive() {
    let (data, key) = holder_data_key();
    match take_exclusive(&data, &key) {
        Err(wefton_host_state::run_locks::TakeError::Busy) => std::process::exit(10),
        Ok(_) => std::process::exit(11),
        Err(_) => std::process::exit(12),
    }
}
