//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_contracts::{
    launch_scope::LaunchScope,
    platform_tree_records::TreeCloseMode,
    turn_contract::{CleanupStatus, CloseRequest, TurnDeadline},
};
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn pi_cwd(h: &harness::Prod, name: &str) -> std::path::PathBuf {
    let dir = h.data_dir().join(format!("pi refuse {name} 拒絕"));
    std::fs::create_dir_all(&dir).unwrap();
    println!("INT-RT-TRANSPORT-PI cwd: {}", dir.display());
    dir
}

fn pi_request(cwd: std::path::PathBuf, deadline: TurnDeadline) -> RuntimeOpenRequest {
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project-fixture".into(),
            agent_id: "agent-fixture".into(),
            session_id: "session-fixture".into(),
            mode: RuntimeWriteAccess::Read,
        },
        runtime_id: "pi.pi".into(),
        mode: "one-shot".into(),
        plugin_version: "v".into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd,
        deadline,
        cancellation_ref: "cancel-pi-refusal".into(),
        session_id: None,
        compact: false,
    }
}

fn future_deadline() -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_secs(60),
        cleanup_budget: Duration::from_secs(5),
    }
}

fn select_pi(transports: &[Arc<dyn TransportPort>]) -> &dyn TransportPort {
    wefton_sessions::session_command::transport_map::select(transports, "pi.pi").unwrap()
}

fn assert_pi_binding_refusal(error: &WeftonError) {
    // pi runs only inside its retained sandbox, like every other runtime:
    // the router refuses the binding-less open before the maker runs.
    assert_eq!(
        error.code,
        ErrorCode::InvalidInput,
        "unexpected code: {error:?}"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retained_binding_required".to_string())),
        "unexpected reason: {error:?}"
    );
    assert!(
        error.message.contains("retained"),
        "unexpected message: {error:?}"
    );
}

#[test]
fn installed_pi_requires_a_retained_sandbox() {
    let h = harness::Prod::new();
    let transports = h.runtime_transports();
    let router = select_pi(&transports);
    let error = router
        .open_runtime(&pi_request(pi_cwd(&h, "open"), future_deadline()))
        .unwrap_err();
    assert_pi_binding_refusal(&error);
    // The refusal probes nothing and writes nothing.
    let gone = h.data_dir().join("gone-absent-不存在");
    assert!(!gone.exists(), "the absent cwd starts absent");
    let error = router
        .open_runtime(&pi_request(gone.clone(), future_deadline()))
        .unwrap_err();
    assert_pi_binding_refusal(&error);
    assert!(!gone.exists(), "the refusal probes no liveness");
    let file = pi_cwd(&h, "read").join("regular-檔案");
    std::fs::write(&file, b"pi refusal must keep this file intact").unwrap();
    let error = router
        .open_runtime(&pi_request(file.clone(), future_deadline()))
        .unwrap_err();
    assert_pi_binding_refusal(&error);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"pi refusal must keep this file intact",
        "the existing file is kept unchanged"
    );
}

#[test]
fn int_pi_resume_without_binding_refuses() {
    let h = harness::Prod::new();
    let transports = h.runtime_transports();
    let router = select_pi(&transports);
    let error = router
        .resume_runtime(
            "saved-pi-session-1",
            &pi_request(pi_cwd(&h, "resume"), future_deadline()),
        )
        .unwrap_err();
    assert_pi_binding_refusal(&error);
    let drained = router.drain(&CloseRequest {
        runtime_session_id: "saved-pi-session-1".into(),
        mode: TreeCloseMode::Cancel,
        deadline: future_deadline(),
    });
    assert_eq!(
        drained.reason.as_deref(),
        Some("unknown_session"),
        "the supplied id was never adopted"
    );
    assert_eq!(drained.cleanup, CleanupStatus::CleanupUnconfirmed);
}

#[test]
fn int_pi_other_runtime_keeps_binding_validation() {
    let h = harness::Prod::new();
    let transports = h.runtime_transports();
    let codex =
        wefton_sessions::session_command::transport_map::select(&transports, "openai.codex")
            .unwrap();
    let mut request = pi_request(pi_cwd(&h, "other"), future_deadline());
    request.runtime_id = "openai.codex".into();
    let error = codex.open_runtime(&request).unwrap_err();
    assert_eq!(
        error.code,
        ErrorCode::InvalidInput,
        "unexpected code: {error:?}"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retained_binding_required".to_string())),
        "unexpected reason: {error:?}"
    );
}
