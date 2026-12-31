use super::*;

/// Stable reason codes of a refused fetch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchReason {
    VendorGone,
    NotInTable,
    HostRefused,
    SizeExceeded,
    DigestMismatch,
    Offline,
    DeadlineExpired,
    ExtractFailed,
    AdmissionRefused,
    CleanupFailed,
    RecoveryFailed,
    LocalIo,
    Denied,
    /// A turn, sign-in, probe or usage query still runs the install that
    /// would be replaced. The error's `extract_detail` holds the install
    /// id; the caller composes the true sentence from it.
    InstallBusy,
    /// The file system has no OFD locks, so the replaced install cannot
    /// be proven free. The caller refuses with the same sentence as
    /// every other exclusive taker.
    InstallLockUnsupported,
}

impl FetchReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::RecoveryFailed => "fetch_recovery_failed",
            Self::LocalIo => "fetch_local_io",
            Self::VendorGone => "fetch_vendor_gone",
            Self::NotInTable => "fetch_not_in_table",
            Self::HostRefused => "fetch_host_refused",
            Self::SizeExceeded => "fetch_size_exceeded",
            Self::DigestMismatch => "fetch_digest_mismatch",
            Self::Offline => "fetch_offline",
            Self::DeadlineExpired => "fetch_deadline_expired",
            Self::ExtractFailed => "fetch_extract_failed",
            Self::AdmissionRefused => "fetch_admission_refused",
            Self::Denied => "fetch_denied",
            Self::CleanupFailed => "fetch_cleanup_failed",
            Self::InstallBusy => "fetch_install_busy",
            Self::InstallLockUnsupported => "fetch_install_lock_unsupported",
        }
    }
    pub fn message_en(self) -> &'static str {
        match self {
            Self::RecoveryFailed => {
                "A previous installation needs recovery. Its backup has been retained."
            }
            Self::LocalIo => "The local download staging area could not be prepared or written.",
            Self::VendorGone => "The vendor no longer has this version.",
            Self::NotInTable => "No reviewed download exists for this runtime on this platform.",
            Self::HostRefused => "The download was refused: it would leave the reviewed host.",
            Self::SizeExceeded => "The download was refused: it is larger than the reviewed size.",
            Self::DigestMismatch => {
                "The download was refused: it does not match the reviewed digest."
            }
            Self::Offline => "The download could not be completed: the source is not reachable.",
            Self::DeadlineExpired => "The download was stopped: the time limit ran out.",
            Self::ExtractFailed => {
                "The download was verified but could not be placed in the data folder."
            }
            Self::AdmissionRefused => {
                "The download was verified and placed, but the runtime was refused admission."
            }
            Self::Denied => "The signed list denies this version.",
            Self::CleanupFailed => "The fetch staging files could not be cleaned up.",
            Self::InstallBusy => {
                "The installed program is in use; run the same fetch again when it is free."
            }
            Self::InstallLockUnsupported => {
                "The file system does not support install locks; nothing was replaced."
            }
        }
    }
    pub fn message_zh_tw(self) -> &'static str {
        match self {
            Self::RecoveryFailed => "先前的安裝需要復原，已保留備份。",
            Self::LocalIo => "無法準備或寫入本機下載暫存區。",
            Self::VendorGone => "廠商已不再提供此版本。",
            Self::NotInTable => "此平台沒有這個執行環境的已審核下載項目。",
            Self::HostRefused => "已拒絕下載:來源會離開已審核的主機。",
            Self::SizeExceeded => "已拒絕下載:檔案大於已審核的大小。",
            Self::DigestMismatch => "已拒絕下載:內容與已審核的摘要不符。",
            Self::Offline => "下載未完成:無法連到來源。",
            Self::DeadlineExpired => "下載已停止:時間上限已到。",
            Self::ExtractFailed => "下載已驗證,但無法放進資料資料夾。",
            Self::AdmissionRefused => "下載已驗證並放置,但執行環境未通過核准。",
            Self::Denied => "已簽署清單已拒絕此版本。",
            Self::CleanupFailed => "無法清除擷取暫存檔案。",
            Self::InstallBusy => "已安裝的程式使用中,請等閒置後重新執行相同的擷取。",
            Self::InstallLockUnsupported => "此檔案系統不支援安裝鎖定;未取代任何項目。",
        }
    }
    pub fn manual_step_en(self) -> &'static str {
        "Install the CLI yourself, then admit it through setup with --runtime-binary."
    }
    pub fn manual_step_zh_tw(self) -> &'static str {
        "請自行安裝該 CLI，再透過 setup 以 --runtime-binary 納管。"
    }
    fn error_code(self) -> ErrorCode {
        match self {
            Self::RecoveryFailed | Self::LocalIo => ErrorCode::IoError,
            Self::VendorGone => ErrorCode::NotFound,
            Self::NotInTable => ErrorCode::NotFound,
            Self::HostRefused | Self::AdmissionRefused | Self::Denied => ErrorCode::Forbidden,
            Self::SizeExceeded => ErrorCode::LimitExceeded,
            Self::DigestMismatch => ErrorCode::IntegrityFailure,
            Self::Offline | Self::DeadlineExpired | Self::ExtractFailed | Self::CleanupFailed => {
                ErrorCode::IoError
            }
            Self::InstallBusy => ErrorCode::Conflict,
            Self::InstallLockUnsupported => ErrorCode::Conflict,
        }
    }
}

