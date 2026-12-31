//! Native half of `win_red_list`: the agent-token access check, the deny entry on one object,
//! object identity and owner liveness. Every call works on a handle opened without following
//! links, so a link can never redirect a change to another object.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::WeftonError;

use super::{DENY_MASK, refused};

type Raw = *mut c_void;

const OWNER_SECURITY_INFORMATION: u32 = 0x1;
const GROUP_SECURITY_INFORMATION: u32 = 0x2;
const DACL_SECURITY_INFORMATION: u32 = 0x4;
const LABEL_SECURITY_INFORMATION: u32 = 0x10;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_READ_DATA: u32 = 0x1;
const FILE_WRITE_DATA: u32 = 0x2;
const FILE_SHARE_ALL: u32 = 0x7;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_BASIC_INFO_CLASS: u32 = 0;
const FILE_ATTRIBUTE_TAG_INFO: u32 = 9;
const FILE_ID_INFO_CLASS: u32 = 18;
const EXTENDED_FILE_ID_TYPE: i32 = 2;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;
const INHERITED_ACE: u8 = 0x10;
/// Inheritance flags of the deny entry wefton writes on a folder (object + container inherit).
pub(super) const FOLDER_FLAGS: u8 = 0x3;
/// Inheritance flags of the deny entry on a file.
pub(super) const FILE_FLAGS: u8 = 0;
const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
const SYSTEM_SID: &str = "S-1-5-18";
const MEDIUM_INTEGRITY_RID: u32 = 0x2000;
const ERROR_ALREADY_EXISTS: u32 = 183;
const GENERIC_WRITE: u32 = 0x4000_0000;
const SE_DACL_AUTO_INHERIT_REQ: u16 = 0x0100;
const SE_DACL_AUTO_INHERITED: u16 = 0x0400;
const SE_DACL_PROTECTED: u16 = 0x1000;
const ACL_REVISION: u32 = 2;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_IMPERSONATE: u32 = 0x0004;
const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
const DISABLE_MAX_PRIVILEGE: u32 = 0x1;
const SECURITY_IDENTIFICATION: i32 = 1;
const TOKEN_IMPERSONATION: i32 = 2;
const TOKEN_INTEGRITY_LEVEL: i32 = 25;
const TOKEN_USER_CLASS: u32 = 1;
const TOKEN_GROUPS_CLASS: u32 = 2;
const SE_GROUP_INTEGRITY: u32 = 0x20;
const LOW_INTEGRITY_SID: &str = "S-1-16-4096";
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_INVALID_PARAMETER: u32 = 87;
const MAX_ACL_BYTES: usize = 0xFFFC;

#[repr(C)]
struct SidAndAttributes {
    sid: Raw,
    attributes: u32,
}

#[repr(C)]
struct Acl {
    revision: u8,
    sbz1: u8,
    size: u16,
    count: u16,
    sbz2: u16,
}

#[repr(C)]
struct AceHeader {
    kind: u8,
    flags: u8,
    size: u16,
}

#[repr(C)]
struct FileIdInfo {
    volume: u64,
    id: [u8; 16],
}

#[repr(C)]
struct FileIdDescriptor {
    size: u32,
    kind: i32,
    id: [u8; 16],
}

#[repr(C)]
struct AttributeTag {
    attributes: u32,
    tag: u32,
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: Raw,
    inherit: i32,
}

#[repr(C)]
#[derive(Default)]
struct FileTime {
    low: u32,
    high: u32,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: Raw, access: u32, token: *mut Raw) -> i32;
    fn DuplicateTokenEx(
        token: Raw,
        access: u32,
        attributes: *const c_void,
        level: i32,
        kind: i32,
        duplicate: *mut Raw,
    ) -> i32;
    fn CreateRestrictedToken(
        base: Raw,
        flags: u32,
        disable_count: u32,
        disable: *const c_void,
        delete_count: u32,
        delete: *const c_void,
        restrict_count: u32,
        restrict: *const SidAndAttributes,
        token: *mut Raw,
    ) -> i32;
    fn SetTokenInformation(token: Raw, class: i32, info: *const c_void, length: u32) -> i32;
    fn GetTokenInformation(
        token: Raw,
        class: u32,
        info: *mut c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
    fn ConvertStringSidToSidW(text: *const u16, sid: *mut Raw) -> i32;
    fn GetLengthSid(sid: Raw) -> u32;
    fn EqualSid(a: Raw, b: Raw) -> i32;
    fn GetKernelObjectSecurity(
        handle: Raw,
        info: u32,
        descriptor: Raw,
        length: u32,
        needed: *mut u32,
    ) -> i32;
    fn GetSecurityDescriptorDacl(
        descriptor: Raw,
        present: *mut i32,
        acl: *mut Raw,
        defaulted: *mut i32,
    ) -> i32;
    fn AccessCheck(
        descriptor: Raw,
        token: Raw,
        desired: u32,
        mapping: *const [u32; 4],
        privileges: *mut c_void,
        privileges_length: *mut u32,
        granted: *mut u32,
        status: *mut i32,
    ) -> i32;
    fn GetSecurityDescriptorControl(descriptor: Raw, control: *mut u16, revision: *mut u32) -> i32;
    fn InitializeAcl(acl: Raw, length: u32, revision: u32) -> i32;
    fn AddAccessDeniedAceEx(acl: Raw, revision: u32, flags: u32, mask: u32, sid: Raw) -> i32;
    fn GetAce(acl: Raw, index: u32, ace: *mut Raw) -> i32;
    fn AddAce(acl: Raw, revision: u32, start: u32, list: Raw, length: u32) -> i32;
    fn DeleteAce(acl: Raw, index: u32) -> i32;
    fn InitializeSecurityDescriptor(descriptor: Raw, revision: u32) -> i32;
    fn SetSecurityDescriptorDacl(
        descriptor: Raw,
        present: i32,
        acl: *const c_void,
        defaulted: i32,
    ) -> i32;
    fn SetSecurityDescriptorControl(descriptor: Raw, mask: u16, bits: u16) -> i32;
    fn SetKernelObjectSecurity(handle: Raw, info: u32, descriptor: *const c_void) -> i32;
    fn GetSecurityDescriptorOwner(descriptor: Raw, owner: *mut Raw, defaulted: *mut i32) -> i32;
    fn GetSecurityDescriptorSacl(
        descriptor: Raw,
        present: *mut i32,
        acl: *mut Raw,
        defaulted: *mut i32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: Raw, text: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut Raw,
        size: *mut u32,
    ) -> i32;
}

