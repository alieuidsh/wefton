//! One sandboxed chrome-headless-shell per space (design
//! sections 4 and 5). The browser runs inside the space bubblewrap sandbox
//! with a fresh profile in the space dir, no host display, no host D-Bus and
//! downloads confined to the space. A small detached holder keeps the
//! browser alive between CLI calls, closes it after five idle minutes, and
//! `browser close` ends the whole process tree at once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Idle limit before the holder closes the browser (design section 4).
pub const IDLE_LIMIT_SECS: u64 = 5 * 60;
const READY_LIMIT_SECS: u64 = 30;

fn err(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: wefton_cli::ui_text::pick(en, zh).to_owned(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn engine_err(error: impl std::fmt::Display) -> WeftonError {
    err(
        ErrorCode::IoError,
        &format!("Browser engine failed: {error}"),
        &format!("瀏覽器引擎失敗：{error}"),
        "engine_unavailable",
    )
}

/// Paths of one space browser session. The guest-visible state lives
/// under `root`, which is the only directory bound into the sandbox.
/// Control state (session file, copy manifest) lives under
/// `control_dir`, a sibling that is never bound, so a compromised
/// browser cannot rewrite the PIDs or arguments the host trusts.
pub struct BrowserSpacePaths {
    pub root: PathBuf,
    pub profile: PathBuf,
    pub downloads: PathBuf,
    pub shots: PathBuf,
    pub session_file: PathBuf,
    pub control_dir: PathBuf,
    pub sock: PathBuf,
}

/// Host-only control directory for one space (never bound into the sandbox).
pub fn control_dir(data_dir: &Path, space: &str) -> PathBuf {
    data_dir.join("browser-control").join(space)
}

pub fn layout(data_dir: &Path, space: &str, keep: Option<&str>) -> BrowserSpacePaths {
    let root = crate::web_fetch::space_dir(data_dir, space);
    let profile = match keep {
        Some(name) => root
            .join("profiles")
            .join(crate::web_fetch::safe_segment(name)),
        None => root.join("profile"),
    };
    let control = control_dir(data_dir, space);
    BrowserSpacePaths {
        downloads: root.join("downloads"),
        shots: root.join("shots"),
        session_file: control.join("session.json"),
        control_dir: control,
        sock: sock_path_for(data_dir, space),
        profile,
        root,
    }
}

/// Longest usable byte length of a Unix socket path: the address
/// holds 108 bytes including the terminating NUL on Linux.
const SOCK_PATH_MAX_BYTES: usize = 107;

/// Directory that holds every space's control socket: the runtime
/// directory when set, else the short per-user directory under the
/// system temp dir. Each space gets its own 0700 subdirectory below
/// the base, named by a short hash. The base itself is part of the
/// trust boundary: a private child under a replaceable parent proves
/// nothing, so the base is created 0700 and verified (real directory,
/// owned by this user, mode 0700) on every use; see
/// `ensure_private_dir`.
pub fn sock_base() -> PathBuf {
    xdg_sock_base().unwrap_or_else(short_sock_base)
}

fn xdg_sock_base() -> Option<PathBuf> {
    let value = std::env::var_os("XDG_RUNTIME_DIR")?;
    if value.is_empty() {
        return None;
    }
    let base = PathBuf::from(value);
    base.is_absolute().then(|| base.join("wefton"))
}

/// The short private per-user base: fallback when the runtime
/// directory would push the socket path over the Unix limit.
fn short_sock_base() -> PathBuf {
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    short_sock_base_from(&std::env::temp_dir(), uid)
}

fn short_sock_base_from(tmp: &Path, uid: u32) -> PathBuf {
    // A temp dir this long leaves no room for the rest of a socket path.
    let root = if tmp.is_absolute() && path_bytes(tmp) <= 64 {
        tmp.to_path_buf()
    } else {
        PathBuf::from("/tmp")
    };
    root.join(format!("wefton-{uid}"))
}

fn path_bytes(path: &Path) -> usize {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).len()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().len()
    }
}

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

/// Refuse one socket directory with a line naming the path and why.
#[cfg(unix)]
fn refuse_sock_dir(path: &Path, en: &str, zh: &str, reason: &str) -> WeftonError {
    err(
        ErrorCode::Forbidden,
        &format!(
            "Refusing the browser socket directory {}: {en}.",
            path.display()
        ),
        &format!("拒絕瀏覽器通訊端目錄 {}：{zh}。", path.display()),
        reason,
    )
}

/// Verify that `path` is a real directory (not a link), owned by the
/// current user, with mode 0700 — the only shape a socket base or
/// socket directory may have.
#[cfg(unix)]
fn check_private_dir(path: &Path) -> Result<(), WeftonError> {
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    check_private_dir_with_uid(path, uid)
}

#[cfg(unix)]
fn check_private_dir_with_uid(path: &Path, uid: u32) -> Result<(), WeftonError> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::symlink_metadata(path).map_err(engine_err)?;
    if meta.file_type().is_symlink() {
        return Err(refuse_sock_dir(
            path,
            "it is a symbolic link, not a real directory",
            "它是符號連結，不是真正的目錄",
            "socket_dir_link",
        ));
    }
    if !meta.is_dir() {
        return Err(refuse_sock_dir(
            path,
            "it is not a directory",
            "它不是目錄",
            "socket_dir_not_directory",
        ));
    }
    if meta.uid() != uid {
        return Err(refuse_sock_dir(
            path,
            "it is not owned by the current user",
            "它不屬於目前使用者",
            "socket_dir_owner",
        ));
    }
    if meta.mode() & 0o777 != 0o700 {
        return Err(refuse_sock_dir(
            path,
            "its permissions are not 0700",
            "它的權限不是 0700",
            "socket_dir_mode",
        ));
    }
    Ok(())
}

/// Verify one ancestor above a socket base: it must be a real
/// directory owned by this user or by root, and must not be writable
/// by other users unless the sticky bit protects entries inside it
/// (the shape of the system temp directory). A private child under a
/// replaceable parent proves nothing.
#[cfg(unix)]
fn check_ancestor_dir(path: &Path) -> Result<(), WeftonError> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::symlink_metadata(path).map_err(engine_err)?;
    if meta.file_type().is_symlink() {
        return Err(refuse_sock_dir(
            path,
            "it is a symbolic link, not a real directory",
            "它是符號連結，不是真正的目錄",
            "socket_dir_link",
        ));
    }
    if !meta.is_dir() {
        return Err(refuse_sock_dir(
            path,
            "it is not a directory",
            "它不是目錄",
            "socket_dir_not_directory",
        ));
    }
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    if meta.uid() != uid && meta.uid() != 0 {
        return Err(refuse_sock_dir(
            path,
            "it is not owned by the current user",
            "它不屬於目前使用者",
            "socket_dir_owner",
        ));
    }
    let mode = meta.mode();
    if mode & 0o022 != 0 && mode & 0o1000 == 0 {
        return Err(refuse_sock_dir(
            path,
            "its permissions allow other users to replace entries inside it",
            "它的權限允許其他使用者取代其中的項目",
            "socket_dir_mode",
        ));
    }
    Ok(())
}

/// Verify every existing ancestor above `path`. Missing ancestors are
/// skipped: they will be created private and verified by the caller.
#[cfg(unix)]
fn verify_ancestors(path: &Path) -> Result<(), WeftonError> {
    let mut ancestors: Vec<&Path> = path.ancestors().skip(1).collect();
    ancestors.reverse();
    for ancestor in ancestors {
        match std::fs::symlink_metadata(ancestor) {
            Ok(_) => check_ancestor_dir(ancestor)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(engine_err(error)),
        }
    }
    Ok(())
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

/// Create the socket base and directory (0700, owned by this user)
/// and verify both before anything binds or connects to the recorded
/// path. The base is verified as strictly as the per-space directory:
/// control of a parent would allow replacing the child.
pub fn prepare_sock_dir(sock: &Path) -> Result<(), WeftonError> {
    if path_bytes(sock) > SOCK_PATH_MAX_BYTES {
        return Err(err(
            ErrorCode::Forbidden,
            &format!(
                "Refusing the browser socket {}: its path exceeds the Unix socket path limit.",
                sock.display()
            ),
            &format!(
                "拒絕瀏覽器通訊端 {}：路徑超過 Unix 通訊端路徑長度上限。",
                sock.display()
            ),
            "socket_path_too_long",
        ));
    }
    let Some(dir) = sock.parent() else {
        return Err(engine_err("socket path has no directory"));
    };
    let Some(base) = dir.parent() else {
        return Err(engine_err("socket path has no base directory"));
    };
    // A session ending elsewhere removes the base when it is empty; a
    // creation that lost that race is tried again.
    let mut outcome = Ok(());
    for _ in 0..3 {
        outcome = ensure_private_dir(base).and_then(|()| ensure_private_dir(dir));
        if outcome.is_ok() {
            break;
        }
    }
    outcome
}

/// Remove a finished session's socket, its directory and, when no other
/// session uses it, the base. The socket name is unlinked (never
/// followed) and each directory is removed only when it is empty.
pub fn release_sock_dir(sock: &Path) {
    let _ = std::fs::remove_file(sock);
    if let Some(dir) = sock.parent() {
        let _ = std::fs::remove_dir(dir);
        if let Some(base) = dir.parent() {
            let _ = std::fs::remove_dir(base);
        }
    }
}

#[cfg(unix)]
fn inspect_sock_dir(sock: &Path) -> Result<(), WeftonError> {
    if path_bytes(sock) > SOCK_PATH_MAX_BYTES {
        return Err(err(
            ErrorCode::Forbidden,
            &format!(
                "Refusing the browser socket {}: its path exceeds the Unix socket path limit.",
                sock.display()
            ),
            &format!(
                "拒絕瀏覽器通訊端 {}：路徑超過 Unix 通訊端路徑長度上限。",
                sock.display()
            ),
            "socket_path_too_long",
        ));
    }
    let Some(dir) = sock.parent() else {
        return Err(engine_err("socket path has no directory"));
    };
    let Some(base) = dir.parent() else {
        return Err(engine_err("socket path has no base directory"));
    };
    verify_ancestors(base)?;
    check_private_dir(base)?;
    check_private_dir(dir)?;
    Ok(())
}

/// The refusal for an unusable recorded socket path, when the failure
/// is a privacy or length refusal. A simply missing directory is not a
/// refusal: it is a stale session and the caller handles it as before.
#[cfg(unix)]
fn sock_dir_refusal(sock: &Path) -> Option<WeftonError> {
    match inspect_sock_dir(sock) {
        Ok(()) => None,
        Err(error) if error.code == ErrorCode::Forbidden => Some(error),
        Err(_) => None,
    }
}

#[cfg(not(unix))]
fn sock_dir_refusal(sock: &Path) -> Option<WeftonError> {
    if path_bytes(sock) > SOCK_PATH_MAX_BYTES {
        Some(err(
            ErrorCode::Forbidden,
            &format!(
                "Refusing the browser socket {}: its path exceeds the Unix socket path limit.",
                sock.display()
            ),
            &format!(
                "拒絕瀏覽器通訊端 {}：路徑超過 Unix 通訊端路徑長度上限。",
                sock.display()
            ),
            "socket_path_too_long",
        ))
    } else {
        None
    }
}

/// True when the recorded socket path is usable: within the length
/// limit, and both its base and its per-space directory are this
/// user's real 0700 directories under unreplaceable ancestors.
pub fn sock_dir_ok(sock: &Path) -> bool {
    #[cfg(unix)]
    {
        inspect_sock_dir(sock).is_ok()
    }
    #[cfg(not(unix))]
    {
        path_bytes(sock) <= SOCK_PATH_MAX_BYTES
    }
}

/// The environment the sandbox gives the browser: no display, no D-Bus
/// session, no host keyring. `spawn_bwrap` clears the environment, and this
/// list is the self-check that none of the host values can leak back in.
pub fn sandbox_env_keys() -> Vec<(String, String)> {
    vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())]
}

pub fn leaks_host_session(env: &[(String, String)]) -> bool {
    env.iter().any(|(key, _)| {
        matches!(
            key.as_str(),
            "DISPLAY"
                | "WAYLAND_DISPLAY"
                | "DBUS_SESSION_BUS_ADDRESS"
                | "XDG_RUNTIME_DIR"
                | "GNOME_KEYRING_CONTROL"
                | "SSH_AUTH_SOCK"
        )
    })
}

const SESSION_BYTES: usize = 4 * 1024 * 1024;

pub fn read_session(path: &Path) -> Option<serde_json::Value> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::io::Read as _;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let dir = open(path.parent()?, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    let file = std::fs::File::from(openat(dir, path.file_name()?, flags, Mode::empty()).ok()?);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(SESSION_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > SESSION_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

pub fn write_session(path: &Path, value: &serde_json::Value) -> Result<(), WeftonError> {
    // The session folder belongs to a started session and must already
    // exist: pinning it fails on a gone data folder instead of rebuilding
    // the folder for the write.
    let parent = path
        .parent()
        .ok_or_else(|| engine_err("missing browser folder"))?;
    let name = path
        .file_name()
        .ok_or_else(|| engine_err("missing session name"))?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(parent)?;
    pin.create_below(parent)?;
    let bytes = serde_json::to_vec_pretty(value).map_err(engine_err)?;
    if bytes.len() > SESSION_BYTES {
        return Err(engine_err("browser session too large"));
    }
    // The next caller acquiring the lock after a killed client must see
    // a complete record, never a truncated set of targets and references.
    crate::space_fs::SpaceDir::open_root(parent)
        .and_then(|dir| dir.write_replace(Path::new(name), &bytes, 0o600))
        .map_err(engine_err)?;
    Ok(())
}

#[allow(unsafe_code)]
fn parent_pid() -> i32 {
    unsafe { libc::getppid() }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default()
}

/// Arguments of the sandboxed browser. The guest paths equal the host paths
/// because the space dir is bound at the same place inside the sandbox.
/// The program is the first word, exactly as given: no shell is involved
/// anywhere, so no character of the data directory path is ever parsed.
/// When a `libs` dir sits next to the program (hosts without the system
/// browser libraries), the in-sandbox host sets the library path on the
/// program it starts (see [`library_dir`]). Network isolation is the
/// kernel's job (the holder's network namespace), never a browser
/// setting, so no proxy flag appears here.
pub fn browser_args(binary: &Path, lay: &BrowserSpacePaths) -> Vec<String> {
    let mut args = vec![binary.to_string_lossy().into_owned()];
    args.extend([
        "--headless".into(),
        "--disable-gpu".into(),
        "--no-sandbox".into(),
        "--disable-setuid-sandbox".into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--hide-scrollbars".into(),
        "--window-size=1280,800".into(),
        // The debugging channel is a pipe inherited by the browser,
        // never a listening port on any interface.
        "--remote-debugging-pipe".into(),
        format!("--user-data-dir={}", lay.profile.display()),
        "about:blank".into(),
    ]);
    args
}

/// What the in-sandbox host sets for its browser child: the folder
/// whose files the built-in engine may open, and whether it may reach
/// private networks. Only engine launches carry these; the downloaded
/// browser ignores them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InSandboxEnv {
    pub work_folder: Option<PathBuf>,
    pub allow_private_network: bool,
}

/// The guest command the holder launches: this same binary in its
/// in-sandbox host mode, which starts the browser with its debugging
/// pipe and forwards the space Unix socket to that pipe. The socket
/// sits in the space's private socket directory, and the per-session
/// token is the handshake a client must present before any debugging
/// byte is forwarded.
pub fn guest_argv(
    exe: &Path,
    lay: &BrowserSpacePaths,
    token: &str,
    browser: Vec<String>,
) -> Vec<String> {
    guest_argv_with_env(exe, lay, token, &InSandboxEnv::default(), browser)
}

/// [`guest_argv`] with the built-in engine's environment: the work
/// folder travels as `--work-folder <dir>`, private-network access as
/// `--allow-private-network`, both ahead of the `--` separator.
pub fn guest_argv_with_env(
    exe: &Path,
    lay: &BrowserSpacePaths,
    token: &str,
    env: &InSandboxEnv,
    browser: Vec<String>,
) -> Vec<String> {
    let mut argv = vec![
        exe.to_string_lossy().into_owned(),
        "--wefton-browser-in-sandbox".into(),
        lay.sock.to_string_lossy().into_owned(),
        token.to_owned(),
    ];
    if let Some(folder) = &env.work_folder {
        argv.push("--work-folder".into());
        argv.push(folder.to_string_lossy().into_owned());
    }
    if env.allow_private_network {
        argv.push("--allow-private-network".into());
    }
    argv.push("--".into());
    argv.extend(browser);
    argv
}

/// The browser words after `--` for the built-in engine: this same
/// program, re-entered once as the browser worker. The starter builds
/// them with this function; the watchdog accepts them with
/// [`browser_launch_of`]. One place decides what a launch looks like
/// for both.
pub fn engine_payload(exe: &Path) -> Vec<String> {
    vec![
        exe.to_string_lossy().into_owned(),
        crate::browser_embedded::ENGINE_FLAG.to_owned(),
    ]
}

/// Which of the two launches the starter builds the words after `--`
/// are: the built-in engine or the downloaded headless shell. Anything
/// else is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrowserLaunch {
    Engine,
    Downloaded,
}

/// The one decision of what a browser launch looks like, for the
/// starter (which builds it, see [`engine_payload`] and
/// [`browser_args`]) and the watchdog (which accepts it): the built-in
/// engine is exactly this program re-entered once with the one engine
/// argument; the downloaded shell is the copy in this space, first
/// word. Both shapes are matched exactly, never by substring.
fn browser_launch_of(payload: &[&str], space_root: &Path) -> Option<BrowserLaunch> {
    if payload.len() == 2
        && std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy() == payload[0])
        && payload[1] == crate::browser_embedded::ENGINE_FLAG
    {
        return Some(BrowserLaunch::Engine);
    }
    let browser_bin = space_root.join("browser-bin");
    if payload
        .first()
        .is_some_and(|first| Path::new(first).starts_with(&browser_bin))
    {
        return Some(BrowserLaunch::Downloaded);
    }
    None
}

/// Split the words after `<sock> <token>` of an in-sandbox host call
/// into its environment options and the browser words after `--`.
/// Anything but the two known options (or a `--work-folder` without
/// its folder) refuses the launch.
pub fn split_in_sandbox_args(
    args: &[std::ffi::OsString],
) -> Option<(InSandboxEnv, Vec<std::ffi::OsString>)> {
    let separator = args.iter().position(|arg| arg.as_os_str() == "--")?;
    let mut env = InSandboxEnv::default();
    let mut index = 0;
    while index < separator {
        match args[index].to_str()? {
            "--work-folder" => {
                index += 1;
                if index >= separator {
                    return None;
                }
                let folder = args[index].to_str()?;
                if folder.is_empty() {
                    return None;
                }
                env.work_folder = Some(PathBuf::from(folder));
            }
            "--allow-private-network" => {
                env.allow_private_network = true;
            }
            _ => return None,
        }
        index += 1;
    }
    Some((env, args[separator + 1..].to_vec()))
}

/// True when the in-sandbox host answers on the space socket with
/// the session token. This is the only readiness probe: there is no
/// debugging port to ask.
pub fn cdp_ready(lay: &BrowserSpacePaths, token: &str) -> bool {
    crate::browser_cdp::CdpClient::connect(&lay.sock, token)
        .and_then(|mut client| client.call("Target.getTargets", serde_json::json!({}), None))
        .is_ok()
}

