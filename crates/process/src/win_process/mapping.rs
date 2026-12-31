use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

pub fn quote_windows_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    let mut slashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
        } else {
            if c == '"' {
                quoted.push_str(&"\\".repeat(2 * slashes + 1));
            } else {
                quoted.push_str(&"\\".repeat(slashes));
            }
            quoted.push(c);
            slashes = 0;
        }
    }
    quoted.push_str(&"\\".repeat(2 * slashes));
    quoted.push('"');
    quoted
}

pub fn build_command_line(program: &str, argv: &[String]) -> String {
    let mut parts = Vec::with_capacity(argv.len() + 1);
    parts.push(quote_windows_arg(program));
    for arg in argv {
        parts.push(quote_windows_arg(arg));
    }
    parts.join(" ")
}

pub(crate) fn is_cmd_program(program: &str) -> bool {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
    let target = if stem.is_empty() { base } else { stem };
    target.eq_ignore_ascii_case("cmd")
}

pub fn serialize_windows_command(program: &str, argv: &[String]) -> String {
    if is_cmd_program(program) {
        build_command_line_cmd(program, argv)
    } else {
        build_command_line(program, argv)
    }
}

pub(crate) fn build_command_line_cmd(program: &str, argv: &[String]) -> String {
    let mut parts = Vec::with_capacity(argv.len() + 1);
    parts.push(quote_windows_arg(program));
    for arg in argv {
        if arg.contains('"') {
            parts.push(arg.clone());
        } else {
            parts.push(quote_windows_arg(arg));
        }
    }
    parts.join(" ")
}

pub(crate) fn encode_wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn build_environment_block(
    environment: &wefton_contracts::child_env::ChildEnvironment,
) -> Vec<u16> {
    let mut block = Vec::new();
    for (name, value) in environment {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            continue;
        }
        block.extend(name.encode_utf16());
        block.push('=' as u16);
        block.extend(value.encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

const APPCONTAINER_SYSTEM_NAMES: [&str; 5] = ["SystemRoot", "windir", "ComSpec", "PATHEXT", "PATH"];

const APPCONTAINER_PROFILE_NAMES: [&str; 5] =
    ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP"];

fn parent_value<'a>(
    parent: &'a wefton_contracts::child_env::ChildEnvironment,
    name: &str,
) -> Option<&'a str> {
    parent
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn env_value<'a>(
    env: &'a wefton_contracts::child_env::ChildEnvironment,
    name: &str,
) -> Option<&'a str> {
    parent_value(env, name)
}

fn set_env(env: &mut wefton_contracts::child_env::ChildEnvironment, name: &str, value: String) {
    env.retain(|key, _| !key.eq_ignore_ascii_case(name));
    env.insert(name.to_string(), value);
}

