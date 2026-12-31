use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Instant;

use wefton_isolation_backends::file_digest::{DigestStop, sha256_of};

pub(crate) const UNREADABLE: &str = "runtime_binary_unreadable";
pub(crate) const CHANGED: &str = "runtime_binary_changed";
pub(crate) const UNSUPPORTED: &str = "runtime_pin_unsupported";
pub(crate) const WINDOWS: &str = "runtime_binary_windows";

pub(crate) struct PinnedBinary {
    file: File,
    path: PathBuf,
    hash: String,
    launch: String,
    deadline: Option<Instant>,
}

impl PinnedBinary {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn hash(&self) -> &str {
        &self.hash
    }

    pub(crate) fn launch(&self) -> &str {
        &self.launch
    }

    pub(crate) fn rehash(&self) -> Result<String, &'static str> {
        match self.deadline {
            Some(end) => hash_handle_with_deadline(&self.file, end),
            None => hash_handle(&self.file),
        }
    }

    /// The hash of what the path names now. [`Self::rehash`] reads the file
    /// held since the pin, so it does not see another file renamed onto the
    /// path; a start that runs the path checks this one.
    pub(crate) fn rehash_path(&self) -> Result<String, &'static str> {
        let file = File::open(&self.path).map_err(|_| UNREADABLE)?;
        match self.deadline {
            Some(end) => hash_handle_with_deadline(&file, end),
            None => hash_handle(&file),
        }
    }
}

fn hash_handle(file: &File) -> Result<String, &'static str> {
    sha256_of(file, &mut |_| false).map_err(|_| UNREADABLE)
}

fn hash_now() -> Instant {
    #[cfg(test)]
    super::runtime_test_support::probe_time::hash_checkpoint();
    super::host_probe::probe_now()
}

pub(crate) fn hash_handle_with_deadline(
    file: &File,
    deadline: Instant,
) -> Result<String, &'static str> {
    sha256_of(file, &mut |read| {
        read >= 1024 * 1024 && hash_now() >= deadline
    })
    .map_err(|stop| match stop {
        DigestStop::Stopped => super::runtime_isolated::VERSION_TIMEOUT,
        DigestStop::Unreadable => UNREADABLE,
    })
}

#[cfg(windows)]
pub(crate) fn open_locked(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
}

#[cfg(not(windows))]
pub(crate) fn open_locked(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

#[cfg(unix)]
pub(crate) fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
pub(crate) fn same_file(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool {
    true
}

pub(crate) fn file_matches_path(file: &File, path: &Path) -> bool {
    #[cfg(windows)]
    {
        let Ok(named) = open_locked(path) else {
            return false;
        };
        let (Ok(a), Ok(b)) = (
            winapi_util::file::information(file),
            winapi_util::file::information(&named),
        ) else {
            return false;
        };
        a.volume_serial_number() == b.volume_serial_number() && a.file_index() == b.file_index()
    }
    #[cfg(not(windows))]
    {
        let (Ok(a), Ok(b)) = (file.metadata(), std::fs::metadata(path)) else {
            return false;
        };
        same_file(&a, &b)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn launch_for(file: &File, _path: &Path) -> Result<String, &'static str> {
    use std::os::fd::AsRawFd;
    let launch = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
    let pinned = file.metadata().map_err(|_| UNREADABLE)?;
    let target = std::fs::metadata(&launch).map_err(|_| UNREADABLE)?;
    if !same_file(&pinned, &target) {
        return Err(CHANGED);
    }
    Ok(launch)
}

#[cfg(windows)]
pub(crate) fn launch_for(_file: &File, path: &Path) -> Result<String, &'static str> {
    path.to_str().map(str::to_owned).ok_or(UNREADABLE)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn launch_for(_file: &File, _path: &Path) -> Result<String, &'static str> {
    Err(UNSUPPORTED)
}

pub(crate) fn path_has_reparse(path: &Path) -> bool {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut prefix = PathBuf::new();
    for component in absolute.components() {
        prefix.push(component);
        let Ok(metadata) = std::fs::symlink_metadata(&prefix) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            return true;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return true;
            }
        }
    }
    false
}

/// A linked program resolves first; every judgment (pin, hash,
/// version, admission) runs on the real file, never the link.
/// Non-links pass through unchanged. `None` is a dangling link:
/// no real file to judge.
pub(crate) fn resolve_link(binary: &Path) -> Option<PathBuf> {
    if std::fs::read_link(binary).is_err() {
        return Some(binary.to_path_buf());
    }
    std::fs::canonicalize(binary).ok()
}

