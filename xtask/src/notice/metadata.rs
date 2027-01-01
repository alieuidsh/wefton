use super::*;

const METADATA_TIMEOUT_DEFAULT_SECS: u64 = 120;
const METADATA_TIMEOUT_MIN_SECS: u64 = 1;
const METADATA_TIMEOUT_MAX_SECS: u64 = 600;
const METADATA_CLEANUP_SECS: u64 = 5;
const METADATA_STDOUT_CAP: usize = 16 * 1024 * 1024;
const METADATA_STDERR_CAP: usize = 1024 * 1024;
const DIAGNOSTIC_CHARS: usize = 2000;

fn timeout_secs(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(METADATA_TIMEOUT_DEFAULT_SECS)
        .clamp(METADATA_TIMEOUT_MIN_SECS, METADATA_TIMEOUT_MAX_SECS)
}

fn metadata_timeout() -> Duration {
    let raw = std::env::var("WEFTON_CHECK_NOTICE_TIMEOUT_SECS").ok();
    Duration::from_secs(timeout_secs(raw.as_deref()))
}

fn cargo_program(root: &Path) -> Result<String, Problem> {
    let program = std::env::var("WEFTON_CHECK_NOTICE_CARGO").unwrap_or_else(|_| "cargo".into());
    if program.is_empty() || program.chars().any(char::is_control) {
        return Err(problem(
            "notice_metadata_failed",
            "cargo program override is empty or carries control bytes".to_string(),
            "cargo 執行檔覆寫為空或帶有控制字元".to_string(),
        ));
    }
    // An explicit path (the test override, an absolute install) is used
    // verbatim; a bare name is resolved to an absolute path, so the spawn
    // never depends on the child resolver and never executes a binary
    // planted under the checked tree.
    if program.contains(['/', '\\']) {
        return Ok(program);
    }
    resolve_program(&program, root)
}

fn resolve_program(name: &str, root: &Path) -> Result<String, Problem> {
    let exe = if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    if let Some(home) = std::env::var_os("CARGO_HOME")
        && let Some(dir) = home.to_str()
    {
        let candidate = Path::new(dir).join("bin").join(&exe);
        if candidate.is_file()
            && let Some(text) = candidate.to_str()
        {
            return Ok(text.to_string());
        }
    }
    let Ok(root) = root.canonicalize() else {
        return Err(problem(
            "notice_metadata_failed",
            "cannot run cargo metadata: cannot resolve the workspace root".to_string(),
            "無法執行 cargo metadata：無法解析工作區根目錄".to_string(),
        ));
    };
    let usable = std::env::var_os("PATH")
        .and_then(|path| path.into_string().ok())
        .filter(|path| path.len() <= 16384)
        .map(|path| std::env::split_paths(&path).take(257).collect::<Vec<_>>())
        .filter(|dirs| dirs.len() <= 256);
    let Some(dirs) = usable else {
        return Err(problem(
            "notice_metadata_failed",
            "cannot run cargo metadata: PATH is missing or unusable for program lookup".to_string(),
            "無法執行 cargo metadata：PATH 缺失或無法用於執行檔查詢".to_string(),
        ));
    };
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&exe))
        .find(|path| {
            path.canonicalize()
                .is_ok_and(|resolved| resolved.is_file() && !resolved.starts_with(&root))
        })
        .and_then(|path| path.to_str().map(str::to_owned))
        .ok_or_else(|| {
            problem(
                "notice_metadata_failed",
                format!("cannot run cargo metadata: {name} not found via CARGO_HOME or PATH"),
                format!("無法執行 cargo metadata：透過 CARGO_HOME 或 PATH 找不到 {name}"),
            )
        })
}

fn metadata_env() -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for key in [
        "PATH",
        "SystemRoot",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "LIB",
        "LIBPATH",
        "INCLUDE",
        "WindowsSdkDir",
        "WindowsSDKVersion",
        "VCToolsInstallDir",
        "VSINSTALLDIR",
        "SystemDrive",
        "WINDIR",
        "LOCALAPPDATA",
        "APPDATA",
        "PROCESSOR_ARCHITECTURE",
        "COMSPEC",
        "PATHEXT",
        // Test-only: selects the fake-cargo helper mode; real cargo ignores it.
        "WEFTON_FAKE_CARGO_MODE",
    ] {
        if let Ok(value) = std::env::var(key)
            && value.len() <= 32768
            && !value.chars().any(char::is_control)
        {
            env.insert(key.to_owned(), value);
        }
    }
    env.insert("CARGO_NET_OFFLINE".into(), "true".into());
    env.insert("RUSTUP_AUTO_INSTALL".into(), "0".into());
    env.insert("RUSTUP_OFFLINE".into(), "1".into());
    env
}

pub(super) fn redact(text: &str) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::scrub_secrets(text, &held)
}

pub(super) fn scrub_diagnostic(text: &str) -> String {
    let scrubbed = redact(text);
    if scrubbed.chars().count() > DIAGNOSTIC_CHARS {
        scrubbed.chars().take(DIAGNOSTIC_CHARS).collect()
    } else {
        scrubbed
    }
}

