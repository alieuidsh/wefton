use rustix::fs::{self, AtFlags, Mode, OFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::Arc;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{DisposableCopy, DisposableCopyCleanup, disposable_copy};

fn err(e: rustix::io::Errno) -> WeftonError {
    crate::fs_boundary::io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()))
}
fn names(dir: &File) -> Result<Vec<std::ffi::OsString>, WeftonError> {
    std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))
        .map_err(|e| crate::fs_boundary::io_error(&e))?
        .map(|entry| {
            entry
                .map(|e| e.file_name())
                .map_err(|e| crate::fs_boundary::io_error(&e))
        })
        .collect()
}
fn stat(dir: &File, name: &OsStr) -> Result<fs::Stat, WeftonError> {
    fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(err)
}
fn same(a: &fs::Stat, b: &fs::Stat) -> bool {
    a.st_dev == b.st_dev
        && a.st_ino == b.st_ino
        && a.st_mode & libc::S_IFMT == b.st_mode & libc::S_IFMT
}
fn open_dir(dir: &File, name: &OsStr) -> Result<File, WeftonError> {
    fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(err)
}
fn remove_contents(dir: &File) -> Result<(), WeftonError> {
    for name in names(dir)? {
        let before = stat(dir, &name)?;
        let flags = if before.st_mode & libc::S_IFMT == libc::S_IFDIR {
            let child = open_dir(dir, &name)?;
            if !same(&before, &fs::fstat(&child).map_err(err)?) {
                return Err(crate::fs_boundary::unsafe_path());
            }
            remove_contents(&child)?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        if !same(&before, &stat(dir, &name)?) {
            return Err(crate::fs_boundary::unsafe_path());
        }
        fs::unlinkat(dir, name.as_os_str(), flags).map_err(err)?;
    }
    Ok(())
}
struct Cleanup {
    parent: Arc<File>,
    name: String,
    identity: Option<fs::Stat>,
    released: bool,
}
impl DisposableCopyCleanup for Cleanup {
    fn release(&mut self) -> Result<(), WeftonError> {
        if self.released {
            return Ok(());
        }
        let name = OsStr::new(&self.name);
        let identity = self
            .identity
            .as_ref()
            .ok_or_else(crate::fs_boundary::unsafe_path)?;
        let child = open_dir(&self.parent, name)?;
        if !same(identity, &fs::fstat(&child).map_err(err)?)
            || !same(identity, &stat(&self.parent, name)?)
        {
            return Err(crate::fs_boundary::unsafe_path());
        }
        remove_contents(&child)?;
        if !same(identity, &stat(&self.parent, name)?) {
            return Err(crate::fs_boundary::unsafe_path());
        }
        fs::unlinkat(&*self.parent, name, AtFlags::REMOVEDIR).map_err(err)?;
        self.released = true;
        Ok(())
    }
}
#[cfg(test)]
thread_local! { static FAULT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }
fn fault(point: u8) -> Result<(), WeftonError> {
    #[cfg(test)]
    if FAULT.with(|f| f.get() == point) {
        return Err(err(rustix::io::Errno::IO));
    }
    let _ = point;
    Ok(())
}
fn copy_dir(src: &File, dst: &File) -> Result<(), WeftonError> {
    for name in names(src)? {
        if name == ".git" {
            continue;
        }
        let before = stat(src, &name)?;
        match before.st_mode & libc::S_IFMT {
            libc::S_IFDIR => {
                let child = open_dir(src, &name)?;
                if !same(&before, &fs::fstat(&child).map_err(err)?) {
                    return Err(crate::fs_boundary::unsafe_path());
                }
                fs::mkdirat(
                    dst,
                    name.as_os_str(),
                    Mode::from_bits_truncate(before.st_mode),
                )
                .map_err(err)?;
                let target = open_dir(dst, &name)?;
                copy_dir(&child, &target)?;
            }
            libc::S_IFREG => {
                let opened = fs::openat(
                    src,
                    name.as_os_str(),
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(err)?;
                let mut input = File::from(opened);
                if !same(&before, &fs::fstat(&input).map_err(err)?) {
                    return Err(crate::fs_boundary::unsafe_path());
                }
                let out = fs::openat(
                    dst,
                    name.as_os_str(),
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::CLOEXEC,
                    Mode::from_bits_truncate(before.st_mode),
                )
                .map_err(err)?;
                std::io::copy(&mut input, &mut File::from(out))
                    .map_err(|e| crate::fs_boundary::io_error(&e))?;
            }
            libc::S_IFLNK => {
                let path = Path::new("/proc/self/fd")
                    .join(src.as_raw_fd().to_string())
                    .join(&name);
                let target = crate::fs_boundary::read_link(&path)
                    .map_err(|e| crate::fs_boundary::io_error(&e))?;
                if !same(&before, &stat(src, &name)?) {
                    return Err(crate::fs_boundary::unsafe_path());
                }
                let link = Path::new("/proc/self/fd")
                    .join(dst.as_raw_fd().to_string())
                    .join(&name);
                crate::fs_boundary::create_link(
                    &target,
                    &link,
                    crate::fs_boundary::LinkKind::File(
                        crate::fs_boundary::FileFallback::FailClosed,
                    ),
                )?;
            }
            _ => return Err(crate::fs_boundary::unsafe_path()),
        }
        fault(2)?;
    }
    Ok(())
}
pub(crate) fn materialize(
    inputs: crate::fs_boundary::CopyInputs,
    parent_path: &Path,
) -> Result<DisposableCopy, WeftonError> {
    inputs.check()?;
    let parent = inputs
        ._parent_handles
        .last()
        .ok_or_else(crate::fs_boundary::unsafe_path)?
        .clone();
    let src = inputs
        .cwd
        ._handles
        .last()
        .ok_or_else(crate::fs_boundary::unsafe_path)?;
    let name = crate::fs_boundary_tree::private_name()?;
    let mut cleanup = Cleanup {
        parent,
        name,
        identity: None,
        released: false,
    };
    fs::mkdirat(
        &*cleanup.parent,
        cleanup.name.as_str(),
        Mode::from_bits_truncate(0o700),
    )
    .map_err(|e| allocation_error(err(e)))?;
    let result = (|| {
        cleanup.identity = Some(stat(&cleanup.parent, OsStr::new(&cleanup.name))?);
        fault(1)?;
        let root = open_dir(&cleanup.parent, OsStr::new(&cleanup.name))?;
        if !same(
            cleanup.identity.as_ref().unwrap(),
            &fs::fstat(&root).map_err(err)?,
        ) {
            return Err(crate::fs_boundary::unsafe_path());
        }
        copy_dir(src, &root).and_then(|()| inputs.check())
    })();
    if let Err(error) = result {
        if cleanup.identity.is_none() {
            if let Err(cleanup_error) =
                fs::unlinkat(&*cleanup.parent, cleanup.name.as_str(), AtFlags::REMOVEDIR)
            {
                wefton_foundation::eprintln_clean!(
                    "disposable copy rollback failed: {cleanup_error}"
                );
            }
        } else if let Err(cleanup_error) = cleanup.release() {
            wefton_foundation::eprintln_clean!(
                "disposable copy rollback failed: {cleanup_error:?}"
            );
        }
        return Err(allocation_error(error));
    }
    Ok(disposable_copy(
        parent_path.join(&cleanup.name),
        Box::new(cleanup),
    ))
}

fn allocation_error(error: WeftonError) -> WeftonError {
    if error.code == wefton_foundation::core_error::ErrorCode::Forbidden {
        return error;
    }
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_owned(),
        wefton_foundation::core_error::JsonValue::String("verification_copy_failed".to_owned()),
    );
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "disposable copy allocation failed".to_owned(),
        details,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, FilesystemPort, release_disposable_copy,
    };

    #[test]
    fn injected_failures_rollback_and_retry() {
        let base = std::env::temp_dir().join(format!("wefton-copy-fault-{}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        let source = base.join("source");
        let parent = base.join("parent");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(source.join("file"), b"content").unwrap();
        let adapter = crate::fs_boundary::host_filesystem_adapter(&base).unwrap();
        let identity = adapter
            .checked_path(&source, false)
            .unwrap()
            .identity()
            .unwrap();
        let request = AcquisitionRequest {
            registered_source: source,
            authorized_identity: identity,
        };
        for point in [1, 2] {
            FAULT.with(|f| f.set(point));
            let error = adapter
                .allocate_disposable_copy(&request, Path::new(""), &parent)
                .err()
                .unwrap();
            FAULT.with(|f| f.set(0));
            assert_eq!(
                error.code,
                wefton_foundation::core_error::ErrorCode::IoError
            );
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "verification_copy_failed".to_owned()
                ))
            );
            assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
        }
        let mut copy = adapter
            .allocate_disposable_copy(&request, Path::new(""), &parent)
            .unwrap();
        release_disposable_copy(&mut copy).unwrap();
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
        std::fs::remove_dir_all(base).unwrap();
    }
}
