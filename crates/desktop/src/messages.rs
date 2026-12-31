use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// One bilingual line; Linux-only, Windows is not in the first release.
pub const DESKTOP_UNSUPPORTED_ON_PLATFORM: &str =
    "Desktop is available only on Linux in this release / 此版本僅在 Linux 上提供桌面";

/// One bilingual line; the space has no display (no session record, a
/// role without one, or an unreadable launch record). There is no variant
/// to choose: the desktop is there when the machine has its programs.
pub const DESKTOP_NOT_ENABLED: &str =
    "Desktop is not available for this space / 此空間無法使用桌面";

/// One bilingual line; no display session is running.
pub const DESKTOP_NOT_RUNNING: &str = "Desktop display is not running; run: wefton desktop start / 桌面顯示尚未啟動；請執行：wefton desktop start";

/// Prefix for the already-running refusal; the display and pid are appended.
pub const DESKTOP_ALREADY_RUNNING_PREFIX: &str = "Desktop display is already running";

fn failure(code: ErrorCode, message: String, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.to_owned()))].into(),
    }
}

pub fn unsupported() -> WeftonError {
    failure(
        ErrorCode::Unsupported,
        DESKTOP_UNSUPPORTED_ON_PLATFORM.to_owned(),
        "desktop_unsupported_on_platform",
    )
}

pub fn not_enabled() -> WeftonError {
    failure(
        ErrorCode::Unsupported,
        DESKTOP_NOT_ENABLED.to_owned(),
        "desktop_not_enabled",
    )
}

/// One bilingual line; the machine lacks the desktop's system programs.
/// Names the missing packages with the install command.
pub fn packages_missing() -> WeftonError {
    let missing = crate::packages::missing_packages();
    let install = crate::packages::install_line(&missing);
    if missing.is_empty() {
        return failure(
            ErrorCode::Unsupported,
            format!(
                "Desktop packages are now present. Restart the session. If they need repair, run {install}. / 桌面套件已備妥，請重新啟動工作階段。如需修復，請執行 {install}。"
            ),
            "desktop_packages_missing",
        );
    }
    failure(
        ErrorCode::Unsupported,
        format!(
            "Desktop needs system packages; run: {install} / 桌面需要系統套件；請執行：{install}"
        ),
        "desktop_packages_missing",
    )
}

pub fn not_running() -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        DESKTOP_NOT_RUNNING.to_owned(),
        "desktop_not_running",
    )
}

/// Already running on `display` with `pid`; still one bilingual line.
pub fn already_running(display: &str, pid: u32) -> WeftonError {
    failure(
        ErrorCode::Conflict,
        format!(
            "{DESKTOP_ALREADY_RUNNING_PREFIX} on {display} (pid {pid}); run: wefton desktop stop first / 桌面顯示已在 {display} 上執行（pid {pid}）；請先執行：wefton desktop stop"
        ),
        "desktop_already_running",
    )
}

/// Linux-only constructor (the non-Linux stub refuses before any engine).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn engine_unavailable(detail: &str) -> WeftonError {
    failure(
        ErrorCode::Unsupported,
        format!("Desktop engine is unavailable: {detail} / 桌面引擎無法使用：{detail}"),
        "engine_unavailable",
    )
}

/// Refused desktop start outside a session sandbox: the display lives
/// inside the agent's own sandbox, so a host-side start has nowhere to run.
/// Still one bilingual line.
pub fn run_missing() -> WeftonError {
    failure(
        ErrorCode::Forbidden,
        "Desktop start needs a worker run; run it inside a session turn / 桌面啟動需要工人執行；請在工作階段回合內執行"
            .to_owned(),
        "desktop_run_missing",
    )
}

/// Refused desktop start: the sandbox cannot isolate abstract sockets (a
/// shared network without Landlock scoping), so the display refuses instead
/// of running unisolated. Still one bilingual line.
pub fn needs_isolation() -> WeftonError {
    failure(
        ErrorCode::Unsupported,
        "Desktop needs an isolated network on this host; the sandbox cannot scope abstract sockets / 此主機上的桌面需要隔離網路；沙盒無法隔離抽象通訊端"
            .to_owned(),
        "desktop_needs_isolation",
    )
}

