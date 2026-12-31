pub type Language = wefton_feature_ports::skills::SkillLanguage;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitCode {
    Success,
    RuntimeFailure,
    UsageError,
    NotBuilt,
    RefusedTerminal,
}
#[derive(Debug, Clone, PartialEq)]
pub enum CommandFailure {
    Usage(String),
    Service(wefton_foundation::core_error::WeftonError),
    Runtime(String),
}
pub fn exit_code(exit: ExitCode) -> i32 {
    match exit {
        ExitCode::Success => 0,
        ExitCode::RuntimeFailure => 1,
        ExitCode::UsageError => 2,
        ExitCode::NotBuilt => 3,
        ExitCode::RefusedTerminal => 6,
    }
}
pub(crate) fn check_decision(lang: Language) -> &'static str {
    crate::ui_text::pick_lang(
        lang,
        "Who decides what is run? On Linux, wefton finds tests and tries them offline. Tests that pass run on every report. The leader can add run: lines to a task. Without either, only a reviewer can check the work.",
        "誰決定要執行什麼？在 Linux 上，wefton 會尋找測試並離線試跑。通過的測試往後每次回報都會執行。負責人也能在任務中加上 run: 指令。兩者都沒有時，就只能靠審查者檢視成果。",
    )
}

pub fn usage(
    registry: &dyn wefton_feature_ports::commands::CommandRegistry,
    lang: Language,
) -> String {
    let lines = registry
        .commands()
        .into_iter()
        .flat_map(|c| c.usage)
        .collect::<Vec<_>>()
        .join("\n");
    let heading = usage_heading(lang.clone());
    let checks = check_decision(lang.clone());
    // The top help names the leader guide in its first lines.
    let pointer = crate::ui_text::pick_lang(
        lang.clone(),
        "New here? Start with: wefton guide",
        "初次使用？請先執行：wefton guide",
    );
    // `host-service` is routed before the command table on purpose (it must
    // answer even when the services cannot start), so it is not in the
    // registry: it is listed here instead, or nobody finds it.
    let extra = crate::ui_text::pick_lang(
        lang,
        "host-service <serve|supervise|health|status|trees|relaunch|stop> [options] / run or query the host lifecycle service (Linux; see: wefton host-service --help)",
        "host-service <serve|supervise|health|status|trees|relaunch|stop> [選項] / 執行或查詢主機生命週期服務（Linux；詳見：wefton host-service --help）",
    );
    format!("{heading}\n\n{checks}\n{pointer}\n\n{lines}\n{extra}\n")
}

pub(crate) fn usage_heading(lang: Language) -> &'static str {
    crate::ui_text::pick_lang(
        lang,
        "Usage: wefton <command> [options]",
        "用法：wefton <命令> [選項]",
    )
}

/// Edit distance shared with the agent-tool argument guard.
pub fn edit_distance_pub(left: &str, right: &str) -> usize {
    edit_distance(left, right)
}

