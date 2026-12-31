#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTransition {
    pub from: wefton_contracts::proto_vocab::TaskState,
    pub to: wefton_contracts::proto_vocab::TaskState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEdge {
    pub upstream: String,
    pub downstream: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependentAction {
    PromoteToReady,
    PromoteToAssigned,
    CancelUpstreamFailed,
    CancelUpstreamCancelled,
    KeepPending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReopen {
    pub state: wefton_contracts::proto_vocab::TaskState,
    pub blocked: bool,
}

use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};

const MAX_DEPENDENCIES: usize = 50;

fn dup(state: &TaskState) -> TaskState {
    match state {
        TaskState::Pending => TaskState::Pending,
        TaskState::Ready => TaskState::Ready,
        TaskState::Assigned => TaskState::Assigned,
        TaskState::InProgress => TaskState::InProgress,
        TaskState::Reported => TaskState::Reported,
        TaskState::Verified => TaskState::Verified,
        TaskState::Done => TaskState::Done,
        TaskState::Failed => TaskState::Failed,
        TaskState::Cancelled => TaskState::Cancelled,
    }
}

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

fn all_states() -> [TaskState; 9] {
    [
        TaskState::Pending,
        TaskState::Ready,
        TaskState::Assigned,
        TaskState::InProgress,
        TaskState::Reported,
        TaskState::Verified,
        TaskState::Done,
        TaskState::Failed,
        TaskState::Cancelled,
    ]
}

fn targets(from: &TaskState) -> Vec<TaskState> {
    use TaskState::{
        Assigned, Cancelled, Done, Failed, InProgress, Pending, Ready, Reported, Verified,
    };
    match from {
        Pending => vec![Ready, Cancelled, Failed],
        Ready => vec![Assigned, Cancelled, Pending],
        Assigned => vec![InProgress, Ready, Cancelled, Failed],
        InProgress => vec![Reported, Cancelled, Failed, Assigned],
        Reported => vec![Verified, Failed, InProgress, Cancelled],
        Verified => vec![Done, Cancelled],
        Done | Failed | Cancelled => Vec::new(),
    }
}

fn refuse(code: ErrorCode, message: &str, details: Vec<(&str, JsonValue)>) -> WeftonError {
    let map = details
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    wefton_error(
        code,
        message,
        &map,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn first_dead(upstream: &[TaskState]) -> Option<&TaskState> {
    upstream
        .iter()
        .find(|s| matches!(s, TaskState::Failed | TaskState::Cancelled))
}

fn all_done(upstream: &[TaskState]) -> bool {
    upstream.iter().all(|s| matches!(s, TaskState::Done))
}

pub fn task_transitions() -> Vec<crate::task_dag::TaskTransition> {
    let mut edges = Vec::new();
    for from in all_states() {
        for to in targets(&from) {
            edges.push(TaskTransition {
                from: dup(&from),
                to,
            });
        }
    }
    edges
}

pub fn can_transition_task(
    from: wefton_contracts::proto_vocab::TaskState,
    to: wefton_contracts::proto_vocab::TaskState,
) -> bool {
    targets(&from).iter().any(|t| wire(t) == wire(&to))
}

pub fn assert_task_transition(
    from: wefton_contracts::proto_vocab::TaskState,
    to: wefton_contracts::proto_vocab::TaskState,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let (from_text, to_text) = (wire(&from), wire(&to));
    if can_transition_task(from, to) {
        return Ok(());
    }
    Err(refuse(
        ErrorCode::InvalidTransition,
        &format!("illegal task transition {from_text} -> {to_text}"),
        vec![
            ("from", JsonValue::String(from_text.to_string())),
            ("to", JsonValue::String(to_text.to_string())),
        ],
    ))
}

pub fn validate_dependencies(
    dependencies: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let all_ids = dependencies
        .iter()
        .all(|d| wefton_foundation::core_ids::is_task_id(d));
    if dependencies.len() > MAX_DEPENDENCIES || !all_ids {
        return Err(refuse(
            ErrorCode::InvalidInput,
            &format!("dependencies must be at most {MAX_DEPENDENCIES} task ids"),
            Vec::new(),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    if !dependencies.iter().all(|d| seen.insert(d.as_str())) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "dependencies must not repeat",
            Vec::new(),
        ));
    }
    Ok(())
}

pub fn max_dependencies() -> usize {
    MAX_DEPENDENCIES
}

pub fn find_cycle(
    edges: &[crate::task_dag::DependencyEdge],
) -> Result<Option<Vec<String>>, wefton_foundation::core_error::WeftonError> {
    let mut index: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut names: Vec<&str> = Vec::new();
    let mut adjacency: Vec<Vec<usize>> = Vec::new();
    for edge in edges {
        let mut ends = [0usize; 2];
        for (slot, name) in [edge.upstream.as_str(), edge.downstream.as_str()]
            .into_iter()
            .enumerate()
        {
            ends[slot] = *index.entry(name).or_insert_with(|| {
                names.push(name);
                adjacency.push(Vec::new());
                names.len() - 1
            });
        }
        adjacency[ends[0]].push(ends[1]);
    }

    let mut state = vec![0u8; names.len()];
    for root in 0..names.len() {
        if state[root] != 0 {
            continue;
        }
        let mut path = vec![root];
        let mut cursors = vec![0usize];
        state[root] = 1;
        while let (Some(&top), Some(cursor)) = (path.last(), cursors.last_mut()) {
            match adjacency[top].get(*cursor) {
                Some(&child) => {
                    *cursor += 1;
                    if state[child] == 1 {
                        let start = path.iter().position(|&n| n == child).unwrap_or(0);
                        let mut cycle: Vec<String> = path[start..]
                            .iter()
                            .map(|&n| names[n].to_string())
                            .collect();
                        cycle.push(names[child].to_string());
                        return Ok(Some(cycle));
                    }
                    if state[child] == 0 {
                        state[child] = 1;
                        path.push(child);
                        cursors.push(0);
                    }
                }
                None => {
                    state[top] = 2;
                    path.pop();
                    cursors.pop();
                }
            }
        }
    }
    Ok(None)
}

pub fn assert_acyclic(
    edges: &[crate::task_dag::DependencyEdge],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    match find_cycle(edges)? {
        None => Ok(()),
        Some(cycle) => Err(refuse(
            ErrorCode::CycleDetected,
            "task dependency cycle",
            vec![(
                "cycle",
                JsonValue::Array(cycle.into_iter().map(JsonValue::String).collect()),
            )],
        )),
    }
}

pub fn initial_task_state(
    upstream_states: &[wefton_contracts::proto_vocab::TaskState],
    has_assignee: bool,
) -> wefton_contracts::proto_vocab::TaskState {
    if first_dead(upstream_states).is_some() {
        TaskState::Cancelled
    } else if !all_done(upstream_states) {
        TaskState::Pending
    } else if has_assignee {
        TaskState::Assigned
    } else {
        TaskState::Ready
    }
}

pub fn dependent_action(
    upstream_states: &[wefton_contracts::proto_vocab::TaskState],
    has_assignee: bool,
) -> crate::task_dag::DependentAction {
    match first_dead(upstream_states) {
        Some(TaskState::Failed) => DependentAction::CancelUpstreamFailed,
        Some(_) => DependentAction::CancelUpstreamCancelled,
        None if !all_done(upstream_states) => DependentAction::KeepPending,
        None if has_assignee => DependentAction::PromoteToAssigned,
        None => DependentAction::PromoteToReady,
    }
}

pub fn reopen_on_task_assign(
    state: wefton_contracts::proto_vocab::TaskState,
) -> Result<crate::task_dag::TaskReopen, wefton_foundation::core_error::WeftonError> {
    let state = match state {
        TaskState::Done | TaskState::Cancelled | TaskState::Failed => {
            let text = wire(&state);
            return Err(refuse(
                ErrorCode::Conflict,
                &format!("task is {text} and cannot be reopened"),
                vec![
                    ("state", JsonValue::String(text.to_string())),
                    ("reason", JsonValue::String("task_closed".to_string())),
                ],
            ));
        }
        TaskState::Reported => TaskState::Assigned,
        other => other,
    };
    Ok(TaskReopen {
        state,
        blocked: false,
    })
}
