use super::win_impl::{ace_bytes, handles};
use super::*;
use std::ffi::{OsStr, c_void};
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};

const DATA: u32 = handles::ACL_READ | 1 | 2;
const DELETE: u32 = 0x0001_0000;

pub(in super::super) fn verify_host_only_directory(path: &Path) -> Result<(), WeftonError> {
    verify_host_only_directory_reading(path, &|_, _, _| false)
}

/// Host-only, except for allow entries `reader` admits (by SID, mask and flags byte) that grant
/// no right to change the folder or what is in it.
pub(in super::super) fn verify_host_only_directory_reading(
    path: &Path,
    reader: &dyn Fn(&[u8], u32, u8) -> bool,
) -> Result<(), WeftonError> {
    let pinned = handles::PinnedPath::absolute(path, handles::ACL_READ)?;
    if !pinned.leaf.identity().is_dir {
        return Err(handles::policy_denied());
    }
    verify_local(&pinned.leaf)?;
    verify_host_only(&pinned.leaf, &current_sid()?, reader)
}

/// Write data, append, write extended attributes, delete child, write attributes, delete,
/// change permissions, take ownership, generic write and generic all.
const CHANGE_RIGHTS: u32 =
    0x2 | 0x4 | 0x10 | 0x40 | 0x100 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x4000_0000 | 0x1000_0000;

pub(in super::super) fn create_host_only_directory(
    parent: &Path,
    name: &str,
) -> Result<ObjectIdentity, WeftonError> {
    if !profile_name_valid(name) {
        return Err(handles::policy_denied());
    }
    let pinned = handles::PinnedPath::absolute(parent, handles::ATTR)?;
    verify_local(&pinned.leaf)?;
    let sid = current_sid()?;
    let child = private_descriptor(&sid, |descriptor| {
        handles::open_child(
            &pinned.leaf,
            OsStr::new(name),
            handles::ACL_READ,
            2,
            1,
            descriptor,
        )
    })?;
    verify_host_only(&child, &sid, &|_, _, _| false)?;
    Ok(child.identity())
}

pub(in super::super) struct Store {
    pub(in super::super) data: handles::PinnedPath,
    dir: CheckedHandle,
    sid: Vec<u8>,
}

impl Store {
    pub(super) fn open(data_root: &Path, create: bool) -> Result<Option<Self>, WeftonError> {
        Self::open_named(data_root, LEDGER_DIR, create)
    }

    /// Opens (or creates owner-only) the folder `dir_name` directly under `data_root` through
    /// pinned, no-follow handles and verifies it is owner-only; `None` when it is absent and
    /// `create` is false.
    pub(in super::super) fn open_named(
        data_root: &Path,
        dir_name: &str,
        create: bool,
    ) -> Result<Option<Self>, WeftonError> {
        let data = match handles::PinnedPath::absolute(data_root, handles::ATTR) {
            Ok(root) if root.leaf.identity().is_dir => root,
            Err(e) if e.code == ErrorCode::NotFound && !create => return Ok(None),
            _ => return Err(handles::policy_denied()),
        };
        verify_local(&data.leaf)?;
        let sid = current_sid()?;
        let access = handles::ACL_READ | 3;
        let open = |descriptor| {
            handles::open_child(
                &data.leaf,
                OsStr::new(dir_name),
                access,
                if create { 3 } else { 1 },
                1,
                descriptor,
            )
        };
        let dir = match if create {
            private_descriptor(&sid, open)
        } else {
            open(std::ptr::null())
        } {
            Ok(dir) => dir,
            Err(e) if e.code == ErrorCode::NotFound && !create => return Ok(None),
            Err(_) => return Err(handles::policy_denied()),
        };
        verify_host_only(&dir, &sid, &|_, _, _| false)?;
        Ok(Some(Self { data, dir, sid }))
    }