fn wait_ready(lay: &BrowserSpacePaths, token: &str) -> Result<(), WeftonError> {
    let start = std::time::Instant::now();
    loop {
        if cdp_ready(lay, token) {
            return Ok(());
        }
        if let Some(reason) = read_session(&lay.session_file).and_then(|session| {
            session
                .get("start_error")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        }) {
            return Err(err(
                ErrorCode::IoError,
                &format!("The browser did not start: {reason}"),
                &format!("瀏覽器未能啟動：{reason}"),
                "engine_unavailable",
            ));
        }
        if start.elapsed() > std::time::Duration::from_secs(READY_LIMIT_SECS) {
            return Err(err(
                ErrorCode::IoError,
                "The browser did not become ready in time.",
                "瀏覽器未在期限內就緒。",
                "engine_unavailable",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}/stat")).exists()
        && !wefton_isolation_backends::bwrap_launch::wrapper_exited(pid)
}

/// Start tick of one process from `/proc`, used to tell a recorded PID
/// apart from a later process that reused the same number.
pub fn proc_start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let tail = stat.rsplit_once(") ")?.1;
    tail.split_whitespace().nth(19)?.parse().ok()
}

/// Real memory of one process tree in MB: the root and every process
/// below it, each counted once. Bounded: at most 65536 `/proc` entries
/// are read. `None` when the root itself cannot be read. 0 and 1 never
/// name the root.
pub fn tree_resident_mb(root: u32) -> Option<u64> {
    tree_resident_mb_in(root, std::path::Path::new("/proc"))
}

/// [`tree_resident_mb`] against a chosen process table, so tests plant
/// their own.
pub fn tree_resident_mb_in(root: u32, proc: &std::path::Path) -> Option<u64> {
    fn rss_kb(proc: &std::path::Path, pid: u32) -> Option<u64> {
        let status = std::fs::read_to_string(proc.join(pid.to_string()).join("status")).ok()?;
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?;
        line.split_whitespace().next()?.parse().ok()
    }
    if root <= 1 {
        return None;
    }
    let mut kids: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    let mut live = std::collections::HashSet::new();
    for entry in std::fs::read_dir(proc).ok()?.flatten().take(65_536) {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid <= 1 {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(proc.join(entry.file_name()).join("stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let ppid = stat[close + 2..]
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<u32>().ok())
            .unwrap_or(0);
        live.insert(pid);
        kids.entry(ppid).or_default().push(pid);
    }
    if !live.contains(&root) {
        return None;
    }
    let mut total_kb = rss_kb(proc, root)?;
    let mut stack = vec![root];
    let mut seen = std::collections::HashSet::from([root]);
    while let Some(pid) = stack.pop() {
        if let Some(more) = kids.get(&pid) {
            for child in more {
                if seen.insert(*child) {
                    total_kb += rss_kb(proc, *child).unwrap_or(0);
                    stack.push(*child);
                }
            }
        }
    }
    Some(total_kb / 1024)
}

/// Which boot of the machine this is: a recorded start time means
/// something only within the boot that recorded it.
fn boot_id() -> Option<String> {
    let text = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(text.trim().to_owned())
}

/// The recorded root of one of this session's process trees, or `None`
/// when the record cannot name a process. A process is known by its number
/// and start time, never by its name: a number without a start time, or
/// one recorded before the last boot, is not signalled.
fn recorded_process(session: &serde_json::Value, key: &str) -> Option<(u32, u64)> {
    if let Some(boot) = session.get("boot_id").and_then(|value| value.as_str())
        && boot_id().is_some_and(|now| now != boot)
    {
        return None;
    }
    let pid = session.get(format!("{key}pid"))?.as_u64()?;
    let start = session.get(format!("{key}pid_start"))?.as_u64()?;
    Some((u32::try_from(pid).ok()?, start))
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

/// End the browser process tree of one session and remove its state.
/// It answers only when the recorded tree is gone; otherwise it says which
/// processes are left and keeps the record for another close.
pub fn close_session(lay: &BrowserSpacePaths) -> Result<bool, WeftonError> {
    let Some(session) = read_session(&lay.session_file) else {
        return Ok(false);
    };
    if let Some(browser) = recorded_process(&session, "") {
        end_tree(browser)?;
    }
    // The holder notices the end within a second and removes the
    // session's socket; wait for it, so a new session of this space
    // never shares the socket directory with an ending one.
    if let Some(holder) = session.get("holder_pid").and_then(|value| value.as_u64()) {
        let holder = holder as u32;
        let recorded = recorded_process(&session, "holder_");
        let running = || {
            pid_alive(holder)
                && recorded.is_none_or(|(pid, start)| proc_start_time(pid) == Some(start))
        };
        let begin = std::time::Instant::now();
        while running() && begin.elapsed() < std::time::Duration::from_secs(3) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if let Some(recorded) = recorded
            && running()
        {
            end_tree(recorded)?;
        }
    }
    // The session file is this call's record; the socket directory
    // belongs to whoever owns the worker (the holder, the supervisor),
    // so only they remove it. Ending the session never removes it here,
    // and the next open reuses the running worker.
    let _ = std::fs::remove_file(&lay.session_file);
    Ok(true)
}

/// Validate the launch state the watchdog was handed. The control file
/// lives outside the sandbox, and the watchdog still refuses state whose
/// space, program or profile points outside the one space before it
/// starts anything.
pub fn watchdog_state_ok(session_path: &Path, session: &serde_json::Value) -> bool {
    watchdog_state_refusal(session_path, session).is_none()
}

/// Why the watchdog refuses the launch state it was handed, `None` when
/// it accepts it. Every refusal is recorded in the session's
/// `start_error`, so the waiting open names it at once instead of after
/// the 30 s readiness wait.
pub fn watchdog_state_refusal(
    session_path: &Path,
    session: &serde_json::Value,
) -> Option<&'static str> {
    let Some(space) = session.get("space").and_then(|value| value.as_str()) else {
        return Some("the launch state names no space");
    };
    let Some(root_text) = session.get("space_root").and_then(|value| value.as_str()) else {
        return Some("the launch state names no space folder");
    };
    let space_root = PathBuf::from(root_text);
    // The control file must be the sibling control dir of this space:
    // <data>/browser-control/<space>/session.json for <data>/browser/<space>.
    let Some(data_dir) = space_root.parent().and_then(|p| p.parent()) else {
        return Some("the space folder is not under a data folder");
    };
    if space_root
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        != Some("browser".into())
        || session_path != control_dir(data_dir, space).join("session.json")
    {
        return Some("the control file is not this space's session file");
    }
    let Some(argv) = session.get("argv").and_then(|value| value.as_array()) else {
        return Some("the launch state carries no command");
    };
    let texts: Vec<&str> = argv.iter().filter_map(|value| value.as_str()).collect();
    // The guest must be this binary's in-sandbox host mode, with its
    // socket inside the space and the browser command after `--`.
    let Some(separator) = texts.iter().position(|word| *word == "--") else {
        return Some("the guest command has no `--` separator");
    };
    let exe_ok = texts.first().is_some_and(|first| {
        std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy() == *first)
    }) && texts.get(1).copied() == Some("--wefton-browser-in-sandbox");
    if !exe_ok {
        return Some("the guest is not this program's in-sandbox host mode");
    }
    let expected_sock = sock_path_for(data_dir, space);
    let sock_ok = texts.get(2).copied() == Some(expected_sock.to_string_lossy().as_ref())
        && session.get("cdp_sock").and_then(|value| value.as_str())
            == Some(expected_sock.to_string_lossy().as_ref());
    if !sock_ok {
        return Some("the debugging socket is not this space's");
    }
    if !texts.get(3).is_some_and(|token| token.len() >= 16) {
        return Some("the session token is missing or too short");
    }
    let payload = &texts[separator + 1..];
    let launch = browser_launch_of(payload, &space_root);
    let Some(launch) = launch else {
        return Some(
            "the browser command is neither this program re-entered once nor the space's copy",
        );
    };
    // The downloaded shell confines itself to a profile under the space;
    // the built-in engine confines file loads to the work folder the
    // starter names: the project's own view for a project page, the
    // whole space otherwise. The same `engine_work_folder` the starter
    // used, read from the session's `file_root`, decides here too, so
    // a project launch is accepted and a mismatched folder refuses.
    let profile_ok = match launch {
        BrowserLaunch::Engine => {
            let expected = engine_work_folder(
                &space_root,
                session
                    .get("file_root")
                    .and_then(|value| value.as_str())
                    .map(Path::new),
            );
            texts
                .iter()
                .position(|word| *word == "--work-folder")
                .and_then(|at| texts.get(at + 1))
                .is_some_and(|dir| Path::new(dir) == expected)
        }
        BrowserLaunch::Downloaded => texts.iter().any(|arg| {
            arg.strip_prefix("--user-data-dir=")
                .is_some_and(|dir| Path::new(dir).starts_with(&space_root))
        }),
    };
    if !profile_ok {
        return Some("the browser profile or work folder is not this space's");
    }
    if !matches!(
        session.get("network").and_then(|value| value.as_str()),
        Some("none") | Some("full")
    ) {
        return Some("the network posture is neither none nor full");
    }
    if !space_root.is_dir() {
        return Some("the space folder is gone");
    }
    None
}

/// The binds of a browser launch: only this space's private socket
/// directory, at the same path inside and outside. The launch has no
/// host view: no host root, no WSLg directory and no display or bus
/// socket of the host is ever visible. The headless browser needs none
/// of them, so none is bound in any network mode.
pub fn browser_binds(
    sock_dir: &Path,
) -> Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind> {
    vec![wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: "browser-sock".into(),
        source: sock_dir.to_path_buf(),
        destination: sock_dir.to_path_buf(),
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
    }]
}

/// The person's project folder shown read-only at the space's project
/// view. `None` when the session names no usable folder: an absolute
/// path to a folder that still exists. A missing bind only keeps
/// project pages from loading; anything else launches as before.
pub fn project_view_bind(
    space_root: &Path,
    file_root: Option<&str>,
) -> Option<wefton_execution_ports::linux_launch_inputs::LinuxBind> {
    let source = PathBuf::from(file_root?);
    if !source.is_absolute() || !source.is_dir() {
        return None;
    }
    Some(wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: "browser-project".into(),
        source,
        destination: space_root.join(crate::web_fetch::PROJECT_VIEW),
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
    })
}

/// The project bind plus its red-list covers, in mount order: the
/// project folder read-only at the space's project view, then one
/// cover over each protected path below it, so the kernel mount
/// namespace itself hides them from the page — on the checked open
/// and on every later navigation alike. The covers come from the same
/// builders an agent's turn is masked with — the project walk (plus
/// its Windows-drive refusal) and the red-list covers below the
/// folder — from this one function. A refused project refuses the
/// launch, as it does a turn.
pub fn project_binds(
    space_root: &Path,
    file_root: Option<&str>,
    empty_dir: &Path,
    homes: &[String],
    data_dir: &Path,
) -> Result<Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>, String> {
    project_binds_with_drives(
        space_root,
        file_root,
        empty_dir,
        homes,
        data_dir,
        &wefton_isolation_backends::wsl::host_windows_drives(),
    )
}

/// [`project_binds`] over given Windows drives, so tests pin the
/// refusal with synthetic drives on every host.
pub fn project_binds_with_drives(
    space_root: &Path,
    file_root: Option<&str>,
    empty_dir: &Path,
    homes: &[String],
    data_dir: &Path,
    drives: &[PathBuf],
) -> Result<Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>, String> {
    use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
    let Some(bind) = project_view_bind(space_root, file_root) else {
        return Ok(Vec::new());
    };
    let project_dir = bind.source.clone();
    let found = wefton_isolation_backends::project_view::hidden(&project_dir)
        .map_err(|refusal| wefton_isolation_backends::project_view::refusal_line(&refusal))?;
    if let Some(path) = wefton_isolation_backends::project_view::drive_refusal(&project_dir, &found)
    {
        let text = wefton_contracts::project_autorun::refusal_text(
            wefton_contracts::project_autorun::REFUSED_DRIVE,
            Some(path),
            project_dir.to_str(),
        )
        .unwrap_or_default();
        return Err(format!("wefton: {text}"));
    }
    let covers =
        wefton_isolation_backends::host_inventory::covers_below(homes, data_dir, &project_dir)
            .map_err(|error| format!("wefton: {}", error.message))?;
    // The same Windows-drive red-list refusal as an agent's turn, from
    // the one shared function: on a drive that ignores letter case a
    // cover hides one spelling while the page can name any case alias
    // of it. A project's own settings and autorun entries guard no
    // secret and stay exempt, as in a turn; only a private key under
    // another name refuses. The refusal names the cure.
    {
        use wefton_isolation_backends::bwrap_launch::{DriveMask, drive_red_mask_meeting};
        let mut masked: Vec<DriveMask> = covers
            .iter()
            .map(|mask| DriveMask {
                host: mask.path.to_string_lossy().into_owned(),
                settings: false,
            })
            .collect();
        masked.extend(found.iter().map(|hidden| {
            DriveMask {
                host: project_dir
                    .join(&hidden.path)
                    .to_string_lossy()
                    .into_owned(),
                settings: !hidden.is_secret(),
            }
        }));
        let roots = [project_dir.as_path()];
        if let Some((root, host)) = drive_red_mask_meeting(&roots, &masked, drives) {
            return Err(format!(
                "wefton: the project in {} is on a Windows drive and holds a red-listed file ({}), so the page cannot be shown safely: names there ignore letter case but each cover hides one spelling, and the page could name another spelling of the same file (reason=red_list_drive_workspace). Move the project into the Linux home (for example ~/projects), or open the page through a local server (for example `python3 -m http.server` in the project, then open http://127.0.0.1:8000/page.html). / 專案（{}）在 Windows 磁碟上且含有受保護清單中的檔案（{}），無法安全顯示頁面：磁碟上的檔名不分大小寫，但每個遮蔽只遮住一種寫法。請把專案移到 Linux 家目錄（例如 ~/projects），或透過本機伺服器開啟頁面（例如在專案中執行 `python3 -m http.server`，再開啟 http://127.0.0.1:8000/page.html）。",
                root.display(),
                host.escape_debug(),
                root.display(),
                host.escape_debug(),
            ));
        }
    }
    // The union of both builders as relative paths, then the minimal
    // disjoint set: a cover below a covered folder is dropped, so no
    // mount target vanishes below a later cover.
    let mut covered: Vec<(String, bool)> = found
        .iter()
        .map(|hidden| (hidden.path.clone(), hidden.folder))
        .collect();
    for mask in &covers {
        let rel = mask.path.strip_prefix(&project_dir).map_err(|_| {
            format!(
                "wefton: a protected path is not below the project: {}",
                mask.path.display()
            )
        })?;
        covered.push((rel.to_string_lossy().into_owned(), mask.directory));
    }
    covered.sort();
    covered.dedup();
    let folders: std::collections::BTreeSet<String> = covered
        .iter()
        .filter(|(_, folder)| *folder)
        .map(|(path, _)| path.clone())
        .collect();
    covered.retain(|(path, _)| {
        !folders.iter().any(|folder| {
            path.len() > folder.len()
                && path.starts_with(folder)
                && path[folder.len()..].starts_with('/')
        })
    });
    let view = space_root.join(crate::web_fetch::PROJECT_VIEW);
    let mut binds = vec![bind];
    for (path, folder) in &covered {
        // Fail closed on a path that is not cleanly below the project.
        let clean = !path.is_empty()
            && std::path::Path::new(path)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)));
        if !clean {
            return Err(format!(
                "wefton: a protected path is not below the project: {}",
                path.escape_debug()
            ));
        }
        // A cover is needed only while its path is what the walk saw:
        // a deleted file has nothing to read, but anything else that
        // changed under the walk refuses instead of guessing. A file
        // cover (`/dev/null`) lands on any non-directory, as in a turn:
        // regular files, Unix sockets, FIFOs and device nodes alike. A
        // link whose target is gone has nothing to read and needs no
        // cover, as in a turn (whose host view skips what does not
        // exist); a link to something present is covered at its own
        // name, and only a folder where a file should be refuses.
        let target = project_dir.join(path);
        match std::fs::symlink_metadata(&target) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "wefton: cannot cover {}: {error}",
                    path.escape_debug()
                ));
            }
            Ok(meta) if *folder && !meta.is_dir() => {
                return Err(format!(
                    "wefton: cannot cover {}: not a folder",
                    path.escape_debug()
                ));
            }
            Ok(meta) if !*folder && meta.is_dir() => {
                return Err(format!(
                    "wefton: cannot cover {}: not a file",
                    path.escape_debug()
                ));
            }
            Ok(meta) if !*folder && meta.file_type().is_symlink() && !target.exists() => {
                continue;
            }
            Ok(_) => {}
        }
        let source = if *folder {
            empty_dir.to_path_buf()
        } else {
            PathBuf::from("/dev/null")
        };
        binds.push(LinuxBind {
            source_identity: "browser-project-cover".into(),
            source,
            destination: view.join(path),
            access: LinuxMountAccess::ReadOnly,
        });
    }
    Ok(binds)
}

/// The library directory the in-sandbox host puts on the browser's
/// library path: a real `libs` directory right next to the program.
pub fn library_dir(program: &Path) -> Option<PathBuf> {
    let libs = program.parent()?.join("libs");
    std::fs::symlink_metadata(&libs)
        .is_ok_and(|meta| meta.is_dir())
        .then_some(libs)
}

fn owner_alive(pid: u64, start: Option<u64>) -> bool {
    if pid <= 1 {
        return false;
    }
    let pid = pid as u32;
    if !pid_alive(pid) {
        return false;
    }
    match start {
        Some(start) => proc_start_time(pid) == Some(start),
        None => true,
    }
}

/// Build the watchdog's sandbox binds and guest argv for one browser launch.
/// On a scoping kernel, a Full-network browser runs behind the Landlock
/// helper like a shared-network turn, or returns the refusal reason.
pub fn prepare_watchdog_launch(
    sock_dir: &Path,
    argv: Vec<std::ffi::OsString>,
    isolated: bool,
) -> Result<
    (
        Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>,
        Vec<std::ffi::OsString>,
    ),
    String,
> {
    prepare_watchdog_launch_with_helper(
        sock_dir,
        argv,
        isolated,
        wefton_isolation_backends::desktop_launch::landlock_scoping_available(),
        wefton_isolation_backends::self_executable::self_executable,
    )
}

