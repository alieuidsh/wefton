use super::*;
use wefton_feature_ports::review::ReviewService as _;
use wefton_review::review::loop_sync::{configured_max_rework_rounds, stage_check_return};
use wefton_review::review::rework_round::{Failure, ReworkRound};
use wefton_review::verify_checks::{
    CheckStepOutcome, compare_claims, step_outcome_from_comparison,
};
use wefton_review::verify_exec::{CheckIsolation, CheckRunEvidence};
use wefton_state_ports::store::AuditedChange;

#[test]
fn leader_opened_round_can_fail_without_diverging() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports.store.seed(
        "review_fix_loops",
        TASK,
        obj(vec![
            ("task_id", s(TASK)),
            ("status", s("needs_owner")),
            ("limit", number_value(3)),
            ("charged", number_value(3)),
            ("base_round", number_value(0)),
            ("next_round", number_value(3)),
        ]),
    );
    wefton_review::review::loop_sync::open_leader_round(&fx.ports.store, PROJECT, TASK, LEAD)
        .expect("open")
        .expect("extra round");
    assign(&fx, LEAD, "rev-x", false).expect("assign opened round");
    verdict(&fx, "rev-x", "FAIL", "still broken").expect("record failure");
    assert_eq!(count(&fx, "review.fix_loop_diverged"), 0);
    assert_eq!(field(&loop_row(&fx), "charged"), number_value(4));
    assert_eq!(field(&loop_row(&fx), "status"), s("needs_owner"));
}

/// What one FAIL step must send: exactly one decision message, to the right
/// one. A PASS step sends nothing and passes the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    /// `rework_request` to the worker.
    Ask,
    /// `worker_swap` info plus `rework_request`, both to the fresh worker.
    Swap,
    /// `rework_limit` to the sender.
    Limit,
    /// `owner_notice` (capacity_unavailable) to the requester.
    Capacity,
    /// PASS: no message.
    Pass,
}

struct Step {
    verdict: &'static str,
    summary: &'static str,
    decision: Decision,
    /// A `stronger_pair` info to the requester rides along (takeover rounds).
    stronger: bool,
    task_state: &'static str,
    task_round: u64,
    task_flag: bool,
    task_assignee: &'static str,
    loop_status: &'static str,
    loop_charged: u64,
    loop_base: u64,
    /// The stored takeover reviewer, when a pair is pinned.
    takeover: Option<&'static str>,
    /// A failing check decided right after this step must say this.
    check: Option<CheckStepOutcome>,
}

struct Row {
    name: &'static str,
    /// None means the default of 3.
    limit: Option<u64>,
    workers: &'static [&'static str],
    steps: Vec<Step>,
    /// After the last step the task is owned by the leader: assigning again
    /// is refused because the loop needs the owner.
    assign_refused_at_end: bool,
}

fn fail(summary: &'static str, decision: Decision) -> Step {
    Step {
        verdict: "FAIL",
        summary,
        decision,
        stronger: false,
        task_state: "",
        task_round: 0,
        task_flag: false,
        task_assignee: "worker",
        loop_status: "",
        loop_charged: 0,
        loop_base: 0,
        takeover: None,
        check: None,
    }
}

fn pass() -> Step {
    Step {
        verdict: "PASS",
        summary: "good",
        decision: Decision::Pass,
        stronger: false,
        task_state: "REPORTED",
        task_round: 0,
        task_flag: false,
        task_assignee: "worker",
        loop_status: "passed",
        loop_charged: 0,
        loop_base: 0,
        takeover: None,
        check: None,
    }
}