#[cfg(test)]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
        descriptor: Raw,
        revision: u32,
        info: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        attributes: *const c_void,
        disposition: u32,
        flags: u32,
        template: Raw,
    ) -> Raw;
    fn OpenFileById(
        hint: Raw,
        id: *const FileIdDescriptor,
        access: u32,
        share: u32,
        attributes: *const c_void,
        flags: u32,
    ) -> Raw;
    fn CloseHandle(handle: Raw) -> i32;
    fn GetFileInformationByHandleEx(handle: Raw, class: u32, info: *mut c_void, size: u32) -> i32;
    fn GetSystemTimeAsFileTime(time: *mut FileTime);
    fn CreateDirectoryW(name: *const u16, attributes: *const SecurityAttributes) -> i32;
    fn FlushFileBuffers(handle: Raw) -> i32;
    fn GetVolumeInformationByHandleW(
        handle: Raw,
        volume_name: *mut u16,
        volume_name_size: u32,
        serial: *mut u32,
        max_component: *mut u32,
        flags: *mut u32,
        fs_name: *mut u16,
        fs_name_size: u32,
    ) -> i32;
    fn GetFinalPathNameByHandleW(handle: Raw, buffer: *mut u16, length: u32, flags: u32) -> u32;
    fn GetCurrentProcess() -> Raw;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Raw;
    fn GetProcessTimes(
        process: Raw,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
    fn LocalFree(memory: Raw) -> Raw;
    fn GetLastError() -> u32;
}

fn invalid(handle: Raw) -> bool {
    handle.is_null() || handle as isize == -1
}

fn wide(path: &Path) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    (!wide.contains(&0)).then(|| wide.into_iter().chain(Some(0)).collect())
}

/// LocalAlloc'd memory from a Win32 call, freed on drop.
struct Local(Raw);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a Win32 call that documents LocalFree ownership.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// An owned kernel handle.
pub(super) struct Handle(Raw);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned open and is closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

/// A binary SID owned by this process.
pub(super) struct Sid(Local);

impl Sid {
    pub(super) fn parse(text: &str) -> Result<Self, WeftonError> {
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let mut sid = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and outlives the call; the SID is LocalFree'd.
        if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) } == 0 || sid.is_null() {
            return Err(refused("red_list_sid_invalid", None));
        }
        Ok(Self(Local(sid)))
    }

    fn raw(&self) -> Raw {
        self.0.0
    }
}

/// Where an object lives and what it is, read from an open handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    pub volume: u64,
    pub file_id: u128,
    pub directory: bool,
    pub link: bool,
}

pub(super) enum Opened {
    Found(Handle),
    Missing,
    Denied,
}

/// Opens `path` itself (never a link target) with `access`, sharing everything.
pub(super) fn open(path: &Path, access: u32) -> Opened {
    let Some(name) = wide(path) else {
        return Opened::Missing;
    };
    // SAFETY: `name` is NUL-terminated and outlives the call; the handle is owned below.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            FILE_SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if !invalid(handle) {
        return Opened::Found(Handle(handle));
    }
    // SAFETY: reads the calling thread's last-error value only.
    match unsafe { GetLastError() } {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_PARAMETER => Opened::Missing,
        _ => Opened::Denied,
    }
}