fn prepare_watchdog_launch_with_helper(
    sock_dir: &Path,
    mut argv: Vec<std::ffi::OsString>,
    isolated: bool,
    scoping_available: bool,
    resolve_helper: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<
    (
        Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>,
        Vec<std::ffi::OsString>,
    ),
    String,
> {
    let mut binds = browser_binds(sock_dir);
    // A Full-network browser shares the host namespace: on a scoping
    // kernel it runs behind the Landlock helper like a
    // shared-network turn, or it does not start at all.
    if !isolated && scoping_available {
        let helper =
            resolve_helper().map_err(|error| format!("shared_network_helper_unusable: {error}"))?;
        binds.push(wefton_execution_ports::linux_launch_inputs::LinuxBind {
            source_identity: "landlock-helper".into(),
            source: helper,
            destination: PathBuf::from(
                wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST,
            ),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
        });
        let guest: Vec<String> = argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let wrapped = wefton_isolation_backends::desktop_launch::wrap_shared_network_runtime(
            Path::new(wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST),
            guest,
            false,
        )
        .map_err(str::to_owned)?;
        argv = wrapped.into_iter().map(std::ffi::OsString::from).collect();
    }
    Ok((binds, argv))
}

/// Detached holder entry point (`--wefton-browser-watchdog <session-file>`).
/// It owns the bubblewrap child and the debugging bridge, records their
/// state, and ends the tree when the control file goes away, the browser
/// exits, the owning agent process ends, or the idle limit passes. The
/// network posture is enforced by the kernel: policy `none` launches
/// the sandbox in its own empty network namespace; `full` shares the
/// host namespace exactly as the space's agent does.
/// Record why the launch ended before the browser started, so the
/// waiting open names it at once instead of after the 30 s readiness
/// wait. A watchdog that refuses says why, never silently.
fn refuse_start(session_path: &Path, reason: &str) -> i32 {
    if let Some(mut current) = read_session(session_path) {
        current["start_error"] = serde_json::json!(reason);
        let _ = write_session(session_path, &current);
    }
    1
}

pub fn run_watchdog(session_path: &Path) -> i32 {
    let Some(session) = read_session(session_path) else {
        return 1;
    };
    if let Some(reason) = watchdog_state_refusal(session_path, &session) {
        return refuse_start(session_path, reason);
    }
    let space_root = PathBuf::from(
        session
            .get("space_root")
            .and_then(|value| value.as_str())
            .unwrap_or_default(),
    );
    let argv: Vec<std::ffi::OsString> = session
        .get("argv")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(std::ffi::OsString::from))
                .collect()
        })
        .unwrap_or_default();
    if argv.is_empty() {
        return refuse_start(session_path, "the launch state carries no command");
    }
    let isolated = session.get("network").and_then(|value| value.as_str()) == Some("none");
    let sock = sock_path_for(
        space_root
            .parent()
            .and_then(|p| p.parent())
            .unwrap_or(Path::new("")),
        session
            .get("space")
            .and_then(|value| value.as_str())
            .unwrap_or_default(),
    );
    if prepare_sock_dir(&sock).is_err() {
        return refuse_start(session_path, "the socket directory cannot be prepared");
    }
    let Some(sock_dir) = sock.parent().map(Path::to_path_buf) else {
        return refuse_start(session_path, "the debugging socket has no directory");
    };
    let (mut binds, argv) = match prepare_watchdog_launch(&sock_dir, argv, isolated) {
        Ok(parts) => parts,
        Err(reason) => {
            wefton_foundation::eprintln_clean!(
                "browser sandbox scoping refused: {reason} / 瀏覽器沙盒隔離遭拒：{reason}"
            );
            return refuse_start(session_path, &reason);
        }
    };
    // The person's project folder, read-only at the space's project
    // view, when the open resolved one, with one cover over each
    // protected path below it. Pages checked against the folder load
    // through this bind; the covers hide the rest from the page.
    if session
        .get("file_root")
        .and_then(|value| value.as_str())
        .is_some()
    {
        let Some(control) = session_path.parent() else {
            return refuse_start(session_path, "the project covers cannot be prepared");
        };
        let data_dir = space_root.parent().and_then(|parent| parent.parent());
        let inventory =
            wefton_isolation_backends::host_inventory::HostInventoryOwner::system().snapshot();
        let (Some(data_dir), Ok(inventory)) = (data_dir, inventory) else {
            return refuse_start(session_path, "the project covers cannot be prepared");
        };
        // The empty cover dir is made through the data-dir pin, like
        // every steady-state create below the data folder.
        let empty = control.join("empty");
        if wefton_storage::st_must_exist::pin_data_dir(data_dir)
            .and_then(|pin| pin.create_below(&empty))
            .is_err()
        {
            return refuse_start(session_path, "the project covers cannot be prepared");
        }
        match project_binds(
            &space_root,
            session.get("file_root").and_then(|value| value.as_str()),
            &empty,
            &inventory.user_homes,
            data_dir,
        ) {
            Ok(covers) => binds.extend(covers),
            Err(refusal) => return refuse_start(session_path, &refusal),
        }
    }
    // No host view: the browser sees its space, the system directories
    // and its own socket directory, nothing else of the host. The browser
    // is a tool sandbox, not an agent space, so it keeps an explicit tool
    // budget instead of a resolved role budget.
    let Ok(tool_limits) = wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy(
        "6g", 256, 2.0,
    )
    .map(|limits| {
        limits.with_detect_budget_ms(wefton_isolation_rules::space_budget::LAUNCH_TIMEOUT_MS)
    }) else {
        return refuse_start(session_path, "the browser tool budget is invalid");
    };
    let Ok(filter) = wefton_isolation_backends::bwrap_launch::SealedFilter::create() else {
        return refuse_start(session_path, "the seccomp filter cannot be sealed");
    };
    let Ok(mut child) = wefton_isolation_backends::bwrap_launch::spawn_bwrap_with_binds(
        &wefton_isolation_backends::launch_table::Launch::browser(),
        &space_root,
        None,
        &argv,
        isolated,
        &binds,
        tool_limits,
        &filter,
    ) else {
        return refuse_start(session_path, "the browser sandbox cannot start");
    };
    if let Some(mut current) = read_session(session_path) {
        current["pid"] = serde_json::json!(child.id());
        current["pid_start"] = serde_json::json!(proc_start_time(child.id()));
        current["holder_pid"] = serde_json::json!(std::process::id());
        current["holder_pid_start"] = serde_json::json!(proc_start_time(std::process::id()));
        current["boot_id"] = serde_json::json!(boot_id());
        let _ = write_session(session_path, &current);
    }
    let owner_pid = session
        .get("owner_pid")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let owner_start = session.get("owner_start").and_then(|value| value.as_u64());
    // The last activity seen and how long this holder has seen it unchanged:
    // a step of the wall clock alone must not close a browser in use.
    let mut unchanged = (0, std::time::Instant::now());
    loop {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        let Some(current) = read_session(session_path) else {
            break;
        };
        if owner_pid > 1 && !owner_alive(owner_pid, owner_start) {
            break;
        }
        let last = current
            .get("last_activity")
            .and_then(|value| value.as_u64())
            .unwrap_or_default();
        if unchanged.0 != last {
            unchanged = (last, std::time::Instant::now());
        }
        let idle = now_secs().saturating_sub(last);
        if idle.min(unchanged.1.elapsed().as_secs()) > IDLE_LIMIT_SECS {
            break;
        }
        if current
            .get("close_requested")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let _ = child.stop();
    // A newer session of this space (another token) owns the session
    // file and the socket from here on; only this session's are removed.
    let token = session.get("cdp_token");
    if read_session(session_path).is_none_or(|current| current.get("cdp_token") == token) {
        let _ = std::fs::remove_file(session_path);
        release_sock_dir(&sock);
    }
    0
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

fn pipe_pair() -> Option<(std::fs::File, std::fs::File)> {
    use std::os::fd::FromRawFd as _;
    let mut fds = [0_i32; 2];
    #[allow(unsafe_code)]
    let made = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if made == -1 {
        return None;
    }
    #[allow(unsafe_code)]
    unsafe {
        Some((
            std::fs::File::from_raw_fd(fds[0]),
            std::fs::File::from_raw_fd(fds[1]),
        ))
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

pub struct RunningBrowser {
    pub lay: BrowserSpacePaths,
    pub token: String,
    pub ref_epoch: u64,
}

/// One random per-session token for the debugging socket handshake.
pub(crate) fn new_token() -> Result<String, WeftonError> {
    let mut bytes = [0_u8; 16];
    // A guessable token would open the browser to any process: refuse instead.
    getrandom::fill(&mut bytes).map_err(engine_err)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Make sure a browser is running for this space and return its endpoint.
/// A kept profile is reused; the default profile is recreated fresh.
/// With `require_existing`, a missing session is an error instead of a
/// fresh launch, so `snap`, `act` and `shot` never start a browser that
/// nobody opened.
/// What one `open` resolved for its launch: who asks, and the project
/// folder the launch shows the browser read-only. Verbs that drive a
/// running browser (`snap`, `act`, ...) reuse whatever runs.
#[derive(Clone, Debug, Default)]
pub struct OpenScope {
    /// A person asks (not an agent actor).
    pub human: bool,
    /// The person's project folder, shown at the space's project view.
    pub file_root: Option<PathBuf>,
    /// The opened page is itself on loopback, so its session may reach
    /// private addresses. Any other page gets no private access at
    /// all, even by redirect or subresource.
    pub private_page: bool,
}

impl OpenScope {
    /// No launch constraints: reuse the running browser as it is.
    pub fn reuse() -> Self {
        Self::default()
    }
}

/// The launch scope one open needs for its checked page: the project
/// stays bound only for a page of the project, and private addresses
/// stay reachable only for a page on loopback itself. A running
/// browser launched for another kind relaunches (see
/// [`reusable_token`]), so a public page never inherits loopback
/// access from an earlier open, nor a loopback page a project bind.
fn launch_scope(
    scope: &OpenScope,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    kind: crate::web_fetch::PageKind,
) -> OpenScope {
    use crate::web_fetch::PageKind;
    use wefton_contracts::platform_policy_records::NetworkMode;
    OpenScope {
        human: scope.human,
        file_root: if kind == PageKind::ProjectFile {
            scope.file_root.clone()
        } else {
            None
        },
        private_page: scope.human && network == NetworkMode::Full && kind == PageKind::Loopback,
    }
}

/// The folder the engine confines `file:` loads to: for a project
/// page the project's own view, so it cannot step sideways into the
/// space's other folders (`web/`, `downloads/`, `shots/`,
/// `profiles/`); the whole space otherwise.
fn engine_work_folder(space_root: &Path, file_root: Option<&Path>) -> PathBuf {
    if file_root.is_some() {
        space_root.join(crate::web_fetch::PROJECT_VIEW)
    } else {
        space_root.to_path_buf()
    }
}

pub fn ensure_running(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    scope: &OpenScope,
) -> Result<RunningBrowser, WeftonError> {
    ensure_running_mode(data_dir, space, keep, false, network, scope)
}

pub fn ensure_existing(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
) -> Result<RunningBrowser, WeftonError> {
    ensure_running_mode(
        data_dir,
        space,
        keep,
        true,
        wefton_contracts::platform_policy_records::NetworkMode::Full,
        &OpenScope::reuse(),
    )
}

/// The layout one browser call drives. In a turn the debugging socket
/// lives in the turn folder, never in the shared socket base; every other
/// path stays the same, so the session state ends with the turn.
pub(crate) fn turn_lay(lay: BrowserSpacePaths) -> BrowserSpacePaths {
    if crate::turn_supervisor::door_present() {
        let mut turned = lay;
        turned.sock = crate::turn_supervisor::turn_sock_path();
        turned
    } else {
        lay
    }
}

fn ensure_running_mode(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    require_existing: bool,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    scope: &OpenScope,
) -> Result<RunningBrowser, WeftonError> {
    let lay = turn_lay(layout(data_dir, space, keep));
    if require_existing && !lay.session_file.is_file() {
        return Err(err(
            ErrorCode::IoError,
            "No browser is open in this space; run wefton browser open <url> first.",
            "此空間尚未開啟瀏覽器，請先執行 wefton browser open <url>。",
            "engine_unavailable",
        ));
    }
    // Through the pin: a gone or replaced data folder fails instead of
    // being rebuilt for the browser. The space root belongs to the host;
    // everything below it is guest-writable, so it is created beneath the
    // root, links refused.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    pin.create_below(&lay.root)?;
    let space_dir = crate::space_fs::SpaceDir::open_root(&lay.root)
        .map_err(|_| crate::web_fetch::space_escape(&lay.root))?;
    for dir in [&lay.downloads, &lay.shots] {
        let rel = dir.strip_prefix(&lay.root).map_err(engine_err)?;
        space_dir
            .dir(rel, true)
            .map_err(|_| crate::web_fetch::space_escape(dir))?;
    }
    pin.create_below(&lay.control_dir)?;
    let network_name = match network {
        wefton_contracts::platform_policy_records::NetworkMode::None => "none",
        _ => "full",
    };
    let turned = crate::turn_supervisor::door_present();
    // An open reuses only a browser that shows the same project folder
    // with the same private access; anything else relaunches. Verbs reuse.
    let wanted_root = (!require_existing).then(|| scope.file_root.clone());
    let wanted_private = (!require_existing).then_some(scope.private_page);
    if let Some(session) = read_session(&lay.session_file)
        && let Some(token) = reusable_token(
            &session,
            &lay,
            network_name,
            require_existing,
            wanted_root.as_ref(),
            wanted_private,
        )
    {
        if turned {
            // The turn folder is the whole trust boundary: it is the
            // private directory the supervisor keeps, so no shared socket
            // base is checked here.
            if crate::turn_supervisor::turn_dirs_ok() && cdp_ready(&lay, &token) {
                return Ok(RunningBrowser {
                    token,
                    ref_epoch: session
                        .get("ref_epoch")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                    lay,
                });
            }
        } else {
            // A matching session whose socket base fails privacy or length
            // checks is refused with that reason on both launch and reuse,
            // and its session file is kept. A missing directory is not a
            // refusal and falls through to the stale-session handling.
            if let Some(refusal) = sock_dir_refusal(&lay.sock) {
                return Err(refusal);
            }
            if sock_dir_ok(&lay.sock) && cdp_ready(&lay, &token) {
                return Ok(RunningBrowser {
                    token,
                    ref_epoch: session
                        .get("ref_epoch")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                    lay,
                });
            }
        }
    }
    if require_existing {
        // In a turn the worker may have ended between calls (killed, idle,
        // over a limit): the door starts it again, and this call drives
        // the fresh page. Without a session nobody opened a page yet.
        if turned
            && lay.session_file.is_file()
            && let Some(revived) = revive_turn(&lay)
        {
            return revived;
        }
        // The holder is gone (killed, reboot): only an open starts a
        // browser, under the posture the project policy gives now.
        let _ = std::fs::remove_file(&lay.session_file);
        return Err(err(
            ErrorCode::IoError,
            "No browser is open in this space; run wefton browser open <url> first.",
            "此空間尚未開啟瀏覽器，請先執行 wefton browser open <url>。",
            "engine_unavailable",
        ));
    }
    // In a turn a fresh open drives the turn's worker through the door
    // (the supervisor starts it); it never prepares a second socket base
    // or launches a holder beside the turn. Only a door that vanished
    // mid-call falls through to the browser as before.
    if turned {
        match ensure_turn() {
            Ok(running) => return Ok(running),
            Err(TurnAttempt::Failed(error)) => return Err(error),
            Err(TurnAttempt::NoDoor) => {}
        }
    }
    // Verify and create the socket directory before anything is
    // closed, copied, or deleted, so a refused base destroys nothing.
    // The socket directory is short, private to the user (0700) and
    // never under a replaceable ancestor.
    prepare_sock_dir(&lay.sock)?;
    // A browser still running under another posture ends first.
    close_session(&lay)?;
    // Until the holder starts, a failed launch removes the socket
    // directory it prepared; from then on the holder owns it.
    let launch = || -> Result<(String, u64, serde_json::Value), WeftonError> {
        // A build with the built-in engine always uses it: this same
        // program re-entered as the browser worker, with no download
        // left on any path. Any other build downloads the headless
        // shell once, with the person's yes, and launches the copy.
        let exe = std::env::current_exe().map_err(engine_err)?;
        let (env, browser) = if crate::browser_embedded::embedded() {
            (
                InSandboxEnv {
                    // The engine confines file: loads to this folder.
                    work_folder: Some(engine_work_folder(&lay.root, scope.file_root.as_deref())),
                    // Only a page on loopback itself may reach private
                    // addresses; any other page gets no private access
                    // at all, even by redirect or subresource.
                    allow_private_network: scope.private_page,
                },
                engine_payload(&exe),
            )
        } else {
            crate::browser_bin::ensure_binary(data_dir)?;
            let in_space =
                crate::browser_bin::copy_into_space(data_dir, &lay.root, &lay.control_dir)?;
            // A build without the built-in engine names its missing
            // system libraries (and their packages) before the holder
            // starts, not after a silent timeout.
            if let Some(named) = crate::browser_bin::diagnose_missing_libraries(&in_space) {
                return Err(named);
            }
            (InSandboxEnv::default(), browser_args(&in_space, &lay))
        };
        let profile_rel = lay.profile.strip_prefix(&lay.root).map_err(engine_err)?;
        if keep.is_none() && std::fs::symlink_metadata(&lay.profile).is_ok() {
            // Removes a planted link itself, never what it points at.
            std::fs::remove_dir_all(&lay.profile)
                .or_else(|_| std::fs::remove_file(&lay.profile))
                .map_err(engine_err)?;
        }
        space_dir
            .dir(profile_rel, true)
            .map_err(|_| crate::web_fetch::space_escape(&lay.profile))?;
        // The mountpoint of the project view: a real directory, never a
        // planted link. The launch binds the project folder over it
        // read-only; the mount covers whatever sits here either way.
        if scope.file_root.is_some() {
            let view = lay.root.join(crate::web_fetch::PROJECT_VIEW);
            if std::fs::symlink_metadata(&view).is_ok_and(|meta| !meta.is_dir()) {
                std::fs::remove_file(&view).map_err(engine_err)?;
            }
            space_dir
                .dir(Path::new(crate::web_fetch::PROJECT_VIEW), true)
                .map_err(|_| crate::web_fetch::space_escape(&view))?;
        }
        let token = new_token()?;
        let argv = guest_argv_with_env(&exe, &lay, &token, &env, browser);
        let previous_epoch = read_session(&lay.session_file)
            .and_then(|value| value.get("ref_epoch").and_then(|item| item.as_u64()))
            .unwrap_or(0);
        // The browser is tied to the calling agent process: when that
        // process ends, the watchdog ends the browser with it.
        let owner_pid = parent_pid();
        let session = serde_json::json!({
            "space": space,
            "space_root": lay.root.to_string_lossy(),
            "profile": lay.profile.to_string_lossy(),
            "downloads": lay.downloads.to_string_lossy(),
            "cdp_token": token,
            "cdp_sock": lay.sock.to_string_lossy(),
            "network": network_name,
            "file_root": scope.file_root.as_ref().map(|root| root.to_string_lossy()),
            "private_network": scope.private_page,
            "pid": null,
            "pid_start": null,
            "owner_pid": owner_pid,
            "owner_start": proc_start_time(owner_pid as u32),
            "ref_epoch": previous_epoch + 1,
            "url": "about:blank",
            "title": "",
            "last_activity": now_secs(),
            "close_requested": false,
            "argv": argv,
        });
        write_session(&lay.session_file, &session)?;
        start_holder(&lay.session_file)?;
        Ok((token, previous_epoch, session))
    };
    let (token, previous_epoch, session) = launch().inspect_err(|_| release_sock_dir(&lay.sock))?;
    if let Err(timeout) = wait_ready(&lay, &token) {
        // When the downloaded engine never answers, its missing system
        // libraries (if any) are still the likelier cause than the wait.
        if !crate::browser_embedded::embedded() {
            let in_space = crate::browser_bin::in_space_binary(&lay.root);
            if let Some(named) = crate::browser_bin::diagnose_missing_libraries(&in_space) {
                return Err(named);
            }
        }
        return Err(timeout);
    }
    let current = read_session(&lay.session_file).unwrap_or(session);
    Ok(RunningBrowser {
        token: current
            .get("cdp_token")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        ref_epoch: current
            .get("ref_epoch")
            .and_then(|value| value.as_u64())
            .unwrap_or(previous_epoch + 1),
        lay,
    })
}

/// The token of a recorded session that this call may reuse. Every
/// call needs the recorded socket path; an open additionally needs the
/// same network posture and the same profile (a `--keep` name selects
/// its own profile, so a browser running another profile is never
/// reused for it), the same project folder when one is wanted, and the
/// same private access. Other verbs drive whatever browser the space
/// has.
pub fn reusable_token(
    session: &serde_json::Value,
    lay: &BrowserSpacePaths,
    network_name: &str,
    require_existing: bool,
    wanted_root: Option<&Option<PathBuf>>,
    wanted_private: Option<bool>,
) -> Option<String> {
    let text = |key: &str| session.get(key).and_then(|value| value.as_str());
    let same_posture = text("network") == Some(network_name)
        && text("profile") == Some(lay.profile.to_string_lossy().as_ref());
    let same_root = wanted_root.is_none_or(|wanted| {
        let recorded = text("file_root").map(PathBuf::from);
        match (wanted, &recorded) {
            (None, None) => true,
            // Sessions written before project folders carry no key.
            (None, Some(_)) => false,
            (Some(wanted), recorded) => Some(wanted) == recorded.as_ref(),
        }
    });
    // Sessions written before private access carry no key and never
    // match a wanted one: the first open relaunches them.
    let same_private = wanted_private.is_none_or(|wanted| {
        session
            .get("private_network")
            .and_then(|value| value.as_bool())
            == Some(wanted)
    });
    (text("cdp_sock") == Some(lay.sock.to_string_lossy().as_ref())
        && (require_existing || (same_posture && same_root && same_private)))
        .then(|| text("cdp_token").map(str::to_owned))
        .flatten()
}

pub fn touch_session(lay: &BrowserSpacePaths, patch: serde_json::Value) -> Result<(), WeftonError> {
    let mut session = read_session(&lay.session_file)
        .filter(serde_json::Value::is_object)
        .ok_or_else(|| engine_err("missing browser session"))?;
    if let (Some(object), Some(extra)) = (session.as_object_mut(), patch.as_object()) {
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
    }
    session["last_activity"] = serde_json::json!(now_secs());
    write_session(&lay.session_file, &session)
}

/// The page target the user means: the page whose address matches the
/// session's current page, else the first non-blank page, else the
/// first page. Pure over the target list so it can be tested directly.
pub fn preferred_target(targets: &serde_json::Value, wanted_url: &str) -> Option<String> {
    let items = targets.get("targetInfos")?.as_array()?;
    let mut first: Option<String> = None;
    let mut first_live: Option<String> = None;
    for item in items {
        if item.get("type").and_then(|value| value.as_str()) != Some("page") {
            continue;
        }
        let Some(id) = item.get("targetId").and_then(|value| value.as_str()) else {
            continue;
        };
        if first.is_none() {
            first = Some(id.to_owned());
        }
        let url = item
            .get("url")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        if !wanted_url.is_empty() && url == wanted_url {
            return Some(id.to_owned());
        }
        if first_live.is_none() && !url.is_empty() && url != "about:blank" {
            first_live = Some(id.to_owned());
        }
    }
    first_live.or(first)
}

/// One connected page: the CDP client plus the attached session.
pub struct PageSession {
    pub client: crate::browser_cdp::CdpClient,
    pub session: String,
}

/// Connect over the space socket and attach to the preferred page,
/// creating a blank page when the browser has none yet.
pub fn connect(running: &RunningBrowser) -> Result<PageSession, WeftonError> {
    let mut client = crate::browser_cdp::CdpClient::connect(&running.lay.sock, &running.token)?;
    let recorded = read_session(&running.lay.session_file).unwrap_or_default();
    let text = |key: &str| {
        recorded
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let (wanted_target, wanted_url) = (text("target_id"), text("url"));
    let targets = client.call("Target.getTargets", serde_json::json!({}), None)?;
    // The page the last open created is the page every later verb
    // drives, as long as it still exists.
    let opened = targets
        .get("targetInfos")
        .and_then(|value| value.as_array())
        .is_some_and(|items| {
            items.iter().any(|item| {
                !wanted_target.is_empty()
                    && item.get("targetId").and_then(|value| value.as_str())
                        == Some(wanted_target.as_str())
            })
        });
    let preferred = if opened {
        Some(wanted_target)
    } else {
        preferred_target(&targets, &wanted_url)
    };
    let target = match preferred {
        Some(target) => target,
        None => {
            let created = client.call(
                "Target.createTarget",
                serde_json::json!({"url": "about:blank"}),
                None,
            )?;
            created
                .get("targetId")
                .and_then(|value| value.as_str())
                .ok_or_else(|| engine_err("createTarget returned no id"))?
                .to_owned()
        }
    };
    let session = client.attach(&target)?;
    let _ = client.call("Page.enable", serde_json::json!({}), Some(&session));
    Ok(PageSession { client, session })
}

// Keep identity in the document. A WeakMap neither mutates the page nor
// gives a clone its source's reference. The session holds only the counter.
pub(crate) const TARGET_JS: &str = r#"
  const isPwd = el => el.localName === 'input' && String(el.type).toLowerCase() === 'password';
  const visible = el => {
    if (!el || !el.isConnected || el.disabled || el.type === 'hidden' || el.matches(':disabled')) return false;
    let depth = 0;
    for (let n = el; n; n = n.parentElement) {
      if (++depth > 256 || n.hasAttribute('hidden') || n.hasAttribute('inert') ||
          (n.localName === 'dialog' && !n.hasAttribute('open'))) return false;
      const s = getComputedStyle(n);
      if (s.display === 'none' || s.visibility === 'hidden' || s.visibility === 'collapse' ||
          s.opacity === '0' || (n === el && s.pointerEvents === 'none')) return false;
    }
    return true;
  };
  const interactive = el => {
    if (el.matches('a,button,input,select,textarea,summary,[contenteditable="true"],[tabindex],label[for]')) return true;
    if (/^(button|link|textbox|checkbox|radio|switch|tab|menuitem|menuitemcheckbox|menuitemradio|option|combobox|slider|spinbutton|treeitem|searchbox)$/i.test(el.getAttribute('role'))) return true;
    const listens = n => ['click','mousedown','mouseup','pointerdown','pointerup'].some(t =>
      typeof n['on'+t] === 'function' || n.hasAttribute('on'+t) || globalThis.__obscura_hasListener?.(n,t));
    if (listens(el)) return true;
    if ((el.localName === 'li' || (el.localName === 'span' && el.parentElement?.childElementCount > 1)) && !el.closest('button,a,input,label')) {
      let n = el.parentElement;
      for (let i=0; i<6 && n && n !== document.body; i++, n=n.parentElement) {
        if (listens(n)) return true;
      }
    }
    return getComputedStyle(el).cursor === 'pointer' && getComputedStyle(el.parentElement).cursor !== 'pointer';
  };
  const describe = el => el ? (el.localName + (el.id ? '#' + el.id : '')).slice(0,80).toWellFormed() : 'nothing';
  const activate = (el,p) => {
    if (p.shape) for (const type of ['pointerdown','mousedown','pointerup','mouseup']) {
      if (!el.isConnected) return;
      const EventType = type.startsWith('pointer') ? PointerEvent : MouseEvent;
      el.dispatchEvent(new EventType(type,{bubbles:true,cancelable:true,clientX:p.x,clientY:p.y}));
    }
    if (el.isConnected) el.click();
  };
  const clickablePoint = el => {
    const p = pointAt(el);
    if (p.miss) return p;
    for (let n = el; n && n !== document.body; n = n.parentElement) {
      if (interactive(n)) return p;
    }
    return {miss:describe(el) + ' (no clickable control)'};
  };
  const pointAt = el => {
    if (!visible(el)) return {miss:'hidden or disabled'};
    // The built-in renderer paints SVG as one image and hit-tests its
    // viewport. Dispatch to the referenced shape only if that image is on top.
    const svg = el.closest('svg');
    const box = svg || el;
    const r = box.getBoundingClientRect();
    if (!(r.width > 0 && r.height > 0)) return {miss:'empty box'};
    let center, overlap;
    for (const [u,v] of [[.5,.5],[.1,.1],[.9,.9],[.1,.9],[.9,.1]]) {
      const x = r.left + u*r.width, y = r.top + v*r.height;
      const hit = document.elementFromPoint(x,y);
      if (hit && (hit === box || box.contains(hit))) return {x,y,shape:!!svg && svg !== el};
      if (u === .5) center = describe(hit);
      // Obscura unions inline fragments across lines and can put a
      // following in-flow block above a float. Never bypass an overlay.
      if (hit && box === el && el.matches('span,li') && interactive(el) &&
          getComputedStyle(hit).position === 'static') {
        const s = getComputedStyle(el);
        if ((s.display === 'inline' && hit.parentElement === el.parentElement &&
             getComputedStyle(hit).display === 'inline') ||
            (['left','right'].includes(s.float) && el.parentElement?.nextElementSibling?.contains(hit) &&
             getComputedStyle(el.parentElement.nextElementSibling).position === 'static')) {
          overlap = {x,y,shape:true};
        }
      }
    }
    return overlap || {miss:center};
  };
  // Beyond the viewport a person scrolls and clicks. The snapshot lists
  // those too; every click path scrolls the target into view first and
  // hit-tests again, so a clipped box still refuses instead of misclicking.
  const offscreen = el => {
    const box = el.closest('svg') || el;
    const r = box.getBoundingClientRect();
    if (!(r.width > 0 && r.height > 0) || !visible(el)) return false;
    for (let n = box.parentElement; n && n !== document.body; n = n.parentElement) {
      const port = n.getBoundingClientRect();
      if ((r.bottom <= port.top || r.top >= port.bottom) && n.scrollHeight > n.clientHeight &&
          ['scroll','auto'].includes(getComputedStyle(n).overflowY)) return true;
    }
    const w = globalThis.innerWidth || 1280, h = globalThis.innerHeight || 720;
    return r.right <= 0 || r.bottom <= 0 || r.left >= w || r.top >= h;
  };
"#;

/// Options of one snapshot: the advertised `--all`, `--interactive`,
/// `--depth` and `--scope` flags. The default snapshot reads the page
/// text and the interactive elements, short and capped; `--interactive`
/// is the old short element list on its own; `--all` lists everything.
#[derive(Clone, Default)]
pub struct SnapOptions {
    pub all: bool,
    pub interactive: bool,
    pub depth: Option<u32>,
    pub scope: Option<String>,
}

/// Page text characters and default element lines before the snapshot
/// says where the rest is.
pub const SNAP_TEXT_CAP: usize = 1500;
/// Bound the text returned from the page for the file and find, in JS
/// string units. The inline character limit is applied in Rust.
const SNAP_FILE_TEXT_CAP: usize = 64 * 1024;
/// Element lines of a default snapshot before the `more with ...` trailer.
pub const SNAP_ITEM_CAP: usize = 60;
/// Element lines of an `--all` or `--interactive` snapshot.
const SNAP_FULL_ITEM_CAP: usize = 500;

/// Build the snapshot script for `options`. With `all`, every visible
/// element is listed; with `interactive` (or by default) only the
/// interactive ones; `depth` limits how far below the root elements
/// may sit; `scope` restricts the listing to one referenced subtree.
/// The next unused number also survives navigation to a new document.
pub fn snap_js(options: &SnapOptions, next: u64) -> String {
    let config = serde_json::json!({
        "next": next,
        "all": options.all,
        "interactive": options.interactive,
        "depth": options.depth,
        "scope": options.scope,
    });
    format!(
        r#"() => {{
  const CFG = {config};
{TARGET_JS}
  if (!CFG.next && !document.__weftonRefs) return JSON.stringify({{text:document.body?.innerText?.slice(0,{TEXT}),items:[]}});
  const state = document.__weftonRefs ??= (() => {{
    const ids = new WeakMap();
    return {{
      next: CFG.next,
      id(el, allocate) {{
        if (!allocate) return ids.get(el) || '?';
        if (!ids.has(el)) ids.set(el, 'e' + this.next++);
        return ids.get(el);
      }},
      get(ref) {{
        const walk = document.createTreeWalker(document, 1);
        for (let i = 0; i < 20000; i++) {{
          const el = walk.nextNode();
          if (!el || ids.get(el) === ref) return el;
        }}
      }}
    }};
  }})();
  const root = CFG.scope ? state.get(CFG.scope) : document.body;
  if (!root) return JSON.stringify({{scope_missing:!!CFG.scope,items:[]}});
  const wantText = !CFG.all && !CFG.interactive;
  let text = '';
  let text_cut = false;
  if (wantText && root.innerText) {{
    text = root.innerText.replace(/[ \t]+\n/g, '\n').replace(/\n{{3,}}/g, '\n\n').trim();
    text_cut = text.length > {TEXT};
    // JS slice can split a surrogate pair. JSON with an unpaired
    // surrogate would make the whole snapshot unreadable.
    text = text.slice(0, {TEXT}).toWellFormed();
  }}
  const depthOf = el => {{
    let d = 0;
    for (let n = el; n && n !== root && d <= 256; n = n.parentElement) d++;
    return d;
  }};
  const cap = (CFG.all || CFG.interactive) ? {FULL} : {SHORT};
  const picked = new Map();
  let drawing, blocks = 0, examined = 0;
  const walk = document.createTreeWalker(root, 1);
  let more = 0;
  for (let i = 0; i < 20000; i++) {{
    const el = walk.nextNode();
    if (!el) break;
    if (CFG.depth !== null && depthOf(el) > CFG.depth) continue;
    if (wantText && examined < 512 && (el.matches('canvas,svg') ||
        (el.matches('div,span,i') && !el.firstChild))) {{
      examined++;
      const image = el.matches('canvas,svg'), s = getComputedStyle(el);
      if ((image || parseFloat(s.borderTopWidth) > 0 ||
           (s.backgroundColor && !['transparent','rgba(0, 0, 0, 0)'].includes(s.backgroundColor))) && !pointAt(el).miss) {{
        const r = el.getBoundingClientRect();
        blocks += image ? 2 : 1;
        const [l,t,x,y] = drawing || [Infinity,Infinity,-Infinity,-Infinity];
        drawing = [Math.min(l,r.left),Math.min(t,r.top),Math.max(x,r.right),Math.max(y,r.bottom)];
      }}
    }}
    if (!CFG.all && !interactive(el) && !el.matches('dialog[open],[role="dialog"]')) continue;
    if (pointAt(el).miss && !offscreen(el)) continue;
    if (picked.size >= cap) {{ more++; continue; }}
    let kind = el.localName;
    const role = el.getAttribute('role');
    const input = kind === 'input', field = input || kind === 'textarea' || kind === 'select';
    const type = String(el.type || 'text').toLowerCase();
    if (input) kind += ' ' + (type === 'input' ? 'text' : type);
    else if (role && role !== 'presentation') kind += ' ' + role;
    if (field && el.readOnly) kind += ' readonly';
    if (input && /^(radio|checkbox)$/.test(type)) kind += el.checked ? ' checked' : ' unchecked';
    for (const state of ['checked','selected','expanded','pressed']) {{
      const v = el.getAttribute('aria-'+state);
      if (v) kind += ' '+state+'='+v;
    }}
    if (el.localName === 'textarea' && (el.matches('.ui-resizable') || (el.style.resize || getComputedStyle(el).resize) !== 'none')) {{
      const r = el.getBoundingClientRect();
      kind += ' '+Math.round(r.width)+'x'+Math.round(r.height)+' corner '+Math.floor(r.right-2)+','+Math.floor(r.bottom-2);
    }}
    kind = kind.slice(0,80).toWellFormed();
    if (el.matches('.ui-slider-handle,[role=slider]')) {{
      const r = el.getBoundingClientRect();
      let opts;
      try {{ opts = globalThis.jQuery?.(el.parentElement).data('ui-slider')?.options; }} catch {{}}
      const val = (name,key=name) => String(el.getAttribute('aria-value'+name) ?? opts?.[key] ?? '?').slice(0,12).toWellFormed();
      kind += ' handle '+Math.round(r.left+r.width/2)+','+Math.round(r.top+r.height/2)+
        ' min='+val('min')+' max='+val('max')+' value='+val('now','value')+' press ArrowLeft or press ArrowRight';
    }}
    const by = el.getAttribute('aria-labelledby')?.trim().split(/\s+/,4);
    const name = el.getAttribute('aria-label') || by?.map(id => document.getElementById(id)?.innerText).join(' ').trim() ||
        (field && el.labels?.[0]?.innerText);
    const value = isPwd(el) ? '' : el.value;
    const label = String((field && name ? [name,value].filter(Boolean).join(' ') : '') ||
        (field ? value : el.innerText) || name || value || el.getAttribute('placeholder') ||
        el.getAttribute('name') || [el.id, el.getAttribute('class')].filter(Boolean).join(' ')).trim().replace(/\s+/g, ' ').slice(0,80).toWellFormed();
    // A delegated list or a pointer wrapper around the very same
    // control is less useful than the inner target. Keep distinct actions.
    if (!CFG.all) {{
      for (let n = el.parentElement; n && n !== root; n = n.parentElement) {{
        const parent = picked.get(n);
        if (parent && (['ul','ol'].includes(n.localName) ||
            (['span','div','li'].includes(n.localName) && parent.text === label && label))) picked.delete(n);
      }}
    }}
    picked.set(el, {{kind,text:label}});
  }}
  if (blocks >= 2) {{
    const [l,t,x,y] = drawing.map(Math.round);
    text = 'drawn area '+(x-l)+'x'+(y-t)+' at '+l+','+t+': look at it with browser shot\n'+text;
  }}
  const items = Array.from(picked, ([el,item]) => ({{ref:state.id(el, CFG.next),...item}}));
  for (const item of items) if (item.kind.startsWith('textarea ') && item.kind.includes(' corner '))
    item.kind += ' wefton browser act '+item.ref+' drag by 20,20';
  return JSON.stringify({{url:location.href,title:document.title.toWellFormed(),text,text_cut,items,more,next:state.next}});
}}"#,
        TEXT = SNAP_FILE_TEXT_CAP,
        SHORT = SNAP_ITEM_CAP,
        FULL = SNAP_FULL_ITEM_CAP,
    )
}

// A comparison must not publish refs, advance the epoch or persist form data.
pub(crate) fn observe(page: &mut PageSession) -> Result<Vec<String>, WeftonError> {
    let script = snap_js(&SnapOptions::default(), 0);
    let raw = page.client.eval_fn_string(&page.session, &script)?;
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(engine_err)?;
    Ok(snap_lines(
        v["text"].as_str().unwrap_or_default(),
        v["items"].as_array().map_or(&[], Vec::as_slice),
        v["more"].as_u64().unwrap_or(0),
        false,
    ))
}

pub(crate) fn change(before: &[String], after: &[String]) -> String {
    use std::collections::HashSet;
    fn reference(line: &str) -> Option<u64> {
        line.split_once(' ')?.0.strip_prefix('e')?.parse().ok()
    }
    for (from, to, removed) in [(before, after, false), (after, before, true)] {
        let old: HashSet<_> = from.iter().collect();
        let refs: HashSet<_> = from.iter().filter_map(|s| reference(s)).collect();
        let mut parts = Vec::new();
        for line in to.iter().filter(|s| !s.is_empty() && !old.contains(s)) {
            let verb = if removed {
                "disappeared"
            } else if reference(line).is_some_and(|id| refs.contains(&id)) {
                "changed"
            } else {
                "appeared"
            };
            parts.push(format!("{line} {verb}"));
            if parts.len() == if removed { 3 } else { 6 } {
                break;
            }
        }
        if !parts.is_empty() {
            let held = wefton_foundation::redact::held_value_registry();
            let clean = wefton_foundation::redact::scrub_secrets(&parts.join(", "), &held);
            return clean.chars().take(400).collect();
        }
    }
    "nothing changed".into()
}

pub struct SnapResult {
    pub change: Option<String>,
    pub url: String,
    pub title: String,
    pub items: Vec<serde_json::Value>,
    pub lines: Vec<String>,
    pub preview: Option<String>,
    pub epoch: u64,
}

/// Lines of one snapshot reply: the page text first, then the element
/// lines, then where the rest is when the snapshot was capped. Pure, so
/// the caps and the `more with ...` trailer are unit-tested without a
/// running browser.
pub fn snap_lines(
    text: &str,
    items: &[serde_json::Value],
    more: u64,
    text_cut: bool,
) -> Vec<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines.extend(items.iter().map(|item| {
        format!(
            "{} {} \"{}\"",
            item.get("ref").and_then(|v| v.as_str()).unwrap_or("?"),
            item.get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("element"),
            item.get("text").and_then(|v| v.as_str()).unwrap_or("")
        )
    }));
    if more > 0 {
        lines.push(format!(
            "… and {more} more elements: snap --all lists them all, snap --scope <ref> narrows to one part"
        ));
    }
    if text_cut {
        lines.push("… text cut here, see the full snapshot file for more".to_owned());
    }
    lines
}

pub fn snap(data_dir: &Path, space: &str, keep: Option<&str>) -> Result<SnapResult, WeftonError> {
    snap_with_options(data_dir, space, keep, &SnapOptions::default())
}

pub fn snap_with_options(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    options: &SnapOptions,
) -> Result<SnapResult, WeftonError> {
    if let Some(scope) = &options.scope {
        check_reference(scope)?;
    }
    let running = ensure_existing(data_dir, space, keep)?;
    let saved = read_session(&running.lay.session_file).unwrap_or_default();
    let next = saved["next_ref"].as_u64().unwrap_or(1);
    let script = snap_js(options, next);
    let mut page = connect(&running)?;
    let result = page.client.eval_fn_string(&page.session, &script)?;
    let parsed: serde_json::Value = serde_json::from_str(&result).map_err(engine_err)?;
    if parsed.get("scope_missing") == Some(&serde_json::Value::Bool(true)) {
        return Err(err(
            ErrorCode::StaleEpoch,
            "The page has changed; take a new snapshot first.",
            "頁面已變更，請先重新取得快照。",
            "stale_ref",
        ));
    }
    let items = parsed
        .get("items")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let text = parsed
        .get("text")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let more = parsed
        .get("more")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let text_cut = parsed
        .get("text_cut")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let preview = text
        .char_indices()
        .nth(SNAP_TEXT_CAP)
        .map(|(end, _)| snap_lines(&text[..end], &items, more, true).join("\n"));
    let mut lines = snap_lines(text, &items, more, false);
    if text_cut {
        lines.push(
            "… page text exceeds the snapshot limit. Use snap --scope <ref> to narrow it.".into(),
        );
    }
    let url = parsed
        .get("url")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    let title = parsed
        .get("title")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    let epoch = saved["ref_epoch"].as_u64().unwrap_or(0).saturating_add(1);
    let next = parsed["next"].as_u64().unwrap_or(next).max(next);
    touch_session(
        &running.lay,
        serde_json::json!({"url": url, "title": title, "next_ref": next, "ref_epoch": epoch}),
    )?;
    Ok(SnapResult {
        change: None,
        url,
        title,
        items,
        lines,
        preview,
        epoch,
    })
}

pub fn open_url(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    url: &str,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    scope: &OpenScope,
) -> Result<SnapResult, WeftonError> {
    use wefton_contracts::platform_policy_records::NetworkMode;
    let lay = layout(data_dir, space, keep);
    let (address, kind) = match network {
        NetworkMode::None => {
            // In an isolated namespace only pages inside the space
            // (file://) open in practice: a loopback address would
            // reach only listeners inside the browser's own namespace,
            // never the agent's servers, so it is refused up front
            // with everything else. The address is decoded and the
            // file opened beneath the space before anything starts.
            // A space file is not a project page: no bind, no private
            // access.
            (
                crate::web_fetch::confined_file_url(&lay.root, url)?,
                crate::web_fetch::PageKind::Public,
            )
        }
        NetworkMode::Allowlist => {
            return Err(err(
                ErrorCode::Forbidden,
                wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_EN,
                wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_ZH,
                "network_denied",
            ));
        }
        // A person with the full network opens this machine's own
        // pages and project files; every other caller keeps the one
        // strict check.
        NetworkMode::Full if scope.human => crate::web_fetch::check_person_open_url(
            data_dir,
            &lay.root,
            scope.file_root.as_deref(),
            url,
        )?,
        NetworkMode::Full => (
            crate::web_fetch::check_fetch_url(url)?.url.to_string(),
            crate::web_fetch::PageKind::Public,
        ),
    };
    let scope = launch_scope(scope, network.clone(), kind);
    let running = ensure_running(data_dir, space, keep, network, &scope)?;
    show(running, data_dir, space, keep, &address)
}

/// Point one new page of a running browser at `address` and read it.
fn show(
    running: RunningBrowser,
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    address: &str,
) -> Result<SnapResult, WeftonError> {
    let downloads = running.lay.downloads.to_string_lossy().into_owned();
    let recorded = read_session(&running.lay.session_file).unwrap_or_default();
    let mut client = crate::browser_cdp::CdpClient::connect(&running.lay.sock, &running.token)?;
    // A kept profile always uses its persistent default context, the
    // same one on every open. Without --keep each open gets a fresh
    // context (Target.createBrowserContext), so cookies and storage of
    // one open never reach the next; the previous one is disposed.
    let context_id = if keep.is_some() {
        None
    } else {
        if let Some(previous) = recorded.get("context_id").and_then(|value| value.as_str()) {
            let _ = client.call(
                "Target.disposeBrowserContext",
                serde_json::json!({"browserContextId": previous}),
                None,
            );
        }
        let context = client.call(
            "Target.createBrowserContext",
            serde_json::json!({"disposeOnDetach": false}),
            None,
        )?;
        Some(
            context
                .get("browserContextId")
                .and_then(|value| value.as_str())
                .ok_or_else(|| engine_err("createBrowserContext returned no id"))?
                .to_owned(),
        )
    };
    // Downloads land in the space downloads dir and nowhere else.
    let mut download = serde_json::json!({
        "behavior": "allow",
        "downloadPath": downloads,
        "eventsEnabled": false,
    });
    let mut create = serde_json::json!({"url": "about:blank"});
    if let Some(context_id) = &context_id {
        download["browserContextId"] = serde_json::json!(context_id);
        create["browserContextId"] = serde_json::json!(context_id);
    }
    let _ = client.call("Browser.setDownloadBehavior", download, None);
    let created = client.call("Target.createTarget", create, None)?;
    let target = created
        .get("targetId")
        .and_then(|value| value.as_str())
        .ok_or_else(|| engine_err("createTarget returned no id"))?
        .to_owned();
    let session = client.attach(&target)?;
    // Every later verb drives exactly this page.
    touch_session(
        &running.lay,
        serde_json::json!({
            "target_id": target,
            "context_id": context_id,
            "url": address,
        }),
    )?;
    let _ = client.call("Page.enable", serde_json::json!({}), Some(&session));
    let navigation = client.call(
        "Page.navigate",
        serde_json::json!({"url": address}),
        Some(&session),
    )?;
    if navigation
        .get("errorText")
        .and_then(|value| value.as_str())
        .is_some_and(|error| !error.is_empty())
    {
        return Err(err(
            ErrorCode::IoError,
            "Browser navigation failed; check the address and try again.",
            "瀏覽器導覽失敗；請檢查網址後再試。",
            "navigation_failed",
        ));
    }
    client.wait_event(
        &session,
        "Page.loadEventFired",
        std::time::Duration::from_secs(30),
    );
    drop(client);
    snap(data_dir, space, keep)
}

/// A reference is `e` and a number; anything else could change the meaning of
/// the script it is placed in.
pub(crate) fn check_reference(reference: &str) -> Result<(), WeftonError> {
    if !reference.strip_prefix('e').is_some_and(|rest| {
        (1..=16).contains(&rest.len()) && rest.bytes().all(|ch| ch.is_ascii_digit())
    }) {
        return Err(err(
            ErrorCode::InvalidInput,
            "The element reference is not valid; take a new snapshot.",
            "元素編號無效，請重新取得快照。",
            "stale_ref",
        ));
    }

    Ok(())
}

fn stale_ref() -> WeftonError {
    err(
        ErrorCode::StaleEpoch,
        "The referenced element is gone.",
        "元素已不存在。",
        "stale_ref",
    )
}

fn mouse_action(
    page: &mut PageSession,
    target: &str,
    action: &str,
    value: Option<&str>,
) -> Result<(), WeftonError> {
    let point = |page: &mut PageSession, target: &str, click: bool, align: &str| {
        let script = format!(
            r#"() => {{
            {TARGET_JS}
            let el = {target};
            if (!el) return '';
            if (!{click} && el.matches('.ui-slider')) el = el.querySelector('.ui-slider-handle') || el;
            if ('{align}') el.scrollIntoView({{block:'{align}'}});
            const p = {click} ? clickablePoint(el) : pointAt(el);
            if (!{click} && !p.miss && el.localName === 'textarea') {{
              const r = el.getBoundingClientRect(), x = Math.floor(r.right-2), y = Math.floor(r.bottom-2);
              const hit = document.elementFromPoint(x,y);
              if (hit === el || (hit?.matches('.ui-resizable-handle') && el.parentElement.contains(hit))) return JSON.stringify({{x,y}});
              return JSON.stringify({{miss:describe(hit)}});
            }}
            if (p.shape && {click}) activate(el,p);
            return JSON.stringify(p);
        }}"#
        );
        let raw = page.client.eval_fn_string(&page.session, &script)?;
        if raw.is_empty() {
            return Err(stale_ref());
        }
        let p: serde_json::Value = serde_json::from_str(&raw).map_err(engine_err)?;
        if let Some(hit) = p["miss"].as_str() {
            return Err(err(
                ErrorCode::InvalidInput,
                &format!("Click missed. At the target: {hit}."),
                &format!("未點中。目標位置：{hit}。"),
                "click_missed",
            ));
        }
        let x = p["x"].as_f64().ok_or_else(stale_ref)?;
        let y = p["y"].as_f64().ok_or_else(stale_ref)?;
        Ok((x, y, p["shape"] == true))
    };
    let (x, y, shape) = point(page, target, action == "click", "center")?;
    if shape && action == "click" {
        return Ok(());
    }
    let (end_x, end_y) = if action == "drag" {
        let dest = value.unwrap_or_default();
        if dest.starts_with('e') {
            check_reference(dest)?;
            let (a, b, _) = point(
                page,
                &format!("document.__weftonRefs?.get('{dest}')"),
                false,
                "nearest",
            )?;
            // Revealing the destination may have moved the source. Recheck without scrolling.
            let (x, y, _) = point(page, target, false, "")?;
            return dispatch_mouse(page, action, (x, y), (a, b));
        } else if let Some((dx, dy)) = dest.strip_prefix("by:").and_then(drag_delta) {
            (x + dx, y + dy)
        } else {
            drag_delta(dest).ok_or_else(stale_ref)?
        }
    } else {
        (x, y)
    };
    dispatch_mouse(page, action, (x, y), (end_x, end_y))
}

