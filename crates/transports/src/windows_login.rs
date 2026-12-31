use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::acp_profiles::LoginMode;

pub const CODEX_RUNTIME_ID: &str = "openai.codex";
pub const MUSE_RUNTIME_ID: &str = "meta.muse";
pub const META_API_KEY_NAME: &str = "META_API_KEY";
pub const AUTH_FILE_NAME: &str = "auth.json";

/// The Codex login folder is gone: the fix is the sign-in step.
pub const CODEX_LOGIN_FOLDER_MISSING: &str =
    "the Codex login folder is missing; sign in with `wefton login codex`";
/// The Codex login file is gone: the fix is the sign-in step.
pub const CODEX_LOGIN_FILE_MISSING: &str =
    "the Codex login file is missing; sign in with `wefton login codex`";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsLoginKind {
    NotFound,
    Refused,
    Unsupported,
}

impl WindowsLoginKind {
    pub fn code_text(self) -> &'static str {
        match self {
            WindowsLoginKind::NotFound => "NOT_FOUND",
            WindowsLoginKind::Refused => "REFUSED",
            WindowsLoginKind::Unsupported => "UNSUPPORTED",
        }
    }

    fn to_error_code(self) -> wefton_foundation::core_error::ErrorCode {
        match self {
            WindowsLoginKind::NotFound => wefton_foundation::core_error::ErrorCode::NotFound,
            WindowsLoginKind::Refused => wefton_foundation::core_error::ErrorCode::Forbidden,
            WindowsLoginKind::Unsupported => wefton_foundation::core_error::ErrorCode::Unsupported,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsLoginError {
    kind: WindowsLoginKind,
    reason: &'static str,
    message: &'static str,
}

impl WindowsLoginError {
    fn new(kind: WindowsLoginKind, reason: &'static str, message: &'static str) -> Self {
        Self {
            kind,
            reason,
            message,
        }
    }

    pub fn not_found(reason: &'static str, message: &'static str) -> Self {
        Self::new(WindowsLoginKind::NotFound, reason, message)
    }

    pub fn refused(reason: &'static str, message: &'static str) -> Self {
        Self::new(WindowsLoginKind::Refused, reason, message)
    }

    pub fn unsupported(reason: &'static str, message: &'static str) -> Self {
        Self::new(WindowsLoginKind::Unsupported, reason, message)
    }

    pub fn reason(&self) -> &'static str {
        self.reason
    }

    pub fn kind(&self) -> WindowsLoginKind {
        self.kind
    }

    pub fn message(&self) -> &'static str {
        self.message
    }

    pub fn to_wefton_error(&self) -> wefton_foundation::core_error::WeftonError {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(self.reason.to_string()),
        );
        let zh_tw = windows_login_zh_tw(self.reason, self.message);
        details.insert(
            "message_zh_tw".to_string(),
            wefton_foundation::core_error::JsonValue::String(zh_tw.to_string()),
        );
        let bilingual = format!("{} / {}", self.message, zh_tw);
        wefton_foundation::core_error::wefton_error(
            self.kind.to_error_code(),
            &bilingual,
            &details,
            &wefton_foundation::redact::held_value_registry(),
        )
    }
}

