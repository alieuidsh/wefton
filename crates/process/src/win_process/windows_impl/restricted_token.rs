//! Native half of the restricted launch (spec 2.2-2.3): base-token refusal, CreateRestrictedToken,
//! default DACL and Low label, the restricted job checks and the read-back of the suspended child.

use super::super::restricted::{
    self, JOB_DIE_ON_UNHANDLED_EXCEPTION, JOB_UI_RESTRICTIONS, LOW_INTEGRITY_SID,
    RestrictedTokenPlan, TokenField,
};
use std::cell::Cell;
use std::ffi::c_void;
use wefton_foundation::core_error::WeftonError;
use windows::Win32::Foundation::HANDLE;

type RawHandle = *mut c_void;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
const DISABLE_MAX_PRIVILEGE: u32 = 0x1;
const SE_GROUP_INTEGRITY: u32 = 0x20;

const TOKEN_USER_CLASS: i32 = 1;
const TOKEN_DEFAULT_DACL_CLASS: i32 = 6;
const TOKEN_RESTRICTED_SIDS_CLASS: i32 = 11;
const TOKEN_ELEVATION_CLASS: i32 = 20;
const TOKEN_INTEGRITY_CLASS: i32 = 25;
const TOKEN_IS_APP_CONTAINER_CLASS: i32 = 29;
const MEDIUM_RID: u32 = 0x2000;
const LOW_RID: u32 = 0x1000;

const JOB_BASIC_ACCOUNTING: i32 = 1;
const JOB_BASIC_UI_RESTRICTIONS: i32 = 4;
const JOB_EXTENDED_LIMITS: i32 = 9;
const JOB_LIMIT_BREAKAWAY_OK: u32 = 0x0800;
const JOB_LIMIT_SILENT_BREAKAWAY_OK: u32 = 0x1000;
const JOB_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

#[repr(C)]
struct SidAndAttributes {
    sid: *mut c_void,
    attributes: u32,
}

#[repr(C)]
struct DefaultDacl {
    acl: *mut c_void,
}

#[allow(unsafe_code)]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
    fn GetTokenInformation(
        token: RawHandle,
        class: i32,
        info: *mut c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
    fn SetTokenInformation(token: RawHandle, class: i32, info: *const c_void, length: u32) -> i32;
    fn IsTokenRestricted(token: RawHandle) -> i32;
    fn CreateRestrictedToken(
        base: RawHandle,
        flags: u32,
        disable_count: u32,
        disable: *const SidAndAttributes,
        delete_count: u32,
        delete: *const c_void,
        restrict_count: u32,
        restrict: *const SidAndAttributes,
        token: *mut RawHandle,
    ) -> i32;
    fn CreateProcessAsUserW(
        token: RawHandle,
        application: *const u16,
        command_line: *mut u16,
        process_attributes: *const c_void,
        thread_attributes: *const c_void,
        inherit_handles: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u16,
        startup: *const c_void,
        information: *mut c_void,
    ) -> i32;
    fn ConvertStringSidToSidW(text: *const u16, sid: *mut *mut c_void) -> i32;
    fn ConvertSidToStringSidW(sid: *const c_void, text: *mut *mut u16) -> i32;
    fn GetLengthSid(sid: *const c_void) -> u32;
    fn GetSidSubAuthorityCount(sid: *const c_void) -> *const u8;
    fn GetSidSubAuthority(sid: *const c_void, index: u32) -> *const u32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
    fn GetSecurityDescriptorDacl(
        descriptor: *const c_void,
        present: *mut i32,
        acl: *mut *mut c_void,
        defaulted: *mut i32,
    ) -> i32;
    fn DuplicateToken(token: RawHandle, level: u32, duplicate: *mut RawHandle) -> i32;
    fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
        descriptor: *const c_void,
        revision: u32,
        info: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> i32;
    fn AccessCheck(
        descriptor: *const c_void,
        token: RawHandle,
        desired: u32,
        mapping: *const [u32; 4],
        privileges: *mut c_void,
        privileges_length: *mut u32,
        granted: *mut u32,
        status: *mut i32,
    ) -> i32;
    fn GetSecurityInfo(
        handle: *mut c_void,
        kind: i32,
        info: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
}

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
    fn GetCurrentProcess() -> RawHandle;
    fn QueryInformationJobObject(
        job: RawHandle,
        class: i32,
        info: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
    fn IsProcessInJob(process: RawHandle, job: RawHandle, result: *mut i32) -> i32;
}

/// An owned token handle, closed on every exit path.
pub(in crate::win_process) struct Token(pub(super) HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        super::close_raw(self.0);
    }
}

