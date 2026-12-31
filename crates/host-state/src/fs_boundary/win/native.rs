//! Native calls accept one component only. No Win32 path normalization or
//! re-resolution of a parent is permissible below the volume/share root.
#![allow(unsafe_code)]

use super::{WeftonError, io_error, unsafe_path};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::ptr;
use windows_sys::Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem as nt};
use windows_sys::Win32::{Foundation::*, Storage::FileSystem::*, System::IO::IO_STATUS_BLOCK};

const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

fn component(name: &OsStr) -> io::Result<Vec<u16>> {
    let units: Vec<_> = name.encode_wide().collect();
    if units.is_empty()
        || units.len() > u16::MAX as usize / 2
        || name == "."
        || name == ".."
        || units.iter().any(|u| matches!(*u, 0 | 47 | 58 | 92))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(units)
}

pub(super) fn open(
    parent: &File,
    name: &OsStr,
    access: u32,
    create_directory: Option<bool>,
) -> io::Result<File> {
    open_counted(
        parent,
        component(name)?,
        access,
        create_directory,
        ptr::null_mut(),
    )
}

pub(super) fn create_with_security(
    parent: &File,
    name: &OsStr,
    access: u32,
    directory: bool,
    descriptor: *mut core::ffi::c_void,
) -> io::Result<File> {
    open_counted(
        parent,
        component(name)?,
        access,
        Some(directory),
        descriptor,
    )
}
fn open_counted(
    parent: &File,
    mut units: Vec<u16>,
    access: u32,
    create_directory: Option<bool>,
    descriptor: *mut core::ffi::c_void,
) -> io::Result<File> {
    let length = (units.len() * 2) as u16;
    let string = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: units.as_mut_ptr(),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &string,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: descriptor.cast(),
        ..Default::default()
    };
    let (disposition, kind) = match create_directory {
        None => (nt::FILE_OPEN, 0),
        Some(true) => (nt::FILE_CREATE, nt::FILE_DIRECTORY_FILE),
        Some(false) => (nt::FILE_CREATE, nt::FILE_NON_DIRECTORY_FILE),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: the counted name and parent outlive the synchronous call. The
    // output handle is transferred exactly once on success.
    unsafe {
        let status = nt::NtCreateFile(
            &mut handle,
            access | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attrs,
            &mut IO_STATUS_BLOCK::default(),
            ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            SHARE,
            disposition,
            kind | nt::FILE_OPEN_REPARSE_POINT
                | nt::FILE_OPEN_FOR_BACKUP_INTENT
                | nt::FILE_SYNCHRONOUS_IO_NONALERT,
            ptr::null(),
            0,
        );
        if status < 0 {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(status) as i32
            ));
        }
        Ok(File::from_raw_handle(handle))
    }
}

// A zero-length relative name reopens the directory object itself.
pub(super) fn reopen(file: &File, access: u32) -> Result<File, WeftonError> {
    open_counted(file, Vec::new(), access, None, ptr::null_mut()).map_err(|e| io_error(&e))
}

fn unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|e| e as u32),
        Some(ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION)
    )
}

pub(super) fn hard_link(source: &File, parent: &File, name: &OsStr) -> io::Result<()> {
    let units = component(name)?;
    let bytes = size_of_val(units.as_slice());
    let length = size_of::<nt::FILE_LINK_INFORMATION>() + bytes;
    let mut storage = vec![0usize; length.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<nt::FILE_LINK_INFORMATION>();
    // SAFETY: pointer-aligned storage covers the header and counted name.
    // The buffer and both handles remain live for the synchronous call.
    unsafe {
        (*info).Anonymous.ReplaceIfExists = false;
        (*info).RootDirectory = parent.as_raw_handle();
        (*info).FileNameLength = bytes as u32;
        ptr::copy_nonoverlapping(
            units.as_ptr(),
            ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            units.len(),
        );
        let status = nt::NtSetInformationFile(
            source.as_raw_handle(),
            &mut IO_STATUS_BLOCK::default(),
            info.cast(),
            length as u32,
            nt::FileLinkInformation,
        );
        if status < 0 {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(status) as i32
            ));
        }
    }
    Ok(())
}