fn windows_login_zh_tw(reason: &str, message: &str) -> &'static str {
    match message {
        CODEX_LOGIN_FOLDER_MISSING => "Codex 登入資料夾不存在；請用 `wefton login codex` 登入。",
        CODEX_LOGIN_FILE_MISSING => "Codex 登入檔案不存在；請用 `wefton login codex` 登入。",
        "META_API_KEY is absent or empty" => "META_API_KEY 不存在或為空。",
        "META_API_KEY has an invalid shape" => "META_API_KEY 格式無效。",
        "no Windows login is configured for an empty runtime" => {
            "空的執行環境沒有設定 Windows 登入。"
        }
        "this runtime has no supported Windows login mode" => {
            "此執行環境沒有支援的 Windows 登入模式。"
        }
        "Codex has no supported Windows login mode here" => {
            "Codex 在此沒有支援的 Windows 登入模式。"
        }
        "Muse has no supported Windows login mode here" => "Muse 在此沒有支援的 Windows 登入模式。",
        "the dedicated login lock is not held for this launch" => "此次啟動未持有專用登入鎖定。",
        "the dedicated login lock is not held for this turn" => "此回合未持有專用登入鎖定。",
        "the disposable login approval expired before launch" => "一次性登入核准在啟動前已過期。",
        "the disposable login approval has expired" => "一次性登入核准已過期。",
        "the approval record names a different runtime" => "核准記錄指定了不同的執行環境。",
        "the owner has not accepted residual same-SID descendant access" => {
            "擁有者尚未接受殘餘的相同 SID 子程序存取。"
        }
        "the dedicated directory must not be a filesystem root" => "專用目錄不得為檔案系統根目錄。",
        "the dedicated directory differs from the approved record" => "專用目錄與核准記錄不同。",
        "the dedicated directory identity changed since approval" => {
            "專用目錄的身分自核准後已變更。"
        }
        _ => match reason {
            "login_missing" => "找不到登入資料。",
            "login_mode_not_supported_on_windows" => "此執行環境沒有支援的 Windows 登入模式。",
            "exclusive_use_not_held" => "未持有專用登入鎖定。",
            "approval_expired" => "一次性登入核准已過期。",
            "approval_mismatch" => "核准記錄與執行環境不符。",
            "descendant_access_not_accepted" => "擁有者尚未接受子程序存取。",
            "broad_root" => "專用目錄不得為廣泛的根目錄。",
            "alias_changed" => "專用目錄自核准後已變更。",
            "reparse_dir" => "專用目錄為重解析點。",
            "reparse_ancestor" => "專用目錄的祖先為重解析點。",
            "auth_reparse" => "登入檔案為重解析點。",
            "auth_not_regular" => "登入檔案不是一般檔案。",
            "auth_unconfirmed" => "無法確認登入檔案。",
            "login_owner_mismatch" => "登入路徑的擁有者不是目前的使用者。",
            "login_acl_unsafe" => "登入路徑的存取清單不是僅限擁有者。",
            _ => "Windows 登入無法完成。",
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsApproval {
    pub runtime_id: String,
    pub approved_root: PathBuf,
    pub volume_serial: u64,
    pub file_id: u128,
    pub expires_at_utc_secs: u64,
    pub allow_rw_rotate: bool,
    pub descendant_access_accepted: bool,
}

impl WindowsApproval {
    /// In-memory representation for a record with no expiresAtUtc field.
    pub const NO_EXPIRY: u64 = u64::MAX;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirIdentity {
    pub volume_serial: u64,
    pub file_id: u128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowsLoginTimings {
    pub dir_ms: u64,
    pub auth_ms: u64,
    pub total_ms: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProtectedSecret {
    bytes: String,
}

impl ProtectedSecret {
    fn new(value: String) -> Self {
        Self { bytes: value }
    }

    pub fn expose_for_host_bridge(&self) -> &str {
        &self.bytes
    }
}

impl std::fmt::Debug for ProtectedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ProtectedSecret")
            .field(&format_args!("<redacted>"))
            .finish()
    }
}

impl Drop for ProtectedSecret {
    fn drop(&mut self) {
        let len = self.bytes.len();
        self.bytes = "\0".repeat(len);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsLogin {
    InPlace {
        codex_home: PathBuf,
        volume_serial: u64,
        file_id: u128,
        allow_rw_rotate: bool,
        expires_at_utc_secs: u64,
        timings: WindowsLoginTimings,
    },
    SecretEnv {
        value: ProtectedSecret,
        timings: WindowsLoginTimings,
    },
}

impl WindowsLogin {
    pub fn retained_dir_evidence(&self) -> Option<(&Path, u64, u128)> {
        match self {
            WindowsLogin::InPlace {
                codex_home,
                volume_serial,
                file_id,
                ..
            } => Some((codex_home.as_path(), *volume_serial, *file_id)),
            WindowsLogin::SecretEnv { .. } => None,
        }
    }

    pub fn timings(&self) -> WindowsLoginTimings {
        match self {
            WindowsLogin::InPlace { timings, .. } | WindowsLogin::SecretEnv { timings, .. } => {
                *timings
            }
        }
    }

    pub fn expires_at_utc_secs(&self) -> Option<u64> {
        match self {
            WindowsLogin::InPlace {
                expires_at_utc_secs,
                ..
            } => {
                (*expires_at_utc_secs != WindowsApproval::NO_EXPIRY).then_some(*expires_at_utc_secs)
            }
            WindowsLogin::SecretEnv { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsLaunch {
    CodexDir {
        codex_home: PathBuf,
        volume_serial: u64,
        file_id: u128,
        allow_rw_rotate: bool,
    },
    SecretEnv,
}

fn approval_expired(expires_at_utc_secs: u64, now_utc_secs: u64) -> bool {
    expires_at_utc_secs != WindowsApproval::NO_EXPIRY && now_utc_secs >= expires_at_utc_secs
}

pub fn authorize_windows_launch(
    login: &WindowsLogin,
    now_utc_secs: u64,
    host: &dyn WindowsLoginHost,
) -> Result<WindowsLaunch, WindowsLoginError> {
    if !host.exclusive_use_held() {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "exclusive_use_not_held",
            "the dedicated login lock is not held for this launch",
        ));
    }
    match login {
        WindowsLogin::InPlace {
            codex_home,
            volume_serial,
            file_id,
            allow_rw_rotate,
            expires_at_utc_secs,
            ..
        } => {
            if approval_expired(*expires_at_utc_secs, now_utc_secs) {
                return Err(WindowsLoginError::new(
                    WindowsLoginKind::Refused,
                    "approval_expired",
                    "the disposable login approval expired before launch",
                ));
            }
            Ok(WindowsLaunch::CodexDir {
                codex_home: codex_home.clone(),
                volume_serial: *volume_serial,
                file_id: *file_id,
                allow_rw_rotate: *allow_rw_rotate,
            })
        }
        WindowsLogin::SecretEnv { .. } => Ok(WindowsLaunch::SecretEnv),
    }
}

pub trait WindowsLoginHost {
    fn approval(&self) -> &WindowsApproval;
    fn exclusive_use_held(&self) -> bool;
    fn canonical_dedicated_dir(&self) -> Result<PathBuf, WindowsLoginError>;
    fn check_directory(&self, path: &Path) -> Result<DirIdentity, WindowsLoginError>;
    fn check_auth_file(&self, auth_path: &Path) -> Result<(), WindowsLoginError>;
}

fn is_filesystem_root(path: &Path) -> bool {
    path.parent().is_none() || path.file_name().is_none()
}

fn profile_id_for(runtime_id: &str) -> Option<&'static str> {
    match runtime_id {
        CODEX_RUNTIME_ID => Some("codex"),
        MUSE_RUNTIME_ID => Some("muse"),
        _ => None,
    }
}

pub fn select_windows_login(
    runtime_id: &str,
    credential_env: &BTreeMap<String, String>,
    now_utc_secs: u64,
    host: &dyn WindowsLoginHost,
) -> Result<WindowsLogin, WindowsLoginError> {
    let total_start = Instant::now();
    if runtime_id.is_empty() {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::NotFound,
            "login_missing",
            "no Windows login is configured for an empty runtime",
        ));
    }
    let profile_id = profile_id_for(runtime_id).ok_or(WindowsLoginError::new(
        WindowsLoginKind::Unsupported,
        "login_mode_not_supported_on_windows",
        "this runtime has no supported Windows login mode",
    ))?;
    let profile = crate::acp_profiles::profile_for(profile_id).ok_or(WindowsLoginError::new(
        WindowsLoginKind::Unsupported,
        "login_mode_not_supported_on_windows",
        "this runtime has no supported Windows login mode",
    ))?;
    match runtime_id {
        CODEX_RUNTIME_ID => {
            if profile.login_windows != LoginMode::InPlace {
                return Err(WindowsLoginError::new(
                    WindowsLoginKind::Unsupported,
                    "login_mode_not_supported_on_windows",
                    "Codex has no supported Windows login mode here",
                ));
            }
            select_codex(runtime_id, now_utc_secs, host, total_start)
        }
        MUSE_RUNTIME_ID => {
            if profile.login_windows != LoginMode::EnvKey {
                return Err(WindowsLoginError::new(
                    WindowsLoginKind::Unsupported,
                    "login_mode_not_supported_on_windows",
                    "Muse has no supported Windows login mode here",
                ));
            }
            select_muse(credential_env, host, total_start)
        }
        _ => Err(WindowsLoginError::new(
            WindowsLoginKind::Unsupported,
            "login_mode_not_supported_on_windows",
            "this runtime has no supported Windows login mode",
        )),
    }
}

fn protected_muse_key(raw: String) -> Result<ProtectedSecret, WindowsLoginError> {
    if raw.trim().is_empty() {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::NotFound,
            "login_missing",
            "META_API_KEY is absent or empty",
        ));
    }
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "login_value_invalid",
            "META_API_KEY has an invalid shape",
        ));
    }
    Ok(ProtectedSecret::new(raw))
}

