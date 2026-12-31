use super::{CODEX_RUNTIME_ID, refusal, strip_verbatim_prefix};
use std::sync::Mutex;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const WINDOWS_LOGIN_APPROVAL_FILE: &str = "windows-switch-codex.json";
pub const STAGED_LOGIN_PREFIX: &str = "winlogin-staged:";
pub const STAGED_LOGIN_TTL_MS: u64 = 5 * 60 * 1000;

pub fn host_now_utc_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

pub fn host_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

fn login_refused(reason: &'static str, message: &'static str) -> WeftonError {
    refusal(ErrorCode::Forbidden, reason, message)
}

/// Keeps the access check's finding: a login path owned by someone else
/// (`login_owner_mismatch`) and an access list that is not owner-only (`login_acl_unsafe`)
/// have different fixes; security that cannot be read stays `auth_unconfirmed`.
#[cfg(windows)]
fn owner_or_acl(
    error: &WeftonError,
    owner: &'static str,
    acl: &'static str,
) -> wefton_transports::windows_login::WindowsLoginError {
    use wefton_transports::windows_login::WindowsLoginError;
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) if reason == "login_owner_mismatch" => {
            WindowsLoginError::refused("login_owner_mismatch", owner)
        }
        Some(JsonValue::String(reason)) if reason == "auth_unconfirmed" => {
            WindowsLoginError::refused("auth_unconfirmed", "the login security could not be read")
        }
        _ => WindowsLoginError::refused("login_acl_unsafe", acl),
    }
}

pub fn load_windows_approval(
    data_dir: &std::path::Path,
) -> Result<wefton_transports::windows_login::WindowsApproval, WeftonError> {
    use wefton_transports::windows_login::WindowsApproval;
    let path = data_dir.join(WINDOWS_LOGIN_APPROVAL_FILE);
    use std::io::Read;
    const MAX_APPROVAL_BYTES: usize = 64 * 1024;
    let read_error = || {
        login_refused(
            "approval_unreadable",
            "the login approval could not be read",
        )
    };
    let file = open_no_follow(&path, false).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            login_refused(
                "login_missing",
                "no Codex sign-in is approved yet; sign in with `wefton login codex` / 尚未核准 Codex 登入；請用 `wefton login codex` 登入",
            )
        } else {
            read_error()
        }
    })?;
    let mut bytes = Vec::new();
    file.take((MAX_APPROVAL_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| read_error())?;
    if bytes.len() > MAX_APPROVAL_BYTES {
        return Err(login_refused(
            "approval_unreadable",
            "the login approval exceeds its size bound",
        ));
    }
    let document: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| login_refused("approval_unreadable", "the login approval is not JSON"))?;
    let object = document.as_object().ok_or_else(|| {
        login_refused("approval_unreadable", "the login approval is not an object")
    })?;
    let text = |key: &str| {
        object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let secs = |key: &str| {
        object.get(key).and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|text| text.parse::<u64>().ok()))
        })
    };
    let runtime_id = text("runtimeId");
    let approved_root = text("approvedRoot");
    if runtime_id.is_empty() || approved_root.is_empty() {
        return Err(login_refused(
            "approval_unreadable",
            "the login approval names no runtime and root",
        ));
    }
    Ok(WindowsApproval {
        runtime_id,
        approved_root: std::path::PathBuf::from(approved_root),
        volume_serial: secs("volumeSerial").unwrap_or(0),
        file_id: u128::from(secs("fileId").unwrap_or(0)),
        expires_at_utc_secs: if object.contains_key("expiresAtUtc") {
            secs("expiresAtUtc").ok_or_else(read_error)?
        } else {
            WindowsApproval::NO_EXPIRY
        },
        allow_rw_rotate: object
            .get("allowRwRotate")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        descendant_access_accepted: object
            .get("descendantAccessAccepted")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn open_no_follow(path: &std::path::Path, directory: bool) -> std::io::Result<std::fs::File> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unexpected file type or reparse point",
        )
    };
    if reparse_on_path(path).is_some() {
        return Err(invalid());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        // Read-only checks never hold a login against its runtime: a sign-in refresh that
        // rewrites or replaces the file, or a second launch, gets no sharing error.
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if is_reparse(&metadata)
        || !(if directory {
            metadata.is_dir()
        } else {
            metadata.is_file()
        })
    {
        return Err(invalid());
    }
    Ok(file)
}