/// A refused fetch: the typed reason plus the runtime it was for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchError {
    pub reason: FetchReason,
    pub runtime_id: String,
    /// What exactly failed, for errors whose reason alone does not name it
    /// (today: extraction steps). Always a short preformatted cause, never a
    /// secret: entry names are sanitized at the failure site.
    pub extract_detail: Option<String>,
}

impl FetchError {
    /// A refusal with no transfer: the signed list denies the version, so
    /// there is nothing to try.
    pub fn denied(runtime_id: &str, detail: String) -> Self {
        Self::new(FetchReason::Denied, runtime_id).detail(detail)
    }
    pub(super) fn new(reason: FetchReason, runtime_id: &str) -> Self {
        Self {
            reason,
            runtime_id: runtime_id.to_owned(),
            extract_detail: None,
        }
    }

    pub(super) fn detail(mut self, detail: String) -> Self {
        self.extract_detail = Some(detail);
        self
    }
    pub fn into_wefton_error(self) -> WeftonError {
        // An unchecked id is never echoed (it may carry a path or a
        // secret); the redacting constructor also scrubs secret-shaped text
        // and held values from every field it keeps.
        let runtime_id = if safe_name(&self.runtime_id, 64) {
            self.runtime_id.clone()
        } else {
            "invalid".to_owned()
        };
        let text = |s: &str| JsonValue::String(s.to_owned());
        let mut details = std::collections::BTreeMap::from([
            ("reason".to_owned(), text(self.reason.code())),
            ("runtime_id".to_owned(), text(&runtime_id)),
            (
                "message_zh_tw".to_owned(),
                text(self.reason.message_zh_tw()),
            ),
            ("manual_step".to_owned(), text(self.reason.manual_step_en())),
            (
                "manual_step_zh_tw".to_owned(),
                text(self.reason.manual_step_zh_tw()),
            ),
        ]);
        if let Some(detail) = &self.extract_detail {
            details.insert("extract_detail".to_owned(), text(detail));
        }
        wefton_error(
            self.reason.error_code(),
            self.reason.message_en(),
            &details,
            &held_value_registry(),
        )
    }
}

/// What to fetch and where. `deadline` is the one budget for the whole call.
/// `exclusion` takes the replaced install's exclusive lock, so no turn,
/// sign-in, probe or usage query runs from files about to go; `None`
/// (tests, dry runs) places as before.
#[derive(Clone)]
pub struct FetchRequest<'a> {
    pub runtime_id: &'a str,
    pub os: &'a str,
    pub arch: &'a str,
    pub data_dir: &'a Path,
    pub deadline: Duration,
    pub exclusion: Option<std::sync::Arc<dyn crate::native_lease::InstallExclusion>>,
}

impl std::fmt::Debug for FetchRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchRequest")
            .field("runtime_id", &self.runtime_id)
            .field("os", &self.os)
            .field("arch", &self.arch)
            .field("data_dir", &self.data_dir)
            .field("deadline", &self.deadline)
            .field("exclusion", &self.exclusion.is_some())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchOutcome {
    pub runtime_id: String,
    pub version: String,
    pub install_dir: PathBuf,
    pub executable: PathBuf,
    /// True when an identical, verified copy was already placed (nothing was downloaded).
    pub already_present: bool,
    /// Bytes downloaded this call (0 when already present).
    pub bytes: u64,
    /// The table's size figure for this copy in bytes: an upper bound the
    /// transfer enforces, so "up to N" is always true for it.
    pub size_bytes: u64,
    /// The artifact URL the copy was fetched from (the fetch target's URL).
    pub url: String,
    /// The SRI the downloaded bytes were verified against.
    pub sri: String,
}
