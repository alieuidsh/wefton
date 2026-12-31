use std::path::Path;
use std::time::Duration;

#[cfg(windows)]
fn owner_error(reason: &str) -> wefton_foundation::core_error::WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.chars().take(500).collect()),
    );
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::IoError,
        "icacls setowner failed",
        &details,
        &held,
    )
}

#[cfg(windows)]
fn owner_exit_error(code: Option<i32>) -> wefton_foundation::core_error::WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String("setowner_failed".to_string()),
    );
    details.insert(
        "exit".to_string(),
        wefton_foundation::core_error::JsonValue::String(
            code.map(|code| code.to_string())
                .unwrap_or_else(|| "none".to_string()),
        ),
    );
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::IoError,
        "icacls setowner failed",
        &details,
        &held,
    )
}

#[cfg(windows)]
fn icacls_program() -> Result<String, wefton_foundation::core_error::WeftonError> {
    let found = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("icacls.exe"))
            .find(|candidate| candidate.is_file())
    });
    match found {
        Some(path) => Ok(path.to_string_lossy().into_owned()),
        None => Err(owner_error("icacls_not_found_on_path")),
    }
}

#[cfg(windows)]
pub fn set_file_owner(
    path: &Path,
    sid: &str,
    timeout: Duration,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if sid.is_empty() {
        return Err(owner_error("owner_sid_empty"));
    }
    let program = icacls_program()?;
    let inherited: wefton_contracts::child_env::ChildEnvironment = std::env::vars().collect();
    let extra = wefton_contracts::child_env::ChildEnvironment::new();
    // The owner helper needs the base names only, never XDG folders.
    let env = wefton_contracts::child_env::allowlisted_env(&inherited, &extra, &[], &[])?;
    let outcome = crate::bounded::run_bounded(crate::bounded::BoundedSpec {
        program,
        args: vec![
            path.to_string_lossy().into_owned(),
            "/setowner".to_string(),
            format!("*{sid}"),
        ],
        env,
        cwd: path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir),
        stdin: crate::bounded::BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(1),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    if outcome.cleanup != crate::bounded::BoundedCleanup::VerifiedDead {
        return Err(owner_error("cleanup_unconfirmed"));
    }
    if outcome.spawn_error.is_some() {
        return Err(owner_error("SPAWN_ERROR"));
    }
    if outcome.timed_out {
        return Err(owner_error("deadline"));
    }
    match outcome.exit_code() {
        Some(0) => Ok(()),
        code => Err(owner_exit_error(code)),
    }
}

#[cfg(not(windows))]
pub fn set_file_owner(
    _path: &Path,
    _sid: &str,
    _timeout: Duration,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "setting file owner by SID is unsupported on this platform".to_string(),
        details: Default::default(),
    })
}
