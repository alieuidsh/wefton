use std::collections::BTreeSet;
use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_task_rules::task_dag::{
    DependencyEdge, DependentAction, assert_acyclic, assert_task_transition, can_transition_task,
    dependent_action, find_cycle, initial_task_state, max_dependencies, reopen_on_task_assign,
    task_transitions, validate_dependencies,
};

fn wire(state: &TaskState) -> &'static str {
    match state {
        TaskState::Pending => "PENDING",
        TaskState::Ready => "READY",
        TaskState::Assigned => "ASSIGNED",
        TaskState::InProgress => "IN_PROGRESS",
        TaskState::Reported => "REPORTED",
        TaskState::Verified => "VERIFIED",
        TaskState::Done => "DONE",
        TaskState::Failed => "FAILED",
        TaskState::Cancelled => "CANCELLED",
    }
}

fn state(text: &str) -> TaskState {
    match text {
        "PENDING" => TaskState::Pending,
        "READY" => TaskState::Ready,
        "ASSIGNED" => TaskState::Assigned,
        "IN_PROGRESS" => TaskState::InProgress,
        "REPORTED" => TaskState::Reported,
        "VERIFIED" => TaskState::Verified,
        "DONE" => TaskState::Done,
        "FAILED" => TaskState::Failed,
        "CANCELLED" => TaskState::Cancelled,
        other => panic!("test fixture names an unknown state {other}"),
    }
}

const STATES: [&str; 9] = [
    "PENDING",
    "READY",
    "ASSIGNED",
    "IN_PROGRESS",
    "REPORTED",
    "VERIFIED",
    "DONE",
    "FAILED",
    "CANCELLED",
];

fn expected_edges() -> BTreeSet<(&'static str, &'static str)> {
    let table: [(&str, &[&str]); 6] = [
        ("PENDING", &["READY", "CANCELLED", "FAILED"]),
        ("READY", &["ASSIGNED", "CANCELLED", "PENDING"]),
        ("ASSIGNED", &["IN_PROGRESS", "READY", "CANCELLED", "FAILED"]),
        (
            "IN_PROGRESS",
            &["REPORTED", "CANCELLED", "FAILED", "ASSIGNED"],
        ),
        (
            "REPORTED",
            &["VERIFIED", "FAILED", "IN_PROGRESS", "CANCELLED"],
        ),
        ("VERIFIED", &["DONE", "CANCELLED"]),
    ];
    table
        .iter()
        .flat_map(|(from, tos)| tos.iter().map(move |to| (*from, *to)))
        .collect()
}

fn edge(upstream: &str, downstream: &str) -> DependencyEdge {
    DependencyEdge {
        upstream: upstream.to_string(),
        downstream: downstream.to_string(),
    }
}

fn edges(pairs: &[(&str, &str)]) -> Vec<DependencyEdge> {
    pairs.iter().map(|(a, b)| edge(a, b)).collect()
}

fn path(nodes: &[&str]) -> Option<Vec<String>> {
    Some(nodes.iter().map(|n| n.to_string()).collect())
}

fn hex32(n: usize) -> String {
    format!("{n:032x}")
}

fn task_id(n: usize) -> String {
    format!("task_{}", hex32(n))
}

fn ids(count: usize) -> Vec<String> {
    (1..=count).map(task_id).collect()
}

fn states(texts: &[&str]) -> Vec<TaskState> {
    texts.iter().map(|t| state(t)).collect()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn expect_code<T>(result: Result<T, WeftonError>, code: ErrorCode) -> WeftonError {
    match result {
        Ok(_) => panic!("expected Err({code:?}), got Ok"),
        Err(err) => {
            assert_eq!(err.code, code);
            err
        }
    }
}

fn action_name(action: &DependentAction) -> &'static str {
    match action {
        DependentAction::PromoteToReady => "PromoteToReady",
        DependentAction::PromoteToAssigned => "PromoteToAssigned",
        DependentAction::CancelUpstreamFailed => "CancelUpstreamFailed",
        DependentAction::CancelUpstreamCancelled => "CancelUpstreamCancelled",
        DependentAction::KeepPending => "KeepPending",
    }
}

fn initial(upstream: &[&str], has_assignee: bool) -> &'static str {
    wire(&initial_task_state(&states(upstream), has_assignee))
}

fn dependent(upstream: &[&str], has_assignee: bool) -> &'static str {
    action_name(&dependent_action(&states(upstream), has_assignee))
}

fn reopen_ok(input: &str) -> (&'static str, bool) {
    match reopen_on_task_assign(state(input)) {
        Ok(r) => (wire(&r.state), r.blocked),
        Err(err) => panic!("expected Ok for {input}, got {err:?}"),
    }
}

