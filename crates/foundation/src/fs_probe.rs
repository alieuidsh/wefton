//! Bounded filesystem probes shared by orchestration crates, which may not
//! name `std::fs`/`std::env`/`std::os` directly (check-src S2).

use std::path::{Path, PathBuf};

/// Classification of one path from a single `symlink_metadata` stat, plus a
/// followed-metadata directory test for links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathProbe {
    /// Follows links: true when the path resolves to a directory.
    pub is_directory: bool,
    /// The path itself (not following links) is a regular file.
    pub is_plain_file: bool,
    /// The path itself is a symlink or a reparse point (junction).
    pub is_link_or_reparse: bool,
}

/// Stat `path` without following the final component; `None` when absent.
pub fn probe_path(path: &Path) -> Option<PathProbe> {
    let md = std::fs::symlink_metadata(path).ok()?;
    let is_link_or_reparse = md.file_type().is_symlink() || is_reparse(&md);
    let is_directory = md.is_dir()
        || (is_link_or_reparse && std::fs::metadata(path).is_ok_and(|followed| followed.is_dir()));
    Some(PathProbe {
        is_directory,
        is_plain_file: md.is_file(),
        is_link_or_reparse,
    })
}

fn is_reparse(md: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT
        md.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = md;
        false
    }
}

/// Create one probe file inside `dir` and remove it.
/// Returns true only when the file was created and its removal confirmed.
/// Uses a unique name derived from `name` so a leftover file from an
/// interrupted probe or a concurrent caller never blocks the next probe.
pub fn create_and_remove_probe_file(dir: &Path, name: &str) -> bool {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for _ in 0..16 {
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let target = dir.join(format!("{name}.{nanos}.{seq}"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(file) => {
                drop(file);
                if std::fs::remove_file(&target).is_ok() {
                    return true;
                }
                return std::fs::remove_file(&target).is_ok();
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return false,
        }
    }
    false
}

/// Why a bounded regular-file read was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegularFileReadError {
    /// The path is missing, its metadata is unreadable, or the read failed.
    Unreadable,
    /// Symlink, directory, fifo, device, or anything not a regular file.
    NotRegularFile,
    /// Larger than the byte cap (checked before and during the read).
    TooLarge,
}

/// True only when `path` is absent (`NotFound`). Every other outcome — a
/// regular file, a directory, a fifo, a symlink, or an I/O error such as a
/// permission failure — returns false, so the caller attempts the bounded
/// open below and fails closed there. Built on `symlink_metadata`, which
/// never follows the final component and never blocks on special files.
pub fn path_is_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

/// Open `path` for reading without following a substituted link and without
/// blocking on a special file: `O_NOFOLLOW | O_NONBLOCK` on Unix (a symlink
/// then fails with `ELOOP` instead of redirecting the read, a fifo opens
/// without waiting for a writer), `FILE_FLAG_OPEN_REPARSE_POINT` on Windows
/// (a symlink or junction opens as itself instead of its target).
#[cfg(unix)]
fn open_regular_file(path: &Path) -> Result<std::fs::File, RegularFileReadError> {
    use std::os::unix::fs::OpenOptionsExt as _;
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => Ok(file),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            Err(RegularFileReadError::NotRegularFile)
        }
        Err(_) => Err(RegularFileReadError::Unreadable),
    }
}

/// Windows half of [`open_regular_file`]: open the reparse point itself
/// rather than following it. `CreateFile` never blocks on a filesystem
/// path the way opening a fifo does on Unix, so no non-blocking flag is
/// needed; the handle check below refuses anything that is not a file.
#[cfg(windows)]
fn open_regular_file(path: &Path) -> Result<std::fs::File, RegularFileReadError> {
    use std::os::windows::fs::OpenOptionsExt as _;
    // FILE_FLAG_OPEN_REPARSE_POINT
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => Ok(file),
        Err(_) => Err(RegularFileReadError::Unreadable),
    }
}

#[cfg(not(any(unix, windows)))]
fn open_regular_file(path: &Path) -> Result<std::fs::File, RegularFileReadError> {
    match std::fs::OpenOptions::new().read(true).open(path) {
        Ok(file) => Ok(file),
        Err(_) => Err(RegularFileReadError::Unreadable),
    }
}