    pub(super) fn names(&self) -> Result<Vec<String>, WeftonError> {
        let deadline = Instant::now() + Duration::from_secs(3);
        handles::entries(&self.dir, &mut 16_384, deadline)?
            .into_iter()
            .filter(|name| {
                let bytes = name.as_encoded_bytes();
                bytes.len() >= 5 && bytes[bytes.len() - 5..].eq_ignore_ascii_case(b".json")
            })
            .map(|name| name.into_string().map_err(|_| handles::policy_denied()))
            .collect()
    }

    fn file(
        &self,
        name: &str,
        access: u32,
        disposition: u32,
        write_through: bool,
    ) -> Result<std::fs::File, WeftonError> {
        let open = |descriptor| {
            handles::open_child(
                &self.dir,
                OsStr::new(name),
                access,
                disposition,
                0x40 | if write_through { 2 } else { 0 },
                descriptor,
            )
        };
        let handle = if disposition == 1 {
            open(std::ptr::null())?
        } else {
            private_descriptor(&self.sid, open)?
        };
        verify_host_only(&handle, &self.sid, &|_, _, _| false)?;
        let raw = handle.handle;
        std::mem::forget(handle);
        // SAFETY: sole ownership was transferred above; File closes the handle.
        Ok(unsafe { std::fs::File::from_raw_handle(raw.0) })
    }

    pub(super) fn read(&self, name: &str) -> Result<Vec<u8>, WeftonError> {
        let file = self.file(name, handles::ACL_READ | 1, 1, false)?;
        let mut bytes = Vec::new();
        file.take(MAX_LEDGER_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| io_error(&e))?;
        if bytes.len() as u64 > MAX_LEDGER_BYTES {
            return Err(handles::policy_denied());
        }
        Ok(bytes)
    }

    /// Reads a file only when this process could also remove it: the file is opened with
    /// delete access (sharing read, write and delete) and a read-only file is refused, so a
    /// record that a new probe cannot clear is never read either.
    pub(in super::super) fn read_removable(
        &self,
        name: &str,
        max: u64,
    ) -> Result<Vec<u8>, WeftonError> {
        use std::os::windows::fs::MetadataExt as _;
        let handle = handles::open_child_shared(
            &self.dir,
            OsStr::new(name),
            handles::ACL_READ | 1 | DELETE,
            1,
            0x40,
            std::ptr::null(),
            7,
        )?;
        verify_host_only(&handle, &self.sid, &|_, _, _| false)?;
        let raw = handle.handle;
        std::mem::forget(handle);
        // SAFETY: sole ownership was transferred above; File closes the handle.
        let file = unsafe { std::fs::File::from_raw_handle(raw.0) };
        let attributes = file.metadata().map_err(|e| io_error(&e))?.file_attributes();
        if attributes & 1 != 0 {
            return Err(handles::policy_denied());
        }
        let mut bytes = Vec::new();
        file.take(max + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| io_error(&e))?;
        if bytes.len() as u64 > max {
            return Err(handles::policy_denied());
        }
        Ok(bytes)
    }

    /// Deletes a file the way [`Self::read_removable`] reads it (sharing read, write and
    /// delete, so a concurrent reader does not block the deletion).
    pub(in super::super) fn remove_removable(&self, name: &str) -> Result<(), WeftonError> {
        let handle = handles::open_child_shared(
            &self.dir,
            OsStr::new(name),
            handles::ACL_READ | DELETE,
            1,
            0x40,
            std::ptr::null(),
            7,
        )?;
        verify_host_only(&handle, &self.sid, &|_, _, _| false)?;
        set_file_info(handle.handle, 13, &[1])
    }

    /// An owner-only file for a lock (created when absent).
    pub(in super::super) fn lock_file_named(
        &self,
        name: &str,
    ) -> Result<std::fs::File, WeftonError> {
        self.file(name, DATA, 3, false)
    }

    pub(in super::super) fn remove(&self, name: &str) -> Result<(), WeftonError> {
        let file = self.file(name, handles::ACL_READ | DELETE, 1, false)?;
        set_file_info(HANDLE(file.as_raw_handle()), 13, &[1])
    }