pub(crate) fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (i, ch) in left.chars().enumerate() {
        let mut next = vec![i + 1];
        for (j, &target) in right.iter().enumerate() {
            let cost = usize::from(ch != target);
            next.push((next[j] + 1).min(row[j + 1] + 1).min(row[j] + cost));
        }
        row = next;
    }
    row[right.len()]
}
/// Keep misspellings on one short line even when the invalid word contains
/// control characters. The head line is bilingual; a guess names only really
/// near commands, and a command that only the Linux build offers is named as
/// such on Windows instead of a spelling guess at an unrelated command.
pub fn unknown_command(word: &str, valid: &[String], platform: &str, lang: Language) -> String {
    use wefton_feature_ports::commands::{catalog, guide};

    let _ = lang;
    let bounded: String = word.chars().take(64).collect();
    let clean: String = bounded.chars().flat_map(char::escape_debug).collect();
    let head = format!("unknown command: {clean} / 未知指令：{clean}");
    let windows = matches!(platform, "win32" | "windows");
    // The Windows registry deliberately omits skill: no seat gets a skills
    // folder there yet.
    if cfg!(windows) && word == "skill" {
        return format!(
            "{head}; skill is unavailable on Windows: agents there get no skills folder yet / Windows 尚無法使用 skill：那裡的代理還沒有技能資料夾。; see wefton guide"
        );
    }
    if windows && catalog::group(word).is_some() && word != "sandbox" {
        return format!(
            "{head}; unavailable on Windows in this release, run it on Linux; see wefton guide / 此版本 Windows 不提供，請在 Linux 上執行；請參閱 wefton guide"
        );
    }
    if word == "sandbox" && !windows {
        return format!("{head}; use: wefton guide windows");
    }
    if matches!(word, "cleanup" | "prune") {
        return format!("{head}; use: wefton maintenance / 請改用：wefton maintenance");
    }
    let near = near_names(word, valid);
    if near.is_empty() {
        return format!("{head}; see wefton guide");
    }
    let names = near
        .iter()
        .map(|name| {
            wefton_foundation::next_command::PrintedCommand::wefton(&[])
                .arg(*name)
                .to_string()
        })
        .collect::<Vec<_>>()
        .join(", ");
    let topic = guide::PAGES.iter().find(|page| {
        page.english.lines().any(|line| {
            line.strip_prefix("- `wefton ")
                .and_then(|example| example.split([' ', '`']).next())
                == Some(near[0])
        })
    });
    let guide_cmd = topic.map(|page| {
        wefton_foundation::next_command::PrintedCommand::wefton(&["guide", page.topic]).to_string()
    });
    match guide_cmd {
        Some(cmd) => format!("{head}; did you mean: {names} / 您是想輸入：{names}; see {cmd}"),
        None => format!("{head}; did you mean: {names} / 您是想輸入：{names}; see wefton guide"),
    }
}

/// Really near names first: at most two edits, and the edits stay within
/// half the word, so short words guess almost nothing while a transposed
/// typo like `bacth` still finds `batch`.
fn near_names<'a>(word: &str, valid: &'a [String]) -> Vec<&'a str> {
    let width = word.chars().count();
    let mut near: Vec<(&'a str, usize)> = valid
        .iter()
        .map(|candidate| {
            let distance = edit_distance(word, candidate);
            (candidate.as_str(), distance)
        })
        .filter(|(candidate, distance)| {
            *distance <= 2 && *distance * 2 <= width.max(candidate.chars().count())
        })
        .collect();
    near.sort_by(|left, right| left.1.cmp(&right.1).then(left.0.cmp(right.0)));
    near.truncate(3);
    near.into_iter().map(|(name, _)| name).collect()
}

pub fn unknown_subcommand(
    group: &str,
    sub: Option<&str>,
    valid: &[String],
    lang: Language,
) -> String {
    let _ = lang;
    let word = sub.unwrap_or("(none)");
    let bounded: String = word.chars().take(64).collect();
    let clean: String = bounded.chars().flat_map(char::escape_debug).collect();
    let mut result = format!("unknown {group}: {clean} / 未知指令：{clean}");
    // The Windows registry deliberately omits skill: no seat gets a skills
    // folder there yet.
    if cfg!(windows) && group == "command" && sub == Some("skill") {
        result.push_str("; skill is unavailable on Windows: agents there get no skills folder yet / Windows 尚無法使用 skill：那裡的代理還沒有技能資料夾。; see wefton guide");
        return result;
    }
    if let Some(word) = sub {
        let near = near_names(word, valid);
        if !near.is_empty() {
            let names = near.join(", ");
            result.push_str(&format!("\ndid you mean: {names} / 您是想輸入：{names}"));
        }
    }
    result
}