fn rows() -> Vec<Row> {
    vec![
        // The reopened FAIL asks the worker (cycle 1 of 2),
        // not the leader.
        Row {
            name: "repro-1A",
            limit: Some(2),
            workers: &["worker"],
            steps: vec![
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 1,
                    loop_status: "open",
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 2,
                    loop_status: "open",
                    loop_charged: 2,
                    ..fail("broken again", Decision::Ask)
                },
                Step {
                    task_round: 2,
                    loop_charged: 2,
                    // A check failing on the passed loop reopens like a FAIL.
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 3,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 2,
                    ..fail("broken once more", Decision::Ask)
                },
            ],
            assign_refused_at_end: false,
        },
        // The reopened FAIL at global 3 is cycle round 1, so
        // it asks the worker instead of deadlocking in the swap path.
        Row {
            name: "repro-1B",
            limit: None,
            workers: &["worker"],
            steps: vec![
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 1,
                    loop_status: "open",
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 2,
                    loop_status: "open",
                    loop_charged: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken again", Decision::Ask)
                },
                Step {
                    task_round: 2,
                    loop_charged: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 3,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 2,
                    ..fail("broken once more", Decision::Ask)
                },
            ],
            assign_refused_at_end: false,
        },
        // Limit 0 tells the leader at once, also after a
        // reopen; task and loop say the same.
        Row {
            name: "repro-1C",
            limit: Some(0),
            workers: &["worker"],
            steps: vec![
                Step {
                    task_round: 0,
                    loop_charged: 0,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..pass()
                },
                Step {
                    task_state: "REPORTED",
                    task_round: 0,
                    task_flag: true,
                    loop_status: "needs_owner",
                    loop_charged: 0,
                    loop_base: 0,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken once more", Decision::Limit)
                },
            ],
            assign_refused_at_end: true,
        },
        // Limit 0 on the first FAIL: no automatic rework at all.
        Row {
            name: "limit-0-first",
            limit: Some(0),
            workers: &["worker"],
            steps: vec![Step {
                task_state: "REPORTED",
                task_round: 0,
                task_flag: true,
                loop_status: "needs_owner",
                loop_charged: 0,
                loop_base: 0,
                check: Some(CheckStepOutcome::LimitReached),
                ..fail("broken", Decision::Limit)
            }],
            assign_refused_at_end: true,
        },
        // Limit 1: one rework per cycle, three cycles, FAIL until the end.
        Row {
            name: "limit-1",
            limit: Some(1),
            workers: &["worker"],
            steps: vec![
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 1,
                    loop_status: "open",
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken", Decision::Ask)
                },
                Step {
                    task_round: 1,
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 2,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 1,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken again", Decision::Ask)
                },
                Step {
                    task_round: 2,
                    loop_charged: 1,
                    loop_base: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 3,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 2,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken a third time", Decision::Ask)
                },
                Step {
                    task_state: "REPORTED",
                    task_round: 3,
                    task_flag: true,
                    loop_status: "needs_owner",
                    loop_charged: 1,
                    loop_base: 2,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("still broken", Decision::Limit)
                },
            ],
            assign_refused_at_end: true,
        },
        // Limit 2: two reworks per cycle, three cycles.
        Row {
            name: "limit-2",
            limit: Some(2),
            workers: &["worker"],
            steps: vec![
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 1,
                    loop_status: "open",
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 2,
                    loop_status: "open",
                    loop_charged: 2,
                    summary: "broken again\nCHECK lint: exit 1",
                    ..fail("broken again", Decision::Ask)
                },
                Step {
                    task_round: 2,
                    loop_charged: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 3,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken once more", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 4,
                    loop_status: "open",
                    loop_charged: 2,
                    loop_base: 2,
                    check: Some(CheckStepOutcome::LimitReached),
                    summary: "still broken\nCHECK lint: exit 1",
                    ..fail("still broken", Decision::Ask)
                },
                Step {
                    task_round: 4,
                    task_flag: false,
                    loop_charged: 2,
                    loop_base: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 5,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 4,
                    ..fail("broken in cycle three", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 6,
                    loop_status: "open",
                    loop_charged: 2,
                    loop_base: 4,
                    ..fail("broken again in cycle three", Decision::Ask)
                },
                Step {
                    task_state: "REPORTED",
                    task_round: 6,
                    task_flag: true,
                    loop_status: "needs_owner",
                    loop_charged: 2,
                    loop_base: 4,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken to the limit", Decision::Limit)
                },
            ],
            assign_refused_at_end: true,
        },
        // Default limit 3 with one worker: cycle round 3 finds no fresh
        // worker, so the loop closes with a capacity notice to the leader.
        // The task then belongs to the leader; assigning again is refused.
        Row {
            name: "limit-3-capacity",
            limit: None,
            workers: &["worker"],
            steps: vec![
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 1,
                    loop_status: "open",
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 2,
                    loop_status: "open",
                    loop_charged: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken again", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 3,
                    loop_status: "needs_owner",
                    loop_charged: 2,
                    check: Some(CheckStepOutcome::LimitReached),
                    summary: "broken at round three\nCHECK lint: exit 1",
                    ..fail("broken at round three", Decision::Capacity)
                },
            ],
            assign_refused_at_end: true,
        },
        // Default limit 3 with two workers: every cycle round 3 swaps to a
        // fresh worker, three cycles, FAIL until the end.
        Row {
            name: "limit-3-swap",
            limit: None,
            workers: &["worker", "worker2"],
            steps: vec![
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 1,
                    loop_status: "open",
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 2,
                    loop_status: "open",
                    loop_charged: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken again", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 3,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 3,
                    ..fail("broken at round three", Decision::Swap)
                },
                Step {
                    task_round: 3,
                    task_assignee: "worker2",
                    loop_charged: 3,
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 4,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 3,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken once more", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 5,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 2,
                    loop_base: 3,
                    summary: "still broken\nCHECK lint: exit 1",
                    ..fail("still broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 6,
                    task_assignee: "worker",
                    loop_status: "open",
                    loop_charged: 3,
                    loop_base: 3,
                    ..fail("broken at round three again", Decision::Swap)
                },
                Step {
                    task_round: 6,
                    task_assignee: "worker",
                    loop_charged: 3,
                    loop_base: 3,
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 7,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 6,
                    ..fail("broken in cycle three", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 8,
                    loop_status: "open",
                    loop_charged: 2,
                    loop_base: 6,
                    ..fail("broken again in cycle three", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 9,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 3,
                    loop_base: 6,
                    ..fail("broken at round three a third time", Decision::Swap)
                },
                Step {
                    task_state: "REPORTED",
                    task_round: 9,
                    task_flag: true,
                    task_assignee: "worker2",
                    loop_status: "needs_owner",
                    loop_charged: 3,
                    loop_base: 6,
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken to the limit", Decision::Limit)
                },
            ],
            assign_refused_at_end: true,
        },
        // Limit 5: swap at 3, takeover at 4, three cycles.
        Row {
            name: "limit-5",
            limit: Some(5),
            workers: &["worker", "worker2"],
            steps: vec![
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 1,
                    loop_status: "open",
                    loop_charged: 1,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 2,
                    loop_status: "open",
                    loop_charged: 2,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken again", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 3,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 3,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken at round three", Decision::Swap)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 4,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 4,
                    takeover: Some("rev-y"),
                    stronger: true,
                    ..fail("broken at round four", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 5,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 5,
                    takeover: Some("rev-y"),
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken at round five", Decision::Ask)
                },
                Step {
                    task_round: 5,
                    task_assignee: "worker2",
                    loop_charged: 5,
                    takeover: Some("rev-y"),
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 6,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 5,
                    check: Some(CheckStepOutcome::Failed),
                    ..fail("broken once more", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 7,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 2,
                    loop_base: 5,
                    summary: "still broken\nCHECK lint: exit 1",
                    ..fail("still broken", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 8,
                    task_assignee: "worker",
                    loop_status: "open",
                    loop_charged: 3,
                    loop_base: 5,
                    ..fail("broken at round three again", Decision::Swap)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 9,
                    task_assignee: "worker",
                    loop_status: "open",
                    loop_charged: 4,
                    loop_base: 5,
                    takeover: Some("rev-y"),
                    stronger: true,
                    ..fail("broken at round four again", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 10,
                    task_assignee: "worker",
                    loop_status: "open",
                    loop_charged: 5,
                    loop_base: 5,
                    takeover: Some("rev-y"),
                    ..fail("broken at round five again", Decision::Ask)
                },
                Step {
                    task_round: 10,
                    task_assignee: "worker",
                    loop_charged: 5,
                    loop_base: 5,
                    takeover: Some("rev-y"),
                    check: Some(CheckStepOutcome::Failed),
                    ..pass()
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 11,
                    loop_status: "open",
                    loop_charged: 1,
                    loop_base: 10,
                    ..fail("broken in cycle three", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 12,
                    loop_status: "open",
                    loop_charged: 2,
                    loop_base: 10,
                    ..fail("broken again in cycle three", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 13,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 3,
                    loop_base: 10,
                    ..fail("broken at round three a third time", Decision::Swap)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 14,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 4,
                    loop_base: 10,
                    takeover: Some("rev-y"),
                    stronger: true,
                    ..fail("broken at round four a third time", Decision::Ask)
                },
                Step {
                    task_state: "IN_PROGRESS",
                    task_round: 15,
                    task_assignee: "worker2",
                    loop_status: "open",
                    loop_charged: 5,
                    loop_base: 10,
                    takeover: Some("rev-y"),
                    ..fail("broken at round five a third time", Decision::Ask)
                },
                Step {
                    task_state: "REPORTED",
                    task_round: 15,
                    task_flag: true,
                    task_assignee: "worker2",
                    loop_status: "needs_owner",
                    loop_charged: 5,
                    loop_base: 10,
                    takeover: Some("rev-y"),
                    check: Some(CheckStepOutcome::LimitReached),
                    ..fail("broken to the limit", Decision::Limit)
                },
            ],
            assign_refused_at_end: true,
        },
    ]
}

fn number(ctx: &str, value: &JsonValue) -> u64 {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(n)) => *n,
        // Stored counters default to 0 when no FAIL wrote them yet.
        JsonValue::Null => 0,
        other => panic!("{ctx}: expected a number, got {other:?}"),
    }
}

fn message_kind(message: &StoredRecord) -> String {
    // Kind-less notices (for example the one-vendor notice assign sends)
    // are never rework traffic; they filter out as an empty kind.
    match message.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("kind") {
            Some(JsonValue::String(kind)) => kind.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn message_to(message: &StoredRecord) -> String {
    match message.fields.get("to") {
        Some(JsonValue::String(to)) => to.clone(),
        other => panic!("message has no recipient: {other:?}"),
    }
}

fn message_reason(message: &StoredRecord) -> Option<String> {
    match message.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Who sent the current review request: the leader side of this task.
fn request_sender(fx: &Fixture) -> String {
    let id = match field(&task(fx), "reviewRequestMessageId") {
        JsonValue::String(id) => id,
        other => panic!("task has no review request: {other:?}"),
    };
    let row = fx
        .ports
        .store
        .get("messages", &id)
        .expect("request read")
        .expect("request exists");
    match field(&row, "from") {
        JsonValue::String(from) => from,
        other => panic!("request has no sender: {other:?}"),
    }
}

fn policy_of(fx: &Fixture) -> JsonValue {
    fx.ports
        .store
        .get("projects", PROJECT)
        .expect("project read")
        .expect("project exists")
        .fields
        .get("policy")
        .cloned()
        .unwrap_or(JsonValue::Null)
}

/// A failing check decided against the live stored state must agree with the
/// review budget, through the real return path: the same `for_fail` with
/// what failed, the same pure comparison, and the real staged loop update.
/// Staging only prepares the change, so the store and messages do not move.
fn check_step(fx: &Fixture, ctx: &str, expected: CheckStepOutcome) {
    let store = &fx.ports.store;
    let task_before = task(fx);
    let loop_before = loop_row(fx);
    let messages_before = store.list("messages", &|_| true).expect("messages").len();
    let policy = policy_of(fx);
    let limit = configured_max_rework_rounds(&policy);
    let task_round = number(ctx, &field(&task_before, "reworkRound"));
    let loop_base_before = number(ctx, &field(&loop_before, "base_round"));
    let revision = match field(&task_before, "reportRevision") {
        JsonValue::Number(JsonNumber::Unsigned(revision)) => revision,
        _ => 1,
    };
    let evidence = vec![CheckRunEvidence {
        name: "lint".to_string(),
        argv: vec!["lint".to_string()],
        hidden: None,
        exit_code: Some(1),
        timed_out: false,
        duration_ms: 1,
        log_path: "verify/lint.log".to_string(),
        log_sha256: "ab".repeat(32),
        run_id: "run-1".to_string(),
        spawn_error: None,
        isolation: CheckIsolation::Process,
        infra_error: false,
        stdout_tail: None,
        stderr_tail: None,
        output_truncated: false,
        source_hash: None,
        applied: None,
        limit: None,
    }];
    let round = ReworkRound::for_fail(
        store,
        TASK,
        Failure::Check {
            report_revision: revision,
            check_name: "lint",
            run_id: Some(evidence[0].run_id.as_str()),
        },
        limit,
    )
    .expect("round");
    let comparison = compare_claims(&[], &evidence, "p");
    assert!(
        !comparison.failed.is_empty(),
        "{ctx}: canned evidence must fail a check"
    );
    let outcome =
        step_outcome_from_comparison(&comparison, &evidence, &task_before, &policy, &round, "p");
    assert_eq!(outcome, expected, "{ctx}: check decision disagrees");
    // The real staged return agrees with the decision: reopening clears the
    // old cycle at the task's round, a limited return carries the stored
    // round with nothing new charged.
    let reopening = field(&loop_before, "status") == s("passed");
    let expected_base = u32::try_from(if reopening {
        task_round
    } else {
        loop_base_before
    })
    .unwrap_or(u32::MAX);
    let expected_limited = expected == CheckStepOutcome::LimitReached;
    assert_eq!(round.cycle_base(), expected_base, "{ctx}: check base");
    assert_eq!(round.is_limited(), expected_limited, "{ctx}: check limited");
    let staged = stage_check_return(store, TASK, &round).expect("stage");
    let AuditedChange::Replace { record, .. } = staged else {
        panic!("{ctx}: staging must replace the loop row");
    };
    assert_eq!(
        number(
            ctx,
            record.fields.get("base_round").unwrap_or(&JsonValue::Null)
        ),
        u64::from(expected_base),
        "{ctx}: staged base"
    );
    assert_eq!(
        number(
            ctx,
            record.fields.get("charged").unwrap_or(&JsonValue::Null)
        ),
        u64::from(round.cycle()),
        "{ctx}: staged charge is the round's number"
    );
    assert_eq!(
        record.fields.get("status"),
        Some(&s(if expected_limited {
            "needs_owner"
        } else {
            "open"
        })),
        "{ctx}: staged status"
    );
    if reopening {
        assert_eq!(
            record.fields.get("verdicts"),
            Some(&obj(Vec::new())),
            "{ctx}: reopening clears the old verdicts"
        );
        assert_eq!(
            record.fields.get("dispatches"),
            Some(&obj(Vec::new())),
            "{ctx}: reopening clears the old dispatches"
        );
    }
    if expected_limited {
        // A limited return carries the stored round: the staged charge is the
        // stored number, not the prospective one that exceeded the budget.
        let stored = task_round.saturating_sub(u64::from(expected_base));
        assert_eq!(
            number(
                ctx,
                record.fields.get("charged").unwrap_or(&JsonValue::Null)
            ),
            stored,
            "{ctx}: a limited return charges nothing new"
        );
    }
    assert_eq!(
        field(&task(fx), "reworkRound"),
        field(&task_before, "reworkRound")
    );
    assert_eq!(
        field(&loop_row(fx), "charged"),
        field(&loop_before, "charged")
    );
    assert_eq!(
        store.list("messages", &|_| true).expect("messages").len(),
        messages_before,
        "{ctx}: a check decision sends nothing"
    );
}

/// After every step someone must be able to act: an open loop on an
/// in-progress task holds a rework request for its round, and a loop that
/// needs the owner (or a flagged task) holds a leader message.
fn assert_owned(fx: &Fixture, ctx: &str) {
    let current = task(fx);
    let state = field(&current, "state");
    let task_round = number(ctx, &field(&current, "reworkRound"));
    let loop_base = number(ctx, &field(&loop_row(fx), "base_round"));
    // Bodies show the number in the cycle, never the global next to the
    // per-cycle limit.
    let cycle = task_round.saturating_sub(loop_base);
    let flagged = field(&current, "reworkLimitReached") == JsonValue::Bool(true);
    let status = field(&loop_row(fx), "status");
    let messages = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages");
    let has_request = messages.iter().any(|message| {
        message_kind(message) == "rework_request"
            && message.fields.get("body").and_then(|body| match body {
                JsonValue::Object(body) => body.get("round").map(|value| number(ctx, value)),
                _ => None,
            }) == Some(cycle)
    });
    let has_leader_message = messages.iter().any(|message| {
        matches!(
            message_kind(message).as_str(),
            "rework_limit" | "owner_notice"
        )
    });
    if state == JsonValue::String("IN_PROGRESS".to_string()) && status == s("open") {
        assert!(
            has_request,
            "{ctx}: task is in progress with an open loop but holds no rework request (nobody to act)"
        );
    }
    if status == s("needs_owner") {
        assert!(
            has_leader_message,
            "{ctx}: loop needs the owner but no leader message exists (nobody to act)"
        );
    }
    if state == JsonValue::String("REPORTED".to_string()) && flagged {
        assert!(
            messages
                .iter()
                .any(|message| message_kind(message) == "rework_limit"),
            "{ctx}: flagged task holds no limit notice (nobody to act)"
        );
    }
    if state == JsonValue::String("REPORTED".to_string()) && !flagged {
        assert_eq!(
            status,
            s("passed"),
            "{ctx}: unflagged reported task must sit on a passed loop, got {status:?}"
        );
    }
}

fn drive_step(fx: &Fixture, ctx: &str, revision: u64, step: &Step) {
    if revision > 1 {
        report_again(fx, revision, &format!("rework content {revision}"));
    }
    let assigned =
        assign(fx, LEAD, "rev-x", false).unwrap_or_else(|error| panic!("{ctx}: assign: {error:?}"));
    let reviewer = assigned_to(&assigned);
    let before: std::collections::HashSet<String> = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .map(|message| message.id)
        .collect();
    let audits_before: std::collections::HashSet<String> = fx
        .ports
        .store
        .list("notice-audit", &|_| true)
        .expect("audits")
        .into_iter()
        .map(|row| row.id)
        .collect();
    verdict(fx, &reviewer, step.verdict, step.summary)
        .unwrap_or_else(|error| panic!("{ctx}: record: {error:?}"));
    let mut new: Vec<(String, String)> = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .filter(|message| !before.contains(&message.id))
        .map(|message| (message_kind(&message), message_to(&message)))
        .collect();
    new.sort();
    let current = task(fx);
    let assignee = match field(&current, "assignee") {
        JsonValue::String(assignee) => assignee,
        other => panic!("{ctx}: task has no assignee: {other:?}"),
    };
    let sender = request_sender(fx);
    // Exactly one decision message; a swap also tells the leader, if the
    // project has one. The ladder infos to seats are audited, not messaged;
    // asserted below.
    let mut expected: Vec<(String, String)> = match step.decision {
        Decision::Ask | Decision::Swap => {
            vec![("rework_request".to_string(), assignee.clone())]
        }
        Decision::Limit => vec![("rework_limit".to_string(), sender.clone())],
        Decision::Capacity => vec![("owner_notice".to_string(), sender.clone())],
        Decision::Pass => Vec::new(),
    };
    if matches!(step.decision, Decision::Swap)
        && let Some(told) = new.iter().find(|(kind, _)| kind == "worker_swap")
    {
        expected.push(told.clone());
    }
    expected.sort();
    assert_eq!(new, expected, "{ctx}: wrong new messages");
    let fresh_audits: Vec<StoredRecord> = fx
        .ports
        .store
        .list("notice-audit", &|_| true)
        .expect("audits")
        .into_iter()
        .filter(|row| !audits_before.contains(&row.id))
        .collect();
    let mut new_audits: Vec<(String, String)> = fresh_audits
        .iter()
        .map(|row| {
            (
                match field(row, "kind") {
                    JsonValue::String(kind) => kind,
                    other => panic!("{ctx}: audit has no kind: {other:?}"),
                },
                match field(row, "intendedTo") {
                    JsonValue::String(to) => to,
                    other => panic!("{ctx}: audit has no recipient: {other:?}"),
                },
            )
        })
        .collect();
    new_audits.sort();
    let mut expected_audits = Vec::new();
    if step.decision == Decision::Swap {
        expected_audits.push(("worker_swap".to_string(), assignee.clone()));
    }
    if step.stronger {
        expected_audits.push(("stronger_pair".to_string(), sender.clone()));
    }
    expected_audits.sort();
    assert_eq!(new_audits, expected_audits, "{ctx}: wrong new audits");
    if step.decision == Decision::Swap {
        let row = fresh_audits
            .iter()
            .find(|row| field(row, "kind") == s("worker_swap"))
            .expect("swap audit");
        assert_eq!(field(row, "taskId"), s(TASK), "{ctx}: swap audit task");
        assert_eq!(
            field(row, "newWorker"),
            s(&assignee),
            "{ctx}: swap audit worker"
        );
        assert_ne!(
            field(row, "oldWorker"),
            s(&assignee),
            "{ctx}: swap audit moves the task"
        );
    }
    if step.decision == Decision::Capacity {
        let notices: Vec<StoredRecord> = fx
            .ports
            .store
            .list("messages", &|_| true)
            .expect("messages")
            .into_iter()
            .filter(|message| !before.contains(&message.id))
            .collect();
        assert_eq!(
            message_reason(&notices[0]).as_deref(),
            Some("capacity_unavailable"),
            "{ctx}: capacity notice names its reason"
        );
        assert_eq!(
            field(&current, "reworkWorkerSwapUnavailable"),
            JsonValue::Bool(true),
            "{ctx}: capacity step flags the swap gap"
        );
    }
    if step.decision == Decision::Swap {
        let from = match field(&current, "reworkWorkerSwappedFrom") {
            JsonValue::String(from) => from,
            other => panic!("{ctx}: swap names no previous worker: {other:?}"),
        };
        assert_ne!(from, assignee, "{ctx}: swap must move the task");
        assert_eq!(
            number(ctx, &field(&current, "reworkWorkerSwapRound")),
            number(ctx, &field(&current, "reworkRound")),
            "{ctx}: swap round is the global round"
        );
    }
    assert_eq!(
        field(&current, "state"),
        s(step.task_state),
        "{ctx}: task state"
    );
    assert_eq!(
        number(ctx, &field(&current, "reworkRound")),
        step.task_round,
        "{ctx}: task round"
    );
    assert_eq!(
        field(&current, "reworkLimitReached") == JsonValue::Bool(true),
        step.task_flag,
        "{ctx}: task flag"
    );
    assert_eq!(assignee, step.task_assignee, "{ctx}: task assignee");
    let loop_record = loop_row(fx);
    assert_eq!(
        field(&loop_record, "status"),
        s(step.loop_status),
        "{ctx}: loop status"
    );
    assert_eq!(
        number(ctx, &field(&loop_record, "charged")),
        step.loop_charged,
        "{ctx}: loop charged"
    );
    assert_eq!(
        number(ctx, &field(&loop_record, "base_round")),
        step.loop_base,
        "{ctx}: loop base"
    );
    match step.takeover {
        Some(reviewer) => match field(&loop_record, "takeover") {
            JsonValue::Object(pair) => assert_eq!(
                pair.get("reviewer"),
                Some(&s(reviewer)),
                "{ctx}: takeover reviewer"
            ),
            other => panic!("{ctx}: takeover pair must be stored, got {other:?}"),
        },
        None => assert!(
            matches!(field(&loop_record, "takeover"), JsonValue::Null),
            "{ctx}: no takeover pair may be stored, got {:?}",
            field(&loop_record, "takeover")
        ),
    }
    // An admitted ask shows the number in this cycle, never the global
    // next to the per-cycle limit (no "4 of 3").
    if matches!(step.decision, Decision::Ask | Decision::Swap) {
        let task_round = number(ctx, &field(&current, "reworkRound"));
        let loop_base = number(ctx, &field(&loop_record, "base_round"));
        let cycle = task_round.saturating_sub(loop_base);
        let limit = u64::from(configured_max_rework_rounds(&policy_of(fx)));
        let asks: Vec<StoredRecord> = fx
            .ports
            .store
            .list("messages", &|_| true)
            .expect("messages")
            .into_iter()
            .filter(|message| !before.contains(&message.id))
            .filter(|message| message_kind(message) == "rework_request")
            .collect();
        assert_eq!(asks.len(), 1, "{ctx}: one rework ask");
        let text = match asks[0].fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => text.clone(),
                other => panic!("{ctx}: ask has no text: {other:?}"),
            },
            other => panic!("{ctx}: ask has no body: {other:?}"),
        };
        assert!(
            text.contains(&format!("round {cycle}/{limit}")),
            "{ctx}: ask shows the cycle round, got: {text}"
        );
        if task_round != cycle {
            assert!(
                !text.contains(&format!("round {task_round}/{limit}")),
                "{ctx}: ask must not show the global as the round, got: {text}"
            );
        }
    }
    assert_owned(fx, ctx);
    if let Some(expected) = step.check.clone() {
        check_step(fx, ctx, expected);
    }
}

fn drive_row(row: &Row) {
    if let Ok(only) = std::env::var("REWORK_ROW")
        && row.name != only
    {
        return;
    }
    // The rounds are about the requested reviewer: the project allows the
    // same vendor.
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    if let Some(limit) = row.limit {
        fx.ports
            .store
            .update("projects", PROJECT, None, &mut |project| {
                project.fields.insert(
                    "policy".into(),
                    obj(vec![(
                        "review",
                        obj(vec![
                            ("diversity", s("off")),
                            (
                                "max_rework_rounds",
                                JsonValue::Number(JsonNumber::Unsigned(limit)),
                            ),
                        ]),
                    )]),
                );
                Ok(Some(project.clone()))
            })
            .expect("policy");
    }
    for worker in row.workers.iter().skip(1) {
        let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
        if let JsonValue::Object(fields) = &mut extra {
            fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
        }
        fx.ports.store.seed("agents", worker, extra);
    }
    let mut revision = 1;
    for (index, step) in row.steps.iter().enumerate() {
        let ctx = format!("row {} step {} ({})", row.name, index + 1, step.verdict);
        drive_step(&fx, &ctx, revision, step);
        revision += 1;
    }
    if row.assign_refused_at_end {
        report_again(&fx, revision, "rework content terminal");
        let error = assign(&fx, LEAD, "rev-x", false).expect_err("assign must be refused");
        assert_eq!(
            reason(&error),
            "review_loop_needs_owner",
            "row {}: terminal assign refusal",
            row.name
        );
    }
}

#[test]
fn rework_rounds_one_budget_per_cycle() {
    for row in rows() {
        drive_row(&row);
    }
}

/// Commit a required-check return the way the production return does: the
/// same round from what failed, the real staged loop update, and the task
/// move (or flag when limited). Returns the decided round.
fn commit_check_return(fx: &Fixture, revision: u64, check_name: &str) -> ReworkRound {
    let policy = policy_of(fx);
    let limit = configured_max_rework_rounds(&policy);
    let round = ReworkRound::for_fail(
        &fx.ports.store,
        TASK,
        Failure::Check {
            report_revision: revision,
            check_name,
            run_id: None,
        },
        limit,
    )
    .expect("round");
    let staged = stage_check_return(&fx.ports.store, TASK, &round).expect("stage");
    let AuditedChange::Replace { record, .. } = staged else {
        panic!("staging must replace the loop row");
    };
    let loop_fields = record.fields.clone();
    let limited = round.is_limited();
    let global = round.global();
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            if limited {
                row.fields
                    .insert("reworkLimitReached".into(), JsonValue::Bool(true));
            } else {
                row.fields.insert("state".into(), s("IN_PROGRESS"));
                row.fields.insert(
                    "reworkRound".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::from(global))),
                );
            }
            Ok(Some(row.clone()))
        })
        .expect("task");
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields = loop_fields.clone();
            Ok(Some(row.clone()))
        })
        .expect("loop");
    round
}

