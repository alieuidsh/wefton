//! One sandboxed chrome-headless-shell per space (design
//! sections 4 and 5). The browser runs inside the space bubblewrap sandbox
//! with a fresh profile in the space dir, no host display, no host D-Bus and
//! downloads confined to the space. A small detached holder keeps the
//! browser alive between CLI calls, closes it after five idle minutes, and
//! `browser close` ends the whole process tree at once.

mod actions;
mod arguments;
mod binds;
mod launch;
mod page;
mod process;
mod sandbox;
mod screenshot;
mod snapshot;
mod socket_dir;
mod state;
mod watchdog;

pub use actions::*;
pub use arguments::*;
pub use binds::*;
pub use launch::*;
pub use page::*;
pub use process::*;
pub use sandbox::*;
pub use screenshot::*;
pub use snapshot::*;
pub use socket_dir::*;
pub use state::*;
pub use watchdog::*;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Idle limit before the holder closes the browser (design section 4).
pub const IDLE_LIMIT_SECS: u64 = 5 * 60;
const READY_LIMIT_SECS: u64 = 30;

/// Full control socket path for one space, as recorded in the session.
/// A runtime directory so long that the socket path would exceed the
/// Unix limit falls back to the short per-user base.
pub fn sock_path_for(data_dir: &Path, space: &str) -> PathBuf {
    sock_path_for_bases(&sock_base(), &short_sock_base(), data_dir, space)
}

fn sock_path_for_bases(base: &Path, short_base: &Path, data_dir: &Path, space: &str) -> PathBuf {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(format!("{}\0{space}", data_dir.display()).as_bytes());
    let hash: String = digest
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let sock = base.join(&hash).join("cdp.sock");
    if path_bytes(&sock) <= SOCK_PATH_MAX_BYTES || base == short_base {
        return sock;
    }
    short_base.join(&hash).join("cdp.sock")
}

/// Create `path` (and every missing ancestor) with mode 0700 when it
/// does not exist, then verify it and every ancestor above it. A
/// pre-existing directory is never chmod'ed: if it is loose, a link, a
/// non-directory, or another user's directory it is refused. Only a
/// directory this call creates may end up 0700, and a directory that
/// appears by race (`AlreadyExists`) is verified exactly like a
/// pre-existing one before it is trusted.
#[cfg(unix)]
pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), WeftonError> {
    use std::os::unix::fs::DirBuilderExt as _;
    // Refuse a linked or replaceable ancestor before creating anything
    // inside it.
    verify_ancestors(path)?;
    let mut missing: Vec<&Path> = Vec::new();
    let mut cursor = Some(path);
    while let Some(current) = cursor {
        match std::fs::symlink_metadata(current) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(current);
                cursor = current.parent();
            }
            Err(error) => return Err(engine_err(error)),
        }
    }
    for component in missing.iter().rev() {
        match std::fs::DirBuilder::new().mode(0o700).create(component) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // Raced creation: the directory is not ours to chmod,
                // so it must already be a private directory.
                check_private_dir(component)?;
            }
            Err(error) => return Err(engine_err(error)),
        }
    }
    // Every ancestor this call created must be private, and the
    // ancestors above them must still be unreplaceable.
    for component in &missing {
        if *component != path {
            check_private_dir(component)?;
        }
    }
    verify_ancestors(path)?;
    check_private_dir(path)
}

#[cfg(not(unix))]
fn ensure_private_dir(path: &Path) -> Result<(), WeftonError> {
    std::fs::create_dir_all(path).map_err(engine_err)
}

