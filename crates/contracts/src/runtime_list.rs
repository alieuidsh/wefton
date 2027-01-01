pub mod admissions;
pub mod aliases;
pub mod client;
pub mod community;
pub mod document;
mod keyless;
pub mod look;
pub mod merge;
pub mod policy;
pub mod protocol;
pub mod refresh;
pub mod resolve;
pub mod text;
pub mod vendor;
pub mod verify;

pub const LIST_REJECTED: &str = "runtime_list_rejected";
/// Inside the parser only: a key or word of a later list format.
const LIST_TOO_NEW: &str = "runtime_list_too_new";
pub const LIST_EXPIRING: &str = "runtime_list_expiring";
pub const LIST_EXPIRED: &str = "runtime_list_expired";
pub const LIST_OK: &str = "runtime_list_ok";
pub const LIST_WARNING_DAYS: u64 = 14;
pub const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;
/// The one address of the list: the workflow, the docs and the owner's
/// steps name this same path. A later format gets its own folder.
pub const DEFAULT_LIST_URL: &str =
    "https://raw.githubusercontent.com/alieuidsh/wefton/runtime-list/v1/runtime-list.json";
/// The source answered, but has no list at this address.
pub const LIST_NOT_THERE: &str = "the list source has no file at this address";
pub const LIST_OFFLINE: &str = "runtime_list_offline";
pub const LIST_BELOW_FLOOR: &str = "runtime_list_below_floor_skipped";
pub const LAUNCH_UNVERIFIED: &str = "selected_launch_unverified";
pub const PLATFORM_UNREVIEWED: &str = "runtime_platform_unreviewed";
pub const SIGNED_ENTRY_MISSING: &str = "runtime_signed_entry_missing";
pub const BINARY_CHANGED: &str = "runtime_binary_changed";
pub const BINARY_SYMLINK: &str = "runtime_binary_symlink";
pub const SCHEMA_UNREVIEWED: &str = "runtime_schema_unreviewed";
pub const CONFIRMATION_REQUIRED: &str = "runtime_unsigned_confirmation_required";
pub const USER_CONFIRMED: &str = "runtime_user_confirmed";
pub const LOCAL_VERIFIED: &str = "runtime_local_verified";
pub const VERSION_REVOKED: &str = "runtime_version_revoked";
pub const VERSION_DOWNGRADE: &str = "runtime_version_downgrade";
pub const HELPER_UNVERIFIED: &str = "runtime_helper_unverified";
pub const VENDOR_EVIDENCE_FAILED: &str = "runtime_vendor_evidence_failed";
pub const BINARY_NOT_SUPPLIED: &str = "runtime binary not supplied";
pub const VERSION_UNREADABLE: &str = "runtime_version_unreadable";
pub const VERSION_LINE_UNMATCHED: &str = "runtime_version_line_unmatched";
pub const VERSION_TIMEOUT: &str = "runtime_version_timeout";
pub const PROBE_SEAL_FAILED: &str = "runtime_probe_unsealed";
pub const COMPAT_PROBE_UNAVAILABLE: &str = "runtime_compat_probe_unavailable";
pub const NOT_OFFERED: &str = "runtime_not_offered";
pub const BINARY_UNREADABLE: &str = "runtime_binary_unreadable";
pub const BINARY_WINDOWS: &str = "runtime_binary_windows";
pub const PIN_UNSUPPORTED: &str = "runtime_pin_unsupported";
pub const CLEANUP_UNCONFIRMED: &str = "runtime_cleanup_unconfirmed";
pub const CANDIDATE_ARGUMENT_INVALID: &str = "candidate_argument_invalid";
pub const CANDIDATE_PROBE_FAILED: &str = "candidate_probe_failed";
pub const LIST_FILE_REQUIRED: &str = "runtime_list_file_required";
pub const PIN_UNKNOWN_RUNTIME: &str = "pin_unknown_runtime";
pub const CANDIDATE_VERDICT_INVALID: &str = "candidate_verdict_invalid";
pub const MANIFEST_MISSING: &str = "runtime_manifest_missing";
pub const RELEASE_EVIDENCE_PENDING: &str = "runtime_release_evidence_pending";
pub const VERSION_FILE_UNREADABLE: &str = "runtime_version_file_unreadable";
pub const VENDOR_ARCHIVE_UNBOUNDED: &str = "runtime_vendor_archive_unbounded";
pub const VENDOR_EVIDENCE_UNREACHABLE: &str = "runtime_vendor_evidence_unreachable";
pub const POLICY_PLATFORM_MISSING: &str = "runtime_policy_platform_missing";
pub const ACCEPTED_UNVERIFIED_UPDATE: &str = "runtime_unverified_update_accepted";

pub const FLOOR_JSON: &str = include_str!("../assets/runtime-list-floor.json");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListError {
    pub reason: &'static str,
    pub detail: String,
}

impl ListError {
    pub fn rejected(detail: impl Into<String>) -> Self {
        Self {
            reason: LIST_REJECTED,
            detail: detail.into(),
        }
    }

    fn too_new(detail: impl Into<String>) -> Self {
        Self {
            reason: LIST_TOO_NEW,
            detail: detail.into(),
        }
    }

    pub fn vendor(detail: impl Into<String>) -> Self {
        Self {
            reason: VENDOR_EVIDENCE_FAILED,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason, self.detail)
    }
}

/// The compiled floor: the reviewed rows plus the reviewed trust policies.
pub fn production_floor() -> Result<document::ListDocument, ListError> {
    // Only the two compiled inputs are constant. Callers get their own
    // document to merge with the current signed list.
    static FLOOR: std::sync::LazyLock<Result<document::ListDocument, ListError>> =
        std::sync::LazyLock::new(|| {
            let mut floor = document::parse_document(FLOOR_JSON.as_bytes())?;
            if let Some(part) = floor.skipped.first() {
                return Err(ListError::rejected(format!("floor: {}", part.detail)));
            }
            floor.policies = policy::compiled_policies()?;
            Ok(floor)
        });
    FLOOR.clone()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests;