#[test]
fn rework_rounds_check_return_reopens_a_passed_loop() {
    // FAIL, FAIL, PASS, then a required
    // check fails on changed work. A new cycle opens at the task's round
    // with the old fields cleared, by the same clear as the review path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |project| {
            project.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![(
                        "max_rework_rounds",
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    )]),
                )]),
            );
            Ok(Some(project.clone()))
        })
        .expect("policy");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "broken").expect("fail");
    assert_eq!(field(&task(&fx), "reworkRound"), number_value(1));
    report_again(&fx, 2, "reworked");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned2");
    verdict(&fx, &assigned_to(&assigned), "PASS", "good").expect("pass");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
    report_again(&fx, 3, "changed more");
    let round = commit_check_return(&fx, 3, "lint");
    assert!(!round.is_limited(), "the new cycle admits its first rework");
    assert_eq!(
        (round.global(), round.cycle_base(), round.cycle()),
        (2, 1, 1)
    );
    let current = task(&fx);
    assert_eq!(field(&current, "state"), s("IN_PROGRESS"));
    assert_eq!(number("ctx", &field(&current, "reworkRound")), 2);
    let loop_after = loop_row(&fx);
    assert_eq!(field(&loop_after, "status"), s("open"));
    assert_eq!(number("ctx", &field(&loop_after, "base_round")), 1);
    assert_eq!(number("ctx", &field(&loop_after, "charged")), 1);
    assert_eq!(
        field(&loop_after, "verdicts"),
        obj(Vec::new()),
        "old verdicts are cleared"
    );
    assert_eq!(
        field(&loop_after, "dispatches"),
        obj(Vec::new()),
        "old dispatches are cleared"
    );
}

#[test]
fn rework_rounds_limited_check_return_charges_nothing() {
    // P2 with a real committed return: at limit 1 after one repair, a
    // failing check keeps the task at 1 and the loop at charged 1.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |project| {
            project.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![(
                        "max_rework_rounds",
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    )]),
                )]),
            );
            Ok(Some(project.clone()))
        })
        .expect("policy");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "broken").expect("fail");
    report_again(&fx, 2, "reworked");
    let round = commit_check_return(&fx, 2, "lint");
    assert!(round.is_limited());
    assert_eq!((round.global(), round.cycle()), (1, 1));
    let current = task(&fx);
    assert_eq!(field(&current, "reworkLimitReached"), JsonValue::Bool(true));
    assert_eq!(number("ctx", &field(&current, "reworkRound")), 1);
    let loop_after = loop_row(&fx);
    assert_eq!(field(&loop_after, "status"), s("needs_owner"));
    assert_eq!(number("ctx", &field(&loop_after, "charged")), 1);
}

/// Every rework request the loop sends, oldest first.
fn rework_requests(fx: &Fixture) -> Vec<StoredRecord> {
    let mut requests: Vec<StoredRecord> = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .filter(|message| message_kind(message) == "rework_request")
        .collect();
    requests.sort_by_key(|message| message.id.clone());
    requests
}

fn request_key_of(message: &StoredRecord) -> String {
    // The store id of a sent request is the stable id of its idempotency
    // key, so distinct ids mean distinct keys and one shared id means one
    // send for however many times the verdict was recorded.
    message.id.clone()
}

/// A hand-over through the real hand-over command path: `task.delegate` on a
/// lifecycle over this fixture's stores. The task round and the loop's cycle
/// base move together in one store command, so the rework limit counts from
/// the last hand-over. Both hand-overs in the key and limit scenario below go
/// through this function, so a state the real hand-over leaves behind (a
/// shared request key, a wrong base) would fail the scenario instead of being
/// mirrored away.
fn handover(fx: &Fixture, worker: &str) {
    let state: Arc<dyn StatePorts> = fx.ports.clone();
    let delegates: Arc<dyn wefton_feature_ports::agents::AgentService> =
        Arc::new(crate::r13b_agents::FakeAgents {
            agents: BTreeMap::new(),
            leader: Some("lead".to_string()),
            members: BTreeMap::from([(
                PROJECT.to_string(),
                vec![
                    "worker".to_string(),
                    "worker2".to_string(),
                    worker.to_string(),
                ],
            )]),
        });
    let graph = wefton_feature_ports::compose::service_graph(1).expect("graph");
    let review: Arc<dyn wefton_feature_ports::review::ReviewService> =
        Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state,
        delegates,
        review,
        Arc::new(FakeClock),
    );
    wefton_messages::task_lifecycle::delegate_task(&tasks, TASK, LEAD, worker, None)
        .expect("handover");
}

#[test]
fn rework_rounds_old_reset_with_kept_history_sends_two_keyed_requests() {
    // Base 0 with kept history and a round reset by an older program (round
    // moved, loop kept): the next two FAILs each send their own request with
    // their own key instead of sharing one counter key.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "old broken").expect("fail");
    let first_key = request_key_of(&rework_requests(&fx)[0]);
    // The older program resets only the task round.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            );
            Ok(Some(row.clone()))
        })
        .expect("old reset");
    report_again(&fx, 2, "reworked");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "broken again").expect("fail2");
    assert_eq!(field(&task(&fx), "state"), s("IN_PROGRESS"));
    assert_eq!(number("ctx", &field(&task(&fx), "reworkRound")), 1);
    report_again(&fx, 3, "reworked again");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned3");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "still broken").expect("fail3");
    assert_eq!(number("ctx", &field(&task(&fx), "reworkRound")), 2);
    let requests = rework_requests(&fx);
    assert_eq!(requests.len(), 3, "each verdict sends its own request");
    let mut keys: Vec<String> = requests.iter().map(request_key_of).collect();
    keys.sort();
    keys.dedup();
    assert_eq!(
        keys.len(),
        3,
        "no two requests share a key, not even {first_key}"
    );
}

#[test]
fn rework_rounds_same_review_recorded_twice_sends_once() {
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    assert_eq!(rework_requests(&fx).len(), 1);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("replay");
    let requests = rework_requests(&fx);
    assert_eq!(requests.len(), 1, "the same verdict sends once");
    assert_eq!(number("ctx", &field(&task(&fx), "reworkRound")), 1);
}

#[test]
fn rework_rounds_resend_after_a_stop_sends_once() {
    // Limit 0: the leader notice send fails after the verdict is recorded —
    // a stop between the record and the send. Recording the same verdict
    // after the start sends exactly one notice, on the same key.
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |project| {
            project.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![
                        ("diversity", s("off")),
                        (
                            "max_rework_rounds",
                            JsonValue::Number(JsonNumber::Unsigned(0)),
                        ),
                    ]),
                )]),
            );
            Ok(Some(project.clone()))
        })
        .expect("policy");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    // Sends so far: the review request, during assign. The next send is
    // the verdict's own notice or request, and that is the stop under
    // test.
    fx.messages
        .fail_at_send
        .store(2, std::sync::atomic::Ordering::SeqCst);
    let stopped = verdict(&fx, &reviewer, "FAIL", "broken").expect_err("send stops");
    assert_eq!(
        stopped.code,
        wefton_foundation::core_error::ErrorCode::IoError
    );
    assert!(
        fx.ports
            .store
            .list("messages", &|_| true)
            .expect("messages")
            .iter()
            .all(|message| message_kind(message) != "rework_limit"),
        "the stop leaves no notice behind"
    );
    assert_eq!(
        (
            field(&task(&fx), "reworkLimitReached"),
            field(&task(&fx), "reviews"),
        ),
        (JsonValue::Null, JsonValue::Null),
        "nothing is recorded without its notice"
    );
    fx.messages
        .fail_at_send
        .store(0, std::sync::atomic::Ordering::SeqCst);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("retry");
    let limits: Vec<StoredRecord> = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .filter(|message| message_kind(message) == "rework_limit")
        .collect();
    assert_eq!(limits.len(), 1, "one notice after the start");
}

#[test]
fn rework_rounds_resend_request_after_a_stop_sends_once() {
    // Below the limit: the rework request send fails after the verdict is
    // recorded — a stop between the record and the send. Recording the same
    // verdict after the start sends exactly one request, on the same key.
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    // Sends so far: the review request, during assign. The next send is
    // the verdict's own notice or request, and that is the stop under
    // test.
    fx.messages
        .fail_at_send
        .store(2, std::sync::atomic::Ordering::SeqCst);
    let stopped = verdict(&fx, &reviewer, "FAIL", "broken").expect_err("send stops");
    assert_eq!(
        stopped.code,
        wefton_foundation::core_error::ErrorCode::IoError
    );
    assert!(
        rework_requests(&fx).is_empty(),
        "the stop leaves no request behind"
    );
    assert_eq!(
        (
            field(&task(&fx), "reworkRound"),
            field(&task(&fx), "reviews"),
        ),
        (JsonValue::Null, JsonValue::Null),
        "nothing is recorded without its request"
    );
    fx.messages
        .fail_at_send
        .store(0, std::sync::atomic::Ordering::SeqCst);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("retry");
    let requests = rework_requests(&fx);
    assert_eq!(requests.len(), 1, "one request after the start");
    assert_eq!(number("ctx", &field(&task(&fx), "reworkRound")), 1);
    assert_eq!(number("ctx", &field(&loop_row(&fx), "charged")), 1);
    // The resent request carries the DECIDED round, not one counted anew
    // from the advanced counters (which would say 2). Red with the resend
    // removed, green with it.
    let body = field(&requests[0], "body");
    let JsonValue::Object(body) = &body else {
        panic!("request has a body");
    };
    assert_eq!(
        number("ctx", body.get("round").unwrap_or(&JsonValue::Null)),
        1,
        "the resent request carries the decided round 1"
    );
    // The guard-out value, decided the way a recompute would from the same
    // stored counters: it must differ, proving this assertion goes red with
    // the resend removed.
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    let limit = configured_max_rework_rounds(&policy_of(&fx));
    let recomputed = ReworkRound::for_fail(
        &fx.ports.store,
        TASK,
        Failure::Review {
            review_id: &review_id,
        },
        limit,
    )
    .expect("recompute");
    assert_eq!(
        recomputed.cycle(),
        2,
        "a recompute from the advanced counters would resend round 2"
    );
}

#[test]
fn rework_rounds_second_handover_restarts_the_limit_with_new_keys() {
    // Two hand-overs one after the other through the real `task.delegate`
    // path: each restarts the cycle, so the limit counts from the last one,
    // and each FAIL carries its own key.
    let fx = fixture(
        None,
        &[
            ("rev-x", "openai"),
            ("rev-y", "anthropic"),
            ("rev-z", "openai"),
        ],
    );
    for extra_id in ["worker2", "worker3"] {
        let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
        if let JsonValue::Object(fields) = &mut extra {
            fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
        }
        fx.ports.store.seed("agents", extra_id, extra);
    }
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "broken").expect("fail");
    let first_key = request_key_of(&rework_requests(&fx)[0]);
    handover(&fx, "worker2");
    // Only the real delegate moves the task back to ASSIGNED with the new
    // worker; a direct record edit would leave the FAIL state behind.
    assert_eq!(field(&task(&fx), "state"), s("ASSIGNED"));
    assert_eq!(field(&task(&fx), "assignee"), s("worker2"));
    report_again(&fx, 2, "reworked");
    let assigned = assign(&fx, LEAD, "rev-y", false).expect("assigned2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "broken again").expect("fail2");
    let requests = rework_requests(&fx);
    assert_eq!(requests.len(), 2);
    let second_key = requests
        .iter()
        .map(request_key_of)
        .find(|key| key != &first_key)
        .expect("the second verdict sends on its own key");
    assert_eq!(number("ctx", &field(&task(&fx), "reworkRound")), 1);
    assert_eq!(number("ctx", &field(&loop_row(&fx), "base_round")), 0);
    assert_eq!(number("ctx", &field(&loop_row(&fx), "charged")), 1);
    handover(&fx, "worker3");
    assert_eq!(field(&task(&fx), "state"), s("ASSIGNED"));
    assert_eq!(field(&task(&fx), "assignee"), s("worker3"));
    report_again(&fx, 3, "reworked again");
    let assigned = assign(&fx, LEAD, "rev-z", false).expect("assigned3");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "still broken").expect("fail3");
    let requests = rework_requests(&fx);
    assert_eq!(requests.len(), 3);
    let _third_key = requests
        .iter()
        .map(request_key_of)
        .find(|key| key != &first_key && key != &second_key)
        .expect("the third verdict sends on its own key");
    // The limit counts from the last hand-over, not cumulatively.
    assert_eq!(number("ctx", &field(&task(&fx), "reworkRound")), 1);
    assert_eq!(number("ctx", &field(&loop_row(&fx), "base_round")), 0);
    assert_eq!(number("ctx", &field(&loop_row(&fx), "charged")), 1);
}

