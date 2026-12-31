use super::{
    AceKind, AceRecord, AppliedGrant, CheckedHandle, ObjectIdentity, OwnerIdentity, OwnerState,
    RemoveResult, refusal, refusal_reason,
};
use std::path::Path;
#[path = "win_space_acl_handles.rs"]
#[allow(unsafe_code)]
pub(super) mod handles;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[cfg(test)]
std::thread_local! {
    pub(super) static DESCENDANT_OBSERVER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn win_io(_: impl std::fmt::Debug) -> WeftonError {
    refusal(
        ErrorCode::IoError,
        "io_error",
        "windows filesystem call failed",
    )
}

#[cfg(target_os = "windows")]
pub(crate) fn grant_storage_shapes(mask: u32, inherit_flags: u32, is_dir: bool) -> Vec<(u32, u32)> {
    if is_dir && inherit_flags != 0 {
        vec![
            (descendant_mask(mask), inherit_flags | 0x08),
            (map_generic_to_file(mask), 0),
        ]
    } else {
        vec![(map_generic_to_file(mask), inherit_flags)]
    }
}

fn descendant_mask(mask: u32) -> u32 {
    if mask & 0x8000_0020 == 0x8000_0020 {
        mask & !0x20
    } else {
        mask
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn map_generic_to_file(mask: u32) -> u32 {
    use windows::Win32::Security::{GENERIC_MAPPING, MapGenericMask};
    use windows::Win32::Storage::FileSystem::{
        FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    };
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ.0,
        GenericWrite: FILE_GENERIC_WRITE.0,
        GenericExecute: FILE_GENERIC_EXECUTE.0,
        GenericAll: FILE_ALL_ACCESS.0,
    };
    let mut mapped = mask;
    // SAFETY: `mapped` and `mapping` are live stack values; the call only reads them.
    unsafe {
        MapGenericMask(&mut mapped as *mut u32, &mapping as *const GENERIC_MAPPING);
    }
    mapped
}

#[cfg(target_os = "windows")]
/// Walk everything below `root` and prove the space's entries there: with `expect_hold` every
/// descendant carries exactly the inherited grant, without it no descendant carries any entry of
/// the space. One exception keeps privacy intact instead of failing: a descendant the product made
/// owner-only (see [`owner_private`]) is not part of the space, so it and everything below it must
/// carry no entry of the space at all.
fn check_descendants(
    root: &CheckedHandle,
    sid: &[u8],
    mask: u32,
    expect_hold: bool,
) -> Result<(), ()> {
    struct Walk<'a> {
        sid: &'a [u8],
        mask: u32,
        user: Option<Vec<u8>>,
        deadline: std::time::Instant,
        budget: usize,
    }
    impl Walk<'_> {
        fn verify(
            &mut self,
            dir: &CheckedHandle,
            depth: usize,
            expect_hold: bool,
        ) -> Result<(), ()> {
            if depth >= 256 {
                return Err(());
            }
            let entries = handles::entries(dir, &mut self.budget, self.deadline).map_err(|_| ())?;
            for entry in entries {
                if std::time::Instant::now() >= self.deadline {
                    return Err(());
                }
                let handle =
                    handles::open_child(dir, &entry, handles::ACL_READ | 1, 1, 0, std::ptr::null())
                        .map_err(|_| ())?;
                let (aces, rights) = with_dacl(&handle, |dacl| {
                    let rights = if expect_hold {
                        effective_rights(dacl, self.sid)?
                    } else {
                        0
                    };
                    Ok((read_aces(dacl)?, rights))
                })
                .map_err(|_| ())?;
                let mut own = aces
                    .iter()
                    .filter(|a| a.sid == self.sid)
                    .map(|a| (a.kind == AceKind::Allow, a.mask, a.flags))
                    .collect::<Vec<_>>();
                own.sort_unstable();
                let mut hold_below = expect_hold;
                if expect_hold {
                    if own.is_empty() && self.owner_private(&handle, &aces)? {
                        hold_below = false;
                    } else {
                        let is_dir = handle.identity().is_dir;
                        let mut expected =
                            grant_storage_shapes(self.mask, if is_dir { 3 } else { 0 }, is_dir)
                                .into_iter()
                                .map(|(mask, flags)| (true, mask, flags | 0x10))
                                .collect::<Vec<_>>();
                        expected.sort_unstable();
                        if own != expected || rights != map_generic_to_file(self.mask) {
                            return Err(());
                        }
                    }
                } else if !own.is_empty() {
                    return Err(());
                }
                if handle.identity().is_dir {
                    self.verify(&handle, depth + 1, hold_below)?;
                }
            }
            Ok(())
        }

        fn owner_private(
            &mut self,
            handle: &CheckedHandle,
            aces: &[AceRecord],
        ) -> Result<bool, ()> {
            if self.user.is_none() {
                self.user = Some(super::store::current_user_sid().map_err(|_| ())?);
            }
            let user = self.user.as_deref().ok_or(())?;
            owner_private(handle, aces, user).map_err(|_| ())
        }
    }
    Walk {
        sid,
        mask,
        user: None,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(3),
        budget: 32_768,
    }
    .verify(root, 0, expect_hold)
}

