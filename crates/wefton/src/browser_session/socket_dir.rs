use super::*;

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
pub(super) fn check_private_dir(path: &Path) -> Result<(), WeftonError> {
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
pub(super) fn verify_ancestors(path: &Path) -> Result<(), WeftonError> {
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
pub(super) fn sock_dir_refusal(sock: &Path) -> Option<WeftonError> {
    match inspect_sock_dir(sock) {
        Ok(()) => None,
        Err(error) if error.code == ErrorCode::Forbidden => Some(error),
        Err(_) => None,
    }
}

#[cfg(not(unix))]
pub(super) fn sock_dir_refusal(sock: &Path) -> Option<WeftonError> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
