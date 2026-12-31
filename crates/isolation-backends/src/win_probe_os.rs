use crate::win_probe_launch::{WinLaunchCapability, WinLaunchCheck};
use windows::Win32::Security::PSID;
use windows::core::{HRESULT, PCWSTR};

const TEMP_PREFIX: &str = "wefton-w1-";

pub fn probe_tag(request_id: &str) -> String {
    let mut kept: String = request_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(24)
        .collect();
    if kept.is_empty() {
        kept.push_str("probe");
    }
    format!("{TEMP_PREFIX}{kept}-{}", std::process::id())
}

pub fn run_bounded<T, F>(budget: std::time::Duration, f: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(budget).ok()
}

type AppContainerCreateFn = unsafe extern "system" fn(
    PCWSTR,
    PCWSTR,
    PCWSTR,
    *const std::ffi::c_void,
    u32,
    *mut PSID,
) -> HRESULT;
type AppContainerDeleteFn = unsafe extern "system" fn(PCWSTR) -> HRESULT;

struct UserenvApis {
    create: AppContainerCreateFn,
    delete: AppContainerDeleteFn,
}

#[allow(unsafe_code)]
unsafe fn resolve<T>(lib: windows::Win32::Foundation::HMODULE, name: &[u8]) -> Option<T> {
    use windows::core::PCSTR;
    // SAFETY: `lib` is a live module handle; `name` is a caller-held NUL-terminated

    unsafe {
        windows::Win32::System::LibraryLoader::GetProcAddress(lib, PCSTR(name.as_ptr()))
            .map(|address| std::mem::transmute_copy::<_, T>(&address))
    }
}

#[allow(unsafe_code)]
fn with_userenv_apis<R>(f: impl FnOnce(&UserenvApis) -> R) -> Option<R> {
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    // SAFETY: `wide` is alive for the load; the handle is freed below on every path.
    unsafe {
        let wide: Vec<u16> = "userenv.dll"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let lib = LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let create: AppContainerCreateFn = match resolve(lib, b"CreateAppContainerProfile\0") {
            Some(create) => create,
            None => {
                let _ = FreeLibrary(lib);
                return None;
            }
        };
        let delete: AppContainerDeleteFn = match resolve(lib, b"DeleteAppContainerProfile\0") {
            Some(delete) => delete,
            None => {
                let _ = FreeLibrary(lib);
                return None;
            }
        };
        let out = f(&UserenvApis { create, delete });
        let _ = FreeLibrary(lib);
        Some(out)
    }
}

#[allow(unsafe_code)]
pub fn delete_appcontainer_profile_code(tag: &str) -> Option<i32> {
    let wide: Vec<u16> = tag.encode_utf16().chain(std::iter::once(0)).collect();
    with_userenv_apis(|apis| {
        // SAFETY: `wide` outlives the call; the APIs are valid inside this scope.
        unsafe { (apis.delete)(PCWSTR(wide.as_ptr())).0 }
    })
}

#[allow(unsafe_code)]
pub fn ensure_appcontainer_profile_absent(tag: &str) -> bool {
    use windows::Win32::Security::FreeSid;
    let wide: Vec<u16> = tag.encode_utf16().chain(std::iter::once(0)).collect();
    let outcome = with_userenv_apis(|apis| {
        let mut sid = PSID(std::ptr::null_mut());
        // SAFETY: `wide` outlives the call; the APIs are valid inside this scope.
        let created = unsafe {
            (apis.create)(
                PCWSTR(wide.as_ptr()),
                PCWSTR(wide.as_ptr()),
                PCWSTR(wide.as_ptr()),
                std::ptr::null(),
                0,
                &mut sid,
            )
            .is_ok()
        };
        if !sid.0.is_null() {
            // SAFETY: `sid` came from the create call above.
            unsafe {
                let _ = FreeSid(sid);
            }
        }
        if created {
            return delete_appcontainer_profile_code(tag).is_some_and(|code| code == 0);
        }
        false
    });
    outcome.unwrap_or(true)
}

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
}

#[allow(unsafe_code)]
pub fn system_directory() -> String {
    unsafe {
        let mut buffer = vec![0u16; 1024];
        let written = GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32);
        if written == 0 || written as usize >= buffer.len() {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..written as usize])
    }
}

pub fn system_cmd() -> String {
    let dir = system_directory();
    if dir.is_empty() {
        return String::new();
    }
    format!("{dir}\\cmd.exe")
}

pub fn probe_job_objects(budget: std::time::Duration) -> WinLaunchCheck {
    use WinLaunchCapability::JobObjects;
    let cmd = system_cmd();
    let evidence = if std::path::Path::new(&cmd).is_file() {
        wefton_process::win_process::probe_nested_assignment(&cmd, budget)
    } else {
        Err("jobobject-nesting-spawn-unavailable".into())
    };
    match evidence {
        Ok(()) => WinLaunchCheck::supported(JobObjects, "jobobject-nested-assign+kill-on-close"),
        Err(evidence) => {
            WinLaunchCheck::missing(JobObjects, JobObjects.unavailable_reason(), &evidence)
        }
    }
}

pub fn probe_junction(tag: &str) -> WinLaunchCheck {
    use WinLaunchCapability::Junctions;
    let missing = |evidence_ref: &str| {
        WinLaunchCheck::missing(Junctions, Junctions.unavailable_reason(), evidence_ref)
    };
    let base = std::env::temp_dir().join(format!("{tag}-junction"));
    let target = base.join("target");
    let link = base.join("link");
    let outcome = junction_roundtrip(&base, &target, &link);
    junction_cleanup(&base, &link);
    match outcome {
        Ok(evidence_ref) => WinLaunchCheck::supported(Junctions, &evidence_ref),
        Err(evidence_ref) => missing(&evidence_ref),
    }
}

