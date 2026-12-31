use std::sync::Mutex;

use wefton_foundation::core_error::WeftonError;

use super::super::mapping;
use super::super::window_acl::{
    STATION_AGENT_DENY, STATION_AGENT_MASK, other_installs, plan_session_station, sddl_part,
    tree_desktop_as_planned,
};
use super::{PrivateDesktop, load_system32, user32_fn};

static DESKTOP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STATION_LOCK: Mutex<()> = Mutex::new(());

#[allow(unsafe_code)]
pub(super) fn close_user_object(handle: *mut std::ffi::c_void, desktop: bool) {
    type CloseFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
    unsafe {
        let Some(lib) = load_system32("user32.dll") else {
            return;
        };
        let name = if desktop {
            windows::core::PCSTR(c"CloseDesktop".as_ptr() as *const u8)
        } else {
            windows::core::PCSTR(c"CloseWindowStation".as_ptr() as *const u8)
        };
        if let Some(function) = user32_fn(lib, name) {
            let close: CloseFn = std::mem::transmute_copy(&function);
            let _ = close(handle);
        }
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
    }
}

#[allow(unsafe_code)]
fn sid_string(sid: windows::Win32::Security::PSID) -> Result<String, windows::core::Error> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::core::PWSTR;
    unsafe {
        let mut out = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut out)?;
        let mut len = 0usize;
        while *out.0.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(out.0, len));
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            out.0.cast::<std::ffi::c_void>(),
        )));
        Ok(text)
    }
}

#[allow(unsafe_code)]
fn current_user_sid() -> Result<String, WeftonError> {
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let fail = |error: windows::core::Error| {
        mapping::job_error(
            "desktop_failed",
            "windows child desktop setup failed",
            Some(error.code().0 as u32),
        )
    };
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(fail)?;
        let mut bytes = vec![0u8; 512];
        let mut needed = 0u32;
        let queried = GetTokenInformation(
            token,
            TokenUser,
            Some(bytes.as_mut_ptr().cast::<std::ffi::c_void>()),
            bytes.len() as u32,
            &mut needed,
        );
        if queried.is_err() && needed as usize > bytes.len() {
            bytes.resize(needed as usize, 0);
            let retried = GetTokenInformation(
                token,
                TokenUser,
                Some(bytes.as_mut_ptr().cast::<std::ffi::c_void>()),
                bytes.len() as u32,
                &mut needed,
            );
            if let Err(error) = retried {
                super::close_raw(token);
                return Err(fail(error));
            }
        } else if let Err(error) = queried {
            super::close_raw(token);
            return Err(fail(error));
        }
        let user = &*bytes.as_ptr().cast::<TOKEN_USER>();
        let text = sid_string(user.User.Sid).map_err(fail);
        super::close_raw(token);
        text
    }
}

