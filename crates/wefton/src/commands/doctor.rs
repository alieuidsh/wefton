use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "../doctor_command.rs"]
pub(crate) mod doctor_command;

#[cfg(windows)]
#[path = "doctor_windows.rs"]
pub(crate) mod doctor_windows;

#[cfg(any(target_os = "linux", windows))]
fn ignored_settings(data_dir: &std::path::Path, concurrency: &mut String) -> Option<String> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{Bounded, StorePort};
    use wefton_storage::{
        st_must_exist::pin_data_dir,
        st_store::{FileStoreOptions, open_pinned_file_store},
    };

    let (count, source) = super::runner::concurrency(&JsonValue::Null);
    *concurrency = format!("runner.maxConcurrent = {count} [{source}]");
    let pin = pin_data_dir(data_dir).ok()?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: data_dir.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        },
    );
    const MAX_PROJECTS: usize = 1024;
    let Bounded::Complete(projects) = store
        .list_bounded("projects", &|_| true, MAX_PROJECTS, MAX_PROJECTS + 1)
        .ok()?
    else {
        return Some(
            "Retired settings check reached the project list limit / 停用設定的檢查已達專案清單上限".into(),
        );
    };
    let keys: std::collections::BTreeSet<_> = projects
        .iter()
        .filter_map(|record| {
            let JsonValue::Object(policy) = record.fields.get("policy")? else {
                return None;
            };
            let limits = policy.get("limits")?;
            if let (n, "project") = super::runner::concurrency(limits)
                && wefton_foundation::core_ids::validate_id(&record.id).is_ok()
            {
                concurrency.push_str(&format!(", {} = {n} [project]", record.id));
            }
            Some(limits)
        })
        .flat_map(wefton_policy_rules::policy_limits::removed_settings)
        .collect();
    if keys.is_empty() {
        return None;
    }
    let keys = keys.into_iter().collect::<Vec<_>>().join(", ");
    Some(format!(
        "Ignored retired settings: {keys} / 已忽略停用的設定：{keys}"
    ))
}

use wefton_maintenance::ops_doctor::{
    DOCTOR_DNS_DEFAULT_HOST, DOCTOR_DNS_DEFAULT_TIMEOUT_MS, DOCTOR_DNS_HOST_ENV,
    DOCTOR_DNS_TIMEOUT_MS_ENV, DnsOutcome, DnsReport,
};

pub(crate) fn doctor_dns_host() -> String {
    match std::env::var(DOCTOR_DNS_HOST_ENV) {
        Ok(host) if !host.trim().is_empty() => host.trim().to_string(),
        _ => DOCTOR_DNS_DEFAULT_HOST.to_string(),
    }
}

pub(crate) fn doctor_dns_timeout_ms() -> u64 {
    std::env::var(DOCTOR_DNS_TIMEOUT_MS_ENV)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .unwrap_or(DOCTOR_DNS_DEFAULT_TIMEOUT_MS)
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn lookup_now(host: &str) -> Result<Vec<std::net::IpAddr>, i32> {
    lookup_now_with_getaddrinfo(host, |node, hints, list| {
        // SAFETY: node is NUL-terminated, hints is a valid addrinfo, list takes the result.
        unsafe { libc::getaddrinfo(node, std::ptr::null(), hints, list) }
    })
}

/// The unix resolver path with the `getaddrinfo` system call injected, so
/// tests drive the exact production path (code preserved into the outcome
/// mapping) with a controlled resolver answer.
#[cfg(unix)]
#[allow(unsafe_code)]
fn lookup_now_with_getaddrinfo(
    host: &str,
    getaddrinfo: impl FnOnce(
        *const std::os::raw::c_char,
        *const libc::addrinfo,
        *mut *mut libc::addrinfo,
    ) -> std::os::raw::c_int,
) -> Result<Vec<std::net::IpAddr>, i32> {
    use std::ffi::CString;
    let node = CString::new(host).map_err(|_| libc::EAI_NONAME)?;
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = libc::AF_UNSPEC;
    hints.ai_socktype = libc::SOCK_STREAM;
    let mut list: *mut libc::addrinfo = std::ptr::null_mut();
    let code = getaddrinfo(node.as_ptr(), &hints, &mut list);
    if code != 0 {
        return Err(code);
    }
    struct Guard(*mut libc::addrinfo);
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: list came from a successful getaddrinfo call.
            if !self.0.is_null() {
                unsafe { libc::freeaddrinfo(self.0) };
            }
        }
    }
    let _guard = Guard(list);
    let addrs = unsafe { collect_addrs(list) };
    Ok(addrs)
}

