use crate::task_lifecycle_fakes::*;
use std::collections::BTreeMap;
use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::JsonValue;
use wefton_messages::task_lifecycle::{close_task, report_task, set_task_blocked};

#[test]
fn partial_statuses_and_completion() {
    for (summary, status, named_blocker) in [
        ("PARTIAL: tests 3/5", "PARTIAL", false),
        ("partial: x", "PARTIAL", false),
        ("PARTIAL BLOCKED waiting for key", "PARTIAL BLOCKED", true),
        ("PARTIAL STOPPED", "PARTIAL STOPPED", true),
    ] {
        let f = fx();
        let mut request = req(LEAD);
        request.assignee_agent_id = Some(WORKER_ID.into());
        let task = must_create(&f, &request);
        for field in ["reviews", "checks", "runnerEvidence", "reportedArtifacts"] {
            raw_set(&f, &task.id, field, JsonValue::String("sentinel".into()));
        }
        let mut request = report_req(WORKER, summary);
        request
            .artifacts
            .push(JsonValue::Object(Default::default()));
        request.checks.push(JsonValue::Object(Default::default()));
        let reported = report_task(&f.tasks, &task.id, &request).unwrap();
        for field in ["reviews", "checks", "runnerEvidence", "reportedArtifacts"] {
            assert_eq!(
                stored_field(&f, &task.id, field),
                JsonValue::String("sentinel".into())
            );
        }
        assert!(matches!(reported.state, TaskState::Assigned));
        assert_eq!(
            reported.report_revision,
            u64::from(cfg!(target_os = "linux"))
        );
        // Only a named blocker parks the task as
        // blocked; a bare partial stays open and is a contract breach.
        assert_eq!(reported.blocked, named_blocker);
        assert_eq!(
            reported.loopguard.last_outcome,
            Some(
                wefton_messages::task_lifecycle::loopguard::parse_outcome(if named_blocker {
                    "blocked"
                } else {
                    "partial"
                })
                .unwrap()
            )
        );
        assert_eq!(reported.loopguard.hops_used, 1);
        assert_eq!(
            stored_field(&f, &task.id, "lastTurnOutcome"),
            JsonValue::String(if named_blocker { "blocked" } else { "partial" }.into())
        );
        let JsonValue::Object(partial) = stored_field(&f, &task.id, "partialReport") else {
            panic!("missing partial report")
        };
        assert_eq!(
            partial.get("status"),
            Some(&JsonValue::String(status.into()))
        );
        assert_eq!(
            partial.get("summary"),
            Some(&JsonValue::String(summary.into()))
        );
        assert_eq!(
            partial.get("artifacts"),
            Some(&JsonValue::Array(request.artifacts))
        );
        assert_eq!(
            partial.get("checks"),
            Some(&JsonValue::Array(request.checks))
        );
        assert!(matches!(partial.get("at"), Some(JsonValue::String(at)) if at.ends_with('Z')));
        let actions: Vec<_> = audit_events(&f)
            .into_iter()
            .filter_map(|event| match event {
                JsonValue::Object(fields) => fields.get("action").cloned(),
                _ => None,
            })
            .collect();
        assert!(actions.contains(&JsonValue::String("task.report_partial".into())));
        assert!(!actions.contains(&JsonValue::String("task.report".into())));
        assert_eq!(
            actions.contains(&JsonValue::String("task.report_partial_breach".into())),
            !named_blocker
        );
        report_task(
            &f.tasks,
            &task.id,
            &report_req(WORKER, "PARTIAL: replacement"),
        )
        .unwrap();
        let JsonValue::Object(replaced) = stored_field(&f, &task.id, "partialReport") else {
            panic!("missing replacement")
        };
        assert_eq!(
            replaced.get("summary"),
            Some(&JsonValue::String("PARTIAL: replacement".into()))
        );
        let done = report_task(
            &f.tasks,
            &task.id,
            &report_req(WORKER, "COMPLETE: all green"),
        )
        .unwrap();
        assert!(matches!(done.state, TaskState::Reported));
        assert_eq!(
            done.report_revision,
            if cfg!(target_os = "linux") { 3 } else { 1 }
        );
        assert!(!done.blocked);
        assert_eq!(stored_field(&f, &task.id, "partialReport"), JsonValue::Null);
        must_pass(&f, &task.id);
        for close in [false, true] {
            if close {
                close_task(&f.tasks, &task.id, HUMAN, None, false).unwrap();
            }
            let partial =
                report_task(&f.tasks, &task.id, &report_req(WORKER, "PARTIAL: late")).unwrap_err();
            let complete =
                report_task(&f.tasks, &task.id, &report_req(WORKER, "COMPLETE: late")).unwrap_err();
            assert_eq!(partial.code, complete.code);
            assert_eq!(partial.message, complete.message);
            assert_eq!(partial.details, complete.details);
        }
    }
}

#[test]
fn other_summaries_report_normally() {
    for summary in [Some("PARTIALLY done"), Some("COMPLETE: all green"), None] {
        let f = fx();
        let mut request = req(LEAD);
        request.assignee_agent_id = Some(WORKER_ID.into());
        let task = must_create(&f, &request);
        set_task_blocked(&f.tasks, &task.id, WORKER, true).unwrap();
        let mut report = report_req(WORKER, "");
        report.summary = summary.map(str::to_owned);
        let result = report_task(&f.tasks, &task.id, &report).unwrap();
        assert!(matches!(result.state, TaskState::Reported));
        assert_eq!(result.report_revision, 1);
        assert!(!result.blocked);
    }
}

#[test]
fn new_reports_supersede_the_stored_question() {
    for summary in [
        "PARTIAL BLOCKED waiting for key",
        "PARTIAL STOPPED out of time",
        "COMPLETE: all green",
    ] {
        let f = fx();
        let mut request = req(LEAD);
        request.assignee_agent_id = Some(WORKER_ID.into());
        let task = must_create(&f, &request);
        raw_set(
            &f,
            &task.id,
            "lastBlocker",
            JsonValue::Object(BTreeMap::from([(
                "text".to_string(),
                JsonValue::String("QUESTION: old question?".into()),
            )])),
        );
        report_task(&f.tasks, &task.id, &report_req(WORKER, summary)).unwrap();
        assert_eq!(
            stored_field(&f, &task.id, "lastBlocker"),
            JsonValue::Null,
            "{summary} clears the stale stored question"
        );
    }
}
