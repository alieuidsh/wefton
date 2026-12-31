//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::Prod;
use wefton_foundation::core_error::JsonValue;

#[test]
fn assigned_review_copy_has_absolute_path_and_preserves_worker_file() {
    let project = "project_5123456789abcdef0123456789abcdef";
    let task = "task_5123456789abcdef0123456789abcdef";
    let reviewer = "agent_6123456789abcdef0123456789abcdef";
    let h = Prod::new();
    h.seed_review_task(
        project,
        task,
        "agent_5123456789abcdef0123456789abcdef",
        reviewer,
        "agent_7123456789abcdef0123456789abcdef",
    );
    let args = [
        "review",
        "assign",
        task,
        "--project",
        project,
        "--actor",
        "human:operator",
        "--reviewer",
        reviewer,
        "--json",
    ]
    .map(str::to_owned);
    let result = h.review(&args).expect("production review assignment");
    let result: serde_json::Value = serde_json::from_str(&result).expect("assignment JSON");
    assert!(result["review_request"]["message_id"].is_string());

    let state = h.state_inputs().state.clone();
    let store = state.project_store(project).expect("project store");
    let task = store
        .get("tasks", task)
        .expect("task lookup")
        .expect("task");
    let JsonValue::Object(copy) = &task.fields["reviewCopy"] else {
        panic!("review copy is stored");
    };
    let JsonValue::String(dir) = &copy["dir"] else {
        panic!("review copy has a path");
    };
    let dir = std::path::Path::new(dir);
    assert!(dir.is_absolute());
    assert_eq!(
        std::fs::read_to_string(dir.join("work.txt")).expect("reviewed worker file"),
        "initial"
    );
}
