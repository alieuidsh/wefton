use super::*;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritableRootSpace {
    pub root: String,
    pub volume: String,
    pub free_bytes: u64,
    pub meets_reserve: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritableRootsReport {
    pub roots: Vec<WritableRootSpace>,
    pub reserve_bytes: u64,
    pub measured_at: std::time::SystemTime,
}

pub const MAX_WRITABLE_ROOTS: usize = 64;

pub fn check_writable_roots_free_space(
    roots: &[std::path::PathBuf],
    reserve_bytes: u64,
) -> Result<WritableRootsReport, WeftonError> {
    if roots.is_empty() {
        return Err(os_error(
            "writable_roots_empty",
            "writable root accounting needs at least one root",
        ));
    }
    if roots.len() > MAX_WRITABLE_ROOTS {
        return Err(os_error(
            "writable_roots_unbounded",
            "writable root accounting exceeds the per-call root bound",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        let mut spaces = Vec::with_capacity(roots.len());
        for root in roots {
            spaces.push(measure_root_free_space(root, reserve_bytes)?);
        }
        Ok(WritableRootsReport {
            roots: spaces,
            reserve_bytes,
            measured_at: std::time::SystemTime::now(),
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = reserve_bytes;
        Err(os_error(
            "windows_only",
            "writable root accounting is unavailable on this platform",
        ))
    }
}

#[cfg(target_os = "windows")]
fn os_error_win32(reason: &str, message: &str, code: u32) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    details.insert(
        "win32".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            u64::from(code),
        )),
    );
    wefton_error(
        ErrorCode::IoError,
        message,
        &details,
        &held_value_registry(),
    )
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn final_path_identity(handle: windows::Win32::Foundation::HANDLE) -> Result<String, WeftonError> {
    use windows::Win32::Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW};
    unsafe {
        let needed = GetFinalPathNameByHandleW(handle, &mut [], FILE_NAME_NORMALIZED);
        if needed == 0 {
            return Err(os_error(
                "writable_root_unchecked",
                "writable root identity query failed",
            ));
        }
        let mut buffer = vec![0u16; needed as usize + 1];
        let written = GetFinalPathNameByHandleW(handle, &mut buffer, FILE_NAME_NORMALIZED);
        if written == 0 || written as usize >= buffer.len() {
            return Err(os_error(
                "writable_root_unchecked",
                "writable root identity read failed",
            ));
        }
        buffer.truncate(written as usize);
        Ok(String::from_utf16_lossy(&buffer))
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn measure_root_free_space(
    root: &std::path::Path,
    reserve_bytes: u64,
) -> Result<WritableRootSpace, WeftonError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetVolumePathNameW, OPEN_EXISTING,
    };
    let wide: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            windows::core::PCWSTR(wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .map_err(|error| {
        os_error_win32(
            "writable_root_unchecked",
            &format!(
                "writable root cannot be opened for accounting: {}",
                root.display()
            ),
            error.code().0 as u32,
        )
    })?;
    let close = |handle: HANDLE| unsafe {
        let _ = CloseHandle(handle);
    };
    let identity = match final_path_identity(handle) {
        Ok(identity) => identity,
        Err(error) => {
            close(handle);
            return Err(error);
        }
    };
    let volume = unsafe {
        let mut buffer = [0u16; 260];
        let path: Vec<u16> = identity.encode_utf16().chain(std::iter::once(0)).collect();
        if GetVolumePathNameW(windows::core::PCWSTR(path.as_ptr()), &mut buffer[..]).is_err() {
            close(handle);
            return Err(os_error(
                "writable_root_unchecked",
                "writable root volume query failed",
            ));
        }
        let len = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..len])
    };
    let free = unsafe {
        let mut free_bytes = 0u64;
        let volume_wide: Vec<u16> = volume.encode_utf16().chain(std::iter::once(0)).collect();
        if GetDiskFreeSpaceExW(
            windows::core::PCWSTR(volume_wide.as_ptr()),
            None,
            None,
            Some(&mut free_bytes as *mut u64),
        )
        .is_err()
        {
            close(handle);
            return Err(os_error(
                "writable_root_unchecked",
                "writable root free-space query failed",
            ));
        }
        free_bytes
    };
    let rechecked = match final_path_identity(handle) {
        Ok(rechecked) => rechecked,
        Err(error) => {
            close(handle);
            return Err(error);
        }
    };
    if rechecked != identity {
        close(handle);
        return Err(os_error(
            "writable_root_unchecked",
            "writable root identity changed during accounting",
        ));
    }
    close(handle);
    Ok(WritableRootSpace {
        root: identity,
        volume,
        free_bytes: free,
        meets_reserve: free >= reserve_bytes,
    })
}