fn reparse_on_path(path: &std::path::Path) -> Option<&'static str> {
    path.ancestors().enumerate().find_map(|(depth, part)| {
        std::fs::symlink_metadata(part)
            .is_ok_and(|meta| is_reparse(&meta))
            .then_some(if depth == 0 {
                "reparse_dir"
            } else {
                "reparse_ancestor"
            })
    })
}

struct PlanWindowsLoginHost<'a> {
    approval: &'a wefton_transports::windows_login::WindowsApproval,
    reservation: &'a LoginReservation,
    /// The data folder whose sandbox ledger may have granted agents this login.
    #[cfg_attr(not(windows), allow(dead_code))]
    data_dir: &'a str,
}

impl PlanWindowsLoginHost<'_> {
    /// The allow entries the sandbox ledger recorded as written on the login folder, for this
    /// install's agent and login SIDs. The login stays owner-only apart from exactly these
    /// entries (and their inherited copies below the folder): no logon carries these SIDs, only
    /// the restricted token of an agent the owner launched with this login.
    #[cfg(windows)]
    fn granted_entries(&self) -> Vec<crate::win_rt_acl::ops::GrantedEntry> {
        if self.data_dir.is_empty() {
            return Vec::new();
        }
        std::fs::canonicalize(&self.approval.approved_root)
            .ok()
            .and_then(|folder| {
                crate::win_rt_acl::ops::granted_entries(
                    std::path::Path::new(self.data_dir),
                    &folder,
                )
                .ok()
            })
            .unwrap_or_default()
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn owner_sid_of_current_user() -> Result<Vec<usize>, WeftonError> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let io_error = || login_refused("auth_unconfirmed", "the process user could not be read");
    // SAFETY: Query TokenUser into an aligned buffer, then copy the SID before it is dropped.
    unsafe {
        let process = GetCurrentProcess();
        let mut token = HANDLE(std::ptr::null_mut());
        OpenProcessToken(process, TOKEN_QUERY, &mut token).map_err(|_| io_error())?;
        let owned = OwnedHandle::from_raw_handle(token.0);
        let raw = HANDLE(owned.as_raw_handle());
        let mut needed = 0u32;
        let _ = GetTokenInformation(raw, TokenUser, None, 0, &mut needed);
        if needed == 0 || needed > 4096 {
            return Err(io_error());
        }
        let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(
            raw,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
            needed,
            &mut needed,
        )
        .map_err(|_| io_error())?;
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let length = GetLengthSid(user.User.Sid) as usize;
        if length == 0 || length > needed as usize {
            return Err(io_error());
        }
        let mut sid = vec![0usize; length.div_ceil(size_of::<usize>())];
        std::ptr::copy_nonoverlapping(
            user.User.Sid.0.cast::<u8>(),
            sid.as_mut_ptr().cast::<u8>(),
            length,
        );
        Ok(sid)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn dir_identity_windows(
    handle: &std::fs::File,
) -> Result<(u64, u64), wefton_transports::windows_login::WindowsLoginError> {
    use std::os::windows::io::AsRawHandle;
    use wefton_transports::windows_login::WindowsLoginError;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: The handle is live; the info record is written before it is read.
    unsafe {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        GetFileInformationByHandle(HANDLE(handle.as_raw_handle()), &mut info).map_err(|_| {
            WindowsLoginError::refused(
                "auth_unconfirmed",
                "the dedicated directory identity is unavailable",
            )
        })?;
        Ok((
            u64::from(info.dwVolumeSerialNumber),
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        ))
    }
}

#[cfg(windows)]
pub fn dir_identity_of(path: &std::path::Path) -> Result<(u64, u64), WeftonError> {
    let handle = open_no_follow(path, true).map_err(|_| {
        login_refused(
            "login_missing",
            "the dedicated directory could not be opened",
        )
    })?;
    dir_identity_windows(&handle).map_err(|error| error.to_wefton_error())
}

/// The login is owner-only: every allow entry names the owner, or is exactly one of `granted`
/// (an entry the sandbox ledger recorded on the login folder, or its inherited copy on `object`
/// below it), equal on SID, mask and every flag bit.
#[cfg(windows)]
#[allow(unsafe_code)]
fn verify_owner_only_dacl(
    file: &std::fs::File,
    object: &std::path::Path,
    directory: bool,
    granted: &[crate::win_rt_acl::ops::GrantedEntry],
) -> Result<(), WeftonError> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        IsValidSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };
    const ACCESS_ALLOWED: u8 = 0;
    const ACCESS_DENIED: u8 = 1;
    let owner_sid = owner_sid_of_current_user()?;
    // SAFETY: The file and token SID stay live; the returned descriptor owns the ACL and SID.
    unsafe {
        let mut owner = PSID(std::ptr::null_mut());
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        let status = GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner as *mut PSID),
            None,
            Some(&mut dacl as *mut *mut ACL),
            None,
            Some(&mut descriptor as *mut PSECURITY_DESCRIPTOR),
        );
        if status != ERROR_SUCCESS {
            return Err(login_refused(
                "auth_unconfirmed",
                "the login file security could not be read",
            ));
        }
        let owner_sid = PSID(owner_sid.as_ptr().cast_mut().cast());
        let mut outcome = Ok(());
        if owner.0.is_null() || EqualSid(owner, owner_sid).is_err() {
            outcome = Err(login_refused(
                "login_owner_mismatch",
                "the login path is not owned by the current user",
            ));
        } else if dacl.is_null() {
            outcome = Err(login_refused(
                "login_acl_unsafe",
                "the login path grants access to everyone",
            ));
        } else {
            for index in 0..(*dacl).AceCount {
                let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
                if GetAce(dacl, u32::from(index), &mut ace).is_err() || ace.is_null() {
                    outcome = Err(login_refused(
                        "login_acl_unsafe",
                        "the login access list could not be read",
                    ));
                    break;
                }
                let header = &*ace.cast::<ACE_HEADER>();
                let owner_allow = if header.AceType == ACCESS_ALLOWED {
                    let offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
                    let bytes = usize::from(header.AceSize).saturating_sub(offset);
                    if bytes < 8 {
                        false
                    } else {
                        let start = ace.cast::<u8>().add(offset);
                        let subs = usize::from(*start.add(1));
                        if bytes < 8 + 4 * subs {
                            false
                        } else {
                            let sid = PSID(start.cast());
                            let mask = (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask;
                            IsValidSid(sid).as_bool()
                                && (EqualSid(sid, owner).is_ok()
                                    || granted.iter().any(|g| {
                                        g.admits(
                                            object,
                                            directory,
                                            std::slice::from_raw_parts(start, 8 + 4 * subs),
                                            mask,
                                            header.AceFlags,
                                        )
                                    }))
                        }
                    }
                } else {
                    false
                };
                match header.AceType {
                    ACCESS_DENIED => continue,
                    ACCESS_ALLOWED if owner_allow => continue,
                    _ => {
                        outcome = Err(login_refused(
                            "login_acl_unsafe",
                            "the login access list is not owner-only",
                        ));
                        break;
                    }
                }
            }
        }
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        outcome
    }
}

