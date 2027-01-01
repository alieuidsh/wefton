//! A turn's channel folder leaves nothing in the temp folder, however the
//! turn ends: normal end, refused open, or killed mid-turn (the next start
//! reaps it). Each test tracks its own turn's folder, before and after.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const PROJ: &str = "project_6123456789abcdef0123456789abcdef";
const AGENT: &str = "agent_7123456789abcdef0123456789abcdef";

fn open_request(data: &Path) -> wefton_contracts::platform_records::BackendSpawnRequest {
    crate::role_boundary_acceptance::spawn_channel_request(data, PROJ, "worker", AGENT)
}

fn open_channel(
    data: &Path,
) -> Result<
    wefton_isolation_backends::worker_cli_mount::WorkerCliMount,
    wefton_foundation::core_error::WeftonError,
> {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    wefton::app_entry::worker_cli::open_with(&open_request(data), &binary)
}

#[test]
fn broker_dir_goes_with_a_normal_end() {
    let data = wefton_testkit::TempDir::new("tmpleak-normal");
    // One ask through the production wire (refused: not a request), then
    // the channel closes with the turn.
    let output = crate::role_boundary_acceptance::ChannelBroker::ask_or_refuse(
        data.as_ref(),
        PROJ,
        AGENT,
        "worker",
        b"not a request",
        false,
    );
    assert!(!output.status.success(), "a malformed ask is refused");
    let mount = open_channel(data.as_ref()).expect("production channel opens");
    // This turn's own folder: other tests may hold channels at the same
    // time, so only this folder is counted, before and after.
    let dir = mount.socket.parent().unwrap().to_path_buf();
    assert!(dir.exists(), "the turn holds its folder");
    assert!(
        dir.join("owner.lock").exists(),
        "the turn holds its owner lock"
    );
    drop(mount);
    assert!(!dir.exists(), "TMPLEFT 0: a normal end takes its folder");
}

/// `broker_*` folders below one parent only.
fn broker_folders_in(parent: &Path) -> Vec<PathBuf> {
    let Ok(rows) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    rows.flatten()
        .map(|row| row.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("broker_"))
        })
        .collect()
}

/// The child half of [`killed_turn_is_reaped_at_the_next_open`]: with the
/// hold variable set, open a production channel and sleep until killed.
/// A plain suite run returns at once.
#[test]
fn child_holds_channel() {
    let Some(data) = std::env::var_os("WEFTON_TMPLEAK_HOLD") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let mount = open_channel(Path::new(&data)).expect("child channel opens");
    eprintln!("tmpleak child holds {}", mount.socket.display());
    // Held until the parent kills us; never a timed sleep.
    loop {
        std::thread::park();
    }
}