/// LocalAlloc'd memory from a Win32 conversion call, freed on drop.
struct Local(*mut c_void);

impl Drop for Local {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a Win32 call that documents LocalFree ownership.
            unsafe { LocalFree(self.0) };
        }
    }
}

fn native_error(reason: &str, message: &str) -> WeftonError {
    #[allow(unsafe_code)]
    // SAFETY: reads the calling thread's last-error value only.
    let code = unsafe { windows::Win32::Foundation::GetLastError() }.0;
    super::super::mapping::job_error(reason, message, Some(code))
}

#[allow(unsafe_code)]
fn sid_from_text(text: &str) -> Option<Local> {
    let wide = super::super::mapping::encode_wide_null(text);
    let mut sid = std::ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and outlives the call; the SID is LocalFree'd by `Local`.
    (unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) } != 0 && !sid.is_null())
        .then_some(Local(sid))
}

#[allow(unsafe_code)]
pub(super) fn sid_to_text(sid: *const c_void) -> Option<String> {
    let mut text = std::ptr::null_mut();
    // SAFETY: `sid` points at a valid SID owned by the caller; the string is LocalFree'd below.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
        return None;
    }
    let owned = Local(text.cast());
    let mut len = 0usize;
    // SAFETY: ConvertSidToStringSidW returns a NUL-terminated wide string.
    unsafe {
        while *text.add(len) != 0 && len < 256 {
            len += 1;
        }
        let value = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        drop(owned);
        Some(value)
    }
}

/// Fixed-size or variable token information, read into 8-byte aligned storage.
#[allow(unsafe_code)]
fn token_information(token: HANDLE, class: i32) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    // SAFETY: a null buffer with length 0 only asks for the size.
    unsafe { GetTokenInformation(token.0, class, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 || needed > 64 * 1024 {
        return None;
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `needed` bytes long and aligned for every token struct.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            class,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut needed,
        )
    };
    (ok != 0).then_some(buffer)
}

#[allow(unsafe_code)]
fn token_u32(token: HANDLE, class: i32) -> Option<u32> {
    let mut value = 0u32;
    let mut needed = 0u32;
    // SAFETY: `value` is stack storage of exactly the requested length.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            class,
            std::ptr::addr_of_mut!(value).cast(),
            4,
            &mut needed,
        )
    };
    (ok != 0).then_some(value)
}

/// The integrity rid (last sub-authority of the mandatory label SID).
#[allow(unsafe_code)]
fn integrity_rid(token: HANDLE) -> Option<u32> {
    let buffer = token_information(token, TOKEN_INTEGRITY_CLASS)?;
    // SAFETY: TOKEN_MANDATORY_LABEL starts with a SID_AND_ATTRIBUTES whose SID lives in `buffer`.
    unsafe {
        let label = &*buffer.as_ptr().cast::<SidAndAttributes>();
        let count = *GetSidSubAuthorityCount(label.sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(label.sid, u32::from(count) - 1))
    }
}

#[allow(unsafe_code)]
fn restricting_sids(token: HANDLE) -> Option<Vec<String>> {
    let buffer = token_information(token, TOKEN_RESTRICTED_SIDS_CLASS)?;
    // SAFETY: TOKEN_GROUPS = u32 count, padding, then `count` SID_AND_ATTRIBUTES in `buffer`.
    unsafe {
        let count = *buffer.as_ptr().cast::<u32>() as usize;
        if count > 64 {
            return None;
        }
        let groups = buffer
            .as_ptr()
            .cast::<u8>()
            .add(std::mem::size_of::<usize>())
            .cast::<SidAndAttributes>();
        (0..count)
            .map(|index| sid_to_text((*groups.add(index)).sid))
            .collect()
    }
}