fn number_value(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

/// A replay of a verdict through the real record path with its original
/// review request, the way the CLI replays one (`review record --request`).
fn verdict_for_request(
    fx: &Fixture,
    reviewer: &str,
    verdict: &str,
    summary: &str,
    request: &str,
) -> Result<JsonValue, WeftonError> {
    wefton_feature_ports::review::ReviewService::record_review(
        &fx.coordinator,
        TASK,
        &format!("agent:{reviewer}"),
        reviewer,
        verdict,
        Some(summary),
        Some(request),
    )
}

fn review_request_of(assigned: &AssignOutcome) -> String {
    assigned
        .review_request
        .as_ref()
        .expect("review request")
        .message_id
        .clone()
}

/// Whole-store bytes: every row id, version, and fields, sorted. Any write
/// changes it — an insert, a delete, or a replace, even one that keeps the
/// content, because a replace bumps the version.
fn snapshot_store(fx: &Fixture) -> String {
    let rows = fx.ports.store.rows.lock().expect("rows");
    let mut out: Vec<String> = rows
        .iter()
        .map(|((collection, id), row)| {
            format!("{collection}\0{id}\0{}\0{:?}", row.version, row.fields)
        })
        .collect();
    out.sort();
    out.join("\n")
}

#[test]
fn rework_rounds_replay_of_pass_writes_nothing() {
    // A PASS replayed after its loop lost the verdict (a stop between the
    // review record and the loop sync): the retry must not resurrect any
    // write — a PASS has no send to resume. Part and scoped PASS replays
    // are covered at the wefton level (wf_int_invariants store compares).
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "PASS", "good").expect("pass");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
    // Plant the lost sync: the loop no longer holds this verdict.
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "PASS", "good", &request).expect("replay");
    assert_eq!(
        before,
        snapshot_store(&fx),
        "a replayed PASS writes nothing"
    );
}

#[test]
fn rework_rounds_fail_replay_after_report_writes_nothing() {
    // FAIL recorded, then lost to a stop (neither the request nor the sync
    // landed); the worker reports the same revision, so the replay is NOT
    // stale — it reaches the awaits guard, which closes it because the task
    // no longer waits for that rework. Red with the guard removed (the replay
    // would resend and resync), green with it. The stale refusal for a new
    // revision is covered by the request-stale tests.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let sent = rework_requests(&fx);
    assert_eq!(sent.len(), 1);
    // Plant the stop: the send and the sync never landed.
    fx.ports
        .store
        .delete("messages", &sent[0].id, None)
        .expect("plant lost send");
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    // The worker reports the same revision: settled, but the old request is
    // still the current binding, so the replay reaches the guard.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("REPORTED"));
            Ok(Some(row.clone()))
        })
        .expect("report");
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay closes");
    assert_eq!(
        before,
        snapshot_store(&fx),
        "a FAIL replayed after its rework was reported writes nothing"
    );
    assert!(
        rework_requests(&fx).is_empty(),
        "no late rework is sent after a report"
    );
}

#[test]
fn rework_rounds_fail_replay_after_handover_writes_nothing() {
    // FAIL recorded but its send never went out (the request row is removed:
    // a stop between the record and the send), then a real hand-over resets
    // the loop; replaying the FAIL writes nothing — neither a late send nor
    // a late sync: the new cycle waits for no old rework.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut extra {
        fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
    }
    fx.ports.store.seed("agents", "worker2", extra);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let sent = rework_requests(&fx);
    assert_eq!(sent.len(), 1);
    // Plant the lost send: the request never went out.
    fx.ports
        .store
        .delete("messages", &sent[0].id, None)
        .expect("plant lost send");
    handover(&fx, "worker2");
    assert_eq!(field(&task(&fx), "state"), s("ASSIGNED"));
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    assert_eq!(
        before,
        snapshot_store(&fx),
        "a FAIL replayed after a hand-over writes nothing"
    );
    assert!(
        rework_requests(&fx).is_empty(),
        "no late rework is sent after a hand-over"
    );
}

fn messages_of_kind(fx: &Fixture, kind: &str) -> Vec<StoredRecord> {
    let mut out: Vec<StoredRecord> = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .filter(|message| message_kind(message) == kind)
        .collect();
    out.sort_by_key(|message| message.id.clone());
    out
}

#[test]
fn rework_rounds_swap_fail_replay_sends_nothing_again() {
    // A FAIL swaps the worker; replaying it resends the ORIGINAL
    // admitted decision — the already-sent request and swap, both deduped —
    // never a limit notice recomputed from the advanced round.
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut extra {
        fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
    }
    fx.ports.store.seed("agents", "worker2", extra);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "broken").expect("fail1");
    report_again(&fx, 2, "reworked");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "broken again").expect("fail2");
    report_again(&fx, 3, "reworked again");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned3");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "still broken").expect("fail3");
    assert_eq!(field(&task(&fx), "assignee"), s("worker2"), "round 3 swaps");
    assert_eq!(rework_requests(&fx).len(), 3);
    assert_eq!(messages_of_kind(&fx, "worker_swap").len(), 1);
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "still broken", &request).expect("replay");
    assert_eq!(
        before,
        snapshot_store(&fx),
        "a swapped FAIL replay sends nothing again"
    );
    assert_eq!(rework_requests(&fx).len(), 3, "no second request");
    assert_eq!(
        messages_of_kind(&fx, "worker_swap").len(),
        1,
        "no second swap"
    );
    assert!(
        messages_of_kind(&fx, "rework_limit").is_empty(),
        "no limit notice for the admitted round"
    );
}

/// Plant a leftover in the loop row exactly as the record path writes it: a
/// `syncPending` marker with its record (kind, verdict, cycle, seat, owner
/// epoch, decided round and base).
#[allow(clippy::too_many_arguments)]
fn plant_leftover(
    fx: &Fixture,
    review_id: &str,
    kind: &str,
    cycle: u64,
    seat: &str,
    owner_epoch: u64,
    round: u64,
    base: u64,
) {
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            // The synced rows stay: a finish over them is idempotent and
            // diverges nothing. Tests that pin "no late sync" clear the
            // verdicts themselves after planting.
            row.fields.insert("syncPending".into(), s(review_id));
            row.fields.insert(
                "pendingLeftover".into(),
                obj(vec![
                    ("kind", s(kind)),
                    ("reviewId", s(review_id)),
                    ("cycle", number_value(cycle)),
                    ("seat", s(seat)),
                    ("ownerEpoch", number_value(owner_epoch)),
                    ("round", number_value(round)),
                    ("base", number_value(base)),
                ]),
            );
            Ok(Some(row.clone()))
        })
        .expect("plant leftover");
}

/// The task's first recorded review entry.
fn first_review(task: &StoredRecord) -> JsonValue {
    match field(task, "reviews") {
        JsonValue::Array(reviews) => reviews.first().cloned().unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    }
}

/// True when the loop row recorded this review id in any verdict entry.
fn loop_has_review(fx: &Fixture, review_id: &str) -> bool {
    match field(&loop_row(fx), "verdicts") {
        JsonValue::Object(verdicts) => verdicts.values().any(|entry| match entry {
            JsonValue::Object(map) => {
                map.get("review_id") == Some(&JsonValue::String(review_id.to_string()))
            }
            _ => false,
        }),
        _ => false,
    }
}

/// The cycle round a rework request body carries.
fn request_round(message: &StoredRecord) -> JsonValue {
    match field(message, "body") {
        JsonValue::Object(body) => body.get("round").cloned().unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    }
}

/// The restart sentences the loop wrote to the leader.
fn restart_notices(fx: &Fixture) -> Vec<StoredRecord> {
    fx.ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .filter(|m| match field(m, "body") {
            JsonValue::Object(body) => {
                body.get("reason") == Some(&s("loop_restarted")) && match body.get("text") {
                    Some(JsonValue::String(text)) => text.contains(
                        "this task's review loop began before the present version; it starts again",
                    ),
                    _ => false,
                }
            }
            _ => false,
        })
        .collect()
}

/// A dead leftover's replay closes it and writes nothing else: no late send,
/// no late sync, no restart. The task row, every message, and the audit trail
/// are byte-identical; only the loop row drops the marker, its record, and
/// the recovery counters.
fn assert_closed_only(fx: &Fixture, before: &str, ctx: &str) {
    let after = snapshot_store(fx);
    let mut before_rows: Vec<&str> = before.lines().collect();
    let mut after_rows: Vec<&str> = after.lines().collect();
    before_rows.sort_unstable();
    after_rows.sort_unstable();
    let loop_prefix = format!("review_fix_loops\0{TASK}\0");
    let mut before_rest: Vec<&&str> = before_rows
        .iter()
        .filter(|line| !line.starts_with(&loop_prefix))
        .collect();
    let mut after_rest: Vec<&&str> = after_rows
        .iter()
        .filter(|line| !line.starts_with(&loop_prefix))
        .collect();
    before_rest.sort_unstable();
    after_rest.sort_unstable();
    assert_eq!(before_rest, after_rest, "{ctx}: only the loop row changes");
    let loop_row = loop_row(fx);
    assert_eq!(
        field(&loop_row, "syncPending"),
        JsonValue::Null,
        "{ctx}: the marker is gone"
    );
    assert_eq!(
        field(&loop_row, "pendingLeftover"),
        JsonValue::Null,
        "{ctx}: the record is gone"
    );
    assert_eq!(
        field(&loop_row, "verdicts"),
        obj(vec![]),
        "{ctx}: no late sync"
    );
    assert!(
        restart_notices(fx).is_empty(),
        "{ctx}: a close is not a restart"
    );
}

#[test]
fn brk_pending_replay_after_handover_writes_nothing() {
    // A current-form leftover for the old FAIL planted after the hand-over:
    // replaying it must close the marker without finishing the old sync into
    // the new cycle. The plant is after the hand-over (which clears markers
    // itself), so this pins the wanted guard, not the clearing: with the
    // guard removed the replay syncs and the verdicts assertion is red.
    // Through the real record path (`review record --request`).
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut extra {
        fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
    }
    fx.ports.store.seed("agents", "worker2", extra);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    handover(&fx, "worker2");
    assert_eq!(field(&task(&fx), "state"), s("ASSIGNED"));
    assert_eq!(
        field(&loop_row(&fx), "syncPending"),
        JsonValue::Null,
        "the hand-over clears markers itself"
    );
    plant_leftover(&fx, &review_id, "fail", 1, "worker", 0, 1, 0);
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    assert_closed_only(&fx, &before, "handover");
    assert_eq!(
        rework_requests(&fx).len(),
        1,
        "no late rework is sent after a hand-over"
    );
}

#[test]
fn brk_pending_replay_after_promotion_writes_nothing() {
    // Same class as handover on a DONE task, with a bare marker from before
    // the leftover record existed: a closed task never restarts, so the
    // replay closes the dead marker and writes nothing else. Through the
    // real record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            row.fields.insert("syncPending".into(), s(&review_id));
            Ok(Some(row.clone()))
        })
        .expect("plant pending");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("DONE"));
            Ok(Some(row.clone()))
        })
        .expect("promote");
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    assert_closed_only(&fx, &before, "promotion");
}

#[test]
fn r3_legacy_request_row_is_ignored_and_the_verdict_sends_its_own() {
    // A pre-upgrade request row is an orphan: no lookup reads it. A verdict
    // recorded and replayed with one sitting in the store sends its own
    // verdict-keyed request instead of reusing it. Through the real record
    // path. (With the lookup erroneously re-added this test is red: it finds
    // the orphan and sends nothing of its own. See the guard-out log.)
    let legacy_key = legacy_request_key(TASK, 0, 1);
    assert_eq!(
        legacy_key, "review-rework:0a92363cf4c158d751ffe18f0775980424209a8afb3862c7",
        "the orphan key is exactly what the old code wrote"
    );
    let legacy_id = brk2_msg_id(&legacy_key);
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let sent = rework_requests(&fx);
    assert_eq!(sent.len(), 1);
    let fields = JsonValue::Object(sent[0].fields.clone());
    fx.ports.store.seed("messages", &legacy_id, fields);
    assert_eq!(
        rework_requests(&fx).len(),
        2,
        "orphan seeded next to the real one"
    );
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    // The replay finds its own sent request and sends nothing again; the
    // orphan never counts as any verdict's request. Drop the real one and
    // the replay sends its own anew rather than adopting the orphan.
    assert_eq!(rework_requests(&fx).len(), 2, "no third request");
    fx.ports
        .store
        .delete("messages", &sent[0].id, None)
        .expect("drop own");
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    let again = rework_requests(&fx);
    assert_eq!(again.len(), 2, "own request re-sent, orphan untouched");
    assert!(
        again.iter().any(|m| m.id == sent[0].id),
        "the verdict's own request id is back"
    );
}

#[test]
fn r3_dead_fail_leftover_closed_next_assign_works() {
    // A current-form leftover whose rework settled (reported without the
    // limit flag): the replay closes it so that nothing remembers it — the
    // next assign for the same report works, and the remedy replay stays a
    // clean no-op afterwards. Through the real record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    plant_leftover(&fx, &review_id, "fail", 1, "worker", 0, 1, 0);
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("REPORTED"));
            Ok(Some(row.clone()))
        })
        .expect("settle");
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("remedy closes");
    assert_closed_only(&fx, &before, "dead fail");
    let closed = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("remedy again");
    assert_eq!(
        closed,
        snapshot_store(&fx),
        "a closed leftover stays closed: the remedy writes nothing"
    );
    let next = assign(&fx, LEAD, "rev-y", false);
    assert!(
        next.is_ok(),
        "the next assign for the same report works, got {next:?}"
    );
}