/// End one recorded tree and prove it gone, or name what is left.
fn end_tree((pid, start): (u32, u64)) -> Result<(), WeftonError> {
    use wefton_process::kill_tree::{TreeEndMode, TreeEndVerdict, end_recorded_tree};
    use wefton_process::proc_ref::{AdoptResult, ProcRef};
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    // Pin the recorded incarnation first: a gone number means the browser
    // is already closed; a recycled number (a new holder under the old
    // start) means the recorded tree is gone and the stranger is never
    // touched; a refused number is never signalled.
    let pinned = match ProcRef::adopt_current(pid) {
        AdoptResult::Gone => {
            // The number names nothing now, but the recorded tree may
            // still have strays in the group it led (pgid == pid while
            // live): name them instead of reporting the browser closed.
            // Never signal them: the group number may already belong to
            // somebody else, so only members born no earlier than the
            // recorded root count as strays.
            #[cfg(target_os = "linux")]
            {
                match wefton_process::kill_tree::recorded_strays(pid, start) {
                    Ok(strays) => {
                        if strays.is_empty() {
                            return Ok(());
                        }
                        let pids: Vec<String> = strays.iter().map(u32::to_string).collect();
                        return Err(err(
                            ErrorCode::IoError,
                            &format!(
                                "The browser is not closed; these processes did not end: PID {}.",
                                pids.join(", ")
                            ),
                            &format!(
                                "瀏覽器尚未關閉；下列程序沒有結束：PID {}。",
                                pids.join(", ")
                            ),
                            "browser_close_unconfirmed",
                        ));
                    }
                    Err(reason) => {
                        return Err(err(
                            ErrorCode::IoError,
                            &format!(
                                "The browser is not closed; these processes did not end: PID {pid}: {reason}."
                            ),
                            &format!("瀏覽器尚未關閉；下列程序沒有結束：PID {pid}：{reason}。"),
                            "browser_close_unconfirmed",
                        ));
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                return Ok(());
            }
        }
        AdoptResult::Live(pinned) if pinned.start() == start => pinned,
        AdoptResult::Live(_) => return Ok(()),
        AdoptResult::Refused => {
            return Err(err(
                ErrorCode::IoError,
                &format!(
                    "The browser is not closed; these processes did not end: PID {pid}: refused to signal."
                ),
                &format!("瀏覽器尚未關閉；下列程序沒有結束：PID {pid}：拒絕發送信號。"),
                "browser_close_unconfirmed",
            ));
        }
    };
    let left = match end_recorded_tree(&pinned, TreeEndMode::Kill, deadline) {
        TreeEndVerdict::ProvenEmpty => return Ok(()),
        TreeEndVerdict::StillAlive(alive) => {
            let pids: Vec<String> = alive.keys().map(u32::to_string).collect();
            format!("PID {}", pids.join(", "))
        }
        TreeEndVerdict::Unconfirmed(names) => {
            let pids: Vec<String> = names.keys().map(u32::to_string).collect();
            format!("PID {}", pids.join(", "))
        }
        TreeEndVerdict::NotProvable(reason) => format!("PID {pid}: {reason}"),
    };
    Err(err(
        ErrorCode::IoError,
        &format!("The browser is not closed; these processes did not end: {left}."),
        &format!("瀏覽器尚未關閉；下列程序沒有結束：{left}。"),
        "browser_close_unconfirmed",
    ))
}

/// In-sandbox host entry point (`--wefton-browser-in-sandbox <sock>
/// <token> [--work-folder <dir>] [--allow-private-network] --
/// <argv...>`). It runs inside the sandbox, starts the browser with
/// the debugging pipe on its file descriptors 3 and 4, and forwards
/// the space Unix socket to that pipe. A client must present the
/// session token as its first line; connections without it are
/// dropped before a single debugging byte is forwarded. It exits when
/// the browser command exits.
pub fn run_in_sandbox_host(
    sock: &Path,
    token: &str,
    env: &InSandboxEnv,
    argv: &[std::ffi::OsString],
) -> i32 {
    use std::io::Read as _;
    use std::os::unix::net::UnixListener;
    let Some((program, rest)) = argv.split_first() else {
        return 1;
    };
    let (cmd_read, cmd_write) = match pipe_pair() {
        Some(pair) => pair,
        None => return 1,
    };
    let (evt_read, evt_write) = match pipe_pair() {
        Some(pair) => pair,
        None => return 1,
    };
    let mut command = std::process::Command::new(program);
    command.args(rest);
    // The built-in engine's file and network rule, from the open that
    // launched it. The downloaded browser ignores both variables.
    if let Some(folder) = &env.work_folder {
        command.env(crate::turn_supervisor::WORK_FOLDER_ENV, folder);
    }
    if env.allow_private_network {
        command.env("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
    }
    if let Some(libs) = library_dir(Path::new(program)) {
        command.env("LD_LIBRARY_PATH", libs);
    }
    #[allow(unsafe_code)]
    unsafe {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;
        let read_fd = cmd_read.as_raw_fd();
        let write_fd = evt_write.as_raw_fd();
        command.pre_exec(move || {
            // Move sources out of the way first: a dup2 onto the same
            // descriptor is a no-op and would keep O_CLOEXEC, losing
            // the pipe at exec.
            let mut read_fd = read_fd;
            let mut write_fd = write_fd;
            if read_fd == 4 {
                read_fd = libc::dup(read_fd);
                if read_fd == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if write_fd == 3 {
                write_fd = libc::dup(write_fd);
                if write_fd == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if libc::dup2(read_fd, 3) == -1 || libc::dup2(write_fd, 4) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(3, libc::F_SETFD, 0) == -1 || libc::fcntl(4, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return 1,
    };
    drop(cmd_read);
    drop(evt_write);
    let _ = std::fs::remove_file(sock);
    if let Some(parent) = sock.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let listener = match UnixListener::bind(sock) {
        Ok(listener) => listener,
        Err(_) => {
            let _ = child.kill();
            return 1;
        }
    };
    if listener.set_nonblocking(true).is_err() {
        let _ = child.kill();
        return 1;
    }
    // One permanent reader: browser pipe bytes go to whichever client
    // is currently connected (clients are served one at a time).
    let active: std::sync::Arc<std::sync::Mutex<Option<std::os::unix::net::UnixStream>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    {
        let active = active.clone();
        let mut source = evt_read;
        std::thread::spawn(move || {
            let mut chunk = [0_u8; 16384];
            loop {
                match source.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(count) => {
                        if let Ok(guard) = active.lock()
                            && let Some(mut stream) = guard.as_ref()
                        {
                            use std::io::Write as _;
                            let _ = stream.write_all(&chunk[..count]);
                        }
                    }
                    Err(_) => return,
                }
            }
        });
    }
    let cmd_write = std::sync::Arc::new(std::sync::Mutex::new(cmd_write));
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return status.code().unwrap_or(1);
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                // The first line must be the session token handshake.
                let mut line = Vec::new();
                let mut byte = [0_u8; 1];
                let mut accepted = false;
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .ok();
                loop {
                    match stream.read(&mut byte) {
                        Ok(0) => break,
                        Ok(_) => {
                            if byte[0] == b'\n' {
                                accepted = crate::browser_cdp::handshake_ok(
                                    &String::from_utf8_lossy(&line),
                                    token,
                                );
                                break;
                            }
                            line.push(byte[0]);
                            if line.len() > 128 {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if !accepted {
                    continue;
                }
                stream.set_read_timeout(None).ok();
                if let Ok(mut guard) = active.lock() {
                    *guard = stream.try_clone().ok();
                }
                let writer = cmd_write.clone();
                let mut client = stream;
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let done_writer = done.clone();
                std::thread::spawn(move || {
                    let mut chunk = [0_u8; 16384];
                    loop {
                        match client.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(count) => {
                                use std::io::Write as _;
                                if let Ok(mut sink) = writer.lock() {
                                    let _ = sink.write_all(&chunk[..count]);
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    done_writer.store(true, std::sync::atomic::Ordering::SeqCst);
                });
                // Serve this one client until it disconnects or the
                // browser exits; only then accept the next connection.
                loop {
                    if let Ok(Some(status)) = child.try_wait() {
                        if let Ok(mut guard) = active.lock() {
                            *guard = None;
                        }
                        return status.code().unwrap_or(1);
                    }
                    if done.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                if let Ok(mut guard) = active.lock() {
                    *guard = None;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                return 1;
            }
        }
    }
}

fn start_holder(session_path: &Path) -> Result<(), WeftonError> {
    let exe = std::env::current_exe().map_err(engine_err)?;
    let mut command = std::process::Command::new("setsid");
    command
        .arg("-f")
        .arg(&exe)
        .arg("--wefton-browser-watchdog")
        .arg(session_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            let _ = child.wait();
            Ok(())
        }
        Err(_) => {
            let mut fallback = std::process::Command::new(&exe);
            fallback
                .arg("--wefton-browser-watchdog")
                .arg(session_path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            fallback.spawn().map_err(engine_err)?;
            Ok(())
        }
    }
}

/// Start the built-in browser of this sandbox, or use the one that runs.
fn ensure_embedded(data_dir: &Path) -> Result<RunningBrowser, WeftonError> {
    if crate::turn_supervisor::door_present() {
        match ensure_turn() {
            Ok(running) => return Ok(running),
            Err(TurnAttempt::Failed(error)) => return Err(error),
            Err(TurnAttempt::NoDoor) => {}
        }
    }
    let lay = layout(data_dir, SANDBOX_SPACE, None);
    std::fs::create_dir_all(&lay.root).map_err(engine_err)?;
    std::fs::create_dir_all(&lay.control_dir).map_err(engine_err)?;
    let previous = read_session(&lay.session_file);
    let epoch = previous
        .as_ref()
        .and_then(|value| value.get("ref_epoch")?.as_u64())
        .unwrap_or(0);
    if let Some(token) = previous
        .as_ref()
        .and_then(|session| reusable_token(session, &lay, "sandbox", false, None, None))
        && cdp_ready(&lay, &token)
    {
        return Ok(RunningBrowser {
            token,
            ref_epoch: epoch,
            lay,
        });
    }
    close_session(&lay)?;
    prepare_sock_dir(&lay.sock)?;
    let _ = std::fs::remove_file(reason_path(&lay.control_dir));
    let token = new_token()?;
    // The program as it runs, not by a name that may have moved.
    let exe = std::env::current_exe().map_err(engine_err)?;
    let argv = guest_argv(&exe, &lay, &token, engine_payload(&exe));
    let output =
        std::fs::File::create(lay.control_dir.join("browser-output.log")).map_err(engine_err)?;
    let mut command = std::process::Command::new(&argv[0]);
    command
        .args(&argv[1..])
        // The sandbox's network is the rule: what its agent can reach, its
        // browser can, a server on 127.0.0.1 included.
        .env("OBSCURA_ALLOW_PRIVATE_NETWORK", "1")
        // The engine's file policy confines file: loads to this folder.
        .env(
            crate::turn_supervisor::WORK_FOLDER_ENV,
            work_folder().unwrap_or_else(|_| std::env::current_dir().unwrap_or_default()),
        )
        .env(
            crate::browser_embedded::REASON_ENV,
            reason_path(&lay.control_dir),
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(output);
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(engine_err)?;
    write_session(
        &lay.session_file,
        &serde_json::json!({
            "space": SANDBOX_SPACE,
            "cdp_token": token,
            "cdp_sock": lay.sock.to_string_lossy(),
            "network": "sandbox",
            "profile": lay.profile.to_string_lossy(),
            "pid": child.id(),
            "pid_start": proc_start_time(child.id()),
            "ref_epoch": epoch + 1,
            "url": "about:blank",
            "title": "",
            "last_activity": now_secs(),
            "close_requested": false,
        }),
    )?;
    let start = std::time::Instant::now();
    while !cdp_ready(&lay, &token) {
        if child.try_wait().map_err(engine_err)?.is_some()
            || start.elapsed() > std::time::Duration::from_secs(READY_LIMIT_SECS)
        {
            let lines = std::fs::read_to_string(lay.control_dir.join("browser-output.log"))
                .unwrap_or_default();
            let last: Vec<&str> = lines.lines().rev().take(5).collect();
            return Err(why_it_ended(data_dir).unwrap_or_else(|| {
                engine_err(format!(
                    "the built-in browser did not start: {}",
                    last.into_iter().rev().collect::<Vec<_>>().join(" / ")
                ))
            }));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(RunningBrowser {
        token,
        ref_epoch: epoch + 1,
        lay,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_reuse_requires_same_project_folder() {
        let data = Path::new("/tmp/wefton-reuse-root");
        let lay = layout(data, "space-a", None);
        let session = |root: Option<&str>| {
            let mut value = serde_json::json!({
                "cdp_token": "0123456789abcdef",
                "cdp_sock": lay.sock.to_string_lossy(),
                "network": "full",
                "profile": lay.profile.to_string_lossy(),
            });
            if let Some(root) = root {
                value["file_root"] = serde_json::json!(root);
            }
            value
        };
        let shop = Some(PathBuf::from("/home/tester/projects/shop"));
        let other = Some(PathBuf::from("/home/tester/projects/other"));
        let none: Option<PathBuf> = None;
        // Same folder reuses; a moved project relaunches.
        assert!(
            reusable_token(
                &session(Some("/home/tester/projects/shop")),
                &lay,
                "full",
                false,
                Some(&shop),
                None
            )
            .is_some()
        );
        assert!(
            reusable_token(
                &session(Some("/home/tester/projects/shop")),
                &lay,
                "full",
                false,
                Some(&other),
                None
            )
            .is_none()
        );
        // No folder reuses only a folder-less session.
        assert!(reusable_token(&session(None), &lay, "full", false, Some(&none), None).is_some());
        assert!(
            reusable_token(
                &session(Some("/home/tester/projects/shop")),
                &lay,
                "full",
                false,
                Some(&none),
                None
            )
            .is_none()
        );
        // Verbs never compare folders.
        assert!(
            reusable_token(
                &session(Some("/home/tester/projects/shop")),
                &lay,
                "full",
                true,
                Some(&other),
                None
            )
            .is_some()
        );
    }

    #[test]
    fn unit_launch_scope_narrows_to_the_page() {
        use crate::web_fetch::PageKind;
        use wefton_contracts::platform_policy_records::NetworkMode;
        let shop = PathBuf::from("/home/tester/projects/shop");
        let scope = OpenScope {
            human: true,
            file_root: Some(shop.clone()),
            private_page: false,
        };
        // A project file keeps its bind but gains no private access;
        // a loopback page gains private access but no bind; anything
        // else gets neither.
        let file = launch_scope(&scope, NetworkMode::Full, PageKind::ProjectFile);
        assert_eq!(file.file_root, Some(shop.clone()));
        assert!(!file.private_page);
        let loopback = launch_scope(&scope, NetworkMode::Full, PageKind::Loopback);
        assert_eq!(loopback.file_root, None);
        assert!(loopback.private_page);
        let public = launch_scope(&scope, NetworkMode::Full, PageKind::Public);
        assert_eq!(public.file_root, None);
        assert!(!public.private_page);
        // An agent keeps the strict posture whatever the page.
        let agent = OpenScope {
            human: false,
            file_root: Some(shop),
            private_page: false,
        };
        let loopback = launch_scope(&agent, NetworkMode::Full, PageKind::Loopback);
        assert!(!loopback.private_page);
    }

    #[test]
    fn unit_engine_work_folder_narrows_to_the_project() {
        // For a project page the engine is confined to the project's
        // own view, so it cannot step sideways into the space's other
        // folders; other pages keep the whole space.
        let space = Path::new("/tmp/wefton-space-a");
        assert_eq!(
            engine_work_folder(space, Some(Path::new("/home/tester/projects/shop"))),
            space.join("project")
        );
        assert_eq!(engine_work_folder(space, None), space.to_path_buf());
    }

    #[test]
    fn real_iso_project_covers_hide_secrets_in_a_sandbox() {
        // The covers hold in a real sandbox: behind the same binds the
        // launch builds, the secrets read empty and the page reads.
        let bwrap = std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !bwrap {
            assert_ne!(
                std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref(),
                Ok("1")
            );
            eprintln!("SKIPPED: no bwrap on PATH for the cover sandbox");
            return;
        }
        let base =
            std::env::temp_dir().join(format!("wefton-project-cover-{}", std::process::id()));
        let data = base.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "plain words\n").unwrap();
        std::fs::write(repo.join(".env"), "TOKEN=example-value\n").unwrap();
        let space = data.join("browser").join("space-a");
        std::fs::create_dir_all(space.join("project")).unwrap();
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let binds = project_binds(&space, Some(&repo.to_string_lossy()), &empty, &[], &data)
            .expect("covers build");
        let view = space.join("project");
        assert!(
            binds[1..]
                .iter()
                .any(|bind| bind.destination == view.join(".env")),
            ".env is covered or the sandbox proves nothing"
        );
        let read_in = |name: &str| {
            let mut command = std::process::Command::new("bwrap");
            for dir in ["/usr", "/lib", "/lib64", "/bin"] {
                if Path::new(dir).is_dir() {
                    command.args(["--ro-bind", dir, dir]);
                }
            }
            for bind in &binds {
                command
                    .arg("--ro-bind")
                    .arg(&bind.source)
                    .arg(&bind.destination);
            }
            command.arg("--").arg("/bin/cat").arg(view.join(name));
            command.output().expect("bwrap runs")
        };
        let secret = read_in(".env");
        let body = String::from_utf8_lossy(&secret.stdout);
        assert!(
            !secret.status.success() || secret.stdout.is_empty(),
            ".env is unreadable behind its cover: {secret:?}"
        );
        assert!(
            !body.contains("TOKEN"),
            ".env content never crosses its cover: {secret:?}"
        );
        let page = read_in("page.html");
        assert!(
            page.status.success() && page.stdout == b"plain words\n",
            "the page reads beside the covers: {page:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_sock_path_falls_back_when_runtime_dir_is_long() {
        // A 100-character runtime directory cannot host the socket:
        // the production path is built on the short per-user base
        // instead and stays within the limit. This exercises the
        // public entry point with the runtime directory set, not only
        // the base-selection helper.
        let long_base = PathBuf::from(format!("/{}/wefton", "a".repeat(100)));
        let short_base = PathBuf::from("/tmp/wefton-2001");
        let sock = sock_path_for_bases(&long_base, &short_base, Path::new("/data"), "space-a");
        assert!(
            path_bytes(&sock) <= SOCK_PATH_MAX_BYTES,
            "socket path too long: {}",
            sock.display()
        );
        assert!(
            sock.starts_with(&short_base),
            "expected the short fallback base: {}",
            sock.display()
        );
        // A short base is used as-is.
        let sock = sock_path_for_bases(
            Path::new("/run/user/2001/wefton"),
            &short_base,
            Path::new("/data"),
            "space-a",
        );
        assert!(sock.starts_with("/run/user/2001/wefton"));
        // Production entry: a 100-character XDG_RUNTIME_DIR falls back.
        let long_xdg = format!("/{}", "a".repeat(100));
        if std::env::var_os("WEFTON_TEST_LONG_XDG_CHILD").is_none() {
            let name = "browser_session::tests::unit_sock_path_falls_back_when_runtime_dir_is_long";
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact"])
                .env("XDG_RUNTIME_DIR", &long_xdg)
                .env("TMPDIR", "/tmp")
                .env("WEFTON_TEST_LONG_XDG_CHILD", "1")
                .status()
                .unwrap();
            assert!(status.success(), "child failed: {status}");
            return;
        }
        let sock = sock_path_for(Path::new("/data"), "space-a");
        assert!(
            path_bytes(&sock) <= SOCK_PATH_MAX_BYTES,
            "production socket path too long: {}",
            sock.display()
        );
        assert!(
            sock.starts_with(short_sock_base()),
            "expected the short fallback base from the production path: {}",
            sock.display()
        );
        assert!(
            !sock.starts_with(&long_xdg),
            "long runtime directory must not host the socket: {}",
            sock.display()
        );
    }
}