/// Opens the object with `identity` on its volume, wherever it was moved to. `hint` is any
/// path on the same volume (the root of the recorded path). `Missing` only when the volume
/// answers that no such object exists; an unavailable volume or a refusal is `Denied`.
pub(super) fn open_by_id(hint: &Path, identity: &Identity, access: u32) -> Opened {
    let Opened::Found(volume) = open(hint, FILE_READ_ATTRIBUTES) else {
        return Opened::Denied;
    };
    if self::identity(&volume).ok().map(|found| found.volume) != Some(identity.volume) {
        return Opened::Denied;
    }
    let descriptor = FileIdDescriptor {
        size: std::mem::size_of::<FileIdDescriptor>() as u32,
        kind: EXTENDED_FILE_ID_TYPE,
        id: identity.file_id.to_le_bytes(),
    };
    // SAFETY: the descriptor is live for the call; the handle is owned below.
    let handle = unsafe {
        OpenFileById(
            volume.0,
            &descriptor,
            access,
            FILE_SHARE_ALL,
            std::ptr::null(),
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    };
    if !invalid(handle) {
        return Opened::Found(Handle(handle));
    }
    // SAFETY: reads the calling thread's last-error value only.
    match unsafe { GetLastError() } {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_PARAMETER => Opened::Missing,
        _ => Opened::Denied,
    }
}

pub(super) fn identity(handle: &Handle) -> Result<Identity, WeftonError> {
    let mut id = FileIdInfo {
        volume: 0,
        id: [0; 16],
    };
    let mut tag = AttributeTag {
        attributes: 0,
        tag: 0,
    };
    // SAFETY: both outputs are live stack values of the sizes passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.0,
            FILE_ID_INFO_CLASS,
            std::ptr::addr_of_mut!(id).cast(),
            std::mem::size_of::<FileIdInfo>() as u32,
        ) != 0
            && GetFileInformationByHandleEx(
                handle.0,
                FILE_ATTRIBUTE_TAG_INFO,
                std::ptr::addr_of_mut!(tag).cast(),
                std::mem::size_of::<AttributeTag>() as u32,
            ) != 0
    };
    if !ok {
        return Err(refused("red_list_identity_unavailable", None));
    }
    Ok(Identity {
        volume: id.volume,
        file_id: u128::from_le_bytes(id.id),
        directory: tag.attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
        link: tag.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
    })
}

/// The current spelling of an open object (`\\?\` form).
pub(super) fn final_path(handle: &Handle) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buffer = vec![0u16; 1024];
    // SAFETY: the buffer is writable for its stated length.
    let written =
        unsafe { GetFinalPathNameByHandleW(handle.0, buffer.as_mut_ptr(), buffer.len() as u32, 0) };
    if written == 0 || written as usize >= buffer.len() {
        return None;
    }
    buffer.truncate(written as usize);
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buffer)))
}

/// The security descriptor of an open object (`info` parts), exactly as stored. Read with the
/// kernel call on purpose: the higher-level `GetSecurityInfo` rewrites a descriptor without the
/// auto-inherited flag against its parent (entries can come back explicit and the DACL marked
/// protected), and writing such a copy back would change the owner's object for good.
struct Descriptor {
    buffer: Security,
    dacl: Raw,
}

impl Descriptor {
    fn sd(&self) -> Raw {
        self.buffer.0.as_ptr() as Raw
    }
}

#[derive(PartialEq, Eq, Hash)]
pub(super) struct Security(Vec<u64>);

pub(super) fn security(handle: &Handle) -> Result<Security, WeftonError> {
    read_security(
        handle,
        OWNER_SECURITY_INFORMATION
            | GROUP_SECURITY_INFORMATION
            | DACL_SECURITY_INFORMATION
            | LABEL_SECURITY_INFORMATION,
    )
}

pub(super) fn count_equal_in(
    security: &Security,
    sid: &Sid,
    flags: u8,
) -> Result<usize, WeftonError> {
    Ok(aces(security.dacl()?)?
        .iter()
        .filter(|(ace, _)| ours(*ace, sid) == Some(flags))
        .count())
}