/// Restricting SIDs of `pid`'s token. `Ok(None)`: gone, or access denied (not this user's, who
/// can read its own processes). `Err`: the OS error of any other failure.
#[allow(unsafe_code)]
pub(super) fn process_restricting_sids(pid: u32) -> Result<Option<Vec<String>>, i32> {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    const ACCESS_DENIED: i32 = 5;
    const INVALID_PARAMETER: i32 = 87;
    // SAFETY: a plain open by id; the handle is closed below on every path.
    let process = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(process) => process,
        Err(error) => {
            let raw = error.code().0 as u32;
            let code = if raw & 0xFFFF_0000 == 0x8007_0000 {
                (raw & 0xFFFF) as i32
            } else {
                raw as i32
            };
            return match code {
                ACCESS_DENIED | INVALID_PARAMETER => Ok(None),
                other => Err(other),
            };
        }
    };
    let mut raw = std::ptr::null_mut();
    // SAFETY: `process` is the live handle opened above.
    let opened = unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut raw) } != 0;
    let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    super::close_raw(process);
    if !opened {
        return if code == ACCESS_DENIED {
            Ok(None)
        } else {
            Err(code)
        };
    }
    let token = Token(HANDLE(raw));
    restricting_sids(token.0).map(Some).ok_or(0)
}

#[allow(unsafe_code)]
fn is_restricted(token: HANDLE) -> bool {
    // SAFETY: `token` is a live token handle with TOKEN_QUERY.
    unsafe { IsTokenRestricted(token.0) != 0 }
}

/// Refuses a base token that is elevated (`elevated_session`) or already inside a space
/// (restricted, AppContainer or below medium integrity: `caller_in_space`). Unreadable = refused.
pub(super) fn classify_base_token(token: HANDLE) -> Result<(), WeftonError> {
    let elevated =
        token_u32(token, TOKEN_ELEVATION_CLASS).ok_or_else(restricted::caller_in_space)?;
    if elevated != 0 {
        return Err(restricted::elevated_session());
    }
    classify_space_token(token)
}

/// Refuses a token that is inside an agent space: restricted, AppContainer or below medium
/// integrity (`caller_in_space`). Unreadable = refused. Elevation is not a space property.
fn classify_space_token(token: HANDLE) -> Result<(), WeftonError> {
    let container =
        token_u32(token, TOKEN_IS_APP_CONTAINER_CLASS).ok_or_else(restricted::caller_in_space)?;
    let rid = integrity_rid(token).ok_or_else(restricted::caller_in_space)?;
    if is_restricted(token) || container != 0 || rid < MEDIUM_RID {
        return Err(restricted::caller_in_space());
    }
    Ok(())
}

/// The command-entry check: this process must not run inside an agent space, whatever it
/// claims with `--actor` or its environment. A token that cannot be read counts as inside.
pub(crate) fn check_caller_outside_space() -> Result<(), WeftonError> {
    let token = open_own_token(TOKEN_QUERY).map_err(|_| restricted::caller_in_space())?;
    classify_space_token(token.0)
}

#[allow(unsafe_code)]
fn open_own_token(access: u32) -> Result<Token, WeftonError> {
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo handle needs no close; `token` is owned by the returned guard.
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) } == 0 {
        return Err(native_error(
            "token_create_failed",
            "the wefton process token could not be opened",
        ));
    }
    Ok(Token(HANDLE(token)))
}

/// The host process token check, run before any object of a launch exists.
pub(super) fn check_host_token() -> Result<(), WeftonError> {
    let token = open_own_token(TOKEN_QUERY)?;
    classify_base_token(token.0)
}

#[allow(unsafe_code)]
fn user_sid_text(token: HANDLE) -> Option<String> {
    let buffer = token_information(token, TOKEN_USER_CLASS)?;
    // SAFETY: TOKEN_USER is one SID_AND_ATTRIBUTES whose SID lives in `buffer`.
    let user = unsafe { &*buffer.as_ptr().cast::<SidAndAttributes>() };
    sid_to_text(user.sid)
}