impl wefton_transports::windows_login::WindowsLoginHost for PlanWindowsLoginHost<'_> {
    fn approval(&self) -> &wefton_transports::windows_login::WindowsApproval {
        self.approval
    }

    fn exclusive_use_held(&self) -> bool {
        self.reservation.identity == login_identity(self.approval)
    }

    fn canonical_dedicated_dir(
        &self,
    ) -> Result<std::path::PathBuf, wefton_transports::windows_login::WindowsLoginError> {
        use wefton_transports::windows_login::WindowsLoginError;
        let root = &self.approval.approved_root;
        if !root.is_absolute()
            || root
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            return Err(WindowsLoginError::refused(
                "broad_root",
                "the dedicated directory needs an absolute path",
            ));
        }
        if let Some(reason) = reparse_on_path(root) {
            return Err(WindowsLoginError::refused(
                reason,
                "the approved path traverses a reparse point",
            ));
        }
        let canonical = std::fs::canonicalize(&self.approval.approved_root).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                WindowsLoginError::not_found(
                    "login_missing",
                    wefton_transports::windows_login::CODEX_LOGIN_FOLDER_MISSING,
                )
            } else {
                WindowsLoginError::refused(
                    "auth_unconfirmed",
                    "the dedicated directory is unreadable",
                )
            }
        })?;
        let text = canonical.to_str().ok_or_else(|| {
            WindowsLoginError::refused("approval_unreadable", "the approved root is not text")
        })?;
        Ok(std::path::PathBuf::from(strip_verbatim_prefix(text)))
    }

    fn check_directory(
        &self,
        path: &std::path::Path,
    ) -> Result<
        wefton_transports::windows_login::DirIdentity,
        wefton_transports::windows_login::WindowsLoginError,
    > {
        use wefton_transports::windows_login::WindowsLoginError;
        if path.parent().is_none() || path.file_name().is_none() {
            return Err(WindowsLoginError::refused(
                "broad_root",
                "the dedicated directory must not be a filesystem root",
            ));
        }
        if let Some(reason) = reparse_on_path(path) {
            return Err(WindowsLoginError::refused(
                reason,
                "the dedicated directory path traverses a reparse point",
            ));
        }
        if !path.is_dir() {
            return Err(WindowsLoginError::not_found(
                "login_missing",
                wefton_transports::windows_login::CODEX_LOGIN_FOLDER_MISSING,
            ));
        }
        #[cfg(windows)]
        {
            use wefton_transports::windows_login::DirIdentity;
            let handle = open_no_follow(path, true).map_err(|_| {
                WindowsLoginError::refused(
                    "auth_unconfirmed",
                    "the dedicated directory could not be opened",
                )
            })?;
            let (volume_serial, file_index) = dir_identity_windows(&handle)?;
            verify_owner_only_dacl(&handle, path, true, &self.granted_entries()).map_err(
                |error| {
                    owner_or_acl(
                        &error,
                        "the dedicated directory is not owned by the current user",
                        "the dedicated directory access list is not owner-only",
                    )
                },
            )?;
            Ok(DirIdentity {
                volume_serial,
                file_id: u128::from(file_index),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(WindowsLoginError::unsupported(
                "windows_only",
                "dedicated directory identity needs Windows",
            ))
        }
    }

    fn check_auth_file(
        &self,
        auth_path: &std::path::Path,
    ) -> Result<(), wefton_transports::windows_login::WindowsLoginError> {
        use wefton_transports::windows_login::WindowsLoginError;
        let meta = match std::fs::symlink_metadata(auth_path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(WindowsLoginError::not_found(
                    "login_missing",
                    wefton_transports::windows_login::CODEX_LOGIN_FILE_MISSING,
                ));
            }
            Err(_) => {
                return Err(WindowsLoginError::refused(
                    "auth_unconfirmed",
                    "the login file could not be confirmed",
                ));
            }
        };
        if is_reparse(&meta) {
            return Err(WindowsLoginError::refused(
                "reparse_dir",
                "the login file must not be a link",
            ));
        }
        if !meta.is_file() {
            return Err(WindowsLoginError::refused(
                "auth_unconfirmed",
                "the login file is not a regular file",
            ));
        }
        #[cfg(windows)]
        {
            let handle = open_no_follow(auth_path, false).map_err(|_| {
                WindowsLoginError::refused("auth_unconfirmed", "the login file could not be opened")
            })?;
            verify_owner_only_dacl(&handle, auth_path, false, &self.granted_entries()).map_err(
                |error| {
                    owner_or_acl(
                        &error,
                        "the login file is not owned by the current user",
                        "the login file access list is not owner-only",
                    )
                },
            )?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = auth_path;
            Err(WindowsLoginError::unsupported(
                "windows_only",
                "login file checks need Windows",
            ))
        }
    }
}

