//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_execution_ports::transport::RuntimeWriteAccess;
use wefton_foundation::core_error::JsonValue;
use wefton_transports::session_oneshot::OneShotLaunch;

fn pinned() -> wefton_transports::PinnedMuseExpectation {
    wefton_transports::PinnedMuseExpectation {
        program: "muse".into(),
        model: Some("model-a".into()),
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: std::path::PathBuf::from("/host/worktree"),
        allowed_argv_template: vec!["--model".into(), "model-a".into(), "{prompt}".into()],
        max_prompt_bytes: 4_096,
        windows_cmdline_limit: 32_767,
    }
}

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

fn launch(argv: Vec<String>, input: Option<String>) -> OneShotLaunch {
    OneShotLaunch {
        request: ProcessSpawnRequest {
            command: "muse".into(),
            argv,
            cwd: std::path::PathBuf::from("/host/worktree"),
            environment: Default::default(),
            controls: SpawnControls::none(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "op-muse-1".into(),
                phase: "fixture".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        },
        input,
    }
}

fn honest_argv() -> Vec<String> {
    vec!["--model".into(), "model-a".into(), "review this".into()]
}

#[test]
fn acc_winlift_g23_honest_pinned_invocation_is_authorized() {
    let authorized =
        wefton_transports::authorize_muse_invocation(&pinned(), &launch(honest_argv(), None))
            .unwrap();
    assert_eq!(authorized.program(), "muse");
    assert_eq!(authorized.prompt_bytes(), 11);
}

#[test]
fn acc_winlift_g23_forged_program_is_refused() {
    let mut forged = launch(honest_argv(), None);
    forged.request.command = "cmd.exe".into();
    let error = wefton_transports::authorize_muse_invocation(&pinned(), &forged).unwrap_err();
    assert_eq!(reason_of(&error), Some("authorized_invocation_mismatch"));
}

#[test]
fn acc_winlift_g23_repeated_prompt_template_is_refused() {
    let mut repeated = pinned();
    repeated.allowed_argv_template = vec![
        "--model".into(),
        "model-a".into(),
        "{prompt}".into(),
        "{prompt}".into(),
    ];
    let error = wefton_transports::authorize_muse_invocation(
        &repeated,
        &launch(
            vec![
                "--model".into(),
                "model-a".into(),
                "one".into(),
                "two".into(),
            ],
            None,
        ),
    )
    .unwrap_err();
    assert_eq!(reason_of(&error), Some("authorized_invocation_mismatch"));
}

#[test]
fn acc_winlift_g23_stdin_input_is_refused() {
    let error = wefton_transports::authorize_muse_invocation(
        &pinned(),
        &launch(honest_argv(), Some("x".into())),
    )
    .unwrap_err();
    assert_eq!(reason_of(&error), Some("authorized_invocation_mismatch"));
}

#[test]
fn acc_winlift_g23_windows_command_line_limit_is_refused() {
    let mut limited = pinned();
    let mut boundary = launch(honest_argv(), None);
    boundary.request.argv[2] = "a\\\"b".into();
    limited.windows_cmdline_limit = 30;
    assert!(wefton_transports::authorize_muse_invocation(&limited, &boundary).is_ok());
    limited.windows_cmdline_limit = 29;
    let error = wefton_transports::authorize_muse_invocation(&limited, &boundary).unwrap_err();
    assert_eq!(reason_of(&error), Some("authorized_command_line_too_large"));
}