#[test]
fn r3_bare_marker_is_finished_without_a_restart() {
    // A marker from before the leftover record existed names its verdict,
    // and that is on record: the loop takes it in, nothing is sent again.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = brk2_last_rework(&fx);
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            row.fields.insert("dispatches".into(), obj(vec![]));
            row.fields.insert("charged".into(), number_value(0));
            row.fields.insert("next_round".into(), JsonValue::Null);
            row.fields.insert("syncPending".into(), s(&review_id));
            Ok(Some(row.clone()))
        })
        .expect("plant bare marker");
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    assert!(restart_notices(&fx).is_empty());
    assert_eq!(rework_requests(&fx).len(), 1);
    assert!(loop_has_review(&fx, &review_id));
    assert_eq!(field(&loop_row(&fx), "charged"), number_value(1));
    assert_eq!(field(&loop_row(&fx), "syncPending"), JsonValue::Null);
}

#[test]
fn r3_undecided_rework_restart_pins_artifacts() {
    // A recorded rework without its decided round, base, and seat also
    // restarts (brk2_old_row pins the resent round; this pins the restart
    // itself: one sentence, one audit line, new cycle). Through the real
    // record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.remove("lastReworkRound");
            row.fields.remove("lastReworkBase");
            row.fields.remove("lastReworkSeat");
            Ok(Some(row.clone()))
        })
        .expect("drop decided");
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    assert_eq!(restart_notices(&fx).len(), 1, "one sentence to the leader");
    assert!(
        audits(&fx)
            .iter()
            .any(|(action, _)| action == "review.loop_restarted"),
        "one audit line for the restart"
    );
    assert_eq!(
        field(&task(&fx), "lastReworkRound"),
        number_value(1),
        "the decision is stored fresh"
    );
    assert_eq!(field(&task(&fx), "lastReworkBase"), number_value(0));
    assert_eq!(
        rework_requests(&fx).len(),
        1,
        "the sent request is reused, not doubled"
    );
}

#[test]
fn r3_swap_marker_without_verdict_restarts_without_reswapping() {
    // A swap marker from before markers named their verdict restarts the
    // loop; the fresh decision is cycle round 1, so the replay asks the
    // current seat and never swaps again. Through the real record path.
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut extra {
        fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
    }
    fx.ports.store.seed("agents", "worker2", extra);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "one").expect("f1");
    report_again(&fx, 2, "rework content one");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "two").expect("f2");
    report_again(&fx, 3, "rework content two");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "three").expect("f3 swaps");
    assert_eq!(field(&task(&fx), "assignee"), s("worker2"));
    assert_eq!(rework_requests(&fx).len(), 3);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            assert!(row.fields.contains_key("reworkWorkerSwappedFrom"));
            row.fields.remove("reworkWorkerSwapReviewId");
            Ok(Some(row.clone()))
        })
        .expect("drop marker verdict");
    verdict_for_request(&fx, &reviewer, "FAIL", "three", &request).expect("replay");
    assert_eq!(restart_notices(&fx).len(), 1, "one sentence to the leader");
    assert_eq!(
        field(&task(&fx), "assignee"),
        s("worker2"),
        "the swapped seat is kept, never swapped back"
    );
    assert_eq!(
        field(&task(&fx), "reworkWorkerSwappedFrom"),
        JsonValue::Null,
        "the old marker is gone with the old cycle"
    );
    assert_eq!(
        rework_requests(&fx).len(),
        3,
        "no new request and no second swap"
    );
}

#[test]
fn r3_restart_at_limit_zero_tells_the_leader_once() {
    // At a zero budget the fresh decision after a restart is limited, so the
    // replay routes the limit notice (once) instead of asking. Through the
    // real record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |project| {
            project.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![
                        ("diversity", s("off")),
                        ("max_rework_rounds", number_value(0)),
                    ]),
                )]),
            );
            Ok(Some(project.clone()))
        })
        .expect("policy");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("limited fail");
    assert_eq!(
        field(&task(&fx), "reworkLimitReached"),
        JsonValue::Bool(true)
    );
    let notices = messages_of_kind(&fx, "rework_limit");
    assert_eq!(notices.len(), 1);
    fx.ports
        .store
        .delete("messages", &notices[0].id, None)
        .expect("drop notice");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.remove("lastReworkRound");
            row.fields.remove("lastReworkBase");
            row.fields.remove("lastReworkSeat");
            Ok(Some(row.clone()))
        })
        .expect("drop decided");
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    assert_eq!(restart_notices(&fx).len(), 1, "one sentence to the leader");
    assert_eq!(
        field(&task(&fx), "reworkLimitReached"),
        JsonValue::Bool(true)
    );
    assert_eq!(
        messages_of_kind(&fx, "rework_limit").len(),
        1,
        "the limit notice is routed once, not doubled and not asked"
    );
    assert!(
        rework_requests(&fx).is_empty(),
        "no rework is asked at the limit"
    );
}

#[test]
fn r3_interrupted_pass_is_finished_on_replay() {
    // A PASS verdict's leftover survives a stop between the record and the
    // sync, and the replay finishes it: the loop passes, the marker clears,
    // and nothing is sent. Through the real record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "PASS", "good").expect("pass");
    let review_id = match &first_review(&task(&fx)) {
        JsonValue::Object(review) => match review.get("id") {
            Some(JsonValue::String(id)) => id.clone(),
            other => panic!("no review id: {other:?}"),
        },
        other => panic!("no review: {other:?}"),
    };
    assert_eq!(
        field(&loop_row(&fx), "syncPending"),
        JsonValue::Null,
        "the full run clears its leftover"
    );
    plant_leftover(&fx, &review_id, "pass", 0, "worker", 0, 0, 0);
    let messages_before = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .len();
    let task_before = format!("{:?}", task(&fx).fields);
    verdict_for_request(&fx, &reviewer, "PASS", "good", &request).expect("replay");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
    assert!(loop_has_review(&fx, &review_id), "the PASS syncs");
    assert_eq!(
        field(&loop_row(&fx), "syncPending"),
        JsonValue::Null,
        "the finished leftover clears"
    );
    assert_eq!(
        fx.ports
            .store
            .list("messages", &|_| true)
            .expect("messages")
            .len(),
        messages_before,
        "a PASS sends nothing while finishing"
    );
    assert_eq!(
        format!("{:?}", task(&fx).fields),
        task_before,
        "finishing a PASS touches no task row"
    );
}

#[test]
fn r3_pass_leftover_with_stale_seat_is_closed() {
    // A PASS leftover that names the seat from before a hand-over is dead
    // even though its report is still newest: the seat check closes it, so
    // no old PASS syncs into a new cycle. Through the real record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut extra {
        fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
    }
    fx.ports.store.seed("agents", "worker2", extra);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "PASS", "good").expect("pass");
    let review_id = match &first_review(&task(&fx)) {
        JsonValue::Object(review) => match review.get("id") {
            Some(JsonValue::String(id)) => id.clone(),
            other => panic!("no review id: {other:?}"),
        },
        other => panic!("no review: {other:?}"),
    };
    // The hand-over moves from IN_PROGRESS; a PASS leaves REPORTED, so the
    // state is scaffolded first (the seat check below does not read it).
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("IN_PROGRESS"));
            Ok(Some(row.clone()))
        })
        .expect("scaffold in progress");
    handover(&fx, "worker2");
    let epoch = match field(&task(&fx), "ownerEpoch") {
        JsonValue::Number(JsonNumber::Unsigned(n)) => n,
        _ => 0,
    };
    plant_leftover(&fx, &review_id, "pass", 0, "worker", epoch, 0, 0);
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "PASS", "good", &request).expect("replay");
    assert_closed_only(&fx, &before, "stale seat");
    // After the hand-over the new worker reports before the next assign; the
    // point is no dead marker refuses it.
    report_again(&fx, 2, "rework content fresh");
    let next = assign(&fx, LEAD, "rev-y", false);
    assert!(
        next.is_ok(),
        "the next assign for the same report works, got {next:?}"
    );
}

#[test]
fn r3_dead_limit_leftover_closed() {
    // A limit leftover on a promoted task is dead: the replay closes it
    // instead of routing another notice. Through the real record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |project| {
            project.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![
                        ("diversity", s("off")),
                        ("max_rework_rounds", number_value(0)),
                    ]),
                )]),
            );
            Ok(Some(project.clone()))
        })
        .expect("policy");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("limited fail");
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    plant_leftover(&fx, &review_id, "limit", 0, "worker", 0, 0, 0);
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("DONE"));
            Ok(Some(row.clone()))
        })
        .expect("promote");
    let notices_before = messages_of_kind(&fx, "rework_limit").len();
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay");
    assert_closed_only(&fx, &before, "dead limit");
    assert_eq!(
        messages_of_kind(&fx, "rework_limit").len(),
        notices_before,
        "no second notice for a dead limit"
    );
}

#[test]
fn r3_recovery_finishes_wanted_and_cleans_dead() {
    // Runner recovery asks the same question per kind: a wanted leftover is
    // finished and a dead one is closed. Through the real recovery entry.
    // Wanted: an interrupted FAIL finishes without a new verdict.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    plant_leftover(&fx, &review_id, "fail", 1, "worker", 0, 1, 0);
    fx.coordinator
        .finish_half_recorded(PROJECT)
        .expect("recover wanted");
    assert!(loop_has_review(&fx, &review_id), "wanted: finished");
    assert_eq!(
        field(&loop_row(&fx), "syncPending"),
        JsonValue::Null,
        "wanted: cleared"
    );
    // Dead: a leftover whose rework settled is closed, nothing finished.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    plant_leftover(&fx, &review_id, "fail", 1, "worker", 0, 1, 0);
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("REPORTED"));
            Ok(Some(row.clone()))
        })
        .expect("settle");
    fx.coordinator
        .finish_half_recorded(PROJECT)
        .expect("recover dead");
    assert_eq!(
        field(&loop_row(&fx), "syncPending"),
        JsonValue::Null,
        "dead: closed"
    );
    assert_eq!(
        field(&loop_row(&fx), "verdicts"),
        obj(vec![]),
        "dead: nothing finished"
    );
    // A bare marker names its verdict as well.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = match field(&task(&fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    };
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            row.fields.insert("syncPending".into(), s(&review_id));
            Ok(Some(row.clone()))
        })
        .expect("plant bare pending");
    fx.coordinator
        .finish_half_recorded(PROJECT)
        .expect("recover old");
    assert!(restart_notices(&fx).is_empty(), "bare: no restart");
    assert!(loop_has_review(&fx, &review_id), "bare: finished");
    assert_eq!(
        field(&loop_row(&fx), "syncPending"),
        JsonValue::Null,
        "bare: cleared"
    );
}

#[test]
fn brk_resend_after_old_reset_keeps_decided_round() {
    // An older program moved only the task round (0) while the loop kept its
    // base (2); the next FAIL is decided as cycle round 1 at base 0. Its send
    // is lost to a stop, and the replay must resend that decided round — not
    // cycle 0 recomputed from the kept base. Through the real record path.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a1");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b1").expect("f1");
    report_again(&fx, 2, "r2");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b2").expect("f2");
    report_again(&fx, 3, "r3");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a3");
    verdict(&fx, &assigned_to(&assigned), "PASS", "good").expect("pass");
    report_again(&fx, 4, "r4");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a4");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b3").expect("f3");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            );
            Ok(Some(row.clone()))
        })
        .expect("old reset");
    report_again(&fx, 5, "r5");
    let before_ids: std::collections::HashSet<String> =
        rework_requests(&fx).into_iter().map(|r| r.id).collect();
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a5");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "b4").expect("f4");
    let reqs = rework_requests(&fx);
    let f4_id = reqs
        .iter()
        .map(|r| r.id.clone())
        .find(|id| !before_ids.contains(id))
        .expect("f4 req");
    fx.ports
        .store
        .delete("messages", &f4_id, None)
        .expect("plant");
    verdict_for_request(&fx, &reviewer, "FAIL", "b4", &request).expect("replay");
    let resent = fx
        .ports
        .store
        .get("messages", &f4_id)
        .expect("read")
        .expect("resent exists");
    let round = match resent.fields.get("body") {
        Some(JsonValue::Object(m)) => format!("{:?}", m.get("round")),
        other => format!("{other:?}"),
    };
    assert!(
        round.contains("Unsigned(1)"),
        "resent f4 carries the decided cycle round 1, got {round}"
    );
}

#[test]
fn rework_rounds_fail_replay_after_promotion_writes_nothing() {
    // FAIL whose send and sync never went out (a stop between the record and
    // the send); the task is promoted to DONE with the request binding
    // untouched, so the replay is NOT stale — it reaches the awaits guard,
    // which closes it because a promoted task waits for no rework. Red with
    // the guard removed (the replay would resend and resync), green with it.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let sent = rework_requests(&fx);
    assert_eq!(sent.len(), 1);
    // Plant the stop: the send and the sync never landed.
    fx.ports
        .store
        .delete("messages", &sent[0].id, None)
        .expect("plant lost send");
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    // Promotion's task effect: the task is done. The request binding is left
    // alone, so the replay reaches the guard instead of a stale refusal.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("DONE"));
            Ok(Some(row.clone()))
        })
        .expect("promote");
    let before = snapshot_store(&fx);
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay closes");
    assert_eq!(
        before,
        snapshot_store(&fx),
        "a FAIL replayed after promotion writes nothing"
    );
    assert!(
        rework_requests(&fx).is_empty(),
        "no rework is sent after promotion"
    );
}