type LoginIdentity = (u64, u128);
type Approval = wefton_transports::windows_login::WindowsApproval;
type Login = wefton_transports::windows_login::WindowsLogin;

fn login_identity(approval: &Approval) -> LoginIdentity {
    (approval.volume_serial, approval.file_id)
}

#[derive(Debug)]
struct LoginReservation {
    identity: LoginIdentity,
    #[cfg(windows)]
    _kernel: std::os::windows::io::OwnedHandle,
}

#[cfg(not(windows))]
static LOGIN_ROOTS: Mutex<std::collections::BTreeSet<LoginIdentity>> =
    Mutex::new(std::collections::BTreeSet::new());

impl LoginReservation {
    fn acquire(approval: &Approval) -> Result<Self, WeftonError> {
        let identity = login_identity(approval);
        let busy = || {
            login_refused(
                "exclusive_use_not_held",
                "another turn holds this dedicated login",
            )
        };
        #[cfg(windows)]
        {
            let kernel = reserve_native(identity).ok_or_else(busy)?;
            Ok(Self {
                identity,
                _kernel: kernel,
            })
        }
        #[cfg(not(windows))]
        {
            if !LOGIN_ROOTS.lock().map_err(|_| busy())?.insert(identity) {
                return Err(busy());
            }
            Ok(Self { identity })
        }
    }
}