#[test]
fn killed_turn_is_reaped_at_the_next_open() {
    let data = wefton_testkit::TempDir::new("tmpleak-kill");
    let mut child = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tmpleak_broker::child_holds_channel",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("WEFTON_TMPLEAK_HOLD", data.as_ref())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the turn holder");
    // The held folder is the one the child itself reports: other tests may
    // open channels at the same time, so a directory scan could pick theirs.
    let stderr = child.stderr.take().expect("child stderr");
    let said = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let writer = said.clone();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut stderr = stderr;
        let mut buf = [0u8; 1024];
        loop {
            match stderr.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    writer
                        .lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let held = loop {
        let out = said.lock().unwrap().clone();
        if let Some(line) = out
            .lines()
            .find(|line| line.contains("tmpleak child holds "))
        {
            let socket = line.rsplit_once("tmpleak child holds ").unwrap().1.trim();
            break PathBuf::from(socket).parent().unwrap().to_path_buf();
        }
        if let Some(status) = child.try_wait().expect("poll the child") {
            panic!("the holder exited ({status}) before holding: {out}");
        }
        assert!(
            Instant::now() < deadline,
            "the child never held a channel folder: {out}"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    // End only the child this test started, then wait for it: the kernel
    // releases its owner lock with it, so the next start reaps it at once,
    // with no age to wait out. (Another test's start may reap it first;
    // either way a turn start takes it, which is what is asserted.)
    let pid = child.id();
    assert!(pid > 1, "a test ends only a child it started, id {pid}");
    child.kill().expect("kill the held turn");
    let _ = child.wait();
    let mount = open_channel(data.as_ref()).expect("the next turn opens");
    let next = mount.socket.parent().unwrap().to_path_buf();
    assert!(
        !held.exists(),
        "the next start reaps the killed turn's folder"
    );
    drop(mount);
    assert!(
        !next.exists(),
        "TMPLEFT 0: the reaping turn takes its own folder too"
    );
}

/// The child half of [`refused_open_leaves_no_dir`]: with a private
/// channel parent, refuse one open and census only that parent.
/// A plain suite run returns at once.
#[test]
fn child_refused_open() {
    let (Some(data), Some(parent)) = (
        std::env::var_os("WEFTON_TMPLEAK_REFUSED_DATA"),
        std::env::var_os("WEFTON_TMPLEAK_REFUSED_PARENT"),
    ) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let parent = PathBuf::from(parent);
    // Isolation first: any folder this child makes lands below its own
    // parent, never where siblings open.
    assert_eq!(
        wefton_isolation_backends::worker_cli_mount::channel_parent_dir(),
        parent,
        "the child opens below its private parent"
    );
    let mut request = open_request(Path::new(&data));
    request.work.project_id = "project_other".to_string();
    assert!(
        wefton::app_entry::worker_cli::open(
            &request,
            wefton::app_entry::tool_servers::TurnCovers::default()
        )
        .is_err(),
        "a scope mismatch is refused"
    );
    let left = broker_folders_in(&parent);
    assert!(left.is_empty(), "a refused open adds no folder: {left:?}");
}

#[test]
fn refused_open_leaves_no_dir() {
    // The validating entry refuses before it creates: the scope check in
    // `open` runs before the folder is made. The refused open runs in a
    // child with a private channel parent, so the census covers only
    // folders this test could have made — siblings opening beside it in
    // the shared parents never pollute it.
    let data = wefton_testkit::TempDir::new("tmpleak-refused");
    let parent = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let status = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tmpleak_broker::child_refused_open",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("WEFTON_TMPLEAK_REFUSED_DATA", data.as_ref())
        .env("WEFTON_TMPLEAK_REFUSED_PARENT", parent.path())
        .env("XDG_RUNTIME_DIR", parent.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("spawn the refused-open child");
    assert!(status.success(), "the refused open leaves no folder");
    let left = broker_folders_in(parent.path());
    assert!(left.is_empty(), "a refused open adds no folder: {left:?}");
}

#[test]
fn two_starts_at_once_both_open_and_both_clean() {
    let data = wefton_testkit::TempDir::new("tmpleak-race");
    let (first, second) = std::thread::scope(|scope| {
        let one = scope.spawn(|| open_channel(data.as_ref()));
        let two = scope.spawn(|| open_channel(data.as_ref()));
        (one.join().unwrap(), two.join().unwrap())
    });
    let first = first.expect("the first start opens");
    let second = second.expect("the second start opens");
    let one = first.socket.parent().unwrap().to_path_buf();
    let two = second.socket.parent().unwrap().to_path_buf();
    assert_ne!(one, two, "two starts hold two folders");
    drop(first);
    drop(second);
    assert!(!one.exists(), "TMPLEFT 0: the first takes its folder");
    assert!(!two.exists(), "TMPLEFT 0: the second takes its folder");
}

/// Lasting form of the review's `rvq_full_backlog_does_not_hang_the_reap`:
/// one turn's agent floods its own socket, and another turn still starts
/// at once, because the clean-up never connects to any socket.
#[test]
fn full_backlog_does_not_hang_the_next_start() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let data = wefton_testkit::TempDir::new("tmpleak-flood");
    let mount = open_channel(data.as_ref()).expect("the flooded turn opens");
    let dir = mount.socket.parent().unwrap().to_path_buf();
    // Hammer the socket from eight threads: their aggregate connect rate
    // beats the server's accept rate, so the queue stays full. Each
    // connection closes at once (a queued connection waits for the accept
    // either way), so no fd table fills.
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let full = std::sync::Arc::new(AtomicUsize::new(0));
    let gone = std::sync::Arc::new(AtomicUsize::new(0));
    let mut flooders = Vec::new();
    for _ in 0..8 {
        let (stop, full, gone) = (stop.clone(), full.clone(), gone.clone());
        let socket = mount.socket.clone();
        flooders.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match flood_connect(&socket) {
                    Flood::Queued(fd) => drop(fd),
                    Flood::Full => {
                        full.fetch_add(1, Ordering::Relaxed);
                    }
                    Flood::Gone => {
                        gone.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }
    // The queue is proven full before the next turn starts.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if full.load(Ordering::Relaxed) >= 128 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the queue never fills (full {}, gone {})",
            full.load(Ordering::Relaxed),
            gone.load(Ordering::Relaxed)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // Another turn starts while the flood holds the queue full.
    let full_before = full.load(Ordering::Relaxed);
    let data_path = data.as_ref().to_path_buf();
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let outcome = open_channel(&data_path).map(|mount| mount.socket);
        let _ = send.send(outcome.map_err(|error| error.message.clone()));
    });
    let start = Instant::now();
    let next = recv
        .recv_timeout(Duration::from_secs(60))
        .expect("the next turn starts while the first is flooded");
    let elapsed = start.elapsed();
    let next = next.expect("the next turn opens");
    let next_dir = next.parent().unwrap().to_path_buf();
    assert_ne!(next_dir, dir, "the next turn holds its own folder");
    assert!(
        elapsed < Duration::from_secs(45),
        "the next turn starts at once, not after the flood: {elapsed:?}"
    );
    assert!(
        full.load(Ordering::Relaxed) > full_before,
        "the queue stayed full while the next turn started"
    );
    stop.store(true, Ordering::Relaxed);
    for flooder in flooders {
        let _ = flooder.join();
    }
    drop(mount);
    assert!(
        !dir.exists(),
        "TMPLEFT 0: the flooded turn takes its folder"
    );
    assert!(
        !next_dir.exists(),
        "TMPLEFT 0: the next turn takes its folder"
    );
}

enum Flood {
    Queued(std::os::fd::OwnedFd),
    Full,
    Gone,
}

/// One non-blocking connection to a channel socket: queued, refused by a
/// full queue, or gone (any other outcome, counted but never fatal).
#[allow(unsafe_code)]
fn flood_connect(socket: &Path) -> Flood {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: a fresh socket fd, closed on every path that keeps no `OwnedFd`.
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Flood::Gone;
    }
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let path = socket.as_os_str().as_bytes();
    if path.len() >= addr.sun_path.len() {
        unsafe {
            libc::close(fd);
        }
        return Flood::Gone;
    }
    for (slot, byte) in addr.sun_path.iter_mut().zip(path.iter()) {
        *slot = *byte as libc::c_char;
    }
    let len = std::mem::size_of::<libc::sa_family_t>() + path.len() + 1;
    // SAFETY: `addr` is a valid socket address of `len` bytes.
    let rc = unsafe {
        libc::connect(
            fd,
            &addr as *const libc::sockaddr_un as *const libc::sockaddr,
            len as libc::socklen_t,
        )
    };
    if rc == 0 {
        // SAFETY: `fd` is open and ours; the `OwnedFd` closes it.
        return Flood::Queued(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) });
    }
    let error = std::io::Error::last_os_error();
    unsafe {
        libc::close(fd);
    }
    if error.raw_os_error() == Some(libc::EAGAIN) {
        Flood::Full
    } else {
        Flood::Gone
    }
}