/// The owner user SID of the wefton process (for the token default DACL and the desktop).
pub(in crate::win_process) fn host_user_sid() -> Result<String, WeftonError> {
    let token = open_own_token(TOKEN_QUERY)?;
    user_sid_text(token.0).ok_or_else(|| {
        native_error(
            "token_create_failed",
            "the wefton process user could not be read",
        )
    })
}

/// This logon session's SID (`S-1-5-5-x-y`) from the wefton process token (TokenLogonSid): the
/// one logon SID the logon-session station's template may name.
#[allow(unsafe_code)]
pub(super) fn host_logon_sid() -> Result<String, WeftonError> {
    const TOKEN_LOGON_SID_CLASS: i32 = 28;
    let token = open_own_token(TOKEN_QUERY)?;
    let unreadable = || {
        native_error(
            "token_create_failed",
            "the wefton logon session SID could not be read",
        )
    };
    let buffer = token_information(token.0, TOKEN_LOGON_SID_CLASS).ok_or_else(unreadable)?;
    // SAFETY: TOKEN_GROUPS = u32 count, padding, then `count` SID_AND_ATTRIBUTES in `buffer`.
    let sid = unsafe {
        if *buffer.as_ptr().cast::<u32>() != 1 {
            return Err(unreadable());
        }
        let group = buffer
            .as_ptr()
            .cast::<u8>()
            .add(std::mem::size_of::<usize>())
            .cast::<SidAndAttributes>();
        sid_to_text((*group).sid)
    };
    sid.filter(|sid| sid.starts_with("S-1-5-5-"))
        .ok_or_else(unreadable)
}

/// Name of this logon session's unnamed alternate window station, `Service-0x<high>-<low>$`
/// from the token's AuthenticationId (so revocation can OPEN it without ever creating it).
#[allow(unsafe_code)]
pub(in crate::win_process) fn logon_session_station_name() -> Result<String, WeftonError> {
    const TOKEN_STATISTICS_CLASS: i32 = 10;
    let token = open_own_token(TOKEN_QUERY)?;
    let statistics = token_information(token.0, TOKEN_STATISTICS_CLASS).ok_or_else(|| {
        native_error(
            "token_create_failed",
            "the wefton logon session could not be read",
        )
    })?;
    // TOKEN_STATISTICS: TokenId LUID (8 bytes), then AuthenticationId LUID {LowPart, HighPart}.
    // SAFETY: the buffer holds a whole TOKEN_STATISTICS (checked by token_information).
    let (low, high) = unsafe {
        let base = statistics.as_ptr().cast::<u32>();
        (*base.add(2), *base.add(3))
    };
    Ok(format!("Service-0x{high:x}-{low:x}$"))
}

#[allow(unsafe_code)]
fn security_descriptor(sddl: &str) -> Result<Local, WeftonError> {
    let wide = super::super::mapping::encode_wide_null(sddl);
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `wide` outlives the call; the descriptor is LocalFree'd by `Local`.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(native_error(
            "token_create_failed",
            "the restricted token default DACL could not be built",
        ));
    }
    Ok(Local(descriptor))
}