#[cfg(windows)]
pub fn reserve_windows_login_identity(
    volume: u64,
    file: u64,
) -> Option<std::os::windows::io::OwnedHandle> {
    reserve_native((volume, u128::from(file)))
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn reserve_native((volume, file): LoginIdentity) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, SetLastError,
    };
    use windows::Win32::System::Threading::CreateEventW;
    use windows::core::PCWSTR;
    let name = format!(r"Global\Wefton-Codex-Login-{volume:016x}-{file:032x}");
    let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
    // SAFETY: The name is NUL terminated and the returned handle is wrapped exactly once.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let handle = CreateEventW(None, true, false, PCWSTR(wide.as_ptr())).ok()?;
        let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let owned = OwnedHandle::from_raw_handle(handle.0);
        (!already_exists).then_some(owned)
    }
}

#[cfg(not(windows))]
impl Drop for LoginReservation {
    fn drop(&mut self) {
        if let Ok(mut roots) = LOGIN_ROOTS.lock() {
            roots.remove(&self.identity);
        }
    }
}

#[derive(Debug)]
pub struct StagedWindowsLogin {
    login: Login,
    approval: Approval,
    staged_at_ms: u64,
    data_dir: String,
    approval_from_disk: bool,
    reservation: LoginReservation,
}

#[cfg(windows)]
pub(crate) fn staged_codex_home(staged: &StagedWindowsLogin) -> Option<&std::path::Path> {
    match &staged.login {
        Login::InPlace { codex_home, .. } => Some(codex_home),
        _ => None,
    }
}

#[cfg(windows)]
impl StagedWindowsLogin {
    pub(crate) fn into_reservation(self) -> std::os::windows::io::OwnedHandle {
        self.reservation._kernel
    }
}

static STAGED_LOGINS: Mutex<std::collections::BTreeMap<String, StagedWindowsLogin>> =
    Mutex::new(std::collections::BTreeMap::new());

fn staged_logins(
    now_ms: u64,
) -> Option<std::sync::MutexGuard<'static, std::collections::BTreeMap<String, StagedWindowsLogin>>>
{
    let mut logins = STAGED_LOGINS.lock().ok()?;
    logins.retain(|_, staged| now_ms.saturating_sub(staged.staged_at_ms) <= STAGED_LOGIN_TTL_MS);
    Some(logins)
}

pub fn stage_windows_login(
    key: &str,
    data_dir: &str,
    login: Login,
    approval: Approval,
    now_ms: u64,
) -> Result<(), WeftonError> {
    drop(staged_logins(now_ms));
    let staged = reserve_login(data_dir, approval, now_ms, false, |_| Ok(login))?;
    insert_staged(key, staged, now_ms)
}

fn insert_staged(key: &str, staged: StagedWindowsLogin, now_ms: u64) -> Result<(), WeftonError> {
    let failed = || login_refused("login_stage_failed", "could not stage a lease-bound login");
    let mut logins = staged_logins(now_ms).ok_or_else(failed)?;
    if key.is_empty() || logins.contains_key(key) {
        return Err(failed());
    }
    logins.insert(key.to_owned(), staged);
    Ok(())
}