/// Copy the addresses out of a `getaddrinfo` result list. Entries whose
/// `ai_addrlen` is shorter than the address they claim are skipped instead
/// of read: a truncated entry carries no usable address.
#[cfg(unix)]
#[allow(unsafe_code)]
unsafe fn collect_addrs(first: *const libc::addrinfo) -> Vec<std::net::IpAddr> {
    let mut addrs = Vec::new();
    // SAFETY: the caller passes the list head from a successful getaddrinfo
    // call (or a test-built list with the same layout); ai_addr is valid for
    // ai_addrlen bytes, and ai_next chains to the next entry or null.
    let mut current = first;
    while !current.is_null() {
        unsafe {
            let info = &*current;
            if !info.ai_addr.is_null() {
                match info.ai_family {
                    libc::AF_INET if info.ai_addrlen as usize >= size_of::<libc::sockaddr_in>() => {
                        let addr =
                            std::ptr::read_unaligned(info.ai_addr as *const libc::sockaddr_in);
                        addrs.push(std::net::IpAddr::V4(std::net::Ipv4Addr::from(
                            u32::from_be(addr.sin_addr.s_addr),
                        )));
                    }
                    libc::AF_INET6
                        if info.ai_addrlen as usize >= size_of::<libc::sockaddr_in6>() =>
                    {
                        let addr =
                            std::ptr::read_unaligned(info.ai_addr as *const libc::sockaddr_in6);
                        addrs.push(std::net::IpAddr::from(addr.sin6_addr.s6_addr));
                    }
                    _ => {}
                }
            }
            current = info.ai_next;
        }
    }
    addrs
}

#[cfg(not(unix))]
fn lookup_now(host: &str) -> Result<Vec<std::net::IpAddr>, i32> {
    use std::net::ToSocketAddrs as _;
    (host, 443)
        .to_socket_addrs()
        .map(|addrs| addrs.map(|addr| addr.ip()).collect())
        .map_err(|error| error.raw_os_error().unwrap_or(0))
}

fn outcome_for_lookup(result: Result<Vec<std::net::IpAddr>, i32>) -> DnsOutcome {
    use wefton_maintenance::ops_doctor::classify_resolver_code;
    match result {
        Ok(addrs) if !addrs.is_empty() => DnsOutcome::Ok,
        Ok(_) => DnsOutcome::Unresolvable,
        Err(code) => classify_resolver_code(code),
    }
}

pub(crate) fn probe_dns(host: &str, timeout_ms: u64) -> DnsOutcome {
    probe_dns_with_lookup(host, timeout_ms, lookup_now)
}

/// The full probe path (numeric short-circuit, resolver thread, deadline,
/// code mapping) with the resolver call injected, so tests can drive the
/// exact path production uses with a controlled resolver code.
fn probe_dns_with_lookup(
    host: &str,
    timeout_ms: u64,
    lookup: impl FnOnce(&str) -> Result<Vec<std::net::IpAddr>, i32> + Send + 'static,
) -> DnsOutcome {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return DnsOutcome::Ok;
    }
    let owned = host.to_string();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(lookup(&owned));
    });
    match done_rx.recv_timeout(std::time::Duration::from_millis(timeout_ms.max(1))) {
        Ok(result) => outcome_for_lookup(result),
        Err(_) => DnsOutcome::ResolverUnreachable,
    }
}

pub(crate) fn dns_probe_report() -> DnsReport {
    let host = doctor_dns_host();
    let outcome = probe_dns(&host, doctor_dns_timeout_ms());
    DnsReport { host, outcome }
}