pub fn recovery_command(cmd: &str, flags: &std::collections::BTreeMap<String, String>) -> String {
    let render = |powershell: bool| {
        let args = flags
            .iter()
            .map(|(k, v)| {
                format!(
                    "--{k} {}",
                    if powershell {
                        wefton_foundation::next_command::quote_powershell(v, true)
                    } else {
                        wefton_foundation::next_command::quote_posix(v, true)
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        format!("wefton {cmd} {args}")
    };
    let posix = render(false);
    if flags.values().any(|v| v.contains('\'')) {
        format!("POSIX: {posix}\nPowerShell: {}", render(true))
    } else {
        posix
    }
}
pub fn msg(
    _key: &str,
    _lang: Language,
    _params: &std::collections::BTreeMap<String, String>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "message catalogue unavailable",
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    ))
}
pub fn error_line(
    error: &wefton_foundation::core_error::WeftonError,
    lang: Language,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> String {
    use wefton_foundation::core_error::{JsonValue, error_code_text};
    let (token, reason) = match error.details.get("reason") {
        Some(JsonValue::String(s)) if !s.is_empty() => (s.as_str(), format!(" ({s})")),
        _ => ("", String::new()),
    };
    wefton_foundation::redact::scrub_secrets(
        &format!(
            "error {}{reason}: {}{}",
            error_code_text(error.code),
            crate::text_table::localize_lang(lang.clone(), token, &error.message),
            deadline_suffix(error, lang)
        ),
        held,
    )
}

pub fn deadline_suffix(
    error: &wefton_foundation::core_error::WeftonError,
    lang: Language,
) -> &'static str {
    use wefton_foundation::core_error::JsonValue;
    match error.details.get("deadline") {
        Some(JsonValue::String(value)) if value == "run" => {
            crate::ui_text::pick_lang(lang, " (run deadline)", "（執行期限）")
        }
        Some(JsonValue::String(value)) if value == "spawn_confirmation" => {
            crate::ui_text::pick_lang(lang, " (spawn confirmation deadline)", "（啟動確認期限）")
        }
        _ => "",
    }
}

pub fn lock_failure_suffix(error: &wefton_foundation::core_error::WeftonError) -> String {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(text)) if text.starts_with("lock_") => text.as_str(),
        _ => return String::new(),
    };
    if error.code != ErrorCode::IoError {
        return String::new();
    }
    let mut out = format!(" (reason={reason}");
    if let Some(JsonValue::String(path)) = error.details.get("path") {
        out.push_str(&format!(" path={path}"));
    }
    if let Some(JsonValue::Bool(flag)) = error.details.get("retryable") {
        out.push_str(&format!(" retryable={flag}"));
    }
    out.push(')');
    out
}

pub fn refusal_detail_suffix(error: &wefton_foundation::core_error::WeftonError) -> String {
    use wefton_foundation::core_error::JsonValue;
    let part = |key: &str| match error.details.get(key) {
        Some(JsonValue::String(text))
            if (1..=64).contains(&text.chars().count())
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.:/-".contains(c)) =>
        {
            Some(format!("{key}={text}"))
        }
        _ => None,
    };
    let mut parts: Vec<String> = [
        "reason",
        "slot",
        "method",
        "field",
        "machine_code",
        "cause",
        "elapsed_ms",
        "turn_status",
        "failure_class",
        "turn_reason",
        "scope_result",
        "scope_unit",
        "unconfirmed_step",
        "grant",
        "stage",
        "principal",
        "pid",
    ]
    .iter()
    .filter_map(|key| part(key))
    .collect();
    if matches!(error.details.get("machine_code"), Some(JsonValue::String(code)) if code == "linux_login_lock_busy")
    {
        parts.extend(["holder", "since"].into_iter().filter_map(part));
    }
    if part("turn_reason").is_none()
        && let Some(JsonValue::String(message)) = error.details.get("turn_reason")
    {
        let text = wefton_foundation::runtime_diag::turn_reason(message);
        parts.push(format!("turn_reason={text:?}"));
    }
    if let Some(JsonValue::String(note)) = error.details.get("note_zh") {
        let bounded: String = note.chars().take(128).collect();
        parts.push(format!("note_zh={bounded:?}"));
    }
    for key in [
        "expected",
        "actual",
        "competing_ids",
        "probe_path",
        "exit_status",
        "backend_stderr",
        "bwrap_stderr",
        "cause_message",
        "refused_path",
        "image",
        "subject",
        "osError",
        "phase_ms",
        "children_not_stopped",
    ] {
        if let Some(JsonValue::String(value)) = error.details.get(key) {
            let bounded: String = value.chars().take(512).collect();
            parts.push(format!("{key}={bounded:?}"));
        }
    }
    if let Some(JsonValue::Number(number)) = error.details.get("errno")
        && let Some(errno) = number.as_i64()
    {
        parts.push(format!("errno={errno}"));
    }
    if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "json_rpc_error")
    {
        if let Some(JsonValue::Number(number)) = error.details.get("code")
            && let Some(code) = number.as_i64()
        {
            parts.push(format!("rpc_code={code}"));
        }
        if let Some(JsonValue::String(message)) = error.details.get("message") {
            let bounded: String = message.chars().take(512).collect();
            parts.push(format!("rpc_message={bounded:?}"));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(" "))
    }
}