/// CreateRestrictedToken(base, DISABLE_MAX_PRIVILEGE, restricting = plan), no deny-only SIDs,
/// not write-restricted; default DACL owner + SYSTEM + A; integrity Low.
#[allow(unsafe_code)]
pub(super) fn create_restricted_token(plan: &RestrictedTokenPlan) -> Result<Token, WeftonError> {
    // Query-only first: a caller inside a space may not even get the duplicate rights below.
    check_host_token()?;
    let base = open_own_token(
        TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
    )?;
    classify_base_token(base.0)?;
    let owner = user_sid_text(base.0).ok_or_else(|| {
        native_error(
            "token_create_failed",
            "the wefton process user could not be read",
        )
    })?;
    let sids: Vec<Local> = plan
        .restricting_sids()
        .iter()
        .map(|text| sid_from_text(text))
        .collect::<Option<_>>()
        .ok_or_else(|| restricted::invalid_sid("agent"))?;
    let entries: Vec<SidAndAttributes> = sids
        .iter()
        .map(|sid| SidAndAttributes {
            sid: sid.0,
            attributes: 0,
        })
        .collect();
    let mut created = std::ptr::null_mut();
    // SAFETY: `entries` and the SIDs they point at outlive the call; the new token is owned below.
    if unsafe {
        CreateRestrictedToken(
            base.0.0,
            DISABLE_MAX_PRIVILEGE,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            entries.len() as u32,
            entries.as_ptr(),
            &mut created,
        )
    } == 0
    {
        return Err(native_error(
            "token_create_failed",
            "the restricted token could not be created",
        ));
    }
    let token = Token(HANDLE(created));
    let descriptor = security_descriptor(&format!(
        "D:(A;;GA;;;{owner})(A;;GA;;;SY)(A;;GA;;;{})",
        plan.agent_sid()
    ))?;
    let (mut present, mut defaulted, mut acl) = (0i32, 0i32, std::ptr::null_mut());
    // SAFETY: the descriptor is a valid self-relative SD owned by `descriptor`.
    if unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted) }
        == 0
        || present == 0
        || acl.is_null()
    {
        return Err(native_error(
            "token_create_failed",
            "the restricted token default DACL could not be read",
        ));
    }
    let dacl = DefaultDacl { acl };
    let low = sid_from_text(LOW_INTEGRITY_SID).ok_or_else(|| {
        native_error(
            "token_create_failed",
            "the low integrity SID could not be built",
        )
    })?;
    let label = SidAndAttributes {
        sid: low.0,
        attributes: SE_GROUP_INTEGRITY,
    };
    // SAFETY: `low` is a valid SID for the length query.
    let label_size =
        std::mem::size_of::<SidAndAttributes>() as u32 + unsafe { GetLengthSid(low.0) };
    for (class, data, size) in [
        (
            TOKEN_DEFAULT_DACL_CLASS,
            std::ptr::addr_of!(dacl).cast::<c_void>(),
            std::mem::size_of::<DefaultDacl>() as u32,
        ),
        (
            TOKEN_INTEGRITY_CLASS,
            std::ptr::addr_of!(label).cast::<c_void>(),
            label_size,
        ),
    ] {
        // SAFETY: every pointer refers to live storage of at least `size` bytes.
        if unsafe { SetTokenInformation(token.0.0, class, data, size) } == 0 {
            return Err(native_error(
                "token_create_failed",
                "the restricted token default DACL or integrity could not be set",
            ));
        }
    }
    Ok(token)
}

/// CreateProcessAsUserW with the restricted token and the fixed creation flags; inheritance is
/// limited to the explicit handle list in `startup`'s attribute list.
#[allow(unsafe_code)]
pub(super) fn create_process_as_user(
    token: &Token,
    program: *const u16,
    command_line: *mut u16,
    environment: *const c_void,
    directory: *const u16,
    startup: *const windows::Win32::System::Threading::STARTUPINFOW,
    information: &mut windows::Win32::System::Threading::PROCESS_INFORMATION,
) -> windows::core::Result<()> {
    // SAFETY: every pointer is owned by the caller and outlives the call.
    let created = unsafe {
        CreateProcessAsUserW(
            token.0.0,
            program,
            command_line,
            std::ptr::null(),
            std::ptr::null(),
            1,
            restricted::RESTRICTED_CREATION_FLAGS,
            environment,
            directory,
            startup.cast(),
            std::ptr::from_mut(information).cast(),
        )
    };
    if created == 0 {
        // SAFETY: reads the calling thread's last-error value only.
        let code = unsafe { windows::Win32::Foundation::GetLastError() }.0;
        return Err(windows::core::HRESULT::from_win32(code).into());
    }
    Ok(())
}