fn read_security(handle: &Handle, info: u32) -> Result<Security, WeftonError> {
    let unreadable = || refused("red_list_security_unreadable", None);
    let mut needed = 0u32;
    // SAFETY: a null buffer with length 0 only asks for the size.
    unsafe { GetKernelObjectSecurity(handle.0, info, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 || needed > 1024 * 1024 {
        return Err(unreadable());
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `needed` bytes and 8-byte aligned.
    if unsafe {
        GetKernelObjectSecurity(
            handle.0,
            info,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(unreadable());
    }
    Ok(Security(buffer))
}

fn descriptor(handle: &Handle, info: u32) -> Result<Descriptor, WeftonError> {
    let buffer = read_security(handle, info)?;
    let dacl = if info & DACL_SECURITY_INFORMATION != 0 {
        buffer.dacl()?
    } else {
        std::ptr::null_mut()
    };
    Ok(Descriptor { buffer, dacl })
}

impl Security {
    fn dacl(&self) -> Result<Raw, WeftonError> {
        let mut dacl = std::ptr::null_mut();
        let (mut present, mut defaulted) = (0i32, 0i32);
        // SAFETY: the buffer holds a self-relative descriptor; `dacl` points into it.
        if unsafe {
            GetSecurityDescriptorDacl(
                self.0.as_ptr() as Raw,
                &mut present,
                &mut dacl,
                &mut defaulted,
            )
        } == 0
        {
            return Err(refused("red_list_security_unreadable", None));
        }
        if present == 0 {
            dacl = std::ptr::null_mut();
        }
        Ok(dacl)
    }
}

/// An identification-level token shaped like the agent's: this process's token,
/// `DISABLE_MAX_PRIVILEGE`, the launch's restricting SIDs, low integrity. Only `AccessCheck`
/// uses it; nothing runs under it.
pub(super) struct AgentProbe {
    token: Handle,
}

impl AgentProbe {
    pub(super) fn new(restricting: &[String]) -> Result<Self, WeftonError> {
        let failed = || refused("red_list_agent_token_unavailable", None);
        let mut own = std::ptr::null_mut();
        // SAFETY: the pseudo handle needs no close; the token handle is owned below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut own) }
            == 0
        {
            return Err(failed());
        }
        let own = Handle(own);
        let mut base = std::ptr::null_mut();
        // SAFETY: `own` is live with TOKEN_DUPLICATE; the duplicate is owned below.
        if unsafe {
            DuplicateTokenEx(
                own.0,
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_ADJUST_DEFAULT,
                std::ptr::null(),
                SECURITY_IDENTIFICATION,
                TOKEN_IMPERSONATION,
                &mut base,
            )
        } == 0
        {
            return Err(failed());
        }
        let base = Handle(base);
        let sids = restricting
            .iter()
            .map(|text| Sid::parse(text))
            .collect::<Result<Vec<_>, _>>()?;
        let list: Vec<SidAndAttributes> = sids
            .iter()
            .map(|sid| SidAndAttributes {
                sid: sid.raw(),
                attributes: 0,
            })
            .collect();
        let mut token = std::ptr::null_mut();
        // SAFETY: the SIDs in `list` are owned by `sids` and outlive the call.
        if unsafe {
            CreateRestrictedToken(
                base.0,
                DISABLE_MAX_PRIVILEGE,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                list.len() as u32,
                list.as_ptr(),
                &mut token,
            )
        } == 0
        {
            return Err(failed());
        }
        let token = Handle(token);
        let low = Sid::parse(LOW_INTEGRITY_SID)?;
        let label = SidAndAttributes {
            sid: low.raw(),
            attributes: SE_GROUP_INTEGRITY,
        };
        // SAFETY: `low` is a valid SID; the label struct and SID are live for the call.
        let set = unsafe {
            let length = std::mem::size_of::<SidAndAttributes>() as u32 + GetLengthSid(low.raw());
            SetTokenInformation(
                token.0,
                TOKEN_INTEGRITY_LEVEL,
                std::ptr::addr_of!(label).cast(),
                length,
            )
        };
        if set == 0 {
            return Err(failed());
        }
        Ok(Self { token })
    }

    /// Whether the agent token may read the data of a file or list a folder.
    pub(super) fn readable(&self, handle: &Handle) -> Result<bool, WeftonError> {
        self.allows(&security(handle)?)
    }

    /// Whether the agent token may write the data of a file or add an
    /// entry to a folder, checked against a live handle.
    pub(super) fn writable(&self, handle: &Handle) -> Result<bool, WeftonError> {
        self.allows_write(&security(handle)?)
    }

    pub(super) fn allows(&self, security: &Security) -> Result<bool, WeftonError> {
        self.grants(security, FILE_READ_DATA)
    }

    /// Whether the agent token may write the data of a file or add an entry
    /// to a folder. Targeting reads alone lets a write-without-read object
    /// escape its deny.
    pub(super) fn allows_write(&self, security: &Security) -> Result<bool, WeftonError> {
        self.grants(security, FILE_WRITE_DATA)
    }

    fn grants(&self, security: &Security, desired: u32) -> Result<bool, WeftonError> {
        let mapping: [u32; 4] = [0x0012_0089, 0x0012_0116, 0x0012_00A0, 0x001F_01FF];
        let mut privileges = [0u64; 8];
        let mut length = std::mem::size_of_val(&privileges) as u32;
        let (mut granted, mut status) = (0u32, 0i32);
        // SAFETY: every pointer is a live local; the descriptor and token are open.
        let checked = unsafe {
            AccessCheck(
                security.0.as_ptr() as Raw,
                self.token.0,
                desired,
                &mapping,
                privileges.as_mut_ptr().cast(),
                &mut length,
                &mut granted,
                &mut status,
            )
        };
        if checked == 0 {
            return Err(refused("red_list_access_check_failed", None));
        }
        Ok(status != 0 && granted & desired != 0)
    }

    /// `readable` for a path; a missing object or one whose security the owner cannot read
    /// counts as unreadable.
    pub(super) fn path_readable(&self, path: &Path) -> Result<bool, WeftonError> {
        match open(path, READ_CONTROL | FILE_READ_ATTRIBUTES) {
            Opened::Found(handle) => self.readable(&handle),
            Opened::Missing | Opened::Denied => Ok(false),
        }
    }

    /// `writable` for a path; a missing object or one whose security the owner cannot read
    /// counts as unwritable.
    pub(super) fn path_writable(&self, path: &Path) -> Result<bool, WeftonError> {
        match open(path, READ_CONTROL | FILE_READ_ATTRIBUTES) {
            Opened::Found(handle) => self.writable(&handle),
            Opened::Missing | Opened::Denied => Ok(false),
        }
    }
}

/// One of wefton's deny entries: type deny, `DENY_MASK`, this SID; returns its flags byte.
fn ours(ace: Raw, sid: &Sid) -> Option<u8> {
    // SAFETY: `ace` comes from GetAce on a live ACL; the SID starts at offset 8 of a deny ACE.
    unsafe {
        let header = &*ace.cast::<AceHeader>();
        (header.kind == ACCESS_DENIED_ACE_TYPE
            && usize::from(header.size) >= 16
            && *ace.cast::<u8>().add(4).cast::<u32>() == DENY_MASK
            && EqualSid(ace.cast::<u8>().add(8).cast(), sid.raw()) != 0)
            .then_some(header.flags)
    }
}

/// The ACEs of `acl` as (pointer, size) pairs; empty for a NULL ACL.
fn aces(acl: Raw) -> Result<Vec<(Raw, u32)>, WeftonError> {
    if acl.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: `acl` points at a live ACL inside a descriptor the caller owns.
    let count = unsafe { (*acl.cast::<Acl>()).count };
    let mut out = Vec::with_capacity(usize::from(count));
    for index in 0..u32::from(count) {
        let mut ace = std::ptr::null_mut();
        // SAFETY: `index` is below the ACE count of the live ACL.
        if unsafe { GetAce(acl, index, &mut ace) } == 0 || ace.is_null() {
            return Err(refused("red_list_security_unreadable", None));
        }
        // SAFETY: GetAce returned a pointer to a well-formed ACE header.
        let size = u32::from(unsafe { (*ace.cast::<AceHeader>()).size });
        out.push((ace, size));
    }
    Ok(out)
}

fn control(sd: &Descriptor) -> Result<u16, WeftonError> {
    let (mut bits, mut revision) = (0u16, 0u32);
    // SAFETY: the descriptor is live; both outputs are stack locals.
    if unsafe { GetSecurityDescriptorControl(sd.sd(), &mut bits, &mut revision) } == 0 {
        return Err(refused("red_list_security_unreadable", None));
    }
    Ok(bits)
}

/// Writes `acl` as the object's DACL, keeping its inheritance state (auto-inherited and
/// protected bits). A plain object write: the system does not re-apply inheritance to
/// anything below, so no other entry of any other object changes.
fn write_dacl(handle: &Handle, acl: Raw, bits: u16) -> Result<(), WeftonError> {
    let failed = || refused("red_list_acl_write_failed", None);
    let mut absolute = [0u64; 8];
    let sd: Raw = absolute.as_mut_ptr().cast();
    // SAFETY: `absolute` is 64 aligned bytes, more than SECURITY_DESCRIPTOR_MIN_LENGTH; `acl`
    // outlives the call.
    unsafe {
        // The kernel clears AUTO_INHERITED unless the write also requests it.
        let mut kept = bits & (SE_DACL_AUTO_INHERITED | SE_DACL_PROTECTED);
        if kept & SE_DACL_AUTO_INHERITED != 0 {
            kept |= SE_DACL_AUTO_INHERIT_REQ;
        }
        if InitializeSecurityDescriptor(sd, 1) == 0
            || SetSecurityDescriptorDacl(sd, 1, acl, 0) == 0
            || SetSecurityDescriptorControl(
                sd,
                SE_DACL_AUTO_INHERITED | SE_DACL_PROTECTED | SE_DACL_AUTO_INHERIT_REQ,
                kept,
            ) == 0
            || SetKernelObjectSecurity(handle.0, DACL_SECURITY_INFORMATION, sd) == 0
        {
            return Err(failed());
        }
    }
    Ok(())
}

/// Puts one deny entry for `sid` with exactly `flags` first in the object's DACL, in front of
/// whatever the DACL holds (an equal entry already there is left as it is: release removes one
/// entry again, so the owner's own entries keep their number and order). Refuses a NULL DACL:
/// a deny-only DACL would lock everyone out.
pub(super) fn add_deny(handle: &Handle, sid: &Sid, flags: u8) -> Result<(), WeftonError> {
    let sd = descriptor(handle, DACL_SECURITY_INFORMATION)?;
    if sd.dacl.is_null() {
        return Err(refused("red_list_null_dacl", None));
    }
    let existing = aces(sd.dacl)?;
    let bits = control(&sd)?;
    // SAFETY: `sd.dacl` is a live ACL; GetLengthSid reads a valid SID.
    let (old_size, revision, sid_len) = unsafe {
        let acl = &*sd.dacl.cast::<Acl>();
        (
            usize::from(acl.size),
            u32::from(acl.revision).max(ACL_REVISION),
            GetLengthSid(sid.raw()) as usize,
        )
    };
    let size = old_size + 8 + sid_len;
    if size > MAX_ACL_BYTES {
        return Err(refused("red_list_acl_full", None));
    }
    let mut buffer = vec![0u32; size.div_ceil(4)];
    let acl: Raw = buffer.as_mut_ptr().cast();
    // SAFETY: `buffer` holds `size` bytes; every ACE pointer comes from the live old DACL.
    unsafe {
        if InitializeAcl(acl, (buffer.len() * 4) as u32, revision) == 0
            || AddAccessDeniedAceEx(acl, revision, u32::from(flags), DENY_MASK, sid.raw()) == 0
        {
            return Err(refused("red_list_acl_write_failed", None));
        }
        for (ace, len) in existing {
            if AddAce(acl, revision, u32::MAX, ace, len) == 0 {
                return Err(refused("red_list_acl_write_failed", None));
            }
        }
    }
    write_dacl(handle, acl, bits)
}

/// Removes deny entries for `sid` whose flags byte satisfies `matches` (at most `limit`, first
/// ones first); the number removed.
fn remove_where(
    handle: &Handle,
    sid: &Sid,
    limit: usize,
    matches: impl Fn(u8) -> bool,
) -> Result<usize, WeftonError> {
    let sd = descriptor(handle, DACL_SECURITY_INFORMATION)?;
    let hits: Vec<u32> = aces(sd.dacl)?
        .iter()
        .enumerate()
        .filter(|(_, (ace, _))| ours(*ace, sid).is_some_and(&matches))
        .map(|(index, _)| index as u32)
        .take(limit)
        .collect();
    if hits.is_empty() {
        return Ok(0);
    }
    let bits = control(&sd)?;
    for index in hits.iter().rev() {
        // SAFETY: the indices were read from this same live DACL, deleted from the end.
        if unsafe { DeleteAce(sd.dacl, *index) } == 0 {
            return Err(refused("red_list_acl_write_failed", None));
        }
    }
    write_dacl(handle, sd.dacl, bits)?;
    Ok(hits.len())
}

/// How many entries equal to wefton's (deny, `DENY_MASK`, `sid`, exactly `flags`) the object
/// carries.
pub(super) fn count_equal(handle: &Handle, sid: &Sid, flags: u8) -> Result<usize, WeftonError> {
    count_equal_in(
        &read_security(handle, DACL_SECURITY_INFORMATION)?,
        sid,
        flags,
    )
}

/// Removes the one explicit entry wefton wrote (deny, `DENY_MASK`, `sid`, exactly `flags`):
/// the first such entry, which is where it was put. Any other equal entry stays.
pub(super) fn remove_exact(handle: &Handle, sid: &Sid, flags: u8) -> Result<usize, WeftonError> {
    remove_where(handle, sid, 1, |found| found == flags)
}

/// Removes the copies the system made of a folder entry of wefton's in objects created below
/// it: deny, `DENY_MASK`, `sid`, marked inherited, with the flags inheritance gives them.
/// The copy carries the inherited mark when the folder's DACL is auto-inherited; below a folder
/// whose DACL is not, the system copies the entry without it, so on an object created during
/// the hold (`created_during`) the unmarked form is a copy of wefton's entry too.
pub(super) fn remove_inherited(
    handle: &Handle,
    sid: &Sid,
    directory: bool,
    created_during: bool,
) -> Result<usize, WeftonError> {
    let plain = if directory { FOLDER_FLAGS } else { FILE_FLAGS };
    remove_where(handle, sid, usize::MAX, |found| {
        found == INHERITED_ACE | plain || (created_during && found == plain)
    })
}

/// Now, as a Windows file time (100 ns since 1601).
pub(super) fn now() -> u64 {
    let mut time = FileTime::default();
    // SAFETY: writes one FILETIME into a live stack value.
    unsafe { GetSystemTimeAsFileTime(&mut time) };
    (u64::from(time.high) << 32) | u64::from(time.low)
}

/// When the object was created, as a Windows file time.
pub(super) fn created(handle: &Handle) -> Result<u64, WeftonError> {
    #[repr(C)]
    struct BasicInfo {
        creation: i64,
        access: i64,
        write: i64,
        change: i64,
        attributes: u32,
    }
    let mut info = BasicInfo {
        creation: 0,
        access: 0,
        write: 0,
        change: 0,
        attributes: 0,
    };
    // SAFETY: the output is a live stack value of the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.0,
            FILE_BASIC_INFO_CLASS,
            std::ptr::addr_of_mut!(info).cast(),
            std::mem::size_of::<BasicInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(refused("red_list_identity_unavailable", None));
    }
    Ok(u64::try_from(info.creation).unwrap_or(0))
}

/// The object's DACL as SDDL (tests compare it byte for byte).
#[cfg(test)]
pub(super) fn dacl_text(handle: &Handle) -> Result<String, WeftonError> {
    let sd = descriptor(handle, DACL_SECURITY_INFORMATION)?;
    let mut text = std::ptr::null_mut();
    // SAFETY: the descriptor is live; the string is LocalFree'd by `Local`.
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.sd(),
            1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            std::ptr::null_mut(),
        )
    } == 0
        || text.is_null()
    {
        return Err(refused("red_list_security_unreadable", None));
    }
    let owned = Local(text.cast());
    let value = wide_text(text);
    drop(owned);
    Ok(value)
}

pub(super) const WRITE_ACCESS: u32 = READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES;
pub(super) const READ_ACCESS: u32 = READ_CONTROL | FILE_READ_ATTRIBUTES;

fn process_times(process: Raw) -> Option<(u64, bool)> {
    let (mut creation, mut exit, mut kernel, mut user) = (
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
    );
    // SAFETY: every output is a live stack value; the handle is open.
    if unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let created = (u64::from(creation.high) << 32) | u64::from(creation.low);
    (created != 0).then_some((created, exit.high == 0 && exit.low == 0))
}

/// This process: pid and creation time.
pub(super) fn current_owner() -> Option<(u32, u64)> {
    // SAFETY: the pseudo handle is always valid and needs no close.
    let (created, _) = process_times(unsafe { GetCurrentProcess() })?;
    Some((std::process::id(), created))
}

/// `Some(true)` while the process with this pid and creation time runs, `Some(false)` once it
/// is gone, `None` when that cannot be told.
pub(super) fn owner_alive(pid: u32, creation: u64) -> Option<bool> {
    // SAFETY: the returned handle is closed by `Handle`.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        // SAFETY: reads the calling thread's last-error value only.
        return (unsafe { GetLastError() } == ERROR_INVALID_PARAMETER).then_some(false);
    }
    let process = Handle(process);
    let (created, running) = process_times(process.0)?;
    Some(created == creation && running)
}

