//! Availability of the process-container mode: one stable reason for every state, decided in
//! a fixed order (OS readable, OS floor, record present and finished, build identity known,
//! record bound to this OS and build, record complete, every check passed).

use super::{
    FloorVerdict, MODE_RESTRICTED_TOKEN, OsBuild, PROBE_COMMAND, ProbeRecord, REASON_BELOW_FLOOR,
    REASON_BUILD_IDENTITY, REASON_OS_UNREADABLE, REASON_PROBE_FAILED, REASON_PROBE_INCOMPLETE,
    REASON_PROBE_INVALID, REASON_PROBE_MISSING, REASON_PROBE_STALE, RecordRead, WeftonBuild,
    floor_verdict, floors_text, utc_text,
};

/// Whether the process-container mode may be used on this machine right now, and why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Availability {
    pub available: bool,
    /// Stable reason token when not available.
    pub reason: Option<&'static str>,
    pub message: String,
    pub message_zh_tw: String,
    pub os: Option<OsBuild>,
    pub floor: Option<OsBuild>,
    /// The record that was read, with whether it is bound to this OS and wefton build.
    pub record: Option<(ProbeRecord, bool)>,
}

/// The refusal text for an OS that is below the floor (or of an unknown build family).
pub fn below_floor_text(os: OsBuild, verdict: FloorVerdict) -> (String, String) {
    match verdict.floor() {
        Some(floor) => (
            format!(
                "The process-container sandbox mode needs Windows 11 build {floor} or a later update of build {}; this computer runs {os}, so wefton keeps the restricted-token mode.",
                floor.build
            ),
            format!(
                "process-container 沙盒模式需要 Windows 11 組建 {floor} 或組建 {} 之後的更新；這台電腦是 {os}，因此 wefton 維持受限權杖模式。",
                floor.build
            ),
        ),
        None => (
            format!(
                "The process-container sandbox mode needs Windows 11 build {} or a later update of the same build; this computer runs {os}, so wefton keeps the restricted-token mode.",
                floors_text()
            ),
            format!(
                "process-container 沙盒模式需要 Windows 11 組建 {}（或同一組建之後的更新）；這台電腦是 {os}，因此 wefton 維持受限權杖模式。",
                floors_text().replace(" or ", " 或 ")
            ),
        ),
    }
}

pub fn os_unreadable_text() -> (String, String) {
    (
        "wefton could not read this computer's Windows build and update number, so the process-container sandbox mode is not available and the restricted-token mode stays in use.".to_owned(),
        "wefton 無法讀取這台電腦的 Windows 組建與更新編號，因此無法使用 process-container 沙盒模式，維持受限權杖模式。".to_owned(),
    )
}

/// The text for a build whose identity is not known (no full commit, or no executable hash).
pub fn build_identity_text() -> (String, String) {
    (
        "This wefton build has no full source commit or its executable cannot be read, so no process-container probe can be bound to it; the restricted-token mode stays in use.".to_owned(),
        "此 wefton 版本沒有完整的原始碼提交編號，或無法讀取其執行檔，因此無法綁定 process-container 測試；維持受限權杖模式。".to_owned(),
    )
}