fn code<T>(result: Result<T, WeftonError>) -> Option<ErrorCode> {
    result.err().map(|err| err.code)
}

fn closed(input: &str) -> Option<(ErrorCode, Option<JsonValue>)> {
    reopen_on_task_assign(state(input))
        .err()
        .map(|err| (err.code, err.details.get("reason").cloned()))
}

fn task_closed() -> Option<(ErrorCode, Option<JsonValue>)> {
    Some((ErrorCode::Conflict, Some(text("task_closed"))))
}

#[test]
fn t9_task_transitions_exact_edge_set() {
    let got: Vec<(&str, &str)> = task_transitions()
        .iter()
        .map(|t| (wire(&t.from), wire(&t.to)))
        .collect();
    assert_eq!(got.len(), 20);
    let set: BTreeSet<(&str, &str)> = got.iter().copied().collect();
    assert_eq!(set.len(), 20, "no duplicate edge");
    assert_eq!(set, expected_edges());
}

#[test]
fn t9_can_transition_task_all_81_pairs() {
    let expected = expected_edges();
    let mut legal = 0;
    for from in STATES {
        for to in STATES {
            let want = expected.contains(&(from, to));
            assert_eq!(
                can_transition_task(state(from), state(to)),
                want,
                "{from} -> {to}"
            );
            legal += usize::from(want);
        }
    }
    assert_eq!(legal, 20);
}

#[test]
fn t9_done_reachable_only_through_verified() {
    assert!(!can_transition_task(TaskState::Reported, TaskState::Done));
    assert!(!can_transition_task(TaskState::InProgress, TaskState::Done));
    assert!(can_transition_task(TaskState::Verified, TaskState::Done));
}

#[test]
fn t9_terminal_task_states_have_no_exit() {
    let edges = task_transitions();
    assert!(!edges.is_empty());
    for t in &edges {
        assert!(
            !matches!(
                t.from,
                TaskState::Done | TaskState::Failed | TaskState::Cancelled
            ),
            "terminal state {} has an exit",
            wire(&t.from)
        );
    }
}

#[test]
fn t9_assert_task_transition_accepts_legal_pair() {
    assert_eq!(
        assert_task_transition(TaskState::Assigned, TaskState::InProgress),
        Ok(())
    );
}

#[test]
fn t9_assert_task_transition_rejects_done_to_ready() {
    let err = expect_code(
        assert_task_transition(TaskState::Done, TaskState::Ready),
        ErrorCode::InvalidTransition,
    );
    assert_eq!(err.details.get("from"), Some(&text("DONE")));
    assert_eq!(err.details.get("to"), Some(&text("READY")));
}

#[test]
fn t9_assert_task_transition_rejects_pending_to_done() {
    assert_eq!(
        code(assert_task_transition(TaskState::Pending, TaskState::Done)),
        Some(ErrorCode::InvalidTransition)
    );
}

#[test]
fn t9_find_cycle_dag_with_shared_node_is_none() {
    let dag = edges(&[("a", "b"), ("a", "c"), ("b", "d"), ("c", "d")]);
    assert_eq!(find_cycle(&dag), Ok(None));
}

#[test]
fn t9_find_cycle_empty_edges_is_none() {
    assert_eq!(find_cycle(&[]), Ok(None));
}

#[test]
fn t9_find_cycle_three_node_cycle() {
    let graph = edges(&[("a", "b"), ("b", "c"), ("c", "a"), ("c", "d")]);
    assert_eq!(find_cycle(&graph), Ok(path(&["a", "b", "c", "a"])));
}

#[test]
fn t9_find_cycle_self_loop() {
    assert_eq!(find_cycle(&[edge("x", "x")]), Ok(path(&["x", "x"])));
}

#[test]
fn t9_find_cycle_later_component() {
    let graph = edges(&[("a", "b"), ("c", "d"), ("d", "c")]);
    assert_eq!(find_cycle(&graph), Ok(path(&["c", "d", "c"])));
}

#[test]
fn t9_find_cycle_long_chain_no_overflow() {
    let chain: Vec<DependencyEdge> = (0..50000)
        .map(|i| edge(&format!("n{i}"), &format!("n{}", i + 1)))
        .collect();
    assert_eq!(chain.len(), 50000);
    assert_eq!(find_cycle(&chain), Ok(None));
}

#[test]
fn t9_find_cycle_excludes_lead_in_path() {
    let graph = edges(&[("x", "a"), ("a", "b"), ("b", "a")]);
    assert_eq!(find_cycle(&graph), Ok(path(&["a", "b", "a"])));
}