/// One token information class of this process's own token.
fn own_token_info(class: u32) -> Result<Vec<u64>, WeftonError> {
    let failed = || refused("red_list_agent_token_unavailable", None);
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo handle needs no close; the token handle is owned below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(failed());
    }
    let token = Handle(token);
    let mut needed = 0u32;
    // SAFETY: a null buffer with length 0 only asks for the size.
    unsafe { GetTokenInformation(token.0, class, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 || needed > 256 * 1024 {
        return Err(failed());
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `needed` bytes and 8-byte aligned.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            class,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(failed());
    }
    Ok(buffer)
}

/// Whether this process's own token carries `sid` (as its user or as any group, enabled or
/// deny-only): a deny entry for such a SID would also apply to the owner.
pub(super) fn in_own_token(sid: &Sid) -> Result<bool, WeftonError> {
    let user = own_token_info(TOKEN_USER_CLASS)?;
    // SAFETY: TOKEN_USER is one SID_AND_ATTRIBUTES whose SID lives in `user`.
    if unsafe { EqualSid((*user.as_ptr().cast::<SidAndAttributes>()).sid, sid.raw()) } != 0 {
        return Ok(true);
    }
    let groups = own_token_info(TOKEN_GROUPS_CLASS)?;
    // SAFETY: TOKEN_GROUPS = u32 count, padding, then `count` SID_AND_ATTRIBUTES in `groups`.
    unsafe {
        let count = *groups.as_ptr().cast::<u32>() as usize;
        let first = groups
            .as_ptr()
            .cast::<u8>()
            .add(std::mem::size_of::<usize>())
            .cast::<SidAndAttributes>();
        for index in 0..count.min(4096) {
            if EqualSid((*first.add(index)).sid, sid.raw()) != 0 {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn wide_text(text: *const u16) -> String {
    let mut len = 0usize;
    // SAFETY: callers pass a NUL-terminated wide string from a Win32 conversion.
    unsafe {
        while *text.add(len) != 0 && len < 64 * 1024 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    }
}

fn sid_text(sid: Raw) -> Option<String> {
    let mut text = std::ptr::null_mut();
    // SAFETY: `sid` is a valid SID; the string is LocalFree'd by `Local`.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
        return None;
    }
    let owned = Local(text.cast());
    let value = wide_text(text);
    drop(owned);
    Some(value)
}

/// The SID of the user this process runs as.
pub(super) fn user_sid_text() -> Result<String, WeftonError> {
    let user = own_token_info(TOKEN_USER_CLASS)?;
    // SAFETY: TOKEN_USER starts with the user SID pointer, which lives in `user`.
    sid_text(unsafe { (*user.as_ptr().cast::<SidAndAttributes>()).sid })
        .ok_or_else(|| refused("red_list_agent_token_unavailable", None))
}

#[cfg(test)]
pub(super) fn own_user_sid() -> String {
    user_sid_text().expect("own user SID")
}

/// The ledger folder's exact DACL: protected, full control for this user and SYSTEM only.
fn ledger_sddl(user: &str) -> String {
    format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)")
}

fn descriptor_from_sddl(sddl: &str) -> Option<Local> {
    let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut sd = std::ptr::null_mut();
    // SAFETY: `text` is NUL-terminated; the descriptor is LocalFree'd by `Local`.
    (unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } != 0
        && !sd.is_null())
    .then(|| Local(sd))
}

/// Creates the ledger folder with its owner-only DACL already in place (no window in which
/// it exists with another DACL). `Ok(false)` when something already exists at `path`.
pub(super) fn create_owner_only_dir(path: &Path) -> Result<bool, WeftonError> {
    let failed = || refused("red_list_ledger_unavailable", Some(path));
    let user = user_sid_text()?;
    let sd = descriptor_from_sddl(&ledger_sddl(&user)).ok_or_else(failed)?;
    let name = wide(path).ok_or_else(failed)?;
    let attributes = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        descriptor: sd.0,
        inherit: 0,
    };
    // SAFETY: `name` is NUL-terminated; the attributes and descriptor outlive the call.
    if unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } != 0 {
        return Ok(true);
    }
    // SAFETY: reads the calling thread's last-error value only.
    match unsafe { GetLastError() } {
        ERROR_ALREADY_EXISTS => Ok(false),
        _ => Err(failed()),
    }
}