/// Whether the metadata of an already-open handle describes a regular file.
/// On Windows a handle opened with `OPEN_REPARSE_POINT` may refer to the
/// link itself, so the attribute bits are checked explicitly.
#[cfg(windows)]
fn opened_is_regular_file(opened: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    // FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT
    const NOT_A_FILE: u32 = 0x10 | 0x400;
    opened.is_file() && opened.file_attributes() & NOT_A_FILE == 0
}

#[cfg(not(windows))]
fn opened_is_regular_file(opened: &std::fs::Metadata) -> bool {
    opened.is_file()
}

/// Classify a failed open for a precise reason: only a missing or otherwise
/// unreadable path is `Unreadable`; anything present but unsuitable (a
/// directory, symlink, fifo or socket) is refused as `NotRegularFile`. This
/// runs after the failed open, so it only shapes the error, never the safety
/// decision.
fn classify_failed_open(path: &Path) -> RegularFileReadError {
    match std::fs::symlink_metadata(path) {
        Err(_) => RegularFileReadError::Unreadable,
        Ok(meta) if meta.is_file() => RegularFileReadError::Unreadable,
        Ok(_) => RegularFileReadError::NotRegularFile,
    }
}

/// Read a regular file with the byte cap enforced before and during the
/// read. The file is opened once, without following a substituted link and
/// without blocking on a special file; the type and size checks then run
/// against the open handle's own metadata (what was actually opened, not
/// what the path pointed at before the open), so a file swapped for a fifo,
/// socket, device or directory between the path check and the open is
/// refused instead of blocking or leaking. The read itself stays capped so
/// the file cannot grow past the cap between the check and the read.
pub fn read_regular_file_bounded(
    path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, RegularFileReadError> {
    let handle = match open_regular_file(path) {
        Ok(handle) => handle,
        Err(RegularFileReadError::Unreadable) => return Err(classify_failed_open(path)),
        Err(other) => return Err(other),
    };
    let opened = handle
        .metadata()
        .map_err(|_| RegularFileReadError::Unreadable)?;
    if !opened_is_regular_file(&opened) {
        return Err(RegularFileReadError::NotRegularFile);
    }
    if opened.len() > max_bytes {
        return Err(RegularFileReadError::TooLarge);
    }
    use std::io::Read as _;
    let mut bytes = Vec::new();
    handle
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| RegularFileReadError::Unreadable)?;
    if bytes.len() as u64 > max_bytes {
        return Err(RegularFileReadError::TooLarge);
    }
    Ok(bytes)
}