/// Blank one id pattern everywhere: `prefix` + exactly `hex` hex chars with
/// non-hex boundaries. Longer runs first, so a 64-hex hash never matches as
/// a 32-hex one.
fn blank_pattern(snapshot: &str, prefix: &str, hex: usize, placeholder: &str) -> String {
    let chars: Vec<char> = snapshot.chars().collect();
    let prefix: Vec<char> = prefix.chars().collect();
    let mut out = String::with_capacity(snapshot.len());
    let mut index = 0;
    while index < chars.len() {
        let matches_prefix = chars[index..].starts_with(&prefix);
        let run = if matches_prefix {
            chars[index + prefix.len()..]
                .iter()
                .take_while(|c| c.is_ascii_hexdigit())
                .count()
        } else {
            0
        };
        let end = index + prefix.len() + run;
        // A standalone run needs a non-hex boundary; a prefixed one only
        // needs the prefix to start outside a word (a run id joins its
        // request id with a dash).
        let boundary_before = index == 0 || {
            let before = chars[index - 1];
            if prefix.is_empty() {
                !before.is_ascii_hexdigit()
            } else {
                !before.is_ascii_alphanumeric()
            }
        };
        if matches_prefix
            && run == hex
            && boundary_before
            && (end >= chars.len() || !chars[end].is_ascii_hexdigit())
        {
            out.push_str(placeholder);
            index = end;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// Blank any hex run of at least `min` chars. Runs after the exact-length
/// rules, so only odd-length runs remain: the hex-encoded copy-binding row
/// ids, whose tail is the random copy id.
fn blank_long_hex_runs(snapshot: &str, min: usize, placeholder: &str) -> String {
    let chars: Vec<char> = snapshot.chars().collect();
    let mut out = String::with_capacity(snapshot.len());
    let mut index = 0;
    while index < chars.len() {
        let run = chars[index..]
            .iter()
            .take_while(|c| c.is_ascii_hexdigit())
            .count();
        if run >= min
            && (index == 0 || !chars[index - 1].is_ascii_hexdigit())
            && (index + run >= chars.len() || !chars[index + run].is_ascii_hexdigit())
        {
            out.push_str(placeholder);
            index += run;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// Blank the value of one debug-formatted field everywhere: `name` followed
/// by its value up to the closing delimiter.
fn blank_field_value(snapshot: &str, name: &str, placeholder: &str) -> String {
    let mut out = String::with_capacity(snapshot.len());
    let mut rest = snapshot;
    while let Some(at) = rest.find(name) {
        out.push_str(&rest[..at + name.len()]);
        rest = &rest[at + name.len()..];
        // A string value ends at its closing quote, a number at the first
        // trailing char; the debug format escapes no quotes here.
        let end = if rest.starts_with('"') {
            rest.char_indices()
                .skip(1)
                .find(|(_, c)| *c == '"')
                .map(|(i, _)| i + 1)
                .unwrap_or(rest.len())
        } else {
            rest.find(|c: char| !(c.is_ascii_digit() || c == '+' || c == ':'))
                .unwrap_or(rest.len())
        };
        out.push_str(placeholder);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The pre-upgrade request key the orphan rows below are planted with:
/// counters (`task|round` at base 0), not the verdict id. Production never
/// mints or reads it; it lives here only so the tests plant byte-identical
/// orphans.
fn legacy_request_key(task_id: &str, cycle_base: u32, round: u32) -> String {
    const OFFSETS: [u64; 3] = [
        0xcbf2_9ce4_8422_2325,
        0x6c62_272e_07bb_0142,
        0x9e37_79b9_7f4a_7c15,
    ];
    let input = if cycle_base == 0 {
        format!("{task_id}|{round}")
    } else {
        format!("{task_id}|{cycle_base}|{round}")
    };
    let digest: String = OFFSETS
        .iter()
        .map(|offset| {
            format!(
                "{:016x}",
                input.bytes().fold(*offset, |hash, byte| {
                    (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
                })
            )
        })
        .collect();
    format!("review-rework:{digest}")
}

/// A report without the git ceremony: the product reads no worktree here
/// (copies run on the fake git, the live tip on none), so the store update
/// is the whole effect and the stop loop runs it dozens of times.
fn report_light(fx: &Fixture, revision: u64, content: &str) {
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("reportText".into(), s(content));
            row.fields.insert("state".into(), s("REPORTED"));
            row.fields
                .insert("reportRevision".into(), number_value(revision));
            row.fields
                .insert("reportedAt".into(), s("2024-01-02T00:00:00Z"));
            row.fields
                .insert("reportId".into(), s(&format!("r_{revision}")));
            row.fields.remove("reviewRequestMessageId");
            row.fields.remove("reviewerAgentId");
            Ok(Some(row.clone()))
        })
        .expect("report");
}

/// One operation of a stop-loop scenario, in run order. Assigns, reports,
/// and scaffolds run unarmed: an assign mints process-random copy rows, so a
/// retried assign orphans them (assign's own idempotency, another goal's),
/// and a report's git commits fail on retry. Verdicts and hand-overs are the
/// armed steps: every one of their store writes is stopped at.
enum StopOp {
    Assign {
        reviewer: &'static str,
    },
    Report {
        revision: u64,
        content: &'static str,
    },
    ScaffoldInProgress,
    Verdict {
        assign_pos: usize,
        verdict: &'static str,
        summary: &'static str,
    },
    Handover {
        worker: &'static str,
    },
}

struct StopScenario {
    name: &'static str,
    limit: Option<u64>,
    seed_worker2: bool,
    ops: Vec<StopOp>,
    /// Live-store links the reference run must hold (rounds, seats, swaps,
    /// limits, verdicts): the whole-store compare below pins equality, this
    /// pins meaning.
    check: fn(&Fixture),
}

struct StopOutcome {
    snapshot: String,
    audits: String,
    /// (armed ordinal, store writes) for every armed step.
    armed_writes: Vec<(usize, usize)>,
    stopped: bool,
}

/// Whole-store bytes with versions stripped, then paths, ids, and times
/// blanked: request, review, alias, copy-dir, git-hash, and ledger-hash
/// values differ per run by construction, and row versions count attempts —
/// a retry re-applies idempotent writes — so cross-run compares blank them
/// and sort the rows. Row sets and every field compare exactly.
fn snapshot_stripped(fx: &Fixture) -> String {
    let snapshot: String = snapshot_store(fx)
        .lines()
        .map(|line| {
            let mut parts = line.splitn(4, '\0');
            let collection = parts.next().unwrap_or("");
            let id = parts.next().unwrap_or("");
            let _version = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            format!("{collection}\0{id}\0{rest}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let snapshot = snapshot
        .replace(&fx.work.to_string_lossy().into_owned(), "<work>")
        .replace(&fx.data.to_string_lossy().into_owned(), "<data>")
        .replace(fx._base.path().to_string_lossy().as_ref(), "<base>");
    let snapshot = blank_pattern(&snapshot, "msg_", 32, "<msg>");
    let snapshot = blank_pattern(&snapshot, "review_", 32, "<review>");
    let snapshot = blank_pattern(&snapshot, "alias-", 16, "<alias>");
    let snapshot = blank_pattern(&snapshot, "author-", 12, "<author>");
    let snapshot = blank_pattern(&snapshot, "isolated-review-", 16, "<copy>");
    let snapshot = blank_long_hex_runs(&snapshot, 32, "<hash>");
    let snapshot = blank_field_value(&snapshot, "reviewedOid", "<hash>");
    let snapshot = blank_field_value(&snapshot, "ledgerHead", "<hash>");
    let snapshot = blank_field_value(&snapshot, "diffSha256", "<hash>");
    let snapshot = blank_field_value(&snapshot, "worktreeContentHash", "<hash>");
    // Environment ids: the copy sequence is random per binding, and the
    // filesystem identities (device, inode, birth time) belong to fresh
    // temp dirs per run.
    let snapshot = blank_json_number_field(&snapshot, "sequence", "<seq>");
    let snapshot = blank_json_number_field(&snapshot, "device", "<dev>");
    let snapshot = blank_json_number_field(&snapshot, "inode", "<ino>");
    let snapshot = blank_json_string_field(&snapshot, "birth_time", "<birth>");
    let snapshot = blank_iso_times(&snapshot);
    let mut lines: Vec<&str> = snapshot.lines().collect();
    lines.sort_unstable();
    lines.join("\n")
}

/// Blank the digits of `"name": Number(Unsigned(<digits>))` everywhere.
/// For environment ids (copy sequence, filesystem device/inode): random per
/// run, meaningless across runs.
fn blank_json_number_field(snapshot: &str, name: &str, placeholder: &str) -> String {
    let mut out = String::with_capacity(snapshot.len());
    let mut rest = snapshot;
    let needle = format!("\"{name}\": Number(Unsigned(");
    while let Some(at) = rest.find(&needle) {
        out.push_str(&rest[..at + needle.len()]);
        rest = &rest[at + needle.len()..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        out.push_str(placeholder);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Blank the value of `"name": String("<value>")` everywhere. For
/// environment strings (filesystem birth times).
fn blank_json_string_field(snapshot: &str, name: &str, placeholder: &str) -> String {
    let mut out = String::with_capacity(snapshot.len());
    let mut rest = snapshot;
    let needle = format!("\"{name}\": String(\"");
    while let Some(at) = rest.find(&needle) {
        out.push_str(&rest[..at + needle.len()]);
        rest = &rest[at + needle.len()..];
        let end = rest.find('"').unwrap_or(rest.len());
        out.push_str(placeholder);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Blank ISO-8601 timestamps (`2024-..T..:..:..Z`, quoted or not). One
/// linear pass over the bytes: the old version rebuilt the rest of the
/// string at every index (quadratic; 26 s on a 76 KB snapshot).
fn blank_iso_times(snapshot: &str) -> String {
    let bytes = snapshot.as_bytes();
    let mut out = String::with_capacity(snapshot.len());
    let mut index = 0;
    while index < bytes.len() {
        if is_iso_start(&bytes[index..]) {
            let end = bytes[index..(index + 32).min(bytes.len())]
                .iter()
                .position(|byte| *byte == b'Z')
                .map(|at| index + at + 1)
                .unwrap_or_else(|| ceil_char_boundary(snapshot, index + 20));
            out.push_str("<time>");
            index = end;
        } else {
            let next = snapshot[index..].chars().next().expect("char boundary");
            out.push(next);
            index += next.len_utf8();
        }
    }
    out
}

/// `YYYY-MM-DDT` with digits where the old version asked for them.
fn is_iso_start(rest: &[u8]) -> bool {
    rest.len() >= 20
        && rest[4] == b'-'
        && rest[7] == b'-'
        && rest[10] == b'T'
        && rest[2..4].iter().all(|byte| byte.is_ascii_digit())
        && rest[5..7].iter().all(|byte| byte.is_ascii_digit())
        && rest[8..10].iter().all(|byte| byte.is_ascii_digit())
}

/// Round `at` (a byte index, possibly past the end or inside a character)
/// up to a character boundary.
fn ceil_char_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

fn audits_stripped(fx: &Fixture) -> String {
    let lines: Vec<String> = audits(fx)
        .iter()
        .map(|(action, data)| format!("{action}:{data:?}"))
        .collect();
    let joined = lines.join("\n");
    let blanked = joined
        .replace(&fx.work.to_string_lossy().into_owned(), "<work>")
        .replace(&fx.data.to_string_lossy().into_owned(), "<data>")
        .replace(fx._base.path().to_string_lossy().as_ref(), "<base>");
    let blanked = blank_pattern(&blanked, "msg_", 32, "<msg>");
    let blanked = blank_pattern(&blanked, "review_", 32, "<review>");
    let blanked = blank_pattern(&blanked, "alias-", 16, "<alias>");
    let blanked = blank_pattern(&blanked, "author-", 12, "<author>");
    let blanked = blank_pattern(&blanked, "isolated-review-", 16, "<copy>");
    let blanked = blank_long_hex_runs(&blanked, 32, "<hash>");
    let blanked = blank_json_number_field(&blanked, "sequence", "<seq>");
    let blanked = blank_json_number_field(&blanked, "device", "<dev>");
    let blanked = blank_json_number_field(&blanked, "inode", "<ino>");
    let blanked = blank_json_string_field(&blanked, "birth_time", "<birth>");
    let blanked = blank_iso_times(&blanked);
    let mut lines: Vec<String> = blanked.lines().map(str::to_string).collect();
    lines.sort_unstable();
    lines.join("\n")
}

/// Run a scenario; with `fault`, the armed ordinal's n-th store write ends
/// the process with an unwinding error, and the run starts again: the
/// stopped step is retried, the rest continues, and the whole store must
/// equal the run without a stop.
fn run_stop_ops(
    scenario: &StopScenario,
    fault: Option<(usize, usize)>,
    template: &StopTemplate,
) -> (Fixture, StopOutcome) {
    // Diversity off: every scenario assigns its reviewers as written, with no
    // substitution. The fast fixture answers git from memory: git is
    // scaffolding here, not what the stops test.
    let fx = fixture_fast_from_template(
        template,
        Some("off"),
        &[("rev-x", "openai"), ("rev-y", "anthropic")],
    );
    if scenario.seed_worker2 {
        let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
        if let JsonValue::Object(fields) = &mut extra {
            fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
        }
        fx.ports.store.seed("agents", "worker2", extra);
    }
    if scenario
        .ops
        .iter()
        .any(|op| matches!(op, StopOp::Handover { worker: "worker3" }))
    {
        let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
        if let JsonValue::Object(fields) = &mut extra {
            fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
        }
        fx.ports.store.seed("agents", "worker3", extra);
    }
    if let Some(limit) = scenario.limit {
        fx.ports
            .store
            .update("projects", PROJECT, None, &mut |project| {
                project.fields.insert(
                    "policy".into(),
                    obj(vec![(
                        "review",
                        obj(vec![
                            ("diversity", s("off")),
                            ("max_rework_rounds", number_value(limit)),
                        ]),
                    )]),
                );
                Ok(Some(project.clone()))
            })
            .expect("policy");
    }
    let mut requests: Vec<Option<(String, String)>> = vec![None; scenario.ops.len()];
    let mut armed_writes = Vec::new();
    let mut armed_ordinal = 0;
    let mut stopped = false;
    let mut fault_left = fault;
    for (pos, op) in scenario.ops.iter().enumerate() {
        match op {
            StopOp::Assign { reviewer } => {
                fx.ports.store.arm_stop_at(0);
                let assigned = assign(&fx, LEAD, reviewer, false).expect("assigned");
                requests[pos] = Some((assigned_to(&assigned), review_request_of(&assigned)));
            }
            StopOp::Report { revision, content } => {
                fx.ports.store.arm_stop_at(0);
                report_light(&fx, *revision, content);
            }
            StopOp::ScaffoldInProgress => {
                fx.ports.store.arm_stop_at(0);
                fx.ports
                    .store
                    .update("tasks", TASK, None, &mut |row| {
                        row.fields.insert("state".into(), s("IN_PROGRESS"));
                        Ok(Some(row.clone()))
                    })
                    .expect("scaffold");
            }
            StopOp::Verdict {
                assign_pos,
                verdict,
                summary,
            } => {
                let (reviewer, request) = requests[*assign_pos].clone().expect("assigned request");
                let step = || {
                    verdict_for_request(&fx, &reviewer, verdict, summary, &request)
                        .expect("verdict step");
                };
                armed_ordinal = run_armed_step(
                    &fx,
                    scenario.name,
                    armed_ordinal,
                    &mut fault_left,
                    &mut stopped,
                    step,
                    &mut armed_writes,
                );
            }
            StopOp::Handover { worker } => {
                let step = || handover(&fx, worker);
                armed_ordinal = run_armed_step(
                    &fx,
                    scenario.name,
                    armed_ordinal,
                    &mut fault_left,
                    &mut stopped,
                    step,
                    &mut armed_writes,
                );
            }
        }
    }
    fx.ports.store.arm_stop_at(0);
    let outcome = StopOutcome {
        snapshot: snapshot_stripped(&fx),
        audits: audits_stripped(&fx),
        armed_writes,
        stopped,
    };
    (fx, outcome)
}

/// Run one armed step: count its writes, or stop at the faulted one and
/// start again. Returns the next armed ordinal.
fn run_armed_step(
    fx: &Fixture,
    scenario: &str,
    ordinal: usize,
    fault_left: &mut Option<(usize, usize)>,
    stopped: &mut bool,
    step: impl Fn(),
    armed_writes: &mut Vec<(usize, usize)>,
) -> usize {
    use std::sync::atomic::Ordering;
    match *fault_left {
        Some((at, n)) if at == ordinal => {
            fx.ports.store.arm_stop_at(n);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&step));
            fx.ports.store.arm_stop_at(0);
            match outcome {
                Ok(()) => panic!("{scenario} step {ordinal}: stop at write {n} never landed"),
                Err(payload) => {
                    let message = payload
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
                        .unwrap_or_default();
                    assert!(
                        message.starts_with("stop at write"),
                        "{scenario} step {ordinal}: unexpected panic: {message}"
                    );
                    *stopped = true;
                }
            }
            *fault_left = None;
            // Start again: the stopped step is retried disarmed, the rest
            // continues after it.
            step();
            ordinal + 1
        }
        _ => {
            // Count the step's writes (preliminary run) or run it plain.
            fx.ports.store.arm_stop_at(0);
            let before = fx.ports.store.writes.load(Ordering::SeqCst);
            step();
            let after = fx.ports.store.writes.load(Ordering::SeqCst);
            if fault_left.is_none() && !*stopped {
                armed_writes.push((ordinal, after.saturating_sub(before)));
            }
            ordinal + 1
        }
    }
}

/// The stop loop: every armed step's every store write, from 1 to its last.
/// Each stopped run must equal the run without a stop — whole store and
/// audits — and the reference must hold the scenario's live links.
fn run_stop_loop(scenario: &StopScenario) {
    // One git template for the whole loop: every run copies it instead
    // of running git again.
    let template = stop_git_template();
    let (fx, baseline) = run_stop_ops(scenario, None, &template);
    (scenario.check)(&fx);
    for (ordinal, writes) in &baseline.armed_writes {
        assert!(
            *writes > 0,
            "{} step {ordinal}: an armed step must write",
            scenario.name
        );
    }
    let (_, again) = run_stop_ops(scenario, None, &template);
    assert_eq!(
        baseline.snapshot, again.snapshot,
        "{}: the harness itself is deterministic",
        scenario.name
    );
    assert_eq!(
        baseline.audits, again.audits,
        "{}: the audits are deterministic",
        scenario.name
    );
    let faults: Vec<(usize, usize)> = baseline
        .armed_writes
        .iter()
        .flat_map(|(ordinal, writes)| (1..=*writes).map(|n| (*ordinal, n)))
        .collect();
    // The stopped runs share nothing (each owns its fixture), so they run
    // on workers; the compares stay here, in fault order, exactly as
    // before.
    let mut stopped_runs = Vec::new();
    std::thread::scope(|scope| {
        let chunk = faults.len().div_ceil(8).max(1);
        let mut workers = Vec::new();
        for part in faults.chunks(chunk) {
            workers.push(scope.spawn(|| {
                part.iter()
                    .map(|(ordinal, n)| {
                        let (_, stopped) = run_stop_ops(scenario, Some((*ordinal, *n)), &template);
                        (*ordinal, *n, stopped)
                    })
                    .collect::<Vec<_>>()
            }));
        }
        for worker in workers {
            match worker.join() {
                Ok(mut runs) => stopped_runs.append(&mut runs),
                Err(payload) => {
                    let message = payload
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
                        .unwrap_or_else(|| "stop worker panicked".to_string());
                    panic!("{}: {message}", scenario.name);
                }
            }
        }
    });
    for (ordinal, n, stopped) in stopped_runs {
        assert!(
            stopped.stopped,
            "{} step {ordinal} write {n}: landed",
            scenario.name
        );
        assert_eq!(
            baseline.snapshot, stopped.snapshot,
            "{} step {ordinal} write {n}: the whole store equals the run without a stop",
            scenario.name
        );
        assert_eq!(
            baseline.audits, stopped.audits,
            "{} step {ordinal} write {n}: the audits equal the run without a stop",
            scenario.name
        );
    }
}

/// How many verdict entries the loop row holds.
fn loop_verdict_count(fx: &Fixture) -> usize {
    match field(&loop_row(fx), "verdicts") {
        JsonValue::Object(verdicts) => verdicts.len(),
        _ => 0,
    }
}

/// The cycle rounds of every rework request, oldest first.
fn request_rounds(fx: &Fixture) -> Vec<u64> {
    let mut rounds: Vec<u64> = rework_requests(fx)
        .iter()
        .filter_map(|m| match request_round(m) {
            JsonValue::Number(JsonNumber::Unsigned(round)) => Some(round),
            _ => None,
        })
        .collect();
    rounds.sort_unstable();
    rounds
}

fn stop_scenario_fail_with_rework() -> StopScenario {
    StopScenario {
        name: "fail with rework",
        limit: None,
        seed_worker2: false,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "FAIL",
                summary: "broken",
            },
        ],
        check: |fx| {
            assert_eq!(request_rounds(fx), vec![1]);
            assert_eq!(field(&task(fx), "state"), s("IN_PROGRESS"));
            assert_eq!(field(&task(fx), "reworkRound"), number_value(1));
            assert_eq!(field(&loop_row(fx), "status"), s("open"));
            assert_eq!(loop_verdict_count(fx), 1);
        },
    }
}

fn stop_scenario_fail_with_handover() -> StopScenario {
    StopScenario {
        name: "fail with handover",
        limit: None,
        seed_worker2: true,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "FAIL",
                summary: "one",
            },
            StopOp::Handover { worker: "worker2" },
            StopOp::Report {
                revision: 2,
                content: "rework content fresh",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 4,
                verdict: "FAIL",
                summary: "two",
            },
        ],
        check: |fx| {
            assert_eq!(request_rounds(fx), vec![1, 1]);
            assert_eq!(field(&task(fx), "assignee"), s("worker2"));
            assert_eq!(field(&task(fx), "reworkRound"), number_value(1));
            assert_eq!(field(&loop_row(fx), "base_round"), number_value(0));
            assert_eq!(loop_verdict_count(fx), 1);
        },
    }
}

fn stop_scenario_third_fail_with_swap() -> StopScenario {
    StopScenario {
        name: "third fail with swap",
        limit: None,
        seed_worker2: true,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "FAIL",
                summary: "one",
            },
            StopOp::Report {
                revision: 2,
                content: "rework content one",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 3,
                verdict: "FAIL",
                summary: "two",
            },
            StopOp::Report {
                revision: 3,
                content: "rework content two",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 6,
                verdict: "FAIL",
                summary: "three",
            },
        ],
        check: |fx| {
            assert_eq!(request_rounds(fx), vec![1, 2, 3]);
            assert_eq!(field(&task(fx), "assignee"), s("worker2"));
            assert_eq!(field(&task(fx), "reworkWorkerSwappedFrom"), s("worker"));
            assert_eq!(field(&task(fx), "reworkWorkerSwapRound"), number_value(3));
            assert_eq!(field(&task(fx), "reworkRound"), number_value(3));
            assert_eq!(loop_verdict_count(fx), 3);
        },
    }
}

fn stop_scenario_swap_with_handover() -> StopScenario {
    StopScenario {
        name: "swap with handover",
        limit: None,
        seed_worker2: true,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "FAIL",
                summary: "one",
            },
            StopOp::Report {
                revision: 2,
                content: "rework content one",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 3,
                verdict: "FAIL",
                summary: "two",
            },
            StopOp::Report {
                revision: 3,
                content: "rework content two",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 6,
                verdict: "FAIL",
                summary: "three",
            },
            StopOp::Handover { worker: "worker3" },
            StopOp::Report {
                revision: 4,
                content: "rework content three",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 10,
                verdict: "FAIL",
                summary: "four",
            },
            StopOp::Report {
                revision: 5,
                content: "rework content four",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 13,
                verdict: "FAIL",
                summary: "five",
            },
            StopOp::Report {
                revision: 6,
                content: "rework content five",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 16,
                verdict: "FAIL",
                summary: "six",
            },
        ],
        check: |fx| {
            assert_eq!(request_rounds(fx), vec![1, 1, 2, 2, 3, 3]);
            // The second cycle swaps again: worker3's third FAIL replaces
            // them with the first idle seat.
            assert_eq!(field(&task(fx), "assignee"), s("worker"));
            assert_eq!(field(&task(fx), "reworkWorkerSwappedFrom"), s("worker3"));
            assert_eq!(field(&task(fx), "reworkWorkerSwapRound"), number_value(3));
            assert_eq!(field(&task(fx), "reworkRound"), number_value(3));
            assert_eq!(field(&loop_row(fx), "base_round"), number_value(0));
            assert_eq!(loop_verdict_count(fx), 3);
        },
    }
}

fn stop_scenario_fail_at_limit() -> StopScenario {
    StopScenario {
        name: "fail at limit",
        limit: Some(3),
        seed_worker2: true,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "FAIL",
                summary: "one",
            },
            StopOp::Report {
                revision: 2,
                content: "rework content one",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 3,
                verdict: "FAIL",
                summary: "two",
            },
            StopOp::Report {
                revision: 3,
                content: "rework content two",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 6,
                verdict: "FAIL",
                summary: "three",
            },
            StopOp::Report {
                revision: 4,
                content: "rework content three",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 9,
                verdict: "FAIL",
                summary: "four",
            },
        ],
        check: |fx| {
            assert_eq!(request_rounds(fx), vec![1, 2, 3]);
            assert_eq!(field(&task(fx), "assignee"), s("worker2"));
            assert_eq!(field(&task(fx), "reworkWorkerSwappedFrom"), s("worker"));
            assert_eq!(messages_of_kind(fx, "rework_limit").len(), 1);
            assert_eq!(
                field(&task(fx), "reworkLimitReached"),
                JsonValue::Bool(true)
            );
            assert_eq!(field(&task(fx), "state"), s("REPORTED"));
            assert_eq!(field(&loop_row(fx), "status"), s("needs_owner"));
            assert_eq!(loop_verdict_count(fx), 4);
        },
    }
}

fn stop_scenario_limit_with_handover() -> StopScenario {
    StopScenario {
        name: "limit with handover",
        limit: Some(2),
        seed_worker2: true,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "FAIL",
                summary: "one",
            },
            StopOp::Report {
                revision: 2,
                content: "rework content one",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 3,
                verdict: "FAIL",
                summary: "two",
            },
            StopOp::Handover { worker: "worker2" },
            StopOp::Report {
                revision: 3,
                content: "rework content two",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 7,
                verdict: "FAIL",
                summary: "three",
            },
            StopOp::Report {
                revision: 4,
                content: "rework content three",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 10,
                verdict: "FAIL",
                summary: "four",
            },
            StopOp::Report {
                revision: 5,
                content: "rework content four",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 13,
                verdict: "FAIL",
                summary: "five",
            },
        ],
        check: |fx| {
            assert_eq!(request_rounds(fx), vec![1, 1, 2, 2]);
            assert_eq!(messages_of_kind(fx, "rework_limit").len(), 1);
            assert_eq!(
                field(&task(fx), "reworkLimitReached"),
                JsonValue::Bool(true)
            );
            assert_eq!(field(&task(fx), "assignee"), s("worker2"));
            assert_eq!(field(&loop_row(fx), "status"), s("needs_owner"));
            assert_eq!(loop_verdict_count(fx), 3);
        },
    }
}

fn stop_scenario_pass() -> StopScenario {
    StopScenario {
        name: "pass",
        limit: None,
        seed_worker2: false,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "PASS",
                summary: "good",
            },
        ],
        check: |fx| {
            assert!(rework_requests(fx).is_empty());
            assert_eq!(field(&task(fx), "state"), s("REPORTED"));
            // A PASS never counts a round: the counter stays missing.
            assert_eq!(field(&task(fx), "reworkRound"), JsonValue::Null);
            assert_eq!(field(&loop_row(fx), "status"), s("passed"));
            assert_eq!(loop_verdict_count(fx), 1);
        },
    }
}

