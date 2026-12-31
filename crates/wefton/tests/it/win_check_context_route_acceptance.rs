//! ACCEPTANCE:
use std::path::PathBuf;
use wefton::win_check::{HandlerTarget, handler_target, handler_target_for_argv};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn context(platform: &str, data_dir: PathBuf) -> GlobalContext {
    GlobalContext {
        data_dir,
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: platform.into(),
    }
}
fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|s| s.to_string()).collect()
}
fn show_args() -> Vec<String> {
    args(&[
        "context",
        "show",
        "--actor",
        "human:route-test",
        "--project",
        "route-test",
    ])
}
fn check_output(out: &[u8]) {
    let v: serde_json::Value = serde_json::from_slice(out).unwrap();
    assert_eq!(v["actor"]["value"], "human:route-test");
    assert_eq!(v["actor"]["source"], "flag");
    assert_eq!(v["project"]["value"], "route-test");
    assert_eq!(v["project"]["source"], "flag");
    assert_eq!(v["policy"], "continue");
    assert_eq!(v["reason"], "default-continue");
    assert_eq!(v["priorTurnCount"], 0);
    assert_eq!(v["hint"], serde_json::Value::Null);
}
fn root() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("context 測試");
    std::fs::create_dir(&path).unwrap();
    let path = path.canonicalize().unwrap();
    println!("context root: {}", path.display());
    (temp, path)
}
#[test]
fn non_linux_context_show_uses_installed_route() {
    let handler = wefton::n01_commands::handlers()
        .into_iter()
        .find(|(name, _)| *name == "context")
        .unwrap()
        .1;
    let argv = show_args();
    for platform in ["win32", "windows", "macos"] {
        let mut out = Vec::new();
        let result = handler(&argv, &context(platform, PathBuf::new()), &mut out);
        assert!(matches!(result, Ok(ExitCode::Success)), "{result:?}");
        check_output(&out);
        assert_eq!(handler_target(platform, "context"), HandlerTarget::Native);
        assert_eq!(
            handler_target_for_argv(platform, "context", &argv),
            HandlerTarget::Native
        );
    }
}
#[test]
fn non_linux_context_show_propagates_read_failure() {
    let handler = wefton::n01_commands::handlers()
        .into_iter()
        .find(|(name, _)| *name == "context")
        .unwrap()
        .1;
    let (_temp, path) = root();
    std::fs::create_dir(path.join("context.json")).unwrap();
    let sentinel = path.join("context.json/sentinel");
    std::fs::write(&sentinel, b"preserve").unwrap();
    let mut out = Vec::new();
    let error = handler(&show_args(), &context("win32", path), &mut out).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_error".into()))
    );
    assert!(out.is_empty());
    assert_eq!(std::fs::read(sentinel).unwrap(), b"preserve");
}
#[test]
fn context_set_without_a_policy_gets_its_usage_line() {
    let handler = wefton::n01_commands::handlers()
        .into_iter()
        .find(|(name, _)| *name == "context")
        .unwrap()
        .1;
    let (_temp, path) = root();
    let file = path.join("context.json");
    let bytes = br#"{"actor":"human:old","project":"old"}"#;
    std::fs::write(&file, bytes).unwrap();
    let mut out = Vec::new();
    let error = handler(
        &args(&["context", "set", "--actor", "human:route-test"]),
        &context("win32", path),
        &mut out,
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_error".into()))
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(out.is_empty());
    assert_eq!(std::fs::read(file).unwrap(), bytes);
}
#[test]
fn non_linux_context_clear_without_store_reports_missing_data_dir() {
    let handler = wefton::n01_commands::handlers()
        .into_iter()
        .find(|(name, _)| *name == "context")
        .unwrap()
        .1;
    for platform in ["win32", "windows", "macos"] {
        let mut out = Vec::new();
        let result = handler(
            &args(&["context", "clear", "--agent", "route-test"]),
            &context(platform, PathBuf::new()),
            &mut out,
        );
        let error = result.expect_err(platform);
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("data_dir_missing".into()))
        );
        assert!(out.is_empty());
    }
}
#[test]
fn non_linux_context_invalid_form_reaches_usage_error() {
    let handler = wefton::n01_commands::handlers()
        .into_iter()
        .find(|(name, _)| *name == "context")
        .unwrap()
        .1;
    let mut out = Vec::new();
    let error = handler(
        &args(&["context", "unknown-form"]),
        &context("win32", PathBuf::new()),
        &mut out,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_error".into()))
    );
    assert!(out.is_empty());
}
#[test]
fn linux_context_show_stays_native() {
    let handler = wefton::n01_commands::handlers()
        .into_iter()
        .find(|(name, _)| *name == "context")
        .unwrap()
        .1;
    let mut out = Vec::new();
    let result = handler(&show_args(), &context("linux", PathBuf::new()), &mut out);
    assert!(matches!(result, Ok(ExitCode::Success)), "{result:?}");
    check_output(&out);
}

#[cfg(windows)]
#[test]
fn stall_zero_windows_grant_default_off() {
    let output = crate::harness::ext::wefton_command()
        .args(["resource", "require", "windows-build", "--action", "build"])
        .output()
        .unwrap();
    // Windows runs the handler Linux runs: the grant route is refused as not
    // in this build, the same refusal as on Linux.
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.is_empty(), "{output:?}");
    assert!(
        stderr.contains("(reason=feature_not_in_this_release)"),
        "native Windows must refuse the grant route: {output:?}"
    );
}