pub(crate) fn ensure_appcontainer_environment(
    environment: &wefton_contracts::child_env::ChildEnvironment,
    parent: &wefton_contracts::child_env::ChildEnvironment,
    appcontainer_folder: Option<&str>,
) -> wefton_contracts::child_env::ChildEnvironment {
    let mut env: wefton_contracts::child_env::ChildEnvironment = environment
        .iter()
        .filter(|(name, _)| !name.to_uppercase().starts_with("WEFTON_"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let system_root = env_value(&env, "SystemRoot")
        .or_else(|| parent_value(parent, "SystemRoot"))
        .unwrap_or(r"C:\Windows")
        .to_string();
    for name in APPCONTAINER_SYSTEM_NAMES {
        if env_value(&env, name).is_none() {
            let value = parent_value(parent, name)
                .map(str::to_string)
                .unwrap_or_else(|| match name {
                    "windir" => system_root.clone(),
                    "ComSpec" => format!(r"{system_root}\System32\cmd.exe"),
                    "PATHEXT" => ".COM;.EXE;.BAT;.CMD".to_string(),
                    "PATH" => format!(r"{system_root}\System32;{system_root}"),
                    _ => system_root.clone(),
                });
            set_env(&mut env, name, value);
        }
    }
    match appcontainer_folder {
        Some(folder) => {
            set_env(&mut env, "USERPROFILE", folder.to_string());
            // Windows rewrites an AppContainer child's LOCALAPPDATA to <given>\Packages\<name>\AC and
            // TEMP/TMP to that folder's Temp, so pass the local AppData root the folder sits under.
            set_env(
                &mut env,
                "LOCALAPPDATA",
                appcontainer_local_root(folder).unwrap_or_else(|| folder.to_string()),
            );
            set_env(&mut env, "APPDATA", format!(r"{folder}\LocalCache\Roaming"));
            set_env(&mut env, "TEMP", format!(r"{folder}\Temp"));
            set_env(&mut env, "TMP", format!(r"{folder}\Temp"));
        }
        None => {
            for name in APPCONTAINER_PROFILE_NAMES {
                if env_value(&env, name).is_none()
                    && let Some(value) = parent_value(parent, name)
                {
                    set_env(&mut env, name, value.to_string());
                }
            }
        }
    }
    env
}

/// `<root>\Packages\<name>\AC` -> `<root>`: the local AppData root an AppContainer folder derives from.
///
/// Splits on both `\` and `/` explicitly: `std::path::Path` only treats `\` as a separator
/// on Windows, so a Windows folder would not decompose on Linux hosts.
fn appcontainer_local_root(folder: &str) -> Option<String> {
    // Byte ranges of the non-empty components between separators.
    let mut components: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, byte) in folder.bytes().enumerate() {
        if matches!(byte, b'\\' | b'/') {
            if let Some(begin) = start.take() {
                components.push((begin, index));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(begin) = start {
        components.push((begin, folder.len()));
    }
    let named = |component: (usize, usize), want: &str| {
        folder[component.0..component.1].eq_ignore_ascii_case(want)
    };
    if components.len() < 3
        || !named(*components.last()?, "AC")
        || !named(components[components.len() - 3], "Packages")
    {
        return None;
    }
    let prefix = &folder[..components[components.len() - 3].0];
    let root = prefix.trim_end_matches(['\\', '/']);
    if root.is_empty() {
        // `Packages\...` has an empty parent; a rooted `\Packages\...` keeps its separator.
        return prefix
            .is_empty()
            .then(String::new)
            .or_else(|| prefix.get(..1).map(str::to_owned));
    }
    if root.ends_with(':') {
        // A drive root (`C:\Packages\...`) keeps its separator.
        let separator = prefix.chars().last().unwrap_or('\\');
        return Some(format!("{root}{separator}"));
    }
    Some(root.to_string())
}

pub(crate) fn sid_string(bytes: &[u8]) -> String {
    if bytes.len() < 8 {
        return String::new();
    }
    let count = usize::from(bytes[1]);
    let authority = bytes[2..8]
        .iter()
        .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte));
    let mut text = format!("S-{}-{}", bytes[0], authority);
    for index in 0..count {
        let at = 8 + 4 * index;
        if at + 4 > bytes.len() {
            break;
        }
        let sub = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        text.push_str(&format!("-{sub}"));
    }
    text
}

pub(crate) const HANDLE_FLAG_INHERIT_VALUE: u32 = 1;

/// Mask and value that make a handle inheritable for the one create call that lists it.
pub(crate) fn set_inherit_args() -> (u32, u32) {
    (HANDLE_FLAG_INHERIT_VALUE, HANDLE_FLAG_INHERIT_VALUE)
}

pub(crate) const WAIT_FINITE_MAX_MILLIS: u32 = 0xFFFF_FFFE;

pub(crate) fn wait_timeout_millis(timeout: std::time::Duration) -> u32 {
    timeout.as_millis().min(u128::from(WAIT_FINITE_MAX_MILLIS)) as u32
}

pub(crate) fn spawn_attribute_count(has_appcontainer_sid: bool) -> u32 {
    2 + u32::from(has_appcontainer_sid)
}

pub(crate) fn visible_window_result(enumerated: bool, found: bool) -> Result<bool, WeftonError> {
    if enumerated {
        Ok(found)
    } else {
        Err(job_error(
            "window_check_failed",
            "windows window enumeration failed",
            None,
        ))
    }
}

pub(crate) fn remaining_after(remaining_ms: u64, elapsed: std::time::Duration) -> u64 {
    remaining_ms.saturating_sub(elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
}

pub(crate) fn absolute_deadline_exceeded(
    absolute: Option<std::time::SystemTime>,
    now: std::time::SystemTime,
) -> bool {
    absolute.is_some_and(|end| now >= end)
}

pub(crate) const PID_ABSENT_HRESULT: i32 = 0x8007_0057u32 as i32;

pub(crate) fn process_absent_hresult(code: i32) -> bool {
    code == PID_ABSENT_HRESULT
}

pub(crate) fn spawn_expired(
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
    elapsed: std::time::Duration,
    now: std::time::SystemTime,
) -> bool {
    if remaining_after(deadline.remaining_ms, elapsed) == 0 {
        return true;
    }
    let verified = matches!(
        deadline.clock_evidence,
        wefton_contracts::platform_records::ClockEvidence::Verified
            | wefton_contracts::platform_records::ClockEvidence::VerifiedWithBaseline { .. }
    );
    verified && absolute_deadline_exceeded(deadline.absolute_not_after_utc, now)
}

pub(crate) fn verification_from_query(
    queried: bool,
    active_processes: u32,
) -> crate::win_process::JobVerification {
    if queried {
        crate::win_process::JobVerification::ActiveProcesses(active_processes)
    } else {
        crate::win_process::JobVerification::VerificationUnavailable
    }
}

pub(crate) fn job_error(reason: &str, message: &str, win32: Option<u32>) -> WeftonError {
    let mut details = std::collections::BTreeMap::from([(
        "reason".to_string(),
        JsonValue::String(reason.to_string()),
    )]);
    if let Some(code) = win32 {
        details.insert(
            "win32".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(code))),
        );
    }
    WeftonError {
        code: ErrorCode::IoError,
        message: message.to_string(),
        details,
    }
}

pub(crate) fn timeout_error(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

pub(crate) fn validate_appcontainer_sid_bytes(bytes: &[u8]) -> Result<(), WeftonError> {
    let valid = bytes.len() >= 8
        && bytes.len() <= 68
        && bytes[0] == 1
        && usize::from(bytes[1]) <= 15
        && bytes.len() == 8 + 4 * usize::from(bytes[1]);
    if valid {
        Ok(())
    } else {
        Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "appcontainer SID bytes are not a well-formed SID".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("invalid_appcontainer_sid".to_string()),
            )]),
        })
    }
}