pub(crate) fn rename(source: &File, parent: &File, name: &OsStr, replace: bool) -> io::Result<()> {
    let units = component(name)?;
    let bytes = units.len() * 2;
    let length = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut storage = vec![0usize; length.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: pointer-aligned storage covers the complete header and flexible
    // array. Both handles and the buffer are live for each synchronous call.
    unsafe {
        (*info).RootDirectory = parent.as_raw_handle();
        (*info).FileNameLength = bytes as u32;
        ptr::copy_nonoverlapping(
            units.as_ptr(),
            ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            units.len(),
        );
        let flags = if replace {
            nt::FILE_RENAME_REPLACE_IF_EXISTS
        } else {
            0
        };
        (*info).Anonymous.Flags = flags | nt::FILE_RENAME_POSIX_SEMANTICS;
        if SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            length as u32,
        ) == 0
        {
            let error = io::Error::last_os_error();
            if !unsupported(&error) {
                return Err(error);
            }
            // Some Win32 wrappers reject non-null RootDirectory. Preserve
            // the exact counted relative name in the native equivalent.
            let mut iosb = IO_STATUS_BLOCK::default();
            let mut status = nt::NtSetInformationFile(
                source.as_raw_handle(),
                &mut iosb,
                info.cast(),
                length as u32,
                nt::FileRenameInformationEx,
            );
            if status < 0
                && unsupported(&io::Error::from_raw_os_error(
                    RtlNtStatusToDosError(status) as i32
                ))
            {
                (*info).Anonymous.Flags = flags;
                status = nt::NtSetInformationFile(
                    source.as_raw_handle(),
                    &mut iosb,
                    info.cast(),
                    length as u32,
                    nt::FileRenameInformation,
                );
            }
            if status < 0 {
                return Err(io::Error::from_raw_os_error(
                    RtlNtStatusToDosError(status) as i32
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn remove(file: &File) -> Result<(), WeftonError> {
    dispose(file, false, false)
}

// Only a creating handle or an identity-checked rollback tree may bypass
// the read-only attribute. Ordinary removal still respects it.
pub(super) fn rollback_owned(file: &File) -> Result<(), WeftonError> {
    dispose(file, true, true)
}

pub(super) fn unlink_scratch_entry(file: &File) -> Result<(), WeftonError> {
    // A hard link may name the same inode outside scratch. Never clear its
    // read-only attribute, even where the filesystem needs legacy disposition.
    dispose(file, true, false)
}

// Scoped to handle disposition: keep the real OS reason and code in the
// error so tree-removal diagnostics name the path and cause, without
// changing the shared io_error contract other Windows call sites rely on.
fn dispose_error(err: &io::Error) -> WeftonError {
    let mut error = io_error(err);
    if let Some(raw) = err.raw_os_error() {
        use wefton_foundation::core_error::{JsonNumber, JsonValue};
        error.details.insert(
            "os_error".into(),
            JsonValue::Number(JsonNumber::from_i64(raw.into())),
        );
        error.message = err.to_string();
    }
    error
}

fn dispose(
    file: &File,
    ignore_readonly: bool,
    clear_readonly_on_fallback: bool,
) -> Result<(), WeftonError> {
    let mut flags = FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS;
    if ignore_readonly {
        flags |= FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE;
    }
    let info = FILE_DISPOSITION_INFO_EX { Flags: flags };
    // SAFETY: each class gets its corresponding fixed-size input and a borrowed handle.
    unsafe {
        if SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        ) == 0
        {
            let error = io::Error::last_os_error();
            if !unsupported(&error) {
                return Err(dispose_error(&error));
            }
            if clear_readonly_on_fallback {
                let mut permissions = file.metadata().map_err(|e| io_error(&e))?.permissions();
                if permissions.readonly() {
                    // Windows only. This clears the attribute without changing ACLs.
                    #[expect(clippy::permissions_set_readonly_false)]
                    permissions.set_readonly(false);
                    file.set_permissions(permissions)
                        .map_err(|e| io_error(&e))?;
                }
            }
            let legacy = FILE_DISPOSITION_INFO { DeleteFile: true };
            if SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                ptr::from_ref(&legacy).cast(),
                size_of_val(&legacy) as u32,
            ) == 0
            {
                return Err(dispose_error(&io::Error::last_os_error()));
            }
        }
    }
    Ok(())
}

pub(super) fn visit(
    dir: &File,
    mut visit: impl FnMut(OsString, u32) -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    // Independent directory cursor even for concurrent leases on the root.
    let cursor = reopen(dir, FILE_LIST_DIRECTORY)?;
    let mut buffer = vec![0u64; 8192];
    let capacity = size_of_val(buffer.as_slice());
    loop {
        // SAFETY: buffer is writable and aligned for FILE_ID_BOTH_DIR_INFO.
        if unsafe {
            GetFileInformationByHandleEx(
                cursor.as_raw_handle(),
                FileIdBothDirectoryInfo,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
            )
        } == 0
        {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(())
            } else {
                Err(io_error(&e))
            };
        }
        let mut offset = 0;
        loop {
            if offset + size_of::<FILE_ID_BOTH_DIR_INFO>() > capacity || !offset.is_multiple_of(8) {
                return Err(unsafe_path());
            }
            // SAFETY: checked alignment and header bounds. The name slice
            // below is bounded separately by its byte count and the allocation.
            let entry = unsafe {
                &*buffer
                    .as_ptr()
                    .byte_add(offset)
                    .cast::<FILE_ID_BOTH_DIR_INFO>()
            };
            let start = offset + offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
            let bytes = entry.FileNameLength as usize;
            if !bytes.is_multiple_of(2) || bytes > capacity - start {
                return Err(unsafe_path());
            }
            let name = OsString::from_wide(unsafe {
                std::slice::from_raw_parts(buffer.as_ptr().byte_add(start).cast(), bytes / 2)
            });
            if name != "." && name != ".." {
                visit(name, entry.FileAttributes)?;
            }
            if entry.NextEntryOffset == 0 {
                break;
            }
            offset = offset
                .checked_add(entry.NextEntryOffset as usize)
                .filter(|o| *o >= start + bytes && *o < capacity)
                .ok_or_else(unsafe_path)?;
        }
    }
}
