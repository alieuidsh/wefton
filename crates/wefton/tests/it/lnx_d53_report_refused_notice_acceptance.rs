//! ACCEPTANCE: a refused COMPLETE report reaches nobody.
//!
//! A refused report is a leader-visible event like `task_blocked`: the wait
//! scan surfaces each refusal audit record once with its reason code and one
//! bilingual next-step line. Both tests refuse through the production report
//! path (worker/researcher settlement into the production message service)
//! and read the result back through the production `wait_for_events`.

#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use crate::u_role_research_report::{host_fixture, production_report_sink};
use std::sync::Arc;
use wefton_foundation::core_error::JsonValue;

fn temp_root() -> Root {
    Root(tempfile::tempdir().unwrap())
}

fn idle_leader() -> host_fixture::PartialLeaderState {
    host_fixture::PartialLeaderState {
        acquire: false,
        expire_before_first: false,
        reacquire_after_first: false,
    }
}

fn audit_reason(outcome: &host_fixture::ProductionReportOutcome, action: &str) -> JsonValue {
    let (_, data) = outcome
        .audit_data
        .iter()
        .find(|(name, _)| name == action)
        .unwrap_or_else(|| panic!("no {action} audit: {:?}", outcome.audits));
    data.clone()
}

fn wait_text<'a>(wait: &'a [(String, String)], reason: &str) -> &'a str {
    wait.iter()
        .find(|(kind, text)| kind == "task_blocked" && text.contains(reason))
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("no task_blocked wait event for {reason}: {wait:?}"))
}

#[test]
fn d53_refused_worker_report_reaches_wait_any_with_reason_code() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    // A COMPLETE report with no tip cannot register; the worker must resend.
    let reply = "Finished work.\nTASK_REPORT t1: COMPLETE all green".to_string();
    let outcome = host_fixture::research_production_report_turns_with_leader(
        fs,
        root.path().to_path_buf(),
        "worker",
        "t1",
        &[reply],
        production_report_sink,
        idle_leader(),
    );
    let task = &outcome.tasks[0];
    assert_eq!(
        task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into())),
        "a refused report leaves the task open"
    );
    assert!(task.get("reportRevision").is_none());
    let JsonValue::Object(data) = audit_reason(&outcome, "worker.report_unregistered") else {
        panic!("refusal audit carries data");
    };
    assert_eq!(
        data.get("reason"),
        Some(&JsonValue::String("worker_complete_tip_missing".into()))
    );
    assert_eq!(data.get("taskId"), Some(&JsonValue::String("t1".into())));
    let text = wait_text(&outcome.wait_first, "worker_complete_tip_missing");
    for marker in [
        "t1",
        "worker_complete_tip_missing",
        "Ask the worker to resend COMPLETE",
        "重送 COMPLETE 報告",
    ] {
        assert!(text.contains(marker), "wait names {marker}: {text}");
    }
    assert!(
        outcome.wait_second.is_empty(),
        "each refusal surfaces once: {:?}",
        outcome.wait_second
    );
}

#[test]
fn d53_failed_research_report_reaches_wait_any_with_reason_code() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    // An unusable report target fails the production settlement audit.
    let outcome = host_fixture::research_production_report_turns_with_leader(
        fs,
        root.path().to_path_buf(),
        "researcher",
        "../x",
        &["field notes".to_string()],
        production_report_sink,
        idle_leader(),
    );
    assert!(
        outcome
            .audits
            .iter()
            .any(|action| action == "research.report_failed"),
        "the failed report is audited: {:?}",
        outcome.audits
    );
    let JsonValue::Object(data) = audit_reason(&outcome, "research.report_failed") else {
        panic!("failure audit carries data");
    };
    assert_eq!(
        data.get("reason"),
        Some(&JsonValue::String("invalid_research_report".into()))
    );
    assert_eq!(data.get("taskId"), Some(&JsonValue::String("../x".into())));
    let text = wait_text(&outcome.wait_first, "invalid_research_report");
    for marker in [
        "invalid_research_report",
        "Fix the report target",
        "修正報告對象",
    ] {
        assert!(text.contains(marker), "wait names {marker}: {text}");
    }
    assert!(
        outcome.wait_second.is_empty(),
        "each refusal surfaces once: {:?}",
        outcome.wait_second
    );
}