fn stop_scenario_pass_with_handover() -> StopScenario {
    StopScenario {
        name: "pass with handover",
        limit: None,
        seed_worker2: true,
        ops: vec![
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 0,
                verdict: "PASS",
                summary: "good",
            },
            StopOp::ScaffoldInProgress,
            StopOp::Handover { worker: "worker2" },
            StopOp::Report {
                revision: 2,
                content: "rework content fresh",
            },
            StopOp::Assign { reviewer: "rev-x" },
            StopOp::Verdict {
                assign_pos: 5,
                verdict: "PASS",
                summary: "better",
            },
        ],
        check: |fx| {
            assert!(rework_requests(fx).is_empty());
            assert_eq!(field(&task(fx), "assignee"), s("worker2"));
            assert_eq!(field(&loop_row(fx), "status"), s("passed"));
            assert_eq!(loop_verdict_count(fx), 1);
        },
    }
}

#[test]
fn r3_stop_fail_with_rework() {
    run_stop_loop(&stop_scenario_fail_with_rework());
}

#[test]
fn r3_stop_fail_with_handover() {
    run_stop_loop(&stop_scenario_fail_with_handover());
}

#[test]
fn r3_stop_third_fail_with_swap() {
    run_stop_loop(&stop_scenario_third_fail_with_swap());
}

#[test]
fn r3_stop_swap_with_handover() {
    run_stop_loop(&stop_scenario_swap_with_handover());
}

#[test]
fn r3_stop_fail_at_limit() {
    run_stop_loop(&stop_scenario_fail_at_limit());
}

#[test]
fn r3_stop_limit_with_handover() {
    run_stop_loop(&stop_scenario_limit_with_handover());
}

#[test]
fn r3_stop_pass() {
    run_stop_loop(&stop_scenario_pass());
}

#[test]
fn r3_stop_pass_with_handover() {
    run_stop_loop(&stop_scenario_pass_with_handover());
}

