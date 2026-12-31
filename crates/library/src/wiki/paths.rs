use super::*;
use std::io::Write;
use std::path::Component;

fn invalid() -> WeftonError {
    bilingual(
        ErrorCode::Forbidden,
        "wiki_path_invalid",
        "path escapes the library or traverses a symbolic link",
        "路徑超出資料庫或經過符號連結",
    )
}

fn validate(rel: &Path) -> Result<(), WeftonError> {
    if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn open_confined(
    root: &Path,
    rel: &Path,
    flags: rustix::fs::OFlags,
    create: bool,
) -> Result<fs::File, WeftonError> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, mkdirat, openat2};
    validate(rel)?;
    let dir = fs::File::open(root).map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS;
    if create {
        let mut parent = PathBuf::new();
        if let Some(parts) = rel.parent() {
            for component in parts.components() {
                let Component::Normal(name) = component else {
                    return Err(invalid());
                };
                let container = if parent.as_os_str().is_empty() {
                    dir.try_clone()
                        .map_err(|e| error(ErrorCode::IoError, e.to_string()))?
                } else {
                    fs::File::from(
                        openat2(
                            &dir,
                            &parent,
                            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                            Mode::empty(),
                            resolve,
                        )
                        .map_err(|_| invalid())?,
                    )
                };
                match mkdirat(&container, name, Mode::from_raw_mode(0o700)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(error(ErrorCode::IoError, e.to_string())),
                }
                parent.push(name);
            }
        }
    }
    let mode = if flags.contains(OFlags::CREATE) {
        Mode::from_raw_mode(0o600)
    } else {
        Mode::empty()
    };
    use std::os::unix::fs::MetadataExt;
    let file = fs::File::from(
        openat2(&dir, rel, flags | OFlags::CLOEXEC, mode, resolve).map_err(|_| invalid())?,
    );
    let metadata = file
        .metadata()
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(invalid());
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
pub(crate) fn open_read(root: &Path, rel: &str) -> Result<fs::File, WeftonError> {
    open_confined(root, Path::new(rel), rustix::fs::OFlags::RDONLY, false)
}

#[cfg(target_os = "linux")]
pub(crate) fn read(root: &Path, rel: &str) -> Result<Vec<u8>, WeftonError> {
    use std::io::Read;
    let mut file = open_confined(root, Path::new(rel), rustix::fs::OFlags::RDONLY, false)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    Ok(bytes)
}

#[cfg(target_os = "linux")]
pub(super) fn writer_lock(root: &Path) -> Result<fs::File, WeftonError> {
    use rustix::fs::OFlags;
    let lock = open_confined(
        root,
        Path::new(".wiki-writer.lock"),
        OFlags::CREATE | OFlags::WRONLY,
        false,
    )?;
    lock.try_lock().map_err(|_| {
        bilingual(
            ErrorCode::Conflict,
            "wiki_writer_busy",
            "another wiki writer holds the single-writer lock",
            "已有其他寫入者持有單寫入鎖",
        )
    })?;
    Ok(lock)
}

#[cfg(target_os = "linux")]
pub(super) fn write_page(root: &Path, rel: &Path, content: &[u8]) -> Result<(), WeftonError> {
    use rustix::fs::OFlags;
    let mut file = open_confined(root, rel, OFlags::CREATE | OFlags::WRONLY, true)?;
    file.set_len(0)
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    file.write_all(&wefton_foundation::redact::scrub_bytes(content))
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))
}

#[cfg(target_os = "linux")]
pub(super) fn append(root: &Path, rel: &str, content: &[u8]) -> Result<(), WeftonError> {
    use rustix::fs::OFlags;
    let mut file = open_confined(
        root,
        Path::new(rel),
        OFlags::CREATE | OFlags::WRONLY | OFlags::APPEND,
        false,
    )?;
    file.write_all(&wefton_foundation::redact::scrub_bytes(content))
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))
}

#[cfg(not(target_os = "linux"))]
fn confined_path(root: &Path, rel: &Path) -> Result<PathBuf, WeftonError> {
    // Portable fallback: canonical containment plus symlink rejection on
    // every existing component. This is weaker than the Linux `openat2`
    // race-resistant boundary (a path swap between check and open is not
    // excluded), so the Linux path stays primary where available.
    validate(rel)?;
    let canon_root = root
        .canonicalize()
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    let mut cur = canon_root.clone();
    for comp in rel.components() {
        let Component::Normal(name) = comp else {
            return Err(invalid());
        };
        cur.push(name);
        if let Ok(md) = fs::symlink_metadata(&cur)
            && md.file_type().is_symlink()
        {
            return Err(invalid());
        }
    }
    if cur.exists() {
        let canon = cur
            .canonicalize()
            .map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
        if !canon.starts_with(&canon_root) {
            return Err(invalid());
        }
    }
    Ok(cur)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn open_read(root: &Path, rel: &str) -> Result<fs::File, WeftonError> {
    let path = confined_path(root, Path::new(rel))?;
    fs::File::open(&path).map_err(|e| error(ErrorCode::IoError, e.to_string()))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn read(root: &Path, rel: &str) -> Result<Vec<u8>, WeftonError> {
    let path = confined_path(root, Path::new(rel))?;
    fs::read(&path).map_err(|e| error(ErrorCode::IoError, e.to_string()))
}
#[cfg(not(target_os = "linux"))]
pub(super) fn writer_lock(root: &Path) -> Result<fs::File, WeftonError> {
    let path = confined_path(root, Path::new(".wiki-writer.lock"))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    lock.try_lock().map_err(|_| {
        bilingual(
            ErrorCode::Conflict,
            "wiki_writer_busy",
            "another wiki writer holds the single-writer lock",
            "已有其他寫入者持有單寫入鎖",
        )
    })?;
    Ok(lock)
}
#[cfg(not(target_os = "linux"))]
pub(super) fn write_page(root: &Path, rel: &Path, content: &[u8]) -> Result<(), WeftonError> {
    let path = confined_path(root, rel)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    }
    fs::write(&path, wefton_foundation::redact::scrub_bytes(content))
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))
}
#[cfg(not(target_os = "linux"))]
pub(super) fn append(root: &Path, rel: &str, content: &[u8]) -> Result<(), WeftonError> {
    let path = confined_path(root, Path::new(rel))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))?;
    file.write_all(&wefton_foundation::redact::scrub_bytes(content))
        .map_err(|e| error(ErrorCode::IoError, e.to_string()))
}