fn sid_equals_text(sid: Raw, text: &str) -> bool {
    !sid.is_null() && sid_text(sid).is_some_and(|found| found.eq_ignore_ascii_case(text))
}

/// Checks that `path` is a real folder (no link of any kind) owned by this user whose DACL is
/// exactly the ledger DACL and that carries no label below medium; `Err(reason)` otherwise.
pub(super) fn verify_owner_only_dir(path: &Path) -> Result<(), &'static str> {
    let Opened::Found(handle) = open(path, READ_ACCESS) else {
        return Err("red_list_ledger_untrusted");
    };
    let found = identity(&handle).map_err(|_| "red_list_ledger_untrusted")?;
    if !found.directory || found.link {
        return Err("red_list_ledger_untrusted");
    }
    let user = user_sid_text().map_err(|_| "red_list_ledger_untrusted")?;
    let sd = descriptor(
        &handle,
        OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
    )
    .map_err(|_| "red_list_ledger_untrusted")?;
    let mut owner = std::ptr::null_mut();
    let mut defaulted = 0i32;
    // SAFETY: the descriptor is live; `owner` points into it.
    if unsafe { GetSecurityDescriptorOwner(sd.sd(), &mut owner, &mut defaulted) } == 0
        || !sid_equals_text(owner, &user)
    {
        return Err("red_list_ledger_untrusted");
    }
    let bits = control(&sd).map_err(|_| "red_list_ledger_untrusted")?;
    if bits & SE_DACL_PROTECTED == 0 || sd.dacl.is_null() {
        return Err("red_list_ledger_untrusted");
    }
    let list = aces(sd.dacl).map_err(|_| "red_list_ledger_untrusted")?;
    let expected = [user.as_str(), SYSTEM_SID];
    if list.len() != expected.len() {
        return Err("red_list_ledger_untrusted");
    }
    for ((ace, _), sid) in list.iter().zip(expected) {
        // SAFETY: GetAce returned a well-formed ACE; an allowed ACE has its SID at offset 8.
        let exact = unsafe {
            let header = &*ace.cast::<AceHeader>();
            header.kind == ACCESS_ALLOWED_ACE_TYPE
                && header.flags == FOLDER_FLAGS
                && *ace.cast::<u8>().add(4).cast::<u32>() == FILE_ALL_ACCESS
                && sid_equals_text(ace.cast::<u8>().add(8).cast(), sid)
        };
        if !exact {
            return Err("red_list_ledger_untrusted");
        }
    }
    let (mut present, mut sacl, mut sacl_defaulted) = (0i32, std::ptr::null_mut(), 0i32);
    // SAFETY: the descriptor is live; `sacl` points into it.
    if unsafe { GetSecurityDescriptorSacl(sd.sd(), &mut present, &mut sacl, &mut sacl_defaulted) }
        == 0
    {
        return Err("red_list_ledger_untrusted");
    }
    if present != 0 {
        for (ace, size) in aces(sacl).map_err(|_| "red_list_ledger_untrusted")? {
            // SAFETY: a mandatory label ACE is header, mask, then the label SID (S-1-16-<rid>),
            // whose single sub-authority sits 8 bytes into the SID.
            let low = unsafe {
                let header = &*ace.cast::<AceHeader>();
                header.kind == SYSTEM_MANDATORY_LABEL_ACE_TYPE
                    && size >= 20
                    && *ace.cast::<u8>().add(16).cast::<u32>() < MEDIUM_INTEGRITY_RID
            };
            if low {
                return Err("red_list_ledger_untrusted");
            }
        }
    }
    Ok(())
}