/// Preflight before any process exists: the restricted token itself is access-checked (normal
/// pass, restricting pass and mandatory label, exactly as the kernel will) with MAXIMUM_ALLOWED
/// against the tree's window station and desktop. The station must give exactly
/// STATION_AGENT_MASK (0x20062: less and the child dies at DLL init or PowerShell fails, measured; more
/// lets it change a station every tree of the logon shares), the desktop exactly its planned
/// 0xF01FF. Refuses `restricted_window_access_denied` (lower bound) or
/// `restricted_window_access_excess` (upper bound), naming the object, the step, the Win32 error
/// and the rights it got.
#[allow(unsafe_code)]
pub(super) fn preflight_window_access(
    token: &Token,
    station: *mut c_void,
    desktop: *mut c_void,
) -> Result<(), WeftonError> {
    use super::super::window_acl::{STATION_AGENT_MASK, UserObject};
    const SECURITY_IMPERSONATION: u32 = 2;
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    // Every refusal says which step failed, with the Win32 error and the descriptor checked.
    let detail = |mut error: WeftonError, step: &str, sddl: &str| {
        // SAFETY: reads the calling thread's last-error value only.
        let code = unsafe { windows::Win32::Foundation::GetLastError() }.0;
        for (key, value) in [
            ("step", step.to_string()),
            ("win32", code.to_string()),
            ("sddl", sddl.chars().take(600).collect()),
        ] {
            error.details.insert(
                key.to_string(),
                wefton_foundation::core_error::JsonValue::String(value),
            );
        }
        error
    };
    let refuse = |name: &'static str, step: &str, granted: u32, sddl: &str| {
        detail(
            restricted::restricted_window_access_denied(name, granted),
            step,
            sddl,
        )
    };
    let mut impersonation = std::ptr::null_mut();
    // SAFETY: duplicates the live restricted token; the copy is closed by `Token`.
    if unsafe { DuplicateToken(token.0.0, SECURITY_IMPERSONATION, &mut impersonation) } == 0 {
        return Err(refuse("station", "duplicate_token", 0, ""));
    }
    let impersonation = Token(HANDLE(impersonation));
    for (handle, object, exact, name) in [
        (station, UserObject::Station, STATION_AGENT_MASK, "station"),
        (
            desktop,
            UserObject::Desktop,
            UserObject::Desktop.full(),
            "desktop",
        ),
    ] {
        let (descriptor, sddl) =
            checkable_descriptor(handle).ok_or_else(|| refuse(name, "read_descriptor", 0, ""))?;
        let mapping = object.generic_mapping();
        let mut privileges = [0u64; 8];
        let mut privileges_length = std::mem::size_of_val(&privileges) as u32;
        let (mut granted, mut status) = (0u32, 0i32);
        // SAFETY: every pointer is valid storage for the call.
        let checked = unsafe {
            AccessCheck(
                descriptor.0,
                impersonation.0.0,
                MAXIMUM_ALLOWED,
                &mapping,
                privileges.as_mut_ptr().cast(),
                &mut privileges_length,
                &mut granted,
                &mut status,
            )
        };
        if checked == 0 {
            return Err(refuse(name, "access_check", 0, &sddl));
        }
        if status == 0 {
            granted = 0;
        }
        if granted & exact != exact {
            return Err(refuse(name, "denied", granted, &sddl));
        }
        if granted & !exact != 0 {
            return Err(detail(
                restricted::restricted_window_access_excess(name, granted, exact),
                "excess",
                &sddl,
            ));
        }
    }
    Ok(())
}

/// The object's owner + group + DACL + label as a self-relative descriptor AccessCheck accepts:
/// AccessCheck needs a group, and a station created from an SDDL without `G:` has none, so the
/// owner is used as the group (no ACE here names CREATOR GROUP, so the decision is unchanged).
#[allow(unsafe_code)]
fn checkable_descriptor(handle: *mut c_void) -> Option<(Local, String)> {
    const INFO: u32 = 0x1 | 0x2 | 0x4 | 0x10;
    let mut descriptor = std::ptr::null_mut();
    let none = std::ptr::null_mut();
    // SAFETY: `handle` is a live user object handle with READ_CONTROL; LocalFree'd by `Local`.
    if unsafe { GetSecurityInfo(handle, 7, INFO, none, none, none, none, &mut descriptor) } != 0 {
        return None;
    }
    let descriptor = Local(descriptor);
    let mut text = std::ptr::null_mut();
    // SAFETY: valid descriptor; the string is LocalFree'd by `Local`.
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            1,
            INFO,
            &mut text,
            std::ptr::null_mut(),
        )
    } == 0
        || text.is_null()
    {
        return None;
    }
    let owned = Local(text.cast());
    let mut len = 0usize;
    // SAFETY: NUL-terminated wide string from the conversion.
    let sddl = unsafe {
        while *text.add(len) != 0 && len < 64 * 1024 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    };
    drop(owned);
    if !super::super::window_acl::sddl_part(&sddl, "G:").is_empty() {
        return Some((descriptor, sddl));
    }
    let owner = super::super::window_acl::sddl_part(&sddl, "O:");
    let rest = sddl.strip_prefix(&format!("O:{owner}"))?;
    if owner.is_empty() {
        return None;
    }
    let grouped = format!("O:{owner}G:{owner}{rest}");
    security_descriptor(&grouped)
        .ok()
        .map(|descriptor| (descriptor, grouped))
}

