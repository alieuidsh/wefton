use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[path = "win_space_acl.rs"]
mod win_space_acl;

#[cfg(all(test, target_os = "windows"))]
pub(crate) use win_space_acl::DURABILITY_FAIL;
pub use win_space_acl::{
    AccessClass, AceKind, AceRecord, AppliedGrant, ClearedGrant, ObjectIdentity, OwnerIdentity,
    OwnerState, ReconcileOutcome, RemoveResult, RetainedEntry, SpaceRoot, SpaceSpec,
    WinSpaceGrants, capture_identity, clear_record, current_owner_identity, ledger_path_for,
    platform_effective_rights, process_creation, profile_sid, reconcile,
};
#[cfg(target_os = "windows")]
pub(crate) use win_space_acl::{ControlDir, ControlLock};
#[cfg(target_os = "windows")]
pub use win_space_acl::{OwnedJobTeardownV1, reconcile_with_teardown, set_grant_audit_mirror};

#[cfg(target_os = "windows")]
pub fn acquire_owned_space_grants(
    spec: SpaceSpec,
    job: &mut wefton_process::win_process::JobObject,
) -> Result<WinSpaceGrants, WeftonError> {
    WinSpaceGrants::acquire_for_job(spec, job)
}

#[cfg(target_os = "windows")]
pub fn terminate_owned_space_job(
    grants: &WinSpaceGrants,
    job: wefton_process::win_process::JobObject,
    deadline: std::time::Instant,
) -> Result<OwnedJobTeardownV1, WeftonError> {
    OwnedJobTeardownV1::stop(grants, job, deadline)
}

#[cfg(target_os = "windows")]
pub fn verify_host_only_directory(path: &std::path::Path) -> Result<(), WeftonError> {
    win_space_acl::verify_host_only_directory(path)
}

/// A host-only folder under the data folder that restricted agents may still read: besides the
/// owner, SYSTEM and Administrators, only the exact allow entries the sandbox ledger recorded as
/// written on this folder (equal on SID, mask and every flag bit) may appear, and only when they
/// cannot change it (a runtime image inside it, or a folder above one, gets read and list
/// rights at the agent's launch).
#[cfg(target_os = "windows")]
pub fn verify_host_only_directory_under(
    data: &std::path::Path,
    path: &std::path::Path,
) -> Result<(), WeftonError> {
    let entries = crate::win_rt_acl::ops::granted_entries(data, path)?;
    win_space_acl::verify_host_only_directory_reading(path, &|sid, mask, flags| {
        entries
            .iter()
            .any(|e| e.admits(path, true, sid, mask, flags))
    })
}