/// Linux-only constructor (refs exist only with a running display session).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn stale_ref(summary: &str) -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        format!("stale_ref: {summary} / 已過期的桌面參照：{summary}"),
        "stale_ref",
    )
}

/// Unknown `--app` program word: names the word and the installed
/// programs, each by the word that starts it. Still one bilingual line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn app_unknown(word: &str, available: &str) -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        format!(
            "Unknown program '{word}'; available: {available} / 未知的程式「{word}」；可用：{available}"
        ),
        "desktop_app_not_found",
    )
}

/// Ambiguous `--app` program word: names every equal match (`start
/// word (display name)`), and the engine starts none. Still one
/// bilingual line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn app_ambiguous(word: &str, matches: &str) -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        format!(
            "'{word}' matches several programs: {matches}; pass the word that starts one / 「{word}」符合多個程式：{matches}；請傳入啟動其中一個的字"
        ),
        "desktop_app_ambiguous",
    )
}

/// Refused shared directory (for example `/tmp/.X11-unix`): wrong type,
/// owner, or writability. Always names the problem and the repair command
/// on one bilingual line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn shared_dir_refused(
    path: &std::path::Path,
    en_what: &str,
    zh_what: &str,
    en_action: &str,
    zh_action: &str,
    reason: &str,
) -> WeftonError {
    let display = path.display();
    let repair = format!("sudo install -d -m 1777 {display}");
    failure(
        ErrorCode::Forbidden,
        format!(
            "Shared directory {display} {en_what}; {en_action}: {repair} / 共用目錄 {display} {zh_what}；{zh_action}：{repair}"
        ),
        reason,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bilingual_one_line(message: &str) {
        assert!(!message.contains('\n'), "{message}");
        assert!(message.contains(" / "), "{message}");
        assert!(message.bytes().any(|byte| byte >= 0x80), "{message}");
    }

    #[test]
    fn refusals_are_one_bilingual_line() {
        bilingual_one_line(&unsupported().message);
        bilingual_one_line(&not_enabled().message);
        bilingual_one_line(&not_running().message);
        bilingual_one_line(&already_running(":12", 123).message);
        bilingual_one_line(&run_missing().message);
        bilingual_one_line(&needs_isolation().message);
        bilingual_one_line(&stale_ref("e9@1").message);
        let shared = shared_dir_refused(
            std::path::Path::new("/tmp/.X11-unix"),
            "is not writable",
            "無法寫入",
            "fix with",
            "請執行",
            "desktop_shared_dir_not_writable",
        );
        bilingual_one_line(&shared.message);
        assert!(
            shared
                .message
                .contains("sudo install -d -m 1777 /tmp/.X11-unix"),
            "{}",
            shared.message
        );
        assert_eq!(
            needs_isolation().details.get("reason"),
            Some(&JsonValue::String("desktop_needs_isolation".into()))
        );
        assert_eq!(
            run_missing().details.get("reason"),
            Some(&JsonValue::String("desktop_run_missing".into()))
        );
        assert_eq!(
            unsupported().details.get("reason"),
            Some(&JsonValue::String("desktop_unsupported_on_platform".into()))
        );
        assert_eq!(
            not_enabled().details.get("reason"),
            Some(&JsonValue::String("desktop_not_enabled".into()))
        );
        bilingual_one_line(&app_unknown("nosuch", "nemo, thunar").message);
        bilingual_one_line(&app_ambiguous("files", "nemo (Files), pcmanfm (Files)").message);
        assert_eq!(
            app_unknown("nosuch", "nemo").details.get("reason"),
            Some(&JsonValue::String("desktop_app_not_found".into()))
        );
        assert_eq!(
            app_ambiguous("files", "nemo (Files)").details.get("reason"),
            Some(&JsonValue::String("desktop_app_ambiguous".into()))
        );
    }
}
