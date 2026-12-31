use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::WeftonError;
#[cfg(windows)]
use wefton_foundation::sha256_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFallback {
    Copy,
    FailClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Directory,
    File(FileFallback),
    #[cfg(windows)]
    Junction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatedLink {
    Symlink,
    #[cfg(windows)]
    Junction,
    #[cfg(windows)]
    Copy {
        sha256: String,
    },
}

pub fn create_link(target: &Path, link: &Path, kind: LinkKind) -> Result<CreatedLink, WeftonError> {
    if target.as_os_str().is_empty() {
        return Err(super::unsafe_path());
    }
    #[cfg(unix)]
    let result = {
        let _ = kind;
        std::os::unix::fs::symlink(target, link).map(|()| CreatedLink::Symlink)
    };
    #[cfg(windows)]
    let result = windows_link::create(target, link, kind)?;
    result.map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            super::existing_error()
        } else {
            super::io_error(&error)
        }
    })
}

pub fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }
    #[cfg(unix)]
    metadata.file_type().is_symlink()
}

pub fn read_link(path: &Path) -> io::Result<PathBuf> {
    fs::read_link(path)
}

#[cfg(windows)]
pub(super) mod windows_link {
    use super::*;
    use std::ffi::{OsString, c_void};
    use std::io::Write;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::{OpenOptionsExt, symlink_dir, symlink_file};
    use std::os::windows::io::AsRawHandle;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use windows::Win32::Foundation::{ERROR_PRIVILEGE_NOT_HELD, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_WRITE, FILE_SHARE_READ, FileDispositionInfo, SetFileInformationByHandle,
    };

    #[allow(unsafe_code)]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            handle: HANDLE,
            code: u32,
            input: *const c_void,
            input_size: u32,
            output: *mut c_void,
            output_size: u32,
            transferred: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }

    pub(super) fn create(
        target: &Path,
        link: &Path,
        kind: LinkKind,
    ) -> Result<io::Result<CreatedLink>, WeftonError> {
        match fs::symlink_metadata(link) {
            Ok(_) => return Ok(Err(io::ErrorKind::AlreadyExists.into())),
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Ok(Err(error)),
            Err(_) => {}
        }
        let target = native_target(target);
        let symlink = match kind {
            LinkKind::Directory => symlink_dir(&target, link),
            LinkKind::File(_) => symlink_file(&target, link),
            LinkKind::Junction => return Ok(junction(&target, link)),
        };
        match symlink {
            Ok(()) => Ok(Ok(CreatedLink::Symlink)),
            Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD.0 as i32) => {
                match kind {
                    LinkKind::Directory => Ok(junction(&target, link)),
                    LinkKind::File(FileFallback::Copy) => Ok(copy(&target, link)),
                    LinkKind::File(FileFallback::FailClosed) => match fs::symlink_metadata(link) {
                        Ok(_) => Ok(Err(io::ErrorKind::AlreadyExists.into())),
                        Err(error) if error.kind() != io::ErrorKind::NotFound => Ok(Err(error)),
                        Err(_) => Err(privilege_error()),
                    },
                    LinkKind::Junction => unreachable!(),
                }
            }
            Err(error) => Ok(Err(error)),
        }
    }

    pub(in crate::fs_boundary) fn privilege_error() -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: concat!(
                "creating file symbolic links needs Developer Mode or ",
                "symbolic-link privilege (os error 1314)"
            )
            .into(),
            details: [(
                "reason".into(),
                JsonValue::String("file_symlink_privilege_unavailable".into()),
            )]
            .into(),
        }
    }

    fn native_target(target: &Path) -> PathBuf {
        if target.is_absolute() {
            return target.to_path_buf();
        }
        let units: Vec<u16> = target
            .as_os_str()
            .encode_wide()
            .map(|unit| {
                if unit == b'/' as u16 {
                    b'\\' as u16
                } else {
                    unit
                }
            })
            .collect();
        PathBuf::from(OsString::from_wide(&units))
    }

    fn absolute_target(target: &Path, link: &Path) -> io::Result<PathBuf> {
        if target.is_absolute() {
            std::path::absolute(target)
        } else {
            let parent = link.parent().ok_or(io::ErrorKind::InvalidInput)?;
            std::path::absolute(parent.join(target))
        }
    }

    fn copy(target: &Path, link: &Path) -> io::Result<CreatedLink> {
        let bytes = fs::read(absolute_target(target, link)?)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(FILE_GENERIC_WRITE.0 | DELETE.0)
            .share_mode(FILE_SHARE_READ.0)
            .open(link)?;
        if let Err(error) = file.write_all(&bytes) {
            delete_on_close(&file);
            return Err(error);
        }
        Ok(CreatedLink::Copy {
            sha256: sha256_hex(&bytes),
        })
    }

    #[allow(unsafe_code)]
    fn junction(target: &Path, link: &Path) -> io::Result<CreatedLink> {
        let data = junction_data(&absolute_target(target, link)?)?;
        fs::create_dir(link)?;
        let directory = fs::OpenOptions::new()
            .access_mode(FILE_GENERIC_WRITE.0 | DELETE.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(link)?;
        let mut transferred = 0;
        let written = unsafe {
            DeviceIoControl(
                HANDLE(directory.as_raw_handle()),
                0x0009_00a4,
                data.as_ptr().cast(),
                (data.len() * size_of::<u16>()) as u32,
                std::ptr::null_mut(),
                0,
                &mut transferred,
                std::ptr::null_mut(),
            )
        };
        if written == 0 {
            let error = io::Error::last_os_error();
            delete_on_close(&directory);
            return Err(error);
        }
        Ok(CreatedLink::Junction)
    }

    #[allow(unsafe_code)]
    fn delete_on_close(file: &fs::File) {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        let _ = unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
    }

    pub(in crate::fs_boundary) fn junction_data(target: &Path) -> io::Result<Vec<u16>> {
        let target: Vec<u16> = target.as_os_str().encode_wide().collect();
        let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
        let target = target.strip_prefix(verbatim.as_slice()).unwrap_or(&target);
        if target.get(1..3) != Some(&[b':' as u16, b'\\' as u16]) || target.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let substitute: Vec<u16> = r"\??\"
            .encode_utf16()
            .chain(target.iter().copied())
            .collect();
        let substitute_len = substitute.len() * size_of::<u16>();
        let print_len = std::mem::size_of_val(target);
        let data_len = 12 + substitute_len + print_len;
        if data_len > 16_384 - 8 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut buffer = vec![
            0x0003,
            0xa000,
            data_len as u16,
            0,
            0,
            substitute_len as u16,
            (substitute_len + 2) as u16,
            print_len as u16,
        ];
        buffer.extend(substitute);
        buffer.push(0);
        buffer.extend_from_slice(target);
        buffer.push(0);
        Ok(buffer)
    }
}