/// Creates a real junction with the same native call the product uses for its own links, then
/// reads a sentinel back through it. No child process: a shell `mklink` made the same reparse
/// point but put a process start, run and kill on the check's clock, which a busy machine
/// stretched past the check's bound.
fn junction_roundtrip(
    base: &std::path::Path,
    target: &std::path::Path,
    link: &std::path::Path,
) -> Result<String, String> {
    use wefton_host_state::fs_boundary::{CreatedLink, LinkKind, create_link, is_link};
    if base_is_link(base) {
        return Err("junction-base-is-link".to_string());
    }
    let _ = std::fs::remove_dir_all(base);
    std::fs::create_dir_all(target).map_err(|_| "junction-target-create-failed".to_string())?;
    std::fs::write(target.join("sentinel"), b"w1-junction")
        .map_err(|_| "junction-sentinel-write-failed".to_string())?;
    match create_link(target, link, LinkKind::Junction) {
        Ok(CreatedLink::Junction) => {}
        _ => return Err("junction-create-failed".to_string()),
    }
    if !std::fs::symlink_metadata(link).is_ok_and(|metadata| is_link(&metadata)) {
        return Err("junction-not-reparse-point".to_string());
    }
    let back =
        std::fs::read(link.join("sentinel")).map_err(|_| "junction-readback-failed".to_string())?;
    if back != b"w1-junction" {
        return Err("junction-readback-mismatch".to_string());
    }
    Ok("junction-readback".to_string())
}

fn junction_cleanup(base: &std::path::Path, link: &std::path::Path) {
    if base_is_link(base) {
        return;
    }
    let _ = std::fs::remove_dir(link);
    let _ = std::fs::remove_dir_all(base);
}

/// The check's private folder is never removed or entered when something replaced it with a
/// link (symlink, junction or any other reparse point); the link is left alone.
fn base_is_link(base: &std::path::Path) -> bool {
    std::fs::symlink_metadata(base)
        .is_ok_and(|metadata| wefton_host_state::fs_boundary::is_link(&metadata))
}

#[allow(unsafe_code)]
pub fn probe_appcontainer(tag: &str) -> WinLaunchCheck {
    use WinLaunchCapability::AppContainer;
    use windows::Win32::Security::FreeSid;
    let missing = |evidence_ref: &str| {
        WinLaunchCheck::missing(
            AppContainer,
            AppContainer.unavailable_reason(),
            evidence_ref,
        )
    };
    let wide: Vec<u16> = tag.encode_utf16().chain(std::iter::once(0)).collect();
    let outcome = with_userenv_apis(|apis| {
        let name = PCWSTR(wide.as_ptr());
        let mut sid = PSID(std::ptr::null_mut());
        // SAFETY: `wide` outlives the call; the APIs are valid inside this scope.
        let created =
            unsafe { (apis.create)(name, name, name, std::ptr::null(), 0, &mut sid).is_ok() };
        if !created {
            if !sid.0.is_null() {
                // SAFETY: `sid` came from the create call above.
                unsafe {
                    let _ = FreeSid(sid);
                }
            }
            return missing("appcontainer-create-failed");
        }
        // SAFETY: `wide` is still alive; the profile exists exactly when created.
        let code = unsafe { (apis.delete)(name).0 };
        if !sid.0.is_null() {
            // SAFETY: `sid` came from the successful create above.
            unsafe {
                let _ = FreeSid(sid);
            }
        }
        if code == 0 {
            WinLaunchCheck::supported(AppContainer, "appcontainer-create-delete")
        } else {
            missing(&format!("appcontainer-cleanup-hr-{:#010X}", code as u32))
        }
    });
    match outcome {
        Some(check) => check,
        None => missing("appcontainer-api-absent"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_jobs_are_capped_and_system_cmd_is_system32() {
        let cmd = system_cmd();
        assert_eq!(cmd, format!("{}\\cmd.exe", system_directory()), "{cmd}");
        assert!(cmd.to_lowercase().ends_with("\\system32\\cmd.exe"), "{cmd}");
        assert!(std::path::Path::new(&cmd).is_file(), "{cmd}");
        assert!(!system_directory().is_empty());
        let check = probe_job_objects(std::time::Duration::from_secs(10));
        assert!(
            check.supported,
            "job probe not capped/below-normal: {}",
            check.evidence_ref
        );
    }

    #[test]
    fn junction_check_leaves_a_linked_base_and_what_it_points_to_alone() {
        use wefton_host_state::fs_boundary::{CreatedLink, LinkKind, create_link};
        let root = std::env::temp_dir().join(format!("w1-linked-base-{}", std::process::id()));
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("target")).expect("outside folder");
        std::fs::write(elsewhere.join("keep"), b"keep").expect("outside sentinel");
        let base = root.join("base");
        assert!(matches!(
            create_link(&elsewhere, &base, LinkKind::Junction),
            Ok(CreatedLink::Junction)
        ));
        let (target, link) = (base.join("target"), base.join("link"));
        assert_eq!(
            junction_roundtrip(&base, &target, &link),
            Err("junction-base-is-link".to_string())
        );
        junction_cleanup(&base, &link);
        assert!(base_is_link(&base), "the planted link must stay in place");
        assert_eq!(
            std::fs::read(elsewhere.join("keep")).ok().as_deref(),
            Some(&b"keep"[..]),
            "nothing behind the link may be removed"
        );
        assert!(elsewhere.join("target").is_dir());
        assert!(!elsewhere.join("link").exists());
        std::fs::remove_dir(&base).expect("remove the test's own junction");
        std::fs::remove_dir_all(&root).expect("remove the test folder");
    }
}
