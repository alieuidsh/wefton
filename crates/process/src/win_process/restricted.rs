//! Restricted-token launch plan (WIN-RESTRICTED-TOKEN-SPEC 2.2-2.4): the SIDs a launch takes as
//! input, the fixed creation flags, and the bilingual refusals. Pure code; the native half lives
//! in `windows_impl/restricted_token.rs`.

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Well-known restricting SIDs appended after the wefton SIDs (six-SID list proven).
pub const WELL_KNOWN_RESTRICTING_SIDS: [&str; 3] = ["S-1-5-12", "S-1-5-32-545", "S-1-1-0"];
/// Mandatory label every restricted child runs at.
pub const LOW_INTEGRITY_SID: &str = "S-1-16-4096";
/// All eight JOB_OBJECT_UILIMIT_* flags (each flag proven alone).
pub const JOB_UI_RESTRICTIONS: u32 = 0xFF;
/// JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION.
pub const JOB_DIE_ON_UNHANDLED_EXCEPTION: u32 = 0x0400;

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Never reachable from the restricted launch: without a console PowerShell falls back to `C:\`.
#[cfg(test)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

/// The only creation flags a restricted launch uses. There is no caller-supplied flag.
pub(crate) const RESTRICTED_CREATION_FLAGS: u32 = CREATE_SUSPENDED
    | CREATE_NO_WINDOW
    | CREATE_UNICODE_ENVIRONMENT
    | BELOW_NORMAL_PRIORITY_CLASS
    | EXTENDED_STARTUPINFO_PRESENT;

const AGENT_RID_MIN: u32 = 100_000;
const ENVIRONMENT_RID: u32 = 1_000;
const LOGIN_RID_MIN: u32 = 2_000;

/// The write-ahead record of a restricted launch's entries on this logon session's window
/// objects (WinSta0, WinSta0\Default and the session's alternate station). A restricted launch
/// calls `record` before it writes any of those entries; `record` must already be durable, naming
/// install environment SID `environment_sid`, so the entries are removed when the last holder
/// ends, or by a reconcile once a crashed holder is gone. Without a ledger nothing is written.
pub trait WindowEntryLedger: std::fmt::Debug {
    /// Confirms the durable record for `environment_sid`; an error refuses the launch before
    /// any window entry is written.
    fn record(&self, environment_sid: &str) -> Result<(), WeftonError>;
}

/// SIDs a restricted launch receives from the SID ledger (this crate mints none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestrictedTokenPlan {
    agent: String,
    environment: String,
    login: Option<String>,
}

impl RestrictedTokenPlan {
    /// Validates the three wefton SIDs (spec 2.1): `S-1-5-21-<i1>-<i2>-<i3>-<rid>`, one install
    /// triple for all of them, agent rid >= 100000, environment rid 1000, login rid 2000..100000.
    pub fn new(agent: &str, environment: &str, login: Option<&str>) -> Result<Self, WeftonError> {
        let agent_parts = parse_install_sid(agent).ok_or_else(|| invalid_sid("agent"))?;
        let env_parts = parse_install_sid(environment).ok_or_else(|| invalid_sid("environment"))?;
        if agent_parts.1 < AGENT_RID_MIN {
            return Err(invalid_sid("agent"));
        }
        if env_parts.1 != ENVIRONMENT_RID || env_parts.0 != agent_parts.0 {
            return Err(invalid_sid("environment"));
        }
        if let Some(login) = login {
            let parts = parse_install_sid(login).ok_or_else(|| invalid_sid("login"))?;
            if !(LOGIN_RID_MIN..AGENT_RID_MIN).contains(&parts.1) || parts.0 != agent_parts.0 {
                return Err(invalid_sid("login"));
            }
        }
        Ok(Self {
            agent: agent.to_string(),
            environment: environment.to_string(),
            login: login.map(str::to_string),
        })
    }

    pub fn agent_sid(&self) -> &str {
        &self.agent
    }

    pub fn environment_sid(&self) -> &str {
        &self.environment
    }

    /// The restricting list in launch order: A, E, L (when given), RESTRICTED, Users, Everyone.
    pub fn restricting_sids(&self) -> Vec<String> {
        let mut sids = vec![self.agent.clone(), self.environment.clone()];
        sids.extend(self.login.clone());
        sids.extend(
            WELL_KNOWN_RESTRICTING_SIDS
                .iter()
                .map(|sid| (*sid).to_string()),
        );
        sids
    }
}

/// `(install triple, rid)` of a canonical `S-1-5-21-a-b-c-rid` SID; None for anything else.
fn parse_install_sid(text: &str) -> Option<([u32; 3], u32)> {
    if text.len() > 64 {
        return None;
    }
    let rest = text.strip_prefix("S-1-5-21-")?;
    let mut parts = [0u32; 4];
    let mut count = 0usize;
    for part in rest.split('-') {
        let valid = !part.is_empty()
            && part.len() <= 10
            && part.bytes().all(|byte| byte.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'));
        if !valid || count == 4 {
            return None;
        }
        parts[count] = part.parse().ok()?;
        count += 1;
    }
    (count == 4).then_some(([parts[0], parts[1], parts[2]], parts[3]))
}

/// The token properties the parent reads back from the suspended child before resume (spec 2.2-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenField {
    Restricted,
    RestrictingSids,
    Integrity,
    AppContainer,
    Job,
}

impl TokenField {
    pub const ALL: [TokenField; 5] = [
        TokenField::Restricted,
        TokenField::RestrictingSids,
        TokenField::Integrity,
        TokenField::AppContainer,
        TokenField::Job,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TokenField::Restricted => "restricted",
            TokenField::RestrictingSids => "restricting_sids",
            TokenField::Integrity => "integrity",
            TokenField::AppContainer => "appcontainer",
            TokenField::Job => "job",
        }
    }

    fn zh_tw(self) -> &'static str {
        match self {
            TokenField::Restricted => "縮權狀態",
            TokenField::RestrictingSids => "限制性 SID 清單",
            TokenField::Integrity => "完整性層級",
            TokenField::AppContainer => "應用程式容器狀態",
            TokenField::Job => "工作物件成員資格",
        }
    }
}

/// Order-independent comparison of a read-back restricting list with the plan.
pub(crate) fn same_sid_set(planned: &[String], actual: &[String]) -> bool {
    let mut planned: Vec<String> = planned.iter().map(|sid| sid.to_ascii_uppercase()).collect();
    let mut actual: Vec<String> = actual.iter().map(|sid| sid.to_ascii_uppercase()).collect();
    planned.sort();
    actual.sort();
    planned == actual
}

fn refusal(code: ErrorCode, reason: &str, message: &str, zh_tw: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            (
                "message_zh_tw".to_string(),
                JsonValue::String(zh_tw.to_string()),
            ),
        ]),
    }
}

pub(crate) fn invalid_sid(field: &'static str) -> WeftonError {
    let zh = match field {
        "agent" => "縮權啟動計畫的代理 SID 格式無效，請由 SID 帳冊重新取得。",
        "environment" => "縮權啟動計畫的環境 SID 格式無效，請由 SID 帳冊重新取得。",
        _ => "縮權啟動計畫的登入 SID 格式無效，請由 SID 帳冊重新取得。",
    };
    let mut error = refusal(
        ErrorCode::InvalidInput,
        "invalid_restricted_sid",
        &format!(
            "the restricted launch plan has an invalid {field} SID; take it again from the SID ledger"
        ),
        zh,
    );
    error
        .details
        .insert("field".to_string(), JsonValue::String(field.to_string()));
    error
}

pub(crate) fn elevated_session() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "elevated_session",
        "wefton runs elevated, so agent files would be owned by Administrators; run it from a normal (non-elevated) terminal",
        "wefton 正以系統管理員權限執行，代理建立的檔案會歸系統管理員所有；請從一般（未提升權限）的終端機執行。",
    )
}

pub(crate) fn caller_in_space() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "caller_in_space",
        "this command was started inside an agent space; run it from the leader side",
        "這個指令是在代理空間內啟動的；請改從主控端執行。",
    )
}

pub(crate) fn token_verify_failed(field: TokenField) -> WeftonError {
    let mut error = refusal(
        ErrorCode::IntegrityFailure,
        "token_verify_failed",
        &format!(
            "the child token is not what was planned (field {}); the child was stopped before it ran. This is a defect: report it",
            field.as_str()
        ),
        &format!(
            "子程序的權杖與計畫不符（{}）；子程序在執行前已終止。這是程式缺陷，請回報。",
            field.zh_tw()
        ),
    );
    error.details.insert(
        "field".to_string(),
        JsonValue::String(field.as_str().to_string()),
    );
    error
}

pub(crate) fn job_not_restricted(field: &'static str) -> WeftonError {
    let mut error = refusal(
        ErrorCode::InvalidInput,
        "restricted_job_required",
        &format!(
            "a restricted launch needs a fresh job made by create_restricted_job (check {field} failed)"
        ),
        "縮權啟動需要一個由 create_restricted_job 建立、尚無任何程序的工作物件；這個工作物件不符合。",
    );
    error
        .details
        .insert("field".to_string(), JsonValue::String(field.to_string()));
    error
}

pub(crate) fn interactive_desktop_unprotected(object: &'static str) -> WeftonError {
    let mut error = refusal(
        ErrorCode::Forbidden,
        "interactive_desktop_unprotected",
        &format!(
            "the owner's interactive {object} could not be closed to agents; no agent is started. Run wefton from the owner's normal desktop session"
        ),
        "無法禁止代理存取擁有者的互動式視窗站或桌面，未啟動任何代理；請在擁有者的一般桌面工作階段執行 wefton。",
    );
    error
        .details
        .insert("field".to_string(), JsonValue::String(object.to_string()));
    error
}

pub(crate) fn restricted_window_access_denied(object: &'static str, granted: u32) -> WeftonError {
    let mut error = refusal(
        ErrorCode::Forbidden,
        "restricted_window_access_denied",
        &format!(
            "the agent token would not get the rights it needs on its window {object} (granted {granted:#x}); no process was started. Report this with the window station name"
        ),
        "代理權杖在它的視窗站或桌面上得不到初始化所需的權限，未啟動任何程序；請連同視窗站名稱回報。",
    );
    error
        .details
        .insert("field".to_string(), JsonValue::String(object.to_string()));
    error.details.insert(
        "granted".to_string(),
        JsonValue::String(format!("{granted:#x}")),
    );
    error
}

/// The agent token would get MORE than planned on its window station or desktop (rights that let
/// it change an object other trees share). Refused before any process exists.
pub(crate) fn restricted_window_access_excess(
    object: &'static str,
    granted: u32,
    allowed: u32,
) -> WeftonError {
    let mut error = refusal(
        ErrorCode::Forbidden,
        "restricted_window_access_excess",
        &format!(
            "the agent token would get more than planned on its window {object} (granted {granted:#x}, allowed {allowed:#x}); no process was started. Remove the extra entries with the window-access removal, then launch again"
        ),
        "代理權杖在它的視窗站或桌面上會得到超出規劃的權限，未啟動任何程序；請先執行視窗權限移除，再重新啟動。",
    );
    for (key, value) in [
        ("field", object.to_string()),
        ("granted", format!("{granted:#x}")),
        ("allowed", format!("{allowed:#x}")),
    ] {
        error
            .details
            .insert(key.to_string(), JsonValue::String(value));
    }
    error
}

/// NTSTATUS a process exits with when a DLL (user32 attaching to its station / desktop) fails
/// to initialise.
pub(crate) const STATUS_DLL_INIT_FAILED: u32 = 0xC000_0142;

pub(crate) fn restricted_child_init_failed(code: u32, desktop: &str) -> WeftonError {
    let mut error = refusal(
        ErrorCode::IoError,
        "restricted_child_init_failed",
        &format!(
            "the restricted child ended with exit {code:#010x} (STATUS_DLL_INIT_FAILED), the status a process gets when user32 cannot attach it to its window station and desktop; the exit code alone does not show whether the child ran code of its own first. Report this with the desktop name"
        ),
        "縮權子程序以 STATUS_DLL_INIT_FAILED 結束，這是 user32 無法把程序接上視窗站與桌面時的狀態碼；僅憑結束碼無法判斷子程序是否先執行過自己的程式碼。請連同桌面名稱回報。",
    );
    error.details.insert(
        "exit_code".to_string(),
        JsonValue::String(format!("{code:#010x}")),
    );
    let desktop: String = desktop.chars().take(120).collect();
    error
        .details
        .insert("desktop".to_string(), JsonValue::String(desktop));
    error
}

pub(crate) fn window_revoke_incomplete(object: &'static str) -> WeftonError {
    let mut error = refusal(
        ErrorCode::IoError,
        "window_revoke_incomplete",
        &format!(
            "the agent access entries on the {object} could not all be removed; run the removal again, or sign out to clear them"
        ),
        "無法完整移除視窗站或桌面上的代理存取項目；請再執行一次移除，或登出以清除。",
    );
    error
        .details
        .insert("field".to_string(), JsonValue::String(object.to_string()));
    error
}

/// Validates an install environment SID E (`S-1-5-21-<triple>-1000`) on its own.
pub(crate) fn validate_environment_sid(environment: &str) -> Result<(), WeftonError> {
    match parse_install_sid(environment) {
        Some((_, ENVIRONMENT_RID)) => Ok(()),
        _ => Err(invalid_sid("environment")),
    }
}

pub(crate) fn session_station_unsafe(field: &'static str) -> WeftonError {
    let mut error = refusal(
        ErrorCode::Forbidden,
        "session_station_unsafe",
        &format!(
            "the logon-session window station is open to other principals ({field} check failed); agents are not started on it. Sign out and in again to get a fresh station"
        ),
        "登入工作階段的視窗站開放給其他身分，代理不會在上面啟動；請登出再登入以取得新的視窗站。",
    );
    error
        .details
        .insert("field".to_string(), JsonValue::String(field.to_string()));
    error
}

pub(crate) fn install_holder_unknown(step: &'static str, os_error: i32) -> WeftonError {
    let mut error = refusal(
        ErrorCode::Conflict,
        "install_holder_unknown",
        &format!(
            "cannot tell whether an agent of this install is still running ({step} failed, OS error {os_error}); nothing was changed"
        ),
        &format!(
            "無法判斷此安裝的代理是否仍在執行（{step} 失敗，系統錯誤 {os_error}）；未做任何變更。"
        ),
    );
    error
        .details
        .insert("step".to_string(), JsonValue::String(step.to_string()));
    error
}

pub(crate) fn session_station_in_use(principal: &str, pid: u32) -> WeftonError {
    let principal: String = principal.chars().take(80).collect();
    let mut error = refusal(
        ErrorCode::Forbidden,
        "session_station_unsafe",
        &format!(
            "another wefton install has agents running on this logon session's window station (process {pid}); agents of two installs never share it. Stop that install's agents, then try again"
        ),
        &format!(
            "另一個 wefton 安裝的代理正在此登入工作階段的視窗站上執行（程序 {pid}）；兩個安裝的代理不共用視窗站。請先停止該安裝的代理再重試。"
        ),
    );
    for (key, value) in [
        ("field", "live_install".to_string()),
        ("principal", principal),
        ("pid", pid.to_string()),
    ] {
        error
            .details
            .insert(key.to_string(), JsonValue::String(value));
    }
    error
}

/// Rejects NUL and control characters before any argv / env / cwd use (PROJECT-RULES 9). Tab, CR
/// and LF stay allowed inside argv entries and env values (scripts); nowhere else.
pub(crate) fn validate_request(
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
) -> Result<(), WeftonError> {
    let strict = |text: &str| !text.is_empty() && !text.chars().any(char::is_control);
    let lenient = |text: &str| {
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    };
    let field = if !strict(&request.command) {
        Some("command")
    } else if !request.argv.iter().all(|arg| lenient(arg)) {
        Some("argv")
    } else if !strict(&request.cwd.to_string_lossy()) {
        Some("cwd")
    } else if !request
        .environment
        .iter()
        .all(|(name, value)| strict(name) && !name.contains('=') && lenient(value))
    {
        Some("environment")
    } else {
        None
    };
    match field {
        None => Ok(()),
        Some(field) => {
            let mut error = refusal(
                ErrorCode::InvalidInput,
                "restricted_request_invalid",
                &format!(
                    "the restricted launch request has an empty value or a control character in {field}"
                ),
                "縮權啟動請求含有空值或控制字元，已拒絕啟動。",
            );
            error
                .details
                .insert("field".to_string(), JsonValue::String(field.to_string()));
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "S-1-5-21-11-22-33-100001";
    const E: &str = "S-1-5-21-11-22-33-1000";
    const L: &str = "S-1-5-21-11-22-33-2000";

    fn reason(error: &WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason,
            other => panic!("reason missing: {other:?}"),
        }
    }

    fn zh(error: &WeftonError) -> &str {
        match error.details.get("message_zh_tw") {
            Some(JsonValue::String(text)) => text,
            other => panic!("zh-TW text missing: {other:?}"),
        }
    }

    #[test]
    fn plan_lists_six_sids_in_launch_order() {
        let plan = RestrictedTokenPlan::new(A, E, Some(L)).expect("valid plan");
        assert_eq!(
            plan.restricting_sids(),
            [A, E, L, "S-1-5-12", "S-1-5-32-545", "S-1-1-0"]
        );
        let plan = RestrictedTokenPlan::new(A, E, None).expect("valid plan without login");
        assert_eq!(
            plan.restricting_sids(),
            [A, E, "S-1-5-12", "S-1-5-32-545", "S-1-1-0"]
        );
        assert_eq!(plan.agent_sid(), A);
    }

    #[test]
    fn plan_rejects_malformed_or_mismatched_sids_naming_the_field() {
        let cases = [
            ("S-1-5-21-11-22-33", E, None, "agent"),
            ("S-1-5-21-11-22-33-999", E, None, "agent"),
            ("S-1-5-32-545", E, None, "agent"),
            ("S-1-5-21-11-22-33-0100001", E, None, "agent"),
            ("S-1-5-21-11-22-33-100001\0", E, None, "agent"),
            ("S-1-5-21-11-22-33-100001-7", E, None, "agent"),
            (A, "S-1-5-21-11-22-34-1000", None, "environment"),
            (A, "S-1-5-21-11-22-33-1001", None, "environment"),
            (A, E, Some("S-1-5-21-11-22-33-1999"), "login"),
            (A, E, Some("S-1-5-21-11-22-33-100000"), "login"),
            (A, E, Some("S-1-5-21-12-22-33-2000"), "login"),
            (A, E, Some("S-1-1-0"), "login"),
        ];
        for (agent, environment, login, field) in cases {
            let error = RestrictedTokenPlan::new(agent, environment, login).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{agent} {environment}");
            assert_eq!(reason(&error), "invalid_restricted_sid");
            assert_eq!(
                error.details.get("field"),
                Some(&JsonValue::String(field.to_string()))
            );
            assert!(error.message.contains(field));
            assert!(zh(&error).contains("SID"));
        }
        let long = format!("S-1-5-21-{}-1-1-100000", "1".repeat(80));
        assert!(RestrictedTokenPlan::new(&long, E, None).is_err());
    }

    #[test]
    fn requests_with_control_bytes_are_refused_naming_the_field() {
        use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
        let base = ProcessSpawnRequest {
            command: r"C:\Windows\System32\cmd.exe".to_string(),
            argv: vec!["/C".to_string(), "echo a\r\necho\tb".to_string()],
            cwd: std::path::PathBuf::from(r"C:\work"),
            environment: [("SystemRoot".to_string(), r"C:\Windows".to_string())]
                .into_iter()
                .collect(),
            controls: SpawnControls::none(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "wrt01".to_string(),
                phase: "spawn".to_string(),
                remaining_ms: 1_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        };
        validate_request(&base).expect("tab, CR and LF stay allowed in argv");
        let mut cases: Vec<(ProcessSpawnRequest, &str)> = Vec::new();
        let mut bad = base.clone();
        bad.command = "cmd\0.exe".to_string();
        cases.push((bad, "command"));
        let mut bad = base.clone();
        bad.argv.push("a\0b".to_string());
        cases.push((bad, "argv"));
        let mut bad = base.clone();
        bad.cwd = std::path::PathBuf::from("C:\\wo\u{1b}rk");
        cases.push((bad, "cwd"));
        let mut bad = base.clone();
        bad.environment
            .insert("PA\nTH".to_string(), "x".to_string());
        cases.push((bad, "environment"));
        let mut bad = base.clone();
        bad.environment
            .insert("PATH".to_string(), "x\0y".to_string());
        cases.push((bad, "environment"));
        let mut bad = base;
        bad.environment.insert("A=B".to_string(), "x".to_string());
        cases.push((bad, "environment"));
        for (request, field) in cases {
            let error = validate_request(&request).unwrap_err();
            assert_eq!(reason(&error), "restricted_request_invalid");
            assert_eq!(
                error.details.get("field"),
                Some(&JsonValue::String(field.to_string()))
            );
            assert!(error.message.contains(field));
            assert!(zh(&error).contains("控制字元"));
        }
    }

    #[test]
    fn window_access_refusal_names_object_and_granted_rights() {
        let error = restricted_window_access_denied("station", 0x103);
        assert_eq!(reason(&error), "restricted_window_access_denied");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("granted"),
            Some(&JsonValue::String("0x103".to_string()))
        );
        assert!(error.message.contains("station"));
        assert!(zh(&error).contains("權限"));
    }

    #[test]
    fn init_failure_is_a_bilingual_refusal_naming_the_desktop() {
        let error =
            restricted_child_init_failed(STATUS_DLL_INIT_FAILED, r"Service-0x0-1$\wefton-rt-1-2");
        assert_eq!(reason(&error), "restricted_child_init_failed");
        assert_eq!(
            error.details.get("exit_code"),
            Some(&JsonValue::String("0xc0000142".to_string()))
        );
        assert_eq!(
            error.details.get("desktop"),
            Some(&JsonValue::String(
                r"Service-0x0-1$\wefton-rt-1-2".to_string()
            ))
        );
        assert!(error.message.contains("0xc0000142"));
        assert!(!error.message.contains("ran no code"));
        assert!(error.message.contains("does not show whether"));
        assert!(zh(&error).contains("無法判斷"));
    }

    #[test]
    fn window_access_excess_names_object_granted_and_allowed() {
        let error = restricted_window_access_excess("station", 0xF037F, 0x20062);
        assert_eq!(reason(&error), "restricted_window_access_excess");
        assert_eq!(error.code, ErrorCode::Forbidden);
        for (key, value) in [
            ("field", "station"),
            ("granted", "0xf037f"),
            ("allowed", "0x20062"),
        ] {
            assert_eq!(
                error.details.get(key),
                Some(&JsonValue::String(value.to_string())),
                "{key}"
            );
        }
        assert!(error.message.is_ascii() && error.message.contains("more than planned"));
        assert!(zh(&error).contains("超出規劃"));
    }

    #[test]
    fn revoke_inputs_and_refusal_are_checked() {
        validate_environment_sid(E).expect("install E");
        for bad in [A, "S-1-1-0", "S-1-5-21-11-22-33-1001", ""] {
            assert_eq!(
                reason(&validate_environment_sid(bad).unwrap_err()),
                "invalid_restricted_sid"
            );
        }
        let error = window_revoke_incomplete("desktop");
        assert_eq!(reason(&error), "window_revoke_incomplete");
        assert!(error.message.contains("desktop"));
        assert!(zh(&error).contains("登出"));
    }

    #[test]
    fn interactive_refusal_names_the_object_in_both_languages() {
        let error = interactive_desktop_unprotected("station");
        assert_eq!(reason(&error), "interactive_desktop_unprotected");
        assert_eq!(
            error.details.get("field"),
            Some(&JsonValue::String("station".to_string()))
        );
        assert!(error.message.contains("station"));
        assert!(zh(&error).contains("互動式"));
        let error = session_station_unsafe("dacl");
        assert_eq!(reason(&error), "session_station_unsafe");
        assert!(error.message.contains("dacl"));
        assert!(zh(&error).contains("視窗站"));
    }

    #[test]
    fn creation_flags_are_fixed_and_never_detached() {
        assert_eq!(RESTRICTED_CREATION_FLAGS & DETACHED_PROCESS, 0);
        assert_eq!(RESTRICTED_CREATION_FLAGS, 0x0808_4404);
        assert_eq!(JOB_UI_RESTRICTIONS, 0xFF);
    }

    #[test]
    fn sid_sets_compare_without_order_or_case() {
        let planned = [A.to_string(), "S-1-1-0".to_string()];
        assert!(same_sid_set(
            &planned,
            &["s-1-1-0".to_string(), A.to_string()]
        ));
        assert!(!same_sid_set(&planned, &[A.to_string()]));
        assert!(!same_sid_set(
            &planned,
            &[A.to_string(), "S-1-1-0".to_string(), E.to_string()]
        ));
    }

    #[test]
    fn refusals_carry_stable_reasons_and_both_languages() {
        for (error, expected, code) in [
            (elevated_session(), "elevated_session", ErrorCode::Forbidden),
            (caller_in_space(), "caller_in_space", ErrorCode::Forbidden),
            (
                job_not_restricted("ui_restrictions"),
                "restricted_job_required",
                ErrorCode::InvalidInput,
            ),
        ] {
            assert_eq!(reason(&error), expected);
            assert_eq!(error.code, code);
            assert!(error.message.is_ascii() && !error.message.is_empty());
            assert!(!zh(&error).is_ascii());
            assert!(!zh(&error).contains("run it"));
        }
        assert!(
            elevated_session()
                .message
                .contains("(non-elevated) terminal")
        );
        assert!(zh(&elevated_session()).contains("未提升權限"));
        assert!(zh(&caller_in_space()).contains("主控端"));
        for field in TokenField::ALL {
            let error = token_verify_failed(field);
            assert_eq!(reason(&error), "token_verify_failed");
            assert_eq!(error.code, ErrorCode::IntegrityFailure);
            assert_eq!(
                error.details.get("field"),
                Some(&JsonValue::String(field.as_str().to_string()))
            );
            assert!(error.message.contains(field.as_str()));
            assert!(zh(&error).contains(field.zh_tw()));
            assert!(!zh(&error).contains(field.as_str()) || field == TokenField::Job);
        }
    }
}