/// Decides availability from the OS build (`None` = unreadable), the record and this build.
/// `current` (which hashes the running executable) is called only when a record must be
/// compared with this build.
pub fn availability(
    os: Option<OsBuild>,
    record: RecordRead,
    current: impl FnOnce() -> WeftonBuild,
) -> Availability {
    let not_available = |reason, (message, message_zh_tw): (String, String)| Availability {
        available: false,
        reason: Some(reason),
        message,
        message_zh_tw,
        os,
        floor: os.and_then(|os| floor_verdict(os).floor()),
        record: None,
    };
    let Some(os_now) = os else {
        return not_available(REASON_OS_UNREADABLE, os_unreadable_text());
    };
    let verdict = floor_verdict(os_now);
    if !verdict.is_at_or_above() {
        return not_available(REASON_BELOW_FLOOR, below_floor_text(os_now, verdict));
    }
    let record = match record {
        RecordRead::Present(record) => record,
        RecordRead::Missing => {
            return not_available(
                REASON_PROBE_MISSING,
                (
                    format!(
                        "The process-container sandbox mode has not been probed on this computer; run `{PROBE_COMMAND}`."
                    ),
                    format!(
                        "這台電腦尚未測試 process-container 沙盒模式；請執行 `{PROBE_COMMAND}`。"
                    ),
                ),
            );
        }
        RecordRead::Unreadable => {
            return not_available(
                REASON_PROBE_INVALID,
                (
                    format!(
                        "The process-container probe record is unreadable, linked, not owner-only or incomplete, so it is not trusted; run `{PROBE_COMMAND}` again."
                    ),
                    format!(
                        "process-container 測試紀錄無法讀取、是連結、不是僅限擁有者，或內容不完整，因此不予採信；請重新執行 `{PROBE_COMMAND}`。"
                    ),
                ),
            );
        }
        RecordRead::Incomplete { started_at_ms } => {
            let at = utc_text(started_at_ms);
            return not_available(
                REASON_PROBE_INCOMPLETE,
                (
                    format!(
                        "A process-container probe started at {at} and did not finish (it is still running, was stopped, or could not write its result); run `{PROBE_COMMAND}` again."
                    ),
                    format!(
                        "process-container 測試於 {at} 開始但沒有完成（仍在執行、被中止，或無法寫入結果）；請重新執行 `{PROBE_COMMAND}`。"
                    ),
                ),
            );
        }
    };
    let current = current();
    if !current.is_known() {
        return not_available(REASON_BUILD_IDENTITY, build_identity_text());
    }
    let bound = record.os == os_now && record.wefton == current;
    let mut result = if !bound {
        not_available(
            REASON_PROBE_STALE,
            (
                format!(
                    "The process-container probe ran on Windows {} with wefton {}; this computer now runs Windows {os_now} with wefton {}, so run `{PROBE_COMMAND}` again.",
                    record.os,
                    record.wefton.label(),
                    current.label()
                ),
                format!(
                    "process-container 測試是在 Windows {}、wefton {} 上執行的；這台電腦現在是 Windows {os_now}、wefton {}，請重新執行 `{PROBE_COMMAND}`。",
                    record.os,
                    record.wefton.label(),
                    current.label()
                ),
            ),
        )
    } else if let Err(problem) = record.integrity() {
        not_available(
            REASON_PROBE_INVALID,
            (
                format!(
                    "The process-container probe record is not a complete record ({problem}), so it is not trusted; run `{PROBE_COMMAND}` again."
                ),
                format!(
                    "process-container 測試紀錄不完整（{problem}），因此不予採信；請重新執行 `{PROBE_COMMAND}`。"
                ),
            ),
        )
    } else if let Some(failed) = record.first_failed() {
        not_available(
            REASON_PROBE_FAILED,
            (
                format!(
                    "The process-container probe failed on this computer at check {} (expected {}, observed {}); the mode is not available.",
                    failed.id, failed.expected, failed.observed
                ),
                format!(
                    "process-container 測試在這台電腦的檢查項目 {} 失敗（預期 {}，實際 {}）；無法使用此模式。",
                    failed.id, failed.expected, failed.observed
                ),
            ),
        )
    } else {
        Availability {
            available: true,
            reason: None,
            message: format!(
                "The process-container sandbox mode passed its probe on Windows {os_now} with this wefton build."
            ),
            message_zh_tw: format!(
                "process-container 沙盒模式已在 Windows {os_now} 與此 wefton 版本通過測試。"
            ),
            os,
            floor: verdict.floor(),
            record: None,
        }
    };
    result.record = Some((record, bound));
    result
}

impl Availability {
    /// The `processContainer` object of `status --json` and `doctor`.
    pub fn to_json(&self) -> serde_json::Value {
        let record = self.record.as_ref().map(|(record, bound)| {
            serde_json::json!({
                "passed": record.passed(),
                "complete": record.integrity().is_ok(),
                "current": bound,
                "os": record.os.to_string(),
                "wefton": record.wefton.label(),
                "probedAt": utc_text(record.probed_at_ms),
                "failedChecks": record.checks.iter().filter(|c| !c.ok).map(|c| c.id.clone()).collect::<Vec<_>>(),
            })
        });
        serde_json::json!({
            "available": self.available,
            "reason": self.reason,
            "message": self.message,
            "message_zh_tw": self.message_zh_tw,
            "os": self.os.map(|os| os.to_string()),
            "floor": self.floor.map(|floor| floor.to_string()),
            "probe": record,
        })
    }
}

/// The `sandbox` object of `status --json` and `doctor` on Windows. Until the mode switch
/// exists the mode is always the restricted token, which enforces no network policy.
pub fn sandbox_status_json(availability: &Availability) -> serde_json::Value {
    serde_json::json!({
        "mode": MODE_RESTRICTED_TOKEN,
        "network_enforcement": "none",
        "processContainer": availability.to_json(),
    })
}
