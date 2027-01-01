use super::*;

pub(super) fn err(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: wefton_cli::ui_text::pick(en, zh).to_owned(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub(super) fn engine_err(error: impl std::fmt::Display) -> WeftonError {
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
pub(super) const SOCK_PATH_MAX_BYTES: usize = 107;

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
pub(super) fn short_sock_base() -> PathBuf {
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

pub(super) fn path_bytes(path: &Path) -> usize {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).len()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().len()
    }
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
pub(super) fn parent_pid() -> i32 {
    unsafe { libc::getppid() }
}

pub(super) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