/// P2 breakage: the store id of an idempotency key. Message rows
/// are keyed by `stable_id("msg", key)` = `msg_` + first 16 bytes of the
/// sha256 hex, the same scheme the `brk_` tests pin.
fn brk2_msg_id(key: &str) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(key.as_bytes());
    let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("msg_{hex}")
}

/// The rework request sent for one verdict id.
fn brk2_request_for(fx: &Fixture, review_id: &str) -> StoredRecord {
    rework_requests(fx)
        .into_iter()
        .find(|m| match field(m, "body") {
            JsonValue::Object(body) => body.get("reviewId") == Some(&s(review_id)),
            _ => false,
        })
        .unwrap_or_else(|| panic!("no request for {review_id}"))
}

fn brk2_last_rework(fx: &Fixture) -> String {
    match field(&task(fx), "lastReworkReviewId") {
        JsonValue::String(id) => id,
        other => panic!("no lastReworkReviewId: {other:?}"),
    }
}

fn brk2_seed_worker2(fx: &Fixture) {
    let mut extra = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut extra {
        fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
    }
    fx.ports.store.seed("agents", "worker2", extra);
}

#[test]
fn brk2_legacy_request_collision_across_cycles_loses_the_ask() {
    // The pre-upgrade request key at base 0 is `task|round` with no cycle:
    // cycle 1 round 1 and cycle 2 round 1 share it. A cycle-2 verdict whose
    // send was lost must resend its own request; reusing cycle 1's row
    // leaves the new worker unasked and the task stalls in IN_PROGRESS.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    brk2_seed_worker2(&fx);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a1");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b1").expect("f1");
    assert_eq!(rework_requests(&fx).len(), 1);
    // Cycle 1's request as the old code wrote it: counter key, not verdict.
    let legacy_key = legacy_request_key(TASK, 0, 1);
    let legacy_id = brk2_msg_id(&legacy_key);
    let sent = rework_requests(&fx);
    let fields = JsonValue::Object(sent[0].fields.clone());
    fx.ports
        .store
        .delete("messages", &sent[0].id, None)
        .expect("drop new");
    fx.ports.store.seed("messages", &legacy_id, fields);
    handover(&fx, "worker2");
    report_again(&fx, 2, "reworked");
    let assigned = assign(&fx, LEAD, "rev-y", false).expect("a2");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "b2").expect("f2");
    assert_eq!(
        rework_requests(&fx).len(),
        2,
        "the new cycle asks its worker"
    );
    let review_id = brk2_last_rework(&fx);
    let cycle2 = brk2_request_for(&fx, &review_id);
    // A stop between the record and the send: the request never went out.
    fx.ports
        .store
        .delete("messages", &cycle2.id, None)
        .expect("plant lost send");
    verdict_for_request(&fx, &reviewer, "FAIL", "b2", &request).expect("replay");
    assert!(
        fx.ports
            .store
            .get("messages", &cycle2.id)
            .expect("read")
            .is_some(),
        "cycle 2 re-sends its own request instead of reusing cycle 1's row {}",
        legacy_id
    );
}

#[test]
fn brk2_legacy_swap_guard_across_cycles_skips_the_swap() {
    // Same class at the swap guard: the pre-upgrade cycle-3 key is counters,
    // so a new cycle's replay finds the old cycle's swap and skips
    // its own — the worker that should have been replaced keeps the task.
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    brk2_seed_worker2(&fx);
    let mut extra3 = agent_row("worker", "IDLE", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut extra3 {
        fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
    }
    fx.ports.store.seed("agents", "worker3", extra3);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a1");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b1").expect("f1");
    report_again(&fx, 2, "r2");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b2").expect("f2");
    report_again(&fx, 3, "r3");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a3");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b3").expect("f3");
    assert_eq!(field(&task(&fx), "assignee"), s("worker2"), "cycle 1 swaps");
    // Cycle 1's round-3 request as the old code wrote it (counter key).
    let review3 = brk2_last_rework(&fx);
    let req3 = brk2_request_for(&fx, &review3);
    let legacy_key = legacy_request_key(TASK, 0, 3);
    let legacy_id = brk2_msg_id(&legacy_key);
    let fields = JsonValue::Object(req3.fields.clone());
    fx.ports
        .store
        .delete("messages", &req3.id, None)
        .expect("drop new");
    fx.ports.store.seed("messages", &legacy_id, fields);
    handover(&fx, "worker3");
    report_again(&fx, 4, "r4");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a4");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b4").expect("f4");
    report_again(&fx, 5, "r5");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a5");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b5").expect("f5");
    report_again(&fx, 6, "r6");
    let before_msgs: std::collections::HashSet<String> = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .map(|m| m.id)
        .collect();
    let before_audits: std::collections::HashSet<String> = fx
        .ports
        .store
        .list("notice-audit", &|_| true)
        .expect("audits")
        .into_iter()
        .map(|m| m.id)
        .collect();
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a6");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "b6").expect("f6");
    assert_eq!(
        field(&task(&fx), "assignee"),
        s("worker"),
        "the new cycle swaps again"
    );
    let review6 = brk2_last_rework(&fx);
    let req6 = brk2_request_for(&fx, &review6);
    // A stop before the seat move: the review is recorded, the swap, the
    // notices and the request never went out, the sync never landed.
    for m in fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
    {
        if !before_msgs.contains(&m.id) && m.id != req6.id && message_kind(&m) == "worker_swap" {
            fx.ports
                .store
                .delete("messages", &m.id, None)
                .expect("drop swap");
        }
    }
    for m in fx
        .ports
        .store
        .list("notice-audit", &|_| true)
        .expect("audits")
    {
        if !before_audits.contains(&m.id) {
            fx.ports
                .store
                .delete("notice-audit", &m.id, None)
                .expect("drop audit");
        }
    }
    fx.ports
        .store
        .delete("messages", &req6.id, None)
        .expect("plant lost send");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), s("worker3"));
            row.fields.remove("reworkWorkerSwappedFrom");
            row.fields.remove("reworkWorkerSwapRound");
            row.fields.remove("reworkWorkerSwapEarlier");
            Ok(Some(row.clone()))
        })
        .expect("plant unswapped");
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    verdict_for_request(&fx, &reviewer, "FAIL", "b6", &request).expect("replay");
    assert_eq!(
        field(&task(&fx), "assignee"),
        s("worker"),
        "the new cycle's round-3 replay swaps instead of trusting the old cycle's guard row {}",
        legacy_id
    );
    assert!(
        fx.ports
            .store
            .get("messages", &req6.id)
            .expect("read")
            .is_some(),
        "the new cycle's round-3 request is sent, not reused from the old cycle"
    );
}

#[test]
fn brk2_fresh_limit_reuses_legacy_notice() {
    // A fresh verdict always mints its own key — but the route path passes
    // `replayed=true` for a first record too, so a fresh limited FAIL finds
    // a pre-upgrade `rework-limit:task:author` row and the leader never gets
    // this verdict's notice.
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    brk2_seed_worker2(&fx);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a1");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b1").expect("f1");
    report_again(&fx, 2, "r2");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b2").expect("f2");
    report_again(&fx, 3, "r3");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a3");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b3").expect("f3");
    assert_eq!(field(&task(&fx), "assignee"), s("worker2"), "round 3 swaps");
    // A pre-upgrade limit row for this task and author, base-0 raw form.
    let legacy_key = format!("rework-limit:{TASK}:worker2");
    let legacy_id = brk2_msg_id(&legacy_key);
    fx.ports.store.seed(
        "messages",
        &legacy_id,
        obj(vec![
            ("project_id", s(PROJECT)),
            ("from", s("rev-x")),
            ("to", s("agent:lead")),
            ("task_id", s(TASK)),
            ("type", s("QUESTION")),
            (
                "body",
                obj(vec![
                    ("text", s("old limit notice")),
                    ("kind", s("rework_limit")),
                    ("taskId", s(TASK)),
                    ("reviewId", s("review-old")),
                    ("reportRevision", number_value(1)),
                    ("round", number_value(4)),
                    ("maxRounds", number_value(3)),
                    ("hops", number_value(0)),
                ]),
            ),
            ("delivery_state", s("QUEUED")),
        ]),
    );
    report_again(&fx, 4, "r4");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a4");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b4").expect("f4 limited");
    assert_eq!(
        field(&task(&fx), "reworkLimitReached"),
        JsonValue::Bool(true),
        "the fourth FAIL is limited"
    );
    let review4 = brk2_last_rework(&fx);
    let own_key =
        wefton_review_rules::review_directives::rework_limit_key(TASK, "worker2", &review4);
    let own_id = brk2_msg_id(&own_key);
    assert!(
        fx.ports
            .store
            .get("messages", &own_id)
            .expect("read")
            .is_some(),
        "the fresh limited verdict sends its own notice {own_id} instead of reusing {legacy_id}"
    );
}

#[test]
fn brk2_old_row_without_decided_resends_wrong_round() {
    // The decided round/base are stored only since round 2. A verdict
    // recorded before the upgrade (same stored counters, no decided fields)
    // still falls back to the stored counters — and after an old reset that
    // moved only the task round, the fallback resends round 0, not the
    // decided round 1.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a1");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b1").expect("f1");
    report_again(&fx, 2, "r2");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b2").expect("f2");
    report_again(&fx, 3, "r3");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a3");
    verdict(&fx, &assigned_to(&assigned), "PASS", "good").expect("pass");
    report_again(&fx, 4, "r4");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a4");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b3").expect("f3");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            );
            Ok(Some(row.clone()))
        })
        .expect("old reset");
    report_again(&fx, 5, "r5");
    let before_ids: std::collections::HashSet<String> =
        rework_requests(&fx).into_iter().map(|r| r.id).collect();
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a5");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "b4").expect("f4");
    let reqs = rework_requests(&fx);
    let f4_id = reqs
        .iter()
        .map(|r| r.id.clone())
        .find(|id| !before_ids.contains(id))
        .expect("f4 req");
    fx.ports
        .store
        .delete("messages", &f4_id, None)
        .expect("plant");
    // A row recorded before the upgrade: the verdict stands, the decided
    // round/base were never stored next to it.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.remove("lastReworkRound");
            row.fields.remove("lastReworkBase");
            Ok(Some(row.clone()))
        })
        .expect("drop decided");
    verdict_for_request(&fx, &reviewer, "FAIL", "b4", &request).expect("replay");
    let resent = fx
        .ports
        .store
        .get("messages", &f4_id)
        .expect("read")
        .expect("resent exists");
    let round = match resent.fields.get("body") {
        Some(JsonValue::Object(m)) => format!("{:?}", m.get("round")),
        other => format!("{other:?}"),
    };
    assert!(
        round.contains("Unsigned(1)"),
        "resent f4 carries the decided cycle round 1, got {round}"
    );
}

#[test]
fn brk2_dead_pending_blocks_the_next_assign() {
    // A dead sync marker (reported, handed over, promoted, superseded) is
    // cleaned by a replay, and a same-revision assign (re-review,
    // substitution, a second part) goes on.
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "broken").expect("fail");
    let review_id = brk2_last_rework(&fx);
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            row.fields.insert("syncPending".into(), s(&review_id));
            Ok(Some(row.clone()))
        })
        .expect("plant pending");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("REPORTED"));
            Ok(Some(row.clone()))
        })
        .expect("report");
    verdict_for_request(&fx, &reviewer, "FAIL", "broken", &request).expect("replay closes");
    let next = assign(&fx, LEAD, "rev-y", false);
    assert!(
        next.is_ok(),
        "a same-revision assign works after the dead marker is closed, got {next:?}"
    );
}

#[test]
fn brk2_swap_stop_between_seat_move_and_bookkeeping_swaps_twice() {
    // A stop between the seat hand-over (assignee moved) and the swap
    // bookkeeping write: the retry sees no previous swap and swaps again —
    // with two workers it swaps back, so the old worker keeps the task and
    // the swap notices name the wrong direction. The stop loop covers sends
    // only, never this gap.
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    brk2_seed_worker2(&fx);
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a1");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b1").expect("f1");
    report_again(&fx, 2, "r2");
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a2");
    verdict(&fx, &assigned_to(&assigned), "FAIL", "b2").expect("f2");
    report_again(&fx, 3, "r3");
    let before_msgs: std::collections::HashSet<String> = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .into_iter()
        .map(|m| m.id)
        .collect();
    let before_audits: std::collections::HashSet<String> = fx
        .ports
        .store
        .list("notice-audit", &|_| true)
        .expect("audits")
        .into_iter()
        .map(|m| m.id)
        .collect();
    let assigned = assign(&fx, LEAD, "rev-x", false).expect("a3");
    let reviewer = assigned_to(&assigned);
    let request = review_request_of(&assigned);
    verdict(&fx, &reviewer, "FAIL", "b3").expect("f3");
    assert_eq!(field(&task(&fx), "assignee"), s("worker2"), "round 3 swaps");
    let review3 = brk2_last_rework(&fx);
    let req3 = brk2_request_for(&fx, &review3);
    // The stop: the seat moved, the bookkeeping, the notices, the request
    // and the sync never landed.
    for m in fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
    {
        if !before_msgs.contains(&m.id) && m.id != req3.id && message_kind(&m) == "worker_swap" {
            fx.ports
                .store
                .delete("messages", &m.id, None)
                .expect("drop swap");
        }
    }
    for m in fx
        .ports
        .store
        .list("notice-audit", &|_| true)
        .expect("audits")
    {
        if !before_audits.contains(&m.id) {
            fx.ports
                .store
                .delete("notice-audit", &m.id, None)
                .expect("drop audit");
        }
    }
    fx.ports
        .store
        .delete("messages", &req3.id, None)
        .expect("plant lost send");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.remove("reworkWorkerSwappedFrom");
            row.fields.remove("reworkWorkerSwapRound");
            row.fields.remove("reworkWorkerSwapEarlier");
            Ok(Some(row.clone()))
        })
        .expect("plant lost bookkeeping");
    fx.ports
        .store
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("verdicts".into(), obj(vec![]));
            Ok(Some(row.clone()))
        })
        .expect("plant lost sync");
    assert_eq!(
        field(&task(&fx), "assignee"),
        s("worker2"),
        "the seat move survives the stop"
    );
    verdict_for_request(&fx, &reviewer, "FAIL", "b3", &request).expect("replay");
    assert_eq!(
        field(&task(&fx), "assignee"),
        s("worker2"),
        "one seat move per cycle: the retry keeps the swapped worker"
    );
    let req = brk2_request_for(&fx, &review3);
    assert_eq!(
        message_to(&req),
        "worker2",
        "the round-3 request asks the swapped worker"
    );
}
