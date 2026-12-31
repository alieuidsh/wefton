//! `.in-use` locks for fetched and snapshot runtime copies.
//!
//! Every session that runs from a fetched version folder
//! (`runtimes/fetched/<id>/<version>/`) or a snapshot folder
//! (`runtimes/snapshots/<digest>/`) holds a shared lock on the small file
//! `.in-use` in that folder for as long as the vendor's process lives. The
//! pruning tries the exclusive lock without waiting: not got means the
//! folder stays and the next pass tries again. A crash lets go of the lock
//! by itself (the file descriptor dies with the process); no registry.
//!
//! On other platforms there is no shared-lock mechanism here: sessions keep
//! the verified files open with read sharing only (see the snapshot module
//! docs), and the pruning proceeds as before.

/// The lock file inside every fetched version and snapshot folder.
pub const IN_USE_FILE: &str = ".in-use";

/// The version or snapshot folder an executable path runs from, when the
/// path lives under a runtimes store: the folder is the store child the
/// executable sits in (`snapshots/<digest>` or `fetched/<id>/<version>`).
/// Pure path surgery, no filesystem access: anything else yields `None`.
pub fn folder_for_path(executable: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::path::Component;
    let mut prefix: Option<std::path::PathBuf> = None;
    let mut components: Vec<std::ffi::OsString> = Vec::new();
    for part in executable.components() {
        match part {
            Component::Normal(name) => components.push(name.to_os_string()),
            Component::RootDir => {
                components.clear();
                prefix = Some(std::path::PathBuf::from("/"));
            }
            Component::Prefix(raw) => {
                components.clear();
                prefix = Some(raw.as_os_str().into());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                components.pop();
            }
        }
    }
    // Find the trailing `runtimes/<snapshots|fetched>/...` tail: the last
    // `runtimes` component wins, so a repository that happens to nest one
    // still resolves to the store nearest the executable.
    let runtimes = components.iter().rposition(|name| name == "runtimes")?;
    let rest = &components[runtimes + 1..];
    let (store, tail) = match rest {
        [store, tail @ ..] if store == "snapshots" && !tail.is_empty() => (store, &tail[..1]),
        [store, tail @ ..] if store == "fetched" && tail.len() > 1 => (store, &tail[..2]),
        _ => return None,
    };
    let mut folder = std::path::PathBuf::new();
    for part in &components[..=runtimes] {
        folder.push(part);
    }
    folder.push(store);
    for part in tail {
        folder.push(part);
    }
    // Re-anchor at the filesystem root (or the original prefix): the scan
    // above works on bare names, so an absolute executable maps back to an
    // absolute folder and a relative one to a relative folder.
    let folder = match prefix {
        Some(root) => root.join(folder),
        None => folder,
    };
    Some(folder)
}

/// A held `.in-use` lock: shared while a vendor runs, exclusive while the
/// pruning removes. Dropping closes the descriptor, which lets go of the
/// lock even when the holder crashed.
pub struct InUseLock {
    #[cfg(unix)]
    _file: std::fs::File,
}

#[cfg(unix)]
fn open_in_use(folder: &std::path::Path) -> Option<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(folder.join(IN_USE_FILE))
        .ok()
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn flock(file: &std::fs::File, operation: i32) -> bool {
    use std::os::unix::io::AsRawFd;
    // SAFETY: the descriptor is live for the whole call, and flock takes
    // only the descriptor and the flags.
    unsafe { libc::flock(file.as_raw_fd(), operation) == 0 }
}

/// Hold the shared lock for a running vendor: blocks while the pruning
/// holds the folder exclusively, then shares it. `None` when the folder is
/// absent or the lock cannot be taken; the caller proceeds without the
/// lock rather than refusing the launch.
#[cfg(unix)]
pub fn hold_shared(folder: &std::path::Path) -> Option<InUseLock> {
    let file = open_in_use(folder)?;
    if !flock(&file, libc::LOCK_SH) {
        return None;
    }
    Some(InUseLock { _file: file })
}

/// Hold the shared lock for a running vendor. No shared-lock mechanism on
/// this platform: sessions keep the verified files open instead.
#[cfg(not(unix))]
pub fn hold_shared(_folder: &std::path::Path) -> Option<InUseLock> {
    None
}

/// The pruning probe: without waiting, either the exclusive lock, a folder
/// held by a running vendor, or a filesystem failure.
pub enum ExclusiveProbe {
    /// The folder is ours to remove; the guard keeps the lock while it goes.
    Free(InUseLock),
    /// A running vendor holds the shared lock: the folder stays, next pass
    /// tries again.
    InUse,
    /// The probe itself failed; the caller reports it like any other
    /// removal failure.
    Failed,
}

/// Try the exclusive lock without waiting.
#[cfg(unix)]
pub fn try_exclusive(folder: &std::path::Path) -> ExclusiveProbe {
    let Some(file) = open_in_use(folder) else {
        return ExclusiveProbe::Failed;
    };
    if flock(&file, libc::LOCK_EX | libc::LOCK_NB) {
        return ExclusiveProbe::Free(InUseLock { _file: file });
    }
    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
        ExclusiveProbe::InUse
    } else {
        ExclusiveProbe::Failed
    }
}

/// Try the exclusive lock without waiting. No shared-lock mechanism on this
/// platform: the pruning proceeds as before.
#[cfg(not(unix))]
pub fn try_exclusive(_folder: &std::path::Path) -> ExclusiveProbe {
    ExclusiveProbe::Free(InUseLock {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_for_path_names_snapshot_and_fetched_folders() {
        let exe = std::path::Path::new("/data/runtimes/snapshots/abc123/bin/codex");
        assert_eq!(
            folder_for_path(exe).as_deref(),
            Some(std::path::Path::new("/data/runtimes/snapshots/abc123"))
        );
        let exe = std::path::Path::new("/data/runtimes/fetched/openai.codex/1.2.3-linux-x64/codex");
        assert_eq!(
            folder_for_path(exe).as_deref(),
            Some(std::path::Path::new(
                "/data/runtimes/fetched/openai.codex/1.2.3-linux-x64"
            ))
        );
    }

    #[test]
    fn folder_for_path_rejects_other_layouts() {
        for path in [
            "/data/runtimes/snapshots",
            "/data/runtimes/fetched/openai.codex",
            "/usr/bin/codex",
            "/data/runtimes/other/abc/bin/x",
            "relative/runtimes/snapshots",
        ] {
            assert_eq!(folder_for_path(std::path::Path::new(path)), None, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn shared_then_exclusive_contention_and_release() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("copy");
        std::fs::create_dir(&folder).unwrap();
        // A held shared lock keeps the exclusive probe out.
        let shared = hold_shared(&folder).expect("shared lock");
        assert!(matches!(try_exclusive(&folder), ExclusiveProbe::InUse));
        // Letting go of the shared lock frees the folder again.
        drop(shared);
        assert!(matches!(try_exclusive(&folder), ExclusiveProbe::Free(_)));
    }
}