#[cfg(any(windows, test))]
pub(crate) fn data_dir_text(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "data_dir_missing" => (
            "no data directory was given, or it does not exist",
            "未指定資料目錄，或資料目錄不存在",
        ),
        "data_dir_not_absolute" => (
            "the data directory must be an absolute path",
            "資料目錄必須是絕對路徑",
        ),
        "data_dir_not_usable" => (
            "the data directory is not a directory wefton can read",
            "資料目錄不是可讀取的目錄",
        ),
        "data_dir_folder_unsafe" => (
            "another account can delete, rename or re-permission this folder; choose a data folder under your user profile that only you can change",
            "其他帳號可以刪除、重新命名或變更此資料夾的權限；請選擇使用者設定檔下只有您能變更的資料夾",
        ),
        _ => ("the data directory was refused", "資料目錄遭拒絕"),
    }
}

/// The fault text for `reason`: for an unsafe folder it names the refused folder, the account
/// and its rights (the credential store's own check); otherwise the fixed text of the reason.
#[cfg(any(windows, test))]
pub(crate) fn data_dir_fault_text(reason: &str, data_dir: &std::path::Path) -> (String, String) {
    use wefton_host_state::data_root;
    use wefton_host_state::folder_access::{CHOOSE_PRIVATE_FOLDER, refusal_text};
    if reason == "data_dir_folder_unsafe"
        && let Some(refused) = data_root::refused_folder(data_dir)
    {
        let account = data_root::refusal_account_name(&refused);
        let (en, zh) = refusal_text(&refused.folder, &refused.refusal, account.as_deref());
        return (
            format!("{en}; {}", CHOOSE_PRIVATE_FOLDER.0),
            format!("{zh}；{}", CHOOSE_PRIVATE_FOLDER.1),
        );
    }
    let (en, zh) = data_dir_text(reason);
    (en.to_owned(), zh.to_owned())
}

#[cfg(any(windows, test))]
pub(crate) fn data_dir_check(data_dir: &std::path::Path) -> (bool, Option<&'static str>) {
    if data_dir.as_os_str().is_empty() {
        return (false, Some("data_dir_missing"));
    }
    if !data_dir.is_absolute() {
        return (false, Some("data_dir_not_absolute"));
    }
    match std::fs::symlink_metadata(data_dir) {
        Ok(meta) if meta.is_dir() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (false, Some("data_dir_missing"));
        }
        _ => return (false, Some("data_dir_not_usable")),
    }
    if std::fs::read_dir(data_dir).is_err() {
        return (false, Some("data_dir_not_usable"));
    }
    if wefton_host_state::data_root::refused_ancestor(data_dir).is_some() {
        return (false, Some("data_dir_folder_unsafe"));
    }
    (true, None)
}