fn reserve_login(
    data_dir: &str,
    approval: Approval,
    now_ms: u64,
    approval_from_disk: bool,
    select: impl FnOnce(&PlanWindowsLoginHost<'_>) -> Result<Login, WeftonError>,
) -> Result<StagedWindowsLogin, WeftonError> {
    // A turn killed mid-run leaves its sandbox grants (on the dedicated login
    // folder, the work root and the other granted roots) in place, and the
    // login folder no longer reads owner-only. Grants recorded for a launch
    // whose owning process is gone are removed first; a live launch's grants
    // stay, and anything that cannot be settled keeps the check below strict.
    if !data_dir.is_empty() {
        let _ = crate::win_mxc_os::reconcile(std::path::Path::new(data_dir));
    }
    let reservation = LoginReservation::acquire(&approval)?;
    let login = select(&PlanWindowsLoginHost {
        approval: &approval,
        reservation: &reservation,
        data_dir,
    })?;
    if data_dir.is_empty() || !login_matches(&login, &approval) {
        return Err(login_refused(
            "login_stage_failed",
            "could not reserve the dedicated login",
        ));
    }
    Ok(StagedWindowsLogin {
        login,
        approval,
        staged_at_ms: now_ms,
        data_dir: data_dir.into(),
        approval_from_disk,
        reservation,
    })
}

fn login_matches(login: &Login, approval: &Approval) -> bool {
    matches!(login, Login::InPlace { volume_serial, file_id, expires_at_utc_secs, allow_rw_rotate, .. }
        if (*volume_serial, *file_id) == login_identity(approval)
            && *expires_at_utc_secs == approval.expires_at_utc_secs
            && *allow_rw_rotate == approval.allow_rw_rotate)
}

pub fn take_staged_windows_login(key: &str, now_ms: u64) -> Option<StagedWindowsLogin> {
    staged_logins(now_ms)?.remove(key)
}

pub fn staged_windows_login_count() -> usize {
    STAGED_LOGINS.lock().map(|table| table.len()).unwrap_or(0)
}

pub fn authorize_staged_windows_launch(
    staged: &StagedWindowsLogin,
    now_utc_secs: u64,
) -> Result<
    wefton_transports::windows_login::WindowsLaunch,
    wefton_transports::windows_login::WindowsLoginError,
> {
    use wefton_transports::windows_login::WindowsLoginError;
    if staged.approval_from_disk {
        let current = load_windows_approval(std::path::Path::new(&staged.data_dir)).map_err(|error| {
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "login_missing") {
                WindowsLoginError::not_found("login_missing", "the Windows login approval is missing")
            } else {
                WindowsLoginError::refused("approval_unreadable", "the Windows login approval could not be read")
            }
        })?;
        if current != staged.approval {
            return Err(WindowsLoginError::refused(
                "approval_mismatch",
                "the Windows login approval changed before launch",
            ));
        }
    }
    let host = PlanWindowsLoginHost {
        approval: &staged.approval,
        reservation: &staged.reservation,
        data_dir: &staged.data_dir,
    };
    wefton_transports::windows_login::authorize_windows_launch(&staged.login, now_utc_secs, &host)
}