#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn windows_only(function: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("windows job supervision unavailable on this platform ({function})"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("windows_only".to_string()),
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HANDLE_FLAG_INHERIT_VALUE, PID_ABSENT_HRESULT, absolute_deadline_exceeded,
        build_command_line, build_command_line_cmd, build_environment_block,
        ensure_appcontainer_environment, is_cmd_program, job_error, process_absent_hresult,
        quote_windows_arg, remaining_after, set_inherit_args, sid_string, spawn_attribute_count,
        spawn_expired, timeout_error, validate_appcontainer_sid_bytes, verification_from_query,
        visible_window_result, wait_timeout_millis, windows_only,
    };
    use crate::win_process::JobVerification;
    use std::time::Duration;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};

    #[test]
    fn quoting_leaves_plain_text_bare() {
        assert_eq!(quote_windows_arg("ping"), "ping");
        assert_eq!(
            quote_windows_arg("C:\\Windows\\System32\\cmd.exe"),
            "C:\\Windows\\System32\\cmd.exe"
        );
        assert_eq!(quote_windows_arg("-n"), "-n");
    }

    #[test]
    fn quoting_covers_empty_space_and_quote() {
        assert_eq!(quote_windows_arg(""), "\"\"");
        assert_eq!(quote_windows_arg("a b"), "\"a b\"");
        assert_eq!(quote_windows_arg("a\tb"), "\"a\tb\"");
        assert_eq!(quote_windows_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
    }

    #[test]
    fn quoting_doubles_trailing_backslashes() {
        assert_eq!(quote_windows_arg("C:\\path\\"), "C:\\path\\");
        assert_eq!(quote_windows_arg("foo bar\\"), "\"foo bar\\\\\"");
        assert_eq!(quote_windows_arg("a\\\"b"), "\"a\\\\\\\"b\"");
    }

    #[test]
    fn command_line_joins_program_and_argv() {
        let line = build_command_line(
            "C:\\Windows\\System32\\cmd.exe",
            &["/C".to_string(), "echo hello world".to_string()],
        );
        assert_eq!(
            line,
            "C:\\Windows\\System32\\cmd.exe /C \"echo hello world\""
        );
    }

    #[test]
    fn cmd_detection_matches_cmd_exe_only() {
        assert!(is_cmd_program("C:\\Windows\\System32\\cmd.exe"));
        assert!(is_cmd_program("C:/Windows/System32/cmd.exe"));
        assert!(is_cmd_program("cmd.exe"));
        assert!(is_cmd_program("cmd"));
        assert!(is_cmd_program("C:\\Windows\\System32\\CMD.EXE"));
        assert!(!is_cmd_program(
            "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        ));
        assert!(!is_cmd_program("mycmd.exe"));
        assert!(!is_cmd_program("cmd.exe.mui"));
    }

    #[test]
    fn cmd_line_passes_quoted_script_verbatim() {
        let line = build_command_line_cmd(
            "C:\\Windows\\System32\\cmd.exe",
            &[
                "/C".to_string(),
                "dir \"seed.txt\" && echo MARK_OK || echo MARK_FAIL".to_string(),
            ],
        );
        assert_eq!(
            line,
            "C:\\Windows\\System32\\cmd.exe /C dir \"seed.txt\" && echo MARK_OK || echo MARK_FAIL"
        );
    }

    #[test]
    fn cmd_line_still_groups_spaceless_plain_args() {
        let line = build_command_line_cmd(
            "C:\\Windows\\System32\\cmd.exe",
            &["/C".to_string(), "ping -n 60 127.0.0.1".to_string()],
        );
        assert_eq!(
            line,
            "C:\\Windows\\System32\\cmd.exe /C \"ping -n 60 127.0.0.1\""
        );
    }

    #[test]
    fn environment_block_is_sorted_and_double_terminated() {
        let env = [
            ("B".to_string(), "2".to_string()),
            ("A".to_string(), "1".to_string()),
        ]
        .into_iter()
        .collect();
        let block = build_environment_block(&env);
        let expect: Vec<u16> = "A=1\0B=2\0\0".encode_utf16().collect();
        assert_eq!(block, expect);
    }

    #[test]
    fn environment_block_skips_unrepresentable_entries() {
        let env = [
            ("OK".to_string(), "yes".to_string()),
            ("BAD=NAME".to_string(), "x".to_string()),
            ("NUL".to_string(), "a\0b".to_string()),
            ("".to_string(), "empty-name".to_string()),
        ]
        .into_iter()
        .collect();
        let block = build_environment_block(&env);
        let expect: Vec<u16> = "OK=yes\0\0".encode_utf16().collect();
        assert_eq!(block, expect);
    }

    #[test]
    fn environment_block_of_empty_env_is_double_terminated() {
        let env = wefton_contracts::child_env::ChildEnvironment::new();
        let block = build_environment_block(&env);
        assert_eq!(block, vec![0, 0]);
    }

    #[test]
    fn appcontainer_env_carries_system_and_profile_mapped_vars() {
        let parent: wefton_contracts::child_env::ChildEnvironment = [
            ("SystemRoot".to_string(), "C:\\Windows".to_string()),
            ("Path".to_string(), "C:\\Windows\\System32".to_string()),
            ("USERPROFILE".to_string(), "C:\\Users\\parent".to_string()),
            ("OTHER".to_string(), "not-carried".to_string()),
        ]
        .into_iter()
        .collect();
        let env = ensure_appcontainer_environment(
            &wefton_contracts::child_env::ChildEnvironment::new(),
            &parent,
            Some(r"C:\Users\parent\AppData\Local\Packages\tag\AC"),
        );
        assert_eq!(
            env.get("SystemRoot").map(String::as_str),
            Some("C:\\Windows")
        );
        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some("C:\\Windows\\System32")
        );
        assert_eq!(
            env.get("ComSpec").map(String::as_str),
            Some("C:\\Windows\\System32\\cmd.exe")
        );
        assert_eq!(
            env.get("LOCALAPPDATA").map(String::as_str),
            Some(r"C:\Users\parent\AppData\Local")
        );
        assert_eq!(
            env.get("TEMP").map(String::as_str),
            Some(r"C:\Users\parent\AppData\Local\Packages\tag\AC\Temp")
        );
        assert!(!env.contains_key("OTHER"));
    }

    #[test]
    fn appcontainer_env_without_folder_keeps_parent_profile_values() {
        let parent: wefton_contracts::child_env::ChildEnvironment = [
            ("SystemRoot".to_string(), "C:\\Windows".to_string()),
            (
                "LOCALAPPDATA".to_string(),
                "C:\\Users\\parent\\Local".to_string(),
            ),
        ]
        .into_iter()
        .collect();
        let env = ensure_appcontainer_environment(
            &wefton_contracts::child_env::ChildEnvironment::new(),
            &parent,
            None,
        );
        assert_eq!(
            env.get("LOCALAPPDATA").map(String::as_str),
            Some("C:\\Users\\parent\\Local")
        );
        assert!(env.contains_key("SystemRoot"));
    }

    #[test]
    fn appcontainer_env_never_carries_secret_shaped_names() {
        let mut requested = wefton_contracts::child_env::ChildEnvironment::new();
        requested.insert("WEFTON_TEST_SECRET".to_string(), "sk-TEST123".to_string());
        requested.insert("wefton_lower".to_string(), "sk-TEST123".to_string());
        let env = ensure_appcontainer_environment(
            &requested,
            &wefton_contracts::child_env::ChildEnvironment::new(),
            None,
        );
        assert!(!env.keys().any(|k| k.to_uppercase().starts_with("WEFTON_")));
        assert!(!env.values().any(|v| v.contains("sk-TEST123")));
    }

    #[test]
    fn sid_string_formats_binary_sid() {
        let bytes = [1u8, 2, 0, 0, 0, 0, 0, 15, 2, 0, 0, 0, 21, 0, 0, 0];
        assert_eq!(sid_string(&bytes), "S-1-15-2-21");
        assert_eq!(sid_string(&[]), "");
    }

    #[test]
    fn inherit_setting_pins_mask_and_value() {
        assert_eq!(HANDLE_FLAG_INHERIT_VALUE, 1);
        assert_eq!(set_inherit_args(), (1, 1));
    }

    #[test]
    fn verification_mapping_is_fail_closed() {
        assert_eq!(
            verification_from_query(true, 3),
            JobVerification::ActiveProcesses(3)
        );
        assert_eq!(
            verification_from_query(true, 0),
            JobVerification::ActiveProcesses(0)
        );
        assert_eq!(
            verification_from_query(false, 0),
            JobVerification::VerificationUnavailable
        );
    }

    #[test]
    fn timeout_error_names_the_operation() {
        let error = timeout_error("wait_timeout", "bounded process wait timed out");
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("wait_timeout".to_string()))
        );
    }

    #[test]
    fn job_error_carries_win32_code() {
        let error = job_error("spawn_failed", "process spawn failed", Some(2));
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("spawn_failed".to_string()))
        );
        assert_eq!(
            error.details.get("win32"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
        );
        let bare = job_error("spawn_failed", "process spawn failed", None);
        assert!(!bare.details.contains_key("win32"));
    }

    #[test]
    fn appcontainer_sid_bytes_are_validated_fail_closed() {
        let valid = [1u8, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0];
        assert!(validate_appcontainer_sid_bytes(&valid).is_ok());
        for bad in [
            vec![],
            vec![1u8, 0],
            vec![2u8, 0, 0, 0, 0, 0, 0, 5],
            vec![1u8, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0],
            vec![1u8, 0, 0, 0, 0, 0, 0, 5, 0],
            vec![1u8, 16],
        ] {
            let error = validate_appcontainer_sid_bytes(&bad).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("invalid_appcontainer_sid".to_string()))
            );
        }
    }

    #[test]
    fn non_windows_refusal_is_unsupported() {
        let error = windows_only("create_job");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("windows_only".to_string()))
        );
        assert!(error.message.contains("create_job"));
    }

    #[test]
    fn wait_timeout_never_returns_the_infinite_sentinel() {
        assert_eq!(wait_timeout_millis(Duration::from_millis(0)), 0);
        assert_eq!(wait_timeout_millis(Duration::from_millis(1)), 1);
        assert_eq!(wait_timeout_millis(Duration::from_millis(5_000)), 5_000);
        assert_eq!(
            wait_timeout_millis(Duration::from_millis(u64::from(0xFFFF_FFFEu32))),
            0xFFFF_FFFE
        );
        assert_eq!(
            wait_timeout_millis(Duration::from_millis(u64::from(u32::MAX))),
            0xFFFF_FFFE
        );
        assert_eq!(
            wait_timeout_millis(Duration::from_secs(5_000_000_000)),
            0xFFFF_FFFE
        );
    }

    #[test]
    fn spawn_attributes_always_carry_the_job_list() {
        assert_eq!(spawn_attribute_count(false), 2);
        assert_eq!(spawn_attribute_count(true), 3);
    }

    #[test]
    fn window_enumeration_failure_is_an_error_not_absence() {
        assert!(!visible_window_result(true, false).unwrap());
        assert!(visible_window_result(true, true).unwrap());
        for found in [false, true] {
            let error = visible_window_result(false, found).unwrap_err();
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("window_check_failed".to_string()))
            );
        }
    }

    #[test]
    fn only_invalid_parameter_means_pid_absence() {
        assert_eq!(PID_ABSENT_HRESULT, -2_147_024_809);
        assert!(process_absent_hresult(-2_147_024_809));
        for code in [0, 5, 87, -2_147_024_808, i32::MIN, i32::MAX] {
            assert!(!process_absent_hresult(code), "code {code}");
        }
    }

    #[test]
    fn remaining_budget_saturates_at_zero() {
        assert_eq!(remaining_after(10_000, Duration::from_millis(0)), 10_000);
        assert_eq!(remaining_after(10_000, Duration::from_millis(10_000)), 0);
        assert_eq!(remaining_after(10_000, Duration::from_millis(10_001)), 0);
        assert_eq!(remaining_after(0, Duration::from_millis(0)), 0);
        assert_eq!(remaining_after(5, Duration::from_secs(u64::MAX)), 0);
    }

    #[test]
    fn absolute_deadline_compares_against_now() {
        let now = std::time::SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(1_700_000_000))
            .unwrap();
        let past = now.checked_sub(Duration::from_secs(1)).unwrap();
        let future = now.checked_add(Duration::from_secs(1)).unwrap();
        assert!(!absolute_deadline_exceeded(None, now));
        assert!(absolute_deadline_exceeded(Some(past), now));
        assert!(absolute_deadline_exceeded(Some(now), now));
        assert!(!absolute_deadline_exceeded(Some(future), now));
    }

    fn spawn_deadline(remaining_ms: u64) -> PlatformDeadline {
        PlatformDeadline {
            operation_id: "op-test".to_string(),
            phase: "spawn".to_string(),
            remaining_ms,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        }
    }

    #[test]
    fn spawn_expiry_covers_remaining_and_verified_absolute_deadlines() {
        let now = std::time::SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(1_700_000_000))
            .unwrap();
        assert!(spawn_expired(
            &spawn_deadline(0),
            Duration::from_millis(0),
            now
        ));
        assert!(!spawn_expired(
            &spawn_deadline(10_000),
            Duration::from_millis(0),
            now
        ));
        assert!(spawn_expired(
            &spawn_deadline(10_000),
            Duration::from_millis(10_000),
            now
        ));
        let mut absolute = spawn_deadline(10_000);
        absolute.clock_evidence = ClockEvidence::Verified;
        absolute.absolute_not_after_utc = Some(now.checked_sub(Duration::from_secs(1)).unwrap());
        assert!(spawn_expired(&absolute, Duration::from_millis(0), now));
        absolute.absolute_not_after_utc = Some(now.checked_add(Duration::from_secs(60)).unwrap());
        assert!(!spawn_expired(&absolute, Duration::from_millis(0), now));
        absolute.clock_evidence = ClockEvidence::Unconfirmed;
        absolute.absolute_not_after_utc = Some(now.checked_sub(Duration::from_secs(1)).unwrap());
        assert!(!spawn_expired(&absolute, Duration::from_millis(0), now));
    }
}