std::thread_local! {
    static VERIFY_FAULT: Cell<Option<TokenField>> = const { Cell::new(None) };
}

/// Test hook: the named field compares as a mismatch on this thread. It can only turn an
/// accepted child into a refused one, never the reverse.
pub(in crate::win_process) fn with_verify_fault<R>(field: TokenField, f: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            VERIFY_FAULT.set(None);
        }
    }
    VERIFY_FAULT.set(Some(field));
    let _reset = Reset;
    f()
}

#[allow(unsafe_code)]
fn child_in_job(process: HANDLE, job: HANDLE) -> bool {
    let mut member = 0i32;
    // SAFETY: both handles are live; `member` is stack storage.
    unsafe { IsProcessInJob(process.0, job.0, &mut member) != 0 && member != 0 }
}

/// Reads the suspended child's token back and compares it with the plan (spec 2.2-6).
#[allow(unsafe_code)]
pub(super) fn verify_child_token(
    process: HANDLE,
    job: HANDLE,
    plan: &RestrictedTokenPlan,
) -> Result<(), WeftonError> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: `process` is the live child handle from CreateProcessAsUserW.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut raw) } == 0 {
        return Err(restricted::token_verify_failed(TokenField::Restricted));
    }
    let token = Token(HANDLE(raw));
    let fault = VERIFY_FAULT.get();
    let checks = [
        (TokenField::Restricted, is_restricted(token.0)),
        (
            TokenField::RestrictingSids,
            restricting_sids(token.0)
                .is_some_and(|actual| restricted::same_sid_set(&plan.restricting_sids(), &actual)),
        ),
        (
            TokenField::Integrity,
            integrity_rid(token.0) == Some(LOW_RID),
        ),
        (
            TokenField::AppContainer,
            token_u32(token.0, TOKEN_IS_APP_CONTAINER_CLASS) == Some(0),
        ),
        (TokenField::Job, child_in_job(process, job)),
    ];
    for (field, matches) in checks {
        if !matches || fault == Some(field) {
            return Err(restricted::token_verify_failed(field));
        }
    }
    Ok(())
}

