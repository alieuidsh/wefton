use super::{CheckedHandle, refusal, refusal_reason};
use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use windows::Win32::Foundation::HANDLE;

pub(in super::super) const ATTR: u32 = 0x80;
pub(in super::super) const ACL_READ: u32 = ATTR | 0x0002_0000;
pub(in super::super) const ACL_WRITE: u32 = ACL_READ | 0x0004_0000;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *const UnicodeString,
    attributes: u32,
    security_descriptor: *const c_void,
    security_qos: *const c_void,
}

#[repr(C)]
struct IoStatus {
    status: usize,
    information: usize,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtCreateFile(
        result: *mut HANDLE,
        access: u32,
        attributes: *const ObjectAttributes,
        io_status: *mut IoStatus,
        allocation: *const i64,
        file_attributes: u32,
        share: u32,
        disposition: u32,
        options: u32,
        ea: *const c_void,
        ea_len: u32,
    ) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
}

pub(in super::super) fn policy_denied() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "policy_denied",
        "cannot pin a safe filesystem object",
    )
}

pub(in super::super) fn open_child(
    parent: &CheckedHandle,
    name: &OsStr,
    access: u32,
    disposition: u32,
    options: u32,
    descriptor: *const c_void,
) -> Result<CheckedHandle, WeftonError> {
    open_child_shared(parent, name, access, disposition, options, descriptor, 3)
}

/// [`open_child`] with an explicit share mode (`3` = read and write, `7` adds delete).
pub(in super::super) fn open_child_shared(
    parent: &CheckedHandle,
    name: &OsStr,
    access: u32,
    disposition: u32,
    options: u32,
    descriptor: *const c_void,
    share: u32,
) -> Result<CheckedHandle, WeftonError> {
    let wide: Vec<u16> = name.encode_wide().collect();
    if wide.is_empty()
        || wide.contains(&0)
        || wide.iter().any(|&ch| matches!(ch, 47 | 58 | 92))
        || name == "."
        || name == ".."
    {
        return Err(policy_denied());
    }
    let length = u16::try_from(wide.len() * 2).map_err(|_| policy_denied())?;
    let name = UnicodeString {
        length,
        maximum_length: length,
        buffer: wide.as_ptr(),
    };
    let attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: parent.handle,
        object_name: &name,
        attributes: 0x40,
        security_descriptor: descriptor,
        security_qos: std::ptr::null(),
    };
    let mut handle = HANDLE::default();
    let mut status = IoStatus {
        status: 0,
        information: 0,
    };
    // SAFETY: all native arguments point to live buffers, and the returned handle is transferred once.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            access | 0x0010_0000,
            &attributes,
            &mut status,
            std::ptr::null(),
            0,
            share,
            disposition,
            options | 0x0020_0020,
            std::ptr::null(),
            0,
        )
    };
    if result < 0 {
        // SAFETY: the conversion accepts any NTSTATUS.
        return Err(open_error(unsafe { RtlNtStatusToDosError(result) }));
    }
    super::checked_handle(handle)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum IdLookup {
    Present,
    Absent,
    Unknown,
}

const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;

pub(in super::super) fn lookup_id(volume_hint: &CheckedHandle, id: u128) -> IdLookup {
    let handle = match open_by_id(volume_hint, id) {
        Ok(handle) => handle,
        Err(0xc000_000f | 0xc000_0034) => return IdLookup::Absent,
        // NTFS answers a well-formed open by file ID that names no in-use file record
        // with STATUS_INVALID_PARAMETER. That reads as absent only when the same volume
        // opens a known present ID (the hint itself) in the same form.
        Err(STATUS_INVALID_PARAMETER) if id_open_works(volume_hint) => return IdLookup::Absent,
        Err(_) => {
            return u64::try_from(id)
                .ok()
                .and_then(|id| query_mft(volume_hint.handle, id))
                .unwrap_or(IdLookup::Unknown);
        }
    };
    let ident = super::read_identity(handle);
    // SAFETY: returned by the successful open above.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
    if let Ok(ident) = ident {
        if ident.index == id {
            return if ident.links == 0 {
                IdLookup::Absent
            } else {
                IdLookup::Present
            };
        }
        return u64::try_from(id)
            .ok()
            .and_then(|id| query_mft(volume_hint.handle, id))
            .unwrap_or(IdLookup::Unknown);
    }
    IdLookup::Present
}

fn id_open_works(volume_hint: &CheckedHandle) -> bool {
    let own = volume_hint.identity().file_id;
    let Ok(handle) = open_by_id(volume_hint, own) else {
        return false;
    };
    let ident = super::read_identity(handle);
    // SAFETY: returned by the successful open above.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
    ident.is_ok_and(|ident| ident.index == own)
}

