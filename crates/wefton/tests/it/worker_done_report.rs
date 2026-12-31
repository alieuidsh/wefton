#![cfg(target_os = "linux")]

use crate::u_role_research_report::{host_fixture, production_report_sink};
use std::sync::Arc;
use wefton_foundation::core_error::JsonValue;

#[test]
fn done_report_is_registered_by_worker_turn() {
    let root = tempfile::tempdir().unwrap();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "TASK_REPORT t1: DONE tip=54be7531fe51e21bbdd15d2bcb9a40d88044a8e1".to_string();
    let outcome = host_fixture::research_production_report_turns(
        fs,
        root.path().to_path_buf(),
        "worker",
        "t1",
        &[reply],
        production_report_sink,
    );
    assert_eq!(
        outcome.tasks[0].get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert!(outcome.audits.iter().any(|action| action == "task.report"));
}