pub(crate) fn pin(binary: &Path) -> Result<PinnedBinary, &'static str> {
    pin_inner(binary, None)
}

pub(crate) fn pin_with_deadline(
    binary: &Path,
    deadline: Instant,
) -> Result<PinnedBinary, &'static str> {
    pin_inner(binary, Some(deadline))
}

fn pin_inner(binary: &Path, deadline: Option<Instant>) -> Result<PinnedBinary, &'static str> {
    let expired = |deadline: Option<Instant>| {
        deadline.is_some_and(|end| super::host_probe::probe_now() >= end)
    };
    if expired(deadline) {
        return Err(super::runtime_isolated::VERSION_TIMEOUT);
    }
    if path_has_reparse(binary) {
        return Err(CHANGED);
    }
    let path = std::fs::canonicalize(binary).map_err(|_| UNREADABLE)?;
    let file = match deadline {
        Some(_) => open_nonblocking(&path).map_err(|_| UNREADABLE)?,
        None => open_locked(&path).map_err(|_| UNREADABLE)?,
    };
    if expired(deadline) {
        return Err(super::runtime_isolated::VERSION_TIMEOUT);
    }
    let pinned = file.metadata().map_err(|_| UNREADABLE)?;
    if !pinned.is_file() {
        return Err(UNREADABLE);
    }
    // A Windows program where the host would run it outside the sandbox:
    // decided by the file's magic and the mounted interop rule, never by
    // its name. Refused before anything hashes or runs it.
    #[cfg(target_os = "linux")]
    if wefton_isolation_backends::wsl::file_starts_windows_executable(&file)
        && wefton_isolation_backends::wsl::windows_interop_active()
    {
        return Err(WINDOWS);
    }
    if !file_matches_path(&file, &path) {
        return Err(CHANGED);
    }
    let hash = match deadline {
        Some(end) => hash_handle_with_deadline(&file, end)?,
        None => hash_handle(&file)?,
    };
    if !file_matches_path(&file, &path) {
        return Err(CHANGED);
    }
    let launch = launch_for(&file, &path)?;
    Ok(PinnedBinary {
        file,
        path,
        hash,
        launch,
        deadline,
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn open_nonblocking(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    const O_NONBLOCK: i32 = 0o4000;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn open_nonblocking(path: &Path) -> std::io::Result<File> {
    open_locked(path)
}

/// Pin an already-open candidate. The caller must bind `expected` to the
/// current verified signed row and keep the staging owner alive for the probe.
/// This does not make an untrusted local file admissible by itself.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub(crate) fn pin_held_file(
    file: File,
    expected: &str,
    deadline: Instant,
) -> Result<PinnedBinary, &'static str> {
    if super::host_probe::probe_now() >= deadline {
        return Err(super::runtime_isolated::VERSION_TIMEOUT);
    }
    if !file.metadata().map_err(|_| UNREADABLE)?.is_file() {
        return Err(UNREADABLE);
    }
    if wefton_isolation_backends::wsl::file_starts_windows_executable(&file)
        && wefton_isolation_backends::wsl::windows_interop_active()
    {
        return Err(WINDOWS);
    }
    let hash = hash_handle_with_deadline(&file, deadline)?;
    if hash != expected {
        return Err(CHANGED);
    }
    let launch = launch_for(&file, Path::new(""))?;
    let path = PathBuf::from(&launch);
    if !file_matches_path(&file, &path) {
        return Err(CHANGED);
    }
    Ok(PinnedBinary {
        file,
        path,
        hash,
        launch,
        deadline: Some(deadline),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod held_file_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    #[test]
    fn held_file_pin_survives_path_replacement_and_rejects_wrong_hash() {
        let root = std::env::temp_dir().join(format!("wefton-held-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        let path = root.join("candidate");
        std::fs::write(&path, b"candidate").unwrap();
        let expected = wefton_contracts::runtime_list::hex(&Sha256::digest(b"candidate"));
        let file = File::open(&path).unwrap();
        let pin = super::pin_held_file(
            file,
            &expected,
            Instant::now() + std::time::Duration::from_secs(10),
        )
        .unwrap();
        std::fs::rename(&path, root.join("old")).unwrap();
        std::fs::write(&path, b"other").unwrap();
        assert_eq!(pin.rehash().unwrap(), expected);
        assert_eq!(std::fs::read(pin.launch()).unwrap(), b"candidate");
        let wrong = File::open(&path).unwrap();
        assert_eq!(
            super::pin_held_file(
                wrong,
                &expected,
                Instant::now() + std::time::Duration::from_secs(10)
            )
            .err(),
            Some(CHANGED)
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
