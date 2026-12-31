use super::failure;
use std::ffi::c_void;
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

type Handle = *mut c_void;

#[repr(C)]
struct FileIdInfo {
    volume_serial: u64,
    file_id: [u8; 16],
}

#[repr(C)]
#[derive(Default)]
struct ByHandleInfo {
    attributes: u32,
    times: [u32; 6],
    volume_serial: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetFileInformationByHandle(handle: Handle, info: *mut ByHandleInfo) -> i32;
    fn GetFileInformationByHandleEx(
        handle: Handle,
        class: u32,
        info: *mut c_void,
        size: u32,
    ) -> i32;
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GetCurrentProcess() -> Handle;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetSecurityInfo(
        handle: Handle,
        object_type: u32,
        info: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
    fn SetSecurityInfo(
        handle: Handle,
        object_type: u32,
        info: u32,
        owner: *const c_void,
        group: *const c_void,
        dacl: *const c_void,
        sacl: *const c_void,
    ) -> u32;
    fn GetSecurityDescriptorControl(
        descriptor: *mut c_void,
        control: *mut u16,
        revision: *mut u32,
    ) -> i32;
    fn InitializeSecurityDescriptor(descriptor: *mut c_void, revision: u32) -> i32;
    fn SetSecurityDescriptorDacl(
        descriptor: *mut c_void,
        present: i32,
        dacl: *const c_void,
        defaulted: i32,
    ) -> i32;
    fn SetSecurityDescriptorControl(descriptor: *mut c_void, mask: u16, bits: u16) -> i32;
    fn SetKernelObjectSecurity(handle: Handle, info: u32, descriptor: *const c_void) -> i32;
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        buffer: *mut c_void,
        size: u32,
        needed: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(
        key: isize,
        subkey: *const u16,
        options: u32,
        access: u32,
        result: *mut isize,
    ) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

const SE_FILE_OBJECT: u32 = 1;
const SE_REGISTRY_KEY: u32 = 4;
const DACL_INFO: u32 = 0x4;
const LABEL_INFO: u32 = 0x10;
const PROTECTED_DACL_INFO: u32 = 0x8000_0000;
const UNPROTECTED_DACL_INFO: u32 = 0x2000_0000;
const SE_DACL_AUTO_INHERIT_REQ: u16 = 0x0100;
const SE_DACL_AUTO_INHERITED: u16 = 0x0400;
const SE_DACL_PROTECTED: u16 = 0x1000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const OPEN_EXISTING: u32 = 3;
const SHARE_ALL: u32 = 0x7;
const FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const ATTRIBUTE_DIRECTORY: u32 = 0x10;
const ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ID_INFO_CLASS: u32 = 18;
const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
const KEY_WOW64_64KEY: u32 = 0x0100;
const TOKEN_QUERY: u32 = 0x8;
const TOKEN_USER_CLASS: u32 = 1;
pub const INHERITED_ACE: u8 = 0x10;
pub const INHERIT_ONLY_ACE: u8 = 0x08;
const MANDATORY_LABEL_ACE: u8 = 0x11;
const SYSTEM_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawAce {
    pub ace_type: u8,
    pub flags: u8,
    pub mask: u32,
    pub sid: Vec<u8>,
    raw: Vec<u8>,
}

impl RawAce {
    pub fn new(ace_type: u8, flags: u8, mask: u32, sid: &[u8]) -> Self {
        let size = 8 + sid.len();
        let mut raw = Vec::with_capacity(size);
        raw.push(ace_type);
        raw.push(flags);
        raw.extend_from_slice(&(size as u16).to_le_bytes());
        raw.extend_from_slice(&mask.to_le_bytes());
        raw.extend_from_slice(sid);
        Self {
            ace_type,
            flags,
            mask,
            sid: sid.to_vec(),
            raw,
        }
    }

    pub fn explicit(&self) -> bool {
        self.flags & INHERITED_ACE == 0
    }
}

#[derive(Debug, Clone)]
pub struct Dacl {
    pub aces: Vec<RawAce>,
    pub control: u16,
    revision: u8,
}

impl Dacl {
    pub fn protected(&self) -> bool {
        self.control & SE_DACL_PROTECTED != 0
    }
}

enum Kind {
    File,
    Key,
}

pub struct Object {
    handle: Handle,
    kind: Kind,
    pub volume: u64,
    pub file_id: u128,
    pub is_dir: bool,
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: the handle / key was opened by this object and is closed once.
        unsafe {
            match self.kind {
                Kind::File => {
                    CloseHandle(self.handle);
                }
                Kind::Key => {
                    RegCloseKey(self.handle as isize);
                }
            }
        }
    }
}

impl Object {
    fn object_type(&self) -> u32 {
        match self.kind {
            Kind::File => SE_FILE_OBJECT,
            Kind::Key => SE_REGISTRY_KEY,
        }
    }
}

fn os_fail(subject: &str, code: u32) -> WeftonError {
    let mut error = failure(ErrorCode::IoError, "acl_os_call_failed", subject);
    error.details.insert(
        "osError".to_string(),
        wefton_foundation::core_error::JsonValue::String(code.to_string()),
    );
    error
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub fn open_file(path: &Path, write: bool) -> Result<Option<Object>, WeftonError> {
    let subject = path.to_string_lossy();
    let name = wide(&subject);
    let access =
        READ_CONTROL | FILE_READ_ATTRIBUTES | if write { WRITE_DAC | WRITE_OWNER } else { 0 };
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FLAG_BACKUP_SEMANTICS | FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle as isize == -1 {
        // SAFETY: no other call ran since CreateFileW failed.
        let code = unsafe { GetLastError() };
        return if code == 2 || code == 3 {
            Ok(None)
        } else {
            Err(os_fail(&subject, code))
        };
    }
    let mut object = Object {
        handle,
        kind: Kind::File,
        volume: 0,
        file_id: 0,
        is_dir: false,
    };
    let mut basic = ByHandleInfo::default();
    let mut id = FileIdInfo {
        volume_serial: 0,
        file_id: [0; 16],
    };
    // SAFETY: the handle is open; both out-pointers are valid for their sizes.
    let ok = unsafe {
        GetFileInformationByHandle(handle, &mut basic) != 0
            && GetFileInformationByHandleEx(
                handle,
                FILE_ID_INFO_CLASS,
                (&mut id as *mut FileIdInfo).cast(),
                std::mem::size_of::<FileIdInfo>() as u32,
            ) != 0
    };
    if !ok {
        // SAFETY: read right after the failing call.
        return Err(os_fail(&subject, unsafe { GetLastError() }));
    }
    if basic.attributes & ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(failure(ErrorCode::Forbidden, "acl_object_unsafe", &subject));
    }
    object.volume = id.volume_serial;
    object.file_id = u128::from_le_bytes(id.file_id);
    object.is_dir = basic.attributes & ATTRIBUTE_DIRECTORY != 0;
    Ok(Some(object))
}

pub fn open_key(subkey: &str, write: bool) -> Result<Option<Object>, WeftonError> {
    let name = wide(subkey);
    let access = READ_CONTROL | KEY_WOW64_64KEY | if write { WRITE_DAC } else { 0 };
    let mut key: isize = 0;
    // SAFETY: `name` is NUL-terminated; `key` is a valid out-pointer.
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, access, &mut key) };
    match status {
        0 => Ok(Some(Object {
            handle: key as Handle,
            kind: Kind::Key,
            volume: 0,
            file_id: 0,
            is_dir: true,
        })),
        2 | 3 => Ok(None),
        other => Err(os_fail(subject_key(subkey).as_str(), other as u32)),
    }
}