fn dispatch_mouse(
    page: &mut PageSession,
    action: &str,
    (x, y): (f64, f64),
    (end_x, end_y): (f64, f64),
) -> Result<(), WeftonError> {
    if action == "drag" {
        let resize = format!(
            r#"() => {{
          const el = document.elementFromPoint({x},{y});
          if (el?.localName !== 'textarea' || el.disabled) return '';
          const r = el.getBoundingClientRect(), s = getComputedStyle(el);
          const mode = el.style.resize || s.resize;
          if (r.right-({x}) > 10 || r.bottom-({y}) > 10 || mode === 'none') return '';
          if (mode !== 'vertical') el.style.width = Math.max(1,(parseFloat(s.width)||r.width)+{end_x}-({x}))+'px';
          if (mode !== 'horizontal') el.style.height = Math.max(1,(parseFloat(s.height)||r.height)+{end_y}-({y}))+'px';
          return 'resized';
        }}"#
        );
        if page.client.eval_fn_string(&page.session, &resize)? == "resized" {
            return Ok(());
        }
    }
    let mut send = |kind: &str, x: f64, y: f64| {
        let buttons = u8::from(kind != "mouseReleased");
        page.client.call(
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": kind, "x": x, "y": y, "button": "left",
                "buttons": buttons, "clickCount": 1
            }),
            Some(&page.session),
        )
    };
    send("mousePressed", x, y)?;
    if action == "drag" {
        for i in 1..=10 {
            let t = f64::from(i) / 10.0;
            if let Err(error) = send("mouseMoved", x + (end_x - x) * t, y + (end_y - y) * t) {
                let _ = send("mouseReleased", end_x, end_y);
                return Err(error);
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }
    send("mouseReleased", end_x, end_y)?;
    Ok(())
}

pub(crate) fn drag_delta(dest: &str) -> Option<(f64, f64)> {
    let (dx, dy) = dest.split_once(',')?;
    Some((
        f64::from(dx.parse::<i16>().ok()?),
        f64::from(dy.parse::<i16>().ok()?),
    ))
}

fn act_point(
    data_dir: &Path,
    space: &str,
    reference: &str,
    action: &str,
    value: Option<&str>,
) -> Result<SnapResult, WeftonError> {
    let invalid = || {
        err(
            ErrorCode::InvalidInput,
            "Use browser act X,Y click or browser act X,Y drag X,Y.",
            "請用 browser act X,Y click 或 browser act X,Y drag X,Y。",
            "usage_error",
        )
    };
    let start = drag_delta(reference).ok_or_else(invalid)?;
    let end = match (action, value) {
        ("click", None) => start,
        ("drag", Some(dest)) => drag_delta(dest).ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let running = ensure_existing(data_dir, space, None)?;
    let mut page = connect(&running)?;
    let before = observe(&mut page)?;
    let points = serde_json::json!([start, end]);
    let script = format!(
        r#"() => {{
      const pts = {points}, clip = document.__weftonShot;
      if (clip) {{
        if (pts.some(([x,y]) => x < 0 || y < 0 || x >= Math.round(clip.width*clip.scale) ||
            y >= Math.round(clip.height*clip.scale))) return '';
        for (const p of pts) {{ p[0] /= clip.scale; p[1] /= clip.scale; }}
        const [a,b] = pts;
        if (Math.abs(a[0]-b[0]) >= innerWidth || Math.abs(a[1]-b[1]) >= innerHeight) return '';
        scrollTo(Math.floor((a[0]+b[0]-innerWidth)/2),Math.floor((a[1]+b[1]-innerHeight)/2));
        for (const p of pts) {{ p[0] -= scrollX; p[1] -= scrollY; }}
      }}
      if (pts.some(([x,y]) => !(x >= 0 && y >= 0 && x < innerWidth && y < innerHeight))) return '';
      const hit = document.elementFromPoint(...pts[0]);
      const handle = hit?.closest('.ui-slider')?.querySelector('.ui-slider-handle');
      if ('{action}' === 'drag' && handle && !hit.closest('.ui-slider-handle')) {{
        const r = handle.getBoundingClientRect(), p = [r.left+r.width/2,r.top+r.height/2];
        if (handle.contains(document.elementFromPoint(...p))) pts[0] = p;
      }}
      return JSON.stringify(pts.map(([x,y]) => {{
        const el = document.elementFromPoint(x,y);
        const role = el?.getAttribute('role') || el?.localName || 'nothing';
        const text = el?.getAttribute('aria-label') || el?.innerText || el?.id || '';
        return [x,y,(role+' '+text).trim().replace(/\s+/g,' ').slice(0,120).toWellFormed()];
      }}));
    }}"#
    );
    let raw = page.client.eval_fn_string(&page.session, &script)?;
    if raw.is_empty() {
        return Err(err(
            ErrorCode::InvalidInput,
            "That point is outside the page or the gesture does not fit on screen.",
            "座標超出頁面，或拖曳範圍超出畫面。",
            "outside_page",
        ));
    }
    let [(x, y, from), (a, b, to)]: [(f64, f64, String); 2] =
        serde_json::from_str(&raw).map_err(engine_err)?;
    let tail = value
        .map(|dest| format!(" → {dest} {to}"))
        .unwrap_or_default();
    let hit = format!("{reference} {from}{tail}");
    dispatch_mouse(&mut page, action, (x, y), (a, b))?;
    drop(page);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let mut result = snap(data_dir, space, None)?;
    result.change = Some(change(&before, &result.lines));
    result.preview = result.preview.map(|text| format!("{hit}\n{text}"));
    result.lines.insert(0, hit);
    Ok(result)
}