/// Makes the folder's directory entries durable (the ledger record names must survive a power
/// loss together with the entries they describe).
pub(super) fn flush_dir(path: &Path) -> Result<(), WeftonError> {
    let failed = || refused("red_list_ledger_unavailable", Some(path));
    let Opened::Found(handle) = open(path, GENERIC_WRITE) else {
        return Err(failed());
    };
    // SAFETY: the directory handle is open for writing.
    if unsafe { FlushFileBuffers(handle.0) } == 0 {
        return Err(failed());
    }
    Ok(())
}

/// Why an object's volume cannot carry deny entries: a network path, or a file system without
/// Windows access lists. Pure, so every case can be checked without such a volume.
pub(super) fn volume_refusal(final_path: &str, file_system: &str) -> Option<&'static str> {
    let upper = final_path.to_ascii_uppercase();
    if upper.starts_with(r"\\?\UNC\") || (upper.starts_with(r"\\") && !upper.starts_with(r"\\?\")) {
        return Some("red_list_network_path");
    }
    if !(file_system.eq_ignore_ascii_case("NTFS") || file_system.eq_ignore_ascii_case("ReFS")) {
        return Some("red_list_volume_unsupported");
    }
    None
}

/// `volume_refusal` for an open object.
pub(super) fn volume_check(handle: &Handle) -> Result<(), &'static str> {
    let path = final_path(handle).ok_or("red_list_volume_unsupported")?;
    let mut name = [0u16; 64];
    // SAFETY: `name` is writable for its stated length; every other output is optional.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle.0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    let end = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    let file_system = if ok != 0 {
        String::from_utf16_lossy(&name[..end])
    } else {
        String::new()
    };
    match volume_refusal(&path.to_string_lossy(), &file_system) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// Replaces the DACL of `path` (test fixtures); opens for WRITE_DAC only, so a fixture that
/// denies its owner READ_CONTROL can still be reset.
#[cfg(test)]
pub(super) fn set_dacl_sddl(path: &Path, sddl: &str) {
    let Opened::Found(handle) = open(path, WRITE_DAC) else {
        panic!("open {} for WRITE_DAC", path.display());
    };
    let sd = descriptor_from_sddl(sddl).expect("fixture SDDL");
    // SAFETY: the handle has WRITE_DAC; the descriptor is a valid self-relative SD.
    let ok = unsafe { SetKernelObjectSecurity(handle.0, DACL_SECURITY_INFORMATION, sd.0) };
    assert_ne!(ok, 0, "fixture DACL {sddl} on {}", path.display());
}