fn subject_key(subkey: &str) -> String {
    format!("HKCU\\{subkey}")
}

pub fn read_dacl(object: &Object, subject: &str) -> Result<Dacl, WeftonError> {
    let mut dacl: *mut c_void = std::ptr::null_mut();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: out-pointers are valid; the descriptor is freed below exactly once.
    let status = unsafe {
        GetSecurityInfo(
            object.handle,
            object.object_type(),
            DACL_INFO,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 || descriptor.is_null() {
        return Err(os_fail(subject, status));
    }
    let mut control = 0u16;
    let mut revision = 0u32;
    // SAFETY: the descriptor came from GetSecurityInfo and is live until LocalFree.
    let parsed = unsafe {
        let ok = GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) != 0;
        let aces = if dacl.is_null() {
            Some((2, Vec::new()))
        } else {
            parse_acl(dacl)
        };
        LocalFree(descriptor);
        ok.then_some(aces).flatten()
    };
    let (revision, aces) = parsed.ok_or_else(|| os_fail(subject, 13))?;
    Ok(Dacl {
        aces,
        control,
        revision,
    })
}

unsafe fn parse_acl(acl: *const c_void) -> Option<(u8, Vec<RawAce>)> {
    // SAFETY: the ACL header is 8 bytes; AclSize bounds every read below.
    let header = unsafe { std::slice::from_raw_parts(acl.cast::<u8>(), 8) };
    let size = usize::from(u16::from_le_bytes([header[2], header[3]]));
    let count = usize::from(u16::from_le_bytes([header[4], header[5]]));
    if size < 8 {
        return None;
    }
    // SAFETY: AclSize covers the whole ACL buffer.
    let bytes = unsafe { std::slice::from_raw_parts(acl.cast::<u8>(), size) };
    let mut aces = Vec::with_capacity(count);
    let mut at = 8;
    for _ in 0..count {
        let head = bytes.get(at..at + 4)?;
        let ace_size = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let raw = bytes.get(at..at + ace_size)?;
        if ace_size < 12 {
            return None;
        }
        let ace_type = raw[0];
        let mask = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let sid_at = match ace_type {
            5..=8 | 11 | 12 | 15 | 16 => {
                let object_flags = u32::from_le_bytes(raw.get(8..12)?.try_into().ok()?);
                12 + 16 * (object_flags & 3).count_ones() as usize
            }
            _ => 8,
        };
        let count_byte = *raw.get(sid_at + 1)?;
        let sid_len = 8 + 4 * usize::from(count_byte);
        let sid = raw.get(sid_at..sid_at + sid_len)?.to_vec();
        aces.push(RawAce {
            ace_type,
            flags: raw[1],
            mask,
            sid,
            raw: raw.to_vec(),
        });
        at += ace_size;
    }
    Some((header[0], aces))
}

fn build_acl(revision: u8, aces: &[RawAce]) -> Vec<u64> {
    let size = 8 + aces.iter().map(|a| a.raw.len()).sum::<usize>();
    let mut bytes = Vec::with_capacity(size);
    bytes.push(revision.max(2));
    bytes.push(0);
    bytes.extend_from_slice(&(size as u16).to_le_bytes());
    bytes.extend_from_slice(&(aces.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&[0, 0]);
    for ace in aces {
        bytes.extend_from_slice(&ace.raw);
    }
    let mut words = vec![0u64; size.div_ceil(8)];
    for (i, b) in bytes.iter().enumerate() {
        words[i / 8] |= u64::from(*b) << (8 * (i % 8));
    }
    words
}

pub fn write_dacl(
    object: &Object,
    subject: &str,
    aces: &[RawAce],
    original: &Dacl,
    propagate: bool,
) -> Result<(), WeftonError> {
    if propagate {
        let explicit: Vec<RawAce> = aces.iter().filter(|a| a.explicit()).cloned().collect();
        let acl = build_acl(original.revision, &explicit);
        let protection = if original.protected() {
            PROTECTED_DACL_INFO
        } else {
            UNPROTECTED_DACL_INFO
        };
        // SAFETY: the ACL buffer is live and well formed for the call.
        let status = unsafe {
            SetSecurityInfo(
                object.handle,
                object.object_type(),
                DACL_INFO | protection,
                std::ptr::null(),
                std::ptr::null(),
                acl.as_ptr().cast(),
                std::ptr::null(),
            )
        };
        return if status == 0 {
            Ok(())
        } else {
            Err(os_fail(subject, status))
        };
    }
    let acl = build_acl(original.revision, aces);
    let mut descriptor = [0u64; 8];
    let sd = descriptor.as_mut_ptr().cast::<c_void>();
    // The kernel clears AUTO_INHERITED unless the write also requests it.
    let mut bits = original.control & (SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED);
    if bits & SE_DACL_AUTO_INHERITED != 0 {
        bits |= SE_DACL_AUTO_INHERIT_REQ;
    }
    // SAFETY: the descriptor buffer (64 bytes) exceeds SECURITY_DESCRIPTOR; the ACL outlives the call.
    let ok = unsafe {
        InitializeSecurityDescriptor(sd, 1) != 0
            && SetSecurityDescriptorDacl(sd, 1, acl.as_ptr().cast(), 0) != 0
            && SetSecurityDescriptorControl(
                sd,
                SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED | SE_DACL_AUTO_INHERIT_REQ,
                bits,
            ) != 0
            && SetKernelObjectSecurity(object.handle, DACL_INFO, sd) != 0
    };
    if ok {
        Ok(())
    } else {
        // SAFETY: read right after the failing call.
        Err(os_fail(subject, unsafe { GetLastError() }))
    }
}

pub fn protect_owner_system(
    object: &Object,
    subject: &str,
    keep: &[RawAce],
) -> Result<(), WeftonError> {
    let user = current_user_sid()?;
    let mut aces = vec![
        RawAce::new(0, 0x3, 0x001f_01ff, &user),
        RawAce::new(0, 0x3, 0x001f_01ff, &SYSTEM_SID),
    ];
    aces.extend(
        keep.iter()
            .filter(|a| a.explicit() && a.sid != user && a.sid != SYSTEM_SID)
            .cloned(),
    );
    aces.sort_by_key(|a| u8::from(a.ace_type != 1));
    let acl = build_acl(2, &aces);
    // SAFETY: the ACL buffer is live and well formed for the call.
    let status = unsafe {
        SetSecurityInfo(
            object.handle,
            object.object_type(),
            DACL_INFO | PROTECTED_DACL_INFO,
            std::ptr::null(),
            std::ptr::null(),
            acl.as_ptr().cast(),
            std::ptr::null(),
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(os_fail(subject, status))
    }
}

pub type Label = (u32, u32, u8);

pub fn read_label(object: &Object, subject: &str) -> Result<Option<Label>, WeftonError> {
    let mut sacl: *mut c_void = std::ptr::null_mut();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: out-pointers are valid; the descriptor is freed below exactly once.
    let status = unsafe {
        GetSecurityInfo(
            object.handle,
            object.object_type(),
            LABEL_INFO,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sacl,
            &mut descriptor,
        )
    };
    if status != 0 || descriptor.is_null() {
        return Err(os_fail(subject, status));
    }
    // SAFETY: the SACL borrows the live descriptor until LocalFree.
    let parsed = unsafe {
        let aces = if sacl.is_null() {
            Some((2, Vec::new()))
        } else {
            parse_acl(sacl)
        };
        LocalFree(descriptor);
        aces
    };
    let (_, aces) = parsed.ok_or_else(|| os_fail(subject, 13))?;
    Ok(aces
        .iter()
        .find(|a| a.ace_type == MANDATORY_LABEL_ACE && a.sid.len() == 12 && a.sid[7] == 16)
        .map(|a| {
            let rid = u32::from_le_bytes([a.sid[8], a.sid[9], a.sid[10], a.sid[11]]);
            // Every flag bit but INHERITED_ACE: whether the label came from the parent is not
            // part of the label a row records or restores.
            (rid, a.mask, a.flags & !INHERITED_ACE)
        }))
}

pub fn write_label(
    object: &Object,
    subject: &str,
    label: Option<Label>,
) -> Result<(), WeftonError> {
    let aces: Vec<RawAce> = label
        .map(|(rid, mask, flags)| {
            let mut sid = vec![1u8, 1, 0, 0, 0, 0, 0, 16];
            sid.extend_from_slice(&rid.to_le_bytes());
            RawAce::new(MANDATORY_LABEL_ACE, flags, mask, &sid)
        })
        .into_iter()
        .collect();
    let acl = build_acl(2, &aces);
    // SAFETY: the SACL buffer is live and well formed for the call.
    let status = unsafe {
        SetSecurityInfo(
            object.handle,
            object.object_type(),
            LABEL_INFO,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            acl.as_ptr().cast(),
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(os_fail(subject, status))
    }
}

pub fn current_user_sid() -> Result<Vec<u8>, WeftonError> {
    let mut token: Handle = std::ptr::null_mut();
    // SAFETY: pseudo process handle; `token` is a valid out-pointer and closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        // SAFETY: read right after the failing call.
        return Err(os_fail("process token", unsafe { GetLastError() }));
    }
    let mut buffer = [0u64; 64];
    let mut needed = 0u32;
    // SAFETY: the buffer is 512 bytes, enough for TOKEN_USER and any SID; the token is closed once.
    let sid = unsafe {
        let ok = GetTokenInformation(
            token,
            TOKEN_USER_CLASS,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            &mut needed,
        ) != 0;
        CloseHandle(token);
        if ok {
            let sid_ptr = *(buffer.as_ptr().cast::<*const u8>());
            let count = usize::from(*sid_ptr.add(1));
            Some(std::slice::from_raw_parts(sid_ptr, 8 + 4 * count).to_vec())
        } else {
            None
        }
    };
    sid.ok_or_else(|| os_fail("process token", 0))
}

pub fn broad_sids() -> [Vec<u8>; 3] {
    [
        vec![1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 0x02, 0, 0],
        vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0],
        vec![1, 1, 0, 0, 0, 0, 0, 5, 12, 0, 0, 0],
    ]
}

pub fn rights_for(dacl: &Dacl, sids: &[Vec<u8>]) -> u32 {
    let map = |mask: u32| {
        let mut out = mask & 0x0fff_ffff;
        if mask & 0x8000_0000 != 0 {
            out |= 0x0012_0089;
        }
        if mask & 0x4000_0000 != 0 {
            out |= 0x0012_0116;
        }
        if mask & 0x2000_0000 != 0 {
            out |= 0x0012_00a0;
        }
        if mask & 0x1000_0000 != 0 {
            out |= 0x001f_01ff;
        }
        out
    };
    let mut allowed = 0u32;
    let mut denied = 0u32;
    for ace in dacl.aces.iter().filter(|a| a.flags & INHERIT_ONLY_ACE == 0) {
        if sids.contains(&ace.sid) {
            match ace.ace_type {
                0 => allowed |= map(ace.mask) & !denied,
                1 => denied |= map(ace.mask),
                _ => {}
            }
        }
    }
    allowed
}