/// One `human_steps` entry shared by both platforms. The Linux doctor emits
/// `{code, detail, cause, fix}` through `Item::to_json`; the Windows doctor
/// builds the same shape through this helper so consumers read one schema.
#[cfg(any(windows, test))]
pub(crate) fn human_step(
    code: &str,
    detail: String,
    cause: (&str, &str),
    fix: (&str, &str),
) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::JsonValue;
    JsonValue::Object(
        [
            ("code".to_owned(), JsonValue::String(code.to_owned())),
            ("detail".to_owned(), JsonValue::String(detail)),
            (
                "cause".to_owned(),
                JsonValue::Object(
                    [
                        ("en".to_owned(), JsonValue::String(cause.0.to_owned())),
                        ("zh-TW".to_owned(), JsonValue::String(cause.1.to_owned())),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
            (
                "fix".to_owned(),
                JsonValue::Object(
                    [
                        ("en".to_owned(), JsonValue::String(fix.0.to_owned())),
                        ("zh-TW".to_owned(), JsonValue::String(fix.1.to_owned())),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]
        .into_iter()
        .collect(),
    )
}

/// The header above the checks: passed, or one sentence for one problem
/// and for many. Shared by the Linux and Windows doctor.
pub(crate) fn checks_header(problems: usize, lang: &wefton_cli::cli_output::Language) -> String {
    if problems == 0 {
        return wefton_cli::ui_text::pick_lang(
            lang.clone(),
            "Host checks passed.",
            "主機檢查通過。",
        )
        .to_owned();
    }
    wefton_cli::ui_text::pick_lang(
        lang.clone(),
        &format!(
            "Host checks: {problems} {}.",
            if problems == 1 { "problem" } else { "problems" }
        ),
        &format!("主機檢查：{problems} 個問題。"),
    )
    .to_owned()
}

/// One check line: the cause with the detail behind it. The cause is a
/// sentence of its own; its end must not double with the separator.
pub(crate) fn cause_line(cause: &str, detail: &str) -> String {
    let cause = cause.trim_end_matches(['.', '。', ':', '：']);
    format!("- {cause}: {detail}")
}

pub(crate) fn unknown_doctor_option(other: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: format!("unknown option for doctor: {other} / 未知的 doctor 選項：{other}"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("usage_error".to_string()),
        )]),
    }
}

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(doctor_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(windows)]
    let windows = Some(doctor_windows::run as super::OutputHandler);
    #[cfg(not(windows))]
    let windows = None;
    GroupEntry {
        group: "doctor",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_defaults_match_the_contract() {
        assert_eq!(DOCTOR_DNS_DEFAULT_HOST, "github.com");
        assert_eq!(DOCTOR_DNS_DEFAULT_TIMEOUT_MS, 5_000);
    }

    #[test]
    fn numeric_host_skips_lookup() {
        assert_eq!(probe_dns("127.0.0.1", 1), DnsOutcome::Ok);
        assert_eq!(probe_dns("::1", 1), DnsOutcome::Ok);
    }

    #[test]
    fn lookup_outcome_covers_every_arm() {
        use std::net::IpAddr;
        use wefton_maintenance::ops_doctor::RESOLVER_RETRY_CODE;
        assert_eq!(
            outcome_for_lookup(Ok(vec!["127.0.0.1".parse::<IpAddr>().unwrap()])),
            DnsOutcome::Ok
        );
        assert_eq!(outcome_for_lookup(Ok(vec![])), DnsOutcome::Unresolvable);
        assert_eq!(
            outcome_for_lookup(Err(RESOLVER_RETRY_CODE)),
            DnsOutcome::ResolverUnreachable
        );
        assert_eq!(outcome_for_lookup(Err(0)), DnsOutcome::Unresolvable);
    }

    #[test]
    fn failing_lookup_flows_through_the_real_probe() {
        let outcome = probe_dns("unresolvable.invalid", 3_000);
        assert!(
            matches!(
                outcome,
                DnsOutcome::Unresolvable | DnsOutcome::ResolverUnreachable
            ),
            "a name that cannot resolve is never ok: {outcome:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolver_retry_from_system_boundary_maps_to_unreachable() {
        use wefton_maintenance::ops_doctor::RESOLVER_RETRY_CODE;
        // EAI_AGAIN injected at the getaddrinfo boundary travels the real
        // lookup path: the resolver code is preserved into the outcome
        // mapping instead of being swallowed below it.
        let result = lookup_now_with_getaddrinfo("retry.invalid", |_, _, _| RESOLVER_RETRY_CODE);
        assert_eq!(result, Err(RESOLVER_RETRY_CODE));
        assert_eq!(
            outcome_for_lookup(result),
            DnsOutcome::ResolverUnreachable,
            "EAI_AGAIN from the system resolver maps to resolver-unreachable"
        );
        assert_eq!(
            probe_dns_with_lookup("retry.invalid", 3_000, |host| {
                lookup_now_with_getaddrinfo(host, |_, _, _| RESOLVER_RETRY_CODE)
            }),
            DnsOutcome::ResolverUnreachable,
            "the full probe path preserves the retry code end to end"
        );
        let empty = lookup_now_with_getaddrinfo("noresolve.invalid", |_, _, _| 0);
        assert_eq!(
            outcome_for_lookup(empty),
            DnsOutcome::Unresolvable,
            "a zero code with no addresses maps to unresolvable"
        );
    }

    #[cfg(unix)]
    #[allow(unsafe_code)]
    #[test]
    fn collect_addrs_skips_truncated_entries() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let v4 = libc::sockaddr_in {
            sin_family: libc::AF_INET as u16,
            sin_port: 0,
            sin_addr: libc::in_addr {
                s_addr: u32::from(Ipv4Addr::new(127, 0, 0, 1)).to_be(),
            },
            sin_zero: [0; 8],
        };
        let v6 = libc::sockaddr_in6 {
            sin6_family: libc::AF_INET6 as u16,
            sin6_port: 0,
            sin6_flowinfo: 0,
            sin6_addr: libc::in6_addr {
                s6_addr: Ipv6Addr::LOCALHOST.octets(),
            },
            sin6_scope_id: 0,
        };
        let truncated = libc::addrinfo {
            ai_flags: 0,
            ai_family: libc::AF_INET,
            ai_socktype: 0,
            ai_protocol: 0,
            ai_addrlen: 1,
            ai_addr: &v4 as *const _ as *mut libc::sockaddr,
            ai_canonname: std::ptr::null_mut(),
            ai_next: std::ptr::null_mut(),
        };
        let second = libc::addrinfo {
            ai_flags: 0,
            ai_family: libc::AF_INET6,
            ai_socktype: 0,
            ai_protocol: 0,
            ai_addrlen: size_of::<libc::sockaddr_in6>() as u32,
            ai_addr: &v6 as *const _ as *mut libc::sockaddr,
            ai_canonname: std::ptr::null_mut(),
            ai_next: std::ptr::null_mut(),
        };
        let first = libc::addrinfo {
            ai_flags: 0,
            ai_family: libc::AF_INET,
            ai_socktype: 0,
            ai_protocol: 0,
            ai_addrlen: size_of::<libc::sockaddr_in>() as u32,
            ai_addr: &v4 as *const _ as *mut libc::sockaddr,
            ai_canonname: std::ptr::null_mut(),
            ai_next: &second as *const _ as *mut libc::addrinfo,
        };
        // SAFETY: the list is fully owned by this stack frame for the call.
        let addrs = unsafe { collect_addrs(&first) };
        assert_eq!(
            addrs,
            vec![
                IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
                IpAddr::V6(Ipv6Addr::LOCALHOST),
            ]
        );
        // SAFETY: same frame-owned list; only the truncated head is walked.
        let skipped = unsafe { collect_addrs(&truncated) };
        assert!(
            skipped.is_empty(),
            "a truncated entry carries no usable address: {skipped:?}"
        );
    }

    #[test]
    fn data_dir_reasons_are_bilingual() {
        for reason in [
            "data_dir_missing",
            "data_dir_not_absolute",
            "data_dir_not_usable",
            "data_dir_folder_unsafe",
            "data_dir_refused",
        ] {
            let (en, zh) = data_dir_text(reason);
            assert!(!en.is_empty(), "{reason}");
            assert!(zh.chars().any(|c| (c as u32) > 0x7F), "{reason}");
            assert_ne!(en, zh, "{reason}");
        }
    }

    #[test]
    fn data_dir_fault_text_names_no_fixed_default_folder() {
        let dir = tempfile::tempdir().expect("probe dir");
        let (en, zh) = data_dir_fault_text("data_dir_not_usable", dir.path());
        assert_eq!(
            (en.as_str(), zh.as_str()),
            data_dir_text("data_dir_not_usable")
        );
        let (en, zh) = data_dir_fault_text("data_dir_folder_unsafe", dir.path());
        assert!(!en.contains("%LOCALAPPDATA%") && !zh.contains("%LOCALAPPDATA%"));
        assert!(zh.chars().any(|c| (c as u32) > 0x7F), "{zh}");
    }

    #[test]
    fn data_dir_check_rejects_unusable_dirs() {
        assert_eq!(
            data_dir_check(std::path::Path::new("")),
            (false, Some("data_dir_missing"))
        );
        assert_eq!(
            data_dir_check(std::path::Path::new("relative/dir")),
            (false, Some("data_dir_not_absolute"))
        );
        let missing =
            std::env::temp_dir().join(format!("wefton-doctor-probe-{}", std::process::id()));
        assert!(
            !missing.exists(),
            "the probe path must not exist: {}",
            missing.display()
        );
        assert_eq!(data_dir_check(&missing), (false, Some("data_dir_missing")));
        let file = tempfile::NamedTempFile::new().expect("probe file");
        assert_eq!(
            data_dir_check(file.path()),
            (false, Some("data_dir_not_usable"))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn data_dir_check_needs_list_permission() {
        use std::os::unix::fs::PermissionsExt as _;
        let guard = tempfile::tempdir().expect("probe dir");
        let data = guard.path().join("data");
        std::fs::create_dir(&data).expect("probe data dir");
        assert_eq!(data_dir_check(&data), (true, None));
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o000))
            .expect("revoke probe dir");
        assert_eq!(data_dir_check(&data), (false, Some("data_dir_not_usable")));
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).expect("restore");
    }

    #[test]
    fn unknown_option_is_bilingual_with_stable_reason() {
        let error = unknown_doctor_option("--cmdsplit-probe");
        assert!(
            error
                .message
                .contains("unknown option for doctor: --cmdsplit-probe"),
            "{}",
            error.message
        );
        assert!(
            error.message.chars().any(|c| (c as u32) > 0x7F),
            "{}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "usage_error".to_string()
            )),
        );
    }

    #[test]
    fn windows_doctor_calls_the_app_dns_probe() {
        let source = include_str!("doctor_windows.rs");
        assert!(
            source.contains("super::dns_probe_report()"),
            "windows doctor must call the app-layer probe"
        );
        assert!(
            !source.contains("super::doctor::"),
            "no nested doctor module path (E0433 on Windows)"
        );
    }

    #[test]
    fn human_step_matches_the_linux_schema() {
        use wefton_foundation::core_error::JsonValue;
        let step = human_step(
            "runtime_not_ready",
            "openai.codex: install".to_string(),
            ("not installed", "未安裝"),
            ("install it", "請安裝"),
        );
        let JsonValue::Object(fields) = &step else {
            panic!("human_steps entry is an object: {step:?}");
        };
        let mut keys: Vec<&str> = fields.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["cause", "code", "detail", "fix"],
            "human_steps entry is code/detail/cause/fix: {step:?}"
        );
        let JsonValue::String(code) = &fields["code"] else {
            panic!("code is a string: {step:?}");
        };
        assert_eq!(code, "runtime_not_ready", "{step:?}");
        let JsonValue::String(detail) = &fields["detail"] else {
            panic!("detail is a string: {step:?}");
        };
        assert!(detail.contains("openai.codex"), "{step:?}");
        for key in ["cause", "fix"] {
            let JsonValue::Object(section) = &fields[key] else {
                panic!("{key} is an object: {step:?}");
            };
            let JsonValue::String(en) = &section["en"] else {
                panic!("{key}.en is a string: {step:?}");
            };
            let JsonValue::String(zh) = &section["zh-TW"] else {
                panic!("{key}.zh-TW is a string: {step:?}");
            };
            assert!(!en.is_empty(), "{key}: {step:?}");
            assert!(zh.chars().any(|c| (c as u32) > 0x7F), "{key}: {step:?}");
            assert_ne!(en, zh, "{key}: {step:?}");
        }
    }

    #[test]
    fn windows_doctor_builds_human_steps_through_the_shared_helper() {
        let source = include_str!("doctor_windows.rs");
        assert!(
            source.contains("super::human_step("),
            "windows human_steps must use the shared schema helper"
        );
        assert!(
            !source.contains("(\"runtime\", text(check.id))"),
            "windows human_steps carry detail, not a bare runtime field"
        );
        assert!(
            !source.contains("(\"message\", text(&en_parts"),
            "windows human_steps carry cause/fix, not message fields"
        );
    }
}