#[allow(unsafe_code)]
fn job_query<T: Default>(job: HANDLE, class: i32) -> Option<T> {
    let mut value = T::default();
    // SAFETY: `value` is stack storage of exactly the requested size.
    let ok = unsafe {
        QueryInformationJobObject(
            job.0,
            class,
            std::ptr::addr_of_mut!(value).cast(),
            std::mem::size_of::<T>() as u32,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(value)
}

/// A restricted launch needs a fresh job from `create_restricted_job`: kill-on-close, die on
/// unhandled exception, no breakaway of either kind, all eight UI restrictions, no process yet.
pub(super) fn verify_restricted_job(job: HANDLE) -> Result<(), WeftonError> {
    use windows::Win32::System::JobObjects::{
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    };
    let limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = job_query(job, JOB_EXTENDED_LIMITS)
        .ok_or_else(|| restricted::job_not_restricted("limits"))?;
    let flags = limits.BasicLimitInformation.LimitFlags.0;
    let required = JOB_LIMIT_KILL_ON_JOB_CLOSE | JOB_DIE_ON_UNHANDLED_EXCEPTION;
    if flags & required != required
        || flags & (JOB_LIMIT_BREAKAWAY_OK | JOB_LIMIT_SILENT_BREAKAWAY_OK) != 0
    {
        return Err(restricted::job_not_restricted("limits"));
    }
    let ui: u32 = job_query(job, JOB_BASIC_UI_RESTRICTIONS)
        .ok_or_else(|| restricted::job_not_restricted("ui_restrictions"))?;
    if ui & JOB_UI_RESTRICTIONS != JOB_UI_RESTRICTIONS {
        return Err(restricted::job_not_restricted("ui_restrictions"));
    }
    let accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION =
        job_query(job, JOB_BASIC_ACCOUNTING)
            .ok_or_else(|| restricted::job_not_restricted("fresh"))?;
    if accounting.TotalProcesses != 0 {
        return Err(restricted::job_not_restricted("fresh"));
    }
    Ok(())
}

/// Linked (elevated) token of a filtered admin token, for the refusal test only.
#[cfg(test)]
#[allow(unsafe_code)]
fn linked_token(token: HANDLE) -> Option<Token> {
    const TOKEN_LINKED_TOKEN_CLASS: i32 = 19;
    let mut linked: RawHandle = std::ptr::null_mut();
    let mut needed = 0u32;
    // SAFETY: TOKEN_LINKED_TOKEN is one HANDLE; the returned handle is owned by `Token`.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TOKEN_LINKED_TOKEN_CLASS,
            std::ptr::addr_of_mut!(linked).cast(),
            std::mem::size_of::<RawHandle>() as u32,
            &mut needed,
        )
    };
    (ok != 0 && !linked.is_null()).then(|| Token(HANDLE(linked)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::JsonValue;

    fn reason(error: &WeftonError) -> String {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason.clone(),
            other => panic!("reason missing: {other:?}"),
        }
    }

    fn plan() -> RestrictedTokenPlan {
        RestrictedTokenPlan::new(
            "S-1-5-21-7-8-9-100004",
            "S-1-5-21-7-8-9-1000",
            Some("S-1-5-21-7-8-9-2001"),
        )
        .expect("valid plan")
    }

    #[test]
    fn restricted_token_is_refused_as_a_base_caller_in_space() {
        let token = create_restricted_token(&plan()).expect("medium host mints a restricted token");
        assert!(is_restricted(token.0));
        assert_eq!(integrity_rid(token.0), Some(LOW_RID));
        let mut sids = restricting_sids(token.0).expect("restricting sids readable");
        sids.sort();
        let mut planned = plan().restricting_sids();
        planned.sort();
        assert_eq!(sids, planned);
        let error = classify_base_token(token.0).unwrap_err();
        assert_eq!(reason(&error), "caller_in_space");
        // The command-entry check sees the same token as inside a space.
        assert_eq!(
            reason(&classify_space_token(token.0).unwrap_err()),
            "caller_in_space"
        );
    }

    #[test]
    fn host_process_is_outside_any_space() {
        // The test process runs with the signed-in user's token: commands are allowed.
        check_caller_outside_space().expect("the host token is outside every space");
    }

    #[test]
    fn linked_elevated_token_is_refused_elevated_session() {
        let own = open_own_token(TOKEN_QUERY).expect("own token");
        // The build Windows user is a filtered administrator: one of the pair is elevated.
        let linked = linked_token(own.0).expect("an administrator token has a linked token");
        let (elevated, normal) = if token_u32(own.0, TOKEN_ELEVATION_CLASS) == Some(1) {
            (own.0, linked.0)
        } else {
            (linked.0, own.0)
        };
        assert_eq!(token_u32(elevated, TOKEN_ELEVATION_CLASS), Some(1));
        assert_eq!(token_u32(normal, TOKEN_ELEVATION_CLASS), Some(0));
        assert_eq!(
            reason(&classify_base_token(elevated).unwrap_err()),
            "elevated_session"
        );
        classify_base_token(normal).expect("the non-elevated half is a valid base token");
        // Elevation is refused at launch, but an elevated process is not inside a space.
        classify_space_token(elevated).expect("an elevated token is not a space token");
    }
}