/// The owner-only ACL the product writes for private files and folders: a protected DACL whose one
/// entry allows full access to `user`, who also owns the object. Such an entry never inherits a
/// space grant, and a space must not be given one: it may hold secrets.
#[allow(unsafe_code)]
fn owner_private(
    handle: &CheckedHandle,
    aces: &[AceRecord],
    user: &[u8],
) -> Result<bool, WeftonError> {
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetLengthSid, GetSecurityDescriptorControl,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    };
    const GENERIC_ALL: u32 = 0x1000_0000;
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const OBJECT_AND_CONTAINER_INHERIT: u32 = 0x03;
    let [only] = aces else {
        return Ok(false);
    };
    if only.kind != AceKind::Allow
        || only.flags & !OBJECT_AND_CONTAINER_INHERIT != 0
        || !matches!(only.mask, GENERIC_ALL | FILE_ALL_ACCESS)
        || only.sid != user
    {
        return Ok(false);
    }
    let mut owner = PSID(std::ptr::null_mut());
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: the owner SID borrows the descriptor, which is freed once after the last read.
    unsafe {
        if GetSecurityInfo(
            handle.handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        ) != ERROR_SUCCESS
            || descriptor.0.is_null()
        {
            return Err(refusal(
                ErrorCode::IoError,
                "dacls_unreadable",
                "the object security could not be read",
            ));
        }
        let mut control = 0u16;
        let mut revision = 0u32;
        let protected = GetSecurityDescriptorControl(descriptor, &mut control, &mut revision)
            .is_ok()
            && control & SE_DACL_PROTECTED.0 == SE_DACL_PROTECTED.0;
        let owned = !owner.0.is_null() && {
            let len = GetLengthSid(owner) as usize;
            std::slice::from_raw_parts(owner.0.cast::<u8>(), len) == user
        };
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        Ok(protected && owned)
    }
}

#[cfg(target_os = "windows")]
pub fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_open_no_follow(path: &Path) -> Result<CheckedHandle, WeftonError> {
    open_no_follow_with(path, handles::ACL_WRITE | 1)
}

#[allow(unsafe_code)]
pub(super) fn open_no_follow_with(path: &Path, access: u32) -> Result<CheckedHandle, WeftonError> {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::core::PCWSTR;
    let w = wide(path);
    // SAFETY: the NUL-terminated path stays live for the call.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|e| {
        use windows::core::HRESULT;
        if e.code() == HRESULT::from_win32(2) || e.code() == HRESULT::from_win32(3) {
            refusal(ErrorCode::NotFound, "absent", "object is absent")
        } else {
            win_io(e)
        }
    })?;
    checked_handle(handle)
}