pub fn act(
    data_dir: &Path,
    space: &str,
    reference: &str,
    action: &str,
    value: Option<&str>,
) -> Result<SnapResult, WeftonError> {
    if reference.contains(',') {
        return act_point(data_dir, space, reference, action, value);
    }
    check_reference(reference)?;
    let running = ensure_existing(data_dir, space, None)?;
    let target = format!("document.__weftonRefs?.get('{reference}')");
    let before;
    {
        let mut page = connect(&running)?;
        let session = page.session.clone();
        let verify = format!("() => JSON.stringify({{found: !!{target}}})");
        let live = page.client.eval_fn_string(&session, &verify)?;
        if serde_json::from_str::<serde_json::Value>(&live).map_err(engine_err)?["found"] != true {
            return Err(stale_ref());
        }
        if let ("drag", Some((start, end))) = (action, value.and_then(|v| v.split_once(' '))) {
            drop(page);
            return act_point(data_dir, space, start, action, Some(end));
        }
        before = observe(&mut page)?;
        match action {
            "click" | "drag" => {
                mouse_action(&mut page, &target, action, value)?;
            }
            "fill" => {
                let text = value.unwrap_or_default();
                // Input.insertText replaces the field's selection. Selecting
                // the document leaves the caret at the end in Obscura.
                let ready = page.client.eval_string(
                    &session,
                    &format!(
                        r#"(() => {{
                            const el = {target};
                            if (!el || el.disabled || el.readOnly) return '';
                            // Obscura will even replace the submitted value of
                            // a checkbox if insertText is sent to it.
                            if (el.localName === 'input' && ['button', 'checkbox', 'file',
                                'hidden', 'image', 'radio', 'reset', 'submit'].includes(el.type)) return '';
                            el.focus();
                            if (el.localName === 'input' || el.localName === 'textarea') el.select();
                            else if (el.isContentEditable) document.execCommand('selectAll', false, null);
                            else return '';
                            return document.activeElement === el ? 'ready' : '';
                        }})()"#
                    ),
                )?;
                if ready != "ready" {
                    return Err(err(
                        ErrorCode::InvalidInput,
                        "The field cannot be filled. Choose an editable field.",
                        "無法填寫此欄位。請選擇可編輯的欄位。",
                        "usage_error",
                    ));
                }
                page.client.call(
                    "Input.insertText",
                    serde_json::json!({"text": text}),
                    Some(&session),
                )?;
            }
            "set" => {
                let number = value
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|n| n.is_finite());
                let result = page.client.eval_string(&session, &format!(
                    r#"(() => {{
                        const el = {target};
                        if (!el || el.localName !== 'input' || el.type !== 'range' || el.disabled || {number} === null) return '';
                        el.value = String({number});
                        el.dispatchEvent(new Event('input', {{bubbles:true}}));
                        if (el.isConnected) el.dispatchEvent(new Event('change', {{bubbles:true}}));
                        return 'ok';
                    }})()"#, number=serde_json::json!(number)))?;
                if result != "ok" {
                    return Err(err(
                        ErrorCode::InvalidInput,
                        "Use set with a range input and a number.",
                        "請對滑桿使用 set 和數字。",
                        "usage_error",
                    ));
                }
            }
            "select" => {
                let wanted =
                    serde_json::to_string(value.unwrap_or_default()).map_err(engine_err)?;
                page.client.eval_void(
                    &session,
                    &format!(
                        "(() => {{ const el = {target}; if (!el) return; el.value = {wanted}; el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); }})()"
                    ),
                )?;
            }
            "press" => {
                let key = value.unwrap_or("Enter");
                // Key events go to the active element, which may still be
                // the field filled by the previous command.
                let focused = page.client.eval_string(
                    &session,
                    &format!(
                        r#"(() => {{
                            const el = {target};
                            if (!el || el.disabled || !el.focus) return '';
                            el.focus();
                            return document.activeElement === el ? 'ready' : '';
                        }})()"#
                    ),
                )?;
                if focused != "ready" {
                    return Err(err(
                        ErrorCode::InvalidInput,
                        "The control cannot receive a key press. Choose a focusable control.",
                        "此控制項無法接收按鍵。請選擇可取得焦點的控制項。",
                        "usage_error",
                    ));
                }
                let arrows = ["ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown"];
                let vk = arrows.iter().position(|&k| k == key).map(|i| 37 + i);
                for kind in ["keyDown", "keyUp"] {
                    page.client.call(
                        "Input.dispatchKeyEvent",
                        serde_json::json!({"type": kind, "key": key, "windowsVirtualKeyCode": vk, "code": vk.map(|_| key), "text": if key.len() == 1 { key } else { "" }}),
                        Some(&session),
                    )?;
                }
            }
            _ => {
                return Err(err(
                    ErrorCode::InvalidInput,
                    "The action is not supported.",
                    "不支援這個動作。",
                    "usage_error",
                ));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    let mut result = snap(data_dir, space, None)?;
    result.change = Some(change(&before, &result.lines));
    Ok(result)
}

/// Scale that fits `width` by `height` inside 1280 by 800, never above 1.
pub fn fit_scale(width: f64, height: f64) -> f64 {
    if width <= 0.0 || height <= 0.0 {
        return 1.0;
    }
    (1280.0 / width).min(800.0 / height).min(1.0)
}

/// Dimensions of a JPEG from its start-of-frame segment, when parseable.
pub fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2;
    while index + 4 <= bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }
        let marker = bytes[index + 1];
        if marker == 0xD8 || marker == 0xD9 || (0xD0..=0xD7).contains(&marker) {
            index += 2;
            continue;
        }
        let length = u16::from_be_bytes([bytes[index + 2], bytes[index + 3]]) as usize;
        if length < 2 || index + 2 + length > bytes.len() {
            return None;
        }
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && length >= 7 {
            let height = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
            let width = u16::from_be_bytes([bytes[index + 7], bytes[index + 8]]) as u32;
            return Some((width, height));
        }
        index += 2 + length;
    }
    None
}