fn open_by_id(volume_hint: &CheckedHandle, id: u128) -> Result<HANDLE, u32> {
    let bytes = id.to_le_bytes();
    let ids: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let id = UnicodeString {
        length: 16,
        maximum_length: 16,
        buffer: ids.as_ptr(),
    };
    let attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: volume_hint.handle,
        object_name: &id,
        attributes: 0,
        security_descriptor: std::ptr::null(),
        security_qos: std::ptr::null(),
    };
    let mut handle = HANDLE::default();
    let mut status = IoStatus {
        status: 0,
        information: 0,
    };
    // SAFETY: the pinned volume hint and binary ID are live; successful opens transfer one handle.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            ATTR | 0x0010_0000,
            &attributes,
            &mut status,
            std::ptr::null(),
            0,
            7,
            1,
            0x0020_2020,
            std::ptr::null(),
            0,
        )
    };
    if result >= 0 {
        Ok(handle)
    } else {
        Err(result as u32)
    }
}

fn fs_control(handle: HANDLE, code: u32, input: &[u64], output: &mut [u64]) -> Option<u32> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            handle: HANDLE,
            code: u32,
            input: *const c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    let mut returned = 0;
    let input_ptr = if input.is_empty() {
        std::ptr::null()
    } else {
        input.as_ptr().cast()
    };
    // SAFETY: Both bounded buffers and the count remain valid for this synchronous query.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            code,
            input_ptr,
            std::mem::size_of_val(input) as u32,
            output.as_mut_ptr().cast(),
            std::mem::size_of_val(output) as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    (returned as usize <= std::mem::size_of_val(output)).then_some(returned)
}

fn query_mft(volume: HANDLE, id: u64) -> Option<IdLookup> {
    const MFT_INDEX: u64 = (1 << 48) - 1;
    const FSCTL_GET_NTFS_FILE_RECORD: u32 = 0x0009_0068;
    let mut response = vec![0u64; 8192];
    let returned = fs_control(volume, FSCTL_GET_NTFS_FILE_RECORD, &[id], &mut response)?;
    let record = response[0];
    let length = response[1] as u32;
    let index = id & MFT_INDEX;
    if length == 0 || returned < 12 || length > returned - 12 || record & MFT_INDEX > index {
        return None;
    }
    if record & MFT_INDEX != index {
        return Some(IdLookup::Absent);
    }
    let mut metadata = [0u64; 32];
    let returned = fs_control(volume, 0x0009_0064, &[], &mut metadata)?;
    let extended = metadata[12];
    let major = (extended >> 32) as u16;
    let minor = (extended >> 48) as u16;
    if returned < 104 || (extended as u32) < 8 || major != 3 || minor > 1 || length < 24 {
        return None;
    }
    if (response[1] >> 32) as u32 != u32::from_le_bytes(*b"FILE") {
        return None;
    }
    let sequence = (response[3] >> 32) & 0xffff;
    let flags = (response[4] >> 16) & 0xffff;
    let live = |s: u64| if s == 0 { 1 } else { s };
    if record >> 48 != 0 && live(record >> 48) != live(sequence) {
        return None;
    }
    Some(if flags & 1 == 1 && live(sequence) == live(id >> 48) {
        IdLookup::Present
    } else {
        IdLookup::Absent
    })
}

pub(in super::super) fn open_error(code: u32) -> WeftonError {
    match code {
        2 | 3 => refusal(ErrorCode::NotFound, "absent", "object is absent"),
        5 => refusal(
            ErrorCode::Forbidden,
            "access_denied",
            "access to the object was denied",
        ),
        80 | 183 => refusal(
            ErrorCode::IoError,
            "already_exists",
            "object already exists",
        ),
        _ => super::win_io(code),
    }
}

fn open_volume(path: &Path, access: u32) -> Result<CheckedHandle, WeftonError> {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::core::PCWSTR;
    let wide = super::wide(path);
    // SAFETY: path is NUL-terminated, and ownership transfers to checked_handle.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|e| open_error(e.code().0 as u32 & 0xffff))?;
    super::checked_handle(handle)
}

pub(in super::super) fn final_path(handle: &CheckedHandle) -> Result<PathBuf, WeftonError> {
    use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
    let mut wide = vec![0u16; 512];
    loop {
        // SAFETY: the output buffer and handle are valid.
        let n = unsafe { GetFinalPathNameByHandleW(handle.handle, &mut wide, VOLUME_NAME_DOS) }
            as usize;
        if n == 0 || n > 32_768 || n == wide.len() {
            return Err(policy_denied());
        }
        if n < wide.len() {
            return Ok(std::ffi::OsString::from_wide(&wide[..n]).into());
        }
        wide.resize(n, 0);
    }
}