#[test]
fn t9_assert_acyclic_accepts_single_edge() {
    assert_eq!(assert_acyclic(&[edge("a", "b")]), Ok(()));
}

#[test]
fn t9_assert_acyclic_cycle_detected_with_path() {
    let err = expect_code(
        assert_acyclic(&edges(&[("a", "b"), ("b", "a")])),
        ErrorCode::CycleDetected,
    );
    assert_eq!(
        err.details.get("cycle"),
        Some(&JsonValue::Array(vec![text("a"), text("b"), text("a")]))
    );
}

#[test]
fn t9_reopen_reported_task_to_assigned() {
    assert_eq!(reopen_ok("REPORTED"), ("ASSIGNED", false));
}

#[test]
fn t9_reopen_done_task_refused_task_closed() {
    assert_eq!(closed("DONE"), task_closed());
}

#[test]
fn t9_reopen_cancelled_task_refused_task_closed() {
    assert_eq!(closed("CANCELLED"), task_closed());
}

#[test]
fn t9_reopen_failed_task_refused_task_closed() {
    assert_eq!(closed("FAILED"), task_closed());
}

#[test]
fn t9_reopen_assigned_task_keeps_state_and_unblocks() {
    assert_eq!(reopen_ok("ASSIGNED"), ("ASSIGNED", false));
}

#[test]
fn t9_reopen_other_states_keep_state() {
    for s in ["PENDING", "READY", "IN_PROGRESS", "VERIFIED"] {
        assert_eq!(reopen_ok(s), (s, false), "{s}");
    }
}

#[test]
fn t9_max_dependencies_is_fifty() {
    assert_eq!(max_dependencies(), 50);
}

#[test]
fn t9_dependencies_empty_list_accepted() {
    assert_eq!(validate_dependencies(&[]), Ok(()));
}

#[test]
fn t9_dependencies_fifty_distinct_accepted() {
    let deps = ids(max_dependencies());
    assert_eq!(deps.len(), 50);
    assert_eq!(validate_dependencies(&deps), Ok(()));
}