    pub(super) fn lock_file(&self) -> Result<std::fs::File, WeftonError> {
        self.file(LEDGER_LOCK, DATA, 3, false)
    }

    pub(super) fn commit(&self, target: &str, bytes: &[u8]) -> Result<(), WeftonError> {
        self.commit_inner(target, bytes, false)
    }

    pub(in super::super) fn replace(&self, target: &str, bytes: &[u8]) -> Result<(), WeftonError> {
        self.commit_inner(target, bytes, true)
    }

    fn commit_inner(&self, target: &str, bytes: &[u8], replace: bool) -> Result<(), WeftonError> {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|_| durability_failed())?;
        let name = format!("ledger-{}.tmp", hex_of(&random));
        let mut file = self.file(&name, DATA | DELETE, 2, true)?;
        let raw = HANDLE(file.as_raw_handle());
        let result = (|| {
            file.write_all(bytes).map_err(|e| io_error(&e))?;
            sync_temp(&file)?;
            rename(raw, self.dir.handle, target, replace)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = set_file_info(raw, 13, &[1]);
            return result;
        }
        file.sync_all().map_err(|_| durability_failed())?;
        drop(file);
        Ok(())
    }
}

fn rename(file: HANDLE, dir: HANDLE, name: &str, replace: bool) -> Result<(), WeftonError> {
    #[repr(C)]
    struct RenameInfo {
        replace: u8,
        root: HANDLE,
        name_length: u32,
        name: [u16; 1],
    }
    let name: Vec<u16> = name.encode_utf16().collect();
    let root_at = std::mem::offset_of!(RenameInfo, root);
    let length_at = std::mem::offset_of!(RenameInfo, name_length);
    let name_at = std::mem::offset_of!(RenameInfo, name);
    let length = name_at + name.len() * 2;
    let mut buffer = vec![0usize; length.div_ceil(std::mem::size_of::<usize>())];
    // SAFETY: this initialized and aligned buffer is reused as bytes for the variable-length record.
    let buffer =
        unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), length) };
    buffer[0] = u8::from(replace);
    buffer[root_at..length_at].copy_from_slice(&(dir.0 as usize).to_ne_bytes());
    buffer[length_at..name_at].copy_from_slice(&((name.len() * 2) as u32).to_ne_bytes());
    for (slot, c) in buffer[name_at..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(name)
    {
        slot.copy_from_slice(&c.to_ne_bytes());
    }
    set_file_info(file, 10, buffer)
}

fn set_file_info(file: HANDLE, class: u32, data: &[u8]) -> Result<(), WeftonError> {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSetInformationFile(
            file: HANDLE,
            status: *mut [usize; 2],
            buffer: *const c_void,
            size: u32,
            class: u32,
        ) -> i32;
    }
    let mut status = [0usize; 2];
    // SAFETY: the file and both buffers are live for the synchronous call.
    let result = unsafe {
        NtSetInformationFile(
            file,
            &mut status,
            data.as_ptr().cast(),
            data.len() as u32,
            class,
        )
    };
    if result < 0 {
        Err(durability_failed())
    } else {
        Ok(())
    }
}

pub(in super::super) fn verify_local(data: &CheckedHandle) -> Result<(), WeftonError> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn GetVolumeInformationByHandleW(
            handle: HANDLE,
            name: *mut u16,
            name_size: u32,
            serial: *mut u32,
            max_component: *mut u32,
            flags: *mut u32,
            fs_name: *mut u16,
            fs_size: u32,
        ) -> i32;
    }
    let path = handles::final_path(data)?;
    let drive = match path.components().next() {
        Some(std::path::Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::Disk(letter) | std::path::Prefix::VerbatimDisk(letter) => letter,
            _ => return Err(handles::policy_denied()),
        },
        _ => return Err(handles::policy_denied()),
    };
    let volume = [u16::from(drive), 58, 92, 0];
    let mut fs = [0u16; 32];
    let mut flags = 0;
    // SAFETY: the drive name is NUL-terminated and the out-pointers are live.
    let local = unsafe {
        GetDriveTypeW(volume.as_ptr()) == 3
            && GetVolumeInformationByHandleW(
                data.handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                fs.as_mut_ptr(),
                fs.len() as u32,
            ) != 0
    };
    if !local || flags & 8 == 0 || !fs.starts_with(&[78, 84, 70, 83, 0]) {
        return Err(handles::policy_denied());
    }
    Ok(())
}