/// Environment variable lookup kept in the foundation layer.
pub fn env_var_os(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// The process temp directory.
pub fn temp_dir_path() -> PathBuf {
    std::env::temp_dir()
}

/// Split an environment variable as a path list; empty or missing reads as no
/// directories.
pub fn split_paths_var(name: &str) -> Vec<PathBuf> {
    std::env::split_paths(&std::env::var_os(name).unwrap_or_default()).collect()
}

/// True when `tool` names a plain file with any execute bit set in one of
/// `dirs`. Names with a separator, an empty name, or a NUL byte never match,
/// so the probe cannot escape the given directories.
#[cfg(unix)]
pub fn executable_in_dirs(tool: &str, dirs: &[PathBuf]) -> bool {
    if tool.is_empty() || tool.contains('/') || tool.contains('\\') || tool.contains('\0') {
        return false;
    }
    use std::os::unix::fs::PermissionsExt;
    dirs.iter().any(|dir| {
        let path = dir.join(tool);
        path.symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

/// The online logical CPUs of this machine, independent of Linux thread affinity.
pub fn host_logical_cpus() -> u32 {
    #[cfg(target_os = "linux")]
    if let Some(cpus) = linux_online_cpus() {
        return cpus;
    }
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

#[cfg(target_os = "linux")]
fn linux_online_cpus() -> Option<u32> {
    // The slice is shared by the whole user manager. Per-process affinity
    // can differ between two launchers and must not change its pool.
    let list = std::path::Path::new("/sys/devices/system/cpu/online");
    let bytes = read_regular_file_bounded(list, 16 * 1024).ok()?;
    count_online_cpus(std::str::from_utf8(&bytes).ok()?)
}

#[cfg(target_os = "linux")]
pub fn count_online_cpus(list: &str) -> Option<u32> {
    list.trim().split(',').try_fold(0u32, |total, range| {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let first: u32 = first.parse().ok()?;
        let last: u32 = last.parse().ok()?;
        total.checked_add(last.checked_sub(first)?.checked_add(1)?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_root(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        temp_dir_path().join(format!(
            "fs-probe-{tag}-{id}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn probe_classifies_and_cleans_up() {
        let root = unique_root("probe");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("plain");
        std::fs::write(&file, b"x").unwrap();

        assert_eq!(probe_path(&root.join("missing")), None);
        let dir = probe_path(&root).unwrap();
        assert!(dir.is_directory && !dir.is_plain_file && !dir.is_link_or_reparse);
        let plain = probe_path(&file).unwrap();
        assert!(!plain.is_directory && plain.is_plain_file && !plain.is_link_or_reparse);

        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            let linked = probe_path(&link).unwrap();
            assert!(linked.is_link_or_reparse && linked.is_directory);
        }

        assert!(create_and_remove_probe_file(&root, ".probe.tmp"));
        assert!(!root.join(".probe.tmp").exists());
        // A leftover file from an interrupted probe must not block the next one.
        std::fs::write(root.join(".probe.tmp"), b"stale").unwrap();
        assert!(create_and_remove_probe_file(&root, ".probe.tmp"));
        assert!(root.join(".probe.tmp").exists());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 3);
        assert!(!create_and_remove_probe_file(&file, ".probe.tmp"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn executable_probe_needs_an_executable_file() {
        let dir = unique_root("exec-probe");
        std::fs::create_dir_all(&dir).unwrap();
        let run = dir.join("run");
        std::fs::write(&run, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("plain"), "x").unwrap();
        let dirs = [dir.clone()];
        assert!(executable_in_dirs("run", &dirs));
        assert!(!executable_in_dirs("plain", &dirs));
        assert!(!executable_in_dirs("missing", &dirs));
        assert!(!executable_in_dirs("../run", &dirs));
        assert!(!executable_in_dirs("", &dirs));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bounded_read_enforces_type_and_cap() {
        let root = unique_root("bounded-read");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("plain.txt");
        std::fs::write(&file, b"hello").unwrap();

        assert_eq!(
            read_regular_file_bounded(&file, 5).unwrap(),
            b"hello".to_vec()
        );
        assert_eq!(
            read_regular_file_bounded(&file, 4).unwrap_err(),
            RegularFileReadError::TooLarge
        );
        assert_eq!(
            read_regular_file_bounded(&root.join("missing"), 8).unwrap_err(),
            RegularFileReadError::Unreadable
        );
        assert_eq!(
            read_regular_file_bounded(&root, 8).unwrap_err(),
            RegularFileReadError::NotRegularFile
        );

        #[cfg(unix)]
        {
            let link = root.join("link.txt");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert_eq!(
                read_regular_file_bounded(&link, 8).unwrap_err(),
                RegularFileReadError::NotRegularFile
            );
            // A dangling link is present but unsuitable: refused, never read.
            let dangling = root.join("dangling.txt");
            std::os::unix::fs::symlink(root.join("no-such-target"), &dangling).unwrap();
            assert_eq!(
                read_regular_file_bounded(&dangling, 8).unwrap_err(),
                RegularFileReadError::NotRegularFile
            );
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn absent_classifier_skips_only_missing_paths() {
        let root = unique_root("absent");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("plain.txt");
        std::fs::write(&file, b"hello").unwrap();

        assert!(path_is_absent(&root.join("missing")));
        assert!(!path_is_absent(&file));
        assert!(!path_is_absent(&root));

        #[cfg(unix)]
        {
            let link = root.join("link.txt");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(!path_is_absent(&link));
            let dangling = root.join("dangling.txt");
            std::os::unix::fs::symlink(root.join("no-such-target"), &dangling).unwrap();
            assert!(!path_is_absent(&dangling));
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    // NOTE: no fifo fixture here on purpose. Creating one needs `mkfifo`,
    // which is only reachable through `unsafe` or `std::process`, and both
    // are banned in this crate's `src/` by check-src (S1/S3). Fifo refusal
    // through this same bounded open is covered by the installed-dispatch
    // test `session_run_refuses_fifo_mcp_config` (Linux), which resolves a
    // fifo config through `resolve_session_mcp` under a deadline.
}