#[test]
fn t9_dependencies_fifty_one_refused() {
    let deps = ids(51);
    assert_eq!(
        code(validate_dependencies(&deps)),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn t9_dependencies_repeat_refused() {
    let deps = vec![task_id(1), task_id(2), task_id(1)];
    assert_eq!(
        code(validate_dependencies(&deps)),
        Some(ErrorCode::InvalidInput)
    );
}

fn single(id: String) -> Option<ErrorCode> {
    code(validate_dependencies(&[id]))
}

#[test]
fn t9_dependencies_uppercase_prefix_refused() {
    assert_eq!(
        single(format!("Task_{}", hex32(1))),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn t9_dependencies_hyphen_prefix_refused() {
    assert_eq!(
        single(format!("task-{}", hex32(1))),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn t9_dependencies_empty_id_refused() {
    assert_eq!(single(String::new()), Some(ErrorCode::InvalidInput));
}

#[test]
fn t9_dependencies_other_prefix_refused() {
    assert_eq!(
        single(format!("agent_{}", hex32(1))),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn t9_dependencies_uppercase_hex_refused() {
    assert_eq!(
        single(format!("task_{}A", &hex32(1)[..31])),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn t9_dependencies_short_hex_refused() {
    assert_eq!(
        single(format!("task_{}", &hex32(1)[..31])),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn t9_dependencies_long_hex_refused() {
    assert_eq!(
        single(format!("task_{}0", hex32(1))),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn t2_initial_state_no_upstream_unassigned_ready() {
    assert_eq!(initial(&[], false), "READY");
}

#[test]
fn t2_initial_state_no_upstream_assigned() {
    assert_eq!(initial(&[], true), "ASSIGNED");
}

#[test]
fn t9_initial_state_all_done_unassigned_ready() {
    assert_eq!(initial(&["DONE", "DONE"], false), "READY");
}

#[test]
fn t9_initial_state_all_done_assigned() {
    assert_eq!(initial(&["DONE"], true), "ASSIGNED");
}

#[test]
fn t9_initial_state_unfinished_upstream_pending() {
    for s in ["PENDING", "READY", "ASSIGNED", "IN_PROGRESS", "REPORTED"] {
        for has_assignee in [false, true] {
            assert_eq!(initial(&[s], has_assignee), "PENDING", "{s} {has_assignee}");
        }
    }
}

#[test]
fn t9_initial_state_verified_upstream_pending() {
    assert_eq!(initial(&["VERIFIED"], true), "PENDING");
}

#[test]
fn t9_initial_state_done_plus_unfinished_pending() {
    assert_eq!(initial(&["DONE", "PENDING"], false), "PENDING");
}

#[test]
fn t9_initial_state_failed_upstream_cancelled() {
    assert_eq!(initial(&["FAILED"], true), "CANCELLED");
}

#[test]
fn t9_initial_state_cancelled_upstream_cancelled() {
    assert_eq!(initial(&["CANCELLED"], false), "CANCELLED");
}

#[test]
fn t9_initial_state_done_plus_failed_cancelled() {
    assert_eq!(initial(&["DONE", "FAILED"], false), "CANCELLED");
}

#[test]
fn t9_initial_state_failed_beats_unfinished() {
    assert_eq!(initial(&["PENDING", "FAILED"], false), "CANCELLED");
    assert_eq!(initial(&["FAILED", "PENDING"], false), "CANCELLED");
}

#[test]
fn t9_initial_state_cancelled_beats_unfinished() {
    assert_eq!(initial(&["REPORTED", "CANCELLED"], true), "CANCELLED");
}

#[test]
fn t9_dependent_all_done_unassigned_promotes_ready() {
    assert_eq!(dependent(&["DONE"], false), "PromoteToReady");
}

#[test]
fn t9_dependent_all_done_assigned_promotes_assigned() {
    assert_eq!(dependent(&["DONE", "DONE"], true), "PromoteToAssigned");
}

#[test]
fn t9_dependent_empty_upstream_promotes() {
    assert_eq!(dependent(&[], false), "PromoteToReady");
    assert_eq!(dependent(&[], true), "PromoteToAssigned");
}

#[test]
fn t9_dependent_some_done_keeps_pending() {
    assert_eq!(dependent(&["DONE", "PENDING"], false), "KeepPending");
}

#[test]
fn t9_dependent_verified_upstream_keeps_pending() {
    assert_eq!(dependent(&["VERIFIED"], true), "KeepPending");
}

#[test]
fn t9_dependent_failed_upstream_cancels() {
    assert_eq!(dependent(&["FAILED"], false), "CancelUpstreamFailed");
}

#[test]
fn t9_dependent_cancelled_upstream_cancels() {
    assert_eq!(dependent(&["CANCELLED"], true), "CancelUpstreamCancelled");
}

#[test]
fn t9_dependent_failed_beats_unfinished_sibling() {
    assert_eq!(
        dependent(&["PENDING", "FAILED"], false),
        "CancelUpstreamFailed"
    );
}

#[test]
fn t9_dependent_cancelled_beats_unfinished_sibling() {
    assert_eq!(
        dependent(&["REPORTED", "CANCELLED"], false),
        "CancelUpstreamCancelled"
    );
}

#[test]
fn x_assert_task_transition_pending_to_ready_ok() {
    assert_eq!(
        assert_task_transition(TaskState::Pending, TaskState::Ready),
        Ok(())
    );
}

#[test]
fn x_dependencies_single_valid_id_accepted() {
    assert_eq!(validate_dependencies(&[task_id(1)]), Ok(()));
}

#[test]
fn x_dependencies_whitespace_id_refused() {
    assert_eq!(single(" ".to_string()), Some(ErrorCode::InvalidInput));
}

#[test]
fn x_dependencies_forty_nine_accepted() {
    assert_eq!(validate_dependencies(&ids(49)), Ok(()));
}

#[test]
fn x_dependencies_non_ascii_refused() {
    assert_eq!(
        single(format!("task_{}\u{e9}", &hex32(1)[..31])),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn x_dependencies_three_distinct_accepted() {
    let deps = vec![task_id(1), task_id(2), task_id(3)];
    assert_eq!(validate_dependencies(&deps), Ok(()));
}

#[test]
fn x_dag_opaque_names() {
    let chain = edges(&[("", " "), (" ", "\u{e9}")]);
    assert_eq!(find_cycle(&chain), Ok(None));
    assert_eq!(assert_acyclic(&chain), Ok(()));
    assert_eq!(
        find_cycle(&[edge("\u{e9}", "\u{e9}")]),
        Ok(path(&["\u{e9}", "\u{e9}"]))
    );
}

#[test]
fn x_dag_duplicate_edges() {
    let twice = edges(&[("a", "b"), ("a", "b")]);
    assert_eq!(find_cycle(&twice), Ok(None));
    assert_eq!(assert_acyclic(&twice), Ok(()));
}

#[test]
fn x_assert_acyclic_empty_edges_ok() {
    assert_eq!(assert_acyclic(&[]), Ok(()));
}

#[test]
fn x_dag_plain_chain() {
    let chain = edges(&[("a", "b"), ("b", "c")]);
    assert_eq!(find_cycle(&chain), Ok(None));
    assert_eq!(assert_acyclic(&chain), Ok(()));
}