#[allow(unsafe_code)]
pub(super) fn checked_handle(
    handle: windows::Win32::Foundation::HANDLE,
) -> Result<CheckedHandle, WeftonError> {
    let identity = read_identity(handle).inspect_err(|_| {
        // SAFETY: the handle was just opened and is owned exactly once here.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
    })?;
    if identity.reparse || (!identity.is_dir && identity.links != 1) {
        // SAFETY: the handle was just opened and is owned exactly once here.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        return Err(refusal(
            ErrorCode::Forbidden,
            "reparse_refused",
            "leaf is a link or reparse point",
        ));
    }
    Ok(CheckedHandle {
        handle,
        identity: ObjectIdentity {
            volume_serial: identity.volume,
            file_id: identity.index,
            is_dir: identity.is_dir,
        },
    })
}

#[cfg(target_os = "windows")]
pub struct RawIdentity {
    volume: u64,
    index: u128,
    is_dir: bool,
    reparse: bool,
    links: u32,
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn read_identity(
    handle: windows::Win32::Foundation::HANDLE,
) -> Result<RawIdentity, WeftonError> {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ID_INFO, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };
    let mut basic = std::mem::MaybeUninit::uninit();
    // SAFETY: the handle is live and `basic` is a valid out-pointer.
    unsafe { GetFileInformationByHandle(handle, basic.as_mut_ptr()) }.map_err(win_io)?;
    // SAFETY: the call succeeded, so `basic` is initialized.
    let basic = unsafe { basic.assume_init() };
    let mut id = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
    let id_len = u32::try_from(std::mem::size_of::<FILE_ID_INFO>()).unwrap_or(u32::MAX);
    // SAFETY: the handle is live and `id` is a valid out-pointer of `id_len` bytes.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            id.as_mut_ptr() as *mut std::ffi::c_void,
            id_len,
        )
    }
    .map_err(|_| {
        refusal(
            ErrorCode::Unsupported,
            "enforcement_unavailable",
            "this root cannot provide enforcement; no overbroad parent is blessed",
        )
    })?;
    // SAFETY: the call succeeded, so `id` is initialized.
    let id = unsafe { id.assume_init() };
    Ok(RawIdentity {
        volume: id.VolumeSerialNumber,
        index: u128::from_le_bytes(id.FileId.Identifier),
        is_dir: basic.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        reparse: basic.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
        links: basic.nNumberOfLinks,
    })
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_check_spelling(path: &Path, canon: &Path) -> Result<(), WeftonError> {
    if normalize_spelling(&path.to_string_lossy()) == normalize_spelling(&canon.to_string_lossy()) {
        return Ok(());
    }
    Err(refusal(
        ErrorCode::Forbidden,
        "alias_substitution_refused",
        "path spelling does not match the canonical object spelling",
    ))
}