#[cfg(windows)]
pub fn read_host_muse_key() -> Result<ProtectedSecret, WindowsLoginError> {
    protected_muse_key(std::env::var(META_API_KEY_NAME).unwrap_or_default())
}

fn select_muse(
    credential_env: &BTreeMap<String, String>,
    host: &dyn WindowsLoginHost,
    total_start: Instant,
) -> Result<WindowsLogin, WindowsLoginError> {
    if !host.exclusive_use_held() {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "exclusive_use_not_held",
            "the dedicated login lock is not held for this turn",
        ));
    }
    let raw = credential_env
        .get(META_API_KEY_NAME)
        .map(String::as_str)
        .unwrap_or("");
    Ok(WindowsLogin::SecretEnv {
        value: protected_muse_key(raw.to_owned())?,
        timings: WindowsLoginTimings {
            total_ms: total_start.elapsed().as_millis() as u64,
            ..WindowsLoginTimings::default()
        },
    })
}

fn select_codex(
    runtime_id: &str,
    now_utc_secs: u64,
    host: &dyn WindowsLoginHost,
    total_start: Instant,
) -> Result<WindowsLogin, WindowsLoginError> {
    if !host.exclusive_use_held() {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "exclusive_use_not_held",
            "the dedicated login lock is not held for this turn",
        ));
    }
    let approval = host.approval();
    if approval.runtime_id != runtime_id {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "approval_mismatch",
            "the approval record names a different runtime",
        ));
    }
    if approval_expired(approval.expires_at_utc_secs, now_utc_secs) {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "approval_expired",
            "the disposable login approval has expired",
        ));
    }
    if !approval.descendant_access_accepted {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "descendant_access_not_accepted",
            "the owner has not accepted residual same-SID descendant access",
        ));
    }
    let dir_start = Instant::now();
    let dir = host.canonical_dedicated_dir()?;
    if is_filesystem_root(&dir) {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "broad_root",
            "the dedicated directory must not be a filesystem root",
        ));
    }
    let identity = host.check_directory(&dir)?;
    let dir_ms = dir_start.elapsed().as_millis() as u64;
    if dir != approval.approved_root {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "alias_changed",
            "the dedicated directory differs from the approved record",
        ));
    }
    if identity.volume_serial != approval.volume_serial || identity.file_id != approval.file_id {
        return Err(WindowsLoginError::new(
            WindowsLoginKind::Refused,
            "alias_changed",
            "the dedicated directory identity changed since approval",
        ));
    }
    let auth_start = Instant::now();
    let auth_path = dir.join(AUTH_FILE_NAME);
    host.check_auth_file(&auth_path)?;
    let auth_ms = auth_start.elapsed().as_millis() as u64;
    Ok(WindowsLogin::InPlace {
        codex_home: dir,
        volume_serial: identity.volume_serial,
        file_id: identity.file_id,
        allow_rw_rotate: approval.allow_rw_rotate,
        expires_at_utc_secs: approval.expires_at_utc_secs,
        timings: WindowsLoginTimings {
            dir_ms,
            auth_ms,
            total_ms: total_start.elapsed().as_millis() as u64,
        },
    })
}

#[cfg(all(test, windows))]
mod fixture_process;

#[cfg(test)]
mod tests;