pub fn report_failure(
    error: &CommandFailure,
    lang: Language,
    held: &wefton_foundation::redact::HeldValueRegistry,
    stderr: &mut dyn std::io::Write,
) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, wefton_error};
    let (text, exit) = match error {
        CommandFailure::Usage(s) => (
            format!(
                "error: {}\n{}\n",
                crate::text_table::localize_lang(lang.clone(), "", s),
                crate::text_table::localize_lang(
                    lang.clone(),
                    "",
                    "run \"wefton --help\" for usage"
                )
            ),
            ExitCode::UsageError,
        ),
        CommandFailure::Service(e) => (
            format!("{}\n", error_line(e, lang, held)),
            ExitCode::RuntimeFailure,
        ),
        CommandFailure::Runtime(s) => (
            format!(
                "error: {}\n",
                crate::text_table::localize_lang(lang.clone(), "", s)
            ),
            ExitCode::RuntimeFailure,
        ),
    };
    let text = wefton_foundation::redact::scrub_secrets(&text, held);
    stderr.write_all(text.as_bytes()).map_err(|_| {
        wefton_error(
            ErrorCode::IoError,
            "failed to write diagnostic",
            &Default::default(),
            held,
        )
    })?;
    Ok(exit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    #[test]
    fn csd_deadline_suffix_localized() {
        let held = wefton_foundation::redact::held_value_registry();
        let run = WeftonError {
            code: ErrorCode::Unsupported,
            message: "model discovery timed out".into(),
            details: [
                ("reason".into(), JsonValue::String("exec_timeout".into())),
                ("deadline".into(), JsonValue::String("run".into())),
            ]
            .into(),
        };
        let spawn = WeftonError {
            code: ErrorCode::IoError,
            message: "process spawn outcome uncertain".into(),
            details: [
                ("reason".into(), JsonValue::String("spawn_uncertain".into())),
                (
                    "spawn_reconcile_token".into(),
                    JsonValue::String("test-slow-spawn".into()),
                ),
                (
                    "deadline".into(),
                    JsonValue::String("spawn_confirmation".into()),
                ),
            ]
            .into(),
        };
        assert_eq!(
            [
                error_line(&run, Language::En, &held).ends_with(" (run deadline)"),
                error_line(&run, Language::ZhTw, &held).ends_with("（執行期限）"),
                error_line(&spawn, Language::En, &held).ends_with(" (spawn confirmation deadline)"),
                error_line(&spawn, Language::ZhTw, &held).ends_with("（啟動確認期限）"),
            ],
            [true; 4]
        );
        let plain = WeftonError {
            code: ErrorCode::Unsupported,
            message: "model discovery failed".into(),
            details: [("reason".into(), JsonValue::String("exec_failed".into()))].into(),
        };
        for lang in [Language::En, Language::ZhTw] {
            let line = error_line(&plain, lang, &held);
            assert!(
                !line.contains("deadline") && !line.contains("期限"),
                "no deadline suffix expected in {line}"
            );
        }
    }

    fn lock_failure(code: ErrorCode, with_path: bool) -> WeftonError {
        let mut details = std::collections::BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("lock_timeout".into()),
        );
        details.insert("retryable".to_string(), JsonValue::Bool(true));
        if with_path {
            details.insert(
                "path".to_string(),
                JsonValue::String("locks/effect-authorization.lock".into()),
            );
        }
        WeftonError {
            code,
            message: "advisory lock failed".into(),
            details,
        }
    }
    #[test]
    fn lock_failure_suffix_names_reason_and_path() {
        assert_eq!(
            lock_failure_suffix(&lock_failure(ErrorCode::IoError, true)),
            " (reason=lock_timeout path=locks/effect-authorization.lock retryable=true)"
        );
        assert_eq!(
            lock_failure_suffix(&lock_failure(ErrorCode::IoError, false)),
            " (reason=lock_timeout retryable=true)"
        );
    }
    #[test]
    fn verifier_details_never_reach_cli_output() {
        // The service allowlists effect-authorization error details, and the
        // CLI renderer only surfaces the code, the reason and the message: a
        // caller-supplied verifier detail can never reach CLI output through
        // this path even if one were present on the error.
        let error = WeftonError {
            code: ErrorCode::Forbidden,
            message: "session.run effect authorization failed / session.run 效果授權失敗".into(),
            details: [
                ("reason".into(), JsonValue::String("grant_denied".into())),
                ("operation".into(), JsonValue::String("session.run".into())),
                (
                    "lease_token".into(),
                    JsonValue::String("unregistered-canary-7349".into()),
                ),
            ]
            .into(),
        };
        let held = wefton_foundation::redact::held_value_registry();
        for lang in [Language::En, Language::ZhTw] {
            let line = error_line(&error, lang, &held);
            assert!(line.contains("session.run"), "operation missing: {line}");
            assert!(
                !line.contains("canary") && !line.contains("lease_token"),
                "CLI output leaked a verifier detail: {line}"
            );
        }
    }
    #[test]
    fn lock_failure_suffix_is_empty_for_other_errors() {
        assert_eq!(
            lock_failure_suffix(&lock_failure(ErrorCode::Forbidden, true)),
            ""
        );
        let other = WeftonError {
            code: ErrorCode::IoError,
            message: "disk".into(),
            details: [("reason".into(), JsonValue::String("write_failed".into()))].into(),
        };
        assert_eq!(lock_failure_suffix(&other), "");
    }
    #[test]
    fn refusal_detail_suffix_names_children_not_stopped() {
        let error = WeftonError {
            code: ErrorCode::Conflict,
            message: "the recorded pid belongs to a different process".into(),
            details: [
                (
                    "reason".into(),
                    JsonValue::String("pid_identity_mismatch".into()),
                ),
                (
                    "children_not_stopped".into(),
                    JsonValue::String("7001, 7002".into()),
                ),
            ]
            .into(),
        };
        let suffix = refusal_detail_suffix(&error);
        assert!(
            suffix.contains("children_not_stopped=\"7001, 7002\""),
            "{suffix}"
        );
    }
    fn not_ready(code: ErrorCode, reason: Option<&str>, field: Option<&str>) -> WeftonError {
        let mut details = std::collections::BTreeMap::new();
        if let Some(reason) = reason {
            details.insert("reason".to_string(), JsonValue::String(reason.into()));
        }
        if let Some(field) = field {
            details.insert("field".to_string(), JsonValue::String(field.into()));
        }
        WeftonError {
            code,
            message: "selected launch is unverified".into(),
            details,
        }
    }
    #[test]
    fn refusal_detail_suffix_names_reason_and_field() {
        let error = not_ready(
            ErrorCode::PluginNotReady,
            Some("selected_launch_unverified"),
            Some("effort"),
        );
        assert_eq!(
            refusal_detail_suffix(&error),
            " (reason=selected_launch_unverified field=effort)"
        );
        let no_field = not_ready(
            ErrorCode::PluginNotReady,
            Some("selected_launch_unverified"),
            None,
        );
        assert_eq!(
            refusal_detail_suffix(&no_field),
            " (reason=selected_launch_unverified)"
        );
    }
    #[test]
    fn refusal_detail_suffix_accepts_other_codes_and_drops_unfit_values() {
        let other = not_ready(ErrorCode::Forbidden, Some("blocked"), Some("effort"));
        assert_eq!(
            refusal_detail_suffix(&other),
            " (reason=blocked field=effort)"
        );
        let neither = not_ready(ErrorCode::PluginNotReady, None, None);
        assert_eq!(refusal_detail_suffix(&neither), "");
        let spaced = not_ready(
            ErrorCode::PluginNotReady,
            Some("bad reason"),
            Some("effort"),
        );
        assert_eq!(refusal_detail_suffix(&spaced), " (field=effort)");
        let quoted = not_ready(ErrorCode::PluginNotReady, Some("ok"), Some("a\"b"));
        assert_eq!(refusal_detail_suffix(&quoted), " (reason=ok)");
        let long = not_ready(ErrorCode::PluginNotReady, Some(&"x".repeat(65)), Some("f"));
        assert_eq!(refusal_detail_suffix(&long), " (field=f)");
        let max = "x".repeat(64);
        let fits = not_ready(ErrorCode::PluginNotReady, Some(&max), None);
        assert_eq!(refusal_detail_suffix(&fits), format!(" (reason={max})"));
    }
    #[test]
    fn refusal_detail_suffix_names_note_zh() {
        let mut error = not_ready(
            ErrorCode::Unsupported,
            Some("usage_budget_status_not_in_first_release"),
            None,
        );
        error.details.insert(
            "note_zh".into(),
            JsonValue::String("用量預算狀態在首個版本中不提供。".into()),
        );
        let suffix = refusal_detail_suffix(&error);
        assert!(
            suffix.contains("reason=usage_budget_status_not_in_first_release"),
            "{suffix}"
        );
        assert!(
            suffix.contains("用量預算狀態在首個版本中不提供"),
            "{suffix}"
        );
    }
    #[test]
    fn retained_backend_details_fit_one_diagnostic_line() {
        let mut error = not_ready(ErrorCode::IoError, Some("backend_preflight_exit"), None);
        error.details.insert(
            "probe_path".into(),
            JsonValue::String("/usr/bin/bwrap".into()),
        );
        error.details.insert(
            "exit_status".into(),
            JsonValue::String("exit status: 42".into()),
        );
        error.details.insert(
            "backend_stderr".into(),
            JsonValue::String("denied\nsecond line".into()),
        );
        error.details.insert(
            "errno".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(13)),
        );
        let suffix = refusal_detail_suffix(&error);
        assert!(suffix.contains("probe_path=\"/usr/bin/bwrap\""));
        assert!(suffix.contains("exit_status=\"exit status: 42\""));
        assert!(suffix.contains("denied\\nsecond line"));
        assert!(suffix.contains("errno=13"));
        assert!(!suffix.contains('\n'));
    }
    #[test]
    fn refusal_detail_suffix_names_sandbox_setup_cause() {
        let mut error = not_ready(
            ErrorCode::PluginNotReady,
            Some("retained_spawn_refused"),
            None,
        );
        error.details.insert(
            "machine_code".into(),
            JsonValue::String("bubblewrap_setup_failed".into()),
        );
        error
            .details
            .insert("elapsed_ms".into(), JsonValue::String("110".into()));
        error.details.insert(
            "bwrap_stderr".into(),
            JsonValue::String("bwrap: Creating new namespace failed".into()),
        );
        error
            .details
            .insert("scope_result".into(), JsonValue::String("oom-kill".into()));
        error.details.insert(
            "scope_unit".into(),
            JsonValue::String("wefton-bwrap-1-2-abcdef0123456789".into()),
        );
        let suffix = refusal_detail_suffix(&error);
        assert!(
            suffix.contains("machine_code=bubblewrap_setup_failed"),
            "{suffix}"
        );
        assert!(suffix.contains("elapsed_ms=110"), "{suffix}");
        assert!(
            suffix.contains("bwrap_stderr=\"bwrap: Creating new namespace failed\""),
            "{suffix}"
        );
        assert!(suffix.contains("scope_result=oom-kill"), "{suffix}");
        assert!(
            suffix.contains("scope_unit=wefton-bwrap-1-2-abcdef0123456789"),
            "{suffix}"
        );
        assert!(!suffix.contains('\n'), "{suffix}");
        // A long stderr tail is bounded to one diagnostic line.
        error
            .details
            .insert("bwrap_stderr".into(), JsonValue::String("x".repeat(2048)));
        let bounded = refusal_detail_suffix(&error);
        assert!(bounded.len() < 700, "{bounded}");
        assert!(!bounded.contains('\n'), "{bounded}");
    }

    #[test]
    fn fourstart_busy_code_and_holder_fit_the_suffix() {
        let mut error = not_ready(
            ErrorCode::PluginNotReady,
            Some("retained_spawn_refused"),
            None,
        );
        for (key, value) in [
            ("machine_code", "linux_login_lock_busy"),
            ("holder", "agent_1"),
            ("since", "123"),
        ] {
            error
                .details
                .insert(key.into(), JsonValue::String(value.into()));
        }
        assert_eq!(
            refusal_detail_suffix(&error),
            " (reason=retained_spawn_refused machine_code=linux_login_lock_busy holder=agent_1 since=123)"
        );
    }

    #[test]
    fn retained_binding_refusal_prints_expected_and_actual() {
        let mut error = not_ready(
            ErrorCode::PluginNotReady,
            Some("retained_spawn_refused"),
            Some("mode"),
        );
        for (key, value) in [
            ("machine_code", "linux_launch_binding_changed"),
            ("expected", "app-server"),
            ("actual", "exec"),
        ] {
            error
                .details
                .insert(key.into(), JsonValue::String(value.into()));
        }
        assert_eq!(
            refusal_detail_suffix(&error),
            " (reason=retained_spawn_refused field=mode machine_code=linux_launch_binding_changed expected=\"app-server\" actual=\"exec\")"
        );
    }

    #[test]
    fn spawn_refusal_prints_the_inner_cause() {
        let mut error = not_ready(
            ErrorCode::PluginNotReady,
            Some("retained_spawn_refused"),
            None,
        );
        for (key, value) in [
            ("machine_code", "profile_create_failed"),
            ("cause", "grant_failed"),
            ("cause_message", "the applied ACE did not verify"),
        ] {
            error
                .details
                .insert(key.into(), JsonValue::String(value.into()));
        }
        let suffix = refusal_detail_suffix(&error);
        assert!(
            suffix.contains("machine_code=profile_create_failed"),
            "{suffix}"
        );
        assert!(suffix.contains("cause=grant_failed"), "{suffix}");
        assert!(
            suffix.contains("cause_message=\"the applied ACE did not verify\""),
            "{suffix}"
        );
        assert!(!suffix.contains('\n'), "{suffix}");
    }

    #[test]
    fn native_rpc_refusal_prints_the_local_or_server_details() {
        let mut local = not_ready(
            ErrorCode::InvalidInput,
            Some("runtime_open_binding_mismatch"),
            Some("model"),
        );
        local
            .details
            .insert("method".into(), JsonValue::String("thread/start".into()));
        assert_eq!(
            refusal_detail_suffix(&local),
            " (reason=runtime_open_binding_mismatch method=thread/start field=model)"
        );
        let mut remote = not_ready(
            ErrorCode::Unsupported,
            Some("json_rpc_error"),
            Some("input"),
        );
        remote.details.extend([
            ("method".into(), JsonValue::String("turn/start".into())),
            (
                "code".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(-32600)),
            ),
            (
                "message".into(),
                JsonValue::String("Invalid request: missing field `input`\nsecond line".into()),
            ),
        ]);
        assert_eq!(
            refusal_detail_suffix(&remote),
            r#" (reason=json_rpc_error method=turn/start field=input rpc_code=-32600 rpc_message="Invalid request: missing field `input`\nsecond line")"#
        );
    }

    #[test]
    fn failed_turn_reports_last_rpc_method_status_and_cause() {
        let mut failure = not_ready(ErrorCode::Unsupported, Some("turn_not_completed"), None);
        for (key, value) in [
            ("method", "turn/completed"),
            ("turn_status", "failed"),
            ("turn_reason", "runtime_authentication_required"),
        ] {
            failure
                .details
                .insert(key.into(), JsonValue::String(value.into()));
        }
        assert_eq!(
            refusal_detail_suffix(&failure),
            " (reason=turn_not_completed method=turn/completed turn_status=failed turn_reason=runtime_authentication_required)"
        );
    }

    #[test]
    fn failed_turn_quotes_and_bounds_the_upstream_text() {
        let mut failure = not_ready(ErrorCode::Unsupported, Some("turn_not_completed"), None);
        let long_message = format!("model_not_found\n{}tail", "x".repeat(600));
        failure
            .details
            .insert("turn_reason".into(), JsonValue::String(long_message));
        let suffix = refusal_detail_suffix(&failure);
        assert_eq!(
            suffix,
            format!(
                r#" (reason=turn_not_completed turn_reason="model_not_found\n…\n{}tail")"#,
                "x".repeat(490)
            )
        );
    }

    #[test]
    fn graph_refusal_names_the_absent_slot() {
        let mut error = not_ready(ErrorCode::Unsupported, Some("slot_absent_in_profile"), None);
        error
            .details
            .insert("slot".into(), JsonValue::String("Models".into()));
        assert_eq!(
            refusal_detail_suffix(&error),
            " (reason=slot_absent_in_profile slot=Models)"
        );
    }

    #[test]
    fn diagnostic_scrubs_and_reports_exit() {
        let mut held = wefton_foundation::redact::held_value_registry();
        wefton_foundation::redact::register_held_value(&mut held, "fixture-secret");
        let e = WeftonError {
            code: ErrorCode::Forbidden,
            message: "fixture-secret".into(),
            details: [("reason".into(), JsonValue::String("blocked".into()))].into(),
        };
        let mut out = Vec::new();
        assert_eq!(
            report_failure(&CommandFailure::Service(e), Language::En, &held, &mut out),
            Ok(ExitCode::RuntimeFailure)
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "error FORBIDDEN (blocked): ***\n"
        );
    }
    #[test]
    fn reach_unknown_cause_message_renders_bounded_on_one_line() {
        let mut error = not_ready(
            ErrorCode::PluginNotReady,
            Some("retained_spawn_refused"),
            None,
        );
        error.details.insert(
            "machine_code".into(),
            JsonValue::String("sandbox_reach_unknown".into()),
        );
        error.details.insert(
            "cause_message".into(),
            JsonValue::String(
                "the host's sockets cannot be listed: Permission denied (os error 13)".into(),
            ),
        );
        let suffix = refusal_detail_suffix(&error);
        assert!(
            suffix.contains("machine_code=sandbox_reach_unknown"),
            "{suffix}"
        );
        assert!(
            suffix.contains("cause_message=\"the host's sockets cannot be listed: Permission denied (os error 13)\""),
            "{suffix}"
        );
        assert!(!suffix.contains('\n'), "{suffix}");
    }

    #[test]
    fn shell_quotes() {
        let flags = [("actor".to_string(), "O'Brien".to_string())].into();
        assert_eq!(
            recovery_command("budget reset", &flags),
            "POSIX: wefton budget reset --actor 'O'\\''Brien'\nPowerShell: wefton budget reset --actor 'O''Brien'"
        );
    }

    #[test]
    fn recovery_command_shows_hidden_characters_as_numbers() {
        let flags = [("actor".to_string(), "a\nb".to_string())].into();
        assert_eq!(
            recovery_command("budget reset", &flags),
            "wefton budget reset --actor \"$(printf 'a\\012b')\""
        );
    }
}