#[cfg(windows)]
pub(crate) fn verify_staged_directory(
    staged: &StagedWindowsLogin,
    data_dir: &str,
) -> Result<(), wefton_transports::windows_login::WindowsLoginError> {
    use wefton_transports::windows_login::{WindowsLoginError, WindowsLoginHost};
    let host = PlanWindowsLoginHost {
        approval: &staged.approval,
        reservation: &staged.reservation,
        data_dir: &staged.data_dir,
    };
    if staged.data_dir != data_dir {
        return Err(WindowsLoginError::refused(
            "approval_mismatch",
            "the dedicated login belongs to a different data root",
        ));
    }
    let Login::InPlace {
        codex_home,
        volume_serial,
        file_id,
        ..
    } = &staged.login
    else {
        return Err(WindowsLoginError::refused(
            "approval_mismatch",
            "Codex needs a dedicated login directory",
        ));
    };
    let checked = host.canonical_dedicated_dir()?;
    let identity = host.check_directory(&checked)?;
    if codex_home != &checked
        || (*volume_serial, *file_id) != (identity.volume_serial, identity.file_id)
    {
        return Err(WindowsLoginError::refused(
            "approval_mismatch",
            "the dedicated login directory changed before launch",
        ));
    }
    host.check_auth_file(&checked.join("auth.json"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsLoginSelection {
    pub key: String,
    pub access_ref: String,
    pub codex_home: std::path::PathBuf,
    pub expires_at_utc_secs: u64,
}

pub(crate) fn select_codex_login(
    data_dir: &std::path::Path,
    now_utc_secs: u64,
    now_ms: u64,
) -> Result<StagedWindowsLogin, WeftonError> {
    use wefton_transports::windows_login::select_windows_login;
    let approval = load_windows_approval(data_dir)?;
    if approval.runtime_id != CODEX_RUNTIME_ID {
        return Err(login_refused(
            "approval_mismatch",
            "the approval record names a different runtime",
        ));
    }
    reserve_login(
        &data_dir.to_string_lossy(),
        approval,
        now_ms,
        true,
        |host| {
            select_windows_login(
                CODEX_RUNTIME_ID,
                &std::collections::BTreeMap::new(),
                now_utc_secs,
                host,
            )
            .map_err(|error| error.to_wefton_error())
        },
    )
}

#[cfg(windows)]
pub fn inspect_codex_login(
    data_dir: &std::path::Path,
    now_utc_secs: u64,
) -> Result<(), WeftonError> {
    select_codex_login(data_dir, now_utc_secs, host_now_ms()).map(|_| ())
}

pub fn select_and_stage_codex_login(
    data_dir: &std::path::Path,
    lease_id: &str,
    now_utc_secs: u64,
) -> Result<WindowsLoginSelection, WeftonError> {
    let now_ms = host_now_ms();
    drop(staged_logins(now_ms));
    let staged = select_codex_login(data_dir, now_utc_secs, now_ms)?;
    let Login::InPlace {
        codex_home,
        expires_at_utc_secs,
        ..
    } = &staged.login
    else {
        return Err(login_refused(
            "login_mode_not_supported_on_windows",
            "Codex selects only the dedicated directory login",
        ));
    };
    let codex_home = codex_home.clone();
    let expires_at_utc_secs = *expires_at_utc_secs;
    insert_staged(lease_id, staged, now_ms)?;
    Ok(WindowsLoginSelection {
        key: lease_id.to_string(),
        access_ref: format!("{STAGED_LOGIN_PREFIX}{lease_id}"),
        codex_home,
        expires_at_utc_secs,
    })
}

pub fn staged_key_from_access_ref(access_ref: &str) -> Option<&str> {
    access_ref
        .strip_prefix(STAGED_LOGIN_PREFIX)
        .filter(|key| !key.is_empty())
}

#[cfg(all(test, windows))]
mod login_share_tests {
    use super::open_no_follow;

    /// A login file held open by a check does not block its runtime: the file can be rewritten,
    /// replaced by rename (a sign-in refresh) and opened again by a second launch meanwhile.
    #[test]
    fn a_checked_login_file_can_be_refreshed_and_reopened() {
        let root = std::env::temp_dir().join(format!("wefton-login-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let auth = root.join("auth.json");
        std::fs::write(&auth, b"{}").unwrap();
        let held = open_no_follow(&auth, false).expect("check opens the login file");
        std::fs::write(&auth, b"{\"refreshed\":1}").expect("rewrite while held");
        let next = root.join("auth.json.new");
        std::fs::write(&next, b"{\"refreshed\":2}").unwrap();
        std::fs::rename(&next, &auth).expect("replace while held");
        let second = open_no_follow(&auth, false).expect("a second launch opens it too");
        drop((held, second));
        assert_eq!(std::fs::read(&auth).unwrap(), b"{\"refreshed\":2}");
        let folder = open_no_follow(&root, true).expect("the folder opens");
        std::fs::write(root.join("other.json"), b"{}").expect("write next to it");
        drop(folder);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
