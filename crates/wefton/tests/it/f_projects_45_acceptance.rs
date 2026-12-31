//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn assert_first_release_refusal(error: &WeftonError, reason: &str) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message.contains("not supported in this release"),
        "unexpected message: {}",
        error.message
    );
    assert!(
        error.message.contains("本版本尚不支援"),
        "missing zh-TW wording: {}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.to_owned())),
        "unexpected reason for refusal"
    );
}

#[test]
fn f_projects_45_acceptance_production_refusals() {
    let h = harness::Prod::new();
    let dir = std::env::temp_dir().join(format!(
        "wefton f-projects-45-acc 專案-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("acceptance temp dir with space and CJK");
    println!("acceptance temp dir: {}", dir.display());

    let handles = h.handles();
    let service: &dyn ProjectService = handles.as_ref();
    let error = match ProjectService::active_worktree_count(service, "project-1") {
        Err(error) => error,
        Ok(_) => panic!("active_worktree_count must refuse instead of counting"),
    };
    assert_first_release_refusal(&error, "project_active_worktree_count_not_in_first_release");

    std::fs::remove_dir_all(&dir).ok();
}