#[allow(unsafe_code)]
fn make_descriptor(sddl: &str) -> Result<*mut std::ffi::c_void, WeftonError> {
    use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows::core::PCWSTR;
    let fail = |code: Option<u32>| {
        mapping::job_error("desktop_failed", "windows child desktop setup failed", code)
    };
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` outlives the conversion; ownership of the descriptor moves to the caller.
    unsafe {
        let mut descriptor = windows::Win32::Security::PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(wide.as_ptr()),
            1,
            &mut descriptor,
            None,
        )
        .map_err(|error| fail(Some(error.code().0 as u32)))?;
        Ok(descriptor.0)
    }
}

#[allow(unsafe_code)]
fn read_station_name(
    lib: windows::Win32::Foundation::HMODULE,
    handle: *mut std::ffi::c_void,
) -> Option<String> {
    type InfoFn = unsafe extern "system" fn(
        *mut std::ffi::c_void,
        i32,
        *mut std::ffi::c_void,
        u32,
        *mut u32,
    ) -> i32;
    unsafe {
        let function = user32_fn(
            lib,
            windows::core::PCSTR(c"GetUserObjectInformationW".as_ptr() as *const u8),
        )?;
        let get_info: InfoFn = std::mem::transmute_copy(&function);
        let mut buffer = [0u16; 128];
        let mut needed = 0u32;
        let ok = get_info(
            handle,
            2,
            buffer.as_mut_ptr().cast::<std::ffi::c_void>(),
            (buffer.len() * 2) as u32,
            &mut needed,
        );
        if ok == 0 {
            return None;
        }
        let len = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

#[allow(unsafe_code)]
pub(super) fn create_private_desktop(
    appcontainer_sid: Option<&[u8]>,
) -> Result<PrivateDesktop, WeftonError> {
    use windows::Win32::Security::{PSID, SECURITY_ATTRIBUTES};
    use windows::core::PCWSTR;
    type CreateStationFn = unsafe extern "system" fn(
        PCWSTR,
        u32,
        u32,
        *const SECURITY_ATTRIBUTES,
    ) -> *mut std::ffi::c_void;
    type StationFn = unsafe extern "system" fn() -> *mut std::ffi::c_void;
    type SetStationFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
    type CreateDesktopFn = unsafe extern "system" fn(
        PCWSTR,
        PCWSTR,
        *const std::ffi::c_void,
        u32,
        u32,
        *const SECURITY_ATTRIBUTES,
    ) -> *mut std::ffi::c_void;
    let fail = |code: Option<u32>| {
        mapping::job_error("desktop_failed", "windows child desktop setup failed", code)
    };
    let _station_guard = STATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let user = current_user_sid()?;
    let mut station_sddl = format!("D:(A;;0x37F;;;{user})");
    let mut desktop_sddl = format!("D:(A;;0x1FF;;;{user})");
    if let Some(bytes) = appcontainer_sid {
        let sid = sid_string(PSID(bytes.as_ptr() as *mut std::ffi::c_void))
            .map_err(|error| fail(Some(error.code().0 as u32)))?;
        station_sddl.push_str(&format!("(A;;0x103;;;{sid})"));
        desktop_sddl.push_str(&format!("(A;;0xC7;;;{sid})"));
    }
    let station_descriptor = make_descriptor(&station_sddl)?;
    let desktop_descriptor = match make_descriptor(&desktop_sddl) {
        Ok(descriptor) => descriptor,
        Err(error) => {
            unsafe {
                let _ = windows::Win32::Foundation::LocalFree(Some(
                    windows::Win32::Foundation::HLOCAL(station_descriptor),
                ));
            }
            return Err(error);
        }
    };
    // SAFETY: every pointer below is stack-owned for its call; created handles move into PrivateDesktop.
    unsafe {
        let Some(lib) = load_system32("user32.dll") else {
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(station_descriptor),
            ));
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(desktop_descriptor),
            ));
            return Err(fail(None));
        };
        let number = DESKTOP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let desktop_name = format!("WeftonDesk-{}-{number}", std::process::id());
        let desktop_wide: Vec<u16> = desktop_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let cleanup =
            |station: *mut std::ffi::c_void, desktop: *mut std::ffi::c_void, code: Option<u32>| {
                if !desktop.is_null() {
                    close_user_object(desktop, true);
                }
                if !station.is_null() {
                    close_user_object(station, false);
                }
                let _ = windows::Win32::Foundation::LocalFree(Some(
                    windows::Win32::Foundation::HLOCAL(station_descriptor),
                ));
                let _ = windows::Win32::Foundation::LocalFree(Some(
                    windows::Win32::Foundation::HLOCAL(desktop_descriptor),
                ));
                let _ = windows::Win32::Foundation::FreeLibrary(lib);
                fail(code)
            };
        let (Some(create_station), Some(get_station), Some(set_station), Some(create_desktop)) = (
            user32_fn(
                lib,
                windows::core::PCSTR(c"CreateWindowStationW".as_ptr() as *const u8),
            ),
            user32_fn(
                lib,
                windows::core::PCSTR(c"GetProcessWindowStation".as_ptr() as *const u8),
            ),
            user32_fn(
                lib,
                windows::core::PCSTR(c"SetProcessWindowStation".as_ptr() as *const u8),
            ),
            user32_fn(
                lib,
                windows::core::PCSTR(c"CreateDesktopW".as_ptr() as *const u8),
            ),
        ) else {
            return Err(cleanup(std::ptr::null_mut(), std::ptr::null_mut(), None));
        };
        let create_station: CreateStationFn = std::mem::transmute_copy(&create_station);
        let get_station: StationFn = std::mem::transmute_copy(&get_station);
        let set_station: SetStationFn = std::mem::transmute_copy(&set_station);
        let create_desktop: CreateDesktopFn = std::mem::transmute_copy(&create_desktop);
        type SetSecurityFn = unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *const u32,
            *mut std::ffi::c_void,
        ) -> i32;
        let set_security: Option<SetSecurityFn> = user32_fn(
            lib,
            windows::core::PCSTR(c"SetUserObjectSecurity".as_ptr() as *const u8),
        )
        .map(|function| std::mem::transmute_copy(&function));
        let apply_sd =
            |handle: *mut std::ffi::c_void, descriptor: *mut std::ffi::c_void| -> Result<(), u32> {
                let Some(set_security) = set_security else {
                    return Err(0);
                };
                let info: u32 = 4;
                if set_security(handle, &info, descriptor) == 0 {
                    return Err(windows::Win32::Foundation::GetLastError().0);
                }
                Ok(())
            };
        let station_attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: station_descriptor,
            bInheritHandle: windows::Win32::Foundation::FALSE,
        };
        let station = create_station(PCWSTR::null(), 0, 0x37F, &station_attributes);
        if station.is_null() {
            let code = windows::Win32::Foundation::GetLastError().0;
            let _ = cleanup(std::ptr::null_mut(), std::ptr::null_mut(), Some(code));
            return Err(mapping::job_error(
                "desktop_failed",
                &format!("windows child station creation failed (Win32 {code})"),
                Some(code),
            ));
        }
        let Some(station_name) = read_station_name(lib, station) else {
            let code = windows::Win32::Foundation::GetLastError().0;
            let _ = cleanup(station, std::ptr::null_mut(), Some(code));
            return Err(mapping::job_error(
                "desktop_failed",
                "windows child station name failed",
                Some(code),
            ));
        };
        let previous = get_station();
        if set_station(station) == 0 {
            let code = windows::Win32::Foundation::GetLastError().0;
            let _ = cleanup(station, std::ptr::null_mut(), Some(code));
            return Err(mapping::job_error(
                "desktop_failed",
                "windows child station switch failed",
                Some(code),
            ));
        }
        let desktop = create_desktop(
            PCWSTR(desktop_wide.as_ptr()),
            PCWSTR::null(),
            std::ptr::null_mut(),
            0,
            0x000F01FF,
            std::ptr::null(),
        );
        let desktop_code = if desktop.is_null() {
            windows::Win32::Foundation::GetLastError().0
        } else {
            0
        };
        let _ = set_station(previous);
        if desktop.is_null() {
            let _ = cleanup(station, std::ptr::null_mut(), Some(desktop_code));
            return Err(mapping::job_error(
                "desktop_failed",
                "windows child desktop creation failed",
                Some(desktop_code),
            ));
        }
        if let Err(code) = apply_sd(desktop, desktop_descriptor) {
            let _ = cleanup(station, desktop, Some(code));
            return Err(mapping::job_error(
                "desktop_failed",
                "windows child desktop security failed",
                Some(code),
            ));
        }
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        let target = format!("{station_name}\\{desktop_name}");
        Ok(PrivateDesktop {
            station,
            desktop,
            descriptor: station_descriptor,
            desktop_descriptor,
            target: target.encode_utf16().chain(std::iter::once(0)).collect(),
            restricted: false,
        })
    }
}

#[allow(unsafe_code)]
pub(super) fn station_flags(handle: *mut std::ffi::c_void) -> Option<u32> {
    type InfoFn = unsafe extern "system" fn(
        *mut std::ffi::c_void,
        i32,
        *mut std::ffi::c_void,
        u32,
        *mut u32,
    ) -> i32;
    unsafe {
        let lib = load_system32("user32.dll")?;
        let function = user32_fn(
            lib,
            windows::core::PCSTR(c"GetUserObjectInformationW".as_ptr() as *const u8),
        )?;
        let get_info: InfoFn = std::mem::transmute_copy(&function);
        let mut flags: [u32; 3] = [0; 3];
        let mut needed = 0u32;
        let ok = get_info(
            handle,
            1,
            flags.as_mut_ptr().cast::<std::ffi::c_void>(),
            std::mem::size_of_val(&flags) as u32,
            &mut needed,
        );
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        if ok == 0 {
            return None;
        }
        Some(flags[2])
    }
}

const SE_WINDOW_OBJECT: i32 = 7;
const OWNER_SECURITY_INFORMATION: u32 = 0x1;
const DACL_SECURITY_INFORMATION: u32 = 0x4;
const LABEL_SECURITY_INFORMATION: u32 = 0x10;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const WINSTA_ALL: u32 = 0x37F;
const DESKTOP_ALL: u32 = 0x000F_01FF;
const LOW_LABEL_ACE: &str = "(ML;;NW;;;LW)";
/// The default label of a USER object without one: medium, no-write-up.
const MEDIUM_LABEL_SDDL: &str = "S:(ML;;NW;;;ME)";

#[allow(unsafe_code)]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetSecurityInfo(
        handle: *mut std::ffi::c_void,
        kind: i32,
        info: u32,
        owner: *mut *mut std::ffi::c_void,
        group: *mut *mut std::ffi::c_void,
        dacl: *mut *mut std::ffi::c_void,
        sacl: *mut *mut std::ffi::c_void,
        descriptor: *mut *mut std::ffi::c_void,
    ) -> u32;
    fn SetSecurityInfo(
        handle: *mut std::ffi::c_void,
        kind: i32,
        info: u32,
        owner: *const std::ffi::c_void,
        group: *const std::ffi::c_void,
        dacl: *const std::ffi::c_void,
        sacl: *const std::ffi::c_void,
    ) -> u32;
    fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
        descriptor: *const std::ffi::c_void,
        revision: u32,
        info: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> i32;
    fn GetSecurityDescriptorDacl(
        descriptor: *const std::ffi::c_void,
        present: *mut i32,
        acl: *mut *mut std::ffi::c_void,
        defaulted: *mut i32,
    ) -> i32;
    fn GetSecurityDescriptorSacl(
        descriptor: *const std::ffi::c_void,
        present: *mut i32,
        acl: *mut *mut std::ffi::c_void,
        defaulted: *mut i32,
    ) -> i32;
}

#[allow(unsafe_code)]
fn free_local(memory: *mut std::ffi::c_void) {
    if !memory.is_null() {
        // SAFETY: the pointer came from a Win32 call that documents LocalFree ownership.
        unsafe {
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(memory),
            ));
        }
    }
}

/// Owner + DACL + label of a user object as SDDL (READ_CONTROL is enough for all three).
#[allow(unsafe_code)]
fn object_sddl(handle: *mut std::ffi::c_void) -> Option<String> {
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
    let mut descriptor = std::ptr::null_mut();
    let null = std::ptr::null_mut();
    // SAFETY: out pointers are stack storage; the descriptor and string are LocalFree'd below.
    unsafe {
        if GetSecurityInfo(
            handle,
            SE_WINDOW_OBJECT,
            info,
            null,
            null,
            null,
            null,
            &mut descriptor,
        ) != 0
        {
            return None;
        }
        let mut text = std::ptr::null_mut();
        let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            1,
            info,
            &mut text,
            std::ptr::null_mut(),
        ) != 0;
        free_local(descriptor);
        if !converted || text.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *text.add(len) != 0 && len < 16 * 1024 {
            len += 1;
        }
        let value = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        free_local(text.cast());
        Some(value)
    }
}

/// Applies the DACL (`sacl == false`) or the label of `sddl` to a user object.
#[allow(unsafe_code)]
fn apply_sddl(handle: *mut std::ffi::c_void, sddl: &str, label: bool) -> Result<(), u32> {
    let descriptor = make_descriptor(sddl).map_err(|_| 0u32)?;
    let (mut present, mut defaulted, mut acl) = (0i32, 0i32, std::ptr::null_mut());
    // SAFETY: `descriptor` is a valid self-relative SD for the duration of both calls.
    let code = unsafe {
        let read = if label {
            GetSecurityDescriptorSacl(descriptor, &mut present, &mut acl, &mut defaulted)
        } else {
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted)
        };
        if read == 0 || present == 0 || acl.is_null() {
            0xFFFF_FFFF
        } else if label {
            SetSecurityInfo(
                handle,
                SE_WINDOW_OBJECT,
                LABEL_SECURITY_INFORMATION,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                acl,
            )
        } else {
            SetSecurityInfo(
                handle,
                SE_WINDOW_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null(),
                std::ptr::null(),
                acl,
                std::ptr::null(),
            )
        }
    };
    free_local(descriptor);
    if code == 0 { Ok(()) } else { Err(code) }
}

/// Closes the owner's interactive station and its Default desktop to every agent of this install:
/// a deny-all ACE for E placed first in the DACL of WinSta0 and WinSta0\Default (measured: their
/// Windows DACLs grant RESTRICTED, so an agent token could open both). Kernel objects only, kept
/// for the logon session; checked and re-read on every launch. No WinSta0 in this session = no
/// object to protect. Called under STATION_LOCK (it switches the process station briefly).
#[allow(unsafe_code)]
fn deny_interactive(
    lib: windows::Win32::Foundation::HMODULE,
    get_station: unsafe extern "system" fn() -> *mut std::ffi::c_void,
    set_station: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
    environment: &str,
) -> Result<(), WeftonError> {
    use super::super::restricted::interactive_desktop_unprotected;
    use super::super::window_acl::{UserObject, interactive_denied, with_full_deny_first};
    type OpenStationFn = unsafe extern "system" fn(*const u16, i32, u32) -> *mut std::ffi::c_void;
    type OpenDesktopFn =
        unsafe extern "system" fn(*const u16, u32, i32, u32) -> *mut std::ffi::c_void;
    let name = |text: &std::ffi::CStr| windows::core::PCSTR(text.as_ptr() as *const u8);
    let (Some(open_station), Some(open_desktop)) = (
        user32_fn(lib, name(c"OpenWindowStationW")),
        user32_fn(lib, name(c"OpenDesktopW")),
    ) else {
        return Err(interactive_desktop_unprotected("station"));
    };
    // SAFETY: the addresses come from user32 and match the documented signatures.
    let (open_station, open_desktop): (OpenStationFn, OpenDesktopFn) = unsafe {
        (
            std::mem::transmute_copy(&open_station),
            std::mem::transmute_copy(&open_desktop),
        )
    };
    // Protected only when the FIRST effective ACE is a plain deny for E covering every right of
    // the object (window_acl::interactive_denied); a partial, later, inherit-only or other-kind
    // deny is not: the full deny is stamped first, re-read and verified, else refused.
    let protect = |handle: *mut std::ffi::c_void, kind: UserObject, object: &'static str| {
        let current = object_sddl(handle).ok_or_else(|| interactive_desktop_unprotected(object))?;
        if !interactive_denied(&current, environment, kind) {
            apply_sddl(
                handle,
                &with_full_deny_first(&current, environment, kind),
                false,
            )
            .map_err(|_| interactive_desktop_unprotected(object))?;
            let after =
                object_sddl(handle).ok_or_else(|| interactive_desktop_unprotected(object))?;
            if !interactive_denied(&after, environment, kind) {
                return Err(interactive_desktop_unprotected(object));
            }
        }
        Ok(())
    };
    let winsta0 = mapping::encode_wide_null("WinSta0");
    // SAFETY: NUL-terminated name; the handle is closed below on every path.
    let station = unsafe { open_station(winsta0.as_ptr(), 0, 0x103 | READ_CONTROL | WRITE_DAC) };
    if station.is_null() {
        // SAFETY: reads the calling thread's last-error value only.
        let code = unsafe { windows::Win32::Foundation::GetLastError() }.0;
        return if code == 2 {
            Ok(())
        } else {
            Err(interactive_desktop_unprotected("station"))
        };
    }
    let result = protect(station, UserObject::Station, "station").and_then(|()| {
        let default = mapping::encode_wide_null("Default");
        // SAFETY: the station switch is serialised by STATION_LOCK and always restored.
        let desktop = unsafe {
            let previous = get_station();
            if set_station(station) == 0 {
                return Err(interactive_desktop_unprotected("desktop"));
            }
            let desktop = open_desktop(default.as_ptr(), 0, 0, READ_CONTROL | WRITE_DAC);
            let _ = set_station(previous);
            desktop
        };
        if desktop.is_null() {
            return Err(interactive_desktop_unprotected("desktop"));
        }
        let protected = protect(desktop, UserObject::Desktop, "desktop");
        close_user_object(desktop, true);
        protected
    });
    close_user_object(station, false);
    result
}

/// Revocation of what restricted launches stamped for install SID E on WinSta0, WinSta0\Default
/// and this logon session's alternate station (see `revoke_window_objects`). Opens by name, never
/// creates; absent objects (error 2) are skipped; re-reads and fails `window_revoke_incomplete`.
#[allow(unsafe_code)]
pub(in crate::win_process) fn revoke_window_objects(
    owner: &str,
    environment: &str,
) -> Result<u32, WeftonError> {
    use super::super::restricted::window_revoke_incomplete;
    use super::super::window_acl::{aces_naming, without_install_aces};
    type OpenStationFn = unsafe extern "system" fn(*const u16, i32, u32) -> *mut std::ffi::c_void;
    type OpenDesktopFn =
        unsafe extern "system" fn(*const u16, u32, i32, u32) -> *mut std::ffi::c_void;
    type StationFn = unsafe extern "system" fn() -> *mut std::ffi::c_void;
    type SetStationFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
    let _station_guard = STATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(lib) = load_system32("user32.dll") else {
        return Err(window_revoke_incomplete("user32"));
    };
    struct Library(windows::Win32::Foundation::HMODULE);
    impl Drop for Library {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: loaded by `load_system32`, released once.
            unsafe {
                let _ = windows::Win32::Foundation::FreeLibrary(self.0);
            }
        }
    }
    let lib = Library(lib);
    let name = |text: &std::ffi::CStr| windows::core::PCSTR(text.as_ptr() as *const u8);
    let (Some(open_station), Some(open_desktop), Some(get_station), Some(set_station)) = (
        user32_fn(lib.0, name(c"OpenWindowStationW")),
        user32_fn(lib.0, name(c"OpenDesktopW")),
        user32_fn(lib.0, name(c"GetProcessWindowStation")),
        user32_fn(lib.0, name(c"SetProcessWindowStation")),
    ) else {
        return Err(window_revoke_incomplete("user32"));
    };
    // SAFETY: the addresses come from user32 and match the documented signatures.
    let (open_station, open_desktop, get_station, set_station): (
        OpenStationFn,
        OpenDesktopFn,
        StationFn,
        SetStationFn,
    ) = unsafe {
        (
            std::mem::transmute_copy(&open_station),
            std::mem::transmute_copy(&open_desktop),
            std::mem::transmute_copy(&get_station),
            std::mem::transmute_copy(&set_station),
        )
    };
    let last_error = || unsafe { windows::Win32::Foundation::GetLastError() }.0;
    let strip = |handle: *mut std::ffi::c_void, object: &'static str| -> Result<u32, WeftonError> {
        let current = object_sddl(handle).ok_or_else(|| window_revoke_incomplete(object))?;
        let (clean, removed) = without_install_aces(&current, environment, owner);
        if removed > 0 {
            apply_sddl(handle, &clean, false).map_err(|_| window_revoke_incomplete(object))?;
        }
        let after = object_sddl(handle).ok_or_else(|| window_revoke_incomplete(object))?;
        if aces_naming(&after, environment) != 0 {
            return Err(window_revoke_incomplete(object));
        }
        Ok(removed as u32)
    };
    let mut removed = 0u32;
    // WinSta0 and its Default desktop.
    let winsta0 = mapping::encode_wide_null("WinSta0");
    // SAFETY: NUL-terminated name; closed below on every path.
    let station = unsafe { open_station(winsta0.as_ptr(), 0, 0x103 | READ_CONTROL | WRITE_DAC) };
    if !station.is_null() {
        let result = strip(station, "station").and_then(|count| {
            let default = mapping::encode_wide_null("Default");
            // SAFETY: the station switch is serialised by STATION_LOCK and always restored.
            let desktop = unsafe {
                let previous = get_station();
                if set_station(station) == 0 {
                    return Err(window_revoke_incomplete("desktop"));
                }
                let desktop = open_desktop(default.as_ptr(), 0, 0, READ_CONTROL | WRITE_DAC);
                let _ = set_station(previous);
                desktop
            };
            if desktop.is_null() {
                return Err(window_revoke_incomplete("desktop"));
            }
            let stripped = strip(desktop, "desktop");
            close_user_object(desktop, true);
            stripped.map(|more| count + more)
        });
        close_user_object(station, false);
        removed += result?;
    } else if last_error() != 2 {
        return Err(window_revoke_incomplete("station"));
    }
    // The logon session's alternate station: label first (needs the WRITE_OWNER grant), then DACL.
    let alternate =
        mapping::encode_wide_null(&super::restricted_token::logon_session_station_name()?);
    // SAFETY: NUL-terminated name; the handle is closed below on every path.
    let mut handle = unsafe {
        open_station(
            alternate.as_ptr(),
            0,
            READ_CONTROL | WRITE_DAC | WRITE_OWNER,
        )
    };
    let can_relabel = !handle.is_null();
    if handle.is_null() {
        // SAFETY: as above.
        handle = unsafe { open_station(alternate.as_ptr(), 0, READ_CONTROL | WRITE_DAC) };
    }
    if handle.is_null() {
        return if last_error() == 2 {
            Ok(removed)
        } else {
            Err(window_revoke_incomplete("alternate_station"))
        };
    }
    let label = object_sddl(handle)
        .is_some_and(|sddl| sddl_part(&sddl, "S:").contains(LOW_LABEL_ACE))
        // Back to the default medium no-write-up label the station had without wefton.
        .then(|| {
            if can_relabel {
                apply_sddl(handle, MEDIUM_LABEL_SDDL, true)
            } else {
                Err(0)
            }
        });
    let result = match label {
        Some(Err(_)) => Err(window_revoke_incomplete("alternate_station")),
        _ => strip(handle, "alternate_station"),
    };
    close_user_object(handle, false);
    Ok(removed + result?)
}

/// How many entries naming install SID `environment` the window objects a restricted launch
/// stamps carry now (reads only; an absent object counts zero).
#[allow(unsafe_code)]
pub(in crate::win_process) fn window_entries_naming(environment: &str) -> Result<u32, WeftonError> {
    use super::super::restricted::window_revoke_incomplete;
    use super::super::window_acl::aces_naming;
    type OpenStationFn = unsafe extern "system" fn(*const u16, i32, u32) -> *mut std::ffi::c_void;
    type OpenDesktopFn =
        unsafe extern "system" fn(*const u16, u32, i32, u32) -> *mut std::ffi::c_void;
    type StationFn = unsafe extern "system" fn() -> *mut std::ffi::c_void;
    type SetStationFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
    let _station_guard = STATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(lib) = load_system32("user32.dll") else {
        return Err(window_revoke_incomplete("user32"));
    };
    struct Library(windows::Win32::Foundation::HMODULE);
    impl Drop for Library {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: loaded by `load_system32`, released once.
            unsafe {
                let _ = windows::Win32::Foundation::FreeLibrary(self.0);
            }
        }
    }
    let lib = Library(lib);
    let name = |text: &std::ffi::CStr| windows::core::PCSTR(text.as_ptr() as *const u8);
    let (Some(open_station), Some(open_desktop), Some(get_station), Some(set_station)) = (
        user32_fn(lib.0, name(c"OpenWindowStationW")),
        user32_fn(lib.0, name(c"OpenDesktopW")),
        user32_fn(lib.0, name(c"GetProcessWindowStation")),
        user32_fn(lib.0, name(c"SetProcessWindowStation")),
    ) else {
        return Err(window_revoke_incomplete("user32"));
    };
    // SAFETY: the addresses come from user32 and match the documented signatures.
    let (open_station, open_desktop, get_station, set_station): (
        OpenStationFn,
        OpenDesktopFn,
        StationFn,
        SetStationFn,
    ) = unsafe {
        (
            std::mem::transmute_copy(&open_station),
            std::mem::transmute_copy(&open_desktop),
            std::mem::transmute_copy(&get_station),
            std::mem::transmute_copy(&set_station),
        )
    };
    let count = |handle: *mut std::ffi::c_void, object: &'static str| -> Result<u32, WeftonError> {
        let sddl = object_sddl(handle).ok_or_else(|| window_revoke_incomplete(object))?;
        Ok(aces_naming(&sddl, environment) as u32)
    };
    let mut found = 0u32;
    let winsta0 = mapping::encode_wide_null("WinSta0");
    // SAFETY: NUL-terminated name; closed below on every path.
    let station = unsafe { open_station(winsta0.as_ptr(), 0, 0x103 | READ_CONTROL) };
    if !station.is_null() {
        let result = count(station, "station").and_then(|seen| {
            let default = mapping::encode_wide_null("Default");
            // SAFETY: the station switch is serialised by STATION_LOCK and always restored.
            let desktop = unsafe {
                let previous = get_station();
                if set_station(station) == 0 {
                    return Err(window_revoke_incomplete("desktop"));
                }
                let desktop = open_desktop(default.as_ptr(), 0, 0, READ_CONTROL);
                let _ = set_station(previous);
                desktop
            };
            if desktop.is_null() {
                return Err(window_revoke_incomplete("desktop"));
            }
            let more = count(desktop, "desktop");
            close_user_object(desktop, true);
            more.map(|more| seen + more)
        });
        close_user_object(station, false);
        found += result?;
    }
    let alternate =
        mapping::encode_wide_null(&super::restricted_token::logon_session_station_name()?);
    // SAFETY: NUL-terminated name; closed below.
    let handle = unsafe { open_station(alternate.as_ptr(), 0, READ_CONTROL) };
    if !handle.is_null() {
        let result = count(handle, "alternate_station");
        close_user_object(handle, false);
        found += result?;
    }
    Ok(found)
}

fn live_installs(installs: &[String]) -> Result<Vec<(String, u32)>, WeftonError> {
    super::install_sid_holders(installs)
        .map_err(|_| super::super::restricted::session_station_unsafe("live_install"))
}

/// Before the suspended child runs: the station is still as planned and no other install on it is
/// live (one that planned it meanwhile now has a process, or dropped this install's allow).
#[allow(unsafe_code)]
pub(super) fn confirm_session_station(
    desktop: &PrivateDesktop,
    owner: &str,
    environment: &str,
) -> Result<(), WeftonError> {
    if !desktop.restricted || desktop.station.is_null() {
        return Ok(());
    }
    let logon = super::restricted_token::host_logon_sid()?;
    let current = object_sddl(desktop.station).ok_or_else(|| {
        mapping::job_error(
            "desktop_failed",
            "windows child station security read failed",
            None,
        )
    })?;
    let live = live_installs(&other_installs(&current, owner, &logon, environment))?;
    let plan = plan_session_station(&current, owner, &logon, environment, &live)?;
    if plan.changed || plan.raise_label {
        return Err(super::super::restricted::session_station_unsafe("changed"));
    }
    Ok(())
}

/// Station + desktop for a restricted launch tree: only administrators
/// may name a station, so the tree uses the unnamed alternate station of this logon session
/// (create-or-open is one kernel call; never WinSta0), verified before use (owner = wefton user,
/// no other principal; else `session_station_unsafe`), with a deny for E on everything but
/// STATION_AGENT_MASK first and E's allow of the mask (medium label, as Windows leaves it), plus
/// its own desktop: DACL owner, SYSTEM, A; Low label.
#[allow(unsafe_code)]
pub(super) fn create_restricted_desktop(
    owner: &str,
    agent: &str,
    environment: &str,
) -> Result<PrivateDesktop, WeftonError> {
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::core::PCWSTR;
    type CreateStationFn = unsafe extern "system" fn(
        PCWSTR,
        u32,
        u32,
        *const SECURITY_ATTRIBUTES,
    ) -> *mut std::ffi::c_void;
    type StationFn = unsafe extern "system" fn() -> *mut std::ffi::c_void;
    type SetStationFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
    type CreateDesktopFn = unsafe extern "system" fn(
        PCWSTR,
        PCWSTR,
        *const std::ffi::c_void,
        u32,
        u32,
        *const SECURITY_ATTRIBUTES,
    ) -> *mut std::ffi::c_void;
    let fail =
        |message: &str, code: Option<u32>| mapping::job_error("desktop_failed", message, code);
    let _station_guard = STATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let logon = super::restricted_token::host_logon_sid()?;
    // No label: the default medium no-write-up label. The deny for E first bounds the agent to
    // STATION_AGENT_MASK whatever else the DACL grants (see plan_session_station).
    let station_descriptor = make_descriptor(&format!(
        "D:(D;;{STATION_AGENT_DENY:#x};;;{environment})(A;;0xF037F;;;{owner})(A;;GA;;;SY)(A;;{STATION_AGENT_MASK:#x};;;{environment})"
    ))?;
    let desktop_descriptor = match make_descriptor(&format!(
        "D:P(A;;GA;;;{owner})(A;;GA;;;SY)(A;;GA;;;{agent})S:{LOW_LABEL_ACE}"
    )) {
        Ok(descriptor) => descriptor,
        Err(error) => {
            free_local(station_descriptor);
            return Err(error);
        }
    };
    // From here every exit moves the handles and descriptors into `guard`, whose Drop closes them.
    let mut guard = PrivateDesktop {
        station: std::ptr::null_mut(),
        desktop: std::ptr::null_mut(),
        descriptor: station_descriptor,
        desktop_descriptor,
        target: Vec::new(),
        restricted: true,
    };
    let Some(lib) = load_system32("user32.dll") else {
        return Err(fail("windows child desktop setup failed", None));
    };
    struct Library(windows::Win32::Foundation::HMODULE);
    impl Drop for Library {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: the module was loaded by `load_system32` and is released once.
            unsafe {
                let _ = windows::Win32::Foundation::FreeLibrary(self.0);
            }
        }
    }
    let lib = Library(lib);
    let name = |text: &std::ffi::CStr| windows::core::PCSTR(text.as_ptr() as *const u8);
    let (Some(create_station), Some(get_station), Some(set_station), Some(create_desktop)) = (
        user32_fn(lib.0, name(c"CreateWindowStationW")),
        user32_fn(lib.0, name(c"GetProcessWindowStation")),
        user32_fn(lib.0, name(c"SetProcessWindowStation")),
        user32_fn(lib.0, name(c"CreateDesktopW")),
    ) else {
        return Err(fail("windows child desktop setup failed", None));
    };
    // SAFETY: the addresses come from user32 and match the documented signatures.
    let (create_station, get_station, set_station, create_desktop): (
        CreateStationFn,
        StationFn,
        SetStationFn,
        CreateDesktopFn,
    ) = unsafe {
        (
            std::mem::transmute_copy(&create_station),
            std::mem::transmute_copy(&get_station),
            std::mem::transmute_copy(&set_station),
            std::mem::transmute_copy(&create_desktop),
        )
    };
    let station_attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: station_descriptor,
        bInheritHandle: windows::Win32::Foundation::FALSE,
    };
    let last_error = || unsafe { windows::Win32::Foundation::GetLastError() }.0;
    // SAFETY: a null name selects the logon-session station; the attributes outlive the call.
    guard.station = unsafe {
        create_station(
            PCWSTR::null(),
            0,
            WINSTA_ALL | READ_CONTROL | WRITE_DAC,
            &station_attributes,
        )
    };
    if guard.station.is_null() {
        return Err(fail(
            "windows child station creation failed",
            Some(last_error()),
        ));
    }
    let current = object_sddl(guard.station)
        .ok_or_else(|| fail("windows child station security read failed", None))?;
    // The station may exist already (Windows' template, an older build's grants, another tree):
    // plan it to the same shape the creation above gives (deny for E first, E's mask, nobody
    // else) and refuse anything looser than the template.
    let live = live_installs(&other_installs(&current, owner, &logon, environment))?;
    let plan = plan_session_station(&current, owner, &logon, environment, &live)?;
    if plan.raise_label {
        // An earlier build labelled the station Low; back to the default medium label so
        // Low processes of the user get no write-class right on it. Needs WRITE_OWNER (the
        // logon SID's template grant, or the older build's owner entry): done before the DACL.
        // SAFETY: as above; the second handle is closed before returning.
        let labeller = unsafe { create_station(PCWSTR::null(), 0, WRITE_OWNER, std::ptr::null()) };
        if labeller.is_null() {
            return Err(fail(
                "windows child station label failed",
                Some(last_error()),
            ));
        }
        let raised = apply_sddl(labeller, MEDIUM_LABEL_SDDL, true);
        close_user_object(labeller, false);
        raised.map_err(|code| fail("windows child station label failed", Some(code)))?;
    }
    if plan.changed {
        apply_sddl(guard.station, &plan.dacl, false)
            .map_err(|code| fail("windows child station security failed", Some(code)))?;
    }
    if plan.changed || plan.raise_label {
        let after = object_sddl(guard.station)
            .ok_or_else(|| fail("windows child station security read failed", None))?;
        let again = plan_session_station(&after, owner, &logon, environment, &live)?;
        if again.changed || again.raise_label {
            return Err(fail("windows child station security unverified", None));
        }
    }
    deny_interactive(lib.0, get_station, set_station, environment)?;
    let Some(station_name) = read_station_name(lib.0, guard.station) else {
        return Err(fail(
            "windows child station name failed",
            Some(last_error()),
        ));
    };
    let number = DESKTOP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let desktop_name = format!("wefton-rt-{}-{number}", std::process::id());
    let desktop_wide = mapping::encode_wide_null(&desktop_name);
    let desktop_attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: desktop_descriptor,
        bInheritHandle: windows::Win32::Foundation::FALSE,
    };
    // SAFETY: the station switch is serialised by STATION_LOCK and always restored.
    let (desktop, code) = unsafe {
        let previous = get_station();
        if set_station(guard.station) == 0 {
            return Err(fail(
                "windows child station switch failed",
                Some(last_error()),
            ));
        }
        let desktop = create_desktop(
            PCWSTR(desktop_wide.as_ptr()),
            PCWSTR::null(),
            std::ptr::null(),
            0,
            DESKTOP_ALL,
            &desktop_attributes,
        );
        let code = if desktop.is_null() { last_error() } else { 0 };
        let _ = set_station(previous);
        (desktop, code)
    };
    if desktop.is_null() {
        return Err(fail("windows child desktop creation failed", Some(code)));
    }
    guard.desktop = desktop;
    let desktop_sddl = object_sddl(desktop).unwrap_or_default();
    if !tree_desktop_as_planned(&desktop_sddl, owner, agent) {
        return Err(fail("windows child desktop security unverified", None));
    }
    guard.target = mapping::encode_wide_null(&format!("{station_name}\\{desktop_name}"));
    Ok(guard)
}