/// Save a JPEG screenshot of at most 1280 by 800 and return its path.
/// A full-page capture is scaled at capture time so the written file
/// never exceeds the cap, and the result is checked before writing.
pub fn shot(data_dir: &Path, space: &str, full: bool) -> Result<PathBuf, WeftonError> {
    let running = ensure_existing(data_dir, space, None)?;
    let mut page = connect(&running)?;
    let session = page.session.clone();
    let clip;
    let bytes = {
        let mut params = if crate::browser_embedded::embedded() {
            serde_json::json!({"format": "png"})
        } else {
            serde_json::json!({"format": "jpeg", "quality": 80})
        };
        if full {
            let metrics = page.client.eval_fn_string(
                &session,
                "() => JSON.stringify({w: Math.max(document.documentElement.scrollWidth, document.body ? document.body.scrollWidth : 0), h: Math.max(document.documentElement.scrollHeight, document.body ? document.body.scrollHeight : 0)})",
            )?;
            let metrics: serde_json::Value = serde_json::from_str(&metrics).map_err(engine_err)?;
            let width = metrics.get("w").and_then(|v| v.as_f64()).unwrap_or(1280.0);
            let height = metrics.get("h").and_then(|v| v.as_f64()).unwrap_or(800.0);
            params["captureBeyondViewport"] = serde_json::json!(true);
            params["clip"] = serde_json::json!({
                "x": 0.0, "y": 0.0, "width": width, "height": height,
                "scale": fit_scale(width, height),
            });
        }
        clip = params["clip"].clone();
        let shot = page
            .client
            .call("Page.captureScreenshot", params, Some(&session))?;
        let data = shot
            .get("data")
            .and_then(|value| value.as_str())
            .ok_or_else(|| engine_err("screenshot returned no data"))?;
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(engine_err)?
    };
    if let Some((width, height)) = jpeg_dimensions(&bytes)
        && (width > 1280 || height > 800)
    {
        return Err(err(
            ErrorCode::IoError,
            "The screenshot exceeded the size limit; it was not saved.",
            "截圖超出大小上限，未儲存。",
            "engine_unavailable",
        ));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or_default();
    // Written beneath the space root with no link followed: the guest
    // can write `shots`, so a planted link is refused, never followed.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let path = crate::web_fetch::write_space_file(
        &pin,
        &running.lay.root,
        "shots",
        &format!(
            "shot-{stamp}.{}",
            if bytes.starts_with(b"\x89PNG") {
                "png"
            } else {
                "jpg"
            }
        ),
        &bytes,
    )?;
    page.client
        .eval_void(&session, &format!("document.__weftonShot = {clip}"))?;
    let _ = touch_session(&running.lay, serde_json::json!({}));
    Ok(path)
}

/// The one browser space of an agent's sandbox.
pub const SANDBOX_SPACE: &str = "agent";

/// Where the browser of an agent's sandbox keeps its state: the sandbox's own
/// temporary folder, which ends with the turn.
pub fn sandbox_data_dir_path() -> PathBuf {
    std::env::temp_dir().join("wefton-browser-agent")
}

pub fn sandbox_data_dir() -> Result<PathBuf, WeftonError> {
    let dir = sandbox_data_dir_path();
    ensure_private_dir(&dir)?;
    Ok(dir)
}

/// The relay serializes CDP connections, but opening or acting and then
/// taking the reply snapshot uses several connections. Keep the same page
/// current for the whole command. The directory outlives session.json
/// (close removes it), and the kernel releases the lock on client death.
pub(crate) fn lock_sandbox_browser(dir: &Path) -> Result<std::fs::File, WeftonError> {
    use rustix::fs::{Mode, OFlags, open};
    use std::time::{Duration, Instant};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = std::fs::File::from(open(dir, flags, Mode::empty()).map_err(engine_err)?);
    let deadline = Instant::now() + Duration::from_secs(READY_LIMIT_SECS);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::Error(error)) => return Err(engine_err(error)),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(err(
                    ErrorCode::IoError,
                    "Another browser command is still running. Try again when it finishes.",
                    "其他瀏覽器指令仍在執行。請等它結束後再試。",
                    "browser_busy",
                ));
            }
        }
    }
}

fn reason_path(control: &Path) -> PathBuf {
    control.join("ended")
}

/// Resolve an agent-set limit against the built-in cap: the environment
/// may only lower what the program allows, never raise it. A higher value
/// changes nothing; the launcher owns any higher cap once the worker
/// belongs to the turn.
pub fn limit_below(request: Option<u64>, cap: u64) -> u64 {
    request
        .filter(|value| *value > 0)
        .map(|value| value.min(cap))
        .unwrap_or(cap)
}

/// The named reason of a worker that ended itself over a limit.
pub fn why_it_ended(data_dir: &Path) -> Option<WeftonError> {
    let path = reason_path(&control_dir(data_dir, SANDBOX_SPACE));
    let why = std::fs::read_to_string(path).ok()?;
    let limit = why.strip_prefix("memory ")?;
    Some(err(
        ErrorCode::IoError,
        &format!(
            "The browser was ended: it used more than {limit} MB of memory. Open a page again, or a smaller one."
        ),
        &format!("瀏覽器已結束：使用的記憶體超過 {limit} MB。請重新開啟頁面，或改開較小的頁面。"),
        "browser_memory_limit",
    ))
}

/// Drive the turn's worker after it ended between calls: ask the door
/// for the running worker (the supervisor starts it again when it died),
/// record the fresh credentials, and return them. `None` means there is
/// no door or the door dropped the call, so the caller reports that no
/// browser is open.
fn revive_turn(lay: &BrowserSpacePaths) -> Option<Result<RunningBrowser, WeftonError>> {
    let creds = match crate::turn_supervisor::request_turn_worker() {
        Ok(creds) => creds,
        Err(crate::turn_supervisor::DoorFailure::NoDoor) => return None,
        Err(crate::turn_supervisor::DoorFailure::NoWorker(reason)) => {
            return Some(Err(worker_ended_error(&reason)));
        }
    };
    let epoch = read_session(&lay.session_file)
        .and_then(|value| value.get("ref_epoch").and_then(|item| item.as_u64()))
        .unwrap_or(0)
        + 1;
    // A restarted worker is a fresh browser: old references name nothing.
    // No process id is recorded: the client never ends a process by an id
    // it was told; closing the worker is a door request.
    let fresh = serde_json::json!({
        "cdp_token": creds.token,
        "cdp_sock": creds.sock.to_string_lossy(),
        "url": "about:blank",
        "title": "",
        "ref_epoch": epoch,
    });
    if let Err(error) = touch_session(lay, fresh) {
        return Some(Err(error));
    }
    if !crate::turn_supervisor::turn_dirs_ok() {
        return Some(Err(engine_err("the turn's browser folder is unusable")));
    }
    // The call drives the socket the door answered (it lies in the turn
    // folder: the client checked), not a path of its own.
    let driven = BrowserSpacePaths {
        root: lay.root.clone(),
        profile: lay.profile.clone(),
        downloads: lay.downloads.clone(),
        shots: lay.shots.clone(),
        session_file: lay.session_file.clone(),
        control_dir: lay.control_dir.clone(),
        sock: creds.sock.clone(),
    };
    Some(match cdp_ready(&driven, &creds.token) {
        true => Ok(RunningBrowser {
            token: creds.token,
            ref_epoch: epoch,
            lay: driven,
        }),
        false => Err(worker_ended_error(
            "the turn's browser worker did not answer",
        )),
    })
}

/// The error of a turn call whose worker is gone for good: the door's
/// reason, so the call says why there is no worker. The advice works: an
/// explicit close resets the crash count, so closing and opening again
/// always starts a fresh worker.
pub(crate) fn worker_ended_error(reason: &str) -> WeftonError {
    err(
        ErrorCode::IoError,
        &format!(
            "The turn's browser worker is gone: {reason}. Close the browser and open a page again."
        ),
        &format!("本輪的瀏覽器工作程序已結束：{reason}。請關閉瀏覽器，然後重新開啟頁面。"),
        "worker_restart_limit",
    )
}

/// The error of a browser call inside a supervised turn without a door:
/// the page tool is off in this turn, with the supervisor's reason, in
/// one sentence.
pub(crate) fn turn_off_error(reason: &str) -> WeftonError {
    err(
        ErrorCode::IoError,
        &format!("The page tool is off in this turn: {reason}."),
        &format!("本輪的分頁工具已關閉：{reason}。"),
        "turn_browser_off",
    )
}

/// Start or reuse the turn's browser worker through the supervisor's
/// door. The session state lives in the turn folder and ends with the
/// turn; the debugging socket does too, never in the shared socket base.
/// Without a door this reports [`DoorFailure::NoDoor`] and the caller
/// runs the browser as before.
fn ensure_turn() -> Result<RunningBrowser, TurnAttempt> {
    let turndir = crate::turn_supervisor::turn_dir();
    let mut lay = layout(&turndir, SANDBOX_SPACE, None);
    lay.sock = crate::turn_supervisor::turn_sock_path();
    ensure_private_dir(&turndir).map_err(TurnAttempt::Failed)?;
    let creds = match crate::turn_supervisor::request_turn_worker() {
        Ok(creds) => creds,
        Err(crate::turn_supervisor::DoorFailure::NoDoor) => {
            return Err(TurnAttempt::NoDoor);
        }
        Err(crate::turn_supervisor::DoorFailure::NoWorker(reason)) => {
            return Err(TurnAttempt::Failed(worker_ended_error(&reason)));
        }
    };
    if let Some(previous) = read_session(&lay.session_file)
        && previous.get("cdp_token").and_then(|value| value.as_str()) == Some(creds.token.as_str())
        && crate::turn_supervisor::turn_dirs_ok()
        && cdp_ready(&lay, &creds.token)
    {
        let epoch = previous
            .get("ref_epoch")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        return Ok(RunningBrowser {
            token: creds.token,
            ref_epoch: epoch,
            lay,
        });
    }
    let epoch = read_session(&lay.session_file)
        .and_then(|value| value.get("ref_epoch").and_then(|item| item.as_u64()))
        .unwrap_or(0)
        + 1;
    // The call drives the socket the door answered (it lies in the turn
    // folder: the client checked). No process id is recorded: closing the
    // worker is a door request, never a kill by a told id.
    lay.sock = creds.sock.clone();
    write_session(
        &lay.session_file,
        &serde_json::json!({
            "space": SANDBOX_SPACE,
            "cdp_token": creds.token,
            "cdp_sock": lay.sock.to_string_lossy(),
            "network": "sandbox",
            "profile": lay.profile.to_string_lossy(),
            "ref_epoch": epoch,
            "url": "about:blank",
            "title": "",
            "last_activity": now_secs(),
            "close_requested": false,
        }),
    )
    .map_err(TurnAttempt::Failed)?;
    if !cdp_ready(&lay, &creds.token) {
        let mut tries = 0;
        while !cdp_ready(&lay, &creds.token) && tries < 150 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            tries += 1;
        }
        if !cdp_ready(&lay, &creds.token) {
            return Err(TurnAttempt::Failed(worker_ended_error(
                "the turn's browser worker did not answer",
            )));
        }
    }
    Ok(RunningBrowser {
        token: creds.token,
        ref_epoch: epoch,
        lay,
    })
}

