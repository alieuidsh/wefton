use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub(crate) fn disk_space(path: &Path) -> Result<(u64, u64), WeftonError> {
    if path.as_os_str().is_empty() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "invalid disk space path".to_string(),
            details: Default::default(),
        });
    }
    let resolved = std::fs::canonicalize(path).map_err(|e| crate::fs_identity::io_error(&e))?;
    let metadata = std::fs::metadata(&resolved).map_err(|e| crate::fs_identity::io_error(&e))?;
    let volume_path = if metadata.is_file() {
        resolved.parent().unwrap_or(&resolved)
    } else {
        &resolved
    };
    platform_sizes(volume_path)
}

#[cfg(unix)]
fn platform_sizes(volume_path: &Path) -> Result<(u64, u64), WeftonError> {
    let stat = rustix::fs::statvfs(volume_path)
        .map_err(|e| crate::fs_identity::io_error(&std::io::Error::from(e)))?;
    checked_sizes(
        stat.f_frsize.saturating_mul(stat.f_blocks),
        stat.f_frsize.saturating_mul(stat.f_bavail),
    )
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn platform_sizes(volume_path: &Path) -> Result<(u64, u64), WeftonError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetVolumePathNameW,
    };
    use windows::core::PCWSTR;
    let wide: Vec<u16> = volume_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let io_error = |e: windows::core::Error| {
        let code = e.code().0;
        let raw = if (code as u32) >> 16 == 0x8007 {
            code & 0xffff
        } else {
            code
        };
        crate::fs_identity::io_error(&std::io::Error::from_raw_os_error(raw))
    };
    let mut root = [0_u16; 261];
    // SAFETY: wide is NUL-terminated and root is a live writable slice of the stated length.
    unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut root) }.map_err(io_error)?;
    let root = PCWSTR(root.as_ptr());
    let mut available = 0_u64;
    // SAFETY: GetVolumePathNameW returned a NUL-terminated root and available is live and writable.
    unsafe { GetDiskFreeSpaceExW(root, Some(&raw mut available), None, None) }.map_err(io_error)?;
    let (mut sectors_per_cluster, mut bytes_per_sector, mut total_clusters) = (0, 0, 0);
    let mut free_clusters = 0;
    // SAFETY: root and the distinct writable outputs live for this call.
    unsafe {
        GetDiskFreeSpaceW(
            root,
            Some(&raw mut sectors_per_cluster),
            Some(&raw mut bytes_per_sector),
            Some(&raw mut free_clusters),
            Some(&raw mut total_clusters),
        )
    }
    .map_err(io_error)?;
    let bytes_per_cluster = u64::from(sectors_per_cluster) * u64::from(bytes_per_sector);
    let total = bytes_per_cluster.saturating_mul(u64::from(total_clusters));
    checked_sizes(total, available)
}

#[cfg(not(any(unix, windows)))]
fn platform_sizes(_volume_path: &Path) -> Result<(u64, u64), WeftonError> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "disk space is not supported on this platform".to_string(),
        details: Default::default(),
    })
}

fn checked_sizes(total: u64, free: u64) -> Result<(u64, u64), WeftonError> {
    #[cfg(unix)]
    if total == u64::MAX || free == u64::MAX {
        return Err(WeftonError {
            code: ErrorCode::IoError,
            message: "disk space size overflow".to_string(),
            details: Default::default(),
        });
    }
    Ok((total, free))
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn saturated_size_is_an_error() {
        let error = super::checked_sizes(u64::MAX, 1).expect_err("overflow");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::IoError
        );
        assert_eq!(error.message, "disk space size overflow");
        let error = super::checked_sizes(1, u64::MAX).expect_err("overflow");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::IoError
        );
    }
}

#[cfg(windows)]
fn allocation_error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "Windows tree allocation is unconfirmed".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]),
    }
}

#[cfg(windows)]
pub(crate) fn allocated_tree_bytes(
    path: &Path,
    expected: &wefton_state_ports::filesystem::EntryIdentity,
    timeout: std::time::Duration,
) -> Result<u64, WeftonError> {
    use wefton_state_ports::filesystem::PinnedEntry;
    let end = std::time::Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| allocation_error("disk_deadline"))?;
    let pin = crate::fs_identity::checked_path(path, false)?;
    if pin.identity().as_ref() != Some(expected) {
        return Err(allocation_error("disk_identity_changed"));
    }
    let mut entries = 0;
    let total = walk_allocation(path, end, &mut entries, 0)?;
    pin.check()?;
    Ok(total)
}

#[cfg(windows)]
fn walk_allocation(
    path: &Path,
    deadline: std::time::Instant,
    entries: &mut usize,
    depth: usize,
) -> Result<u64, WeftonError> {
    use std::os::windows::fs::MetadataExt;
    *entries += 1;
    if std::time::Instant::now() >= deadline || *entries > 100_000 || depth >= 128 {
        return Err(allocation_error("disk_coverage"));
    }
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| allocation_error("disk_accounting"))?;
    if metadata.file_attributes() & 0x400 != 0 {
        return Err(allocation_error("disk_reparse_refused"));
    }
    let mut total = allocation_size(path)?;
    if metadata.is_dir() {
        for child in std::fs::read_dir(path).map_err(|_| allocation_error("disk_accounting"))? {
            let child = child.map_err(|_| allocation_error("disk_accounting"))?;
            total = total
                .checked_add(walk_allocation(
                    &child.path(),
                    deadline,
                    entries,
                    depth + 1,
                )?)
                .ok_or_else(|| allocation_error("disk_accounting"))?;
        }
    }
    Ok(total)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn allocation_size(path: &Path) -> Result<u64, WeftonError> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    #[repr(C)]
    struct StandardInfo {
        allocation: i64,
        logical: i64,
        links: u32,
        delete_pending: u8,
        directory: u8,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut std::ffi::c_void,
            class: i32,
            value: *mut StandardInfo,
            size: u32,
        ) -> i32;
    }
    let file = std::fs::OpenOptions::new()
        .access_mode(0x80)
        .custom_flags(0x0220_0000)
        .open(path)
        .map_err(|_| allocation_error("disk_accounting"))?;
    let mut info = std::mem::MaybeUninit::<StandardInfo>::zeroed();
    // SAFETY: the open file and output buffer stay live for the synchronous FileStandardInfo query.
    let value = unsafe {
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            1,
            info.as_mut_ptr(),
            std::mem::size_of::<StandardInfo>() as u32,
        ) == 0
        {
            return Err(allocation_error("disk_accounting"));
        }
        info.assume_init()
    };
    if value.directory == 0 && (value.links != 1 || value.delete_pending != 0) {
        return Err(allocation_error("disk_accounting"));
    }
    u64::try_from(value.allocation).map_err(|_| allocation_error("disk_accounting"))
}
