use std::io::ErrorKind;
use std::path::Path;
use wefton_foundation::core_error::WeftonError;

fn absent_or_denied(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::PermissionDenied
    )
}

pub(crate) fn readable_dir(data_root: &Path, path: &Path) -> Result<bool, WeftonError> {
    let target = if path == Path::new(".") {
        data_root
    } else if path.is_absolute() {
        path
    } else {
        return Ok(false);
    };
    probe(target)
}

#[cfg(target_os = "linux")]
fn probe(target: &Path) -> Result<bool, WeftonError> {
    use std::os::unix::fs::OpenOptionsExt;
    let handle = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(target)
    {
        Ok(handle) => handle,
        Err(error) if absent_or_denied(&error) => return Ok(false),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ELOOP | libc::ENOTDIR | libc::ENAMETOOLONG)
            ) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(crate::fs_identity::io_error(&error)),
    };
    let mut entries = match rustix::fs::Dir::read_from(&handle) {
        Ok(entries) => entries,
        Err(errno) => {
            let error = std::io::Error::from(errno);
            return if absent_or_denied(&error) {
                Ok(false)
            } else {
                Err(crate::fs_identity::io_error(&error))
            };
        }
    };
    match entries.next() {
        Some(Err(errno)) => {
            let error = std::io::Error::from(errno);
            if absent_or_denied(&error) {
                Ok(false)
            } else {
                Err(crate::fs_identity::io_error(&error))
            }
        }
        Some(Ok(_)) | None => Ok(true),
    }
}

#[cfg(not(target_os = "linux"))]
fn probe(target: &Path) -> Result<bool, WeftonError> {
    let metadata = match std::fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if absent_or_denied(&error) => return Ok(false),
        Err(error) => return Err(crate::fs_identity::io_error(&error)),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(false);
    }
    let mut entries = match std::fs::read_dir(target) {
        Ok(entries) => entries,
        Err(error) if absent_or_denied(&error) => return Ok(false),
        Err(error) => return Err(crate::fs_identity::io_error(&error)),
    };
    match entries.next() {
        Some(Err(error)) if absent_or_denied(&error) => Ok(false),
        Some(Err(error)) => Err(crate::fs_identity::io_error(&error)),
        Some(Ok(_)) | None => Ok(true),
    }
}