#[cfg(target_os = "windows")]
pub fn create_host_only_directory(
    parent: &std::path::Path,
    name: &str,
) -> Result<ObjectIdentity, WeftonError> {
    win_space_acl::create_host_only_directory(parent, name)
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedRun {
    pub exit_code: u32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

#[cfg(target_os = "windows")]
pub fn with_throwaway_profile<R>(
    tag: &str,
    body: impl FnOnce() -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    with_throwaway_profile_inner(tag, None, body)
}

#[cfg(target_os = "windows")]
pub fn with_throwaway_profile_at<R>(
    tag: &str,
    end: std::time::Instant,
    body: impl FnOnce() -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    with_throwaway_profile_inner(tag, Some(end), body)
}

#[cfg(target_os = "windows")]
fn with_throwaway_profile_inner<R>(
    tag: &str,
    end: Option<std::time::Instant>,
    body: impl FnOnce() -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    struct Guard<'a> {
        tag: &'a str,
        disarmed: bool,
    }
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            if !self.disarmed {
                let _ = delete_profile(self.tag);
            }
        }
    }
    if end.is_some_and(|end| std::time::Instant::now() >= end) {
        return Err(os_error(
            "deadline_exceeded",
            "windows capture deadline elapsed before profile setup",
        ));
    }
    create_profile(tag)?;
    if end.is_some_and(|end| std::time::Instant::now() >= end) {
        let _ = delete_profile(tag);
        return Err(os_error(
            "deadline_exceeded",
            "windows capture deadline elapsed during profile setup",
        ));
    }
    let mut guard = Guard {
        tag,
        disarmed: false,
    };
    let outcome = body();
    let deleted = delete_profile(tag);
    guard.disarmed = true;
    check_throwaway_cleanup(deleted)?;
    outcome
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn check_throwaway_cleanup(deleted: bool) -> Result<(), WeftonError> {
    if !deleted {
        return Err(os_error(
            "profile_cleanup_failed",
            "appcontainer profile was not fully removed",
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn with_throwaway_profile<R>(
    _tag: &str,
    body: impl FnOnce() -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    body()
}

#[cfg(not(target_os = "windows"))]
pub fn with_throwaway_profile_at<R>(
    _tag: &str,
    _end: std::time::Instant,
    body: impl FnOnce() -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    body()
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub(crate) fn derive_appcontainer_sid(profile_tag: &str) -> Result<Vec<u8>, WeftonError> {
    use windows::Win32::Security::{FreeSid, GetLengthSid, PSID};
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::PCWSTR;
    type DeriveFn = unsafe extern "system" fn(PCWSTR, *mut PSID) -> windows::core::HRESULT;
    let wide: Vec<u16> = profile_tag
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` outlives the load; the module is freed on every path.
    unsafe {
        let userenv: Vec<u16> = "userenv.dll"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let lib = LoadLibraryExW(PCWSTR(userenv.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|_| os_error("profile_sid_failed", "userenv.dll is unavailable"))?;
        let address = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"DeriveAppContainerSidFromAppContainerName".as_ptr() as *const u8),
        );
        let bytes = match address {
            Some(function) => {
                let derive: DeriveFn = std::mem::transmute_copy(&function);
                let mut sid = PSID(std::ptr::null_mut());
                if (derive)(PCWSTR(wide.as_ptr()), &mut sid).is_err() || sid.0.is_null() {
                    if !sid.0.is_null() {
                        let _ = FreeSid(sid);
                    }
                    None
                } else {
                    // SAFETY: `sid` is a valid SID from Derive; copy its
                    let len = GetLengthSid(sid) as usize;
                    let mut bytes = vec![0u8; len];
                    std::ptr::copy_nonoverlapping(sid.0 as *const u8, bytes.as_mut_ptr(), len);
                    let _ = FreeSid(sid);
                    Some(bytes)
                }
            }
            None => None,
        };
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        bytes.ok_or_else(|| os_error("profile_sid_failed", "appcontainer SID derivation failed"))
    }
}

#[cfg(not(target_os = "windows"))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn derive_appcontainer_sid(_profile_tag: &str) -> Result<Vec<u8>, WeftonError> {
    Err(os_error(
        "windows_only",
        "appcontainer SIDs are unavailable on this platform",
    ))
}

pub(crate) fn derive_sid_for_acl(profile: &str) -> Result<Vec<u8>, WeftonError> {
    derive_appcontainer_sid(profile)
}

#[cfg(target_os = "windows")]
pub fn run_in_job_capture(
    program: &str,
    argv: &[String],
    env: &BTreeMap<String, String>,
    cwd: &std::path::Path,
    deadline_ms: u64,
    profile_tag: &str,
) -> Result<CapturedRun, WeftonError> {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(deadline_ms);
    run_in_job_capture_at(program, argv, env, cwd, end, profile_tag)
}

#[cfg(target_os = "windows")]
pub fn run_in_job_capture_at(
    program: &str,
    argv: &[String],
    env: &BTreeMap<String, String>,
    cwd: &std::path::Path,
    end: std::time::Instant,
    profile_tag: &str,
) -> Result<CapturedRun, WeftonError> {
    run_in_job_capture_with_stdin_at(
        program,
        argv,
        env,
        cwd,
        wefton_process::bounded::BoundedStdin::Null,
        end,
        profile_tag,
    )
}

#[cfg(target_os = "windows")]
pub fn run_in_job_capture_with_stdin(
    program: &str,
    argv: &[String],
    env: &BTreeMap<String, String>,
    cwd: &std::path::Path,
    stdin: wefton_process::bounded::BoundedStdin,
    deadline_ms: u64,
    profile_tag: &str,
) -> Result<CapturedRun, WeftonError> {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(deadline_ms);
    run_in_job_capture_with_stdin_at(program, argv, env, cwd, stdin, end, profile_tag)
}

#[cfg(target_os = "windows")]
fn run_in_job_capture_with_stdin_at(
    program: &str,
    argv: &[String],
    env: &BTreeMap<String, String>,
    cwd: &std::path::Path,
    stdin: wefton_process::bounded::BoundedStdin,
    end: std::time::Instant,
    profile_tag: &str,
) -> Result<CapturedRun, WeftonError> {
    if std::time::Instant::now() >= end {
        return Err(os_error(
            "deadline_exceeded",
            "windows capture deadline elapsed during profile setup",
        ));
    }
    let appcontainer_sid = derive_appcontainer_sid(profile_tag)?;
    let environment: wefton_contracts::child_env::ChildEnvironment =
        env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let budget = end.saturating_duration_since(std::time::Instant::now());
    if budget.is_zero() {
        return Err(os_error(
            "deadline_exceeded",
            "windows capture deadline elapsed during profile setup",
        ));
    }
    let cleanup = std::time::Duration::from_secs(1).min(budget / 2);
    let outcome = wefton_process::bounded::run_bounded(wefton_process::bounded::BoundedSpec {
        program: program.to_string(),
        args: argv.to_vec(),
        env: environment,
        cwd: cwd.to_path_buf(),
        stdin,
        timeout: budget - cleanup,
        cleanup,
        max_output: (8 << 20) + (1 << 20),
        stdout_cap: 8 << 20,
        stderr_cap: 1 << 20,
        appcontainer_sid: Some(appcontainer_sid),
    });
    if outcome.output_overflow {
        return Err(os_error(
            "output_overflow",
            "windows child output exceeded the capture cap",
        ));
    }
    if outcome.spawn_error.as_deref() == Some("job_create_failed") {
        return Err(os_error(
            "job_create_failed",
            &format!(
                "windows job creation failed: {}",
                outcome.spawn_detail.as_deref().unwrap_or_default()
            ),
        ));
    }
    if let wefton_process::bounded::BoundedCleanup::Unconfirmed(detail) = &outcome.cleanup {
        return Err(os_error(
            "cleanup_unconfirmed",
            &format!("windows job cleanup unconfirmed: {detail}"),
        ));
    }
    if let Some(detail) = &outcome.spawn_detail {
        return Err(os_error(
            "spawn_failed",
            &format!("windows child spawn failed: {detail}"),
        ));
    }
    Ok(CapturedRun {
        exit_code: if outcome.timed_out {
            1
        } else {
            outcome.exit_code().map(|code| code as u32).unwrap_or(1)
        },
        stdout: outcome.stdout,
        stderr: outcome.stderr,
        timed_out: outcome.timed_out,
    })
}

#[cfg(not(target_os = "windows"))]
pub fn run_in_job_capture(
    _program: &str,
    _argv: &[String],
    _env: &BTreeMap<String, String>,
    _cwd: &std::path::Path,
    _deadline_ms: u64,
    _profile_tag: &str,
) -> Result<CapturedRun, WeftonError> {
    Err(os_error(
        "windows_only",
        "windows job capture is unavailable on this platform",
    ))
}

#[cfg(not(target_os = "windows"))]
pub fn run_in_job_capture_at(
    _program: &str,
    _argv: &[String],
    _env: &BTreeMap<String, String>,
    _cwd: &std::path::Path,
    _end: std::time::Instant,
    _profile_tag: &str,
) -> Result<CapturedRun, WeftonError> {
    Err(os_error(
        "windows_only",
        "windows job capture is unavailable on this platform",
    ))
}

#[cfg(target_os = "windows")]
pub fn no_leftovers(tag: &str) -> bool {
    crate::win_probe_os::ensure_appcontainer_profile_absent(tag)
        && !std::env::temp_dir()
            .join(format!("{tag}-junction"))
            .exists()
}

#[cfg(not(target_os = "windows"))]
pub fn no_leftovers(_tag: &str) -> bool {
    true
}

/// The folder of a live throwaway profile: the only place its AppContainer child can write.
#[cfg(target_os = "windows")]
pub fn throwaway_profile_folder(tag: &str) -> Result<std::path::PathBuf, WeftonError> {
    wefton_process::win_process::checked_appcontainer_profile(&derive_appcontainer_sid(tag)?)
}

#[cfg(all(test, windows))]
pub(crate) struct LiveTree {
    #[cfg(target_os = "windows")]
    job: wefton_process::win_process::JobObject,
    #[cfg(target_os = "windows")]
    child: wefton_process::win_process::OwnedProcessHandle,
}

#[cfg(all(target_os = "windows", test))]
impl LiveTree {
    pub(crate) fn new(
        job: wefton_process::win_process::JobObject,
        child: wefton_process::win_process::OwnedProcessHandle,
    ) -> Self {
        LiveTree { job, child }
    }

    pub(crate) fn pid(&self) -> u32 {
        wefton_process::win_process::owned_process_id(&self.child)
    }

    pub(crate) fn job(&self) -> &wefton_process::win_process::JobObject {
        &self.job
    }
}

#[cfg(all(test, windows))]
impl Drop for LiveTree {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let _ = wefton_process::win_process::terminate_job(&self.job, deadline);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = self;
        }
    }
}

#[path = "win_mxc_space.rs"]
mod space;
pub use space::{
    MAX_WRITABLE_ROOTS, WritableRootSpace, WritableRootsReport, check_writable_roots_free_space,
};

#[cfg(test)]
pub fn is_tree_live(tree_id: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        match create_profile(tree_id) {
            Ok(()) => {
                delete_profile(tree_id);
                false
            }
            Err(_) => true,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = tree_id;
        false
    }
}

#[cfg(test)]
pub fn close_mxc_tree(tree_id: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        delete_profile(tree_id);
        no_leftovers(tree_id)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = tree_id;
        false
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn create_profile(tag: &str) -> Result<(), WeftonError> {
    #[cfg(target_os = "windows")]
    {
        create_appcontainer_profile(tag)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = tag;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub struct OwnedSpaceProfile {
    job: wefton_process::win_process::JobObject,
    grants: WinSpaceGrants,
}

#[cfg(target_os = "windows")]
impl OwnedSpaceProfile {
    pub fn provision(
        mut spec: SpaceSpec,
        job: wefton_process::win_process::JobObject,
        metadata_ancestors: bool,
    ) -> Result<Self, WeftonError> {
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| os_error("profile_create_failed", "profile nonce unavailable"))?;
        spec.profile_name = format!("wefton-owned-{:032x}", u128::from_ne_bytes(nonce));
        Self::provision_named(spec, job, metadata_ancestors)
    }

    pub(crate) fn provision_named(
        mut spec: SpaceSpec,
        mut job: wefton_process::win_process::JobObject,
        metadata_ancestors: bool,
    ) -> Result<Self, WeftonError> {
        spec.sid = profile_sid(&spec.profile_name)?;
        let grants = WinSpaceGrants::acquire_owned(spec, &mut job, metadata_ancestors)?;
        create_profile(&grants.spec().profile_name)?;
        Ok(Self { job, grants })
    }

    pub fn job(&self) -> &wefton_process::win_process::JobObject {
        &self.job
    }

    pub fn grants(&self) -> &WinSpaceGrants {
        &self.grants
    }

    pub fn close(self, deadline: std::time::Instant) -> Result<(), WeftonError> {
        let proof = terminate_owned_space_job(&self.grants, self.job, deadline)?;
        let reconciled = reconcile_with_teardown(&self.grants.spec().data_root, &proof)?;
        if reconciled.cleaned == 0
            || reconciled.profiles_cleared == 0
            || !matches!(
                std::fs::symlink_metadata(self.grants.ledger_path()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            )
        {
            return Err(os_error(
                "profile_cleanup_unconfirmed",
                "owned profile ledger remains",
            ));
        }
        Ok(())
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn delete_profile(tag: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        delete_appcontainer_profile(tag)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = tag;
        true
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn create_appcontainer_profile(tag: &str) -> Result<(), WeftonError> {
    use windows::Win32::Security::PSID;
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{HRESULT, PCWSTR};
    type CreateFn = unsafe extern "system" fn(
        PCWSTR,
        PCWSTR,
        PCWSTR,
        *const std::ffi::c_void,
        u32,
        *mut PSID,
    ) -> HRESULT;
    let wide: Vec<u16> = tag.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` outlives the load; the module is freed on every path below.
    unsafe {
        let lib = LoadLibraryExW(
            PCWSTR(
                "userenv.dll"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect::<Vec<u16>>()
                    .as_ptr(),
            ),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .map_err(|_| os_error("profile_create_failed", "userenv.dll is unavailable"))?;
        let address = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"CreateAppContainerProfile".as_ptr() as *const u8),
        );
        let created = match address {
            Some(function) => {
                let create: CreateFn = std::mem::transmute_copy(&function);
                let mut sid = PSID(std::ptr::null_mut());
                let ok = (create)(
                    PCWSTR(wide.as_ptr()),
                    PCWSTR(wide.as_ptr()),
                    PCWSTR(wide.as_ptr()),
                    std::ptr::null(),
                    0,
                    &mut sid,
                )
                .is_ok();
                if !sid.0.is_null() {
                    let _ = windows::Win32::Security::FreeSid(sid);
                }
                ok
            }
            None => false,
        };
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        if created {
            Ok(())
        } else {
            Err(os_error(
                "profile_create_failed",
                "appcontainer profile creation failed",
            ))
        }
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn delete_appcontainer_profile(tag: &str) -> bool {
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::PCWSTR;
    type DeleteFn = unsafe extern "system" fn(PCWSTR) -> windows::core::HRESULT;
    let wide: Vec<u16> = tag.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` outlives the call; the module is freed on every path.
    unsafe {
        let lib = LoadLibraryExW(
            PCWSTR(
                "userenv.dll"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect::<Vec<u16>>()
                    .as_ptr(),
            ),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        let Ok(lib) = lib else { return false };
        let address = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"DeleteAppContainerProfile".as_ptr() as *const u8),
        );
        let deleted = match address {
            Some(function) => {
                let delete: DeleteFn = std::mem::transmute_copy(&function);
                (delete)(PCWSTR(wide.as_ptr())).is_ok()
            }
            None => false,
        };
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        deleted
    }
}

fn os_error(reason: &str, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        ErrorCode::IoError,
        message,
        &details,
        &held_value_registry(),
    )
}

#[cfg(test)]
#[path = "win_mxc_os_tests.rs"]
mod os_tests;