pub(in super::super) fn current_sid() -> Result<Vec<u8>, WeftonError> {
    use std::os::windows::io::OwnedHandle;
    use windows::Win32::Security::{
        GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = HANDLE::default();
    let mut buffer = [0usize; 32];
    let mut needed = 0;
    // SAFETY: the buffer is aligned and the returned SID is copied before it or the token goes away.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(win_impl::win_io)?;
        let _token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            std::mem::size_of_val(&buffer) as u32,
            &mut needed,
        )
        .map_err(win_impl::win_io)?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let sid = user.User.Sid;
        let len = GetLengthSid(sid) as usize;
        if !(8..=MAX_SID_LEN).contains(&len) {
            return Err(handles::policy_denied());
        }
        Ok(std::slice::from_raw_parts(sid.0.cast::<u8>(), len).to_vec())
    }
}

fn private_descriptor<T>(
    sid: &[u8],
    open: impl FnOnce(*const c_void) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text: *const u16,
            rev: u32,
            descriptor: *mut *mut c_void,
            bytes: *mut u32,
        ) -> i32;
    }
    let authority = sid[2..8].iter().fold(0u64, |a, b| (a << 8) | u64::from(*b));
    let mut user = format!("S-{}-{authority}", sid[0]);
    for &chunk in sid[8..].as_chunks::<4>().0 {
        user.push_str(&format!("-{}", u32::from_le_bytes(chunk)));
    }
    let text: Vec<u16> = format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the SDDL buffer and output are live; only a successful descriptor is dereferenced or freed.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(handles::policy_denied());
        }
        let value = open(descriptor);
        let _ = LocalFree(Some(HLOCAL(descriptor)));
        value
    }
}

fn verify_host_only(
    handle: &CheckedHandle,
    current: &[u8],
    reader: &dyn Fn(&[u8], u32, u8) -> bool,
) -> Result<(), WeftonError> {
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetAce, GetLengthSid, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID,
    };
    let system = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    let admins = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn GetSecurityDescriptorControl(
            descriptor: *mut c_void,
            control: *mut u16,
            revision: *mut u32,
        ) -> i32;
    }
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: descriptor owns all returned pointers, which are read only while it is live.
    unsafe {
        let status = GetSecurityInfo(
            handle.handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        );
        if status != ERROR_SUCCESS || descriptor.0.is_null() {
            return Err(handles::policy_denied());
        }
        let answer = (|| {
            let mut control = 0;
            let mut revision = 0;
            if GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) == 0
                || control & 0x1000 == 0
                || owner.0.is_null()
                || dacl.is_null()
                || GetLengthSid(owner) as usize != current.len()
                || std::slice::from_raw_parts(owner.0.cast::<u8>(), current.len()) != current
            {
                return Err(handles::policy_denied());
            }
            for index in 0..u32::from((*dacl).AceCount) {
                let mut ace = std::ptr::null_mut();
                GetAce(dacl, index, &mut ace).map_err(win_impl::win_io)?;
                let (kind, flags, mask, sid) = ace_bytes(ace)?;
                let flags = u8::try_from(flags).map_err(|_| handles::policy_denied())?;
                let admitted = mask & CHANGE_RIGHTS == 0 && reader(&sid, mask, flags);
                if kind != 0 || (sid != current && sid != system && sid != admins && !admitted) {
                    return Err(handles::policy_denied());
                }
            }
            Ok(())
        })();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        answer
    }
}