#[cfg(target_os = "windows")]
pub fn normalize_spelling(text: &str) -> String {
    let mut s = text.replace('/', "\\");
    for head in ["\\\\?\\UNC\\", "\\\\?\\", "\\\\.\\"] {
        if let Some(rest) = s.get(head.len()..).filter(|_| {
            s.len() >= head.len()
                && s.as_bytes()[..head.len()].eq_ignore_ascii_case(head.as_bytes())
        }) {
            s = if head == "\\\\?\\UNC\\" {
                format!("\\\\{rest}")
            } else {
                rest.to_string()
            };
            break;
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    let mut out = String::new();
    if s.starts_with("\\\\") {
        out.push_str("\\\\");
    }
    out.push_str(&parts.join("\\").to_uppercase());
    out
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_enforcement_available(handle: &CheckedHandle) -> Result<bool, WeftonError> {
    super::store::verify_local_volume(handle).map(|()| true)
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_sid_valid(sid: &[u8]) -> bool {
    use windows::Win32::Security::{IsValidSid, PSID};
    // SAFETY: the slice is live and length-checked by the caller.
    unsafe { IsValidSid(PSID(sid.as_ptr() as *mut std::ffi::c_void)) }.as_bool()
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn with_dacl<R>(
    handle: &CheckedHandle,
    body: impl FnOnce(*mut windows::Win32::Security::ACL) -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: returned pointers borrow the descriptor until LocalFree.
    let outcome = unsafe {
        if GetSecurityInfo(
            handle.handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        ) != ERROR_SUCCESS
            || descriptor.0.is_null()
            || dacl.is_null()
        {
            Err(refusal(
                ErrorCode::IoError,
                "dacls_unreadable",
                "the object DACL could not be read",
            ))
        } else {
            body(dacl)
        }
    };
    // SAFETY: the descriptor came from GetSecurityInfo exactly once.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    outcome
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn ace_bytes(ace: *mut std::ffi::c_void) -> Result<(u8, u32, u32, Vec<u8>), WeftonError> {
    use windows::Win32::Security::ACE_HEADER;
    // SAFETY: the ACE pointer comes from GetAce on a live DACL; AceSize is bounds-checked below before any SID read.
    unsafe {
        if ace.is_null() {
            return Err(refusal(
                ErrorCode::IoError,
                "dacls_unreadable",
                "the object DACL could not be read",
            ));
        }
        let header = &*ace.cast::<ACE_HEADER>();
        let size = usize::from(header.AceSize);
        if size < 12 {
            return Err(refusal(
                ErrorCode::IoError,
                "dacls_unreadable",
                "the object DACL could not be read",
            ));
        }
        let raw = std::slice::from_raw_parts(ace.cast::<u8>(), size);
        let mask = u32::from_le_bytes(raw[4..8].try_into().map_err(|_| {
            refusal(
                ErrorCode::IoError,
                "dacls_unreadable",
                "the object DACL could not be read",
            )
        })?);
        let sid_offset = match header.AceType {
            5..=8 | 11 | 12 | 15 | 16 => {
                let flags = u32::from_le_bytes(raw[8..12].try_into().map_err(win_io)?);
                12 + 16 * (flags & 3).count_ones() as usize
            }
            0..=3 | 9 | 10 | 13 | 14 | 17..=21 => 8,
            _ => return Err(win_io("unsupported ACE layout")),
        };
        let sid_prefix = raw
            .get(sid_offset..sid_offset + 2)
            .ok_or_else(|| win_io("missing ACE SID"))?;
        let sid_len = 8 + usize::from(sid_prefix[1]) * 4;
        if raw.len() < sid_offset + sid_len || sid_prefix[0] != 1 || sid_len > 68 {
            return Err(refusal(
                ErrorCode::IoError,
                "dacls_unreadable",
                "the object DACL could not be read",
            ));
        }
        Ok((
            header.AceType,
            u32::from(header.AceFlags),
            mask,
            raw[sid_offset..sid_offset + sid_len].to_vec(),
        ))
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_read_aces(handle: &CheckedHandle) -> Result<Vec<AceRecord>, WeftonError> {
    with_dacl(handle, read_aces)
}

#[allow(unsafe_code)]
fn read_aces(dacl: *mut windows::Win32::Security::ACL) -> Result<Vec<AceRecord>, WeftonError> {
    // SAFETY: delegated to `ace_bytes` under the descriptor lifetime.
    unsafe {
        let count = (*dacl).AceCount as usize;
        let mut out = Vec::with_capacity(count);
        for index in 0..count {
            let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
            windows::Win32::Security::GetAce(dacl, index as u32, &mut ace).map_err(win_io)?;
            let (ty, flags, mask, sid) = ace_bytes(ace)?;
            out.push(AceRecord {
                kind: match ty {
                    0 => AceKind::Allow,
                    1 => AceKind::Deny,
                    other => AceKind::Other(other),
                },
                flags,
                mask,
                sid,
            });
        }
        Ok(out)
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_apply_ace(
    handle: &CheckedHandle,
    grant: &AppliedGrant,
    sid: &[u8],
) -> Result<(), WeftonError> {
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::ACL;
    use windows::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SetEntriesInAclW,
        SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::{ACE_FLAGS, DACL_SECURITY_INFORMATION};
    use windows::core::PWSTR;
    with_dacl(handle, |old| {
        // SAFETY: SID, entry and old DACL stay live; the new DACL is freed once.
        unsafe {
            let trustee = TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: PWSTR(sid.as_ptr() as *mut u16),
            };
            let entry = |mask, inherit_flags| EXPLICIT_ACCESS_W {
                grfAccessPermissions: mask,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: ACE_FLAGS(inherit_flags),
                Trustee: trustee,
            };
            let entries = if grant.inherit_flags != 0 && grant.mask != descendant_mask(grant.mask) {
                grant_storage_shapes(grant.mask, grant.inherit_flags, true)
                    .into_iter()
                    .map(|(mask, flags)| entry(mask, flags))
                    .collect::<Vec<_>>()
            } else {
                vec![entry(grant.mask, grant.inherit_flags)]
            };
            let mut fresh: *mut ACL = std::ptr::null_mut();
            if SetEntriesInAclW(Some(&entries), Some(old as *const ACL), &mut fresh)
                != ERROR_SUCCESS
                || fresh.is_null()
            {
                return Err(refusal(
                    ErrorCode::IoError,
                    "grant_failed",
                    "the space ACE could not be merged",
                ));
            }
            let status = SetSecurityInfo(
                handle.handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(fresh as *const ACL),
                None,
            );
            let _ = LocalFree(Some(HLOCAL(fresh.cast::<std::ffi::c_void>())));
            if status != ERROR_SUCCESS {
                return Err(refusal(
                    ErrorCode::IoError,
                    "grant_failed",
                    "the space ACE could not be applied",
                ));
            }
            Ok(())
        }
    })?;
    #[cfg(test)]
    DESCENDANT_OBSERVER.with(|hook| {
        if let Some(observer) = hook.take() {
            observer();
        }
    });
    let after = platform_read_aces(handle)?;
    const INHERITED_ACE: u32 = 0x10;
    let mut stored: Vec<(u32, u32)> = after
        .iter()
        .filter(|a| a.kind == AceKind::Allow && a.sid == sid && a.flags & INHERITED_ACE == 0)
        .map(|a| (a.mask, a.flags))
        .collect();
    stored.sort_unstable();
    let mut expected =
        grant_storage_shapes(grant.mask, grant.inherit_flags, handle.identity().is_dir);
    expected.sort_unstable();
    if stored != expected
        || effective_rights_handle(handle, sid)? != map_generic_to_file(grant.mask)
    {
        return Err(refusal(
            ErrorCode::IoError,
            "grant_failed",
            "the applied ACE did not verify",
        ));
    }
    if handle.identity().is_dir && grant.inherit_flags != 0 {
        check_descendants(handle, sid, descendant_mask(grant.mask), true).map_err(|_| {
            refusal(
                ErrorCode::IoError,
                "grant_failed",
                "the applied ACE did not verify",
            )
        })?;
    }
    Ok(())
}

pub(super) fn open_for_cleanup(
    data_root: &Path,
    root: &handles::PinnedPath,
    path: &Path,
    expected: &ObjectIdentity,
) -> Result<Option<handles::PinnedPath>, &'static str> {
    let relative = super::grant_relative(data_root, path).map_err(|_| "scope_denied")?;
    let found = handles::PinnedPath::relative(&root.leaf, &relative, handles::ACL_WRITE | 1);
    match found {
        Ok(h) if h.leaf.identity() == *expected => {
            platform_check_spelling(
                path,
                &handles::final_path(&h.leaf).map_err(|_| "scope_denied")?,
            )
            .map_err(|_| "scope_denied")?;
            Ok(Some(h))
        }
        Ok(_) => prove_absent(root.parents.first().unwrap_or(&root.leaf), expected),
        Err(e) if refusal_reason(&e).as_deref() == Some("absent") => {
            prove_absent(root.parents.first().unwrap_or(&root.leaf), expected)
        }
        Err(_) => Err("open_failed"),
    }
}

#[cfg(test)]
pub(super) fn platform_remove_exact(
    data_root: &Path,
    path: &Path,
    expected: &ObjectIdentity,
    sid: &[u8],
    mask: u32,
    inherit: u32,
) -> RemoveResult {
    let Ok(root) = handles::PinnedPath::absolute(data_root, handles::ATTR) else {
        return RemoveResult::Failed("open_failed".to_string());
    };
    match open_for_cleanup(data_root, &root, path, expected) {
        Ok(Some(checked)) => remove_exact_handle(&checked.leaf, sid, mask, inherit),
        Ok(None) => RemoveResult::Absent,
        Err(reason) => RemoveResult::Failed(reason.to_string()),
    }
}

#[allow(unsafe_code)]
pub(super) fn remove_exact_handle(
    handle: &CheckedHandle,
    sid: &[u8],
    mask: u32,
    inherit: u32,
) -> RemoveResult {
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, DeleteAce, GetAce, PSECURITY_DESCRIPTOR,
    };
    let expected = handle.identity();
    // SAFETY: descriptor-owned pointers are freed exactly once below.
    unsafe {
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        if GetSecurityInfo(
            handle.handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        ) != ERROR_SUCCESS
            || descriptor.0.is_null()
            || dacl.is_null()
        {
            return RemoveResult::Failed("dacls_unreadable".to_string());
        }
        let outcome = (|| {
            let mut shapes = grant_storage_shapes(mask, inherit, expected.is_dir);
            let count = (*dacl).AceCount as usize;
            let mut hits = Vec::new();
            for index in 0..count {
                let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
                if GetAce(dacl, index as u32, &mut ace).is_err() || ace.is_null() {
                    return RemoveResult::Failed("dacls_unreadable".to_string());
                }
                let Ok((ty, flags, ace_mask, ace_sid)) = ace_bytes(ace) else {
                    return RemoveResult::Failed("dacls_unreadable".to_string());
                };
                if ace_sid == sid {
                    let Some(shape) = shapes
                        .iter()
                        .position(|&(m, f)| ty == 0 && m == ace_mask && f == flags)
                    else {
                        return RemoveResult::Failed("unexpected_sid_ace".to_string());
                    };
                    shapes.swap_remove(shape);
                    hits.push(index as u32);
                }
            }
            if hits.is_empty() {
                return RemoveResult::Absent;
            }
            for index in hits.iter().rev() {
                if DeleteAce(dacl, *index).is_err() {
                    return RemoveResult::Failed("removal_failed".to_string());
                }
            }
            if SetSecurityInfo(
                handle.handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl as *const ACL),
                None,
            ) != ERROR_SUCCESS
            {
                return RemoveResult::Failed("removal_failed".to_string());
            }
            RemoveResult::Removed(hits.len())
        })();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        let verified = match &outcome {
            RemoveResult::Removed(_) => match platform_read_aces(handle) {
                Ok(aces) if !aces.iter().any(|a| a.sid == sid) => outcome.clone(),
                _ => RemoveResult::Failed("removal_failed".to_string()),
            },
            other => other.clone(),
        };
        match verified {
            RemoveResult::Removed(_) | RemoveResult::Absent => {
                if expected.is_dir && inherit != 0 {
                    match check_descendants(handle, sid, mask, false) {
                        Ok(()) => verified,
                        Err(()) => RemoveResult::Failed("removal_failed".to_string()),
                    }
                } else {
                    verified
                }
            }
            other => other,
        }
    }
}

/// Whether the recorded object still exists on the volume that `volume` is on, found by
/// its object ID and never by path.
pub(super) fn identity_state(
    volume: &CheckedHandle,
    expected: &ObjectIdentity,
) -> handles::IdLookup {
    if volume.identity().volume_serial != expected.volume_serial {
        return handles::IdLookup::Unknown;
    }
    handles::lookup_id(volume, expected.file_id)
}

fn prove_absent(
    root: &CheckedHandle,
    expected: &ObjectIdentity,
) -> Result<Option<handles::PinnedPath>, &'static str> {
    if identity_state(root, expected) == handles::IdLookup::Absent {
        Ok(None)
    } else {
        Err("identity_unresolved")
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
/// Deletes a space's profile. A profile that is already gone counts as deleted, so every
/// cleanup that reaches this step can be repeated after a crash.
pub fn platform_delete_profile(profile: &str) -> Result<(), String> {
    if crate::win_mxc_os::delete_profile(profile)
        || crate::win_probe_os::ensure_appcontainer_profile_absent(profile)
    {
        Ok(())
    } else {
        Err("profile_cleanup_failed".to_string())
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_current_owner() -> Option<OwnerIdentity> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    // SAFETY: pseudo-handle needs no close; FILETIMEs are valid out-pointers.
    unsafe {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .ok()?;
        let both = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        if both == 0 {
            return None;
        }
        Some(OwnerIdentity {
            pid: std::process::id(),
            creation: both,
        })
    }
}

#[allow(unsafe_code)]
fn process_times(handle: windows::Win32::Foundation::HANDLE) -> Option<(u64, bool)> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetProcessTimes;
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: all time outputs and the process handle are valid.
    unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) }.ok()?;
    let creation = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    (creation != 0).then_some((
        creation,
        exit.dwHighDateTime == 0 && exit.dwLowDateTime == 0,
    ))
}

fn process_observation(pid: u32) -> Result<(u64, bool), OwnerState> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::core::HRESULT;
    // SAFETY: the successful process handle is released once, after the time query.
    #[allow(unsafe_code)]
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(|e| {
            if e.code() == HRESULT::from_win32(87) {
                OwnerState::Dead
            } else {
                OwnerState::Unknown
            }
        })?;
        let observed = process_times(handle).ok_or(OwnerState::Unknown);
        let _ = CloseHandle(handle);
        observed
    }
}

pub fn platform_process_creation(pid: u32) -> Option<u64> {
    process_observation(pid).ok().map(|(creation, _)| creation)
}

pub fn owner_state(owner: &OwnerIdentity) -> OwnerState {
    match process_observation(owner.pid) {
        Ok((creation, true)) if creation == owner.creation => OwnerState::Live,
        Ok(_) => OwnerState::Dead,
        Err(state) => state,
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn platform_effective_rights(path: &Path, sid: &[u8]) -> Result<u32, WeftonError> {
    effective_rights_handle(&platform_open_no_follow(path)?, sid)
}

#[allow(unsafe_code)]
fn effective_rights_handle(handle: &CheckedHandle, sid: &[u8]) -> Result<u32, WeftonError> {
    with_dacl(handle, |dacl| effective_rights(dacl, sid))
}

#[allow(unsafe_code)]
fn effective_rights(
    dacl: *mut windows::Win32::Security::ACL,
    sid: &[u8],
) -> Result<u32, WeftonError> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Security::Authorization::{
        GetEffectiveRightsFromAclW, NO_MULTIPLE_TRUSTEE, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::core::PWSTR;
    // SAFETY: DACL and the validated SID are borrowed from live buffers.
    unsafe {
        let trustee = TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.as_ptr() as *mut u16),
        };
        let mut rights = 0u32;
        let status = GetEffectiveRightsFromAclW(dacl, &trustee, &mut rights);
        if status != ERROR_SUCCESS {
            return Err(refusal(
                ErrorCode::IoError,
                "dacls_unreadable",
                "effective rights could not be read",
            ));
        }
        Ok(rights)
    }
}