pub(in super::super) struct PinnedPath {
    pub(in super::super) leaf: CheckedHandle,
    pub(in super::super) parents: Vec<CheckedHandle>,
}

impl PinnedPath {
    pub(in super::super) fn absolute(path: &Path, access: u32) -> Result<Self, WeftonError> {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(policy_denied());
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            || !matches!(parts.next(), Some(Component::RootDir))
        {
            return Err(policy_denied());
        }
        let mut volume = PathBuf::from(prefix.as_os_str());
        volume.push("\\");
        if !volume.is_absolute() {
            return Err(policy_denied());
        }
        let rest: PathBuf = parts.collect();
        let leaf = open_volume(
            &volume,
            if rest.as_os_str().is_empty() {
                access
            } else {
                ATTR
            },
        )?;
        let (leaf, parents) = if rest.as_os_str().is_empty() {
            (leaf, Vec::new())
        } else {
            let mut path = Self::relative(&leaf, &rest, access)?;
            path.parents.insert(0, leaf);
            (path.leaf, path.parents)
        };
        super::platform_check_spelling(path, &final_path(&leaf)?)?;
        Ok(Self { leaf, parents })
    }

    pub(in super::super) fn relative(
        root: &CheckedHandle,
        path: &Path,
        access: u32,
    ) -> Result<Self, WeftonError> {
        let mut parts = path.components().peekable();
        let mut parents: Vec<CheckedHandle> = Vec::new();
        while let Some(Component::Normal(name)) = parts.next() {
            let last = parts.peek().is_none();
            let parent = parents.last().unwrap_or(root);
            let entry = open_child(
                parent,
                name,
                if last { access } else { ATTR },
                1,
                if last { 0 } else { 1 },
                std::ptr::null(),
            )
            .map_err(|e| {
                if !last && refusal_reason(&e).as_deref() == Some("reparse_refused") {
                    refusal(
                        ErrorCode::Forbidden,
                        "ancestor_reparse_refused",
                        "an ancestor is a reparse point",
                    )
                } else {
                    e
                }
            })?;
            if last {
                return Ok(Self {
                    leaf: entry,
                    parents,
                });
            }
            parents.push(entry);
            if parents.len() >= 256 {
                return Err(policy_denied());
            }
        }
        Err(policy_denied())
    }
}

pub(in super::super) fn entries(
    handle: &CheckedHandle,
    budget: &mut usize,
    deadline: std::time::Instant,
) -> Result<Vec<std::ffi::OsString>, WeftonError> {
    use windows::Win32::Storage::FileSystem::{
        FILE_ID_BOTH_DIR_INFO, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
        GetFileInformationByHandleEx,
    };
    let mut entries = Vec::new();
    let mut buffer = [0u64; 2048];
    let length_offset = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength);
    let name_offset = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let mut class = FileIdBothDirectoryRestartInfo;
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(policy_denied());
        }
        // SAFETY: the aligned directory enumeration buffer and the handle are live.
        let result = unsafe {
            GetFileInformationByHandleEx(
                handle.handle,
                class,
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(&buffer) as u32,
            )
        };
        if let Err(e) = result {
            if e.code().0 as u32 == 0x8007_0012 {
                return Ok(entries);
            }
            return Err(super::win_io(e));
        }
        class = FileIdBothDirectoryInfo;
        // SAFETY: the array is initialized and can be inspected as bytes.
        let mut bytes = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), std::mem::size_of_val(&buffer))
        };
        loop {
            let next = u32::from_le_bytes(
                bytes
                    .get(..4)
                    .ok_or_else(policy_denied)?
                    .try_into()
                    .map_err(|_| policy_denied())?,
            ) as usize;
            let len = u32::from_le_bytes(
                bytes
                    .get(length_offset..length_offset + 4)
                    .ok_or_else(policy_denied)?
                    .try_into()
                    .map_err(|_| policy_denied())?,
            ) as usize;
            let end = if next == 0 { bytes.len() } else { next };
            if len == 0 || !len.is_multiple_of(2) || end > bytes.len() || name_offset + len > end {
                return Err(policy_denied());
            }
            let name: Vec<u16> = bytes[name_offset..name_offset + len]
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            if name != [46] && name != [46, 46] {
                *budget = budget.checked_sub(1).ok_or_else(policy_denied)?;
                entries.push(std::ffi::OsString::from_wide(&name));
            }
            if next == 0 {
                break;
            }
            bytes = &bytes[next..];
        }
    }
}