/// How a turn open ends: the worker runs, the call falls back to the
/// browser as before, or the door said why there is no worker.
enum TurnAttempt {
    NoDoor,
    Failed(WeftonError),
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

/// The folder whose files an agent's browser may open.
fn work_folder() -> Result<PathBuf, WeftonError> {
    let work = Path::new("/work");
    if work.is_dir() {
        return Ok(work.to_owned());
    }
    std::env::current_dir().map_err(engine_err)
}

/// `browser open` inside an agent's sandbox. The network of the sandbox
/// decides which web addresses answer; a file is opened only below the work
/// folder.
pub fn open_in_sandbox(data_dir: &Path, url: &str) -> Result<SnapResult, WeftonError> {
    let root = work_folder()?;
    let address = match url::Url::parse(url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u.to_string(),
        parsed => {
            let local = parsed
                .ok()
                .or_else(|| url::Url::from_file_path(root.join(url)).ok());
            local.and_then(|u| crate::web_fetch::confined_file_url(&root, u.as_str()).ok())
                .ok_or_else(|| err(
                    ErrorCode::Forbidden,
                    "Use browser open https://example.org/ or browser open folder/page.html for a file below the work folder.",
                    "請用 browser open https://example.org/ 或 browser open folder/page.html 開啟工作資料夾內的檔案。",
                    "network_denied",
                ))?
        }
    };
    let running = ensure_embedded(data_dir)?;
    show(running, data_dir, SANDBOX_SPACE, None, &address).map_err(|error| {
        if error.message.contains("Network error") {
            err(
                ErrorCode::IoError,
                &format!(
                    "The page did not answer: {address}. The browser uses the network of this sandbox: what is not reachable from here does not open."
                ),
                &format!(
                    "網頁沒有回應：{address}。瀏覽器使用這個沙盒的網路：從這裡連不到的位址打不開。"
                ),
                "page_unreachable",
            )
        } else {
            error
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap_item(reference: &str, kind: &str, text: &str) -> serde_json::Value {
        serde_json::json!({"ref": reference, "kind": kind, "text": text})
    }

    #[test]
    fn unit_tree_resident_counts_the_tree_once() {
        let dir = std::env::temp_dir().join(format!(
            "wefton-tree-rss-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        // 100 with 1000 kB, its child 101 with 2000 kB, grandchild 102
        // with 4000 kB; a stranger 200 with 99999 kB; a non-pid entry.
        for (pid, ppid, rss) in [
            (100, 1, 1000),
            (101, 100, 2000),
            (102, 101, 4000),
            (200, 1, 99999),
        ] {
            let proc = dir.join(pid.to_string());
            std::fs::create_dir_all(&proc).unwrap();
            std::fs::write(proc.join("stat"), format!("{pid} (test) S {ppid} 0 0")).unwrap();
            std::fs::write(
                proc.join("status"),
                format!("Name:\ttest\nVmRSS:\t{rss} kB\n"),
            )
            .unwrap();
        }
        std::fs::create_dir_all(dir.join("self")).unwrap();
        assert_eq!(
            tree_resident_mb_in(100, &dir),
            Some((1000 + 2000 + 4000) / 1024)
        );
        assert_eq!(tree_resident_mb_in(101, &dir), Some((2000 + 4000) / 1024));
        assert_eq!(tree_resident_mb_in(200, &dir), Some(99999 / 1024));
        assert_eq!(tree_resident_mb_in(999, &dir), None);
        assert_eq!(tree_resident_mb_in(1, &dir), None);
        assert_eq!(tree_resident_mb_in(0, &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_snap_default_reads_text_then_elements() {
        let lines = snap_lines(
            "first line\nsecond line",
            &[snap_item("e1", "button", "Go")],
            0,
            false,
        );
        assert_eq!(lines, vec!["first line", "second line", "e1 button \"Go\""]);
    }

    #[test]
    fn unit_snap_capped_snapshot_names_where_the_rest_is() {
        let lines = snap_lines("text", &[snap_item("e1", "a", "x")], 7, true);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("7 more elements") && line.contains("snap --all")),
            "elements trailer missing: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("full snapshot file")),
            "text trailer missing: {lines:?}"
        );
    }

    #[test]
    fn unit_snap_interactive_list_has_no_text_or_trailer() {
        let lines = snap_lines("", &[snap_item("e1", "button", "Go")], 0, false);
        assert_eq!(lines, vec!["e1 button \"Go\""]);
    }

    #[test]
    fn unit_agent_env_only_lowers_the_limit() {
        // A higher value changes nothing: the cap is fixed in the program.
        assert_eq!(limit_below(Some(999_999), 1024), 1024);
        // A lower value is honoured.
        assert_eq!(limit_below(Some(128), 1024), 128);
        // Missing, unparsable and zero values keep the cap.
        assert_eq!(limit_below(None, 1024), 1024);
        assert_eq!(limit_below(Some(0), 1024), 1024);
    }

    #[test]
    fn unit_browser_command_lock_is_private_to_the_turn() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let held = lock_sandbox_browser(first.path()).unwrap();
        let contender = std::fs::File::open(first.path()).unwrap();
        assert!(matches!(
            contender.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        let _other = lock_sandbox_browser(second.path()).unwrap();
        drop(held);
        contender.try_lock().unwrap();
    }

    #[test]
    fn unit_session_write_never_recreates_a_removed_root() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let lay = layout(&root, "space-a", None);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(write_session(&lay.session_file, &serde_json::json!({})).is_err());
        assert!(
            !root.exists(),
            "the session write must not recreate a removed root"
        );
    }

    #[test]
    fn unit_browser_args_use_no_shell() {
        // A data directory full of shell syntax, with a libs dir next to
        // the program: the program is still the first word, verbatim,
        // and no shell appears anywhere in the browser command.
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("d$(touch pwned)`id`\"x\"\\y");
        let lay = layout(&data, "space-a", None);
        let program = lay
            .root
            .join("browser-bin/chrome-headless-shell-linux64/chrome-headless-shell");
        std::fs::create_dir_all(program.parent().unwrap().join("libs")).unwrap();
        let args = browser_args(&program, &lay);
        assert_eq!(args[0], program.to_string_lossy());
        assert!(
            !args
                .iter()
                .any(|arg| arg == "/bin/sh" || arg == "-c" || arg.contains("$@")),
            "{args:?}"
        );
        assert_eq!(
            library_dir(&program),
            Some(program.parent().unwrap().join("libs"))
        );
        assert!(!base.path().join("pwned").exists());
        // The library dir must be a real directory, never a link.
        let other = base.path().join("other/chrome-headless-shell");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(base.path(), other.parent().unwrap().join("libs")).unwrap();
        assert_eq!(library_dir(&other), None);
    }

    #[test]
    fn unit_reuse_requires_same_profile() {
        let data = Path::new("/tmp/wefton-reuse-data");
        let plain = layout(data, "space-a", None);
        let kept = layout(data, "space-a", Some("work"));
        let session = |lay: &BrowserSpacePaths, network: &str| {
            serde_json::json!({
                "cdp_token": "0123456789abcdef",
                "cdp_sock": lay.sock.to_string_lossy(),
                "network": network,
                "profile": lay.profile.to_string_lossy(),
            })
        };
        let running_kept = session(&kept, "full");
        assert!(reusable_token(&running_kept, &kept, "full", false, None, None).is_some());
        // An open without --keep never reuses the kept profile, nor the
        // reverse, nor another posture.
        assert!(reusable_token(&running_kept, &plain, "full", false, None, None).is_none());
        let running_plain = session(&plain, "full");
        assert!(reusable_token(&running_plain, &kept, "full", false, None, None).is_none());
        assert!(reusable_token(&running_plain, &plain, "none", false, None, None).is_none());
        // Other verbs drive whatever browser the space runs.
        assert!(reusable_token(&running_kept, &plain, "full", true, None, None).is_some());
    }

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
    fn unit_reuse_requires_same_private_access() {
        let data = Path::new("/tmp/wefton-reuse-private");
        let lay = layout(data, "space-a", None);
        let session = |private: Option<bool>| {
            let mut value = serde_json::json!({
                "cdp_token": "0123456789abcdef",
                "cdp_sock": lay.sock.to_string_lossy(),
                "network": "full",
                "profile": lay.profile.to_string_lossy(),
            });
            if let Some(private) = private {
                value["private_network"] = serde_json::json!(private);
            }
            value
        };
        // Same access reuses; a loopback page never inherits a public
        // session, nor a public page a private one.
        assert!(
            reusable_token(&session(Some(true)), &lay, "full", false, None, Some(true)).is_some()
        );
        assert!(
            reusable_token(
                &session(Some(false)),
                &lay,
                "full",
                false,
                None,
                Some(false)
            )
            .is_some()
        );
        assert!(
            reusable_token(&session(Some(true)), &lay, "full", false, None, Some(false)).is_none()
        );
        assert!(
            reusable_token(&session(Some(false)), &lay, "full", false, None, Some(true)).is_none()
        );
        // Sessions written before private access carry no key: the
        // first open relaunches them; verbs never compare.
        assert!(reusable_token(&session(None), &lay, "full", false, None, Some(false)).is_none());
        assert!(reusable_token(&session(None), &lay, "full", false, None, None).is_some());
        assert!(reusable_token(&session(Some(true)), &lay, "full", true, None, None).is_some());
    }

    #[test]
    fn unit_project_binds_cover_secrets_after_the_bind() {
        // The bind plus its covers, in mount order: the project
        // read-only at the view, then one cover over each protected
        // path (.env by red-list name, a key by content, a user-listed
        // secret), and nothing over the plain page beside them.
        let base =
            std::env::temp_dir().join(format!("wefton-project-binds-{}", std::process::id()));
        let data = base.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        std::fs::write(repo.join(".env"), "TOKEN=example-value\n").unwrap();
        std::fs::write(
            repo.join("deploy.key"),
            concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n"),
        )
        .unwrap();
        std::fs::write(repo.join("secret.txt"), "do not show").unwrap();
        std::fs::write(
            data.join("red-list.txt"),
            format!("{}/secret.txt\n", repo.display()),
        )
        .unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let binds = project_binds(&space, Some(&repo.to_string_lossy()), &empty, &[], &data)
            .expect("covers build");
        assert!(
            binds.len() >= 4,
            "the bind plus three covers: {:?}",
            binds
                .iter()
                .map(|bind| &bind.destination)
                .collect::<Vec<_>>()
        );
        assert_eq!(binds[0].source, repo);
        assert_eq!(binds[0].destination, space.join("project"));
        let view = space.join("project");
        for name in [".env", "deploy.key", "secret.txt"] {
            assert!(
                binds[1..]
                    .iter()
                    .any(|bind| bind.destination == view.join(name)
                        && bind.source.as_os_str() == "/dev/null"),
                "{name} is covered: {:?}",
                binds
                    .iter()
                    .map(|bind| &bind.destination)
                    .collect::<Vec<_>>()
            );
        }
        assert!(
            !binds[1..]
                .iter()
                .any(|bind| bind.destination == view.join("page.html")),
            "the plain page stays readable"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_project_binds_refuses_red_list_on_a_windows_drive() {
        // A project on a Windows drive (synthetic drives, so this runs
        // on every host) that holds anything on the red list refuses
        // like an agent's turn does: DrvFs ignores letter case while a
        // cover hides one spelling, so `.ENV` would read past the
        // cover over `.env`. The refusal names the cure.
        let base =
            std::env::temp_dir().join(format!("wefton-project-drive-{}", std::process::id()));
        let data = base.join("data");
        // One project per builder: a red-listed name (the covers), a
        // lowercase private key under another name, and one under an
        // innocent name (the walk, which the odd-spelling check lets
        // through).
        let dot_env = base.join("repo-env");
        let key = base.join("repo-key");
        let notes = base.join("repo-notes");
        for repo in [&dot_env, &key, &notes] {
            std::fs::create_dir_all(repo).unwrap();
            std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        }
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(dot_env.join(".env"), "TOKEN=example-value\n").unwrap();
        std::fs::write(
            key.join("deploy.key"),
            concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n"),
        )
        .unwrap();
        std::fs::write(
            notes.join("notes.txt"),
            concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n"),
        )
        .unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let drives = vec![base.clone()];
        for repo in [&dot_env, &key, &notes] {
            let refusal = project_binds_with_drives(
                &space,
                Some(&repo.to_string_lossy()),
                &empty,
                &[],
                &data,
                &drives,
            )
            .err()
            .expect("a red-listed project on a drive refuses");
            assert!(
                refusal.contains("red_list_drive_workspace"),
                "the refusal names the reason: {refusal}"
            );
            assert!(
                refusal.contains("Linux home") && refusal.contains("local server"),
                "the refusal names the cure: {refusal}"
            );
            // Off any drive the same project binds with its covers.
            project_binds_with_drives(
                &space,
                Some(&repo.to_string_lossy()),
                &empty,
                &[],
                &data,
                &[],
            )
            .expect("off a drive the project binds");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_project_binds_settings_only_project_on_a_drive_opens() {
        // A project's own settings files guard no secret and stay
        // exempt on a drive, as in a turn: only real secrets refuse.
        let base =
            std::env::temp_dir().join(format!("wefton-project-drive-ok-{}", std::process::id()));
        let data = base.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        // Program settings, hidden but on no red list: exempt on a
        // drive, as in a turn.
        std::fs::write(repo.join("opencode.json"), "{}\n").unwrap();
        // A command-line folder and a symlinked settings file are the
        // project's own too: hidden, covered, and exempt on a drive.
        std::fs::create_dir_all(repo.join(".claude")).unwrap();
        std::fs::write(repo.join(".claude").join("settings.json"), "{}\n").unwrap();
        std::fs::create_dir_all(repo.join("scripts")).unwrap();
        std::fs::write(repo.join("scripts").join("envrc"), "export SHOP=1\n").unwrap();
        std::os::unix::fs::symlink("scripts/envrc", repo.join(".envrc")).unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let drives = vec![base.clone()];
        let binds = project_binds_with_drives(
            &space,
            Some(&repo.to_string_lossy()),
            &empty,
            &[],
            &data,
            &drives,
        )
        .expect("a settings-only project on a drive opens");
        let view = space.join("project");
        for name in ["opencode.json", ".claude", "scripts/envrc"] {
            assert!(
                binds[1..]
                    .iter()
                    .any(|bind| bind.destination == view.join(name)),
                "{name} is still covered: {:?}",
                binds
                    .iter()
                    .map(|bind| &bind.destination)
                    .collect::<Vec<_>>()
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_project_binds_covers_sockets_and_symlinked_settings() {
        // Sockets, FIFOs and device nodes in the project are covered
        // with `/dev/null` and do not stop the page; a symlinked
        // settings file covers its resolved target, as in a turn.
        let base =
            std::env::temp_dir().join(format!("wefton-project-special-{}", std::process::id()));
        let data = base.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        let _sock =
            std::os::unix::net::UnixListener::bind(repo.join("dev.sock")).expect("socket binds");
        std::fs::create_dir_all(repo.join("scripts")).unwrap();
        std::fs::write(repo.join("scripts").join("envrc"), "export SHOP=1\n").unwrap();
        std::os::unix::fs::symlink("scripts/envrc", repo.join(".envrc")).unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let binds = project_binds(&space, Some(&repo.to_string_lossy()), &empty, &[], &data)
            .expect("specials and links do not stop the page");
        let view = space.join("project");
        for name in ["dev.sock", "scripts/envrc"] {
            assert!(
                binds[1..]
                    .iter()
                    .any(|bind| bind.destination == view.join(name)
                        && bind.source.as_os_str() == "/dev/null"),
                "{name} is covered with /dev/null: {:?}",
                binds
                    .iter()
                    .map(|bind| &bind.destination)
                    .collect::<Vec<_>>()
            );
        }
        assert!(
            !binds[1..]
                .iter()
                .any(|bind| bind.destination == view.join("page.html")),
            "the plain page stays readable"
        );
        let _ = std::fs::remove_dir_all(&base);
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
    fn unit_sandbox_env_has_no_host_session() {
        // Self-check: reaching the host display or D-Bus. The sandbox
        // environment must never carry those host values.
        let env = sandbox_env_keys();
        assert!(!leaks_host_session(&env));
        assert!(leaks_host_session(&[("DISPLAY".into(), ":0".into())]));
        assert!(leaks_host_session(&[(
            "DBUS_SESSION_BUS_ADDRESS".into(),
            "unix:path=/run/user/1000/bus".into()
        )]));
    }

    #[test]
    fn unit_layout_keeps_spaces_apart() {
        // Self-check: profile leaks between spaces (layout level).
        let data = Path::new("/tmp/wefton-data");
        let a = layout(data, "project-a", None);
        let b = layout(data, "project-b", None);
        assert_ne!(a.profile, b.profile);
        assert_ne!(a.downloads, b.downloads);
        assert!(crate::web_fetch::is_inside(&a.root, &a.profile));
        assert!(!crate::web_fetch::is_inside(&a.root, &b.profile));
    }

    #[test]
    fn unit_browser_args_use_space_profile() {
        let data = Path::new("/tmp/wefton-data");
        let lay = layout(data, "project-a", None);
        let args = browser_args(Path::new("/space/browser-bin/chrome-headless-shell"), &lay);
        assert!(args.iter().any(|arg| arg.contains("--user-data-dir=")));
        // The debugging channel is a pipe: no listening port anywhere.
        assert!(args.iter().any(|arg| arg == "--remote-debugging-pipe"));
        assert!(
            !args.iter().any(|arg| arg.contains("remote-debugging-port")),
            "no debugging port may be opened: {args:?}"
        );
        // Isolation is the kernel's job: no proxy flag may appear.
        assert!(
            !args.iter().any(|arg| arg.contains("proxy")),
            "browser flags must not carry network enforcement: {args:?}"
        );
        assert!(!args.iter().any(|arg| arg.contains("/home/")));
    }

    #[test]
    fn unit_control_state_lives_outside_the_sandbox() {
        // The host-trusted session file must not sit in the writable
        // sandbox root; the guest bind covers `root` only.
        let data = Path::new("/tmp/wefton-data");
        let lay = layout(data, "project-a", None);
        assert!(
            !lay.session_file.starts_with(&lay.root),
            "{}",
            lay.session_file.display()
        );
        assert!(lay.session_file.starts_with(&lay.control_dir));
        assert_ne!(lay.control_dir, lay.root);
    }

    #[test]
    fn unit_watchdog_state_validation() {
        let base =
            std::env::temp_dir().join(format!("wefton-browser-watchdog-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        let exe = std::env::current_exe().unwrap();
        let argv = guest_argv(
            &exe,
            &lay,
            "0123456789abcdef",
            vec![
                lay.root
                    .join("browser-bin/prog")
                    .to_string_lossy()
                    .into_owned(),
                format!("--user-data-dir={}", lay.profile.display()),
            ],
        );
        let good = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "none",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": argv,
        });
        assert!(watchdog_state_ok(&lay.session_file, &good));
        // A payload outside the space copy is refused.
        let mut bad_argv = guest_argv(
            &exe,
            &lay,
            "0123456789abcdef",
            vec![
                "/tmp/evil".to_owned(),
                format!("--user-data-dir={}", lay.profile.display()),
            ],
        );
        bad_argv.retain(|word| !word.contains("browser-bin"));
        let bad_program = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "full",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": bad_argv,
        });
        assert!(!watchdog_state_ok(&lay.session_file, &bad_program));
        // A control file inside the sandbox root is refused.
        assert!(!watchdog_state_ok(&lay.root.join("session.json"), &good));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_watchdog_state_accepts_the_built_in_engine() {
        // The embedded launch the starter builds: this program
        // re-entered once, with the space as its work folder. The
        // watchdog accepts exactly the shapes the starter builds, and
        // nothing else: a substring elsewhere never counts.
        let base =
            std::env::temp_dir().join(format!("wefton-browser-engine-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        let exe = std::env::current_exe().unwrap();
        let env = InSandboxEnv {
            work_folder: Some(lay.root.clone()),
            allow_private_network: false,
        };
        let argv = guest_argv_with_env(&exe, &lay, "0123456789abcdef", &env, engine_payload(&exe));
        let session = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "none",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": argv,
        });
        assert_eq!(watchdog_state_refusal(&lay.session_file, &session), None);
        assert!(watchdog_state_ok(&lay.session_file, &session));
        // One place decides for the starter and the watchdog: the
        // starter's two shapes are the check's two shapes.
        let engine_owned = engine_payload(&exe);
        let engine: Vec<&str> = engine_owned.iter().map(String::as_str).collect();
        assert_eq!(
            browser_launch_of(&engine, &lay.root),
            Some(BrowserLaunch::Engine)
        );
        let shell = browser_args(&lay.root.join("browser-bin/prog"), &lay);
        let words: Vec<&str> = shell.iter().map(String::as_str).collect();
        assert_eq!(
            browser_launch_of(&words, &lay.root),
            Some(BrowserLaunch::Downloaded)
        );
        // Near-misses refuse: another program, an extra word, a renamed
        // flag, a binary outside the space copy.
        for payload in [
            vec!["/tmp/evil", "--wefton-browser-engine"],
            vec![engine[0], "--wefton-browser-engine", "--extra"],
            vec![engine[0], "--wefton-browser-engin"],
            vec!["/tmp/browser-bin/prog", "--headless"],
        ] {
            assert_eq!(browser_launch_of(&payload, &lay.root), None, "{payload:?}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_watchdog_state_accepts_the_project_work_folder() {
        // The starter narrows the engine to the project's own view
        // for a project page; the watchdog accepts exactly that
        // folder when the session names a project, and the whole
        // space otherwise. A mismatch refuses either way.
        let base =
            std::env::temp_dir().join(format!("wefton-browser-project-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let exe = std::env::current_exe().unwrap();
        let session_for = |work: PathBuf, file_root: Option<String>| {
            let env = InSandboxEnv {
                work_folder: Some(work),
                allow_private_network: false,
            };
            let argv =
                guest_argv_with_env(&exe, &lay, "0123456789abcdef", &env, engine_payload(&exe));
            let mut session = serde_json::json!({
                "space": "space-a",
                "space_root": lay.root.to_string_lossy(),
                "network": "full",
                "cdp_sock": lay.sock.to_string_lossy(),
                "argv": argv,
            });
            if let Some(root) = file_root {
                session["file_root"] = serde_json::json!(root);
            }
            session
        };
        // The project launch the starter builds is accepted.
        let project = session_for(
            engine_work_folder(&lay.root, Some(repo.as_path())),
            Some(repo.to_string_lossy().into_owned()),
        );
        assert_eq!(watchdog_state_refusal(&lay.session_file, &project), None);
        // A wide folder with a project, or a narrowed folder without
        // one, refuses: neither is what the starter would build.
        for session in [
            session_for(lay.root.clone(), Some(repo.to_string_lossy().into_owned())),
            session_for(engine_work_folder(&lay.root, Some(repo.as_path())), None),
        ] {
            assert_eq!(
                watchdog_state_refusal(&lay.session_file, &session),
                Some("the browser profile or work folder is not this space's")
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_watchdog_refusal_is_recorded_at_once() {
        // A watchdog that refuses says why: the reason lands in the
        // session's `start_error`, which the waiting open reads
        // instead of timing out after 30 s.
        let base =
            std::env::temp_dir().join(format!("wefton-browser-refuse-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        let exe = std::env::current_exe().unwrap();
        let argv = guest_argv(
            &exe,
            &lay,
            "0123456789abcdef",
            vec![
                "/tmp/evil".to_owned(),
                format!("--user-data-dir={}", lay.profile.display()),
            ],
        );
        let session = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "full",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": argv,
        });
        write_session(&lay.session_file, &session).unwrap();
        assert_eq!(run_watchdog(&lay.session_file), 1);
        let recorded = read_session(&lay.session_file).unwrap();
        let reason = recorded
            .get("start_error")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        assert!(
            reason.contains("neither this program re-entered once nor the space's copy"),
            "the refusal names the cause: {reason}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_close_never_signals_an_unverified_pid() {
        // A recorded PID that is not the sandbox process of this space
        // must survive `browser close` untouched.
        let root =
            std::env::temp_dir().join(format!("wefton-browser-foreign-{}", std::process::id()));
        std::fs::create_dir_all(root.join("control")).unwrap();
        let mut sleeper = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        let session = serde_json::json!({"pid": sleeper.id(), "port": 0});
        write_session(&lay.session_file, &session).unwrap();
        assert!(close_session(&lay).unwrap());
        assert!(
            sleeper.try_wait().unwrap().is_none(),
            "close signalled a process it does not own"
        );
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unit_guest_argv_wraps_browser() {
        // The guest is this binary's in-sandbox host around the browser
        // command, with the debugging socket inside the space.
        let data = Path::new("/tmp/wefton-data");
        let lay = layout(data, "project-a", None);
        let argv = guest_argv(
            Path::new("/opt/wefton"),
            &lay,
            "0123456789abcdef",
            vec!["/space/browser-bin/prog".into(), "--headless".into()],
        );
        assert_eq!(argv[0], "/opt/wefton");
        assert_eq!(argv[1], "--wefton-browser-in-sandbox");
        assert!(argv[2].ends_with("cdp.sock"), "{argv:?}");
        assert_eq!(argv[3], "0123456789abcdef");
        assert_eq!(argv[4], "--");
        assert_eq!(argv[5], "/space/browser-bin/prog");
    }

    #[test]
    fn unit_engine_env_round_trips_through_guest_argv() {
        // The engine's file and network rule travels ahead of the `--`
        // separator and parses back; the browser words stay untouched.
        let data = Path::new("/tmp/wefton-data");
        let lay = layout(data, "project-a", None);
        let env = InSandboxEnv {
            work_folder: Some(PathBuf::from("/space/root")),
            allow_private_network: true,
        };
        let argv = guest_argv_with_env(
            Path::new("/opt/wefton"),
            &lay,
            "token",
            &env,
            vec!["/opt/wefton".into(), "--wefton-browser-engine".into()],
        );
        assert_eq!(argv[1], "--wefton-browser-in-sandbox");
        let rest: Vec<std::ffi::OsString> =
            argv[4..].iter().map(std::ffi::OsString::from).collect();
        let (parsed, browser) = split_in_sandbox_args(&rest).expect("options parse");
        assert_eq!(parsed, env);
        assert_eq!(
            browser,
            vec![
                std::ffi::OsString::from("/opt/wefton"),
                std::ffi::OsString::from("--wefton-browser-engine"),
            ]
        );
        // The default carries no options: the old shape still parses.
        let plain = guest_argv(
            Path::new("/opt/wefton"),
            &lay,
            "token",
            vec!["/space/prog".into()],
        );
        let rest: Vec<std::ffi::OsString> =
            plain[4..].iter().map(std::ffi::OsString::from).collect();
        let (parsed, browser) = split_in_sandbox_args(&rest).expect("plain shape parses");
        assert_eq!(parsed, InSandboxEnv::default());
        assert_eq!(browser, vec![std::ffi::OsString::from("/space/prog")]);
    }

    #[test]
    fn unit_in_sandbox_args_refuse_unknown_options() {
        let words = |items: &[&str]| {
            items
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        // Unknown options, a missing folder, and a missing separator
        // all refuse the launch.
        assert!(split_in_sandbox_args(&words(&["--", "/prog"])).is_some());
        assert!(split_in_sandbox_args(&words(&["--other", "--", "/prog"])).is_none());
        assert!(split_in_sandbox_args(&words(&["--work-folder", "--", "/prog"])).is_none());
        assert!(split_in_sandbox_args(&words(&["--work-folder"])).is_none());
        assert!(split_in_sandbox_args(&words(&["/prog"])).is_none());
        assert!(split_in_sandbox_args(&[]).is_none());
        let (parsed, _) = split_in_sandbox_args(&words(&[
            "--work-folder",
            "/space/root",
            "--allow-private-network",
            "--",
            "/prog",
        ]))
        .expect("both options parse");
        assert_eq!(
            parsed.work_folder,
            Some(PathBuf::from("/space/root")),
            "work folder parses"
        );
        assert!(parsed.allow_private_network, "private network parses");
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::MetadataExt as _;
        std::fs::metadata(path).unwrap().mode() & 0o777
    }

    /// The directory a socket-base test builds its whole chain under,
    /// removed when the test ends on every path.
    #[cfg(unix)]
    struct SockScratch(PathBuf);

    #[cfg(unix)]
    impl std::ops::Deref for SockScratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    #[cfg(unix)]
    impl AsRef<Path> for SockScratch {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    #[cfg(unix)]
    impl Drop for SockScratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A fresh scratch directory that is 0700 whatever the umask: it
    /// is an ancestor of every path the test checks, so a group- or
    /// world-writable scratch (umask 0002 or 0000) would itself be the
    /// refused ancestor and hide the refusal under test.
    #[cfg(unix)]
    fn sockbase_test_scratch(tag: &str) -> SockScratch {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let name = format!("w-sb-{tag}-{}", std::process::id());
        let tmp = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|_| "/tmp".into());
        let parent = if tmp.join(&name).as_os_str().len() > 50 {
            Path::new("/tmp").canonicalize().unwrap_or(tmp)
        } else {
            tmp
        };
        let scratch = parent.join(name);
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&scratch)
            .unwrap();
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700)).unwrap();
        SockScratch(scratch)
    }

    #[cfg(unix)]
    #[test]
    fn unit_sock_base_is_created_private() {
        // A base we create is 0700 from the start, and so is every
        // ancestor we create and the per-space directory below it.
        let scratch = sockbase_test_scratch("new");
        let base = scratch.join("runtime").join("wefton");
        let sock = base.join("abcdef012345").join("cdp.sock");
        prepare_sock_dir(&sock).unwrap();
        assert_eq!(mode_of(&scratch.join("runtime")), 0o700);
        assert_eq!(mode_of(&base), 0o700);
        assert_eq!(mode_of(sock.parent().unwrap()), 0o700);
        assert!(sock_dir_ok(&sock));
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unit_sock_base_tightens_ours_and_refuses_links() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = sockbase_test_scratch("ref");
        // A pre-existing loose base is refused, never tightened: only
        // a directory created by this call may end up 0700, and a
        // pre-existing 0755 or 0777 base keeps its mode and is refused
        // with the path and the mode reason.
        for (name, mode) in [
            ("loose755", 0o755),
            ("loose777", 0o777),
            ("loose770", 0o770),
        ] {
            let loose = scratch.join(name);
            std::fs::create_dir_all(&loose).unwrap();
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(mode)).unwrap();
            let sock = loose.join("abcdef012345").join("cdp.sock");
            let error = prepare_sock_dir(&sock).unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden, "{name}: {error:?}");
            assert_eq!(
                error.details["reason"],
                JsonValue::String("socket_dir_mode".into()),
                "{name}"
            );
            assert!(
                error.message.contains(&loose.display().to_string()),
                "refusal must name the path: {}",
                error.message
            );
            assert_eq!(
                mode_of(&loose),
                mode,
                "pre-existing base must not be chmod'ed"
            );
            assert!(!sock_dir_ok(&sock));
        }
        // A per-space directory that pre-exists loose is also refused.
        let base = scratch.join("goodbase");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();
        let dir = base.join("abcdef012345");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sock = dir.join("cdp.sock");
        let error = prepare_sock_dir(&sock).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_dir_mode".into())
        );
        assert!(error.message.contains(&dir.display().to_string()));
        assert_eq!(mode_of(&dir), 0o755);
        // A base that is a regular file is refused as not a directory.
        let file_base = scratch.join("filebase");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(&file_base, b"x").unwrap();
        let sock = file_base.join("abcdef012345").join("cdp.sock");
        let error = prepare_sock_dir(&sock).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_dir_not_directory".into())
        );
        assert!(error.message.contains(&file_base.display().to_string()));
        // A base owned by another user is refused: exercised through
        // the uid-parameterised check with a foreign uid so the test
        // also works when it runs as root.
        let owned = scratch.join("owned");
        std::fs::create_dir_all(&owned).unwrap();
        std::fs::set_permissions(&owned, std::fs::Permissions::from_mode(0o700)).unwrap();
        #[allow(unsafe_code)]
        let uid = unsafe { libc::geteuid() };
        let error = check_private_dir_with_uid(&owned, uid.wrapping_add(1)).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_dir_owner".into())
        );
        assert!(error.message.contains(&owned.display().to_string()));
        // A base that is a symbolic link is refused even when the
        // target itself would pass every other check.
        let target = scratch.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        let linked = scratch.join("linked");
        std::os::unix::fs::symlink(&target, &linked).unwrap();
        let sock = linked.join("abcdef012345").join("cdp.sock");
        let error = prepare_sock_dir(&sock).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_dir_link".into())
        );
        assert!(
            error.message.contains(&linked.display().to_string()),
            "refusal must name the path: {}",
            error.message
        );
        assert!(!sock_dir_ok(&sock));
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unit_sock_ancestors_are_verified() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = sockbase_test_scratch("anc");
        std::fs::create_dir_all(&scratch).unwrap();
        // A symlinked ancestor above the base is refused and nothing
        // is created inside its target.
        let target = scratch.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        let linked = scratch.join("linkdir");
        std::os::unix::fs::symlink(&target, &linked).unwrap();
        let sock = linked.join("wefton").join("abcdef012345").join("cdp.sock");
        let error = prepare_sock_dir(&sock).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_dir_link".into())
        );
        assert!(
            error.message.contains(&linked.display().to_string()),
            "refusal must name the linked ancestor: {}",
            error.message
        );
        assert!(
            !target.join("wefton").exists(),
            "nothing may be created inside a linked ancestor"
        );
        assert!(!sock_dir_ok(&sock));
        // An ancestor other users can write without the sticky bit is
        // refused: world-writable, and group-writable too (what umask
        // 0002 makes), since any member of that group could replace the
        // base after it was checked.
        for (name, mode) in [("open", 0o777), ("group", 0o775)] {
            let open = scratch.join(name);
            std::fs::create_dir_all(&open).unwrap();
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode)).unwrap();
            let sock = open.join("wefton").join("abcdef012345").join("cdp.sock");
            let error = prepare_sock_dir(&sock).unwrap_err();
            assert_eq!(
                error.details["reason"],
                JsonValue::String("socket_dir_mode".into()),
                "{name}"
            );
            assert!(error.message.contains(&open.display().to_string()));
            assert!(!open.join("wefton").exists());
        }
        // A sticky world-writable ancestor (the shape of /tmp) is
        // accepted, and everything created below it is 0700.
        let sticky = scratch.join("sticky");
        std::fs::create_dir_all(&sticky).unwrap();
        std::fs::set_permissions(&sticky, std::fs::Permissions::from_mode(0o1777)).unwrap();
        let sock = sticky.join("wefton").join("abcdef012345").join("cdp.sock");
        prepare_sock_dir(&sock).unwrap();
        assert_eq!(mode_of(&sticky.join("wefton")), 0o700);
        assert_eq!(mode_of(sock.parent().unwrap()), 0o700);
        // A non-directory ancestor above a subpath is refused as Forbidden.
        let file = scratch.join("afile");
        std::fs::write(&file, b"x").unwrap();
        let sock = file.join("sub/wefton/abcdef012345/cdp.sock");
        let not_dir = JsonValue::String("socket_dir_not_directory".into());
        for error in [
            prepare_sock_dir(&sock).unwrap_err(),
            sock_dir_refusal(&sock).unwrap(),
        ] {
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert_eq!(error.details["reason"], not_dir);
            assert!(error.message.contains(&file.display().to_string()));
        }
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unit_reuse_refuses_loose_or_linked_sock_base() {
        use std::os::unix::fs::PermissionsExt as _;
        // Reuse (snap/find/act/shot through ensure_existing) must
        // surface the socket-directory refusal with path and reason,
        // preserve the session file, and never fall back to the
        // generic no-browser line.
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        let lay = layout(&data, "space-a", None);
        prepare_sock_dir(&lay.sock).unwrap();
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        let session = serde_json::json!({
            "space": "space-a",
            "cdp_token": "0123456789abcdef",
            "cdp_sock": lay.sock.to_string_lossy(),
            "network": "full",
        });
        write_session(&lay.session_file, &session).unwrap();
        // Loosen the per-space directory: reuse must refuse by mode.
        let dir = lay.sock.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = ensure_existing(&data, "space-a", None).err().unwrap();
        assert_eq!(error.code, ErrorCode::Forbidden, "{error:?}");
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_dir_mode".into())
        );
        assert!(error.message.contains(&dir.display().to_string()));
        assert!(lay.session_file.exists(), "refusal must keep the session");
        // Restore, then replace the per-space directory with a link:
        // reuse must refuse by link and still keep the session.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let saved = dir.with_file_name(format!("saved-{}", std::process::id()));
        std::fs::rename(&dir, &saved).unwrap();
        std::os::unix::fs::symlink(&saved, &dir).unwrap();
        let error = ensure_existing(&data, "space-a", None).err().unwrap();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_dir_link".into())
        );
        assert!(lay.session_file.exists(), "refusal must keep the session");
        let _ = std::fs::remove_file(&dir);
        let _ = std::fs::remove_dir_all(&saved);
        // As a session's end does: the shared base goes when it is empty.
        release_sock_dir(&lay.sock);
    }

    #[cfg(unix)]
    #[test]
    fn unit_short_sock_base_ignores_relative_tmpdir() {
        #[allow(unsafe_code)]
        let uid = unsafe { libc::geteuid() };
        assert_eq!(
            short_sock_base_from(Path::new("reltmp"), uid),
            PathBuf::from(format!("/tmp/wefton-{uid}"))
        );
        assert_eq!(
            short_sock_base_from(Path::new("/var/tmp"), uid),
            PathBuf::from(format!("/var/tmp/wefton-{uid}"))
        );
    }

    #[test]
    fn unit_short_sock_base_leaves_room_below_a_long_temp_dir() {
        let long = PathBuf::from(format!("/{}", "t".repeat(90)));
        let base = short_sock_base_from(&long, 4_294_967_295);
        let sock = base.join("abcdef012345").join("cdp.sock");
        assert!(path_bytes(&sock) <= SOCK_PATH_MAX_BYTES, "{sock:?}");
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

    #[test]
    fn unit_sock_path_over_limit_is_refused() {
        // A path that exceeds the limit even on the chosen base is
        // refused at prepare time, not handed to bind.
        let huge = PathBuf::from(format!("/tmp/{}/cdp.sock", "b".repeat(120)));
        let error = prepare_sock_dir(&huge).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details["reason"],
            JsonValue::String("socket_path_too_long".into())
        );
        assert!(
            error.message.contains(&huge.display().to_string()),
            "refusal must name the socket path: {}",
            error.message
        );
        assert!(!sock_dir_ok(&huge));
        let refusal = sock_dir_refusal(&huge).expect("over-limit path must be a refusal");
        assert_eq!(
            refusal.details["reason"],
            JsonValue::String("socket_path_too_long".into())
        );
    }

    #[test]
    fn unit_socket_path_stays_short_for_long_data_dirs() {
        // The socket lives in the short runtime directory, so a data
        // directory path of hundreds of bytes cannot push it over
        // the Unix socket limit.
        let deep = PathBuf::from(format!("/tmp/{}", "a".repeat(220)));
        let sock = sock_path_for(&deep, "space-a");
        assert!(
            sock.to_string_lossy().len() < 100,
            "socket path too long: {}",
            sock.display()
        );
        assert!(sock.ends_with("cdp.sock"));
    }

    #[test]
    fn unit_screenshot_fit_and_dimensions() {
        assert_eq!(fit_scale(2560.0, 1600.0), 0.5);
        assert_eq!(fit_scale(800.0, 600.0), 1.0);
        assert!((fit_scale(4000.0, 1000.0) * 4000.0 - 1280.0).abs() < 1.0);
        // Minimal JPEG: SOI, one APP0 segment, then SOF0 at 2560x1600.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpeg.extend([0_u8; 14]);
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x06, 0x40, 0x0A, 0x00]);
        jpeg.extend([0_u8; 10]);
        assert_eq!(jpeg_dimensions(&jpeg), Some((2560, 1600)));
        assert_eq!(jpeg_dimensions(b"not a jpeg"), None);
    }

    #[test]
    fn unit_snap_script_honours_options() {
        let default = snap_js(&SnapOptions::default(), 1);
        assert!(default.contains("a,button,input"));
        let wide = snap_js(
            &SnapOptions {
                all: true,
                interactive: false,
                depth: Some(2),
                scope: Some("e3".into()),
            },
            1,
        );
        assert!(wide.contains("\"all\":true"));
        assert!(wide.contains("\"depth\":2"));
        assert!(wide.contains("\"scope\":\"e3\""));
        assert!(wide.contains("CFG.all"));
        assert!(wide.contains("depthOf"));
    }

    #[test]
    fn unit_snap_script_keeps_identity_out_of_markup() {
        let script = snap_js(&SnapOptions::default(), 42);
        assert!(script.contains("new WeakMap()"));
        assert!(script.contains("\"next\":42"));
        assert!(!script.contains("data-wefton-ref"));
        assert!(script.contains("elementFromPoint"));
    }

    #[test]
    fn unit_browser_drag_delta_is_a_bounded_pair() {
        assert_eq!(drag_delta("-21,40"), Some((-21.0, 40.0)));
        for invalid in ["5", "0,1,2", "32768,0", "-32769,0", "NaN,0"] {
            assert_eq!(drag_delta(invalid), None);
        }
    }

    #[test]
    fn unit_snap_scope_must_be_a_reference() {
        let root = std::env::temp_dir().join(format!("wefton-scope-check-{}", std::process::id()));
        let scoped = |scope: &str| SnapOptions {
            scope: Some(scope.into()),
            ..SnapOptions::default()
        };
        let code = |scope: &str| match snap_with_options(&root, "space", None, &scoped(scope)) {
            Ok(_) => None,
            Err(error) => Some(error.code),
        };
        assert_eq!(code("x\".remove()//"), Some(ErrorCode::InvalidInput));
        assert_eq!(code("e3"), Some(ErrorCode::IoError));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A process that runs until it is signalled. The shell is started in
    /// place: a copied program may be busy while another test forks, and a
    /// copied multi-call program exits at once.
    fn start_shell(script: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        std::process::Command::new("sh")
            .args(["-c", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// A space whose session records `child` as its browser process.
    fn recorded(tag: &str, child: &std::process::Child, start: Option<u64>) -> BrowserSpacePaths {
        let root =
            std::env::temp_dir().join(format!("wefton-browser-{tag}-{}", std::process::id()));
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        let session = serde_json::json!({"pid": child.id(), "pid_start": start, "port": 0});
        write_session(&lay.session_file, &session).unwrap();
        lay
    }

    #[test]
    fn unit_close_ends_a_just_started_process() {
        // The kernel shows an empty command line for a moment after a
        // program starts. A close in that moment must still end its own
        // process, not report success and signal nothing.
        for _ in 0..200 {
            let mut child = start_shell("read line");
            let lay = recorded("new", &child, proc_start_time(child.id()));
            assert!(close_session(&lay).unwrap());
            let ended = child.try_wait().unwrap().is_some();
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&lay.root);
            assert!(ended, "close answered while the process was running");
        }
    }

    #[test]
    fn unit_close_kills_process_tree() {
        // Self-check: no browser process survives the session, one that
        // left the process group included. When close answers, the whole
        // tree is already gone.
        use std::io::BufRead as _;
        let mut child = start_shell("setsid sleep 60 & echo $!; read line");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        let grandchild_start = proc_start_time(grandchild);
        let lay = recorded("tree", &child, proc_start_time(child.id()));
        assert!(close_session(&lay).unwrap());
        let child_ended = child.try_wait().unwrap().is_some();
        let grandchild_ended =
            !pid_alive(grandchild) || proc_start_time(grandchild) != grandchild_start;
        let _ = child.kill();
        let _ = child.wait();
        if !grandchild_ended
            && let Ok(raw) = i32::try_from(grandchild)
            && raw > 1
        {
            #[allow(unsafe_code)]
            unsafe {
                libc::kill(raw, libc::SIGKILL);
            }
        }
        let _ = std::fs::remove_dir_all(&lay.root);
        assert!(child_ended, "sandbox process survived browser close");
        assert!(grandchild_ended, "a process of the tree survived close");
    }

    #[test]
    fn unit_close_never_signals_a_reused_number() {
        // The recorded start time belongs to an earlier holder of this
        // number: the process that has it now is a stranger.
        let mut child = start_shell("read line");
        let start = proc_start_time(child.id()).map(|tick| tick + 1);
        let lay = recorded("reused", &child, start);
        assert!(close_session(&lay).unwrap());
        let alive = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&lay.root);
        assert!(alive, "close signalled a process it does not own");
    }

    #[test]
    fn unit_close_unconfirmed_keeps_the_session() {
        // Our own pid is never signalled, so a session recording this
        // process must answer Err with browser_close_unconfirmed and keep
        // its session file for another close.
        let me = std::process::id();
        let start = proc_start_time(me);
        assert!(start.is_some(), "the test needs its own start time");
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch
            .path()
            .join(format!("wefton-browser-unconfirmed-{me}"));
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        let session = serde_json::json!({"pid": me, "pid_start": start, "port": 0});
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        write_session(&lay.session_file, &session).unwrap();
        let error = close_session(&lay).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("browser_close_unconfirmed".into())
        );
        assert!(
            lay.session_file.is_file(),
            "an unconfirmed close keeps the session file"
        );
    }

    #[test]
    fn unit_owner_death_is_detected() {
        // The watchdog ends the browser when the owning agent process
        // ends: a dead owner (or a reused PID with a new start tick)
        // must read as gone.
        let mut owner = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let start = proc_start_time(owner.id());
        assert!(owner_alive(owner.id() as u64, start));
        assert!(!owner_alive(owner.id() as u64, Some(1)));
        let _ = owner.kill();
        let _ = owner.wait();
        assert!(!owner_alive(owner.id() as u64, start));
    }

    #[test]
    fn unit_close_without_session_is_noop() {
        // Self-check: a browser process outliving the session starts here:
        // close with no session must succeed and leave no session file.
        let root =
            std::env::temp_dir().join(format!("wefton-browser-close-{}", std::process::id()));
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        assert!(!close_session(&lay).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unit_reuse_and_relaunch_keep_the_network_posture() {
        use std::io::{Read as _, Write as _};
        use wefton_contracts::platform_policy_records::NetworkMode;
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        // An unverified browser file: any relaunch stops at verification.
        let binary = crate::browser_bin::binary_path(&data);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"not the pinned browser").unwrap();
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        prepare_sock_dir(&lay.sock).unwrap();
        let session = |network: &str| {
            let value = serde_json::json!({
                "space": "space-a",
                "cdp_token": "0123456789abcdef",
                "network": network,
            });
            write_session(&lay.session_file, &value).unwrap();
        };
        // A live debugging endpoint of a browser running under `full`:
        // it answers the token handshake and one CDP call on the socket.
        let listener = std::os::unix::net::UnixListener::bind(&lay.sock).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut line = Vec::new();
                let mut byte = [0_u8; 1];
                while !line.ends_with(b"\n") {
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    line.push(byte[0]);
                }
                let mut frame = Vec::new();
                loop {
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    if byte[0] == 0 {
                        break;
                    }
                    frame.push(byte[0]);
                }
                let id = serde_json::from_slice::<serde_json::Value>(&frame)
                    .ok()
                    .and_then(|value| value["id"].as_u64())
                    .unwrap_or(0);
                let mut reply = serde_json::to_vec(
                    &serde_json::json!({"id": id, "result": {"targetInfos": []}}),
                )
                .unwrap();
                reply.push(0);
                let _ = stream.write_all(&reply);
            }
        });
        session("full");
        // A `none` open must not reuse the `full` browser; it tries to
        // relaunch and stops at the unverified browser file instead.
        let reused = ensure_running(
            &data,
            "space-a",
            None,
            NetworkMode::None,
            &OpenScope::reuse(),
        );
        assert!(reused.is_err(), "posture mismatch must not be reused");
        // A stale session is never relaunched by a command other than open.
        // The endpoint is gone now (its socket file removed), so the
        // session is stale even though its file remains.
        let _ = std::fs::remove_file(&lay.sock);
        session("none");
        let error = ensure_existing(&data, "space-a", None).err().unwrap();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("engine_unavailable".into())
        );
        assert!(!lay.session_file.exists(), "the stale session is cleared");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unit_prepare_watchdog_launch_keeps_helper_unusable_reason() {
        let sock_dir = Path::new("/tmp/wefton-browser-helper-test");
        let result = prepare_watchdog_launch_with_helper(
            sock_dir,
            vec!["/bin/true".into()],
            false,
            true,
            || {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "missing helper",
                ))
            },
        );
        let reason = result
            .err()
            .expect("missing helper must refuse full-network browser");
        assert_eq!(reason, "shared_network_helper_unusable: missing helper");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unit_close_names_the_strays_of_a_gone_browser() {
        use std::io::BufRead as _;
        use std::os::unix::process::CommandExt as _;
        // The root exits; the sleeper stays in its group and ends by itself.
        let mut root = std::process::Command::new("sh")
            .args([
                "-c",
                "sleep 5 </dev/null >/dev/null 2>&1 & echo $!; read go",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(root.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let stray: u32 = line.trim().parse().unwrap();
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", root.id())).unwrap();
        let start: u64 = stat
            .rsplit_once(") ")
            .unwrap()
            .1
            .split_whitespace()
            .nth(19)
            .unwrap()
            .parse()
            .unwrap();
        drop(root.stdin.take());
        let _ = root.wait();
        let error = end_tree((root.id(), start)).unwrap_err();
        assert!(
            error.message.contains(&stray.to_string()),
            "{}",
            error.message
        );
        assert!(
            Path::new(&format!("/proc/{stray}")).exists(),
            "never signalled"
        );
    }
}