pub(super) fn metadata(root: &Path) -> Result<serde_json::Value, Problem> {
    metadata_for(root, RELEASE_MANIFEST, Some(RELEASE_FEATURES), None)
}

/// Engine metadata for the table writer: the engine workspace has no
/// features, and the resolve is filtered to the release platform, so hosts
/// without the other platforms' sources can still answer.
pub(super) fn engine_metadata(root: &Path) -> Result<serde_json::Value, Problem> {
    metadata_for(root, ENGINE_MANIFEST, None, Some(ENGINE_PLATFORM))
}

fn metadata_for(
    root: &Path,
    manifest: &str,
    features: Option<&str>,
    platform: Option<&str>,
) -> Result<serde_json::Value, Problem> {
    let program = cargo_program(root)?;
    let mut args = vec![
        "metadata".to_string(),
        "--format-version".to_string(),
        "1".to_string(),
        "--manifest-path".to_string(),
        manifest.to_string(),
    ];
    if let Some(features) = features {
        args.push("--features".to_string());
        args.push(features.to_string());
    }
    if let Some(platform) = platform {
        args.push("--filter-platform".to_string());
        args.push(platform.to_string());
    }
    if std::env::var_os("WEFTON_GATE_LOCKED").is_some() {
        args.push("--locked".to_string());
    }
    let timeout = metadata_timeout();
    let result = run_bounded(BoundedSpec {
        program,
        args,
        env: metadata_env(),
        cwd: root.to_owned(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(METADATA_CLEANUP_SECS),
        max_output: METADATA_STDOUT_CAP + METADATA_STDERR_CAP,
        stdout_cap: METADATA_STDOUT_CAP,
        stderr_cap: METADATA_STDERR_CAP,
        appcontainer_sid: None,
    });
    if result.timed_out {
        return Err(problem(
            "notice_metadata_timeout",
            format!(
                "cargo metadata timed out after {}s; the shipped set is unknown",
                timeout.as_secs()
            ),
            format!(
                "cargo metadata 逾時（{} 秒）；無法得知出貨組合",
                timeout.as_secs()
            ),
        ));
    }
    if result.output_overflow {
        return Err(problem(
            "notice_metadata_overflow",
            format!(
                "cargo metadata output exceeded the {} byte cap; the shipped set is unknown",
                METADATA_STDOUT_CAP + METADATA_STDERR_CAP
            ),
            format!(
                "cargo metadata 輸出超過 {} 位元組上限；無法得知出貨組合",
                METADATA_STDOUT_CAP + METADATA_STDERR_CAP
            ),
        ));
    }
    if result.spawn_error.is_some() {
        return Err(problem(
            "notice_metadata_failed",
            "cannot run cargo metadata: the cargo program failed to start".to_string(),
            "無法執行 cargo metadata：cargo 執行檔啟動失敗".to_string(),
        ));
    }
    if !matches!(result.cleanup, BoundedCleanup::VerifiedDead) {
        return Err(problem(
            "notice_metadata_failed",
            "cargo metadata cleanup is unconfirmed; the shipped set is unknown".to_string(),
            "cargo metadata 清理未確認；無法得知出貨組合".to_string(),
        ));
    }
    if result.exit_code().is_none_or(|code| code != 0) {
        let stderr = scrub_diagnostic(String::from_utf8_lossy(&result.stderr).trim());
        return Err(problem(
            "notice_metadata_failed",
            format!("cargo metadata failed: {stderr}"),
            format!("cargo metadata 失敗：{stderr}"),
        ));
    }
    serde_json::from_slice(&result.stdout).map_err(|e| {
        problem(
            "notice_metadata_failed",
            format!("cannot parse cargo metadata: {e}"),
            format!("無法解析 cargo metadata：{e}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_diagnostic_redacts_credential_shapes_and_truncates() {
        let marker = "AKI\x41IOSFODNN7EXAMPLE";
        let out = scrub_diagnostic(&format!("cargo metadata failed: {marker}"));
        assert!(!out.contains(marker), "{out}");
        assert!(out.contains("***"), "{out}");
        let sk = "sk-abcdefghijklmnop";
        let out = scrub_diagnostic(&format!("leaked {sk} here"));
        assert!(!out.contains(sk), "{out}");
        let long = "x".repeat(DIAGNOSTIC_CHARS + 500);
        let out = scrub_diagnostic(&long);
        assert_eq!(out.chars().count(), DIAGNOSTIC_CHARS);
        assert!(scrub_diagnostic("plain text").contains("plain text"));
    }

    #[test]
    fn metadata_timeout_parses_and_clamps() {
        assert_eq!(timeout_secs(None), METADATA_TIMEOUT_DEFAULT_SECS);
        assert_eq!(
            timeout_secs(Some("not-a-number")),
            METADATA_TIMEOUT_DEFAULT_SECS
        );
        assert_eq!(timeout_secs(Some("0")), METADATA_TIMEOUT_MIN_SECS);
        assert_eq!(timeout_secs(Some("99999")), METADATA_TIMEOUT_MAX_SECS);
        assert_eq!(timeout_secs(Some("7")), 7);
    }
}
